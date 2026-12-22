// SPDX-License-Identifier: GPL-3.0-only

//! A device that speaks the protocol without our own code, so that it can also misbehave.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use deskweave::packet::{self, Capabilities, Packet};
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
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_rustls::TlsAcceptor;

use super::{DaemonGuard, wait_until};

#[derive(Debug)]
pub struct AcceptAnyCert(pub Arc<rustls::crypto::CryptoProvider>);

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
pub struct RawCertResolver(pub Arc<CertifiedKey>);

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

pub fn ring_provider() -> rustls::crypto::CryptoProvider {
    // Architecture section 4.2 mandates rustls with the `ring` provider (no aws-lc-rs).
    #[allow(deprecated)]
    rustls::crypto::ring::default_provider()
}

pub fn make_cert_with_cn(cn: &str) -> (CertificateDer<'static>, PrivateKeyDer<'static>) {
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

pub fn make_mismatched_certified_key(cert_der: CertificateDer<'static>) -> Arc<CertifiedKey> {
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

pub fn raw_client_cfg(ck: Arc<CertifiedKey>) -> Arc<ClientConfig> {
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

pub fn raw_server_cfg(
    cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
) -> Arc<ServerConfig> {
    raw_server_cfg_with(matching_ck(cert, key))
}

pub fn raw_server_cfg_with(ck: Arc<CertifiedKey>) -> Arc<ServerConfig> {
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

pub fn matching_ck(
    cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
) -> Arc<CertifiedKey> {
    let provider = ring_provider();
    let sk = provider
        .key_provider
        .load_private_key(key)
        .expect("load key");
    Arc::new(CertifiedKey::new(vec![cert], sk))
}

pub fn pick_free_port_range(count: u16) -> (u16, u16) {
    let base = super::free_ports(count);
    (base, base + count - 1)
}

pub struct RawLinkPeer {
    pub id: String,
    pub cert_der: CertificateDer<'static>,
    pub key_der: PrivateKeyDer<'static>,
    pub send_tx: mpsc::UnboundedSender<Vec<u8>>,
    /// All that came after the identity.
    pub packets: Arc<Mutex<Vec<Packet>>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl RawLinkPeer {
    pub fn connect_and_pair(daemon: &DaemonGuard, id: &str, name: &str) -> Self {
        Self::connect_and_pair_as(daemon, id, name, super::capabilities())
    }

    pub fn connect_and_pair_as(
        daemon: &DaemonGuard,
        id: &str,
        name: &str,
        capabilities: Capabilities,
    ) -> Self {
        let peer = Self::connect(daemon, id, name, capabilities, make_cert_with_cn(id));
        peer.pair(daemon);
        peer
    }

    /// Only the link. With the certificate of an earlier one it is the same device.
    pub fn connect(
        daemon: &DaemonGuard,
        id: &str,
        name: &str,
        capabilities: Capabilities,
        (cert, key): (CertificateDer<'static>, PrivateKeyDer<'static>),
    ) -> Self {
        let addr: SocketAddr = format!("127.0.0.1:{}", daemon.tcp_port)
            .parse()
            .expect("daemon addr");
        let id_owned = id.to_owned();
        let name_owned = name.to_owned();
        let cert_ret = cert.clone().into_owned();
        let key_ret = key.clone_key();

        let (send_tx, mut send_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<()>();
        let packets = Arc::new(Mutex::new(Vec::new()));
        let received = Arc::clone(&packets);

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

                let (id, name) = (&id_owned, &name_owned);
                let enc = Packet::encrypted_identity(id, name, "desktop", &capabilities);
                w.write_all(&packet::encode(&enc))
                    .await
                    .expect("write enc");
                w.flush().await.expect("flush enc");

                let mut line = Vec::new();
                let n = reader.read_until(b'\n', &mut line).await.expect("read enc");
                assert!(n > 0);
                let _ = ready_tx.send(());
                line.clear();

                loop {
                    tokio::select! {
                        res = reader.read_until(b'\n', &mut line) => {
                            match res {
                                Ok(0) | Err(_) => break,
                                Ok(_) => {
                                    let packet = packet::decode(&line).expect("a packet");
                                    received.lock().expect("lock").push(packet);
                                    line.clear();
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
            cert_der: cert_ret,
            key_der: key_ret,
            send_tx,
            packets,
            thread: Some(thread),
        }
    }

    pub fn pair(&self, daemon: &DaemonGuard) {
        self.send(&Packet::pair_request(packet::now_secs()));
        wait_until("daemon sees requested_by_peer", || {
            daemon
                .find_device(&self.id)
                .and_then(|d| {
                    d.get("pair_state")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                })
                .as_deref()
                == Some("requested_by_peer")
        });
        let out = daemon.run_cli(&["accept", &self.id]);
        assert!(out.status.success());
        wait_until("daemon marks peer paired", || {
            daemon
                .find_device(&self.id)
                .and_then(|d| d.get("paired").and_then(serde_json::Value::as_bool))
                == Some(true)
        });
    }

    pub fn send(&self, pkt: &Packet) {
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
