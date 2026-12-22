// SPDX-License-Identifier: GPL-3.0-only

#![cfg(feature = "clipboard")]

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

fn write_system_clipboard_png(mode: &str, png: &[u8]) {
    match mode {
        "x11" => {
            let mut child = Command::new("xclip")
                .args(["-selection", "clipboard", "-t", "image/png", "-i"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn xclip image/png");
            child
                .stdin
                .take()
                .expect("stdin")
                .write_all(png)
                .expect("write png");
            assert!(child.wait().expect("wait xclip").success());
        }
        "wayland" => {
            let mut child = Command::new("wl-copy")
                .args(["-t", "image/png"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn wl-copy image/png");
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
            let status = Command::new("osascript")
                .args(["-l", "JavaScript", "-e", &script])
                .status()
                .expect("run osascript set png");
            assert!(status.success(), "osascript set png failed");
        }
        other => panic!("unsupported clipboard mode: {other}"),
    }
}

fn read_system_clipboard_png(mode: &str) -> Vec<u8> {
    match mode {
        "x11" => {
            let out = Command::new("xclip")
                .args(["-o", "-selection", "clipboard", "-t", "image/png"])
                .output()
                .expect("run xclip -o image/png");
            if out.status.success() {
                out.stdout
            } else {
                Vec::new()
            }
        }
        "wayland" => {
            let out = Command::new("wl-paste")
                .args(["-t", "image/png"])
                .output()
                .expect("run wl-paste image/png");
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
            let status = Command::new("osascript")
                .args(["-l", "JavaScript", "-e", &script])
                .status()
                .expect("run osascript get png");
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
        let id_owned = id.to_owned();
        let name_owned = name.to_owned();
        let (cert, key) = make_cert_with_cn(id);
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
                // Architecture section 4.2 mandates rustls with the `ring` provider (no aws-lc-rs).
                #[allow(deprecated)]
                let provider = Arc::new(rustls::crypto::ring::default_provider());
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
                w.write_all(&packet::encode(&enc))
                    .await
                    .expect("send enc identity");
                w.flush().await.expect("flush enc");

                // Read daemon's encrypted identity.
                let mut line = Vec::new();
                let n = reader.read_until(b'\n', &mut line).await.expect("read id");
                assert!(n > 0, "daemon closed before encrypted identity");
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

        let daemon_cert_der = ready_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("peer handshake ready");

        Self {
            id: id.to_owned(),
            cert_der: cert_ret,
            key_der: key_ret,
            daemon_cert_der,
            send_tx,
            recv_rx: Mutex::new(recv_rx),
            thread: Some(thread),
        }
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
                tls.write_all(&bytes).await.expect("write payload");
                tls.flush().await.expect("flush payload");
                tls.shutdown().await.expect("shutdown payload");
            });
        });
        let mut pkt = Packet::clipboard_file(filename);
        pkt.with_payload_info(size as u64, port);
        self.send(&pkt);
        h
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
                || p.packet_type == packet::TYPE_CLIPBOARD_FILE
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
    if clipboard_mode().is_some() {
        assert_ne!(q["backend"], "none", "a saved setting starts the clipboard");
    }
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

    // What cannot be saved is not turned on.
    fs::remove_file(&cfg_path).expect("remove config");
    fs::create_dir(&cfg_path).expect("a directory in its place");
    let mut images = Map::new();
    images.insert("images".to_owned(), json!(true));
    assert!(!d2.ipc_call("clipboard", images).ok);
    let q = d2.ipc_call("clipboard", Map::new()).result.expect("query");
    assert_eq!(q["images"], false);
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

    // A shared text goes to the clipboard too.
    assert!(
        d.run_cli(&["feature", "on", "files-receive"])
            .status
            .success()
    );
    let mut share = Packet::ping(None);
    share.packet_type = "kdeconnect.share.request".to_owned();
    share.body = Map::from_iter([("text".to_owned(), json!("shared"))]);
    peer.send(&share);
    wait_for_clipboard(&mode, "shared", Duration::from_secs(2));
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
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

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

// The peer learns what we can do only when the link starts, so the types are listed also while the
// feature is off.
#[test]
fn turned_on_over_an_open_link() {
    let Some(mode) = require_mode("turned_on_over_an_open_link") else {
        return;
    };
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let mut d = DaemonGuard::start(DaemonOptions::default());
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let peer = RawPeer::connect(addr, "34343434343434343434343434343434", "ClipPeer34");
    peer.pair_with(&d);

    enable_clipboard(&d, &mode);
    peer.send(&Packet::clipboard("after-turning-on"));
    wait_for_clipboard(&mode, "after-turning-on", Duration::from_secs(2));

    assert!(d.run_cli(&["feature", "off", "clipboard"]).status.success());
    peer.send(&Packet::clipboard("after-turning-off"));
    thread::sleep(Duration::from_millis(300));
    assert_ne!(read_system_clipboard(&mode), "after-turning-off");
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
    let sync = |on: bool| {
        d.ipc_call(
            "clipboard",
            Map::from_iter([("sync".to_owned(), json!(on))]),
        )
    };
    for round in 0..20 {
        assert!(sync(true).ok);
        thread::scope(|s| {
            s.spawn(|| sync(false));
            s.spawn(|| sync(true));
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
    let round = |text: &str| {
        assert!(d.run_cli(&["feature", "on", "clipboard"]).status.success());
        write_system_clipboard(&mode, text);
        assert!(d.run_cli(&["feature", "off", "clipboard"]).status.success());
    };
    round("warm-up");
    let before = usage();
    for i in 0..10 {
        round(&format!("round {i}"));
    }
    let after = usage();
    assert_eq!((after.0, after.1), (before.0, before.1), "threads, files");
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

    // macOS: `osascript` takes about a second to start on CI runners, then the daemon notices the
    // change on its next 500 ms check, so allow 5 s (review fix, PR #12).
    let pkt = peer
        .recv_matching(Duration::from_secs(5), |p| {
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
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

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
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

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

const TINY_PNG: &[u8] = include_bytes!("fixtures/tiny.png");

fn enable_clipboard_images(daemon: &DaemonGuard, mode: &str) {
    enable_clipboard(daemon, mode);
    let out = daemon.run_cli(&["clipboard", "images", "on"]);
    assert!(
        out.status.success(),
        "clipboard images on failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("images on"),
        "expected 'images on' in CLI output, got: {stdout}"
    );
}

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
    let status = Command::new("osascript")
        .args(["-l", "JavaScript", "-e", &script])
        .status()
        .expect("run osascript text+png");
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
    let sips = Command::new("sips")
        .args(["-s", "format", "tiff"])
        .arg(tmp_png.path())
        .args(["--out"])
        .arg(tmp_tiff.path())
        .status()
        .expect("run sips");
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
    let status = Command::new("osascript")
        .args(["-l", "JavaScript", "-e", &script])
        .status()
        .expect("run osascript set tiff");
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
        ..Default::default()
    });
    enable_clipboard(&d, &mode);
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let peer = RawPeer::connect(addr, "77770000777700007777000077770001", "ImgOffPeer");
    peer.pair_with(&d);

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
    let note = d.run_cli(&["clipboard"]).stdout;
    let note = String::from_utf8(note).expect("text");
    let expected = "\nImgOffPeer sent an image, but images are off here.";
    assert!(note.contains(expected), "{note}");
    assert!(
        d.run_cli(&["unpair", "77770000777700007777000077770001"])
            .status
            .success()
    );
    let status = d.ipc_call("clipboard", Map::new()).result.expect("status");
    assert_eq!(status["notes"], json!([]), "a device that is not paired");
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
        ..Default::default()
    });
    enable_clipboard_images(&d, &mode);
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let peer = RawPeer::connect(addr, "77770000777700007777000077770002", "ImgOutPeer");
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
    assert!(
        !d.stderr_text().contains(fname),
        "daemon must not log image filename"
    );
    d.stop();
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
        ..Default::default()
    });
    enable_clipboard_images(&d, &mode);
    assert!(d.run_cli(&["feature", "on", "files-send"]).status.success());
    let file = d.tmp.path().join("file");
    std::fs::write(&file, "content").expect("write");
    let file = file.to_string_lossy();
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let peers = ["1", "2", "3", "4"].map(|n| {
        let peer = RawPeer::connect(addr, &n.repeat(32), "ImgSendPeer");
        peer.pair_with(&d);
        let out = d.run_cli(&["send", "--no-wait", &peer.id, &file]);
        assert!(out.status.success(), "{out:?}");
        let is_file = |p: &Packet| p.packet_type == packet::TYPE_SHARE;
        let share = peer.recv_matching(Duration::from_secs(3), is_file);
        assert!(share.is_some(), "the file is announced");
        thread::sleep(Duration::from_millis(600)); // one connection per address in 500 ms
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
        ..Default::default()
    });
    enable_clipboard_images(&d, &mode);
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let peer = RawPeer::connect(addr, "77770000777700007777000077770013", "ImgAgainPeer");
    peer.pair_with(&d);
    let is_image = |p: &Packet| p.packet_type == packet::TYPE_CLIPBOARD_FILE;
    let saved_again = [TINY_PNG, b"again"].concat();

    if mode != "macos" {
        write_system_clipboard_png(&mode, TINY_PNG);
        write_system_clipboard_png(&mode, &saved_again);
        let first = peer.recv_matching(Duration::from_secs(3), is_image);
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
        wait_until("a note", not_fetched);
        assert!(d.run_cli(&["clipboard", "images", "on"]).status.success());
        assert_eq!(notes(), json!([]), "after a change of the settings");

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
    let mut d = DaemonGuard::start(DaemonOptions::default());
    enable_clipboard_images(&d, &mode);
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let peer = RawPeer::connect(addr, "77770000777700007777000077770014", "ImgWaitPeer");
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
        ..Default::default()
    });
    enable_clipboard_images(&d, &mode);
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let peer = RawPeer::connect(addr, "77770000777700007777000077770003", "ImgInPeer");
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
    assert!(!d.stderr_text().contains("998877.PNG"));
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
        ..Default::default()
    });
    enable_clipboard_images(&d, &mode);
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let peer = RawPeer::connect(addr, "77770000777700007777000077770004", "TextWinsPeer");
    peer.pair_with(&d);

    let sample = "text-wins-over-png-444";
    #[cfg(target_os = "linux")]
    let _owner = X11TextAndImageOwner::start(sample, TINY_PNG);
    #[cfg(target_os = "macos")]
    set_macos_text_and_png(sample, TINY_PNG);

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
    let Some(mode) = require_mode("non_png_incoming_filename_ignored_without_fetch") else {
        return;
    };
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let (pmin, pmax) = free_payload_port_range();
    let mut d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        ..Default::default()
    });
    enable_clipboard_images(&d, &mode);
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let peer = RawPeer::connect(addr, "77770000777700007777000077770005", "NonPngPeer");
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
    assert!(
        !d.stderr_text().contains("private-notes.txt"),
        "daemon must never log filename"
    );
    d.stop();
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
        ..Default::default()
    });
    enable_clipboard_images(&d, &mode);
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let peer = RawPeer::connect(addr, "77770000777700007777000077770006", "ShortImgPeer");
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
    let Some(mode) = require_mode("macos_tiff_is_sent_as_valid_png") else {
        return;
    };
    let _guard = CLIP_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let (pmin, pmax) = free_payload_port_range();
    let mut d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        ..Default::default()
    });
    enable_clipboard_images(&d, &mode);
    let addr: SocketAddr = format!("127.0.0.1:{}", d.tcp_port).parse().expect("addr");
    let peer = RawPeer::connect(addr, "77770000777700007777000077770007", "TiffPeer");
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
