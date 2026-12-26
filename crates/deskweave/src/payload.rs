// SPDX-License-Identifier: GPL-3.0-only

use std::cell::{Cell, RefCell};
use std::error::Error;
use std::fmt;
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use log::{debug, warn};
use rustls::{ClientConfig, ServerConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::sync::mpsc::UnboundedSender;
use tokio_rustls::{TlsAcceptor, TlsConnector, client, server};

use crate::devices::{LinkMsg, Registry};
use crate::link::{self, CONNECT_TIMEOUT, HANDSHAKE_TIMEOUT};
use crate::netif;
use crate::packet::Packet;
use crate::tls;

pub const PAYLOAD_PORT_MIN: u16 = 1739;
pub const PAYLOAD_PORT_MAX: u16 = 1764;
pub const MAX_OPEN_OFFERS: usize = 4;
pub const DEFAULT_PAYLOAD_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PayloadLimits {
    pub port_min: u16,
    pub port_max: u16,
    pub timeout: Duration,
}

impl Default for PayloadLimits {
    fn default() -> Self {
        Self {
            port_min: PAYLOAD_PORT_MIN,
            port_max: PAYLOAD_PORT_MAX,
            timeout: DEFAULT_PAYLOAD_TIMEOUT,
        }
    }
}

impl PayloadLimits {
    pub fn from_env(test_mode: bool) -> Result<Self, String> {
        if !test_mode {
            return Ok(Self::default());
        }
        let port_min = match std::env::var("DESKWEAVE_PAYLOAD_PORT_MIN") {
            Ok(val) if !val.is_empty() => val
                .parse::<u16>()
                .map_err(|_| format!("invalid DESKWEAVE_PAYLOAD_PORT_MIN: {val}"))?,
            _ => PAYLOAD_PORT_MIN,
        };
        let port_max = match std::env::var("DESKWEAVE_PAYLOAD_PORT_MAX") {
            Ok(val) if !val.is_empty() => val
                .parse::<u16>()
                .map_err(|_| format!("invalid DESKWEAVE_PAYLOAD_PORT_MAX: {val}"))?,
            _ => PAYLOAD_PORT_MAX,
        };
        if port_min > port_max {
            return Err(format!(
                "DESKWEAVE_PAYLOAD_PORT_MIN ({port_min}) > DESKWEAVE_PAYLOAD_PORT_MAX ({port_max})"
            ));
        }
        let timeout_ms = match std::env::var("DESKWEAVE_PAYLOAD_TIMEOUT_MS") {
            Ok(val) if !val.is_empty() => val
                .parse::<u64>()
                .map_err(|_| format!("invalid DESKWEAVE_PAYLOAD_TIMEOUT_MS: {val}"))?,
            _ => DEFAULT_PAYLOAD_TIMEOUT.as_millis() as u64,
        };
        Ok(Self {
            port_min,
            port_max,
            timeout: Duration::from_millis(timeout_ms),
        })
    }
}

pub struct PayloadState {
    pub limits: PayloadLimits,
    /// One for each open offer.
    places: Semaphore,
}

impl PayloadState {
    pub fn new(limits: PayloadLimits) -> Self {
        Self {
            limits,
            places: Semaphore::new(MAX_OPEN_OFFERS),
        }
    }

    pub fn open_offers(&self) -> usize {
        MAX_OPEN_OFFERS - self.places.available_permits()
    }
}

pub struct OfferTarget {
    pub peer_ip: IpAddr,
    pub cert_der: Vec<u8>,
    pub tx: UnboundedSender<LinkMsg>,
}

#[derive(Debug)]
pub enum PayloadError {
    /// Something newer came before there was a place for it.
    Outdated,
    NoPortAvailable,
    LinkClosed,
    InvalidSize,
    TooLarge {
        size: u64,
        limit: u64,
    },
    InvalidPort(Option<u16>),
    /// Nobody took the connection, or it stayed silent.
    NoAnswer,
    Timeout,
    MissingCert,
    CertMismatch,
    Truncated {
        expected: u64,
        got: u64,
    },
    Io(std::io::Error),
}

impl From<std::io::Error> for PayloadError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl fmt::Display for PayloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Outdated => f.write_str("something newer came before its turn"),
            Self::NoPortAvailable => f.write_str("no free TCP port in payload range"),
            Self::LinkClosed => f.write_str("control link closed"),
            Self::InvalidSize => f.write_str("missing or non-positive payloadSize"),
            Self::TooLarge { size, limit } => {
                write!(f, "payloadSize {size} exceeds limit {limit}")
            }
            Self::InvalidPort(Some(p)) => write!(f, "payload port {p} outside allowed range"),
            Self::InvalidPort(None) => f.write_str("missing or invalid payloadTransferInfo.port"),
            Self::NoAnswer => f.write_str("the sender does not answer"),
            Self::Timeout => f.write_str("payload transfer timed out"),
            Self::MissingCert => f.write_str("peer did not present a certificate"),
            Self::CertMismatch => {
                f.write_str("payload certificate does not match link certificate")
            }
            Self::Truncated { expected, got } => {
                write!(f, "payload truncated ({got}/{expected} bytes)")
            }
            Self::Io(e) => write!(f, "payload I/O error: {e}"),
        }
    }
}

impl Error for PayloadError {}

pub fn port_in_range(packet: &Packet, limits: &PayloadLimits) -> Result<u16, PayloadError> {
    let port = packet.payload_port();
    let port = port.ok_or(PayloadError::InvalidPort(None))?;
    if port < limits.port_min || port > limits.port_max {
        return Err(PayloadError::InvalidPort(Some(port)));
    }
    Ok(port)
}

/// Validates `payloadSize` and `payloadTransferInfo.port` on an incoming packet.
pub fn parse_payload_fields(
    packet: &Packet,
    max_bytes: usize,
    limits: &PayloadLimits,
) -> Result<(usize, u16), PayloadError> {
    let raw_size = packet.payload_size.ok_or(PayloadError::InvalidSize)?;
    if raw_size <= 0 {
        return Err(PayloadError::InvalidSize);
    }
    let (size, limit) = (raw_size.unsigned_abs(), max_bytes as u64);
    if size > limit {
        return Err(PayloadError::TooLarge { size, limit });
    }
    let port = port_in_range(packet, limits)?;
    // Not above `max_bytes`, so it fits.
    Ok((size as usize, port))
}

/// The first free port from `first` on, then from the begin.
fn bind_payload_listener(
    limits: &PayloadLimits,
    first: u16,
    listen: impl Fn(u16) -> std::io::Result<std::net::TcpListener>,
) -> Result<(TcpListener, u16), PayloadError> {
    for port in (first..=limits.port_max).chain(limits.port_min..first) {
        match listen(port) {
            Ok(std_listener) => {
                std_listener.set_nonblocking(true)?;
                let listener = TcpListener::from_std(std_listener)?;
                return Ok((listener, port));
            }
            Err(e) if crate::limits::is_out_of_files(&e) => return Err(e.into()),
            Err(_) => continue,
        }
    }
    Err(PayloadError::NoPortAvailable)
}

/// Waits until the device has another link than `old`, and takes this packet on it.
async fn new_link(
    device: Option<(&RefCell<Registry>, &str)>,
    packet_type: &str,
    old: &UnboundedSender<LinkMsg>,
) -> (IpAddr, UnboundedSender<LinkMsg>) {
    let Some((registry, id)) = device else {
        return std::future::pending().await;
    };
    let mut changes = registry.borrow().changes.subscribe();
    loop {
        if let Some(link) = registry.borrow().link_for(id, packet_type)
            && !link.tx.same_channel(old)
        {
            return (link.addr.ip(), link.tx.clone());
        }
        let _ = changes.changed().await; // the registry lives as long as we do
    }
}

/// Announces `size` bytes with `packet` (`None`: nobody knows how many), and waits for the device to connect for them.
///
/// The sender listens on the first free port in `limits.port_min..=limits.port_max` (default
/// `1739..=1764`), beginning with `first_port`, sends the packet with `payloadSize` and `payloadTransferInfo.port` on the link,
/// and accepts one connection from `target.peer_ip` within `limits.timeout`. The stream is returned
/// only after the client certificate matched `target.cert_der` byte for byte.
///
/// With `device` its link may be replaced meanwhile. The packet may be lost with the old one, so it goes out
/// again over the new one, for the same port: the device may be connecting to it already. After that `first_port`
/// is the next one: an older version keeps both packets, and with the second it would fetch another file from this port.
pub(crate) async fn accept_peer(
    server_cfg: Arc<ServerConfig>,
    limits: &PayloadLimits,
    mut target: OfferTarget,
    mut packet: Packet,
    size: Option<u64>,
    first_port: &Cell<u16>,
    device: Option<(&RefCell<Registry>, &str)>,
) -> Result<server::TlsStream<TcpStream>, PayloadError> {
    let (listener, port) = match bind_payload_listener(limits, first_port.get(), netif::listen) {
        Ok(v) => v,
        Err(e) => {
            warn!(
                "payload: no free port in {}-{}, not sending packet: {e}",
                limits.port_min, limits.port_max
            );
            return Err(e);
        }
    };

    packet.with_payload_info(size, port);
    if target.tx.send(LinkMsg::Send(packet.clone())).is_err() {
        debug!("payload: link closed before sending offer on port {port}");
        return Err(PayloadError::LinkClosed);
    }

    let first_ip = target.peer_ip.to_canonical();
    // Why the last one could not be let in.
    let failed = Cell::new(None);
    let accept = async || {
        let accepted = listener.accept().await;
        failed.set(accepted.as_ref().err().and_then(|e| e.raw_os_error()));
        accepted
    };
    let stream = match tokio::time::timeout(limits.timeout, async {
        loop {
            let (stream, addr) = tokio::select! {
                biased; // whoever has connected needs no second packet
                accepted = crate::limits::next_caller(&accept) => accepted?,
                new = new_link(device, &packet.packet_type, &target.tx) => {
                    debug!("payload: a new link, offering port {port} again");
                    (target.peer_ip, target.tx) = new;
                    packet.body.insert("again".to_owned(), true.into());
                    first_port.set(port.saturating_add(1));
                    let _ = target.tx.send(LinkMsg::Send(packet.clone()));
                    continue;
                }
            };
            let remote_ip = addr.ip().to_canonical();
            if [first_ip, target.peer_ip.to_canonical()].contains(&remote_ip) {
                return Ok::<TcpStream, std::io::Error>(stream);
            }
            debug!("payload: closing connection from unexpected IP {remote_ip} on port {port}");
            drop(stream);
        }
    })
    .await
    {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            debug!("payload: accept failed on port {port}: {e}");
            return Err(PayloadError::Io(e));
        }
        Err(_elapsed) => {
            debug!("payload: offer timed out waiting for peer on port {port}");
            return Err(failed.get().map_or(PayloadError::Timeout, |e| {
                std::io::Error::from_raw_os_error(e).into()
            }));
        }
    };

    // One connection accepted; stop listening immediately.
    drop(listener);
    link::configure_tcp(&stream);

    let acceptor = TlsAcceptor::from(server_cfg);
    let tls_stream = match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            debug!("payload: TLS server handshake failed on port {port}: {e}");
            return Err(PayloadError::Io(e));
        }
        Err(_elapsed) => {
            debug!("payload: TLS server handshake timed out on port {port}");
            // Not `Timeout`: somebody came, so no firewall is in the way.
            return Err(PayloadError::Io(ErrorKind::TimedOut.into()));
        }
    };

    let Some(peer_cert) = link::extract_peer_cert_server(&tls_stream) else {
        debug!("payload: client presented no certificate on port {port}");
        return Err(PayloadError::MissingCert);
    };
    if peer_cert != target.cert_der {
        debug!("payload: client certificate does not match link certificate on port {port}");
        return Err(PayloadError::CertMismatch);
    }

    Ok(tls_stream)
}

/// Offers `bytes` as a KDE Connect payload: [`accept_peer`], then exactly these bytes and the end. At most
/// [`MAX_OPEN_OFFERS`] are open at a time. Another one waits for its turn, which comes within a minute or so as each
/// offer has its limits, or ends when `newer` does.
pub async fn offer(
    server_cfg: Arc<ServerConfig>,
    state: &Rc<PayloadState>,
    target: OfferTarget,
    packet: Packet,
    bytes: Rc<[u8]>,
    newer: impl Future<Output = ()>,
) -> Result<(), PayloadError> {
    let _place = tokio::select! {
        biased;
        () = newer => return Err(PayloadError::Outdated),
        place = state.places.acquire() => place.expect("nobody closes it"),
    };
    let (limits, size) = (&state.limits, bytes.len() as u64);
    let first_port = Cell::new(limits.port_min);
    let accept = accept_peer(
        server_cfg,
        limits,
        target,
        packet,
        Some(size),
        &first_port,
        None,
    );
    let mut tls_stream = accept.await?;

    match tokio::time::timeout(limits.timeout, async {
        tls_stream.write_all(&bytes).await?;
        tls_stream.flush().await?;
        tls_stream.shutdown().await?;
        Ok::<(), std::io::Error>(())
    })
    .await
    {
        Ok(Ok(())) => {
            debug!("payload: sent {size} bytes");
            Ok(())
        }
        Ok(Err(e)) => {
            debug!("payload: write failed: {e}");
            Err(PayloadError::Io(e))
        }
        Err(_elapsed) => {
            debug!("payload: write timed out");
            Err(PayloadError::Timeout)
        }
    }
}

/// Connects and closes at once: so the sender hears that its file is not wanted, and does not wait for a call.
#[cfg(feature = "files")]
pub(crate) async fn refuse(ip: IpAddr, port: u16) {
    let addr = SocketAddr::new(ip.to_canonical(), port);
    let _ = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await;
}

/// Opens the TLS client connection to a payload port of the peer.
///
/// The stream is returned only after the server certificate matched `link_cert` byte for byte.
pub(crate) async fn dial(
    client_cfg: Arc<ClientConfig>,
    link_peer_ip: IpAddr,
    port: u16,
    link_cert: &[u8],
    handshake_timeout: Duration,
) -> Result<client::TlsStream<TcpStream>, PayloadError> {
    let ip = link_peer_ip.to_canonical();
    let addr = SocketAddr::new(ip, port);

    let stream = match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            debug!("payload: TCP connect to port {port} failed: {e}");
            return Err(PayloadError::NoAnswer);
        }
        Err(_elapsed) => {
            debug!("payload: TCP connect to port {port} timed out");
            return Err(PayloadError::NoAnswer);
        }
    };

    link::configure_tcp(&stream);

    let connector = TlsConnector::from(client_cfg);
    let server_name = tls::peer_server_name(ip);
    let tls_stream =
        match tokio::time::timeout(handshake_timeout, connector.connect(server_name, stream)).await
        {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => {
                debug!("payload: TLS client handshake failed on port {port}: {e}");
                return Err(PayloadError::Io(e));
            }
            Err(_elapsed) => {
                debug!("payload: TLS client handshake timed out on port {port}");
                return Err(PayloadError::NoAnswer);
            }
        };

    let Some(peer_cert) = link::extract_peer_cert_client(&tls_stream) else {
        debug!("payload: server presented no certificate on port {port}");
        return Err(PayloadError::MissingCert);
    };
    if peer_cert != link_cert {
        debug!("payload: server certificate does not match link certificate on port {port}");
        return Err(PayloadError::CertMismatch);
    }

    Ok(tls_stream)
}

/// Fetches a KDE Connect payload over a pinned TLS client socket.
///
/// Refuses missing/zero/oversized `payloadSize` and out-of-range ports before connecting,
/// verifies the TLS server certificate byte-for-byte against `link_cert`, and reads at most
/// `payloadSize` bytes within `limits.timeout` as a single overall deadline.
pub async fn fetch(
    client_cfg: Arc<ClientConfig>,
    link_peer_ip: IpAddr,
    link_cert: &[u8],
    packet: &Packet,
    max_bytes: usize,
    limits: &PayloadLimits,
) -> Result<Vec<u8>, PayloadError> {
    let (expected_len, port) = parse_payload_fields(packet, max_bytes, limits)?;
    let mut tls_stream = dial(client_cfg, link_peer_ip, port, link_cert, HANDSHAKE_TIMEOUT).await?;

    let result = tokio::time::timeout(limits.timeout, async {
        let mut out = Vec::with_capacity(expected_len.min(64 * 1024));
        let mut chunk = [0u8; 16 * 1024];
        while out.len() < expected_len {
            let want = (expected_len - out.len()).min(chunk.len());
            let n = tls_stream.read(&mut chunk[..want]).await?;
            if n == 0 {
                return Err(PayloadError::Truncated {
                    expected: expected_len as u64,
                    got: out.len() as u64,
                });
            }
            out.extend_from_slice(&chunk[..n]);
        }
        Ok(out)
    })
    .await;

    drop(tls_stream);

    match result {
        Ok(Ok(bytes)) => {
            debug!("payload: received {} bytes from port {port}", bytes.len());
            Ok(bytes)
        }
        Ok(Err(e)) => Err(e),
        Err(_elapsed) => {
            debug!("payload: read timed out on port {port}");
            Err(PayloadError::Timeout)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkt_with(size: Option<i64>, port: Option<serde_json::Value>) -> Packet {
        let mut p = Packet::clipboard_file("test.png");
        p.payload_size = size;
        if let Some(port_val) = port {
            let mut info = serde_json::Map::new();
            info.insert("port".to_owned(), port_val);
            p.payload_transfer_info = Some(info);
        }
        p
    }

    /// Without files no other port is better, and "no free port" would be wrong.
    #[test]
    fn a_port_that_cannot_be_opened_says_why() {
        let limits = PayloadLimits::default();
        let failed = |e: fn() -> std::io::Error| {
            let bound = bind_payload_listener(&limits, limits.port_min, |_| Err(e()));
            bound.expect_err("no listener")
        };
        let taken = failed(|| ErrorKind::AddrInUse.into());
        assert!(matches!(taken, PayloadError::NoPortAvailable), "{taken}");
        let out = failed(|| std::io::Error::from_raw_os_error(crate::limits::OUT[0]));
        let is_true = matches!(&out, PayloadError::Io(e) if crate::limits::is_out_of_files(e));
        assert!(is_true, "{out}");
    }

    /// The device comes back from another address, or had connected from the first one already.
    #[cfg(feature = "files")]
    #[tokio::test(flavor = "current_thread")]
    async fn a_new_link_gets_the_same_offer_and_lets_its_address_in() {
        use crate::devices::LinkMeta;
        use crate::features::Features;
        use crate::packet::TYPE_SHARE;
        use crate::trust::{TrustStore, tests::device};

        let tmp = tempfile::tempdir().expect("tempdir");
        let ours = crate::identity::load_or_create(&tmp.path().join("a"), &tmp.path().join("b"));
        let ours = ours.expect("identity");
        // Both ends have the same certificate here.
        let (id, cert) = (ours.device_id.clone(), ours.cert_der.clone());
        let server = tls::build_server_config(cert.clone(), ours.key_der.clone_key());
        let client = tls::build_client_config(cert.clone(), ours.key_der.clone_key());
        let (server, client) = (server.expect("server"), client.expect("client"));
        let mut record = device(&id, &["files-send"]);
        record.cert_der = cert.to_vec();
        let mut trust = TrustStore::load(tmp.path()).expect("load");
        trust.keep(record).wait().expect("save");
        let registry = RefCell::new(Registry::new(trust, &ours, Rc::default()));
        let connect = |ip: IpAddr| {
            let (tx, sent) = tokio::sync::mpsc::unbounded_channel();
            let meta = LinkMeta {
                id: id.clone(),
                name: "Peer".to_owned(),
                device_type: "desktop".to_owned(),
                protocol_version: 8,
                cert_der: cert.to_vec(),
                addr: SocketAddr::new(ip, 1716),
                ours: SocketAddr::new(ip, 1716),
                incoming_capabilities: [TYPE_SHARE.to_owned()].into(),
                outgoing_capabilities: [].into(),
                listed: Features::default().capabilities(None),
                lane_keys: None,
            };
            let accepted = registry.borrow_mut().add_link(meta, tx.clone());
            accepted.expect("a link");
            (tx, sent)
        };

        let here = IpAddr::from([127, 0, 0, 1]);
        let elsewhere = IpAddr::from([127, 0, 0, 9]);
        let limits = PayloadLimits {
            port_min: 1024,
            port_max: u16::MAX,
            timeout: Duration::from_secs(5),
        };
        for (first, second, gets_it) in [
            (elsewhere, here, true),
            (here, elsewhere, true),
            (elsewhere, elsewhere, false),
        ] {
            let (tx, mut old) = connect(first);
            let target = OfferTarget {
                peer_ip: first,
                cert_der: cert.to_vec(),
                tx,
            };
            let mut packet = pkt_with(None, None);
            packet.packet_type = TYPE_SHARE.to_owned();
            let link = Some((&registry, &*id));
            let server = Arc::clone(&server);
            let first_port = Cell::new(limits.port_min);
            let accept = accept_peer(server, &limits, target, packet, Some(1), &first_port, link);
            let fetch = async {
                let Some(LinkMsg::Send(before)) = old.recv().await else {
                    panic!("no first packet");
                };
                let mut new = connect(second).1;
                let limit = Duration::from_secs(8);
                let again = tokio::time::timeout(limit, new.recv()).await;
                let Ok(Some(LinkMsg::Send(mut again))) = again else {
                    panic!("no second packet");
                };
                assert_eq!(again.body.remove("again"), Some(true.into()));
                assert_eq!(before, again);
                let port = again.payload_port().expect("a port");
                assert_eq!(first_port.get(), port + 1, "for the next file");
                dial(Arc::clone(&client), here, port, &cert, limit).await
            };
            let (accepted, fetched) = tokio::join!(accept, fetch);
            assert_eq!((accepted.is_ok(), fetched.is_ok()), (gets_it, gets_it));
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn behind_the_last_port_comes_the_first() {
        let limits = PayloadLimits::default();
        let behind =
            bind_payload_listener(&limits, PAYLOAD_PORT_MAX + 1, netif::listen).expect("a port");
        assert!(behind.1 <= PAYLOAD_PORT_MAX);
        let later =
            bind_payload_listener(&limits, PAYLOAD_PORT_MIN + 9, netif::listen).expect("a port");
        assert!(later.1 >= PAYLOAD_PORT_MIN + 9);
    }

    #[test]
    fn parse_payload_fields_valid_and_bounds() {
        let limits = PayloadLimits::default();
        assert_eq!(
            parse_payload_fields(
                &pkt_with(Some(1), Some(serde_json::json!(1739))),
                100,
                &limits
            )
            .expect("min port"),
            (1, 1739)
        );
        assert_eq!(
            parse_payload_fields(
                &pkt_with(Some(100), Some(serde_json::json!(1764))),
                100,
                &limits
            )
            .expect("max port and exact size"),
            (100, 1764)
        );
    }

    #[test]
    fn parse_payload_fields_rejects_bad_size_and_port() {
        let limits = PayloadLimits::default();

        assert!(matches!(
            parse_payload_fields(&pkt_with(None, Some(serde_json::json!(1739))), 100, &limits),
            Err(PayloadError::InvalidSize)
        ));
        assert!(matches!(
            parse_payload_fields(
                &pkt_with(Some(0), Some(serde_json::json!(1739))),
                100,
                &limits
            ),
            Err(PayloadError::InvalidSize)
        ));
        assert!(matches!(
            parse_payload_fields(
                &pkt_with(Some(-1), Some(serde_json::json!(1739))),
                100,
                &limits
            ),
            Err(PayloadError::InvalidSize)
        ));
        assert!(matches!(
            parse_payload_fields(
                &pkt_with(Some(101), Some(serde_json::json!(1739))),
                100,
                &limits
            ),
            Err(PayloadError::TooLarge {
                size: 101,
                limit: 100
            })
        ));
        assert!(matches!(
            parse_payload_fields(&pkt_with(Some(10), None), 100, &limits),
            Err(PayloadError::InvalidPort(None))
        ));
        assert!(matches!(
            parse_payload_fields(
                &pkt_with(Some(10), Some(serde_json::json!("1739"))),
                100,
                &limits
            ),
            Err(PayloadError::InvalidPort(None))
        ));
        assert!(matches!(
            parse_payload_fields(
                &pkt_with(Some(10), Some(serde_json::json!(1738))),
                100,
                &limits
            ),
            Err(PayloadError::InvalidPort(Some(1738)))
        ));
        assert!(matches!(
            parse_payload_fields(
                &pkt_with(Some(10), Some(serde_json::json!(1765))),
                100,
                &limits
            ),
            Err(PayloadError::InvalidPort(Some(1765)))
        ));
    }

    #[test]
    fn from_env_ignores_overrides_outside_test_mode() {
        let normal = PayloadLimits::from_env(false).expect("normal limits");
        assert_eq!(normal.port_min, PAYLOAD_PORT_MIN);
        assert_eq!(normal.port_max, PAYLOAD_PORT_MAX);
        assert_eq!(normal.timeout, DEFAULT_PAYLOAD_TIMEOUT);
    }
}
