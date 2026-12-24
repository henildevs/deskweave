// SPDX-License-Identifier: GPL-3.0-only

//! The daemon's side of the control socket on Windows. The other side is `deskweave_core::pipe`.

use std::io::{self, ErrorKind};
use std::mem;
use std::path::{Path, PathBuf};
use std::time::Duration;

use deskweave_core::pipe::{Pipe, Rights, user};
use log::error;
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use tokio::time::Instant;
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;

const AGAIN: Duration = Duration::from_secs(1);

/// Always one end that waits for somebody. The next one is there before the first is given away, so
/// the name is never free for another program.
pub struct UnixListener {
    path: PathBuf,
    rights: Rights,
    waiting: NamedPipeServer,
    /// After a failure: when to try again.
    again: Option<Instant>,
}

impl UnixListener {
    /// Fails if anybody has this name already.
    pub fn bind(path: &Path) -> io::Result<Self> {
        let user = user()?;
        // It belongs to this user, who may do all; nobody else may do anything, and neither may his
        // programs with "low integrity".
        let rights = Rights::new(&format!("O:{user}D:P(A;;GA;;;{user})S:(ML;;NWNR;;;ME)"))?;
        Ok(Self {
            waiting: end(path, &rights, true)?,
            path: path.to_owned(),
            rights,
            again: None,
        })
    }

    /// Tries again until it works: the daemon goes on without a window, but not without its pipe. A
    /// client that is there already stays while this waits, also if the caller gives up meanwhile. Then
    /// the next call goes on waiting. Only the first failure in a row is logged.
    pub async fn accept(&mut self) -> io::Result<(NamedPipeServer, ())> {
        loop {
            if let Some(again) = self.again {
                tokio::time::sleep_until(again).await;
            }
            match self.next().await {
                Ok(stream) => {
                    self.again = None;
                    return Ok((stream, ()));
                }
                Err(e) if self.again.is_none() => {
                    error!("nobody can connect to {}: {e}", self.path.display());
                }
                Err(_) => {}
            }
            self.again = Some(Instant::now() + AGAIN);
        }
    }

    async fn next(&mut self) -> io::Result<NamedPipeServer> {
        self.waiting.connect().await?;
        let next = end(&self.path, &self.rights, false)?;
        Ok(mem::replace(&mut self.waiting, next))
    }
}

fn end(path: &Path, rights: &Rights, first: bool) -> io::Result<NamedPipeServer> {
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: rights.as_ptr(),
        bInheritHandle: 0,
    };
    let mut options = ServerOptions::new();
    options
        .first_pipe_instance(first)
        .reject_remote_clients(true);
    // SAFETY: `attributes` and the rights in it live until the call returns.
    unsafe { options.create_with_security_attributes_raw(path, (&raw mut attributes).cast()) }
}

/// Whether another daemon of this user runs: then the exit code is 3. Nothing stays behind when one
/// crashes, so there is nothing to clear.
pub async fn clear_existing_socket(path: &Path) -> Result<(), i32> {
    match Pipe::connect(path) {
        Ok(_) => {
            error!("deskweaved is already running (socket {})", path.display());
            Err(3)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => {
            error!("cannot use the socket {}: {e}", path.display());
            Err(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SAID: AtomicUsize = AtomicUsize::new(0);

    struct Count;

    impl log::Log for Count {
        fn enabled(&self, _: &log::Metadata) -> bool {
            true
        }
        fn log(&self, line: &log::Record) {
            let is_ours = line.args().to_string().contains("no pipe");
            SAID.fetch_add(is_ours.into(), Ordering::Relaxed);
        }
        fn flush(&self) {}
    }

    #[tokio::test]
    async fn a_failure_ends_nothing_and_loses_nobody() {
        let folder = format!("again-{}", std::process::id());
        let path = deskweave_core::pipe::path(Path::new(&folder), None).expect("a name");
        log::set_logger(&Count).expect("the only one");
        log::set_max_level(log::LevelFilter::Error);
        let mut listener = UnixListener::bind(&path).expect("bind");
        let client = Pipe::connect(&path).expect("connect");
        listener.path = PathBuf::from("no pipe");
        let tries = tokio::time::timeout(AGAIN * 3 / 2, listener.accept());
        assert!(tries.await.is_err(), "it goes on trying");
        assert_eq!(SAID.load(Ordering::Relaxed), 1);
        let later = Some(Instant::now() + 60 * AGAIN);
        listener.again = later;
        let cut_short = tokio::time::timeout(AGAIN / 100, listener.accept());
        assert!(cut_short.await.is_err() && listener.again == later);
        listener.again = Some(Instant::now());
        listener.path = path;
        let accepted = tokio::time::timeout(AGAIN * 10, listener.accept());
        let (stream, ()) = accepted.await.expect("in time").expect("accept");
        stream.try_write(b"hello").expect("write");
        let mut heard = [0; 5];
        io::Read::read_exact(&mut { client }, &mut heard).expect("read");
        assert_eq!(&heard, b"hello");
    }
}
