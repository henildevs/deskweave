// SPDX-License-Identifier: GPL-3.0-only

pub mod lane;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod receiver;
pub mod service;
#[cfg(target_os = "linux")]
pub mod wayland;
#[cfg(target_os = "linux")]
pub mod x11;

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::rc::Rc;
use std::time::{Duration, Instant};

#[cfg(any(target_os = "linux", target_os = "macos"))]
use input_event::{Event, KeyboardEvent, PointerEvent};
use log::{debug, warn};
use serde_json::{Value, json};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc::UnboundedSender, oneshot};

use crate::devices::LinkMsg;
use crate::packet::{self, Packet};

use self::lane::{
    EventKind, InputEvent, LaneBody, LaneKey, MAX_DATAGRAM_LEN, RawLaneKeys, ReplayWindow,
    ScrollAxis,
};
use self::receiver::{Edge, InjectOp, MoveTotals, Receiver, Via};

/// Most events in one `deskweave.kvm.events` packet. A TLS line has room for many thousands, and
/// injecting them all would hold up everything else the daemon does.
const MAX_EVENTS_PER_TLS_PACKET: usize = 256;
/// How long a backend may take to close. The portal is asked over D-Bus and may never answer.
const SHUTDOWN_WAIT: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 2000 });

/// Requests to the task that owns the [`KvmManager`].
pub enum KvmCtl {
    Status(oneshot::Sender<Value>),
    SetReceive {
        enable: bool,
        reply: oneshot::Sender<Value>,
    },
    /// The backend that [`KvmManager::start_receiving`] opened in the background.
    BackendOpened(Backend),
}

pub fn bind_lane_socket() -> std::io::Result<(Rc<UdpSocket>, u16)> {
    let std_sock = std::net::UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))?;
    std_sock.set_nonblocking(true)?;
    let port = std_sock.local_addr()?.port();
    let sock = UdpSocket::from_std(std_sock)?;
    Ok((Rc::new(sock), port))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn op_to_event(op: InjectOp) -> Option<Event> {
    match op {
        InjectOp::Warp { .. } => None,
        InjectOp::Move { dx, dy } => Some(Event::Pointer(PointerEvent::Motion { time: 0, dx, dy })),
        InjectOp::Button { code, pressed } => Some(Event::Pointer(PointerEvent::Button {
            time: 0,
            button: u32::from(code),
            state: u32::from(pressed),
        })),
        InjectOp::Key { code, pressed } => Some(Event::Keyboard(KeyboardEvent::Key {
            time: 0,
            key: u32::from(code),
            state: u8::from(pressed),
        })),
        InjectOp::Scroll { axis, v120 } => Some(Event::Pointer(PointerEvent::AxisDiscrete120 {
            axis: axis.to_wire(),
            value: v120,
        })),
        InjectOp::ScrollSmooth { axis, value } => Some(Event::Pointer(PointerEvent::Axis {
            time: 0,
            axis: axis.to_wire(),
            value,
        })),
    }
}

pub enum Backend {
    #[cfg(target_os = "linux")]
    X11(Box<x11::X11Backend>),
    #[cfg(target_os = "linux")]
    Wayland(wayland::WaylandBackend),
    #[cfg(target_os = "macos")]
    Macos(macos::MacosBackend),
    None {
        reason: String,
    },
    #[cfg(test)]
    Recording(tests::Recorder),
}

/// Which input systems to try: `(Wayland, X11)`. In a Wayland session X11 means Xwayland, where
/// injected input reaches only X11 windows, so it is not a fallback for a failed Wayland backend.
#[cfg(target_os = "linux")]
fn systems_to_try(wayland_set: bool, x11_set: bool, session: Option<&str>) -> (bool, bool) {
    let wayland = wayland_set || session == Some("wayland");
    (wayland, x11_set && (!wayland || session == Some("x11")))
}

impl Backend {
    pub fn none(reason: impl Into<String>) -> Self {
        Self::None {
            reason: reason.into(),
        }
    }

    pub async fn open() -> Self {
        #[cfg(target_os = "macos")]
        {
            match macos::MacosBackend::open().await {
                Ok(b) => Self::Macos(b),
                Err(reason) => {
                    warn!("kvm: backend unavailable: {reason}");
                    Self::None { reason }
                }
            }
        }

        #[cfg(target_os = "linux")]
        {
            let is_set = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
            let (try_wayland, try_x11) = systems_to_try(
                is_set("WAYLAND_DISPLAY"),
                is_set("DISPLAY"),
                std::env::var("XDG_SESSION_TYPE").ok().as_deref(),
            );
            let mut reason = "no display".to_owned();
            if try_wayland {
                match wayland::WaylandBackend::open().await {
                    Ok(b) => return Self::Wayland(b),
                    Err(e) => reason = format!("no Wayland input emulation available ({e})"),
                }
            }
            if try_x11 {
                match x11::X11Backend::open() {
                    Ok(b) => return Self::X11(Box::new(b)),
                    Err(e) => reason = format!("X11 input emulation unavailable: {e}"),
                }
            }
            warn!("kvm: {reason}");
            Self::None { reason }
        }

        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let reason = "no display".to_owned();
            warn!("kvm: {reason}");
            Self::None { reason }
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            #[cfg(target_os = "linux")]
            Self::X11(_) => "x11",
            #[cfg(target_os = "linux")]
            Self::Wayland(b) => b.backend_name(),
            #[cfg(target_os = "macos")]
            Self::Macos(_) => "macos",
            Self::None { .. } => "none",
            #[cfg(test)]
            Self::Recording(_) => "recording",
        }
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::None { reason } => Some(reason.as_str()),
            _ => None,
        }
    }

    /// Injects one operation. An error means the backend no longer works.
    pub async fn apply(&mut self, op: InjectOp) -> Result<(), String> {
        match self {
            #[cfg(target_os = "linux")]
            Self::X11(b) => b.apply(op),
            #[cfg(target_os = "linux")]
            Self::Wayland(b) => b.apply(op).await,
            #[cfg(target_os = "macos")]
            Self::Macos(b) => b.apply(op).await,
            Self::None { .. } => Ok(()),
            #[cfg(test)]
            Self::Recording(r) => r.apply(op),
        }
    }

    pub fn clear_scroll(&mut self) {
        #[cfg(target_os = "linux")]
        if let Self::X11(b) = self {
            b.clear_scroll();
        }
    }

    pub async fn shutdown(self) {
        let closed = async {
            match self {
                #[cfg(target_os = "linux")]
                Self::X11(b) => b.shutdown(),
                #[cfg(target_os = "linux")]
                Self::Wayland(b) => b.shutdown().await,
                #[cfg(target_os = "macos")]
                Self::Macos(b) => b.shutdown().await,
                #[cfg(test)]
                Self::Recording(r) => r.shutdown().await,
                _ => {}
            }
        };
        if tokio::time::timeout(SHUTDOWN_WAIT, closed).await.is_err() {
            warn!("kvm: the input backend did not close in time; dropped it");
        }
    }
}

/// Parses a JSON-form event from `deskweave.kvm.events`.
pub fn parse_json_event(val: &Value) -> Option<InputEvent> {
    let obj = val.as_object()?;
    let seq = u32::try_from(obj.get("seq")?.as_u64()?).ok()?;
    let fence_move = u32::try_from(obj.get("moveSeq")?.as_u64()?).ok()?;
    let fence = obj.get("fence")?.as_array()?;
    if fence.len() != 2 {
        return None;
    }
    let fence_dx = fence[0].as_f64()?;
    let fence_dy = fence[1].as_f64()?;
    if !fence_dx.is_finite() || !fence_dy.is_finite() {
        return None;
    }

    let kind = if let Some(b) = obj.get("button").and_then(Value::as_object) {
        let code = u16::try_from(b.get("code")?.as_u64()?).ok()?;
        let pressed = b.get("pressed")?.as_bool()?;
        EventKind::Button { code, pressed }
    } else if let Some(k) = obj.get("key").and_then(Value::as_object) {
        let code = u16::try_from(k.get("code")?.as_u64()?).ok()?;
        let pressed = k.get("pressed")?.as_bool()?;
        EventKind::Key { code, pressed }
    } else if let Some(s) = obj.get("scroll").and_then(Value::as_object) {
        let axis = parse_axis(s.get("axis")?.as_str()?)?;
        let v120 = i32::try_from(s.get("v120")?.as_i64()?).ok()?;
        EventKind::Scroll { axis, v120 }
    } else {
        let s = obj.get("scrollSmooth").and_then(Value::as_object)?;
        let axis = parse_axis(s.get("axis")?.as_str()?)?;
        let value = s.get("value")?.as_f64()?;
        if !value.is_finite() {
            return None;
        }
        EventKind::ScrollSmooth { axis, value }
    };

    Some(InputEvent {
        seq,
        fence_move,
        fence_dx,
        fence_dy,
        kind,
    })
}

fn parse_axis(s: &str) -> Option<ScrollAxis> {
    match s {
        "vertical" => Some(ScrollAxis::Vertical),
        "horizontal" => Some(ScrollAxis::Horizontal),
        _ => None,
    }
}

pub fn parse_edge(s: &str) -> Option<Edge> {
    match s {
        "left" => Some(Edge::Left),
        "right" => Some(Edge::Right),
        "top" => Some(Edge::Top),
        "bottom" => Some(Edge::Bottom),
        _ => None,
    }
}

fn body_u32(pkt: &Packet, name: &str) -> Option<u32> {
    u32::try_from(pkt.body.get(name)?.as_u64()?).ok()
}

/// A link's input lane. It lives exactly as long as the link: the keys come from the link's TLS
/// session, so starting `tx_seq` or `replay` again under them would reuse AES-GCM nonces and
/// accept recorded input.
struct Lane {
    tx_key: LaneKey,
    rx_key: LaneKey,
    tx_seq: u64,
    replay: ReplayWindow,
}

impl Lane {
    fn new(raw: &RawLaneKeys) -> Self {
        Self {
            tx_key: LaneKey::new(&raw.tx),
            rx_key: LaneKey::new(&raw.rx),
            tx_seq: 0,
            replay: ReplayWindow::new(),
        }
    }
}

struct PeerState {
    link_id: u64,
    /// Cleared when the device is unpaired; set again if it pairs on the same link.
    paired: bool,
    peer_ip: IpAddr,
    /// `None`: everything goes over TLS.
    lane: Option<Lane>,
    receiver: Receiver,
}

/// Manages KVM receiving state across paired peers, the UDP input lane socket, and injection backend.
pub struct KvmManager {
    receive: bool,
    backend: Backend,
    /// A backend is being opened in the background; its result comes as `BackendOpened`.
    opening: bool,
    /// Answers to `receive on`, held until the backend is open.
    waiting: Vec<oneshot::Sender<Value>>,
    ctl_tx: UnboundedSender<KvmCtl>,
    pub lane_socket: Option<Rc<UdpSocket>>,
    lane_port: u16,
    peers: HashMap<String, PeerState>,
}

impl KvmManager {
    pub fn new(ctl_tx: UnboundedSender<KvmCtl>) -> Self {
        Self {
            receive: false,
            backend: Backend::none("receive off"),
            opening: false,
            waiting: Vec::new(),
            ctl_tx,
            lane_socket: None,
            lane_port: 0,
            peers: HashMap::new(),
        }
    }

    pub async fn handle_ctl(&mut self, ctl: KvmCtl) {
        match ctl {
            KvmCtl::Status(reply) => {
                let _ = reply.send(self.status_json());
            }
            KvmCtl::SetReceive { enable, reply } => {
                if enable {
                    self.start_receiving();
                } else {
                    self.stop_receiving().await;
                }
                self.waiting.push(reply);
            }
            KvmCtl::BackendOpened(backend) => self.on_backend_opened(backend).await,
        }
        if !self.opening || !self.receive {
            for reply in std::mem::take(&mut self.waiting) {
                let _ = reply.send(self.status_json());
            }
        }
    }

    /// Turns receiving on. The backend opens in its own task: on GNOME and KDE that waits for the
    /// user to answer a permission dialog, and the daemon must go on meanwhile.
    pub fn start_receiving(&mut self) {
        self.receive = true;
        if self.is_active() {
            return;
        }
        self.backend = Backend::none("starting; the desktop may be asking for permission");
        if self.opening {
            return;
        }
        self.opening = true;
        let ctl_tx = self.ctl_tx.clone();
        tokio::task::spawn_local(async move {
            let _ = ctl_tx.send(KvmCtl::BackendOpened(Backend::open().await));
        });
    }

    async fn on_backend_opened(&mut self, backend: Backend) {
        self.opening = false;
        if !self.receive {
            // Turned off while the dialog was open.
            backend.shutdown().await;
            return;
        }
        self.backend = backend;
        if self.backend.name() == "none" {
            return;
        }
        match bind_lane_socket() {
            Ok((sock, port)) => {
                debug!(
                    "kvm: listening on UDP lane port {port} with backend {}",
                    self.backend.name()
                );
                self.lane_socket = Some(sock);
                self.lane_port = port;
            }
            Err(e) => {
                let reason = format!("failed to bind input lane UDP socket: {e}");
                warn!("kvm: {reason}");
                self.close_backend(reason).await;
            }
        }
    }

    pub async fn stop_receiving(&mut self) {
        self.receive = false;
        let ops = self.end_sessions();
        self.apply_ops(ops).await;
        self.close_backend("receive off".to_owned()).await;
    }

    fn end_sessions(&mut self) -> Vec<InjectOp> {
        self.backend.clear_scroll();
        self.peers
            .values_mut()
            .flat_map(|peer| peer.receiver.end_session())
            .collect()
    }

    async fn close_backend(&mut self, reason: String) {
        self.lane_socket = None;
        self.lane_port = 0;
        std::mem::replace(&mut self.backend, Backend::none(reason))
            .shutdown()
            .await;
    }

    fn is_active(&self) -> bool {
        self.receive && self.lane_socket.is_some()
    }

    /// The device is connected and paired. Pairing again on the same link carries on with the
    /// same state (see [`Lane`]).
    pub async fn on_peer_ready(
        &mut self,
        device_id: String,
        link_id: u64,
        peer_ip: IpAddr,
        lane_keys: Option<RawLaneKeys>,
    ) {
        match self.peers.get_mut(&device_id) {
            Some(peer) if peer.link_id == link_id => peer.paired = true,
            _ => {
                self.on_link_lost(&device_id).await;
                let peer = PeerState {
                    link_id,
                    paired: true,
                    peer_ip,
                    lane: lane_keys.as_ref().map(Lane::new),
                    receiver: Receiver::new(),
                };
                self.peers.insert(device_id, peer);
            }
        }
    }

    pub async fn on_unpaired(&mut self, device_id: &str) {
        if let Some(peer) = self.peers.get_mut(device_id) {
            peer.paired = false;
            let ops = peer.receiver.end_session();
            self.backend.clear_scroll();
            self.apply_ops(ops).await;
        }
    }

    pub async fn on_link_lost(&mut self, device_id: &str) {
        self.on_unpaired(device_id).await;
        self.peers.remove(device_id);
    }

    pub async fn handle_packet(
        &mut self,
        device_id: &str,
        pkt: Packet,
        reply_tx: Option<UnboundedSender<LinkMsg>>,
    ) {
        if !self.is_active() {
            debug!(
                "kvm: dropping {} from {device_id} (not receiving)",
                pkt.packet_type
            );
            return;
        }
        let Some(peer) = self.peers.get_mut(device_id).filter(|p| p.paired) else {
            debug!("kvm: ignoring {} without link keys", pkt.packet_type);
            return;
        };
        let Some(route) = body_u32(&pkt, "route") else {
            debug!("kvm: ignoring {} without a valid route", pkt.packet_type);
            return;
        };
        let now = Instant::now();
        peer.receiver.heard(now);
        let ops = match pkt.packet_type.as_str() {
            packet::TYPE_KVM_ENTER => {
                let Some(edge) = pkt.body_str("edge").and_then(parse_edge) else {
                    debug!("kvm: ignoring enter without valid edge from {device_id}");
                    return;
                };
                let position = pkt
                    .body
                    .get("position")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.5)
                    .clamp(0.0, 1.0);
                let Some(ops) = peer.receiver.on_enter(route, edge, position, now) else {
                    debug!("kvm: ignoring enter with used route {route} from {device_id}");
                    return;
                };
                self.backend.clear_scroll();
                if let Some(tx) = reply_tx {
                    let reply = Packet::kvm_lane(if peer.lane.is_some() {
                        self.lane_port
                    } else {
                        0
                    });
                    let _ = tx.send(LinkMsg::Send(packet::encode(&reply)));
                }
                debug!("kvm: entered route {route} from {device_id}");
                ops
            }
            packet::TYPE_KVM_LEAVE => {
                debug!("kvm: left route {route} from {device_id}");
                self.backend.clear_scroll();
                peer.receiver.on_leave(route)
            }
            packet::TYPE_KVM_MOVE => {
                let number = |name: &str| pkt.body.get(name).and_then(Value::as_f64);
                let (Some(move_seq), Some(dx), Some(dy)) =
                    (body_u32(&pkt, "moveSeq"), number("dx"), number("dy"))
                else {
                    return;
                };
                let totals = MoveTotals { move_seq, dx, dy };
                peer.receiver.on_move(route, None, totals)
            }
            packet::TYPE_KVM_EVENTS => {
                let Some(raw_events) = pkt.body.get("events").and_then(Value::as_array) else {
                    return;
                };
                if raw_events.len() > MAX_EVENTS_PER_TLS_PACKET {
                    warn!("kvm: ignoring {} events in one packet", raw_events.len());
                    return;
                }
                let events: Vec<InputEvent> =
                    raw_events.iter().filter_map(parse_json_event).collect();
                peer.receiver.on_events(route, &events, Via::Tls)
            }
            _ => return,
        };
        self.apply_ops(ops).await;
    }

    pub async fn handle_datagram(&mut self, data: &[u8], from: SocketAddr) {
        if !self.is_active() || data.len() > MAX_DATAGRAM_LEN {
            return;
        }
        let src_ip = from.ip().to_canonical();
        let now = Instant::now();

        // Only try keys of connected paired peers matching the source IP.
        let Some((receiver, lane, (seq, body))) = self
            .peers
            .values_mut()
            .filter(|peer| peer.paired && peer.peer_ip == src_ip)
            .find_map(|peer| {
                let lane = peer.lane.as_mut()?;
                let opened = lane.rx_key.open_body(data)?;
                Some((&mut peer.receiver, lane, opened))
            })
        else {
            return;
        };
        if !lane.replay.check_and_mark(seq) {
            return;
        }
        receiver.heard(now);

        let ops = match body {
            LaneBody::Move {
                route,
                move_seq,
                event_seq,
                dx,
                dy,
            } => {
                let totals = MoveTotals { move_seq, dx, dy };
                receiver.on_move(route, Some(event_seq), totals)
            }
            LaneBody::Events { route, events } => receiver.on_events(route, &events, Via::Lane),
            LaneBody::Ping { t_us } => {
                lane.tx_seq += 1;
                if let Some(sock) = &self.lane_socket
                    && let Some(pong) = lane.tx_key.seal_body(lane.tx_seq, &LaneBody::Pong { t_us })
                {
                    let _ = sock.send_to(&pong, from).await;
                }
                return;
            }
            LaneBody::Pong { .. } => return,
        };
        self.apply_ops(ops).await;
    }

    pub fn next_timer_deadline(&self) -> Option<Instant> {
        self.peers
            .values()
            .filter_map(|peer| peer.receiver.next_silence_deadline())
            .min()
    }

    pub async fn on_tick(&mut self) {
        self.tick(Instant::now()).await;
    }

    async fn tick(&mut self, now: Instant) {
        let ops = self
            .peers
            .values_mut()
            .flat_map(|peer| peer.receiver.on_tick(now))
            .collect();
        self.apply_ops(ops).await;
    }

    async fn apply_ops(&mut self, ops: Vec<InjectOp>) {
        for op in ops {
            if let Err(e) = self.backend.apply(op).await {
                // The display server or the portal session is gone, and every held key with it.
                let reason = format!("{} input stopped working: {e}", self.backend.name());
                warn!("kvm: {reason}; turn receiving on again to retry");
                self.end_sessions();
                self.close_backend(reason).await;
                return;
            }
        }
    }

    pub fn status_json(&self) -> Value {
        let mut sessions: Vec<Value> = self
            .peers
            .iter()
            .filter_map(|(id, peer)| {
                let route = peer.receiver.active_route()?;
                Some(json!({
                    "from": id,
                    "route": route,
                    "pressed": peer.receiver.pressed_count(),
                }))
            })
            .collect();
        sessions.sort_by(|a, b| a["from"].as_str().cmp(&b["from"].as_str()));

        let backend = self.backend.name();
        let mut obj = json!({
            "receive": self.receive,
            "backend": backend,
            "lanePort": self.lane_port,
            "sessions": sessions,
        });
        if backend == "none"
            && let Some(reason) = self.backend.reason()
            && let Some(map) = obj.as_object_mut()
        {
            map.insert("reason".to_owned(), json!(reason));
        }
        obj
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    /// Backend that writes down what it is asked to inject, until it is told to fail.
    #[derive(Clone, Default)]
    pub struct Recorder {
        ops: Rc<RefCell<Vec<InjectOp>>>,
        broken: Rc<Cell<bool>>,
        hangs: Rc<Cell<bool>>,
    }

    impl Recorder {
        pub fn apply(&mut self, op: InjectOp) -> Result<(), String> {
            if self.broken.get() {
                return Err("connection closed".to_owned());
            }
            self.ops.borrow_mut().push(op);
            Ok(())
        }

        pub async fn shutdown(self) {
            if self.hangs.get() {
                std::future::pending().await
            }
        }

        fn take(&self) -> Vec<InjectOp> {
            self.ops.take()
        }
    }

    const PEER: &str = "peer";
    const LOCALHOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
    const TX: [u8; 32] = [1; 32];
    const RX: [u8; 32] = [2; 32];

    fn keys() -> Option<RawLaneKeys> {
        Some(RawLaneKeys { tx: TX, rx: RX })
    }

    /// A receiving manager with one paired peer on link 1, driven like the daemon's loop does.
    struct Rig {
        mgr: KvmManager,
        rec: Recorder,
        peer_sock: UdpSocket,
    }

    impl Rig {
        async fn new() -> Self {
            let (ctl_tx, _) = tokio::sync::mpsc::unbounded_channel();
            let mut mgr = KvmManager::new(ctl_tx);
            let rec = Recorder::default();
            mgr.receive = true;
            mgr.on_backend_opened(Backend::Recording(rec.clone())).await;
            assert!(mgr.is_active());
            mgr.on_peer_ready(PEER.to_owned(), 1, LOCALHOST, keys())
                .await;
            let peer_sock = UdpSocket::bind("127.0.0.1:0").await.expect("bind");
            Self {
                mgr,
                rec,
                peer_sock,
            }
        }

        async fn packet(&mut self, packet_type: &str, body: Value) {
            let Value::Object(body) = body else {
                panic!("object")
            };
            let pkt = Packet::new(packet_type, body);
            self.mgr.handle_packet(PEER, pkt, None).await;
        }

        async fn hold_key(&mut self, route: u32) {
            self.packet(
                packet::TYPE_KVM_ENTER,
                json!({"route": route, "edge": "left", "position": 0.5}),
            )
            .await;
            let press = json!({"seq": 1, "moveSeq": 0, "fence": [0, 0],
                "key": {"code": 30, "pressed": true}});
            self.packet(
                packet::TYPE_KVM_EVENTS,
                json!({"route": route, "events": [press]}),
            )
            .await;
            assert_eq!(self.rec.take().last(), Some(&key(true)));
        }

        async fn lane(&mut self, seq: u64, body: &LaneBody) {
            let dg = LaneKey::new(&RX).seal_body(seq, body).expect("seal");
            let from = self.peer_sock.local_addr().expect("addr");
            self.mgr.handle_datagram(&dg, from).await;
        }

        /// Sends PING with this lane number; the number of the PONG, if one comes back.
        async fn ping(&mut self, seq: u64) -> Option<u64> {
            self.lane(seq, &LaneBody::Ping { t_us: 5 }).await;
            let mut buf = [0u8; 64];
            let wait = Duration::from_millis(200);
            let (n, _) = tokio::time::timeout(wait, self.peer_sock.recv_from(&mut buf))
                .await
                .ok()?
                .expect("recv");
            let (seq, body) = LaneKey::new(&TX).open_body(&buf[..n]).expect("open");
            assert_eq!(body, LaneBody::Pong { t_us: 5 });
            Some(seq)
        }
    }

    fn key(pressed: bool) -> InjectOp {
        InjectOp::Key { code: 30, pressed }
    }

    // The link's keys survive an unpair, so its counters must too: starting again at 1 would
    // reuse AES-GCM nonces, and an emptied replay window would accept recorded input.
    #[tokio::test]
    async fn pairing_again_on_the_same_link_keeps_the_lane_counters() {
        let mut rig = Rig::new().await;
        rig.hold_key(1).await;
        assert_eq!(rig.ping(1).await, Some(1));

        rig.mgr.on_unpaired(PEER).await;
        assert_eq!(rig.rec.take(), [key(false)], "unpairing releases");
        assert_eq!(rig.ping(2).await, None, "an unpaired device is ignored");
        rig.packet(
            packet::TYPE_KVM_ENTER,
            json!({"route": 2, "edge": "left", "position": 0.5}),
        )
        .await;
        assert_eq!(rig.rec.take(), []);

        rig.mgr
            .on_peer_ready(PEER.to_owned(), 1, LOCALHOST, keys())
            .await;
        assert_eq!(rig.ping(1).await, None, "a recorded datagram");
        rig.hold_key(3).await;
        assert_eq!(rig.ping(3).await, Some(2), "the next nonce, not the first");

        // A new link has new keys, and starts again.
        rig.mgr
            .on_peer_ready(PEER.to_owned(), 2, LOCALHOST, keys())
            .await;
        assert_eq!(rig.ping(1).await, Some(1));
    }

    #[tokio::test]
    async fn a_new_link_or_a_lost_one_releases_held_keys() {
        let mut rig = Rig::new().await;
        rig.hold_key(1).await;
        rig.mgr
            .on_peer_ready(PEER.to_owned(), 2, LOCALHOST, keys())
            .await;
        assert_eq!(rig.rec.take(), [key(false)], "replaced link");
        rig.hold_key(1).await;
        rig.mgr
            .on_peer_ready(PEER.to_owned(), 3, LOCALHOST, None)
            .await;
        assert_eq!(rig.rec.take(), [key(false)], "replaced by one with no lane");
        assert_eq!(rig.ping(1).await, None);
        rig.hold_key(1).await;
        rig.mgr.on_link_lost(PEER).await;
        assert_eq!(rig.rec.take(), [key(false)], "lost link");
        assert_eq!(rig.ping(9).await, None);
    }

    #[tokio::test]
    async fn pings_keep_a_held_key_down_and_silence_releases_it() {
        let mut rig = Rig::new().await;
        rig.hold_key(1).await;
        let pressed_at = Instant::now();
        tokio::time::sleep(Duration::from_millis(20)).await;
        rig.ping(1).await;
        let silence = Duration::from_secs(3);
        rig.mgr.tick(pressed_at + silence).await;
        assert_eq!(rig.rec.take(), [], "the PING counts as a sign of life");
        let deadline = rig.mgr.next_timer_deadline().expect("the loop is woken");
        assert!(deadline > pressed_at + silence);
        rig.mgr.tick(Instant::now() + silence).await;
        assert_eq!(rig.rec.take(), [key(false)]);
    }

    #[tokio::test]
    async fn turning_receiving_off_releases_held_keys_and_closes_the_lane() {
        let mut rig = Rig::new().await;
        rig.hold_key(1).await;
        rig.mgr.stop_receiving().await;
        assert_eq!(rig.rec.take(), [key(false)]);
        assert_eq!(rig.ping(1).await, None);
        assert_eq!(rig.mgr.status_json()["lanePort"], 0);
    }

    // TwinDesk tdfast-interop.js: two devices drive this one, each on its own lane.
    #[tokio::test]
    async fn two_senders_do_not_disturb_each_other() {
        let mut rig = Rig::new().await;
        rig.hold_key(1).await;
        let other = RawLaneKeys {
            tx: [3; 32],
            rx: [4; 32],
        };
        rig.mgr
            .on_peer_ready("other".to_owned(), 2, LOCALHOST, Some(other))
            .await;
        // Same address, but its lane is found by its key.
        let ping = LaneKey::new(&[4; 32]).seal_body(1, &LaneBody::Ping { t_us: 9 });
        let from = rig.peer_sock.local_addr().expect("addr");
        rig.mgr.handle_datagram(&ping.expect("seal"), from).await;
        let mut buf = [0u8; 64];
        let (n, _) = rig.peer_sock.recv_from(&mut buf).await.expect("pong");
        let pong = LaneKey::new(&[3; 32]).open_body(&buf[..n]).expect("open");
        assert_eq!(pong, (1, LaneBody::Pong { t_us: 9 }));

        rig.mgr.on_link_lost("other").await;
        assert_eq!(rig.rec.take(), [], "the first sender still holds its key");
        assert_eq!(rig.ping(1).await, Some(1));
    }

    #[tokio::test]
    async fn an_oversized_packet_is_refused() {
        let mut rig = Rig::new().await;
        rig.hold_key(1).await;
        let clicks = |n: u32| -> Vec<Value> {
            let click = |seq| {
                json!({"seq": seq, "moveSeq": 0, "fence": [0, 0],
                    "scroll": {"axis": "vertical", "v120": 120}})
            };
            (2..2 + n).map(click).collect()
        };
        let events = |n| json!({"route": 1, "events": clicks(n)});
        rig.packet(packet::TYPE_KVM_EVENTS, events(257)).await;
        assert_eq!(rig.rec.take(), []);
        rig.packet(packet::TYPE_KVM_EVENTS, events(256)).await;
        assert_eq!(rig.rec.take().len(), 256);
    }

    #[tokio::test]
    async fn a_backend_that_never_closes_does_not_hold_up_off() {
        let mut rig = Rig::new().await;
        rig.rec.hangs.set(true);
        let off = tokio::time::timeout(Duration::from_secs(5), rig.mgr.stop_receiving());
        off.await.expect("off returns");
        assert_eq!(rig.mgr.status_json()["receive"], false);
    }

    #[tokio::test]
    async fn a_dead_backend_is_closed_and_reported() {
        let mut rig = Rig::new().await;
        rig.hold_key(1).await;
        rig.rec.broken.set(true);
        let mv = LaneBody::Move {
            route: 1,
            move_seq: 1,
            event_seq: 1,
            dx: 5.0,
            dy: 0.0,
        };
        rig.lane(1, &mv).await;
        let status = rig.mgr.status_json();
        assert_eq!(status["receive"], true, "still wanted: {status}");
        assert_eq!(status["backend"], "none", "{status}");
        assert_eq!(status["lanePort"], 0, "{status}");
        assert_eq!(status["sessions"], json!([]), "{status}");
        let reason = status["reason"].as_str().expect("reason");
        assert!(reason.contains("connection closed"), "{reason}");
        assert!(!rig.mgr.is_active() && !rig.mgr.opening, "on can reopen it");
    }

    // GNOME and KDE show a permission dialog, which may stay open for minutes.
    #[tokio::test]
    async fn status_and_off_are_answered_while_the_backend_opens() {
        let (ctl_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let mut mgr = KvmManager::new(ctl_tx);
        mgr.receive = true;
        mgr.opening = true;

        let (reply, mut on) = oneshot::channel();
        let enable = true;
        mgr.handle_ctl(KvmCtl::SetReceive { enable, reply }).await;
        assert!(on.try_recv().is_err(), "held until the backend is open");
        let (reply, mut status) = oneshot::channel();
        mgr.handle_ctl(KvmCtl::Status(reply)).await;
        let status = status.try_recv().expect("status");
        assert!(
            status["reason"].to_string().contains("starting"),
            "{status}"
        );

        let (reply, mut off) = oneshot::channel();
        let enable = false;
        mgr.handle_ctl(KvmCtl::SetReceive { enable, reply }).await;
        assert_eq!(off.try_recv().expect("off")["receive"], false);
        assert_eq!(on.try_recv().expect("on, overtaken")["receive"], false);

        // On and off again: the same dialog is still open, and the status says so.
        mgr.start_receiving();
        let reason = mgr.status_json()["reason"].to_string();
        assert!(reason.contains("starting"), "{reason}");
        mgr.stop_receiving().await;

        // The dialog is answered after all: nothing may start.
        let late = Backend::Recording(Recorder::default());
        mgr.handle_ctl(KvmCtl::BackendOpened(late)).await;
        assert!(!mgr.is_active() && !mgr.opening);
        assert_eq!(mgr.status_json()["backend"], "none");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn x11_is_not_a_fallback_inside_a_wayland_session() {
        assert_eq!(
            systems_to_try(true, true, Some("wayland")),
            (true, false),
            "Xwayland"
        );
        assert_eq!(systems_to_try(true, true, None), (true, false));
        // GNOME's portal works without WAYLAND_DISPLAY.
        assert_eq!(systems_to_try(false, true, Some("wayland")), (true, false));
        // A nested compositor on an X11 desktop.
        assert_eq!(systems_to_try(true, true, Some("x11")), (true, true));
        assert_eq!(systems_to_try(false, true, None), (false, true));
        assert_eq!(systems_to_try(false, false, None), (false, false));
    }

    #[test]
    fn parse_json_event_variants() {
        let btn = parse_json_event(&json!({
            "seq": 1, "moveSeq": 4, "fence": [1.0, 2.0], "button": {"code": 272, "pressed": true}
        }))
        .expect("button");
        assert_eq!((btn.seq, btn.fence_move), (1, 4));
        assert_eq!(
            btn.kind,
            EventKind::Button {
                code: 272,
                pressed: true
            }
        );

        let key = parse_json_event(&json!({
            "seq": 2, "moveSeq": 0, "fence": [0, 0], "key": {"code": 30, "pressed": false}
        }))
        .expect("key");
        assert_eq!(
            key.kind,
            EventKind::Key {
                code: 30,
                pressed: false
            }
        );

        let scroll = parse_json_event(&json!({
            "seq": 3, "moveSeq": 0, "fence": [0.0, 0.0], "scroll": {"axis": "vertical", "v120": -120}
        }))
        .expect("scroll");
        assert_eq!(
            scroll.kind,
            EventKind::Scroll {
                axis: ScrollAxis::Vertical,
                v120: -120
            }
        );

        let smooth = parse_json_event(&json!({
            "seq": 4, "moveSeq": 0, "fence": [0.0, 0.0], "scrollSmooth": {"axis": "horizontal", "value": 12.5}
        }))
        .expect("smooth");
        assert_eq!(
            smooth.kind,
            EventKind::ScrollSmooth {
                axis: ScrollAxis::Horizontal,
                value: 12.5
            }
        );

        assert!(
            parse_json_event(
                &json!({"seq": 5, "moveSeq": 0, "fence": [0.0], "key": {"code": 30, "pressed": true}})
            )
            .is_none()
        );
        assert!(
            parse_json_event(
                &json!({"seq": 5, "moveSeq": 0, "fence": [0.0, 0.0], "scroll": {"axis": "diag", "v120": 120}})
            )
            .is_none()
        );
    }
}
