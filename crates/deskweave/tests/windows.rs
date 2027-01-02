// SPDX-License-Identifier: GPL-3.0-only

//! What only Windows does in its own way. The rest is in the tests of all systems.
#![cfg(windows)]

mod common;
#[path = "../src/windows_pipe.rs"]
mod windows_pipe;

use std::net::{Ipv4Addr, SocketAddrV4};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use common::{DAEMON_BIN, DaemonGuard, DaemonOptions, free_ports, read_mode, wait_until};
use socket2::{Domain, Socket, Type};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use windows_pipe::{UnixListener, clear_existing_socket};
use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, GenerateConsoleCtrlEvent};
use windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP;

/// Longer than anything here takes. A test that waits so long has failed.
const LONG: Duration = Duration::from_secs(20);

#[test]
fn nobody_else_can_read_key_and_settings() {
    // Everybody may read what is made here, if nobody says no.
    let tmp = DaemonGuard::new_temp();
    let mut icacls = Command::new("icacls");
    icacls
        .arg(tmp.path())
        .args(["/grant", "*S-1-1-0:(OI)(CI)R"]);
    assert!(common::output(&mut icacls).status.success());
    let daemon = DaemonGuard::start_in(tmp, DaemonOptions::default());
    for (folder, files) in [
        (&daemon.runtime_dir, &[][..]),
        (&daemon.data_dir.join("identity"), &["key.pem", "cert.pem"]),
        (&daemon.data_dir.join("trusted"), &[]),
    ] {
        assert_eq!(read_mode(folder), 0o700);
        for file in files {
            assert_eq!(read_mode(&folder.join(file)), 0o600);
        }
    }
    // The helper wrote this one before the daemon started, with the rights of any file.
    let words = ["feature", "off", "mdns"];
    let changed = daemon.run_cli(&words);
    assert!(changed.status.success(), "{changed:?}");
    assert_eq!(read_mode(&daemon.config_dir.join("config.json")), 0o600);
}

/// A file beside the program that is called like a library of Windows is never taken. All those here lack what is wanted.
#[test]
fn libraries_come_only_from_windows() {
    let beside = DaemonGuard::new_temp();
    let (program, wrong) = (
        beside.path().join("deskweaved.exe"),
        beside.path().join("wrong"),
    );
    std::fs::copy(DAEMON_BIN, &program).expect("a copy of the service");
    let windows =
        Path::new(&std::env::var_os("SystemRoot").expect("Windows has one")).join("System32");
    std::fs::copy(windows.join("version.dll"), &wrong).expect("a library with little in it");
    for file in std::fs::read_dir(windows).expect("the libraries of Windows") {
        let name = file.expect("a file").file_name();
        let kind = Path::new(&name)
            .extension()
            .map(|kind| kind.to_ascii_lowercase());
        if kind.is_some_and(|kind| kind == "dll" || kind == "drv") {
            std::fs::copy(&wrong, beside.path().join(name)).expect("a wrong library");
        }
    }
    let daemon = DaemonGuard::start(DaemonOptions {
        program: Some(program),
        ..DaemonOptions::default()
    });
    assert!(daemon.run_cli(&["status"]).status.success());
}

/// Windows lets a program take over a port that is in use, if the first one does not forbid it.
#[test]
fn nobody_can_take_the_port_over() {
    let daemon = DaemonGuard::start(DaemonOptions::default());
    for ip in [Ipv4Addr::UNSPECIFIED, Ipv4Addr::LOCALHOST] {
        let thief = Socket::new(Domain::IPV4, Type::STREAM, None).expect("socket");
        thief.set_reuse_address(true).expect("reuse");
        let address = SocketAddrV4::new(ip, daemon.tcp_port);
        assert!(thief.bind(&address.into()).is_err(), "{address}");
    }
}

/// For a daemon that this file starts itself.
fn with_folders<'a>(command: &'a mut Command, folder: &Path) -> &'a mut Command {
    common::own_home(command, folder);
    for name in ["RUNTIME", "CONFIG", "DATA"] {
        command.env(format!("DESKWEAVE_{name}_DIR"), folder.join(name));
    }
    for name in ["TCP", "UDP", "MDNS"] {
        command.env(format!("DESKWEAVE_{name}_PORT"), "0");
    }
    command.env("DESKWEAVE_DISCOVERY_TARGETS", "")
}

#[test]
fn it_ends_cleanly_at_ctrl_break() {
    let tmp = DaemonGuard::new_temp();
    let log = common::log_file(&tmp);
    let mut command = Command::new(DAEMON_BIN);
    let command = with_folders(&mut command, tmp.path())
        .stderr(log.try_clone().expect("the log twice"))
        .creation_flags(CREATE_NEW_PROCESS_GROUP);
    let mut child = common::spawn(command);
    common::ready_line(&mut child, &log);
    // SAFETY: Only a number goes in: the group of the new process.
    let is_asked = unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, child.id()) } != 0;
    let end = Instant::now() + LONG;
    while is_asked && Instant::now() < end && child.try_wait().expect("look").is_none() {
        thread::sleep(Duration::from_millis(25));
    }
    let _ = child.kill(); // if it still runs
    assert_eq!(child.wait().expect("wait").code(), Some(0));
    assert!(common::whole_log(&log).contains("stopped"));
}

/// `conhost --headless` is the console of a terminal program. When its input ends, the terminal is gone.
#[test]
fn it_ends_cleanly_when_its_console_is_closed() {
    let tmp = DaemonGuard::new_temp();
    let log = tmp.path().join("the log");
    let quoted = |path: &Path| format!("\"{}\"", path.display()); // for folders with a space
    let mut command = Command::new("conhost.exe");
    let command = with_folders(&mut command, tmp.path())
        .env("PROGRAM", quoted(Path::new(DAEMON_BIN)))
        .env("LOG", quoted(&log))
        .args(["--headless", "cmd", "/c", "%PROGRAM% 2>%LOG%"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null());
    let mut console = common::spawn(command);
    let says = |word: &str| {
        let end = Instant::now() + LONG;
        let is_there = || std::fs::read_to_string(&log).is_ok_and(|log| log.contains(word));
        while !is_there() && Instant::now() < end {
            thread::sleep(Duration::from_millis(25));
        }
        is_there()
    };
    let is_ready = says("ready socket=");
    drop(console.stdin.take());
    let has_stopped = is_ready && says("stopped");
    let _ = console.kill(); // if it still runs
    let _ = console.wait();
    assert!(has_stopped, "ready: {is_ready}");
}

/// A daemon that needs a moment for its end, and gives nobody a new end of its pipe meanwhile.
#[test]
fn stop_waits_until_the_pipe_is_gone() {
    let tmp = DaemonGuard::new_temp();
    let pipe = deskweave_core::paths::socket_in(&tmp.path().join("RUNTIME"));
    let is_gone = Arc::new(AtomicBool::new(false));
    let (ready, is_ready) = mpsc::channel();
    let gone = Arc::clone(&is_gone);
    let daemon = thread::spawn(move || {
        let mut runtime = tokio::runtime::Builder::new_current_thread();
        let runtime = runtime.enable_all().build().expect("runtime");
        runtime.block_on(async {
            clear_existing_socket(&pipe).await.expect("nobody there");
            let mut listener = UnixListener::bind(&pipe).expect("bind");
            ready.send(()).expect("the test waits");
            let (end, ()) = listener.accept().await.expect("accept");
            let (reader, mut writer) = tokio::io::split(end);
            let mut line = String::new();
            let mut reader = tokio::io::BufReader::new(reader);
            reader.read_line(&mut line).await.expect("a question");
            let question: serde_json::Value = serde_json::from_str(&line).expect("JSON");
            let answer = serde_json::json!({"id": question["id"], "ok": true, "result": {}});
            let answer = format!("{answer}\n");
            writer.write_all(answer.as_bytes()).await.expect("answer");
            tokio::time::sleep(Duration::from_secs(1)).await;
            gone.store(true, Ordering::SeqCst);
        });
    });
    is_ready.recv_timeout(LONG).expect("a pipe");
    let mut stop = Command::new(common::CLI_BIN);
    let said = common::output(with_folders(&mut stop, tmp.path()).arg("stop"));
    assert!(is_gone.load(Ordering::SeqCst), "too early: {said:?}");
    assert!(said.status.success(), "{said:?}");
    daemon.join().expect("the daemon");
}

/// So the window starts it. A second one, which ends at once, does not touch what the first one wrote.
#[test]
fn when_nobody_listens_it_writes_a_log() {
    let tmp = DaemonGuard::new_temp();
    let log = tmp.path().join("DATA").join("deskweaved.log");
    let said = || std::fs::read_to_string(&log).unwrap_or_default();
    let start = || {
        let mut command = Command::new(DAEMON_BIN);
        let command = with_folders(&mut command, tmp.path());
        common::spawn(command.stdout(Stdio::null()).stderr(Stdio::null()))
    };
    let mut last = String::new();
    for _ in 0..2 {
        let mut first = start();
        let is_ready = wait_for(|| said().contains(&format!(" pid={} ", first.id())));
        let before = said();
        let mut second = start();
        let gives_up = wait_for(|| second.try_wait().expect("look").is_some());
        let after = said();
        let mut stop = Command::new(common::CLI_BIN);
        let stop = common::output(with_folders(&mut stop, tmp.path()).arg("stop"));
        for child in [&mut second, &mut first] {
            wait_for(|| child.try_wait().expect("look").is_some());
            let _ = child.kill(); // if it still runs
            let _ = child.wait();
        }
        assert!(is_ready && gives_up && stop.status.success(), "{stop:?}");
        assert!(after.starts_with(&before), "{before} became {after}");
        // The second time, too: it is new at each start.
        assert_eq!(said().matches("ready socket=").count(), 1);
        assert!(said().contains("stopped"));
        assert_eq!(read_mode(&log), 0o600);
        // Why the last one ended can still be read.
        let old = std::fs::read_to_string(log.with_file_name("deskweaved.old.log"));
        assert_eq!(old.unwrap_or_default(), last);
        last = said();
    }
}

/// Whether it comes true, in time.
fn wait_for(mut is_so: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + LONG;
    while Instant::now() < end {
        if is_so() {
            return true;
        }
        thread::sleep(Duration::from_millis(25));
    }
    false
}

/// Nothing is left over that keeps the next one from starting.
#[test]
fn after_a_crash_the_next_one_starts() {
    let port = free_ports(1);
    let options = || DaemonOptions {
        tcp_port: port.to_string(),
        ..DaemonOptions::default()
    };
    let mut first = DaemonGuard::start(options());
    first.crash();
    let again = first.again(options());
    assert_eq!(again.device_id, first.device_id);
}

/// An address comes and goes on the loopback adapter. Only an administrator may do that, so only CI
/// does: `DESKWEAVE_TEST_ADMIN=1`.
#[test]
fn a_change_of_the_network_is_noticed() {
    if std::env::var_os("DESKWEAVE_TEST_ADMIN").is_none() {
        eprintln!("no administrator, nothing tested");
        return;
    }
    let daemon = DaemonGuard::start(DaemonOptions {
        hears_network: true,
        ..DaemonOptions::default()
    });
    let shown = || {
        let status = daemon.run_cli(&["status"]).stdout;
        String::from_utf8_lossy(&status).contains("10.77.7.1")
    };
    let netsh = |words: &str| {
        let words = format!("interface ipv4 {words}");
        let done = common::output(Command::new("netsh").args(words.split(' ')).arg("name=1"));
        let done = String::from_utf8_lossy(&done.stdout).trim().to_owned();
        assert!(done.is_empty() || done == "Ok.", "{done}");
    };
    assert!(!shown());
    netsh("add address address=10.77.7.1 mask=255.255.255.255");
    wait_until("the new address", shown);
    netsh("delete address address=10.77.7.1");
    wait_until("the address goes", || !shown());
}
