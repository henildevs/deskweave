// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: native/tdfast/src/wire.rs

use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use serde::{Deserialize, Serialize};

pub const MAGIC: [u8; 2] = [0x44, 0x57]; // "DW"
pub const VERSION: u8 = 1;
pub const HEADER_LEN: usize = 12;
pub const TAG_LEN: usize = 16;
pub const MAX_DATAGRAM_LEN: usize = 1200;
pub const MAX_EVENTS_PER_PACKET: usize = 8;
pub const REPLAY_WINDOW: u64 = 64;
const MOVE_BODY_LEN: usize = 28;

pub const EXPORTER_LABEL: &[u8] = b"EXPORTER-deskweave-input-lane-v1";
pub const EXPORTER_LEN: usize = 64;

pub const TYPE_MOVE: u8 = 1;
pub const TYPE_EVENTS: u8 = 2;
pub const TYPE_PING: u8 = 3;
pub const TYPE_PONG: u8 = 4;

pub const EVENT_BUTTON: u8 = 1;
pub const EVENT_KEY: u8 = 2;
pub const EVENT_SCROLL: u8 = 3;
pub const EVENT_SCROLL_SMOOTH: u8 = 4;

pub const AXIS_VERTICAL: u8 = 0;
pub const AXIS_HORIZONTAL: u8 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScrollAxis {
    Vertical,
    Horizontal,
}

impl ScrollAxis {
    pub fn to_wire(self) -> u8 {
        match self {
            Self::Vertical => AXIS_VERTICAL,
            Self::Horizontal => AXIS_HORIZONTAL,
        }
    }

    pub fn from_wire(v: u8) -> Option<Self> {
        match v {
            AXIS_VERTICAL => Some(Self::Vertical),
            AXIS_HORIZONTAL => Some(Self::Horizontal),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EventKind {
    Button { code: u16, pressed: bool },
    Key { code: u16, pressed: bool },
    Scroll { axis: ScrollAxis, v120: i32 },
    ScrollSmooth { axis: ScrollAxis, value: f64 },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InputEvent {
    pub seq: u32,
    /// Number and running totals of the last move sent before this event.
    pub fence_move: u32,
    pub fence_dx: f64,
    pub fence_dy: f64,
    pub kind: EventKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LaneBody {
    Move {
        route: u32,
        /// This move's number, counting from 1 within the route.
        move_seq: u32,
        /// Number of the last event sent before this move (0: none).
        event_seq: u32,
        dx: f64,
        dy: f64,
    },
    Events {
        route: u32,
        events: Vec<InputEvent>,
    },
    Ping {
        t_us: u64,
    },
    Pong {
        t_us: u64,
    },
}

impl LaneBody {
    pub fn msg_type(&self) -> u8 {
        match self {
            Self::Move { .. } => TYPE_MOVE,
            Self::Events { .. } => TYPE_EVENTS,
            Self::Ping { .. } => TYPE_PING,
            Self::Pong { .. } => TYPE_PONG,
        }
    }
}

/// TLS role of a link endpoint, used to pick the matching half of the exported lane key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsRole {
    Client,
    Server,
}

/// Directional AES-256-GCM keys derived from a 64-byte TLS exporter output. Deliberately not `Copy`
/// or `Clone`: they move once from the link to the KVM manager, so no second lane can start under
/// the same keys.
#[derive(PartialEq, Eq)]
pub struct RawLaneKeys {
    pub tx: [u8; 32],
    pub rx: [u8; 32],
}

impl std::fmt::Debug for RawLaneKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RawLaneKeys(<redacted>)")
    }
}

/// Splits the 64-byte `export_keying_material` output into `(tx, rx)` keys.
///
/// Bytes `0..32` are for datagrams sent by the TLS client; bytes `32..64` are
/// for datagrams sent by the TLS server.
pub fn split_exporter_keys(exported: &[u8; EXPORTER_LEN], role: TlsRole) -> RawLaneKeys {
    let mut client_tx = [0u8; 32];
    let mut server_tx = [0u8; 32];
    client_tx.copy_from_slice(&exported[..32]);
    server_tx.copy_from_slice(&exported[32..]);
    match role {
        TlsRole::Client => RawLaneKeys {
            tx: client_tx,
            rx: server_tx,
        },
        TlsRole::Server => RawLaneKeys {
            tx: server_tx,
            rx: client_tx,
        },
    }
}

/// AES-256-GCM cipher wrapper using `ring::aead::AES_256_GCM`.
pub struct LaneKey {
    key: LessSafeKey,
}

impl std::fmt::Debug for LaneKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LaneKey(<redacted>)")
    }
}

impl LaneKey {
    pub fn new(raw: &[u8; 32]) -> Self {
        let unbound =
            UnboundKey::new(&AES_256_GCM, raw).expect("32-byte key valid for AES-256-GCM");
        Self {
            key: LessSafeKey::new(unbound),
        }
    }

    pub fn seal(&self, msg_type: u8, seq: u64, body: &[u8]) -> Option<Vec<u8>> {
        if seq == 0 || !matches!(msg_type, TYPE_MOVE | TYPE_EVENTS | TYPE_PING | TYPE_PONG) {
            return None;
        }
        if HEADER_LEN.checked_add(body.len())?.checked_add(TAG_LEN)? > MAX_DATAGRAM_LEN {
            return None;
        }
        let mut header = [0u8; HEADER_LEN];
        header[0..2].copy_from_slice(&MAGIC);
        header[2] = VERSION;
        header[3] = msg_type;
        header[4..12].copy_from_slice(&seq.to_le_bytes());

        let nonce = Nonce::assume_unique_for_key(make_nonce(seq));
        let mut in_out = body.to_vec();
        self.key
            .seal_in_place_append_tag(nonce, Aad::from(&header[..]), &mut in_out)
            .ok()?;

        let mut out = Vec::with_capacity(HEADER_LEN + in_out.len());
        out.extend_from_slice(&header);
        out.extend_from_slice(&in_out);
        Some(out)
    }

    pub fn open(&self, datagram: &[u8]) -> Option<(u8, u64, Vec<u8>)> {
        if datagram.len() < HEADER_LEN + TAG_LEN || datagram.len() > MAX_DATAGRAM_LEN {
            return None;
        }
        if datagram[0..2] != MAGIC || datagram[2] != VERSION {
            return None;
        }
        let msg_type = datagram[3];
        if !matches!(msg_type, TYPE_MOVE | TYPE_EVENTS | TYPE_PING | TYPE_PONG) {
            return None;
        }
        let seq = u64::from_le_bytes(datagram[4..12].try_into().ok()?);
        if seq == 0 {
            return None;
        }
        let nonce = Nonce::assume_unique_for_key(make_nonce(seq));
        let mut buf = datagram[HEADER_LEN..].to_vec();
        let plaintext = self
            .key
            .open_in_place(nonce, Aad::from(&datagram[..HEADER_LEN]), &mut buf)
            .ok()?;
        let body_len = plaintext.len();
        buf.truncate(body_len);
        Some((msg_type, seq, buf))
    }

    pub fn seal_body(&self, seq: u64, body: &LaneBody) -> Option<Vec<u8>> {
        let bytes = encode_body(body)?;
        self.seal(body.msg_type(), seq, &bytes)
    }

    pub fn open_body(&self, datagram: &[u8]) -> Option<(u64, LaneBody)> {
        let (msg_type, seq, body_bytes) = self.open(datagram)?;
        let body = decode_body(msg_type, &body_bytes)?;
        Some((seq, body))
    }
}

fn make_nonce(seq: u64) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[4..12].copy_from_slice(&seq.to_le_bytes());
    n
}

/// 64-slot sliding replay window: each slot holds the last accepted sequence number at `seq % 64`.
#[derive(Debug, Clone)]
pub struct ReplayWindow {
    slots: [u64; REPLAY_WINDOW as usize],
    max: u64,
}

impl Default for ReplayWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl ReplayWindow {
    pub fn new() -> Self {
        Self {
            slots: [0; REPLAY_WINDOW as usize],
            max: 0,
        }
    }

    pub fn accepts(&self, seq: u64) -> bool {
        if seq == 0 {
            return false;
        }
        if seq > self.max {
            return true;
        }
        if self.max - seq >= REPLAY_WINDOW {
            return false;
        }
        self.slots[(seq % REPLAY_WINDOW) as usize] != seq
    }

    pub fn mark(&mut self, seq: u64) {
        if seq == 0 {
            return;
        }
        self.slots[(seq % REPLAY_WINDOW) as usize] = seq;
        if seq > self.max {
            self.max = seq;
        }
    }

    /// Checks and records `seq` in one step. Returns `true` if `seq` is fresh.
    pub fn check_and_mark(&mut self, seq: u64) -> bool {
        if self.accepts(seq) {
            self.mark(seq);
            true
        } else {
            false
        }
    }
}

pub fn encode_move(route: u32, move_seq: u32, event_seq: u32, dx: f64, dy: f64) -> Option<Vec<u8>> {
    if !dx.is_finite() || !dy.is_finite() {
        return None;
    }
    let mut out = Vec::with_capacity(MOVE_BODY_LEN);
    out.extend_from_slice(&route.to_le_bytes());
    out.extend_from_slice(&move_seq.to_le_bytes());
    out.extend_from_slice(&event_seq.to_le_bytes());
    out.extend_from_slice(&dx.to_le_bytes());
    out.extend_from_slice(&dy.to_le_bytes());
    Some(out)
}

pub fn decode_move(bytes: &[u8]) -> Option<LaneBody> {
    if bytes.len() != MOVE_BODY_LEN {
        return None;
    }
    let dx = read_f64(bytes, 12)?;
    let dy = read_f64(bytes, 20)?;
    if !dx.is_finite() || !dy.is_finite() {
        return None;
    }
    Some(LaneBody::Move {
        route: read_u32(bytes, 0)?,
        move_seq: read_u32(bytes, 4)?,
        event_seq: read_u32(bytes, 8)?,
        dx,
        dy,
    })
}

pub fn encode_events(route: u32, events: &[InputEvent]) -> Option<Vec<u8>> {
    if events.is_empty() || events.len() > MAX_EVENTS_PER_PACKET {
        return None;
    }
    let mut out = Vec::with_capacity(5 + events.len() * 34);
    out.extend_from_slice(&route.to_le_bytes());
    out.push(u8::try_from(events.len()).ok()?);
    for ev in events {
        if !ev.fence_dx.is_finite() || !ev.fence_dy.is_finite() {
            return None;
        }
        out.extend_from_slice(&ev.seq.to_le_bytes());
        out.extend_from_slice(&ev.fence_move.to_le_bytes());
        out.extend_from_slice(&ev.fence_dx.to_le_bytes());
        out.extend_from_slice(&ev.fence_dy.to_le_bytes());
        match ev.kind {
            EventKind::Button { code, pressed } => {
                out.push(EVENT_BUTTON);
                out.extend_from_slice(&code.to_le_bytes());
                out.push(u8::from(pressed));
            }
            EventKind::Key { code, pressed } => {
                out.push(EVENT_KEY);
                out.extend_from_slice(&code.to_le_bytes());
                out.push(u8::from(pressed));
            }
            EventKind::Scroll { axis, v120 } => {
                out.push(EVENT_SCROLL);
                out.push(axis.to_wire());
                out.extend_from_slice(&v120.to_le_bytes());
            }
            EventKind::ScrollSmooth { axis, value } => {
                if !value.is_finite() {
                    return None;
                }
                out.push(EVENT_SCROLL_SMOOTH);
                out.push(axis.to_wire());
                out.extend_from_slice(&value.to_le_bytes());
            }
        }
    }
    Some(out)
}

pub fn decode_events(bytes: &[u8]) -> Option<(u32, Vec<InputEvent>)> {
    if bytes.len() < 5 {
        return None;
    }
    let route = read_u32(bytes, 0)?;
    let count = usize::from(bytes[4]);
    if count == 0 || count > MAX_EVENTS_PER_PACKET {
        return None;
    }
    let mut off = 5;
    let mut events = Vec::with_capacity(count);
    for _ in 0..count {
        let seq = read_u32(bytes, off)?;
        let fence_move = read_u32(bytes, off + 4)?;
        let fence_dx = read_f64(bytes, off + 8)?;
        let fence_dy = read_f64(bytes, off + 16)?;
        if !fence_dx.is_finite() || !fence_dy.is_finite() {
            return None;
        }
        let kind_byte = *bytes.get(off + 24)?;
        off += 25;
        let kind = match kind_byte {
            EVENT_BUTTON => {
                let code = read_u16(bytes, off)?;
                let pressed = decode_bool(*bytes.get(off + 2)?)?;
                off += 3;
                EventKind::Button { code, pressed }
            }
            EVENT_KEY => {
                let code = read_u16(bytes, off)?;
                let pressed = decode_bool(*bytes.get(off + 2)?)?;
                off += 3;
                EventKind::Key { code, pressed }
            }
            EVENT_SCROLL => {
                let axis = ScrollAxis::from_wire(*bytes.get(off)?)?;
                let v120 = read_i32(bytes, off + 1)?;
                off += 5;
                EventKind::Scroll { axis, v120 }
            }
            EVENT_SCROLL_SMOOTH => {
                let axis = ScrollAxis::from_wire(*bytes.get(off)?)?;
                let value = read_f64(bytes, off + 1)?;
                if !value.is_finite() {
                    return None;
                }
                off += 9;
                EventKind::ScrollSmooth { axis, value }
            }
            _ => return None,
        };
        events.push(InputEvent {
            seq,
            fence_move,
            fence_dx,
            fence_dy,
            kind,
        });
    }
    if off != bytes.len() {
        return None;
    }
    Some((route, events))
}

pub fn encode_body(body: &LaneBody) -> Option<Vec<u8>> {
    match body {
        LaneBody::Move {
            route,
            move_seq,
            event_seq,
            dx,
            dy,
        } => encode_move(*route, *move_seq, *event_seq, *dx, *dy),
        LaneBody::Events { route, events } => encode_events(*route, events),
        LaneBody::Ping { t_us } | LaneBody::Pong { t_us } => Some(t_us.to_le_bytes().to_vec()),
    }
}

pub fn decode_body(msg_type: u8, bytes: &[u8]) -> Option<LaneBody> {
    match msg_type {
        TYPE_MOVE => decode_move(bytes),
        TYPE_EVENTS => {
            let (route, events) = decode_events(bytes)?;
            Some(LaneBody::Events { route, events })
        }
        TYPE_PING => {
            if bytes.len() != 8 {
                return None;
            }
            let t_us = u64::from_le_bytes(bytes.try_into().ok()?);
            Some(LaneBody::Ping { t_us })
        }
        TYPE_PONG => {
            if bytes.len() != 8 {
                return None;
            }
            let t_us = u64::from_le_bytes(bytes.try_into().ok()?);
            Some(LaneBody::Pong { t_us })
        }
        _ => None,
    }
}

fn read_u16(bytes: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes.get(off..off + 2)?.try_into().ok()?,
    ))
}

fn read_u32(bytes: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(off..off + 4)?.try_into().ok()?,
    ))
}

fn read_i32(bytes: &[u8], off: usize) -> Option<i32> {
    Some(i32::from_le_bytes(
        bytes.get(off..off + 4)?.try_into().ok()?,
    ))
}

fn read_f64(bytes: &[u8], off: usize) -> Option<f64> {
    Some(f64::from_le_bytes(
        bytes.get(off..off + 8)?.try_into().ok()?,
    ))
}

fn decode_bool(v: u8) -> Option<bool> {
    match v {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex_decode(s: &str) -> Vec<u8> {
        assert_eq!(s.len() % 2, 0, "even hex length");
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("valid hex"))
            .collect()
    }

    fn hex_encode(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len() * 2);
        for &b in bytes {
            out.push_str(&format!("{b:02x}"));
        }
        out
    }

    #[test]
    fn normative_vectors_encode_decode_and_reject_any_bit_flip() {
        let fixture = include_str!("../../tests/fixtures/lane-vectors.json");
        let parsed: serde_json::Value = serde_json::from_str(fixture).expect("parse fixture");
        let key_bytes: [u8; 32] = hex_decode(parsed["key"].as_str().expect("key hex"))
            .try_into()
            .expect("32-byte key");
        let key = LaneKey::new(&key_bytes);

        let vectors = parsed["vectors"].as_array().expect("vectors array");
        assert_eq!(vectors.len(), 3);

        for v in vectors {
            let name = v["name"].as_str().expect("name");
            let msg_type = u8::try_from(v["type"].as_u64().expect("type")).expect("u8");
            let seq = v["seq"].as_u64().expect("seq");
            let expected_body = hex_decode(v["body"].as_str().expect("body hex"));
            let expected_dg = hex_decode(v["datagram"].as_str().expect("datagram hex"));

            let body = match name {
                "move" => LaneBody::Move {
                    route: u32::try_from(v["route"].as_u64().expect("route")).expect("u32"),
                    move_seq: u32::try_from(v["moveSeq"].as_u64().expect("moveSeq")).expect("u32"),
                    event_seq: u32::try_from(v["eventSeq"].as_u64().expect("eventSeq"))
                        .expect("u32"),
                    dx: v["dx"].as_f64().expect("dx"),
                    dy: v["dy"].as_f64().expect("dy"),
                },
                "events" => {
                    let ev = &v["events"][0];
                    LaneBody::Events {
                        route: u32::try_from(v["route"].as_u64().expect("route")).expect("u32"),
                        events: vec![InputEvent {
                            seq: u32::try_from(ev["seq"].as_u64().expect("ev seq")).expect("u32"),
                            fence_move: u32::try_from(ev["moveSeq"].as_u64().expect("moveSeq"))
                                .expect("u32"),
                            fence_dx: ev["fence"][0].as_f64().expect("fence dx"),
                            fence_dy: ev["fence"][1].as_f64().expect("fence dy"),
                            kind: EventKind::Key {
                                code: u16::try_from(ev["key"]["code"].as_u64().expect("code"))
                                    .expect("u16"),
                                pressed: ev["key"]["pressed"].as_bool().expect("pressed"),
                            },
                        }],
                    }
                }
                "ping" => LaneBody::Ping {
                    t_us: v["t_us"].as_u64().expect("t_us"),
                },
                other => panic!("unexpected vector: {other}"),
            };

            let encoded_body = encode_body(&body).expect("encode body");
            assert_eq!(
                hex_encode(&encoded_body),
                hex_encode(&expected_body),
                "{name} body hex"
            );
            assert_eq!(
                decode_body(msg_type, &expected_body),
                Some(body.clone()),
                "{name} body decode"
            );

            let sealed = key.seal_body(seq, &body).expect("seal");
            assert_eq!(
                hex_encode(&sealed),
                hex_encode(&expected_dg),
                "{name} datagram hex"
            );

            let (dec_seq, dec_body) = key.open_body(&expected_dg).expect("open");
            assert_eq!(dec_seq, seq, "{name} seq");
            assert_eq!(dec_body, body, "{name} decoded body");

            // Flipping any single bit in the datagram must make decoding fail.
            for byte_idx in 0..expected_dg.len() {
                for bit in 0..8u8 {
                    let mut flipped = expected_dg.clone();
                    flipped[byte_idx] ^= 1u8 << bit;
                    assert!(
                        key.open(&flipped).is_none(),
                        "{name}: bit flip at byte {byte_idx} bit {bit} should fail"
                    );
                }
            }
        }
    }

    #[test]
    fn reject_wrong_key_version_type_and_length() {
        let key_a = LaneKey::new(&[0x11; 32]);
        let key_b = LaneKey::new(&[0x22; 32]);
        let dg = key_a
            .seal_body(1, &LaneBody::Ping { t_us: 99 })
            .expect("seal");

        assert!(key_b.open(&dg).is_none(), "wrong key");
        assert!(key_a.open(&dg[..dg.len() - 1]).is_none(), "truncated");
        assert!(key_a.open(&dg[..10]).is_none(), "shorter than header");
        assert!(
            key_a.open(&[0u8; MAX_DATAGRAM_LEN + 1]).is_none(),
            "too big"
        );

        // Wrong version, magic, or type (even if sealed with the right key).
        assert!(key_a.seal(99, 1, b"").is_none(), "unknown type");
        assert!(key_a.seal(TYPE_PING, 0, &[0u8; 8]).is_none(), "seq 0");
        assert!(key_a.seal(TYPE_PING, 1, &[0u8; MAX_DATAGRAM_LEN]).is_none());

        let mut bad_ver = dg.clone();
        bad_ver[2] = 2;
        assert!(key_a.open(&bad_ver).is_none());
        let mut bad_magic = dg.clone();
        bad_magic[0] = b'X';
        assert!(key_a.open(&bad_magic).is_none());
    }

    /// The largest that this program sends: a path that takes 1280 bytes, the least of IPv6, takes it whole.
    #[test]
    fn eight_of_the_longest_events_fit() {
        let event = InputEvent {
            seq: u32::MAX,
            fence_move: u32::MAX,
            fence_dx: f64::MAX,
            fence_dy: f64::MAX,
            kind: EventKind::ScrollSmooth {
                axis: ScrollAxis::Vertical,
                value: f64::MAX,
            },
        };
        let events = vec![event; MAX_EVENTS_PER_PACKET];
        let key = LaneKey::new(&[7; 32]);
        let datagram = key.seal_body(1, &LaneBody::Events { route: 1, events });
        assert_eq!(datagram.expect("seal").len(), 305);
    }

    #[test]
    fn replay_window_rules() {
        let mut w = ReplayWindow::new();
        assert!(!w.check_and_mark(0), "seq 0 rejected");
        assert!(w.check_and_mark(1));
        assert!(w.check_and_mark(3), "gap ok");
        assert!(w.check_and_mark(2), "out of order accepted once");
        assert!(!w.check_and_mark(2), "repeat rejected");
        assert!(!w.check_and_mark(3), "repeat rejected");

        assert!(w.check_and_mark(100), "jump ahead");
        assert!(!w.check_and_mark(36), "older than newest - 64 rejected");
        assert!(
            w.check_and_mark(37),
            "newest - 63 accepted inside 64-slot window"
        );
        assert!(!w.check_and_mark(37), "repeat inside window rejected");
        assert!(w.check_and_mark(99));
        assert!(!w.check_and_mark(99));
        assert!(!w.check_and_mark(100));
    }

    #[test]
    fn exporter_key_split_matches_tls_role() {
        let mut exported = [0u8; EXPORTER_LEN];
        for (i, b) in exported.iter_mut().enumerate() {
            *b = u8::try_from(i).expect("0..64 fits in u8");
        }
        let client = split_exporter_keys(&exported, TlsRole::Client);
        let server = split_exporter_keys(&exported, TlsRole::Server);

        assert_eq!(&client.tx, &exported[..32]);
        assert_eq!(&client.rx, &exported[32..]);
        assert_eq!(&server.tx, &exported[32..]);
        assert_eq!(&server.rx, &exported[..32]);
        assert_eq!(client.tx, server.rx);
        assert_eq!(client.rx, server.tx);
        assert_ne!(client.tx, client.rx);
    }

    #[test]
    fn event_body_round_trips_all_kinds_and_rejects_bad_inputs() {
        let events = vec![
            InputEvent {
                seq: 1,
                fence_move: 6,
                fence_dx: 1.5,
                fence_dy: -2.0,
                kind: EventKind::Button {
                    code: 272,
                    pressed: true,
                },
            },
            InputEvent {
                seq: 2,
                fence_move: 6,
                fence_dx: 1.5,
                fence_dy: -2.0,
                kind: EventKind::Key {
                    code: 30,
                    pressed: false,
                },
            },
            InputEvent {
                seq: 3,
                fence_move: 6,
                fence_dx: 0.0,
                fence_dy: 0.0,
                kind: EventKind::Scroll {
                    axis: ScrollAxis::Vertical,
                    v120: -120,
                },
            },
            InputEvent {
                seq: 4,
                fence_move: 6,
                fence_dx: 0.0,
                fence_dy: 0.0,
                kind: EventKind::ScrollSmooth {
                    axis: ScrollAxis::Horizontal,
                    value: 15.25,
                },
            },
        ];
        let body = encode_events(9, &events).expect("encode");
        let (route, decoded) = decode_events(&body).expect("decode");
        assert_eq!(route, 9);
        assert_eq!(decoded, events);

        // Trailing byte rejected.
        let mut with_trail = body.clone();
        with_trail.push(0);
        assert!(decode_events(&with_trail).is_none());

        // Empty or >8 events rejected.
        assert!(encode_events(1, &[]).is_none());
        let nine = vec![events[0]; 9];
        assert!(encode_events(1, &nine).is_none());
        let mut zero_count = vec![1, 0, 0, 0, 0];
        assert!(decode_events(&zero_count).is_none());
        zero_count[4] = 9;
        assert!(decode_events(&zero_count).is_none());

        // A count of 9 is refused even when all nine events are really there.
        let mut nine_body = encode_events(1, &events[..1]).expect("encode one");
        let one_event = nine_body[5..].to_vec();
        for _ in 0..8 {
            nine_body.extend_from_slice(&one_event);
        }
        nine_body[4] = 8;
        assert!(decode_events(&nine_body[..5 + 8 * one_event.len()]).is_some());
        nine_body[4] = 9;
        assert!(decode_events(&nine_body).is_none());

        // Non-finite values rejected.
        assert!(encode_move(1, 1, 0, f64::NAN, 0.0).is_none());
        assert!(encode_move(1, 1, 0, 0.0, f64::INFINITY).is_none());
        let mut bad_move = encode_move(1, 1, 0, 0.0, 0.0).expect("move");
        bad_move[12..20].copy_from_slice(&f64::NAN.to_le_bytes());
        assert!(decode_move(&bad_move).is_none());

        // Seq past 32 bits round-trips cleanly.
        let key = LaneKey::new(&[0x55; 32]);
        let big_seq = (1u64 << 40) + 5;
        let dg = key
            .seal_body(
                big_seq,
                &LaneBody::Move {
                    route: 3,
                    move_seq: 1,
                    event_seq: 0,
                    dx: 10.5,
                    dy: -4.25,
                },
            )
            .expect("seal big seq");
        let (got_seq, _) = key.open_body(&dg).expect("open big seq");
        assert_eq!(got_seq, big_seq);
    }
}
