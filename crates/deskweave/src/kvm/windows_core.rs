// SPDX-License-Identifier: GPL-3.0-only

//! What input means on Windows while this computer controls another one, and at the edge before. `hold_core.rs`
//! decides who gets it. No call into Windows, so that it is tested on Linux, too. The thread that owns the hooks asks
//! it for each event.

use std::ops::{Deref, DerefMut, RangeInclusive};
use std::time::Instant;

use super::capture::Watch;
use super::crossing::Held;
use super::hold_core::{Answer, Did, Hold, Thing, Things};
use super::lane::{EventKind, ScrollAxis};
use super::receiver::{Edge, ScreenRect};
use super::windows_keys::{MARK, code_of};

/// `WM_...`: what a hook of the mouse reports.
pub const MOVED: u32 = 0x200;
const LEFT_DOWN: u32 = 0x201;
const LEFT_UP: u32 = 0x202;
const RIGHT_DOWN: u32 = 0x204;
const RIGHT_UP: u32 = 0x205;
const MIDDLE_DOWN: u32 = 0x207;
const MIDDLE_UP: u32 = 0x208;
const WHEEL: u32 = 0x20A;
const SIDE_DOWN: u32 = 0x20B;
const SIDE_UP: u32 = 0x20C;
const WHEEL_SIDEWAYS: u32 = 0x20E;

/// `LLKHF_...`: the flags of a key.
const EXTENDED: u32 = 0x01;
const UP: u32 = 0x80;
/// `VK_PACKET`: a program types a character. Its place is that character, and no key.
const CHARACTER: u32 = 0xE7;
const SLEEP: u32 = 0x5F;
/// What a Japanese keyboard types with: each is a key of its own for Windows.
const MODES: RangeInclusive<u32> = 0xF0..=0xF6;

/// Windows also reports keys that nobody touched. Their places have this bit, but not when it presses Shift again after
/// an arrow on the number pad. Microsoft does not describe it.
const MADE_UP: u32 = 0x200;
/// On layouts with AltGr, Windows adds a left Ctrl to it.
const ALT_GR_CTRL: u32 = MADE_UP | 0x1D;

const LEFT_CTRL: u16 = 29;
const RIGHT_CTRL: u16 = 97;
const HANGUL: u16 = 122;
const HANJA: u16 = 123;

/// `KBDLLHOOKSTRUCT`. Without `Debug`: a key must not get into the log by accident.
#[derive(Clone, Copy)]
pub struct Key {
    /// `VK_...`, for the layout here.
    pub number: u32,
    /// The scan code.
    pub place: u32,
    pub flags: u32,
}

/// `MSLLHOOKSTRUCT`.
#[derive(Clone, Copy, Default)]
pub struct Mouse {
    pub message: u32,
    /// `mouseData`: which side button, or how far the wheel was turned.
    pub data: u32,
    /// Where the pointer would be, minus where it is.
    pub step: (i64, i64),
    /// In milliseconds. It starts again at 0 after 49 days.
    pub time: u32,
}

#[derive(Clone, Copy)]
pub enum Input {
    Key(Key),
    Mouse(Mouse),
}

/// What the other computer gets.
type Told = [Option<EventKind>; 2];
const NOTHING: Told = [None, None];

#[derive(Default)]
pub struct Core {
    hold: Hold,
    /// Where the pointer may leave.
    open: Vec<Edge>,
    /// Keys that went down since the hooks are in. The hook does not say whether one is only repeated.
    down: Things,
    /// Keys that are held since before that, by their numbers. Windows has one number for two keys, such as an arrow and
    /// 4 on the number pad, and does not say which one it is. So a key with such a number counts as held until it is let go.
    from_home: Things,
    /// When the pointer crossed or came home, until the first step after that.
    crossed_at: Option<u32>,
    /// The pointer stands in the middle, also for a moment after driving has ended.
    is_away: bool,
}

/// The capture asks for both parts in one place.
impl Deref for Core {
    type Target = Hold;

    fn deref(&self) -> &Hold {
        &self.hold
    }
}

impl DerefMut for Core {
    fn deref_mut(&mut self) -> &mut Hold {
        &mut self.hold
    }
}

impl Core {
    pub fn watch(&mut self, watch: &Watch) {
        // Who is driven does not drive.
        self.open = match watch.driven {
            true => Vec::new(),
            false => watch.open.clone(),
        };
        self.touched.clear();
        if self.is_free() {
            self.queue.clear();
        }
    }

    /// Raw input at home: the mouse moved by `step`, and the pointer is at `at` now. Whether the daemon has to wake.
    pub fn at_home(
        &mut self,
        displays: &[ScreenRect],
        at: (i32, i32),
        step: (i64, i64),
        held: Held,
        now: Instant,
    ) -> bool {
        // Else the hook gets it.
        if !self.is_free() {
            return false;
        }
        let waiting = self.queue.len();
        let (at, step) = ((at.0.into(), at.1.into()), (step.0 as f64, step.1 as f64));
        self.hold
            .at_edges(&self.open, displays, at, step, held, now);
        self.queue.len() > waiting
    }

    /// Before the hooks can keep something. `held`: the numbers (`VK_...`) of what is down now.
    pub fn prepare(&mut self, held: impl IntoIterator<Item = u32>) {
        // For Windows, the mode of a Japanese keyboard counts as a key that is always held.
        let is_held = |number: &u32| !MODES.contains(number);
        self.from_home.clear();
        for number in held.into_iter().filter(is_held) {
            self.from_home.insert(number);
        }
        self.down.clear();
        self.hold.prepare();
    }

    /// The hooks are in, and the pointer is in the middle since `time`.
    pub fn begin(&mut self, time: u32) {
        self.crossed_at = Some(time);
        self.is_away = true;
        self.hold.begin();
    }

    /// The pointer is at home since `time`.
    pub fn came_home(&mut self, time: u32) {
        self.crossed_at = Some(time);
        self.is_away = false;
    }

    /// The pointer was put to another place at `time`, and is still away.
    pub fn moved(&mut self, time: u32) {
        self.crossed_at = Some(time);
    }

    /// What a hook reports. `extra`: its `dwExtraInfo`.
    pub fn event(&mut self, input: Input, extra: usize, now: Instant) -> Answer {
        if extra == MARK {
            // Our own, not of a hand.
            return Answer {
                pass: true,
                ..Answer::default()
            };
        }
        if self.is_driving() && matches!(input, Input::Mouse(_)) && is_finger(extra) {
            // It touches something here, and its place says nothing over there.
            return Answer::default();
        }
        if let Input::Mouse(mouse) = input
            && mouse.message == MOVED
            && !self.is_driving()
            && (self.is_away || self.is_old(mouse.time))
        {
            // It starts in the middle of the screen, and would bring the pointer back there.
            return Answer::default();
        }
        let (did, told) = match input {
            Input::Key(key) => self.key(key),
            Input::Mouse(mouse) => self.mouse(mouse),
        };
        let is_step = matches!(did, Did::Move(..));
        let mut answer = self.hold.event(did, told.into_iter().flatten(), now);
        // The same for the step that finds out that the daemon is silent: Windows would move the pointer after we did.
        answer.pass &= !(is_step && answer.home.is_some());
        answer
    }

    fn key(&mut self, key: Key) -> (Did, Told) {
        let pressed = key.flags & UP == 0;
        let (it, code) = read(key);
        let send = |pressed| code.map(|code| EventKind::Key { code, pressed });
        // A program that sends a key by its number only means the programs here, too.
        let is_typed = key.number == CHARACTER || key.place == 0 && code.is_none();
        if is_typed || is_power(key) {
            return (Did::OnlyHere, NOTHING);
        }
        if it == ALT_GR_CTRL {
            return self.alt_gr_ctrl(pressed, key.number);
        }
        if key.place & MADE_UP != 0 {
            // Shift, let go for a moment so that the number pad gives arrows. The other computer does that itself.
            return (Did::Other, NOTHING);
        }
        // With Shift, one of them is Caps Lock, and it may be let go without Shift.
        if is_stroke(key, code) && !self.down.contains(&it) {
            return match pressed {
                true => (Did::Other, [send(true), send(false)]),
                false if self.from_home.remove(&key.number) => (Did::Release(it), NOTHING),
                false => (Did::Other, NOTHING),
            };
        }
        if pressed {
            return self.press(it, key.number, send(true));
        }
        if !self.down.remove(&it) {
            self.from_home.remove(&key.number);
        }
        (Did::Release(it), [send(false), None])
    }

    fn press(&mut self, it: Thing, number: u32, told: Option<EventKind>) -> (Did, Told) {
        if self.from_home.contains(&number) || !self.down.insert(it) {
            return (Did::Repeat(it), NOTHING);
        }
        (Did::Press(it), [told, None])
    }

    /// The other computer makes its own, if its layout has AltGr.
    fn alt_gr_ctrl(&mut self, pressed: bool, number: u32) -> (Did, Told) {
        let it = ALT_GR_CTRL;
        if pressed {
            return self.press(it, number, None);
        }
        if self.down.remove(&it) || !self.from_home.remove(&number) {
            return (Did::Release(it), NOTHING);
        }
        // At the crossing it looked like a real Ctrl that is held. That is over, here and there.
        let release = EventKind::Key {
            code: LEFT_CTRL,
            pressed: false,
        };
        (Did::Release(it), [Some(release), None])
    }

    fn mouse(&mut self, mouse: Mouse) -> (Did, Told) {
        let button = |code: u16, pressed| {
            let told = [Some(EventKind::Button { code, pressed }), None];
            match pressed {
                true => (Did::Press(code.into()), told),
                false => (Did::Release(code.into()), told),
            }
        };
        let which = mouse.data >> 16;
        // Windows counts up and to the right.
        let turned = i32::from((which as u16).cast_signed());
        let scroll = |axis, v120| {
            let told = (v120 != 0).then_some(EventKind::Scroll { axis, v120 });
            (Did::Other, [told, None])
        };
        match mouse.message {
            MOVED if self.is_old(mouse.time) => (Did::Other, NOTHING),
            MOVED => (Did::Move(mouse.step.0, mouse.step.1), NOTHING),
            LEFT_DOWN => button(272, true),
            LEFT_UP => button(272, false),
            RIGHT_DOWN => button(273, true),
            RIGHT_UP => button(273, false),
            MIDDLE_DOWN => button(274, true),
            MIDDLE_UP => button(274, false),
            SIDE_DOWN | SIDE_UP if matches!(which, 1 | 2) => {
                button(274 + which as u16, mouse.message == SIDE_DOWN)
            }
            WHEEL => scroll(ScrollAxis::Vertical, -turned),
            WHEEL_SIDEWAYS => scroll(ScrollAxis::Horizontal, turned),
            _ => (Did::Other, NOTHING),
        }
    }

    /// A fast mouse has more steps waiting when the pointer crosses. They were meant for the place before.
    fn is_old(&mut self, time: u32) -> bool {
        let is_old = |at| time.wrapping_sub(at).cast_signed() <= 0;
        self.crossed_at = self.crossed_at.filter(|at| is_old(*at));
        self.crossed_at.is_some()
    }
}

/// Whether something came in at `input` that our hooks, which heard something last at `heard`, did not hear. Both are
/// milliseconds that begin again at 0 after 49 days. Windows may count an event a moment after its hook.
pub fn is_unheard(input: u32, heard: u32) -> bool {
    (100..1 << 31).contains(&input.wrapping_sub(heard))
}

/// Whether an event of the mouse comes from a finger or a pen on the screen:
/// [so Microsoft marks them](https://learn.microsoft.com/en-us/windows/win32/tablet/system-events-and-mouse-messages).
pub fn is_finger(extra: usize) -> bool {
    extra as u32 & 0xFFFF_FF00 == 0xFF51_5700
}

/// The key as a number of its own, and its evdev code. The code is the number, if there is one: a key may be let go
/// at another place than it was pressed at, such as Print Screen when Alt goes up in between.
fn read(key: Key) -> (Thing, Option<u16>) {
    if key.place == ALT_GR_CTRL {
        return (ALT_GR_CTRL, None);
    }
    // The highest bit of the byte says for some keys that they are let go. The flags say that, too.
    let place = (key.place & 0x7F) as u16 | if key.flags & EXTENDED == 0 { 0 } else { 0xE000 };
    let code = code_of(key.number, place);
    let unknown = 0x1_0000 | Thing::from(place);
    (code.map_or(unknown, Thing::from), code)
}

/// Off, sleep and awake: the computer with the keyboard is meant.
fn is_power(key: Key) -> bool {
    let is_there = key.flags & EXTENDED != 0 && matches!(key.place, 0x5E | 0x5F | 0x63);
    is_there || key.number == SLEEP
}

/// Keys of Japanese and Korean keyboards that switch how one types. Windows may never say that such a key was let go,
/// and then it would repeat on the other computer for ever. So each press is one stroke. Some keyboards only report that
/// the key is let go; Windows makes a press of that.
fn is_stroke(key: Key, code: Option<u16>) -> bool {
    match code {
        // Not Hangul in the place of right Alt, nor Hanja in that of right Ctrl: these keys are held like others.
        Some(HANGUL | HANJA) => key.flags & EXTENDED == 0,
        Some(RIGHT_CTRL) => false,
        // `VK_KANA` and `VK_KANJI`.
        _ => matches!(key.number, 0x15 | 0x19) || MODES.contains(&key.number),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::super::capture::Captured;
    use super::super::hold_core::{QUEUE_MAX, RELEASE_WAIT};
    use super::super::keys::{Hotkey, Keys};
    use super::*;

    /// Number and place of keys, as an English or German Windows reports them.
    const LETTER: (u32, u32) = (0x41, 0x1E);
    const CTRL: (u32, u32) = (0xA2, 0x1D);
    const MADE_UP_CTRL: (u32, u32) = (0xA2, 0x21D);
    const ALT_GR: (u32, u32) = (0xA5, 0x138);
    const HANGUL_KEY: (u32, u32) = (0x15, 0x72);
    const AT: u32 = 1000;

    /// 0x100 in the place stands for the flag.
    fn key((number, place): (u32, u32), pressed: bool) -> Input {
        Input::Key(Key {
            number,
            place: place & !0x100,
            flags: place >> 8 & EXTENDED | if pressed { 0 } else { UP },
        })
    }

    fn mouse(message: u32, data: i32) -> Input {
        Input::Mouse(Mouse {
            message,
            data: (data << 16).cast_unsigned(),
            step: (3, -2),
            time: AT + 1,
        })
    }

    fn step(time: u32) -> Input {
        Input::Mouse(Mouse {
            message: MOVED,
            step: (3, -2),
            time,
            ..Mouse::default()
        })
    }

    fn driving_with(held: &[(u32, u32)]) -> Core {
        let mut core = Core::default();
        core.prepare(held.iter().map(|(number, _)| *number));
        core.begin(AT);
        core
    }

    fn driving() -> Core {
        driving_with(&[])
    }

    /// Whether the programs here get it, and what goes to the other computer.
    fn does(core: &mut Core, input: Input) -> (bool, Vec<Captured>) {
        let answer = core.event(input, 0, Instant::now());
        assert!(answer.home.is_none());
        (answer.pass, std::iter::from_fn(|| core.pop()).collect())
    }

    fn typed(code: u16, pressed: bool) -> Captured {
        Captured::Event(EventKind::Key { code, pressed })
    }

    fn stroke(code: u16) -> Vec<Captured> {
        vec![typed(code, true), typed(code, false)]
    }

    #[test]
    fn input_that_came_after_the_last_event_was_not_heard() {
        for (input, heard, is) in [
            (1000, 1000, false),
            (1016, 1000, false),
            (1100, 1000, true),
            (90_000_000, 1000, true),
            (1000, 5000, false),
            // The clock begins again.
            (50, u32::MAX - 100, true),
            (50, u32::MAX - 10, false),
            (u32::MAX - 100, 50, false),
        ] {
            assert_eq!(is_unheard(input, heard), is, "{input} {heard}");
        }
    }

    /// It would throw the pointer to its own place, far over there.
    #[test]
    fn a_finger_on_the_screen_moves_and_clicks_nothing_there() {
        let mut core = driving();
        // The lowest byte is the number of the finger. Windows fills the upper half of the number as it likes.
        for extra in [0xFF51_5700_u64, 0xFF51_5781, 0xFFFF_FFFF_FF51_5702] {
            for input in [step(AT + 1), mouse(LEFT_DOWN, 0), mouse(LEFT_UP, 0)] {
                let answer = core.event(input, extra as usize, Instant::now());
                assert_eq!(answer, Answer::default());
                assert!(core.pop().is_none());
            }
        }
        for not_one in [0, 0xFF51_5600, 0x5157_0001] {
            assert!(!is_finger(not_one));
        }
        // At home it is as always.
        assert!(core.leave(Instant::now()));
        core.came_home(AT);
        assert!(
            core.event(mouse(LEFT_DOWN, 0), 0xFF51_5781, Instant::now())
                .pass
        );
    }

    /// Without this the step that was on its way would count from the wrong place.
    #[test]
    fn after_the_pointer_was_put_somewhere_else_old_steps_do_not_count() {
        let mut core = driving();
        core.moved(AT + 50);
        for (time, count) in [(AT + 50, 0), (AT + 51, 1)] {
            let (pass, told) = does(&mut core, step(time));
            assert_eq!((pass, told.len()), (false, count), "{time}");
        }
        assert!(core.is_driving());
    }

    #[test]
    fn keys_buttons_and_the_wheel_go_there_and_nothing_stays_here() {
        let mut core = driving();
        let click = |code, pressed| Captured::Event(EventKind::Button { code, pressed });
        let turn = |axis, v120| Captured::Event(EventKind::Scroll { axis, v120 });
        let (vertical, horizontal) = (ScrollAxis::Vertical, ScrollAxis::Horizontal);
        for (input, told) in [
            (key(LETTER, true), typed(30, true)),
            (key(LETTER, false), typed(30, false)),
            (key((0x25, 0x14B), true), typed(105, true)),
            (mouse(MOVED, 0), Captured::Motion { dx: 3.0, dy: -2.0 }),
            (mouse(LEFT_DOWN, 0), click(272, true)),
            (mouse(LEFT_UP, 0), click(272, false)),
            (mouse(RIGHT_DOWN, 0), click(273, true)),
            (mouse(RIGHT_UP, 0), click(273, false)),
            (mouse(MIDDLE_DOWN, 0), click(274, true)),
            (mouse(MIDDLE_UP, 0), click(274, false)),
            (mouse(SIDE_DOWN, 1), click(275, true)),
            (mouse(SIDE_UP, 1), click(275, false)),
            (mouse(SIDE_DOWN, 2), click(276, true)),
            (mouse(SIDE_UP, 2), click(276, false)),
            // Towards the user is down. Less than a notch counts, too.
            (mouse(WHEEL, -120), turn(vertical, 120)),
            (mouse(WHEEL, 30), turn(vertical, -30)),
            (mouse(WHEEL_SIDEWAYS, 120), turn(horizontal, 120)),
        ] {
            assert_eq!(does(&mut core, input), (false, vec![told]));
        }
        // A key that nobody knows, another button, another message.
        for input in [
            key((0xFF, 0x7F), true),
            mouse(SIDE_DOWN, 3),
            mouse(0x2FF, 0),
        ] {
            assert_eq!(does(&mut core, input), (false, vec![]));
        }
    }

    #[test]
    fn a_letter_held_at_home_is_not_typed_there_and_comes_up_at_home() {
        let mut core = driving_with(&[LETTER]);
        for _ in 0..3 {
            assert_eq!(does(&mut core, key(LETTER, true)), (false, vec![]));
        }
        assert!(does(&mut core, key(LETTER, false)).0);
        // From then on it is a key like others.
        assert_eq!(
            does(&mut core, key(LETTER, true)),
            (false, vec![typed(30, true)])
        );
        assert!(!does(&mut core, key(LETTER, false)).0);
        // Also if it was pressed when the hooks were in and the pointer was not gone yet.
        let mut core = Core::default();
        core.prepare([]);
        assert_eq!(does(&mut core, key(LETTER, true)), (true, vec![]));
        core.begin(AT);
        assert_eq!(does(&mut core, key(LETTER, true)), (false, vec![]));
        assert!(does(&mut core, key(LETTER, false)).0);
    }

    #[test]
    fn a_key_held_after_coming_home_types_nothing_at_home() {
        let mut core = driving();
        let button = mouse(LEFT_UP, 0);
        does(&mut core, mouse(LEFT_DOWN, 0));
        assert_eq!(does(&mut core, key(LETTER, true)).1, [typed(30, true)]);
        assert_eq!(does(&mut core, key(LETTER, true)), (false, vec![]));
        assert!(core.leave(Instant::now()));
        for _ in 0..3 {
            assert_eq!(does(&mut core, key(LETTER, true)), (false, vec![]));
        }
        // Another key and the mouse work at once.
        core.came_home(AT);
        assert!(does(&mut core, key(CTRL, true)).0 && does(&mut core, step(AT + 1)).0);
        assert!(!does(&mut core, key(LETTER, false)).0 && !does(&mut core, button).0);
        assert!(core.has_left(Instant::now()));
        assert!(does(&mut core, key(LETTER, true)).0);
    }

    #[test]
    fn a_silent_daemon_gives_everything_back() {
        let now = Instant::now();
        let mut core = driving();
        core.event(key(LETTER, true), 0, now);
        let later = now + Duration::from_millis(1501);
        let answer = core.event(step(AT + 1), 0, later);
        assert!(!answer.pass && answer.wake && answer.home == Some(core.left()));
        // It was pressed for the other computer.
        assert!(!core.event(key(LETTER, false), 0, later).pass);
        assert!(core.has_left(later));
        // Or it is too slow. And nobody waits for ever for a release.
        let mut core = driving();
        let mut home = None;
        for _ in 0..=QUEUE_MAX / 2 {
            home = home.or(core.event(key(LETTER, true), 0, now).home);
            home = home.or(core.event(key(LETTER, false), 0, now).home);
        }
        assert!(home.is_some());
        let mut core = driving();
        does(&mut core, key(LETTER, true));
        core.leave(now);
        assert_eq!(core.leaves_at(), Some(now + RELEASE_WAIT));
        assert!(!core.has_left(now) && core.has_left(now + RELEASE_WAIT));
    }

    #[test]
    fn our_own_input_is_not_a_hand() {
        let now = Instant::now();
        let mut core = driving_with(&[LETTER]);
        for input in [
            key(LETTER, false),
            key(CTRL, true),
            step(AT + 1),
            mouse(LEFT_DOWN, 0),
        ] {
            assert!(core.event(input, MARK, now).pass);
        }
        assert!(core.pop().is_none());
        // It has changed nothing: the letter from home is held, and the Ctrl is not.
        assert_eq!(does(&mut core, key(LETTER, true)), (false, vec![]));
        assert_eq!(does(&mut core, key(CTRL, true)).1, [typed(29, true)]);
    }

    /// What the daemon makes of the keys: what it sends, and the hot key.
    fn sends(core: &mut Core, keys: &mut Keys, input: Input) -> (Vec<(u16, bool)>, Option<Hotkey>) {
        let (mut sent, mut hotkey) = (Vec::new(), None);
        for told in does(core, input).1 {
            let Captured::Event(EventKind::Key { code, pressed }) = told else {
                panic!("{told:?}")
            };
            let (send, found) = keys.key(code, pressed, Instant::now());
            sent.extend(send);
            hotkey = hotkey.or(found);
        }
        (sent, hotkey)
    }

    #[test]
    fn the_ctrl_of_alt_gr_does_not_go_there_and_hangs_nowhere() {
        let (mut core, mut keys) = (driving(), Keys::new(Held::default()));
        // AltGr and a letter, all pressed and let go there. Windows repeats both, as long as they are held.
        for (it, pressed, sent) in [
            (MADE_UP_CTRL, true, vec![]),
            (ALT_GR, true, vec![]),
            (MADE_UP_CTRL, true, vec![]),
            (ALT_GR, true, vec![]),
            (LETTER, true, vec![(100, true), (30, true)]),
            (LETTER, false, vec![(30, false)]),
            (MADE_UP_CTRL, false, vec![]),
            (ALT_GR, false, vec![(100, false)]),
        ] {
            assert_eq!(sends(&mut core, &mut keys, key(it, pressed)), (sent, None));
        }
        // The second time, too, home hears nothing of it.
        for (it, pressed) in [
            (MADE_UP_CTRL, true),
            (ALT_GR, true),
            (MADE_UP_CTRL, false),
            (ALT_GR, false),
        ] {
            assert!(!does(&mut core, key(it, pressed)).0);
        }
        assert!(core.leave(Instant::now()) && core.has_left(Instant::now()));

        // The pointer comes home while AltGr is held.
        let mut core = driving();
        does(&mut core, key(MADE_UP_CTRL, true));
        does(&mut core, key(ALT_GR, true));
        core.leave(Instant::now());
        assert!(!does(&mut core, key(MADE_UP_CTRL, false)).0);
        assert!(!does(&mut core, key(ALT_GR, false)).0);
        assert!(core.has_left(Instant::now()));

        // Pressed when the hooks were in and the pointer was not gone yet.
        let mut core = Core::default();
        core.prepare([]);
        for it in [MADE_UP_CTRL, ALT_GR] {
            assert!(does(&mut core, key(it, true)).0);
        }
        core.begin(AT);
        for it in [MADE_UP_CTRL, ALT_GR] {
            assert_eq!(does(&mut core, key(it, true)), (false, vec![]));
        }
        for it in [MADE_UP_CTRL, ALT_GR] {
            assert!(does(&mut core, key(it, false)).0);
        }

        // A real Ctrl with it stays pressed there.
        let mut core = driving();
        for it in [CTRL, MADE_UP_CTRL, ALT_GR] {
            does(&mut core, key(it, true));
        }
        assert_eq!(does(&mut core, key(MADE_UP_CTRL, false)), (false, vec![]));
        assert_eq!(
            does(&mut core, key(CTRL, false)),
            (false, vec![typed(29, false)])
        );
    }

    #[test]
    fn alt_gr_held_while_crossing_is_let_go_at_home() {
        // Windows shows it as a Ctrl and an Alt that are held.
        let mut core = driving_with(&[CTRL, ALT_GR]);
        let held = Held {
            control: true,
            alt: true,
            ..Held::default()
        };
        let mut keys = Keys::new(held);
        for it in [MADE_UP_CTRL, ALT_GR] {
            assert_eq!(does(&mut core, key(it, true)), (false, vec![]));
        }
        for it in [MADE_UP_CTRL, ALT_GR] {
            let answer = core.event(key(it, false), 0, Instant::now());
            assert!(answer.pass, "home saw the press");
        }
        for told in std::iter::from_fn(|| core.pop()) {
            let Captured::Event(EventKind::Key { code, pressed }) = told else {
                panic!("{told:?}")
            };
            keys.key(code, pressed, Instant::now());
        }
        // Nothing counts as held any more, and a real Ctrl is a new one.
        let lock = sends(&mut core, &mut keys, key((0x91, 0x46), true));
        assert_eq!(lock.1, Some(Hotkey::Lock));
        assert_eq!(
            does(&mut core, key(CTRL, true)),
            (false, vec![typed(29, true)])
        );
        assert_eq!(
            does(&mut core, key(CTRL, false)),
            (false, vec![typed(29, false)])
        );
    }

    #[test]
    fn a_letter_with_alt_gr_that_was_held_while_crossing_has_it_there_too() {
        let mut core = driving_with(&[CTRL, ALT_GR]);
        let mut keys = Keys::new(Held {
            control: true,
            alt: true,
            right_alt: true,
            ..Held::default()
        });
        // Windows repeats it as long as it is held.
        for it in [MADE_UP_CTRL, ALT_GR] {
            assert_eq!(sends(&mut core, &mut keys, key(it, true)), (vec![], None));
        }
        let there = sends(&mut core, &mut keys, key(LETTER, true));
        let with_alt_gr = vec![(100, true), (30, true), (100, false)];
        assert_eq!(there, (with_alt_gr, None));
        sends(&mut core, &mut keys, key(LETTER, false));
        let mut sent = Vec::new();
        for it in [MADE_UP_CTRL, ALT_GR] {
            assert!(core.event(key(it, false), 0, Instant::now()).pass);
        }
        for told in std::iter::from_fn(|| core.pop()) {
            let Captured::Event(EventKind::Key { code, pressed }) = told else {
                panic!("{told:?}")
            };
            sent.extend(keys.key(code, pressed, Instant::now()).0);
        }
        assert!(sent.iter().all(|(_, pressed)| !pressed), "{sent:?}");
    }

    /// Else a character of AltGr would be lost.
    #[test]
    fn no_hot_key_is_ctrl_and_alt_and_a_key() {
        for with_shift in [false, true] {
            for code in 1..=255 {
                let mut keys = Keys::new(Held {
                    control: true,
                    alt: true,
                    shift: with_shift,
                    ..Held::default()
                });
                let found = keys.key(code, true, Instant::now()).1;
                assert_eq!(found, None, "{code}");
            }
        }
    }

    #[test]
    fn keys_from_japan_and_korea_are_strokes() {
        // Hangul and Hanja, with the places that programs send and that Windows reports. For a keyboard that only says
        // that the key is let go, Windows says each time that it is pressed.
        let mut core = driving();
        for (it, code) in [
            (HANGUL_KEY, 122),
            ((0x15, 0xF2), 122),
            ((0x19, 0x71), 123),
            ((0x19, 0xF1), 123),
            // Hankaku/Zenkaku with Alt.
            ((0x19, 0x29), 41),
        ] {
            for _ in 0..3 {
                assert_eq!(does(&mut core, key(it, true)), (false, stroke(code)));
            }
            assert_eq!(does(&mut core, key(it, false)), (false, vec![]));
        }
        assert!(core.leave(Instant::now()) && core.has_left(Instant::now()));
        let mut core = driving();
        // Hankaku/Zenkaku: each press ends one mode and begins the other, and nothing is said when it is let go.
        for (ends, begins) in [(0xF4, 0xF3), (0xF3, 0xF4), (0xF4, 0xF3)] {
            assert_eq!(does(&mut core, key((ends, 0x29), false)), (false, vec![]));
            assert_eq!(
                does(&mut core, key((begins, 0x29), true)),
                (false, stroke(41))
            );
        }
        // Katakana/Hiragana, and Caps Lock on a Japanese layout.
        assert_eq!(does(&mut core, key((0xF2, 0x70), true)).1, stroke(93));
        assert_eq!(does(&mut core, key((0xF0, 0x3A), true)).1, stroke(58));
        // The first one with Alt.
        for (ends, begins) in [(0xF5, 0xF6), (0xF6, 0xF5), (0xF5, 0xF6)] {
            assert_eq!(does(&mut core, key((ends, 0x70), false)).1, []);
            assert_eq!(does(&mut core, key((begins, 0x70), true)).1, stroke(93));
        }
        // With Shift that one is Caps Lock, and it may be let go as the other.
        assert_eq!(
            does(&mut core, key((0x14, 0x3A), true)).1,
            [typed(58, true)]
        );
        assert_eq!(
            does(&mut core, key((0xF0, 0x3A), false)),
            (false, vec![typed(58, false)])
        );
        // These are held like others, also Hangul and Hanja in the places of right Alt and right Ctrl.
        for (it, code) in [
            ((0x1C, 0x79), 92),
            ((0xDC, 0x7D), 124),
            ((0x15, 0x138), 122),
            ((0x19, 0x11D), 97),
        ] {
            assert_eq!(does(&mut core, key(it, true)).1, [typed(code, true)]);
            assert_eq!(does(&mut core, key(it, true)).1, []);
            assert_eq!(
                does(&mut core, key(it, false)),
                (false, vec![typed(code, false)])
            );
        }
        // Pressed at home, let go there, also if Windows has repeated it in between.
        for repeats in [0, 2] {
            let mut core = driving_with(&[HANGUL_KEY]);
            for _ in 0..repeats {
                does(&mut core, key(HANGUL_KEY, true));
            }
            assert!(does(&mut core, key(HANGUL_KEY, false)).0);
        }
    }

    /// The next press would end the mode at home, too.
    #[test]
    fn the_mode_of_a_japanese_keyboard_is_no_held_key() {
        for mode in [0xF0, 0xF6] {
            let mut core = driving_with(&[(mode, 0x70)]);
            assert_eq!(does(&mut core, key((mode, 0x70), false)), (false, vec![]));
        }
    }

    /// Windows says that key 0x25 is held, and not which of the two.
    #[test]
    fn an_arrow_from_home_is_not_typed_there_and_comes_up_at_home() {
        for held in [(0x25, 0x14B), (0x25, 0x4B)] {
            let mut core = driving_with(&[held]);
            assert_eq!(does(&mut core, key(held, true)), (false, vec![]));
            assert!(does(&mut core, key(held, false)).0);
            assert_eq!(does(&mut core, key(held, true)).1.len(), 1);
        }
        // Shift changes the number of 4 on the number pad. That is no release of the arrow.
        let mut core = driving_with(&[(0x25, 0x14B)]);
        assert_eq!(
            does(&mut core, key((0x64, 0x4B), true)).1,
            [typed(75, true)]
        );
        assert_eq!(
            does(&mut core, key((0x25, 0x4B), false)),
            (false, vec![typed(75, false)])
        );
        assert_eq!(does(&mut core, key((0x25, 0x14B), true)), (false, vec![]));
        assert!(does(&mut core, key((0x25, 0x14B), false)).0);
    }

    #[test]
    fn the_second_crossing_knows_nothing_of_the_first() {
        let mut core = driving_with(&[CTRL]);
        does(&mut core, key(LETTER, true));
        let now = Instant::now();
        assert!(core.leave(now) && core.has_left(now + RELEASE_WAIT));
        core.prepare([]);
        core.begin(AT);
        for (it, code) in [(LETTER, 30), (CTRL, 29)] {
            let press = does(&mut core, key(it, true));
            assert_eq!(press, (false, vec![typed(code, true)]));
        }
    }

    #[test]
    fn hangul_in_the_place_of_right_alt_goes_there_at_once() {
        let (mut core, mut keys) = (driving(), Keys::new(Held::default()));
        for _ in 0..3 {
            for pressed in [true, false] {
                let sent = sends(&mut core, &mut keys, key((0x15, 0x138), pressed));
                assert_eq!(sent, (vec![(122, pressed)], None));
            }
        }
        // The emergency keys are still there, with left Alt.
        for it in [CTRL, (0xA4, 0x38), (0x5B, 0x15B)] {
            sends(&mut core, &mut keys, key(it, true));
        }
        let escape = sends(&mut core, &mut keys, key((0x1B, 0x01), true));
        assert_eq!(escape, (vec![], Some(Hotkey::Emergency)));
    }

    #[test]
    fn right_alt_twice_comes_home_on_all_other_layouts() {
        // On a layout with AltGr, Windows adds its Ctrl each time.
        for with_ctrl in [false, true] {
            let (mut core, mut keys) = (driving(), Keys::new(Held::default()));
            let mut tap = || {
                let mut last = None;
                for pressed in [true, false] {
                    if with_ctrl {
                        let ctrl = sends(&mut core, &mut keys, key(MADE_UP_CTRL, pressed));
                        assert_eq!(ctrl, (vec![], None));
                    }
                    let (sent, hotkey) = sends(&mut core, &mut keys, key(ALT_GR, pressed));
                    assert_eq!(sent, []);
                    last = hotkey;
                }
                last
            };
            assert_eq!((tap(), tap()), (None, Some(Hotkey::Home)));
        }
    }

    #[test]
    fn steps_from_before_the_crossing_stay_here() {
        let motion = [Captured::Motion { dx: 3.0, dy: -2.0 }];
        // The second time the clock starts again at 0 in between.
        for crossed in [AT, u32::MAX - 5] {
            let mut core = Core::default();
            core.prepare([]);
            core.begin(crossed);
            let at = |ms: i32| crossed.wrapping_add_signed(ms);
            for ms in [-500, -1, 0] {
                assert_eq!(does(&mut core, step(at(ms))), (false, vec![]), "{ms}");
            }
            // A letter that was typed at the same time does go there.
            assert_eq!(does(&mut core, key(LETTER, true)).1, [typed(30, true)]);
            for ms in [10, 11] {
                assert_eq!(does(&mut core, step(at(ms))), (false, motion.to_vec()));
            }
        }
    }

    /// With Num Lock, Shift and 4 on the number pad are an arrow. Windows lets go of Shift for it and presses it again.
    #[test]
    fn shift_for_an_arrow_on_the_number_pad_stays_as_it_is() {
        let (four, four_up) = (typed(75, true), typed(75, false));
        for (shift, let_go, code) in [
            ((0xA0, 0x2A), (0xA0, 0x22A), 42),
            ((0xA1, 0x136), (0xA1, 0x336), 54),
        ] {
            let arrow = [
                (key(let_go, false), vec![]),
                (key((0x25, 0x4B), true), vec![four.clone()]),
                (key((0x25, 0x4B), false), vec![four_up.clone()]),
                (key(shift, true), vec![]),
            ];
            // Pressed there: it stays pressed there.
            let mut core = driving();
            assert_eq!(does(&mut core, key(shift, true)).1, [typed(code, true)]);
            for (input, told) in arrow.clone() {
                assert_eq!(does(&mut core, input), (false, told));
            }
            let up = does(&mut core, key(shift, false));
            assert_eq!(up, (false, vec![typed(code, false)]));

            // Held since home: home hears of nothing but the end.
            let mut core = driving_with(&[shift]);
            for (input, told) in arrow.clone() {
                assert_eq!(does(&mut core, input), (false, told));
            }
            assert!(does(&mut core, key(shift, false)).0);

            // Pressed there, and the pointer is home again: Shift must not go down here.
            let mut core = driving();
            does(&mut core, key(shift, true));
            core.leave(Instant::now());
            let passes = arrow.map(|(input, _)| does(&mut core, input).0);
            assert_eq!(passes, [true, true, true, false]);
            assert!(!does(&mut core, key(shift, false)).0);
        }
    }

    #[test]
    fn a_step_that_was_on_its_way_does_not_take_the_pointer_from_home() {
        let mut core = driving();
        does(&mut core, step(AT + 1));
        does(&mut core, key(LETTER, true));
        core.leave(Instant::now());
        // Windows moves the pointer only after the answer, and it may be at home by then.
        assert_eq!(does(&mut core, step(AT + 49)), (false, vec![]));
        core.came_home(AT + 50);
        assert_eq!(does(&mut core, step(AT + 50)), (false, vec![]));
        for input in [mouse(WHEEL, 120), step(AT + 66), step(AT + 66)] {
            assert_eq!(does(&mut core, input), (true, vec![]));
        }
    }

    #[test]
    fn what_only_this_computer_can_do_stays_here() {
        let mut core = driving();
        // Sleep, off, awake, a character that a program types (its place would be the letter A), and a letter that it
        // sends without a place.
        for it in [
            (0x5F, 0),
            (0xFF, 0x15F),
            (0xFF, 0x15E),
            (0xFF, 0x163),
            (CHARACTER, 0x1E),
            (LETTER.0, 0),
        ] {
            for pressed in [true, false] {
                assert_eq!(does(&mut core, key(it, pressed)), (true, vec![]));
            }
        }
        // A key of its own without a place, louder, does go there.
        assert_eq!(does(&mut core, key((0xAF, 0), true)).1, [typed(115, true)]);
        // Alt was let go first, so Print Screen comes up at another place.
        assert_eq!(
            does(&mut core, key((0x2C, 0x54), true)).1,
            [typed(99, true)]
        );
        assert_eq!(
            does(&mut core, key((0x2C, 0x137), false)),
            (false, vec![typed(99, false)])
        );
    }

    #[test]
    fn at_home_only_a_push_at_an_open_edge_is_told() {
        let screens = [ScreenRect {
            x: 0,
            y: 0,
            width: 1000,
            height: 501,
        }];
        let now = Instant::now();
        let mut watch = Watch {
            open: vec![Edge::Right],
            ..Watch::default()
        };
        let mut core = Core::default();
        core.watch(&watch);
        let held = Held {
            shift: true,
            ..Held::default()
        };
        let go = |core: &mut Core, at, step| {
            let wakes = core.at_home(&screens, at, step, held, now);
            let told: Vec<_> = std::iter::from_fn(|| core.pop()).collect();
            assert_eq!(wakes, !told.is_empty());
            told
        };
        let push = |outward, position| Captured::Push {
            edge: Edge::Right,
            outward,
            position,
            corner: false,
            held,
        };
        assert_eq!(go(&mut core, (500, 250), (9, 0)), []);
        assert_eq!(go(&mut core, (0, 250), (-9, 0)), [], "it leads nowhere");
        assert_eq!(go(&mut core, (999, 250), (30, 1)), [push(30.0, Some(0.5))]);
        assert_eq!(core.left(), (Edge::Right, 0.5));
        // Only the first step away says that the push is over.
        assert_eq!(go(&mut core, (990, 250), (-9, 0)), [push(-9.0, None)]);
        assert_eq!(go(&mut core, (980, 250), (-9, 0)), []);
        // Up and down.
        watch.open.push(Edge::Bottom);
        core.watch(&watch);
        let down = |outward, position| Captured::Push {
            edge: Edge::Bottom,
            outward,
            position,
            corner: false,
            held,
        };
        assert_eq!(go(&mut core, (0, 500), (1, 20)), [down(20.0, Some(0.0))]);
        assert_eq!(go(&mut core, (0, 490), (1, -9)), [down(-9.0, None)]);
        // In the corner both count, and each push ends by itself.
        let corner = go(&mut core, (999, 500), (30, 20));
        assert_eq!(corner, [push(30.0, Some(1.0)), down(20.0, Some(1.0))]);
        let up = go(&mut core, (999, 250), (0, -9));
        assert_eq!(up, [push(0.0, Some(0.5)), down(-9.0, None)]);
        assert_eq!(go(&mut core, (990, 250), (-9, 0)), [push(-9.0, None)]);
        // Other edges, and what was before counts no more.
        assert!(core.at_home(&screens, (999, 250), (30, 0), held, now));
        core.watch(&watch);
        assert!(core.pop().is_none());
        assert_eq!(go(&mut core, (990, 250), (-9, 0)), []);
        // While driving, and until everything is let go, the hook gets the steps.
        core.prepare([]);
        core.begin(AT);
        assert_eq!(go(&mut core, (999, 250), (30, 1)), []);
        core.leave(now);
        assert!(core.has_left(now));
        watch.driven = true;
        core.watch(&watch);
        assert_eq!(go(&mut core, (999, 250), (30, 1)), []);
    }

    #[cfg(windows)]
    #[test]
    fn the_numbers_are_those_of_windows() {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse as keys;
        use windows_sys::Win32::UI::WindowsAndMessaging as w;
        for (ours, theirs) in [
            (MOVED, w::WM_MOUSEMOVE),
            (LEFT_DOWN, w::WM_LBUTTONDOWN),
            (LEFT_UP, w::WM_LBUTTONUP),
            (RIGHT_DOWN, w::WM_RBUTTONDOWN),
            (RIGHT_UP, w::WM_RBUTTONUP),
            (MIDDLE_DOWN, w::WM_MBUTTONDOWN),
            (MIDDLE_UP, w::WM_MBUTTONUP),
            (WHEEL, w::WM_MOUSEWHEEL),
            (SIDE_DOWN, w::WM_XBUTTONDOWN),
            (SIDE_UP, w::WM_XBUTTONUP),
            (WHEEL_SIDEWAYS, w::WM_MOUSEHWHEEL),
            (EXTENDED, w::LLKHF_EXTENDED),
            (UP, w::LLKHF_UP),
            (CHARACTER, keys::VK_PACKET.into()),
            (SLEEP, keys::VK_SLEEP.into()),
        ] {
            assert_eq!(ours, theirs);
        }
    }
}
