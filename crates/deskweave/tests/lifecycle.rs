// SPDX-License-Identifier: GPL-3.0-only

mod common;

use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Write};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::Duration;

use deskweave_core::ipc::{self, ErrorCode};
use deskweave_core::paths;
#[cfg(windows)]
use deskweave_core::pipe::Pipe as UnixStream;
use serde_json::Value;
use tempfile::TempDir;

const DAEMON_BIN: &str = env!("CARGO_BIN_EXE_deskweaved");
const CLI_BIN: &str = env!("CARGO_BIN_EXE_deskweave");

struct DaemonGuard {
    child: Option<Child>,
    #[cfg_attr(windows, expect(dead_code))] // read by tests of Unix only
    log: fs::File,
    _tmp: TempDir,
    runtime_dir: PathBuf,
}

impl DaemonGuard {
    fn new_temp() -> TempDir {
        tempfile::Builder::new()
            .prefix("dw")
            .tempdir_in(common::TMP.as_path())
            .expect("create temp runtime dir")
    }

    fn start_in(tmp: TempDir) -> Self {
        // Disable mDNS and the icon: see below.
        // No test uses the real mDNS port: the daemon that budget.sh measures may run beside it.
        Self::start_with(tmp, "{\"mdns\":false,\"icon\":false}")
    }

    fn start_with(tmp: TempDir, config: &str) -> Self {
        let runtime_dir = tmp.path().join("runtime");
        let config_dir = tmp.path().join("config");
        let data_dir = tmp.path().join("data");
        fs::create_dir_all(&config_dir).expect("create config dir");
        fs::write(config_dir.join("config.json"), config).expect("write config.json");
        let log = common::log_file(&tmp);
        let mut child = common::own_home(&mut Command::new(DAEMON_BIN), tmp.path())
            .env("DESKWEAVE_RUNTIME_DIR", &runtime_dir)
            .env("DESKWEAVE_CONFIG_DIR", &config_dir)
            .env("DESKWEAVE_DATA_DIR", &data_dir)
            // For a config.json that does not count: no real mDNS, and no icon on a real desktop.
            .env("DESKWEAVE_MDNS_PORT", "0")
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
            .env("DESKWEAVE_TCP_PORT", "0")
            .env("DESKWEAVE_UDP_PORT", "0")
            .env("DESKWEAVE_DISCOVERY_TARGETS", "")
            .env("DESKWEAVE_LOG", "info")
            .env("DESKWEAVE_TEST_NO_CLIPBOARD", "1")
            .stdout(Stdio::piped())
            .stderr(log.try_clone().expect("the log twice"))
            .spawn()
            .expect("spawn deskweaved");

        common::ready_line(&mut child, &log);
        Self {
            child: Some(child),
            log,
            _tmp: tmp,
            runtime_dir,
        }
    }

    fn start() -> Self {
        Self::start_in(Self::new_temp())
    }

    fn pid(&self) -> u32 {
        self.child.as_ref().expect("child still owned").id()
    }

    fn socket_path(&self) -> PathBuf {
        paths::socket_in(&self.runtime_dir)
    }

    #[cfg(unix)]
    fn stderr_text(&self) -> String {
        common::whole_log(&self.log)
    }

    fn wait_exit(&mut self) -> ExitStatus {
        let mut child = self.child.take().expect("child still owned");
        child.wait().expect("wait for deskweaved")
    }

    fn run_cli(&self, args: &[&str]) -> std::process::Output {
        Command::new(CLI_BIN)
            .args(args)
            .env("DESKWEAVE_RUNTIME_DIR", &self.runtime_dir)
            .output()
            .expect("run deskweave")
    }
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[test]
fn status_and_status_json() {
    let daemon = DaemonGuard::start();
    let pid = daemon.pid();

    let out = daemon.run_cli(&["status"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).expect("utf8 stdout");
    let first_line = stdout.lines().next().expect("status first line");
    let expected_prefix = format!("deskweaved {VERSION} is running (pid {pid}, up ");
    assert!(
        first_line.starts_with(&expected_prefix) && first_line.ends_with(" s)"),
        "unexpected status output: {stdout:?}"
    );
    let second_line = stdout.lines().nth(1).expect("status second line");
    assert!(
        second_line.starts_with("device ") && second_line.ends_with(", udp off, mdns off"),
        "unexpected status second line: {second_line:?}"
    );
    let third_line = stdout.lines().nth(2).expect("status third line");
    assert!(
        third_line.starts_with("addresses: "),
        "unexpected status third line: {third_line:?}"
    );

    let out = daemon.run_cli(&["status", "--json"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json_line = String::from_utf8(out.stdout).expect("utf8 json");
    let val: Value = serde_json::from_str(json_line.trim()).expect("valid json");
    assert_eq!(val["version"], VERSION);
    assert_eq!(val["ipc"], 4);
    assert_eq!(val["pid"], pid);
    assert!(val["uptime_ms"].is_u64());
}

/// Both ways to start a daemon in a test. The test of the menus is in `files.rs`.
#[test]
fn a_daemon_of_a_test_never_writes_into_a_real_home() {
    let own = DaemonGuard::start();
    let shared = common::DaemonGuard::start(common::DaemonOptions::default());
    if cfg!(feature = "files") {
        for (out, home) in [
            (own.run_cli(&["files"]), own._tmp.path()),
            (shared.run_cli(&["files"]), shared.tmp.path()),
        ] {
            let text = String::from_utf8_lossy(&out.stdout);
            let folder = format!("folder:  {}", home.join("Downloads").display());
            assert!(text.lines().any(|line| line == folder), "{text}");
        }
    }
    #[cfg(target_os = "linux")]
    folders_of_linux(&own, &shared);
}

#[cfg(target_os = "linux")]
fn folders_of_linux(own: &DaemonGuard, shared: &common::DaemonGuard) {
    assert!(shared.run_cli(&["login", "on"]).status.success());
    for (pid, home) in [
        (own.pid(), own._tmp.path()),
        (shared.pid().expect("it runs"), shared.tmp.path()),
    ] {
        let all = fs::read(format!("/proc/{pid}/environ")).expect("read");
        let all = String::from_utf8_lossy(&all);
        for name in ["HOME=", "XDG_CONFIG_HOME=", "XDG_DATA_HOME="] {
            let folder = all.split('\0').find_map(|v| v.strip_prefix(name));
            let is_ours = folder.is_some_and(|f| std::path::Path::new(f).starts_with(home));
            assert!(is_ours, "{name}{folder:?}");
        }
    }
    let entry = shared
        .tmp
        .path()
        .join(".config/autostart/deskweave.desktop");
    assert!(entry.exists());
}

#[test]
fn second_daemon_exits_3_and_first_stays_alive() {
    let daemon = DaemonGuard::start();

    let mut second = Command::new(DAEMON_BIN);
    let out = common::own_home(&mut second, daemon._tmp.path())
        .env("DESKWEAVE_RUNTIME_DIR", &daemon.runtime_dir)
        .env("DESKWEAVE_CONFIG_DIR", daemon._tmp.path().join("config"))
        .env("DESKWEAVE_DATA_DIR", daemon._tmp.path().join("data"))
        .env("DESKWEAVE_TCP_PORT", "0")
        .env("DESKWEAVE_UDP_PORT", "0")
        .env("DESKWEAVE_DISCOVERY_TARGETS", "")
        .env("DESKWEAVE_LOG", "info")
        .output()
        .expect("spawn second deskweaved");
    assert_eq!(out.status.code(), Some(3));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("deskweaved is already running"),
        "unexpected stderr: {stderr}"
    );

    // The disk behind the log is full, and there is a word to complain about: that is no reason to end.
    #[cfg(target_os = "linux")]
    {
        let full = fs::OpenOptions::new().write(true).open("/dev/full");
        let ended = second
            .env("DESKWEAVE_LOG", "info,deskweave=loud")
            .stderr(full.expect("open"))
            .status()
            .expect("spawn it again");
        assert_eq!(ended.code(), Some(3));
    }

    let status_out = daemon.run_cli(&["status"]);
    assert!(status_out.status.success());
}

#[test]
fn stop_command_stops_daemon_and_removes_socket() {
    let mut daemon = DaemonGuard::start();
    let sock = daemon.socket_path();

    let out = daemon.run_cli(&["stop"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "stopped");

    let status = daemon.wait_exit();
    assert_eq!(status.code(), Some(0));
    assert!(!sock.exists(), "ctl.sock should be removed after stop");
}

#[cfg(unix)]
#[test]
fn sigterm_and_sigint_stop_cleanly() {
    for sig in ["-TERM", "-INT"] {
        let mut daemon = DaemonGuard::start();
        let sock = daemon.socket_path();
        let pid = daemon.pid().to_string();

        let kill_status = Command::new("kill")
            .args([sig, &pid])
            .status()
            .expect("invoke kill");
        assert!(kill_status.success(), "kill {sig} {pid} failed");

        let status = daemon.wait_exit();
        assert_eq!(status.code(), Some(0), "expected exit 0 on {sig}");
        assert!(!sock.exists(), "ctl.sock should be removed after {sig}");
    }
}

#[cfg(unix)]
#[test]
fn stale_regular_file_socket_is_removed() {
    let tmp = DaemonGuard::new_temp();
    let rt = tmp.path().join("runtime");
    fs::create_dir_all(&rt).expect("create runtime dir");
    let sock = rt.join("ctl.sock");
    fs::write(&sock, b"not a socket").expect("create stale file");

    let daemon = DaemonGuard::start_in(tmp);
    let logs = daemon.stderr_text();
    assert!(
        logs.contains("removing stale socket"),
        "expected stale socket warning, got:\n{logs}"
    );

    let out = daemon.run_cli(&["status"]);
    assert!(out.status.success());
}

#[cfg(unix)]
#[test]
fn runtime_dir_and_socket_permissions() {
    let daemon = DaemonGuard::start();
    let dir_mode = fs::metadata(&daemon.runtime_dir)
        .expect("stat runtime dir")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(
        dir_mode, 0o700,
        "expected runtime dir mode 0700, got {dir_mode:o}"
    );

    let sock_mode = fs::metadata(daemon.socket_path())
        .expect("stat socket")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(
        sock_mode, 0o600,
        "expected socket mode 0600, got {sock_mode:o}"
    );
}

#[test]
fn status_when_not_running() {
    let tmp = DaemonGuard::new_temp();
    let out = Command::new(CLI_BIN)
        .arg("status")
        .env("DESKWEAVE_RUNTIME_DIR", tmp.path())
        .output()
        .expect("run deskweave status");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr).trim(),
        "deskweaved is not running"
    );
}

#[test]
fn multiple_requests_and_errors_on_one_connection() {
    let daemon = DaemonGuard::start();
    let mut stream = UnixStream::connect(daemon.socket_path()).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("set read timeout");

    let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
    let mut line = String::new();

    // 1. Unknown command
    stream
        .write_all(b"{\"id\":1,\"cmd\":\"frob\"}\n")
        .expect("write frob");
    line.clear();
    reader.read_line(&mut line).expect("read frob resp");
    let r1 = ipc::decode_response(line.as_bytes()).expect("decode r1");
    assert_eq!(r1.id, 1);
    assert!(!r1.ok);
    assert_eq!(r1.error.expect("err body").code, ErrorCode::UnknownCmd);

    // 2. Invalid JSON
    stream.write_all(b"not json\n").expect("write invalid");
    line.clear();
    reader.read_line(&mut line).expect("read invalid resp");
    let r2 = ipc::decode_response(line.as_bytes()).expect("decode r2");
    assert_eq!(r2.id, 0);
    assert!(!r2.ok);
    assert_eq!(r2.error.expect("err body").code, ErrorCode::BadRequest);

    // 3. Valid status
    stream
        .write_all(b"{\"id\":2,\"cmd\":\"status\"}\n")
        .expect("write status");
    line.clear();
    reader.read_line(&mut line).expect("read status resp");
    let r3 = ipc::decode_response(line.as_bytes()).expect("decode r3");
    assert_eq!(r3.id, 2);
    assert!(r3.ok);
    assert_eq!(r3.result.expect("result")["ipc"], 4);
}

#[test]
fn oversized_line_gets_too_large_and_closes() {
    let daemon = DaemonGuard::start();
    let mut stream = UnixStream::connect(daemon.socket_path()).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("set read timeout");

    let mut payload = vec![b'a'; ipc::MAX_LINE + 5000];
    payload.push(b'\n');
    let _ = stream.write_all(&payload);

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let n = reader.read_line(&mut line).expect("read too_large resp");
    assert!(n > 0, "expected too_large response");
    let resp = ipc::decode_response(line.as_bytes()).expect("decode too_large");
    assert_eq!(resp.id, 0);
    assert!(!resp.ok);
    assert_eq!(resp.error.expect("err body").code, ErrorCode::TooLarge);

    line.clear();
    // Linux says "reset" if the daemon had not read everything when it hung up.
    let closed = match reader.read_line(&mut line) {
        Ok(n) => n == 0,
        Err(e) => e.kind() == ErrorKind::ConnectionReset,
    };
    assert!(closed, "connection should be closed after too_large");
}

#[test]
fn damaged_settings_are_told_and_stay() {
    let bad = "{\"deviceName\": \"Desk\",";
    let daemon = DaemonGuard::start_with(DaemonGuard::new_temp(), bad);
    let file = daemon._tmp.path().join("config").join("config.json");
    let status = daemon.run_cli(&["status"]);
    assert!(status.status.success());
    let text = String::from_utf8_lossy(&status.stdout);
    assert!(
        text.contains(&format!("saved: {}\n", file.display())),
        "{text}"
    );
    let refuses = |daemon: &DaemonGuard, file: &PathBuf, stays: &str| {
        // The smallest build has nothing to change by a command.
        if !cfg!(feature = "files") {
            return;
        }
        let folder = daemon._tmp.path().to_str().expect("UTF-8");
        let change = daemon.run_cli(&["files", "folder", folder]);
        let text = String::from_utf8_lossy(&change.stderr);
        assert!(!change.status.success(), "{change:?}");
        assert!(text.contains("then start Weave again"), "{text}");
        assert_eq!(fs::read_to_string(file).expect("read"), stays);
    };
    refuses(&daemon, &file, bad);
    // Repaired meanwhile: this daemon still does not know what is in it.
    let good = r#"{"files": {"receive": true, "folder": "/chosen"}}"#;
    fs::write(&file, good).expect("write");
    refuses(&daemon, &file, good);
    // Turning everything off must always work, with a warning.
    let pause = daemon.run_cli(&["pause", "on"]);
    assert!(pause.status.success(), "{pause:?}");
    let text = [pause.stdout, pause.stderr].concat();
    let text = String::from_utf8_lossy(&text);
    assert!(text.contains("could not be read when"), "{text}");
    assert_eq!(fs::read_to_string(&file).expect("read"), good);

    // Whole JSON, but one value of the wrong kind.
    let odd = r#"{"mdns": "no", "files": {"receive": true, "folder": "/chosen"}}"#;
    let daemon = DaemonGuard::start_with(DaemonGuard::new_temp(), odd);
    let file = daemon._tmp.path().join("config").join("config.json");
    refuses(&daemon, &file, odd);

    let whole = DaemonGuard::start();
    let text = whole.run_cli(&["status"]).stdout;
    assert!(!String::from_utf8_lossy(&text).contains("repair"));
}

#[test]
fn cli_and_daemon_version_and_bad_args() {
    let out = Command::new(DAEMON_BIN)
        .arg("--version")
        .output()
        .expect("deskweaved --version");
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("deskweaved {VERSION}")
    );

    let out = Command::new(CLI_BIN)
        .arg("--version")
        .output()
        .expect("deskweave --version");
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("deskweave {VERSION}")
    );

    let out = Command::new(DAEMON_BIN)
        .arg("--bogus")
        .output()
        .expect("deskweaved --bogus");
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown argument '--bogus'"));

    let out = Command::new(CLI_BIN)
        .arg("bogus")
        .output()
        .expect("deskweave bogus");
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown command 'bogus'"));

    for (args, says) in [
        (&["pause", "maybe"][..], "'pause' does not take 'maybe'"),
        (&["login", "maybe"], "'login' does not take 'maybe'"),
        (&["status", "extra"], "'status' does not take 'extra'"),
        (&["devices", "-j"], "'devices' does not take '-j'"),
        (&["files", "foo"], "'files' does not take 'foo'"),
    ] {
        let out = Command::new(CLI_BIN).args(args).output().expect("run");
        assert_eq!(out.status.code(), Some(2));
        let text = String::from_utf8_lossy(&out.stderr);
        // And how it goes, for this command only.
        let usage = text.contains(&format!("\n  {} ", args[0]));
        assert!(
            text.contains(says) && usage && !text.contains("\n  accept"),
            "{text}"
        );
    }

    for args in [&["pai", "x"][..], &[""]] {
        let out = Command::new(CLI_BIN).args(args).output().expect("run");
        assert_eq!(out.status.code(), Some(2));
        let says = format!("unknown command '{}'", args[0]);
        assert!(String::from_utf8_lossy(&out.stderr).contains(&says));
    }

    let args = ["notifications", "dismiss", "x"];
    let out = Command::new(CLI_BIN).args(args).output().expect("run");
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("'x' is not a number"));

    let out = Command::new(CLI_BIN).output().expect("deskweave no args");
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("Usage: deskweave"));
}

#[cfg(target_os = "linux")]
#[test]
fn both_programs_exit_2_without_runtime_dir_env() {
    for (program, args) in [(DAEMON_BIN, &[][..]), (CLI_BIN, &["status"])] {
        let out = Command::new(program)
            .args(args)
            .env_remove("XDG_RUNTIME_DIR")
            .env_remove("DESKWEAVE_RUNTIME_DIR")
            .output()
            .expect("run without runtime env");
        assert_eq!(out.status.code(), Some(2), "{program}");
    }
}
