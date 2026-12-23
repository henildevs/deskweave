// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: mac-helper/Sources/macshare-helper/KeyCodes.swift, mac-helper/Sources/macshare-helper/Inject.swift

//! What to post on a Mac for each operation: keys, flags, clicks, scrolling and where the pointer goes.
//! No call into the system, so that it is tested on Linux, too. `macos.rs` posts the results.
//! Key table, media keys, key flags and the double click: TwinDesk `KeyCodes.swift`, `Inject.swift`.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use super::keys::{self, KEY_CAPS_LOCK};
use super::lane::ScrollAxis;
use super::receiver::ScreenRect;

/// evdev code, Mac key. Where two share a Mac key, the first is the one a Mac keyboard means.
const KEYS: [(u16, u16); 122] = [
    (30, 0x00), // A
    (31, 0x01),
    (32, 0x02),
    (33, 0x03),
    (35, 0x04),
    (34, 0x05),
    (44, 0x06),
    (45, 0x07),
    (46, 0x08),
    (47, 0x09),
    (86, 0x0A), // the key left of Z on ISO keyboards, see `by_place`
    (48, 0x0B),
    (16, 0x0C),
    (17, 0x0D),
    (18, 0x0E),
    (19, 0x0F),
    (21, 0x10),
    (20, 0x11),
    (2, 0x12), // 1
    (3, 0x13),
    (4, 0x14),
    (5, 0x15),
    (7, 0x16),
    (6, 0x17),
    (13, 0x18),
    (10, 0x19),
    (8, 0x1A),
    (12, 0x1B),
    (9, 0x1C),
    (11, 0x1D),
    (27, 0x1E),
    (24, 0x1F),
    (22, 0x20),
    (26, 0x21),
    (23, 0x22),
    (25, 0x23),
    (28, 0x24), // Enter
    (38, 0x25),
    (36, 0x26),
    (40, 0x27),
    (37, 0x28),
    (39, 0x29),
    (43, 0x2A),
    (51, 0x2B),
    (53, 0x2C),
    (49, 0x2D),
    (50, 0x2E),
    (52, 0x2F),
    (15, 0x30), // Tab
    (57, 0x31),
    (41, 0x32),
    (14, 0x33),
    (1, 0x35),
    (126, 0x36), // right Super, Command
    (125, 0x37),
    (42, 0x38),
    (58, 0x39),
    (56, 0x3A),
    (29, 0x3B),
    (54, 0x3C),
    (100, 0x3D),
    (97, 0x3E),
    (187, 0x40), // F17
    (83, 0x41),
    (55, 0x43),
    (78, 0x45),
    (69, 0x47),
    (115, 0x48),
    (114, 0x49),
    (113, 0x4A),
    (98, 0x4B),
    (96, 0x4C),
    (74, 0x4E),
    (188, 0x4F),
    (189, 0x50),
    (117, 0x51),
    (82, 0x52), // 0 on the keypad
    (79, 0x53),
    (80, 0x54),
    (81, 0x55),
    (75, 0x56),
    (76, 0x57),
    (77, 0x58),
    (71, 0x59),
    (190, 0x5A),
    (72, 0x5B),
    (73, 0x5C),
    (124, 0x5D),
    (89, 0x5E),
    (121, 0x5F),
    (63, 0x60), // F5
    (64, 0x61),
    (65, 0x62),
    (61, 0x63),
    (66, 0x64),
    (67, 0x65),
    (87, 0x67),
    // Print Screen, Scroll Lock and Pause are F13 to F15 on a Mac.
    (99, 0x69),
    (183, 0x69),
    (186, 0x6A),
    (70, 0x6B),
    (184, 0x6B),
    (68, 0x6D),
    (127, 0x6E),
    (88, 0x6F),
    (119, 0x71),
    (185, 0x71),
    (110, 0x72), // Insert, Help on a Mac
    (102, 0x73),
    (104, 0x74),
    (111, 0x75),
    (62, 0x76),
    (107, 0x77),
    (60, 0x78),
    (109, 0x79),
    (59, 0x7A),
    (105, 0x7B),
    (106, 0x7C),
    (108, 0x7D),
    (103, 0x7E),
    // Some keyboards send brightness as an ordinary key. The volume above is the same case.
    (225, 0x90),
    (224, 0x91),
];

/// evdev code, `NX_KEYTYPE` of `ev_keymap.h`. A Mac acts on these and not on the ordinary key with the
/// same meaning (TwinDesk #115). Where two have the same meaning, the first is posted.
const MEDIA: [(u16, u8); 10] = [
    (115, 0), // volume up, down, off
    (114, 1),
    (113, 7),
    (225, 2), // brightness up, down
    (224, 3),
    (164, 16), // play and pause
    (163, 17), // next
    (165, 18), // previous
    // Apple's own keyboards call the same two keys fast forward and rewind.
    (163, 19),
    (165, 20),
];

const FLAG_CAPS_LOCK: u64 = 0x1_0000;
const FLAG_KEYPAD: u64 = 0x20_0000;
const FLAG_FN: u64 = 0x80_0000;
/// Real keyboards set it when a modifier changes, and virtual machines look at it (Lan Mouse #450).
const FLAG_NOT_COALESCED: u64 = 0x100;

const DOUBLE_CLICK: Duration = Duration::from_millis(500);
const DOUBLE_CLICK_REACH: f64 = 4.0;
/// One notch of a wheel, 120 units, is three lines.
const UNITS_PER_LINE: i32 = 40;

fn key_to_mac(code: u16) -> Option<u16> {
    KEYS.iter().find(|(c, _)| *c == code).map(|(_, mac)| *mac)
}

/// A media key as macOS has it: an `NX_SYSDEFINED` event of this subtype, with all of it in one number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaKey {
    pub what: u8,
    pub down: bool,
    pub repeat: bool,
}

impl MediaKey {
    pub const SUBTYPE: i16 = 8;

    fn new(code: u16, down: bool, repeat: bool) -> Option<Self> {
        let (_, what) = *MEDIA.iter().find(|(c, _)| *c == code)?;
        Some(Self { what, down, repeat })
    }

    fn state(self) -> u16 {
        if self.down { 0x0A00 } else { 0x0B00 }
    }

    pub fn data(self) -> isize {
        isize::from(self.what) << 16 | self.state() as isize | isize::from(self.repeat)
    }

    /// `None`: another kind of event.
    pub fn read(subtype: i16, data: isize) -> Option<Self> {
        let down = match data & 0xFF00 {
            0x0A00 => true,
            0x0B00 => false,
            _ => return None,
        };
        let what = u8::try_from(data >> 16).ok()?;
        let repeat = data & 1 != 0;
        (subtype == Self::SUBTYPE).then_some(Self { what, down, repeat })
    }

    /// `None`: a key that has no meaning on another computer, such as the one that ejects a disc.
    pub fn code(self) -> Option<u16> {
        MEDIA.iter().find(|(_, w)| *w == self.what).map(|(c, _)| *c)
    }
}

/// The flag that all programs know, and the bit that tells left from right.
fn modifier_flags(code: u16) -> Option<u64> {
    Some(match code {
        42 => 0x2_0002,
        54 => 0x2_0004,
        29 => 0x4_0001,
        97 => 0x4_2000,
        56 => 0x8_0020,
        100 => 0x8_0040,
        125 => 0x10_0008,
        126 => 0x10_0010,
        _ => return None,
    })
}

pub fn key_from_mac(key: u16) -> Option<u16> {
    KEYS.iter().find(|(_, mac)| *mac == key).map(|(c, _)| *c)
}

/// Whether this modifier is down, by the bit of its side. `None`: it is no modifier.
pub fn is_down(code: u16, flags: u64) -> Option<bool> {
    Some(flags & modifier_flags(code)? & 0xFFFF != 0)
}

/// `KEYS` has the places of an ANSI keyboard. On an ISO keyboard the key left of 1 and the one left of Z
/// have each other's number. It is its own opposite: from a key of the Mac to its place, and back.
pub fn by_place(key: u16, is_iso: impl FnOnce() -> bool) -> u16 {
    if matches!(key, 0x0A | 0x32) && is_iso() {
        return 0x0A + 0x32 - key;
    }
    key
}

/// What the keyboard of a Mac adds for some keys. Without it, shortcuts with arrows do not match.
fn key_flags(mac: u16) -> u64 {
    match mac {
        0x7B..=0x7E => FLAG_FN | FLAG_KEYPAD,
        0x41..=0x47 | 0x4B | 0x4C | 0x4E | 0x51..=0x59 | 0x5B | 0x5C => FLAG_KEYPAD,
        0x40 | 0x4F | 0x50 | 0x5A | 0x60..=0x65 | 0x67..=0x6D | 0x6F..=0x7A => FLAG_FN,
        _ => 0,
    }
}

/// Where a pointer that is `from` here gets to: `to`, if there is a display. Else it stays on its own.
fn walk(displays: &[ScreenRect], from: (f64, f64), to: (f64, f64)) -> (f64, f64) {
    let ends = |d: &ScreenRect| {
        let (x, y) = (f64::from(d.x), f64::from(d.y));
        (x, y, x + f64::from(d.width), y + f64::from(d.height))
    };
    let on = |p: (f64, f64)| {
        displays.iter().find(|d| {
            let (left, top, right, bottom) = ends(d);
            p.0 >= left && p.0 < right && p.1 >= top && p.1 < bottom
        })
    };
    if on(to).is_some() {
        return to;
    }
    // Not on any display, for example just after one was unplugged: the system moves it to one.
    let Some(display) = on(from).or(displays.first()) else {
        return from;
    };
    let (left, top, right, bottom) = ends(display);
    // The last point is just inside: `right` itself is not on the display any more.
    let inside = |at: f64, start: f64, end: f64| at.min(end - 0.01).max(start);
    (inside(to.0, left, right), inside(to.1, top, bottom))
}

/// One event to post.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Post {
    Mouse {
        what: Mouse,
        at: (f64, f64),
        delta: (i64, i64),
        /// 0 left, 1 right, 2 middle, 3 back, 4 forward.
        button: i64,
        clicks: i64,
    },
    Key {
        key: u16,
        down: bool,
        repeat: bool,
    },
    Media(MediaKey),
    /// A modifier, or Caps Lock.
    Flags {
        key: u16,
        down: bool,
    },
    /// Down and to the right are positive, as on the wire.
    Lines {
        down: i32,
        right: i32,
    },
    Pixels {
        down: i32,
        right: i32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mouse {
    Moved,
    Dragged,
    Down,
    Up,
}

#[derive(Debug, Clone, Copy)]
struct Click {
    when: Instant,
    at: (f64, f64),
    count: i64,
}

/// What a real hand would hold and have done, for events that depend on it.
#[derive(Debug, Default)]
pub struct Hand {
    buttons: BTreeSet<i64>,
    modifiers: BTreeSet<u16>,
    caps_lock: bool,
    /// The last one of each button.
    clicks: [Option<Click>; 5],
    /// The button that was pressed last.
    last: i64,
    /// Parts of a point that no event has told yet.
    motion: (f64, f64),
    /// The same for scrolling: down, right.
    units: [i32; 2],
    pixels: [f64; 2],
}

/// Takes the whole part out of `rest`.
fn whole(rest: &mut f64) -> f64 {
    let part = rest.trunc();
    *rest -= part;
    part
}

fn along(axis: ScrollAxis, value: i32) -> (i32, i32) {
    match axis {
        ScrollAxis::Vertical => (value, 0),
        ScrollAxis::Horizontal => (0, value),
    }
}

impl Hand {
    /// The flags that every event carries now; `post` adds those of its key.
    pub fn flags(&self, post: &Post) -> u64 {
        let held = self
            .modifiers
            .iter()
            .filter_map(|code| modifier_flags(*code));
        let caps_lock = if self.caps_lock { FLAG_CAPS_LOCK } else { 0 };
        let of_key = match post {
            Post::Key { key, .. } => key_flags(*key),
            Post::Flags { .. } => FLAG_NOT_COALESCED,
            Post::Media(key) => key.state().into(),
            _ => 0,
        };
        held.fold(caps_lock | of_key, |all, flags| all | flags)
    }

    pub fn motion(
        &mut self,
        displays: &[ScreenRect],
        from: (f64, f64),
        dx: f64,
        dy: f64,
    ) -> Option<Post> {
        if !dx.is_finite() || !dy.is_finite() {
            return None;
        }
        self.motion.0 += dx;
        self.motion.1 += dy;
        // The full motion, also at the edge of the screen: games and 3D programs read it.
        let delta = (
            whole(&mut self.motion.0) as i64,
            whole(&mut self.motion.1) as i64,
        );
        let held = self.buttons.first();
        Some(Post::Mouse {
            what: if held.is_some() {
                Mouse::Dragged
            } else {
                Mouse::Moved
            },
            at: walk(displays, from, (from.0 + dx, from.1 + dy)),
            delta,
            button: held.copied().unwrap_or(0),
            clicks: self.clicks_of(held.copied()),
        })
    }

    fn clicks_of(&self, button: Option<i64>) -> i64 {
        button.map_or(0, |button| {
            self.clicks[button as usize].map_or(1, |click| click.count)
        })
    }

    pub fn button(
        &mut self,
        code: u16,
        pressed: bool,
        at: (f64, f64),
        now: Instant,
    ) -> Option<Post> {
        let button = match code {
            272..=276 => i64::from(code - 272),
            _ => return None,
        };
        if pressed {
            let near = |click: &Click| {
                self.last == button
                    && now.saturating_duration_since(click.when) < DOUBLE_CLICK
                    && (click.at.0 - at.0).abs() <= DOUBLE_CLICK_REACH
                    && (click.at.1 - at.1).abs() <= DOUBLE_CLICK_REACH
            };
            let count = self.clicks[button as usize]
                .filter(near)
                .map_or(1, |click| click.count + 1);
            self.clicks[button as usize] = Some(Click {
                when: now,
                at,
                count,
            });
            self.last = button;
            self.buttons.insert(button);
        } else if !self.buttons.remove(&button) {
            return None;
        }
        Some(Post::Mouse {
            what: if pressed { Mouse::Down } else { Mouse::Up },
            at,
            delta: (0, 0),
            button,
            clicks: self.clicks_of(Some(button)),
        })
    }

    pub fn key(&mut self, code: u16, pressed: bool) -> Option<Post> {
        if let Some(key) = MediaKey::new(code, pressed, false) {
            return Some(Post::Media(key));
        }
        let key = key_to_mac(code)?;
        if code == KEY_CAPS_LOCK {
            // Only the press counts: a Mac switches, it does not hold.
            self.caps_lock ^= pressed;
            return pressed.then_some(Post::Flags { key, down: true });
        }
        if modifier_flags(code).is_none() {
            return Some(Post::Key {
                key,
                down: pressed,
                repeat: false,
            });
        }
        let changed = if pressed {
            self.modifiers.insert(code)
        } else {
            self.modifiers.remove(&code)
        };
        changed.then_some(Post::Flags { key, down: pressed })
    }

    /// Without this a held key comes once: macOS repeats only those of a real keyboard.
    pub fn repeat(&self, code: u16) -> Option<Post> {
        if let Some(key) = MediaKey::new(code, true, true) {
            return Some(Post::Media(key));
        }
        let key = key_to_mac(code).filter(|_| keys::repeats(code))?;
        Some(Post::Key {
            key,
            down: true,
            repeat: true,
        })
    }

    pub fn wheel(&mut self, axis: ScrollAxis, v120: i32) -> Option<Post> {
        let rest = &mut self.units[usize::from(axis.to_wire())];
        *rest = rest.saturating_add(v120);
        let (down, right) = along(axis, *rest / UNITS_PER_LINE);
        *rest %= UNITS_PER_LINE;
        ((down, right) != (0, 0)).then_some(Post::Lines { down, right })
    }

    pub fn smooth(&mut self, axis: ScrollAxis, value: f64) -> Option<Post> {
        if !value.is_finite() {
            return None;
        }
        let rest = &mut self.pixels[usize::from(axis.to_wire())];
        *rest += value.clamp(-10_000.0, 10_000.0);
        let (down, right) = along(axis, whole(rest) as i32);
        ((down, right) != (0, 0)).then_some(Post::Pixels { down, right })
    }

    /// At the start of a session: what is left of the last one does not count.
    pub fn clear_rests(&mut self) {
        self.motion = (0.0, 0.0);
        self.units = [0; 2];
        self.pixels = [0.0; 2];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEFT: u16 = 272;
    const SHIFT: u16 = 42;

    fn screen(x: i32, y: i32, width: u32, height: u32) -> ScreenRect {
        ScreenRect {
            x,
            y,
            width,
            height,
        }
    }

    fn moved(
        hand: &mut Hand,
        from: (f64, f64),
        dx: f64,
        dy: f64,
    ) -> (Mouse, (f64, f64), (i64, i64)) {
        match hand.motion(&[screen(0, 0, 100, 100)], from, dx, dy) {
            Some(Post::Mouse {
                what, at, delta, ..
            }) => (what, at, delta),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn each_key_is_in_the_table_once() {
        let codes: BTreeSet<u16> = KEYS.iter().map(|(code, _)| *code).collect();
        assert_eq!(codes.len(), KEYS.len());
        // Only the PC keys that are F13 to F15 on a Mac share theirs.
        let keys: BTreeSet<u16> = KEYS.iter().map(|(_, key)| *key).collect();
        assert_eq!(keys.len(), KEYS.len() - 3);
        // Letters by their place: Z of an English keyboard is Z here, whatever is printed on it.
        assert_eq!(
            [30, 44, 28, 1].map(key_to_mac),
            [0x00, 0x06, 0x24, 0x35].map(Some)
        );
        assert_eq!([0, 464, u16::MAX].map(key_to_mac), [None; 3]);
        // TwinDesk KeyCodes.swift: where a swap would be easy to miss.
        let rows: [(&[u16], &[u16]); 6] = [
            // Up, Left, Right, Down. Home, End, Page Up, Page Down.
            (&[103, 105, 106, 108], &[0x7E, 0x7B, 0x7C, 0x7D]),
            (&[102, 107, 104, 109], &[0x73, 0x77, 0x74, 0x79]),
            // 1 to 0.
            (
                &[2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
                &[0x12, 0x13, 0x14, 0x15, 0x17, 0x16, 0x1A, 0x1C, 0x19, 0x1D],
            ),
            // F1 to F12.
            (
                &[59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 87, 88],
                &[
                    0x7A, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6D, 0x67, 0x6F,
                ],
            ),
            // Keypad: + - * / .
            (&[78, 74, 55, 98, 83], &[0x45, 0x4E, 0x43, 0x4B, 0x41]),
            // Shift, Control, Alt, Super: left, right.
            (
                &[42, 54, 29, 97, 56, 100, 125, 126],
                &[0x38, 0x3C, 0x3B, 0x3E, 0x3A, 0x3D, 0x37, 0x36],
            ),
        ];
        for (codes, keys) in rows {
            let found: Vec<_> = codes.iter().filter_map(|code| key_to_mac(*code)).collect();
            assert_eq!(found, keys);
        }
    }

    // TwinDesk KeyCodes.swift `isoSwap`.
    #[test]
    fn iso_keyboards_have_two_keys_the_other_way_round() {
        // Left of 1, left of Z, and one that is the same everywhere.
        for (code, ansi, iso) in [(41, 0x32, 0x0A), (86, 0x0A, 0x32), (30, 0x00, 0x00)] {
            for (is_iso, key) in [(false, ansi), (true, iso)] {
                assert_eq!(by_place(key_to_mac(code).unwrap(), || is_iso), key);
                assert_eq!(key_from_mac(by_place(key, || is_iso)), Some(code));
            }
        }
    }

    // TwinDesk mac-helper/test/key-flags.swift
    #[test]
    fn keys_carry_the_flags_of_a_mac_keyboard() {
        let arrow = FLAG_FN | FLAG_KEYPAD;
        let cases = [
            (103, arrow),       // Up
            (105, arrow),       // Left
            (106, arrow),       // Right
            (108, arrow),       // Down
            (107, FLAG_FN),     // End
            (104, FLAG_FN),     // Page Up
            (61, FLAG_FN),      // F3
            (65, FLAG_FN),      // F7
            (68, FLAG_FN),      // F10
            (87, FLAG_FN),      // F11
            (183, FLAG_FN),     // F13
            (184, FLAG_FN),     // F15
            (186, FLAG_FN),     // F16
            (187, FLAG_FN),     // F17
            (188, FLAG_FN),     // F18
            (189, FLAG_FN),     // F19
            (78, FLAG_KEYPAD),  // +
            (74, FLAG_KEYPAD),  // -
            (55, FLAG_KEYPAD),  // *
            (98, FLAG_KEYPAD),  // /
            (83, FLAG_KEYPAD),  // .
            (69, FLAG_KEYPAD),  // Num Lock
            (2, 0),             // 1
            (1, 0),             // Escape
            (15, 0),            // Tab
            (102, FLAG_FN),     // Home
            (109, FLAG_FN),     // Page Down
            (111, FLAG_FN),     // Delete
            (59, FLAG_FN),      // F1
            (88, FLAG_FN),      // F12
            (190, FLAG_FN),     // F20
            (82, FLAG_KEYPAD),  // 0
            (73, FLAG_KEYPAD),  // 9
            (96, FLAG_KEYPAD),  // Enter
            (117, FLAG_KEYPAD), // =
            (30, 0),
            (28, 0),
            (57, 0),
            (14, 0),
            (127, 0), // Menu
        ];
        for (code, flags) in cases {
            let mut hand = Hand::default();
            let post = hand.key(code, true).unwrap();
            assert_eq!(hand.flags(&post), flags, "{code}");
        }
    }

    #[test]
    fn events_carry_the_held_modifiers_left_and_right() {
        let mut hand = Hand::default();
        assert_eq!(
            hand.key(SHIFT, true),
            Some(Post::Flags {
                key: 0x38,
                down: true
            })
        );
        assert_eq!(
            hand.key(54, true),
            Some(Post::Flags {
                key: 0x3C,
                down: true
            })
        );
        assert_eq!(
            hand.key(125, true),
            Some(Post::Flags {
                key: 0x37,
                down: true
            })
        );
        let letter = hand.key(30, true).unwrap();
        assert_eq!(hand.flags(&letter), 0x2_0002 | 0x2_0004 | 0x10_0008);
        // The release of one Shift: the other still holds.
        let release = hand.key(SHIFT, false).unwrap();
        assert_eq!(
            release,
            Post::Flags {
                key: 0x38,
                down: false
            }
        );
        let changed = FLAG_NOT_COALESCED;
        assert_eq!(hand.flags(&release), 0x2_0004 | 0x10_0008 | changed);
        // A click with a modifier held.
        let click = hand.button(LEFT, true, (1.0, 1.0), Instant::now()).unwrap();
        assert_eq!(hand.flags(&click), 0x2_0004 | 0x10_0008);
        // Released twice: nothing.
        assert_eq!(hand.key(SHIFT, false), None);
    }

    /// `NX_DEVICE…KEYMASK` and the flag without a side, as numbers.
    #[test]
    fn each_modifier_has_its_own_bit() {
        for (code, flags) in [
            (42, 0x2_0002),
            (54, 0x2_0004),
            (29, 0x4_0001),
            (97, 0x4_2000),
            (56, 0x8_0020),
            (100, 0x8_0040),
            (125, 0x10_0008),
            (126, 0x10_0010),
        ] {
            let mut hand = Hand::default();
            let post = hand.key(code, true).unwrap();
            assert_eq!(hand.flags(&post), flags | FLAG_NOT_COALESCED, "{code}");
        }
    }

    #[test]
    fn a_held_key_repeats_and_a_held_modifier_does_not() {
        let mut hand = Hand::default();
        let key = |down, repeat| {
            Some(Post::Key {
                key: 0,
                down,
                repeat,
            })
        };
        assert_eq!(hand.key(30, true), key(true, false));
        assert_eq!(hand.repeat(30), key(true, true));
        assert_eq!(hand.key(30, false), key(false, false));
        assert!(hand.key(SHIFT, true).is_some());
        assert_eq!(
            [SHIFT, KEY_CAPS_LOCK, 0].map(|code| hand.repeat(code)),
            [None; 3]
        );
    }

    // TwinDesk KeyCodes.swift `system`, Inject.swift `systemKey`.
    #[test]
    fn media_keys_are_what_macos_acts_on() {
        for (code, data) in [
            (115, 0x00_0A00),
            (114, 0x01_0A00),
            (113, 0x07_0A00),
            (225, 0x02_0A00),
            (224, 0x03_0A00),
            (164, 0x10_0A00),
            (163, 0x11_0A00),
            (165, 0x12_0A00),
        ] {
            let mut hand = Hand::default();
            let presses = [
                (hand.key(code, true), data, 0x0A00),
                (hand.repeat(code), data | 1, 0x0A00),
                (hand.key(code, false), data + 0x0100, 0x0B00),
            ];
            for (post, data, flags) in presses {
                let Some(Post::Media(key)) = post else {
                    panic!("{code}: {post:?}");
                };
                assert_eq!((key.data(), hand.flags(&Post::Media(key))), (data, flags));
                assert_eq!(MediaKey::read(8, data), Some(key));
                assert_eq!(key.code(), Some(code));
            }
        }
        // With Shift and Option the volume changes in small steps.
        let mut hand = Hand::default();
        assert!(hand.key(SHIFT, true).is_some());
        let volume = hand.key(115, true).unwrap();
        assert_eq!(hand.flags(&volume), 0x2_0A02);

        // The keys of an Apple keyboard, a key that stays here, and other events of the same kind.
        let code = |data| MediaKey::read(8, data).map(MediaKey::code);
        assert_eq!(code(0x13_0A00), Some(Some(163)));
        assert_eq!(code(0x14_0B00), Some(Some(165)));
        assert_eq!(code(0x0E_0A00), Some(None), "eject");
        assert_eq!((code(0x10_0000), code(-1)), (None, None));
        assert_eq!(MediaKey::read(7, 0x10_0A00), None, "a mouse button");
        // Brightness as an ordinary key.
        assert_eq!([0x90, 0x91].map(key_from_mac), [Some(225), Some(224)]);
    }

    #[test]
    fn caps_lock_switches_with_each_press() {
        let mut hand = Hand::default();
        let post = hand.key(KEY_CAPS_LOCK, true).unwrap();
        assert!(matches!(post, Post::Flags { down: true, .. }));
        assert_eq!(hand.flags(&post), FLAG_CAPS_LOCK | FLAG_NOT_COALESCED);
        assert_eq!(hand.key(KEY_CAPS_LOCK, false), None);
        let letter = hand.key(30, true).unwrap();
        assert_eq!(hand.flags(&letter), FLAG_CAPS_LOCK);
        let post = hand.key(KEY_CAPS_LOCK, true).unwrap();
        assert_eq!(hand.flags(&post), FLAG_NOT_COALESCED);
    }

    #[test]
    fn the_pointer_stays_on_a_display_and_tells_the_whole_motion() {
        let mut hand = Hand::default();
        assert_eq!(
            moved(&mut hand, (50.0, 50.0), 3.0, -2.0),
            (Mouse::Moved, (53.0, 48.0), (3, -2))
        );
        assert_eq!(
            moved(&mut hand, (95.0, 50.0), 30.0, 0.0),
            (Mouse::Moved, (99.99, 50.0), (30, 0))
        );
        assert_eq!(
            moved(&mut hand, (5.0, 5.0), -30.0, -7.0),
            (Mouse::Moved, (0.0, 0.0), (-30, -7))
        );
        // Slow motion adds up. The place needs no whole points.
        assert_eq!(moved(&mut hand, (50.0, 50.0), 0.4, 0.0).2, (0, 0));
        assert_eq!(moved(&mut hand, (50.4, 50.0), 0.7, 0.0).2, (1, 0));
        assert_eq!(moved(&mut hand, (50.0, 50.0), 0.0, -0.6).2, (0, 0));
        assert_eq!(moved(&mut hand, (50.0, 50.0), 0.0, -0.6).2, (0, -1));
        assert_eq!(hand.motion(&[], (1.0, 1.0), f64::NAN, 0.0), None);
        assert_eq!(hand.motion(&[], (1.0, 1.0), 0.0, f64::INFINITY), None);
        // The display ends before its width: at the edge itself the way back must open.
        let edge = moved(&mut hand, (99.0, 99.0), 1.0, 1.0).1;
        assert_eq!(edge, (99.99, 99.99));
        for (from, dx, dy, to) in [
            ((99.0, 50.0), 1.0, 0.0, (99.99, 50.0)),
            ((50.0, 99.0), 0.0, 1.0, (50.0, 99.99)),
        ] {
            assert_eq!(moved(&mut hand, from, dx, dy).1, to);
        }
        hand.clear_rests();
        assert_eq!(moved(&mut hand, (50.0, 50.0), 0.95, 0.0).2, (0, 0));
    }

    #[test]
    fn the_pointer_walks_between_displays_of_different_size() {
        // A small one, a tall one to its right that begins higher, and one to the left.
        let displays = [
            screen(0, 0, 100, 100),
            screen(100, -50, 100, 200),
            screen(-80, 0, 80, 60),
        ];
        let to = |from, to| walk(&displays, from, to);
        assert_eq!(to((95.0, 50.0), (105.0, 50.0)), (105.0, 50.0));
        assert_eq!(to((5.0, 50.0), (-5.0, 50.0)), (-5.0, 50.0));
        // Below the left one there is nothing: it stays where it was, at the edge.
        assert_eq!(to((5.0, 80.0), (-5.0, 80.0)), (0.0, 80.0));
        assert_eq!(to((150.0, -45.0), (150.0, -90.0)), (150.0, -50.0));
        // The display it was on is gone.
        assert_eq!(to((900.0, 900.0), (910.0, 900.0)), (99.99, 99.99));
        assert_eq!(walk(&[], (7.0, 7.0), (9.0, 9.0)), (7.0, 7.0));
    }

    #[test]
    fn a_second_click_soon_and_near_is_a_double_click() {
        let mut hand = Hand::default();
        let start = Instant::now();
        let mut click = |code, at, after| {
            let now = start + Duration::from_millis(after);
            let down = hand.button(code, true, at, now);
            let up = hand.button(code, false, at, now);
            let count = |post| match post {
                Some(Post::Mouse { clicks, .. }) => clicks,
                other => panic!("{other:?}"),
            };
            assert_eq!(count(down), count(up));
            count(down)
        };
        assert_eq!(click(LEFT, (10.0, 10.0), 0), 1);
        assert_eq!(click(LEFT, (12.0, 7.0), 300), 2);
        assert_eq!(click(LEFT, (12.0, 7.0), 700), 3);
        assert_eq!(click(LEFT, (12.0, 7.0), 1300), 1, "too late");
        assert_eq!(click(LEFT, (17.0, 7.0), 1400), 1, "too far");
        assert_eq!(click(273, (17.0, 7.0), 1500), 1, "another button");
        assert_eq!(click(LEFT, (17.0, 7.0), 1600), 1, "one in between");
        assert_eq!(click(LEFT, (17.0, 7.0), 2099), 2, "just in time");
        assert_eq!(click(LEFT, (17.0, 7.0), 2599), 1, "just too late");
        assert_eq!(click(LEFT, (13.0, 11.0), 2600), 2, "just near");
        assert_eq!(click(LEFT, (13.0, 15.1), 2700), 1, "too far down");
    }

    #[test]
    fn a_held_button_drags() {
        let mut hand = Hand::default();
        let at = (10.0, 10.0);
        let now = Instant::now();
        assert!(hand.button(274, true, at, now).is_some());
        assert_eq!(moved(&mut hand, at, 1.0, 0.0).0, Mouse::Dragged);
        let up = hand.button(274, false, at, now);
        assert!(matches!(
            up,
            Some(Post::Mouse {
                what: Mouse::Up,
                button: 2,
                ..
            })
        ));
        assert_eq!(moved(&mut hand, at, 1.0, 0.0).0, Mouse::Moved);
        // The left button goes before another one, and a double click stays one while it drags.
        let mouse = |what, at, delta, button, clicks| {
            Some(Post::Mouse {
                what,
                at,
                delta,
                button,
                clicks,
            })
        };
        let still = (0, 0);
        for (clicks, what) in [(1, Mouse::Down), (2, Mouse::Down)] {
            let down = hand.button(LEFT, true, at, now);
            assert_eq!(down, mouse(what, at, still, 0, clicks));
            if clicks == 1 {
                let up = hand.button(LEFT, false, at, now);
                assert_eq!(up, mouse(Mouse::Up, at, still, 0, 1));
            }
        }
        let displays = [screen(0, 0, 100, 100)];
        let to = (12.0, 10.0);
        let drag = |button, clicks| mouse(Mouse::Dragged, to, (2, 0), button, clicks);
        assert!(hand.button(273, true, at, now).is_some());
        assert_eq!(hand.motion(&displays, at, 2.0, 0.0), drag(0, 2));
        assert!(hand.button(LEFT, false, at, now).is_some());
        assert_eq!(hand.motion(&displays, at, 2.0, 0.0), drag(1, 1));
        assert!(hand.button(273, false, at, now).is_some());
        // Back and forward, and what is no button or was not pressed.
        for (code, number) in [(275, 3), (276, 4)] {
            let down = hand.button(code, true, at, now);
            assert!(matches!(down, Some(Post::Mouse { button, .. }) if button == number));
        }
        assert_eq!(hand.button(277, true, at, now), None);
        assert_eq!(hand.button(LEFT, false, at, now), None);
    }

    // TwinDesk shared/test/wheelscale.js: fractions are carried over.
    #[test]
    fn scrolling_loses_nothing() {
        use ScrollAxis::{Horizontal, Vertical};
        let mut hand = Hand::default();
        let lines = |down, right| Some(Post::Lines { down, right });
        assert_eq!(hand.wheel(Vertical, 120), lines(3, 0));
        assert_eq!(hand.wheel(Vertical, -120), lines(-3, 0));
        assert_eq!(hand.wheel(Horizontal, 120), lines(0, 3));
        assert_eq!(hand.wheel(Vertical, 30), None);
        assert_eq!(hand.wheel(Vertical, 30), lines(1, 0));
        assert_eq!(hand.wheel(Vertical, 20), lines(1, 0));
        let pixels = |down, right| Some(Post::Pixels { down, right });
        assert_eq!(hand.smooth(Vertical, 12.5), pixels(12, 0));
        assert_eq!(hand.smooth(Vertical, 0.5), pixels(1, 0));
        assert_eq!(hand.smooth(Horizontal, -7.25), pixels(0, -7));
        assert_eq!(hand.smooth(Vertical, f64::INFINITY), None);
        assert_eq!(hand.smooth(Vertical, 1e300), pixels(10_000, 0));
        assert_eq!(hand.smooth(Vertical, -1e300), pixels(-10_000, 0));
        // Each axis has its own rest, and nothing overflows.
        assert_eq!(hand.wheel(Vertical, 39), None);
        assert_eq!(hand.wheel(Horizontal, 1), None);
        assert_eq!(hand.wheel(Vertical, i32::MAX), lines(i32::MAX / 40, 0));
        hand.clear_rests();
        assert_eq!(hand.smooth(Vertical, 0.9), None);
        hand.clear_rests();
        assert_eq!(hand.smooth(Vertical, 0.9), None);
        // A new session begins without the rest of the last one.
        assert_eq!(hand.wheel(Vertical, 39), None);
        hand.clear_rests();
        assert_eq!(hand.wheel(Vertical, 1), None);
    }
}
