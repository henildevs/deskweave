// SPDX-License-Identifier: GPL-3.0-only

use std::error::Error;
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::json::json;

pub const PROTOCOL_VERSION: u16 = 8;
pub const MAX_IDENTITY_LEN: usize = 8192;
pub const MAX_PACKET_LEN: usize = 1_048_576;
/// So many values may be in one packet. In memory each can take 100 times its room in the text, and the system does not
/// always get that back. The longest packet that we know has 256 events of the mouse and keys, about 2300 values.
const MAX_VALUES: usize = 4096;
pub const TCP_PORT_MIN: u16 = 1716;
pub const TCP_PORT_MAX: u16 = 1764;
pub const UDP_PORT: u16 = 1716;
/// For files, and for the picture of a screen.
pub const PAYLOAD_PORT_MIN: u16 = 1739;
pub const PAYLOAD_PORT_MAX: u16 = 1764;

pub const TYPE_IDENTITY: &str = "kdeconnect.identity";
pub const TYPE_PAIR: &str = "kdeconnect.pair";
pub const TYPE_PING: &str = "kdeconnect.ping";
pub const TYPE_COLOUR: &str = "deskweave.colour";
/// What one computer chooses for both, `setup.rs`. In no list: only who is paired by the number hears of it.
pub const SETUP_PREFIX: &str = "deskweave.setup.";
pub const TYPE_CLIPBOARD: &str = "kdeconnect.clipboard";
pub const TYPE_CLIPBOARD_CONNECT: &str = "kdeconnect.clipboard.connect";
pub const TYPE_CLIPBOARD_FILE: &str = "kdeconnect.clipboard.file";
pub const TYPE_SHARE: &str = "kdeconnect.share.request";
pub const TYPE_SHARE_UPDATE: &str = "kdeconnect.share.request.update";
pub const TYPE_NOTIFICATION: &str = "kdeconnect.notification";
pub const TYPE_NOTIFICATION_REQUEST: &str = "kdeconnect.notification.request";
pub const TYPE_NOTIFICATION_REPLY: &str = "kdeconnect.notification.reply";
pub const TYPE_NOTIFICATION_ACTION: &str = "kdeconnect.notification.action";
pub const TYPE_FOLDER: &str = "deskweave.files.folder";
/// Only in the lists, never sent. Incoming: "I close properly when your file is saved." Outgoing: "I wait for that."
pub const TYPE_SAVED: &str = "deskweave.files.saved";
/// In the lists it says more than that the packet is known. Incoming: "I remember your last job, and whether it was stopped
/// here." Outgoing: "I may ask for its rest." The packet says that nothing more of that job comes.
pub const TYPE_REST: &str = "deskweave.files.rest";
pub const KVM_PREFIX: &str = "deskweave.kvm.";
pub const TYPE_KVM_ENTER: &str = "deskweave.kvm.enter";
pub const TYPE_KVM_LEAVE: &str = "deskweave.kvm.leave";
pub const TYPE_KVM_EVENTS: &str = "deskweave.kvm.events";
pub const TYPE_KVM_MOVE: &str = "deskweave.kvm.move";
pub const TYPE_KVM_LANE: &str = "deskweave.kvm.lane";
pub const TYPE_KVM_RETURN: &str = "deskweave.kvm.return";
pub const TYPE_KVM_LOCK: &str = "deskweave.kvm.lock";
pub const TYPE_KVM_PING: &str = "deskweave.kvm.ping";
pub const TYPE_KVM_PONG: &str = "deskweave.kvm.pong";
pub const TYPE_KVM_PLACE: &str = "deskweave.kvm.place";
/// Only in the lists, never sent: "A step of the pointer counts scaled pixels." So it is if both have it.
pub const TYPE_KVM_SCALED: &str = "deskweave.kvm.scaled";

/// From the computer that looks at the screen of the other one, and from the one that is seen.
pub const TYPE_SCREEN_LOOK: &str = "deskweave.screen.look";
pub const TYPE_SCREEN_SHOW: &str = "deskweave.screen.show";

/// The packet types that we list in our identity packet.
#[derive(Clone, PartialEq, Eq)]
pub struct Capabilities {
    pub incoming: Vec<&'static str>,
    pub outgoing: Vec<&'static str>,
}

/// The second line ends a quoted name, but names need U+2019. The third shows nothing.
const FORBIDDEN_NAME_CHARS: &[char] = &[
    '"', '\'', ',', ';', ':', '.', '!', '?', '(', ')', '[', ']', '<', '>', //
    '\u{201C}', '\u{201D}', '\u{201E}', '\u{201F}', //
    '\u{AD}', '\u{115F}', '\u{1160}', '\u{2800}', '\u{3164}', '\u{FFA0}',
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Packet {
    #[serde(default)]
    pub id: i64,
    #[serde(rename = "type")]
    pub packet_type: String,
    pub body: Map<String, Value>,
    #[serde(
        rename = "payloadSize",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub payload_size: Option<i64>,
    #[serde(
        rename = "payloadTransferInfo",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub payload_transfer_info: Option<Map<String, Value>>,
}

#[derive(Debug)]
pub enum PacketError {
    InvalidJson(serde_json::Error),
    BodyNotObject,
    TooManyValues,
}

impl fmt::Display for PacketError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // Only the place: the message of `e` can quote a value, and this is logged.
            PacketError::InvalidJson(e) => {
                let (line, column) = (e.line(), e.column());
                write!(f, "invalid packet JSON at {line}:{column}")
            }
            PacketError::BodyNotObject => f.write_str("packet body must be a JSON object"),
            PacketError::TooManyValues => f.write_str("too many values in one packet"),
        }
    }
}

impl Error for PacketError {}

pub fn now_millis() -> i64 {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(dur.as_millis()).unwrap_or(i64::MAX)
}

pub fn now_secs() -> i64 {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(dur.as_secs()).unwrap_or(i64::MAX)
}

impl Packet {
    pub fn new(packet_type: impl Into<String>, body: Map<String, Value>) -> Self {
        Self {
            id: now_millis(),
            packet_type: packet_type.into(),
            body,
            payload_size: None,
            payload_transfer_info: None,
        }
    }

    pub fn udp_announcement(device_id: &str, device_name: &str, tcp_port: u16) -> Self {
        let mut body = Map::new();
        body.insert("deviceId".to_owned(), json!(device_id));
        body.insert("deviceName".to_owned(), json!(device_name));
        body.insert("protocolVersion".to_owned(), json!(PROTOCOL_VERSION));
        body.insert("tcpPort".to_owned(), json!(tcp_port));
        Self::new(TYPE_IDENTITY, body)
    }

    /// The announcement for a device that we could not call: please call us.
    pub fn call_back(device_id: &str, device_name: &str, tcp_port: u16) -> Self {
        let mut pkt = Self::udp_announcement(device_id, device_name, tcp_port);
        pkt.body.insert("callBack".to_owned(), json!(true));
        pkt
    }

    pub fn connection_identity(
        device_id: &str,
        device_name: &str,
        target: Option<(&str, u16)>,
    ) -> Self {
        let mut body = Map::new();
        body.insert("deviceId".to_owned(), json!(device_id));
        body.insert("deviceName".to_owned(), json!(device_name));
        body.insert("protocolVersion".to_owned(), json!(PROTOCOL_VERSION));
        if let Some((target_id, target_ver)) = target {
            body.insert("targetDeviceId".to_owned(), json!(target_id));
            body.insert("targetProtocolVersion".to_owned(), json!(target_ver));
        }
        Self::new(TYPE_IDENTITY, body)
    }

    pub fn encrypted_identity(
        device_id: &str,
        device_name: &str,
        device_type: &str,
        capabilities: &Capabilities,
    ) -> Self {
        let mut body = Map::new();
        body.insert("deviceId".to_owned(), json!(device_id));
        body.insert("deviceName".to_owned(), json!(device_name));
        body.insert("deviceType".to_owned(), json!(device_type));
        body.insert("protocolVersion".to_owned(), json!(PROTOCOL_VERSION));
        body.insert(
            "incomingCapabilities".to_owned(),
            json!(capabilities.incoming),
        );
        body.insert(
            "outgoingCapabilities".to_owned(),
            json!(capabilities.outgoing),
        );
        Self::new(TYPE_IDENTITY, body)
    }

    pub fn pair_request(timestamp_secs: i64) -> Self {
        let mut body = Map::new();
        body.insert("pair".to_owned(), json!(true));
        body.insert("timestamp".to_owned(), json!(timestamp_secs));
        Self::new(TYPE_PAIR, body)
    }

    pub fn pair_accept() -> Self {
        let mut body = Map::new();
        body.insert("pair".to_owned(), json!(true));
        Self::new(TYPE_PAIR, body)
    }

    pub fn pair_reject() -> Self {
        let mut body = Map::new();
        body.insert("pair".to_owned(), json!(false));
        Self::new(TYPE_PAIR, body)
    }

    pub fn ping(message: Option<&str>) -> Self {
        let mut body = Map::new();
        if let Some(msg) = message {
            body.insert("message".to_owned(), json!(msg));
        }
        Self::new(TYPE_PING, body)
    }

    pub fn clipboard(content: &str) -> Self {
        let mut body = Map::new();
        body.insert("content".to_owned(), json!(content));
        Self::new(TYPE_CLIPBOARD, body)
    }

    pub fn clipboard_connect(content: &str, timestamp: i64) -> Self {
        let mut body = Map::new();
        body.insert("content".to_owned(), json!(content));
        body.insert("timestamp".to_owned(), json!(timestamp));
        Self::new(TYPE_CLIPBOARD_CONNECT, body)
    }

    pub fn clipboard_file(filename: &str) -> Self {
        let mut body = Map::new();
        body.insert("filename".to_owned(), json!(filename));
        Self::new(TYPE_CLIPBOARD_FILE, body)
    }

    /// A `deskweave.kvm.*` packet for `route`, with the other fields in `body`.
    pub fn kvm(packet_type: &str, route: u32, mut body: Value) -> Self {
        body["route"] = json!(route);
        let body = match body {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        Self::new(packet_type, body)
    }

    /// About the attempt `number` to look at a screen. What is null in `body` is left out.
    #[cfg(feature = "screen")]
    pub fn screen(packet_type: &str, number: u64, mut body: Value) -> Self {
        body["number"] = json!(number);
        let mut body = match body {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        body.retain(|_, value| !value.is_null());
        Self::new(packet_type, body)
    }

    pub fn payload_port(&self) -> Option<u16> {
        self.payload_transfer_info
            .as_ref()?
            .get("port")
            .and_then(Value::as_u64)
            .and_then(|v| u16::try_from(v).ok())
    }

    /// A `size` of `None`: only the end of the stream says how long it is.
    pub fn with_payload_info(&mut self, size: impl Into<Option<u64>>, port: u16) {
        self.payload_size = size
            .into()
            .map_or(Some(-1), |size| i64::try_from(size).ok());
        let mut info = Map::new();
        info.insert("port".to_owned(), json!(port));
        self.payload_transfer_info = Some(info);
    }

    /// Forgets all that a call for the payload does not need. A packet can wait for it, and the rest can be long.
    pub fn keep_payload(&mut self) {
        self.body.clear();
        if let Some(info) = &mut self.payload_transfer_info {
            info.retain(|key, _| key == "port");
        }
    }

    pub fn body_str(&self, key: &str) -> Option<&str> {
        self.body.get(key).and_then(Value::as_str)
    }

    pub fn body_bool(&self, key: &str) -> Option<bool> {
        self.body.get(key).and_then(Value::as_bool)
    }

    pub fn body_i64(&self, key: &str) -> Option<i64> {
        self.body.get(key).and_then(Value::as_i64)
    }

    pub fn body_u16(&self, key: &str) -> Option<u16> {
        self.body
            .get(key)
            .and_then(Value::as_u64)
            .and_then(|v| u16::try_from(v).ok())
    }

    pub fn body_string_list(&self, key: &str) -> Vec<String> {
        self.body
            .get(key)
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn protocol_version(&self) -> u16 {
        self.body_u16("protocolVersion").unwrap_or(0)
    }

    pub fn is_valid_udp_announcement(&self) -> bool {
        self.packet_type == TYPE_IDENTITY
            && self.body_str("deviceId").is_some_and(is_valid_device_id)
    }

    pub fn is_valid_identity(&self) -> bool {
        self.packet_type == TYPE_IDENTITY
            && self.body_str("deviceId").is_some_and(is_valid_device_id)
            && self
                .body_str("deviceName")
                .is_some_and(|n| !sanitize_name(n).is_empty())
    }
}

pub fn encode(p: &Packet) -> Vec<u8> {
    let mut buf = serde_json::to_vec(p).expect("Packet serialization cannot fail");
    buf.push(b'\n');
    buf
}

/// At least the number of values in a line: each comes after one of these three. What is in a text does not count.
fn count_values(line: &[u8]) -> usize {
    let (mut count, mut in_text, mut is_escaped) = (0, false, false);
    for byte in line {
        match byte {
            _ if is_escaped => is_escaped = false,
            b'\\' => is_escaped = true,
            b'"' => in_text = !in_text,
            b',' | b'[' | b'{' if !in_text => count += 1,
            _ => {}
        }
    }
    count
}

pub fn decode(bytes: &[u8]) -> Result<Packet, PacketError> {
    // A short one cannot have so many.
    if bytes.len() > MAX_VALUES && count_values(bytes) > MAX_VALUES {
        return Err(PacketError::TooManyValues);
    }
    let raw: Value = serde_json::from_slice(bytes).map_err(PacketError::InvalidJson)?;
    let obj = raw.as_object().ok_or(PacketError::BodyNotObject)?;
    match obj.get("body") {
        Some(Value::Object(_)) => {}
        _ => return Err(PacketError::BodyNotObject),
    }
    serde_json::from_value::<Packet>(raw).map_err(PacketError::InvalidJson)
}

/// Validates KDE Connect device IDs: `^[a-zA-Z0-9_-]{32,38}$`.
pub fn is_valid_device_id(s: &str) -> bool {
    let bytes = s.as_bytes();
    if !(32..=38).contains(&bytes.len()) {
        return false;
    }
    bytes
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Characters that control a terminal, start a line, turn text around or hide in it. Scripts and
/// emoji need the joiners and marks U+200C to U+200F and U+061C.
pub fn is_harmful(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200B}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}' | '\u{FEFF}' | '\u{E0000}'..='\u{E007F}')
}

/// Drops all but two of the marks on one letter: a tall pile of them would be drawn over what stands above.
/// Two are enough for Vietnamese and Thai.
pub fn few_marks() -> impl FnMut(&char) -> bool {
    let mut marks = 0;
    move |c| {
        let is_mark = matches!(c, '\u{300}'..='\u{36F}' | '\u{483}'..='\u{489}' | '\u{591}'..='\u{5BD}'
            | '\u{610}'..='\u{61A}' | '\u{64B}'..='\u{65F}' | '\u{E31}' | '\u{E34}'..='\u{E3A}'
            | '\u{E47}'..='\u{E4E}' | '\u{1AB0}'..='\u{1AFF}' | '\u{1DC0}'..='\u{1DFF}'
            | '\u{20D0}'..='\u{20FF}' | '\u{FE20}'..='\u{FE2F}');
        marks = if is_mark { marks + 1 } else { 0 };
        marks <= 2
    }
}

/// Removes forbidden punctuation, control and text direction characters, keeps the first 32 Unicode
/// scalar values, and trims leading/trailing whitespace. The direction marks go, too: a name often stands
/// inside a sentence of ours, and nobody sees them.
pub fn sanitize_name(s: &str) -> String {
    let truncated: String = s
        .chars()
        .filter(|&c| !is_harmful(c) && !matches!(c, '\u{61C}' | '\u{200E}' | '\u{200F}'))
        .filter(|c| !FORBIDDEN_NAME_CHARS.contains(c))
        .filter(few_marks())
        .take(32)
        .collect();
    truncated.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use std::collections::BTreeSet;

    fn body_keys(p: &Packet) -> BTreeSet<String> {
        p.body.keys().cloned().collect()
    }

    #[test]
    fn a_letter_has_two_marks_at_most() {
        let pile = "\u{301}".repeat(40);
        assert_eq!(
            sanitize_name(&format!("a{pile}b{pile}")),
            "a\u{301}\u{301}b\u{301}\u{301}"
        );
        let worse = "a\u{301}\u{200B}\u{301}\u{200B}\u{301}";
        assert_eq!(
            sanitize_name(worse),
            "a\u{301}\u{301}",
            "what is hidden between them does not count"
        );
        for whole in ["Vie\u{302}\u{323}t", "ที่นี่", "Mu\u{308}nchen", "חָבֵר"] {
            assert_eq!(sanitize_name(whole), whole);
        }
    }

    #[test]
    fn device_id_validation() {
        assert!(is_valid_device_id("0123456789abcdef0123456789abcdef")); // 32 hex
        assert!(is_valid_device_id("abc_def-0123456789ABCDEFGHIJKLMNOPQR_-")); // 38 chars
        assert!(!is_valid_device_id("0123456789abcdef0123456789abcde")); // 31
        assert!(!is_valid_device_id(
            "0123456789abcdef0123456789abcdef0123456"
        )); // 39
        assert!(!is_valid_device_id("0123456789abcdef 123456789abcdef")); // space
        assert!(!is_valid_device_id("0123456789abcdef.123456789abcdef")); // dot
        assert!(!is_valid_device_id("0123456789abcdefé123456789abcdef")); // non-ASCII
    }

    #[test]
    fn sanitize_name_rules() {
        let all_forbidden = r#"a"b'c,d;e:f.g!h?i(j)k[l]m<n>o"#;
        assert_eq!(sanitize_name(all_forbidden), "abcdefghijklmno");
        assert_eq!(sanitize_name("..."), "");
        // A name is printed in terminals.
        assert_eq!(sanitize_name("a\u{1b}\n\u{9b}b"), "ab");
        assert_eq!(sanitize_name("a\u{202e}b\u{2066}c\u{2028}d"), "abcd");
        assert_eq!(sanitize_name("\u{3164}\u{115f}\u{2800}"), "");
        assert_eq!(
            sanitize_name("Ann\u{2019}s\u{201d} \u{201c}\u{201e}\u{201f}PC"),
            "Ann\u{2019}s PC"
        );
        // Arabic text needs this mark, for example before the minus of a number. A name does not.
        assert!(!is_harmful('\u{61c}'));
        assert_eq!(sanitize_name("a\u{61c}b\u{200e}c\u{200f}d"), "abcd");
        // Without this joiner some emoji and Persian words are others.
        assert_eq!(sanitize_name("a\u{200d}b"), "a\u{200d}b");
        assert_eq!(sanitize_name("  hello  "), "hello");

        // 31 ASCII chars + 1 multi-byte char + trailing chars -> keeps exactly 32 chars.
        let mut s = "a".repeat(31);
        s.push('é');
        s.push_str("trailing");
        let sanitized = sanitize_name(&s);
        assert_eq!(sanitized.chars().count(), 32);
        assert!(sanitized.ends_with('é'));

        // Trims spaces at both ends after truncation.
        let padded = format!("  {}   ", "b".repeat(35));
        assert_eq!(sanitize_name(&padded).chars().count(), 30);
    }

    #[test]
    fn identity_shapes_encode_exact_fields() {
        let id = "0123456789abcdef0123456789abcdef";
        let target = "fedcba9876543210fedcba9876543210";

        let udp = Packet::udp_announcement(id, "Host", 1716);
        let udp_val: Value = serde_json::from_slice(&encode(&udp)).expect("decode udp");
        assert_eq!(udp_val["type"], TYPE_IDENTITY);
        assert_eq!(
            body_keys(&udp),
            ["deviceId", "deviceName", "protocolVersion", "tcpPort"]
                .into_iter()
                .map(String::from)
                .collect()
        );
        assert_eq!(udp_val["body"]["deviceId"], id);
        assert_eq!(udp_val["body"]["deviceName"], "Host");
        assert_eq!(udp_val["body"]["protocolVersion"], 8);
        assert_eq!(udp_val["body"]["tcpPort"], 1716);
        assert!(udp.is_valid_udp_announcement());

        let conn_no_target = Packet::connection_identity(id, "Host", None);
        assert_eq!(
            body_keys(&conn_no_target),
            ["deviceId", "deviceName", "protocolVersion"]
                .into_iter()
                .map(String::from)
                .collect()
        );
        assert!(conn_no_target.is_valid_identity());

        let conn_with_target = Packet::connection_identity(id, "Host", Some((target, 8)));
        assert_eq!(
            body_keys(&conn_with_target),
            [
                "deviceId",
                "deviceName",
                "protocolVersion",
                "targetDeviceId",
                "targetProtocolVersion"
            ]
            .into_iter()
            .map(String::from)
            .collect()
        );
        assert!(conn_with_target.is_valid_identity());

        let capabilities = Capabilities {
            incoming: vec!["in"],
            outgoing: vec!["out"],
        };
        let enc = Packet::encrypted_identity(id, "Host", "desktop", &capabilities);
        assert_eq!(
            body_keys(&enc),
            [
                "deviceId",
                "deviceName",
                "deviceType",
                "protocolVersion",
                "incomingCapabilities",
                "outgoingCapabilities"
            ]
            .into_iter()
            .map(String::from)
            .collect()
        );
        let enc_val: Value = serde_json::from_slice(&encode(&enc)).expect("decode enc");
        assert_eq!(enc_val["body"]["deviceType"], "desktop");
        assert_eq!(enc_val["body"]["incomingCapabilities"], json!(["in"]));
        assert_eq!(enc_val["body"]["outgoingCapabilities"], json!(["out"]));
        assert!(enc.is_valid_identity());
    }

    #[test]
    fn decode_rejects_invalid_packets() {
        assert!(decode(br#"{"id":1,"type":"kdeconnect.ping","body":"nope"}"#).is_err());
        assert!(decode(br#"{"id":1,"type":"kdeconnect.ping","body":[]}"#).is_err());
        assert!(decode(br#"{"id":1,"type":"kdeconnect.ping"}"#).is_err());
        assert!(decode(br#"{"id":1,"body":{}}"#).is_err());
        assert!(decode(b"not json").is_err());

        // Extra top-level fields are ignored.
        let p = decode(br#"{"id":1,"type":"kdeconnect.ping","body":{},"unknownTop":true}"#)
            .expect("extra fields ignored");
        assert_eq!(p.packet_type, TYPE_PING);
        assert_eq!(p.protocol_version(), 0);
        assert_eq!(p.payload_size, None);
        assert_eq!(p.payload_transfer_info, None);
    }

    #[test]
    fn a_packet_has_a_limited_number_of_values() {
        let small = json!({ "": 0 });
        let of = |values: usize| Packet::kvm("x", 1, json!({ "x": vec![&small; values / 2] }));
        let refused =
            |packet: &Packet| matches!(decode(&encode(packet)), Err(PacketError::TooManyValues));
        assert!(refused(&of(MAX_VALUES)));
        assert!(!refused(&of(MAX_VALUES - 10)));
        let lists = json!({ "x": vec![[0]; MAX_VALUES / 2] });
        assert!(refused(&Packet::kvm("x", 1, lists)));

        // The longest one that we take: all events have every field.
        let event = json!({
            "seq": 1, "moveSeq": 1, "fence": [0.5, 0.5], "key": { "code": 30, "pressed": true },
        });
        assert!(!refused(&Packet::kvm(
            TYPE_KVM_EVENTS,
            1,
            json!({ "events": vec![event; 256] })
        )));

        // A text can have as many of these letters as it wants.
        for text in ["[{,", "\",[{", "\\\",["] {
            let packet = Packet::clipboard(&text.repeat(100_000));
            let decoded = decode(&encode(&packet)).expect("a text");
            assert_eq!(decoded.body, packet.body);
        }
    }

    #[test]
    fn payload_fields_round_trip_and_omit_when_absent() {
        let plain = Packet::ping(None);
        let plain_val: Value = serde_json::from_slice(&encode(&plain)).expect("decode plain");
        assert!(plain_val.get("payloadSize").is_none());
        assert!(plain_val.get("payloadTransferInfo").is_none());

        let mut file_pkt = Packet::clipboard_file("12345.png");
        file_pkt.with_payload_info(98, 1739);
        let wire = encode(&file_pkt);
        let val: Value = serde_json::from_slice(&wire).expect("decode json");
        assert_eq!(val["type"], TYPE_CLIPBOARD_FILE);
        assert_eq!(val["body"]["filename"], "12345.png");
        assert_eq!(val["payloadSize"], 98);
        assert_eq!(val["payloadTransferInfo"]["port"], 1739);

        let decoded = decode(&wire).expect("decode packet");
        assert_eq!(decoded.payload_size, Some(98));
        for (size, sent) in [(None, Some(-1)), (Some(0), Some(0)), (Some(u64::MAX), None)] {
            file_pkt.with_payload_info(size, 1739);
            assert_eq!(file_pkt.payload_size, sent, "{size:?}");
        }
        assert_eq!(decoded.payload_port(), Some(1739));

        let neg = decode(
            br#"{"id":1,"type":"kdeconnect.clipboard.file","body":{"filename":"a.png"},"payloadSize":-1,"payloadTransferInfo":{"port":1740}}"#,
        )
        .expect("negative payloadSize parses");
        assert_eq!(neg.payload_size, Some(-1));
        let over_i64 = br#"{"id":1,"type":"x","body":{},"payloadSize":9223372036854775808}"#;
        assert!(decode(over_i64).is_err());
        assert_eq!(neg.payload_port(), Some(1740));

        let bad_port = decode(
            br#"{"id":1,"type":"kdeconnect.clipboard.file","body":{"filename":"a.png"},"payloadSize":10,"payloadTransferInfo":{"port":99999}}"#,
        )
        .expect("u16 overflow port returns None");
        assert_eq!(bad_port.payload_port(), None);
    }

    #[test]
    fn validation_missing_protocol_version_counts_as_zero() {
        let p = decode(
            br#"{"id":1,"type":"kdeconnect.identity","body":{"deviceId":"0123456789abcdef0123456789abcdef","deviceName":"..."}}"#,
        )
        .expect("valid json");
        assert!(p.is_valid_udp_announcement());
        assert!(!p.is_valid_identity());
        assert_eq!(p.protocol_version(), 0);
    }

    #[cfg(feature = "screen")]
    #[test]
    fn what_is_null_about_a_screen_is_left_out() {
        let body = json!({ "stage": "on", "port": null, "seen": false });
        let packet = Packet::screen("deskweave.screen", 7, body);
        let expected = json!({ "number": 7, "stage": "on", "seen": false });
        assert_eq!(Value::Object(packet.body), expected);
    }
}
