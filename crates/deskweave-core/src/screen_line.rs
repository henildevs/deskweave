// SPDX-License-Identifier: GPL-3.0-only

//! The private line between the service and `deskweave-media`, the program that takes or shows the picture of a screen
//! (`docs/plan/11-screen.md`), and the words that the app draws for it. One line of JSON for each message.

use std::collections::BTreeMap;
use std::fmt;
use std::net::IpAddr;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Without the line end.
pub const MAX_LINE: usize = 1024 * 1024;
/// So long the program has after `stop`. Then the service kills it. "Stop" works within a second, whatever the program does, and
/// also on a slow computer.
pub const TIME_TO_LEAVE: Duration = Duration::from_millis(700);
/// So long the desktop has to answer, once it has the token of an earlier yes, also when nobody needs the answer any more. From
/// then until its answer, which may bring a new one, that token is worth nothing: if the session ended before, the desktop would
/// ask again the next time. It takes about 10 ms, and up to 0.2 s on a computer that is far too busy. Later than this it asks a
/// person.
pub const ANSWERS: Duration = Duration::from_millis(400);
/// The highest version of the messages between the two ends that this Weave knows.
pub const VERSION: u32 = 1;
/// Why it is over, as the program says it, and as one computer tells the other.
pub const ENDS: [&str; 12] = [
    "closed",
    "stopped",
    "silent",
    "refused",
    "display_gone",
    "nothing_to_show",
    "permission",
    "broken",
    "version",
    "locked",
    "hidden",
    "no_view",
];
/// What only the services say to each other, next to [`ENDS`]: why there is no picture, or that who looks is locked now.
pub const NOES: [&str; 7] = [
    "no",
    "no_answer",
    "busy",
    "locked",
    "off",
    "no_sign",
    "locked_home",
];
/// Why it is over without a word of the other computer: `Screen::why_lost`.
pub const LOST: [&str; 5] = ["unpaired", "paused", "forbidden", "not_there", "lost"];
/// What the view says. The app has the letters, so it draws each of them.
pub const WORDS: [&str; 11] = [
    "name",
    "more",
    "looking",
    "close",
    "silent",
    "slow",
    "weak",
    "desktop_asks",
    "waiting",
    "not_here",
    "screen_off",
];
/// More than the longest sentence needs on a screen of 4K.
pub const MAX_WIDTH: u32 = 2000;
pub const MAX_HEIGHT: u32 = 220;

/// A sentence as a small picture. 4 bits for a dot, the left one first, row by row, each row filled up to a whole byte.
/// 0 is nothing, 15 is the full colour of the letters, which the view picks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Word {
    pub width: u32,
    pub height: u32,
    /// In base64.
    pub dots: String,
}

pub type Words = BTreeMap<String, Word>;

impl Word {
    /// Its size is allowed, and it has the dots for it.
    pub fn is_whole(&self) -> bool {
        let bytes = self.width.div_ceil(2) as usize * self.height as usize;
        (1..=MAX_WIDTH).contains(&self.width)
            && (1..=MAX_HEIGHT).contains(&self.height)
            && self.dots.len() == bytes.div_ceil(3) * 4
            && is_base64(&self.dots)
    }
}

/// All that the view needs, and nothing else.
pub fn are_whole(words: &Words) -> bool {
    words.len() == WORDS.len()
        && WORDS
            .iter()
            .all(|name| words.get(*name).is_some_and(Word::is_whole))
}

/// To the program. The first line is `Show` or `View`.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum ToMedia {
    Show {
        /// Nobody was asked this time.
        always: bool,
        /// What the desktop gave for this computer the last time, so that it does not ask again. Only with `always`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
        /// How the program gets the socket. Only `start.rs` and the program know what stands here.
        socket: Value,
    },
    View {
        name: String,
        colour: String,
        scale: f64,
        /// The desktop of who looks is dark.
        #[serde(default)]
        dark: bool,
        /// [`Words`], as the app gave them. Only the program looks whether they are whole.
        words: Value,
        socket: Value,
    },
    /// The other end. Before it nothing is captured and nobody is let in.
    Peer {
        address: IpAddr,
        port: u16,
        key: String,
        version: u32,
    },
    Stop,
}

/// From the program.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "say", rename_all = "snake_case")]
pub enum FromMedia {
    /// Its public key for this one time. The first line.
    Key { key: String },
    /// Both ends know each other.
    Connected,
    /// The desktop or macOS asks the person, or has its answer.
    Desktop { asks: bool },
    /// What the desktop wants to see the next time, in place of the last one. Empty: nothing. In no log.
    Token { token: String },
    /// This older Windows sends pictures by itself, so only what changed is compared from now on. Only for the log.
    Steady,
    /// `show`: whoever looks can choose one of so many screens. Not said if there is only one.
    Screens { of: u8 },
    /// `show`: the first picture leaves. `view`: it is drawn.
    Drawing,
    /// One of [`ENDS`].
    Ended { why: String },
}

/// Only which line it is: whoever has the token could take pictures without a question, so it is in no log.
impl fmt::Debug for ToMedia {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Show { .. } => "Show",
            Self::View { .. } => "View",
            Self::Peer { .. } => "Peer",
            Self::Stop => "Stop",
        })
    }
}

impl fmt::Debug for FromMedia {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Key { .. } => "Key",
            Self::Connected => "Connected",
            Self::Desktop { .. } => "Desktop",
            Self::Token { .. } => "Token",
            Self::Steady => "Steady",
            Self::Screens { .. } => "Screens",
            Self::Drawing => "Drawing",
            Self::Ended { .. } => "Ended",
        })
    }
}

impl FromMedia {
    /// The same as serde does it, in a tenth of the program.
    pub fn read(line: &[u8]) -> Option<Self> {
        let line: Value = serde_json::from_slice(line).ok()?;
        let text = |name: &str| line[name].as_str().map(str::to_owned);
        Some(match line["say"].as_str()? {
            "key" => Self::Key { key: text("key")? },
            "connected" => Self::Connected,
            "desktop" => Self::Desktop {
                asks: line["asks"].as_bool()?,
            },
            "token" => Self::Token {
                token: text("token").filter(|token| is_token(token))?,
            },
            "steady" => Self::Steady,
            "screens" => Self::Screens {
                of: line["of"].as_u64().filter(|of| (2..=9).contains(of))? as u8,
            },
            "drawing" => Self::Drawing,
            "ended" => Self::Ended { why: text("why")? },
            _ => return None,
        })
    }
}

/// What the sign names, for who sees `of` screens here.
pub fn seen_here(of: u64) -> String {
    match of {
        0 | 1 => "this screen".to_owned(),
        2 => "both screens".to_owned(),
        of => format!("all {of} screens"),
    }
}

/// It goes into a file and back to the desktop, and nobody else reads it.
fn is_token(text: &str) -> bool {
    text.len() <= 4096 && text.bytes().all(|b| (b' '..=b'~').contains(&b))
}

pub fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for three in bytes.chunks(3) {
        let bits = three.iter().fold(0, |bits, b| bits << 8 | usize::from(*b));
        let bits = bits << (8 * (3 - three.len()));
        for n in 0..4 {
            let digit = DIGITS[bits >> (18 - 6 * n) & 63] as char;
            out.push(if n > three.len() { '=' } else { digit });
        }
    }
    out
}

/// Only its letters: what they mean is for whoever reads it.
pub fn is_base64(text: &str) -> bool {
    let digits = text.trim_end_matches('=');
    let is_digit = |b: u8| b.is_ascii_alphanumeric() || b == b'+' || b == b'/';
    text.len().is_multiple_of(4) && text.len() - digits.len() <= 2 && digits.bytes().all(is_digit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(width: u32, height: u32, bytes: usize) -> Word {
        let dots = base64(&vec![0xf0; bytes]);
        Word {
            width,
            height,
            dots,
        }
    }

    #[test]
    fn the_lines_are_those_of_the_plan() {
        let peer = r#"{"do":"peer","address":"192.0.2.7","port":1720,"key":"QUJD","version":1}"#;
        let read: ToMedia = serde_json::from_str(peer).expect("a line");
        assert_eq!(serde_json::to_string(&read).expect("JSON"), peer);
        let view = |dark: &str| {
            let line = format!(
                r#"{{"do":"view","name":"a","colour":"sky","scale":1.5,{dark}"words":{{}},"socket":3}}"#
            );
            serde_json::from_str::<ToMedia>(&line)
        };
        for (word, is_dark) in [
            ("", false),
            (r#""dark":false,"#, false),
            (r#""dark":true,"#, true),
        ] {
            assert!(
                matches!(view(word), Ok(ToMedia::View { dark, .. }) if dark == is_dark),
                "{word}"
            );
        }
        assert!(view(r#""dark":1,"#).is_err());
        let show = r#"{"do":"show","always":true,"token":"abc","socket":3}"#;
        let show = serde_json::from_str::<ToMedia>(show).expect("a line");
        let token = FromMedia::read(br#"{"say":"token","token":"abc"}"#).expect("a line");
        assert_eq!(
            format!("{show:?} {token:?}"),
            "Show Token",
            "it is in no log"
        );
        for line in [
            r#"{"say":"key","key":"QUJD"}"#,
            r#"{"say":"connected"}"#,
            r#"{"say":"desktop","asks":true}"#,
            r#"{"say":"token","token":"a b~"}"#,
            r#"{"say":"token","token":""}"#,
            r#"{"say":"steady"}"#,
            r#"{"say":"screens","of":2}"#,
            r#"{"say":"screens","of":9}"#,
            r#"{"say":"drawing"}"#,
            r#"{"say":"ended","why":"closed"}"#,
        ] {
            let read: FromMedia = serde_json::from_str(line).expect("a line");
            assert_eq!(serde_json::to_string(&read).expect("JSON"), line);
            assert_eq!(FromMedia::read(line.as_bytes()), Some(read));
        }
        for wrong in [
            "",
            "[]",
            "{}",
            r#"{"say":"hello"}"#,
            r#"{"say":"key"}"#,
            r#"{"say":"desktop","asks":1}"#,
            r#"{"say":"screens"}"#,
            r#"{"say":"screens","of":1}"#,
            r#"{"say":"screens","of":10}"#,
            r#"{"say":"screens","of":258}"#,
            r#"{"say":"token"}"#,
            r#"{"say":"token","token":"a\nb"}"#,
            r#"{"say":"token","token":"ä"}"#,
            &format!(r#"{{"say":"token","token":"{}"}}"#, "a".repeat(4097)),
        ] {
            assert_eq!(FromMedia::read(wrong.as_bytes()), None, "{wrong}");
        }
    }

    #[test]
    fn a_word_has_the_dots_of_its_size() {
        assert_eq!(base64(b"any carnal pleas"), "YW55IGNhcm5hbCBwbGVhcw==");
        assert!(word(5, 2, 6).is_whole(), "each row begins with a new byte");
        for wrong in [
            word(5, 2, 9),
            word(0, 1, 0),
            word(2001, 1, 1001),
            word(2, 221, 221),
            word(u32::MAX, u32::MAX, 1),
        ] {
            assert!(!wrong.is_whole(), "{} x {}", wrong.width, wrong.height);
        }
        let strange = Word {
            dots: "????????".to_owned(),
            ..word(5, 2, 6)
        };
        assert!(!strange.is_whole());
        let mut words: Words = WORDS
            .iter()
            .map(|name| ((*name).to_owned(), word(5, 2, 6)))
            .collect();
        assert!(are_whole(&words));
        words.insert("other".to_owned(), word(5, 2, 6));
        assert!(!are_whole(&words));
        words.remove("other");
        words.remove("name");
        assert!(!are_whole(&words));
    }
}
