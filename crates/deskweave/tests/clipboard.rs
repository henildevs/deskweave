// SPDX-License-Identifier: GPL-3.0-only

mod common;

use std::fs;
use std::io::Write;
use std::net::SocketAddr;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use common::{DaemonGuard, DaemonOptions, read_mode, wait_until};
use deskweave::packet::{self, Packet};
use rcgen::{CertificateParams, DistinguishedName, DnType, IsCa, KeyPair};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, Error as TlsError, ServerConfig, SignatureScheme};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_rustls::TlsAcceptor;

static CLIP_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug)]
struct AcceptAnyCert(Arc<rustls::crypto::CryptoProvider>);

impl ServerCertVerifier for AcceptAnyCert {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

impl ClientCertVerifier for AcceptAnyCert {
    fn offer_client_auth(&self) -> bool {
        true
    }

    fn client_auth_mandatory(&self) -> bool {
        true
    }

    fn root_hint_subjects(&self) -> &[rustls::DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, TlsError> {
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

fn make_cert_with_cn(cn: &str) -> (CertificateDer<'static>, PrivateKeyDer<'static>) {
    let kp = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384).expect("gen key");
    let mut params = CertificateParams::new(Vec::<String>::new()).expect("params");
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, cn);
    params.distinguished_name = dn;
    params.is_ca = IsCa::NoCa;
    let cert = params.self_signed(&kp).expect("self sign");
    let cert_der = CertificateDer::from_pem_slice(cert.pem().as_bytes()).expect("cert der");
    let key_der = PrivateKeyDer::from_pem_slice(kp.serialize_pem().as_bytes()).expect("key der");
    (cert_der, key_der)
}

fn clipboard_mode() -> Option<String> {
    match std::env::var("DESKWEAVE_TEST_CLIPBOARD").ok() {
        Some(v) if matches!(v.as_str(), "x11" | "wayland" | "macos") => Some(v),
        _ => None,
    }
}

fn require_mode(test_name: &str) -> Option<String> {
    let mode = clipboard_mode();
    if mode.is_none() {
        println!("{test_name}: skipped (set DESKWEAVE_TEST_CLIPBOARD=x11|wayland|macos)");
    }
    mode
}

fn write_system_clipboard(mode: &str, text: &str) {
    let (prog, args): (&str, &[&str]) = match mode {
        "x11" => ("xclip", &["-selection", "clipboard"]),
        "wayland" => ("wl-copy", &[]),
        "macos" => ("pbcopy", &[]),
        other => panic!("unsupported clipboard mode: {other}"),
    };
    let mut child = Command::new(prog)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap_or_else(|e| panic!("spawn {prog}: {e}"));
    {
        let mut stdin = child.stdin.take().expect("stdin pipe");
        stdin.write_all(text.as_bytes()).expect("write clipboard");
    }
    let status = child.wait().expect("wait clipboard tool");
    assert!(status.success(), "{prog} exited with {status}");
}

fn read_system_clipboard(mode: &str) -> String {
    let (prog, args): (&str, &[&str]) = match mode {
        "x11" => ("xclip", &["-o", "-selection", "clipboard"]),
        "wayland" => ("wl-paste", &["-n"]),
        "macos" => ("pbpaste", &[]),
        other => panic!("unsupported clipboard mode: {other}"),
    };
    let out = Command::new(prog)
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("run {prog}: {e}"));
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

struct RawPeer {
    pub id: String,
    send_tx: mpsc::UnboundedSender<Vec<u8>>,
    recv_rx: Mutex<std::sync::mpsc::Receiver<Packet>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl RawPeer {
    fn connect(addr: SocketAddr, id: &str, name: &str) -> Self {
        let id_owned = id.to_owned();
        let name_owned = name.to_owned();
        let (send_tx, mut send_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let (recv_tx, recv_rx) = std::sync::mpsc::channel::<Packet>();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<()>();

        let thread = thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .enable_time()
                .build()
                .expect("build peer rt");
            rt.block_on(async move {
                // Architecture section 4.2 mandates rustls with the `ring` provider (no aws-lc-rs).
                #[allow(deprecated)]
                let provider = Arc::new(rustls::crypto::ring::default_provider());
                let (cert, key) = make_cert_with_cn(&id_owned);
                let verifier = Arc::new(AcceptAnyCert(Arc::clone(&provider)));
                let server_cfg = ServerConfig::builder_with_provider(provider)
                    .with_safe_default_protocol_versions()
                    .expect("tls versions")
                    .with_client_cert_verifier(verifier)
                    .with_single_cert(vec![cert], key)
                    .expect("server cert");

                let mut tcp = TcpStream::connect(addr).await.expect("peer tcp connect");
                let plain = Packet::connection_identity(&id_owned, &name_owned, None);
                tcp.write_all(&packet::encode(&plain))
                    .await
                    .expect("send plain identity");
                tcp.flush().await.expect("flush plain");

                let acceptor = TlsAcceptor::from(Arc::new(server_cfg));
                let tls = acceptor.accept(tcp).await.expect("peer tls accept");
                let (r, mut w) = tokio::io::split(tls);
                let mut reader = BufReader::new(r);

                let enc = Packet::encrypted_identity(&id_owned, &name_owned, "desktop");
                w.write_all(&packet::encode(&enc))
                    .await
                    .expect("send enc identity");
                w.flush().await.expect("flush enc");

                // Read daemon's encrypted identity.
                let mut line = Vec::new();
                let n = reader.read_until(b'\n', &mut line).await.expect("read id");
                assert!(n > 0, "daemon closed before encrypted identity");
                let _ = ready_tx.send(());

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

        ready_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("peer handshake ready");

        Self {
            id: id.to_owned(),
            send_tx,
            recv_rx: Mutex::new(recv_rx),
            thread: Some(thread),
        }
    }

    fn send(&self, pkt: &Packet) {
        self.send_tx
            .send(packet::encode(pkt))
            .expect("send pkt to peer task");
    }

    fn pair_with(&self, daemon: &DaemonGuard) {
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
        })
    }
}

impl Drop for RawPeer {
    fn drop(&mut self) {
        let (dummy_tx, _) = mpsc::unbounded_channel();
        let old = std::mem::replace(&mut self.send_tx, dummy_tx);
        drop(old);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

fn enable_clipboard(daemon: &DaemonGuard, mode: &str) {
    let out = daemon.run_cli(&["clipboard", "on"]);
    assert!(
        out.status.success(),
        "clipboard on failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("sync on"),
        "expected 'sync on' in CLI output, got: {stdout}"
    );
    let resp = daemon.ipc_call("clipboard", Map::new());
    let res = resp.result.expect("clipboard result");
    let backend = res["backend"].as_str().expect("backend str");
    match mode {
        "x11" => assert_eq!(backend, "x11"),
        "wayland" => assert!(
            backend == "wayland-ext" || backend == "wayland-wlr",
            "unexpected wayland backend: {backend}"
        ),
        "macos" => assert_eq!(backend, "macos"),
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
        r#"ObjC.import('AppKit');
var pb = $.NSPasteboard.generalPasteboard;
pb.clearContents;
pb.setStringForType($( '{text}' ), $.NSPasteboardTypeString);
pb.setStringForType($( '1' ), $( 'org.nspasteboard.ConcealedType' ));
"#
    );
    let status = Command::new("osascript")
        .args(["-l", "JavaScript", "-e", &script])
        .status()
        .expect("run osascript");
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

    // Turn on via CLI; verify config.json preserves unknown fields and mode 0600.
    let out = d.run_cli(&["clipboard", "on"]);
    assert!(out.status.success());
    assert_eq!(read_mode(&cfg_path), 0o600);
    let raw: Value =
        serde_json::from_str(&fs::read_to_string(&cfg_path).expect("read cfg")).expect("parse cfg");
    assert_eq!(raw["deviceName"], "ClipBox");
    assert_eq!(raw["extraField"]["k"], "v");
    assert_eq!(raw["clipboard"]["sync"], true);
    assert_eq!(raw["clipboard"]["sendConcealed"], false);
    assert_eq!(raw["clipboard"]["images"], false);
    assert_eq!(raw["clipboard"]["maxImageMB"], 10);

    // Toggle images via CLI.
    let out = d.run_cli(&["clipboard", "images", "on"]);
    assert!(out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("images on"),
        "expected 'images on' in CLI output"
    );
    let status2 = d.ipc_call("status", Map::new()).result.expect("status2");
    assert_eq!(status2["clipboard"]["images"], true);

    // Toggle sendConcealed via IPC.
    let mut args = Map::new();
    args.insert("sendConcealed".to_owned(), json!(true));
    let resp = d.ipc_call("clipboard", args);
    assert!(resp.ok);
    assert_eq!(resp.result.expect("res")["sendConcealed"], true);

    // Bad arg type rejected.
    let mut bad = Map::new();
    bad.insert("sync".to_owned(), json!("yes"));
    assert!(!d.ipc_call("clipboard", bad).ok);
    let mut bad_img = Map::new();
    bad_img.insert("images".to_owned(), json!("yes"));
    assert!(!d.ipc_call("clipboard", bad_img).ok);

    // Restart and confirm values survived (mdns: true prevents start_with_dirs from rewriting config.json).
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
    assert_eq!(q["sendConcealed"], true);
    assert_eq!(q["images"], true);
    assert_eq!(q["maxImageMB"], 10);

    // Turn off again via CLI.
    let out = d2.run_cli(&["clipboard", "off"]);
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "sync off, images on, concealed items sent, backend none"
    );
    let out = d2.run_cli(&["clipboard", "images", "off"]);
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "sync off, images off, concealed items sent, backend none"
    );
    let raw2: Value = serde_json::from_str(&fs::read_to_string(&cfg_path).expect("read cfg2"))
        .expect("parse cfg2");
    assert_eq!(raw2["clipboard"]["sync"], false);
    assert_eq!(raw2["clipboard"]["sendConcealed"], true);
    assert_eq!(raw2["clipboard"]["images"], false);
    assert_eq!(raw2["clipboard"]["maxImageMB"], 10);
    assert_eq!(raw2["extraField"]["k"], "v");
    d2.stop();
}

#[test]
fn incoming_and_no_echo() {
    let Some(mode) = require_mode("incoming_and_no_echo") else {
        return;
    };
    let _guard = CLIP_LOCK.lock().expect("clip lock");

    let mut d = DaemonGuard::start(DaemonOptions::default());
    enable_clipboard(&d, &mode);
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let peer = RawPeer::connect(addr, "11111111111111111111111111111111", "ClipPeer");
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
    assert!(
        !d.stderr_text().contains(sample),
        "daemon logged clipboard text"
    );
    d.stop();
}

#[test]
fn outgoing_sends_clipboard_once() {
    let Some(mode) = require_mode("outgoing_sends_clipboard_once") else {
        return;
    };
    let _guard = CLIP_LOCK.lock().expect("clip lock");

    let mut d = DaemonGuard::start(DaemonOptions::default());
    enable_clipboard(&d, &mode);
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let peer = RawPeer::connect(addr, "22222222222222222222222222222222", "ClipPeer2");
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
    assert!(
        !d.stderr_text().contains(sample),
        "daemon logged clipboard text"
    );
    d.stop();
}

#[test]
fn off_ignores_incoming_and_outgoing() {
    let Some(mode) = require_mode("off_ignores_incoming_and_outgoing") else {
        return;
    };
    let _guard = CLIP_LOCK.lock().expect("clip lock");

    let mut d = DaemonGuard::start(DaemonOptions::default());
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let peer = RawPeer::connect(addr, "33333333333333333333333333333333", "ClipPeer3");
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
    let _guard = CLIP_LOCK.lock().expect("clip lock");

    let mut d = DaemonGuard::start(DaemonOptions::default());
    enable_clipboard(&d, &mode);
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let peer = RawPeer::connect(addr, "44444444444444444444444444444444", "ClipPeer4");
    peer.pair_with(&d);

    let secret1 = "concealed-secret-one-999";
    #[cfg(target_os = "linux")]
    let _owner1 = X11ConcealedOwner::start(secret1);
    #[cfg(target_os = "macos")]
    set_macos_concealed(secret1);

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

    let pkt = peer
        .recv_matching(Duration::from_secs(2), |p| {
            p.packet_type == packet::TYPE_CLIPBOARD
        })
        .expect("concealed item sent once sendConcealed is true");
    assert_eq!(pkt.body_str("content"), Some(secret2));
    assert!(!d.stderr_text().contains(secret1));
    assert!(!d.stderr_text().contains(secret2));
    d.stop();
}

#[test]
fn connect_packet_sent_on_new_paired_peer() {
    let Some(mode) = require_mode("connect_packet_sent_on_new_paired_peer") else {
        return;
    };
    let _guard = CLIP_LOCK.lock().expect("clip lock");

    let mut d = DaemonGuard::start(DaemonOptions::default());
    enable_clipboard(&d, &mode);

    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    // On macOS the 500 ms changeCount check only runs while a clipboard peer is connected.
    let _seed_peer = if mode == "macos" {
        let p = RawPeer::connect(addr, "55555555555555555555555555555550", "ClipSeed");
        p.pair_with(&d);
        Some(p)
    } else {
        None
    };

    let sample = "copied-before-connect-555";
    write_system_clipboard(&mode, sample);
    if let Some(ref seed) = _seed_peer {
        let pkt = seed
            .recv_matching(Duration::from_secs(2), |p| {
                p.packet_type == packet::TYPE_CLIPBOARD
            })
            .expect("seed peer receives clipboard before second peer connects");
        assert_eq!(pkt.body_str("content"), Some(sample));
    } else {
        thread::sleep(Duration::from_millis(250));
    }

    let peer = RawPeer::connect(addr, "55555555555555555555555555555555", "ClipPeer5");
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
    let _guard = CLIP_LOCK.lock().expect("clip lock");

    let mut d = DaemonGuard::start(DaemonOptions::default());
    enable_clipboard(&d, &mode);
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let peer = RawPeer::connect(addr, "66666666666666666666666666666666", "ClipPeer6");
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
