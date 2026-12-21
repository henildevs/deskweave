// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: linux/clip.js

use std::collections::HashSet;

use log::{debug, warn};

use crate::packet::{self, Packet};

#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "linux")]
pub mod wayland;
#[cfg(target_os = "linux")]
pub mod x11;

pub const MAX_TEXT_BYTES: usize = 262_144;

/// A change reported by the platform clipboard backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub text: Option<String>,
    pub concealed: bool,
}

/// Pure clipboard sync state machine (no display or I/O).
#[derive(Debug, Clone)]
pub struct Sync {
    sync: bool,
    send_concealed: bool,
    last: Option<String>,
    last_change_ms: i64,
}

impl Default for Sync {
    fn default() -> Self {
        Self::new(false, false)
    }
}

impl Sync {
    pub fn new(sync: bool, send_concealed: bool) -> Self {
        Self {
            sync,
            send_concealed,
            last: None,
            last_change_ms: 0,
        }
    }

    pub fn sync_enabled(&self) -> bool {
        self.sync
    }

    pub fn send_concealed(&self) -> bool {
        self.send_concealed
    }

    pub fn set_sync(&mut self, enabled: bool) {
        self.sync = enabled;
        if !enabled {
            self.last = None;
            self.last_change_ms = 0;
        }
    }

    pub fn set_send_concealed(&mut self, allowed: bool) {
        self.send_concealed = allowed;
    }

    pub fn last_change_ms(&self) -> i64 {
        self.last_change_ms
    }

    /// Process a local clipboard change.
    ///
    /// Returns a `kdeconnect.clipboard` packet if the change should be broadcast
    /// to capable paired peers.
    pub fn on_local_change(&mut self, text: &str, concealed: bool, now_ms: i64) -> Option<Packet> {
        if !self.sync {
            return None;
        }
        if text.is_empty() {
            return None;
        }
        if text.len() > MAX_TEXT_BYTES {
            debug!(
                "clipboard: skipped {} bytes (over {MAX_TEXT_BYTES})",
                text.len()
            );
            return None;
        }
        if self.last.as_deref() == Some(text) {
            return None;
        }
        if concealed && !self.send_concealed {
            debug!("clipboard: skipped concealed item");
            return None;
        }
        self.last = Some(text.to_owned());
        self.last_change_ms = now_ms;
        Some(Packet::clipboard(text))
    }

    /// Process an incoming `kdeconnect.clipboard` packet.
    ///
    /// Returns the text to place on the local clipboard if it should be applied.
    pub fn on_remote(&mut self, content: &str) -> Option<String> {
        if !self.sync {
            debug!("clipboard: ignoring incoming packet (sync off)");
            return None;
        }
        if self.last.as_deref() == Some(content) {
            return None;
        }
        self.last = Some(content.to_owned());
        Some(content.to_owned())
    }

    /// Process an incoming `kdeconnect.clipboard.connect` packet.
    ///
    /// Ignored when `timestamp` is 0 or older than the last local change timestamp.
    pub fn on_remote_connect(&mut self, content: &str, timestamp: i64) -> Option<String> {
        if !self.sync {
            debug!("clipboard: ignoring incoming connect packet (sync off)");
            return None;
        }
        if timestamp <= 0 || timestamp < self.last_change_ms {
            debug!("clipboard: ignoring connect packet with stale or zero timestamp");
            return None;
        }
        self.on_remote(content)
    }

    /// Packet to send to a single peer when its link becomes ready (or it pairs).
    pub fn on_link(&self) -> Option<Packet> {
        if !self.sync {
            return None;
        }
        self.last
            .as_ref()
            .map(|text| Packet::clipboard_connect(text, self.last_change_ms))
    }
}

/// Returns whether a clipboard packet of `pkt_type` may be sent to a peer.
pub fn peer_accepts(
    paired: bool,
    connected: bool,
    incoming_capabilities: &HashSet<String>,
    pkt_type: &str,
) -> bool {
    paired && connected && incoming_capabilities.contains(pkt_type)
}

/// Trait-free platform clipboard backend.
pub enum Backend {
    #[cfg(target_os = "linux")]
    X11(Box<x11::X11Backend>),
    #[cfg(target_os = "linux")]
    Wayland(Box<wayland::WaylandBackend>),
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

    pub fn open() -> Self {
        #[cfg(target_os = "macos")]
        {
            match macos::MacosBackend::open() {
                Ok(b) => return Self::Macos(b),
                Err(reason) => {
                    warn!("clipboard: backend unavailable: {reason}");
                    return Self::None { reason };
                }
            }
        }

        #[cfg(target_os = "linux")]
        {
            let has_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
            if has_wayland {
                match wayland::WaylandBackend::open() {
                    Ok(b) => return Self::Wayland(Box::new(b)),
                    Err(e) => {
                        debug!("clipboard: Wayland data-control unavailable ({e}); trying X11");
                    }
                }
            }

            let has_x11 = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
            if has_x11 {
                match x11::X11Backend::open() {
                    Ok(b) => return Self::X11(Box::new(b)),
                    Err(e) => {
                        let reason = format!("X11 clipboard unavailable: {e}");
                        warn!("clipboard: {reason}");
                        return Self::None { reason };
                    }
                }
            }

            let reason = if has_wayland {
                "no clipboard protocol on this desktop and no X11 display".to_owned()
            } else {
                "no display".to_owned()
            };
            warn!("clipboard: {reason}");
            Self::None { reason }
        }

        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let reason = "no display".to_owned();
            warn!("clipboard: {reason}");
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

    pub async fn next_change(&mut self) -> Change {
        match self {
            #[cfg(target_os = "linux")]
            Self::X11(b) => b.next_change().await,
            #[cfg(target_os = "linux")]
            Self::Wayland(b) => b.next_change().await,
            #[cfg(target_os = "macos")]
            Self::Macos(b) => b.next_change().await,
            Self::None { .. } => std::future::pending().await,
        }
    }

    pub fn set_text(&mut self, text: &str) {
        match self {
            #[cfg(target_os = "linux")]
            Self::X11(b) => b.set_text(text),
            #[cfg(target_os = "linux")]
            Self::Wayland(b) => b.set_text(text),
            #[cfg(target_os = "macos")]
            Self::Macos(b) => b.set_text(text),
            Self::None { .. } => {}
        }
    }

    #[cfg(target_os = "macos")]
    pub fn reset_poll_interval(&mut self) {
        if let Self::Macos(b) = self {
            b.reset_poll_interval();
        }
    }
}

/// Returns whether a list of MIME types or pasteboard types indicates the KDE secret hint.
pub fn is_kde_password_hint_value(bytes: &[u8]) -> bool {
    let trimmed = std::str::from_utf8(bytes).map(str::trim).unwrap_or("");
    trimmed.eq_ignore_ascii_case("secret")
}

/// Helper used by backends to log packet sends without ever logging clipboard contents.
pub fn log_sent(byte_len: usize, peer_ids: &[String]) {
    for id in peer_ids {
        debug!("clipboard: sent {byte_len} bytes to {id}");
    }
}

/// Helper to build a capability set containing the standard clipboard types (used in tests).
#[cfg(test)]
fn caps(items: &[&str]) -> HashSet<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

pub fn is_clipboard_packet_type(t: &str) -> bool {
    t == packet::TYPE_CLIPBOARD || t == packet::TYPE_CLIPBOARD_CONNECT
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_sends_and_applies_nothing() {
        let mut s = Sync::new(false, false);
        assert!(s.on_local_change("hello", false, 1000).is_none());
        assert!(s.on_remote("hello").is_none());
        assert!(s.on_remote_connect("hello", 2000).is_none());
        assert!(s.on_link().is_none());
    }

    #[test]
    fn equal_to_last_is_not_sent() {
        let mut s = Sync::new(true, false);
        let first = s.on_local_change("hello", false, 1000);
        assert!(first.is_some());
        assert_eq!(first.expect("pkt").body_str("content"), Some("hello"));
        assert!(s.on_local_change("hello", false, 2000).is_none());
        assert!(s.on_local_change("world", false, 3000).is_some());
    }

    #[test]
    fn remote_write_does_not_echo_and_allows_repeat_after_other_copy() {
        let mut s = Sync::new(true, false);
        assert_eq!(s.on_remote("from-peer").as_deref(), Some("from-peer"));
        // Echo from writing "from-peer" to local clipboard is suppressed.
        assert!(s.on_local_change("from-peer", false, 1000).is_none());
        // Duplicate remote copy is also suppressed.
        assert!(s.on_remote("from-peer").is_none());

        // TwinDesk repeat rule: A sent, B received, A copied again -> A is sent again.
        assert!(s.on_local_change("A", false, 2000).is_some());
        assert_eq!(s.on_remote("B").as_deref(), Some("B"));
        assert!(s.on_local_change("A", false, 3000).is_some());
    }

    #[test]
    fn concealed_skipped_unless_allowed() {
        let mut s = Sync::new(true, false);
        assert!(s.on_local_change("s3cr3t", true, 1000).is_none());
        assert!(s.on_link().is_none());

        s.set_send_concealed(true);
        let pkt = s.on_local_change("s3cr3t", true, 2000);
        assert!(pkt.is_some());
        assert_eq!(pkt.expect("pkt").body_str("content"), Some("s3cr3t"));
    }

    #[test]
    fn size_cap_is_measured_in_utf8_bytes() {
        let mut s = Sync::new(true, false);
        let exact = "a".repeat(MAX_TEXT_BYTES);
        assert!(s.on_local_change(&exact, false, 1000).is_some());

        let over_one = "a".repeat(MAX_TEXT_BYTES + 1);
        assert!(s.on_local_change(&over_one, false, 2000).is_none());

        // Multi-byte UTF-8: 'é' is 2 bytes; 131_072 * 2 = 262_144 bytes (allowed).
        let exact_mb = "é".repeat(MAX_TEXT_BYTES / 2);
        assert_eq!(exact_mb.len(), MAX_TEXT_BYTES);
        assert!(s.on_local_change(&exact_mb, false, 3000).is_some());

        // 131_072 'é' + 'a' = 262_145 bytes (rejected even though chars < 262_144).
        let mut over_mb = "é".repeat(MAX_TEXT_BYTES / 2);
        over_mb.push('a');
        assert_eq!(over_mb.len(), MAX_TEXT_BYTES + 1);
        assert!(over_mb.chars().count() < MAX_TEXT_BYTES);
        assert!(s.on_local_change(&over_mb, false, 4000).is_none());
    }

    #[test]
    fn empty_text_is_not_sent() {
        let mut s = Sync::new(true, false);
        assert!(s.on_local_change("", false, 1000).is_none());
        assert!(s.on_link().is_none());
    }

    #[test]
    fn connect_packet_timestamp_rules() {
        let mut s = Sync::new(true, false);
        // Timestamp 0 is always ignored (KDE Connect rule).
        assert!(s.on_remote_connect("old", 0).is_none());
        assert!(s.on_remote_connect("neg", -5).is_none());

        assert!(s.on_local_change("mine", false, 5000).is_some());
        // Older than last local change is ignored.
        assert!(s.on_remote_connect("stale", 4999).is_none());
        // Equal or newer is accepted.
        assert_eq!(
            s.on_remote_connect("same-ms", 5000).as_deref(),
            Some("same-ms")
        );
        assert_eq!(s.on_remote_connect("newer", 6000).as_deref(), Some("newer"));
        // Echo from applying connect packet is suppressed.
        assert!(s.on_local_change("newer", false, 6001).is_none());
    }

    #[test]
    fn on_link_sends_connect_only_when_sync_on_and_last_set() {
        let mut s = Sync::new(false, false);
        assert!(s.on_link().is_none());

        s.set_sync(true);
        assert!(s.on_link().is_none());

        assert!(s.on_local_change("clip-text", false, 12345).is_some());
        let pkt = s.on_link().expect("connect packet");
        assert_eq!(pkt.packet_type, packet::TYPE_CLIPBOARD_CONNECT);
        assert_eq!(pkt.body_str("content"), Some("clip-text"));
        assert_eq!(pkt.body_i64("timestamp"), Some(12345));

        s.set_sync(false);
        assert!(s.on_link().is_none());
    }

    #[test]
    fn capability_filtering_requires_paired_connected_and_cap() {
        let full = caps(&[packet::TYPE_CLIPBOARD, packet::TYPE_CLIPBOARD_CONNECT]);
        let ping_only = caps(&[packet::TYPE_PING]);

        assert!(peer_accepts(true, true, &full, packet::TYPE_CLIPBOARD));
        assert!(peer_accepts(
            true,
            true,
            &full,
            packet::TYPE_CLIPBOARD_CONNECT
        ));
        assert!(!peer_accepts(false, true, &full, packet::TYPE_CLIPBOARD));
        assert!(!peer_accepts(true, false, &full, packet::TYPE_CLIPBOARD));
        assert!(!peer_accepts(
            true,
            true,
            &ping_only,
            packet::TYPE_CLIPBOARD
        ));
        assert!(!peer_accepts(
            true,
            true,
            &ping_only,
            packet::TYPE_CLIPBOARD_CONNECT
        ));
    }

    #[test]
    fn kde_password_hint_detection() {
        assert!(is_kde_password_hint_value(b"secret"));
        assert!(is_kde_password_hint_value(b"secret\n"));
        assert!(is_kde_password_hint_value(b"SECRET"));
        assert!(!is_kde_password_hint_value(b""));
        assert!(!is_kde_password_hint_value(b"public"));
        assert!(!is_kde_password_hint_value(&[0xff, 0xfe]));
    }
}
