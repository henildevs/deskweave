// SPDX-License-Identifier: GPL-3.0-only

#![allow(dead_code)] // Shared across multiple integration test binaries; each uses a subset.

#[cfg(all(target_os = "linux", any(feature = "notifications", feature = "icon")))]
pub mod desktop;
#[cfg(all(target_os = "linux", feature = "icon"))]
pub mod panel;
pub mod peer;
pub mod watcher;

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, UdpSocket};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use deskweave::features;
use deskweave::packet::Capabilities;
use deskweave::trust::TrustedDevice;
use deskweave_core::ipc::{self, Request, Response};
use serde_json::{Map, Value};
use tempfile::TempDir;

pub const DAEMON_BIN: &str = env!("CARGO_BIN_EXE_deskweaved");
pub const CLI_BIN: &str = env!("CARGO_BIN_EXE_deskweave");
pub const READY_TIMEOUT: Duration = Duration::from_secs(5);
/// Long, because it only matters when a test fails, or on a slow computer.
pub const WAIT_TIMEOUT: Duration = Duration::from_secs(10);

/// How much of a daemon's log a failed test shows.
const LOG_LINES: usize = 60;

pub struct DaemonOptions {
    pub tcp_port: String,
    pub udp_port: String,
    pub discovery_targets: String,
    pub discovery_targets_unset: bool,
    pub mdns: bool,
    pub mdns_port: Option<u16>,
    /// The icon in the panel. Off, so that its pop-ups are not in the way of other tests.
    pub icon: bool,
    pub log_filter: Option<String>,
    pub test_mode: bool,
    pub pair_timeout_ms: Option<u64>,
    pub payload_port_min: Option<u16>,
    pub payload_port_max: Option<u16>,
    pub payload_timeout_ms: Option<u64>,
    /// Another copy of the daemon.
    pub program: Option<PathBuf>,
    /// More variables for the daemon.
    pub env: Vec<(&'static str, String)>,
    pub device_name: Option<String>,
    pub wayland_display: Option<String>,
    /// The X display that this daemon uses, and no Wayland.
    pub x_display: Option<String>,
    /// The policy file. Its folder must be the test's own.
    pub policy: Option<PathBuf>,
    /// What the helpers allow each device that they pair, as for `deskweave allow`.
    pub allow: &'static [&'static str],
}

impl Default for DaemonOptions {
    fn default() -> Self {
        Self {
            tcp_port: "0".to_owned(),
            udp_port: "0".to_owned(),
            discovery_targets: String::new(),
            discovery_targets_unset: false,
            // PLAN-QUESTION: Keep mDNS off by default in shared test helpers so existing tests
            // never bind port 5353 or collide with the parallel budget.sh run.
            mdns: false,
            mdns_port: None,
            icon: false,
            log_filter: None,
            test_mode: true,
            pair_timeout_ms: None,
            payload_port_min: None,
            payload_port_max: None,
            payload_timeout_ms: None,
            program: None,
            env: Vec::new(),
            device_name: None,
            wayland_display: None,
            x_display: None,
            policy: None,
            allow: &[],
        }
    }
}

pub struct DaemonGuard {
    child: Option<Child>,
    stderr_lines: Arc<Mutex<Vec<String>>>,
    stderr_thread: Option<thread::JoinHandle<()>>,
    pub tmp: TempDir,
    pub runtime_dir: PathBuf,
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub device_id: String,
    pub tcp_port: u16,
    pub udp_port: u16,
    pub allow: &'static [&'static str],
}

impl DaemonGuard {
    pub fn new_temp() -> TempDir {
        tempfile::Builder::new()
            .prefix("dw")
            .tempdir_in("/tmp")
            .expect("create temp dir")
    }

    pub fn start(opts: DaemonOptions) -> Self {
        Self::start_in(Self::new_temp(), opts)
    }

    pub fn start_with_dirs(
        tmp: TempDir,
        opts: DaemonOptions,
        config_dir: PathBuf,
        data_dir: PathBuf,
        runtime_dir: PathBuf,
    ) -> Self {
        // A daemon that starts again keeps its settings.
        let file = config_dir.join("config.json");
        if (opts.device_name.is_some() || !opts.mdns) && !file.exists() {
            fs::create_dir_all(&config_dir).expect("create config dir");
            let mut body = serde_json::Map::new();
            if let Some(name) = opts.device_name {
                body.insert("deviceName".to_owned(), serde_json::json!(name));
            }
            if !opts.mdns {
                body.insert("mdns".to_owned(), serde_json::json!(false));
            }
            if !opts.icon {
                body.insert("icon".to_owned(), serde_json::json!(false));
            }
            let body = serde_json::to_vec(&body).expect("serialize config");
            fs::write(file, body).expect("write config.json");
        }

        let log_filter = opts.log_filter.as_deref().unwrap_or("debug");
        let mut cmd = Command::new(opts.program.unwrap_or_else(|| DAEMON_BIN.into()));
        cmd.env("DESKWEAVE_RUNTIME_DIR", &runtime_dir)
            .env("DESKWEAVE_CONFIG_DIR", &config_dir)
            .env("DESKWEAVE_DATA_DIR", &data_dir)
            .env("DESKWEAVE_TCP_PORT", &opts.tcp_port)
            .env("DESKWEAVE_UDP_PORT", &opts.udp_port)
            .env("DESKWEAVE_LOG", log_filter)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        // Nor their files: received ones go to a Downloads folder below the test's own home.
        cmd.env("HOME", tmp.path())
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_DATA_HOME");
        // Never the desktop of whoever runs the tests: its clipboard, its screen, or its session
        // bus, where receiving input opens a permission window.
        cmd.env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
            .env_remove("XDG_SESSION_TYPE");
        if ["DESKWEAVE_TEST_CLIPBOARD", "DESKWEAVE_TEST_KVM"]
            .iter()
            .all(|test| std::env::var_os(test).is_none())
        {
            cmd.env_remove("DISPLAY").env_remove("WAYLAND_DISPLAY");
            cmd.env("DESKWEAVE_TEST_NO_CLIPBOARD", "1");
        }

        if opts.discovery_targets_unset {
            cmd.env_remove("DESKWEAVE_DISCOVERY_TARGETS");
        } else {
            cmd.env("DESKWEAVE_DISCOVERY_TARGETS", &opts.discovery_targets);
        }
        if let Some(p) = opts.mdns_port {
            cmd.env("DESKWEAVE_MDNS_PORT", p.to_string());
        } else {
            cmd.env_remove("DESKWEAVE_MDNS_PORT");
        }
        // Never the policy of the computer that runs the tests.
        let policy = opts
            .policy
            .unwrap_or_else(|| tmp.path().join("none/policy.json"));
        cmd.env("DESKWEAVE_POLICY_FILE", policy);
        if opts.test_mode {
            cmd.env("DESKWEAVE_TEST_MODE", "1");
        } else {
            cmd.env_remove("DESKWEAVE_TEST_MODE");
        }
        if let Some(ms) = opts.pair_timeout_ms {
            cmd.env("DESKWEAVE_PAIR_TIMEOUT_MS", ms.to_string());
        } else {
            cmd.env_remove("DESKWEAVE_PAIR_TIMEOUT_MS");
        }
        if let Some(p) = opts.payload_port_min {
            cmd.env("DESKWEAVE_PAYLOAD_PORT_MIN", p.to_string());
        } else {
            cmd.env_remove("DESKWEAVE_PAYLOAD_PORT_MIN");
        }
        if let Some(p) = opts.payload_port_max {
            cmd.env("DESKWEAVE_PAYLOAD_PORT_MAX", p.to_string());
        } else {
            cmd.env_remove("DESKWEAVE_PAYLOAD_PORT_MAX");
        }
        if let Some(ms) = opts.payload_timeout_ms {
            cmd.env("DESKWEAVE_PAYLOAD_TIMEOUT_MS", ms.to_string());
        } else {
            cmd.env_remove("DESKWEAVE_PAYLOAD_TIMEOUT_MS");
        }
        cmd.envs(opts.env);

        if let Some(display) = opts.wayland_display {
            cmd.env("WAYLAND_DISPLAY", display)
                .env("XDG_SESSION_TYPE", "wayland")
                .env("DISPLAY", ":9999");
        }
        if let Some(display) = opts.x_display {
            cmd.env("DISPLAY", display).env_remove("WAYLAND_DISPLAY");
        }

        let mut child = spawn(&mut cmd);
        let stderr = child.stderr.take().expect("capture stderr");
        let stderr_lines = Arc::new(Mutex::new(Vec::new()));
        let lines_clone = Arc::clone(&stderr_lines);
        let (tx, rx) = mpsc::channel();

        let stderr_thread = thread::spawn(move || {
            let reader = BufReader::new(stderr);
            for line in reader.lines() {
                match line {
                    Ok(l) => {
                        let is_ready = l.contains("ready socket=");
                        lines_clone.lock().expect("lock stderr").push(l.clone());
                        if is_ready {
                            let _ = tx.send(l);
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        let ready_line = match rx.recv_timeout(READY_TIMEOUT) {
            Ok(l) => l,
            Err(_) => {
                let logs = stderr_lines.lock().expect("lock stderr").join("\n");
                // Seen once on a Mac of GitHub, without a trace of why.
                #[cfg(target_os = "macos")]
                let logs = logs + "\n" + &where_it_is(child.id());
                let _ = child.kill();
                let _ = child.wait();
                let _ = stderr_thread.join();
                panic!("deskweaved did not log ready within 5 s. stderr:\n{logs}");
            }
        };

        let device_id = parse_kv(&ready_line, "device").expect("device id in ready line");
        let tcp_port = parse_kv(&ready_line, "tcp")
            .expect("tcp port in ready line")
            .parse::<u16>()
            .expect("valid tcp port");
        let udp_port = parse_kv(&ready_line, "udp")
            .expect("udp port in ready line")
            .parse::<u16>()
            .expect("valid udp port");

        Self {
            child: Some(child),
            stderr_lines,
            stderr_thread: Some(stderr_thread),
            tmp,
            runtime_dir,
            config_dir,
            data_dir,
            device_id,
            tcp_port,
            udp_port,
            allow: opts.allow,
        }
    }

    pub fn start_in(tmp: TempDir, opts: DaemonOptions) -> Self {
        let runtime_dir = tmp.path().join("runtime");
        let config_dir = tmp.path().join("config");
        let data_dir = tmp.path().join("data");
        Self::start_with_dirs(tmp, opts, config_dir, data_dir, runtime_dir)
    }

    pub fn socket_path(&self) -> PathBuf {
        self.runtime_dir.join("ctl.sock")
    }

    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    pub fn trusted_path(&self, peer_id: &str) -> PathBuf {
        self.data_dir
            .join("trusted")
            .join(format!("{peer_id}.json"))
    }

    pub fn signal(&self, name: &str) {
        let pid = self.pid().expect("pid").to_string();
        let done = Command::new("kill").args([name, &pid]).status();
        assert!(done.expect("kill").success());
    }

    /// What is saved of the choice for this device.
    pub fn saved_choice(&self, peer_id: &str) -> Value {
        let text = fs::read_to_string(self.trusted_path(peer_id)).expect("read");
        serde_json::from_str::<Value>(&text).expect("json")["allow"].clone()
    }

    pub fn stderr_text(&self) -> String {
        self.stderr_lines.lock().expect("lock stderr").join("\n")
    }

    /// Waits for a line in the log. The daemon writes it before it does the next thing, but a thread
    /// here reads it, and that one can be behind. The log is complete after [`Self::stop`]: only then
    /// it is certain that a line is not there.
    pub fn wait_for_log(&self, text: &str) {
        wait_until(&format!("a line with {text:?}"), || {
            self.stderr_text().contains(text)
        });
    }

    pub fn run_cli(&self, args: &[&str]) -> Output {
        let mut cmd = Command::new(CLI_BIN);
        cmd.args(args)
            .env("DESKWEAVE_RUNTIME_DIR", &self.runtime_dir)
            .env("DESKWEAVE_CONFIG_DIR", &self.config_dir)
            .env("DESKWEAVE_DATA_DIR", &self.data_dir);
        output(&mut cmd)
    }

    pub fn ipc_call(&self, cmd: &str, args: Map<String, Value>) -> Response {
        let mut stream = UnixStream::connect(self.socket_path()).expect("connect ctl.sock");
        stream
            .set_read_timeout(Some(Duration::from_secs(5))) // as the CLI
            .expect("read timeout");
        let req = Request {
            id: 1,
            cmd: cmd.to_owned(),
            args,
        };
        stream
            .write_all(&ipc::encode_request(&req))
            .expect("write ipc req");
        stream.flush().expect("flush ipc req");

        let mut reader = BufReader::new(stream);
        let mut line = Vec::new();
        reader.read_until(b'\n', &mut line).expect("read ipc resp");
        ipc::decode_response(&line).expect("decode ipc resp")
    }

    /// `allow` or `deny`, for one device.
    pub fn choose(&self, verb: &str, device_id: &str, words: &[&str]) {
        let out = self.run_cli(&[&[verb, device_id], words].concat());
        assert!(out.status.success(), "{verb} {words:?}: {out:?}");
    }

    pub fn devices_json(&self) -> Vec<Value> {
        let out = self.run_cli(&["devices", "--json"]);
        assert!(
            out.status.success(),
            "devices --json failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = String::from_utf8(out.stdout).expect("utf8 stdout");
        serde_json::from_str(text.trim()).expect("valid devices json array")
    }

    pub fn find_device(&self, id: &str) -> Option<Value> {
        self.devices_json()
            .into_iter()
            .find(|d| d.get("id").and_then(Value::as_str) == Some(id))
    }

    pub fn wait_for_link(&self, id: &str) {
        wait_until("the device is connected", || {
            self.find_device(id).is_some_and(|d| d["connected"] == true)
        });
    }

    /// Whether the daemon takes the call of this device from this address. It has sent its identity
    /// by then, but it hangs up if that of the device is not there within 1 s, as on a slow computer.
    pub fn takes_link(&self, id: &str, from: SocketAddr, is_closed: impl Fn() -> bool) -> bool {
        let (from, mut is_taken) = (from.to_string(), false);
        wait_until("the daemon takes the link or hangs up", || {
            let device = self.find_device(id);
            is_taken = device.is_some_and(|d| d["connected"] == true && d["address"] == from);
            is_taken || is_closed()
        });
        is_taken
    }

    pub fn stop(&mut self) -> ExitStatus {
        let _ = self.run_cli(&["stop"]);
        let mut child = self.child.take().expect("child still owned");
        let status = child.wait().expect("wait for daemon");
        if let Some(h) = self.stderr_thread.take() {
            let _ = h.join();
        }
        status
    }
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(h) = self.stderr_thread.take() {
            let _ = h.join();
        }
        // The only way to see why a test failed on a computer of GitHub.
        if thread::panicking() {
            let log = self.stderr_text();
            let from = log.lines().count().saturating_sub(LOG_LINES);
            for line in log.lines().skip(from) {
                eprintln!("[{:.4}] {line}", self.device_id);
            }
        }
    }
}

/// Replaces the folder of the paired devices by a file, so that no choice can be saved.
pub fn break_trust(daemon: &DaemonGuard) {
    let path = daemon.data_dir.join("trusted");
    fs::rename(&path, daemon.data_dir.join("away")).expect("move the folder away");
    fs::write(&path, "").expect("a file in its place");
}

/// Replaces `config.json` by a folder, so that no setting can be saved.
pub fn break_config(daemon: &DaemonGuard) {
    let path = daemon.config_dir.join("config.json");
    fs::remove_file(&path).expect("remove config");
    fs::create_dir(&path).expect("a directory in its place");
}

fn parse_kv(line: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}=");
    line.split_whitespace()
        .find_map(|tok| tok.strip_prefix(&prefix).map(str::to_owned))
}

/// What each thread of this program does now.
#[cfg(target_os = "macos")]
fn where_it_is(pid: u32) -> String {
    let mut sample = Command::new("/usr/bin/sample");
    let sample = sample.args([&pid.to_string(), "1", "-file", "/dev/stdout"]);
    let output = sample.output().map(|output| output.stdout);
    let text = String::from_utf8_lossy(&output.unwrap_or_default()).into_owned();
    text.lines().take(150).collect::<Vec<_>>().join("\n")
}

pub fn wait_until<F: FnMut() -> bool>(desc: &str, mut cond: F) {
    let deadline = Instant::now() + WAIT_TIMEOUT;
    while Instant::now() < deadline {
        if cond() {
            return;
        }
        thread::sleep(Duration::from_millis(25));
    }
    panic!("timed out waiting for: {desc}");
}

/// Asks every 100 ms, because each question here is a call to the daemon.
pub fn until_some<T>(desc: &str, mut get: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT_TIMEOUT;
    while Instant::now() < deadline {
        if let Some(value) = get() {
            return value;
        }
        thread::sleep(Duration::from_millis(100));
    }
    panic!("timed out waiting for: {desc}");
}

/// A program that is starting has our sockets for an instant. So a port that `free_ports` tried
/// just then would be taken a moment later.
static STARTING: Mutex<()> = Mutex::new(());

pub fn spawn(cmd: &mut Command) -> Child {
    let _alone = STARTING.lock();
    let started = cmd.spawn();
    started.unwrap_or_else(|e| panic!("this test needs {:?}: {e}", cmd.get_program()))
}

/// Runs a program to its end.
pub fn output(cmd: &mut Command) -> Output {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    spawn(cmd).wait_with_output().expect("wait for a program")
}

/// The first of `count` ports that are free, on TCP and UDP. They lie below those that the system
/// hands out by itself, and one test program gets each only once.
pub fn free_ports(count: u16) -> u16 {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let start = std::process::id().wrapping_mul(127);
    loop {
        let next = start.wrapping_add(NEXT.fetch_add(u32::from(count), Ordering::Relaxed));
        let base = 20_000 + u16::try_from(next % 12_000).expect("small");
        let is_free = |port| {
            UdpSocket::bind(("127.0.0.1", port)).is_ok()
                && std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
        };
        let _alone = STARTING.lock();
        if (base..base + count).all(is_free) {
            return base;
        }
    }
}

pub fn free_udp_port() -> u16 {
    free_ports(1)
}

pub fn read_mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).expect("stat path").permissions().mode() & 0o777
}

/// What a daemon with every feature of this build lists for a device that may use them all.
pub fn capabilities() -> Capabilities {
    let ids = features::WORDS.iter().flat_map(|w| w.features);
    let device = TrustedDevice {
        device_id: "a".repeat(32),
        device_name: "Device".to_owned(),
        device_type: "desktop".to_owned(),
        protocol_version: 8,
        cert_der: Vec::new(),
        cert_pem: String::new(),
        paired_at: 0,
        last_address: None,
        allow: Some(ids.map(|id| (*id).to_owned()).collect()),
        label: None,
        colour: None,
        last_seen: None,
    };
    features::Features::default().capabilities(Some(&device))
}
