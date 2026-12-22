// SPDX-License-Identifier: GPL-3.0-only

pub mod lane;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod receiver;
#[cfg(target_os = "linux")]
pub mod wayland;
#[cfg(target_os = "linux")]
pub mod x11;

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::rc::Rc;
use std::time::Instant;

#[cfg(any(target_os = "linux", target_os = "macos"))]
use input_event::{Event, KeyboardEvent, PointerEvent};
use log::{debug, warn};
use serde_json::{Value, json};
use tokio::net::UdpSocket;
use tokio::sync::mpsc::UnboundedSender;

use crate::devices::LinkMsg;
use crate::packet::{self, Packet};

use self::lane::{
    EventKind, InputEvent, LaneBody, LaneKey, MAX_DATAGRAM_LEN, RawLaneKeys, ReplayWindow,
    ScrollAxis,
};
use self::receiver::{Edge, InjectOp, Receiver};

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
                Ok(b) => return Self::Macos(b),
                Err(reason) => {
                    warn!("kvm: backend unavailable: {reason}");
                    return Self::None { reason };
                }
            }
        }

        #[cfg(target_os = "linux")]
        {
            let has_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
            let mut wl_err_msg = None;
            if has_wayland {
                match wayland::WaylandBackend::open().await {
                    Ok(b) => return Self::Wayland(b),
                    Err(e) => {
                        debug!("kvm: Wayland input emulation unavailable ({e}); trying X11");
                        wl_err_msg = Some(e);
                    }
                }
            }

            let has_x11 = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
            if has_x11 {
                match x11::X11Backend::open() {
                    Ok(b) => return Self::X11(Box::new(b)),
                    Err(e) => {
                        let reason = format!("X11 input emulation unavailable: {e}");
                        warn!("kvm: {reason}");
                        return Self::None { reason };
                    }
                }
            }

            let reason = match wl_err_msg {
                Some(err) => {
                    format!(
                        "no Wayland input emulation protocol available ({err}) and no X11 display"
                    )
                }
                None => "no display".to_owned(),
            };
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
        }
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::None { reason } => Some(reason.as_str()),
            _ => None,
        }
    }

    pub async fn apply(&mut self, op: InjectOp) {
        match self {
            #[cfg(target_os = "linux")]
            Self::X11(b) => b.apply(op),
            #[cfg(target_os = "linux")]
            Self::Wayland(b) => b.apply(op).await,
            #[cfg(target_os = "macos")]
            Self::Macos(b) => b.apply(op).await,
            Self::None { .. } => {}
        }
    }

    pub fn clear_scroll(&mut self) {
        #[cfg(target_os = "linux")]
        if let Self::X11(b) = self {
            b.clear_scroll();
        }
    }

    pub async fn shutdown(self) {
        match self {
            #[cfg(target_os = "linux")]
            Self::Wayland(b) => b.shutdown().await,
            #[cfg(target_os = "macos")]
            Self::Macos(b) => b.shutdown().await,
            _ => {}
        }
    }
}

/// Parses a JSON-form event from `deskweave.kvm.events`.
pub fn parse_json_event(val: &Value) -> Option<InputEvent> {
    let obj = val.as_object()?;
    let seq = u32::try_from(obj.get("seq")?.as_u64()?).ok()?;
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

pub struct PeerLaneState {
    pub peer_ip: IpAddr,
    pub tx_key: LaneKey,
    pub rx_key: LaneKey,
    pub tx_seq: u64,
    pub replay: ReplayWindow,
    pub receiver: Receiver,
}

impl PeerLaneState {
    pub fn new(peer_ip: IpAddr, raw: RawLaneKeys) -> Self {
        Self {
            peer_ip,
            tx_key: LaneKey::new(&raw.tx),
            rx_key: LaneKey::new(&raw.rx),
            tx_seq: 0,
            replay: ReplayWindow::new(),
            receiver: Receiver::new(),
        }
    }

    pub fn next_tx_seq(&mut self) -> u64 {
        self.tx_seq = self.tx_seq.wrapping_add(1).max(1);
        self.tx_seq
    }
}

/// Manages KVM receiving state across paired peers, the UDP input lane socket, and injection backend.
pub struct KvmManager {
    pub receive: bool,
    pub backend: Backend,
    pub lane_socket: Option<Rc<UdpSocket>>,
    pub lane_port: u16,
    pub peers: HashMap<String, PeerLaneState>,
}

impl KvmManager {
    pub fn new(receive: bool) -> Self {
        Self {
            receive,
            backend: Backend::none(if receive {
                "not started"
            } else {
                "receive off"
            }),
            lane_socket: None,
            lane_port: 0,
            peers: HashMap::new(),
        }
    }

    pub async fn start_receiving(&mut self) {
        if self.backend.name() != "none" && self.lane_socket.is_some() {
            return;
        }
        let backend = Backend::open().await;
        if backend.name() == "none" {
            self.backend = backend;
            self.lane_socket = None;
            self.lane_port = 0;
            return;
        }
        match bind_lane_socket() {
            Ok((sock, port)) => {
                debug!(
                    "kvm: listening on UDP lane port {port} with backend {}",
                    backend.name()
                );
                self.backend = backend;
                self.lane_socket = Some(sock);
                self.lane_port = port;
            }
            Err(e) => {
                let reason = format!("failed to bind input lane UDP socket: {e}");
                warn!("kvm: {reason}");
                backend.shutdown().await;
                self.backend = Backend::none(reason);
                self.lane_socket = None;
                self.lane_port = 0;
            }
        }
    }

    pub async fn stop_receiving(&mut self) {
        let mut ops = Vec::new();
        for peer in self.peers.values_mut() {
            ops.extend(peer.receiver.on_receive_off());
        }
        self.apply_ops(ops).await;
        self.backend.clear_scroll();

        let old = std::mem::replace(&mut self.backend, Backend::none("receive off"));
        old.shutdown().await;
        self.lane_socket = None;
        self.lane_port = 0;
    }

    pub async fn set_receive(&mut self, enable: bool) {
        let changed = self.receive != enable;
        self.receive = enable;
        if enable && (changed || self.backend.name() == "none" || self.lane_socket.is_none()) {
            self.start_receiving().await;
        } else if !enable {
            self.stop_receiving().await;
        }
    }

    pub fn is_active(&self) -> bool {
        self.receive && self.backend.name() != "none" && self.lane_socket.is_some()
    }

    pub async fn register_peer_keys(
        &mut self,
        device_id: String,
        peer_ip: IpAddr,
        raw: RawLaneKeys,
    ) {
        if let Some(existing) = self.peers.get_mut(&device_id) {
            let ops = existing.receiver.on_link_loss();
            self.apply_ops(ops).await;
            self.backend.clear_scroll();
            if let Some(existing) = self.peers.get_mut(&device_id) {
                existing.peer_ip = peer_ip;
                existing.tx_key = LaneKey::new(&raw.tx);
                existing.rx_key = LaneKey::new(&raw.rx);
                existing.tx_seq = 0;
                existing.replay = ReplayWindow::new();
            }
        } else {
            self.peers
                .insert(device_id, PeerLaneState::new(peer_ip, raw));
        }
    }

    pub async fn on_link_lost(&mut self, device_id: &str) {
        if let Some(mut peer) = self.peers.remove(device_id) {
            let ops = peer.receiver.on_link_loss();
            self.apply_ops(ops).await;
            self.backend.clear_scroll();
        }
    }

    pub async fn handle_packet(
        &mut self,
        device_id: &str,
        pkt: Packet,
        reply_tx: Option<UnboundedSender<LinkMsg>>,
    ) {
        if !self.receive {
            debug!(
                "kvm: dropping {} from {device_id} (receive off)",
                pkt.packet_type
            );
            return;
        }
        if !self.is_active() {
            debug!(
                "kvm: dropping {} from {device_id} (backend unavailable)",
                pkt.packet_type
            );
            return;
        }
        let now = Instant::now();
        match pkt.packet_type.as_str() {
            packet::TYPE_KVM_ENTER => {
                let Some(route) = pkt
                    .body
                    .get("route")
                    .and_then(Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
                else {
                    debug!("kvm: ignoring enter without valid route from {device_id}");
                    return;
                };
                let Some(edge) = pkt.body_str("edge").and_then(parse_edge) else {
                    debug!("kvm: ignoring enter without valid edge from {device_id}");
                    return;
                };
                let position = pkt
                    .body
                    .get("position")
                    .and_then(Value::as_f64)
                    .filter(|p| p.is_finite())
                    .unwrap_or(0.5)
                    .clamp(0.0, 1.0);
                let _peer_lane_port = pkt.body_u16("lanePort");

                let Some(peer) = self.peers.get_mut(device_id) else {
                    debug!("kvm: ignoring enter from {device_id} without link keys");
                    return;
                };
                let ops = peer.receiver.on_enter(route, edge, position, now);
                self.backend.clear_scroll();
                self.apply_ops(ops).await;

                if let Some(tx) = reply_tx {
                    let reply = Packet::kvm_lane(self.lane_port);
                    let _ = tx.send(LinkMsg::Send(packet::encode(&reply)));
                }
                debug!("kvm: entered route {route} from {device_id}");
            }
            packet::TYPE_KVM_LEAVE => {
                let Some(route) = pkt
                    .body
                    .get("route")
                    .and_then(Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
                else {
                    return;
                };
                let Some(peer) = self.peers.get_mut(device_id) else {
                    return;
                };
                let ops = peer.receiver.on_leave(route);
                if !ops.is_empty() {
                    self.backend.clear_scroll();
                }
                self.apply_ops(ops).await;
                debug!("kvm: left route {route} from {device_id}");
            }
            packet::TYPE_KVM_MOVE => {
                let Some(route) = pkt
                    .body
                    .get("route")
                    .and_then(Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
                else {
                    return;
                };
                let Some(dx) = pkt.body.get("dx").and_then(Value::as_f64) else {
                    return;
                };
                let Some(dy) = pkt.body.get("dy").and_then(Value::as_f64) else {
                    return;
                };
                let Some(peer) = self.peers.get_mut(device_id) else {
                    return;
                };
                let ops = peer.receiver.on_move(route, dx, dy, None, now);
                self.apply_ops(ops).await;
            }
            packet::TYPE_KVM_EVENTS => {
                let Some(route) = pkt
                    .body
                    .get("route")
                    .and_then(Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
                else {
                    return;
                };
                let Some(raw_events) = pkt.body.get("events").and_then(Value::as_array) else {
                    return;
                };
                let events: Vec<InputEvent> =
                    raw_events.iter().filter_map(parse_json_event).collect();
                if events.is_empty() {
                    return;
                }
                let Some(peer) = self.peers.get_mut(device_id) else {
                    return;
                };
                let ops = peer.receiver.on_events(route, &events, now);
                self.apply_ops(ops).await;
            }
            _ => {}
        }
    }

    pub async fn handle_datagram(&mut self, data: &[u8], from: SocketAddr) {
        if !self.is_active() || data.len() > MAX_DATAGRAM_LEN {
            return;
        }
        let src_ip = from.ip().to_canonical();
        let now = Instant::now();

        // Only try keys of connected paired peers matching the source IP.
        let mut matched: Option<(String, u64, LaneBody)> = None;
        for (id, peer) in &self.peers {
            if peer.peer_ip != src_ip {
                continue;
            }
            if let Some((seq, body)) = peer.rx_key.open_body(data) {
                matched = Some((id.clone(), seq, body));
                break;
            }
        }
        let Some((peer_id, seq, body)) = matched else {
            return;
        };

        let Some(peer) = self.peers.get_mut(&peer_id) else {
            return;
        };
        if !peer.replay.check_and_mark(seq) {
            return;
        }

        let ops = match body {
            LaneBody::Move { route, dx, dy } => {
                peer.receiver.on_move(route, dx, dy, Some(seq), now)
            }
            LaneBody::Events { route, events } => peer.receiver.on_events(route, &events, now),
            LaneBody::Ping { t_us } => {
                if let Some(ref sock) = self.lane_socket {
                    let tx_seq = peer.next_tx_seq();
                    if let Some(pong) = peer.tx_key.seal_body(tx_seq, &LaneBody::Pong { t_us }) {
                        let _ = sock.send_to(&pong, from).await;
                    }
                }
                Vec::new()
            }
            LaneBody::Pong { .. } => Vec::new(),
        };
        self.apply_ops(ops).await;
    }

    pub fn next_timer_deadline(&self) -> Option<Instant> {
        let mut earliest: Option<Instant> = None;
        for peer in self.peers.values() {
            for candidate in [
                peer.receiver.next_gap_deadline(),
                peer.receiver.next_silence_deadline(),
            ]
            .into_iter()
            .flatten()
            {
                earliest = Some(match earliest {
                    Some(cur) => cur.min(candidate),
                    None => candidate,
                });
            }
        }
        earliest
    }

    pub async fn on_tick(&mut self) {
        let now = Instant::now();
        let mut ops = Vec::new();
        for peer in self.peers.values_mut() {
            ops.extend(peer.receiver.on_tick(now));
        }
        self.apply_ops(ops).await;
    }

    async fn apply_ops(&mut self, ops: Vec<InjectOp>) {
        for op in ops {
            self.backend.apply(op).await;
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

    #[test]
    fn parse_json_event_variants() {
        let btn = parse_json_event(&json!({
            "seq": 1, "fence": [1.0, 2.0], "button": {"code": 272, "pressed": true}
        }))
        .expect("button");
        assert_eq!(
            btn.kind,
            EventKind::Button {
                code: 272,
                pressed: true
            }
        );

        let key = parse_json_event(&json!({
            "seq": 2, "fence": [0, 0], "key": {"code": 30, "pressed": false}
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
            "seq": 3, "fence": [0.0, 0.0], "scroll": {"axis": "vertical", "v120": -120}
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
            "seq": 4, "fence": [0.0, 0.0], "scrollSmooth": {"axis": "horizontal", "value": 12.5}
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
                &json!({"seq": 5, "fence": [0.0], "key": {"code": 30, "pressed": true}})
            )
            .is_none()
        );
        assert!(
            parse_json_event(
                &json!({"seq": 5, "fence": [0.0, 0.0], "scroll": {"axis": "diag", "v120": 120}})
            )
            .is_none()
        );
    }
}
