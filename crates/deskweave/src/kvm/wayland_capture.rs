// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: linux-helper/src/capture.c

//! Input capture on Wayland: with `edge_portal.rs` on GNOME and KDE, with `edge_strips.rs` on sway and others with a layer shell,
//! and else with Lan Mouse's `input-capture` (KDE 5.27). The pointer is taken as soon as it touches an edge, so until a push has
//! crossed, everything here must be ready to give it back.

use std::mem::ManuallyDrop;
use std::pin::Pin;
#[cfg(feature = "drag")]
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use futures_core::Stream;
use input_capture::{CaptureError, CaptureEvent, CaptureHandle, InputCapture, Position};
use input_event::{Event, KeyboardEvent, PointerEvent};
use log::{debug, info, warn};
#[cfg(feature = "drag")]
use tokio::sync::{mpsc, oneshot};

use super::capture::{Captured, Watch};
#[cfg(feature = "drag")]
use super::carry::{Files, Taking};
use super::crossing::{Held, PUSH_GAP, outward};
#[cfg(feature = "kvm-portal")]
use super::edge_portal::Portal;
use super::edge_strips::Strips;
#[cfg(feature = "drag")]
use super::keys::KEY_ESC;
use super::keys::repeats;
use super::lane::{EventKind, ScrollAxis};
use super::receiver::{Edge, InjectOp};
use super::wayland_held::{Entered, Home, LIMIT, held_at_home};
#[cfg(feature = "drag")]
use super::wayland_held::{READ_WAIT, dragged_list};
#[cfg(feature = "drag")]
use super::x_drag::{self, End, Ending, Seen as DragSeen, Todo as DragTodo};
use crate::features::Reason;

const LEFT_BUTTON: u16 = 0x110;

/// The desktop does not say whose motion took the input. So long after the last thing that we injected
/// it is taken for that, and later for a hand. On GNOME ours came back within 1 ms, and within 44 ms on a
/// computer with far too much to do.
const OURS: Duration = Duration::from_millis(250);
/// While the other computer never stops, only a look says whether there is a hand, too: what comes from there waits, so what still moves
/// after [`OURS`] is a hand. A look ends when nothing moves for this long, which is soon if there is none.
const LOOK: Duration = Duration::from_millis(40);
/// Or this long after [`OURS`].
const LOOK_END: Duration = Duration::from_millis(400);
/// From the begin of a look to the next one. The other pointer stands still for a moment in each.
const LOOK_AGAIN: Duration = Duration::from_millis(300);

/// At a push the edge holds the input from one motion to the next, and nothing longer: what the hand does then is for home.
/// Twice the time since the motion before is enough for a sender with gaps, which are 8 ms for a slow mouse.
const HOLD_LEAST: Duration = Duration::from_millis(10);
const HOLD_MOST: Duration = Duration::from_millis(60);
/// A button that is pressed during the push is let go here, too: home would get only half a click. But not for ever, if nobody says so.
const HOLD_PRESSED: Duration = Duration::from_secs(3);

/// How long the edge holds after a motion, or a touch, that came so long after the one before. The first touch does not hold at all: a
/// finger that clicks moves the mouse by a pixel, too.
fn hold(gap: Option<Duration>) -> Duration {
    match gap {
        Some(gap) if gap <= HOLD_MOST => (gap * 2).clamp(HOLD_LEAST, HOLD_MOST),
        _ => Duration::ZERO,
    }
}

const TERMINATE_TRY: Duration = Duration::from_millis(100);
const TERMINATE_TRIES: u32 = 15;

/// Whether the strip can tell something here. If the pointer never gets in, for a reason that we do
/// not know, every push would count as held, and nothing would cross any more.
#[derive(Debug, Default)]
struct Trust {
    /// The pointer got in once.
    proven: bool,
    /// So many strips in a row it did not get into.
    missed: u8,
    /// The last of them, while one and the same push goes on.
    counted: Option<Instant>,
    /// The count began again before the pointer ever got in.
    forgiven: bool,
}

/// Once the strip has worked, a push that goes on counts as one more miss after this time.
const STEADY: Duration = Duration::from_secs(5);

impl Trust {
    /// A window can be dragged to the edge and back a few times in a row, so once it has worked it
    /// gets more tries.
    fn is_good(&self) -> bool {
        self.missed < if self.proven { 10 } else { 3 }
    }

    fn entered(&mut self) {
        (self.proven, self.missed) = (true, 0);
    }

    fn missed(&mut self, now: Instant) {
        if !self.proven || self.counted.is_none_or(|at| now >= at + STEADY) {
            (self.counted, self.missed) = (Some(now), self.missed + 1);
        }
    }

    /// A button was held, as the strip said. That may also be by chance, so where the pointer never
    /// got in, it counts only once.
    fn was_right(&mut self) {
        if self.proven || !self.forgiven {
            (self.missed, self.forgiven) = (0, true);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Mode {
    /// The pointer is not ours.
    Free,
    /// It is at the edge, and is let go if nothing comes until then.
    Pushing(Edge, Instant),
    /// The same, but a button was pressed there: nothing crosses, and until then at the latest it is let go.
    Pressed(Instant),
    /// It is at the edge, while the other computer moves it. Until then something must move, and from the second one on it is a hand.
    Looking(Instant, Instant),
    Driving,
    /// A button was let go while we had the input, and home still believes that it is held.
    Repairing(Repair),
}

/// After XWayland did not answer in time, it is not asked again for this long, and the pointer
/// crosses as if nothing was held. What is held then is noticed when it is let go.
const ASK_PAUSE: Duration = Duration::from_secs(5);

type Answer = Pin<Box<dyn Future<Output = Result<Home, String>>>>;
type Ask = fn(Option<Edge>) -> Answer;

/// The strip stays for this long, and once it is proven, for this long after the last push. Until
/// then further pushes are answered at once, and it tells when the button is let go.
const STRIP: Duration = Duration::from_secs(1);
/// The pointer got into the strip late, so nothing is held, and the next push is not asked. On a
/// slow screen it would get in late again.
const FREE: Duration = Duration::from_millis(300);

/// How a [`Repair`] gets the input once more: the pointer is moved outward by so many pixels, and so
/// many milliseconds later once more. It is 1 pixel inside. The first moves come too early if the
/// desktop is still giving the input back, and the later ones have to catch up with a hand that
/// moves away.
const TAKES: [(f64, u64); 6] = [
    (4.0, 10),
    (4.0, 10),
    (8.0, 15),
    (16.0, 20),
    (32.0, 40),
    (64.0, 100),
];
/// How long it waits for its own press. If that came later, when the input is given back already,
/// a program at home would see a click, so a desktop that stands still for a moment gets the time.
const OWN_PRESS: Duration = Duration::from_secs(1);
/// The input counts as given back when the edge has not taken it again for this long: the hand may still push.
const QUIET: Duration = Duration::from_millis(30);
/// And if the hand never stops pushing, the button is let go after this.
const GIVE_BACK: Duration = Duration::from_secs(1);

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
    /// The input was given back before we knew. It must come to us once more. So many of [`TAKES`]
    /// are done.
    TakeAgain(usize),
    Press,
    /// Until then at the latest.
    GiveBack(Instant),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Seen {
    /// The input is ours.
    Begin,
    Press(u16),
    /// Home has the input again.
    Home,
    /// `until` is over.
    Time,
}

#[derive(Debug, PartialEq)]
enum Todo {
    Nothing,
    /// By so many pixels.
    TakeAgain(f64),
    Press,
    GiveBack,
    LetGo,
    GiveUp,
}

impl Repair {
    fn new(button: u16, captured: bool, now: Instant) -> Self {
        let (step, wait) = match captured {
            true => (RepairStep::Press, OWN_PRESS),
            false => (RepairStep::TakeAgain(1), Duration::from_millis(TAKES[0].1)),
        };
        Self {
            button,
            step,
            until: now + wait,
        }
    }

    fn on(&mut self, seen: Seen, now: Instant) -> Todo {
        match (self.step, seen) {
            (RepairStep::TakeAgain(_), Seen::Begin) => {
                *self = Self::new(self.button, true, now);
                Todo::Press
            }
            (RepairStep::TakeAgain(done), Seen::Time) => {
                let Some((px, wait)) = TAKES.get(done) else {
                    return Todo::GiveUp; // The pointer is not at the edge any more.
                };
                self.step = RepairStep::TakeAgain(done + 1);
                self.until = now + Duration::from_millis(*wait);
                Todo::TakeAgain(*px)
            }
            (RepairStep::Press, Seen::Press(button)) if button != self.button => Todo::Nothing,
            (RepairStep::Press, Seen::Press(_) | Seen::Time) => {
                self.step = RepairStep::GiveBack(now + GIVE_BACK);
                self.until = now + QUIET;
                Todo::GiveBack
            }
            (RepairStep::GiveBack(end), Seen::Begin) => {
                self.until = (now + QUIET).min(end);
                Todo::GiveBack
            }
            (RepairStep::GiveBack(end), Seen::Home) => {
                self.until = (now + QUIET).min(end);
                Todo::Nothing
            }
            (RepairStep::GiveBack(_), Seen::Time) => Todo::LetGo,
            _ => Todo::Nothing,
        }
    }
}

/// What the desktop does with the input.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Told {
    /// It is ours: the pointer touched this edge.
    Begin(Edge),
    Input(Event),
    /// The desktop took it back.
    Lost,
    /// Home has it again, after we gave it back. The library does not say this.
    Home,
    /// See [`Captured::Anew`].
    Anew,
    /// See [`Captured::Ended`]. Only our own portal says it.
    #[cfg(feature = "kvm-portal")]
    Ended,
}

enum Inner {
    #[cfg(feature = "kvm-portal")]
    Portal(Box<Portal>),
    Strips(Box<Strips>),
    Library(Box<Library>),
}

struct Library {
    /// Panics if it is dropped before `terminate` has finished: see [`Self::close`].
    inner: ManuallyDrop<InputCapture>,
    handles: Vec<(CaptureHandle, Edge)>,
    /// `input-capture` panics on an ID that it has seen before.
    next_handle: CaptureHandle,
}

pub struct WaylandCapture {
    inner: Inner,
    /// It has ended, and must not be polled again.
    ended: bool,
    watch: Watch,
    mode: Mode,
    held: Held,
    /// Asks whether home holds a button. Only on GNOME: elsewhere the pointer crosses with it.
    ask: Option<Ask>,
    /// A button that was pressed at home and let go over there is let go at home, too.
    repairs: bool,
    /// Asked for this push, and not answered yet.
    asking: Option<Answer>,
    /// The pointer did not get into the one at this edge. It goes at this time.
    strip: Option<(Edge, Entered, Instant)>,
    trust: Trust,
    /// Nothing is held, so until then nothing is asked.
    free_until: Option<Instant>,
    /// Not asked before this.
    ask_from: Option<Instant>,
    /// The buttons that were pressed since the input is ours.
    pressed: Vec<u16>,
    /// The last touch of an edge, or motion against it.
    moved: Option<Instant>,
    /// The buttons that home still holds, too, while another one is repaired.
    missed: Vec<u16>,
    /// The edge that took the input last.
    edge: Edge,
    /// When something of the computer that drives this one was injected last.
    injected: Option<Instant>,
    /// Before this there is no other look.
    look_from: Option<Instant>,
    /// Where it came in last, and when.
    came_in: Option<(Instant, Edge, f64)>,
    drag: Drag,
    #[cfg(all(feature = "kvm-portal", feature = "notifications"))]
    say_stuck: fn(),
}

/// `held.button` is set while files are dragged at the edge that may cross.
#[cfg(feature = "drag")]
struct Drag {
    /// Whether this desktop gives the pointer back where we want.
    is_possible: bool,
    ends: (mpsc::UnboundedSender<End>, mpsc::UnboundedReceiver<End>),
    /// Set when the push that asked last ends, in whatever way: its answer is for no other drag.
    asked: Option<Arc<AtomicBool>>,
    ending: Option<(Ending, oneshot::Sender<Result<(), Reason>>)>,
}

#[cfg(not(feature = "drag"))]
type Drag = ();

/// `None`: the time of the present step is over.
#[cfg(feature = "drag")]
async fn drag_event(drag: &mut Drag) -> Option<End> {
    let until = drag.ending.as_ref().map(|(ending, _)| ending.until);
    tokio::select! {
        end = drag.ends.1.recv() => end,
        () = super::service::wait_deadline(until) => None,
    }
}

#[cfg(not(feature = "drag"))]
async fn drag_event(_: &mut Drag) -> std::convert::Infallible {
    std::future::pending().await
}

type Next = Option<Result<(CaptureHandle, CaptureEvent), CaptureError>>;

/// Just inside the edge, so that the next touch counts.
const INSIDE: f64 = 1.0;

fn edges(watch: &Watch) -> Vec<Edge> {
    let back = watch.back.filter(|back| !watch.placed.contains(back));
    watch.placed.iter().copied().chain(back).collect()
}

/// By `XDG_CURRENT_DESKTOP`, for example "ubuntu:GNOME".
fn is_on(desktop: &str, wanted: &str) -> bool {
    desktop.split(':').any(|name| name == wanted)
}

/// See [`WaylandCapture::ask`].
#[cfg_attr(not(feature = "kvm-portal"), allow(dead_code))]
fn asks_home(desktop: &str) -> Option<Ask> {
    let ask: Ask = |edge| Box::pin(held_at_home(None, edge, LIMIT));
    is_on(desktop, "GNOME").then_some(ask)
}

impl WaylandCapture {
    pub async fn open() -> Result<Self, Reason> {
        info!("kvm: on GNOME and KDE the desktop may ask now whether it may capture the input");
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        #[cfg(feature = "kvm-portal")]
        if (is_on(&desktop, "GNOME") || is_on(&desktop, "KDE"))
            && let Ok(bus) = crate::dbus::bus_path()
            && let token = super::remote_desktop::Token::of_capture()?
            && let Some(portal) = Portal::open(&bus, &token, !is_on(&desktop, "GNOME")).await?
        {
            return Ok(Self::on(&desktop, Inner::Portal(Box::new(portal))));
        }
        if !is_on(&desktop, "GNOME") && !is_on(&desktop, "KDE") {
            let strips = Strips::open().await;
            if let Some(strips) = strips.map_err(|e| Reason::new("not_possible", e))? {
                return Ok(Self::on(&desktop, Inner::Strips(Box::new(strips))));
            }
        }
        // Layer-shell, which asks nobody.
        let inner = InputCapture::new(None).await.map_err(|e| {
            let text = if cfg!(feature = "kvm-portal") {
                e.to_string()
            } else {
                format!("this program was built without portal support; {e}")
            };
            Reason::new("not_possible", text)
        })?;
        let inner = Inner::Library(Box::new(Library::new(inner)));
        Ok(Self::on(&desktop, inner))
    }

    fn on(desktop: &str, inner: Inner) -> Self {
        let ask = match inner {
            Inner::Strips(_) | Inner::Library(_) => None,
            #[cfg(feature = "kvm-portal")]
            Inner::Portal(_) => asks_home(desktop),
        };
        let mut capture = Self::with(inner, ask);
        // Nothing there says that a button is held, so the pointer crosses with it.
        capture.repairs |= is_on(desktop, "KDE");
        capture
    }

    fn with(inner: Inner, ask: Option<Ask>) -> Self {
        Self {
            #[cfg(feature = "drag")]
            drag: Drag {
                is_possible: ask.is_some(),
                ends: mpsc::unbounded_channel(),
                asked: None,
                ending: None,
            },
            #[cfg(not(feature = "drag"))]
            drag: (),
            inner,
            ended: false,
            watch: Watch::default(),
            mode: Mode::Free,
            held: Held::default(),
            repairs: ask.is_some(),
            ask,
            asking: None,
            strip: None,
            trust: Trust::default(),
            free_until: None,
            ask_from: None,
            pressed: Vec::new(),
            moved: None,
            missed: Vec::new(),
            edge: Edge::Left,
            injected: None,
            look_from: None,
            came_in: None,
            #[cfg(all(feature = "kvm-portal", feature = "notifications"))]
            say_stuck: || drop(tokio::task::spawn_local(crate::notify::linux::say_stuck())),
        }
    }

    pub fn has_portal(&self) -> bool {
        !matches!(self.inner, Inner::Strips(_))
    }

    pub async fn watch(&mut self, watch: &Watch) -> Result<(), String> {
        self.watch = watch.clone();
        let edges = edges(watch);
        match &mut self.inner {
            #[cfg(feature = "kvm-portal")]
            Inner::Portal(portal) => {
                portal.watch(edges);
                Ok(())
            }
            Inner::Strips(strips) => {
                strips.watch(edges, watch.needs_key);
                Ok(())
            }
            Inner::Library(library) => library.watch(&edges).await,
        }
    }

    /// Everything that comes from now on is for the other computer.
    pub fn start(&mut self) -> Result<(), String> {
        if !matches!(self.mode, Mode::Pushing(..)) {
            return Err("the pointer is not at the edge".to_owned());
        }
        if self.asking.is_some() {
            return Err("the desktop has not said whether something is dragged".to_owned());
        }
        if let Inner::Strips(strips) = &mut self.inner
            && !strips.cross()
        {
            return Err("the pointer has left the edge".to_owned());
        }
        self.mode = Mode::Driving;
        if self.held.button {
            // Home knows nothing of this button any more, so its release is for the files.
            self.pressed.push(LEFT_BUTTON);
        }
        Ok(())
    }

    /// Gives the pointer and the keyboard back; the pointer is just inside the edge then. During a
    /// repair that happens by itself, in its turn.
    pub async fn release(&mut self) {
        if !matches!(self.mode, Mode::Repairing(_)) {
            self.give_back().await;
        }
    }

    /// The other computer comes in here just now.
    pub fn comes_in(&mut self, edge: Edge, position: f64) {
        self.came_in = Some((Instant::now(), edge, position));
    }

    /// Ends driving, with the pointer at `position` of the edge if the desktop does that.
    pub async fn stop(&mut self, position: f64) {
        match &mut self.inner {
            #[cfg(feature = "kvm-portal")]
            Inner::Portal(portal) => portal.come_home_at(self.edge, position),
            Inner::Strips(_) | Inner::Library(_) => _ = position,
        }
        self.release().await;
    }

    /// Where along the edge the pointer is. The library does not say it.
    fn place(&self) -> Option<f64> {
        match &self.inner {
            #[cfg(feature = "kvm-portal")]
            Inner::Portal(portal) => portal.place(),
            Inner::Strips(strips) => strips.place(),
            Inner::Library(_) => None,
        }
    }

    #[cfg(feature = "kvm-portal")]
    pub fn stays(&self) -> bool {
        matches!(&self.inner, Inner::Portal(portal) if portal.stays())
    }

    /// The pointer goes over again after the unlock. The way back of who controls this computer stays open.
    fn is_locked(&self) -> bool {
        match &self.inner {
            #[cfg(feature = "kvm-portal")]
            Inner::Portal(portal) => portal.is_locked(),
            Inner::Strips(_) => false,
            Inner::Library(_) => false,
        }
    }

    pub fn is_away(&self) -> bool {
        match &self.inner {
            #[cfg(feature = "kvm-portal")]
            Inner::Portal(portal) => portal.is_away(),
            Inner::Strips(strips) => strips.is_away() || matches!(self.mode, Mode::Looking(..)),
            Inner::Library(_) => matches!(self.mode, Mode::Looking(..)),
        }
    }

    /// The computer that drives this one is about to send something, so a push here ends. With our own code it waits until home
    /// has the input. With the library its first motion or key can get lost, and a key can hang.
    pub async fn injected(&mut self) {
        if matches!(self.mode, Mode::Looking(..)) {
            return; // It waits.
        }
        self.injected = Some(Instant::now());
        if matches!(self.mode, Mode::Pushing(..) | Mode::Pressed(_)) {
            self.release().await;
        }
    }

    /// Nobody can repair it: this program may not inject input.
    pub async fn cannot_repair(&mut self) {
        self.mode = Mode::Free;
        self.missed.clear();
        self.give_back().await;
    }

    async fn give_back(&mut self) {
        self.give_back_at(INSIDE).await;
    }

    async fn give_back_at(
        &mut self,
        #[cfg_attr(not(feature = "kvm-portal"), expect(unused_variables))] inside: f64,
    ) {
        if !matches!(self.mode, Mode::Repairing(_)) {
            self.mode = Mode::Free;
        }
        self.asking = None;
        self.held = Held::default();
        self.push_ends();
        match &mut self.inner {
            #[cfg(feature = "kvm-portal")]
            Inner::Portal(portal) => portal.release(inside),
            Inner::Strips(strips) => strips.release(),
            Inner::Library(library) => library.release().await,
        }
    }

    fn push_ends(&mut self) {
        #[cfg(feature = "drag")]
        if let Some(is_over) = self.drag.asked.take() {
            is_over.store(true, Ordering::Relaxed);
        }
    }

    /// Whether a button came to us that home still holds.
    #[cfg(feature = "drag")]
    pub fn is_let_go(&self) -> bool {
        matches!(self.mode, Mode::Repairing(_))
    }

    /// Ends a drag here, if its files may go to `device`.
    #[cfg(feature = "drag")]
    pub fn take(
        &mut self,
        files: Result<Files, Reason>,
        device: String,
        is_over: Arc<AtomicBool>,
    ) -> Taking {
        let list = dragged_list(None, READ_WAIT);
        let home = held_at_home(None, None, LIMIT);
        self.take_from(list, home, files, device, is_over)
    }

    #[cfg(feature = "drag")]
    fn take_from(
        &mut self,
        list: impl Future<Output = Result<Vec<u8>, String>> + 'static,
        home: impl Future<Output = Result<Home, String>> + 'static,
        files: Result<Files, Reason>,
        device: String,
        is_over: Arc<AtomicBool>,
    ) -> Taking {
        self.push_ends();
        self.drag.asked = Some(Arc::clone(&is_over));
        Box::pin(x_drag::take(
            list,
            home,
            self.drag.ends.0.clone(),
            files,
            device,
            is_over,
        ))
    }

    #[cfg(feature = "drag")]
    fn takes_files(&self) -> bool {
        self.drag.is_possible && self.watch.drags.contains(&self.edge)
    }

    #[cfg(not(feature = "drag"))]
    async fn on_drag_event(&mut self, event: std::convert::Infallible) {
        match event {}
    }

    #[cfg(feature = "drag")]
    async fn on_drag_event(&mut self, end: Option<End>) {
        let Some((is_over, done)) = end else {
            self.drag(DragSeen::Time).await;
            return;
        };
        let goes_on = self.held.button && !is_over.load(Ordering::Relaxed);
        let (Mode::Pushing(edge, _), true) = (self.mode, goes_on) else {
            let _ = done.send(Err("the push has ended".into()));
            return;
        };
        // With Alt it would not end the drag, but open the switcher of windows.
        let held = self.held;
        if held.shift || held.control || held.alt || held.super_key {
            let reason = Reason::new("drag_keys", "with a key held, no file crosses");
            let _ = done.send(Err(reason));
            return;
        }
        // From here on `done` says how it ends.
        self.drag.asked = None;
        self.drag.ending = Some((Ending::new(edge, Instant::now()), done));
        self.give_back_at(x_drag::INSIDE).await;
    }

    /// The next step of the end of a drag, if there is one.
    #[cfg(feature = "drag")]
    async fn drag(&mut self, seen: DragSeen) -> Option<Captured> {
        let (ending, _) = self.drag.ending.as_mut()?;
        let result = match (ending.on(seen, Instant::now()), self.ask) {
            (DragTodo::Wait, _) => return None,
            (DragTodo::Back, _) => return Some(Captured::TakeAgain(self.edge, x_drag::BACK)),
            (DragTodo::Escape, Some(ask)) => {
                self.asking = Some(ask(None));
                return Some(Captured::Escape);
            }
            (DragTodo::Ask, Some(ask)) => {
                let is_first = matches!(seen, DragSeen::Edge(_));
                self.asking = Some(Box::pin(async move {
                    if !is_first {
                        tokio::time::sleep(x_drag::PAUSE).await;
                    }
                    ask(None).await
                }));
                return None;
            }
            (DragTodo::Cross, _) => Ok(()),
            (DragTodo::GiveUp(reason), _) => Err(reason),
            (_, None) => Err("nobody to ask".into()),
        };
        if result.is_err() {
            self.release().await;
        }
        if let Some((_, done)) = self.drag.ending.take() {
            let _ = done.send(result);
        }
        None
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one loop that waits for everything at once"
    )]
    pub async fn next(&mut self) -> Captured {
        if self.ended {
            return std::future::pending().await;
        }
        loop {
            let until = match self.mode {
                // Without the answer nobody knows what a push may do.
                Mode::Pushing(_, until) if self.asking.is_some() => {
                    Some(until.max(Instant::now() + LIMIT))
                }
                Mode::Pushing(_, until) | Mode::Pressed(until) => Some(until),
                Mode::Looking(until, hand) => Some(until.min(hand + LOOK_END)),
                Mode::Repairing(repair) => Some(repair.until),
                _ => None,
            };
            let told = async {
                match &mut self.inner {
                    #[cfg(feature = "kvm-portal")]
                    Inner::Portal(portal) => portal.next().await,
                    Inner::Strips(strips) => strips.next().await,
                    Inner::Library(library) => library.next().await,
                }
            };
            let told = tokio::select! {
                told = told => told,
                held = answer(&mut self.asking) => {
                    self.asking = None;
                    #[cfg(feature = "drag")]
                    if self.drag.ending.is_some() {
                        let nothing = matches!(held, Ok(Home::Free));
                        match self.drag(DragSeen::Nothing(nothing)).await {
                            Some(captured) => return captured,
                            None => continue,
                        }
                    }
                    let held = match held {
                        Ok(Home::Free) => false,
                        Ok(Home::Entered) => {
                            self.trust.entered();
                            false
                        }
                        #[cfg(feature = "drag")]
                        Ok(Home::Files) if self.takes_files() => {
                            self.held.button = true;
                            if let Mode::Pushing(edge, _) = self.mode {
                                self.mode = Mode::Pushing(edge, Instant::now() + PUSH_GAP);
                            }
                            false
                        }
                        Ok(Home::Held | Home::Files | Home::List(_)) => true,
                        Ok(Home::NotEntered(entered)) => {
                            let now = Instant::now();
                            self.trust.missed(now);
                            if self.trust.is_good() {
                                self.strip = Some((self.edge, entered, now + STRIP));
                            } else {
                                info!("kvm: this desktop does not say whether a window is held");
                            }
                            true
                        }
                        Err(e) => {
                            debug!("kvm: XWayland: {e}");
                            self.ask_from = Some(Instant::now() + ASK_PAUSE);
                            true
                        }
                    };
                    match self.mode {
                        Mode::Pushing(edge, _) if held => return held_push(edge),
                        _ => continue,
                    }
                }
                entered = strip(&mut self.strip) => {
                    self.strip = None;
                    if entered {
                        self.trust.entered();
                        self.free_until = Some(Instant::now() + FREE);
                    }
                    continue;
                }
                event = drag_event(&mut self.drag) => {
                    self.on_drag_event(event).await;
                    continue;
                }
                () = super::service::wait_deadline(until) => {
                    if matches!(self.mode, Mode::Looking(..)) {
                        self.release().await;
                        return Captured::Home; // What waits may go on.
                    }
                    match self.repair(Seen::Time).await {
                        Some(captured) => return captured,
                        None => self.release().await,
                    }
                    continue;
                }
            };
            // Nothing below waits: release() only tells the backend.
            let captured = match told {
                Err(e) => {
                    (self.ended, self.strip) = (true, None);
                    #[cfg(all(feature = "kvm-portal", feature = "notifications"))]
                    if e == super::edge_portal::STUCK {
                        // The window cannot be reached now.
                        (self.say_stuck)();
                    }
                    return Captured::Closed(e.into());
                }
                Ok(Told::Anew) => Some(Captured::Anew),
                #[cfg(feature = "kvm-portal")]
                Ok(Told::Ended) => Some(Captured::Ended),
                #[cfg(feature = "drag")]
                Ok(Told::Home) if self.drag.ending.is_some() => self.drag(DragSeen::Home).await,
                Ok(Told::Lost) if self.mode == Mode::Driving => {
                    let is_refused = matches!(&self.inner, Inner::Strips(s) if s.is_refused());
                    Some(Captured::Lost(match is_refused {
                        true => Reason::new("no_keyboard", "another program has the keyboard"),
                        false => "the desktop took the input back".into(),
                    }))
                }
                Ok(Told::Lost) => {
                    self.release().await;
                    Some(Captured::Home)
                }
                Ok(Told::Home) => self.repair(Seen::Home).await.or(Some(Captured::Home)),
                Ok(Told::Begin(edge)) => self.begin(edge).await,
                // Soon after something was injected it can be from there, also when the other computer has just
                // left with a key held. Later it is a hand, which gets the input back with its first key.
                Ok(Told::Input(Event::Keyboard(KeyboardEvent::Key { key, state, .. })))
                    if self.mode != Mode::Driving && self.is_ours() && self.is_away() =>
                {
                    let pressed = state != 0;
                    let code = u16::try_from(key).ok();
                    code.map(|code| Captured::Swallowed(InjectOp::Key { code, pressed }))
                }
                Ok(Told::Input(event)) => match (self.button(&event).await, self.mode) {
                    (Some(captured), _) => Some(captured),
                    (_, Mode::Free | Mode::Repairing(_)) => None,
                    (_, Mode::Pushing(edge, _)) => self.push(edge, event).await,
                    (_, Mode::Pressed(_)) => {
                        if self.pressed.is_empty() {
                            self.release().await;
                        }
                        None
                    }
                    (_, Mode::Looking(_, hand)) => self.look(hand, &event).await,
                    (_, Mode::Driving) => captured(event),
                },
            };
            if let Some(captured) = captured {
                return captured;
            }
        }
    }

    /// What comes now can be from the other computer.
    fn is_ours(&self) -> bool {
        self.injected.is_some_and(|at| at.elapsed() < OURS)
    }

    /// Looks for a button that is let go here, but was pressed at home.
    async fn button(&mut self, event: &Event) -> Option<Captured> {
        let Event::Pointer(PointerEvent::Button { button, state, .. }) = event else {
            return None;
        };
        let button = u16::try_from(*button).ok()?;
        if *state != 0 {
            // Two mice can hold the same one. Before a crossing one release is enough to let go, whatever the desktop reports.
            if !matches!(self.mode, Mode::Pressed(_)) || !self.pressed.contains(&button) {
                self.pressed.push(button);
            }
            return self.repair(Seen::Press(button)).await;
        }
        if let Some(ours) = self.pressed.iter().position(|b| *b == button) {
            self.pressed.swap_remove(ours);
            return None;
        }
        if !self.repairs {
            return None;
        }
        #[cfg(feature = "drag")]
        if self.drag.ending.is_some() {
            if self.mode == Mode::Free {
                return self.drag(DragSeen::LetGo).await;
            }
            if let Some((_, done)) = self.drag.ending.take() {
                let _ = done.send(Err("the button was let go".into()));
            }
        }
        self.trust.was_right();
        if matches!(self.mode, Mode::Repairing(_)) {
            self.missed.push(button);
            return None;
        }
        if self.mode != Mode::Driving && self.is_ours() {
            // Not the repair, which holds the pointer at the edge: who goes on clicking over there would begin it again and again.
            let (code, pressed) = (button, false);
            return Some(Captured::Swallowed(InjectOp::Button { code, pressed }));
        }
        let captured = self.mode != Mode::Free;
        self.mode = Mode::Repairing(Repair::new(button, captured, Instant::now()));
        Some(match captured {
            true => Captured::MissedRelease(button),
            false => Captured::TakeAgain(self.edge, TAKES[0].0),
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
            Todo::TakeAgain(px) => return Some(Captured::TakeAgain(self.edge, px)),
            Todo::Press => return Some(Captured::MissedRelease(button)),
            Todo::GiveBack => {
                #[cfg(feature = "kvm-portal")]
                if matches!(self.inner, Inner::Portal(_)) {
                    // What is let go before `Told::Home` comes to us, and not to home.
                    // The portal has a shorter limit of its own.
                    repair.until += GIVE_BACK;
                }
                self.pressed.clear();
                self.give_back().await;
            }
            Todo::LetGo => {
                self.mode = match self.missed.pop() {
                    Some(next) => {
                        let now = Instant::now();
                        let mut repair = Repair::new(next, false, now);
                        repair.until = now;
                        Mode::Repairing(repair)
                    }
                    None => Mode::Free,
                };
                return Some(Captured::GiveRelease(button));
            }
            Todo::GiveUp => {
                debug!("kvm: Wayland: the edge did not take the input again");
                self.missed.clear();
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
        #[cfg(feature = "drag")]
        if self.drag.ending.is_some() {
            self.mode = Mode::Pushing(edge, Instant::now() + PUSH_GAP);
            self.held.button = true;
            return self.drag(DragSeen::Edge(edge)).await;
        }
        self.push_ends();
        let now = Instant::now();
        if let Some((at, edge, position)) = self.came_in.take()
            && now < at + OURS
        {
            // GNOME stops the pointer at each of our edges on its way to where it comes in, also at one of
            // another screen.
            self.edge = edge;
            self.stop(position).await;
            return None;
        }
        let may_push = match self.watch.driven {
            true => {
                self.watch.hand.contains(&edge) && self.injected.is_none_or(|at| now >= at + OURS)
            }
            false => self.watch.open.contains(&edge),
        };
        if may_push && !self.is_locked() {
            let until = self.holds_until(now, now);
            if until == now {
                self.release().await;
                return None;
            }
            self.mode = Mode::Pushing(edge, until);
            if self.watch.needs_key
                && let Inner::Strips(strips) = &mut self.inner
            {
                strips.take_keys();
            }
            match &mut self.strip {
                Some((at, _, until)) if *at == edge => {
                    if self.trust.proven {
                        *until = now + STRIP;
                        self.trust.missed(now);
                    }
                    if !self.trust.is_good() {
                        self.strip = None;
                    }
                    return Some(held_push(edge));
                }
                Some(_) => self.strip = None,
                None => self.trust.counted = None,
            }
            let ask = self.ask.filter(|_| self.ask_from <= Some(now));
            let ask = ask.filter(|_| self.free_until <= Some(now));
            let strip = self.trust.is_good().then_some(edge);
            self.asking = ask.map(|ask| ask(strip));
            return None;
        }
        let place = self.place();
        let is_ours = self.watch.driven && self.watch.hand.contains(&edge) && !self.is_locked();
        if is_ours && self.look_from <= Some(now) {
            self.look_from = Some(now + LOOK_AGAIN);
            self.mode = Mode::Looking(now + LOOK, now + OURS);
        } else {
            self.release().await;
        }
        (self.watch.driven && self.watch.back == Some(edge)).then_some(Captured::AtBackEdge(place))
    }

    /// Input while it is not known whether there is a hand.
    async fn look(&mut self, hand: Instant, event: &Event) -> Option<Captured> {
        match *event {
            Event::Pointer(PointerEvent::Motion { dx, dy, .. }) => {
                let now = Instant::now();
                self.mode = Mode::Looking(now + LOOK, hand);
                (now >= hand).then_some(Captured::Motion { dx, dy })
            }
            Event::Keyboard(KeyboardEvent::Modifiers { .. }) => None,
            _ => {
                self.release().await;
                Some(Captured::Home)
            }
        }
    }

    /// The hand moved just now, and the pointer is at the edge, which holds until `until` already.
    fn holds_until(&mut self, now: Instant, until: Instant) -> Instant {
        let last = self.moved.replace(now);
        // Files are dragged, so nobody clicks.
        if self.held.button {
            return now + PUSH_GAP;
        }
        if matches!(self.inner, Inner::Strips(_) | Inner::Library(_)) {
            // Our strips give a click on by themselves, and that of the library would not take the pointer again that is in it.
            return now + PUSH_GAP;
        }
        until.max(now + hold(last.map(|last| now.saturating_duration_since(last))))
    }

    /// Input while the pointer is at the edge, but has not crossed.
    async fn push(&mut self, edge: Edge, event: Event) -> Option<Captured> {
        let now = Instant::now();
        match event {
            Event::Pointer(PointerEvent::Motion { dx, dy, .. }) => {
                if let Mode::Pushing(_, until) = self.mode {
                    let until = self.holds_until(now, until);
                    self.mode = Mode::Pushing(edge, until);
                }
                let outward = outward(edge, dx, dy);
                #[cfg(feature = "drag")]
                let is_ending = self.drag.ending.is_some();
                #[cfg(not(feature = "drag"))]
                let is_ending = false;
                return Some(Captured::Push {
                    edge,
                    outward,
                    // Who pulls files back does not want them to cross, unless their drag ends already.
                    position: (!self.held.button || outward >= 0.0 || is_ending)
                        .then(|| self.place().unwrap_or(0.5)),
                    held: self.held,
                });
            }
            Event::Keyboard(KeyboardEvent::Modifiers { depressed, .. }) => {
                self.held = Held {
                    button: self.held.button,
                    ..held_modifiers(depressed)
                };
            }
            #[cfg(feature = "drag")]
            Event::Keyboard(KeyboardEvent::Key { key, state: 1, .. })
                if self.drag.ending.is_some() && key == u32::from(KEY_ESC) =>
            {
                self.drag(DragSeen::Escape).await;
            }
            // A strip has given it on already.
            Event::Pointer(PointerEvent::Button { state: 1, .. })
                if !self.held.button && !matches!(self.inner, Inner::Strips(_)) =>
            {
                self.mode = Mode::Pressed(now + HOLD_PRESSED);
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
            Event::Keyboard(_) => {}
        }
        None
    }

    pub async fn close(mut self) {
        self.mode = Mode::Free;
        self.strip = None;
        self.give_back().await;
        match self.inner {
            #[cfg(feature = "kvm-portal")]
            Inner::Portal(portal) => portal.close().await,
            // The desktop gives all of it back when the connection ends.
            Inner::Strips(_) => {}
            Inner::Library(library) => library.close(self.ended).await,
        }
    }
}

impl Library {
    fn new(inner: InputCapture) -> Self {
        Self {
            inner: ManuallyDrop::new(inner),
            handles: Vec::new(),
            next_handle: 1,
        }
    }

    /// Every edge has one handle for as long as it may be needed: a new one means a new session
    /// of the portal, and another question to the user.
    async fn watch(&mut self, edges: &[Edge]) -> Result<(), String> {
        let gone: Vec<_> = self
            .handles
            .extract_if(.., |(_, e)| !edges.contains(e))
            .collect();
        for (handle, _) in gone {
            let destroyed = self.inner.destroy(handle).await;
            destroyed.map_err(|e| e.to_string())?;
        }
        for &edge in edges {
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

    async fn release(&mut self) {
        self.inner.take_pressed_keys();
        if let Err(e) = self.inner.release().await {
            debug!("kvm: Wayland: {e}");
        }
    }

    async fn poll(&mut self) -> Next {
        let inner = &mut *self.inner;
        std::future::poll_fn(|cx| Pin::new(&mut *inner).poll_next(cx)).await
    }

    async fn next(&mut self) -> Result<Told, String> {
        loop {
            let (handle, event) = match self.poll().await {
                Some(event) => event.map_err(|e| e.to_string())?,
                None => return Err("the desktop ended it".to_owned()),
            };
            if let Some((_, edge)) = self.handles.iter().find(|(h, _)| *h == handle) {
                return Ok(match event {
                    CaptureEvent::Begin => Told::Begin(*edge),
                    CaptureEvent::Input(event) => Told::Input(event),
                });
            }
        }
    }

    async fn close(mut self, mut ended: bool) {
        for _ in 0..TERMINATE_TRIES {
            let terminated = self.inner.terminate();
            if let Ok(result) = tokio::time::timeout(TERMINATE_TRY, terminated).await {
                if let Err(e) = result {
                    debug!("kvm: Wayland: {e}");
                }
                drop(ManuallyDrop::into_inner(self.inner));
                return;
            }
            // It may be waiting for room for one more event.
            if !ended {
                let event = tokio::time::timeout(Duration::ZERO, self.poll()).await;
                ended = matches!(event, Ok(None | Some(Err(_))));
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
        outward: -1.0,
        position: None,
        held: Held {
            button: true,
            ..Held::default()
        },
    }
}

/// Pending while nothing was asked.
async fn answer(asking: &mut Option<Answer>) -> Result<Home, String> {
    match asking {
        Some(asking) => asking.await,
        None => std::future::pending().await,
    }
}

/// Whether the pointer got in, or the strip has to go. Pending while there is none.
async fn strip(strip: &mut Option<(Edge, Entered, Instant)>) -> bool {
    match strip {
        Some((_, entered, until)) => {
            let entered = tokio::time::timeout_at((*until).into(), entered);
            entered.await.unwrap_or(false)
        }
        None => std::future::pending().await,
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

    const LEFT: u16 = 0x110;
    const RIGHT: u16 = 0x111;

    /// It asks as on GNOME, but captures nothing.
    async fn gnome(ask: Ask) -> WaylandCapture {
        let backend = input_capture::Backend::Dummy;
        let inner = InputCapture::new(Some(backend)).await.expect("dummy");
        let inner = Inner::Library(Box::new(Library::new(inner)));
        let mut capture = WaylandCapture::with(inner, Some(ask));
        capture.watch.open.push(Edge::Right);
        capture
    }

    fn free(_: Option<Edge>) -> Answer {
        Box::pin(async { Ok(Home::Free) })
    }

    /// The pointer never gets into a strip.
    fn never_in(strip: Option<Edge>) -> Answer {
        Box::pin(async move {
            Ok(match strip {
                Some(_) => Home::NotEntered(Box::pin(std::future::pending())),
                None => Home::Free,
            })
        })
    }

    fn asked_again(_: Option<Edge>) -> Answer {
        panic!("asked again")
    }

    fn button(button: u16, state: u32) -> Event {
        let (time, button) = (0, button.into());
        Event::Pointer(PointerEvent::Button {
            time,
            button,
            state,
        })
    }

    impl WaylandCapture {
        /// The next touch is not the first one, so it holds.
        #[cfg(feature = "kvm-portal")]
        fn is_pushed(&mut self) {
            self.moved = Some(Instant::now() + PUSH_GAP); // however long the test takes until then
        }

        /// Whether the pointer may cross now, with one touch of the edge.
        async fn may_cross(&mut self) -> bool {
            let mut pushed = self.begin(Edge::Right).await;
            if self.asking.is_some() {
                let next = self.next();
                pushed = tokio::time::timeout(Duration::from_millis(5), next)
                    .await
                    .ok();
            }
            let may = self.start().is_ok() && pushed.is_none();
            assert!(may || pushed == Some(held_push(Edge::Right)));
            self.mode = Mode::Free;
            self.release().await;
            may
        }

        /// Polled as in the daemon, until the strip is gone.
        async fn strip_goes(&mut self) {
            let gone = async {
                while self.strip.is_some() {
                    let next = tokio::time::timeout(Duration::from_millis(1), self.next());
                    assert!(next.await.is_err(), "nobody is told");
                }
            };
            let gone = tokio::time::timeout(Duration::from_secs(20), gone);
            gone.await.expect("the strip stays");
        }

        /// As if the hand had rested for that long.
        async fn strip_is_over(&mut self) {
            if let Some((.., until)) = &mut self.strip {
                *until = Instant::now();
            }
            self.strip_goes().await;
        }

        async fn soon(&mut self) -> Captured {
            let next = tokio::time::timeout(Duration::from_secs(20), self.next());
            next.await.expect("nothing came")
        }

        /// The pointer crosses with something in its hand.
        async fn drive(&mut self) {
            assert_eq!(self.begin(Edge::Right).await, None);
            let held = answer(&mut self.asking).await;
            assert!(matches!(held, Ok(Home::Free)));
            self.asking = None;
            self.start().expect("start");
        }

        /// Home gets what it missed, and only when it has the input again.
        async fn repaired(&mut self, button_: u16) {
            self.release().await;
            assert!(matches!(self.mode, Mode::Repairing(_)), "it is not cut");
            self.held.shift = true;
            assert_eq!(self.button(&button(button_, 1)).await, None);
            assert_eq!(self.held, Held::default(), "the input is given back");
            assert_eq!(self.soon().await, Captured::GiveRelease(button_));
        }
    }

    #[tokio::test]
    async fn a_button_that_home_holds_is_let_go_there() {
        let mut c = gnome(free).await;
        c.drive().await;
        for _ in 0..2 {
            assert_eq!(c.button(&button(LEFT, 1)).await, None);
        }
        for _ in 0..2 {
            assert_eq!(c.button(&button(LEFT, 0)).await, None, "pressed here");
        }
        let missed = c.button(&button(LEFT, 0)).await;
        assert_eq!(missed, Some(Captured::MissedRelease(LEFT)));
        c.repaired(LEFT).await;
        assert_eq!(c.mode, Mode::Free);
    }

    #[tokio::test]
    async fn a_release_that_came_after_the_input_was_given_back_is_repaired() {
        let mut c = gnome(free).await;
        assert_eq!(c.begin(Edge::Right).await, None);
        c.release().await;
        let again = c.button(&button(LEFT, 0)).await;
        assert_eq!(again, Some(Captured::TakeAgain(Edge::Right, 4.0)));
        let missed = c.begin(Edge::Right).await;
        assert_eq!(missed, Some(Captured::MissedRelease(LEFT)));
        c.repaired(LEFT).await;
    }

    #[tokio::test]
    async fn two_buttons_that_home_holds_are_let_go_one_after_the_other() {
        let mut c = gnome(free).await;
        c.drive().await;
        let missed = c.button(&button(LEFT, 0)).await;
        assert_eq!(missed, Some(Captured::MissedRelease(LEFT)));
        assert_eq!(c.button(&button(RIGHT, 0)).await, None, "in its turn");
        c.repaired(LEFT).await;
        assert_eq!(c.soon().await, Captured::TakeAgain(Edge::Right, 4.0));
        let missed = c.begin(Edge::Right).await;
        assert_eq!(missed, Some(Captured::MissedRelease(RIGHT)));
        c.repaired(RIGHT).await;
        assert_eq!(c.mode, Mode::Free);
    }

    #[tokio::test]
    async fn nothing_crosses_before_home_has_answered() {
        let mut c = gnome(|_| Box::pin(async { Ok(Home::Held) })).await;
        assert_eq!(c.begin(Edge::Right).await, None);
        assert!(c.start().is_err());
        assert_eq!(c.soon().await, held_push(Edge::Right));
        c.release().await;

        let mut c = gnome(free).await;
        assert_eq!(c.begin(Edge::Right).await, None);
        assert!(c.start().is_err());
        let next = tokio::time::timeout(Duration::from_millis(20), c.next());
        assert!(next.await.is_err(), "nothing is held");
        assert_eq!(c.start(), Ok(()));
    }

    #[tokio::test]
    async fn an_x_server_that_does_not_answer_stops_one_push_only() {
        let mut c = gnome(|_| Box::pin(async { Err("no answer".into()) })).await;
        assert_eq!(c.begin(Edge::Right).await, None);
        assert_eq!(c.soon().await, held_push(Edge::Right));
        c.release().await;
        assert!(c.ask_from > Some(Instant::now() + ASK_PAUSE / 2));
        assert_eq!(c.begin(Edge::Right).await, None);
        assert_eq!(c.start(), Ok(()));
        // It is asked again later.
        c.mode = Mode::Free;
        c.ask_from = Some(Instant::now());
        assert_eq!(c.begin(Edge::Right).await, None);
        assert!(c.start().is_err());
    }

    #[tokio::test]
    async fn the_strip_answers_until_the_button_is_let_go() {
        let mut c = gnome(never_in).await;
        assert!(!c.may_cross().await);
        c.ask = Some(asked_again);
        assert!(!c.may_cross().await, "the strip is still there");
        let (let_go, entered) = tokio::sync::oneshot::channel::<()>();
        let entered = async { entered.await.is_ok() };
        c.strip.as_mut().expect("a strip").1 = Box::pin(entered);
        assert!(!c.may_cross().await);
        let_go.send(()).expect("it waits for that");
        c.strip_goes().await;
        assert!(c.trust.proven);
        assert!(c.may_cross().await, "nothing is held, and nobody is asked");
        c.ask = Some(never_in);
        c.free_until = Some(Instant::now());
        assert!(!c.may_cross().await, "asked again");
    }

    #[tokio::test]
    async fn a_strip_goes_after_the_last_push_and_with_the_capture() {
        let mut c = gnome(never_in).await;
        c.trust.entered();
        assert!(!c.may_cross().await);
        for _ in 0..20 {
            let soon = Instant::now() + STRIP / 2;
            c.strip.as_mut().expect("a strip").2 = soon;
            assert!(!c.may_cross().await);
            assert!(c.strip.as_ref().expect("a strip").2 > soon);
        }
        assert_eq!(c.trust.missed, 1, "one for one push");
        c.strip_is_over().await;
        assert!(c.free_until.is_none(), "that says nothing about the button");

        let (there, gone) = tokio::sync::oneshot::channel::<()>();
        let never = async move {
            let _there = there;
            std::future::pending().await
        };
        c.strip = Some((Edge::Right, Box::pin(never), Instant::now() + STRIP));
        c.close().await;
        assert!(gone.await.is_err(), "it is still on the screen");
    }

    #[tokio::test]
    async fn a_strip_that_never_works_does_not_close_the_edge_for_ever() {
        let mut c = gnome(never_in).await;
        for _ in 0..2 {
            assert!(!c.may_cross().await);
            let until = c.strip.as_ref().expect("a strip").2;
            assert!(!c.may_cross().await);
            let same = c.strip.as_ref().expect("a strip").2;
            assert_eq!(until, same, "it goes, even if the hand pushes on");
            c.strip_is_over().await;
        }
        assert!(!c.may_cross().await);
        assert!(c.may_cross().await);

        // Home held a button after all, so the strip was right. That counts once.
        for closed in [3, 0] {
            assert_eq!(c.begin(Edge::Right).await, None);
            let missed = c.button(&button(LEFT, 0)).await;
            assert_eq!(missed, Some(Captured::MissedRelease(LEFT)));
            c.cannot_repair().await;
            for _ in 0..closed {
                assert!(!c.may_cross().await);
                c.strip_is_over().await;
            }
            assert!(c.may_cross().await);
        }

        // Where it has worked, a few windows at the edge do not end it.
        c.trust.entered();
        for _ in 0..10 {
            c.strip_is_over().await;
            assert!(!c.may_cross().await);
        }
        assert!(c.may_cross().await);

        // A push that never ends counts as well.
        c.trust.entered();
        for _ in 0..9 {
            for _ in 0..3 {
                assert!(!c.may_cross().await);
            }
            c.trust.counted = Some(Instant::now() - STEADY);
        }
        assert!(!c.may_cross().await);
        assert!(c.may_cross().await);
    }

    #[tokio::test]
    async fn a_pointer_that_gets_into_the_strip_at_once_crosses() {
        let mut c = gnome(|_| Box::pin(async { Ok(Home::Entered) })).await;
        assert!(c.may_cross().await);
        assert!(c.trust.proven);
    }

    #[tokio::test]
    async fn a_strip_answers_only_for_its_own_edge() {
        let mut c = gnome(never_in).await;
        c.watch.open.push(Edge::Bottom);
        c.trust.entered();
        assert!(!c.may_cross().await);
        c.ask = Some(free);
        assert_eq!(c.begin(Edge::Bottom).await, None, "asked");
        assert!(c.strip.is_none());
        c.release().await;
        assert!(c.may_cross().await);
    }

    #[tokio::test]
    async fn a_strip_goes_with_xwayland() {
        let mut c = gnome(never_in).await;
        c.trust.entered();
        assert!(!c.may_cross().await);
        c.strip.as_mut().expect("a strip").1 = Box::pin(async { false });
        c.strip_goes().await;
        assert!(c.free_until.is_none(), "that says nothing about the button");
        c.ask = Some(free);
        assert!(c.may_cross().await);
    }

    #[tokio::test]
    async fn elsewhere_nothing_is_asked_and_nothing_repaired() {
        let mut c = gnome(free).await;
        (c.ask, c.repairs) = (None, false);
        assert_eq!(c.begin(Edge::Right).await, None);
        assert_eq!(c.start(), Ok(()));
        assert_eq!(c.button(&button(LEFT, 0)).await, None);
        assert_eq!(c.mode, Mode::Driving);
    }

    #[tokio::test]
    async fn while_driven_only_what_was_not_injected_is_a_push() {
        let mut c = gnome(asked_again).await;
        c.watch.driven = true;
        c.watch.back = Some(Edge::Right);
        c.watch.hand = vec![Edge::Right, Edge::Top];

        // More than twice the 44 ms that were measured.
        c.injected = Some(Instant::now() - Duration::from_millis(100));
        assert_eq!(c.begin(Edge::Right).await, Some(Captured::AtBackEdge(None)));
        assert!(matches!(c.mode, Mode::Looking(..)) && c.is_away());
        assert_eq!(c.next().await, Captured::Home, "nothing moves");
        assert!(!c.is_away());
        assert_eq!(c.begin(Edge::Top).await, None);
        assert_eq!(c.mode, Mode::Free, "not so soon again");

        c.injected = Some(Instant::now() - OURS);
        assert_eq!(c.begin(Edge::Left).await, None);
        assert_eq!(c.mode, Mode::Free, "it leads nowhere");
        c.ask = Some(free);
        for edge in [Edge::Right, Edge::Top] {
            assert_eq!(c.begin(edge).await, None);
            assert!(c.asking.is_some(), "whether a hand holds something");
            let (time, dx, dy) = (0, 3.0, 0.0);
            let out = Event::Pointer(PointerEvent::Motion { time, dx, dy });
            assert!(matches!(
                c.push(edge, out).await,
                Some(Captured::Push { .. })
            ));
            assert!(matches!(c.mode, Mode::Pushing(..)));
            c.injected().await;
            assert_eq!(c.mode, Mode::Free, "what comes next is not for us");
            c.injected = None;
        }
    }

    #[test]
    fn the_edge_holds_from_one_motion_to_the_next() {
        let ms = Duration::from_millis;
        assert_eq!(hold(None), Duration::ZERO);
        assert_eq!(hold(Some(ms(600))), Duration::ZERO);
        // A mouse with 1000 and with 125 events a second, a touchpad with gaps, and a slow hand.
        for (gap, holds) in [(1, 10), (8, 16), (25, 50), (40, 60)] {
            assert_eq!(hold(Some(ms(gap))), ms(holds));
        }
    }

    /// It pushes, and then this happens.
    async fn pushes(events: &[Event]) -> WaylandCapture {
        let mut c = gnome(free).await;
        assert_eq!(c.begin(Edge::Right).await, None);
        for event in events {
            assert_eq!(c.button(event).await, None);
            assert_eq!(c.push(Edge::Right, *event).await, None);
        }
        c
    }

    #[tokio::test]
    async fn a_button_that_is_pressed_during_a_push_stays_ours_with_its_release() {
        let mut c = pushes(&[button(LEFT, 1)]).await;
        let end = c.mode;
        assert!(matches!(end, Mode::Pressed(_)));
        // The desktop may say it twice, and another one may come.
        for again in [LEFT, RIGHT, LEFT] {
            assert_eq!(c.button(&button(again, 1)).await, None);
        }
        assert_eq!(c.button(&button(RIGHT, 0)).await, None);
        assert_eq!((c.mode, c.pressed.len()), (end, 1), "nothing moves the end");
        assert!(c.start().is_err(), "nothing crosses");
        assert_eq!(c.button(&button(LEFT, 0)).await, None);
        assert!(c.pressed.is_empty());

        // The other computer moves the pointer: that is not for us.
        let mut c = pushes(&[button(LEFT, 1)]).await;
        c.injected().await;
        assert_eq!(c.mode, Mode::Free);

        // Files are dragged, so it is no click.
        let mut c = pushes(&[]).await;
        c.held.button = true;
        assert_eq!(c.push(Edge::Right, button(RIGHT, 1)).await, None);
        assert_eq!(c.mode, Mode::Free);

        // Its release never comes.
        let mut c = pushes(&[button(LEFT, 1)]).await;
        c.mode = Mode::Pressed(Instant::now());
        let next = tokio::time::timeout(Duration::from_millis(50), c.next());
        assert!(next.await.is_err());
        assert_eq!(c.mode, Mode::Free);
    }

    #[tokio::test]
    async fn a_key_that_is_pressed_during_a_push_gives_the_input_back() {
        let key = |state| {
            Event::Keyboard(KeyboardEvent::Key {
                time: 0,
                key: 30,
                state,
            })
        };
        let c = pushes(&[key(1)]).await;
        assert_eq!((c.mode, c.pressed.len()), (Mode::Free, 0));
    }

    #[cfg(feature = "kvm-portal")]
    #[test]
    fn a_button_held_while_the_mouse_moves_on_does_not_keep_the_input() {
        use crate::kvm::edge_portal::tests::{motion, ready, soon, try_all};
        try_all(async {
            for is_let_go in [true, false] {
                let (desk, portal) = ready("50.1").await;
                let mut c = WaylandCapture::with(Inner::Portal(Box::new(portal)), None);
                c.watch.open.push(Edge::Right);
                c.is_pushed();
                desk.says("Activated", 1, (1920.0, 300.0)).await;
                desk.sends(Some(1), &[button(LEFT, 1), button(LEFT, 1)]);
                let pressed = async {
                    while !matches!(c.mode, Mode::Pressed(_)) {
                        let next = tokio::time::timeout(Duration::from_millis(1), c.next());
                        assert!(next.await.is_err());
                    }
                };
                soon(pressed).await;
                let end = c.mode;
                desk.sends(None, &[motion(4.0), motion(-4.0)]);
                let next = tokio::time::timeout(Duration::from_millis(50), c.next());
                assert!(next.await.is_err(), "no push");
                assert_eq!(c.mode, end);
                match is_let_go {
                    true => desk.sends(None, &[button(LEFT, 0)]),
                    false => c.mode = Mode::Pressed(Instant::now()),
                }
                assert_eq!(soon(c.next()).await, Captured::Home);
            }
        });
    }

    #[cfg(feature = "kvm-portal")]
    #[test]
    fn the_edge_holds_until_home_has_answered() {
        use crate::kvm::edge_portal::tests::{motion, ready, soon, try_all};
        const LATE: Duration = Duration::from_millis(40);
        fn late(_: Option<Edge>) -> Answer {
            Box::pin(async {
                tokio::time::sleep(LATE).await;
                Ok(Home::Free)
            })
        }
        try_all(async {
            let (desk, portal) = ready("46.0").await;
            let mut c = WaylandCapture::with(Inner::Portal(Box::new(portal)), Some(late));
            c.watch.open.push(Edge::Right);
            c.is_pushed();
            let start = Instant::now();
            desk.says("Activated", 1, (1920.0, 300.0)).await;
            desk.sends(Some(1), &[motion(4.0)]);
            assert!(matches!(soon(c.next()).await, Captured::Push { .. }));
            assert_eq!(soon(c.next()).await, Captured::Home);
            assert!(start.elapsed() >= LATE, "{:?}", start.elapsed());
        });
    }

    #[cfg(feature = "kvm-portal")]
    #[test]
    fn who_only_touches_the_edge_has_the_input_back_at_once() {
        use crate::kvm::edge_portal::tests::{motion, ready, soon, try_all};
        try_all(async {
            let (desk, portal) = ready("46.0").await;
            let mut c = WaylandCapture::with(Inner::Portal(Box::new(portal)), Some(free));
            c.watch.open.push(Edge::Right);
            desk.says("Activated", 1, (1920.0, 300.0)).await;
            desk.sends(Some(1), &[motion(4.0)]);
            assert_eq!(soon(c.next()).await, Captured::Home, "one touch");
            // The next one holds, but only while the hand moves. On a slow computer it may come too late for that.
            let mut again = Captured::Home;
            for id in 2..20 {
                desk.says("Activated", id, (1920.0, 300.0)).await;
                desk.sends(Some(id), &[motion(4.0)]);
                again = soon(c.next()).await;
                if again != Captured::Home {
                    break;
                }
            }
            assert!(matches!(again, Captured::Push { .. }), "{again:?}");
            let start = Instant::now();
            assert_eq!(soon(c.next()).await, Captured::Home);
            assert!(start.elapsed() < PUSH_GAP / 2, "{:?}", start.elapsed());
        });
    }

    #[tokio::test]
    async fn a_hand_is_seen_while_the_other_computer_never_stops() {
        let motion = |dx| {
            Event::Pointer(PointerEvent::Motion {
                time: 0,
                dx,
                dy: 1.0,
            })
        };
        let look = async || {
            let mut c = gnome(asked_again).await;
            (c.watch.driven, c.watch.hand) = (true, vec![Edge::Top]);
            c.injected().await;
            assert_eq!(c.begin(Edge::Top).await, None);
            c
        };
        let mut c = look().await;
        let Mode::Looking(until, hand) = c.mode else {
            panic!("no look: {:?}", c.mode);
        };
        // What comes now can be from the other computer, but was sent before. The rest waits.
        assert_eq!(c.look(hand, &motion(5.0)).await, None);
        c.injected().await;
        assert!(matches!(c.mode, Mode::Looking(later, h) if later >= until && h == hand));
        let moved = Captured::Motion { dx: 5.0, dy: 1.0 };
        assert_eq!(c.look(Instant::now(), &motion(5.0)).await, Some(moved));
        // Something that is no motion says nothing about whose it is.
        let click = PointerEvent::Button {
            time: 0,
            button: 0x110,
            state: 1,
        };
        let clicked = c.look(hand, &Event::Pointer(click)).await;
        assert_eq!((clicked, c.mode), (Some(Captured::Home), Mode::Free));

        // It has an end, however long something moves.
        let mut c = look().await;
        let now = Instant::now();
        c.mode = Mode::Looking(now + Duration::from_secs(3600), now - LOOK_END);
        let ended = tokio::time::timeout(Duration::from_secs(5), c.next()).await;
        assert_eq!(ended, Ok(Captured::Home));
        // Where the pointer goes nowhere there is none, and none while nobody else is here.
        c.look_from = None;
        assert_eq!((c.begin(Edge::Left).await, c.mode), (None, Mode::Free));
        c.watch.driven = false;
        assert_eq!((c.begin(Edge::Top).await, c.mode), (None, Mode::Free));
    }

    /// It must not begin again by itself: it may have been somebody who stopped it.
    #[cfg(feature = "kvm-portal")]
    #[test]
    fn where_the_permission_is_saved_an_end_is_no_change() {
        use crate::kvm::edge_portal::tests::{ready, try_all};

        try_all(async {
            for (version, end) in [("50.1", Captured::Anew), ("51.2", Captured::Ended)] {
                let (desk, portal) = ready(version).await;
                let mut c = WaylandCapture::with(Inner::Portal(Box::new(portal)), None);
                desk.ends().await;
                assert_eq!(c.soon().await, end);
            }
        });
    }

    #[cfg(feature = "kvm-portal")]
    #[test]
    fn a_button_is_not_let_go_before_gnome_has_the_input_again() {
        use crate::kvm::edge_portal::tests::{ready, soon, try_all};
        try_all(async {
            let (desk, portal) = ready("50.1").await;
            // While home does not answer, the edge holds, however busy the computer is.
            let never: Ask = |_| Box::pin(std::future::pending());
            let mut c = WaylandCapture::with(Inner::Portal(Box::new(portal)), Some(never));
            c.watch.open.push(Edge::Right);
            c.is_pushed();
            desk.says("Activated", 1, (1920.0, 300.0)).await;
            desk.sends(Some(1), &[]);
            let taken = async {
                while c.mode == Mode::Free {
                    let next = tokio::time::timeout(Duration::from_millis(1), c.next());
                    let _ = next.await;
                }
            };
            soon(taken).await;
            c.mode = Mode::Driving;
            desk.stuck(true);
            desk.sends(None, &[button(LEFT, 0)]);
            assert_eq!(soon(c.next()).await, Captured::MissedRelease(LEFT));
            desk.sends(None, &[button(LEFT, 1)]);
            let early = tokio::time::timeout(3 * QUIET, c.next()).await;
            assert!(early.is_err(), "{early:?}");
            let Mode::Repairing(repair) = &mut c.mode else {
                panic!("{:?}", c.mode);
            };
            repair.until += Duration::from_secs(3600); // So only this can end it:
            desk.stops();
            assert_eq!(soon(c.next()).await, Captured::Home);
            assert_eq!(soon(c.next()).await, Captured::GiveRelease(LEFT));
        });
    }

    #[cfg(feature = "kvm-portal")]
    #[test]
    fn on_kde_what_is_held_crosses_and_is_let_go_at_home_and_no_file_crosses() {
        use crate::kvm::edge_portal::tests::{motion, ready, soon, try_all};
        assert!(asks_home("ubuntu:GNOME").is_some());
        try_all(async {
            let (desk, portal) = ready("KDE").await;
            let mut c = WaylandCapture::on("KDE", Inner::Portal(Box::new(portal)));
            c.watch.open.push(Edge::Right);
            c.is_pushed();
            desk.says("Activated", 1, (1920.0, 300.0)).await;
            desk.sends(Some(1), &[motion(4.0)]);
            let pushed = soon(c.next()).await;
            assert!(matches!(pushed, Captured::Push { outward: 4.0, .. }));
            assert_eq!(c.start(), Ok(()));
            desk.sends(None, &[button(LEFT, 0)]);
            assert_eq!(soon(c.next()).await, Captured::MissedRelease(LEFT));
            #[cfg(feature = "drag")]
            {
                c.watch.drags.push(Edge::Right);
                assert!(!c.takes_files());
            }
        });
    }

    #[cfg(feature = "kvm-portal")]
    #[test]
    fn after_the_unlock_the_pointer_goes_over_again() {
        use crate::kvm::edge_portal::tests::{motion, ready, soon, try_all};
        try_all(async {
            let (desk, portal) = ready("KDE").await;
            let mut c = WaylandCapture::with(Inner::Portal(Box::new(portal)), None);
            c.watch.open.push(Edge::Right);
            desk.locks(":1.3", true).await;
            desk.says("Activated", 1, (1920.0, 300.0)).await;
            desk.sends(Some(1), &[motion(400.0)]);
            assert_eq!(soon(c.next()).await, Captured::Home);
            assert_eq!(c.mode, Mode::Free);

            (c.watch.driven, c.watch.back) = (true, Some(Edge::Right));
            c.watch.hand.push(Edge::Right);
            desk.says("Activated", 2, (1920.0, 300.0)).await;
            desk.sends(Some(2), &[]);
            c.injected = Some(Instant::now());
            let back = soon(c.next()).await;
            assert!(matches!(back, Captured::AtBackEdge(Some(_))), "{back:?}");
            assert_eq!(c.mode, Mode::Free, "no look for a hand either");

            (c.watch.driven, c.watch.back) = (false, None);
            desk.locks(":1.3", false).await;
            assert_eq!(soon(c.next()).await, Captured::Home);
            c.is_pushed();
            desk.says("Activated", 3, (1920.0, 300.0)).await;
            desk.sends(Some(3), &[motion(4.0)]);
            assert!(matches!(soon(c.next()).await, Captured::Push { .. }));
        });
    }

    #[cfg(feature = "kvm-portal")]
    #[test]
    fn the_pointer_leaves_and_comes_home_at_the_right_height() {
        use crate::kvm::edge_portal::tests::{ready, soon, try_all};
        try_all(async {
            let (desk, portal) = ready("50.1").await;
            let mut c = WaylandCapture::with(Inner::Portal(Box::new(portal)), None);
            c.watch.open.push(Edge::Right);
            let out = Event::Pointer(PointerEvent::Motion {
                time: 0,
                dx: 4.0,
                dy: 0.0,
            });
            c.is_pushed();
            desk.says("Activated", 1, (1920.0, 270.0)).await;
            desk.sends(Some(1), std::slice::from_ref(&out));
            let Captured::Push { position, .. } = soon(c.next()).await else {
                panic!("no push");
            };
            assert_eq!(position, Some(270.0 / 1079.0));
            // Files that are dragged, and pulled back.
            c.held.button = true;
            for (outward, want) in [(4.0, position), (-4.0, None)] {
                let (time, dx, dy) = (0, outward, 0.0);
                let moved = Event::Pointer(PointerEvent::Motion { time, dx, dy });
                let slow = Instant::now() + PUSH_GAP;
                let Some(Captured::Push { position, .. }) = c.push(Edge::Right, moved).await else {
                    panic!("no push");
                };
                assert_eq!(position, want);
                assert!(matches!(c.mode, Mode::Pushing(_, until) if until >= slow));
            }
            c.held.button = false;
            assert_eq!(c.start(), Ok(()));
            c.stop(1.0).await;
            assert_eq!(soon(c.next()).await, Captured::Home);
            assert_eq!(desk.given_back(), Some((1918.0, 1079.0)));

            c.watch.driven = true;
            c.watch.back = Some(Edge::Right);
            desk.says("Activated", 2, (1920.0, 1079.9)).await;
            desk.sends(Some(2), &[]);
            assert_eq!(soon(c.next()).await, Captured::AtBackEdge(Some(1.0)));
            assert_eq!(soon(c.next()).await, Captured::Home);
            assert_eq!(desk.given_back(), Some((1919.0, 1079.9)));

            // GNOME stopped it at another edge while it came in.
            c.comes_in(Edge::Left, 0.5);
            for (id, home) in [
                (3, (1.0, 540.0)),
                (4, (1919.0, 270.0)),
                (5, (1919.0, 270.0)),
            ] {
                if id == 5 {
                    c.came_in = Some((Instant::now() - OURS, Edge::Left, 0.5));
                }
                desk.says("Activated", id, (1920.0, 270.0)).await;
                desk.sends(Some(id), &[]);
                if id > 3 {
                    assert_eq!(
                        soon(c.next()).await,
                        Captured::AtBackEdge(Some(270.0 / 1079.0))
                    );
                }
                assert_eq!(soon(c.next()).await, Captured::Home);
                assert_eq!(desk.given_back(), Some(home));
            }
        });
    }

    /// It goes another way to the desktop than what the strip gives back, so it could be there first.
    #[tokio::test]
    async fn what_the_other_computer_sends_waits_until_the_strip_has_given_all_back() {
        let strips = crate::kvm::edge_strips::tests::that_gave_back().await;
        let mut c = WaylandCapture::with(Inner::Strips(Box::new(strips)), None);
        assert!(c.is_away());
        assert_eq!(c.next().await, Captured::Home);
        assert!(!c.is_away());
    }

    #[cfg(feature = "kvm-portal")]
    #[test]
    fn it_tells_when_the_desktop_itself_took_the_input_home() {
        use crate::kvm::edge_portal::tests::{ready, soon, takes, try_all};
        try_all(async {
            let (desk, mut portal) = ready("46.0").await;
            takes(&desk, &mut portal, 1).await;
            let mut c = WaylandCapture::with(Inner::Portal(Box::new(portal)), None);
            c.mode = Mode::Pushing(Edge::Right, Instant::now() + Duration::from_secs(3600));
            assert!(c.is_away());
            desk.says("Deactivated", 1, (0.0, 0.0)).await;
            assert_eq!(soon(c.next()).await, Captured::Home);
            assert!(!c.is_away());
        });
    }

    #[cfg(feature = "kvm-portal")]
    #[test]
    fn soon_after_an_injection_it_tells_which_key_did_not_get_home() {
        use crate::kvm::edge_portal::tests::{ready, soon, try_all};
        try_all(async {
            // Also when control has just ended, and not for a hand that types while controlled.
            for (driven, ours) in [(true, true), (false, true), (true, false), (false, false)] {
                let (desk, portal) = ready("46.0").await;
                let mut c = WaylandCapture::with(Inner::Portal(Box::new(portal)), None);
                c.watch.driven = driven;
                c.injected = Some(Instant::now() - if ours { Duration::ZERO } else { OURS });
                let (time, key, state) = (0, 30, 0);
                desk.sends(
                    Some(1),
                    &[Event::Keyboard(KeyboardEvent::Key { time, key, state })],
                );
                desk.says("Activated", 1, (1920.0, 300.0)).await;
                if ours {
                    let (code, pressed) = (30, false);
                    let told = soon(c.next()).await;
                    assert_eq!(told, Captured::Swallowed(InjectOp::Key { code, pressed }));
                }
                assert_eq!(soon(c.next()).await, Captured::Home);
            }
        });
    }

    #[cfg(feature = "kvm-portal")]
    #[test]
    fn a_click_during_a_look_gives_the_input_back() {
        use crate::kvm::edge_portal::tests::{ready, soon, takes, try_all};
        try_all(async {
            let (desk, mut portal) = ready("46.0").await;
            takes(&desk, &mut portal, 1).await;
            let mut c = WaylandCapture::with(Inner::Portal(Box::new(portal)), None);
            let now = Instant::now();
            c.mode = Mode::Looking(now + LOOK, now);
            let (time, button, state) = (0, 0x110, 1);
            let click = Event::Pointer(PointerEvent::Button {
                time,
                button,
                state,
            });
            assert_eq!(c.look(now, &click).await, Some(Captured::Home));
            assert_eq!(soon(c.next()).await, Captured::Home);
            assert!(!c.is_away());
        });
    }

    #[cfg(feature = "kvm-portal")]
    #[test]
    fn a_click_from_the_other_computer_begins_no_repair() {
        use crate::kvm::edge_portal::tests::{ready, soon, try_all};
        try_all(async {
            for is_ours in [true, false] {
                let (_desk, portal) = ready("46.0").await;
                let portal = Inner::Portal(Box::new(portal));
                let mut c = WaylandCapture::with(portal, asks_home("ubuntu:GNOME"));
                c.watch.driven = true;
                c.injected = Some(Instant::now() - if is_ours { Duration::ZERO } else { OURS });
                let (code, pressed) = (LEFT, false);
                let told = soon(c.button(&button(LEFT, 0))).await;
                let again = Captured::Swallowed(InjectOp::Button { code, pressed });
                assert_eq!(told == Some(again), is_ours, "{told:?}");
                assert_eq!(c.mode == Mode::Free, is_ours, "the pointer stays free");
            }
        });
    }

    #[cfg(feature = "kvm-portal")]
    #[test]
    fn a_key_for_the_other_computer_is_never_one_that_did_not_get_home() {
        use crate::kvm::edge_portal::tests::{ready, soon, takes, try_all};
        try_all(async {
            let (desk, mut portal) = ready("46.0").await;
            takes(&desk, &mut portal, 1).await;
            let mut c = WaylandCapture::with(Inner::Portal(Box::new(portal)), None);
            c.mode = Mode::Driving;
            c.injected = Some(Instant::now());
            let (time, key, state) = (0, 30, 1);
            let key = Event::Keyboard(KeyboardEvent::Key { time, key, state });
            desk.sends(None, std::slice::from_ref(&key));
            assert_eq!(Some(soon(c.next()).await), captured(key));
        });
    }

    #[cfg(all(feature = "kvm-portal", feature = "notifications"))]
    #[test]
    fn a_pop_up_says_that_the_mouse_is_stuck() {
        use crate::kvm::edge_portal::tests::{ready, soon, takes, try_all};
        use std::sync::atomic::{AtomicU32, Ordering};
        static SAID: AtomicU32 = AtomicU32::new(0);
        try_all(async {
            let (desk, mut portal) = ready("46.0").await;
            takes(&desk, &mut portal, 1).await;
            let mut c = WaylandCapture::with(Inner::Portal(Box::new(portal)), None);
            c.say_stuck = || SAID.store(1, Ordering::Relaxed);
            desk.stuck(true);
            c.release().await;
            assert!(matches!(soon(c.next()).await, Captured::Closed(_)));
            assert_eq!(SAID.load(Ordering::Relaxed), 1);
        });
    }

    #[test]
    fn a_repair_that_does_not_see_its_own_press_ends_later() {
        let now = Instant::now();
        let mut repair = Repair::new(LEFT, true, now);
        assert_eq!(repair.until, now + OWN_PRESS);
        assert_eq!(repair.on(Seen::Time, repair.until), Todo::GiveBack);
        assert_eq!(repair.on(Seen::Time, repair.until), Todo::LetGo);
    }

    #[test]
    fn the_press_of_a_repair_stays_ours_and_only_the_release_goes_home() {
        let now = Instant::now();
        let mut repair = Repair::new(0x110, true, now);
        assert_eq!(repair.on(Seen::Press(0x111), now), Todo::Nothing);
        assert_eq!(repair.on(Seen::Press(0x110), now), Todo::GiveBack);
        assert_eq!(repair.on(Seen::Time, now), Todo::LetGo);
    }

    #[test]
    fn an_edge_that_does_not_take_the_input_is_tried_for_a_fifth_of_a_second() {
        let start = Instant::now();
        let mut repair = Repair::new(0x110, false, start);
        for px in [4.0, 8.0, 16.0, 32.0, 64.0] {
            assert_eq!(repair.on(Seen::Time, repair.until), Todo::TakeAgain(px));
        }
        assert_eq!(repair.until, start + Duration::from_millis(195));
        assert_eq!(repair.on(Seen::Time, repair.until), Todo::GiveUp);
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

        // But not for ever.
        let end = now + GIVE_BACK;
        let mut repair = Repair::new(0x110, true, now);
        repair.on(Seen::Press(0x110), now);
        assert_eq!(repair.on(Seen::Begin, end), Todo::GiveBack);
        assert_eq!(repair.until, end);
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

    #[cfg(feature = "drag")]
    mod drags {
        use super::*;

        fn files(_: Option<Edge>) -> Answer {
            Box::pin(async { Ok(Home::Files) })
        }

        fn silent(_: Option<Edge>) -> Answer {
            Box::pin(async { Err("no answer".to_owned()) })
        }

        fn key(key: u32) -> Event {
            let (time, state) = (0, 1);
            Event::Keyboard(KeyboardEvent::Key { time, key, state })
        }

        fn modifiers(depressed: u32) -> Event {
            Event::Keyboard(KeyboardEvent::Modifiers {
                depressed,
                latched: 0,
                locked: 0,
                group: 0,
            })
        }

        fn out(dx: f64) -> Event {
            let (time, dy) = (0, 0.0);
            Event::Pointer(PointerEvent::Motion { time, dx, dy })
        }

        use crate::kvm::capture::Capture;

        type Ended = oneshot::Receiver<Result<(), Reason>>;

        impl WaylandCapture {
            /// Files are dragged at the right edge, and may cross there.
            async fn at_edge() -> Self {
                let mut c = gnome(files).await;
                c.drag.is_possible = true;
                c.watch.drags.push(Edge::Right);
                assert_eq!(c.begin(Edge::Right).await, None);
                c.settles().await;
                c
            }

            /// All that is known already is worked off.
            async fn settles(&mut self) -> Option<Captured> {
                let next = tokio::time::timeout(Duration::from_millis(20), self.next());
                next.await.ok()
            }

            async fn end(&mut self) -> (Arc<AtomicBool>, Ended) {
                let (is_over, (done, ended)) = (Arc::default(), oneshot::channel());
                let end = (Arc::clone(&is_over), done);
                self.drag.ends.0.send(end).expect("open");
                self.settles().await;
                (is_over, ended)
            }
        }

        fn why(mut ended: Ended) -> Option<&'static str> {
            let ended = ended.try_recv().expect("it has not ended");
            ended.expect_err("it may cross").why
        }

        #[cfg(feature = "kvm-portal")]
        #[test]
        fn escape_goes_out_only_when_gnome_has_the_input_again() {
            use crate::kvm::edge_portal::tests::{ready, soon, try_all};
            try_all(async {
                let (desk, portal) = ready("50.1").await;
                let mut c = WaylandCapture::with(Inner::Portal(Box::new(portal)), Some(files));
                assert!(c.drag.is_possible, "it can give back far enough inside");
                c.watch.open.push(Edge::Right);
                c.watch.drags.push(Edge::Right);
                c.is_pushed();
                desk.says("Activated", 1, (1920.0, 300.0)).await;
                desk.sends(Some(1), &[]);
                let asked = async {
                    while !c.held.button {
                        c.settles().await;
                    }
                };
                soon(asked).await;
                desk.stuck(true);
                let (_, ended) = c.end().await;
                assert_eq!(
                    c.settles().await,
                    None,
                    "the answer of the portal is not enough"
                );
                desk.stops();
                assert_eq!(soon(c.next()).await, Captured::Escape);
                let far_inside = Some((1720.0, 300.0));
                assert_eq!(desk.given_back(), far_inside, "the hand still pushes");
                drop(ended);
            });
        }

        #[tokio::test]
        async fn files_push_like_the_bare_pointer_and_cross_without_their_drag() {
            let mut c = WaylandCapture::at_edge().await;
            let Some(Captured::Push {
                outward,
                position,
                held,
                ..
            }) = c.push(Edge::Right, out(3.0)).await
            else {
                panic!("no push");
            };
            assert!(held.button && position.is_some() && outward == 3.0);
            let (_is_over, mut ended) = c.end().await;
            assert_eq!(c.mode, Mode::Free, "home has the input");
            assert_eq!(c.drag(DragSeen::Home).await, Some(Captured::Escape));
            assert_eq!(c.settles().await, None);
            assert!(ended.try_recv().is_err(), "it is still dragged");
            c.ask = Some(free);
            let back = Captured::TakeAgain(Edge::Right, x_drag::BACK);
            assert_eq!(c.settles().await, Some(back), "to where the hand is");
            assert!(ended.try_recv().is_err(), "the pointer is not at the edge");
            assert_eq!(c.begin(Edge::Right).await, None);
            assert!(c.start().is_err(), "nobody has answered");
            assert_eq!(c.settles().await, None);
            assert_eq!(ended.try_recv(), Ok(Ok(())));
            assert!(matches!(
                c.push(Edge::Right, out(3.0)).await,
                Some(Captured::Push { held, .. }) if held.button
            ));
            assert_eq!(c.start(), Ok(()));
            // Home does not hold it any more: this is the drop.
            assert_eq!(c.button(&button(LEFT, 0)).await, None);
            c.mode = Mode::Free;
            c.release().await;
            c.free_until = None;
            assert!(c.may_cross().await);
            assert!(c.pressed.is_empty(), "only with files");
        }

        #[tokio::test]
        async fn only_where_files_may_cross() {
            for case in ["another edge", "another desktop"] {
                let mut c = gnome(files).await;
                c.drag.is_possible = case == "another edge";
                let edge = if c.drag.is_possible {
                    Edge::Left
                } else {
                    Edge::Right
                };
                c.watch.drags.push(edge);
                assert_eq!(c.begin(Edge::Right).await, None);
                let push = c.settles().await;
                assert_eq!(push, Some(held_push(Edge::Right)), "{case}");
                // The pushes before it do not count either.
                assert!(matches!(push, Some(Captured::Push { outward, .. }) if outward < 0.0));
            }
        }

        #[tokio::test]
        async fn what_ends_the_push_ends_nothing_at_home() {
            for case in ["over", "away", "let go", "a new push"] {
                let mut c = WaylandCapture::at_edge().await;
                match case {
                    "away" => c.release().await,
                    "let go" => {
                        let missed = c.button(&button(LEFT, 0)).await;
                        assert_eq!(missed, Some(Captured::MissedRelease(LEFT)));
                    }
                    "a new push" => {
                        c.release().await;
                        c.ask = Some(|_| Box::pin(std::future::pending()));
                        c.begin(Edge::Right).await;
                    }
                    _ => {}
                }
                let (is_over, (done, mut ended)) =
                    (AtomicBool::new(case == "over"), oneshot::channel());
                c.on_drag_event(Some((Arc::new(is_over), done))).await;
                assert!(matches!(ended.try_recv(), Ok(Err(_))), "{case}");
                assert!(c.drag.ending.is_none(), "{case}: no Escape");
            }
        }

        /// The disk of the first files sleeps. Meanwhile the hand rests, and something else is dragged.
        #[tokio::test]
        async fn a_late_answer_ends_no_other_drag() {
            use std::cell::Cell;
            use std::rc::Rc;

            use crate::kvm::carry::Carry;

            let list = |name: &str| {
                let list = format!("file:///{name}\r\n").into_bytes();
                async { Ok(list) }
            };
            let home = || async { Ok(Home::Files) };
            for edge in [Edge::Right, Edge::Top] {
                for case in [
                    "rest",
                    "pulled back",
                    "let go",
                    "the button",
                    "another push",
                ] {
                    let (mut c, mut carry) = (WaylandCapture::at_edge().await, Carry::default());
                    c.watch.open.push(Edge::Top);
                    c.watch.drags.push(Edge::Top);
                    let (wakes, sleeps) = oneshot::channel::<()>();
                    let sleeps = Cell::new(Some(sleeps));
                    let slow: Files = Rc::new(move |_, _, _| {
                        let sleeps = sleeps.take().expect("one question");
                        Box::pin(async {
                            let _ = sleeps.await;
                            Ok(())
                        })
                    });
                    let is_over = carry.ask(Edge::Right, Some(0.5)).expect("asked");
                    let has_ended = Arc::clone(&is_over);
                    let device = "peer".to_owned();
                    let mut first = c.take_from(list("a"), home(), Ok(slow), device, is_over);
                    let waits = tokio::time::timeout(Duration::from_millis(5), &mut first);
                    waits.await.expect_err("the disk sleeps");
                    match case {
                        "rest" => {
                            c.mode = Mode::Pushing(Edge::Right, Instant::now());
                            assert_eq!(c.settles().await, None);
                            assert_eq!(c.mode, Mode::Free);
                        }
                        "pulled back" => {
                            let back = c.push(Edge::Right, out(-1.0)).await;
                            let Some(Captured::Push { position, .. }) = back else {
                                panic!("no push");
                            };
                            assert_eq!(position, None, "the daemon lets go then");
                            c.release().await;
                        }
                        "let go" => c.release().await,
                        "the button" => {
                            let missed = c.button(&button(LEFT, 0)).await;
                            assert_eq!(missed, Some(Captured::MissedRelease(LEFT)));
                            c.cannot_repair().await;
                        }
                        _ => {}
                    }
                    let has_ended = || has_ended.load(Ordering::Relaxed);
                    assert_eq!(has_ended(), case != "another push", "{case}");
                    // The second drag, before the first answer is there.
                    assert_eq!(c.begin(edge).await, None);
                    c.settles().await;
                    assert!(c.held.button, "files at the edge");
                    assert!(has_ended(), "{case}");
                    carry.moved(edge, Some(0.5), true);
                    let _ = wakes.send(());
                    let both = async { tokio::join!(first, c.settles()) };
                    let both = tokio::time::timeout(Duration::from_secs(5), both).await;
                    let (answer, _) = both.expect("the second drag is ended now");
                    assert!(answer.is_err(), "{edge:?} {case}");
                    assert!(c.drag.ending.is_none(), "{edge:?} {case}: no Escape");
                    assert!(matches!(c.mode, Mode::Pushing(..)), "it still pushes");
                    assert!(carry.answered().is_none(), "{edge:?} {case}");

                    // And it gets an answer of its own.
                    let fast: Files = Rc::new(|_, _, _| Box::pin(std::future::ready(Ok(()))));
                    let is_over = carry.ask(edge, Some(0.5)).expect("asked");
                    let device = "peer".to_owned();
                    let mut second = c.take_from(list("b"), home(), Ok(fast), device, is_over);
                    let both = async { tokio::join!(&mut second, c.settles()) };
                    let both = tokio::time::timeout(Duration::from_millis(50), both);
                    both.await.expect_err("it waits for the end of the drag");
                    assert!(c.drag.ending.is_some(), "{edge:?} {case}");
                    c.drag(DragSeen::Home).await;
                    c.ask = Some(free);
                    c.settles().await;
                    c.begin(edge).await;
                    let (answer, _) = tokio::join!(second, c.settles());
                    assert_eq!(answer, Ok((vec!["/b".to_owned()], 0)));
                    assert!(carry.answered().is_some());
                }
            }
        }

        /// Nobody can say whether the hand still wants it, but their drag has got its Escape.
        #[tokio::test]
        async fn who_pulls_back_at_the_end_changes_nothing() {
            let mut c = WaylandCapture::at_edge().await;
            let (_is_over, _ended) = c.end().await;
            c.drag(DragSeen::Home).await;
            c.begin(Edge::Right).await;
            assert!(matches!(
                c.push(Edge::Right, out(-1.0)).await,
                Some(Captured::Push { position, .. }) if position.is_some()
            ));
        }

        #[tokio::test]
        async fn with_a_key_held_it_goes_on_at_home() {
            for bits in [1, 4, 8, 64] {
                let mut c = WaylandCapture::at_edge().await;
                c.push(Edge::Right, modifiers(bits)).await;
                let (_is_over, ended) = c.end().await;
                assert_eq!(why(ended), Some("drag_keys"), "{bits}");
                assert!(c.drag.ending.is_none());
            }
            // Caps Lock and Num Lock are no such keys.
            let mut c = WaylandCapture::at_edge().await;
            c.push(Edge::Right, modifiers(2 | 16)).await;
            let _ended = c.end().await;
            assert!(c.drag.ending.is_some());
        }

        #[tokio::test]
        async fn an_escape_that_comes_to_us_or_does_not_help_keeps_the_pointer_here() {
            for case in ["to us", "files", "no answer"] {
                let mut c = WaylandCapture::at_edge().await;
                let (_is_over, mut ended) = c.end().await;
                c.drag(DragSeen::Home).await;
                if case == "to us" {
                    c.begin(Edge::Right).await;
                    c.push(Edge::Right, key(KEY_ESC.into())).await;
                } else {
                    c.ask = Some(if case == "files" { files } else { silent });
                    let reason = tokio::time::timeout(Duration::from_secs(20), async {
                        while ended.is_empty() {
                            assert_eq!(c.settles().await, None);
                        }
                    });
                    reason.await.expect("a limit");
                }
                let reason = ended.try_recv().expect("the end").expect_err("a refusal");
                assert_eq!(reason.why, Some("drag_no_end"), "{case}");
                assert_eq!(c.mode, Mode::Free, "{case}");
                assert!(c.drag.ending.is_none(), "{case}");
            }
        }

        #[tokio::test]
        async fn a_button_that_is_let_go_on_the_way_sends_nothing() {
            // It came to us just before home got the input: the drag there still gets its Escape.
            let mut c = WaylandCapture::at_edge().await;
            let (_is_over, ended) = c.end().await;
            assert_eq!(c.button(&button(LEFT, 0)).await, None);
            assert_eq!(c.drag(DragSeen::Home).await, Some(Captured::Escape));
            c.ask = Some(free);
            c.settles().await;
            c.begin(Edge::Right).await;
            assert_eq!(why(ended), None);

            // At the edge again.
            let mut c = WaylandCapture::at_edge().await;
            let (_is_over, ended) = c.end().await;
            c.drag(DragSeen::Home).await;
            c.begin(Edge::Right).await;
            let missed = c.button(&button(LEFT, 0)).await;
            assert_eq!(missed, Some(Captured::MissedRelease(LEFT)));
            assert_eq!(why(ended), None, "they did it themselves");
            assert!(c.drag.ending.is_none());
            assert!(!Capture::Wayland(Box::new(c)).still_held(0));
            let c = Capture::Wayland(Box::new(WaylandCapture::at_edge().await));
            assert!(c.still_held(0) && !c.still_held(1));
        }

        #[tokio::test]
        async fn a_capture_that_closes_ends_it() {
            let mut c = WaylandCapture::at_edge().await;
            let (_is_over, ended) = c.end().await;
            c.close().await;
            assert!(ended.await.is_err());
        }
    }
}
