// SPDX-License-Identifier: GPL-3.0-only

//! Both sides of the control pipe against each other, and against programs that do not behave.
#![cfg(windows)]
#![expect(
    clippy::disallowed_methods,
    reason = "only the program has to be small"
)]

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use deskweave_core::pipe::{self, Pipe, Rights};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::ServerOptions;
use tokio::sync::oneshot;
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;

// The side of the daemon. It is tested here, because it needs nothing else of the daemon.
#[path = "../../deskweave/src/windows_pipe.rs"]
mod windows_pipe;
use windows_pipe::{UnixListener, clear_existing_socket};

/// Longer than anything here takes. A test that waits so long has failed.
const LONG: Duration = Duration::from_secs(20);
const SHORT: Duration = Duration::from_millis(300);

fn name(test: &str) -> PathBuf {
    let folder = format!("{test}-{}", std::process::id());
    pipe::path(Path::new(&folder), None).expect("a name")
}

fn runtime() -> tokio::runtime::Runtime {
    let mut runtime = tokio::runtime::Builder::new_current_thread();
    runtime.enable_all().build().expect("runtime")
}

fn run<T>(what: impl Future<Output = T>) -> T {
    tokio::task::LocalSet::new().block_on(&runtime(), what)
}

/// Says every line again, or takes everybody and hangs.
async fn serve(path: PathBuf, hangs: bool, ready: mpsc::Sender<()>) {
    let mut listener = UnixListener::bind(&path).expect("bind");
    ready.send(()).expect("the test waits");
    let mut hanging = Vec::new();
    loop {
        let (stream, ()) = listener.accept().await.expect("accept");
        if hangs {
            hanging.push(stream);
            continue;
        }
        tokio::task::spawn_local(async move {
            let (reader, mut writer) = tokio::io::split(stream);
            let mut reader = tokio::io::BufReader::new(reader);
            let mut line = Vec::new();
            while let Ok(1..) = reader.read_until(b'\n', &mut line).await
                && line.ends_with(b"\n")
                && writer.write_all(&line).await.is_ok()
            {
                line.clear();
            }
        });
    }
}

/// It ends with what is returned.
fn daemon(path: &Path, hangs: bool) -> oneshot::Sender<()> {
    let (stop, stopped) = oneshot::channel::<()>();
    let (ready, is_ready) = mpsc::channel();
    let path = path.to_owned();
    std::thread::spawn(move || {
        run(async {
            tokio::select! {
                () = serve(path, hangs, ready) => {}
                _ = stopped => {}
            }
        });
    });
    is_ready.recv_timeout(LONG).expect("the daemon starts");
    stop
}

fn connect(path: &Path) -> Pipe {
    let pipe = Pipe::connect(path).expect("connect");
    pipe.set_read_timeout(Some(LONG)).expect("limit");
    pipe.set_write_timeout(Some(LONG)).expect("limit");
    pipe
}

fn says_again(path: &Path, line: &str) {
    let mut pipe = connect(path);
    pipe.write_all(line.as_bytes()).expect("write");
    let mut again = String::new();
    BufReader::new(pipe).read_line(&mut again).expect("read");
    assert!(again == line, "{} of {} bytes", again.len(), line.len());
}

#[test]
fn a_very_long_line_comes_whole() {
    let path = name("long");
    let _daemon = daemon(&path, false);
    says_again(&path, &format!("{}\n", "0123456789".repeat(100_000)));
}

#[test]
fn many_clients_at_once() {
    let path = name("many");
    let _daemon = daemon(&path, false);
    std::thread::scope(|scope| {
        for client in 0..50 {
            let path = &path;
            scope.spawn(move || {
                for round in 0..10 {
                    says_again(path, &format!("{client} in round {round}\n"));
                }
            });
        }
    });
}

#[test]
fn clients_that_hang_or_go_away_hold_nobody_up() {
    let path = name("bad");
    let _daemon = daemon(&path, false);
    let _silent: Vec<_> = (0..20).map(|_| connect(&path)).collect();
    for _ in 0..200 {
        drop(connect(&path)); // often gone before the daemon looks
        connect(&path).write_all(b"half a li").expect("write");
    }
    says_again(&path, "still there\n");
}

#[test]
fn a_daemon_that_hangs_costs_only_the_limit() {
    let path = name("hangs");
    let _daemon = daemon(&path, true);
    let mut pipe = connect(&path);
    pipe.set_read_timeout(Some(SHORT)).expect("limit");
    pipe.set_write_timeout(Some(SHORT)).expect("limit");
    let start = Instant::now();
    let error = pipe.read(&mut [0; 8]).expect_err("no answer");
    assert_eq!(error.kind(), ErrorKind::TimedOut);
    // More than Windows keeps for a reader that does not come.
    let error = pipe.write_all(&vec![b'x'; 1 << 20]).expect_err("full");
    assert_eq!(error.kind(), ErrorKind::TimedOut);
    // Both had to wait. Windows counts in steps of 16 ms, and can end each wait that much too early.
    let a_little = Duration::from_millis(40);
    let took = start.elapsed();
    assert!((2 * SHORT - a_little..LONG).contains(&took), "{took:?}");
}

#[test]
fn a_daemon_that_takes_nobody_costs_two_seconds() {
    let (path, runtime) = (name("busy"), runtime());
    let _inside = runtime.enter();
    let _listener = UnixListener::bind(&path).expect("bind");
    let _first = connect(&path);
    let start = Instant::now();
    let error = Pipe::connect(&path).err().expect("busy");
    assert_eq!(error.kind(), ErrorKind::TimedOut, "{error}");
    assert!((Duration::from_secs(1)..LONG).contains(&start.elapsed()));
}

/// The window reads on one thread and writes on another. Each answer comes only after the next line, so
/// a read is waiting nearly every time.
#[test]
fn a_reader_does_not_hold_the_writer_up() {
    let path = name("clone");
    let _daemon = daemon(&path, false);
    let mut writer = connect(&path);
    let reader = writer.try_clone().expect("clone");
    let (tell, told) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(reader).lines() {
            let _ = tell.send(line.expect("read"));
        }
    });
    for round in 0..100 {
        writeln!(writer, "{round}").expect("write");
        assert_eq!(told.recv_timeout(LONG).expect("read"), round.to_string());
    }
}

/// So the window closes: its reader has no limit, and the daemon must learn at once that it is gone.
#[test]
fn a_reader_without_a_limit_ends_when_we_hang_up() {
    let path = name("hang-up");
    let _daemon = daemon(&path, false);
    let pipe = connect(&path);
    let mut reader = pipe.try_clone().expect("clone");
    reader.set_read_timeout(None).expect("limit");
    let (tell, told) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tell.send(reader.read(&mut [0; 8]).map_err(|e| e.kind()));
    });
    assert!(told.recv_timeout(SHORT).is_err(), "nobody hung up");
    pipe.shutdown(Shutdown::Both).expect("hang up");
    let ended = told.recv_timeout(LONG).expect("it ends");
    assert_eq!(ended, Err(ErrorKind::ConnectionAborted));
}

/// Also if the other side still talks. And it sees the end, and nothing of what comes too late.
#[test]
fn after_we_hang_up_nothing_is_heard_or_said() {
    let path = name("over");
    let (ready, is_ready) = mpsc::channel();
    let (tell, told) = mpsc::channel();
    let there = path.clone();
    std::thread::spawn(move || {
        run(async {
            let mut listener = UnixListener::bind(&there).expect("bind");
            ready.send(()).expect("the test waits");
            let (mut stream, ()) = listener.accept().await.expect("accept");
            stream.write_all(b"unread").await.expect("write");
            let mut heard = Vec::new();
            let _ = stream.read_to_end(&mut heard).await;
            let _ = tell.send(heard);
        });
    });
    is_ready.recv_timeout(LONG).expect("the daemon starts");
    let mut pipe = connect(&path);
    pipe.write_all(b"in time").expect("write");
    pipe.read_exact(&mut [0]).expect("the rest is waiting");
    let mut clone = pipe.try_clone().expect("clone");
    clone.shutdown(Shutdown::Both).expect("hang up");
    for pipe in [&mut pipe, &mut clone] {
        let said = pipe.write(b"too late").map_err(|e| e.kind());
        assert_eq!(said, Err(ErrorKind::ConnectionAborted));
        let heard = pipe.read(&mut [0; 8]).map_err(|e| e.kind());
        assert_eq!(heard, Err(ErrorKind::ConnectionAborted));
    }
    drop((pipe, clone));
    assert_eq!(told.recv_timeout(LONG).as_deref(), Ok(&b"in time"[..]));
}

fn clear_existing(path: &Path) -> Result<(), i32> {
    run(clear_existing_socket(path))
}

/// The window keeps its end open until it reads. That must not stop the next daemon.
#[test]
fn when_the_daemon_ends_the_name_is_free() {
    let path = name("ends");
    let first = daemon(&path, false);
    let _never_reads = connect(&path);
    let mut pipe = connect(&path);
    drop(first);
    assert_eq!(pipe.read(&mut [0; 8]).expect("the end"), 0);
    let start = Instant::now();
    while clear_existing(&path) != Ok(()) {
        assert!(start.elapsed() < LONG, "the name is still taken");
    }
    let error = Pipe::connect(&path).err().expect("nobody");
    assert_eq!(error.kind(), ErrorKind::NotFound);
    let _next = daemon(&path, false);
    says_again(&path, "the next one\n");
}

#[test]
fn a_second_daemon_gives_up() {
    let path = name("second");
    let _daemon = daemon(&path, false);
    assert_eq!(clear_existing(&path), Err(3));
    assert!(run(async { UnixListener::bind(&path).is_err() }));
    says_again(&path, "the first goes on\n");
}

/// A pipe as another program would make it.
fn foreign(path: &Path, rights: &str) -> impl Sized + use<> {
    let rights = Rights::new(rights).expect("rights");
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: rights.as_ptr(),
        bInheritHandle: 0,
    };
    let runtime = runtime();
    let inside = runtime.enter();
    let mut options = ServerOptions::new();
    options.reject_remote_clients(false);
    let attributes = (&raw mut attributes).cast();
    // SAFETY: `attributes` and the rights in it live until the call returns.
    let pipe = unsafe { options.create_with_security_attributes_raw(path, attributes) };
    drop(inside);
    (pipe.expect("a pipe"), runtime)
}

/// The thief is an administrator here: only as one may the test give things away.
#[test]
fn a_stolen_name_gets_no_word() {
    let path = name("stolen");
    let user = pipe::user().expect("user");
    let _thief = foreign(&path, &format!("O:BAD:P(A;;GA;;;{user})"));
    let error = Pipe::connect(&path).err().expect("refused");
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    assert_eq!(
        error.to_string(),
        "another program has taken the control pipe"
    );
    assert!(run(async { UnixListener::bind(&path).is_err() }));
}

/// The way through the network, on the same computer.
#[test]
fn nobody_comes_in_through_the_network() {
    let user = pipe::user().expect("user");
    let open = |path: &Path| {
        let path = path.to_string_lossy().replace(r"\\.\", r"\\localhost\");
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path);
        file.map(drop)
    };
    let path = name("remote");
    let _daemon = daemon(&path, false);
    let error = open(&path).expect_err("refused");
    assert_eq!(error.kind(), ErrorKind::PermissionDenied, "{error}");
    // The same way does lead into a pipe that does not refuse it.
    let path = name("open-remote");
    let _open = foreign(&path, &format!("D:P(A;;GA;;;{user})"));
    open(&path).expect("open");
}

/// A program of the same user, but with "low integrity": a copy of this one.
#[test]
fn a_program_with_few_rights_is_refused_and_not_believed() {
    const ME: &str = "a_program_with_few_rights_is_refused_and_not_believed";
    let user = pipe::user().expect("user");
    if let Ok(ours) = std::env::var("DESKWEAVE_TEST_FEW_RIGHTS") {
        for (read, write) in [(true, false), (false, true), (true, true)] {
            let mut way = std::fs::OpenOptions::new();
            let error = way
                .read(read)
                .write(write)
                .open(&ours)
                .expect_err("refused");
            assert_eq!(error.kind(), ErrorKind::PermissionDenied, "{error}");
        }
        let rights = format!("O:{user}D:P(A;;GA;;;{user})");
        let _taken = foreign(Path::new(&format!("{ours}-taken")), &rights);
        println!("\nready");
        let _ = std::io::stdin().read(&mut [0]); // until the test ends
        return;
    }
    let copy =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("few-{}.exe", std::process::id()));
    std::fs::copy(std::env::current_exe().expect("this"), &copy).expect("copy");
    let mut icacls = Command::new("icacls");
    let lower = icacls
        .arg(&copy)
        .args(["/setintegritylevel", "low"])
        .output();
    assert!(lower.expect("icacls").status.success());

    let path = name("few");
    let _daemon = daemon(&path, false);
    let mut program = Command::new(&copy);
    let program = program.args(["--exact", ME, "--nocapture"]);
    let program = program.env("DESKWEAVE_TEST_FEW_RIGHTS", &path);
    let mut program = program
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("start");
    let mut lines = BufReader::new(program.stdout.take().expect("stdout")).lines();
    let is_ready = lines.any(|line| line.is_ok_and(|line| line == "ready"));
    let taken = format!("{}-taken", path.display());
    let believed = Pipe::connect(taken).err().map(|e| e.kind());
    drop(program.stdin.take());
    let ended = program.wait().expect("wait");
    std::fs::remove_file(&copy).expect("remove");
    assert!(is_ready && ended.success(), "it did get in");
    assert_eq!(believed, Some(ErrorKind::PermissionDenied));
}

/// As with `deskweave stop`: the answer waits for a client that is slow.
#[test]
fn the_last_answer_arrives_after_the_daemon_is_gone() {
    let path = name("last");
    let mut pipe = run(async {
        let mut listener = UnixListener::bind(&path).expect("bind");
        let pipe = connect(&path);
        let (mut stream, ()) = listener.accept().await.expect("accept");
        stream.write_all(&[b'x'; 10_000]).await.expect("write");
        pipe
    });
    let mut all = Vec::new();
    pipe.read_to_end(&mut all).expect("read");
    assert_eq!(all.len(), 10_000);
}

/// `DESKWEAVE_TEST_USER` is `name:password` of a second user, whom CI makes. Without one, nothing is
/// tested.
#[test]
fn another_user_is_refused() {
    let Ok(other) = std::env::var("DESKWEAVE_TEST_USER") else {
        eprintln!("no second user, nothing tested");
        return;
    };
    let (user, password) = other.split_once(':').expect("name:password");
    // 5: refused in every way. 0: there is a way in.
    let tries = |path: &Path| {
        let name = path.file_name().expect("a name").to_string_lossy();
        let open = format!(
            "foreach (`$way in 'In', 'Out', 'InOut') {{ try {{ \
             [IO.Pipes.NamedPipeClientStream]::new('.', '{name}', `$way).Connect(3000); exit 0 }} \
             catch [UnauthorizedAccessException] {{ }} catch {{ exit 9 }} }} exit 5"
        );
        let start = format!(
            "$p = ConvertTo-SecureString '{password}' -AsPlainText -Force; \
             $c = [pscredential]::new('{user}', $p); \
             $r = Start-Process powershell -Credential $c -WorkingDirectory C:\\ -PassThru \
             -WindowStyle Hidden -ArgumentList '-NoProfile', '-Command', \"{open}\"; \
             $h = $r.Handle; if (!$r.WaitForExit(60000)) {{ exit 8 }}; exit $r.ExitCode"
        );
        let mut command = Command::new("pwsh");
        let status = command.args(["-NoProfile", "-Command", &start]).status();
        status.expect("pwsh").code()
    };
    let path = name("ours");
    let _daemon = daemon(&path, false);
    assert_eq!(tries(&path), Some(5));
    // The same try does get into a pipe for everybody.
    let path = name("everybody");
    let _open = foreign(&path, "D:P(A;;GA;;;WD)");
    assert_eq!(tries(&path), Some(0));
}
