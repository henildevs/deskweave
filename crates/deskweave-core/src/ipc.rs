// SPDX-License-Identifier: GPL-3.0-only

use serde::{Deserialize, Serialize};

/// 4: `pair` knows `confirm`. An older daemon ignores it, and pairs without our yes.
pub const IPC_VERSION: u32 = 4;
/// Without the line end. Large enough for the paths of some thousand files.
pub const MAX_LINE: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    pub cmd: String,
    #[serde(default)]
    pub args: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Response {
    pub id: u64,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorBody>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: ErrorCode,
    pub message: String,
    /// A word for the window, which has sentences of its own. Not an enum: an older program must be
    /// able to read an answer with a new one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    BadRequest,
    UnknownCmd,
    TooLarge,
    BadArgs,
    NotFound,
    NotConnected,
    BadState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardStatus {
    pub sync: bool,
    pub images: bool,
    pub backend: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub version: String,
    pub pid: u32,
    pub uptime_ms: u64,
    pub ipc: u32,
    pub device_id: String,
    pub device_name: String,
    pub tcp_port: u16,
    pub udp_port: u16,
    /// The system or another program keeps that port, so this computer does not hear when others search.
    #[serde(default)]
    pub udp_blocked: bool,
    pub addresses: Vec<String>,
    pub mdns: bool,
    #[serde(default)]
    pub paused: bool,
    pub announce_targets: usize,
    pub clipboard: ClipboardStatus,
    /// The file with the settings, if it cannot be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings_unread: Option<String>,
    /// Somebody was asked, or has decided, whether it starts at login.
    #[serde(default)]
    pub login_asked: bool,
}

/// The answer of `screen`: whether somebody sees this screen, or this computer another one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenStatus {
    pub now: Option<ScreenNow>,
    /// How the last one ended. Until the next one begins.
    pub last: Option<ScreenEnd>,
    /// Who has seen a picture of this screen in the last seconds, also if it is over. As in `now`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign: Option<ScreenNow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenNow {
    pub number: u64,
    /// The ID of the other one.
    pub device: String,
    /// It sees this screen, or wants to. Else this computer looks at that one.
    pub shows: bool,
    /// "asked", "waits", "question", "starts", "on" or "ends". "on" only with a picture, or when that
    /// screen is off. `seen` is true before that.
    pub stage: String,
    /// The sign stands: it was allowed here.
    pub seen: bool,
    /// Its name then. It stays, also if that one is not paired any more, or comes back under another name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Since when, on the clock here, such as "10:38". Not if the time zone cannot be read.
    pub since: Option<String>,
    /// `shows`: so many screens here it can choose from, if that is more than one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screens: Option<u8>,
    /// Only the app says that somebody looks, so it has to stay.
    pub leave_open: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenEnd {
    pub number: u64,
    pub device: String,
    pub shows: bool,
    /// The other one had not said yes yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub asked: bool,
    /// One of `NOES`, `ENDS` or `LOST` of [`crate::screen_line`].
    pub why: String,
    /// So many seconds the other one asks nobody.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub again: Option<u64>,
}

pub fn ok(id: u64, result: serde_json::Value) -> Response {
    Response {
        id,
        ok: true,
        result: Some(result),
        error: None,
    }
}

pub fn err(id: u64, code: ErrorCode, message: impl Into<String>) -> Response {
    Response {
        id,
        ok: false,
        result: None,
        error: Some(ErrorBody {
            code,
            message: message.into(),
            why: None,
        }),
    }
}

pub fn encode(r: &Response) -> Vec<u8> {
    let mut buf = serde_json::to_vec(r).expect("Response serialization cannot fail");
    buf.push(b'\n');
    buf
}

pub fn encode_request(r: &Request) -> Vec<u8> {
    let mut buf = serde_json::to_vec(r).expect("Request serialization cannot fail");
    buf.push(b'\n');
    buf
}

#[derive(Deserialize)]
struct JustId {
    id: u64,
}

pub fn decode_request(line: &[u8]) -> Result<Request, Response> {
    match serde_json::from_slice::<Request>(line) {
        Ok(req) => Ok(req),
        Err(e) => {
            let id = serde_json::from_slice::<JustId>(line)
                .map(|v| v.id)
                .unwrap_or(0);
            Err(err(id, ErrorCode::BadRequest, e.to_string()))
        }
    }
}

pub fn decode_response(line: &[u8]) -> Result<Response, String> {
    serde_json::from_slice::<Response>(line).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn encode_decode_response_round_trip() {
        let ok_resp = ok(
            42,
            json!({
                "version": "0.1.0",
                "pid": 1234,
                "uptime_ms": 500,
                "ipc": IPC_VERSION
            }),
        );
        let bytes = encode(&ok_resp);
        assert!(bytes.ends_with(b"\n"));
        assert_eq!(decode_response(&bytes), Ok(ok_resp));

        let err_resp = err(7, ErrorCode::UnknownCmd, "unknown command: frob");
        let bytes = encode(&err_resp);
        assert!(bytes.ends_with(b"\n"));
        assert_eq!(decode_response(&bytes), Ok(err_resp));
    }

    #[test]
    fn decode_request_ignores_unknown_fields() {
        let req = decode_request(br#"{"id":7,"cmd":"status","extra":1}"#).expect("valid request");
        assert_eq!(req.id, 7);
        assert_eq!(req.cmd, "status");
        assert!(req.args.is_empty());
    }

    #[test]
    fn decode_request_parses_args() {
        let req = decode_request(br#"{"id":3,"cmd":"pair","args":{"id":"abc"}}"#)
            .expect("valid request with args");
        assert_eq!(req.id, 3);
        assert_eq!(req.cmd, "pair");
        assert_eq!(req.args.get("id").and_then(|v| v.as_str()), Some("abc"));
    }

    #[test]
    fn decode_request_invalid_json_gives_bad_request_id_zero() {
        let resp = decode_request(b"not json").expect_err("invalid json should fail");
        assert_eq!(resp.id, 0);
        assert!(!resp.ok);
        let body = resp.error.expect("error body present");
        assert_eq!(body.code, ErrorCode::BadRequest);
    }

    #[test]
    fn decode_request_missing_cmd_preserves_id() {
        let resp = decode_request(br#"{"id":9}"#).expect_err("missing cmd should fail");
        assert_eq!(resp.id, 9);
        assert!(!resp.ok);
        let body = resp.error.expect("error body present");
        assert_eq!(body.code, ErrorCode::BadRequest);
    }

    #[test]
    fn error_code_serializes_snake_case() {
        assert_eq!(
            serde_json::to_string(&ErrorCode::UnknownCmd).expect("serialize"),
            r#""unknown_cmd""#
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::TooLarge).expect("serialize"),
            r#""too_large""#
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::BadRequest).expect("serialize"),
            r#""bad_request""#
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::BadArgs).expect("serialize"),
            r#""bad_args""#
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::NotFound).expect("serialize"),
            r#""not_found""#
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::NotConnected).expect("serialize"),
            r#""not_connected""#
        );
        assert_eq!(
            serde_json::to_string(&ErrorCode::BadState).expect("serialize"),
            r#""bad_state""#
        );
    }
}
