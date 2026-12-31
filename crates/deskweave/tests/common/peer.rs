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
    ClientConfig, DigitallySignedStruct, Error as TlsError, ServerConfig, ServerConnection,
    SignatureScheme, StreamOwned,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_rustls::TlsAcceptor;

use super::{DaemonGuard, wait_until};

#[derive(Debug)]
pub struct AcceptAnyCert(pub Arc<rustls::crypto::CryptoProvider>);

/// Who shows a certificate has to have its key. Server and client need the same three.
macro_rules! real_signatures {
    () => {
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
    };
}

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

    real_signatures!();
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

    real_signatures!();
}

/// Does not check that the key belongs to the certificate: so a test can show the certificate of
/// somebody else, with a key of its own.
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

pub type Tls = StreamOwned<ServerConnection, std::net::TcpStream>;

/// Answers a call for the bytes of a payload.
pub fn answer_as(
    call: std::net::TcpStream,
    cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
) -> Tls {
    let tls = ServerConnection::new(raw_server_cfg(cert, key)).expect("tls");
    let mut stream = StreamOwned::new(tls, call);
    while stream.conn.is_handshaking() {
        if stream.conn.complete_io(&mut stream.sock).is_err() {
            break; // the computer refused it
        }
    }
    stream
}

pub fn pick_free_port_range(count: u16) -> (u16, u16) {
    let base = super::free_ports(count);
    (base, base + count - 1)
}

/// Writes the file of a paired device, before the daemon starts. Without `allow` it is as an
/// older version wrote it.
pub fn write_trusted(
    data_dir: &std::path::Path,
    id: &str,
    kind: &str,
    allow: Option<serde_json::Value>,
) -> (CertificateDer<'static>, PrivateKeyDer<'static>) {
    let (cert, key) = make_cert_with_cn(id);
    let mut record = serde_json::json!({
        "deviceId": id, "deviceName": "Peer", "deviceType": kind, "protocolVersion": 8,
        "certificate": deskweave::trust::der_to_cert_pem(&cert), "pairedAt": 1,
    });
    if let Some(allow) = allow {
        record["allow"] = allow;
    }
    let folder = data_dir.join("trusted");
    std::fs::create_dir_all(&folder).expect("mkdir");
    std::fs::write(folder.join(format!("{id}.json")), record.to_string()).expect("write");
    (cert, key)
}

pub struct RawLinkPeer {
    pub id: String,
    pub cert_der: CertificateDer<'static>,
    pub key_der: PrivateKeyDer<'static>,
    pub send_tx: mpsc::UnboundedSender<Vec<u8>>,
    /// All that came after the identity.
    pub packets: Arc<Mutex<Vec<Packet>>>,
    pub name: String,
    /// What it lists the next time it connects.
    pub lists: Capabilities,
    /// The identity that the daemon sent.
    pub listed: Packet,
    pub daemon_cert: CertificateDer<'static>,
    /// The connection below the encryption.
    pub below: socket2::Socket,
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
        let mut peer = Self::connect(daemon, id, name, capabilities, make_cert_with_cn(id));
        peer.pair(daemon);
        if !daemon.allow.is_empty() {
            peer.choose(daemon, "allow", daemon.allow);
        }
        peer
    }

    /// Changes what this device may use, and connects it again.
    pub fn choose(&mut self, daemon: &DaemonGuard, verb: &str, words: &[&str]) {
        daemon.choose(verb, &self.id, words);
        self.connect_again(daemon);
    }

    pub fn offer_payload(
        &self,
        filename: &str,
        bytes: Vec<u8>,
        port: u16,
    ) -> thread::JoinHandle<()> {
        let (server, go_on) = self.offer_slow_payload(filename, bytes, port);
        go_on.send(()).expect("the server waits");
        server
    }

    /// Returns when the daemon is fetching it. The last byte goes out only when it is told to, and
    /// never if the sender is dropped.
    pub fn offer_slow_payload(
        &self,
        filename: &str,
        bytes: Vec<u8>,
        port: u16,
    ) -> (thread::JoinHandle<()>, std::sync::mpsc::Sender<()>) {
        use std::io::Write as _;

        let (go_on, wait) = std::sync::mpsc::channel();
        let (is_coming, comes) = std::sync::mpsc::channel();
        let listener =
            std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).expect("bind");
        let (cert, key) = (self.cert_der.clone(), self.key_der.clone_key());
        let size = bytes.len();
        let h = thread::spawn(move || {
            let call = listener.accept().expect("accept daemon").0;
            let mut tls = answer_as(call, cert, key);
            let (last, first) = bytes.split_last().expect("not empty");
            tls.write_all(first).expect("write payload");
            tls.flush().expect("flush payload");
            is_coming.send(()).expect("somebody waits");
            if wait.recv().is_ok() {
                tls.write_all(&[*last]).expect("write the last byte");
            }
            tls.conn.send_close_notify();
            let _ = tls.flush(); // the daemon hangs up as soon as it has the last byte
        });
        let mut pkt = Packet::clipboard_file(filename);
        pkt.with_payload_info(size as u64, port);
        self.send(&pkt);
        comes.recv().expect("the daemon fetches it");
        (h, go_on)
    }

    /// The same device on a new link. The daemon takes one call in 500 ms. It had the link, but may have ended it
    /// again since then: it does that when what the device may do changes.
    pub fn connect_again(&mut self, daemon: &DaemonGuard) {
        self.hang_up();
        *self = super::until_some("a new link", || {
            let cert = (self.cert_der.clone(), self.key_der.clone_key());
            Self::try_connect(daemon, &self.id, &self.name, self.lists.clone(), cert)
        });
    }

    /// Only the link. With the certificate of an earlier one it is the same device.
    pub fn connect(
        daemon: &DaemonGuard,
        id: &str,
        name: &str,
        capabilities: Capabilities,
        cert: (CertificateDer<'static>, PrivateKeyDer<'static>),
    ) -> Self {
        super::until_some("a link", || {
            let cert = (cert.0.clone(), cert.1.clone_key());
            Self::try_connect(daemon, id, name, capabilities.clone(), cert)
        })
    }

    /// None if the daemon does not take the call. Otherwise it has the link when this returns.
    pub fn try_connect(
        daemon: &DaemonGuard,
        id: &str,
        name: &str,
        capabilities: Capabilities,
        (cert, key): (CertificateDer<'static>, PrivateKeyDer<'static>),
    ) -> Option<Self> {
        let addr: SocketAddr = format!("127.0.0.1:{}", daemon.tcp_port)
            .parse()
            .expect("daemon addr");
        let id_owned = id.to_owned();
        let name_owned = name.to_owned();
        let lists = capabilities.clone();
        let cert_ret = cert.clone().into_owned();
        let key_ret = key.clone_key();

        let (send_tx, mut send_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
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
                let from = tcp.local_addr().expect("address");
                let below = socket2::SockRef::from(&tcp).try_clone().expect("line");
                let plain = Packet::connection_identity(&id_owned, &name_owned, None);
                tcp.write_all(&packet::encode(&plain))
                    .await
                    .expect("write plain");
                tcp.flush().await.expect("flush plain");

                let Ok(tls) = TlsAcceptor::from(server_cfg).accept(tcp).await else {
                    return;
                };
                let shown = tls.get_ref().1.peer_certificates();
                let shown = shown.expect("the daemon shows its certificate")[0].clone();
                let (r, mut w) = tokio::io::split(tls);
                let mut reader = BufReader::new(r);

                let (id, name) = (&id_owned, &name_owned);
                let kind = if name == "Pixel" { "phone" } else { "desktop" };
                let enc = Packet::encrypted_identity(id, name, kind, &capabilities);
                let _ = w.write_all(&packet::encode(&enc)).await;
                let _ = w.flush().await;

                let mut line = Vec::new();
                if !matches!(reader.read_until(b'\n', &mut line).await, Ok(n) if n > 0) {
                    return;
                }
                let listed = packet::decode(&line).expect("an identity");
                let _ = ready_tx.send((from, listed, shown.into_owned(), below));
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

        let (from, listed, daemon_cert, below) =
            ready_rx.recv_timeout(Duration::from_secs(5)).ok()?;

        let is_taken = daemon.takes_link(id, from, || send_tx.is_closed());
        is_taken.then(|| Self {
            id: id.to_owned(),
            cert_der: cert_ret,
            key_der: key_ret,
            send_tx,
            packets,
            name: name.to_owned(),
            lists,
            listed,
            daemon_cert,
            below,
            thread: Some(thread),
        })
    }

    /// Whether the daemon ended this link.
    pub fn is_closed(&self) -> bool {
        self.send_tx.is_closed()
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
        assert!(out.status.success(), "{out:?}");
        wait_until("daemon marks peer paired", || {
            daemon
                .find_device(&self.id)
                .and_then(|d| d.get("paired").and_then(serde_json::Value::as_bool))
                == Some(true)
        });
    }

    pub fn send(&self, pkt: &Packet) {
        self.send_together(std::slice::from_ref(pkt));
    }

    /// They arrive in one piece.
    pub fn send_together(&self, packets: &[Packet]) {
        let bytes: Vec<_> = packets.iter().map(packet::encode).collect();
        let sent = self.send_tx.send(bytes.concat());
        sent.expect("send packet to peer");
    }
}

impl Drop for RawLinkPeer {
    fn drop(&mut self) {
        self.hang_up();
    }
}

impl RawLinkPeer {
    pub fn hang_up(&mut self) {
        let (dummy, _) = mpsc::unbounded_channel();
        let old = std::mem::replace(&mut self.send_tx, dummy);
        drop(old);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
        let _ = self.below.shutdown(std::net::Shutdown::Both); // else it stays open until we are dropped
    }
}
