// SPDX-License-Identifier: GPL-3.0-only

#![cfg(feature = "clipboard")]

#[cfg(windows)]
#[path = "clipboard/windows.rs"]
mod by_windows;
mod common;

use std::fs;
use std::io::Write;
use std::net::{Ipv4Addr, TcpListener};
use std::process::{Command, Stdio};
#[cfg(target_os = "linux")]
use std::sync::Arc;
use std::sync::{Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use common::peer::RawLinkPeer;
use common::watcher::Watcher;
use common::{DaemonGuard, DaemonOptions, output, read_mode, spawn, wait_until};
use deskweave::packet::{self, Packet};
use serde_json::{Value, json};

static CLIP_LOCK: Mutex<()> = Mutex::new(());

fn clipboard_mode() -> Option<String> {
    match std::env::var("DESKWEAVE_TEST_CLIPBOARD").ok() {
        Some(v) if matches!(v.as_str(), "x11" | "wayland" | "macos" | "windows") => Some(v),
        _ => None,
    }
}

fn require_mode(test_name: &str) -> Option<String> {
    let mode = clipboard_mode();
    if mode.is_none() {
        println!("{test_name}: skipped (set DESKWEAVE_TEST_CLIPBOARD=x11|wayland|macos|windows)");
    }
    mode
}

/// The clipboard for one test alone, and which one it is. None: there is none to test with.
fn alone(test_name: &str) -> Option<(String, MutexGuard<'static, ()>)> {
    let mode = require_mode(test_name)?;
    let guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    Some((mode, guard))
}

/// Its devices may use the clipboard. With the first and the last port for images.
fn start() -> (DaemonGuard, (u16, u16)) {
    let ports = free_payload_port_range();
    let daemon = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(ports.0),
        payload_port_max: Some(ports.1),
        allow: &["clipboard"],
        ..Default::default()
    });
    (daemon, ports)
}

/// What the daemon says about the clipboard.
fn clipboard_status(daemon: &DaemonGuard) -> Value {
    let answer = daemon.ipc_call("clipboard", json!({}));
    answer.result.expect("status")
}

/// Gives this to a program that copies it.
fn pipe_into(program: &str, args: &[&str], bytes: &[u8]) {
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::piped());
    let mut child = spawn(command.stdout(Stdio::null()).stderr(Stdio::null()));
    let mut stdin = child.stdin.take().expect("stdin");
    stdin.write_all(bytes).expect("write");
    drop(stdin);
    let status = child.wait().expect("wait");
    assert!(status.success(), "{program} exited with {status}");
}

fn write_system_clipboard(mode: &str, text: &str) {
    #[cfg(windows)]
    if mode == "windows" {
        return by_windows::copy(&[(by_windows::TEXT, &by_windows::wide(text))]);
    }
    let (prog, args): (&str, &[&str]) = match mode {
        "x11" => ("xclip", &["-selection", "clipboard"]),
        "wayland" => ("wl-copy", &[]),
        "macos" => ("pbcopy", &[]),
        other => panic!("unsupported clipboard mode: {other}"),
    };
    pipe_into(prog, args, text.as_bytes());
}

fn read_system_clipboard(mode: &str) -> String {
    #[cfg(windows)]
    if mode == "windows" {
        return by_windows::text();
    }
    let (prog, args): (&str, &[&str]) = match mode {
        "x11" => ("xclip", &["-o", "-selection", "clipboard"]),
        "wayland" => ("wl-paste", &["-n"]),
        "macos" => ("pbpaste", &[]),
        other => panic!("unsupported clipboard mode: {other}"),
    };
    let out = output(Command::new(prog).args(args));
    if !out.status.success() {
        return String::new();
    }
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn wait_for_clipboard(mode: &str, expected: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    let mut last = String::new();
    while Instant::now() < deadline {
        last = read_system_clipboard(mode);
        if last == expected {
            return;
        }
        thread::sleep(Duration::from_millis(30));
    }
    panic!(
        "timed out waiting for clipboard text (expected {} bytes, got {} bytes)",
        expected.len(),
        last.len()
    );
}

/// On a Mac. Says whether it worked.
fn osascript(script: &str) -> bool {
    let mut command = Command::new("osascript");
    let out = output(command.args(["-l", "JavaScript", "-e", script]));
    out.status.success()
}

fn write_system_clipboard_png(mode: &str, png: &[u8]) {
    match mode {
        #[cfg(windows)]
        "windows" => by_windows::copy(&[(by_windows::format("PNG"), png)]),
        "x11" => {
            let args = ["-selection", "clipboard", "-t", "image/png", "-i"];
            pipe_into("xclip", &args, png);
        }
        "wayland" => pipe_into("wl-copy", &["-t", "image/png"], png),
        #[cfg(target_os = "macos")]
        "macos" => set_macos_png(png, ""),
        other => panic!("unsupported clipboard mode: {other}"),
    }
}

fn read_system_clipboard_png(mode: &str) -> Vec<u8> {
    match mode {
        #[cfg(windows)]
        "windows" => by_windows::paste(by_windows::format("PNG")).unwrap_or_default(),
        "x11" => {
            let out = output(Command::new("xclip").args([
                "-o",
                "-selection",
                "clipboard",
                "-t",
                "image/png",
            ]));
            if out.status.success() {
                out.stdout
            } else {
                Vec::new()
            }
        }
        "wayland" => {
            let out = output(Command::new("wl-paste").args(["-t", "image/png"]));
            if out.status.success() {
                out.stdout
            } else {
                Vec::new()
            }
        }
        "macos" => {
            let tmp = tempfile::Builder::new()
                .suffix(".png")
                .tempfile()
                .expect("temp png out");
            let path = tmp.path().to_string_lossy();
            let script = format!(
                r#"ObjC.import('AppKit');
var pb = $.NSPasteboard.generalPasteboard;
var d = pb.dataForType($.NSPasteboardTypePNG);
if (d) {{ d.writeToFileAtomically($( '{path}' ), true); }}
"#
            );
            if !osascript(&script) {
                return Vec::new();
            }
            fs::read(tmp.path()).unwrap_or_default()
        }
        other => panic!("unsupported clipboard mode: {other}"),
    }
}

fn wait_for_clipboard_png(mode: &str, expected: &[u8], timeout: Duration) {
    let deadline = Instant::now() + timeout;
    let mut last = Vec::new();
    while Instant::now() < deadline {
        last = read_system_clipboard_png(mode);
        if last == expected {
            return;
        }
        thread::sleep(Duration::from_millis(30));
    }
    panic!(
        "timed out waiting for clipboard PNG (expected {} bytes, got {} bytes)",
        expected.len(),
        last.len()
    );
}

fn paired(daemon: &DaemonGuard, id: &str, name: &str) -> RawLinkPeer {
    let peer = RawLinkPeer::connect_and_pair(daemon, id, name);
    if !daemon.allow.is_empty() {
        check_backend(daemon);
    }
    peer
}

impl RawLinkPeer {
    /// The ports are those that the daemon may use.
    fn fetch_payload(&self, pkt: &Packet, (port_min, port_max): (u16, u16)) -> Vec<u8> {
        let mut rt = tokio::runtime::Builder::new_current_thread();
        let rt = rt.enable_all().build().expect("fetch rt");
        let config =
            deskweave::tls::build_client_config(self.cert_der.clone(), self.key_der.clone_key());
        let limits = deskweave::payload::PayloadLimits {
            port_min,
            port_max,
            timeout: Duration::from_secs(5),
        };
        rt.block_on(deskweave::payload::fetch(
            config.expect("peer client cfg"),
            Ipv4Addr::LOCALHOST.into(),
            &self.daemon_cert,
            pkt,
            10 * 1024 * 1024,
            &limits,
        ))
        .expect("fetch payload from daemon")
    }

    /// The next one of this kind. Those before it are gone.
    fn recv_matching(&self, timeout: Duration, pred: impl Fn(&Packet) -> bool) -> Option<Packet> {
        let deadline = Instant::now() + timeout;
        loop {
            let mut packets = self.packets.lock().expect("lock");
            let at = packets.iter().position(&pred);
            let n = at.map_or(packets.len(), |at| at + 1);
            let last = packets.drain(..n).next_back();
            drop(packets);
            if at.is_some() || Instant::now() >= deadline {
                return last.filter(|_| at.is_some());
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn recv_type(&self, timeout: Duration, packet_type: &str) -> Option<Packet> {
        self.recv_matching(timeout, |p| p.packet_type == packet_type)
    }

    fn recv_image(&self, timeout: Duration) -> Option<Packet> {
        self.recv_type(timeout, packet::TYPE_CLIPBOARD_FILE)
    }

    fn recv_clipboard(&self, timeout: Duration) -> Option<Packet> {
        self.recv_matching(timeout, |p| {
            p.packet_type == packet::TYPE_CLIPBOARD
                || p.packet_type == packet::TYPE_CLIPBOARD_CONNECT
                || p.packet_type == packet::TYPE_CLIPBOARD_FILE
        })
    }
}

fn check_backend(daemon: &DaemonGuard) {
    let Some(mode) = clipboard_mode() else {
        return;
    };
    let res = clipboard_status(daemon);
    let backend = res["backend"].as_str().expect("backend str");
    match mode.as_str() {
        "x11" => assert_eq!(backend, "x11"),
        "wayland" => assert!(
            backend == "wayland-ext" || backend == "wayland-wlr",
            "unexpected wayland backend: {backend}"
        ),
        "macos" => assert_eq!(backend, "macos"),
        #[cfg(windows)]
        "windows" => {
            assert_eq!(backend, "windows");
            by_windows::wait_for_its_window(daemon);
        }
        _ => unreachable!(),
    }
}

#[cfg(target_os = "macos")]
fn set_macos_concealed(text: &str) {
    let script = format!(
        // One atomic write (an item with both types), like a real password manager; writing the
        // text and the marker in two steps let the daemon read in between (review fix, PR #12).
        r#"ObjC.import('AppKit');
var pb = $.NSPasteboard.generalPasteboard;
var item = $.NSPasteboardItem.alloc.init;
item.setStringForType($( '{text}' ), $.NSPasteboardTypeString);
item.setStringForType($( '1' ), $( 'org.nspasteboard.ConcealedType' ));
pb.clearContents;
pb.writeObjects($([item]));
"#
    );
    assert!(osascript(&script));
}

#[test]
fn clipboard_command_and_cli_persist_config() {
    let tmp = DaemonGuard::new_temp();
    let cfg_dir = tmp.path().join("config");
    fs::create_dir_all(&cfg_dir).expect("mkdir cfg");
    let cfg_path = cfg_dir.join("config.json");
    fs::write(
        &cfg_path,
        r#"{"deviceName":"ClipBox","mdns":false,"extraField":{"k":"v"}}"#,
    )
    .expect("write cfg");

    let mut d = DaemonGuard::start_in(
        tmp,
        DaemonOptions {
            mdns: true,
            mdns_port: Some(common::free_udp_port()),
            allow: &["clipboard"],
            ..Default::default()
        },
    );

    // Default off.
    let out = d.run_cli(&["clipboard"]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        text.trim(),
        "sync off, images off, concealed items skipped, backend none"
    );
    let status = d.ipc_call("status", json!({})).result.expect("status");
    assert_eq!(status["clipboard"]["sync"], false);
    assert_eq!(status["clipboard"]["images"], false);
    assert_eq!(status["clipboard"]["backend"], "none");

    // Devices turn it on.
    let peer_id = "c".repeat(32);
    let peer = paired(&d, &peer_id, "ClipPeerC");
    let status2 = d.ipc_call("status", json!({})).result.expect("status2");
    assert_eq!(status2["clipboard"]["sync"], true);
    assert_eq!(status2["clipboard"]["images"], true);

    // Toggle sendConcealed via IPC; config.json keeps unknown fields and mode 0600.
    let resp = d.ipc_call("clipboard", json!({ "sendConcealed": true }));
    assert!(resp.ok);
    assert_eq!(resp.result.expect("res")["sendConcealed"], true);
    assert_eq!(read_mode(&cfg_path), 0o600);
    let raw: Value =
        serde_json::from_str(&fs::read_to_string(&cfg_path).expect("read cfg")).expect("parse cfg");
    assert_eq!(raw["deviceName"], "ClipBox");
    assert_eq!(raw["extraField"]["k"], "v");
    assert_eq!(raw["clipboard"]["sendConcealed"], true);
    assert_eq!(raw["clipboard"]["maxImageMB"], 10);
    assert_eq!(raw["clipboard"]["sync"], false, "no switch for all devices");

    // The old ways to turn it on name the new one.
    for old in [&["clipboard", "on"][..], &["clipboard", "images", "off"]] {
        let out = d.run_cli(old);
        assert_eq!(out.status.code(), Some(2), "{old:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("deskweave "), "{stderr}");
        assert!(stderr.contains("clipboard"), "{stderr}");
    }
    for args in [json!({ "sendConcealed": "yes" }), json!({ "sync": false })] {
        assert!(!d.ipc_call("clipboard", args.clone()).ok, "{args}");
    }

    // Restart and confirm values survived (mdns: true prevents start_with_dirs from rewriting config.json).
    drop(peer);
    d.stop();
    let mut d2 = d.again(DaemonOptions {
        mdns: true,
        mdns_port: Some(common::free_udp_port()),
        ..Default::default()
    });
    let q = clipboard_status(&d2);
    assert_eq!(q["sync"], true);
    if clipboard_mode().is_some() {
        assert_ne!(q["backend"], "none", "a saved choice starts the clipboard");
    }
    assert_eq!(q["sendConcealed"], true);
    assert_eq!(q["images"], true);
    assert_eq!(q["maxImageMB"], 10);

    // Taken away again.
    d2.choose("deny", &peer_id, &["clipboard-images"]);
    let line = |out: std::process::Output| String::from_utf8(out.stdout).expect("text");
    assert_eq!(
        line(d2.run_cli(&["clipboard"])).split(", backend").next(),
        Some("sync on, images off, concealed items sent")
    );
    d2.choose("deny", &peer_id, &["clipboard"]);
    assert_eq!(
        line(d2.run_cli(&["clipboard"])).trim(),
        "sync off, images off, concealed items sent, backend none"
    );

    // What cannot be saved is not allowed.
    common::break_trust(&d2);
    let out = d2.run_cli(&["allow", &peer_id, "clipboard"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let q = clipboard_status(&d2);
    assert_eq!(q["sync"], false);
    d2.stop();
}

#[test]
fn incoming_and_no_echo() {
    let Some((mode, _guard)) = alone("incoming_and_no_echo") else {
        return;
    };

    let (mut d, _) = start();
    let peer = paired(&d, "11111111111111111111111111111111", "ClipPeer");

    let sample = "héllo";
    peer.send(&Packet::clipboard(sample));
    wait_for_clipboard(&mode, sample, Duration::from_secs(2));
    #[cfg(target_os = "linux")]
    if mode == "wayland" {
        let out = output(Command::new("wl-paste").arg("-l"));
        let offered = String::from_utf8(out.stdout).expect("text");
        for mime in deskweave::clipboard::wayland::TEXT_MIME_PRIORITY {
            assert!(offered.lines().any(|line| line == *mime), "{offered}");
        }
    }

    // No echo back within 1 s.
    if let Some(pkt) = peer.recv_clipboard(Duration::from_secs(1)) {
        let len = pkt.body_str("content").map_or(0, str::len);
        panic!(
            "daemon echoed clipboard packet {} ({len} bytes) back to peer",
            pkt.packet_type
        );
    }
    d.stop();
    assert!(
        !d.stderr_text().contains(sample),
        "daemon logged clipboard text"
    );
}

/// `show` gives a text only if it is still what was copied last, and a device sent it.
#[test]
fn what_was_copied_last_is_known_and_a_text_of_a_device_can_be_shown() {
    let Some((mode, _guard)) = alone("what_was_copied_last") else {
        return;
    };
    let (mut d, _) = start();
    let id = "11111111111111111111111111111118";
    let peer = paired(&d, id, "ShowPeer");
    let status = || {
        let answer = d.ipc_call("clipboard", json!({ "show": true }));
        answer.result.expect("status")
    };
    assert_eq!(status()["last"]["kind"], "none");
    assert_eq!(status()["text"], json!(null));
    let texts = std::cell::Cell::new(0);
    let phone_sends = || {
        texts.set(texts.get() + 1);
        let text = format!("héllo {}", texts.get());
        peer.send(&Packet::clipboard(&text));
        wait_until("the text of the device", || status()["text"] == json!(text));
        // Wayland reports it as a copy of its own.
        if mode == "wayland" && texts.get() <= 2 {
            thread::sleep(Duration::from_millis(300));
        }
        // Else it may come after the next copy.
        if mode == "windows" {
            wait_for_clipboard(&mode, &text, Duration::from_secs(3));
        }
        let status = status();
        assert_eq!(status["text"], json!(text));
        assert_eq!(status["last"]["device"], id, "{status}");
        assert_eq!(status["last"]["kind"], "text");
        let plain = clipboard_status(&d);
        assert!(!plain.to_string().contains("héllo"), "{plain}");
    };
    let is_now = |kind: &str| {
        wait_until(&format!("the last is {kind}"), || {
            let status = status();
            status["last"]["kind"] == kind && status["last"]["device"].is_null()
        });
        assert_eq!(status()["text"], json!(null), "{kind}");
    };

    phone_sends();
    phone_sends(); // our own content is replaced by our own
    write_system_clipboard(&mode, "mine");
    is_now("text");
    phone_sends();
    write_system_clipboard(&mode, &"x".repeat(300_000));
    is_now("other");
    phone_sends();
    write_system_clipboard_png(&mode, TINY_PNG);
    is_now("image");
    assert!(status()["last"]["width"].as_u64().is_some_and(|w| w > 0));
    #[cfg(target_os = "linux")]
    {
        let copies = |args: &[&str]| {
            let (program, first): (_, &[&str]) = match &*mode {
                "x11" => ("xclip", &["-selection", "clipboard", "-i", "/dev/null"]),
                _ => ("wl-copy", &[]),
            };
            let mut command = Command::new(program);
            command.args(first).args(args).stdin(Stdio::null());
            command.stdout(Stdio::null()).stderr(Stdio::null());
            let status = spawn(&mut command).wait().expect("wait");
            assert!(status.success(), "{program} {args:?}");
        };
        phone_sends();
        copies(&["-t", "application/x-something"]);
        is_now("other");
        if mode == "wayland" {
            phone_sends();
            copies(&["--clear"]);
            is_now("none");
        } else {
            phone_sends();
            let secret = X11Owner::secret("a password");
            is_now("hidden");
            drop(secret); // its program ends, and the clipboard is empty
            is_now("none");

            // A program that answers only after a device has sent something newer.
            let gate = Arc::new(std::sync::Barrier::new(2));
            let slow = X11Owner::slow_secret("old", Some(Arc::clone(&gate)));
            gate.wait();
            phone_sends();
            gate.wait();
            drop(slow);
            thread::sleep(Duration::from_millis(300));
            assert_eq!(status()["last"]["device"], id, "the old text came too late");
        }
    }
    #[cfg(target_os = "macos")]
    {
        phone_sends();
        set_macos_concealed("a password");
        is_now("hidden");
    }
    phone_sends();
    d.choose("deny", id, &["clipboard"]);
    is_now("none");
    d.stop();
    assert!(!d.stderr_text().contains("héllo"), "the log has it");
}

/// On X11 the connection of the daemon is cut, on Wayland the desktop ends.
#[cfg(target_os = "linux")]
#[test]
fn nothing_is_the_last_when_the_desktop_is_gone() {
    use x11rb::protocol::xproto::ConnectionExt as _;
    let Some((mode, _guard)) = alone("nothing_is_the_last") else {
        return;
    };
    let tmp = DaemonGuard::new_temp();
    let mut sway = (mode == "wayland").then(|| common::sway::Sway::start(tmp.path(), ""));
    let mut d = DaemonGuard::start(DaemonOptions {
        allow: &["clipboard"],
        wayland_display: sway.as_ref().map(|sway| sway.socket.clone()),
        ..Default::default()
    });
    let peer = paired(&d, "11111111111111111111111111111119", "LastPeer");
    let last = || {
        let status = clipboard_status(&d);
        status["last"]["kind"].clone()
    };
    peer.send(&Packet::clipboard("before"));
    wait_until("the text of the device", || last() == "text");
    if let Some(sway) = sway.take() {
        drop(sway);
    } else {
        let (conn, _) = x11rb::connect(None).expect("connect");
        let clipboard = conn.intern_atom(false, b"CLIPBOARD").expect("ask");
        let clipboard = clipboard.reply().expect("an answer").atom;
        let owner = conn.get_selection_owner(clipboard).expect("ask");
        let owner = owner.reply().expect("an answer").owner;
        let kill = conn.kill_client(owner).expect("send");
        kill.check().expect("cut");
    }
    wait_until("nothing", || last() == "none");
    peer.send(&Packet::clipboard("after"));
    thread::sleep(Duration::from_millis(300));
    assert_eq!(last(), "none", "it could not be copied");
    d.stop();
}

/// It comes as a file does, but it needs the right to the clipboard too.
#[cfg(feature = "files")]
#[test]
fn a_shared_text_needs_the_right_to_the_clipboard() {
    let Some((mode, _guard)) = alone("a_shared_text_needs_the_right_to_the_clipboard") else {
        return;
    };
    fn shared(text: &str) -> Packet {
        let mut share = Packet::ping(None);
        share.packet_type = "kdeconnect.share.request".to_owned();
        share.body.insert("text".to_owned(), json!(text));
        share
    }
    let mut d = DaemonGuard::start(DaemonOptions {
        allow: &["clipboard", "files"],
        ..Default::default()
    });
    let both = paired(&d, &"1a".repeat(16), "Both");
    both.send(&shared("from both"));
    wait_for_clipboard(&mode, "from both", Duration::from_secs(2));

    // The clipboard is on, for the other device.
    d.allow = &["files"];
    let only_files = paired(&d, &"2b".repeat(16), "Files");
    only_files.send(&shared("from files"));
    wait_until("the text is kept", || {
        let out = d.run_cli(&["files", "text"]);
        String::from_utf8_lossy(&out.stdout).contains("from files")
    });
    thread::sleep(Duration::from_millis(300));
    assert_eq!(read_system_clipboard(&mode), "from both");
    assert!(both.recv_clipboard(Duration::from_millis(100)).is_none());
    d.stop();
}

/// It is a text that comes from there: it needs only that way, also to be shown.
#[cfg(feature = "files")]
#[test]
fn a_shared_text_needs_only_the_way_here() {
    let Some((mode, _guard)) = alone("a_shared_text_needs_only_the_way_here") else {
        return;
    };
    let mut d = DaemonGuard::start(DaemonOptions {
        allow: &["clipboard-receive", "files"],
        ..Default::default()
    });
    let peer = paired(&d, &"3c".repeat(16), "OneWay");
    let mut share = Packet::ping(None);
    share.packet_type = "kdeconnect.share.request".to_owned();
    share.body.insert("text".to_owned(), json!("shared"));
    peer.send(&share);
    wait_for_clipboard(&mode, "shared", Duration::from_secs(2));
    let shown = d.ipc_call("clipboard", json!({ "show": true }));
    assert_eq!(shown.result.expect("status")["text"], "shared");
    d.stop();
}

/// Each way has its own right, for the texts and for the pictures.
#[test]
fn a_clipboard_that_goes_one_way_never_goes_the_other() {
    let Some((mode, _guard)) = alone("a_clipboard_that_goes_one_way") else {
        return;
    };
    let mut d = DaemonGuard::start(DaemonOptions {
        allow: &["clipboard-images-send"],
        ..Default::default()
    });
    let mut peer = paired(&d, &"3c".repeat(16), "OneWay");
    let texts = |peer: &RawLinkPeer, wait| peer.recv_type(wait, packet::TYPE_CLIPBOARD);
    let (soon, quiet) = (Duration::from_secs(2), Duration::from_millis(500));

    // From here to there. It sends all the same, and nothing of that arrives.
    write_system_clipboard(&mode, "mine");
    assert!(texts(&peer, soon).is_some());
    peer.send(&Packet::clipboard("theirs"));
    peer.send(&Packet::clipboard_connect("theirs", i64::MAX));
    peer.send(&Packet::clipboard_file("1.png"));
    thread::sleep(quiet);
    assert_eq!(read_system_clipboard(&mode), "mine");

    // From there to here.
    d.choose("deny", &peer.id, &["clipboard"]);
    peer.choose(&d, "allow", &["clipboard-images-receive"]);
    write_system_clipboard(&mode, "only here");
    assert!(texts(&peer, quiet).is_none(), "nobody gets it");
    for _ in 0..2 {
        // The second time it is new again, as something was copied here in between.
        peer.send(&Packet::clipboard("theirs"));
        wait_for_clipboard(&mode, "theirs", soon);
        write_system_clipboard(&mode, "secret");
        assert!(texts(&peer, quiet).is_none(), "nobody gets it");
    }

    // Both ways again. What was copied before that stays here.
    peer.choose(&d, "allow", &["clipboard"]);
    let late = peer.recv_type(quiet, packet::TYPE_CLIPBOARD_CONNECT);
    assert!(late.is_none(), "{late:?}");
    write_system_clipboard(&mode, "for both");
    let sent = texts(&peer, soon).expect("a copy");
    assert_eq!(sent.body_str("content"), Some("for both"));
    d.stop();
}

/// The right counts before the clipboard hears of it: that waits for its turn behind other changes. A link in between must not
/// bring what was copied while nobody got it.
#[test]
fn what_was_copied_before_the_right_stays_here_while_another_change_waits() {
    let Some((mode, _guard)) = alone("what_was_copied_before_the_right_stays_here") else {
        return;
    };
    let mut d = DaemonGuard::start(DaemonOptions {
        allow: &["clipboard-receive"],
        env: vec![("DESKWEAVE_TEST_SYNC_MS", "900".to_owned())],
        ..Default::default()
    });
    let mut peer = paired(&d, &"3c".repeat(16), "OneWay");
    let id = peer.id.clone();
    write_system_clipboard(&mode, "only here");
    wait_until("it is known here", || {
        clipboard_status(&d)["last"]["kind"] == "text"
    });
    thread::scope(|scope| {
        let others = ["arrivals", "mdns"].repeat(2);
        for other in others {
            scope.spawn(|| d.run_cli(&["feature", "on", other]));
        }
        thread::sleep(Duration::from_millis(100));
        let allows = scope.spawn(|| d.choose("allow", &id, &["clipboard-send"]));
        while !allows.is_finished() {
            peer.connect_again(&d);
            let sent = peer.recv_type(Duration::from_millis(300), packet::TYPE_CLIPBOARD_CONNECT);
            assert!(sent.is_none(), "{sent:?}");
        }
    });
    peer.connect_again(&d);
    write_system_clipboard(&mode, "for both");
    let sent = peer.recv_type(Duration::from_secs(2), packet::TYPE_CLIPBOARD);
    assert_eq!(sent.expect("a copy").body_str("content"), Some("for both"));
    d.stop();
}

/// A Mac looks only while a device is connected, and only twice a second.
#[test]
fn what_was_copied_before_the_right_stays_here_if_nobody_has_looked() {
    let Some((mode, _guard)) = alone("what_was_copied_before_nobody_looked") else {
        return;
    };
    for is_away in [true, false] {
        let mut d = DaemonGuard::start(DaemonOptions {
            allow: &["clipboard-receive"],
            ..Default::default()
        });
        let mut peer = paired(&d, &"3c".repeat(16), "OneWay");
        if is_away {
            peer.hang_up();
            wait_until("it is away", || {
                d.find_device(&peer.id).expect("it")["connected"] == false
            });
        }
        write_system_clipboard(&mode, "only here");
        if mode != "macos" {
            wait_until("it is known here", || {
                clipboard_status(&d)["last"]["kind"] == "text"
            });
        }
        d.choose("allow", &peer.id, &["clipboard"]);
        let before = packet::now_millis() - 60_000;
        peer.connect_again(&d);
        peer.send(&Packet::clipboard_connect("older, there", before));
        let sent = peer.recv_clipboard(Duration::from_millis(1500));
        assert!(sent.is_none(), "away: {is_away}, {sent:?}");
        assert_eq!(read_system_clipboard(&mode), "only here");
        write_system_clipboard(&mode, "for both");
        let sent = peer.recv_type(Duration::from_secs(2), packet::TYPE_CLIPBOARD);
        assert_eq!(sent.expect("a copy").body_str("content"), Some("for both"));
        d.stop();
    }
}

/// Also when it goes both ways from now on.
#[test]
fn an_older_text_of_a_device_does_not_replace_a_newer_one() {
    let Some((mode, _guard)) = alone("an_older_text_of_a_device") else {
        return;
    };
    let mut d = DaemonGuard::start(DaemonOptions {
        allow: &["clipboard-receive"],
        ..Default::default()
    });
    let mut peer = paired(&d, &"3c".repeat(16), "OneWay");
    let then = packet::now_millis();
    peer.send(&Packet::clipboard("older, there"));
    wait_for_clipboard(&mode, "older, there", Duration::from_secs(2));
    write_system_clipboard(&mode, "newer, here");
    wait_until("it is known here", || {
        clipboard_status(&d)["last"]["device"].is_null()
    });
    peer.choose(&d, "allow", &["clipboard-send"]);
    peer.send(&Packet::clipboard_connect("older, there", then));
    thread::sleep(Duration::from_millis(500));
    assert_eq!(read_system_clipboard(&mode), "newer, here");
    let now = packet::now_millis() + 1000;
    peer.send(&Packet::clipboard_connect("newest, there", now));
    wait_for_clipboard(&mode, "newest, there", Duration::from_secs(2));
    d.stop();
}

#[test]
fn outgoing_sends_clipboard_once() {
    let Some((mode, _guard)) = alone("outgoing_sends_clipboard_once") else {
        return;
    };

    let (mut d, _) = start();
    let peer = paired(&d, "22222222222222222222222222222222", "ClipPeer2");

    let sample = "deskweave-outgoing-unique-94827";
    write_system_clipboard(&mode, sample);

    let pkt = peer
        .recv_type(Duration::from_secs(2), packet::TYPE_CLIPBOARD)
        .expect("peer receives outgoing kdeconnect.clipboard");
    assert_eq!(pkt.body_str("content"), Some(sample));
    assert!(
        peer.recv_type(Duration::from_millis(500), packet::TYPE_CLIPBOARD)
            .is_none(),
        "expected clipboard text to be sent exactly once"
    );
    d.stop();
    assert!(
        !d.stderr_text().contains(sample),
        "daemon logged clipboard text"
    );
}

#[test]
fn a_missing_computer_is_called_when_something_is_copied() {
    let Some((mode, _guard)) = alone("a_missing_computer_is_called_when_something_is_copied")
    else {
        return;
    };
    let tmp = DaemonGuard::new_temp();
    common::save_device(&tmp, "laptop", &["clipboard"], Ipv4Addr::LOCALHOST);
    let there = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("listen");
    there.set_nonblocking(true).expect("nonblocking");
    let options = DaemonOptions {
        discovery_targets: there.local_addr().expect("address").to_string(),
        allow: &["clipboard"],
        ..DaemonOptions::default()
    };
    let _daemon = DaemonGuard::start_in(tmp, options);
    // macOS does not tell of a copy. We look for one only while somebody is there who gets it.
    #[cfg(target_os = "macos")]
    let _somebody = paired(&_daemon, &"b".repeat(32), "Somebody");
    thread::sleep(Duration::from_secs(1));
    assert!(there.accept().is_err(), "nothing was copied yet");
    let mut copies = 0;
    wait_until("a call", || {
        copies += 1;
        write_system_clipboard(&mode, &format!("copy {copies}"));
        there.accept().is_ok()
    });
}

#[test]
fn off_ignores_incoming_and_outgoing() {
    let Some((mode, _guard)) = alone("off_ignores_incoming_and_outgoing") else {
        return;
    };

    let mut d = DaemonGuard::start(DaemonOptions::default());
    let peer = paired(&d, "33333333333333333333333333333333", "ClipPeer3");

    let initial = "stay-local-when-off-111";
    write_system_clipboard(&mode, initial);
    wait_for_clipboard(&mode, initial, Duration::from_secs(1));

    peer.send(&Packet::clipboard("should-not-apply-222"));
    assert!(
        peer.recv_clipboard(Duration::from_millis(600)).is_none(),
        "sync is off; local clipboard must not be sent"
    );
    assert_eq!(
        read_system_clipboard(&mode),
        initial,
        "sync is off; incoming packet must not overwrite clipboard"
    );
    d.stop();
}

#[test]
fn allowed_and_denied_while_connected() {
    let Some((mode, _guard)) = alone("allowed_and_denied_while_connected") else {
        return;
    };

    let mut d = DaemonGuard::start(DaemonOptions::default());
    let mut peer = paired(&d, "34343434343434343434343434343434", "ClipPeer34");

    d.choose("allow", &peer.id, &["clipboard"]);
    check_backend(&d);
    peer.connect_again(&d);
    peer.send(&Packet::clipboard("after-turning-on"));
    wait_for_clipboard(&mode, "after-turning-on", Duration::from_secs(2));

    let backend = || {
        let status = clipboard_status(&d);
        status["backend"].as_str().expect("backend").to_owned()
    };
    d.choose("deny", &peer.id, &["clipboard"]);
    assert_eq!(backend(), "none", "it was the last device");
    peer.connect_again(&d);
    peer.send(&Packet::clipboard("after-turning-off"));
    thread::sleep(Duration::from_millis(300));
    assert_ne!(read_system_clipboard(&mode), "after-turning-off");

    d.choose("allow", &peer.id, &["clipboard"]);
    assert_ne!(backend(), "none");
    assert!(d.run_cli(&["unpair", &peer.id]).status.success());
    wait_until("nothing runs after unpairing", || backend() == "none");
    d.stop();
}

#[test]
fn commands_at_the_same_time_run_one_after_the_other() {
    let Some((_, _guard)) = alone("commands_at_the_same_time_run_one_after_the_other") else {
        return;
    };
    let mut d = DaemonGuard::start(DaemonOptions::default());
    let peer = paired(&d, &"35".repeat(16), "ClipPeer35");
    let choose = |verb: &str| d.ipc_call(verb, json!({ "id": peer.id, "features": ["clipboard"] }));
    for round in 0..20 {
        assert!(choose("allow").ok);
        thread::scope(|s| {
            s.spawn(|| choose("deny"));
            s.spawn(|| choose("allow"));
        });
        let status = clipboard_status(&d);
        let runs = status["backend"] != "none";
        assert_eq!(status["sync"], runs, "round {round}: {status}");
    }
    d.stop();
}

#[cfg(target_os = "linux")]
#[test]
fn turning_off_and_on_leaks_nothing() {
    let Some((mode, _guard)) = alone("turning_off_and_on_leaks_nothing") else {
        return;
    };

    let mut d = DaemonGuard::start(DaemonOptions::default());
    let pid = d.pid().expect("pid");
    let peer = paired(&d, &"36".repeat(16), "ClipPeer36");
    // (threads, open files, allocated memory in KiB)
    let usage = || {
        let status = fs::read_to_string(format!("/proc/{pid}/status")).expect("status");
        let field = |name: &str| -> usize {
            let line = status.lines().find_map(|l| l.strip_prefix(name));
            let value = line.expect("field").split_whitespace().next();
            value.expect("value").parse().expect("number")
        };
        let files = fs::read_dir(format!("/proc/{pid}/fd")).expect("fd");
        (field("Threads:"), files.count(), field("RssAnon:"))
    };
    // The daemon closes the connection of a command only after the command has ended. So count
    // when nothing has changed for a moment. What leaks stays, and is still counted.
    let settled = || {
        let (mut last, mut since, start) = (usage(), Instant::now(), Instant::now());
        while since.elapsed() < Duration::from_millis(300) {
            assert!(
                start.elapsed() < common::WAIT_TIMEOUT,
                "never at rest: {last:?}"
            );
            thread::sleep(Duration::from_millis(25));
            let now = usage();
            if (now.0, now.1) != (last.0, last.1) {
                since = Instant::now();
            }
            last = now;
        }
        last
    };
    let round = |text: &str| {
        d.choose("allow", &peer.id, &["clipboard"]);
        write_system_clipboard(&mode, text);
        d.choose("deny", &peer.id, &["clipboard"]);
    };
    let rounds = || (0..20).for_each(|i| round(&format!("round {i}")));
    // Each change leaves a task that calls the device once it has waited. That is no leak: when the first ones have
    // ended, the next ones take their memory. But how many wait at once depends on how fast the rounds are, and the most
    // so far stays with the daemon. A leak grows each time.
    let grew = || {
        thread::sleep(deskweave::link::CALL_AGAIN_AFTER);
        let before = settled();
        rounds();
        // The daemon may still have the connection of the last command. A leak never goes away.
        let after = common::until_some("no more threads and files than before", || {
            let now = usage();
            (now.0 <= before.0 && now.1 <= before.1).then_some(now)
        });
        println!("KiB: {} then {}", before.2, after.2);
        after.2 > before.2 + 64
    };
    rounds();
    assert!((0..4).any(|_| !grew()), "it grows each time");
    d.stop();
}

#[test]
fn concealed_skipped_then_allowed() {
    let Some((mode, _guard)) = alone("concealed_skipped_then_allowed") else {
        return;
    };
    if mode == "wayland" {
        println!(
            "concealed_skipped_then_allowed: skipped on Wayland (wl-copy cannot set two MIME types; covered by unit tests)"
        );
        return;
    }

    let (mut d, _) = start();
    let peer = paired(&d, "44444444444444444444444444444444", "ClipPeer4");

    let secret1 = "concealed-secret-one-999";
    #[cfg(target_os = "linux")]
    let _owner1 = X11Owner::secret(secret1);
    #[cfg(target_os = "macos")]
    set_macos_concealed(secret1);
    #[cfg(windows)]
    by_windows::copy_a_secret(secret1);

    assert!(
        peer.recv_clipboard(Duration::from_millis(700)).is_none(),
        "concealed item must not be sent when sendConcealed is false"
    );

    assert!(d.ipc_call("clipboard", json!({ "sendConcealed": true })).ok);

    let secret2 = "concealed-secret-two-888";
    #[cfg(target_os = "linux")]
    let _owner2 = X11Owner::secret(secret2);
    #[cfg(target_os = "macos")]
    set_macos_concealed(secret2);
    #[cfg(windows)]
    by_windows::copy_a_secret(secret2);

    // macOS: `osascript` takes about a second to start on CI runners, then the daemon notices the
    // change on its next 500 ms check, so allow 5 s (review fix, PR #12).
    let pkt = peer
        .recv_type(Duration::from_secs(5), packet::TYPE_CLIPBOARD)
        .expect("concealed item sent once sendConcealed is true");
    assert_eq!(pkt.body_str("content"), Some(secret2));

    assert!(
        d.ipc_call("clipboard", json!({ "sendConcealed": false }))
            .ok
    );
    let later = paired(&d, "45454545454545454545454545454545", "ClipPeer4b");
    let got = later.recv_type(Duration::from_millis(700), packet::TYPE_CLIPBOARD_CONNECT);
    assert!(got.is_none(), "it is forgotten");
    d.stop();
    assert!(!d.stderr_text().contains(secret1));
    assert!(!d.stderr_text().contains(secret2));
}

#[test]
fn connect_packet_sent_on_new_paired_peer() {
    let Some((mode, _guard)) = alone("connect_packet_sent_on_new_paired_peer") else {
        return;
    };

    let (mut d, _) = start();

    // The clipboard is only watched for a device that may use it.
    let seed = paired(&d, "55555555555555555555555555555550", "ClipSeed");

    let sample = "copied-before-connect-555";
    write_system_clipboard(&mode, sample);
    let pkt = seed
        .recv_type(Duration::from_secs(2), packet::TYPE_CLIPBOARD)
        .expect("seed peer receives clipboard before second peer connects");
    assert_eq!(pkt.body_str("content"), Some(sample));

    let peer = paired(&d, "55555555555555555555555555555555", "ClipPeer5");

    let pkt = peer
        .recv_type(Duration::from_secs(2), packet::TYPE_CLIPBOARD_CONNECT)
        .expect("new paired peer receives kdeconnect.clipboard.connect");
    assert_eq!(pkt.body_str("content"), Some(sample));
    assert!(
        pkt.body_i64("timestamp").unwrap_or(0) > 0,
        "expected non-zero timestamp"
    );
    d.stop();
}

#[test]
fn large_text_round_trips_both_ways() {
    let Some((mode, _guard)) = alone("large_text_round_trips_both_ways") else {
        return;
    };

    let (mut d, _) = start();
    let peer = paired(&d, "66666666666666666666666666666666", "ClipPeer6");

    let incoming = "L".repeat(200_000);
    peer.send(&Packet::clipboard(&incoming));
    wait_for_clipboard(&mode, &incoming, Duration::from_secs(3));

    let outgoing = "R".repeat(200_000);
    write_system_clipboard(&mode, &outgoing);
    let pkt = peer
        .recv_type(Duration::from_secs(3), packet::TYPE_CLIPBOARD)
        .expect("peer receives 200 KB outgoing clipboard");
    assert_eq!(pkt.body_str("content"), Some(outgoing.as_str()));
    d.stop();
}

const TINY_PNG: &[u8] = include_bytes!("fixtures/tiny.png");

fn free_payload_port_range() -> (u16, u16) {
    let base = common::free_ports(5);
    (base, base + 4)
}

/// A program that has copied one thing in several types, and gives them to all who ask.
#[cfg(target_os = "linux")]
struct X11Owner {
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

#[cfg(target_os = "linux")]
impl X11Owner {
    fn start(types: &[(&str, &[u8])]) -> Self {
        Self::start_slow(types, None)
    }

    /// As a password manager copies it.
    fn secret(text: &str) -> Self {
        Self::slow_secret(text, None)
    }

    fn slow_secret(text: &str, gate: Option<Arc<std::sync::Barrier>>) -> Self {
        let hint = ("x-kde-passwordManagerHint", &b"secret"[..]);
        Self::start_slow(&[("UTF8_STRING", text.as_bytes()), hint], gate)
    }

    /// With `gate` it waits there when it is asked for the first type, and once more before it answers.
    fn start_slow(types: &[(&str, &[u8])], gate: Option<Arc<std::sync::Barrier>>) -> Self {
        use std::sync::atomic::{AtomicBool, Ordering};
        use x11rb::protocol::xproto::{AtomEnum, PropMode};
        use x11rb::wrapper::ConnectionExt as _;

        let owner = X11SlowOwner::start();
        let content = types
            .iter()
            .map(|(name, content)| (owner.atom(name), content.to_vec()));
        let content: Vec<_> = content.collect();
        let targets = owner.atom("TARGETS");
        let mut names = vec![targets];
        names.extend(content.iter().map(|(atom, _)| atom));
        owner.own();

        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let thread = thread::spawn(move || {
            while !stopped.load(Ordering::Relaxed) {
                let Some(e) = owner.question() else {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let (conn, mode) = (&owner.conn, PropMode::REPLACE);
                if e.target == targets {
                    conn.change_property32(mode, e.requestor, e.property, AtomEnum::ATOM, &names)
                        .expect("types");
                } else if let Some((_, bytes)) = content.iter().find(|(atom, _)| *atom == e.target)
                {
                    if let Some(gate) = gate.as_ref().filter(|_| e.target == content[0].0) {
                        gate.wait();
                        gate.wait();
                    }
                    conn.change_property8(mode, e.requestor, e.property, e.target, bytes)
                        .expect("content");
                } else {
                    owner.answer(e, x11rb::NONE);
                    continue;
                }
                owner.answer(e, e.property);
            }
        });
        Self {
            stop,
            thread: Some(thread),
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for X11Owner {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

/// `text`: more that the board takes, as a line of the script.
#[cfg(target_os = "macos")]
fn set_macos_png(png: &[u8], text: &str) {
    let tmp = tempfile::Builder::new()
        .suffix(".png")
        .tempfile()
        .expect("temp png");
    fs::write(tmp.path(), png).expect("write temp png");
    let path = tmp.path().to_string_lossy();
    let script = format!(
        r#"ObjC.import('AppKit');
var d = $.NSData.dataWithContentsOfFile($( '{path}' ));
var pb = $.NSPasteboard.generalPasteboard;
pb.clearContents;
{text}
pb.setDataForType(d, $.NSPasteboardTypePNG);
"#
    );
    assert!(osascript(&script));
}

#[cfg(target_os = "macos")]
fn set_macos_tiff_from_png(png: &[u8]) {
    let tmp_png = tempfile::Builder::new()
        .suffix(".png")
        .tempfile()
        .expect("temp png");
    let tmp_tiff = tempfile::Builder::new()
        .suffix(".tiff")
        .tempfile()
        .expect("temp tiff");
    fs::write(tmp_png.path(), png).expect("write png");
    let sips = output(
        Command::new("sips")
            .args(["-s", "format", "tiff"])
            .arg(tmp_png.path())
            .args(["--out"])
            .arg(tmp_tiff.path()),
    )
    .status;
    assert!(sips.success(), "sips failed");
    let path = tmp_tiff.path().to_string_lossy();
    let script = format!(
        r#"ObjC.import('AppKit');
var d = $.NSData.dataWithContentsOfFile($( '{path}' ));
var pb = $.NSPasteboard.generalPasteboard;
pb.clearContents;
pb.setDataForType(d, $.NSPasteboardTypeTIFF);
"#
    );
    assert!(osascript(&script));
}

#[test]
fn images_off_ignores_local_and_incoming_image() {
    let Some((mode, _guard)) = alone("images_off_ignores_local_and_incoming_image") else {
        return;
    };

    let (mut d, (pmin, _)) = start();
    let mut peer = paired(&d, "77770000777700007777000077770001", "ImgOffPeer");
    d.choose("deny", &peer.id, &["clipboard-images"]);
    peer.connect_again(&d);

    write_system_clipboard_png(&mode, TINY_PNG);
    assert!(
        peer.recv_image(Duration::from_millis(700)).is_none(),
        "images off: copying PNG must send nothing"
    );

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, pmin)).expect("bind");
    listener.set_nonblocking(true).expect("nonblock");
    let mut pkt = Packet::clipboard_file("123456.png");
    pkt.with_payload_info(TINY_PNG.len() as u64, pmin);
    peer.send(&pkt);

    let deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < deadline {
        assert!(
            listener.accept().is_err(),
            "images off: daemon must not fetch incoming kdeconnect.clipboard.file"
        );
        thread::sleep(Duration::from_millis(20));
    }
    let status = clipboard_status(&d);
    assert_eq!(status["sync"], true);
    assert_eq!(status["notes"], json!([]), "it was told that we take none");
    d.stop();
}

#[test]
fn outgoing_image_sends_payload_and_matches_fixture() {
    let Some((mode, _guard)) = alone("outgoing_image_sends_payload_and_matches_fixture") else {
        return;
    };

    let (mut d, (pmin, pmax)) = start();
    let peer = paired(&d, "77770000777700007777000077770002", "ImgOutPeer");

    write_system_clipboard_png(&mode, TINY_PNG);
    let pkt = peer
        .recv_image(Duration::from_secs(3))
        .expect("peer receives outgoing kdeconnect.clipboard.file");
    let fname = pkt.body_str("filename").expect("filename present");
    assert!(fname.ends_with(".png"), "expected .png filename");
    let got = peer.fetch_payload(&pkt, (pmin, pmax));
    assert_eq!(got, TINY_PNG);
    d.stop();
    assert!(
        !d.stderr_text().contains(fname),
        "daemon must not log image filename"
    );
}

/// It may be one that a password manager marked.
#[test]
fn a_picture_cannot_be_fetched_when_passwords_stay_here_again() {
    let Some((mode, _guard)) = alone("a_picture_cannot_be_fetched_when_passwords_stay") else {
        return;
    };

    let (d, _) = start();
    let passwords = |go: bool| assert!(d.ipc_call("clipboard", json!({ "sendConcealed": go })).ok);
    passwords(true);
    let peer = paired(&d, &"7".repeat(32), "ImgSecretPeer");
    write_system_clipboard_png(&mode, TINY_PNG);
    let image = peer.recv_image(Duration::from_secs(3)).expect("an image");
    let port = image.payload_port().expect("a port");
    let is_open = || TcpListener::bind(("0.0.0.0", port)).is_err();
    passwords(true); // no change, so it stays
    assert!(is_open());
    passwords(false);
    // By itself the offer ends after 30 s.
    wait_until("the image is not offered any more", || !is_open());
    write_system_clipboard_png(&mode, TINY_PNG);
    let again = peer.recv_image(Duration::from_secs(3));
    assert!(again.is_some(), "copied again, it goes out");
}

/// Another device keeps images, so turning them off is not what ends it.
#[test]
fn an_unpaired_device_cannot_fetch_its_image_any_more() {
    let Some((mode, _guard)) = alone("an_unpaired_device_cannot_fetch_its_image") else {
        return;
    };

    let (d, _) = start();
    let peers = ["5", "6"].map(|n| paired(&d, &n.repeat(32), "ImgUnpairPeer"));
    write_system_clipboard_png(&mode, TINY_PNG);
    let [port, _] = peers.each_ref().map(|peer| {
        let image = peer.recv_image(Duration::from_secs(3));
        image.expect("an image").payload_port().expect("a port")
    });
    // The same address as the offer has: a Mac lets others listen on a narrower one beside it.
    let is_open = || TcpListener::bind(("0.0.0.0", port)).is_err();
    assert!(is_open());
    assert!(d.run_cli(&["unpair", &peers[0].id]).status.success());
    wait_until("the image is not offered any more", || !is_open());
    let status = clipboard_status(&d);
    assert_eq!(status["images"], true, "for the other device");
}

/// The images go with the text, also when only the text is named. What still comes from there keeps the images on.
#[test]
fn an_announced_image_ends_with_its_way() {
    let Some((mode, _guard)) = alone("an_announced_image_ends_with_its_way") else {
        return;
    };
    for gone in ["clipboard-images-send", "clipboard-send"] {
        let (mut d, _) = start();
        let peer = paired(&d, &"3c".repeat(16), "OneWay");
        write_system_clipboard(&mode, "before it");
        write_system_clipboard_png(&mode, TINY_PNG);
        let image = peer.recv_image(Duration::from_secs(3)).expect("an image");
        let port = image.payload_port().expect("a port");
        let is_open = || TcpListener::bind(("0.0.0.0", port)).is_err();
        assert!(is_open());
        d.choose("deny", &peer.id, &[gone]);
        assert!(!is_open(), "{gone}: it can still be fetched");
        assert_eq!(clipboard_status(&d)["images"], true, "from there to here");
        d.stop();
    }
}

/// With only its own way, there and then here.
#[test]
fn a_picture_goes_only_its_way() {
    let Some((mode, _guard)) = alone("a_picture_goes_only_its_way") else {
        return;
    };
    let ports = free_payload_port_range();
    let mut d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(ports.0),
        payload_port_max: Some(ports.1),
        allow: &["clipboard-images-send"],
        ..Default::default()
    });
    let mut peer = paired(&d, &"3c".repeat(16), "OneWay");
    let soon = Duration::from_secs(3);
    write_system_clipboard_png(&mode, TINY_PNG);
    let image = peer.recv_image(soon).expect("it goes there");
    assert_eq!(peer.fetch_payload(&image, ports), TINY_PNG);

    d.choose("deny", &peer.id, &["clipboard"]);
    let rights = ["clipboard-images-receive", "clipboard-send"];
    peer.choose(&d, "allow", &rights);
    let theirs = [TINY_PNG, b"theirs"].concat();
    let server = peer.offer_payload("1.png", theirs.clone(), ports.0);
    wait_for_clipboard_png(&mode, &theirs, soon);
    server.join().expect("payload server finished");
    let mut mine = TINY_PNG.to_vec();
    mine[19] ^= 7; // with the size of theirs it would be theirs, saved again
    write_system_clipboard_png(&mode, &mine);
    let quiet = Duration::from_secs(1);
    assert!(peer.recv_image(quiet).is_none(), "nobody gets it");

    // Known here while nobody got it, and copied again.
    peer.choose(&d, "allow", &["clipboard-images-send"]);
    write_system_clipboard_png(&mode, &mine);
    assert!(peer.recv_image(soon).is_some(), "now it goes");
    d.stop();
}

/// They wait for a connection as an image does, but do not count as open images.
#[cfg(feature = "files")]
#[test]
fn four_long_sends_do_not_hold_up_an_image() {
    let Some((mode, _guard)) = alone("four_long_sends_do_not_hold_up_an_image") else {
        return;
    };

    let ports = common::free_ports(8);
    let d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(ports),
        payload_port_max: Some(ports + 7),
        allow: &["clipboard", "files"],
        ..Default::default()
    });
    let file = d.tmp.path().join("file");
    std::fs::write(&file, "content").expect("write");
    let file = file.to_string_lossy();
    let peers = ["1", "2", "3", "4"].map(|n| {
        let peer = paired(&d, &n.repeat(32), "ImgSendPeer");
        let out = d.run_cli(&["send", "--no-wait", &peer.id, &file]);
        assert!(out.status.success(), "{out:?}");
        let is_file = |p: &Packet| p.packet_type == packet::TYPE_SHARE;
        let share = peer.recv_matching(Duration::from_secs(3), is_file);
        assert!(share.is_some(), "the file is announced");
        peer
    });
    write_system_clipboard_png(&mode, TINY_PNG);
    for peer in &peers {
        let image = peer.recv_image(Duration::from_secs(3));
        assert!(image.is_some(), "the image is announced");
    }
}

/// GPaste takes over each copied image and offers the same picture with other bytes.
#[test]
fn an_image_that_is_saved_again_goes_out_once_and_never_back() {
    let Some((mode, _guard)) = alone("an_image_that_is_saved_again") else {
        return;
    };
    let (pmin, pmax) = free_payload_port_range();
    let mut d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        payload_timeout_ms: Some(1000),
        allow: &["clipboard"],
        ..Default::default()
    });
    let mut peer = paired(&d, "77770000777700007777000077770013", "ImgAgainPeer");
    let saved_again = [TINY_PNG, b"again"].concat();
    let mut watcher = Watcher::start(&d, json!({})).expect("watch");

    if mode != "macos" {
        write_system_clipboard_png(&mode, TINY_PNG);
        write_system_clipboard_png(&mode, &saved_again);
        let first = peer.recv_image(Duration::from_secs(20));
        let size = first.expect("one image").payload_size;
        assert_eq!(size, i64::try_from(saved_again.len()).ok());
        assert!(peer.recv_image(Duration::from_millis(700)).is_none());
        let notes = || clipboard_status(&d)["notes"].clone();
        let not_fetched = || {
            let notes = notes();
            let note = notes[0].as_str().unwrap_or("");
            note.starts_with("ImgAgainPeer did not fetch the last image.")
        };
        loop {
            watcher.hears("clipboard");
            if not_fetched() {
                break;
            }
        }
        assert_eq!(clipboard_status(&d)["why"], "image_failed");
        d.choose("deny", &peer.id, &["clipboard-images"]);
        assert_eq!(notes(), json!([]), "of a device that may not have images");
        d.choose("allow", &peer.id, &["clipboard"]);
        peer.connect_again(&d);

        write_system_clipboard_png(&mode, &[TINY_PNG, b"second"].concat());
        assert!(peer.recv_image(Duration::from_secs(3)).is_some());
        wait_until("a second note", not_fetched);
        write_system_clipboard_png(&mode, &[TINY_PNG, b"third"].concat());
        let third = peer.recv_image(Duration::from_secs(3));
        peer.fetch_payload(&third.expect("the third image"), (pmin, pmax));
        wait_until("no note after an image got through", || {
            notes() == json!([])
        });
        write_system_clipboard_png(&mode, &[TINY_PNG, b"fourth"].concat());
        assert!(peer.recv_image(Duration::from_secs(3)).is_some());
        wait_until("a note for the received image to clear", not_fetched);
    }

    // On a slow Mac, the first start of the helper takes longer than the 2 s in which an image
    // counts as saved again.
    read_system_clipboard_png(&mode);
    let start = Instant::now();
    let srv = peer.offer_payload("1.png", TINY_PNG.to_vec(), pmin);
    wait_for_clipboard_png(&mode, TINY_PNG, Duration::from_secs(3));
    srv.join().expect("payload server finished");
    write_system_clipboard_png(&mode, &saved_again);
    let back = peer.recv_image(Duration::from_secs(1));
    let too_slow = start.elapsed() > Duration::from_secs(2);
    assert!(back.is_none() || too_slow, "the image went back");
    let status = clipboard_status(&d);
    assert_eq!(status["notes"], json!([]));
    d.stop();
}

/// Only while it is the last one, and only for whoever may send pictures. A clipboard manager may have it by then.
#[test]
fn the_picture_of_a_device_can_be_seen_while_it_is_the_last() {
    let Some((mode, _guard)) = alone("the_picture_of_a_device") else {
        return;
    };
    let (mut d, (_, pmax)) = start();
    let id = "77770000777700007777000077770015";
    let peer = paired(&d, id, "SeenPeer");
    assert!(d.picture().1.is_empty(), "nothing was copied");

    let sends = |png: &[u8]| {
        // The daemon takes the first free one for its own.
        let server = peer.offer_payload("1.png", png.to_vec(), pmax);
        wait_until("the picture of the device", || {
            let (last, picture) = d.picture();
            picture == png && last["device"] == id && last["kind"] == "image"
        });
        server.join().expect("payload server finished");
        d.picture().0["number"].clone()
    };
    // Both have the same size in pixels, and can come in the same second.
    let first = sends(TINY_PNG);
    let large = [TINY_PNG, &[7; 3_000_000]].concat();
    assert_ne!(sends(&large), first);

    if mode == "x11" {
        // A clipboard manager. The daemon has nothing any more, and must ask it.
        let (mut start, mut saved_again, mut n) = (Instant::now(), Vec::new(), 0);
        wait_until("the picture of the manager", || {
            // On a slow computer it may come too late, and counts as something new.
            n += 1;
            let large = [TINY_PNG, &vec![n; 3_000_000]].concat();
            sends(&large);
            saved_again = [&large, &b"again"[..]].concat();
            start = Instant::now();
            write_system_clipboard_png(&mode, &saved_again);
            (0..20).any(|_| {
                thread::sleep(Duration::from_millis(50));
                d.picture().1 == saved_again
            })
        });
        if start.elapsed() < Duration::from_secs(2) {
            // After this time the same bytes would count as something new.
            thread::sleep(Duration::from_millis(2100));
            for _ in 0..2 {
                let (last, picture) = d.picture();
                assert!(picture == saved_again, "{} bytes: {last}", picture.len());
                assert_eq!(last["device"], id);
            }
            let back = peer.recv_image(Duration::from_secs(1));
            assert!(back.is_none(), "looking at it sent it back");
        }
    }

    peer.send(&Packet::clipboard("a text"));
    wait_until("no picture beside a text", || {
        let (last, picture) = d.picture();
        last["kind"] == "text" && picture.is_empty()
    });
    // Else it may be reported after the next copy.
    wait_for_clipboard(&mode, "a text", Duration::from_secs(3));
    thread::sleep(Duration::from_millis(300));
    sends(TINY_PNG);
    let is_mine = |last: &Value| last["kind"] == "image" && last["device"].is_null();
    let mut n = 0;
    wait_until("no picture that was copied here", || {
        // Within 2 s after one of a device, one of the same size counts as that one, saved again.
        n += 1;
        write_system_clipboard_png(&mode, &[&large, &b"mine"[..], &[n]].concat());
        thread::sleep(Duration::from_millis(500));
        let (last, picture) = d.picture();
        assert!(picture.is_empty() || !is_mine(&last), "{last}");
        is_mine(&last)
    });

    sends(&large);
    d.choose("deny", id, &["clipboard-images"]);
    assert!(d.picture().1.is_empty(), "the right is gone");
    d.stop();
}

/// A clipboard manager has the picture, and it is slow.
#[cfg(target_os = "linux")]
#[test]
fn what_changes_while_the_picture_is_read_again_is_not_shown() {
    let Some((mode, _guard)) = alone("what_changes_while_the_picture_is_read_again") else {
        return;
    };
    if mode != "x11" {
        return println!("skipped: only X11 asks the clipboard manager");
    }
    let (mut d, (_, pmax)) = start();
    let id = "77770000777700007777000077770016";
    let peer = paired(&d, id, "SeenPeer");
    // Without it, the daemon would leave the clipboard alone as soon as the first one is gone.
    let _stays = paired(&d, "77770000777700007777000077770017", "OtherPeer");

    let signal = |to: &std::process::Child, signal: &str| common::signal(to.id(), signal);
    let ends = |mut program: std::process::Child| {
        program.kill().expect("ended");
        program.wait().expect("waited");
    };
    // What the window gets, and how long it waits, if this happens after it has asked. The manager stands still, and
    // `happens` can send it a signal.
    let asked_while = |happens: &dyn Fn(&std::process::Child)| {
        let (mut manager, mut n) = (None, 0);
        wait_until("the picture of the manager", || {
            // On a slow computer it may come too late, and counts as something new.
            n += 1;
            let picture = [TINY_PNG, &[n]].concat();
            let server = peer.offer_payload("1.png", picture.clone(), pmax);
            wait_until("the picture of the device", || d.picture().1 == picture);
            server.join().expect("payload server finished");
            let saved_again = [&picture, &b"again"[..]].concat();
            let mut xclip = Command::new("xclip");
            xclip.args(["-quiet", "-selection", "clipboard", "-t", "image/png", "-i"]);
            let mut child = spawn(xclip.stdin(Stdio::piped()).stderr(Stdio::null()));
            let mut stdin = child.stdin.take().expect("stdin");
            stdin.write_all(&saved_again).expect("write png");
            drop(stdin);
            if let Some(old) = manager.replace(child) {
                ends(old);
            }
            (0..20).any(|_| {
                thread::sleep(Duration::from_millis(50));
                d.picture().1 == saved_again
            })
        });
        let manager = manager.expect("it runs");
        signal(&manager, "-STOP");
        let (last, waited) = thread::scope(|scope| {
            let asked = scope.spawn(|| (Instant::now(), d.picture(), Instant::now()));
            thread::sleep(Duration::from_millis(200));
            happens(&manager);
            let (start, (last, picture), end) = asked.join().expect("an answer");
            assert!(picture.is_empty(), "{} bytes: {last}", picture.len());
            (last, end - start)
        });
        ends(manager);
        (last, waited)
    };
    let (last, waited) = asked_while(&|_| peer.send(&Packet::clipboard("newer")));
    assert_eq!(last["kind"], "text");
    assert!(waited < Duration::from_secs(2), "it waited for the old one");
    asked_while(&|manager| {
        d.choose("deny", id, &["clipboard-images"]);
        signal(manager, "-CONT");
    });
    d.stop();
}

/// The Mac sends an image at once.
#[cfg(target_os = "linux")]
#[test]
fn an_image_waits_a_moment_but_not_for_ever() {
    let Some((mode, _guard)) = alone("an_image_waits_a_moment") else {
        return;
    };
    let (mut d, _) = start();
    let peer = paired(&d, "77770000777700007777000077770014", "ImgWaitPeer");
    let next_image = || peer.recv_image(Duration::from_secs(1));

    // On a busy machine the text can come after the wait; then the image is rightly sent.
    let dropped = |name: &str, newer: &dyn Fn(&str)| {
        (0..5_u8).any(|n| {
            write_system_clipboard_png(&mode, &[TINY_PNG, name.as_bytes(), &[n]].concat());
            newer(&format!("{name} {n}"));
            next_image().is_none()
        })
    };
    assert!(dropped("text", &|text| write_system_clipboard(&mode, text)));
    assert!(dropped("device", &|text| {
        thread::sleep(Duration::from_millis(100));
        peer.send(&Packet::clipboard(text));
    }));

    for n in 0..10_u8 {
        write_system_clipboard_png(&mode, &[TINY_PNG, &[n]].concat());
        thread::sleep(Duration::from_millis(100));
    }
    assert!(next_image().is_some());
    assert!(next_image().is_some(), "each new image restarted the wait");
    d.stop();
}

#[test]
fn incoming_image_applies_and_does_not_echo() {
    let Some((mode, _guard)) = alone("incoming_image_applies_and_does_not_echo") else {
        return;
    };

    let (mut d, (pmin, _)) = start();
    let peer = paired(&d, "77770000777700007777000077770003", "ImgInPeer");

    let srv = peer.offer_payload("998877.PNG", TINY_PNG.to_vec(), pmin);
    wait_for_clipboard_png(&mode, TINY_PNG, Duration::from_secs(3));
    srv.join().expect("payload server finished");

    assert!(
        peer.recv_image(Duration::from_secs(1)).is_none(),
        "incoming image must not echo back"
    );
    d.stop();
    assert!(!d.stderr_text().contains("998877.PNG"));
}

/// First what is copied here, then what a device sends.
#[test]
fn the_same_text_after_an_image_gets_through() {
    let Some((mode, _guard)) = alone("the_same_text_after_an_image") else {
        return;
    };
    let (mut d, (pmin, pmax)) = start();
    let peer = paired(&d, "77770000777700007777000077770015", "SamePeer");
    let next = || peer.recv_clipboard(Duration::from_secs(10));

    // Each one gets there before the next one is copied.
    for _ in 0..2 {
        write_system_clipboard(&mode, "same");
        let text = next().expect("the text");
        assert_eq!(text.body_str("content"), Some("same"));
        write_system_clipboard_png(&mode, TINY_PNG);
        let image = next().expect("the image");
        assert_eq!(image.packet_type, packet::TYPE_CLIPBOARD_FILE);
        assert_eq!(peer.fetch_payload(&image, (pmin, pmax)), TINY_PNG);
    }

    let theirs = [TINY_PNG, b"theirs"].concat();
    for _ in 0..2 {
        peer.send(&Packet::clipboard("same"));
        wait_for_clipboard(&mode, "same", Duration::from_secs(10));
        let server = peer.offer_payload("1.png", theirs.clone(), pmin);
        wait_for_clipboard_png(&mode, &theirs, Duration::from_secs(10));
        server.join().expect("payload server finished");
    }
    let echo = peer.recv_clipboard(Duration::from_secs(1));
    assert!(echo.is_none(), "it went back");
    d.stop();
}

#[test]
fn a_slow_image_does_not_cover_what_is_newer() {
    let Some((mode, _guard)) = alone("a_slow_image_does_not_cover") else {
        return;
    };
    let (mut d, (pmin, _)) = start();
    let [slow, other] = ["18", "19"].map(|n| paired(&d, &n.repeat(16), "SlowPeer"));
    let long = Duration::from_secs(10);
    let mut dropped = 0;
    let mut while_it_comes = |newer: &dyn Fn()| {
        let image = [TINY_PNG, b"slow"].concat();
        let (server, go_on) = slow.offer_slow_payload("1.png", image, pmin);
        newer();
        go_on.send(()).expect("the server waits");
        server.join().expect("payload server finished");
        dropped += 1;
        wait_until("the image is dropped", || {
            d.stderr_text().matches("after something newer").count() == dropped
        });
    };

    while_it_comes(&|| {
        slow.send(&Packet::clipboard("same"));
        wait_for_clipboard(&mode, "same", long);
    });
    assert_eq!(read_system_clipboard(&mode), "same");
    // Nothing shows when the text that is known already was read. So one comes after it that the daemon only logs.
    while_it_comes(&|| {
        slow.send(&Packet::clipboard("same"));
        slow.send(&Packet::clipboard_connect("too old", 0));
        wait_until("the text was read", || {
            d.stderr_text().contains("ignoring connect packet")
        });
    });
    assert_eq!(read_system_clipboard(&mode), "same");
    // Another device offers an image meanwhile, which needs even longer.
    let newest = std::cell::Cell::new(None);
    while_it_comes(&|| {
        newest.set(Some(other.offer_slow_payload(
            "2.png",
            TINY_PNG.to_vec(),
            pmin + 1,
        )));
    });
    let (server, go_on) = newest.take().expect("the newest image");
    go_on.send(()).expect("the server waits");
    wait_for_clipboard_png(&mode, TINY_PNG, long);
    server.join().expect("payload server finished");
    d.stop();
}

/// The text is older than the image, but a device that takes no images has nothing newer.
#[test]
fn a_new_link_gets_the_text_before_an_image_only_without_images() {
    let Some((mode, _guard)) = alone("a_new_link_gets_the_text_before_an_image") else {
        return;
    };
    let (mut d, _) = start();
    let [mut only_text, mut both] = ["16", "17"].map(|n| paired(&d, &n.repeat(16), "LinkPeer"));
    d.choose("deny", &only_text.id, &["clipboard-images"]);
    only_text.hang_up();

    let next = |peer: &RawLinkPeer| {
        let packet = peer.recv_clipboard(Duration::from_secs(10)).expect("one");
        let text = packet.body_str("content").map(str::to_owned);
        (packet.packet_type, text)
    };
    let of = |kind: &str, text: &str| (kind.to_owned(), Some(text.to_owned()));
    write_system_clipboard(&mode, "before");
    assert_eq!(next(&both), of(packet::TYPE_CLIPBOARD, "before"));
    write_system_clipboard_png(&mode, TINY_PNG);
    assert_eq!(next(&both).0, packet::TYPE_CLIPBOARD_FILE);

    only_text.connect_again(&d);
    let connect = packet::TYPE_CLIPBOARD_CONNECT;
    assert_eq!(next(&only_text), of(connect, "before"));
    both.connect_again(&d);
    write_system_clipboard(&mode, "after");
    assert_eq!(next(&both), of(packet::TYPE_CLIPBOARD, "after"));
    d.stop();
}

#[test]
fn text_wins_over_image() {
    let Some((mode, _guard)) = alone("text_wins_over_image") else {
        return;
    };
    if mode == "wayland" {
        println!(
            "text_wins_over_image: skipped on Wayland (wl-copy cannot set two MIME types; covered by unit tests)"
        );
        return;
    }

    let (mut d, _) = start();
    let peer = paired(&d, "77770000777700007777000077770004", "TextWinsPeer");

    let sample = "text-wins-over-png-444";
    #[cfg(target_os = "linux")]
    let _owner = X11Owner::start(&[("UTF8_STRING", sample.as_bytes()), ("image/png", TINY_PNG)]);
    #[cfg(target_os = "macos")]
    set_macos_png(
        TINY_PNG,
        &format!("pb.setStringForType($('{sample}'), $.NSPasteboardTypeString);"),
    );
    #[cfg(windows)]
    by_windows::copy(&[
        (by_windows::format("PNG"), TINY_PNG),
        (by_windows::TEXT, &by_windows::wide(sample)),
    ]);

    let pkt = peer
        .recv_type(Duration::from_secs(2), packet::TYPE_CLIPBOARD)
        .expect("expected text packet when both text and image are offered");
    assert_eq!(pkt.body_str("content"), Some(sample));
    assert!(
        peer.recv_image(Duration::from_millis(600)).is_none(),
        "must not send image when text is offered"
    );
    d.stop();
}

#[test]
fn non_png_incoming_filename_ignored_without_fetch() {
    let Some((_, _guard)) = alone("non_png_incoming_filename_ignored_without_fetch") else {
        return;
    };

    let (mut d, (pmin, _)) = start();
    let peer = paired(&d, "77770000777700007777000077770005", "NonPngPeer");

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, pmin)).expect("bind");
    listener.set_nonblocking(true).expect("nonblock");

    let mut pkt = Packet::clipboard_file("private-notes.txt");
    pkt.with_payload_info(TINY_PNG.len() as u64, pmin);
    peer.send(&pkt);

    wait_until("daemon logs ignored non-image clipboard file", || {
        d.stderr_text()
            .contains("clipboard: ignored non-image clipboard file")
    });
    assert!(
        listener.accept().is_err(),
        "daemon must not fetch non-PNG clipboard file"
    );
    d.stop();
    assert!(
        !d.stderr_text().contains("private-notes.txt"),
        "daemon must never log filename"
    );
}

#[test]
fn short_payload_leaves_clipboard_unchanged() {
    let Some((mode, _guard)) = alone("short_payload_leaves_clipboard_unchanged") else {
        return;
    };

    let (mut d, (pmin, _)) = start();
    let peer = paired(&d, "77770000777700007777000077770006", "ShortImgPeer");

    let sentinel = "keep-this-clipboard-text-666";
    write_system_clipboard(&mode, sentinel);
    wait_for_clipboard(&mode, sentinel, Duration::from_secs(1));

    // Its last byte never comes, but it ends properly.
    let (server, _) = peer.offer_slow_payload("short.png", TINY_PNG.to_vec(), pmin);
    server.join().expect("short server joined");

    wait_until("daemon logs truncated payload failure", || {
        d.stderr_text().contains("image fetch from")
    });
    assert_eq!(read_system_clipboard(&mode), sentinel);
    d.stop();
}

#[cfg(target_os = "macos")]
#[test]
fn macos_tiff_is_sent_as_valid_png() {
    let Some((_, _guard)) = alone("macos_tiff_is_sent_as_valid_png") else {
        return;
    };

    let (mut d, (pmin, pmax)) = start();
    let peer = paired(&d, "77770000777700007777000077770007", "TiffPeer");

    set_macos_tiff_from_png(TINY_PNG);
    let pkt = peer
        .recv_image(Duration::from_secs(3))
        .expect("peer receives TIFF converted to PNG");
    let got = peer.fetch_payload(&pkt, (pmin, pmax));
    assert!(
        got.starts_with(deskweave::clipboard::PNG_SIGNATURE),
        "expected converted TIFF payload to start with PNG signature"
    );
    d.stop();
}

/// A program that has copied something, and answers when the test says so.
#[cfg(target_os = "linux")]
struct X11SlowOwner {
    conn: x11rb::rust_connection::RustConnection,
    root: u32,
    window: u32,
    clipboard: u32,
    data: u32,
}

#[cfg(target_os = "linux")]
impl X11SlowOwner {
    fn start() -> Self {
        use x11rb::connection::Connection as _;

        let (conn, screen) = x11rb::connect(None).expect("connect");
        let root = conn.setup().roots[screen].root;
        let mut owner = Self {
            conn,
            root,
            window: 0,
            clipboard: 0,
            data: 0,
        };
        owner.clipboard = owner.atom("CLIPBOARD");
        owner.data = owner.atom("DESKWEAVE_CLIP_DATA");
        owner.window = owner.new_window();
        owner
    }

    fn atom(&self, name: &str) -> u32 {
        use x11rb::protocol::xproto::ConnectionExt as _;

        let atom = self.conn.intern_atom(false, name.as_bytes());
        atom.expect("atom").reply().expect("atom").atom
    }

    fn new_window(&self) -> u32 {
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::{ConnectionExt as _, CreateWindowAux, WindowClass};

        let window = self.conn.generate_id().expect("id");
        let (class, aux) = (WindowClass::INPUT_ONLY, CreateWindowAux::new());
        self.conn
            .create_window(0, window, self.root, 0, 0, 1, 1, 0, class, 0, &aux)
            .expect("window");
        window
    }

    fn own(&self) {
        use x11rb::protocol::xproto::ConnectionExt as _;
        use x11rb::wrapper::ConnectionExt as _;

        self.conn
            .set_selection_owner(self.window, self.clipboard, x11rb::CURRENT_TIME)
            .expect("own");
        self.conn.sync().expect("sync");
    }

    fn question(&self) -> Option<x11rb::protocol::xproto::SelectionRequestEvent> {
        use x11rb::connection::Connection as _;
        use x11rb::protocol::Event;

        while let Some(event) = self.conn.poll_for_event().expect("event") {
            if let Event::SelectionRequest(e) = event {
                return Some(e);
            }
        }
        None
    }

    /// Copies, and returns the question for the text. `go_on` lets the one who asks work.
    fn copy(&self, mut go_on: impl FnMut()) -> x11rb::protocol::xproto::SelectionRequestEvent {
        while self.question().is_some() {}
        self.own();
        common::until_some("the question for the text", || {
            go_on();
            while let Some(e) = self.question() {
                if e.property == self.data {
                    return Some(e);
                }
                self.answer(e, x11rb::NONE);
            }
            None
        })
    }

    /// Wants to have what another program has copied, in its own window.
    fn ask(&self) {
        use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};
        use x11rb::wrapper::ConnectionExt as _;

        common::wait_until("another program has copied something", || {
            let now = self.conn.get_selection_owner(self.clipboard);
            now.expect("owner").reply().expect("owner").owner != self.window
        });
        let (kind, now) = (AtomEnum::STRING.into(), x11rb::CURRENT_TIME);
        self.conn
            .convert_selection(self.window, self.clipboard, kind, self.data, now)
            .expect("ask");
        self.conn.sync().expect("sync");
    }

    fn write(&self, window: u32) {
        use x11rb::protocol::xproto::{AtomEnum, PropMode};
        use x11rb::wrapper::ConnectionExt as _;

        let (mode, kind) = (PropMode::REPLACE, AtomEnum::STRING);
        self.conn
            .change_property8(mode, window, self.data, kind, b"secret")
            .expect("write");
        self.conn.sync().expect("sync");
    }

    fn put(&self, e: x11rb::protocol::xproto::SelectionRequestEvent, kind: u32, bytes: &[u8]) {
        use x11rb::protocol::xproto::PropMode;
        use x11rb::wrapper::ConnectionExt as _;

        self.conn
            .change_property8(PropMode::REPLACE, e.requestor, e.property, kind, bytes)
            .expect("write");
        self.conn.sync().expect("sync");
    }

    fn give(&self, e: x11rb::protocol::xproto::SelectionRequestEvent, kind: u32, bytes: &[u8]) {
        self.put(e, kind, bytes);
        self.answer(e, e.property);
    }

    fn give_types(&self, e: x11rb::protocol::xproto::SelectionRequestEvent, types: &[u32]) {
        use x11rb::protocol::xproto::{AtomEnum, PropMode};
        use x11rb::wrapper::ConnectionExt as _;

        let (mode, kind) = (PropMode::REPLACE, AtomEnum::ATOM);
        self.conn
            .change_property32(mode, e.requestor, e.property, kind, types)
            .expect("types");
        self.answer(e, e.property);
    }

    fn answer(&self, e: x11rb::protocol::xproto::SelectionRequestEvent, property: u32) {
        use x11rb::protocol::xproto::{
            ConnectionExt as _, EventMask, SELECTION_NOTIFY_EVENT, SelectionNotifyEvent,
        };
        use x11rb::wrapper::ConnectionExt as _;

        let answer = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: e.time,
            requestor: e.requestor,
            selection: e.selection,
            target: e.target,
            property,
        };
        self.conn
            .send_event(false, e.requestor, EventMask::NO_EVENT, answer)
            .expect("answer");
        self.conn.sync().expect("sync");
    }

    fn is_there(&self, window: u32) -> bool {
        use x11rb::protocol::xproto::ConnectionExt as _;

        let attributes = self.conn.get_window_attributes(window).expect("window");
        attributes.reply().is_ok()
    }

    /// Whether an answer waits there.
    fn has_answer(&self, window: u32) -> bool {
        use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};

        let property = self
            .conn
            .get_property(false, window, self.data, AtomEnum::ANY, 0, 0)
            .expect("property");
        property.reply().expect("property").type_ != x11rb::NONE
    }

    /// Whether any program could read what was copied.
    fn can_be_read(&self, window: u32) -> bool {
        use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};

        let property = self
            .conn
            .get_property(false, window, self.data, AtomEnum::ANY, 0, 9)
            .expect("property");
        property.reply().is_ok_and(|p| !p.value.is_empty())
    }
}

/// The clipboard of the daemon, and what it needs to run.
#[cfg(target_os = "linux")]
fn open_backend() -> (tokio::runtime::Runtime, deskweave::clipboard::Backend) {
    use deskweave::clipboard::{Backend, Tasks};

    let mut rt = tokio::runtime::Builder::new_current_thread();
    let rt = rt.enable_all().build().expect("runtime");
    let images = Arc::new(std::sync::atomic::AtomicUsize::new(1000));
    let backend = tokio::task::LocalSet::new().block_on(&rt, async {
        let mut backend = Backend::open(images, Tasks::default());
        backend.opened().await;
        backend
    });
    (rt, backend)
}

/// A slow program answers when something else has been copied already. What it says must not count
/// for the new copy, which is a secret here.
#[test]
#[cfg(target_os = "linux")]
fn each_answer_belongs_to_its_own_copy() {
    let name = "each_answer_belongs_to_its_own_copy";
    let Some(_guard) = alone(name).filter(|(mode, _)| mode == "x11") else {
        return;
    };
    // What the old program was asked for, and what it does then.
    let cases = [
        ("TARGETS", "refuses"),
        ("TARGETS", "gives it"),
        ("UTF8_STRING", "refuses"),
        ("UTF8_STRING", "gives it"),
        ("UTF8_STRING", "gives pieces"),
        ("UTF8_STRING", "has begun with pieces"),
        ("UTF8_STRING", "is silent"),
        ("x-kde-passwordManagerHint", "refuses"),
        ("x-kde-passwordManagerHint", "gives it"),
    ];
    // Without any program the X server would start anew after each case.
    let (first, second) = (X11SlowOwner::start(), X11SlowOwner::start());
    for (asked, case) in cases {
        for waits_for in ["the types", "the text"] {
            reads_the_second_copy(&first, &second, asked, case, waits_for);
        }
    }
}

/// `waits_for`: what the new program still has to say when the old one answers.
#[cfg(target_os = "linux")]
fn reads_the_second_copy(
    first: &X11SlowOwner,
    second: &X11SlowOwner,
    asked: &str,
    case: &str,
    waits_for: &str,
) {
    let about = format!("{asked}, {case}, {waits_for}");
    let (rt, mut backend) = open_backend();
    let mut run = || {
        let soon = Duration::from_millis(5);
        let next = async { tokio::time::timeout(soon, backend.next_change()).await };
        rt.block_on(next).ok()
    };
    let [targets, text, mark, incr] = [
        "TARGETS",
        "UTF8_STRING",
        "x-kde-passwordManagerHint",
        "INCR",
    ]
    .map(|name| first.atom(name));
    let mut question = |owner: &X11SlowOwner, target| {
        common::until_some(&format!("{about}: question {target}"), || {
            assert!(run().is_none(), "{about}: too early");
            owner.question().filter(|e| e.target == target)
        })
    };

    while first.question().or_else(|| second.question()).is_some() {}
    first.own();
    let mut old = question(first, targets);
    if asked != "TARGETS" {
        first.give_types(old, &[text, mark]);
        old = question(first, first.atom(asked));
    }
    let mut pieces = vec![];
    if case == "has begun with pieces" {
        first.give(old, incr, &[9, 0, 0, 0]);
        pieces = vec![&b""[..], b"old", b"old"];
    }
    second.own();
    let types = question(second, targets);
    let mut old_answers = || match (case, asked) {
        ("refuses", _) => first.answer(old, x11rb::NONE),
        ("gives it", "TARGETS") => first.give_types(old, &[text]),
        ("gives it", _) => first.give(old, text, b"old"),
        ("gives pieces", _) => {
            first.give(old, incr, &[9, 0, 0, 0]);
            pieces = vec![&b""[..], b"old", b"old"];
        }
        _ => {}
    };
    if waits_for == "the types" {
        old_answers();
    }
    second.give_types(types, &[text, mark]);
    // This question comes first.
    let is_secret = question(second, mark);
    let new = common::until_some("the question for the text", || second.question());
    if waits_for == "the text" {
        old_answers();
    }
    // The next piece, when the one before has been taken.
    while let Some(piece) = pieces.pop() {
        common::until_some(&format!("{about}: the piece is taken"), || {
            assert!(run().is_none(), "{about}: too early");
            (!first.has_answer(old.requestor)).then_some(())
        });
        first.put(old, text, piece);
    }
    second.give(new, text, b"new");
    second.give(is_secret, text, b"secret");
    let change = common::until_some(&about, &mut run);
    let got = (change.text.as_deref(), change.concealed);
    assert_eq!(got, (Some("new"), true), "{about}");
    rt.block_on(backend.close());
}

/// It has the mark of a secret, but does not say what is in it.
#[test]
#[cfg(target_os = "linux")]
fn a_mark_that_nobody_explains_is_a_secret() {
    let name = "a_mark_that_nobody_explains_is_a_secret";
    let Some(_guard) = alone(name).filter(|(mode, _)| mode == "x11") else {
        return;
    };
    let (rt, mut backend) = open_backend();
    let owner = X11SlowOwner::start();
    let [targets, text, mark] =
        ["TARGETS", "UTF8_STRING", "x-kde-passwordManagerHint"].map(|name| owner.atom(name));
    owner.own();
    let change = common::until_some("the copy", || {
        while let Some(e) = owner.question() {
            if e.target == targets {
                owner.give_types(e, &[text, mark]);
            } else if e.target == text {
                owner.give(e, text, b"new");
            } else {
                owner.answer(e, x11rb::NONE);
            }
        }
        let soon = Duration::from_millis(5);
        let next = async { tokio::time::timeout(soon, backend.next_change()).await };
        rt.block_on(next).ok()
    });
    assert_eq!(
        (change.text.as_deref(), change.concealed),
        (Some("new"), true)
    );
}

/// The X server keeps the windows of a killed run only while a program may still answer.
#[test]
#[cfg(target_os = "linux")]
fn a_program_that_ended_without_an_answer_is_forgotten() {
    let name = "a_program_that_ended_without_an_answer_is_forgotten";
    let Some(_guard) = alone(name).filter(|(mode, _)| mode == "x11") else {
        return;
    };
    let (rt, mut backend) = open_backend();
    let mut run = || {
        let soon = Duration::from_millis(5);
        let next = async { tokio::time::timeout(soon, backend.next_change()).await };
        rt.block_on(next).ok()
    };
    let silent = X11SlowOwner::start();
    silent.own();
    let asker = common::until_some("a question", || {
        run();
        silent.question()
    })
    .requestor;
    drop(silent);
    // More than there are windows to ask with.
    for text in ["1", "2", "3", "4", "5", "6", "7", "8", "9"] {
        let _owner = X11Owner::start(&[("UTF8_STRING", text.as_bytes())]);
        common::until_some("the copy", || {
            run().filter(|c| c.text.as_deref() == Some(text))
        });
    }
    drop(backend);
    let other = X11SlowOwner::start();
    common::wait_until("the window is gone", || !other.is_there(asker));
}

/// Every program could read it there, and the X server would keep the memory.
#[test]
#[cfg(target_os = "linux")]
fn nothing_stays_where_a_copy_was_read() {
    let name = "nothing_stays_where_a_copy_was_read";
    let Some(_guard) = alone(name).filter(|(mode, _)| mode == "x11") else {
        return;
    };
    let (rt, mut backend) = open_backend();
    let mut run = || {
        let soon = Duration::from_millis(5);
        let next = async { tokio::time::timeout(soon, backend.next_change()).await };
        rt.block_on(next).ok()
    };
    let owner = X11SlowOwner::start();
    let text = owner.atom("UTF8_STRING");

    let too_much = vec![b'a'; 11 << 20];
    let question = owner.copy(|| _ = run());
    owner.give(question, text, &too_much);
    common::wait_until("too much is taken away", || {
        run();
        !owner.has_answer(question.requestor)
    });

    let question = owner.copy(|| _ = run());
    owner.put(question, text, b"never answered");
    let _next = X11Owner::start(&[("UTF8_STRING", b"next")]);
    common::until_some("the next copy", || {
        run().filter(|c| c.text.as_deref() == Some("next"))
    });
    common::wait_until("the old text is taken away", || {
        run();
        !owner.has_answer(question.requestor)
    });
}

/// It begins to send pieces again and again.
#[test]
#[cfg(target_os = "linux")]
fn a_program_that_never_ends_its_answer_does_not_stop_the_clipboard() {
    use std::sync::atomic::Ordering;
    use x11rb::protocol::xproto::PropMode;
    use x11rb::wrapper::ConnectionExt as _;

    let name = "a_program_that_never_ends_its_answer_does_not_stop_the_clipboard";
    let Some(_guard) = alone(name).filter(|(mode, _)| mode == "x11") else {
        return;
    };
    let (rt, mut backend) = open_backend();
    let mut run = || {
        let next =
            async { tokio::time::timeout(Duration::from_millis(5), backend.next_change()).await };
        let _ = rt.block_on(next);
    };
    let (first, second) = (X11SlowOwner::start(), X11SlowOwner::start());
    first.own();
    let question = common::until_some("a question", || {
        run();
        first.question()
    });
    let is_over = std::sync::atomic::AtomicBool::new(false);
    let took = std::thread::scope(|scope| {
        scope.spawn(|| {
            let (start, incr) = (Instant::now(), first.atom("INCR"));
            while !is_over.load(Ordering::Relaxed) && start.elapsed() < Duration::from_secs(8) {
                let (window, property) = (question.requestor, question.property);
                let mode = PropMode::REPLACE;
                let written =
                    first
                        .conn
                        .change_property8(mode, window, property, incr, &[9, 0, 0, 0]);
                written.expect("write");
                first.conn.sync().expect("sync");
            }
        });
        second.own();
        let start = Instant::now();
        while second.question().is_none() && start.elapsed() < Duration::from_secs(8) {
            run();
        }
        is_over.store(true, Ordering::Relaxed);
        start.elapsed()
    });
    assert!(took < Duration::from_secs(4), "asked after {took:?}");
}

/// Later changes of the window that has read it are its own.
#[test]
#[cfg(target_os = "linux")]
fn a_large_copy_is_over_when_all_of_it_was_read() {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _};

    let name = "a_large_copy_is_over_when_all_of_it_was_read";
    let Some(_guard) = alone(name).filter(|(mode, _)| mode == "x11") else {
        return;
    };
    // More than fits in one message.
    let size = 17_000_000;
    let (rt, mut backend) = open_backend();
    backend.set_image(&std::rc::Rc::new(vec![7; size]));
    let reader = X11SlowOwner::start();
    let (window, property) = (reader.window, reader.data);
    let [selection, png] = [reader.clipboard, reader.atom("image/png")];
    let asked = (reader.conn).convert_selection(window, selection, png, property, 0_u32);
    asked.expect("ask").check().expect("ask");
    let mut piece = || {
        let next =
            async { tokio::time::timeout(Duration::from_millis(5), backend.next_change()).await };
        let _ = rt.block_on(next);
        // It is taken away with the reading, which asks for the next one.
        let piece = (reader.conn).get_property(true, window, property, AtomEnum::ANY, 0, u32::MAX);
        let piece = piece.expect("read").reply().expect("read");
        (piece.type_ != x11rb::NONE).then_some(piece.value)
    };
    assert_eq!(common::until_some("its size", &mut piece).len(), 4);
    let mut read = 0;
    loop {
        match common::until_some("a piece", &mut piece).len() {
            0 => break,
            more => read += more,
        }
    }
    assert_eq!(read, size);
    for _ in 0..50 {
        assert_eq!(piece(), None, "nobody asks any more");
    }
}

/// GNOME Shell crashes if it refuses a question of a window that is gone.
#[test]
#[cfg(target_os = "linux")]
fn the_window_that_reads_stays_until_the_last_answer() {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, PropMode};
    use x11rb::wrapper::ConnectionExt as _;

    let name = "the_window_that_reads_stays_until_the_last_answer";
    let Some(_guard) = alone(name).filter(|(mode, _)| mode == "x11") else {
        return;
    };
    let owner = X11SlowOwner::start();
    let hint = owner.atom("x-kde-passwordManagerHint");
    let types = [hint, AtomEnum::STRING.into()];

    let cases = [
        "refuses all",
        // It says that there are a hint and a text, and refuses to give them.
        "has a hint",
        // Something else is copied before the first answer, which comes too late or never.
        "copies again",
        // We copy something while a question is open.
        "we copy",
        "we copy, then it refuses",
    ];
    // There are three questions: for the types, and for UTF8_STRING and STRING, or for the hint and
    // STRING. So many of them are answered before the daemon ends.
    for (answered, case) in (0..=3).flat_map(|n| cases.map(|case| (n, case))) {
        let (rt, mut backend) = open_backend();
        assert_eq!(backend.name(), "x11");
        while owner.question().is_some() {}
        owner.own();
        let (mut asks, mut late) = (0, case == "copies again");
        let (mut asker, mut open) = (x11rb::NONE, None);
        let deadline = Instant::now() + common::WAIT_TIMEOUT;
        let mut done = false;
        while !done && open.is_none() {
            assert!(
                Instant::now() < deadline,
                "{answered}, {case}: {asks} questions"
            );
            let soon = Duration::from_millis(20);
            let read = async { tokio::time::timeout(soon, backend.next_change()).await };
            done = rt.block_on(read).is_ok();
            while let Some(e) = owner.question() {
                if std::mem::take(&mut late) {
                    owner.own();
                    continue;
                }
                (asks, asker) = (asks + 1, e.requestor);
                if asks > answered {
                    open = Some(e);
                    break;
                }
                if case == "has a hint" && asks == 1 {
                    let (mode, kind) = (PropMode::REPLACE, AtomEnum::ATOM);
                    let to = (e.requestor, e.property);
                    owner
                        .conn
                        .change_property32(mode, to.0, to.1, kind, &types)
                        .expect("types");
                    owner.answer(e, e.property);
                } else {
                    owner.answer(e, x11rb::NONE);
                }
            }
        }
        assert_eq!(done, answered == 3, "{answered}, {case}");
        let we_copy = case.starts_with("we copy");
        if we_copy {
            backend.set_text("ours");
        }
        let refuses = case == "we copy, then it refuses";
        if let Some(e) = open.filter(|_| refuses) {
            owner.answer(e, x11rb::NONE);
        }
        // It reads the last answer. And what a program sends just before it ends can be lost.
        let last = Duration::from_millis(100);
        let read = async { tokio::time::timeout(last, backend.next_change()).await };
        let _ = rt.block_on(read);
        drop(backend);
        thread::sleep(Duration::from_millis(200));
        let stays = case == "copies again" || (answered < 3 && !refuses);
        assert_eq!(owner.is_there(asker), stays, "{answered}, {case}");
        // What it copied ends with it all the same.
        let now = owner.conn.get_selection_owner(owner.clipboard);
        let now = now.expect("owner").reply().expect("owner").owner;
        let expected = if we_copy { x11rb::NONE } else { owner.window };
        assert_eq!(now, expected, "{answered}, {case}");
    }
}

#[test]
#[cfg(target_os = "linux")]
fn what_was_copied_stays_in_no_window() {
    let name = "what_was_copied_stays_in_no_window";
    let Some(_guard) = alone(name).filter(|(mode, _)| mode == "x11") else {
        return;
    };
    let owner = X11SlowOwner::start();
    // A run that was killed left it. The window stays: GNOME may still want to refuse something.
    let left = owner.new_window();
    owner.write(left);
    let (rt, mut backend) = open_backend();
    let work = |backend: &mut deskweave::clipboard::Backend| {
        let soon = Duration::from_millis(20);
        let read = async { tokio::time::timeout(soon, backend.next_change()).await };
        let _ = rt.block_on(read);
    };
    common::wait_until("the old content is gone", || !owner.can_be_read(left));
    assert!(owner.is_there(left));

    // The answer comes after something else was copied, and then there is even more of it.
    let e = owner.copy(|| work(&mut backend));
    owner.write(e.requestor);
    work(&mut backend);
    backend.set_text("ours");
    owner.answer(e, owner.data);
    for what in ["the late answer is gone", "the next piece is gone"] {
        common::wait_until(what, || {
            work(&mut backend);
            !owner.can_be_read(e.requestor)
        });
        owner.write(e.requestor);
    }

    // It hangs in the middle of its answer: that must not hold up the end for long, but for a second
    // after this question, not after an older one. Who wants what we own gets it all the same.
    thread::sleep(Duration::from_secs(1));
    let start = Instant::now();
    let e = owner.copy(|| work(&mut backend));
    owner.write(e.requestor);
    backend.set_text("ours");
    owner.ask();
    let limit = Duration::from_secs(10);
    let closed = rt.block_on(async { tokio::time::timeout(limit, backend.close()).await });
    assert!(closed.is_ok(), "it waits for ever");
    assert!(start.elapsed() >= Duration::from_secs(1));
    assert!(owner.can_be_read(owner.window), "it did not get ours");
    assert!(!owner.can_be_read(e.requestor));
    assert!(owner.is_there(e.requestor), "GNOME would crash");
}

#[test]
#[cfg(target_os = "linux")]
fn a_text_that_lost_a_piece_is_not_taken_for_all_of_it() {
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, PropMode};
    use x11rb::wrapper::ConnectionExt as _;

    let name = "a_text_that_lost_a_piece_is_not_taken_for_all_of_it";
    let Some(_guard) = alone(name).filter(|(mode, _)| mode == "x11") else {
        return;
    };
    let owner = X11SlowOwner::start();
    let (rt, mut backend) = open_backend();
    let mut read = |time: Duration| {
        let next = async { tokio::time::timeout(time, backend.next_change()).await };
        rt.block_on(next).ok()
    };
    let soon = Duration::from_millis(20);

    let incr = owner.atom("INCR");
    for lost in [true, false] {
        let e = owner.copy(|| assert!(read(soon).is_none()));
        owner
            .conn
            .change_property32(PropMode::REPLACE, e.requestor, owner.data, incr, &[9])
            .expect("pieces");
        owner.answer(e, owner.data);
        let mut taken = |what: &str| {
            common::wait_until(what, || {
                assert!(read(soon).is_none(), "{what}");
                let property = owner
                    .conn
                    .get_property(false, e.requestor, owner.data, 0_u32, 0, 9)
                    .expect("property");
                property.reply().expect("property").type_ == x11rb::NONE
            });
        };
        taken("it knows that there are pieces");
        owner.write(e.requestor);
        taken("it has the first piece");
        if lost {
            // The second one is gone before it can read it.
            owner.conn.grab_server().expect("grab");
            owner.write(e.requestor);
            owner
                .conn
                .delete_property(e.requestor, owner.data)
                .expect("delete");
            owner.conn.ungrab_server().expect("ungrab");
        } else {
            owner.write(e.requestor);
            taken("it has the second piece");
            // An empty one is the end.
            owner
                .conn
                .change_property8(
                    PropMode::REPLACE,
                    e.requestor,
                    owner.data,
                    AtomEnum::STRING,
                    b"",
                )
                .expect("end");
        }
        owner.conn.sync().expect("sync");
        let change = read(common::WAIT_TIMEOUT).expect("the end of the text");
        assert_eq!(change.text.as_deref(), (!lost).then_some("secretsecret"));
    }
}

#[test]
#[cfg(target_os = "linux")]
fn ending_in_the_middle_of_a_copy_leaves_nothing_to_read() {
    let name = "ending_in_the_middle_of_a_copy_leaves_nothing_to_read";
    let Some(_guard) = alone(name).filter(|(mode, _)| mode == "x11") else {
        return;
    };
    let owner = X11SlowOwner::start();

    for stops in [false, true] {
        // It waits for one second only. If this computer was too slow for that, once more.
        let in_time = (0..20).any(|_| {
            let mut d = DaemonGuard::start(DaemonOptions::default());
            let peer = paired(&d, &"37".repeat(16), "ClipPeer37");
            d.choose("allow", &peer.id, &["clipboard"]);
            check_backend(&d);
            let start = Instant::now();
            let e = owner.copy(|| thread::sleep(Duration::from_millis(5)));
            if stops {
                d.signal("-TERM");
                thread::sleep(Duration::from_millis(100));
            } else {
                d.choose("deny", &peer.id, &["clipboard"]);
            }
            owner.write(e.requestor);
            owner.answer(e, owner.data);
            if start.elapsed() > Duration::from_millis(900) {
                return false;
            }
            if stops {
                assert!(d.stop().success());
                assert!(!owner.can_be_read(e.requestor));
            }
            common::wait_until("the window is gone", || !owner.is_there(e.requestor));
            true
        });
        assert!(in_time, "stops: {stops}");
    }
}
