// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: linux-helper/src/capture.c

//! Input capture on Wayland, with Lan Mouse's `input-capture`: the InputCapture portal (GNOME,
//! KDE, Hyprland) or layer-shell (sway and other wlroots). It takes the pointer as soon as that
//! touches an edge, so until a push has crossed, everything here must be ready to give it back.

use std::mem::ManuallyDrop;
use std::pin::Pin;
use std::time::{Duration, Instant};

use futures_core::Stream;
use input_capture::{
    CaptureCreationError, CaptureError, CaptureEvent, CaptureHandle, InputCapture, Position,
};
use input_event::{Event, KeyboardEvent, PointerEvent};
use log::{debug, info, warn};

use super::capture::{Captured, Watch};
use super::crossing::{Held, PUSH_GAP, outward};
use super::keys::repeats;
use super::lane::{EventKind, ScrollAxis};
use super::receiver::Edge;
use super::wayland_held::HeldAtHome;
use crate::features::Reason;

const TERMINATE_TRY: Duration = Duration::from_millis(100);
const TERMINATE_TRIES: u32 = 15;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Mode {
    /// The pointer is not ours.
    Free,
    /// It is at the edge, and is let go if nothing comes until then.
    Pushing(Edge, Instant),
    Driving,
    /// A button was let go while we had the input, and home still believes that it is held.
    Repairing(Repair),
}

/// How long one step of a [`Repair`] waits for what it needs. All of it comes in a few milliseconds.
const REPAIR_STEP: Duration = Duration::from_millis(100);
const TAKE_TRIES: u8 = 3;
/// The input counts as given back when the edge has not taken it again for this long. The library
/// does not say when the desktop has done it, and the hand may still push.
const QUIET: Duration = Duration::from_millis(30);

/// Home gets the release that it missed, or a window, a file or a selection hangs on the pointer
/// until the next click. GNOME takes a release only from a device that has pressed the button. So
/// it is pressed while we have the input, where only we see it, and let go when home has it again.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Repair {
    button: u16,
    step: RepairStep,
    until: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum RepairStep {
    /// The input was given back before we knew. It must come to us once more. So many tries are
    /// left: the desktop may still be giving it back, and then nothing touches the edge.
    TakeAgain(u8),
    Press,
    GiveBack,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Seen {
    /// The input is ours.
    Begin,
    Press(u16),
    /// `until` is over.
    Time,
}

#[derive(Debug, PartialEq)]
enum Todo {
    Nothing,
    TakeAgain,
    Press,
    GiveBack,
    LetGo,
    GiveUp,
}

impl Repair {
    fn new(button: u16, captured: bool, now: Instant) -> Self {
        let step = match captured {
            true => RepairStep::Press,
            false => RepairStep::TakeAgain(TAKE_TRIES - 1),
        };
        Self {
            button,
            step,
            until: now + REPAIR_STEP,
        }
    }

    fn on(&mut self, seen: Seen, now: Instant) -> Todo {
        match (self.step, seen) {
            (RepairStep::TakeAgain(_), Seen::Begin) => {
                *self = Self::new(self.button, true, now);
                Todo::Press
            }
            // The pointer is not at the edge any more.
            (RepairStep::TakeAgain(0), Seen::Time) => Todo::GiveUp,
            (RepairStep::TakeAgain(tries), Seen::Time) => {
                self.step = RepairStep::TakeAgain(tries - 1);
                self.until = now + REPAIR_STEP;
                Todo::TakeAgain
            }
            (RepairStep::Press, Seen::Press(button)) if button != self.button => Todo::Nothing,
            (RepairStep::Press, Seen::Press(_) | Seen::Time)
            | (RepairStep::GiveBack, Seen::Begin) => {
                self.step = RepairStep::GiveBack;
                self.until = now + QUIET;
                Todo::GiveBack
            }
            (RepairStep::GiveBack, Seen::Time) => Todo::LetGo,
            _ => Todo::Nothing,
        }
    }
}

pub struct WaylandCapture {
    /// Panics if it is dropped before `terminate` has finished: see [`Self::close`].
    inner: ManuallyDrop<InputCapture>,
    /// It has ended, and must not be polled again.
    ended: bool,
    handles: Vec<(CaptureHandle, Edge)>,
    /// `input-capture` panics on an ID that it has seen before.
    next_handle: CaptureHandle,
    watch: Watch,
    mode: Mode,
    held: Held,
    /// Only on GNOME. Without it a held button is not noticed, as the desktop does not tell.
    home: Option<HeldAtHome>,
    /// It was asked, and has not answered yet.
    asking: bool,
    /// The buttons that were pressed since the input is ours.
    pressed: Vec<u16>,
    /// The edge that took the input last.
    edge: Edge,
}

type Next = Option<Result<(CaptureHandle, CaptureEvent), CaptureError>>;

impl WaylandCapture {
    pub async fn open() -> Result<Self, Reason> {
        info!("kvm: on GNOME and KDE the desktop now asks whether it may capture the input");
        // It tries the portal, then layer-shell, but not if the user said no.
        let inner = InputCapture::new(None).await.map_err(|e| {
            // Its only other error is that the user said no.
            let why = match e {
                CaptureCreationError::NoAvailableBackend => "not_possible",
                _ => "portal_refused",
            };
            let text = if cfg!(feature = "kvm-portal") {
                e.to_string()
            } else {
                format!("this program was built without portal support; {e}")
            };
            Reason::new(why, text)
        })?;
        Ok(Self {
            inner: ManuallyDrop::new(inner),
            ended: false,
            handles: Vec::new(),
            next_handle: 1,
            watch: Watch::default(),
            mode: Mode::Free,
            held: Held::default(),
            home: HeldAtHome::open(),
            asking: false,
            pressed: Vec::new(),
            edge: Edge::Left,
        })
    }

    /// Every edge has one handle for as long as it may be needed: a new one means a new session
    /// of the portal, and another question to the user.
    pub async fn watch(&mut self, watch: &Watch) -> Result<(), String> {
        self.watch = watch.clone();
        let wanted = |edge: &Edge| watch.placed.contains(edge) || watch.back == Some(*edge);
        let gone: Vec<_> = self.handles.extract_if(.., |(_, e)| !wanted(e)).collect();
        for (handle, _) in gone {
            let destroyed = self.inner.destroy(handle).await;
            destroyed.map_err(|e| e.to_string())?;
        }
        for &edge in watch.placed.iter().chain(&watch.back) {
            if self.handles.iter().any(|(_, e)| *e == edge) {
                continue;
            }
            let handle = self.next_handle;
            self.next_handle += 1;
            self.handles.push((handle, edge));
            let position = match edge {
                Edge::Left => Position::Left,
                Edge::Right => Position::Right,
                Edge::Top => Position::Top,
                Edge::Bottom => Position::Bottom,
            };
            let created = self.inner.create(handle, position).await;
            created.map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Everything that comes from now on is for the other computer.
    pub fn start(&mut self) -> Result<(), String> {
        if !matches!(self.mode, Mode::Pushing(..)) {
            return Err("the pointer is not at the edge".to_owned());
        }
        if self.asking {
            return Err("the desktop has not said whether something is dragged".to_owned());
        }
        self.mode = Mode::Driving;
        Ok(())
    }

    /// Gives the pointer and the keyboard back; the pointer is just inside the edge then. During a
    /// repair that happens by itself, in its turn.
    pub async fn release(&mut self) {
        if !matches!(self.mode, Mode::Repairing(_)) {
            self.give_back().await;
        }
    }

    /// Nobody can repair it: this program may not inject input.
    pub async fn cannot_repair(&mut self) {
        self.mode = Mode::Free;
        self.give_back().await;
    }

    async fn give_back(&mut self) {
        if !matches!(self.mode, Mode::Repairing(_)) {
            self.mode = Mode::Free;
        }
        self.held = Held::default();
        self.inner.take_pressed_keys();
        if let Err(e) = self.inner.release().await {
            debug!("kvm: Wayland: {e}");
        }
    }

    async fn poll(&mut self) -> Next {
        let inner = &mut *self.inner;
        std::future::poll_fn(|cx| Pin::new(&mut *inner).poll_next(cx)).await
    }

    pub async fn next(&mut self) -> Captured {
        if self.ended {
            return std::future::pending().await;
        }
        loop {
            let until = match self.mode {
                Mode::Pushing(_, until) => Some(until),
                Mode::Repairing(repair) => Some(repair.until),
                _ => None,
            };
            let inner = &mut *self.inner;
            let event = tokio::select! {
                event = std::future::poll_fn(|cx| Pin::new(&mut *inner).poll_next(cx)) => event,
                held = answer(&mut self.home, self.asking) => {
                    self.asking = false;
                    let held = self.held_at_home(held);
                    match self.mode {
                        Mode::Pushing(edge, _) if held => return held_push(edge),
                        _ => continue,
                    }
                }
                () = super::service::wait_deadline(until) => {
                    match self.repair(Seen::Time).await {
                        Some(captured) => return captured,
                        None => self.release().await,
                    }
                    continue;
                }
            };
            let (handle, event) = match event {
                Some(Ok(event)) => event,
                Some(Err(e)) => {
                    self.ended = true;
                    return Captured::Closed(e.to_string().into());
                }
                None => {
                    self.ended = true;
                    return Captured::Closed("the desktop ended it".into());
                }
            };
            let edge = self.handles.iter().find(|(h, _)| *h == handle);
            let Some(&(_, edge)) = edge else { continue };
            // Nothing below waits: release() only tells the backend.
            let captured = match event {
                CaptureEvent::Begin => self.begin(edge).await,
                CaptureEvent::Input(event) => match (self.button(&event).await, self.mode) {
                    (Some(captured), _) => Some(captured),
                    (_, Mode::Free | Mode::Repairing(_)) => None,
                    (_, Mode::Pushing(edge, _)) => self.push(edge, event).await,
                    (_, Mode::Driving) => captured(event),
                },
            };
            if let Some(captured) = captured {
                return captured;
            }
        }
    }

    /// Whether home holds a button. If nobody can say it any more, it counts as held this time.
    fn held_at_home(&mut self, answer: Result<bool, String>) -> bool {
        answer.unwrap_or_else(|e| {
            debug!("kvm: XWayland: {e}");
            self.home = HeldAtHome::open();
            true
        })
    }

    /// Looks for a button that is let go here, but was pressed at home.
    async fn button(&mut self, event: &Event) -> Option<Captured> {
        let Event::Pointer(PointerEvent::Button { button, state, .. }) = event else {
            return None;
        };
        let button = u16::try_from(*button).ok()?;
        if *state != 0 {
            self.pressed.push(button);
            return self.repair(Seen::Press(button)).await;
        }
        let was_ours = self.pressed.contains(&button);
        self.pressed.retain(|b| *b != button);
        if was_ours || self.home.is_none() || matches!(self.mode, Mode::Repairing(_)) {
            return None;
        }
        let captured = self.mode != Mode::Free;
        self.mode = Mode::Repairing(Repair::new(button, captured, Instant::now()));
        Some(match captured {
            true => Captured::MissedRelease(button),
            false => Captured::TakeAgain(self.edge),
        })
    }

    /// The next step of a repair, if there is one.
    async fn repair(&mut self, seen: Seen) -> Option<Captured> {
        let Mode::Repairing(repair) = &mut self.mode else {
            return None;
        };
        let button = repair.button;
        match repair.on(seen, Instant::now()) {
            Todo::Nothing => {}
            Todo::TakeAgain => return Some(Captured::TakeAgain(self.edge)),
            Todo::Press => return Some(Captured::MissedRelease(button)),
            Todo::GiveBack => {
                self.pressed.clear();
                self.give_back().await;
            }
            Todo::LetGo => {
                self.mode = Mode::Free;
                return Some(Captured::GiveRelease(button));
            }
            Todo::GiveUp => {
                debug!("kvm: Wayland: the edge did not take the input again");
                self.mode = Mode::Free;
            }
        }
        None
    }

    async fn begin(&mut self, edge: Edge) -> Option<Captured> {
        self.edge = edge;
        self.pressed.clear();
        if matches!(self.mode, Mode::Repairing(_)) {
            return self.repair(Seen::Begin).await;
        }
        if self.mode == Mode::Driving {
            // It starts only once, so the desktop has taken the input in between.
            return Some(Captured::Lost("the desktop took the input".into()));
        }
        if !self.watch.driven && self.watch.open.contains(&edge) {
            self.mode = Mode::Pushing(edge, Instant::now() + PUSH_GAP);
            let asked = self.home.as_mut().map(HeldAtHome::ask);
            self.asking = matches!(asked, Some(Ok(None)));
            let answer = asked.and_then(Result::transpose);
            let held = answer.is_some_and(|answer| self.held_at_home(answer));
            return held.then(|| held_push(edge));
        }
        self.release().await;
        (self.watch.driven && self.watch.back == Some(edge)).then_some(Captured::AtBackEdge)
    }

    /// Input while the pointer is at the edge, but has not crossed.
    async fn push(&mut self, edge: Edge, event: Event) -> Option<Captured> {
        match event {
            Event::Pointer(PointerEvent::Motion { dx, dy, .. }) => {
                self.mode = Mode::Pushing(edge, Instant::now() + PUSH_GAP);
                return Some(Captured::Push {
                    edge,
                    outward: outward(edge, dx, dy),
                    position: None,
                    held: self.held,
                });
            }
            Event::Keyboard(KeyboardEvent::Modifiers { depressed, .. }) => {
                self.held = held_modifiers(depressed);
            }
            // The user types, clicks or scrolls: the pointer only rests at the edge.
            Event::Keyboard(KeyboardEvent::Key { key, state: 1, .. })
                if u16::try_from(key).is_ok_and(repeats) =>
            {
                self.release().await;
            }
            Event::Pointer(
                PointerEvent::Button { .. }
                | PointerEvent::Axis { .. }
                | PointerEvent::AxisDiscrete120 { .. },
            ) => self.release().await,
            _ => {}
        }
        None
    }

    pub async fn close(mut self) {
        self.mode = Mode::Free;
        self.give_back().await;
        for _ in 0..TERMINATE_TRIES {
            let ended = self.inner.terminate();
            if let Ok(result) = tokio::time::timeout(TERMINATE_TRY, ended).await {
                if let Err(e) = result {
                    debug!("kvm: Wayland: {e}");
                }
                drop(ManuallyDrop::into_inner(self.inner));
                return;
            }
            // It may be waiting for room for one more event.
            if !self.ended {
                let event = tokio::time::timeout(Duration::ZERO, self.poll()).await;
                self.ended = matches!(event, Ok(None | Some(Err(_))));
            }
        }
        // Dropping it now would panic, so it stays.
        warn!("kvm: the input capture did not end in time");
    }
}

/// Something is held at home: this push does not count, and those before it neither. The answer is
/// [`WaylandCapture::release`], as for each push that must not cross.
fn held_push(edge: Edge) -> Captured {
    Captured::Push {
        edge,
        outward: 0.0,
        position: None,
        held: Held {
            button: true,
            ..Held::default()
        },
    }
}

/// Pending while nothing was asked.
async fn answer(home: &mut Option<HeldAtHome>, asking: bool) -> Result<bool, String> {
    match home {
        Some(home) if asking => home.answer().await,
        _ => std::future::pending().await,
    }
}

/// The modifier bits of xkb's usual keymaps.
fn held_modifiers(bits: u32) -> Held {
    Held {
        shift: bits & 1 != 0,
        control: bits & 4 != 0,
        alt: bits & 8 != 0,
        super_key: bits & 64 != 0,
        ..Held::default()
    }
}

fn captured(event: Event) -> Option<Captured> {
    let kind = match event {
        Event::Pointer(PointerEvent::Motion { dx, dy, .. }) => {
            return Some(Captured::Motion { dx, dy });
        }
        Event::Pointer(PointerEvent::Button { button, state, .. }) => EventKind::Button {
            code: u16::try_from(button).ok()?,
            pressed: state != 0,
        },
        Event::Pointer(PointerEvent::Axis { axis, value, .. }) => EventKind::ScrollSmooth {
            axis: ScrollAxis::from_wire(axis)?,
            value,
        },
        Event::Pointer(PointerEvent::AxisDiscrete120 { axis, value }) => EventKind::Scroll {
            axis: ScrollAxis::from_wire(axis)?,
            v120: value,
        },
        Event::Keyboard(KeyboardEvent::Key { key, state, .. }) => EventKind::Key {
            code: u16::try_from(key).ok()?,
            pressed: state != 0,
        },
        Event::Keyboard(KeyboardEvent::Modifiers { .. }) => return None,
    };
    Some(Captured::Event(kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_press_of_a_repair_stays_ours_and_only_the_release_goes_home() {
        let now = Instant::now();
        let mut repair = Repair::new(0x110, true, now);
        assert_eq!(repair.on(Seen::Press(0x111), now), Todo::Nothing);
        assert_eq!(repair.on(Seen::Press(0x110), now), Todo::GiveBack);
        assert_eq!(repair.on(Seen::Time, now), Todo::LetGo);
    }

    #[test]
    fn an_edge_that_does_not_take_the_input_is_tried_three_times() {
        let mut now = Instant::now();
        let mut repair = Repair::new(0x110, false, now);
        for expected in [Todo::TakeAgain, Todo::TakeAgain, Todo::GiveUp] {
            now = repair.until;
            assert_eq!(repair.on(Seen::Time, now), expected);
        }
    }

    #[test]
    fn a_hand_that_pushes_on_delays_the_release_until_home_has_the_input() {
        let mut now = Instant::now();
        let mut repair = Repair::new(0x110, true, now);
        repair.on(Seen::Press(0x110), now);
        for _ in 0..5 {
            now += Duration::from_millis(8);
            assert_eq!(repair.on(Seen::Begin, now), Todo::GiveBack);
            assert_eq!(repair.until, now + QUIET);
        }
        assert_eq!(repair.on(Seen::Time, now + QUIET), Todo::LetGo);
    }

    #[test]
    fn nothing_is_pressed_unless_the_input_is_ours() {
        let now = Instant::now();
        let mut repair = Repair::new(0x110, false, now);
        assert_eq!(repair.on(Seen::Press(0x110), now), Todo::Nothing);
        assert_eq!(repair.on(Seen::Begin, now), Todo::Press);
        assert_eq!(repair.on(Seen::Press(0x110), now), Todo::GiveBack);
    }

    #[test]
    fn a_release_stays_a_release() {
        let key = |state| {
            Event::Keyboard(KeyboardEvent::Key {
                time: 0,
                key: 30,
                state,
            })
        };
        for (state, pressed) in [(1, true), (0, false)] {
            let kind = EventKind::Key { code: 30, pressed };
            assert_eq!(captured(key(state)), Some(Captured::Event(kind)));
        }
    }
}
