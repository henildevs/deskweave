// SPDX-License-Identifier: GPL-3.0-only

//! The way between the two ends: QUIC on the socket that the service opened. Whoever is seen calls, so it knows the other
//! one before anything of its screen leaves.

mod window;

use std::any::Any;
use std::cell::Cell;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use quinn::congestion::{Controller, ControllerFactory};
use quinn::{
    AckFrequencyConfig, ClientConfig, Connection, ConnectionError, Endpoint, EndpointConfig,
    IdleTimeout, ReadError, ReadExactError, RecvStream, SendStream, ServerConfig, TokioRuntime,
    TransportConfig, VarInt,
};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

use crate::end::End;
use crate::keys::Mine;
use crate::line::Peer;
use crate::message::{FromView, HEAD};
use crate::tiles::LARGEST_PART;
use window::Window;

/// From the yes to the connection.
const TIME_TO_CONNECT: Duration = Duration::from_secs(10);
/// One call. The first ones may be lost, or come before the other end listens.
const ONE_CALL: Duration = Duration::from_secs(3);
const BEFORE_THE_NEXT_CALL: Duration = Duration::from_millis(200);
/// Without a byte for so long the session is over.
const SILENCE: Duration = Duration::from_secs(10);
/// QUIC itself asks the other end after so long, if nothing else went out. So a way that is back after 7 s is noticed in time.
const ALIVE: Duration = Duration::from_secs(1);
// Also after 8 s there has to be time for the next question, before QUIC gives up.
const _: () = assert!(8 + ALIVE.as_secs() <= SILENCE.as_secs() - ALIVE.as_secs());
/// For the goodbye to arrive.
const GOODBYE: Duration = Duration::from_millis(300);
/// For the last packet to go out.
const LAST: Duration = Duration::from_millis(100);
/// There and back, before the first packet has come back.
pub const FIRST_WAY: Duration = Duration::from_millis(30);
/// Calls that have a place at the same time: from the address that the service named, and from all others together.
const CALLS: usize = 8;
/// Parts that are on the way at the same time.
pub const PARTS: usize = 32;

/// The view that was let in, or the call that succeeded.
pub struct Way {
    endpoint: Endpoint,
    pub connection: Connection,
    /// What a number of the other end means.
    reason: fn(u64) -> End,
}

/// For the side whose screen is seen. Also gives the lasting stream of the view, and whether anybody can see it: only
/// when it has said so do both know each other. With `stop` it is over before that. The view may already believe that it
/// was let in, so it hears of it, too.
pub async fn call(
    socket: UdpSocket,
    mine: &Mine,
    peer: Peer,
    stop: impl Future<Output = End>,
) -> Result<(Way, RecvStream, bool), End> {
    let crypto = mine.to_call(peer.key).map_err(|_| End::Broken)?;
    let mut config = ClientConfig::new(Arc::new(crypto));
    config.transport_config(transport(1, 64 * 1024));
    let mut endpoint = open(socket, None)?;
    endpoint.set_default_client_config(config);
    let mut why = End::Silent;
    let met = Cell::new(None);
    let calls = async {
        loop {
            match timeout(ONE_CALL, one_call(&endpoint, peer.address, &met)).await {
                Ok(Ok(all)) => return all,
                Ok(Err(e)) if is_another_key(&e) => why = End::Refused,
                Ok(Err(_)) | Err(_) => {}
            }
            // The view hears at once that this call is over, and can end, too.
            drop(met.take());
            sleep(BEFORE_THE_NEXT_CALL).await;
        }
    };
    let stopped = tokio::select! {
        called = timeout(TIME_TO_CONNECT, calls) => Ok(called),
        end = stop => Err(end),
    };
    let way = |connection| Way {
        endpoint,
        connection,
        reason: End::from_view,
    };
    match stopped {
        Ok(called) => {
            let (connection, stream, seen) = called.map_err(|_| why)??;
            Ok((way(connection), stream, seen))
        }
        Err(end) => {
            if let Some(connection) = met.take() {
                way(connection).close(end, None).await;
            }
            Err(end)
        }
    }
}

async fn one_call(
    endpoint: &Endpoint,
    to: SocketAddr,
    met: &Cell<Option<Connection>>,
) -> Result<Result<(Connection, RecvStream, bool), End>, ConnectionError> {
    // The name is not used: a key says who it is.
    let Ok(connecting) = endpoint.connect(to, "weave") else {
        return Err(ConnectionError::LocallyClosed);
    };
    let connection = connecting.await?;
    met.set(Some(connection.clone()));
    let mut stream = connection.accept_uni().await?;
    match read_from_view(&connection, &mut stream).await {
        Ok(FromView::Seen(is)) => Ok(Ok((connection, stream, is))),
        said => match (connection.close_reason(), said) {
            // It was the right one, and has said goodbye already. We have answered that.
            (Some(ConnectionError::LocallyClosed), Err(end)) => Ok(Err(end)),
            (why, _) => Err(why.unwrap_or(ConnectionError::LocallyClosed)),
        },
    }
}

/// Another key than the one that the paired link named, at one end or the other.
fn is_another_key(e: &ConnectionError) -> bool {
    /// The first error of TLS in QUIC (RFC 9001, 4.8).
    const TLS: u64 = 0x100;
    let code = match e {
        ConnectionError::TransportError(e) => e.code.into(),
        ConnectionError::ConnectionClosed(e) => e.error_code.into(),
        _ => return false,
    };
    (TLS..TLS + 0x100).contains(&code)
}

/// For the side that looks. A call that fails does not use up the session. Also gives our lasting stream.
pub async fn answer(
    socket: UdpSocket,
    mine: &Mine,
    peer: Peer,
    seen: bool,
) -> Result<(Way, SendStream), End> {
    // Where only answers may come in, this makes theirs one. If it gets lost afterwards, that does not matter.
    let _ = socket.send_to(b"W", for_socket(&socket, peer.address));
    let crypto = mine.to_answer(peer.key).map_err(|_| End::Broken)?;
    let mut config = ServerConfig::with_crypto(Arc::new(crypto));
    config.transport_config(transport(PARTS as u32 * 2, 4 * 1024 * 1024));
    // Nobody goes on from another address.
    config.migration(false);
    config.max_incoming(CALLS * 2);
    config.incoming_buffer_size(64 * 1024);
    config.incoming_buffer_size_total(1024 * 1024);
    let endpoint = open(socket, Some(config))?;
    let answered = timeout(
        TIME_TO_CONNECT,
        first_good_call(&endpoint, peer.address.ip(), seen),
    );
    let (connection, stream) = answered.await.map_err(|_| End::Silent)??;
    endpoint.set_server_config(None);
    let way = Way {
        endpoint,
        connection,
        reason: End::from_show,
    };
    Ok((way, stream))
}

async fn first_good_call(
    endpoint: &Endpoint,
    expected: IpAddr,
    seen: bool,
) -> Result<(Connection, SendStream), End> {
    // Anybody in the network can call. That must not keep out the one who should.
    let (mut theirs, mut others) = (JoinSet::new(), JoinSet::new());
    loop {
        tokio::select! {
            incoming = endpoint.accept() => {
                let incoming = incoming.ok_or(End::Broken)?;
                // Each one is answered once before it takes a place. So we know that its address is right.
                if incoming.may_retry() {
                    let _ = incoming.retry();
                    continue;
                }
                let is_theirs = incoming.remote_address().ip().to_canonical() == expected.to_canonical();
                let calls = if is_theirs { &mut theirs } else { &mut others };
                if calls.len() < CALLS {
                    calls.spawn(timeout(ONE_CALL, async move {
                        let connection = incoming.accept().ok()?.await.ok()?;
                        let mut stream = connection.open_uni().await.ok()?;
                        stream.write_all(&FromView::Seen(seen).write()).await.ok()?;
                        Some((connection, stream))
                    }));
                } else {
                    incoming.ignore();
                }
            }
            Some(done) = theirs.join_next() => if let Ok(Ok(Some(good))) = done { return Ok(good) },
            Some(done) = others.join_next() => if let Ok(Ok(Some(good))) = done { return Ok(good) },
        }
    }
}

/// A socket for both kinds of addresses wants the long form of the short ones.
fn for_socket(socket: &UdpSocket, to: SocketAddr) -> SocketAddr {
    match (socket.local_addr(), to.ip()) {
        (Ok(SocketAddr::V6(_)), IpAddr::V4(ip)) => {
            SocketAddr::new(ip.to_ipv6_mapped().into(), to.port())
        }
        _ => to,
    }
}

fn open(socket: UdpSocket, config: Option<ServerConfig>) -> Result<Endpoint, End> {
    let ours = EndpointConfig::default();
    Endpoint::new(ours, config, socket, Arc::new(TokioRuntime)).map_err(|_| End::Broken)
}

/// `streams` and `bytes`: what the other end may send before we have read it.
fn transport(streams: u32, bytes: u32) -> Arc<TransportConfig> {
    let mut acks = AckFrequencyConfig::default();
    acks.max_ack_delay(Some(Duration::from_millis(2)))
        .ack_eliciting_threshold(4u32.into());
    let mut config = TransportConfig::default();
    config
        .max_concurrent_uni_streams(streams.into())
        .max_concurrent_bidi_streams(0u32.into())
        .datagram_receive_buffer_size(None)
        .stream_receive_window(bytes.min((LARGEST_PART + HEAD) as u32).into())
        .receive_window(bytes.into())
        .send_window(4 * window::MOST)
        .initial_rtt(FIRST_WAY)
        .ack_frequency_config(Some(acks))
        .keep_alive_interval(Some(ALIVE))
        // The first PING after the last word of the other end starts this time once more.
        .max_idle_timeout(IdleTimeout::try_from(SILENCE - ALIVE).ok())
        // Measured like this: 64 KB at once from the card is what a weak Wi-Fi loses at once.
        .enable_segmentation_offload(false)
        .congestion_controller_factory(Arc::new(New));
    Arc::new(config)
}

impl Way {
    /// Tells the other end why, on a stream of ours, and waits a moment until it knows. If that one was first, its reason
    /// counts.
    pub async fn close(self, end: End, stream: Option<SendStream>) -> End {
        let number = end.number().into();
        let goodbye = async {
            let stream = match stream {
                Some(stream) => Ok(stream),
                None => self.connection.open_uni().await,
            };
            if let Ok(mut stream) = stream {
                self.makes_room();
                // This is sent again until it has arrived. What closes the connection is sent only once.
                let _ = stream.reset(number);
            }
            // The other end does that when it has read it.
            self.connection.closed().await;
        };
        let end = match self.connection.close_reason() {
            Some(e) => self.why_closed(&e, end),
            None => {
                let _ = timeout(GOODBYE, goodbye).await;
                end
            }
        };
        self.makes_room();
        self.connection.close(number, b"");
        let _ = timeout(LAST, self.endpoint.wait_idle()).await;
        end
    }

    /// If the other end can hear us but we do not hear it, the window stays full, and the goodbye would wait in front of it
    /// until we are gone.
    fn makes_room(&self) {
        if let Ok(asks) = self
            .connection
            .congestion_state()
            .into_any()
            .downcast::<Asks>()
        {
            asks.1.store(true, Ordering::Relaxed);
        }
    }

    fn why_closed(&self, e: &ConnectionError, ours: End) -> End {
        match e {
            ConnectionError::LocallyClosed => ours,
            ConnectionError::ApplicationClosed(said) => (self.reason)(said.error_code.into()),
            ConnectionError::TimedOut | ConnectionError::Reset => End::Silent,
            _ => End::Broken,
        }
    }
}

/// Nothing more comes on a stream.
pub struct Over {
    end: End,
    /// With this number the other end said it.
    said: Option<VarInt>,
}

impl From<End> for Over {
    fn from(end: End) -> Self {
        Self { end, said: None }
    }
}

impl Over {
    pub fn new(e: &ReadExactError, reason: fn(u64) -> End) -> Self {
        match e {
            ReadExactError::ReadError(ReadError::Reset(number)) => Self {
                end: reason((*number).into()),
                said: Some(*number),
            },
            _ => End::Broken.into(),
        }
    }

    /// Lets the other end know that its goodbye has arrived. It waits for that.
    pub fn answer(self, connection: &Connection) -> End {
        if let Some(number) = self.said {
            connection.close(number, b"");
        }
        self.end
    }
}

/// The next message of the view.
pub async fn read_from_view(
    connection: &Connection,
    stream: &mut RecvStream,
) -> Result<FromView, End> {
    let over = |e| Over::new(&e, End::from_view).answer(connection);
    let mut head = [0; HEAD];
    let mut content = [0; FromView::LONGEST];
    stream.read_exact(&mut head).await.map_err(over)?;
    let length = FromView::length(head).map_err(|_| End::Broken)?;
    let content = &mut content[..length];
    stream.read_exact(content).await.map_err(over)?;
    FromView::read(head, content).map_err(|_| End::Broken)
}

/// Lets QUIC ask [`Window`]. All clones share the second: the next packet may go out, however much is under way.
#[derive(Clone)]
struct Asks(Window, Arc<AtomicBool>);

struct New;

impl ControllerFactory for New {
    fn build(self: Arc<Self>, now: Instant, _: u16) -> Box<dyn Controller> {
        Box::new(Asks(Window::new(now), Arc::default()))
    }
}

impl Controller for Asks {
    fn on_sent(&mut self, now: Instant, bytes: u64, number: u64) {
        self.0.sent(now, number, bytes);
        self.1.store(false, Ordering::Relaxed);
    }

    fn on_congestion_event(&mut self, _: Instant, _: Instant, _: bool, lost: u64) {
        // A line can also mark packets instead of losing them. That says the same, with 0 bytes.
        self.0.lost(if lost == 0 { 1_400 } else { lost });
    }

    fn on_end_acks(&mut self, now: Instant, under_way: u64, _: bool, newest: Option<u64>) {
        self.0.arrived(now, under_way, newest);
    }

    fn on_mtu_update(&mut self, _: u16) {}

    fn window(&self) -> u64 {
        let bytes = self.0.bytes(Instant::now());
        if self.1.load(Ordering::Relaxed) {
            return bytes.max(self.0.one_more());
        }
        bytes
    }

    fn clone_box(&self) -> Box<dyn Controller> {
        Box::new(self.clone())
    }

    fn initial_window(&self) -> u64 {
        self.0.bytes(Instant::now())
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        self
    }
}

#[cfg(test)]
pub mod tests;
