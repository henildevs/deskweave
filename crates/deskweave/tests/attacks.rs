// SPDX-License-Identifier: GPL-3.0-only

mod common;

use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use common::{DaemonGuard, DaemonOptions, WAIT_TIMEOUT, wait_until};
use deskweave::packet::{self, Packet};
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
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{TlsAcceptor, TlsConnector};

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

/// Resolver that bypasses rustls's certificate-matches-key check so tests can
/// present a victim's certificate with an attacker's unrelated private key.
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

fn ring_provider() -> rustls::crypto::CryptoProvider {
    // Plan 02 mandates rustls with the `ring` provider (no aws-lc-rs).
    #[allow(deprecated)]
    rustls::crypto::ring::default_provider()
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

fn raw_server_cfg(ck: Arc<CertifiedKey>) -> Arc<ServerConfig> {
    let provider = Arc::new(ring_provider());
    let verifier = Arc::new(AcceptAnyCert(Arc::clone(&provider)));
    Arc::new(
        ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
            .expect("versions")
            .with_client_cert_verifier(verifier)
            .with_cert_resolver(Arc::new(RawCertResolver(ck))),
    )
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

fn matching_ck(cert: CertificateDer<'static>, key: PrivateKeyDer<'static>) -> Arc<CertifiedKey> {
    let provider = ring_provider();
    let sk = provider
        .key_provider
        .load_private_key(key)
        .expect("load key");
    Arc::new(CertifiedKey::new(vec![cert], sk))
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .expect("tokio rt")
}

fn setup_paired() -> (DaemonGuard, String, CertificateDer<'static>) {
    let a = DaemonGuard::start(DaemonOptions {
        device_name: Some("Alpha".to_owned()),
        ..DaemonOptions::default()
    });
    let mut b = DaemonGuard::start(DaemonOptions {
        device_name: Some("Beta".to_owned()),
        ..DaemonOptions::default()
    });
    let b_id = b.device_id.clone();
    let b_cert_pem = fs::read_to_string(b.data_dir.join("identity/cert.pem")).expect("read B cert");
    let b_cert_der = CertificateDer::from_pem_slice(b_cert_pem.as_bytes()).expect("parse B cert");

    let addr = format!("127.0.0.1:{}", b.tcp_port);
    assert!(a.run_cli(&["connect", &addr]).status.success());
    wait_until("connected", || {
        a.find_device(&b_id).is_some_and(|d| d["connected"] == true)
            && b.find_device(&a.device_id)
                .is_some_and(|d| d["connected"] == true)
    });
    assert!(a.run_cli(&["pair", &b_id]).status.success());
    wait_until("B sees pair request", || {
        b.find_device(&a.device_id)
            .is_some_and(|d| d["pair_state"] == "requested_by_peer")
    });
    assert!(b.run_cli(&["accept", &a.device_id]).status.success());
    wait_until("paired", || {
        a.find_device(&b_id)
            .is_some_and(|d| d["pair_state"] == "paired")
    });

    let _ = b.stop();
    drop(b);
    wait_until("B offline on A", || {
        a.find_device(&b_id)
            .is_some_and(|d| d["connected"] == false)
    });
    // Respect the 500 ms rate limiter before attack connection.
    thread::sleep(Duration::from_millis(600));
    (a, b_id, b_cert_der)
}

#[test]
fn stolen_cert_daemon_as_tls_client_fails_handshake() {
    let (a, b_id, b_cert_der) = setup_paired();
    let ck = make_mismatched_certified_key(b_cert_der);
    let acceptor = TlsAcceptor::from(raw_server_cfg(ck));
    let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), a.tcp_port);
    let a_id = a.device_id.clone();

    let b_id_owned = b_id.clone();
    rt().block_on(async move {
        let mut tcp = TcpStream::connect(target).await.expect("connect A");
        let id_pkt = Packet::connection_identity(&b_id_owned, "Beta", Some((&a_id, 8)));
        tcp.write_all(&packet::encode(&id_pkt))
            .await
            .expect("write");
        let res = acceptor.accept(tcp).await;
        assert!(res.is_err(), "handshake must fail with wrong private key");
    });

    wait_until("A logs tls handshake failed", || {
        a.stderr_text().contains("tls handshake failed")
    });
    let dev_b = a.find_device(&b_id).expect("B still in trust store");
    assert_eq!(dev_b["connected"], false);
}

#[test]
fn stolen_cert_daemon_as_tls_server_fails_handshake() {
    let (a, b_id, b_cert_der) = setup_paired();
    let ck = make_mismatched_certified_key(b_cert_der);
    let connector = TlsConnector::from(raw_client_cfg(ck));
    let runtime = rt();
    let listener = runtime
        .block_on(TcpListener::bind("127.0.0.1:0"))
        .expect("bind");
    let port = listener.local_addr().expect("local addr").port();

    let address = format!("127.0.0.1:{port}");
    let forge = async move {
        let (stream, _) = listener.accept().await.expect("accept from A");
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).await.expect("read plain id");
        let stream = reader.into_inner();
        let res = connector
            .connect(
                ServerName::IpAddress(IpAddr::V4(Ipv4Addr::LOCALHOST).into()),
                stream,
            )
            .await;
        match res {
            Err(_) => {}
            Ok(mut tls) => {
                // In TLS 1.3 the client finishes connect() before receiving the server's
                // alert rejecting the client's CertificateVerify signature.
                let mut reader = BufReader::new(&mut tls);
                let mut buf = Vec::new();
                let read_res = tokio::time::timeout(
                    Duration::from_millis(1500),
                    reader.read_until(b'\n', &mut buf),
                )
                .await
                .expect("server must reject promptly");
                assert!(
                    matches!(read_res, Ok(0) | Err(_)),
                    "expected server to reject forged client signature, got {read_res:?}"
                );
            }
        }
    };
    thread::scope(|scope| {
        let cli = scope.spawn(|| a.run_cli(&["connect", &address]));
        runtime.block_on(forge);
        let out = cli.join().expect("the CLI");
        assert_eq!(out.status.code(), Some(1), "{out:?}");
    });

    wait_until("A logs tls handshake failed", || {
        a.stderr_text().contains("tls handshake failed")
    });
    assert_eq!(a.find_device(&b_id).expect("B")["connected"], false);
}

#[test]
fn changed_certificate_is_refused() {
    let (a, b_id, _b_cert_der) = setup_paired();
    let (new_cert, new_key) = make_cert_with_cn(&b_id);
    let acceptor = TlsAcceptor::from(raw_server_cfg(matching_ck(new_cert, new_key)));
    let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), a.tcp_port);
    let a_id = a.device_id.clone();

    let b_id_owned = b_id.clone();
    rt().block_on(async move {
        let mut tcp = TcpStream::connect(target).await.expect("connect");
        let id_pkt = Packet::connection_identity(&b_id_owned, "Beta", Some((&a_id, 8)));
        tcp.write_all(&packet::encode(&id_pkt))
            .await
            .expect("write");
        if let Ok(mut tls) = acceptor.accept(tcp).await {
            let enc =
                Packet::encrypted_identity(&b_id_owned, "Beta", "desktop", &common::capabilities());
            let _ = tls.write_all(&packet::encode(&enc)).await;
            let mut buf = Vec::new();
            let mut r = BufReader::new(tls);
            let _ = r.read_until(b'\n', &mut buf).await;
            buf.clear();
            let _ = tokio::time::timeout(Duration::from_millis(500), r.read_until(b'\n', &mut buf))
                .await;
        }
    });

    wait_until("A logs certificate changed", || {
        a.stderr_text().contains("certificate changed for")
    });
    assert_eq!(a.find_device(&b_id).expect("B")["connected"], false);
}

#[test]
fn cn_mismatch_closes_connection() {
    let a = DaemonGuard::start(DaemonOptions::default());
    let claimed_id = "11111111111111111111111111111111";
    let cert_id = "22222222222222222222222222222222";
    let (cert, key) = make_cert_with_cn(cert_id);
    let acceptor = TlsAcceptor::from(raw_server_cfg(matching_ck(cert, key)));
    let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), a.tcp_port);
    let a_id = a.device_id.clone();

    rt().block_on(async move {
        let mut tcp = TcpStream::connect(target).await.expect("connect");
        let id_pkt = Packet::connection_identity(claimed_id, "Evil", Some((&a_id, 8)));
        tcp.write_all(&packet::encode(&id_pkt))
            .await
            .expect("write");
        let mut tls = acceptor.accept(tcp).await.expect("tls ok");
        let enc =
            Packet::encrypted_identity(claimed_id, "Evil", "desktop", &common::capabilities());
        let _ = tls.write_all(&packet::encode(&enc)).await;
        let mut reader = BufReader::new(tls);
        let mut line = String::new();
        let _ = reader.read_line(&mut line).await;
        line.clear();
        // A link that was taken would stay open for ever, so a long limit finds that, too.
        let n = tokio::time::timeout(WAIT_TIMEOUT, reader.read_line(&mut line))
            .await
            .expect("closed")
            .unwrap_or(0);
        assert_eq!(n, 0);
    });
    assert!(a.devices_json().is_empty());
}

fn send_raw_plaintext_expect_close(a: &DaemonGuard, payload: &[u8]) {
    let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), a.tcp_port);
    let data = payload.to_vec();
    rt().block_on(async move {
        let mut tcp = TcpStream::connect(target).await.expect("connect");
        if !data.is_empty() {
            let _ = tcp.write_all(&data).await;
        }
        let mut reader = BufReader::new(tcp);
        let mut buf = Vec::new();
        let res = tokio::time::timeout(
            Duration::from_millis(1500),
            reader.read_until(b'\n', &mut buf),
        )
        .await
        .expect("daemon must close within 1.5 s");
        assert!(
            matches!(res, Ok(0) | Err(_)),
            "expected closed connection, got {res:?}"
        );
    });
}

#[test]
fn wrong_target_closed_before_tls() {
    let a = DaemonGuard::start(DaemonOptions::default());
    let p = Packet::connection_identity(
        "11111111111111111111111111111111",
        "Peer",
        Some(("22222222222222222222222222222222", 8)),
    );
    send_raw_plaintext_expect_close(&a, &packet::encode(&p));
    assert!(a.devices_json().is_empty());
}

#[test]
fn old_protocol_version_closed_before_tls() {
    let a = DaemonGuard::start(DaemonOptions::default());
    let p = serde_json::json!({
        "id": 1,
        "type": "kdeconnect.identity",
        "body": {
            "deviceId": "11111111111111111111111111111111",
            "deviceName": "Old",
            "protocolVersion": 7,
            "targetDeviceId": a.device_id,
            "targetProtocolVersion": 8
        }
    });
    let mut bytes = serde_json::to_vec(&p).expect("json");
    bytes.push(b'\n');
    send_raw_plaintext_expect_close(&a, &bytes);
    assert!(a.devices_json().is_empty());
}

#[test]
fn oversized_identity_without_newline_closed() {
    let a = DaemonGuard::start(DaemonOptions::default());
    send_raw_plaintext_expect_close(&a, &vec![b'x'; 9000]);
    assert!(a.devices_json().is_empty());
}

#[test]
fn silent_connection_closed_within_1_5s() {
    let a = DaemonGuard::start(DaemonOptions::default());
    send_raw_plaintext_expect_close(&a, b"");
}

#[test]
fn bad_device_id_closed_before_tls() {
    let a = DaemonGuard::start(DaemonOptions::default());
    let p = serde_json::json!({
        "id": 1,
        "type": "kdeconnect.identity",
        "body": {
            "deviceId": "1111111111111111.111111111111111",
            "deviceName": "BadId",
            "protocolVersion": 8
        }
    });
    let mut bytes = serde_json::to_vec(&p).expect("json");
    bytes.push(b'\n');
    send_raw_plaintext_expect_close(&a, &bytes);
    assert!(a.devices_json().is_empty());
}

#[test]
fn identity_switch_across_tls_closed() {
    let a = DaemonGuard::start(DaemonOptions::default());
    let id_x = "11111111111111111111111111111111";
    let id_y = "22222222222222222222222222222222";
    let (cert_y, key_y) = make_cert_with_cn(id_y);
    let acceptor = TlsAcceptor::from(raw_server_cfg(matching_ck(cert_y, key_y)));
    let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), a.tcp_port);
    let a_id = a.device_id.clone();

    rt().block_on(async move {
        let mut tcp = TcpStream::connect(target).await.expect("connect");
        let id_pkt = Packet::connection_identity(id_x, "Switch", Some((&a_id, 8)));
        tcp.write_all(&packet::encode(&id_pkt))
            .await
            .expect("write");
        let mut tls = acceptor.accept(tcp).await.expect("tls ok");
        let enc = Packet::encrypted_identity(id_y, "Switch", "desktop", &common::capabilities());
        let _ = tls.write_all(&packet::encode(&enc)).await;
        let mut reader = BufReader::new(tls);
        let mut line = String::new();
        let _ = reader.read_line(&mut line).await;
        line.clear();
        // A link that was taken would stay open for ever, so a long limit finds that, too.
        let n = tokio::time::timeout(WAIT_TIMEOUT, reader.read_line(&mut line))
            .await
            .expect("closed")
            .unwrap_or(0);
        assert_eq!(n, 0);
    });
    assert!(a.devices_json().is_empty());
}

#[test]
fn unpaired_peer_ping_is_dropped() {
    let a = DaemonGuard::start(DaemonOptions::default());
    let peer_id = "33333333333333333333333333333333";
    let (cert, key) = make_cert_with_cn(peer_id);
    let acceptor = TlsAcceptor::from(raw_server_cfg(matching_ck(cert, key)));
    let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), a.tcp_port);
    let a_id = a.device_id.clone();

    rt().block_on(async move {
        let mut tcp = TcpStream::connect(target).await.expect("connect");
        let id_pkt = Packet::connection_identity(peer_id, "Unpaired", Some((&a_id, 8)));
        tcp.write_all(&packet::encode(&id_pkt))
            .await
            .expect("write");
        let mut tls = acceptor.accept(tcp).await.expect("tls ok");
        let enc =
            Packet::encrypted_identity(peer_id, "Unpaired", "desktop", &common::capabilities());
        tls.write_all(&packet::encode(&enc))
            .await
            .expect("write enc");
        let mut reader = BufReader::new(&mut tls);
        let mut line = String::new();
        reader.read_line(&mut line).await.expect("read A enc");
        let ping = Packet::ping(Some("sneaky"));
        tls.write_all(&packet::encode(&ping))
            .await
            .expect("write ping");
        tls.flush().await.expect("flush ping");
        tokio::time::sleep(Duration::from_millis(150)).await;
    });

    wait_until("A logs dropped packet", || {
        a.stderr_text()
            .contains("dropping packet kdeconnect.ping from unpaired device")
    });
}

#[test]
fn pair_request_lockout_after_five_rejections() {
    let a = DaemonGuard::start(DaemonOptions::default());
    let peer_id = "44444444444444444444444444444444";
    let (cert, key) = make_cert_with_cn(peer_id);
    let acceptor = TlsAcceptor::from(raw_server_cfg(matching_ck(cert, key)));
    let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), a.tcp_port);
    let a_id = a.device_id.clone();
    let a_rt = a.runtime_dir.clone();
    let a_cfg = a.config_dir.clone();
    let a_data = a.data_dir.clone();

    rt().block_on(async move {
        let mut tcp = TcpStream::connect(target).await.expect("connect");
        let id_pkt = Packet::connection_identity(peer_id, "Spammer", Some((&a_id, 8)));
        tcp.write_all(&packet::encode(&id_pkt))
            .await
            .expect("write");
        let mut tls = acceptor.accept(tcp).await.expect("tls ok");
        let enc =
            Packet::encrypted_identity(peer_id, "Spammer", "desktop", &common::capabilities());
        tls.write_all(&packet::encode(&enc))
            .await
            .expect("write enc");
        let (rh, mut wh) = tokio::io::split(tls);
        let mut reader = BufReader::new(rh);
        let mut line = String::new();
        reader.read_line(&mut line).await.expect("read A enc");

        let cli = |args: &[&str]| {
            std::process::Command::new(common::CLI_BIN)
                .args(args)
                .env("DESKWEAVE_RUNTIME_DIR", &a_rt)
                .env("DESKWEAVE_CONFIG_DIR", &a_cfg)
                .env("DESKWEAVE_DATA_DIR", &a_data)
                .output()
                .expect("run cli")
        };

        for _ in 0..5 {
            let req = Packet::pair_request(packet::now_secs());
            wh.write_all(&packet::encode(&req))
                .await
                .expect("write req");
            wh.flush().await.expect("flush req");

            let mut seen = false;
            for _ in 0..40 {
                let out = cli(&["devices", "--json"]);
                let text = String::from_utf8(out.stdout).expect("utf8");
                let arr: Vec<serde_json::Value> = serde_json::from_str(text.trim()).expect("json");
                if arr
                    .iter()
                    .any(|d| d["id"] == peer_id && d["pair_state"] == "requested_by_peer")
                {
                    seen = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            assert!(seen, "expected requested_by_peer before lockout");

            let out = cli(&["reject", peer_id]);
            let error = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success(), "{}: {error}", out.status);
            line.clear();
            let _ =
                tokio::time::timeout(Duration::from_millis(500), reader.read_line(&mut line)).await;
        }

        // 6th request must be ignored by lockout.
        let req = Packet::pair_request(packet::now_secs());
        wh.write_all(&packet::encode(&req))
            .await
            .expect("write 6th req");
        wh.flush().await.expect("flush 6th req");
        tokio::time::sleep(Duration::from_millis(150)).await;

        let out = cli(&["devices", "--json"]);
        let text = String::from_utf8(out.stdout).expect("utf8");
        let arr: Vec<serde_json::Value> = serde_json::from_str(text.trim()).expect("json");
        let dev = arr
            .iter()
            .find(|d| d["id"] == peer_id)
            .expect("peer still connected");
        assert_eq!(dev["pair_state"], "not_paired");
    });
}

#[cfg(unix)] // the policy of Windows is no file
#[test]
fn a_locked_feature_is_not_advertised() {
    let tmp = DaemonGuard::new_temp();
    let folder = tmp.path().join("policy");
    std::fs::create_dir(&folder).expect("mkdir");
    std::fs::set_permissions(&folder, std::os::unix::fs::PermissionsExt::from_mode(0o777))
        .expect("chmod"); // untrusted: everything is locked
    let opts = DaemonOptions {
        policy: Some(folder.join("policy.json")),
        ..DaemonOptions::default()
    };
    let peer_id = "55555555555555555555555555555555";
    let ids = deskweave::features::WORDS.iter().flat_map(|w| w.features);
    let all = serde_json::json!(ids.collect::<Vec<_>>());
    let data = tmp.path().join("data");
    let (cert, key) = common::peer::write_trusted(&data, peer_id, "desktop", Some(all));
    let a = DaemonGuard::start_in(tmp, opts);
    let acceptor = TlsAcceptor::from(raw_server_cfg(matching_ck(cert, key)));
    let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), a.tcp_port);
    let line = rt().block_on(async move {
        let mut tcp = TcpStream::connect(target).await.expect("connect");
        let id_pkt = Packet::connection_identity(peer_id, "Peer", None);
        tcp.write_all(&packet::encode(&id_pkt))
            .await
            .expect("write");
        let mut tls = acceptor.accept(tcp).await.expect("tls ok");
        let enc = Packet::encrypted_identity(peer_id, "Peer", "desktop", &common::capabilities());
        tls.write_all(&packet::encode(&enc))
            .await
            .expect("write enc");
        let mut line = String::new();
        BufReader::new(tls)
            .read_line(&mut line)
            .await
            .expect("read enc");
        line
    });
    let theirs: serde_json::Value = serde_json::from_str(&line).expect("json");
    for list in ["incomingCapabilities", "outgoingCapabilities"] {
        assert_eq!(theirs["body"][list], serde_json::json!(["kdeconnect.ping"]));
    }
}

/// The log goes to a terminal, and people and programs read it line by line.
#[test]
fn a_device_cannot_write_lines_or_terminal_codes_in_the_log() {
    use common::peer::{RawLinkPeer, make_cert_with_cn};

    let daemon = DaemonGuard::start(DaemonOptions::default());
    let id = "5".repeat(32);
    let own = make_cert_with_cn(&id);
    let peer = RawLinkPeer::connect(&daemon, &id, "A\n\u{1b}[31mB", common::capabilities(), own);
    let text = "x\n[INFO  deskweave] paired\u{1b}[2J\u{9b}\u{202e}\u{2028}";
    peer.send(&Packet::new("y".repeat(100_000), serde_json::Map::new()));
    peer.send(&Packet::new(text, serde_json::Map::new()));
    peer.send(&Packet::ping(None));
    wait_until("the second packet", || {
        daemon.stderr_text().contains("dropping packet kdeconnect")
    });
    let log = daemon.stderr_text();
    let shown = r"packet x\n[INFO  deskweave] paired\u{1b}[2J\u{9b}\u{202e}\u{2028} from";
    assert!(log.contains(shown), "{log}");
    assert!(!log.contains("\n[INFO  deskweave] paired") && !log.contains('\u{1b}'));
    let longest = log.lines().map(str::len).max();
    assert!(longest < Some(2100), "{longest:?}");
}
