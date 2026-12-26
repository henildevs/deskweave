// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: linux-helper/src/capture.c, linux-helper/src/crossing.c, linux-helper/src/localwatch.c, shared/cursorlock.js

//! What the user's own keyboard and mouse ask of Deskweave itself while one computer drives
//! another. Pure: no display, no clock, no I/O.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use super::crossing::Held;

/// Two taps of Right Alt this close together bring the pointer home.
pub const DOUBLE_TAP: Duration = Duration::from_millis(400);

pub(super) const KEY_ESC: u16 = 1;
pub(super) const KEY_CAPS_LOCK: u16 = 58;
pub const KEY_SCROLL_LOCK: u16 = 70;
const KEY_RIGHT_ALT: u16 = 100;
/// Right Alt alone: Compose, another layout, or the menu of a program.
const TAP: [(u16, bool); 2] = [(KEY_RIGHT_ALT, true), (KEY_RIGHT_ALT, false)];

const SUPER: u8 = 1;
const CONTROL: u8 = 2;
const ALT: u8 = 4;
const SHIFT: u8 = 8;

fn modifier_bit(code: u16) -> u8 {
    match code {
        125 | 126 => SUPER,
        29 | 97 => CONTROL,
        56 | 100 => ALT,
        42 | 54 => SHIFT,
        _ => 0,
    }
}

/// Modifiers and Caps Lock do not repeat when held.
pub fn repeats(code: u16) -> bool {
    modifier_bit(code) == 0 && code != KEY_CAPS_LOCK
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hotkey {
    /// Ctrl+Alt+Super+Esc: everything home, and sharing off.
    Emergency,
    /// Right Alt twice: the pointer comes home.
    Home,
    /// Scroll Lock: the pointer stays where it is, or may cross again.
    Lock,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum RightAlt {
    #[default]
    Up,
    /// It was down when watching began, or another key that the layout has as AltGr. Its release may never come here, so the other
    /// computer has it only for the next key. It is no tap.
    Before,
    /// Down, but not sent: it may become a tap.
    Waiting,
    /// Part of a shortcut or an AltGr character, so the other computer has it.
    Sent,
}

/// Finds the hotkeys in the keys that are typed, and holds back what belongs to them.
#[derive(Debug, Default)]
pub struct Keys {
    /// Modifiers that were already down when watching began; which side is not known.
    before: u8,
    modifiers: BTreeSet<u16>,
    /// Keys whose repeats and release belong to a hotkey.
    used: BTreeSet<u16>,
    right_alt: RightAlt,
    /// Not sent yet: with a second one it is no tap for the other computer.
    last_tap: Option<Instant>,
}

impl Keys {
    pub fn new(held: Held) -> Self {
        let bit = |on: bool, bit: u8| if on { bit } else { 0 };
        Self {
            before: bit(held.super_key, SUPER)
                | bit(held.control, CONTROL)
                | bit(held.alt, ALT)
                | bit(held.shift, SHIFT),
            right_alt: match held.right_alt {
                true => RightAlt::Before,
                false => RightAlt::Up,
            },
            ..Self::default()
        }
    }

    fn held_modifiers(&self) -> u8 {
        let held = self.modifiers.iter().map(|code| modifier_bit(*code));
        held.fold(self.before, |bits, bit| bits | bit)
    }

    /// One key going down or up: what to send for it, in order, and the hotkey it completes.
    pub fn key(
        &mut self,
        code: u16,
        pressed: bool,
        now: Instant,
    ) -> (Vec<(u16, bool)>, Option<Hotkey>) {
        if self.used.contains(&code) {
            if !pressed {
                self.used.remove(&code);
            }
            return (Vec::new(), None);
        }
        let bit = modifier_bit(code);
        if bit != 0 {
            if pressed {
                self.modifiers.insert(code);
            } else {
                self.modifiers.remove(&code);
                self.before &= !bit;
            }
        }
        if pressed {
            let hotkey = match (code, self.held_modifiers()) {
                (KEY_ESC, held) if held == CONTROL | ALT | SUPER => Some(Hotkey::Emergency),
                (KEY_SCROLL_LOCK, 0) => Some(Hotkey::Lock),
                _ => None,
            };
            if hotkey.is_some() {
                self.used.insert(code);
                return (Vec::new(), hotkey);
            }
        }
        if code == KEY_RIGHT_ALT {
            return self.right_alt(pressed, now);
        }
        // A modifier that is let go belongs to a tap before it, too.
        let mut send = match pressed || bit != 0 {
            true => self.before_press(),
            false => Vec::new(),
        };
        // With Shift there are other characters: that one waits for the key after it.
        let has_alt_gr = pressed && repeats(code) && self.right_alt == RightAlt::Before;
        if has_alt_gr {
            self.right_alt = RightAlt::Up;
            send.push((KEY_RIGHT_ALT, true));
        }
        send.push((code, pressed));
        if has_alt_gr {
            send.push((KEY_RIGHT_ALT, false));
        }
        (send, None)
    }

    /// Escape was pressed for something here: it is not sent, up to its release. `false`: it belongs to
    /// the emergency keys.
    #[cfg(feature = "drag")]
    pub fn keep_escape(&mut self) -> bool {
        let keeps = self.held_modifiers() != CONTROL | ALT | SUPER;
        if keeps {
            self.used.insert(KEY_ESC);
        }
        keeps
    }

    /// Something else is pressed, a key or a mouse button: a tap of Right Alt before it was meant for the other computer, and
    /// one that is held is part of a shortcut. Both have to go first.
    pub fn before_press(&mut self) -> Vec<(u16, bool)> {
        let mut send = self.take_tap();
        if self.right_alt == RightAlt::Waiting {
            self.right_alt = RightAlt::Sent;
            send.push((KEY_RIGHT_ALT, true));
        }
        send
    }

    fn take_tap(&mut self) -> Vec<(u16, bool)> {
        self.last_tap.take().map_or_else(Vec::new, |_| TAP.into())
    }

    /// When a tap of Right Alt can have no second one any more, and is to be sent with [`Self::late_tap`].
    pub fn tap_due(&self) -> Option<Instant> {
        Some(self.last_tap? + DOUBLE_TAP + Duration::from_millis(1))
    }

    pub fn late_tap(&mut self, now: Instant) -> Vec<(u16, bool)> {
        match self.tap_due() {
            Some(due) if now >= due => self.take_tap(),
            _ => Vec::new(),
        }
    }

    fn right_alt(&mut self, pressed: bool, now: Instant) -> (Vec<(u16, bool)>, Option<Hotkey>) {
        if pressed {
            if self.right_alt == RightAlt::Up {
                self.right_alt = RightAlt::Waiting;
            }
            return (Vec::new(), None);
        }
        match std::mem::take(&mut self.right_alt) {
            RightAlt::Up | RightAlt::Before => (Vec::new(), None),
            RightAlt::Sent => (vec![(KEY_RIGHT_ALT, false)], None),
            RightAlt::Waiting => {
                let late = self.late_tap(now);
                if self.last_tap.take().is_some() {
                    return (Vec::new(), Some(Hotkey::Home));
                }
                self.last_tap = Some(now);
                (late, None)
            }
        }
    }
}

/// Less than this is a mouse that was bumped, not used.
const LOCAL_PX: f64 = 6.0;
const LOCAL_GAP: Duration = Duration::from_millis(300);
/// The hand may still be on this computer's mouse when the other one takes over.
const LOCAL_GRACE: Duration = Duration::from_millis(300);

/// Tells when somebody uses the mouse of a computer that is being driven.
#[derive(Debug)]
pub struct LocalMouse {
    since: Instant,
    px: f64,
    last: Instant,
}

impl LocalMouse {
    pub fn new(now: Instant) -> Self {
        Self {
            since: now,
            px: 0.0,
            last: now,
        }
    }

    pub fn moved(&mut self, dx: f64, dy: f64, now: Instant) -> bool {
        if !self.clicked(now) {
            return false;
        }
        if now.saturating_duration_since(self.last) > LOCAL_GAP {
            self.px = 0.0;
        }
        self.last = now;
        self.px += dx.abs() + dy.abs();
        self.px >= LOCAL_PX
    }

    pub fn clicked(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.since) >= LOCAL_GRACE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: u16 = 30;
    const CTRL: u16 = 29;
    const LEFT_ALT: u16 = 56;
    const SUPER_KEY: u16 = 125;
    const LEFT_SHIFT: u16 = 42;

    struct Rig {
        keys: Keys,
        start: Instant,
    }

    fn rig(held: Held) -> Rig {
        Rig {
            keys: Keys::new(held),
            start: Instant::now(),
        }
    }

    impl Rig {
        fn key(&mut self, ms: u64, code: u16, down: bool) -> (Vec<(u16, bool)>, Option<Hotkey>) {
            let now = self.start + Duration::from_millis(ms);
            self.keys.key(code, down, now)
        }

        fn late(&mut self, ms: u64) -> Vec<(u16, bool)> {
            self.keys.late_tap(self.start + Duration::from_millis(ms))
        }

        fn tap(&mut self, ms: u64) -> Option<Hotkey> {
            assert_eq!(self.key(ms, KEY_RIGHT_ALT, true), (vec![], None));
            let (sent, hotkey) = self.key(ms, KEY_RIGHT_ALT, false);
            assert_eq!(sent, [], "a tap is not sent at once");
            hotkey
        }
    }

    // capture.c detect_hotkey(); helper-test.js 8: "taps never reach the other computer".
    #[test]
    fn right_alt_twice_goes_home() {
        let mut r = rig(Held::default());
        assert_eq!(r.tap(0), None);
        assert_eq!(r.tap(400), Some(Hotkey::Home));
        assert_eq!(r.tap(500), None, "a third tap starts again");

        let mut r = rig(Held::default());
        assert_eq!(r.tap(0), None);
        assert_eq!(r.late(400), []);
        assert_eq!(r.late(401), TAP);
        assert_eq!(r.late(402), [], "only once");
        assert_eq!(r.tap(403), None, "too slow");
        assert_eq!(r.tap(500), Some(Hotkey::Home), "counts from the last tap");

        let mut r = rig(Held::default());
        r.tap(0);
        r.key(10, A, true);
        r.key(20, A, false);
        assert_eq!(r.tap(100), None, "another key in between");
        assert_eq!(r.tap(200), Some(Hotkey::Home));
        assert_eq!(r.late(9000), [], "neither of the two is sent");

        // A letter that is let go only then does not count.
        let mut r = rig(Held::default());
        r.key(0, A, true);
        assert_eq!(r.tap(10), None);
        r.key(20, A, false);
        assert_eq!(r.tap(100), Some(Hotkey::Home));
    }

    #[test]
    fn right_alt_alone_goes_there_with_the_next_key_or_a_moment_later() {
        let there = |keys: &[(u16, bool)]| [&TAP[..], keys].concat();
        let mut r = rig(Held::default());
        // Compose, and then a key.
        r.tap(0);
        assert_eq!(r.key(50, A, true).0, there(&[(A, true)]));
        assert_eq!(r.key(60, A, false).0, [(A, false)]);
        // A click.
        r.tap(1000);
        assert_eq!(r.keys.before_press(), TAP);
        // Compose, and then a character of AltGr.
        r.tap(2000);
        assert_eq!(r.key(2100, KEY_RIGHT_ALT, true).0, []);
        let both = [(KEY_RIGHT_ALT, true), (A, true)];
        assert_eq!(r.key(2110, A, true).0, there(&both));
        r.key(2120, A, false);
        assert_eq!(
            r.key(2130, KEY_RIGHT_ALT, false).0,
            [(KEY_RIGHT_ALT, false)]
        );
        // The second one is held so long that the first one goes, and that nobody has looked meanwhile.
        for looks in [true, false] {
            let mut r = rig(Held::default());
            r.tap(0);
            r.key(300, KEY_RIGHT_ALT, true);
            let late = if looks { r.late(401) } else { Vec::new() };
            let (sent, hotkey) = r.key(500, KEY_RIGHT_ALT, false);
            assert_eq!(([late, sent].concat(), hotkey), (TAP.into(), None));
            assert_eq!(r.late(901), TAP);
        }
    }

    /// Another layout with Shift and right Alt, in both orders, and Shift with Compose.
    #[test]
    fn right_alt_with_shift_is_right_alt_with_shift_there() {
        let (shift, right_alt) = (LEFT_SHIFT, KEY_RIGHT_ALT);
        for (first, second) in [(shift, right_alt), (right_alt, shift)] {
            let nested = [
                (first, true),
                (second, true),
                (second, false),
                (first, false),
            ];
            let crossed = [
                (first, true),
                (second, true),
                (first, false),
                (second, false),
            ];
            for order in [nested, crossed] {
                let mut r = rig(Held::default());
                let mut sent = Vec::new();
                for (code, pressed) in order {
                    sent.extend(r.key(0, code, pressed).0);
                }
                assert_eq!([sent, r.late(401)].concat(), order);
            }
        }
    }

    /// Home saw the press, and the other computer has to hear of it before the character.
    #[test]
    fn alt_gr_held_while_crossing_goes_with_the_next_key() {
        let held = Held {
            right_alt: true,
            ..Held::default()
        };
        let [down, up] = TAP;
        // It is let go here, or its release never comes: a key that the layout has as AltGr, or it was up a moment before.
        for its_release in [true, false] {
            let mut r = rig(held);
            assert_eq!(r.key(0, LEFT_SHIFT, true).0, [(LEFT_SHIFT, true)]);
            assert_eq!(r.key(5, A, true).0, [down, (A, true), up]);
            assert_eq!(r.key(10, A, false).0, [(A, false)]);
            r.key(15, LEFT_SHIFT, false);
            if its_release {
                assert_eq!(r.key(20, KEY_RIGHT_ALT, false).0, []);
            }
            assert_eq!(r.key(30, A, true).0, [(A, true)]);
            r.key(40, A, false);
            assert_eq!(r.key(50, KEY_SCROLL_LOCK, true).1, Some(Hotkey::Lock));
            r.key(60, KEY_SCROLL_LOCK, false);
            assert_eq!(r.tap(100), None);
            assert_eq!(r.tap(200), Some(Hotkey::Home));
        }

        // Let go without a key: nothing is sent, and it is not the first of two taps.
        let mut r = rig(held);
        assert_eq!(r.key(0, KEY_RIGHT_ALT, false), (vec![], None));
        assert_eq!(r.keys.tap_due(), None);
        assert_eq!(r.tap(100), None);

        // Left Alt is told by nobody, as before.
        let mut r = rig(Held {
            alt: true,
            ..Held::default()
        });
        assert_eq!(r.key(0, A, true).0, [(A, true)]);
        assert_eq!(r.key(10, LEFT_ALT, false).0, [(LEFT_ALT, false)]);
    }

    // capture.c on_key(), flush_hotkey(): AltGr typing still works.
    #[test]
    fn right_alt_is_replayed_before_another_key() {
        let mut r = rig(Held::default());
        assert_eq!(r.key(0, KEY_RIGHT_ALT, true), (vec![], None));
        let both = vec![(KEY_RIGHT_ALT, true), (A, true)];
        assert_eq!(r.key(10, A, true), (both, None));
        assert_eq!(r.key(20, A, false), (vec![(A, false)], None));
        assert_eq!(r.key(30, A, true), (vec![(A, true)], None), "only once");
        assert_eq!(
            r.key(40, KEY_RIGHT_ALT, false),
            (vec![(KEY_RIGHT_ALT, false)], None)
        );
        assert_eq!(r.tap(50), None, "that was not a tap");
        assert_eq!(r.late(451), TAP);

        // A click with Right Alt held.
        r.key(500, KEY_RIGHT_ALT, true);
        assert_eq!(r.keys.before_press(), [(KEY_RIGHT_ALT, true)]);
        assert_eq!(r.keys.before_press(), []);
    }

    // crossing.c crossing_key(); emergency-return.js.
    #[test]
    fn the_emergency_chord() {
        let mut r = rig(Held::default());
        for code in [CTRL, LEFT_ALT] {
            assert_eq!(r.key(0, code, true), (vec![(code, true)], None));
        }
        let esc = r.key(0, KEY_ESC, true);
        assert_eq!(esc, (vec![(KEY_ESC, true)], None), "without Super");
        r.key(0, KEY_ESC, false);
        r.key(0, SUPER_KEY, true);
        r.key(0, LEFT_SHIFT, true);
        assert_eq!(r.key(0, KEY_ESC, true).1, None, "with Shift too");
        r.key(0, KEY_ESC, false);
        r.key(0, LEFT_SHIFT, false);
        assert_eq!(
            r.key(0, KEY_ESC, true),
            (vec![], Some(Hotkey::Emergency)),
            "never sent"
        );
        assert_eq!(r.key(0, KEY_ESC, true), (vec![], None), "nor its repeat");
        assert_eq!(r.key(0, KEY_ESC, false), (vec![], None), "nor its release");
    }

    // crossing-modifier-settings.js: "a key held before crossing is included in the handover".
    #[test]
    fn modifiers_held_before_count_until_they_are_released() {
        let held = Held {
            control: true,
            shift: true,
            ..Held::default()
        };
        let mut r = rig(held);
        r.key(0, LEFT_ALT, true);
        r.key(0, SUPER_KEY, true);
        assert_eq!(r.key(0, KEY_ESC, true).1, None, "Shift is held");
        r.key(0, KEY_ESC, false);
        r.key(0, LEFT_SHIFT, false);
        assert_eq!(r.key(0, KEY_ESC, true).1, Some(Hotkey::Emergency));
    }

    // cursorlock.js LockKey.intercept().
    #[test]
    fn scroll_lock_is_used_up() {
        let mut r = rig(Held::default());
        assert_eq!(
            r.key(0, KEY_SCROLL_LOCK, true),
            (vec![], Some(Hotkey::Lock))
        );
        assert_eq!(r.key(0, KEY_SCROLL_LOCK, true), (vec![], None), "repeat");
        assert_eq!(r.key(0, KEY_SCROLL_LOCK, false), (vec![], None));
        let release = r.key(0, KEY_SCROLL_LOCK, false);
        assert_eq!(release, (vec![(KEY_SCROLL_LOCK, false)], None), "only once");
        r.key(0, CTRL, true);
        let with_control = r.key(0, KEY_SCROLL_LOCK, true);
        assert_eq!(with_control, (vec![(KEY_SCROLL_LOCK, true)], None));
    }

    #[test]
    fn modifiers_do_not_repeat() {
        assert!(repeats(A) && repeats(KEY_ESC));
        for code in [29, 97, 42, 54, 56, 100, 125, 126, KEY_CAPS_LOCK] {
            assert!(!repeats(code), "{code}");
        }
    }

    // localwatch.c local_note().
    #[test]
    fn a_bumped_mouse_is_not_a_used_one() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut mouse = LocalMouse::new(start);
        assert!(!mouse.clicked(at(299)) && mouse.clicked(at(300)));
        assert!(!mouse.moved(50.0, 0.0, at(299)), "just taken over");
        assert!(!mouse.moved(3.0, -2.0, at(400)), "5 px");
        assert!(
            !mouse.moved(5.0, 0.0, at(701)),
            "after a pause it starts again"
        );
        assert!(mouse.moved(0.0, 1.0, at(800)));
    }
}
