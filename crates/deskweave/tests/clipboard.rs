// SPDX-License-Identifier: GPL-3.0-only

#![cfg(feature = "clipboard")]

#[cfg(windows)]
#[path = "clipboard/windows.rs"]
mod by_windows;
mod common;

use std::fs;
use std::io::Write;
use std::net::SocketAddr;
use std::process::{Command, Stdio};
#[cfg(target_os = "linux")]
use std::sync::Arc;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use common::peer::{make_cert_with_cn, raw_server_cfg};
use common::watcher::Watcher;
use common::{DaemonGuard, DaemonOptions, output, read_mode, spawn, wait_until};
use deskweave::packet::{self, Packet};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_rustls::TlsAcceptor;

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
    let mut child = spawn(
        Command::new(prog)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
    );
    {
        let mut stdin = child.stdin.take().expect("stdin pipe");
        stdin.write_all(text.as_bytes()).expect("write clipboard");
    }
    let status = child.wait().expect("wait clipboard tool");
    assert!(status.success(), "{prog} exited with {status}");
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

fn write_system_clipboard_png(mode: &str, png: &[u8]) {
    match mode {
        #[cfg(windows)]
        "windows" => by_windows::copy(&[(by_windows::format("PNG"), png)]),
        "x11" => {
            let mut child = spawn(
                Command::new("xclip")
                    .args(["-selection", "clipboard", "-t", "image/png", "-i"])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null()),
            );
            child
                .stdin
                .take()
                .expect("stdin")
                .write_all(png)
                .expect("write png");
            assert!(child.wait().expect("wait xclip").success());
        }
        "wayland" => {
            let mut child = spawn(
                Command::new("wl-copy")
                    .args(["-t", "image/png"])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null()),
            );
            child
                .stdin
                .take()
                .expect("stdin")
                .write_all(png)
                .expect("write png");
            assert!(child.wait().expect("wait wl-copy").success());
        }
        "macos" => {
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
pb.setDataForType(d, $.NSPasteboardTypePNG);
"#
            );
            let status =
                output(Command::new("osascript").args(["-l", "JavaScript", "-e", &script])).status;
            assert!(status.success(), "osascript set png failed");
        }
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
            let status =
                output(Command::new("osascript").args(["-l", "JavaScript", "-e", &script])).status;
            if !status.success() {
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

struct RawPeer {
    addr: SocketAddr,
    name: String,
    pub id: String,
    cert_der: CertificateDer<'static>,
    key_der: PrivateKeyDer<'static>,
    daemon_cert_der: Vec<u8>,
    send_tx: mpsc::UnboundedSender<Vec<u8>>,
    recv_rx: Mutex<std::sync::mpsc::Receiver<Packet>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl RawPeer {
    fn connect(addr: SocketAddr, id: &str, name: &str) -> Self {
        let (cert, key) = make_cert_with_cn(id);
        common::until_some("a link", || {
            Self::try_connect(addr, id, name, (cert.clone(), key.clone_key()))
        })
    }

    /// None if the daemon does not take the call.
    fn try_connect(
        addr: SocketAddr,
        id: &str,
        name: &str,
        (cert, key): (CertificateDer<'static>, PrivateKeyDer<'static>),
    ) -> Option<Self> {
        let id_owned = id.to_owned();
        let name_owned = name.to_owned();
        let cert_ret = cert.clone().into_owned();
        let key_ret = key.clone_key();
        let (send_tx, mut send_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let (recv_tx, recv_rx) = std::sync::mpsc::channel::<Packet>();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Vec<u8>>();

        let thread = thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .enable_time()
                .build()
                .expect("build peer rt");
            rt.block_on(async move {
                let mut tcp = TcpStream::connect(addr).await.expect("peer tcp connect");
                let plain = Packet::connection_identity(&id_owned, &name_owned, None);
                tcp.write_all(&packet::encode(&plain))
                    .await
                    .expect("send plain identity");
                tcp.flush().await.expect("flush plain");

                let acceptor = TlsAcceptor::from(raw_server_cfg(cert, key));
                let Ok(tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let daemon_cert = tls
                    .get_ref()
                    .1
                    .peer_certificates()
                    .and_then(|c| c.first())
                    .map(|c| c.as_ref().to_vec())
                    .expect("daemon presented cert");
                let (r, mut w) = tokio::io::split(tls);
                let mut reader = BufReader::new(r);

                let enc = Packet::encrypted_identity(&id_owned, &name_owned, "desktop", &common::capabilities());
                let _ = w.write_all(&packet::encode(&enc)).await;
                let _ = w.flush().await;

                // Read daemon's encrypted identity.
                let mut line = Vec::new();
                if !matches!(reader.read_until(b'\n', &mut line).await, Ok(n) if n > 0) {
                    return;
                }
                let _ = ready_tx.send(daemon_cert);

                loop {
                    line.clear();
                    tokio::select! {
                        res = reader.read_until(b'\n', &mut line) => {
                            match res {
                                Ok(0) | Err(_) => break,
                                Ok(_) => {
                                    let trimmed = line.strip_suffix(b"\n").unwrap_or(&line);
                                    if let Ok(pkt) = packet::decode(trimmed) {
                                        let _ = recv_tx.send(pkt);
                                    }
                                }
                            }
                        }
                        msg = send_rx.recv() => {
                            match msg {
                                Some(bytes) => {
                                    if w.write_all(&bytes).await.is_err() || w.flush().await.is_err() {
                                        break;
                                    }
                                }
                                None => break,
                            }
                        }
                    }
                }
            });
        });

        let daemon_cert_der = ready_rx.recv_timeout(Duration::from_secs(5)).ok()?;

        Some(Self {
            addr,
            name: name.to_owned(),
            id: id.to_owned(),
            cert_der: cert_ret,
            key_der: key_ret,
            daemon_cert_der,
            send_tx,
            recv_rx: Mutex::new(recv_rx),
            thread: Some(thread),
        })
    }

    /// A new link, which has the lists for what this device may use now.
    fn connect_again(&mut self, daemon: &DaemonGuard) {
        self.hang_up();
        *self = common::until_some("a new link", || {
            let cert = (self.cert_der.clone(), self.key_der.clone_key());
            Self::try_connect(self.addr, &self.id, &self.name, cert)
        });
        daemon.wait_for_link(&self.id);
    }

    fn fetch_payload(&self, pkt: &Packet, limits: &deskweave::payload::PayloadLimits) -> Vec<u8> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()
            .expect("fetch rt");
        let cli_cfg = deskweave::tls::build_client_config(
            self.cert_der.clone().into_owned(),
            self.key_der.clone_key(),
        )
        .expect("peer client cfg");
        rt.block_on(deskweave::payload::fetch(
            cli_cfg,
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            &self.daemon_cert_der,
            pkt,
            10 * 1024 * 1024,
            limits,
        ))
        .expect("fetch payload from daemon")
    }

    fn offer_payload(&self, filename: &str, bytes: Vec<u8>, port: u16) -> thread::JoinHandle<()> {
        let (server, go_on) = self.offer_slow_payload(filename, bytes, port);
        go_on.send(()).expect("the server waits");
        server
    }

    /// Returns when the daemon is fetching it. The last byte goes out only when it is told to.
    fn offer_slow_payload(
        &self,
        filename: &str,
        bytes: Vec<u8>,
        port: u16,
    ) -> (thread::JoinHandle<()>, std::sync::mpsc::Sender<()>) {
        let (go_on, wait) = std::sync::mpsc::channel();
        let (is_coming, comes) = std::sync::mpsc::channel();
        let listener = std::net::TcpListener::bind(std::net::SocketAddrV4::new(
            std::net::Ipv4Addr::LOCALHOST,
            port,
        ))
        .expect("bind payload listener");
        let srv_cfg = deskweave::tls::build_server_config(
            self.cert_der.clone().into_owned(),
            self.key_der.clone_key(),
        )
        .expect("peer server cfg");
        let size = bytes.len();
        let h = thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .enable_time()
                .build()
                .expect("offer rt");
            rt.block_on(async move {
                listener.set_nonblocking(true).expect("nonblock");
                let listener = tokio::net::TcpListener::from_std(listener).expect("tokio listener");
                let (stream, _) = listener.accept().await.expect("accept daemon");
                let mut tls = TlsAcceptor::from(srv_cfg)
                    .accept(stream)
                    .await
                    .expect("tls accept");
                let (last, first) = bytes.split_last().expect("not empty");
                tls.write_all(first).await.expect("write payload");
                tls.flush().await.expect("flush payload");
                is_coming.send(()).expect("somebody waits");
                wait.recv().expect("go on");
                tls.write_all(&[*last]).await.expect("write the last byte");
                tls.flush().await.expect("flush payload");
                let _ = tls.shutdown().await; // the daemon hangs up as soon as it has the last byte
            });
        });
        let mut pkt = Packet::clipboard_file(filename);
        pkt.with_payload_info(size as u64, port);
        self.send(&pkt);
        comes.recv().expect("the daemon fetches it");
        (h, go_on)
    }

    fn send(&self, pkt: &Packet) {
        self.send_tx
            .send(packet::encode(pkt))
            .expect("send pkt to peer task");
    }

    fn pair_with(&mut self, daemon: &DaemonGuard) {
        self.send(&Packet::pair_request(packet::now_secs()));
        wait_until("daemon sees requested_by_peer", || {
            daemon
                .find_device(&self.id)
                .and_then(|d| {
                    d.get("pair_state")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .as_deref()
                == Some("requested_by_peer")
        });
        let out = daemon.run_cli(&["accept", &self.id]);
        assert!(
            out.status.success(),
            "accept failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        self.recv_matching(Duration::from_secs(3), |p| {
            p.packet_type == packet::TYPE_PAIR && p.body_bool("pair") == Some(true)
        })
        .expect("peer receives pair accept");
        wait_until("daemon marks peer paired", || {
            daemon
                .find_device(&self.id)
                .and_then(|d| d.get("paired").and_then(Value::as_bool))
                == Some(true)
        });
        if !daemon.allow.is_empty() {
            daemon.choose("allow", &self.id, daemon.allow);
            self.connect_again(daemon);
            check_backend(daemon);
        }
    }

    fn recv_matching<F: Fn(&Packet) -> bool>(&self, timeout: Duration, pred: F) -> Option<Packet> {
        let deadline = Instant::now() + timeout;
        let rx = self.recv_rx.lock().expect("lock recv_rx");
        while Instant::now() < deadline {
            let rem = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(rem) {
                Ok(pkt) if pred(&pkt) => return Some(pkt),
                Ok(_) => continue,
                Err(_) => return None,
            }
        }
        None
    }

    fn recv_clipboard(&self, timeout: Duration) -> Option<Packet> {
        self.recv_matching(timeout, |p| {
            p.packet_type == packet::TYPE_CLIPBOARD
                || p.packet_type == packet::TYPE_CLIPBOARD_CONNECT
                || p.packet_type == packet::TYPE_CLIPBOARD_FILE
        })
    }
}

impl RawPeer {
    fn hang_up(&mut self) {
        let (dummy_tx, _) = mpsc::unbounded_channel();
        let old = std::mem::replace(&mut self.send_tx, dummy_tx);
        drop(old);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for RawPeer {
    fn drop(&mut self) {
        self.hang_up();
    }
}

fn check_backend(daemon: &DaemonGuard) {
    let Some(mode) = clipboard_mode() else {
        return;
    };
    let resp = daemon.ipc_call("clipboard", Map::new());
    let res = resp.result.expect("clipboard result");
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

#[cfg(target_os = "linux")]
struct X11ConcealedOwner {
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

#[cfg(target_os = "linux")]
impl X11ConcealedOwner {
    fn start(secret: &str) -> Self {
        Self::start_slow(secret, None)
    }

    /// With `gate` it waits there when it is asked for the text, and once more before it answers.
    fn start_slow(secret: &str, gate: Option<Arc<std::sync::Barrier>>) -> Self {
        use std::sync::atomic::{AtomicBool, Ordering};
        use x11rb::connection::Connection;
        use x11rb::protocol::Event;
        use x11rb::protocol::xproto::{
            AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode,
            SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, WindowClass,
        };
        use x11rb::rust_connection::RustConnection;

        let secret = secret.to_owned();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<()>();

        let thread = thread::spawn(move || {
            let (conn, screen_num) = RustConnection::connect(None).expect("x11 connect");
            let root = conn.setup().roots[screen_num].root;
            let intern = |name: &[u8]| {
                conn.intern_atom(false, name)
                    .expect("intern")
                    .reply()
                    .expect("intern reply")
                    .atom
            };
            let clipboard = intern(b"CLIPBOARD");
            let targets = intern(b"TARGETS");
            let utf8 = intern(b"UTF8_STRING");
            let hint = intern(b"x-kde-passwordManagerHint");

            let win = conn.generate_id().expect("gen win id");
            conn.create_window(
                0,
                win,
                root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_ONLY,
                0,
                &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
            )
            .expect("create win");
            conn.set_selection_owner(win, clipboard, x11rb::CURRENT_TIME)
                .expect("set owner");
            conn.flush().expect("flush");
            let _ = ready_tx.send(());

            while !stop_clone.load(Ordering::Relaxed) {
                match conn.poll_for_event() {
                    Ok(Some(Event::SelectionRequest(ev))) => {
                        let prop = if ev.property == x11rb::NONE {
                            ev.target
                        } else {
                            ev.property
                        };
                        let ok = if ev.target == targets {
                            let list = [targets, utf8, hint];
                            let mut bytes = Vec::new();
                            for a in list {
                                bytes.extend_from_slice(&a.to_ne_bytes());
                            }
                            let _ = conn.change_property(
                                PropMode::REPLACE,
                                ev.requestor,
                                prop,
                                AtomEnum::ATOM,
                                32,
                                list.len() as u32,
                                &bytes,
                            );
                            true
                        } else if ev.target == utf8 {
                            if let Some(gate) = &gate {
                                gate.wait();
                                gate.wait();
                            }
                            let _ = conn.change_property(
                                PropMode::REPLACE,
                                ev.requestor,
                                prop,
                                utf8,
                                8,
                                secret.len() as u32,
                                secret.as_bytes(),
                            );
                            true
                        } else if ev.target == hint {
                            let val = b"secret";
                            let _ = conn.change_property(
                                PropMode::REPLACE,
                                ev.requestor,
                                prop,
                                utf8,
                                8,
                                val.len() as u32,
                                val,
                            );
                            true
                        } else {
                            false
                        };
                        let notify = SelectionNotifyEvent {
                            response_type: SELECTION_NOTIFY_EVENT,
                            sequence: 0,
                            time: ev.time,
                            requestor: ev.requestor,
                            selection: ev.selection,
                            target: ev.target,
                            property: if ok { prop } else { x11rb::NONE },
                        };
                        let _ = conn.send_event(false, ev.requestor, EventMask::NO_EVENT, notify);
                        let _ = conn.flush();
                    }
                    Ok(Some(Event::SelectionClear(_))) => break,
                    Ok(Some(_)) => {}
                    Ok(None) => thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
            // The server has read all answers before the connection ends.
            let _ = conn.get_input_focus().map(|cookie| cookie.reply());
        });

        ready_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("x11 concealed owner ready");
        Self {
            stop,
            thread: Some(thread),
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for X11ConcealedOwner {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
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
    let status = output(Command::new("osascript").args(["-l", "JavaScript", "-e", &script])).status;
    assert!(status.success(), "osascript failed");
}

#[test]
fn clipboard_command_and_cli_persist_config() {
    let tmp = DaemonGuard::new_temp();
    let cfg_dir = tmp.path().join("config");
    let data_dir = tmp.path().join("data");
    let rt_dir = tmp.path().join("runtime");
    fs::create_dir_all(&cfg_dir).expect("mkdir cfg");
    let cfg_path = cfg_dir.join("config.json");
    fs::write(
        &cfg_path,
        r#"{"deviceName":"ClipBox","mdns":false,"extraField":{"k":"v"}}"#,
    )
    .expect("write cfg");

    let mut d = DaemonGuard::start_with_dirs(
        tmp,
        DaemonOptions {
            mdns: true,
            mdns_port: Some(common::free_udp_port()),
            allow: &["clipboard"],
            ..Default::default()
        },
        cfg_dir.clone(),
        data_dir.clone(),
        rt_dir.clone(),
    );

    // Default off.
    let out = d.run_cli(&["clipboard"]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        text.trim(),
        "sync off, images off, concealed items skipped, backend none"
    );
    let status = d.ipc_call("status", Map::new()).result.expect("status");
    assert_eq!(status["clipboard"]["sync"], false);
    assert_eq!(status["clipboard"]["images"], false);
    assert_eq!(status["clipboard"]["backend"], "none");

    // Devices turn it on.
    let peer_id = "c".repeat(32);
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let mut peer = RawPeer::connect(addr, &peer_id, "ClipPeerC");
    peer.pair_with(&d);
    let status2 = d.ipc_call("status", Map::new()).result.expect("status2");
    assert_eq!(status2["clipboard"]["sync"], true);
    assert_eq!(status2["clipboard"]["images"], true);

    // Toggle sendConcealed via IPC; config.json keeps unknown fields and mode 0600.
    let mut args = Map::new();
    args.insert("sendConcealed".to_owned(), json!(true));
    let resp = d.ipc_call("clipboard", args);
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
    for (name, value) in [("sendConcealed", json!("yes")), ("sync", json!(false))] {
        let args = Map::from_iter([(name.to_owned(), value)]);
        assert!(!d.ipc_call("clipboard", args).ok, "{name}");
    }

    // Restart and confirm values survived (mdns: true prevents start_with_dirs from rewriting config.json).
    drop(peer);
    d.stop();
    let tmp2 = DaemonGuard::new_temp();
    let mut d2 = DaemonGuard::start_with_dirs(
        tmp2,
        DaemonOptions {
            mdns: true,
            mdns_port: Some(common::free_udp_port()),
            ..Default::default()
        },
        cfg_dir.clone(),
        data_dir,
        rt_dir,
    );
    let q = d2.ipc_call("clipboard", Map::new()).result.expect("query");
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
    let q = d2.ipc_call("clipboard", Map::new()).result.expect("query");
    assert_eq!(q["sync"], false);
    d2.stop();
}

#[test]
fn incoming_and_no_echo() {
    let Some(mode) = require_mode("incoming_and_no_echo") else {
        return;
    };
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let mut d = DaemonGuard::start(DaemonOptions {
        allow: &["clipboard"],
        ..Default::default()
    });
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let mut peer = RawPeer::connect(addr, "11111111111111111111111111111111", "ClipPeer");
    peer.pair_with(&d);

    let sample = "héllo";
    peer.send(&Packet::clipboard(sample));
    wait_for_clipboard(&mode, sample, Duration::from_secs(2));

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
    let Some(mode) = require_mode("what_was_copied_last") else {
        return;
    };
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut d = DaemonGuard::start(DaemonOptions {
        allow: &["clipboard"],
        ..Default::default()
    });
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let id = "11111111111111111111111111111118";
    let mut peer = RawPeer::connect(addr, id, "ShowPeer");
    peer.pair_with(&d);
    let status = || {
        let args = Map::from_iter([("show".to_owned(), json!(true))]);
        d.ipc_call("clipboard", args).result.expect("status")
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
        let plain = d.ipc_call("clipboard", Map::new()).result.expect("status");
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
            let secret = X11ConcealedOwner::start("a password");
            is_now("hidden");
            drop(secret); // its program ends, and the clipboard is empty
            is_now("none");

            // A program that answers only after a device has sent something newer.
            let gate = Arc::new(std::sync::Barrier::new(2));
            let slow = X11ConcealedOwner::start_slow("old", Some(Arc::clone(&gate)));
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

/// A sway of its own, which a test can end.
#[cfg(target_os = "linux")]
fn start_sway(dir: &std::path::Path) -> (std::process::Child, String) {
    let config = dir.join("sway.conf");
    fs::write(&config, "xwayland disable\n").expect("write");
    let sway = spawn(
        Command::new("sway")
            .args(["--unsupported-gpu", "-c"])
            .arg(&config)
            .env("XDG_RUNTIME_DIR", dir)
            .env("WLR_BACKENDS", "headless")
            .env("WLR_RENDERER", "pixman")
            .env("WLR_LIBINPUT_NO_DEVICES", "1")
            .env_remove("WAYLAND_DISPLAY")
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
    );
    let socket = common::until_some("the display", || {
        let mut files = fs::read_dir(dir).expect("read").flatten().map(|e| e.path());
        files.find(|path| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            name.starts_with("wayland-") && !name.ends_with(".lock")
        })
    });
    (sway, socket.to_string_lossy().into_owned())
}

/// On X11 the connection of the daemon is cut, on Wayland the desktop ends.
#[cfg(target_os = "linux")]
#[test]
fn nothing_is_the_last_when_the_desktop_is_gone() {
    use x11rb::protocol::xproto::ConnectionExt as _;
    let Some(mode) = require_mode("nothing_is_the_last") else {
        return;
    };
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let tmp = DaemonGuard::new_temp();
    let mut sway = (mode == "wayland").then(|| start_sway(tmp.path()));
    let mut d = DaemonGuard::start(DaemonOptions {
        allow: &["clipboard"],
        wayland_display: sway.as_ref().map(|sway| sway.1.clone()),
        ..Default::default()
    });
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let mut peer = RawPeer::connect(addr, "11111111111111111111111111111119", "LastPeer");
    peer.pair_with(&d);
    let last = || {
        let status = d.ipc_call("clipboard", Map::new()).result.expect("status");
        status["last"]["kind"].clone()
    };
    peer.send(&Packet::clipboard("before"));
    wait_until("the text of the device", || last() == "text");
    if let Some((sway, _)) = &mut sway {
        sway.kill().expect("kill");
        sway.wait().expect("wait");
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
    let Some(mode) = require_mode("a_shared_text_needs_the_right_to_the_clipboard") else {
        return;
    };
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    fn shared(text: &str) -> Packet {
        let mut share = Packet::ping(None);
        share.packet_type = "kdeconnect.share.request".to_owned();
        share.body = Map::from_iter([("text".to_owned(), json!(text))]);
        share
    }
    let mut d = DaemonGuard::start(DaemonOptions {
        allow: &["clipboard", "files"],
        ..Default::default()
    });
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let mut both = RawPeer::connect(addr, &"1a".repeat(16), "Both");
    both.pair_with(&d);
    both.send(&shared("from both"));
    wait_for_clipboard(&mode, "from both", Duration::from_secs(2));

    // The clipboard is on, for the other device.
    d.allow = &["files"];
    let mut only_files = RawPeer::connect(addr, &"2b".repeat(16), "Files");
    only_files.pair_with(&d);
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

#[test]
fn outgoing_sends_clipboard_once() {
    let Some(mode) = require_mode("outgoing_sends_clipboard_once") else {
        return;
    };
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let mut d = DaemonGuard::start(DaemonOptions {
        allow: &["clipboard"],
        ..Default::default()
    });
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let mut peer = RawPeer::connect(addr, "22222222222222222222222222222222", "ClipPeer2");
    peer.pair_with(&d);

    let sample = "deskweave-outgoing-unique-94827";
    write_system_clipboard(&mode, sample);

    let pkt = peer
        .recv_matching(Duration::from_secs(2), |p| {
            p.packet_type == packet::TYPE_CLIPBOARD
        })
        .expect("peer receives outgoing kdeconnect.clipboard");
    assert_eq!(pkt.body_str("content"), Some(sample));
    assert!(
        peer.recv_matching(Duration::from_millis(500), |p| {
            p.packet_type == packet::TYPE_CLIPBOARD
        })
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
fn off_ignores_incoming_and_outgoing() {
    let Some(mode) = require_mode("off_ignores_incoming_and_outgoing") else {
        return;
    };
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let mut d = DaemonGuard::start(DaemonOptions::default());
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let mut peer = RawPeer::connect(addr, "33333333333333333333333333333333", "ClipPeer3");
    peer.pair_with(&d);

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
    let Some(mode) = require_mode("allowed_and_denied_while_connected") else {
        return;
    };
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let mut d = DaemonGuard::start(DaemonOptions::default());
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let mut peer = RawPeer::connect(addr, "34343434343434343434343434343434", "ClipPeer34");
    peer.pair_with(&d);

    d.choose("allow", &peer.id, &["clipboard"]);
    check_backend(&d);
    peer.connect_again(&d);
    peer.send(&Packet::clipboard("after-turning-on"));
    wait_for_clipboard(&mode, "after-turning-on", Duration::from_secs(2));

    let backend = || {
        let status = d.ipc_call("clipboard", Map::new()).result.expect("status");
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
    if require_mode("commands_at_the_same_time_run_one_after_the_other").is_none() {
        return;
    }
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut d = DaemonGuard::start(DaemonOptions::default());
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let mut peer = RawPeer::connect(addr, &"35".repeat(16), "ClipPeer35");
    peer.pair_with(&d);
    let choose = |verb: &str| {
        let args = json!({ "id": peer.id, "features": ["clipboard"] });
        d.ipc_call(verb, args.as_object().expect("an object").clone())
    };
    for round in 0..20 {
        assert!(choose("allow").ok);
        thread::scope(|s| {
            s.spawn(|| choose("deny"));
            s.spawn(|| choose("allow"));
        });
        let status = d.ipc_call("clipboard", Map::new()).result.expect("status");
        let runs = status["backend"] != "none";
        assert_eq!(status["sync"], runs, "round {round}: {status}");
    }
    d.stop();
}

#[cfg(target_os = "linux")]
#[test]
fn turning_off_and_on_leaks_nothing() {
    let Some(mode) = require_mode("turning_off_and_on_leaks_nothing") else {
        return;
    };
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let mut d = DaemonGuard::start(DaemonOptions::default());
    let pid = d.pid().expect("pid");
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let mut peer = RawPeer::connect(addr, &"36".repeat(16), "ClipPeer36");
    peer.pair_with(&d);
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
    round("warm-up");
    let before = settled();
    for i in 0..10 {
        round(&format!("round {i}"));
    }
    // The daemon may still have the connection of the last command. A leak never goes away.
    let after = common::until_some("no more threads and files than before", || {
        let now = usage();
        (now.0 <= before.0 && now.1 <= before.1).then_some(now)
    });
    assert!(
        after.2 <= before.2 + 64,
        "KiB: {} then {}",
        before.2,
        after.2
    );
    d.stop();
}

#[test]
fn concealed_skipped_then_allowed() {
    let Some(mode) = require_mode("concealed_skipped_then_allowed") else {
        return;
    };
    if mode == "wayland" {
        println!(
            "concealed_skipped_then_allowed: skipped on Wayland (wl-copy cannot set two MIME types; covered by unit tests)"
        );
        return;
    }
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let mut d = DaemonGuard::start(DaemonOptions {
        allow: &["clipboard"],
        ..Default::default()
    });
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let mut peer = RawPeer::connect(addr, "44444444444444444444444444444444", "ClipPeer4");
    peer.pair_with(&d);

    let secret1 = "concealed-secret-one-999";
    #[cfg(target_os = "linux")]
    let _owner1 = X11ConcealedOwner::start(secret1);
    #[cfg(target_os = "macos")]
    set_macos_concealed(secret1);
    #[cfg(windows)]
    by_windows::copy_a_secret(secret1);

    assert!(
        peer.recv_clipboard(Duration::from_millis(700)).is_none(),
        "concealed item must not be sent when sendConcealed is false"
    );

    let mut args = Map::new();
    args.insert("sendConcealed".to_owned(), json!(true));
    assert!(d.ipc_call("clipboard", args).ok);

    let secret2 = "concealed-secret-two-888";
    #[cfg(target_os = "linux")]
    let _owner2 = X11ConcealedOwner::start(secret2);
    #[cfg(target_os = "macos")]
    set_macos_concealed(secret2);
    #[cfg(windows)]
    by_windows::copy_a_secret(secret2);

    // macOS: `osascript` takes about a second to start on CI runners, then the daemon notices the
    // change on its next 500 ms check, so allow 5 s (review fix, PR #12).
    let pkt = peer
        .recv_matching(Duration::from_secs(5), |p| {
            p.packet_type == packet::TYPE_CLIPBOARD
        })
        .expect("concealed item sent once sendConcealed is true");
    assert_eq!(pkt.body_str("content"), Some(secret2));
    d.stop();
    assert!(!d.stderr_text().contains(secret1));
    assert!(!d.stderr_text().contains(secret2));
}

#[test]
fn connect_packet_sent_on_new_paired_peer() {
    let Some(mode) = require_mode("connect_packet_sent_on_new_paired_peer") else {
        return;
    };
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let mut d = DaemonGuard::start(DaemonOptions {
        allow: &["clipboard"],
        ..Default::default()
    });

    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    // The clipboard is only watched for a device that may use it.
    let mut seed = RawPeer::connect(addr, "55555555555555555555555555555550", "ClipSeed");
    seed.pair_with(&d);

    let sample = "copied-before-connect-555";
    write_system_clipboard(&mode, sample);
    let pkt = seed
        .recv_matching(Duration::from_secs(2), |p| {
            p.packet_type == packet::TYPE_CLIPBOARD
        })
        .expect("seed peer receives clipboard before second peer connects");
    assert_eq!(pkt.body_str("content"), Some(sample));

    let mut peer = RawPeer::connect(addr, "55555555555555555555555555555555", "ClipPeer5");
    peer.pair_with(&d);

    let pkt = peer
        .recv_matching(Duration::from_secs(2), |p| {
            p.packet_type == packet::TYPE_CLIPBOARD_CONNECT
        })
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
    let Some(mode) = require_mode("large_text_round_trips_both_ways") else {
        return;
    };
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let mut d = DaemonGuard::start(DaemonOptions {
        allow: &["clipboard"],
        ..Default::default()
    });
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let mut peer = RawPeer::connect(addr, "66666666666666666666666666666666", "ClipPeer6");
    peer.pair_with(&d);

    let incoming = "L".repeat(200_000);
    peer.send(&Packet::clipboard(&incoming));
    wait_for_clipboard(&mode, &incoming, Duration::from_secs(3));

    let outgoing = "R".repeat(200_000);
    write_system_clipboard(&mode, &outgoing);
    let pkt = peer
        .recv_matching(Duration::from_secs(3), |p| {
            p.packet_type == packet::TYPE_CLIPBOARD
        })
        .expect("peer receives 200 KB outgoing clipboard");
    assert_eq!(pkt.body_str("content"), Some(outgoing.as_str()));
    d.stop();
}

const TINY_PNG: &[u8] = include_bytes!("fixtures/tiny.png");

fn free_payload_port_range() -> (u16, u16) {
    let base = common::free_ports(5);
    (base, base + 4)
}

#[cfg(target_os = "linux")]
struct X11TextAndImageOwner {
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

#[cfg(target_os = "linux")]
impl X11TextAndImageOwner {
    fn start(text: &str, png: &[u8]) -> Self {
        use std::sync::atomic::{AtomicBool, Ordering};
        use x11rb::connection::Connection;
        use x11rb::protocol::Event;
        use x11rb::protocol::xproto::{
            AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode,
            SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, WindowClass,
        };
        use x11rb::rust_connection::RustConnection;

        let text = text.to_owned();
        let png = png.to_vec();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<()>();

        let thread = thread::spawn(move || {
            let (conn, screen_num) = RustConnection::connect(None).expect("x11 connect");
            let root = conn.setup().roots[screen_num].root;
            let intern = |name: &[u8]| {
                conn.intern_atom(false, name)
                    .expect("intern")
                    .reply()
                    .expect("intern reply")
                    .atom
            };
            let clipboard = intern(b"CLIPBOARD");
            let targets = intern(b"TARGETS");
            let utf8 = intern(b"UTF8_STRING");
            let image_png = intern(b"image/png");

            let win = conn.generate_id().expect("gen win id");
            conn.create_window(
                0,
                win,
                root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_ONLY,
                0,
                &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
            )
            .expect("create win");
            conn.set_selection_owner(win, clipboard, x11rb::CURRENT_TIME)
                .expect("set owner");
            conn.flush().expect("flush");
            let _ = ready_tx.send(());

            while !stop_clone.load(Ordering::Relaxed) {
                match conn.poll_for_event() {
                    Ok(Some(Event::SelectionRequest(ev))) => {
                        let prop = if ev.property == x11rb::NONE {
                            ev.target
                        } else {
                            ev.property
                        };
                        let ok = if ev.target == targets {
                            let list = [targets, utf8, image_png];
                            let mut bytes = Vec::new();
                            for a in list {
                                bytes.extend_from_slice(&a.to_ne_bytes());
                            }
                            let _ = conn.change_property(
                                PropMode::REPLACE,
                                ev.requestor,
                                prop,
                                AtomEnum::ATOM,
                                32,
                                list.len() as u32,
                                &bytes,
                            );
                            true
                        } else if ev.target == utf8 {
                            let _ = conn.change_property(
                                PropMode::REPLACE,
                                ev.requestor,
                                prop,
                                utf8,
                                8,
                                text.len() as u32,
                                text.as_bytes(),
                            );
                            true
                        } else if ev.target == image_png {
                            let _ = conn.change_property(
                                PropMode::REPLACE,
                                ev.requestor,
                                prop,
                                image_png,
                                8,
                                png.len() as u32,
                                &png,
                            );
                            true
                        } else {
                            false
                        };
                        let notify = SelectionNotifyEvent {
                            response_type: SELECTION_NOTIFY_EVENT,
                            sequence: 0,
                            time: ev.time,
                            requestor: ev.requestor,
                            selection: ev.selection,
                            target: ev.target,
                            property: if ok { prop } else { x11rb::NONE },
                        };
                        let _ = conn.send_event(false, ev.requestor, EventMask::NO_EVENT, notify);
                        let _ = conn.flush();
                    }
                    Ok(Some(Event::SelectionClear(_))) => break,
                    Ok(Some(_)) => {}
                    Ok(None) => thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
        });

        ready_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("x11 text+image owner ready");
        Self {
            stop,
            thread: Some(thread),
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for X11TextAndImageOwner {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

#[cfg(target_os = "macos")]
fn set_macos_text_and_png(text: &str, png: &[u8]) {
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
pb.setStringForType($( '{text}' ), $.NSPasteboardTypeString);
pb.setDataForType(d, $.NSPasteboardTypePNG);
"#
    );
    let status = output(Command::new("osascript").args(["-l", "JavaScript", "-e", &script])).status;
    assert!(status.success(), "osascript text+png failed");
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
    let status = output(Command::new("osascript").args(["-l", "JavaScript", "-e", &script])).status;
    assert!(status.success(), "osascript set tiff failed");
}

#[test]
fn images_off_ignores_local_and_incoming_image() {
    let Some(mode) = require_mode("images_off_ignores_local_and_incoming_image") else {
        return;
    };
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let (pmin, pmax) = free_payload_port_range();
    let mut d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        allow: &["clipboard"],
        ..Default::default()
    });
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let mut peer = RawPeer::connect(addr, "77770000777700007777000077770001", "ImgOffPeer");
    peer.pair_with(&d);
    d.choose("deny", &peer.id, &["clipboard-images"]);
    peer.connect_again(&d);

    write_system_clipboard_png(&mode, TINY_PNG);
    assert!(
        peer.recv_matching(Duration::from_millis(700), |p| {
            p.packet_type == packet::TYPE_CLIPBOARD_FILE
        })
        .is_none(),
        "images off: copying PNG must send nothing"
    );

    let listener = std::net::TcpListener::bind(std::net::SocketAddrV4::new(
        std::net::Ipv4Addr::LOCALHOST,
        pmin,
    ))
    .expect("bind");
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
    let status = d.ipc_call("clipboard", Map::new()).result.expect("status");
    assert_eq!(status["sync"], true);
    assert_eq!(status["notes"], json!([]), "it was told that we take none");
    d.stop();
}

#[test]
fn outgoing_image_sends_payload_and_matches_fixture() {
    let Some(mode) = require_mode("outgoing_image_sends_payload_and_matches_fixture") else {
        return;
    };
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let (pmin, pmax) = free_payload_port_range();
    let mut d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        allow: &["clipboard"],
        ..Default::default()
    });
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let mut peer = RawPeer::connect(addr, "77770000777700007777000077770002", "ImgOutPeer");
    peer.pair_with(&d);

    write_system_clipboard_png(&mode, TINY_PNG);
    let pkt = peer
        .recv_matching(Duration::from_secs(3), |p| {
            p.packet_type == packet::TYPE_CLIPBOARD_FILE
        })
        .expect("peer receives outgoing kdeconnect.clipboard.file");
    let fname = pkt.body_str("filename").expect("filename present");
    assert!(fname.ends_with(".png"), "expected .png filename");
    let limits = deskweave::payload::PayloadLimits {
        port_min: pmin,
        port_max: pmax,
        timeout: Duration::from_secs(5),
    };
    let got = peer.fetch_payload(&pkt, &limits);
    assert_eq!(got, TINY_PNG);
    d.stop();
    assert!(
        !d.stderr_text().contains(fname),
        "daemon must not log image filename"
    );
}

/// Another device keeps images, so turning them off is not what ends it.
#[test]
fn an_unpaired_device_cannot_fetch_its_image_any_more() {
    let Some(mode) = require_mode("an_unpaired_device_cannot_fetch_its_image") else {
        return;
    };
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let (pmin, pmax) = free_payload_port_range();
    let d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        allow: &["clipboard"],
        ..Default::default()
    });
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let peers = ["5", "6"].map(|n| {
        let mut peer = RawPeer::connect(addr, &n.repeat(32), "ImgUnpairPeer");
        peer.pair_with(&d);
        peer
    });
    write_system_clipboard_png(&mode, TINY_PNG);
    let [port, _] = peers.each_ref().map(|peer| {
        let is_image = |p: &Packet| p.packet_type == packet::TYPE_CLIPBOARD_FILE;
        let image = peer.recv_matching(Duration::from_secs(3), is_image);
        image.expect("an image").payload_port().expect("a port")
    });
    // The same address as the offer has: a Mac lets others listen on a narrower one beside it.
    let is_open = || std::net::TcpListener::bind(("0.0.0.0", port)).is_err();
    assert!(is_open());
    assert!(d.run_cli(&["unpair", &peers[0].id]).status.success());
    wait_until("the image is not offered any more", || !is_open());
    let status = d.ipc_call("clipboard", Map::new()).result.expect("status");
    assert_eq!(status["images"], true, "for the other device");
}

/// They wait for a connection as an image does, but do not count as open images.
#[cfg(feature = "files")]
#[test]
fn four_long_sends_do_not_hold_up_an_image() {
    let Some(mode) = require_mode("four_long_sends_do_not_hold_up_an_image") else {
        return;
    };
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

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
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let peers = ["1", "2", "3", "4"].map(|n| {
        let mut peer = RawPeer::connect(addr, &n.repeat(32), "ImgSendPeer");
        peer.pair_with(&d);
        let out = d.run_cli(&["send", "--no-wait", &peer.id, &file]);
        assert!(out.status.success(), "{out:?}");
        let is_file = |p: &Packet| p.packet_type == packet::TYPE_SHARE;
        let share = peer.recv_matching(Duration::from_secs(3), is_file);
        assert!(share.is_some(), "the file is announced");
        peer
    });
    write_system_clipboard_png(&mode, TINY_PNG);
    for peer in &peers {
        let is_image = |p: &Packet| p.packet_type == packet::TYPE_CLIPBOARD_FILE;
        let image = peer.recv_matching(Duration::from_secs(3), is_image);
        assert!(image.is_some(), "the image is announced");
    }
}

/// GPaste takes over each copied image and offers the same picture with other bytes.
#[test]
fn an_image_that_is_saved_again_goes_out_once_and_never_back() {
    let Some(mode) = require_mode("an_image_that_is_saved_again") else {
        return;
    };
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (pmin, pmax) = free_payload_port_range();
    let mut d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        payload_timeout_ms: Some(1000),
        allow: &["clipboard"],
        ..Default::default()
    });
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let mut peer = RawPeer::connect(addr, "77770000777700007777000077770013", "ImgAgainPeer");
    peer.pair_with(&d);
    let is_image = |p: &Packet| p.packet_type == packet::TYPE_CLIPBOARD_FILE;
    let saved_again = [TINY_PNG, b"again"].concat();
    let mut watcher = Watcher::start(&d, json!({})).expect("watch");

    if mode != "macos" {
        write_system_clipboard_png(&mode, TINY_PNG);
        write_system_clipboard_png(&mode, &saved_again);
        let first = peer.recv_matching(Duration::from_secs(20), is_image);
        let size = first.expect("one image").payload_size;
        assert_eq!(size, i64::try_from(saved_again.len()).ok());
        assert!(
            peer.recv_matching(Duration::from_millis(700), is_image)
                .is_none()
        );
        let notes = || {
            let status = d.ipc_call("clipboard", Map::new()).result;
            status.expect("status")["notes"].clone()
        };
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
        let status = d.ipc_call("clipboard", Map::new()).result;
        assert_eq!(status.expect("status")["why"], "image_failed");
        d.choose("deny", &peer.id, &["clipboard-images"]);
        assert_eq!(notes(), json!([]), "of a device that may not have images");
        d.choose("allow", &peer.id, &["clipboard"]);
        peer.connect_again(&d);

        write_system_clipboard_png(&mode, &[TINY_PNG, b"second"].concat());
        assert!(
            peer.recv_matching(Duration::from_secs(3), is_image)
                .is_some()
        );
        wait_until("a second note", not_fetched);
        write_system_clipboard_png(&mode, &[TINY_PNG, b"third"].concat());
        let third = peer.recv_matching(Duration::from_secs(3), is_image);
        let limits = deskweave::payload::PayloadLimits {
            port_min: pmin,
            port_max: pmax,
            timeout: Duration::from_secs(5),
        };
        peer.fetch_payload(&third.expect("the third image"), &limits);
        wait_until("no note after an image got through", || {
            notes() == json!([])
        });
        write_system_clipboard_png(&mode, &[TINY_PNG, b"fourth"].concat());
        assert!(
            peer.recv_matching(Duration::from_secs(3), is_image)
                .is_some()
        );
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
    let back = peer.recv_matching(Duration::from_secs(1), is_image);
    let too_slow = start.elapsed() > Duration::from_secs(2);
    assert!(back.is_none() || too_slow, "the image went back");
    let status = d.ipc_call("clipboard", Map::new()).result.expect("status");
    assert_eq!(status["notes"], json!([]));
    d.stop();
}

/// Only while it is the last one, and only for whoever may send pictures. A clipboard manager may have it by then.
#[test]
fn the_picture_of_a_device_can_be_seen_while_it_is_the_last() {
    let Some(mode) = require_mode("the_picture_of_a_device") else {
        return;
    };
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (pmin, pmax) = free_payload_port_range();
    let mut d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        allow: &["clipboard"],
        ..Default::default()
    });
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let id = "77770000777700007777000077770015";
    let mut peer = RawPeer::connect(addr, id, "SeenPeer");
    peer.pair_with(&d);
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

    let is_image = |p: &Packet| p.packet_type == packet::TYPE_CLIPBOARD_FILE;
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
            let back = peer.recv_matching(Duration::from_secs(1), is_image);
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
    let Some(mode) = require_mode("what_changes_while_the_picture_is_read_again") else {
        return;
    };
    if mode != "x11" {
        return println!("skipped: only X11 asks the clipboard manager");
    }
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (pmin, pmax) = free_payload_port_range();
    let mut d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        allow: &["clipboard"],
        ..Default::default()
    });
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let id = "77770000777700007777000077770016";
    let mut peer = RawPeer::connect(addr, id, "SeenPeer");
    peer.pair_with(&d);
    // Without it, the daemon would leave the clipboard alone as soon as the first one is gone.
    let mut stays = RawPeer::connect(addr, "77770000777700007777000077770017", "OtherPeer");
    stays.pair_with(&d);

    let signal = |to: &std::process::Child, signal: &str| {
        let pid = to.id().to_string();
        let sent = Command::new("kill").args([signal, &pid]).status();
        assert!(sent.expect("kill runs").success());
    };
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
    let Some(mode) = require_mode("an_image_waits_a_moment") else {
        return;
    };
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut d = DaemonGuard::start(DaemonOptions {
        allow: &["clipboard"],
        ..Default::default()
    });
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let mut peer = RawPeer::connect(addr, "77770000777700007777000077770014", "ImgWaitPeer");
    peer.pair_with(&d);
    let next_image = || {
        peer.recv_matching(Duration::from_secs(1), |p| {
            p.packet_type == packet::TYPE_CLIPBOARD_FILE
        })
    };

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
    let Some(mode) = require_mode("incoming_image_applies_and_does_not_echo") else {
        return;
    };
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let (pmin, pmax) = free_payload_port_range();
    let mut d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        allow: &["clipboard"],
        ..Default::default()
    });
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let mut peer = RawPeer::connect(addr, "77770000777700007777000077770003", "ImgInPeer");
    peer.pair_with(&d);

    let srv = peer.offer_payload("998877.PNG", TINY_PNG.to_vec(), pmin);
    wait_for_clipboard_png(&mode, TINY_PNG, Duration::from_secs(3));
    srv.join().expect("payload server finished");

    assert!(
        peer.recv_matching(Duration::from_secs(1), |p| {
            p.packet_type == packet::TYPE_CLIPBOARD_FILE
        })
        .is_none(),
        "incoming image must not echo back"
    );
    d.stop();
    assert!(!d.stderr_text().contains("998877.PNG"));
}

/// First what is copied here, then what a device sends.
#[test]
fn the_same_text_after_an_image_gets_through() {
    let Some(mode) = require_mode("the_same_text_after_an_image") else {
        return;
    };
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (pmin, pmax) = free_payload_port_range();
    let mut d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        allow: &["clipboard"],
        ..Default::default()
    });
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let mut peer = RawPeer::connect(addr, "77770000777700007777000077770015", "SamePeer");
    peer.pair_with(&d);
    let next = || peer.recv_clipboard(Duration::from_secs(10));

    // Each one gets there before the next one is copied.
    for _ in 0..2 {
        write_system_clipboard(&mode, "same");
        let text = next().expect("the text");
        assert_eq!(text.body_str("content"), Some("same"));
        write_system_clipboard_png(&mode, TINY_PNG);
        let image = next().expect("the image");
        assert_eq!(image.packet_type, packet::TYPE_CLIPBOARD_FILE);
        let limits = deskweave::payload::PayloadLimits {
            port_min: pmin,
            port_max: pmax,
            timeout: Duration::from_secs(5),
        };
        assert_eq!(peer.fetch_payload(&image, &limits), TINY_PNG);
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
    let Some(mode) = require_mode("a_slow_image_does_not_cover") else {
        return;
    };
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (pmin, pmax) = free_payload_port_range();
    let mut d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        allow: &["clipboard"],
        ..Default::default()
    });
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let [slow, other] = ["18", "19"].map(|n| {
        let mut peer = RawPeer::connect(addr, &n.repeat(16), "SlowPeer");
        peer.pair_with(&d);
        peer
    });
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
    let Some(mode) = require_mode("a_new_link_gets_the_text_before_an_image") else {
        return;
    };
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut d = DaemonGuard::start(DaemonOptions {
        allow: &["clipboard"],
        ..Default::default()
    });
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let [mut only_text, mut both] = ["16", "17"].map(|n| {
        let mut peer = RawPeer::connect(addr, &n.repeat(16), "LinkPeer");
        peer.pair_with(&d);
        peer
    });
    d.choose("deny", &only_text.id, &["clipboard-images"]);
    only_text.hang_up();

    let next = |peer: &RawPeer| {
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
    let Some(mode) = require_mode("text_wins_over_image") else {
        return;
    };
    if mode == "wayland" {
        println!(
            "text_wins_over_image: skipped on Wayland (wl-copy cannot set two MIME types; covered by unit tests)"
        );
        return;
    }
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let (pmin, pmax) = free_payload_port_range();
    let mut d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        allow: &["clipboard"],
        ..Default::default()
    });
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let mut peer = RawPeer::connect(addr, "77770000777700007777000077770004", "TextWinsPeer");
    peer.pair_with(&d);

    let sample = "text-wins-over-png-444";
    #[cfg(target_os = "linux")]
    let _owner = X11TextAndImageOwner::start(sample, TINY_PNG);
    #[cfg(target_os = "macos")]
    set_macos_text_and_png(sample, TINY_PNG);
    #[cfg(windows)]
    by_windows::copy(&[
        (by_windows::format("PNG"), TINY_PNG),
        (by_windows::TEXT, &by_windows::wide(sample)),
    ]);

    let pkt = peer
        .recv_matching(Duration::from_secs(2), |p| {
            p.packet_type == packet::TYPE_CLIPBOARD
        })
        .expect("expected text packet when both text and image are offered");
    assert_eq!(pkt.body_str("content"), Some(sample));
    assert!(
        peer.recv_matching(Duration::from_millis(600), |p| {
            p.packet_type == packet::TYPE_CLIPBOARD_FILE
        })
        .is_none(),
        "must not send image when text is offered"
    );
    d.stop();
}

#[test]
fn non_png_incoming_filename_ignored_without_fetch() {
    if require_mode("non_png_incoming_filename_ignored_without_fetch").is_none() {
        return;
    }
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let (pmin, pmax) = free_payload_port_range();
    let mut d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        allow: &["clipboard"],
        ..Default::default()
    });
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let mut peer = RawPeer::connect(addr, "77770000777700007777000077770005", "NonPngPeer");
    peer.pair_with(&d);

    let listener = std::net::TcpListener::bind(std::net::SocketAddrV4::new(
        std::net::Ipv4Addr::LOCALHOST,
        pmin,
    ))
    .expect("bind");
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
    let Some(mode) = require_mode("short_payload_leaves_clipboard_unchanged") else {
        return;
    };
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let (pmin, pmax) = free_payload_port_range();
    let mut d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        allow: &["clipboard"],
        ..Default::default()
    });
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let mut peer = RawPeer::connect(addr, "77770000777700007777000077770006", "ShortImgPeer");
    peer.pair_with(&d);

    let sentinel = "keep-this-clipboard-text-666";
    write_system_clipboard(&mode, sentinel);
    wait_for_clipboard(&mode, sentinel, Duration::from_secs(1));

    let listener = std::net::TcpListener::bind(std::net::SocketAddrV4::new(
        std::net::Ipv4Addr::LOCALHOST,
        pmin,
    ))
    .expect("bind");
    let srv_cfg = deskweave::tls::build_server_config(
        peer.cert_der.clone().into_owned(),
        peer.key_der.clone_key(),
    )
    .expect("srv cfg");
    let h = thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()
            .expect("rt");
        rt.block_on(async move {
            listener.set_nonblocking(true).expect("nonblock");
            let listener = tokio::net::TcpListener::from_std(listener).expect("tokio listener");
            let (s, _) = listener.accept().await.expect("accept");
            let mut tls = TlsAcceptor::from(srv_cfg).accept(s).await.expect("tls");
            let _ = tls.write_all(&TINY_PNG[..TINY_PNG.len() / 2]).await;
            let _ = tls.shutdown().await;
        });
    });
    let mut pkt = Packet::clipboard_file("short.png");
    pkt.with_payload_info(TINY_PNG.len() as u64, pmin);
    peer.send(&pkt);
    h.join().expect("short server joined");

    wait_until("daemon logs truncated payload failure", || {
        d.stderr_text().contains("image fetch from")
    });
    assert_eq!(read_system_clipboard(&mode), sentinel);
    d.stop();
}

#[cfg(target_os = "macos")]
#[test]
fn macos_tiff_is_sent_as_valid_png() {
    if require_mode("macos_tiff_is_sent_as_valid_png").is_none() {
        return;
    }
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let (pmin, pmax) = free_payload_port_range();
    let mut d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        allow: &["clipboard"],
        ..Default::default()
    });
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let mut peer = RawPeer::connect(addr, "77770000777700007777000077770007", "TiffPeer");
    peer.pair_with(&d);

    set_macos_tiff_from_png(TINY_PNG);
    let pkt = peer
        .recv_matching(Duration::from_secs(3), |p| {
            p.packet_type == packet::TYPE_CLIPBOARD_FILE
        })
        .expect("peer receives TIFF converted to PNG");
    let limits = deskweave::payload::PayloadLimits {
        port_min: pmin,
        port_max: pmax,
        timeout: Duration::from_secs(5),
    };
    let got = peer.fetch_payload(&pkt, &limits);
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
        use x11rb::protocol::xproto::ConnectionExt as _;

        let (conn, screen) = x11rb::connect(None).expect("connect");
        let root = conn.setup().roots[screen].root;
        let atom = |name: &[u8]| {
            let atom = conn.intern_atom(false, name).expect("atom");
            atom.reply().expect("atom").atom
        };
        let (clipboard, data) = (atom(b"CLIPBOARD"), atom(b"DESKWEAVE_CLIP_DATA"));
        let mut owner = Self {
            conn,
            root,
            window: 0,
            clipboard,
            data,
        };
        owner.window = owner.new_window();
        owner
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

/// GNOME Shell crashes if it refuses a question of a window that is gone.
#[test]
#[cfg(target_os = "linux")]
fn the_window_that_reads_stays_until_the_last_answer() {
    use deskweave::clipboard::{Backend, Tasks};
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, PropMode};
    use x11rb::wrapper::ConnectionExt as _;

    let name = "the_window_that_reads_stays_until_the_last_answer";
    if require_mode(name).as_deref() != Some("x11") {
        return;
    }
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let owner = X11SlowOwner::start();
    let hint = b"x-kde-passwordManagerHint";
    let hint = owner.conn.intern_atom(false, hint).expect("atom");
    let types = [hint.reply().expect("atom").atom, AtomEnum::STRING.into()];
    let mut rt = tokio::runtime::Builder::new_current_thread();
    let rt = rt.enable_all().build().expect("runtime");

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
        let mut backend = rt.block_on(async {
            let images = Arc::new(std::sync::atomic::AtomicUsize::new(1000));
            Backend::open(images, Tasks::default())
        });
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
    use deskweave::clipboard::{Backend, Tasks};

    if require_mode("what_was_copied_stays_in_no_window").as_deref() != Some("x11") {
        return;
    }
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let owner = X11SlowOwner::start();
    let mut rt = tokio::runtime::Builder::new_current_thread();
    let rt = rt.enable_all().build().expect("runtime");
    let open = || {
        rt.block_on(async {
            let images = Arc::new(std::sync::atomic::AtomicUsize::new(1000));
            Backend::open(images, Tasks::default())
        })
    };
    let work = |backend: &mut Backend| {
        let soon = Duration::from_millis(20);
        let read = async { tokio::time::timeout(soon, backend.next_change()).await };
        let _ = rt.block_on(read);
    };

    // A run that was killed left it. The window stays: GNOME may still want to refuse something.
    let left = owner.new_window();
    owner.write(left);
    let mut backend = open();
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
    use deskweave::clipboard::{Backend, Tasks};
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, PropMode};
    use x11rb::wrapper::ConnectionExt as _;

    let name = "a_text_that_lost_a_piece_is_not_taken_for_all_of_it";
    if require_mode(name).as_deref() != Some("x11") {
        return;
    }
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let owner = X11SlowOwner::start();
    let mut rt = tokio::runtime::Builder::new_current_thread();
    let rt = rt.enable_all().build().expect("runtime");
    let mut backend = rt.block_on(async {
        let images = Arc::new(std::sync::atomic::AtomicUsize::new(1000));
        Backend::open(images, Tasks::default())
    });
    let mut read = |time: Duration| {
        let next = async { tokio::time::timeout(time, backend.next_change()).await };
        rt.block_on(next).ok()
    };
    let soon = Duration::from_millis(20);

    let incr = owner.conn.intern_atom(false, b"INCR").expect("atom");
    let incr = incr.reply().expect("atom").atom;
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
    if require_mode(name).as_deref() != Some("x11") {
        return;
    }
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let owner = X11SlowOwner::start();

    for stops in [false, true] {
        // It waits for one second only. If this computer was too slow for that, once more.
        let in_time = (0..20).any(|_| {
            let mut d = DaemonGuard::start(DaemonOptions::default());
            let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
            let mut peer = RawPeer::connect(addr, &"37".repeat(16), "ClipPeer37");
            peer.pair_with(&d);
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
