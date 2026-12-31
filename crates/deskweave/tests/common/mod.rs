// SPDX-License-Identifier: GPL-3.0-only

#![allow(dead_code)] // Shared across multiple integration test binaries; each uses a subset.

#[cfg(all(
    target_os = "linux",
    any(feature = "notifications", feature = "icon", feature = "kvm-portal")
))]
pub mod desktop;
#[cfg(all(target_os = "linux", feature = "screen"))]
pub mod looks;
#[cfg(all(target_os = "macos", feature = "icon"))]
pub mod mac_bar;
#[cfg(all(target_os = "linux", feature = "icon"))]
pub mod panel;
pub mod peer;
pub mod put_program;
#[cfg(target_os = "linux")]
pub mod sway;
pub mod watcher;

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, UdpSocket};
#[cfg(unix)]
use std::os::unix::{
    fs::{FileExt, PermissionsExt as _},
    net::UnixStream,
};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{LazyLock, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use deskweave::packet::Capabilities;
use deskweave::trust::{TrustStore, TrustedDevice};
use deskweave::{features, identity, number};
use deskweave_core::ipc::{self, Request, Response};
use deskweave_core::paths;
#[cfg(windows)]
use deskweave_core::pipe::Pipe as UnixStream;
use serde_json::Value;
use tempfile::TempDir;

pub const DAEMON_BIN: &str = env!("CARGO_BIN_EXE_deskweaved");
pub const CLI_BIN: &str = env!("CARGO_BIN_EXE_deskweave");
/// A Mac in CI was once so slow that 5 seconds were not enough. It ends as soon as the daemon is ready.
pub const READY_TIMEOUT: Duration = Duration::from_secs(30);
/// Long, because it only matters when a test fails, or on a slow computer.
pub const WAIT_TIMEOUT: Duration = Duration::from_secs(10);

/// Short on a Mac, too, where the path of a socket has room for 103 characters.
pub static TMP: LazyLock<PathBuf> = LazyLock::new(|| match cfg!(windows) {
    true => std::env::temp_dir(),
    false => "/tmp".into(),
});

/// Never the home folder of whoever runs the tests: received files, the menus of the file managers and the
/// start at login go below this one. Every daemon of a test needs it. On Windows received files do so only in
/// test mode: without it the system says where Downloads is.
pub fn own_home<'a>(cmd: &'a mut Command, home: &Path) -> &'a mut Command {
    cmd.env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_DATA_HOME", home.join(".local/share"));
    if cfg!(windows) {
        cmd.env("DESKWEAVE_TEST_MODE", "1");
    }
    cmd
}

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
    /// It hears of changes of the network and of waking up. Off, as they can come at any time.
    pub hears_network: bool,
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
            // No test uses the real mDNS port: the daemon that budget.sh measures may run beside it.
            mdns: false,
            mdns_port: None,
            icon: false,
            hears_network: false,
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
    pub child: Option<Child>,
    /// A file and no pipe: on a Mac of GitHub, what is in a pipe was sometimes read many seconds late.
    log: fs::File,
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
        let tmp = tempfile::Builder::new()
            .prefix("dw")
            .tempdir_in(TMP.as_path())
            .expect("create temp dir");
        // Many Linux desktops let the group change it. Then a policy in it turns everything off.
        #[cfg(unix)]
        fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o755)).expect("chmod");
        tmp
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

        let log = log_file(&tmp);
        let log_filter = opts.log_filter.as_deref().unwrap_or("debug");
        let mut cmd = Command::new(opts.program.unwrap_or_else(|| DAEMON_BIN.into()));
        cmd.env("DESKWEAVE_RUNTIME_DIR", &runtime_dir)
            .env("DESKWEAVE_CONFIG_DIR", &config_dir)
            .env("DESKWEAVE_DATA_DIR", &data_dir)
            .env("DESKWEAVE_TCP_PORT", &opts.tcp_port)
            .env("DESKWEAVE_UDP_PORT", &opts.udp_port)
            .env("DESKWEAVE_LOG", log_filter)
            .stdout(Stdio::piped())
            .stderr(log.try_clone().expect("the log twice"));

        own_home(&mut cmd, tmp.path());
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

        if opts.hears_network {
            cmd.env("DESKWEAVE_TEST_NETWORK", "1");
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
        let ready_line = ready_line(&mut child, &log);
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
            log,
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

    /// The next one in the same folders. This one has ended.
    pub fn again(&mut self, opts: DaemonOptions) -> Self {
        let tmp = std::mem::replace(&mut self.tmp, Self::new_temp());
        let dirs = [&self.config_dir, &self.data_dir, &self.runtime_dir];
        let [config, data, runtime] = dirs.map(Clone::clone);
        Self::start_with_dirs(tmp, opts, config, data, runtime)
    }

    pub fn socket_path(&self) -> PathBuf {
        paths::socket_in(&self.runtime_dir)
    }

    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    /// It may have so many files open from now on. Returns how many it was allowed.
    #[cfg(target_os = "linux")]
    pub fn allow_open_files(&self, most: u64) -> u64 {
        let pid = self.pid().expect("pid").try_into().expect("pid");
        let mut was = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        for (new, old) in [(false, true), (true, false)] {
            let limit = libc::rlimit {
                rlim_cur: most,
                ..was
            };
            let new = if new {
                &raw const limit
            } else {
                std::ptr::null()
            };
            let old = if old {
                &raw mut was
            } else {
                std::ptr::null_mut()
            };
            // SAFETY: both live until the call returns, and it only changes what the process may open.
            let done = unsafe { libc::prlimit(pid, libc::RLIMIT_NOFILE, new, old) };
            assert_eq!(done, 0, "{}", std::io::Error::last_os_error());
        }
        was.rlim_cur
    }

    pub fn trusted_path(&self, peer_id: &str) -> PathBuf {
        self.data_dir
            .join("trusted")
            .join(format!("{peer_id}.json"))
    }

    pub fn signal(&self, name: &str) {
        signal(self.pid().expect("pid"), name);
    }

    /// What is saved of the choice for this device.
    pub fn saved_choice(&self, peer_id: &str) -> Value {
        let text = fs::read_to_string(self.trusted_path(peer_id)).expect("read");
        serde_json::from_str::<Value>(&text).expect("json")["allow"].clone()
    }

    pub fn stderr_text(&self) -> String {
        whole_log(&self.log)
    }

    /// Waits for a line in the log. The log is complete after [`Self::stop`]: only then it is certain that
    /// a line is not there.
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

    /// `args`: an object, as `json!` or as a map.
    pub fn ipc_call(&self, cmd: &str, args: impl Into<Value>) -> Response {
        let mut reader = BufReader::new(self.ipc_ask(cmd, args));
        let mut line = Vec::new();
        reader.read_until(b'\n', &mut line).expect("read ipc resp");
        ipc::decode_response(&line).expect("decode ipc resp")
    }

    /// The answer comes on what this gives back.
    pub fn ipc_ask(&self, cmd: &str, args: impl Into<Value>) -> UnixStream {
        let Value::Object(args) = args.into() else {
            panic!("{cmd}: the arguments are no object");
        };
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
        stream
    }

    /// What was copied last, and the picture that the window can show of it.
    pub fn picture(&self) -> (Value, Vec<u8>) {
        let mut stream = UnixStream::connect(self.socket_path()).expect("connect");
        let wait = Some(Duration::from_secs(5));
        stream.set_read_timeout(wait).expect("read timeout");
        let line = b"{\"id\":1,\"cmd\":\"clipboard-picture\"}\n{\"id\":2,\"cmd\":\"devices\"}\n";
        stream.write_all(line).expect("ask");
        let mut reader = BufReader::new(stream);
        let mut line = Vec::new();
        reader.read_until(b'\n', &mut line).expect("a line");
        let answer = ipc::decode_response(&line).expect("decode");
        let answer = answer.result.expect("an answer");
        let mut picture = vec![0; answer["bytes"].as_u64().expect("a size") as usize];
        reader.read_exact(&mut picture).expect("the picture");
        // It has exactly that size: the next answer begins behind it.
        line.clear();
        reader.read_until(b'\n', &mut line).expect("a line");
        assert_eq!(ipc::decode_response(&line).expect("decode").id, 2);
        (answer["last"].clone(), picture)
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

    pub fn is_connected(&self, id: &str) -> bool {
        self.find_device(id).is_some_and(|d| d["connected"] == true)
    }

    pub fn wait_for_link(&self, id: &str) {
        wait_until("the device is connected", || self.is_connected(id));
    }

    pub fn wait_for_the_end_of_the_link(&self, id: &str) {
        wait_until("the link ends", || {
            self.find_device(id)
                .is_some_and(|d| d["connected"] == false)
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

    /// Ends it without a chance to clean up.
    pub fn crash(&mut self) {
        let mut child = self.child.take().expect("child still owned");
        child.kill().expect("kill");
        child.wait().expect("wait for daemon");
    }

    pub fn stop(&mut self) -> ExitStatus {
        let _ = self.run_cli(&["stop"]);
        let mut child = self.child.take().expect("child still owned");
        child.wait().expect("wait for daemon")
    }
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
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

/// The disk of a daemon that has this path as `DESKWEAVE_DISK_GATE` or `DESKWEAVE_TEST_SYNC_GATE` stands still from `close` to `open`, however long that takes.
pub struct Gate(tempfile::TempDir);

impl Gate {
    pub fn new() -> Self {
        Self(DaemonGuard::new_temp())
    }

    pub fn path(&self) -> PathBuf {
        self.0.path().join("gate")
    }

    pub fn close(&self) {
        fs::create_dir(self.path()).expect("mkdir");
    }

    pub fn wait(&self) {
        wait_until("the disk", || self.path().join("waits").exists());
    }

    pub fn open(&self) {
        wait_until("an open gate", || {
            let _ = fs::remove_dir_all(self.path());
            !self.path().exists()
        });
    }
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

/// The line in which a daemon says that it is ready.
pub fn ready_line(daemon: &mut Child, log: &fs::File) -> String {
    let deadline = Instant::now() + READY_TIMEOUT;
    loop {
        let ended = daemon.try_wait().expect("look at the daemon");
        let text = whole_log(log);
        let mut lines = text.split_inclusive('\n').filter(|l| l.ends_with('\n'));
        if let Some(line) = lines.find(|l| l.contains("ready socket=")) {
            return line.to_owned();
        }
        if ended.is_some() || Instant::now() > deadline {
            let _ = daemon.kill();
            let _ = daemon.wait();
            // How it ended: with a code, or killed by a signal.
            panic!("deskweaved did not log ready. Its end: {ended:?}. stderr:\n{text}");
        }
        thread::sleep(Duration::from_millis(5));
    }
}

/// Reading moves the place in the file on Windows. There the daemon always writes at the end.
pub fn log_file(tmp: &TempDir) -> fs::File {
    let mut options = fs::OpenOptions::new();
    let file = options.create_new(true).read(true).append(true);
    let log = |n| tmp.path().join(format!("log{n}"));
    let mut logs = (0..).map(|n| file.open(log(n)));
    match cfg!(windows) {
        true => logs.find_map(Result::ok).expect("a file for the log"),
        false => tempfile::tempfile().expect("a file for the log"),
    }
}

/// The daemon writes on at the place of this file, so it is read without moving that.
pub fn whole_log(log: &fs::File) -> String {
    let mut text = vec![0; usize::try_from(log.metadata().expect("size").len()).expect("small")];
    #[cfg(unix)]
    log.read_exact_at(&mut text, 0).expect("read the log");
    #[cfg(windows)]
    let _ = std::os::windows::fs::FileExt::seek_read(log, &mut text, 0).expect("read the log");
    String::from_utf8_lossy(&text).into_owned()
}

/// Each of them says that it is connected with the other one.
pub fn are_connected(a: &DaemonGuard, b: &DaemonGuard) -> bool {
    a.is_connected(&b.device_id) && b.is_connected(&a.device_id)
}

pub fn wait_until<F: FnMut() -> bool>(desc: &str, cond: F) {
    wait_for(desc, WAIT_TIMEOUT, cond);
}

pub fn wait_for<F: FnMut() -> bool>(desc: &str, limit: Duration, mut cond: F) {
    let deadline = Instant::now() + limit;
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

/// Runs a program that has to end well.
pub fn done(cmd: &mut Command) {
    let output = output(cmd);
    assert!(output.status.success(), "{cmd:?}: {output:?}");
}

pub fn signal(pid: u32, name: &str) {
    done(Command::new("kill").args([name, &pid.to_string()]));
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

#[cfg(unix)]
pub fn read_mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).expect("stat path").permissions().mode() & 0o777
}

/// As the numbers of Unix: whether anybody but this user, the system and administrators has a right,
/// and whether programs with "low integrity" are kept out.
#[cfg(windows)]
pub fn read_mode(path: &Path) -> u32 {
    let out = output(Command::new("icacls").arg(path));
    let text = String::from_utf8_lossy(&out.stdout).replace(&path.display().to_string(), "");
    let user = format!(r"\{}", std::env::var("USERNAME").expect("a user"));
    let rights = text.lines().filter_map(|line| line.trim().split_once(":("));
    let names: Vec<&str> = rights.map(|(name, _)| name).collect();
    let ours = |name: &&str| {
        name.ends_with(&user) || [r"NT AUTHORITY\SYSTEM", r"BUILTIN\Administrators"].contains(name)
    };
    let (labels, names): (Vec<&str>, Vec<&str>) = names
        .iter()
        .partition(|name| name.starts_with("Mandatory Label"));
    let keeps_out = text.contains("(NW,NR)") && labels.len() == 1;
    let private = keeps_out && names.len() == 3 && names.iter().all(ours);
    match (private, path.is_dir()) {
        (true, true) => 0o700,
        (true, false) => 0o600,
        (false, _) => panic!("others may open {}: {text}", path.display()),
    }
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
        own_colour: None,
        is_mac: None,
        own_keys: true,
        last_seen: None,
        follows: false,
        always_sees: None,
        last_look: None,
        #[cfg(feature = "screen")]
        last_look_for: None,
        #[cfg(feature = "screen")]
        last_look_name: None,
    };
    // It plays an older program, which pairs by `kdeconnect.pair`.
    let mut lists = features::Features::default().capabilities(Some(&device));
    for list in [&mut lists.incoming, &mut lists.outgoing] {
        list.retain(|kind| *kind != number::CAPABILITY);
    }
    lists
}

/// Turns these features off as an administrator does. Of a file that somebody else can change, all is turned off.
#[cfg(unix)]
pub fn policy(tmp: &TempDir, off: &[&str]) -> PathBuf {
    let policy = tmp.path().join("policy.json");
    fs::write(&policy, serde_json::json!({ "off": off }).to_string()).expect("write policy");
    fs::set_permissions(&policy, fs::Permissions::from_mode(0o644)).expect("chmod");
    policy
}

/// The page for the number, open for as long as this lives.
pub struct Page(#[allow(dead_code, reason = "it holds the connection")] UnixStream);

impl DaemonGuard {
    pub fn number_page(&self, show: bool) -> Page {
        let args = serde_json::json!({ "do": "open", "show": show });
        let mut reader = BufReader::new(self.ipc_ask("number", args));
        let mut line = Vec::new();
        reader.read_until(b'\n', &mut line).expect("an answer");
        assert!(ipc::decode_response(&line).expect("decode").ok);
        Page(reader.into_inner())
    }

    /// `number` in `devices`.
    pub fn number(&self) -> Value {
        let answer = self.ipc_call("devices", serde_json::json!({}));
        answer.result.expect("devices")["number"].take()
    }
}

/// Pairs two services as a person does it: both pages open, the number of the one typed on the other.
pub fn pair_by_number(a: &DaemonGuard, b: &DaemonGuard) {
    let pages = (a.number_page(false), b.number_page(false));
    let shows = |d: &DaemonGuard| d.number()["shows"].as_str().map(str::to_owned);
    let (shows_it, types_it, number) = until_some("one of them shows a number", || {
        let on_a = shows(a).map(|number| (a, b, number));
        on_a.or_else(|| shows(b).map(|number| (b, a, number)))
    });
    let id = &shows_it.device_id;
    wait_until("the other one knows it", || {
        types_it.number()["from"]
            .as_array()
            .is_some_and(|from| from.iter().any(|f| f == id))
    });
    let args = serde_json::json!({ "do": "type", "id": id, "number": number });
    let answer = types_it.ipc_call("number", args);
    assert!(answer.ok, "{:?}", answer.error);
    wait_until("both saved it", || {
        a.trusted_path(&b.device_id).exists() && b.trusted_path(&a.device_id).exists()
    });
    drop(pages);
}

/// Saves a paired phone that was last seen at this address, for a daemon that is still to start.
pub fn save_phone(tmp: &TempDir, address: std::net::Ipv4Addr) {
    save_device(tmp, "phone", &[], address);
}

/// Paired earlier, with what it may do. Returns its ID.
pub fn save_device(
    tmp: &TempDir,
    kind: &str,
    allow: &[&str],
    address: std::net::Ipv4Addr,
) -> String {
    let mut trust = TrustStore::load(&tmp.path().join("data")).expect("trust store");
    let (device_id, _, cert_pem, _) = identity::generate_self_signed().expect("certificate");
    let cert_der = identity::parse_cert_pem(&cert_pem).expect("parse");
    let device = TrustedDevice {
        device_id: device_id.clone(),
        device_name: "Away".to_owned(),
        device_type: kind.to_owned(),
        protocol_version: 8,
        cert_der: cert_der.to_vec(),
        cert_pem,
        paired_at: 0,
        last_address: Some(address),
        allow: Some(allow.iter().map(|&id| id.to_owned()).collect()),
        label: None,
        colour: None,
        own_colour: None,
        is_mac: None,
        own_keys: true,
        last_seen: None,
        follows: false,
        always_sees: None,
        last_look: None,
        #[cfg(feature = "screen")]
        last_look_for: None,
        #[cfg(feature = "screen")]
        last_look_name: None,
    };
    trust.keep(device).wait().expect("save");
    device_id
}
