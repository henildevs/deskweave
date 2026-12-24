// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: mac-helper/Sources/macshare-helper/Capture.swift

//! What the capture of a Mac does with each event: report it, let it pass, or keep it from the
//! programs here. No call into the system, so that it is tested on Linux, too. `macos_capture.rs`
//! asks it for each event, on the thread of the tap.

use std::collections::{BTreeSet, VecDeque};
use std::time::{Duration, Instant};

use super::capture::{Captured, Watch};
use super::crossing::{Held, at_outer_edge, outward};
use super::keys::KEY_CAPS_LOCK;
use super::lane::{EventKind, ScrollAxis};
use super::mac_events::{MediaKey, is_down, key_from_mac};
use super::receiver::{Edge, ScreenRect};

/// While driving, a daemon that takes nothing out of the queue for so long does not work any more.
const STUCK: Duration = Duration::from_millis(1500);
const QUEUE_MAX: usize = 1024;
/// The longest wait for the user to let go of what was pressed for the other computer.
pub const RELEASE_WAIT: Duration = Duration::from_secs(3);
/// How old the list of displays may be: one may have been unplugged.
const DISPLAYS_AGE: Duration = Duration::from_millis(500);

/// `CGEventType`. The numbers above these say that the system has turned the tap off.
pub const LEFT_DOWN: u32 = 1;
pub const LEFT_UP: u32 = 2;
const RIGHT_DOWN: u32 = 3;
const RIGHT_UP: u32 = 4;
pub const MOVED: u32 = 5;
const LEFT_DRAGGED: u32 = 6;
const RIGHT_DRAGGED: u32 = 7;
const KEY_DOWN: u32 = 10;
const KEY_UP: u32 = 11;
const FLAGS_CHANGED: u32 = 12;
/// Volume, brightness and the like, and much else (`NX_SYSDEFINED`).
pub const MEDIA: u32 = 14;
const SCROLL: u32 = 22;
const OTHER_DOWN: u32 = 25;
const OTHER_UP: u32 = 26;
const OTHER_DRAGGED: u32 = 27;
const TURNED_OFF: u32 = 0xFFFF;

/// One event, as numbers.
#[derive(Debug, Clone, Copy, Default)]
pub struct Input {
    pub kind: u32,
    pub at: (f64, f64),
    pub delta: (i64, i64),
    pub flags: u64,
    pub key: u16,
    pub repeat: bool,
    pub media: Option<MediaKey>,
    /// 0 left, 1 right, 2 middle.
    pub button: i64,
    /// Down and to the right: points of a trackpad, else lines of a wheel.
    pub scroll: (f64, f64),
    pub smooth: bool,
    /// The fingers are off, and the scrolling runs out.
    pub runs_out: bool,
    /// For a press at home: how often the pasteboard of drags has changed until now.
    pub count: Option<i64>,
}

/// What to do now. Nothing of it may happen while the lock is held.
#[derive(Debug, Default, PartialEq)]
pub struct Answer {
    /// The programs here get the event.
    pub pass: bool,
    pub wake: bool,
    /// Nobody else gives the mouse back: do it now, with the pointer there.
    pub home: Option<(Edge, f64)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum State {
    /// At home, or driven: see [`Watch::driven`].
    Free,
    /// The tap that can keep events is there and lets everything pass.
    Starting,
    Driving,
    /// At home again, but something that was pressed for the other computer is still held.
    Leaving(Instant),
}

/// Which events a tap is needed for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tap {
    /// Motion without a button, only to look.
    Moves,
    /// The same, and the left button and motion with it: files may be dragged over an edge.
    Drags,
    /// Everything, only to look.
    Look,
    /// Everything, and it can be kept.
    Keep,
}

impl Tap {
    /// One bit for each kind.
    pub fn events(self) -> u64 {
        match self {
            // At home no key and no click is seen.
            Self::Moves => 1 << MOVED,
            Self::Drags => 1 << MOVED | 1 << LEFT_DOWN | 1 << LEFT_UP | 1 << LEFT_DRAGGED,
            // Without gestures and media keys: nobody asks for them.
            Self::Look => 0x0E40_1CFE,
            Self::Keep => u64::MAX,
        }
    }
}

/// A key or a button, for what is held.
type Thing = u32;

fn button(number: i64) -> Thing {
    0x1_0000 + number.clamp(0, 0xFF) as u32
}

fn media(key: MediaKey) -> Thing {
    0x2_0000 + u32::from(key.what)
}

enum What {
    Motion,
    Down(Thing, Option<EventKind>),
    Repeat(Thing),
    Up(Thing, Option<EventKind>),
    CapsLock,
    Scroll,
    /// A media key that the other computer does not have, or no key at all.
    NotOurs,
    Other,
}

pub struct Core {
    state: State,
    watch: Watch,
    displays: Vec<ScreenRect>,
    read_at: Option<Instant>,
    /// Edges where the pointer was with the last motion.
    touched: Vec<Edge>,
    /// Where the pointer touched an edge last.
    left: (Edge, f64),
    /// Pressed while driving. The programs here must not get its release, but that of all others:
    /// they saw the press.
    pressed: BTreeSet<Thing>,
    queue: VecDeque<(Instant, Captured)>,
    /// The system has turned off a tap that only looks.
    pub is_dead: bool,
    /// How often the left button was pressed and let go.
    pub clicks: u64,
    /// [`Input::count`] of the press that is still held. It is worth nothing if anything after it was missed.
    pub count: Option<i64>,
}

impl Default for Core {
    fn default() -> Self {
        Self {
            state: State::Free,
            watch: Watch::default(),
            displays: Vec::new(),
            read_at: None,
            touched: Vec::new(),
            left: (Edge::Left, 0.5),
            pressed: BTreeSet::new(),
            queue: VecDeque::new(),
            is_dead: false,
            clicks: 0,
            count: None,
        }
    }
}

impl Core {
    /// While driving and until everything is let go, only [`Self::tap`] afterwards changes.
    pub fn watch(&mut self, watch: &Watch) {
        self.watch = watch.clone();
        self.read_at = None;
        self.touched.clear();
        // What was typed here while another computer controlled this one means something else now.
        if self.state == State::Free {
            self.queue.clear();
        }
    }

    pub fn tap(&self) -> Option<Tap> {
        match self.state {
            State::Free if self.watch.driven => Some(Tap::Look),
            State::Free if !self.watch.drags.is_empty() => Some(Tap::Drags),
            State::Free => (!self.watch.open.is_empty()).then_some(Tap::Moves),
            _ => Some(Tap::Keep),
        }
    }

    pub fn is_driving(&self) -> bool {
        self.state == State::Driving
    }

    /// When to stop waiting for what is held.
    pub fn leaves_at(&self) -> Option<Instant> {
        match self.state {
            State::Leaving(at) => Some(at),
            _ => None,
        }
    }

    pub fn left(&self) -> (Edge, f64) {
        self.left
    }

    pub fn pop(&mut self) -> Option<Captured> {
        Some(self.queue.pop_front()?.1)
    }

    /// Before the tap that can keep events is made.
    pub fn prepare(&mut self) {
        self.state = State::Starting;
        self.pressed.clear();
    }

    /// There is no such tap.
    pub fn give_up(&mut self) {
        self.state = State::Free;
    }

    pub fn begin(&mut self) {
        self.queue.clear();
        self.state = State::Driving;
    }

    /// Whether it drove until now. If not, somebody else has given the mouse back already.
    pub fn leave(&mut self, now: Instant) -> bool {
        let drove = self.is_driving();
        if drove {
            self.queue.clear();
            self.state = State::Leaving(now + RELEASE_WAIT);
        }
        drove
    }

    /// Whether the tap has nothing left to keep.
    pub fn has_left(&mut self, now: Instant) -> bool {
        let over = |at| self.pressed.is_empty() || now >= at;
        let is_over = self.leaves_at().is_some_and(over);
        if is_over {
            self.state = State::Free;
        }
        is_over
    }

    /// Whether the displays must be read before this event.
    pub fn wants_displays(&self, input: &Input, now: Instant) -> bool {
        let is_old = |at| now.saturating_duration_since(at) > DISPLAYS_AGE;
        let looks = match input.kind {
            MOVED => matches!(self.tap(), Some(Tap::Moves | Tap::Drags)),
            LEFT_DRAGGED => self.tap() == Some(Tap::Drags),
            _ => false,
        };
        looks && self.read_at.is_none_or(is_old)
    }

    pub fn set_displays(&mut self, displays: Vec<ScreenRect>, now: Instant) {
        self.displays = displays;
        self.read_at = Some(now);
    }

    pub fn event(&mut self, input: &Input, now: Instant) -> Answer {
        let waiting = self.queue.len();
        let mut answer = Answer {
            pass: true,
            ..Answer::default()
        };
        if input.kind >= TURNED_OFF {
            if self.is_driving() {
                self.lose("macOS turned the capture off", now);
                answer.home = Some(self.left);
            }
            self.is_dead = true;
            answer.wake = true;
            return answer;
        }
        if self.is_driving() && self.is_stuck(now) {
            self.lose(concat!(deskweave_core::name!(), " did not keep up"), now);
            answer.home = Some(self.left);
        }
        if input.kind == LEFT_DOWN || input.kind == LEFT_UP {
            self.clicks += 1;
            self.count = input.count;
        }
        match self.state {
            State::Free if self.watch.driven => self.look(input, now),
            State::Free if [MOVED, LEFT_DRAGGED].contains(&input.kind) => {
                self.at_edges(input, now);
            }
            State::Free | State::Starting => {}
            State::Driving => answer.pass = self.keep(input, now),
            State::Leaving(_) => {
                match what(input) {
                    // Nobody saw its release: it belongs to the programs here now.
                    What::Down(it, _) => {
                        self.pressed.remove(&it);
                    }
                    What::Up(it, _) => answer.pass = !self.pressed.remove(&it),
                    What::Repeat(it) => answer.pass = !self.pressed.contains(&it),
                    _ => {}
                }
                answer.wake = self.pressed.is_empty();
            }
        }
        answer.wake |= answer.home.is_some() || self.queue.len() > waiting;
        answer
    }

    fn is_stuck(&self, now: Instant) -> bool {
        let oldest = self.queue.front();
        self.queue.len() >= QUEUE_MAX
            || oldest.is_some_and(|(at, _)| now.saturating_duration_since(*at) > STUCK)
    }

    fn lose(&mut self, why: &'static str, now: Instant) {
        self.leave(now);
        self.queue.push_back((now, Captured::Lost(why.into())));
    }

    fn report(&mut self, captured: Captured, now: Instant) {
        // Only when the daemon hangs. While driving, `is_stuck` ends it before.
        if self.queue.len() >= QUEUE_MAX {
            self.queue.pop_front();
        }
        self.queue.push_back((now, captured));
    }

    fn report_input(&mut self, kind: impl IntoIterator<Item = EventKind>, now: Instant) {
        for kind in kind {
            self.report(Captured::Event(kind), now);
        }
    }

    /// Motion adds up while nobody takes it, and keeps the time of its beginning.
    fn report_motion(&mut self, (x, y): (i64, i64), now: Instant) {
        if (x, y) == (0, 0) {
            return;
        }
        if let Some((_, Captured::Motion { dx, dy })) = self.queue.back_mut() {
            *dx += x as f64;
            *dy += y as f64;
            return;
        }
        let (dx, dy) = (x as f64, y as f64);
        self.report(Captured::Motion { dx, dy }, now);
    }

    fn at_edges(&mut self, input: &Input, now: Instant) {
        let has = |flag: u64| input.flags & flag != 0;
        let held = Held {
            // With a button it is no `MOVED`.
            button: input.kind != MOVED,
            shift: has(0x2_0000),
            control: has(0x4_0000),
            alt: has(0x8_0000),
            super_key: has(0x10_0000),
            scroll_lock: false,
        };
        let (dx, dy) = (input.delta.0 as f64, input.delta.1 as f64);
        let edges = match held.button {
            true => &self.watch.drags,
            false => &self.watch.open,
        };
        for edge in edges.clone() {
            let position = at_outer_edge(&self.displays, edge, input.at.0, input.at.1);
            let was_there = self.touched.contains(&edge);
            let mut outward = outward(edge, dx, dy);
            if let Some(position) = position {
                self.left = (edge, position);
                if !was_there {
                    self.touched.push(edge);
                }
            } else if was_there {
                // This ends the push.
                self.touched.retain(|e| *e != edge);
                outward = outward.min(-1.0);
            } else {
                continue;
            }
            let push = Captured::Push {
                edge,
                outward,
                position,
                held,
            };
            self.report(push, now);
        }
    }

    /// While driven: what somebody does here.
    fn look(&mut self, input: &Input, now: Instant) {
        match what(input) {
            What::Motion => self.report_motion(input.delta, now),
            What::Down(_, kind) | What::Up(_, kind) => self.report_input(kind, now),
            What::Scroll if !input.runs_out => self.report_input(scrolled(input), now),
            _ => {}
        }
    }

    /// While driving. Returns whether the programs here get it nevertheless.
    fn keep(&mut self, input: &Input, now: Instant) -> bool {
        match what(input) {
            What::Motion => self.report_motion(input.delta, now),
            What::Down(it, kind) => {
                self.pressed.insert(it);
                self.report_input(kind, now);
            }
            What::Up(it, kind) => {
                self.report_input(kind, now);
                return !self.pressed.remove(&it);
            }
            What::CapsLock => {
                let code = KEY_CAPS_LOCK;
                let press = |pressed| EventKind::Key { code, pressed };
                self.report_input([press(true), press(false)], now);
            }
            What::Scroll => self.report_input(scrolled(input), now),
            What::NotOurs => return true,
            // The sender repeats by itself.
            What::Repeat(_) | What::Other => {}
        }
        false
    }
}

fn what(input: &Input) -> What {
    let click = |number: i64, pressed| {
        let code = u16::try_from(number).ok().filter(|n| *n < 5);
        let kind = code.map(|n| EventKind::Button {
            code: 272 + n,
            pressed,
        });
        match pressed {
            true => What::Down(button(number), kind),
            false => What::Up(button(number), kind),
        }
    };
    let typed = |pressed| {
        let code = key_from_mac(input.key);
        let kind = code.map(|code| EventKind::Key { code, pressed });
        match pressed {
            true => What::Down(input.key.into(), kind),
            false => What::Up(input.key.into(), kind),
        }
    };
    match input.kind {
        MOVED | LEFT_DRAGGED | RIGHT_DRAGGED | OTHER_DRAGGED => What::Motion,
        LEFT_DOWN => click(0, true),
        LEFT_UP => click(0, false),
        RIGHT_DOWN => click(1, true),
        RIGHT_UP => click(1, false),
        OTHER_DOWN => click(input.button, true),
        OTHER_UP => click(input.button, false),
        KEY_DOWN if input.repeat => What::Repeat(input.key.into()),
        KEY_DOWN => typed(true),
        KEY_UP => typed(false),
        FLAGS_CHANGED => match key_from_mac(input.key) {
            // It comes once for each switch.
            Some(KEY_CAPS_LOCK) => What::CapsLock,
            Some(code) => is_down(code, input.flags).map_or(What::Other, typed),
            None => What::Other,
        },
        SCROLL => What::Scroll,
        MEDIA => {
            let Some((key, code)) = input.media.and_then(|key| Some((key, key.code()?))) else {
                return What::NotOurs;
            };
            let kind = |pressed| Some(EventKind::Key { code, pressed });
            match key.down {
                true if key.repeat => What::Repeat(media(key)),
                true => What::Down(media(key), kind(true)),
                false => What::Up(media(key), kind(false)),
            }
        }
        _ => What::Other,
    }
}

fn scrolled(input: &Input) -> impl Iterator<Item = EventKind> {
    let (down, right) = input.scroll;
    let smooth = input.smooth;
    [
        (ScrollAxis::Vertical, down),
        (ScrollAxis::Horizontal, right),
    ]
    .into_iter()
    .filter(|(_, value)| *value != 0.0)
    .map(move |(axis, value)| match smooth {
        true => EventKind::ScrollSmooth { axis, value },
        // One line is one notch.
        false => EventKind::Scroll {
            axis,
            v120: (value * 120.0) as i32,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHIFT: u16 = 0x38;
    const LETTER: u16 = 0x00;

    fn screen() -> ScreenRect {
        ScreenRect {
            x: 0,
            y: 0,
            width: 1000,
            height: 501,
        }
    }

    fn core(open: &[Edge], driven: bool) -> Core {
        let mut core = Core::default();
        core.watch(&Watch {
            open: open.to_vec(),
            driven,
            ..Watch::default()
        });
        core.set_displays(vec![screen()], Instant::now());
        core
    }

    fn driving() -> Core {
        let mut core = core(&[Edge::Right], false);
        core.prepare();
        core.begin();
        core
    }

    fn moved(x: f64, y: f64, delta: (i64, i64)) -> Input {
        Input {
            kind: MOVED,
            at: (x, y),
            delta,
            ..Input::default()
        }
    }

    fn pressed(kind: u32, key: u16) -> Input {
        Input {
            kind,
            key,
            ..Input::default()
        }
    }

    fn shift(is_down: bool) -> Input {
        Input {
            flags: if is_down { 0x2_0002 } else { 0 },
            ..pressed(FLAGS_CHANGED, SHIFT)
        }
    }

    fn volume_up(down: bool, repeat: bool) -> Input {
        Input {
            media: Some(MediaKey {
                what: 0,
                down,
                repeat,
            }),
            ..pressed(MEDIA, 0)
        }
    }

    fn said(core: &mut Core) -> Vec<Captured> {
        std::iter::from_fn(|| core.pop()).collect()
    }

    fn typed(code: u16, pressed: bool) -> Captured {
        Captured::Event(EventKind::Key { code, pressed })
    }

    #[test]
    fn at_home_only_a_push_at_an_open_edge_is_told() {
        let mut core = core(&[Edge::Right], false);
        let now = Instant::now();
        let mut go = |input: Input| {
            let answer = core.event(&input, now);
            assert!(answer.pass, "{input:?}");
            let said = said(&mut core);
            assert_eq!(answer.wake, !said.is_empty());
            said
        };
        assert_eq!(go(moved(500.0, 250.0, (9, 0))), []);
        // The left edge leads nowhere.
        assert_eq!(go(moved(0.0, 250.0, (-9, 0))), []);
        let push = |outward, position| Captured::Push {
            edge: Edge::Right,
            outward,
            position,
            held: Held::default(),
        };
        assert_eq!(go(moved(999.0, 250.0, (30, 1))), [push(30.0, Some(0.5))]);
        assert_eq!(go(moved(999.99, 500.0, (4, 1))), [push(4.0, Some(1.0))]);
        // The first motion away ends the push, and the others say nothing.
        assert_eq!(go(moved(990.0, 250.0, (-9, 0))), [push(-9.0, None)]);
        assert_eq!(go(moved(980.0, 250.0, (-9, 0))), []);
        // Also if it does not say that it goes away.
        go(moved(999.0, 250.0, (1, 0)));
        assert_eq!(go(moved(990.0, 250.0, (0, 9))), [push(-1.0, None)]);
        // Dragging, typing and clicking are nobody's business.
        for kind in [LEFT_DRAGGED, KEY_DOWN, LEFT_DOWN, SCROLL] {
            let input = Input {
                kind,
                scroll: (1.0, 0.0),
                ..moved(999.0, 250.0, (30, 0))
            };
            assert_eq!(go(input), []);
        }
        let with_keys = Input {
            flags: 0x2_0000 | 0x4_0000 | 0x8_0000 | 0x10_0000,
            ..moved(999.0, 250.0, (30, 0))
        };
        let told = go(with_keys);
        let [Captured::Push { held, .. }] = &told[..] else {
            panic!("{told:?}")
        };
        assert!(held.shift && held.control && held.alt && held.super_key && !held.button);
    }

    #[test]
    fn a_drag_is_told_only_where_files_may_cross() {
        let now = Instant::now();
        let mut core = core(&[Edge::Left, Edge::Right], false);
        assert_eq!(core.tap(), Some(Tap::Moves), "the left button is not seen");
        let watch = |drags: &[Edge], driven| Watch {
            open: vec![Edge::Left, Edge::Right],
            drags: drags.to_vec(),
            driven,
            ..Watch::default()
        };
        core.watch(&watch(&[Edge::Right], false));
        assert_eq!(core.tap(), Some(Tap::Drags));
        let keys = 1 << KEY_DOWN | 1 << KEY_UP | 1 << FLAGS_CHANGED | 1 << SCROLL;
        assert_eq!(Tap::Drags.events() & keys, 0, "still no key");

        let press = Input {
            count: Some(7),
            ..pressed(LEFT_DOWN, 0)
        };
        let drag = |x, dx| Input {
            kind: LEFT_DRAGGED,
            ..moved(x, 250.0, (dx, 0))
        };
        let go = |core: &mut Core, input: Input| {
            assert!(core.event(&input, now).pass, "{input:?}");
            said(core)
        };
        assert_eq!(go(&mut core, press), []);
        assert_eq!((core.clicks, core.count), (1, Some(7)));
        let push = Captured::Push {
            edge: Edge::Right,
            outward: 30.0,
            position: Some(0.5),
            held: Held {
                button: true,
                ..Held::default()
            },
        };
        assert_eq!(go(&mut core, drag(999.0, 30)), [push]);
        // It leaves the edge, and at the other one no files may cross.
        assert_eq!(go(&mut core, drag(500.0, -30)).len(), 1);
        assert_eq!(go(&mut core, drag(0.0, -30)), []);
        // The count belongs to one press only.
        assert_eq!(go(&mut core, pressed(LEFT_UP, 0)), []);
        assert_eq!((core.clicks, core.count), (2, None));

        // They are counted in each state, also while the capture starts.
        core.prepare();
        core.event(&pressed(LEFT_DOWN, 0), now);
        core.begin();
        core.event(&pressed(LEFT_UP, 0), now);
        assert_eq!((core.clicks, core.count), (4, None));
        core.watch(&watch(&[], true));
        assert_ne!(core.tap(), Some(Tap::Drags));
    }

    #[test]
    fn displays_are_read_again_only_for_a_motion_at_home() {
        let mut core = core(&[Edge::Right], false);
        let now = Instant::now();
        let motion = moved(1.0, 1.0, (1, 0));
        core.set_displays(vec![screen()], now);
        let later = now + Duration::from_millis(501);
        assert!(!core.wants_displays(&motion, now));
        assert!(core.wants_displays(&motion, later));
        assert!(!core.wants_displays(&pressed(KEY_DOWN, LETTER), later));
        core.prepare();
        assert!(!core.wants_displays(&motion, later));
    }

    #[test]
    fn while_driving_everything_is_told_and_kept() {
        let mut core = driving();
        let now = Instant::now();
        let mut go = |input: Input, passes: bool| {
            assert_eq!(core.event(&input, now).pass, passes, "{input:?}");
            said(&mut core)
        };
        let motion = |dx, dy| Captured::Motion { dx, dy };
        assert_eq!(go(moved(500.0, 250.0, (3, -2)), false), [motion(3.0, -2.0)]);
        for kind in [LEFT_DRAGGED, RIGHT_DRAGGED, OTHER_DRAGGED] {
            let drag = Input {
                kind,
                ..moved(0.0, 0.0, (1, 0))
            };
            assert_eq!(go(drag, false), [motion(1.0, 0.0)]);
        }
        assert_eq!(go(pressed(KEY_DOWN, LETTER), false), [typed(30, true)]);
        let repeat = Input {
            repeat: true,
            ..pressed(KEY_DOWN, LETTER)
        };
        assert_eq!(go(repeat, false), []);
        assert_eq!(go(pressed(KEY_UP, LETTER), false), [typed(30, false)]);
        assert_eq!(go(shift(true), false), [typed(42, true)]);
        assert_eq!(go(shift(false), false), [typed(42, false)]);
        let caps_lock = pressed(FLAGS_CHANGED, 0x39);
        assert_eq!(go(caps_lock, false), [typed(58, true), typed(58, false)]);
        // Fn, a key that nobody knows, and a gesture: kept, and nothing to say.
        for input in [
            pressed(FLAGS_CHANGED, 0x3F),
            pressed(KEY_DOWN, 0x7F),
            pressed(KEY_UP, 0x7F),
            pressed(29, 0),
        ] {
            assert_eq!(go(input, false), []);
        }
        for (down, up, button, code) in [
            (LEFT_DOWN, LEFT_UP, 0, 272),
            (RIGHT_DOWN, RIGHT_UP, 1, 273),
            (OTHER_DOWN, OTHER_UP, 2, 274),
            (OTHER_DOWN, OTHER_UP, 4, 276),
        ] {
            for (kind, pressed) in [(down, true), (up, false)] {
                let click = Input {
                    kind,
                    button,
                    ..Input::default()
                };
                let button = Captured::Event(EventKind::Button { code, pressed });
                assert_eq!(go(click, false), [button]);
            }
        }
        // The left one is still held.
        let other_shift = Input {
            flags: 0x2_0002,
            ..pressed(FLAGS_CHANGED, 0x3C)
        };
        assert_eq!(go(other_shift, true), [typed(54, false)]);
        assert_eq!(go(volume_up(true, false), false), [typed(115, true)]);
        assert_eq!(go(volume_up(true, true), false), [], "the sender repeats");
        assert_eq!(go(volume_up(false, false), false), [typed(115, false)]);
        // What the other computer does not know stays here: the key that ejects, and what is no key.
        let mut eject = volume_up(true, false);
        eject.media.as_mut().unwrap().what = 14;
        assert_eq!(go(eject, true), []);
        assert_eq!(go(pressed(MEDIA, 0), true), []);
    }

    #[test]
    fn a_wheel_tells_notches_and_a_trackpad_points() {
        use ScrollAxis::{Horizontal, Vertical};
        let mut core = driving();
        let mut go = |scroll, smooth| {
            let input = Input {
                kind: SCROLL,
                scroll,
                smooth,
                ..Input::default()
            };
            core.event(&input, Instant::now());
            said(&mut core)
        };
        let notches = |axis, v120| Captured::Event(EventKind::Scroll { axis, v120 });
        assert_eq!(go((-2.0, 0.0), false), [notches(Vertical, -240)]);
        assert_eq!(go((0.0, 1.0), false), [notches(Horizontal, 120)]);
        let points = |axis, value| Captured::Event(EventKind::ScrollSmooth { axis, value });
        let both = [points(Vertical, 3.0), points(Horizontal, -1.0)];
        assert_eq!(go((3.0, -1.0), true), both);
        assert_eq!(go((0.0, 0.0), true), []);
    }

    #[test]
    fn what_was_down_before_is_let_go_here() {
        let now = Instant::now();
        let mut core = core(&[Edge::Right], false);
        core.prepare();
        // Shift was held already, and this is pressed before it drives.
        assert!(core.event(&pressed(KEY_DOWN, LETTER), now).pass);
        core.begin();
        assert_eq!(said(&mut core), []);
        // Its repeats write nothing here.
        let repeat = Input {
            repeat: true,
            ..pressed(KEY_DOWN, LETTER)
        };
        assert!(!core.event(&repeat, now).pass);
        for (input, passes) in [
            (pressed(KEY_UP, LETTER), true),
            (shift(false), true),
            (pressed(LEFT_UP, 0), true),
            // Now it is pressed for the other computer.
            (pressed(KEY_DOWN, LETTER), false),
            (pressed(KEY_UP, LETTER), false),
        ] {
            assert_eq!(core.event(&input, now).pass, passes, "{input:?}");
        }
        // The sender knows what the other computer has seen pressed.
        assert_eq!(said(&mut core).len(), 5);
    }

    #[test]
    fn what_was_pressed_there_does_not_end_here() {
        let now = Instant::now();
        let mut core = driving();
        core.event(&pressed(KEY_DOWN, LETTER), now);
        core.event(&shift(true), now);
        core.event(&volume_up(true, false), now);
        assert!(core.leave(now) && !core.leave(now), "once only");
        assert_eq!(core.tap(), Some(Tap::Keep));
        assert_eq!(said(&mut core), [], "what waited is not sent any more");
        assert!(!core.has_left(now));
        // New input is for the programs here.
        assert!(core.event(&pressed(KEY_DOWN, 0x01), now).pass);
        assert!(core.event(&moved(999.0, 250.0, (9, 0)), now).pass);
        let repeat = Input {
            repeat: true,
            ..pressed(KEY_DOWN, LETTER)
        };
        let kept = Answer::default();
        assert_eq!(core.event(&repeat, now), kept);
        assert_eq!(core.event(&pressed(KEY_UP, LETTER), now), kept);
        assert_eq!(core.event(&volume_up(false, false), now), kept);
        let last = Answer { wake: true, ..kept };
        assert_eq!(core.event(&shift(false), now), last);
        assert!(core.has_left(now) && !core.has_left(now));
        assert_eq!(core.tap(), Some(Tap::Moves));
        assert_eq!(said(&mut core), []);
        // Each is known by itself.
        let mut core = driving();
        let mute = |down| {
            let mut input = volume_up(down, false);
            input.media.as_mut().unwrap().what = 7;
            input
        };
        core.event(&volume_up(true, false), now);
        core.event(&mute(true), now);
        core.event(&pressed(LEFT_DOWN, 0), now);
        core.leave(now);
        assert_eq!(core.event(&volume_up(false, false), now), kept);
        assert_eq!(core.event(&pressed(LEFT_UP, 0), now), kept);
        assert!(!core.has_left(now), "mute is held");
        assert_eq!(core.event(&mute(false), now), last);
        // Somebody who never lets go.
        let mut core = driving();
        core.event(&pressed(KEY_DOWN, LETTER), now);
        core.leave(now);
        assert!(!core.has_left(now + Duration::from_millis(2999)));
        assert!(core.has_left(now + Duration::from_secs(3)));
    }

    #[test]
    fn a_daemon_that_hangs_does_not_keep_the_mouse() {
        let now = Instant::now();
        let mut core = driving();
        let motion = moved(500.0, 250.0, (1, 0));
        // Motion adds up in one entry, and its age counts from the beginning.
        for ms in [0, 700, 1400] {
            let answer = core.event(&motion, now + Duration::from_millis(ms));
            assert!(!answer.pass && answer.home.is_none());
        }
        let mut other = driving();
        for delta in [(3, -2), (1, 5)] {
            other.event(&moved(0.0, 0.0, delta), now);
        }
        assert_eq!(said(&mut other), [Captured::Motion { dx: 4.0, dy: 3.0 }]);
        let answer = core.event(&motion, now + Duration::from_millis(1501));
        assert!(answer.home.is_some() && answer.pass && answer.wake);
        assert!(!core.leave(now), "the mouse is back already");
        assert_eq!(
            said(&mut core),
            [Captured::Lost("Weave did not keep up".into())]
        );

        // Or it takes them, but too slowly.
        let mut core = driving();
        for _ in 0..QUEUE_MAX / 2 {
            for kind in [KEY_DOWN, KEY_UP] {
                assert!(core.event(&pressed(kind, LETTER), now).home.is_none());
            }
        }
        assert!(core.event(&motion, now).home.is_some());
        // One that takes everything is never too slow.
        let mut core = driving();
        for ms in 0..5000 {
            let answer = core.event(&motion, now + Duration::from_millis(ms));
            assert!(answer.wake && answer.home.is_none());
            assert_eq!(said(&mut core).len(), 1);
        }
    }

    #[test]
    fn the_mouse_comes_home_once_and_where_it_left() {
        let now = Instant::now();
        let later = |ms| now + Duration::from_millis(ms);
        for lost in [moved(1.0, 1.0, (1, 0)), pressed(0xFFFF_FFFE, 0)] {
            let mut core = core(&[Edge::Right], false);
            core.event(&moved(999.0, 125.0, (30, 0)), now);
            core.prepare();
            core.begin();
            assert_eq!(said(&mut core), [], "a push from before is over");
            core.event(&pressed(KEY_DOWN, LETTER), now);
            let answer = core.event(&lost, later(1600));
            assert_eq!(answer.home, Some((Edge::Right, 0.25)));
            assert_eq!(answer.home, Some(core.left()));
            assert!(answer.wake);
            let again = core.event(&lost, later(4000));
            assert!(again.pass && again.home.is_none());
            // It was pressed for the other computer.
            let release = pressed(KEY_UP, LETTER);
            assert!(!core.event(&release, later(4000)).pass);
        }
    }

    #[test]
    fn a_crossing_knows_nothing_of_the_one_before() {
        let now = Instant::now();
        let (down, up) = (pressed(KEY_DOWN, LETTER), pressed(KEY_UP, LETTER));
        let mut core = driving();
        core.event(&down, now);
        core.event(&up, now);
        assert!(core.leave(now) && core.has_left(now), "typed, not held");
        core.prepare();
        core.begin();
        core.event(&down, now);
        // It was let go when nobody looked.
        core.leave(now);
        assert!(core.has_left(now + RELEASE_WAIT));
        core.prepare();
        assert!(core.event(&down, now).pass);
        core.begin();
        assert!(core.event(&up, now).pass);
    }

    #[test]
    fn while_leaving_a_new_press_belongs_to_the_programs_here() {
        let now = Instant::now();
        let mut core = driving();
        // Nobody saw its release.
        core.event(&shift(true), now);
        core.leave(now);
        for is_down in [true, false] {
            assert!(core.event(&shift(is_down), now).pass, "{is_down}");
        }
    }

    #[test]
    fn what_waits_does_not_grow_and_is_gone_with_a_new_wish() {
        let now = Instant::now();
        let mut core = core(&[], true);
        for _ in 0..QUEUE_MAX {
            for kind in [KEY_DOWN, KEY_UP] {
                core.event(&pressed(kind, LETTER), now);
            }
        }
        assert_eq!(core.queue.len(), QUEUE_MAX);
        // Not controlled any more. At home a key would be taken for Scroll Lock.
        core.watch(&Watch::default());
        assert_eq!(said(&mut core), []);
    }

    #[test]
    fn a_tap_that_the_system_turns_off_ends_the_driving() {
        let now = Instant::now();
        for kind in [0xFFFF_FFFE, 0xFFFF_FFFF] {
            let off = pressed(kind, 0);
            let mut core = driving();
            assert!(core.event(&off, now).home.is_some());
            assert!(core.is_dead && matches!(said(&mut core)[..], [Captured::Lost(_)]));
            let mut core = self::core(&[Edge::Right], false);
            let answer = core.event(&off, now);
            assert!(core.is_dead && answer.wake && answer.home.is_none());
        }
    }

    #[test]
    fn while_driven_only_what_somebody_does_here_is_told() {
        let now = Instant::now();
        let mut core = core(&[], true);
        assert_eq!(core.tap(), Some(Tap::Look));
        let mut go = |input: Input| {
            assert!(core.event(&input, now).pass);
            said(&mut core)
        };
        let motion = Captured::Motion { dx: 2.0, dy: 0.0 };
        assert_eq!(go(moved(999.0, 0.0, (2, 0))), [motion]);
        assert_eq!(go(moved(999.0, 0.0, (0, 0))), []);
        assert_eq!(go(pressed(KEY_DOWN, LETTER)), [typed(30, true)]);
        assert_eq!(go(pressed(LEFT_DOWN, 0)).len(), 1);
        let scroll = Input {
            kind: SCROLL,
            smooth: true,
            scroll: (4.0, 0.0),
            ..Input::default()
        };
        assert_eq!(go(scroll).len(), 1);
        // The fingers left before the other computer came.
        let runs_out = Input {
            runs_out: true,
            ..scroll
        };
        assert_eq!(go(runs_out), []);
    }

    #[test]
    fn a_tap_is_there_only_as_long_as_it_is_needed() {
        assert_eq!(core(&[], false).tap(), None);
        let mut core = core(&[Edge::Left], false);
        assert_eq!(core.tap(), Some(Tap::Moves));
        assert_eq!(Tap::Moves.events(), 1 << 5, "at home no keys and no clicks");
        let look = Tap::Look.events();
        for kind in [
            LEFT_DOWN,
            OTHER_DOWN,
            KEY_DOWN,
            KEY_UP,
            FLAGS_CHANGED,
            SCROLL,
        ] {
            assert!(look & (1 << kind) != 0, "{kind}");
        }
        assert_eq!(Tap::Keep.events(), u64::MAX);
        core.prepare();
        assert_eq!(core.tap(), Some(Tap::Keep));
        core.give_up();
        assert_eq!(core.tap(), Some(Tap::Moves));
        core.prepare();
        core.begin();
        // Nothing is open while it drives, and yet the tap stays.
        core.event(&pressed(KEY_DOWN, LETTER), Instant::now());
        core.watch(&Watch::default());
        assert!(core.is_driving() && core.tap() == Some(Tap::Keep));
        assert_eq!(said(&mut core), [typed(30, true)], "nothing gets lost");
        core.event(&pressed(KEY_UP, LETTER), Instant::now());
        core.leave(Instant::now());
        assert!(core.has_left(Instant::now()));
        assert_eq!(core.tap(), None);
    }

    #[test]
    fn the_daemon_is_woken_only_for_something_new() {
        let now = Instant::now();
        let mut core = driving();
        let mut wakes = |input: Input| core.event(&input, now).wake;
        assert!(wakes(moved(0.0, 0.0, (1, 0))));
        // It joins what waits already.
        assert!(!wakes(moved(0.0, 0.0, (1, 0))));
        assert!(!wakes(pressed(FLAGS_CHANGED, 0x3F)), "nothing is told");
        assert!(wakes(shift(true)));
        assert!(wakes(volume_up(false, true)), "a release is never a repeat");
        core.leave(now);
        let answer = core.event(&moved(0.0, 0.0, (1, 0)), now);
        assert!(answer.pass && !answer.wake, "something is still held");
    }

    #[test]
    fn while_leaving_only_what_was_pressed_there_is_held_back() {
        let now = Instant::now();
        let mut core = driving();
        core.event(&shift(true), now);
        // Number 0, as the letter.
        core.event(&pressed(LEFT_DOWN, 0), now);
        core.leave(now);
        let repeat = Input {
            repeat: true,
            ..pressed(KEY_DOWN, LETTER)
        };
        let wheel = Input {
            scroll: (1.0, 0.0),
            ..pressed(SCROLL, 0)
        };
        let caps_lock = pressed(FLAGS_CHANGED, 0x39);
        let no_key = pressed(MEDIA, 0);
        let release = pressed(KEY_UP, LETTER);
        for input in [repeat, wheel, caps_lock, no_key, release] {
            assert!(core.event(&input, now).pass, "{input:?}");
        }
        assert_eq!(said(&mut core), []);
        assert!(!core.event(&shift(false), now).pass);
    }

    #[test]
    fn a_new_wish_does_not_hide_that_the_input_was_lost() {
        let now = Instant::now();
        let mut core = driving();
        core.event(&pressed(0xFFFF_FFFE, 0), now);
        core.watch(&Watch::default());
        assert!(matches!(said(&mut core)[..], [Captured::Lost(_)]));
    }

    #[test]
    fn what_only_looks_like_a_hand_is_told_while_driving_only() {
        let now = Instant::now();
        let runs_out = Input {
            scroll: (4.0, 0.0),
            smooth: true,
            runs_out: true,
            ..pressed(SCROLL, 0)
        };
        let caps_lock = pressed(FLAGS_CHANGED, 0x39);
        for (mut core, told) in [(driving(), 3), (core(&[], true), 0)] {
            core.event(&runs_out, now);
            core.event(&caps_lock, now);
            assert_eq!(said(&mut core).len(), told);
        }
    }

    #[test]
    fn only_motion_pushes_against_an_edge() {
        let now = Instant::now();
        let mut core = core(&[], false);
        core.watch(&Watch {
            drags: vec![Edge::Right],
            ..Watch::default()
        });
        for kind in [LEFT_DOWN, LEFT_UP] {
            let click = Input {
                kind,
                ..moved(999.0, 250.0, (30, 0))
            };
            let answer = core.event(&click, now);
            assert!(answer.pass && !answer.wake && said(&mut core).is_empty());
        }
    }

    #[test]
    fn while_driven_a_release_is_told_too() {
        let mut core = core(&[], true);
        core.event(&pressed(KEY_UP, LETTER), Instant::now());
        assert_eq!(said(&mut core), [typed(30, false)]);
    }
}
