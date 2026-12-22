// SPDX-License-Identifier: GPL-3.0-only

#![cfg(feature = "clipboard")]

mod common;

use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use common::{DaemonGuard, DaemonOptions, wait_until};
use deskweave::clipboard::{PNG_SIGNATURE, sha256};
use deskweave::devices::LinkMsg;
use deskweave::packet::{self, Packet};
use deskweave::payload::{self, OfferTarget, PayloadError, PayloadLimits, PayloadState};
use deskweave::tls;
use rcgen::{CertificateParams, DistinguishedName, DnType, IsCa, KeyPair};
use rustls::client::ResolvesClientCert;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use rustls::{
    ClientConfig, DigitallySignedStruct, Error as TlsError, ServerConfig, SignatureScheme,
};
use serde_json::{Map, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::sync::mpsc;
use tokio::task::LocalSet;
use tokio_rustls::{TlsAcceptor, TlsConnector};

const TINY_PNG: &[u8] = include_bytes!("fixtures/tiny.png");
const TINY_PNG_SHA256: &str = "aef2b5ffc5462d700e5e2bd2cbc47c8ee88bd632eb0915864f06e541368db54b";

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

#[derive(Debug)]
struct RawCertResolver(Arc<CertifiedKey>);

impl ResolvesServerCert for RawCertResolver {
    fn resolve(&self, _hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(Arc::clone(&self.0))
    }
}

impl ResolvesClientCert for RawCertResolver {
    fn resolve(
        &self,
        _root_hint_subjects: &[&[u8]],
        _sigschemes: &[SignatureScheme],
    ) -> Option<Arc<CertifiedKey>> {
        Some(Arc::clone(&self.0))
    }

    fn has_certs(&self) -> bool {
        true
    }
}

fn ring_provider() -> rustls::crypto::CryptoProvider {
    // Architecture section 4.2 mandates rustls with the `ring` provider (no aws-lc-rs).
    #[allow(deprecated)]
    rustls::crypto::ring::default_provider()
}

fn make_cert_with_cn(cn: &str) -> (CertificateDer<'static>, PrivateKeyDer<'static>) {
    let kp = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384).expect("gen key");
    let mut params = CertificateParams::new(Vec::<String>::new()).expect("params");
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, cn);
    dn.push(DnType::OrganizationName, "KDE");
    dn.push(DnType::OrganizationalUnitName, "KDE Connect");
    params.distinguished_name = dn;
    params.is_ca = IsCa::NoCa;
    let cert = params.self_signed(&kp).expect("self sign");
    let cert_der = CertificateDer::from_pem_slice(cert.pem().as_bytes()).expect("cert der");
    let key_der = PrivateKeyDer::from_pem_slice(kp.serialize_pem().as_bytes()).expect("key der");
    (cert_der, key_der)
}

fn make_mismatched_certified_key(cert_der: CertificateDer<'static>) -> Arc<CertifiedKey> {
    let provider = ring_provider();
    let other_kp = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384).expect("gen attacker key");
    let other_key_der =
        PrivateKeyDer::from_pem_slice(other_kp.serialize_pem().as_bytes()).expect("attacker key");
    let signing_key = provider
        .key_provider
        .load_private_key(other_key_der)
        .expect("load attacker signing key");
    Arc::new(CertifiedKey::new(vec![cert_der], signing_key))
}

fn raw_client_cfg(ck: Arc<CertifiedKey>) -> Arc<ClientConfig> {
    let provider = Arc::new(ring_provider());
    let verifier = Arc::new(AcceptAnyCert(Arc::clone(&provider)));
    Arc::new(
        ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
            .expect("versions")
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_client_cert_resolver(Arc::new(RawCertResolver(ck))),
    )
}

fn raw_server_cfg(cert: CertificateDer<'static>, key: PrivateKeyDer<'static>) -> Arc<ServerConfig> {
    let provider = Arc::new(ring_provider());
    let verifier = Arc::new(AcceptAnyCert(Arc::clone(&provider)));
    Arc::new(
        ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
            .expect("versions")
            .with_client_cert_verifier(verifier)
            .with_single_cert(vec![cert], key)
            .expect("server cert"),
    )
}

fn matching_ck(cert: CertificateDer<'static>, key: PrivateKeyDer<'static>) -> Arc<CertifiedKey> {
    let provider = ring_provider();
    let sk = provider
        .key_provider
        .load_private_key(key)
        .expect("load key");
    Arc::new(CertifiedKey::new(vec![cert], sk))
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn deterministic_png_payload(len: usize) -> Vec<u8> {
    assert!(len >= PNG_SIGNATURE.len());
    let mut out = vec![0u8; len];
    out[..PNG_SIGNATURE.len()].copy_from_slice(PNG_SIGNATURE);
    let mut state: u64 = 0x51a7_c0de_1234_5678;
    for b in &mut out[PNG_SIGNATURE.len()..] {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        *b = (state >> 33) as u8;
    }
    out
}

fn pick_free_port_range(count: u16) -> (u16, u16) {
    let mut listeners = Vec::new();
    for _ in 0..32 {
        listeners.clear();
        let first = std::net::TcpListener::bind("127.0.0.1:0").expect("bind probe");
        let base = first.local_addr().expect("probe addr").port();
        if base > u16::MAX - count {
            continue;
        }
        let mut ok = true;
        for offset in 1..count {
            match std::net::TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, base + offset))
            {
                Ok(l) => listeners.push(l),
                Err(_) => {
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            return (base, base + count - 1);
        }
    }
    panic!("could not reserve contiguous free port range of length {count}");
}

struct RawLinkPeer {
    id: String,
    cert_der: CertificateDer<'static>,
    key_der: PrivateKeyDer<'static>,
    send_tx: mpsc::UnboundedSender<Vec<u8>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl RawLinkPeer {
    fn connect_and_pair(daemon: &DaemonGuard, id: &str, name: &str) -> Self {
        let addr: SocketAddr = format!("127.0.0.1:{}", daemon.tcp_port)
            .parse()
            .expect("daemon addr");
        let id_owned = id.to_owned();
        let name_owned = name.to_owned();
        let (cert, key) = make_cert_with_cn(id);
        let cert_ret = cert.clone().into_owned();
        let key_ret = key.clone_key();

        let (send_tx, mut send_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<()>();

        let thread = thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .enable_time()
                .build()
                .expect("peer rt");
            rt.block_on(async move {
                let server_cfg = raw_server_cfg(cert, key);
                let mut tcp = TcpStream::connect(addr).await.expect("tcp connect");
                let plain = Packet::connection_identity(&id_owned, &name_owned, None);
                tcp.write_all(&packet::encode(&plain))
                    .await
                    .expect("write plain");
                tcp.flush().await.expect("flush plain");

                let tls = TlsAcceptor::from(server_cfg)
                    .accept(tcp)
                    .await
                    .expect("tls accept");
                let (r, mut w) = tokio::io::split(tls);
                let mut reader = BufReader::new(r);

                let enc = Packet::encrypted_identity(&id_owned, &name_owned, "desktop", &common::capabilities());
                w.write_all(&packet::encode(&enc))
                    .await
                    .expect("write enc");
                w.flush().await.expect("flush enc");

                let mut line = Vec::new();
                let n = reader.read_until(b'\n', &mut line).await.expect("read enc");
                assert!(n > 0);
                let _ = ready_tx.send(());

                loop {
                    line.clear();
                    tokio::select! {
                        res = reader.read_until(b'\n', &mut line) => {
                            match res {
                                Ok(0) | Err(_) => break,
                                Ok(_) => {}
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

        let peer = Self {
            id: id.to_owned(),
            cert_der: cert_ret,
            key_der: key_ret,
            send_tx,
            thread: Some(thread),
        };
        peer.send(&Packet::pair_request(packet::now_secs()));
        wait_until("daemon sees requested_by_peer", || {
            daemon
                .find_device(&peer.id)
                .and_then(|d| {
                    d.get("pair_state")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                })
                .as_deref()
                == Some("requested_by_peer")
        });
        let out = daemon.run_cli(&["accept", &peer.id]);
        assert!(out.status.success());
        wait_until("daemon marks peer paired", || {
            daemon
                .find_device(&peer.id)
                .and_then(|d| d.get("paired").and_then(serde_json::Value::as_bool))
                == Some(true)
        });
        peer
    }

    fn send(&self, pkt: &Packet) {
        self.send_tx
            .send(packet::encode(pkt))
            .expect("send packet to peer");
    }
}

impl Drop for RawLinkPeer {
    fn drop(&mut self) {
        let (dummy, _) = mpsc::unbounded_channel();
        let old = std::mem::replace(&mut self.send_tx, dummy);
        drop(old);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

#[cfg(target_os = "linux")]
fn read_vm_hwm(pid: u32) -> Option<String> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    text.lines()
        .find(|l| l.starts_with("VmHWM:"))
        .map(|l| l.trim().to_owned())
}

#[test]
fn tiny_png_fixture_matches_plan_hash() {
    assert_eq!(TINY_PNG.len(), 98);
    assert_eq!(hex_lower(&sha256(TINY_PNG)), TINY_PNG_SHA256);
    assert!(TINY_PNG.starts_with(PNG_SIGNATURE));
}

#[test]
fn daemon_fetches_1mib_clipboard_payload_and_checks_sha256() {
    let (pmin, pmax) = pick_free_port_range(2);
    let mut d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        ..Default::default()
    });

    let mut args = Map::new();
    args.insert("sync".to_owned(), json!(true));
    args.insert("images".to_owned(), json!(true));
    assert!(d.ipc_call("clipboard", args).ok);

    let peer = RawLinkPeer::connect_and_pair(&d, "aaaa1111111111111111111111111111", "PayloadPeer");
    let data = deterministic_png_payload(1_048_576);
    let expected_hash = sha256(&data);

    let listener = std::net::TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, pmin))
        .expect("bind payload server");
    let server_cfg = raw_server_cfg(peer.cert_der.clone(), peer.key_der.clone_key());
    let data_for_srv = data.clone();
    let srv_thread = thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()
            .expect("srv rt");
        rt.block_on(async move {
            listener.set_nonblocking(true).expect("nonblocking");
            let listener = TcpListener::from_std(listener).expect("tokio listener");
            let (stream, _) = listener.accept().await.expect("accept daemon fetch");
            let mut tls = TlsAcceptor::from(server_cfg)
                .accept(stream)
                .await
                .expect("tls accept");
            tls.write_all(&data_for_srv).await.expect("write 1 MiB");
            tls.flush().await.expect("flush");
            tls.shutdown().await.expect("shutdown");
        });
    });

    let mut pkt = Packet::clipboard_file("1700000000001.png");
    pkt.with_payload_info(data.len() as u64, pmin);
    peer.send(&pkt);

    wait_until("daemon received 1 MiB image payload", || {
        d.stderr_text()
            .contains(&format!("clipboard: received image {} bytes", data.len()))
    });
    srv_thread.join().expect("server thread joined");

    #[cfg(target_os = "linux")]
    if let Some(pid) = d.pid() {
        let hwm = read_vm_hwm(pid).unwrap_or_else(|| "unavailable".to_owned());
        println!("payload test 1 peak RSS (1 MiB): {hwm}");
    }

    assert!(!d.stderr_text().contains("1700000000001.png"));
    d.stop();

    // Also verify exact byte-for-byte SHA-256 through payload::fetch directly.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .expect("rt");
    let local = LocalSet::new();
    let limits = PayloadLimits {
        port_min: pmin,
        port_max: pmax,
        timeout: Duration::from_secs(5),
    };
    let fetched = rt.block_on(local.run_until(async move {
        let (recv_cert, recv_key) = make_cert_with_cn("dddd1111111111111111111111111111");
        let (send_cert, send_key) = make_cert_with_cn("eeee1111111111111111111111111111");
        let send_srv =
            tls::build_server_config(send_cert.clone(), send_key).expect("sender srv cfg");
        let recv_cli = tls::build_client_config(recv_cert.clone(), recv_key).expect("recv cli cfg");
        let (tx, mut rx) = mpsc::unbounded_channel::<LinkMsg>();
        let state = Rc::new(PayloadState::new(limits));
        let payload_bytes: Rc<[u8]> = Rc::from(data);
        let s = Rc::clone(&state);
        let offer_handle = tokio::task::spawn_local(async move {
            payload::offer(
                send_srv,
                &s,
                OfferTarget {
                    peer_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                    cert_der: recv_cert.as_ref().to_vec(),
                    tx,
                },
                Packet::clipboard_file("1700000000002.png"),
                payload_bytes,
            )
            .await
        });
        let msg = rx.recv().await.expect("offer packet");
        let LinkMsg::Send(raw) = msg else {
            panic!("expected Send");
        };
        let offer_pkt = packet::decode(raw.strip_suffix(b"\n").unwrap_or(&raw)).expect("decode");
        let got = payload::fetch(
            recv_cli,
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            send_cert.as_ref(),
            &offer_pkt,
            10 * 1024 * 1024,
            &limits,
        )
        .await
        .expect("fetch 1 MiB");
        offer_handle.await.expect("join").expect("offer ok");
        got
    }));
    assert_eq!(fetched.len(), 1_048_576);
    assert_eq!(sha256(&fetched), expected_hash);
}

#[test]
fn offer_delivers_tiny_png_and_rejects_wrong_and_stolen_certs() {
    let (pmin, pmax) = pick_free_port_range(4);
    let limits = PayloadLimits {
        port_min: pmin,
        port_max: pmax,
        timeout: Duration::from_secs(5),
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .expect("rt");
    let local = LocalSet::new();

    rt.block_on(local.run_until(async move {
        let (srv_cert, srv_key) = make_cert_with_cn("11110000111100001111000011110000");
        let (good_cert, good_key) = make_cert_with_cn("22220000222200002222000022220000");
        let (wrong_cert, wrong_key) = make_cert_with_cn("33330000333300003333000033330000");
        let srv_cfg = tls::build_server_config(srv_cert.clone(), srv_key).expect("srv cfg");
        let state = Rc::new(PayloadState::new(limits));
        let tiny_rc: Rc<[u8]> = Rc::from(TINY_PNG);

        // Happy path: matching cert gets exact tiny.png bytes.
        {
            let (tx, mut rx) = mpsc::unbounded_channel();
            let s = Rc::clone(&state);
            let cfg = Arc::clone(&srv_cfg);
            let cert_der = good_cert.as_ref().to_vec();
            let data = Rc::clone(&tiny_rc);
            let offer = tokio::task::spawn_local(async move {
                payload::offer(
                    cfg,
                    &s,
                    OfferTarget {
                        peer_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                        cert_der,
                        tx,
                    },
                    Packet::clipboard_file("1.png"),
                    data,
                )
                .await
            });
            let LinkMsg::Send(raw) = rx.recv().await.expect("pkt") else {
                panic!("expected Send");
            };
            let pkt = packet::decode(raw.strip_suffix(b"\n").unwrap_or(&raw)).expect("decode");
            let cli_cfg =
                tls::build_client_config(good_cert.clone(), good_key).expect("good client");
            let got = payload::fetch(
                cli_cfg,
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                srv_cert.as_ref(),
                &pkt,
                1024,
                &limits,
            )
            .await
            .expect("fetch tiny.png");
            assert_eq!(got, TINY_PNG);
            offer.await.expect("join").expect("offer ok");
        }

        // Attack 3: Wrong valid certificate receives zero bytes.
        {
            let (tx, mut rx) = mpsc::unbounded_channel();
            let s = Rc::clone(&state);
            let cfg = Arc::clone(&srv_cfg);
            let cert_der = good_cert.as_ref().to_vec();
            let data = Rc::clone(&tiny_rc);
            let offer = tokio::task::spawn_local(async move {
                payload::offer(
                    cfg,
                    &s,
                    OfferTarget {
                        peer_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                        cert_der,
                        tx,
                    },
                    Packet::clipboard_file("2.png"),
                    data,
                )
                .await
            });
            let LinkMsg::Send(raw) = rx.recv().await.expect("pkt") else {
                panic!("expected Send");
            };
            let pkt = packet::decode(raw.strip_suffix(b"\n").unwrap_or(&raw)).expect("decode");
            let port = pkt.payload_port().expect("port");
            let wrong_cli = raw_client_cfg(matching_ck(wrong_cert, wrong_key));
            let tcp = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
                .await
                .expect("tcp");
            let mut got = Vec::new();
            if let Ok(mut tls_s) = TlsConnector::from(wrong_cli)
                .connect(tls::peer_server_name(IpAddr::V4(Ipv4Addr::LOCALHOST)), tcp)
                .await
            {
                let _ = tls_s.read_to_end(&mut got).await;
            }
            assert!(got.is_empty(), "wrong cert must receive 0 bytes");
            assert!(matches!(
                offer.await.expect("join"),
                Err(PayloadError::CertMismatch)
            ));
        }

        // Attack 4: Stolen paired certificate with unrelated private key fails handshake.
        {
            let (tx, mut rx) = mpsc::unbounded_channel();
            let s = Rc::clone(&state);
            let cfg = Arc::clone(&srv_cfg);
            let cert_der = good_cert.as_ref().to_vec();
            let data = Rc::clone(&tiny_rc);
            let offer = tokio::task::spawn_local(async move {
                payload::offer(
                    cfg,
                    &s,
                    OfferTarget {
                        peer_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                        cert_der,
                        tx,
                    },
                    Packet::clipboard_file("3.png"),
                    data,
                )
                .await
            });
            let LinkMsg::Send(raw) = rx.recv().await.expect("pkt") else {
                panic!("expected Send");
            };
            let pkt = packet::decode(raw.strip_suffix(b"\n").unwrap_or(&raw)).expect("decode");
            let port = pkt.payload_port().expect("port");
            let stolen_cli = raw_client_cfg(make_mismatched_certified_key(good_cert));
            let tcp = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
                .await
                .expect("tcp");
            let hs = TlsConnector::from(stolen_cli)
                .connect(tls::peer_server_name(IpAddr::V4(Ipv4Addr::LOCALHOST)), tcp)
                .await;
            if let Ok(mut tls_s) = hs {
                let mut got = Vec::new();
                let _ = tls_s.read_to_end(&mut got).await;
                assert!(got.is_empty(), "stolen cert must receive 0 bytes");
            }
            assert!(offer.await.expect("join").is_err());
        }
    }));
}

#[test]
fn offer_closes_wrong_source_ip_and_serves_right_ip() {
    // Check whether binding 127.0.0.2 is permitted on this host (standard on Linux, not macOS).
    let probe = std::net::TcpListener::bind("127.0.0.2:0");
    if probe.is_err() {
        println!(
            "offer_closes_wrong_source_ip_and_serves_right_ip: skipped (127.0.0.2 not bindable)"
        );
        return;
    }
    drop(probe);

    let (pmin, pmax) = pick_free_port_range(2);
    let limits = PayloadLimits {
        port_min: pmin,
        port_max: pmax,
        timeout: Duration::from_secs(5),
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .expect("rt");
    let local = LocalSet::new();

    rt.block_on(local.run_until(async move {
        let (srv_cert, srv_key) = make_cert_with_cn("44440000444400004444000044440000");
        let (good_cert, good_key) = make_cert_with_cn("55550000555500005555000055550000");
        let srv_cfg = tls::build_server_config(srv_cert.clone(), srv_key).expect("srv cfg");
        let cli_cfg = tls::build_client_config(good_cert.clone(), good_key).expect("cli cfg");
        let state = Rc::new(PayloadState::new(limits));
        let (tx, mut rx) = mpsc::unbounded_channel();

        let s = Rc::clone(&state);
        let cert_der = good_cert.as_ref().to_vec();
        let offer = tokio::task::spawn_local(async move {
            payload::offer(
                srv_cfg,
                &s,
                OfferTarget {
                    peer_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                    cert_der,
                    tx,
                },
                Packet::clipboard_file("4.png"),
                Rc::from(TINY_PNG),
            )
            .await
        });
        let LinkMsg::Send(raw) = rx.recv().await.expect("pkt") else {
            panic!("expected Send");
        };
        let pkt = packet::decode(raw.strip_suffix(b"\n").unwrap_or(&raw)).expect("decode");
        let port = pkt.payload_port().expect("port");

        // Wrong source IP (127.0.0.2) must be closed with zero bytes.
        let sock = TcpSocket::new_v4().expect("sock");
        sock.bind("127.0.0.2:0".parse().expect("bind 127.0.0.2"))
            .expect("bind");
        let mut wrong_stream = sock
            .connect(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)))
            .await
            .expect("connect from 127.0.0.2");
        let mut buf = [0u8; 16];
        let n = tokio::time::timeout(Duration::from_secs(1), wrong_stream.read(&mut buf))
            .await
            .expect("closed promptly")
            .unwrap_or(0);
        assert_eq!(n, 0, "wrong source IP must receive 0 bytes and close");

        // Right source IP (127.0.0.1) still succeeds.
        let got = payload::fetch(
            cli_cfg,
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            srv_cert.as_ref(),
            &pkt,
            1024,
            &limits,
        )
        .await
        .expect("right IP fetch");
        assert_eq!(got, TINY_PNG);
        offer.await.expect("join").expect("offer ok");
    }));
}

#[test]
fn short_payload_errors_and_extra_bytes_are_stopped() {
    let (pmin, pmax) = pick_free_port_range(2);
    let limits = PayloadLimits {
        port_min: pmin,
        port_max: pmax,
        timeout: Duration::from_secs(5),
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .expect("rt");
    let local = LocalSet::new();

    rt.block_on(local.run_until(async move {
        let (srv_cert, srv_key) = make_cert_with_cn("66660000666600006666000066660000");
        let (cli_cert, cli_key) = make_cert_with_cn("77770000777700007777000077770000");
        let srv_cfg = tls::build_server_config(srv_cert.clone(), srv_key).expect("srv");
        let cli_cfg = tls::build_client_config(cli_cert, cli_key).expect("cli");

        // Short payload: sender closes after half.
        {
            let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, pmin))
                .await
                .expect("bind");
            let srv = Arc::clone(&srv_cfg);
            let task = tokio::task::spawn_local(async move {
                let (s, _) = listener.accept().await.expect("accept");
                let mut tls_s = TlsAcceptor::from(srv).accept(s).await.expect("tls");
                tls_s
                    .write_all(&TINY_PNG[..TINY_PNG.len() / 2])
                    .await
                    .expect("write half");
                tls_s.shutdown().await.expect("shutdown");
            });
            let mut pkt = Packet::clipboard_file("short.png");
            pkt.with_payload_info(TINY_PNG.len() as u64, pmin);
            let err = payload::fetch(
                Arc::clone(&cli_cfg),
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                srv_cert.as_ref(),
                &pkt,
                1024,
                &limits,
            )
            .await
            .expect_err("short payload must error");
            assert!(matches!(err, PayloadError::Truncated { .. }));
            task.await.expect("join");
        }

        // Extra bytes: receiver stops at payloadSize and ignores the rest.
        {
            let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, pmin))
                .await
                .expect("bind");
            let srv = Arc::clone(&srv_cfg);
            let task = tokio::task::spawn_local(async move {
                let (s, _) = listener.accept().await.expect("accept");
                let mut tls_s = TlsAcceptor::from(srv).accept(s).await.expect("tls");
                let mut extra = TINY_PNG.to_vec();
                extra.extend_from_slice(&[0xAA; 1024]);
                let _ = tls_s.write_all(&extra).await;
                let _ = tls_s.shutdown().await;
            });
            let mut pkt = Packet::clipboard_file("extra.png");
            pkt.with_payload_info(TINY_PNG.len() as u64, pmin);
            let got = payload::fetch(
                cli_cfg,
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                srv_cert.as_ref(),
                &pkt,
                1024,
                &limits,
            )
            .await
            .expect("extra bytes trimmed at payloadSize");
            assert_eq!(got, TINY_PNG);
            task.await.expect("join");
        }
    }));
}

#[test]
fn oversized_declaration_and_out_of_range_port_not_fetched() {
    let (pmin, pmax) = pick_free_port_range(2);
    let mut d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        ..Default::default()
    });
    let mut args = Map::new();
    args.insert("sync".to_owned(), json!(true));
    args.insert("images".to_owned(), json!(true));
    assert!(d.ipc_call("clipboard", args).ok);

    let peer =
        RawLinkPeer::connect_and_pair(&d, "88880000888800008888000088880000", "OversizePeer");
    let listener =
        std::net::TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, pmin)).expect("bind");
    listener.set_nonblocking(true).expect("nonblocking");

    // 11 MiB exceeds default maxImageMB (10).
    let mut pkt = Packet::clipboard_file("huge.png");
    pkt.with_payload_info(11 * 1024 * 1024, pmin);
    peer.send(&pkt);

    let deadline = Instant::now() + Duration::from_millis(400);
    while Instant::now() < deadline {
        assert!(
            listener.accept().is_err(),
            "daemon must not connect for oversized payloadSize"
        );
        thread::sleep(Duration::from_millis(20));
    }
    d.stop();

    // Test #10: Port outside 1739-1764 refused in normal mode before connecting.
    let normal_limits = PayloadLimits::default();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .expect("rt");
    let (srv_cert, _) = make_cert_with_cn("99990000999900009999000099990000");
    let (cli_cert, cli_key) = make_cert_with_cn("99991111999911119999111199991111");
    let cli_cfg = tls::build_client_config(cli_cert, cli_key).expect("cli");
    for bad_port in [0u16, 1738, 1765, 25000] {
        let mut p = Packet::clipboard_file("port.png");
        p.with_payload_info(TINY_PNG.len() as u64, bad_port);
        let err = rt
            .block_on(payload::fetch(
                Arc::clone(&cli_cfg),
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                srv_cert.as_ref(),
                &p,
                1024,
                &normal_limits,
            ))
            .expect_err("out-of-range port must be refused");
        assert!(matches!(err, PayloadError::InvalidPort(Some(x)) if x == bad_port));
    }
}

#[test]
fn offer_timeout_closes_listener_and_five_offers_refuse_fifth() {
    let (pmin, pmax) = pick_free_port_range(5);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .expect("rt");
    let local = LocalSet::new();

    rt.block_on(local.run_until(async move {
        let (srv_cert, srv_key) = make_cert_with_cn("abab0000abab0000abab0000abab0000");
        let (cli_cert, _cli_key) = make_cert_with_cn("cdcd0000cdcd0000cdcd0000cdcd0000");
        let srv_cfg = tls::build_server_config(srv_cert, srv_key).expect("srv");

        // Test #8: Unfetched offer times out after 500 ms and closes listener.
        {
            let limits = PayloadLimits {
                port_min: pmin,
                port_max: pmax,
                timeout: Duration::from_millis(500),
            };
            let state = Rc::new(PayloadState::new(limits));
            let (tx, mut rx) = mpsc::unbounded_channel();
            let start = Instant::now();
            let res = payload::offer(
                Arc::clone(&srv_cfg),
                &state,
                OfferTarget {
                    peer_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                    cert_der: cli_cert.as_ref().to_vec(),
                    tx,
                },
                Packet::clipboard_file("timeout.png"),
                Rc::from(TINY_PNG),
            )
            .await;
            assert!(matches!(res, Err(PayloadError::Timeout)));
            assert!(start.elapsed() >= Duration::from_millis(450));
            let LinkMsg::Send(raw) = rx.recv().await.expect("pkt") else {
                panic!("expected Send");
            };
            let pkt = packet::decode(raw.strip_suffix(b"\n").unwrap_or(&raw)).expect("decode");
            let port = pkt.payload_port().expect("port");
            assert!(
                TcpStream::connect((Ipv4Addr::LOCALHOST, port))
                    .await
                    .is_err(),
                "listener must be closed after timeout"
            );
            assert_eq!(state.open_offers(), 0);
        }

        // Test #9: Four offers open at once; fifth is refused immediately.
        {
            let limits = PayloadLimits {
                port_min: pmin,
                port_max: pmax,
                timeout: Duration::from_millis(400),
            };
            let state = Rc::new(PayloadState::new(limits));
            let (tx, mut rx) = mpsc::unbounded_channel();
            let mut handles = Vec::new();
            for i in 0..4 {
                let s = Rc::clone(&state);
                let cfg = Arc::clone(&srv_cfg);
                let cert = cli_cert.as_ref().to_vec();
                let t = tx.clone();
                handles.push(tokio::task::spawn_local(async move {
                    payload::offer(
                        cfg,
                        &s,
                        OfferTarget {
                            peer_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                            cert_der: cert,
                            tx: t,
                        },
                        Packet::clipboard_file(&format!("{i}.png")),
                        Rc::from(TINY_PNG),
                    )
                    .await
                }));
            }
            for _ in 0..4 {
                let _ = rx.recv().await.expect("offer pkt sent");
            }
            assert_eq!(state.open_offers(), 4);

            let fifth_sent = Arc::new(AtomicBool::new(false));
            let (tx5, mut rx5) = mpsc::unbounded_channel();
            let fifth_res = payload::offer(
                srv_cfg,
                &state,
                OfferTarget {
                    peer_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
                    cert_der: cli_cert.as_ref().to_vec(),
                    tx: tx5,
                },
                Packet::clipboard_file("5.png"),
                Rc::from(TINY_PNG),
            )
            .await;
            if rx5.try_recv().is_ok() {
                fifth_sent.store(true, Ordering::Relaxed);
            }
            assert!(matches!(fifth_res, Err(PayloadError::TooManyOffers)));
            assert!(!fifth_sent.load(Ordering::Relaxed));

            for h in handles {
                let _ = h.await;
            }
            assert_eq!(state.open_offers(), 0);
        }
    }));
}

// Review fix, PR #12: the daemon, as the fetching side, must refuse a payload server whose
// certificate is valid (its handshake signature checks out) but is not the paired link's.
#[test]
fn fetch_refuses_payload_server_with_other_valid_cert() {
    let (pmin, pmax) = pick_free_port_range(2);
    let mut d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        ..Default::default()
    });
    let mut args = Map::new();
    args.insert("sync".to_owned(), json!(true));
    args.insert("images".to_owned(), json!(true));
    assert!(d.ipc_call("clipboard", args).ok);

    let peer = RawLinkPeer::connect_and_pair(&d, "bbbb1111111111111111111111111111", "PayloadPeer");
    let data = deterministic_png_payload(4096);

    // A different, self-consistent certificate (its own key), so only the pin can reject it.
    let (other_cert, other_key) = make_cert_with_cn("bbbb1111111111111111111111111111");
    let listener = std::net::TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, pmin))
        .expect("bind payload server");
    let server_cfg = raw_server_cfg(other_cert, other_key);
    let data_for_srv = data.clone();
    let srv_thread = thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()
            .expect("srv rt");
        rt.block_on(async move {
            listener.set_nonblocking(true).expect("nonblocking");
            let listener = TcpListener::from_std(listener).expect("tokio listener");
            if let Ok(Ok((stream, _))) =
                tokio::time::timeout(Duration::from_secs(5), listener.accept()).await
                && let Ok(mut tls) = TlsAcceptor::from(server_cfg).accept(stream).await
            {
                let _ = tls.write_all(&data_for_srv).await;
                let _ = tls.shutdown().await;
            }
        });
    });

    let mut pkt = Packet::clipboard_file("1700000000003.png");
    pkt.with_payload_info(data.len() as u64, pmin);
    peer.send(&pkt);
    srv_thread.join().expect("server thread joined");
    thread::sleep(Duration::from_millis(500));

    assert!(
        !d.stderr_text().contains("clipboard: received image"),
        "the daemon accepted a payload from a server with the wrong certificate:\n{}",
        d.stderr_text()
    );
    d.stop();
}

// No backend runs here, as without a desktop: the transfer must end all the same.
#[test]
fn turning_off_ends_a_running_transfer() {
    let (pmin, pmax) = pick_free_port_range(1);
    let d = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(pmin),
        payload_port_max: Some(pmax),
        ..Default::default()
    });
    let feature = |on, id| assert!(d.run_cli(&["feature", on, id]).status.success());
    let peer = RawLinkPeer::connect_and_pair(&d, "bbbb1111111111111111111111111111", "SlowPeer");
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, pmin)).expect("bind");
    for switch in ["clipboard-images", "clipboard"] {
        feature("on", "clipboard-images");
        let mut pkt = Packet::clipboard_file("slow.png");
        pkt.with_payload_info(TINY_PNG.len(), pmin);
        peer.send(&pkt);
        // The daemon starts its handshake, and gets no answer.
        let (mut conn, _) = listener.accept().expect("accept");
        conn.set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout");
        feature("off", switch);
        let ended = std::io::copy(&mut conn, &mut std::io::sink());
        assert!(ended.is_ok(), "{switch} off: {ended:?}");
    }
}
