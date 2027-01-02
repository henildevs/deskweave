// SPDX-License-Identifier: GPL-3.0-only
// Derived from KDE Connect (GPL-2.0-only OR GPL-3.0-only OR LicenseRef-KDE-Accepted-GPL) @ bf3a4a0f: core/backends/lan/lanlinkprovider.cpp
// SPDX-FileCopyrightText: 2013 Albert Vaca <albertvaka@gmail.com>

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::net::{IpAddr, SocketAddr};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::os::fd::{AsRawFd, RawFd};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use log::{debug, warn};
use rustls::pki_types::CertificateDer;
use rustls::{ClientConfig, ServerConfig};
use socket2::{SockRef, TcpKeepalive};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::{Semaphore, mpsc};
use tokio_rustls::{TlsAcceptor, TlsConnector, TlsStream};

use crate::calls::Call;
use crate::devices::{LinkMeta, LinkMsg, Registry};
use crate::features;
use crate::identity::Identity;
#[cfg(feature = "kvm")]
use crate::kvm::lane::{self, RawLaneKeys, TlsRole};
use crate::limits::{MAX_CALLS_PER_SENDER, Place, RATE_LIMIT_WINDOW};
use crate::netif;
use crate::number;
use crate::packet::{self, Packet};
use crate::tls;

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
pub const IDENTITY_TIMEOUT: Duration = Duration::from_secs(1);
/// Longer than any device refuses another call: 500 ms here, 1 s on Android
/// (`MILLIS_DELAY_BETWEEN_CONNECTIONS_TO_SAME_DEVICE`).
pub const CALL_AGAIN_AFTER: Duration = Duration::from_millis(1100);

/// See [`ask_after`].
pub const QUIET: Duration = Duration::from_secs(30);

/// Time for the other system to answer after [`LinkMsg::Check`]. Meanwhile this one sends again what
/// got no answer, after about 0.2, 0.6 and 1.4 s.
const ANSWER_WAIT: Duration = Duration::from_secs(3);

/// A link is lost when for so long there was no room for more, although something waits. A device that takes only a
/// little can lose it, too: Linux tells of room when about a third of its buffer is free. As long as Linux waits by
/// itself for an answer (`TCP_USER_TIMEOUT`), so that a phone that sleeps for a while keeps its link. The pointer does
/// not wait for this: it comes home after 2 s of silence.
const WRITE_WAIT: Duration = Duration::from_mins(1);
/// So much may wait for one device, in bytes: four of the largest packets, or 16 of the longest texts that are copied.
/// What a device misses by this, it gets with its next link, as after every lost one.
const MAX_WAITING: usize = 4 * packet::MAX_PACKET_LEN;
/// So much may wait for a device that is not paired: only short answers go there. A device that is not paired and does not
/// read its answers is disconnected.
const MAX_WAITING_UNPAIRED: usize = 16 * 1024;
/// And so many of them may still lie in the channel while it sends: there they are not counted in bytes.
const MAX_QUEUED_UNPAIRED: usize = 256;
/// So much of what one device sends for the mouse and the keyboard may wait here until it is done, in bytes as they came.
/// In memory it is up to 100 times as much: numbers and names take far more room there than as text. Then this link is
/// not read, and TCP lets the other side wait, so nothing gets lost. The fastest mouse sends so much in 60 ms.
const MAX_UNDONE: usize = 64 * 1024;
/// So many bytes for the clipboard, files and such may come from one device before their tasks get a turn. Else several
/// devices together are faster than one task. After each packet it would be simpler, but what comes behind many of them,
/// a click for example, would wait a turn for each.
const AT_ONCE: usize = 4096;
/// A short one counts as so much: a task is done with 128 of them in a turn, whatever their size. That is enough for 16
/// devices that all send without a pause. With more, short ones pile up again, but slowly.
const LEAST: usize = AT_ONCE / 8;
/// The time for what was said before the end of a link: a key that is let go, or that we are not paired any more. Shorter
/// than [`CALL_AGAIN_AFTER`], so that the old link is gone when the next one comes.
const LAST_WORDS: Duration = Duration::from_secs(1);

pub enum ReadLine {
    Eof,
    Line(Vec<u8>),
    TooLarge,
}

/// Reads one `\n`-terminated line of at most `max_len` bytes.
///
/// Cancel-safe: the bytes of a partial line live in the caller's `buf`, so if this future is
/// dropped (for example by `tokio::select!`), nothing is lost and the next call continues the
/// same line. `buf` is empty again after every `Line` or `TooLarge` result. After `TooLarge` the rest of the line, with
/// its end, is still to come.
pub async fn read_line_limited<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_len: usize,
) -> std::io::Result<ReadLine> {
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(ReadLine::Eof);
            }
            return Ok(ReadLine::Line(std::mem::take(buf)));
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            if buf.len() + pos > max_len {
                buf.clear();
                return Ok(ReadLine::TooLarge);
            }
            buf.extend_from_slice(&available[..pos]);
            reader.consume(pos + 1);
            return Ok(ReadLine::Line(std::mem::take(buf)));
        }
        let len = available.len();
        if buf.len() + len > max_len {
            buf.clear();
            return Ok(ReadLine::TooLarge);
        }
        buf.extend_from_slice(available);
        reader.consume(len);
    }
}

pub struct LinkContext {
    pub identity: Rc<Identity>,
    pub server_cfg: Arc<ServerConfig>,
    pub client_cfg: Arc<ClientConfig>,
    pub registry: Rc<RefCell<Registry>>,
    pub pair_timeout: Duration,
    pub test_mode: bool,
}

impl LinkContext {
    /// Never in a release: so nothing of it is in there.
    #[inline(always)]
    pub fn is_test(&self) -> bool {
        deskweave_core::test_env::HERE && self.test_mode
    }
}

/// The system asks the other side whether it is still there once nothing came for so long. To set it counts the silence
/// before, too: a short time asks at once. A link that the other side has given up ends with the answer. Without one it
/// ends as late as always.
pub fn ask_after(socket: &socket2::Socket, quiet: Duration) {
    let keepalive = TcpKeepalive::new()
        .with_time(quiet)
        .with_interval(Duration::from_secs(10))
        .with_retries(3);
    if let Err(e) = socket.set_tcp_keepalive(&keepalive) {
        debug!("failed to set TCP keepalive: {e}");
    }
}

pub fn configure_tcp(stream: &TcpStream) {
    if let Err(e) = stream.set_nodelay(true) {
        debug!("failed to set TCP_NODELAY: {e}");
    }
    let sock_ref = SockRef::from(stream);
    ask_after(&sock_ref, QUIET);
    #[cfg(target_os = "linux")]
    if let Err(e) = sock_ref.set_tcp_user_timeout(Some(WRITE_WAIT)) {
        debug!("failed to set TCP_USER_TIMEOUT: {e}");
    }
}

/// `tcp_connection_info` in macOS' `netinet/tcp.h`. The one of `libc` is longer: there each of the 16
/// marks for a fast start has a number of its own, and here they are bits of one.
#[cfg(target_os = "macos")]
#[repr(C)]
struct Info {
    _state: [u8; 4],
    _options: u32,
    tcpi_flags: u32,
    tcpi_rto: u32,
    _sizes: [u32; 9],
    _marks: u32,
    _sent: [u64; 3],
    tcpi_rxpackets: u64,
    _rest: [u64; 3],
}
#[cfg(target_os = "macos")]
const _: () = assert!(size_of::<Info>() == 112 && std::mem::offset_of!(Info, tcpi_rxpackets) == 80);

/// What this system knows about a connection: whether something waits for an answer that the other
/// side has room for, and how many packets came so far. The other *system* answers: also while a
/// program there is busy or hangs. `None`: it cannot be known.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn wire(socket: RawFd) -> Option<(bool, u64)> {
    #[cfg(target_os = "macos")]
    use libc::TCP_CONNECTION_INFO as INFO;
    #[cfg(target_os = "linux")]
    use libc::{TCP_INFO as INFO, tcp_info as Info};
    /// `TCPCI_FLAG_LOSSRECOVERY` in macOS' `netinet/tcp.h`.
    #[cfg(target_os = "macos")]
    const LOSS_RECOVERY: u32 = 1;
    #[cfg(target_os = "macos")]
    const NEEDED: usize = std::mem::offset_of!(Info, _rest);
    #[cfg(target_os = "linux")]
    const NEEDED: usize = std::mem::offset_of!(Info, tcpi_notsent_bytes);

    let mut info = std::mem::MaybeUninit::<Info>::zeroed();
    let mut len = libc::socklen_t::try_from(size_of::<Info>()).ok()?;
    let to = info.as_mut_ptr().cast();
    // SAFETY: `to` has room for `len` bytes, and the system writes no more.
    let result = unsafe { libc::getsockopt(socket, libc::IPPROTO_TCP, INFO, to, &raw mut len) };
    // An older system knows less, and says how much.
    if result != 0 || usize::try_from(len).ok()? < NEEDED {
        return None;
    }
    // SAFETY: it has only numbers, and all of it was zero before.
    let info = unsafe { info.assume_init() };
    // macOS counts only packets with data, so it also has to be sending again without an answer. The
    // timer for that (`rto`) does not run for what waits for room there.
    #[cfg(target_os = "macos")]
    let waits = info.tcpi_rto > 0 && info.tcpi_flags & LOSS_RECOVERY != 0;
    #[cfg(target_os = "macos")]
    let came = info.tcpi_rxpackets;
    #[cfg(target_os = "linux")]
    let waits = info.tcpi_unacked > 0;
    #[cfg(target_os = "linux")]
    let came = info.tcpi_segs_in.into();
    Some((waits, came))
}

/// Whether to call a device that announced itself. Returns what the call has to keep until it ends.
pub fn may_call(ctx: &LinkContext, sender: IpAddr, id: &str, version: u16) -> Option<Rc<()>> {
    let (mut reg, now) = (ctx.registry.borrow_mut(), Instant::now());
    let claim = (id.to_owned(), sender);
    if reg.device_id_limiter.recent(&claim, now) || reg.has_link(id) {
        return None;
    }
    if reg.is_trusted_downgrade(id, version) {
        debug!("ignoring discovery downgrade from {id}");
        return None;
    }
    // First the limit per sender, so that nobody fills the limiter's list with made-up devices.
    let call = reg.announced_calls.start(sender, now)?;
    (!reg.device_id_limiter.limited(claim, now)).then_some(call)
}

/// Calls a device that announced itself. If this returns `false`, use [`call_again`].
///
/// The port in an announcement can be wrong or old. So a paired device is also called where it took the last call, if that is
/// another port.
pub async fn call_announced(
    ctx: &Rc<LinkContext>,
    sender: IpAddr,
    addr: SocketAddr,
    id: &str,
    version: u16,
) -> bool {
    let known = known_port(ctx, sender, id);
    let Some(port) = known.filter(|port| *port != addr.port()) else {
        return call(ctx, sender, addr, id, version, true).await;
    };
    let there = SocketAddr::new(sender, port);
    let both = async {
        tokio::join!(
            call(ctx, sender, addr, id, version, true),
            call(ctx, sender, there, id, version, true)
        )
    };
    // A port can keep a call waiting. With this limit there is always a place left for the next one.
    let limit = RATE_LIMIT_WINDOW * u32::try_from(MAX_CALLS_PER_SENDER - 1).unwrap_or(1);
    let answered = tokio::time::timeout(limit, both).await;
    // One of them may have become the link while the other still waits.
    answered.is_ok_and(|(new, old)| new || old) || ctx.registry.borrow().has_link(id)
}

/// Where a paired device that was at this address the last time takes calls.
fn known_port(ctx: &LinkContext, sender: IpAddr, id: &str) -> Option<u16> {
    let reg = ctx.registry.borrow();
    let last = reg.trust.get(id)?.last_address?;
    // In a test a real Weave may run at the usual one.
    let usual = (!ctx.is_test()).then_some(packet::TCP_PORT_MIN);
    let port = reg.devices.get(id).and_then(|device| device.port);
    port.or(usual).filter(|_| sender == last)
}

/// Calls it at this address.
///
/// `sender` has sent the announcement. An mDNS answer can name another address: a router has passed
/// it on, or somebody wants to use up the limits of the device there. So they count for the sender.
pub async fn call(
    ctx: &Rc<LinkContext>,
    sender: IpAddr,
    addr: SocketAddr,
    id: &str,
    version: u16,
    names_it: bool,
) -> bool {
    let its_call = (id.to_owned(), addr.ip().to_canonical());
    let claim = (id.to_owned(), sender);
    let is_elsewhere = {
        let (reg, now) = (ctx.registry.borrow(), Instant::now());
        reg.calls.ours(&claim, now).1 || reg.incoming_id_limiter.elsewhere(&its_call, now)
    };
    if is_elsewhere && other_call_wins(ctx, id).await {
        return true;
    }
    let now = Instant::now();
    if (ctx.registry.borrow().incoming_id_limiter).recent(&its_call, now) {
        return true; // it has called us since we heard of it
    }
    let ours = (ctx.registry.borrow_mut().calls).start(claim, true, names_it, now);
    let target = Some((id.to_owned(), version));
    let answered = connect_outgoing(Rc::clone(ctx), addr, target, Some(Rc::clone(&ours))).await;
    if !answered {
        // The device may be calling us, and there is no call of ours any more that it could cross.
        ctx.registry.borrow_mut().calls.failed(&ours);
    }
    answered
}

/// Whether the call of ours that `id` has just taken becomes the link: see [`Calls::take`](crate::calls::Calls::take).
async fn becomes_link(ctx: &LinkContext, id: &str, call: &Rc<Call>) -> bool {
    let start = Instant::now();
    // The other side waits no longer for our name.
    while start.elapsed() < IDENTITY_TIMEOUT {
        {
            let reg = ctx.registry.borrow();
            if reg.has_link(id) {
                return false;
            }
            if let Some(goes_on) = reg.calls.take(&ctx.identity.device_id, call) {
                return goes_on;
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

/// For a call while there is one from or to another address with the same ID. That is the same
/// device in a second network, or somebody who only says so and must not keep the device out. Gives
/// the other call one window of time, and returns whether it has brought a link.
async fn other_call_wins(ctx: &LinkContext, id: &str) -> bool {
    tokio::time::sleep(RATE_LIMIT_WINDOW).await;
    let reg = ctx.registry.borrow();
    reg.devices.get(id).is_some_and(|device| {
        // An older link may be dead without our knowing it.
        let is_new = |at: Instant| at.elapsed() < 2 * RATE_LIMIT_WINDOW;
        device.link.is_some() && device.last_connected.is_some_and(is_new)
    })
}

/// A firewall can end our call, while the device's own call was refused because of ours. So after a
/// failed call there is one more, unless the device has called by then. `slot` is what [`may_call`] has returned.
pub async fn call_again(
    ctx: &Rc<LinkContext>,
    sender: IpAddr,
    addr: SocketAddr,
    id: &str,
    version: u16,
    slot: Rc<()>,
) {
    // While this waits, a paired device needs its places for what it announces next.
    let slot = known_port(ctx, sender, id).is_none().then_some(slot);
    let start = Instant::now();
    // Of two calls at the same time the one from the lower ID wins, but it may be the one that
    // cannot work. So the lower ID lets the other one go first.
    let turn = if *ctx.identity.device_id < *id { 2 } else { 1 };
    tokio::time::sleep(CALL_AGAIN_AFTER * turn).await;
    let slot = {
        let (mut reg, now) = (ctx.registry.borrow_mut(), Instant::now());
        let claim = (id.to_owned(), sender);
        // Since `start` it has announced itself, and we have called it for that, or it has called us. This call does not
        // count for the limit itself: an announcement that comes during it must not be ignored.
        if reg
            .device_id_limiter
            .recent(&claim, start + RATE_LIMIT_WINDOW)
            || reg.has_link(id)
        {
            return;
        }
        slot.or_else(|| reg.announced_calls.start(sender, now))
    };
    if slot.is_some() {
        // Without the limit of the first one: a device can need longer to answer.
        call(ctx, sender, addr, id, version, true).await;
    }
}

/// Connects out to `addr` (we become the TLS server).
/// Only the device in `target` gets a link. The other side reads its ID before that, but only if `call` names it.
/// Returns `false` if that failed before the device has shown who it is. A link goes on by itself.
pub async fn connect_outgoing(
    ctx: Rc<LinkContext>,
    addr: SocketAddr,
    target: Option<(String, u16)>,
    call: Option<Rc<Call>>,
) -> bool {
    let stream = match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            debug!("outgoing TCP connect to {addr} failed: {e}");
            return false;
        }
        Err(_elapsed) => {
            debug!("outgoing TCP connect to {addr} timed out");
            return false;
        }
    };

    if let Some((id, _)) = &target
        && ctx.registry.borrow().has_link(id)
    {
        debug!("the device at {addr} has called us meanwhile");
        return true;
    }
    configure_tcp(&stream);
    let mut stream = stream;

    let names_it = call.as_ref().is_some_and(|call| call.names_it);
    let named = target.as_ref().filter(|_| names_it);
    let target_ref = named.map(|(id, ver)| (id.as_str(), *ver));
    let conn_pkt = Packet::connection_identity(
        &ctx.identity.device_id,
        &ctx.identity.device_name,
        target_ref,
    );
    let encoded = packet::encode(&conn_pkt);
    if let Err(e) = stream.write_all(&encoded).await {
        debug!("failed to send connection identity to {addr}: {e}");
        return false;
    }
    if let Err(e) = stream.flush().await {
        debug!("failed to flush connection identity to {addr}: {e}");
        return false;
    }

    let acceptor = TlsAcceptor::from(Arc::clone(&ctx.server_cfg));
    let done = match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await {
        Ok(Ok(s)) => Ok(s),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_elapsed) => Err("timed out".to_owned()),
    };
    let tls_stream = match done {
        Ok(s) => s,
        Err(e) => {
            let crossed = target.as_ref().is_some_and(|(id, _)| {
                let (reg, now) = (ctx.registry.borrow(), Instant::now());
                let claim = (id.clone(), addr.ip().to_canonical());
                reg.has_link(id) || reg.incoming_id_limiter.recent(&claim, now)
            });
            if crossed {
                debug!("our call to {addr} was refused; the device has called us");
            } else {
                warn!("tls handshake failed with {addr}: {e}");
            }
            return crossed;
        }
    };

    let peer_cert_der = match extract_peer_cert_server(&tls_stream) {
        Some(c) => c,
        None => {
            warn!("tls handshake failed with {addr}: missing peer certificate");
            return true;
        }
    };
    // Before it counts as taken: the right device may be at another port, and take our call there.
    if let Some((id, _)) = &target
        && (ctx.registry.borrow().trust.get(id)).is_some_and(|td| td.cert_der != peer_cert_der)
    {
        warn!("certificate changed for {id}, refusing connection");
        return false;
    }
    if let (Some((id, _)), Some(call)) = (&target, &call)
        && !becomes_link(&ctx, id, call).await
    {
        debug!("we end our call to {addr}: another one becomes the link");
        return true;
    }

    let stream = TlsStream::Server(tls_stream);
    crate::task::spawn(run_after_tls(
        ctx,
        stream,
        addr,
        peer_cert_der,
        target,
        None,
        call,
    ));
    true
}

/// Who the other side is, as its first line says it. `what` is for the log.
async fn first_packet<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    what: &str,
    addr: SocketAddr,
) -> Option<Packet> {
    let mut buf = Vec::new();
    let line = read_line_limited(reader, &mut buf, packet::MAX_IDENTITY_LEN);
    let wrong = match tokio::time::timeout(IDENTITY_TIMEOUT, line).await {
        Ok(Ok(ReadLine::Line(line))) => match packet::decode(&line) {
            Ok(packet) if packet.is_valid_identity() => return Some(packet),
            Ok(_) => "is invalid".to_owned(),
            Err(e) => format!("cannot be read: {e}"),
        },
        Ok(Ok(ReadLine::TooLarge)) => "is too large".to_owned(),
        Ok(Ok(ReadLine::Eof)) => "did not come, the connection was closed".to_owned(),
        Ok(Err(e)) => format!("did not come: {e}"),
        Err(_elapsed) => "timed out".to_owned(),
    };
    debug!("{what} from {addr} {wrong}");
    None
}

/// Handles an accepted TCP connection (we become the TLS client).
pub async fn handle_incoming(
    ctx: Rc<LinkContext>,
    stream: TcpStream,
    addr: SocketAddr,
    place: Place,
) {
    let ip = addr.ip().to_canonical();
    configure_tcp(&stream);
    let mut reader = BufReader::new(stream);

    let Some(pkt) = first_packet(&mut reader, "incoming plain-text identity", addr).await else {
        return;
    };

    if let Some(target_id) = pkt.body_str("targetDeviceId")
        && target_id != ctx.identity.device_id
    {
        debug!("incoming connection from {addr} targeted wrong deviceId");
        return;
    }
    // KDE Connect on Android sends it as text.
    if let Some(version) = pkt.body.get("targetProtocolVersion")
        && version.as_u64().or_else(|| version.as_str()?.parse().ok())
            != Some(packet::PROTOCOL_VERSION.into())
    {
        debug!("incoming connection from {addr} targeted unsupported protocolVersion");
        return;
    }

    let proto = pkt.protocol_version();
    if proto < packet::PROTOCOL_VERSION {
        debug!("incoming connection from {addr} uses old protocolVersion {proto}");
        return;
    }

    let Some(device_id) = pkt.body_str("deviceId").map(str::to_owned) else {
        debug!("incoming plain-text identity from {addr} missing deviceId");
        return;
    };

    // Also with a new address.
    if place.borrow().is_none() && ctx.registry.borrow().trust.get(&device_id).is_some() {
        place.replace(Some(device_id.clone()));
    }

    let (is_elsewhere, call) = {
        let (mut reg, now) = (ctx.registry.borrow_mut(), Instant::now());
        let claim = (device_id.clone(), ip);
        let _ = reg.device_id_limiter.limited(claim.clone(), now);
        let targeted = pkt.body.contains_key("targetDeviceId");
        let (is_refused, is_elsewhere) =
            (reg.calls).meets(&ctx.identity.device_id, &claim, targeted, now);
        let is_elsewhere = is_elsewhere || reg.incoming_id_limiter.elsewhere(&claim, now);
        if is_refused || reg.incoming_id_limiter.limited(claim.clone(), now) {
            debug!("rate-limiting incoming connection from device {device_id}");
            return;
        }
        let call = reg.calls.start(claim, false, targeted, now);
        (is_elsewhere, call)
    };

    let stream = reader.into_inner();
    let connector = TlsConnector::from(Arc::clone(&ctx.client_cfg));
    let server_name = tls::peer_server_name(ip);
    let tls_stream =
        match tokio::time::timeout(HANDSHAKE_TIMEOUT, connector.connect(server_name, stream)).await
        {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => {
                warn!("tls handshake failed with {addr}: {e}");
                return;
            }
            Err(_elapsed) => {
                warn!("tls handshake failed with {addr}: timed out");
                return;
            }
        };

    let peer_cert_der = match extract_peer_cert_client(&tls_stream) {
        Some(c) => c,
        None => {
            warn!("tls handshake failed with {addr}: missing peer certificate");
            return;
        }
    };

    // A paired device has proved who it is now, so its call counts no more. The wait comes after that.
    let is_paired = ctx.registry.borrow().paired_with(&peer_cert_der).is_some();
    let place = (!is_paired).then_some(place);
    if is_elsewhere && other_call_wins(&ctx, &device_id).await {
        debug!("{device_id} has a link from another address");
        return;
    }
    run_after_tls(
        ctx,
        TlsStream::Client(tls_stream),
        addr,
        peer_cert_der,
        Some((device_id, proto)),
        place,
        Some(call),
    )
    .await;
}

pub(crate) fn extract_peer_cert_server(
    stream: &tokio_rustls::server::TlsStream<TcpStream>,
) -> Option<Vec<u8>> {
    let (_, conn) = stream.get_ref();
    conn.peer_certificates()
        .and_then(|certs: &[CertificateDer<'_>]| certs.first())
        .map(|c| c.as_ref().to_vec())
}

pub(crate) fn extract_peer_cert_client(
    stream: &tokio_rustls::client::TlsStream<TcpStream>,
) -> Option<Vec<u8>> {
    let (_, conn) = stream.get_ref();
    conn.peer_certificates()
        .and_then(|certs: &[CertificateDer<'_>]| certs.first())
        .map(|c| c.as_ref().to_vec())
}

/// Keys for the input lane, or `None` if this link has to do without one. TLS 1.2 is refused: there
/// the exporter does not reliably bind to the session. Two Deskweaves always agree on TLS 1.3.
#[cfg(feature = "kvm")]
fn export_lane_keys(tls_stream: &TlsStream<TcpStream>, addr: SocketAddr) -> Option<RawLaneKeys> {
    let (role, conn): (_, &rustls::CommonState) = match tls_stream {
        TlsStream::Server(s) => (TlsRole::Server, s.get_ref().1),
        TlsStream::Client(s) => (TlsRole::Client, s.get_ref().1),
    };
    if conn.protocol_version() != Some(rustls::ProtocolVersion::TLSv1_3) {
        return None;
    }
    let out = [0u8; lane::EXPORTER_LEN];
    let exported = match tls_stream {
        TlsStream::Server(s) => {
            (s.get_ref().1).export_keying_material(out, lane::EXPORTER_LABEL, None)
        }
        TlsStream::Client(s) => {
            (s.get_ref().1).export_keying_material(out, lane::EXPORTER_LABEL, None)
        }
    };
    match exported {
        Ok(exported) => Some(lane::split_exporter_keys(&exported, role)),
        Err(e) => {
            warn!("kvm: failed to export TLS lane keys for {addr}: {e}");
            None
        }
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "the checks of a new link, one after the other"
)]
async fn run_after_tls(
    ctx: Rc<LinkContext>,
    tls_stream: TlsStream<TcpStream>,
    addr: SocketAddr,
    peer_cert_der: Vec<u8>,
    expected: Option<(String, u16)>,
    place: Option<Place>,
    call: Option<Rc<Call>>,
) {
    #[cfg(feature = "kvm")]
    let lane_keys = export_lane_keys(&tls_stream, addr);
    #[cfg(not(feature = "kvm"))]
    let lane_keys = None;
    let Ok(ours) = tls_stream.get_ref().0.local_addr() else {
        return; // it ended already
    };
    let we_called = matches!(tls_stream, TlsStream::Server(_));
    // It is open until the end of this function, as both halves are.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let socket = tls_stream.get_ref().0.as_raw_fd();
    // On Windows the usual limits stay.
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let (socket, wire) = ((), |()| None::<(bool, u64)>);
    let asks = SockRef::from(tls_stream.get_ref().0).try_clone().ok();
    let (read_half, mut write_half) = tokio::io::split(tls_stream);
    let mut reader = BufReader::new(read_half);

    let listed = ctx.registry.borrow().capabilities_for(&peer_cert_der);
    let our_id = Packet::encrypted_identity(
        &ctx.identity.device_id,
        &ctx.identity.device_name,
        ctx.identity.device_type,
        &listed,
    );
    let encoded = packet::encode(&our_id);
    let sent = async {
        write_half.write_all(&encoded).await?;
        write_half.flush().await
    };
    match tokio::time::timeout(IDENTITY_TIMEOUT, sent).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            debug!("failed to send encrypted identity to {addr}: {e}");
            return;
        }
        Err(_elapsed) => {
            debug!("{addr} does not take our encrypted identity");
            return;
        }
    }

    let Some(pkt) = first_packet(&mut reader, "encrypted identity", addr).await else {
        return;
    };
    drop(place);

    let proto = pkt.protocol_version();
    if let Some((_, exp_proto)) = expected {
        if proto != exp_proto {
            debug!("protocolVersion mismatch for {addr}: expected {exp_proto}, got {proto}");
            return;
        }
    } else if proto < packet::PROTOCOL_VERSION {
        debug!("encrypted identity from {addr} uses old protocolVersion {proto}");
        return;
    }

    let Some(device_id) = pkt.body_str("deviceId").map(str::to_owned) else {
        debug!("encrypted identity from {addr} missing deviceId");
        return;
    };
    if let Some((exp_id, _)) = &expected
        && device_id != *exp_id
    {
        debug!("deviceId changed across TLS handshake from {addr}");
        return;
    }
    if tls::cert_device_id(&peer_cert_der).as_deref() != Some(device_id.as_str()) {
        debug!("certificate CN does not match deviceId from {addr}");
        return;
    }
    if device_id == ctx.identity.device_id {
        debug!("ignoring self-connection from {addr}");
        return;
    }

    let device_name = pkt
        .body_str("deviceName")
        .map(packet::sanitize_name)
        .unwrap_or_default();
    let device_type = packet::sanitize_name(pkt.body_str("deviceType").unwrap_or("unknown"));
    let types = |list| features::known_types(&pkt.body_string_list(list));

    let (tx, mut rx) = mpsc::unbounded_channel::<LinkMsg>();
    let meta = LinkMeta {
        id: device_id.clone(),
        name: device_name,
        device_type,
        protocol_version: proto,
        cert_der: peer_cert_der,
        addr,
        ours,
        incoming_capabilities: types("incomingCapabilities"),
        outgoing_capabilities: types("outgoingCapabilities"),
        listed,
        lane_keys,
    };

    let Some((link_id, _paired)) = ctx.registry.borrow_mut().add_link(meta, tx) else {
        return;
    };
    if let Some(entry) = ctx.registry.borrow_mut().devices.get_mut(&device_id)
        && let Some(link) = &mut entry.link
    {
        link.asks = asks;
        entry.port = we_called.then_some(addr.port()).or(entry.port);
    }
    drop(call);

    let ends = (&mut reader, &mut write_half);
    let end = carry(
        &ctx,
        (&device_id, link_id),
        ends,
        &mut rx,
        || wire(socket),
        ours,
    )
    .await;

    let mut registry = ctx.registry.borrow_mut();
    if end != End::Ours {
        registry.link_lost(&device_id, link_id, end == End::Broken);
    }
    registry.remove_link(&device_id, link_id);
    // Up to 4 MiB in small pieces waited for it, and maybe more in the channel. The system gets them back at once.
    drop((registry, rx));
    crate::memory::release_memory();
}

/// What still has to be written to a device, in this order. A packet that was begun is written to its end or the link
/// ends with it: the device could read nothing that comes after half a packet.
struct Waiting {
    /// Each with its type: whether the device may get it is asked when it is its turn.
    packets: VecDeque<(String, Vec<u8>)>,
    /// What they take in memory.
    bytes: usize,
    /// So much of the first one is written.
    begun: usize,
    /// Something is written, but not sent yet.
    is_held: bool,
    /// When the device took something last, or when this began to wait.
    moved: tokio::time::Instant,
}

impl Waiting {
    fn new() -> Self {
        Self {
            packets: VecDeque::new(),
            bytes: 0,
            begun: 0,
            is_held: false,
            moved: tokio::time::Instant::now(),
        }
    }

    fn is_empty(&self) -> bool {
        self.packets.is_empty() && !self.is_held
    }

    fn push(&mut self, packet: Packet) {
        if self.is_empty() {
            self.moved = tokio::time::Instant::now();
        }
        let mut line = packet::encode(&packet);
        line.shrink_to_fit();
        // Each step of the mouse holds the whole way since the start, so of several in a row the last one is enough.
        let is_step = |packet_type: &str| packet_type == packet::TYPE_KVM_MOVE;
        let is_whole = self.packets.len() > 1 || self.begun == 0;
        if is_whole
            && is_step(&packet.packet_type)
            && self.packets.back().is_some_and(|(last, _)| is_step(last))
        {
            let last = self.packets.pop_back();
            self.bytes -= last.map_or(0, |last| Self::size(&last));
        }
        let new = (packet.packet_type, line);
        self.bytes += Self::size(&new);
        self.packets.push_back(new);
    }

    fn size(waiting: &(String, Vec<u8>)) -> usize {
        size_of_val(waiting) + waiting.0.capacity() + waiting.1.capacity()
    }

    fn drop_first(&mut self) {
        let first = self.packets.pop_front();
        self.bytes -= first.map_or(0, |first| Self::size(&first));
        self.begun = 0;
    }

    /// Writes a part, or sends what is written. Dropping it halfway loses nothing: the next call goes on.
    async fn write(
        &mut self,
        to: &mut (impl AsyncWrite + Unpin),
        may_send: impl Fn(&str) -> bool,
    ) -> io::Result<()> {
        // Sent before the next one is asked for: else 64 KB of small packets would pass the gate at once, and be on
        // their way while the device loses the right.
        if self.begun == 0 && self.is_held {
            to.flush().await?;
            self.is_held = false;
            self.moved = tokio::time::Instant::now();
            return Ok(());
        }
        // The gate for all that goes out: whoever sends it cannot forget to ask.
        while self.begun == 0
            && let Some((packet_type, _)) = self.packets.front()
            && !may_send(packet_type)
        {
            self.drop_first();
        }
        if let Some((_, line)) = self.packets.front() {
            let written = to.write(&line[self.begun..]).await?;
            if written == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            (self.begun, self.is_held) = (self.begun + written, true);
            if self.begun == line.len() {
                self.drop_first();
            }
        }
        self.moved = tokio::time::Instant::now();
        Ok(())
    }
}

/// Gives a packet to the registry, with its part of `undone`. Returns whether it holds that part until it is done.
fn take(
    ctx: &LinkContext,
    (device_id, link_id): (&str, u64),
    line: &[u8],
    undone: &Arc<Semaphore>,
) -> bool {
    match packet::decode(line) {
        // An honest one is far shorter. The room is counted for many, and one alone would go past it.
        Ok(pkt) if line.len() > MAX_UNDONE && pkt.packet_type.starts_with(packet::KVM_PREFIX) => {
            debug!(
                "ignoring {} bytes for the mouse from {device_id}",
                line.len()
            );
            false
        }
        // Its body is not read: empty, it ends a try that runs.
        Ok(pkt) if line.len() > number::MAX_LINE && pkt.packet_type.starts_with(number::PREFIX) => {
            debug!("a packet of the number from {device_id} is too long");
            let empty = Packet::new(pkt.packet_type, serde_json::Map::new());
            ctx.registry
                .borrow_mut()
                .handle_packet(device_id, link_id, empty, None);
            false
        }
        Ok(pkt) => {
            // A ping also goes to the files, and there it holds nothing.
            let has_room = pkt.packet_type.starts_with(packet::KVM_PREFIX)
                && pkt.packet_type != packet::TYPE_KVM_PING;
            let size = u32::try_from(line.len().min(undone.available_permits()));
            let room = size
                .ok()
                .and_then(|n| Arc::clone(undone).try_acquire_many_owned(n).ok());
            let mut registry = ctx.registry.borrow_mut();
            registry.handle_packet(device_id, link_id, pkt, room);
            has_room
        }
        Err(e) => {
            debug!("ignoring malformed packet from {device_id}: {e}");
            false
        }
    }
}

/// The next line of a device, as long as it may be. Cancel-safe, like [`read_line_limited`]: also whether the rest of a
/// line that was too long comes next lives in the caller.
async fn next_line(
    ctx: &LinkContext,
    (device_id, link_id): (&str, u64),
    reader: &mut (impl AsyncBufRead + Unpin),
    (buf, is_rest): (&mut Vec<u8>, &mut bool),
) -> io::Result<ReadLine> {
    loop {
        let came = reader.fill_buf().await?;
        if *is_rest && !came.is_empty() {
            let end = came.iter().position(|&b| b == b'\n');
            let len = end.map_or(came.len(), |end| end + 1);
            reader.consume(len);
            *is_rest = end.is_none();
            // Many devices that are not paired must not keep the others waiting.
            tokio::task::yield_now().await;
            continue;
        }
        // Asked only when something comes: we can be paired meanwhile, and not every phone is sent something then.
        let is_paired = (ctx.registry.borrow().devices.get(device_id)).is_some_and(|d| d.paired);
        if is_paired {
            return read_line_limited(reader, buf, packet::MAX_PACKET_LEN).await;
        }
        // Before we are paired nothing that counts is longer. The rest is not kept, but answered as anything else: the
        // device may believe that we are paired.
        match read_line_limited(reader, buf, packet::MAX_IDENTITY_LEN).await? {
            ReadLine::TooLarge => {
                *is_rest = true;
                let packet = Packet::new("too long", serde_json::Map::new());
                let mut registry = ctx.registry.borrow_mut();
                registry.handle_packet(device_id, link_id, packet, None);
            }
            line => return Ok(line),
        }
    }
}

/// Whether more waits for this device than it may have: `bytes` to be written, and `queued` in the channel before that.
fn too_much(ctx: &LinkContext, device_id: &str, bytes: usize, queued: usize) -> bool {
    let is_paired = (ctx.registry.borrow().devices.get(device_id)).is_some_and(|d| d.paired);
    let too_much = match is_paired {
        true => bytes > MAX_WAITING,
        false => bytes > MAX_WAITING_UNPAIRED || queued > MAX_QUEUED_UNPAIRED,
    };
    if too_much && !is_paired {
        debug!("{device_id} is not paired and does not read its answers");
    }
    too_much
}

/// How a link ended.
#[derive(Debug, PartialEq, Eq)]
enum End {
    Ours,
    /// The device has closed it, maybe for new lists. So it calls first.
    Theirs,
    Broken,
}

/// Reads and writes until the link ends. It always hears the device and [`LinkMsg::Close`], also while the device takes
/// nothing.
async fn carry(
    ctx: &LinkContext,
    (device_id, link_id): (&str, u64),
    (reader, writer): (
        &mut (impl AsyncBufRead + Unpin),
        &mut (impl AsyncWrite + Unpin),
    ),
    rx: &mut mpsc::UnboundedReceiver<LinkMsg>,
    wire: impl Fn() -> Option<(bool, u64)>,
    ours: SocketAddr,
) -> End {
    // Lives outside the loop: `select!` may drop the read future halfway through a line.
    let (mut line_buf, mut is_rest) = (Vec::new(), false);
    let mut waiting = Waiting::new();
    let undone = Arc::new(Semaphore::new(MAX_UNDONE));
    // Only after `LinkMsg::Check`: when to look, and how many packets had come before.
    let mut check: Option<(tokio::time::Instant, u64)> = None;
    let may_send = |packet_type: &str| {
        let may = ctx.registry.borrow().may_send(device_id, packet_type);
        if !may {
            debug!("not sending {packet_type} to {device_id}: not allowed");
        }
        may
    };

    let mut brought = 0;

    loop {
        tokio::select! {
            res = async {
                // Room for one byte is enough: a long packet takes what is there.
                drop(undone.acquire().await);
                next_line(ctx, (device_id, link_id), reader, (&mut line_buf, &mut is_rest)).await
            } => {
                match res {
                    Ok(ReadLine::Line(line)) => {
                        let held = take(ctx, (device_id, link_id), &line, &undone);
                        if too_much(ctx, device_id, 0, rx.len()) {
                            return End::Ours;
                        }
                        if !held {
                            brought += line.len().max(LEAST);
                            if brought >= AT_ONCE {
                                brought = 0;
                                // The tasks never wait for anything else, so this link goes on at once.
                                tokio::task::yield_now().await;
                            }
                        }
                    }
                    Ok(ReadLine::TooLarge) => {
                        debug!("packet from {device_id} exceeded max length, closing link");
                        return End::Ours;
                    }
                    Ok(ReadLine::Eof) => return End::Theirs,
                    Err(e) => {
                        debug!("read error on link {device_id}: {e}");
                        // Not each program says goodbye before it hangs up.
                        return match e.kind() {
                            io::ErrorKind::UnexpectedEof => End::Theirs,
                            _ => End::Broken,
                        };
                    }
                }
            }
            msg = rx.recv() => match msg {
                Some(LinkMsg::Send(pkt)) => {
                    waiting.push(pkt);
                    if too_much(ctx, device_id, waiting.bytes, 0) {
                        debug!("too much waits for {device_id}, it takes nothing");
                        return End::Broken;
                    }
                }
                Some(LinkMsg::Check) => {
                    let until = tokio::time::Instant::now() + ANSWER_WAIT;
                    check = check.or_else(|| wire().map(|(_, came)| (until, came)));
                }
                Some(LinkMsg::Close) | None => {
                    let last_words = async {
                        while !waiting.is_empty() && waiting.write(writer, may_send).await.is_ok() {}
                    };
                    if tokio::time::timeout(LAST_WORDS, last_words).await.is_err() {
                        debug!("{device_id} did not take all before the end of its link");
                    }
                    return End::Ours;
                }
            },
            // Without anything that waits there is no timer.
            res = tokio::time::timeout_at(waiting.moved + WRITE_WAIT, waiting.write(writer, may_send)),
                if !waiting.is_empty() => {
                match res {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => {
                        debug!("write error on link {device_id}: {e}");
                        return End::Broken;
                    }
                    Err(_elapsed) => {
                        debug!("{device_id} takes nothing any more");
                        return End::Broken;
                    }
                }
            }
            came_before = async {
                match check {
                    Some((until, came)) => { tokio::time::sleep_until(until).await; came }
                    None => std::future::pending().await,
                }
            } => {
                check = None;
                // Without our own address the network is what is gone, and that has its own time. Linux
                // sends nothing then; a Mac may count it as no answer.
                if wire() == Some((true, came_before)) && !netif::is_lost(ours) {
                    debug!("{device_id} does not answer any more");
                    return End::Broken;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    type Credentials = (
        rustls::pki_types::CertificateDer<'static>,
        rustls::pki_types::PrivateKeyDer<'static>,
    );

    fn credentials() -> (String, Credentials) {
        let (id, key_pem, cert_pem, _) = identity::generate_self_signed().expect("identity");
        let cert = identity::parse_cert_pem(&cert_pem).expect("cert");
        (id, (cert, identity::parse_key_pem(&key_pem).expect("key")))
    }

    /// The two ends of a connection.
    async fn connected(
        (cert, key): Credentials,
        client: Credentials,
    ) -> (TlsStream<TcpStream>, TlsStream<TcpStream>, SocketAddr) {
        let acceptor = TlsAcceptor::from(tls::build_server_config(cert, key).expect("server"));
        let config = tls::build_client_config(client.0, client.1);
        let connector = TlsConnector::from(config.expect("client"));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let accept = async {
            let (tcp, _) = listener.accept().await.expect("accept");
            TlsStream::from(acceptor.accept(tcp).await.expect("server handshake"))
        };
        let connect = async {
            let tcp = TcpStream::connect(addr).await.expect("connect");
            let name = tls::peer_server_name(addr.ip());
            let tls = connector.connect(name, tcp).await;
            TlsStream::from(tls.expect("client handshake"))
        };
        let (server, client) = tokio::join!(accept, connect);
        (server, client, addr)
    }

    #[cfg(feature = "kvm")]
    #[tokio::test(flavor = "current_thread")]
    async fn both_ends_of_a_link_derive_matching_lane_keys() {
        let (server, client, addr) = connected(credentials().1, credentials().1).await;
        let server = export_lane_keys(&server, addr).expect("server keys");
        let client = export_lane_keys(&client, addr).expect("client keys");
        assert!(server.tx == client.rx && server.rx == client.tx, "crossed");
        assert!(server.tx != server.rx, "one key per direction");
    }

    /// A paired device that may get files, and a connection with it, before any packet.
    struct Paired {
        ctx: Rc<LinkContext>,
        id: String,
        theirs: TlsStream<TcpStream>,
        ours: TlsStream<TcpStream>,
        addr: SocketAddr,
        their_cert: Vec<u8>,
        their_key: rustls::pki_types::PrivateKeyDer<'static>,
        _tmp: tempfile::TempDir,
    }

    async fn paired() -> Paired {
        use crate::trust::{TrustStore, tests::device};

        let tmp = tempfile::tempdir().expect("tempdir");
        let ours = identity::load_or_create(&tmp.path().join("a"), &tmp.path().join("b"));
        let ours = ours.expect("identity");
        let our_credentials = || (ours.cert_der.clone(), ours.key_der.clone_key());
        let (id, theirs) = credentials();
        let (their_cert, their_key) = (theirs.0.to_vec(), theirs.1.clone_key());
        let mut record = device(&id, &["files-send"]);
        record.cert_der = their_cert.clone();
        let mut trust = TrustStore::load(tmp.path()).expect("load");
        trust.keep(record).wait().expect("save");

        let (server, client, _) = connected(our_credentials(), theirs).await;
        let addr = server.get_ref().0.peer_addr().expect("their address");
        let (cert, key) = our_credentials();
        let server_cfg = tls::build_server_config(cert, key).expect("server");
        let (cert, key) = our_credentials();
        let client_cfg = tls::build_client_config(cert, key).expect("client");
        let registry = Registry::new(trust, &ours, Rc::default());
        let ctx = Rc::new(LinkContext {
            registry: Rc::new(RefCell::new(registry)),
            identity: Rc::new(ours),
            server_cfg,
            client_cfg,
            pair_timeout: Duration::from_secs(1),
            test_mode: true,
        });
        Paired {
            ctx,
            id,
            theirs: client,
            ours: server,
            addr,
            their_cert,
            their_key,
            _tmp: tmp,
        }
    }

    /// What the device says of itself at the start of a link.
    fn hello(id: &str) -> Vec<u8> {
        let lists = crate::packet::Capabilities {
            incoming: Vec::new(),
            outgoing: Vec::new(),
        };
        packet::encode(&Packet::encrypted_identity(id, "Peer", "phone", &lists))
    }

    /// Our own identity comes after a look at its certificate, and before it has said anything itself.
    #[tokio::test(flavor = "current_thread")]
    async fn a_paired_device_that_has_shown_its_certificate_is_no_unfinished_call() {
        for is_paired in [true, false] {
            let it = paired().await;
            let (id, theirs) = match is_paired {
                true => (it.id, (it.their_cert.into(), it.their_key)),
                false => credentials(),
            };
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await;
            let listener = listener.expect("bind");
            let mut tcp = TcpStream::connect(listener.local_addr().expect("address"))
                .await
                .expect("connect");
            let (stream, addr) = listener.accept().await.expect("accept");
            let place = Place::default();
            let kept = Rc::downgrade(&place);
            let device = async {
                let says = packet::encode(&Packet::connection_identity(&id, "Peer", None));
                tcp.write_all(&says).await.expect("write");
                let config = tls::build_server_config(theirs.0, theirs.1).expect("server");
                let mut tls = TlsAcceptor::from(config).accept(tcp).await.expect("tls");
                tls.read_u8().await.expect("our identity");
                kept.strong_count() == 0
            };
            tokio::select! {
                () = handle_incoming(it.ctx, stream, addr, place) => panic!("it ended"),
                is_given_back = device => assert_eq!(is_given_back, is_paired),
            }
        }
    }

    async fn sender(ctx: &LinkContext, id: &str) -> mpsc::UnboundedSender<LinkMsg> {
        while !ctx.registry.borrow().has_link(id) {
            tokio::task::yield_now().await;
        }
        let registry = ctx.registry.borrow();
        let link = registry.devices[id].link.as_ref();
        link.expect("a link").tx.clone()
    }

    /// Whatever a module puts on the link: what this device may not get is not written.
    #[tokio::test(flavor = "current_thread")]
    async fn the_link_writes_only_what_is_allowed() {
        use crate::features::FEATURES;

        let it = paired().await;
        let (ctx, id) = (it.ctx, it.id);
        let ours = it.ours.get_ref().0.local_addr().expect("our address");
        let local = tokio::task::LocalSet::new();
        let link = run_after_tls(
            Rc::clone(&ctx),
            it.ours,
            it.addr,
            it.their_cert,
            None,
            None,
            None,
        );
        local.spawn_local(link);
        let peer = async {
            let (read, mut write) = tokio::io::split(it.theirs);
            let mut lines = BufReader::new(read).lines();
            let mut next = async || {
                let line = lines.next_line().await.expect("read").expect("a line");
                packet::decode(line.as_bytes()).expect("a packet")
            };
            let identity = next().await;
            let [incoming, outgoing] = ["incomingCapabilities", "outgoingCapabilities"]
                .map(|list| identity.body_string_list(list));
            let always = [packet::TYPE_PING, packet::TYPE_COLOUR, number::CAPABILITY];
            assert_eq!(incoming, always);
            let files = [
                packet::TYPE_SHARE,
                packet::TYPE_FOLDER,
                packet::TYPE_SAVED,
                packet::TYPE_REST,
            ];
            let files = match cfg!(feature = "files") {
                false => &files[..0],
                true => &files[..],
            };
            assert_eq!(outgoing, [&always, files].concat());

            write.write_all(&hello(&id)).await.expect("write");
            write.flush().await.expect("flush");
            let link = sender(&ctx, &id).await;
            let began_with = (ctx.registry.borrow().devices[&id].link.as_ref()).map(|l| l.ours);
            assert_eq!(began_with, Some(ours), "not the other side's");
            for expected in [files, &[]] {
                // `files-drag` sends the same as `files-send`.
                let features = FEATURES.iter().filter(|f| f.id != "files-drag");
                let types = features.flat_map(|f| f.outgoing);
                for packet_type in types.chain(&["something.new", packet::TYPE_PING]) {
                    let packet = Packet::new(*packet_type, serde_json::Map::new());
                    assert!(link.send(LinkMsg::Send(packet)).is_ok());
                }
                for packet_type in expected {
                    assert_eq!(next().await.packet_type, *packet_type);
                }
                assert_eq!(next().await.packet_type, packet::TYPE_PING);
                let trust = &mut ctx.registry.borrow_mut().trust;
                trust
                    .set_allowed(&id, &["files-send"], false)
                    .expect("save");
            }
        };
        local.run_until(peer).await;
    }

    /// A device that has stopped reading while we write: more waits than fits between the two.
    async fn not_reading() -> (Rc<LinkContext>, String, TlsStream<TcpStream>, Link) {
        let it = paired().await;
        let (ctx, id) = (it.ctx, it.id);
        let (ended_tx, ended) = mpsc::unbounded_channel();
        ctx.registry.borrow_mut().set_ended_tx(ended_tx);
        let ours = SockRef::from(it.ours.get_ref().0).set_send_buffer_size(10_000);
        let theirs = SockRef::from(it.theirs.get_ref().0).set_recv_buffer_size(10_000);
        ours.and(theirs).expect("small buffers");
        let link = run_after_tls(
            Rc::clone(&ctx),
            it.ours,
            it.addr,
            it.their_cert,
            None,
            None,
            None,
        );
        let task = crate::task::spawn(link);
        let mut theirs = it.theirs;
        theirs.write_all(&hello(&id)).await.expect("write");
        theirs.flush().await.expect("flush");
        let tx = sender(&ctx, &id).await;
        let long = Packet::ping(Some(&"x".repeat(900_000)));
        assert!(tx.send(LinkMsg::Send(long)).is_ok());
        (ctx, id, theirs, Link { tx, task, ended })
    }

    struct Link {
        tx: mpsc::UnboundedSender<LinkMsg>,
        task: tokio::task::JoinHandle<()>,
        ended: mpsc::UnboundedReceiver<(String, SocketAddr, bool)>,
    }

    /// Long, because it only matters when a test fails, or on a slow computer.
    const LONG: Duration = Duration::from_secs(10);

    #[tokio::test(flavor = "current_thread")]
    async fn a_device_that_does_not_read_is_heard_and_can_be_let_go() {
        let test = async {
            let (ctx, id, mut theirs, mut link) = not_reading().await;
            let ping = packet::encode(&Packet::ping(None));
            theirs.write_all(&ping).await.expect("write");
            theirs.flush().await.expect("flush");
            let heard = async {
                while ctx.registry.borrow().devices[&id].pings_received == 0 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            let heard = tokio::time::timeout(LONG, heard).await;
            heard.expect("what it says is heard while we write");

            assert!(link.tx.send(LinkMsg::Close).is_ok());
            let ends = tokio::time::timeout(LONG, link.task).await;
            ends.expect("the link ends").expect("no panic");
            assert!(link.ended.try_recv().is_err(), "nobody calls it again");
            let mut rest = Vec::new();
            let _ = theirs.read_to_end(&mut rest).await;
            assert!(rest.len() < 900_000, "not all of it fitted: {}", rest.len());
        };
        tokio::task::LocalSet::new().run_until(test).await;
    }

    /// [`carry`] with a device whose side of the line the test holds, where only `room` bytes are on their way at a time.
    /// It takes `held` more at once than the line, and sends them later, as TLS does.
    /// From here on the clock is paused: time passes only when everybody waits. Not before, because a real connection is
    /// made first, and a paused clock jumps ahead while the network works.
    async fn line(
        room: usize,
        held: usize,
    ) -> (Rc<LinkContext>, String, tokio::io::DuplexStream, Carried) {
        let it = paired().await;
        tokio::time::pause();
        let (ours, theirs) = tokio::io::duplex(room);
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (ctx, id) = (Rc::clone(&it.ctx), it.id.clone());
        let task = crate::task::spawn(async move {
            let (reader, writer) = tokio::io::split(ours);
            let mut writer = tokio::io::BufWriter::with_capacity(held, writer);
            let mut reader = BufReader::new(reader);
            let ends = (&mut reader, &mut writer);
            carry(&it.ctx, (&it.id, 1), ends, &mut rx, || None, it.addr).await
        });
        (ctx, id, theirs, (tx, task))
    }

    /// Else what waits for ever with this clock would do so for us.
    async fn in_time(test: impl Future<Output = ()>) {
        let test = tokio::time::timeout(200 * WRITE_WAIT, test);
        let done = tokio::task::LocalSet::new().run_until(test).await;
        done.expect("somebody waits for ever");
    }

    type Carried = (mpsc::UnboundedSender<LinkMsg>, tokio::task::JoinHandle<End>);

    fn say(tx: &mpsc::UnboundedSender<LinkMsg>, packet: Packet) {
        assert!(tx.send(LinkMsg::Send(packet)).is_ok());
    }

    #[tokio::test]
    async fn a_device_that_says_goodbye_has_ended_its_link_itself() {
        in_time(async {
            let (_ctx, _id, theirs, (_tx, task)) = line(1000, 900).await;
            drop(theirs);
            assert_eq!(task.await.expect("no panic"), End::Theirs);
        })
        .await;
    }

    #[tokio::test]
    async fn a_slow_device_keeps_its_link_and_one_that_takes_nothing_loses_it() {
        let test = async {
            let (_ctx, _id, mut theirs, (tx, task)) = line(1000, 900).await;
            let texts: Vec<_> = (0..10).map(|n| n.to_string().repeat(3000)).collect();
            for text in &texts {
                say(&tx, Packet::ping(Some(text)));
            }
            let (mut got, mut part) = (Vec::new(), [0; 1000]);
            while got.iter().filter(|byte| **byte == b'\n').count() < texts.len() {
                tokio::time::sleep(WRITE_WAIT * 5 / 6).await;
                let read = theirs.read(&mut part).await.expect("read");
                got.extend_from_slice(&part[..read]);
            }
            let lines = got.split(|byte| *byte == b'\n').filter(|l| !l.is_empty());
            let lines = lines.map(|line| packet::decode(line).expect("a whole packet"));
            let lines: Vec<_> = lines
                .map(|p| p.body_str("message").expect("a text").to_owned())
                .collect();
            assert!(lines == texts, "all of it, in order");

            // The line is full, but nothing waits, so nothing takes too long.
            let empty = packet::encode(&Packet::ping(Some(""))).len();
            say(&tx, Packet::ping(Some(&"x".repeat(1000 - empty))));
            tokio::time::sleep(9 * WRITE_WAIT).await;
            let start = tokio::time::Instant::now();
            say(&tx, Packet::ping(Some("one more")));
            assert_eq!(task.await.expect("no panic"), End::Broken);
            let after = start.elapsed();
            assert!(
                after >= WRITE_WAIT && after < WRITE_WAIT * 7 / 6,
                "{after:?}"
            );
        };
        in_time(test).await;
    }

    #[tokio::test]
    async fn what_was_said_before_the_end_still_arrives() {
        let test = async {
            for reads in [true, false] {
                let (_ctx, _id, mut theirs, (tx, task)) = line(1000, 900).await;
                say(&tx, Packet::ping(Some(&"x".repeat(3000))));
                say(&tx, Packet::pair_reject());
                assert!(tx.send(LinkMsg::Close).is_ok());
                let start = tokio::time::Instant::now();
                tokio::time::sleep(LAST_WORDS / 2).await;
                if reads {
                    let mut lines = BufReader::new(&mut theirs).lines();
                    let mut last = None;
                    while let Some(line) = lines.next_line().await.expect("read") {
                        last = Some(packet::decode(line.as_bytes()).expect("a whole packet"));
                    }
                    let last = last.expect("a packet");
                    assert_eq!(last.packet_type, packet::TYPE_PAIR);
                }
                assert_eq!(task.await.expect("no panic"), End::Ours);
                let after = start.elapsed();
                let expected = if reads { LAST_WORDS / 2 } else { LAST_WORDS };
                assert!(after >= expected && after < expected * 5 / 4, "{after:?}");
                tokio::time::resume();
            }
        };
        in_time(test).await;
    }

    #[cfg(feature = "files")]
    #[tokio::test]
    async fn a_packet_that_was_begun_is_finished_also_without_the_right() {
        let test = async {
            let (ctx, id, mut theirs, (tx, _task)) = line(20, 900).await;
            let share = |text: &str| {
                let body = serde_json::json!({ "text": text });
                let body = body.as_object().expect("an object").clone();
                say(&tx, Packet::new(packet::TYPE_SHARE, body));
            };
            share(&"x".repeat(3000));
            tokio::time::sleep(Duration::from_millis(1)).await;
            let saved = (ctx.registry.borrow_mut().trust).set_allowed(&id, &["files-send"], false);
            saved.expect("save");
            share("not any more");
            say(&tx, Packet::ping(None));
            assert!(tx.send(LinkMsg::Close).is_ok());

            let mut lines = BufReader::new(&mut theirs).lines();
            for expected in [packet::TYPE_SHARE, packet::TYPE_PING] {
                let line = lines.next_line().await.expect("read").expect("a line");
                let packet = packet::decode(line.as_bytes()).expect("a whole packet");
                assert_eq!(packet.packet_type, expected);
            }
            assert_eq!(lines.next_line().await.expect("read"), None);
        };
        in_time(test).await;
    }

    #[tokio::test]
    async fn what_was_taken_does_not_count_as_waiting() {
        let test = async {
            let (_ctx, _id, theirs, (tx, _task)) = line(100_000, 900).await;
            let mut lines = BufReader::new(theirs).lines();
            let long = "x".repeat(900_000);
            for _ in 0..2 * MAX_WAITING / long.len() {
                say(&tx, Packet::ping(Some(&long)));
                let line = lines.next_line().await.expect("read");
                assert!(line.expect("the link is still there").len() > long.len());
            }
        };
        in_time(test).await;
    }

    #[cfg(feature = "kvm")]
    #[tokio::test]
    async fn steps_of_the_mouse_become_one_and_nothing_else_does() {
        const LAST: u32 = 40_000;
        let test = async {
            // With 1 the first step is only begun, with 900 it is taken whole.
            for held in [1, 900] {
                let (ctx, id, mut theirs, (tx, task)) = line(20, held).await;
                let choose = |feature, on| {
                    let trust = &mut ctx.registry.borrow_mut().trust;
                    trust.set_allowed(&id, &[feature], on).expect("save");
                };
                choose(crate::features::KVM_SEND, true);
                let kvm = |packet_type, n: u32| {
                    say(&tx, Packet::kvm(packet_type, n, serde_json::json!({})));
                };
                kvm(packet::TYPE_KVM_MOVE, 1);
                // Begun or taken whole: it has to arrive.
                tokio::time::sleep(Duration::from_millis(1)).await;
                // So many that they would not fit if each one counted.
                for n in 2..=LAST {
                    kvm(packet::TYPE_KVM_MOVE, n);
                }
                kvm(packet::TYPE_KVM_EVENTS, LAST + 1);
                kvm(packet::TYPE_KVM_EVENTS, LAST + 2);
                kvm(packet::TYPE_KVM_MOVE, LAST + 3);
                say(&tx, Packet::new(packet::TYPE_SHARE, serde_json::Map::new()));
                kvm(packet::TYPE_KVM_MOVE, LAST + 4);
                kvm(packet::TYPE_KVM_MOVE, LAST + 5);
                tokio::time::sleep(Duration::from_millis(1)).await;
                // It waited while the device lost the right.
                choose("files-send", false);
                assert!(tx.send(LinkMsg::Close).is_ok());

                let mut lines = BufReader::new(&mut theirs).lines();
                let mut got = Vec::new();
                while let Some(line) = lines.next_line().await.expect("read") {
                    let packet = packet::decode(line.as_bytes()).expect("a whole packet");
                    got.push(packet.body_i64("route").expect("ours"));
                }
                let after = [0, 1, 2, 3, 5].map(|n| i64::from(LAST + n));
                assert_eq!(got, [&[1], &after[..]].concat());
                assert_eq!(task.await.expect("no panic"), End::Ours);
                tokio::time::resume();
            }
        };
        in_time(test).await;
    }

    /// For [`carry`] alone: the registry knows the link, number 1, of a device that may do this.
    fn add_link(
        registry: &mut Registry,
        id: &str,
        feature: &str,
        tx: mpsc::UnboundedSender<LinkMsg>,
    ) {
        let allowed = registry.trust.set_allowed(id, &[feature], true);
        allowed.expect("save");
        let meta = LinkMeta {
            cert_der: registry.trust.get(id).expect("paired").cert_der.clone(),
            ..LinkMeta::example(id, registry.capabilities_for(&[]))
        };
        assert_eq!(registry.add_link(meta, tx), Some((1, true)));
    }

    /// [`carry`] once more for the same device, and the other end of its line.
    fn another(ctx: &Rc<LinkContext>, id: &str, room: usize) -> tokio::io::DuplexStream {
        let (ours, theirs) = tokio::io::duplex(room);
        let (ctx, id) = (Rc::clone(ctx), id.to_owned());
        crate::task::spawn(async move {
            let (_tx, mut rx) = mpsc::unbounded_channel();
            let (reader, mut writer) = tokio::io::split(ours);
            let ends = (&mut BufReader::new(reader), &mut writer);
            let addr = SocketAddr::from(([127, 0, 0, 1], 1716));
            carry(&ctx, (&id, 1), ends, &mut rx, || None, addr).await
        });
        theirs
    }

    #[tokio::test]
    async fn how_long_a_line_may_be_depends_on_the_pairing() {
        use crate::pairing::PairState;
        const MAX: usize = packet::MAX_IDENTITY_LEN;

        in_time(async {
            let (ctx, id, _theirs, (_tx, _task)) = line(1000, 900).await;
            let (tx, mut link) = mpsc::unbounded_channel();
            add_link(&mut ctx.registry.borrow_mut(), &id, "files-send", tx);
            while link.try_recv().is_ok() {}
            let mut theirs = another(&ctx, &id, 1000);
            let idle = || tokio::time::sleep(Duration::from_millis(1));
            let with = |change: &dyn Fn(&mut crate::devices::DeviceEntry)| {
                change(ctx.registry.borrow_mut().devices.get_mut(&id).expect("it"));
            };
            for (len, pieces) in [(MAX, 1), (MAX, 3), (MAX + 1, 1), (MAX + 1, 3)] {
                with(&|d| {
                    d.paired = false;
                    d.pairing = crate::pairing::PairingMachine::new(false);
                });
                let mut request = Packet::pair_request(packet::now_secs());
                (request.body).insert("more".to_owned(), "".into());
                let rest = len + 1 - packet::encode(&request).len();
                (request.body).insert("more".to_owned(), "x".repeat(rest).into());
                let request = packet::encode(&request);
                assert_eq!(request.len(), len + 1, "with the end of the line");
                for piece in request.chunks(request.len().div_ceil(pieces)) {
                    theirs.write_all(piece).await.expect("write");
                    idle().await;
                }
                let state = ctx.registry.borrow().devices[&id].pairing.state();
                let counts = len == MAX;
                assert_eq!(
                    state == PairState::RequestedByPeer,
                    counts,
                    "{len} {pieces}"
                );
            }

            // The rest of a line is no packet, however it is cut.
            let request = packet::encode(&Packet::pair_request(packet::now_secs()));
            for before in [MAX + 1, 2 * MAX, 50_000] {
                with(&|d| d.pairing = crate::pairing::PairingMachine::new(false));
                theirs.write_all(&vec![b' '; before]).await.expect("write");
                idle().await;
                theirs.write_all(&request).await.expect("write");
                idle().await;
                let state = ctx.registry.borrow().devices[&id].pairing.state();
                assert_eq!(state, PairState::NotPaired, "{before}");
            }
            // The next line counts again, also when it comes together with the end of the long one.
            theirs.write_all(&[b' '; MAX + 1]).await.expect("write");
            idle().await;
            let both = [&b"\n"[..], &request].concat();
            theirs.write_all(&both).await.expect("write");
            idle().await;
            let state = ctx.registry.borrow().devices[&id].pairing.state();
            assert_eq!(state, PairState::RequestedByPeer);

            // Nothing tells the link that we are paired now.
            let long = packet::encode(&Packet::ping(Some(&"x".repeat(100_000))));
            with(&|d| d.paired = true);
            theirs.write_all(&long).await.expect("write");
            idle().await;
            assert_eq!(ctx.registry.borrow().devices[&id].pings_received, 1);

            // Once more, in the middle of a line that is too long. It does not end the link, and one with too many values
            // does not either.
            for len in [MAX, MAX + 1] {
                with(&|d| d.paired = false);
                theirs.write_all(&vec![b' '; len]).await.expect("write");
                idle().await;
                with(&|d| d.paired = true);
                theirs.write_all(b"xxx\n").await.expect("write");
            }
            // The rest of a line is no packet then either.
            with(&|d| d.paired = false);
            theirs.write_all(&[b' '; MAX + 1]).await.expect("write");
            idle().await;
            with(&|d| d.paired = true);
            theirs.write_all(&long).await.expect("write");
            let list = serde_json::json!({ "x": vec![0; 10_000] });
            let list = list.as_object().expect("an object").clone();
            let list = packet::encode(&Packet::new(packet::TYPE_PING, list));
            for packet in [&list, &long] {
                theirs.write_all(packet).await.expect("write");
            }
            idle().await;
            assert_eq!(ctx.registry.borrow().devices[&id].pings_received, 2);
        })
        .await;
    }

    /// Others go on while a device that is not paired sends lines that are too long.
    #[tokio::test]
    async fn long_lines_before_pairing_give_the_others_turns() {
        in_time(async {
            let (ctx, id, _theirs, (_tx, _task)) = line(1000, 900).await;
            let (tx, _link) = mpsc::unbounded_channel();
            add_link(&mut ctx.registry.borrow_mut(), &id, "files-send", tx);
            let mut theirs = another(&ctx, &id, 1_000_000);
            // One line, and many: about 100 pieces each.
            for lines in [1, 90] {
                {
                    let mut registry = ctx.registry.borrow_mut();
                    let device = registry.devices.get_mut(&id).expect("it");
                    device.paired = false;
                    device.pairing = crate::pairing::PairingMachine::new(false);
                }
                let mut long = vec![b'x'; 900_000 / lines];
                long.push(b'\n');
                let mut all = long.repeat(lines);
                let request = Packet::pair_request(packet::now_secs());
                all.extend(packet::encode(&request));
                theirs.write_all(&all).await.expect("write");
                let mut turns = 0;
                let state = || ctx.registry.borrow().devices[&id].pairing.state();
                while state() != crate::pairing::PairState::RequestedByPeer {
                    tokio::task::yield_now().await;
                    turns += 1;
                }
                assert!(turns > 90, "{turns} turns");
            }
        })
        .await;
    }

    /// A ping that says that files were let go here reaches the files, too, and holds no room there.
    #[cfg(feature = "drag")]
    #[tokio::test]
    async fn pings_of_several_links_do_not_pile_up() {
        use crate::devices::FilesEvent;
        const LINKS: usize = 4;
        const PINGS: usize = 2000;

        in_time(async {
            let (ctx, id, _theirs, (tx, _task)) = line(1000, 900).await;
            let (files_tx, mut files) = mpsc::unbounded_channel();
            {
                let mut registry = ctx.registry.borrow_mut();
                registry.set_files_tx(Some(files_tx));
                add_link(&mut registry, &id, "kvm-receive", tx);
            }
            let body = serde_json::json!({ "files": 1 });
            let ping = packet::encode(&Packet::kvm(packet::TYPE_KVM_PING, 1, body));
            let mut links = [(); LINKS].map(|()| another(&ctx, &id, 1_000_000));
            for theirs in &mut links {
                (theirs.write_all(&ping.repeat(PINGS)).await).expect("write");
            }
            let (mut came, mut most) = (0, 0);
            while came < LINKS * PINGS {
                let event = files.recv().await.expect("an event");
                came += usize::from(matches!(event, FilesEvent::Dropped(_)));
                most = most.max(files.len());
            }
            assert!(most <= 2 * LINKS * AT_ONCE / LEAST, "{most} waited");
        })
        .await;
    }

    /// One task is done with what all links bring. Together they are faster, if they do not let it go first.
    #[cfg(all(feature = "clipboard", feature = "files"))]
    #[tokio::test]
    async fn what_several_links_bring_does_not_pile_up() {
        use crate::devices::{ClipboardEvent, FilesEvent};
        const LINKS: usize = 4;
        const TEXTS: usize = 500;

        let test = async |feature: &str, packet: fn(String) -> Packet, long: usize| {
            let (ctx, id, _theirs, (tx, _task)) = line(1000, 900).await;
            let (clipboard_tx, mut clipboard) = mpsc::unbounded_channel();
            let (files_tx, mut files) = mpsc::unbounded_channel();
            {
                let mut registry = ctx.registry.borrow_mut();
                registry.set_clipboard_tx(clipboard_tx);
                registry.set_files_tx(Some(files_tx));
                add_link(&mut registry, &id, feature, tx.clone());
            }
            for link in 0..LINKS {
                let mut theirs = another(&ctx, &id, 100_000);
                crate::task::spawn(async move {
                    for n in 0..TEXTS {
                        let text = format!("{link} {n} {}", "x".repeat(long));
                        let text = packet::encode(&packet(text));
                        theirs.write_all(&text).await.expect("write");
                    }
                    std::future::pending::<()>().await;
                });
            }
            let (mut next, mut most) = ([0; LINKS], 0);
            while next != [TEXTS; LINKS] {
                let text = tokio::select! {
                    Some(event) = clipboard.recv() => match event {
                        ClipboardEvent::Incoming { content, .. } => content,
                        _ => continue,
                    },
                    Some(event) = files.recv() => match event {
                        FilesEvent::Packet { packet, .. } => packet.body_str("text").expect("a text").to_owned(),
                        _ => continue,
                    },
                };
                most = most.max(clipboard.len() + files.len());
                let mut parts = text.split(' ');
                let mut number = || parts.next().and_then(|n| n.parse::<usize>().ok());
                let (link, n) = number().zip(number()).expect("two numbers");
                assert_eq!(n, next[link], "all of them, in order");
                next[link] += 1;
            }
            // What one link brings in a turn, and the same again if it goes first.
            let turn = AT_ONCE.div_ceil(long.max(LEAST));
            assert!(most <= 2 * turn * LINKS, "{feature}: {most} waited");
            tokio::time::resume();
        };
        let share = |text: String| {
            let body = serde_json::json!({ "text": text });
            Packet::new(packet::TYPE_SHARE, body.as_object().expect("it").clone())
        };
        in_time(async {
            for long in [0, AT_ONCE] {
                test("clipboard-receive", |text| Packet::clipboard(&text), long).await;
                test("files-receive", share, long).await;
            }
        })
        .await;
    }

    /// Our side does nothing with the input for minutes, and then all of it. The time jumps only when nobody can go on.
    #[cfg(feature = "kvm")]
    #[tokio::test]
    async fn what_waits_for_the_mouse_has_a_limit_and_nothing_of_it_is_lost() {
        use crate::devices::KvmEvent;

        // Small ones, as they are, and long ones: bytes count, and not packets.
        let test = async |text: usize, count: u32| {
            let (ctx, id, theirs, (tx, task)) = line(1000, 900).await;
            let (kvm_tx, mut kvm) = mpsc::unbounded_channel();
            let addr = SocketAddr::from(([127, 0, 0, 1], 1716));
            {
                let mut registry = ctx.registry.borrow_mut();
                registry.set_kvm_tx(kvm_tx);
                add_link(&mut registry, &id, "kvm-receive", tx.clone());
            }
            let ready = kvm.recv().await;
            assert!(matches!(ready, Some(KvmEvent::PeerReady { .. })));

            let body = serde_json::json!({ "x": "x".repeat(text) });
            // All of the same length. The end of the line does not count.
            let numbers = 100_000..100_000 + count;
            let events = |n| Packet::kvm(packet::TYPE_KVM_EVENTS, n, body.clone());
            let size = packet::encode(&events(numbers.start)).len() - 1;
            // One that is too long alone does not come at all.
            let long = serde_json::json!({ "x": "x".repeat(MAX_UNDONE) });
            let mut all = packet::encode(&Packet::kvm(packet::TYPE_KVM_EVENTS, 1, long));
            all.extend(numbers.clone().flat_map(|n| packet::encode(&events(n))));
            assert!(all.len() > 4 * MAX_UNDONE);
            all.extend(packet::encode(&Packet::ping(None)));
            let (read, mut write) = tokio::io::split(theirs);
            let writes = async move { write.write_all(&all).await.map(|()| write) };
            let writes = crate::task::spawn(writes);

            let idle = || tokio::time::sleep(2 * WRITE_WAIT);
            idle().await;
            assert!(kvm.len() * size >= MAX_UNDONE - size, "{}", kvm.len());
            // Meanwhile the other direction goes on.
            say(&tx, Packet::ping(Some("still here")));
            let mut lines = BufReader::new(read).lines();
            while !(lines.next_line().await.expect("read").expect("a line")).contains("still here")
            {
            }
            for n in numbers.clone() {
                let Some(KvmEvent::IncomingPacket { packet, room, .. }) = kvm.recv().await else {
                    panic!("an input");
                };
                assert_eq!(packet.body_i64("route"), Some(n.into()), "in order");
                if n % 100 == 0 {
                    idle().await;
                }
                // With the one that is being done.
                let waits = (kvm.len() + 1) * size;
                assert!(waits < MAX_UNDONE + 2 * size, "{waits} bytes after {n}");
                drop(room);
            }
            let open = writes.await.expect("no panic").expect("all is taken");
            idle().await;
            assert_eq!(ctx.registry.borrow().devices[&id].pings_received, 1);
            assert!(!task.is_finished());

            // Full again, and still it can be ended.
            let mut write = open;
            let more: Vec<u8> = numbers
                .clone()
                .flat_map(|n| packet::encode(&events(n)))
                .collect();
            let writes = crate::task::spawn(async move { write.write_all(&more).await });
            idle().await;
            assert!(!writes.is_finished());
            // Another link does not wait for this one.
            let (ours, mut other) = tokio::io::duplex(1000);
            let (_tx, mut rx) = mpsc::unbounded_channel();
            let ping = packet::encode(&Packet::ping(None));
            other.write_all(&ping).await.expect("room");
            let (reader, mut writer) = tokio::io::split(ours);
            let mut reader = BufReader::new(reader);
            let ends = (&mut reader, &mut writer);
            let carried = carry(&ctx, (&id, 1), ends, &mut rx, || None, addr);
            let carried = tokio::time::timeout(2 * WRITE_WAIT, carried).await;
            assert!(carried.is_err(), "it goes on");
            assert_eq!(ctx.registry.borrow().devices[&id].pings_received, 2);
            assert!(tx.send(LinkMsg::Close).is_ok());
            assert_eq!(task.await.expect("no panic"), End::Ours);
            tokio::time::resume();
        };
        in_time(async {
            test(0, 5000).await;
            test(20_000, 50).await;
        })
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_device_that_takes_nothing_cannot_fill_the_memory() {
        let test = async {
            let (ctx, id, theirs, mut link) = not_reading().await;
            let long = "x".repeat(900_000);
            let addr = theirs.get_ref().0.local_addr().expect("address");
            for _ in 0..MAX_WAITING / long.len() - 1 {
                say(&link.tx, Packet::ping(Some(&long)));
            }
            let is_over = tokio::time::timeout(Duration::from_millis(300), &mut link.task);
            assert!(is_over.await.is_err(), "so much may wait");
            say(&link.tx, Packet::ping(Some(&long)));
            let ends = tokio::time::timeout(LONG, link.task).await;
            ends.expect("the link ends").expect("no panic");
            assert!(!ctx.registry.borrow().has_link(&id));
            assert_eq!(link.ended.try_recv(), Ok((id, addr, true)), "called again");
        };
        tokio::task::LocalSet::new().run_until(test).await;
    }

    /// What the device does after it was checked.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum After {
        Answers,
        /// The same, but nothing is sent that it could answer.
        Quiet,
        /// Its program hangs, and something is always on the way to it.
        Busy,
        /// Its program hangs, and its system has no more room for what we send.
        Hangs,
        /// Nothing gets there any more.
        Gone,
        /// It answers, and is gone when it is checked again.
        GoneLater,
        /// It is gone, but not for long.
        BackSoon,
        /// It is gone, but nobody asks whether it is there.
        Unasked,
    }

    /// Whether this end of a connection within this computer is there for the other one. If not, that one
    /// hears nothing, as if the network was gone. Needs no rights.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn is_there(socket: &socket2::Socket, there: bool) {
        // What comes is dropped: nothing here has so many hops left.
        #[cfg(target_os = "linux")]
        let (option, value) = (libc::IP_MINTTL, if there { 0 } else { 255 });
        // What it answers has to leave through the network card, and there is no way.
        #[cfg(target_os = "macos")]
        let (option, value) = (
            libc::IP_BOUND_IF,
            if there {
                0
            } else {
                // SAFETY: the name ends with a zero.
                unsafe { libc::if_nametoindex(c"en0".as_ptr()) }
            },
        );
        let len = libc::socklen_t::try_from(size_of_val(&value)).expect("small");
        let (fd, value) = (socket.as_raw_fd(), (&raw const value).cast());
        // SAFETY: `value` points to `len` bytes that live until the call is over.
        let done = unsafe { libc::setsockopt(fd, libc::IPPROTO_IP, option, value, len) };
        assert_eq!(done, 0);
    }

    /// The time until the link ends, if it does.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    async fn ends_after(after: After) -> Option<Duration> {
        let it = paired().await;
        let (ctx, id) = (it.ctx, it.id);
        let (ended_tx, mut ended) = mpsc::unbounded_channel();
        ctx.registry.borrow_mut().set_ended_tx(ended_tx);
        // Room for what is sent to the one that hangs, more on this side than on that one.
        let sending = SockRef::from(it.ours.get_ref().0).set_send_buffer_size(2_000_000);
        sending.expect("a large buffer");
        let ours = it.ours.get_ref().0.as_raw_fd();
        let theirs = (SockRef::from(it.theirs.get_ref().0).try_clone()).expect("their socket");
        let link = run_after_tls(
            Rc::clone(&ctx),
            it.ours,
            it.addr,
            it.their_cert,
            None,
            None,
            None,
        );
        let link = crate::task::spawn(link);
        let (read, mut write) = tokio::io::split(it.theirs);
        write.write_all(&hello(&id)).await.expect("write");
        write.flush().await.expect("flush");
        let mut lines = BufReader::new(read).lines();
        let tx = sender(&ctx, &id).await;
        let ping = |text: &str| assert!(tx.send(LinkMsg::Send(Packet::ping(Some(text)))).is_ok());
        let check = || assert!(tx.send(LinkMsg::Check).is_ok());
        // The answer to the start of the link may come late, and counts as one.
        while wire(ours).expect("this system says it").0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }

        let start = Instant::now();
        if after == After::Hangs {
            theirs.set_recv_buffer_size(10_000).expect("a small buffer");
            ping(&"x".repeat(300_000));
        }
        if matches!(after, After::Gone | After::BackSoon | After::Unasked) {
            is_there(&theirs, false);
        }
        if after != After::Unasked {
            check();
        }
        if after != After::Quiet {
            ping("after the check");
        }

        let later = async {
            if after == After::GoneLater {
                tokio::time::sleep(ANSWER_WAIT * 7 / 6).await;
                is_there(&theirs, false);
                check();
                ping("after the second check");
            }
            tokio::time::sleep(ANSWER_WAIT / 3).await;
            if after == After::BackSoon {
                is_there(&theirs, true);
            }
            tokio::time::sleep(ANSWER_WAIT / 2).await;
            if after != After::Unasked {
                // Another one gives it no more time.
                check();
            }
            // Until the second one would be over, too.
            let end = Instant::now() + ANSWER_WAIT * 7 / 6;
            while Instant::now() < end {
                if after == After::Busy {
                    ping("more");
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::select! {
            _ = link => {
                assert!(!ctx.registry.borrow().has_link(&id));
                assert_eq!(ended.recv().await, Some((id, it.addr, true)), "called again");
                return Some(start.elapsed());
            }
            () = later => {}
        }
        assert!(ctx.registry.borrow().has_link(&id));
        if !matches!(after, After::Unasked | After::GoneLater) {
            ping("after the check");
            (theirs.set_recv_buffer_size(2_000_000)).expect("a large buffer again");
            while !(lines.next_line().await.expect("read").expect("a line"))
                .contains("after the check")
            {}
        }
        None
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test(flavor = "current_thread")]
    async fn a_check_ends_only_the_link_to_a_device_that_is_gone() {
        let check = async |after| {
            let ends = tokio::time::timeout(10 * ANSWER_WAIT, ends_after(after)).await;
            ends.unwrap_or_else(|_| panic!("{after:?} takes too long"))
        };
        let all = async {
            tokio::join!(
                check(After::Answers),
                check(After::Quiet),
                check(After::Busy),
                check(After::Hangs),
                check(After::BackSoon),
                check(After::Unasked),
                check(After::Gone),
                check(After::GoneLater)
            )
        };
        let ends = tokio::task::LocalSet::new().run_until(all).await;
        let (answers, quiet, busy, hangs, back, unasked, gone, later) = ends;
        assert_eq!((answers, quiet, busy, hangs), (None, None, None, None));
        assert_eq!((back, unasked), (None, None));
        for (ends, wait) in [(gone, ANSWER_WAIT), (later, ANSWER_WAIT * 13 / 6)] {
            let ends = ends.expect("the link ends");
            // A busy computer can be late. But if the other check, 5/6 later, had begun the wait anew, it would end there.
            assert!(
                ends >= wait && ends < wait + ANSWER_WAIT * 5 / 6,
                "{ends:?}"
            );
        }
    }

    // Review fix (PR #4): a read cancelled halfway through a line must not lose its bytes.
    #[tokio::test(flavor = "current_thread")]
    async fn read_line_survives_cancellation_mid_line() {
        let (mut tx, rx) = tokio::io::duplex(64);
        let mut reader = BufReader::new(rx);
        let mut buf = Vec::new();

        tx.write_all(b"{\"id\":1,").await.expect("write first half");
        let first = tokio::time::timeout(
            Duration::from_millis(50),
            read_line_limited(&mut reader, &mut buf, 1024),
        )
        .await;
        assert!(
            first.is_err(),
            "no full line yet, so the read must still be pending"
        );

        tx.write_all(b"\"type\":\"x\"}\n")
            .await
            .expect("write second half");
        match read_line_limited(&mut reader, &mut buf, 1024)
            .await
            .expect("read")
        {
            ReadLine::Line(line) => assert_eq!(line, b"{\"id\":1,\"type\":\"x\"}"),
            _ => panic!("expected the whole line"),
        }
        assert!(buf.is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn read_line_too_large_clears_buffer() {
        let (mut tx, rx) = tokio::io::duplex(64);
        let mut reader = BufReader::new(rx);
        let mut buf = Vec::new();
        // With its end and without.
        for text in ["0123456789\n", "0123456789"] {
            tx.write_all(text.as_bytes()).await.expect("write");
            let read = read_line_limited(&mut reader, &mut buf, 5).await;
            assert!(matches!(read.expect("read"), ReadLine::TooLarge));
            assert!(buf.is_empty());
            // All of it is still to come.
            assert_eq!(reader.buffer(), text.as_bytes());
            reader.consume(text.len());
        }
    }
}
