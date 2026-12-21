// SPDX-License-Identifier: GPL-3.0-only

use std::cell::RefCell;
use std::fs::{self, DirBuilder, Permissions};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, PermissionsExt};
use std::path::Path;
use std::rc::Rc;
use std::task::{Poll, Waker};
use std::time::{Duration, Instant};

use deskweave_core::ipc::{self, ErrorCode};
use deskweave_core::paths;
use log::{debug, error, info, warn};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::signal::unix::{SignalKind, signal};
use tokio::task::LocalSet;

const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const UNKNOWN_CMD_LIMIT: usize = 64;

#[derive(Clone, Default)]
struct ShutdownSignal(Rc<RefCell<ShutdownState>>);

#[derive(Default)]
struct ShutdownState {
    triggered: bool,
    waker: Option<Waker>,
}

impl ShutdownSignal {
    fn trigger(&self) {
        let mut state = self.0.borrow_mut();
        state.triggered = true;
        if let Some(waker) = state.waker.take() {
            waker.wake();
        }
    }

    async fn wait(&self) {
        std::future::poll_fn(|cx| {
            let mut state = self.0.borrow_mut();
            if state.triggered {
                Poll::Ready(())
            } else {
                state.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        })
        .await;
    }
}

enum ReadLine {
    Eof,
    Line(Vec<u8>),
    TooLarge,
}

async fn read_line_limited<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    max_len: usize,
) -> std::io::Result<ReadLine> {
    let mut buf = Vec::new();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(ReadLine::Eof);
            }
            return Ok(ReadLine::Line(buf));
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            if buf.len() + pos > max_len {
                reader.consume(pos + 1);
                return Ok(ReadLine::TooLarge);
            }
            buf.extend_from_slice(&available[..pos]);
            reader.consume(pos + 1);
            return Ok(ReadLine::Line(buf));
        }
        let len = available.len();
        if buf.len() + len > max_len {
            return Ok(ReadLine::TooLarge);
        }
        buf.extend_from_slice(available);
        reader.consume(len);
    }
}

fn prepare_runtime_dir(dir: &Path) -> std::io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    fs::set_permissions(dir, Permissions::from_mode(0o700))?;
    Ok(())
}

/// Checks for an existing `ctl.sock`. Returns `Ok(())` if the path is free to
/// bind, or `Err(exit_code)` if another daemon is already running or removal failed.
async fn clear_existing_socket(sock_path: &Path) -> Result<(), i32> {
    let meta = match fs::symlink_metadata(sock_path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => {
            error!("failed to inspect socket {}: {e}", sock_path.display());
            return Err(1);
        }
    };

    if !meta.file_type().is_socket() {
        warn!("removing stale socket {}", sock_path.display());
        if let Err(e) = fs::remove_file(sock_path) {
            error!("failed to remove stale socket {}: {e}", sock_path.display());
            return Err(1);
        }
        return Ok(());
    }

    match tokio::time::timeout(CONNECT_TIMEOUT, UnixStream::connect(sock_path)).await {
        Ok(Ok(_stream)) => {
            error!(
                "deskweaved is already running (socket {})",
                sock_path.display()
            );
            Err(3)
        }
        Ok(Err(e))
            if e.kind() == ErrorKind::ConnectionRefused || e.kind() == ErrorKind::NotFound =>
        {
            warn!("removing stale socket {}", sock_path.display());
            if let Err(rm_err) = fs::remove_file(sock_path) {
                error!(
                    "failed to remove stale socket {}: {rm_err}",
                    sock_path.display()
                );
                return Err(1);
            }
            Ok(())
        }
        Ok(Err(e)) => {
            error!(
                "failed to connect to existing socket {}: {e}",
                sock_path.display()
            );
            Err(1)
        }
        Err(_elapsed) => {
            error!(
                "timed out connecting to existing socket {}",
                sock_path.display()
            );
            Err(1)
        }
    }
}

async fn handle_connection(stream: UnixStream, started: Instant, shutdown: ShutdownSignal) {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    loop {
        let line =
            match tokio::time::timeout(IDLE_TIMEOUT, read_line_limited(&mut reader, ipc::MAX_LINE))
                .await
            {
                Ok(Ok(ReadLine::Line(line))) => line,
                Ok(Ok(ReadLine::TooLarge)) => {
                    let resp = ipc::err(0, ErrorCode::TooLarge, "request line too large");
                    let _ = write_half.write_all(&ipc::encode(&resp)).await;
                    let _ = write_half.flush().await;
                    break;
                }
                Ok(Ok(ReadLine::Eof)) => break,
                Ok(Err(e)) => {
                    debug!("control socket read error: {e}");
                    break;
                }
                Err(_elapsed) => break,
            };

        let req = match ipc::decode_request(&line) {
            Ok(r) => r,
            Err(err_resp) => {
                if write_half.write_all(&ipc::encode(&err_resp)).await.is_err()
                    || write_half.flush().await.is_err()
                {
                    break;
                }
                continue;
            }
        };

        let (resp, should_stop) = match req.cmd.as_str() {
            "status" => {
                let uptime_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                let result = json!({
                    "version": deskweave_core::VERSION,
                    "pid": std::process::id(),
                    "uptime_ms": uptime_ms,
                    "ipc": ipc::IPC_VERSION,
                });
                (ipc::ok(req.id, result), false)
            }
            "shutdown" => (ipc::ok(req.id, json!({ "stopping": true })), true),
            other => {
                let truncated: String = other.chars().take(UNKNOWN_CMD_LIMIT).collect();
                (
                    ipc::err(
                        req.id,
                        ErrorCode::UnknownCmd,
                        format!("unknown command: {truncated}"),
                    ),
                    false,
                )
            }
        };

        if write_half.write_all(&ipc::encode(&resp)).await.is_err()
            || write_half.flush().await.is_err()
        {
            break;
        }

        if should_stop {
            shutdown.trigger();
            break;
        }
    }
}

async fn serve(sock_path: &Path) -> i32 {
    if let Err(code) = clear_existing_socket(sock_path).await {
        return code;
    }

    let listener = match UnixListener::bind(sock_path) {
        Ok(l) => l,
        Err(e) => {
            error!("failed to bind socket {}: {e}", sock_path.display());
            return 1;
        }
    };

    if let Err(e) = fs::set_permissions(sock_path, Permissions::from_mode(0o600)) {
        error!("failed to set permissions on {}: {e}", sock_path.display());
        let _ = fs::remove_file(sock_path);
        return 1;
    }

    let mut sigterm = match signal(SignalKind::terminate()) {
        Ok(s) => s,
        Err(e) => {
            error!("failed to register SIGTERM handler: {e}");
            let _ = fs::remove_file(sock_path);
            return 1;
        }
    };
    let mut sigint = match signal(SignalKind::interrupt()) {
        Ok(s) => s,
        Err(e) => {
            error!("failed to register SIGINT handler: {e}");
            let _ = fs::remove_file(sock_path);
            return 1;
        }
    };

    let started = Instant::now();
    let shutdown = ShutdownSignal::default();

    info!(
        "ready socket={} pid={}",
        sock_path.display(),
        std::process::id()
    );

    loop {
        tokio::select! {
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _addr)) => {
                        let sd = shutdown.clone();
                        tokio::task::spawn_local(handle_connection(stream, started, sd));
                    }
                    Err(e) => {
                        error!("accept failed: {e}");
                        break;
                    }
                }
            }
            () = shutdown.wait() => break,
            _ = sigterm.recv() => break,
            _ = sigint.recv() => break,
        }
    }

    drop(listener);
    if let Err(e) = fs::remove_file(sock_path)
        && e.kind() != ErrorKind::NotFound
    {
        warn!("failed to remove socket {}: {e}", sock_path.display());
    }
    info!("stopped");
    0
}

pub fn run() -> i32 {
    let dir = match paths::runtime_dir() {
        Ok(d) => d,
        Err(e) => {
            error!("{e}");
            return 2;
        }
    };

    if let Err(e) = prepare_runtime_dir(&dir) {
        error!("failed to prepare runtime directory {}: {e}", dir.display());
        return 1;
    }

    let sock_path = dir.join("ctl.sock");

    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            error!("failed to start runtime: {e}");
            return 1;
        }
    };

    let local = LocalSet::new();
    rt.block_on(local.run_until(serve(&sock_path)))
}
