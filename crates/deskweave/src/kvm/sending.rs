// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: linux/kvm.js, linux-helper/src/capture.c

//! The part of the [`KvmManager`] that watches the edges: at home it leads the pointer to a
//! neighbour and drives it, and while driven it leads the pointer back.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use log::{debug, info};
use serde_json::Value;

use super::capture::{Capture, Captured, Watch};
#[cfg(feature = "drag")]
use super::carry::{self, Carry, Taken};
use super::crossing::{
    ARRIVAL_INWARD_PX, CORNER_DWELL, CrossModifier, Crossing, DWELL, Held, RESISTANCE_PX, Step,
    outward,
};
use super::drive::{Drive, Out};
use super::keys::{Hotkey, KEY_ESC, KEY_SCROLL_LOCK, Keys, LocalMouse};
use super::lane::{EventKind, LaneBody};
use super::receiver::{EDGES, Edge, InjectOp};
use super::{KvmCtl, KvmManager, bind_lane_socket, body_u32};
use crate::devices::LinkMsg;
use crate::features::Reason;
use crate::identity::KvmConfig;
use crate::json::json;
use crate::packet::{self, Packet};

/// How long another computer cannot come back after somebody used this one, and how long this one
/// remembers its own mouse and keys if it comes back by itself.
const TAKEN_BACK: Duration = Duration::from_secs(1);
/// Who comes in again so soon after it had to wait, and is sent home by the hand here again, waits twice as long.
const SOON: Duration = Duration::from_secs(10);
/// But only if it came in against the hand: then the hand wins after 0.3 to 0.6 s. After a longer visit somebody works at both
/// computers and changes from one mouse to the other.
const SHORT_VISIT: Duration = Duration::from_secs(2);
/// Long enough to work here in peace, short enough that nobody has to look for a switch.
const LONGEST_WAIT: Duration = Duration::from_secs(30);
/// How long home may take to have the input again before the backend closes.
const GOES_HOME: Duration = Duration::from_millis(250);
/// The words for why a computer cannot be driven now: `why` in `return`.
const WHY_NOT: [&str; 3] = ["raised", "locked", "remote"];
/// Behind such a word in `lastEnd`, if it is about this computer and not about the other one.
const HERE: &str = "_here";

fn starting() -> Reason {
    Reason::new("portal_asks", "starting; the desktop may be asking")
}

fn stopped() -> Reason {
    let text = "the desktop ended it, or somebody stopped it here; after a lock it comes back by itself; else allow control again";
    Reason::new("control_stopped", text)
}

/// This computer drives `device`.
pub(super) struct Driving {
    device: String,
    /// The edge the pointer left through, and where along it.
    edge: Edge,
    position: f64,
    lane_addr: Option<SocketAddr>,
    /// It has no mouse, so its pointer may be invisible.
    no_mouse: bool,
    /// What a step here is divided by. It changes only with the next crossing.
    scale: f64,
    drive: Drive,
}

/// Another computer drives this one.
struct Driven {
    device: String,
    since: Instant,
    crossing: Crossing,
    /// How far the pointer is from the edge back, once it has touched it and while it is near
    /// (Wayland, where only the first touch is reported).
    from_edge: Option<f64>,
    /// And where along that edge it was.
    place: Option<f64>,
    /// Its user pressed Scroll Lock: the pointer stays here.
    locked: bool,
    /// By how much it has divided its steps. The way home is counted without that: it is as long for the hand as with a
    /// Weave that does not divide.
    hand: f64,
    mouse: LocalMouse,
    keys: Keys,
}

pub(super) struct Sending {
    /// The settings, `receive` aside.
    pub(super) config: KvmConfig,
    pub(super) capture: Capture,
    /// The button that [`KvmManager::missed_release`] has pressed here, and must let go.
    pressed: Option<u16>,
    /// What waits until home has the input: see [`Capture::is_away`].
    pub(super) waiting: Vec<InjectOp>,
    pub(super) opening: bool,
    /// The next one is not opened before this.
    pub(super) open_at: Option<Instant>,
    /// It could not be opened, or stopped working. Only new settings try again: on GNOME and KDE
    /// each try asks the user.
    pub(super) failed: bool,
    /// The new settings are only a place that follows the other computer. That is no new try.
    pub(super) follows: bool,
    /// It ended here, and only allowing it again, or an unlocked screen, begins another one.
    pub(super) stopped: bool,
    /// On a Mac and on Windows nobody is asked, so it tries again by itself, but not before this.
    #[cfg(any(target_os = "macos", windows, test))]
    try_at: Option<Instant>,
    watch: Watch,
    crossing: Crossing,
    locked: bool,
    /// [`Held::caps_lock`] at the last push.
    caps_lock: Option<bool>,
    /// [`Held::scroll_lock`] at the last push, if the system tells it.
    scroll_lock: bool,
    driving: Option<Driving>,
    driven: Option<Driven>,
    /// The session that `driven` was before, and when it ended.
    ended: Option<(Driven, Instant)>,
    back: Option<Edge>,
    /// Why the last driving ended, if the user may not know it: for the window.
    last_end: Value,
    /// When the user of this computer last took it back from another one.
    taken_back: Option<Instant>,
    /// The computers that a hand here has sent home: until when each has to wait, and how long that is.
    waits: Vec<(String, Instant, Duration)>,
    #[cfg(feature = "drag")]
    carry: Carry,
}

impl Sending {
    pub fn new() -> Self {
        Self {
            config: KvmConfig::default(),
            capture: Capture::none("send off"),
            pressed: None,
            waiting: Vec::new(),
            opening: false,
            open_at: None,
            failed: false,
            follows: false,
            stopped: false,
            #[cfg(any(target_os = "macos", windows, test))]
            try_at: None,
            watch: Watch::default(),
            crossing: Crossing::new(CrossModifier::None),
            locked: false,
            caps_lock: None,
            scroll_lock: false,
            driving: None,
            driven: None,
            ended: None,
            back: None,
            last_end: Value::Null,
            taken_back: None,
            waits: Vec::new(),
            #[cfg(feature = "drag")]
            carry: Carry::default(),
        }
    }

    /// When to open. A desktop that changes all the time gets one opening in this time.
    fn next_opening(&mut self, now: Instant) -> Instant {
        let at = self.open_at.map_or(now, |at| at.max(now));
        self.open_at = Some(at + Duration::from_secs(1));
        at
    }

    /// A capture that failed is tried again, at most once in this time.
    #[cfg(any(target_os = "macos", windows, test))]
    pub(super) fn may_try(&mut self, now: Instant) -> bool {
        const TRY_AGAIN: Duration = Duration::from_secs(2);
        let may = self.failed && self.try_at.is_none_or(|at| now >= at);
        if may {
            self.failed = false;
            self.try_at = Some(now + TRY_AGAIN);
        }
        may
    }

    pub fn is_driving(&self) -> bool {
        self.driving.is_some()
    }

    pub fn deadline(&self) -> Option<Instant> {
        let deadline = self.driving.as_ref().map(|d| d.drive.deadline());
        #[cfg(any(windows, test))]
        let deadline = deadline.or_else(|| {
            let try_at = || self.try_at.unwrap_or_else(Instant::now);
            self.has_hung().then(try_at)
        });
        deadline
    }

    /// The thread of the capture hung. Nobody tells when that is over, so it is tried again and again.
    #[cfg(any(windows, test))]
    pub(super) fn has_hung(&self) -> bool {
        let is_it = |reason: &Reason| reason.why == Some("mouse_hung");
        self.failed && self.capture.reason().is_some_and(is_it)
    }

    pub(super) fn neighbour(&self, edge: Edge) -> Option<&String> {
        self.config.neighbours.get(edge.name())
    }

    /// Nothing is typed after the end, but no key stays pressed.
    pub fn forget_waiting(&mut self) {
        self.waiting.retain(|op| op.lets_go());
    }

    pub fn was_taken_back(&self, now: Instant) -> bool {
        let at = self.taken_back;
        at.is_some_and(|at| now.saturating_duration_since(at) < TAKEN_BACK)
    }

    /// `device` cannot come in now, because this computer is in use: what the `return` says.
    pub fn refuses(&self, device: &str, now: Instant) -> Option<Value> {
        if self.was_taken_back(now) {
            return Some(json!({}));
        }
        let (_, until, _) = self.waits.iter().find(|(who, ..)| who == device)?;
        (now < *until).then(|| json!({ "why": "not_now" }))
    }

    /// A hand here ends the visit. Nothing has to know whether it still moves: on Wayland nobody tells.
    fn hand_won(&mut self, now: Instant) {
        let Some(driven) = &self.driven else {
            return;
        };
        self.waits.retain(|(_, until, _)| now < *until + SOON);
        let guest = &driven.device;
        let last = self.waits.iter().position(|(who, ..)| who == guest);
        let last = last.map(|at| self.waits.swap_remove(at).2);
        let last = last.filter(|_| now.saturating_duration_since(driven.since) < SHORT_VISIT);
        let wait = last.map_or(TAKEN_BACK, |wait| LONGEST_WAIT.min(2 * wait));
        self.waits.push((guest.clone(), now + wait, wait));
    }

    pub(super) fn placed(&self) -> impl Iterator<Item = Edge> {
        let send = self.config.send;
        let placed = move |edge: &Edge| send && self.neighbour(*edge).is_some();
        EDGES.into_iter().filter(placed)
    }
}

impl KvmManager {
    /// Takes over new settings for sending.
    pub(super) async fn configure_sending(&mut self, config: KvmConfig) {
        if let Some(d) = &self.sending.driving {
            let stays = config.neighbours.get(d.edge.name()) == Some(&d.device);
            if !config.send {
                self.go_home("sending is off", None).await;
            } else if !stays {
                self.go_home("the neighbour was moved", None).await;
            }
        }
        let modifier = Value::String(config.cross_modifier.clone());
        let modifier = serde_json::from_value(modifier).unwrap_or_else(|_| {
            log::warn!("kvm: unknown crossModifier {:?}", config.cross_modifier);
            CrossModifier::None
        });
        // Turned on again: that the keys once ended it is over.
        if config.send && !self.sending.config.send {
            if self.sending.last_end["why"] == "emergency" {
                self.sending.last_end = Value::Null;
            }
            #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
            self.again.counts_anew();
        }
        if config != self.sending.config {
            self.sending.crossing = Crossing::new(modifier);
        }
        self.sending.config = config;
        // A capture that failed is tried again.
        self.sending.failed &= self.sending.follows;
        self.sending.watch = Watch::default();
        self.update_capture().await;
    }

    /// Opens, closes or changes the capture to fit the present state.
    pub(super) async fn update_capture(&mut self) {
        if !self.receive
            || (self.sending.driven.is_none() && !self.sending.capture.keeps_back_edge())
        {
            self.sending.back = None;
        }
        let placed: Vec<Edge> = self.sending.placed().collect();
        let connected = |edge: &Edge| {
            let device = self.sending.neighbour(*edge);
            let peer = device.and_then(|device| self.peers.get(device));
            peer.is_some_and(|peer| peer.ways.takes_enter)
        };
        // While driving, somebody may need the capture to come home.
        let free = self.sending.driving.is_none() && self.sending.driven.is_none();
        let open: Vec<Edge> = placed.iter().copied().filter(connected).collect();
        #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
        let is_here = !open.is_empty()
            || self.sending.back.is_some()
                && self.peers.values().any(super::PeerState::may_control);
        let hand = open.iter().copied().chain(self.sending.back);
        let hand = hand.filter(|_| self.sending.driven.is_some()).collect();
        let open: Vec<Edge> = open.into_iter().filter(|_| free).collect();
        let may_drag = |edge: &Edge| {
            let device = self.sending.neighbour(*edge);
            device.is_some_and(|device| self.sending.config.drags.contains(device))
        };
        let drags: Vec<Edge> = open.iter().copied().filter(may_drag).collect();
        let watch = Watch {
            open,
            drags,
            placed,
            back: self.sending.back,
            driven: self.sending.driven.is_some(),
            hand,
            needs_key: self.sending.crossing.needs_key(),
        };
        #[cfg(feature = "drag")]
        if watch != self.sending.watch {
            self.sending.carry.looks_anew();
        }
        let is_needed = !watch.placed.is_empty() || watch.back.is_some();
        if !is_needed || self.sending.stopped {
            let reason = match self.sending.config.send {
                _ if is_needed => stopped(),
                true => "no neighbour is placed".into(),
                false => "send off".into(),
            };
            self.close_capture(reason).await;
            return;
        }
        #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
        if !self.holds_capture(is_here).await {
            return;
        }
        if !self.sending.capture.is_open() {
            if !self.sending.opening && !self.sending.failed {
                self.sending.opening = true;
                self.sending.capture = Capture::none(starting());
                self.mark();
                let ctl_tx = self.ctl_tx.clone();
                let at = self.sending.next_opening(Instant::now());
                crate::task::spawn(async move {
                    tokio::time::sleep_until(at.into()).await;
                    let _ = ctl_tx.send(KvmCtl::CaptureOpened(Capture::open().await));
                });
            }
            return;
        }
        if watch != self.sending.watch {
            let result = self.sending.capture.watch(&watch);
            self.sending.watch = watch;
            if let Err(e) = result {
                let _ = self.ctl_tx.send(KvmCtl::CaptureFailed(e));
            }
        }
    }

    pub(super) async fn on_capture_opened(&mut self, capture: Capture) {
        self.sending.opening = false;
        self.sending.failed = !capture.is_open();
        #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
        if capture
            .reason()
            .is_some_and(|r| r.why == Some(super::again::LOCKED))
        {
            self.wait_for_capture(false);
        }
        #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
        if let Some(reason) = capture.reason().cloned() {
            self.capture_again(&reason, Instant::now());
        }
        self.sending.capture = capture;
        self.mark();
        self.sending.watch = Watch::default();
        // Closes it again if it is not wanted any more.
        self.update_capture().await;
    }

    pub(super) async fn close_capture(&mut self, reason: Reason) {
        // Nobody is left to say that the window has gone.
        self.forget_cover();
        let closed = Capture::none(reason);
        let capture = std::mem::replace(&mut self.sending.capture, closed);
        // Also called for each device that comes and goes while no neighbour is placed.
        if capture.is_open() || capture.reason() != self.sending.capture.reason() {
            self.mark();
        }
        self.sending.watch = Watch::default();
        #[cfg(feature = "drag")]
        self.sending.carry.looks_anew();
        capture.close().await;
        self.give_release().await;
        // That can take seconds.
        self.sending.forget_waiting();
        self.apply_waiting().await;
    }

    pub(super) async fn capture_failed(&mut self, reason: Reason) {
        let (text, gave_up) = (&reason.text, self.sending.capture.gave_up());
        let hint = match gave_up {
            true => "",
            false => "; to retry, allow control again",
        };
        log::warn!("kvm: input capture stopped working: {text}{hint}");
        // It has the same display, and would wait for it as long once more.
        #[cfg(target_os = "linux")]
        if let super::Backend::X11(backend) = &self.backend
            && gave_up
        {
            backend.give_up();
        }
        self.sending.failed = true;
        self.remember_end("lost");
        self.go_home("the input capture ended", None).await;
        #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
        self.capture_again(&reason, Instant::now());
        self.close_capture(reason).await;
        if gave_up {
            // Opening waits until the display goes on.
            self.sending.failed = false;
            self.update_capture().await;
            #[cfg(target_os = "linux")]
            if matches!(&self.backend, super::Backend::X11(b) if b.gave_up()) {
                self.open_again().await;
            }
        }
    }

    pub async fn next_captured(&mut self) -> Captured {
        tokio::select! {
            captured = self.sending.capture.next() => captured,
            captured = self.backend.next_here() => captured,
        }
    }

    pub async fn on_captured(&mut self, captured: Captured, now: Instant) {
        match captured {
            Captured::Closed(reason) => self.capture_failed(reason).await,
            Captured::Anew => {
                let reason = "the screens or the edges have changed";
                self.go_home(reason, None).await;
                self.close_capture(reason.into()).await;
                self.update_capture().await;
            }
            #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
            Captured::Ended => {
                self.go_home("the desktop ended the input capture", None)
                    .await;
                self.wait_for_capture(true);
                self.update_capture().await;
            }
            Captured::Lost(reason) => {
                self.remember_end(reason.why.unwrap_or("lost"));
                self.go_home(&reason.text, None).await;
            }
            Captured::Hindered(reason) => self.stop_driven(&reason).await,
            Captured::BackendEnded(e) => self.backend_ended(&e).await,
            Captured::Push {
                edge,
                outward,
                position,
                corner,
                held,
            } => {
                if self.sending.driven.is_some() && self.sending.capture.is_wayland() {
                    self.on_hand_push(edge, outward, position, held, now).await;
                } else if self.sending.driven.is_some() {
                    // As it came in.
                    let outward = outward / self.backend.scale();
                    self.on_push_back(edge, outward, position, held, now).await;
                } else if self.sending.driving.is_none() {
                    let dwell = if corner { CORNER_DWELL } else { DWELL };
                    self.on_push(edge, outward, position, dwell, held, now)
                        .await;
                }
            }
            Captured::AtBackEdge(place) => {
                if let Some(driven) = &mut self.sending.driven {
                    (driven.from_edge, driven.place) = (Some(0.0), place);
                }
            }
            Captured::Motion { dx, dy } => {
                if let Some(d) = &mut self.sending.driving {
                    let out = d.drive.motion(dx / d.scale, dy / d.scale, now);
                    self.send(out).await;
                } else if let Some(driven) = &mut self.sending.driven
                    && driven.mouse.moved(dx, dy, now)
                {
                    self.take_back("the mouse here was moved", now).await;
                    self.sending.capture.let_go();
                }
            }
            Captured::Event(kind) => self.on_input(kind, now).await,
            Captured::MissedRelease(code) => self.missed_release(code).await,
            Captured::GiveRelease(_) => self.give_release().await,
            Captured::Swallowed(op) => self.send_again(op).await,
            Captured::Home => {}
            #[cfg(target_os = "linux")]
            Captured::Uncovered => self.forget_cover(),
            Captured::TakeAgain(edge, px) => {
                let (dx, dy) = match edge {
                    Edge::Left => (-px, 0.0),
                    Edge::Right => (px, 0.0),
                    Edge::Top => (0.0, -px),
                    Edge::Bottom => (0.0, px),
                };
                self.apply_now(&[InjectOp::Move { dx, dy }]).await;
            }
            Captured::Escape => {
                let key = |pressed| InjectOp::Key {
                    code: KEY_ESC,
                    pressed,
                };
                self.apply_now(&[key(true), key(false)]).await;
            }
        }
        // Not only at `Captured::Home`: if a hand pushes on, it may be away again by then.
        if !self.sending.capture.is_away() {
            self.apply_waiting().await;
        }
    }

    /// The user held something at home, a window or a selection, and has let it go now. So the
    /// pointer goes back to it. Without the right to inject, it hangs there until the next click.
    async fn missed_release(&mut self, code: u16) {
        debug!("kvm: a button was let go that home still holds");
        let pressed = true;
        self.apply_now(&[InjectOp::Button { code, pressed }]).await;
        if self.backend.reason().is_some() {
            debug!("kvm: home cannot be told");
            self.sending.capture.cannot_repair();
        } else {
            self.sending.pressed = Some(code);
        }
        for edge in EDGES {
            self.sending.crossing.left(edge);
        }
        self.go_home("a button was held", None).await;
    }

    /// Lets go what [`Self::missed_release`] has pressed, also if the capture ends in between.
    pub(super) async fn give_release(&mut self) {
        if let Some(code) = self.sending.pressed.take() {
            let pressed = false;
            // Not `apply_now`, which may end the capture, too. If it fails, the next input tells.
            let op = InjectOp::Button { code, pressed };
            if let Err(e) = self.backend.apply(op) {
                debug!("kvm: the button is not let go: {e}");
            }
        }
    }

    /// The other computer sent this key or button when the input had just become ours, and we did not know it yet.
    /// A second release alone does nothing on GNOME, so the opposite goes first. That comes here, too,
    /// and is no news. A key that a hand here lets go now gets home in the same way.
    async fn send_again(&mut self, op: InjectOp) {
        let mut first = op;
        if let InjectOp::Key { pressed, .. } | InjectOp::Button { pressed, .. } = &mut first {
            *pressed = !*pressed;
        }
        if self.peers.values().any(|p| p.receiver.holds(op)) != op.lets_go() {
            self.apply_now(&[first]).await;
            self.sending.waiting.push(op);
        }
    }

    /// The backend is about to close. What the other computer held must be let go before that, so home gets the
    /// input back first, if it takes it soon.
    pub(super) async fn lets_go_at_home(&mut self) {
        self.sending.forget_waiting();
        if self.sending.waiting.is_empty() && self.sending.driven.is_none() {
            return;
        }
        let end = tokio::time::Instant::now() + GOES_HOME;
        if self.sending.capture.is_away() {
            self.sending.capture.let_go();
        }
        while self.sending.capture.is_away() {
            let next = tokio::time::timeout_at(end, self.sending.capture.next());
            let Ok(captured) = next.await else { break };
            self.on_captured(captured, Instant::now()).await;
        }
        self.apply_waiting().await;
    }

    pub(super) async fn apply_waiting(&mut self) {
        if !self.sending.waiting.is_empty() {
            self.sending.capture.injected();
        }
        for op in std::mem::take(&mut self.sending.waiting) {
            // As in `give_release`.
            if let Err(e) = self.backend.apply(op) {
                debug!("kvm: what waited gets lost: {e}");
                return;
            }
        }
    }

    async fn on_input(&mut self, kind: EventKind, now: Instant) {
        #[cfg(feature = "drag")]
        if self.is_for_the_drag(kind) {
            return;
        }
        let mut hotkey = None;
        if let Some(d) = &mut self.sending.driving {
            let out = match kind {
                EventKind::Key { code, pressed } => {
                    let (out, found) = d.drive.key(code, pressed, now);
                    hotkey = found;
                    out
                }
                EventKind::Button { code, pressed } => d.drive.button(code, pressed, now),
                scroll => d.drive.scroll(scroll, now),
            };
            self.send(out).await;
        } else if let Some(driven) = &mut self.sending.driven {
            // TwinDesk lets a key typed here go to the program here, and only the chord is ours.
            if let EventKind::Key { code, pressed } = kind {
                if driven.keys.key(code, pressed, now).1 == Some(Hotkey::Emergency) {
                    self.take_back("the emergency keys were pressed here", now)
                        .await;
                }
            } else if driven.mouse.clicked(now) {
                self.take_back("the mouse here was used", now).await;
            }
            return;
        } else if matches!(kind, EventKind::Key { code, .. } if code == KEY_SCROLL_LOCK) {
            // Another one was typed here while this computer was controlled.
            hotkey = Some(Hotkey::Lock);
        }

        match hotkey {
            Some(Hotkey::Home) => self.go_home("Right Alt was pressed twice", None).await,
            Some(Hotkey::Emergency) => {
                self.remember_end("emergency");
                self.go_home("the emergency keys were pressed", None).await;
                let mut config = self.sending.config.clone();
                config.send = false;
                self.configure_sending(config).await;
                self.emergency.notify_one();
            }
            Some(Hotkey::Lock) => {
                self.sending.locked = !self.sending.locked;
                let on = self.sending.locked;
                info!("kvm: the cursor is {}", if on { "locked" } else { "free" });
                self.mark();
                if let Some(d) = &self.sending.driving {
                    let route = d.drive.route();
                    let lock = Packet::kvm(packet::TYPE_KVM_LOCK, route, json!({ "on": on }));
                    self.send_tls(&d.device, lock);
                }
            }
            None => {}
        }
    }

    async fn on_push(
        &mut self,
        edge: Edge,
        outward: f64,
        position: Option<f64>,
        dwell: Duration,
        mut held: Held,
        now: Instant,
    ) {
        if !self.sending.watch.open.contains(&edge) {
            // Sending was turned off or the device was unpaired during the push.
            self.sending.capture.let_go();
            return;
        }
        // Windows does not tell which keys are pressed at home, but that Scroll Lock is on. Then the app has to say why
        // the pointer stays.
        if held.scroll_lock != self.sending.scroll_lock {
            self.sending.scroll_lock = held.scroll_lock;
            self.mark();
        }
        held.scroll_lock |= self.sending.locked;
        self.sending.caps_lock = held.caps_lock;
        #[cfg(feature = "drag")]
        if self.drag_pushes(edge, outward, position, held, now).await {
            return;
        }
        let crossing = &mut self.sending.crossing;
        match crossing.push(edge, outward, dwell, held, now) {
            Step::Pushing => {}
            Step::Idle => self.sending.capture.let_go(),
            Step::Cross => self.cross(edge, position, held, now).await,
        }
    }

    async fn cross(&mut self, edge: Edge, position: Option<f64>, held: Held, now: Instant) {
        if let Err(e) = self.drive(edge, position, held, None, now).await {
            let device = self.sending.neighbour(edge).cloned();
            self.say_why(device.as_deref(), &e);
            self.sending.capture.let_go();
        }
    }

    /// The same as [`Self::on_push`] while another computer drives this one: ends that, and goes over if
    /// it may.
    async fn on_hand_push(
        &mut self,
        edge: Edge,
        outward: f64,
        position: Option<f64>,
        held: Held,
        now: Instant,
    ) {
        let Some(driven) = &mut self.sending.driven else {
            return;
        };
        // A key or a button of the other computer must reach its release at home, so the pointer does not go over then. But the hand
        // here has this computer back.
        let peer = self.peers.get(&driven.device);
        let is_held = peer.is_some_and(|peer| peer.receiver.has_pressed());
        if is_held || driven.locked || !self.sending.waiting.is_empty() {
            if driven.mouse.moved(outward, 0.0, now) {
                self.take_back("the mouse here was pushed against the edge", now)
                    .await;
                self.sending.capture.let_go();
            }
            return;
        }
        match self.sending.crossing.motion(edge, outward, held, now) {
            Step::Pushing => {}
            Step::Idle => self.sending.capture.let_go(),
            Step::Cross => {
                self.take_back("the mouse here was pushed against the edge", now)
                    .await;
                match self.sending.watch.open.contains(&edge) {
                    true => self.cross(edge, position, held, now).await,
                    false => self.sending.capture.let_go(),
                }
            }
        }
    }

    /// The pointer stays here, or what it carried does.
    pub(super) fn say_why(&mut self, device: Option<&str>, reason: &Reason) {
        info!("kvm: this stays here: {}", reason.text);
        if let Some(why) = reason.why {
            let at = packet::now_secs();
            self.sending.last_end = json!({ "why": why, "device": device, "at": at });
            self.mark();
        }
    }

    /// The same as [`Self::on_push`] for what is dragged. Returns `false` if it is not for this.
    #[cfg(feature = "drag")]
    async fn drag_pushes(
        &mut self,
        edge: Edge,
        outward: f64,
        position: Option<f64>,
        held: Held,
        now: Instant,
    ) -> bool {
        self.sending.carry.moved(edge, position, held.button);
        if !held.button || !self.sending.watch.drags.contains(&edge) {
            return false;
        }
        // No key is held or missing for this: when it is clear that files are dragged, `take` says why they
        // stay here.
        let held = Held {
            button: false,
            shift: true,
            control: true,
            alt: true,
            super_key: true,
            ..held
        };
        let step = self.sending.crossing.motion(edge, outward, held, now);
        if step == Step::Idle && !self.sending.carry.is_asked() {
            self.sending.capture.let_go();
        }
        if step == Step::Cross
            && let Some(device) = self.sending.neighbour(edge).cloned()
            && let Some(files) = self.files.clone()
            && let Some(is_over) = self.sending.carry.ask(edge, position)
        {
            let ctl_tx = self.ctl_tx.clone();
            let capture = &mut self.sending.capture;
            let files = if self.sending.crossing.needs_key() {
                Err(Reason::new("drag_cross_key", "a key is set for crossing"))
            } else if capture.injects_escape() && self.backend.reason().is_some() {
                let text =
                    "first let a device control this computer: that is how the drag is ended";
                Err(Reason::new("drag_needs_control", text))
            } else {
                Ok(files)
            };
            let answer = capture.take(files, device.clone(), is_over);
            crate::task::spawn(async move {
                let answer = match answer {
                    Some(answer) => answer.await,
                    None => Err("no file can cross here".into()),
                };
                let _ = ctl_tx.send(KvmCtl::DragAnswered(device, answer));
            });
        }
        true
    }

    #[cfg(feature = "drag")]
    pub(super) async fn on_drag_answered(
        &mut self,
        device: &str,
        answer: Result<Taken, Reason>,
        now: Instant,
    ) {
        let asked = self.sending.carry.answered();
        let result = match (answer, asked) {
            (Ok((paths, clicks)), asked) => {
                let driving = match asked {
                    Some(asked) => {
                        let carried = Some((clicks, paths.len()));
                        let none = Held::default();
                        let driving = self.drive(asked.edge, asked.position, none, carried, now);
                        driving.await
                    }
                    None => Err("the push has ended".into()),
                };
                // The drag has ended here, so they hear of it, unless they let go themselves.
                let is_held = driving.is_ok() || self.sending.capture.still_held(clicks);
                driving.map(|()| paths).map_err(|e| match e.why {
                    None if is_held => Reason::new("drag_no_end", e.text),
                    _ => e,
                })
            }
            // The next push may have begun.
            (Err(e), None) if e.why != Some("drag_no_end") => {
                return debug!("kvm: a drag was given up: {}", e.text);
            }
            (Err(e), _) => Err(e),
        };
        match result {
            Ok(paths) => return self.sending.carry.begin(paths),
            // A window, or marked text: that happens all the time.
            Err(e) if e.why.is_none() => debug!("kvm: a drag stays here: {}", e.text),
            Err(e) => self.files_stay(Some(device), &e),
        }
        self.sending.capture.let_go();
    }

    #[cfg(feature = "drag")]
    fn files_stay(&mut self, device: Option<&str>, reason: &Reason) {
        self.news.borrow_mut().stays(device, &reason.text);
        self.mark();
        self.say_why(device, reason);
    }

    /// The files that were let go over there do not go there after all.
    #[cfg(feature = "drag")]
    pub(super) fn on_drop_refused(&mut self, device: &str, reason: &Reason) {
        // It may drive another one by now, or bring the next files.
        if self.is_driving_device(device) && !self.sending.carry.has_files() {
            self.say_let_go(0);
        }
        self.files_stay(Some(device), reason);
    }

    /// Tells the driven computer that the files were let go there, and how many, or that none will come.
    #[cfg(feature = "drag")]
    fn say_let_go(&self, files: usize) {
        if let Some(d) = &self.sending.driving {
            let body = json!({ "files": files });
            let ping = Packet::kvm(packet::TYPE_KVM_PING, d.drive.route(), body);
            self.send_tls(&d.device, ping);
        }
    }

    /// Whether an input belongs to the files that are carried, and not to the other computer.
    #[cfg(feature = "drag")]
    fn is_for_the_drag(&mut self, kind: EventKind) -> bool {
        let Some(d) = &mut self.sending.driving else {
            return false;
        };
        if matches!(
            kind,
            EventKind::Key {
                code: KEY_ESC,
                pressed: true
            }
        ) && self.sending.carry.has_files()
            && d.drive.keep_escape()
        {
            debug!("kvm: Escape ends the drag");
            self.sending.carry.cancel();
            self.say_let_go(0);
            return true;
        }
        let had_files = self.sending.carry.has_files();
        match self.sending.carry.input(kind) {
            carry::Input::Send => {
                if had_files && !self.sending.carry.has_files() {
                    self.say_let_go(0);
                }
                return false;
            }
            carry::Input::Keep => {}
            // It may still say no to the pointer.
            carry::Input::Drop(_) if !d.drive.is_accepted() => {
                debug!("kvm: dropped before the other computer answered");
                self.say_let_go(0);
            }
            carry::Input::Drop(paths) => {
                let (device, ctl_tx) = (d.device.clone(), self.ctl_tx.clone());
                self.say_let_go(paths.len());
                if let Some(files) = self.files.clone() {
                    info!("kvm: {} dropped on {device}", paths.len());
                    let count = paths.len() as u64;
                    self.news.borrow_mut().goes(&device, count, Instant::now());
                    self.mark();
                    crate::task::spawn(async move {
                        if let Err(e) = files(device.clone(), paths, true).await {
                            let _ = ctl_tx.send(KvmCtl::DropRefused(device, e));
                        }
                    });
                }
            }
        }
        true
    }

    /// Starts to drive the neighbour at `edge`. `carried`: so many files come along, but only if the button is
    /// held since that number of clicks.
    async fn drive(
        &mut self,
        edge: Edge,
        position: Option<f64>,
        held: Held,
        #[cfg_attr(not(feature = "drag"), expect(unused_variables))] carried: Option<(u64, usize)>,
        now: Instant,
    ) -> Result<(), Reason> {
        let device = self.sending.neighbour(edge).ok_or("no neighbour there")?;
        let device = device.clone();
        if self.lane_socket.is_none() {
            let (socket, port) = bind_lane_socket().map_err(|e| e.to_string())?;
            (self.lane_socket, self.lane_port) = (Some(socket), port);
        }
        let peer = self.peers.get_mut(&device).ok_or("no link")?;
        // Routes only go up on a link.
        peer.last_sent_route += 1;
        let route = peer.last_sent_route;
        let is_scaled = peer.ways.is_scaled;
        if let Err(e) = self.sending.capture.start().await {
            self.close_unused_lane();
            return Err(e);
        }
        let position = position.unwrap_or(0.5);
        // While the capture starts, no release is reported.
        #[cfg(feature = "drag")]
        if let Some((clicks, _)) = carried
            && !self.sending.capture.still_held(clicks)
        {
            self.sending.capture.stop(edge, position).await;
            self.close_unused_lane();
            return Err("the button was let go".into());
        }
        // Nothing has changed, but the clipboard of Windows looks again when it is told: what was copied a moment ago has
        // to be there, too.
        self.driven.send_modify(|_| {});
        let scale = match is_scaled {
            true => self.sending.capture.scale(),
            false => 1.0,
        };
        let port = self.lane_port;
        let mut body = json!({ "edge": edge.opposite(), "position": position, "lanePort": port });
        if scale > 1.0 {
            body["scale"] = json!(scale);
        }
        if let Some(on) = self.sending.caps_lock {
            body["capsLock"] = json!(on);
        }
        #[cfg(feature = "drag")]
        if let Some((_, files)) = carried {
            body["files"] = json!(files);
        }
        self.send_tls(&device, Packet::kvm(packet::TYPE_KVM_ENTER, route, body));
        info!("kvm: driving {device}");
        // Whoever goes there wants both.
        self.sending.waits.retain(|(who, ..)| *who != device);
        self.sending.driving = Some(Driving {
            device,
            edge,
            position,
            lane_addr: None,
            no_mouse: false,
            scale,
            drive: Drive::new(route, held, now),
        });
        self.sending.last_end = Value::Null;
        self.mark();
        self.update_capture().await;
        Ok(())
    }

    /// Before [`Self::go_home`].
    pub fn remember_end(&mut self, why: &str) {
        if let Some(d) = &self.sending.driving {
            let at = packet::now_secs();
            self.sending.last_end = json!({ "why": why, "device": d.device, "at": at });
        }
    }

    /// The same, and the connection was why.
    pub(super) fn remember_lost(&mut self) {
        self.remember_end("lost");
        if let Some(d) = &self.sending.driving {
            let mut lost = self.lost.borrow_mut();
            *lost = (d.device.clone(), lost.1 + 1);
        }
    }

    fn forget_cover(&mut self) {
        if self.sending.last_end["why"] == "covered" {
            self.sending.last_end = Value::Null;
            self.mark();
        }
    }

    /// The computer is back, so nobody has to look after it any more.
    pub(super) fn forget_lost(&mut self, device: &str) {
        let end = &mut self.sending.last_end;
        if end["why"] == "lost" && end["device"] == device {
            *end = Value::Null;
            self.mark();
        }
    }

    /// Ends driving, whatever the reason. The one way home; without a session it does nothing.
    pub(super) async fn go_home(&mut self, why: &str, position: Option<f64>) {
        #[cfg(feature = "drag")]
        self.sending.carry.forget();
        let Some(d) = self.sending.driving.take() else {
            return;
        };
        info!("kvm: the pointer is back: {why}");
        let leave = Packet::kvm(packet::TYPE_KVM_LEAVE, d.drive.route(), json!({}));
        self.send_tls(&d.device, leave);
        let position = position.unwrap_or(d.position);
        self.sending.capture.stop(d.edge, position).await;
        self.sending.crossing.arrived(Some(d.edge), Instant::now());
        self.sending.locked = false;
        self.mark();
        self.close_unused_lane();
        self.update_capture().await;
    }

    fn close_unused_lane(&mut self) {
        if !self.is_active() {
            self.lane_socket = None;
            self.lane_port = 0;
        }
    }

    pub(super) async fn drive_tick(&mut self, now: Instant) {
        if let Some(d) = &mut self.sending.driving
            && now >= d.drive.deadline()
        {
            let was_up = d.drive.lane_up();
            let out = d.drive.tick(now);
            if d.drive.lane_up() != was_up {
                self.mark();
            }
            self.send(out).await;
        }
    }

    async fn send(&mut self, out: Vec<Out>) {
        for out in out {
            let Some(d) = &self.sending.driving else {
                return;
            };
            match out {
                Out::Lane(body) => {
                    if let Some(to) = d.lane_addr {
                        let device = d.device.clone();
                        self.send_lane(&device, to, &body);
                    }
                }
                Out::Tls(packet) => self.send_tls(&d.device, packet),
                Out::Home(why) => {
                    // First, so that the answer to the `leave` counts.
                    if let Some(tx) = self.peers.get(&d.device).and_then(|p| p.tx.upgrade()) {
                        let _ = tx.send(LinkMsg::Check);
                    }
                    self.remember_lost();
                    self.go_home(why, None).await;
                }
            }
        }
    }

    /// One datagram; a full socket buffer loses it, like the network might.
    fn send_lane(&mut self, device: &str, to: SocketAddr, body: &LaneBody) {
        if let Some(lane) = self.peers.get_mut(device).and_then(|p| p.lane.as_mut())
            && let Some(socket) = &self.lane_socket
        {
            lane.tx_seq += 1;
            if let Some(datagram) = lane.tx_key.seal_body(lane.tx_seq, body) {
                let _ = socket.try_send_to(&datagram, to);
            }
        }
    }

    pub fn is_driving_device(&self, device: &str) -> bool {
        let driving = self.sending.driving.as_ref();
        driving.is_some_and(|d| d.device == device)
    }

    pub(super) fn on_lane_pong(&mut self, device: &str, now: Instant) {
        if let Some(d) = self.sending.driving.as_mut().filter(|d| d.device == device) {
            let was_up = d.drive.lane_up();
            d.drive.pong(now);
            if d.drive.lane_up() != was_up {
                self.mark();
            }
        }
    }

    /// A packet of the computer that this one drives. Returns whether it was one.
    pub(super) async fn on_driven_packet(&mut self, device: &str, pkt: &Packet) -> bool {
        let now = Instant::now();
        let Some(d) = self.sending.driving.as_mut().filter(|d| d.device == device) else {
            return false;
        };
        let packet_type = pkt.packet_type.as_str();
        let route = body_u32(pkt, "route");
        let ours = route == Some(d.drive.route());
        d.drive.heard(now);
        match packet_type {
            // 04a answers without a route.
            packet::TYPE_KVM_LANE if ours || route.is_none() => {
                let port = pkt.body_u16("lanePort").filter(|port| *port != 0);
                let peer = self.peers.get(device).filter(|peer| peer.lane.is_some());
                let ip = peer.map(|peer| peer.peer_ip).filter(|ip| ip.is_ipv4());
                d.lane_addr = ip.zip(port).map(SocketAddr::from);
                d.drive.accepted(d.lane_addr.is_some(), now);
                d.no_mouse = pkt.body_bool("mouse") == Some(false);
                self.mark();
                if let Some(call) = self.on_first_crossing.take() {
                    call(device);
                }
            }
            packet::TYPE_KVM_RETURN if ours => {
                let position = pkt.body.get("position").and_then(Value::as_f64);
                let position = position.map(|p| p.clamp(0.0, 1.0));
                if let Some(why) = pkt.body_str("why") {
                    let known = WHY_NOT.into_iter().find(|known| *known == why);
                    self.remember_end(known.unwrap_or("not_now"));
                }
                self.go_home("the other computer gave it back", position)
                    .await;
            }
            packet::TYPE_KVM_LANE | packet::TYPE_KVM_RETURN | packet::TYPE_KVM_PONG => {}
            _ => return false,
        }
        true
    }

    /// Another computer drives this one from now on, through `edge`.
    pub(super) async fn on_driven(&mut self, device: &str, edge: Edge, now: Instant) {
        let is_scaled = self.peers.get(device).is_some_and(|p| p.ways.is_scaled);
        self.backend.count_scaled(is_scaled);
        let mut crossing = Crossing::new(CrossModifier::None);
        crossing.arrived(Some(edge), now);
        // Leaving and entering again and again must not make this computer forget its own mouse and keys, whoever
        // comes: two that take turns could keep it else.
        let ended = self.sending.ended.take();
        let ended = ended.filter(|(_, at)| now.saturating_duration_since(*at) < TAKEN_BACK);
        let before = self
            .sending
            .driven
            .take()
            .or(ended.map(|(driven, _)| driven));
        let (mouse, keys) = before.map_or_else(
            || (LocalMouse::new(now), Keys::default()),
            |d| (d.mouse, d.keys),
        );
        self.sending.driven = Some(Driven {
            device: device.to_owned(),
            since: now,
            crossing,
            from_edge: None,
            place: None,
            locked: false,
            hand: 1.0,
            mouse,
            keys,
        });
        self.sending.back = Some(edge);
        self.backend.listen(true);
        // Now it can be driven again.
        let why = self.sending.last_end["why"].as_str();
        if why.is_some_and(|why| why.ends_with(HERE)) {
            self.sending.last_end = Value::Null;
        }
        self.mark();
        self.update_capture().await;
    }

    /// What the other computer said about its hand with `enter`.
    pub(super) fn set_hand(&mut self, scale: Option<f64>) {
        let ours = self.backend.scale();
        if let Some(driven) = &mut self.sending.driven {
            driven.hand = scale.map_or(1.0, |scale| scale.clamp(1.0, 5.0));
            // Between two scales X11 keeps up to a pixel for the next step, and the edge does not see it. The way home must
            // not get longer by that.
            if driven.hand > 1.0 || ours > 1.0 {
                driven.crossing.resistance = RESISTANCE_PX - driven.hand / ours;
            }
        }
    }

    pub(super) fn set_locked(&mut self, device: &str, on: bool) {
        if let Some(d) = self.sending.driven.as_mut().filter(|d| d.device == device) {
            d.locked = on;
            self.mark();
        }
    }

    /// Notices that nobody drives this computer any more.
    pub(super) async fn check_driven(&mut self) {
        if let Some(driven) = &self.sending.driven {
            let peer = self.peers.get(&driven.device);
            if peer.is_none_or(|peer| peer.receiver.active_route().is_none()) {
                let now = Instant::now();
                self.sending.ended = self.sending.driven.take().map(|driven| (driven, now));
                self.sending.crossing.arrived(None, now);
                self.backend.listen(false);
                #[cfg(feature = "drag")]
                self.news.borrow_mut().left();
                self.mark();
                self.update_capture().await;
            }
        }
    }

    async fn on_push_back(
        &mut self,
        edge: Edge,
        outward: f64,
        position: Option<f64>,
        mut held: Held,
        now: Instant,
    ) {
        let Some(driven) = &mut self.sending.driven else {
            return;
        };
        let peer = self.peers.get(&driven.device);
        held.button |= peer.is_some_and(|peer| peer.receiver.holds_button());
        held.scroll_lock = driven.locked;
        let outward = outward * driven.hand;
        if driven.crossing.motion(edge, outward, held, now) == Step::Cross {
            let body = position.map_or(json!({}), |position| json!({ "position": position }));
            self.give_back("the pointer went back through the edge", body)
                .await;
        }
    }

    /// The other computer sends something. It may come back to us late, so what was pushed here before
    /// does not count any more: else its motion alone could be a hand's, bit by bit.
    pub(super) async fn before_injected(&mut self) {
        self.sending.capture.injected();
        for edge in EDGES {
            self.sending.crossing.left(edge);
        }
    }

    /// The motion that this computer just injected. Moving away from the edge ends the arrival
    /// guard, and on Wayland and macOS this is also the only motion there is to see at the edge.
    pub(super) async fn on_injected(&mut self, ops: &[InjectOp], now: Instant) {
        let mut asked = None;
        for op in ops {
            let InjectOp::Move { dx, dy } = *op else {
                continue;
            };
            let (Some(driven), Some(edge)) = (&mut self.sending.driven, self.sending.back) else {
                return;
            };
            let outward = outward(edge, dx, dy);
            let from_edge = driven.from_edge.map(|px| (px - outward).max(0.0));
            driven.from_edge = from_edge.filter(|px| *px < ARRIVAL_INWARD_PX);
            // Asked for motion towards the edge, wherever the pointer is, and once for all `ops`,
            // because they were all injected before.
            let place = if outward > 0.0 {
                *asked.get_or_insert_with(|| self.backend.at_edge(edge))
            } else {
                None
            };
            if place == Some(None) {
                driven.crossing.left(edge);
            }
            let position = place.flatten();
            if outward < 0.0 || driven.from_edge.is_some() || position.is_some() {
                let position = position.or(driven.place);
                self.on_push_back(edge, outward, position, Held::default(), now)
                    .await;
            }
        }
    }

    /// The user of this computer wants it back.
    async fn take_back(&mut self, why: &str, now: Instant) {
        self.sending.taken_back = Some(now);
        self.sending.forget_waiting();
        self.sending.hand_won(now);
        self.give_back(why, json!({})).await;
    }

    /// Looks whether this computer can still be driven. Windows does not tell each time that another program is in front
    /// (plan 19, R13), so also whenever the other computer asks whether we are there: 4 times a second.
    pub(super) async fn look_here(&mut self) {
        if self.sending.driven.is_some()
            && let Some(reason) = self.backend.hindrance()
        {
            self.stop_driven(&reason).await;
        }
    }

    pub(super) async fn stop_driven(&mut self, reason: &Reason) {
        if let Some(driven) = &self.sending.driven {
            let device = driven.device.clone();
            if reason.why.is_none() {
                // Nobody hears the mouse here. Else a device could enter again at once, and again.
                self.sending.taken_back = Some(Instant::now());
            }
            let body = self.say_why_not(&device, reason);
            self.sending.forget_waiting();
            self.give_back(&reason.text, body).await;
        }
    }

    /// Remembers for the window that `device` cannot drive this computer now, and gives the `return` that says it.
    pub(super) fn say_why_not(&mut self, device: &str, reason: &Reason) -> Value {
        // Not `info`: a device may ask again and again. That a session ends stands in the log anyway.
        debug!("kvm: nobody can control this computer now: {}", reason.text);
        let Some(why) = reason.why else {
            return json!({});
        };
        let at = packet::now_secs();
        self.sending.last_end =
            json!({ "why": format!("{why}{HERE}"), "device": device, "at": at });
        self.mark();
        json!({ "why": why })
    }

    /// Ends being driven, and tells the computer that drives.
    pub(super) async fn give_back(&mut self, why: &str, body: Value) {
        let Some(driven) = &self.sending.driven else {
            return;
        };
        info!("kvm: the pointer goes back: {why}");
        let device = driven.device.clone();
        let ops = self.end_session(&device, body);
        self.apply_ops(&ops).await;
        self.check_driven().await;
    }

    pub(super) fn send_tls(&self, device: &str, packet: Packet) {
        let peer = self.peers.get(device);
        if let Some(tx) = peer.and_then(|peer| peer.tx.upgrade()) {
            let _ = tx.send(LinkMsg::Send(packet));
        } else {
            debug!("kvm: {} not sent, no link", packet.packet_type);
        }
    }

    /// "home", or with the other device "driving" or "driven".
    pub(super) fn pointer(&self) -> (&'static str, Option<&str>) {
        match (&self.sending.driving, &self.sending.driven) {
            (Some(d), _) => ("driving", Some(&d.device)),
            (None, Some(d)) => ("driven", Some(&d.device)),
            (None, None) => ("home", None),
        }
    }

    pub(super) fn sending_status(&self, status: &mut Value) {
        let s = &self.sending;
        let (state, device) = self.pointer();
        let route = if let Some(d) = &s.driving {
            Some(d.drive.route())
        } else {
            let peer = s.driven.as_ref().and_then(|d| self.peers.get(&d.device));
            peer.and_then(|peer| peer.receiver.active_route())
        };
        let lane_up = s.driving.as_ref().is_some_and(|d| d.drive.lane_up());
        status["send"] = json!(s.config.send);
        status["crossModifier"] = json!(s.config.cross_modifier);
        status["state"] = json!(state);
        status["device"] = json!(device);
        status["route"] = json!(route);
        status["noMouse"] = json!(s.driving.as_ref().is_some_and(|d| d.no_mouse));
        status["lane"] = json!(if lane_up { "up" } else { "down" });
        let is_locked = || s.locked || s.capture.is_scroll_lock_on();
        status["locked"] = json!(s.driven.as_ref().map_or_else(is_locked, |d| d.locked));
        status["lastEnd"] = s.last_end.clone();
        status["capture"] = json!(s.capture.name());
        #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
        if self.sending.capture.stays() {
            status["captureStays"] = json!(true);
        }
        if let Some(reason) = s.capture.reason() {
            status["captureReason"] = json!(reason.text);
            status["captureWhy"] = json!(reason.why);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;
    use std::time::Duration;

    use tokio::sync::{mpsc, oneshot};

    use super::super::capture::tests::Recorder;
    use super::super::lane::{InputEvent, LaneKey, RawLaneKeys};
    use super::super::receiver::ScreenRect;
    use super::super::service;
    use super::super::tests::{PEER, RX, Rig, TX, key};
    use serde_json::json;

    use super::*;
    use crate::changes;
    use crate::devices::KvmEvent;

    const ESC: u16 = 1;
    const CTRL: u16 = 29;
    const ALT: u16 = 56;
    const SCROLL_LOCK: u16 = 70;
    const RIGHT_ALT: u16 = 100;
    const SUPER: u16 = 125;

    /// A [`Rig`] with a capture, and a clock that the captured input follows.
    struct Home {
        rig: Rig,
        capture: Recorder,
        now: Instant,
    }

    fn settings(edge: &str) -> KvmConfig {
        KvmConfig {
            receive: true,
            send: true,
            neighbours: [(edge.to_owned(), PEER.to_owned())].into(),
            ..KvmConfig::default()
        }
    }

    impl Home {
        /// The peer is at the right edge.
        async fn new() -> Self {
            let mut rig = Rig::new().await;
            let capture = Recorder::default();
            rig.mgr.sending.capture = Capture::Recording(capture.clone());
            rig.mgr.apply_config(settings("right")).await;
            assert_eq!(capture.watched.borrow().open, [Edge::Right]);
            Self {
                rig,
                capture,
                now: Instant::now(),
            }
        }

        /// The state after crossing, before the peer accepts.
        async fn driving() -> Self {
            let mut home = Self::new().await;
            home.push(Edge::Right).await;
            assert_eq!(home.state(), "driving");
            home.capture.take();
            home.rig.sent();
            home
        }

        async fn captured(&mut self, captured: Captured) {
            self.rig.mgr.on_captured(captured, self.now).await;
        }

        async fn push_by(&mut self, edge: Edge, outward: f64) {
            self.captured(Captured::Push {
                edge,
                outward,
                position: Some(0.25),
                corner: false,
                held: Held::default(),
            })
            .await;
        }

        /// Pushes for long enough to cross.
        async fn push(&mut self, edge: Edge) {
            // After any cooldown and arrival guard.
            self.now += Duration::from_secs(1);
            for _ in 0..4 {
                self.push_by(edge, 50.0).await;
                self.now += Duration::from_millis(50);
            }
        }

        /// After so many ms of pushing it crosses.
        async fn crosses_after(&mut self, corner: bool) -> Option<u32> {
            self.now += Duration::from_secs(1);
            for ms in (0..1000).step_by(50) {
                let push = Captured::Push {
                    edge: Edge::Right,
                    outward: 50.0,
                    position: Some(0.0),
                    corner,
                    held: Held::default(),
                };
                self.captured(push).await;
                if self.state() != "home" {
                    return Some(ms);
                }
                self.now += Duration::from_millis(50);
            }
            None
        }

        async fn key(&mut self, code: u16, pressed: bool) {
            self.captured(Captured::Event(EventKind::Key { code, pressed }))
                .await;
        }

        /// How often the connection was why the pointer came home.
        fn lost(&self) -> u64 {
            self.rig.mgr.lost.borrow().1
        }

        /// The `why` of `lastEnd`.
        fn last_end(&self) -> Value {
            self.rig.mgr.status_json()["lastEnd"]["why"].clone()
        }

        fn state(&self) -> String {
            let status = self.rig.mgr.status_json();
            status["state"].as_str().expect("state").to_owned()
        }

        fn sent_types(&mut self) -> Vec<String> {
            self.rig.sent().into_iter().map(|(name, _)| name).collect()
        }

        /// The pointer is home, and went there once.
        fn assert_home_once(&mut self, case: &str, leave: bool, stop: &str) {
            assert_eq!(self.state(), "home", "{case}");
            assert_eq!(self.capture.take(), [stop], "{case}");
            let sent = self.sent_types();
            let left = sent.iter().filter(|t| *t == "leave").count();
            assert_eq!(left, usize::from(leave), "{case}");
            assert!(
                !sent.contains(&"check".to_owned()),
                "{case}: it is not silent"
            );
        }
    }

    /// The way of the icon's menu, and what the icon hears of it.
    #[tokio::test]
    async fn the_user_can_ask_for_the_pointer() {
        let Home { rig, capture, .. } = Home::driving().await;
        let (ctl_tx, ctl_rx) = mpsc::unbounded_channel();
        let (_event_tx, event_rx) = mpsc::unbounded_channel();
        let (stop_tx, stop_rx) = oneshot::channel();
        let pointer = service::Pointer::default();
        let mut changed = rig.mgr.changes.subscribe();
        let show = Rc::clone(&pointer);
        let user = async {
            let (status, _answer) = oneshot::channel();
            assert!(ctl_tx.send(KvmCtl::Status(status)).is_ok());
            changed.changed().await.expect("open");
            assert_eq!(*pointer.borrow(), ("driving", Some(PEER.to_owned())));
            assert!(ctl_tx.send(KvmCtl::GoHome).is_ok());
            while *pointer.borrow() != ("home", None) {
                changed.changed().await.expect("open");
            }
            assert_eq!(capture.take(), ["stop Right 0.25"]);
            drop(stop_tx);
        };
        tokio::join!(service::run(rig.mgr, event_rx, ctl_rx, stop_rx, show), user);
    }

    /// The clipboard of a Mac goes by this.
    #[tokio::test]
    async fn it_is_told_whether_this_computer_is_driven() {
        let mut rig = Rig::new().await;
        rig.hold_key(1).await;
        let (_ctl_tx, ctl_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let (stop_tx, stop_rx) = oneshot::channel();
        let mut driven = rig.mgr.driven.subscribe();
        let tell = |event| assert!(event_tx.send(event).is_ok());
        let ping = Packet::kvm(packet::TYPE_KVM_PING, 1, json!({}));
        let device_id = PEER.to_owned();
        let user = async {
            tell(KvmEvent::IncomingPacket {
                at: Instant::now(),
                device_id: device_id.clone(),
                packet: ping,
                room: None,
            });
            driven.changed().await.expect("open");
            assert!(*driven.borrow_and_update());
            tell(KvmEvent::LinkLost {
                device_id,
                may_control: false,
            });
            driven.changed().await.expect("open");
            assert!(!*driven.borrow());
            drop(stop_tx);
        };
        let pointer = service::Pointer::default();
        tokio::join!(
            service::run(rig.mgr, event_rx, ctl_rx, stop_rx, pointer),
            user
        );
    }

    /// Else the clipboard of a Mac would be looked at five times as often for nothing.
    #[tokio::test]
    async fn who_drives_another_computer_is_not_driven() {
        let mut h = Home::new().await;
        let mut driven = h.rig.mgr.driven.subscribe();
        h.push(Edge::Right).await;
        // The clipboard of Windows looks again now.
        assert!(driven.has_changed().expect("open"));
        assert!(!*driven.borrow_and_update());
        let (_ctl_tx, ctl_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let (stop_tx, stop_rx) = oneshot::channel();
        let pointer = service::Pointer::default();
        let user = async {
            let packet = Packet::kvm(packet::TYPE_KVM_PING, 1, json!({}));
            let device_id = PEER.to_owned();
            assert!(
                event_tx
                    .send(KvmEvent::IncomingPacket {
                        device_id,
                        packet,
                        at: Instant::now(),
                        room: None,
                    })
                    .is_ok()
            );
            while pointer.borrow().0 != "driving" {
                tokio::task::yield_now().await;
            }
            assert!(!*driven.borrow());
            drop(stop_tx);
        };
        tokio::join!(
            service::run(h.rig.mgr, event_rx, ctl_rx, stop_rx, pointer.clone()),
            user
        );
    }

    #[tokio::test]
    async fn caps_lock_is_told_as_it_is_at_the_crossing() {
        let mut h = Home::new().await;
        // `None`: a system that does not know it.
        for caps_lock in [Some(true), None, Some(false)] {
            h.now += Duration::from_secs(1);
            for step in 0..4 {
                let held = Held {
                    // It is pressed at the edge.
                    caps_lock: caps_lock.map(|on| on == (step > 1)),
                    ..Held::default()
                };
                let (edge, outward, position) = (Edge::Right, 50.0, Some(0.25));
                h.captured(Captured::Push {
                    edge,
                    outward,
                    position,
                    corner: false,
                    held,
                })
                .await;
                h.now += Duration::from_millis(50);
            }
            assert_eq!(h.state(), "driving");
            let sent = h.rig.sent();
            assert_eq!(sent[0].0, "enter");
            assert_eq!(
                sent[0].1.get("capsLock"),
                caps_lock.map(Value::from).as_ref()
            );
            h.rig.mgr.go_home("test", None).await;
            h.rig.sent();
        }
    }

    #[tokio::test]
    async fn a_push_at_the_edge_starts_driving() {
        let mut h = Home::new().await;
        h.push(Edge::Right).await;
        assert_eq!(h.capture.take(), ["start"]);
        let port = h.rig.mgr.lane_port;
        let enter = json!({"route": 1, "edge": "left", "position": 0.25, "lanePort": port});
        assert_eq!(h.rig.sent(), [("enter".to_owned(), enter)]);
        assert_eq!(h.capture.watched.borrow().open, [], "no edge while driving");
        let status = h.rig.mgr.status_json();
        assert_eq!(
            (&status["state"], &status["route"]),
            (&json!("driving"), &json!(1))
        );
        assert_eq!(
            (&status["device"], &status["lane"]),
            (&json!(PEER), &json!("down"))
        );

        // Each session has the next route.
        h.rig.mgr.go_home("test", None).await;
        h.rig.sent();
        h.push(Edge::Right).await;
        assert_eq!(h.rig.sent()[0].1["route"], 2);

        // Until the device is unpaired. A new link starts again.
        h.rig.mgr.on_link_lost(PEER).await;
        assert_eq!(h.capture.watched.borrow().open, [], "not paired");
        assert_eq!(
            h.capture.watched.borrow().placed,
            [Edge::Right],
            "but placed"
        );
        h.rig.link(PEER, None).await;
        h.rig.sent();
        h.push(Edge::Right).await;
        assert_eq!(h.rig.sent()[0].1["route"], 1);
    }

    /// TwinDesk, peer-kvm-auth.js. Else each push would hold the pointer until the wait is over.
    #[tokio::test]
    async fn only_a_computer_that_lets_us_opens_an_edge() {
        let mut h = Home::new().await;
        h.rig.link_with(PEER, None, false).await;
        assert_eq!(h.capture.watched.borrow().open, []);
        h.push(Edge::Right).await;
        assert_eq!((h.state(), h.rig.sent()), ("home".to_owned(), vec![]));
        h.rig.link_with(PEER, None, true).await;
        assert_eq!(h.capture.watched.borrow().open, [Edge::Right]);
    }

    #[tokio::test]
    async fn without_the_grab_nothing_crosses() {
        let mut h = Home::new().await;
        for (reason, why) in [
            ("busy".into(), Value::Null),
            (
                Reason::new("password_field", "typed"),
                json!("password_field"),
            ),
        ] {
            *h.capture.refuses.borrow_mut() = Some(reason);
            h.push(Edge::Right).await;
            assert_eq!(h.state(), "home");
            assert_eq!(h.rig.sent(), []);
            assert_eq!(h.capture.take()[0], "let go");
            assert_eq!(h.last_end(), why, "only what the user can understand");
        }
        assert_eq!(h.rig.mgr.status_json()["lastEnd"]["device"], PEER);
    }

    // It was typed here while another computer controlled this one, and comes late.
    #[tokio::test]
    async fn at_home_only_scroll_lock_holds_the_pointer() {
        let mut h = Home::new().await;
        h.key(30, true).await;
        h.push(Edge::Right).await;
        assert_eq!(h.state(), "driving");
    }

    #[tokio::test]
    async fn scroll_lock_that_is_on_holds_the_pointer_without_its_key() {
        let mut h = Home::new().await;
        for (scroll_lock, state) in [(true, "home"), (false, "driving")] {
            for _ in 0..4 {
                h.now += Duration::from_millis(50);
                h.captured(Captured::Push {
                    edge: Edge::Right,
                    outward: 50.0,
                    position: Some(0.25),
                    corner: false,
                    held: Held {
                        scroll_lock,
                        ..Held::default()
                    },
                })
                .await;
            }
            assert_eq!(h.state(), state);
        }
    }

    /// The app has to say why the pointer stays: once for each change, not for each step of the mouse.
    #[tokio::test]
    async fn scroll_lock_that_is_on_is_told() {
        let mut h = Home::new().await;
        let changed = h.rig.mgr.changes.subscribe();
        for is_on in [true, false] {
            h.capture.is_scroll_lock_on.set(is_on);
            assert_eq!(h.rig.mgr.status_json()["locked"], is_on);
            for is_news in [true, false] {
                let before = *changed.borrow();
                h.now += Duration::from_millis(50);
                h.captured(Captured::Push {
                    edge: Edge::Right,
                    outward: 1.0,
                    position: Some(0.25),
                    corner: false,
                    held: Held {
                        scroll_lock: is_on,
                        ..Held::default()
                    },
                })
                .await;
                assert_eq!(*changed.borrow() != before, is_news, "{is_on}");
            }
        }
    }

    #[tokio::test]
    async fn while_this_computer_is_driven_its_own_light_says_nothing() {
        let h = Home::driven().await;
        h.capture.is_scroll_lock_on.set(true);
        assert_eq!(h.rig.mgr.status_json()["locked"], false);
    }

    // Every reason in the plan's list, and `go_home()` runs once for each.
    #[tokio::test]
    async fn every_way_home_is_taken_once() {
        let right = "stop Right 0.25";
        let returned = json!({"route": 1, "position": 0.75});

        let mut h = Home::driving().await;
        let old = json!({"route": 9, "position": 0.75});
        h.rig.packet(packet::TYPE_KVM_RETURN, old).await;
        assert_eq!(h.state(), "driving", "of another session");
        for _ in 0..2 {
            h.rig
                .packet(packet::TYPE_KVM_RETURN, returned.clone())
                .await;
        }
        h.assert_home_once("return", true, "stop Right 0.75");
        assert_eq!(h.last_end(), Value::Null, "nothing to tell");
        assert_eq!(
            h.capture.watched.borrow().open,
            [Edge::Right],
            "armed again"
        );

        let mut h = Home::driving().await;
        for pressed in [true, false, true, false] {
            h.key(RIGHT_ALT, pressed).await;
        }
        h.assert_home_once("Right Alt twice", true, right);
        assert_eq!(h.lost(), 0, "the user did it");

        for (after, case) in [(1000, "not accepted"), (2000, "silence")] {
            let mut h = Home::driving().await;
            // The pointer crossed with the last push.
            let mut start = h.now - Duration::from_millis(50);
            if after == 2000 {
                start = Instant::now();
                h.accept(0).await;
            }
            h.rig
                .mgr
                .tick(start + Duration::from_millis(after - 300))
                .await;
            assert_eq!(h.state(), "driving", "{case}");
            for _ in 0..2 {
                h.rig
                    .mgr
                    .tick(start + Duration::from_millis(after + 100))
                    .await;
            }
            assert_eq!(h.state(), "home", "{case}");
            assert_eq!(h.capture.take(), [right], "{case}");
            // The check first: what answers the `leave` counts.
            let sent = h.sent_types();
            assert_eq!(sent[sent.len() - 2..], ["check", "leave"], "{case}");
            assert_eq!(sent.iter().filter(|t| *t == "check").count(), 1, "{case}");
            assert_eq!(h.last_end(), "lost", "{case}");
            assert_eq!(*h.rig.mgr.lost.borrow(), (PEER.to_owned(), 1), "{case}");
            // It is back, or another device comes.
            h.rig.link("another", None).await;
            assert_eq!(h.last_end(), "lost", "{case}");
            let changes = h.rig.mgr.changes.subscribe();
            h.rig.link(PEER, None).await;
            assert_eq!(h.last_end(), Value::Null, "{case}");
            assert!(changes.has_changed().expect("open"), "{case}: the app asks");
        }

        let mut h = Home::driving().await;
        h.rig.mgr.on_link_lost(PEER).await;
        h.assert_home_once("link lost or unpaired", true, right);

        for (may_control, expected) in [(true, json!("lost")), (false, Value::Null)] {
            let mut h = Home::driving().await;
            let event = KvmEvent::LinkLost {
                device_id: PEER.to_owned(),
                may_control,
            };
            service::on_event(&mut h.rig.mgr, event).await;
            h.assert_home_once("link lost", true, right);
            assert_eq!(h.last_end(), expected, "not if the user took it away");
            assert_eq!(h.lost(), u64::from(may_control));
        }

        let mut h = Home::driving().await;
        h.rig.link(PEER, None).await;
        assert_eq!(h.last_end(), "lost", "the device has started again");
        assert_eq!(h.lost(), 1);
        h.now += Duration::from_secs(1);
        h.push(Edge::Right).await;
        assert_eq!(
            (h.state(), h.last_end()),
            ("driving".to_owned(), Value::Null)
        );

        let mut h = Home::driving().await;
        h.rig.mgr.apply_config(settings("left")).await;
        h.assert_home_once("moved to another edge", true, right);

        let mut h = Home::driving().await;
        for _ in 0..2 {
            h.captured(Captured::Lost("another program took the input".into()))
                .await;
        }
        h.assert_home_once("input lost", true, right);
        assert_eq!(h.last_end(), "lost");
        assert_eq!(h.lost(), 0, "the connection was not why");

        let mut h = Home::driving().await;
        let typed = Reason::new("password_field", "typed");
        h.captured(Captured::Lost(typed)).await;
        h.assert_home_once("a password", true, right);
        assert_eq!(h.last_end(), "password_field");
        h.rig.link(PEER, None).await;
        assert_eq!(h.last_end(), "password_field", "a new link changes nothing");

        // These also close the capture.
        let mut h = Home::driving().await;
        let gone = Reason::new("no_permission", "gone");
        h.captured(Captured::Closed(gone)).await;
        assert_eq!(h.rig.mgr.status_json()["captureWhy"], "no_permission");
        assert_eq!(h.capture.take(), [right, "close"], "capture ended");
        assert_eq!(h.sent_types(), ["leave"]);
        assert_eq!(h.rig.mgr.status_json()["captureReason"], "gone");
        assert_eq!((h.last_end(), h.lost()), (json!("lost"), 0));

        let mut h = Home::driving().await;
        let mut off = settings("right");
        off.send = false;
        h.rig.mgr.apply_config(off).await;
        assert_eq!(h.capture.take(), [right, "close"], "sending off");
        assert_eq!(h.sent_types(), ["leave"]);

        let mut h = Home::driving().await;
        h.rig.mgr.shutdown().await;
        assert_eq!(h.capture.take(), [right, "close"], "daemon stops");
        assert_eq!(h.sent_types(), ["leave"]);
    }

    // emergency-return.js: "Emergency returns control and stops sharing".
    #[tokio::test]
    async fn the_emergency_chord_also_turns_sending_off() {
        let mut h = Home::driving().await;
        for code in [CTRL, ALT, SUPER] {
            h.key(code, true).await;
        }
        h.rig.sent();
        h.key(ESC, true).await;
        assert_eq!(h.capture.take(), ["stop Right 0.25", "close"]);
        assert_eq!(h.sent_types(), ["leave"]);
        assert_eq!(h.rig.mgr.status_json()["send"], false);
        assert_eq!(h.last_end(), "emergency");
        assert_eq!(h.rig.mgr.status_json()["lastEnd"]["device"], PEER);
        let told = Rc::clone(&h.rig.mgr.emergency);
        let told = tokio::time::timeout(Duration::from_secs(1), told.notified());
        told.await.expect("the daemon is told, to save it");
        // Turned on again, it is over.
        let mut config = h.rig.mgr.sending.config.clone();
        config.send = true;
        h.rig.mgr.configure_sending(config).await;
        assert_eq!(h.last_end(), Value::Null);
    }

    #[tokio::test]
    async fn a_watcher_is_told_what_changes_and_not_what_moves() {
        let mut h = Home::new().await;
        let mut counts = h.rig.mgr.changes.subscribe();
        let mut is_told = || {
            let is_new = counts.has_changed().expect("open");
            counts.mark_unchanged();
            is_new
        };
        h.key(SCROLL_LOCK, true).await;
        assert!(is_told(), "locked");
        h.key(SCROLL_LOCK, true).await;
        assert!(is_told(), "free");

        h.push(Edge::Right).await;
        assert_eq!(h.state(), "driving");
        assert!(is_told(), "crossed");
        let from = h.rig.peer_sock.local_addr().expect("addr");
        h.accept(from.port()).await;
        // The socket is ready to send once the loop has turned.
        tokio::time::sleep(Duration::from_millis(5)).await;
        h.rig.mgr.tick(Instant::now()).await;
        is_told();
        let pong = LaneKey::new(&RX).seal_body(1, &LaneBody::Pong { t_us: 0 });
        let pong = pong.expect("seal");
        h.rig.mgr.handle_datagram(&pong, from).await;
        assert_eq!(h.rig.mgr.status_json()["lane"], "up");
        assert!(is_told(), "the lane is up");
        h.captured(Captured::Motion { dx: 4.0, dy: 2.0 }).await;
        assert!(!is_told(), "moved");
        h.rig.mgr.go_home("test", None).await;
        assert!(is_told(), "home");

        let enter = json!({"route": 1, "edge": "left", "position": 0.5});
        h.rig.packet(packet::TYPE_KVM_ENTER, enter).await;
        assert!(is_told(), "the other computer controls this one");
        let leave = json!({"route": 1});
        h.rig.packet(packet::TYPE_KVM_LEAVE, leave).await;
        assert!(is_told(), "and no longer");

        let none = Capture::none(Reason::new("not_possible", "no display"));
        h.rig.mgr.on_capture_opened(none).await;
        assert!(is_told(), "no capture");
        let status = h.rig.mgr.status_json();
        assert_eq!(status["captureReason"], "no display");
        assert_eq!(status["captureWhy"], "not_possible");
    }

    // cursorlock.js; crossing itself is tested in crossing.rs.
    #[tokio::test]
    async fn scroll_lock_keeps_the_pointer_where_it_is() {
        let mut h = Home::new().await;
        h.key(SCROLL_LOCK, true).await;
        h.push(Edge::Right).await;
        assert_eq!(h.state(), "home");
        assert_eq!(h.rig.mgr.status_json()["locked"], true);
        h.key(SCROLL_LOCK, true).await;
        assert_eq!(h.rig.mgr.status_json()["locked"], false);
        h.push(Edge::Right).await;
        assert_eq!(h.state(), "driving");

        h.rig.sent();
        h.key(SCROLL_LOCK, true).await;
        h.key(SCROLL_LOCK, false).await;
        h.key(SCROLL_LOCK, true).await;
        let lock = |on| ("lock".to_owned(), json!({"route": 1, "on": on}));
        assert_eq!(h.rig.sent(), [lock(true), lock(false)]);

        // It ends with the session.
        h.key(SCROLL_LOCK, false).await;
        h.key(SCROLL_LOCK, true).await;
        assert_eq!(h.rig.sent(), [lock(true)]);
        h.rig.mgr.go_home("test", None).await;
        h.now += Duration::from_secs(1);
        h.push(Edge::Right).await;
        assert_eq!(h.state(), "driving");
    }

    impl Home {
        /// The peer answers `enter`, with the port of its lane.
        async fn accept(&mut self, port: u16) {
            let body = json!({"route": 1, "lanePort": port});
            self.rig.packet(packet::TYPE_KVM_LANE, body).await;
        }

        /// The next datagram that arrives at the peer.
        async fn datagram(&self) -> LaneBody {
            let mut buf = [0u8; 256];
            let recv = self.rig.peer_sock.recv_from(&mut buf);
            let recv = tokio::time::timeout(Duration::from_secs(1), recv);
            let (n, _) = recv.await.expect("in time").expect("recv");
            LaneKey::new(&TX).open_body(&buf[..n]).expect("open").1
        }
    }

    #[tokio::test]
    async fn input_goes_out_on_the_lane_and_on_tls() {
        let mut h = Home::driving().await;
        let port = h.rig.peer_sock.local_addr().expect("addr").port();
        h.accept(port).await;
        // The socket is ready to send once the loop has turned.
        tokio::time::sleep(Duration::from_millis(5)).await;
        h.rig.mgr.tick(Instant::now()).await;
        assert!(matches!(h.datagram().await, LaneBody::Ping { .. }));
        let pong = LaneKey::new(&RX).seal_body(1, &LaneBody::Pong { t_us: 0 });
        let from = h.rig.peer_sock.local_addr().expect("addr");
        let pong = pong.expect("seal");
        h.rig.mgr.handle_datagram(&pong, from).await;
        assert_eq!(h.rig.mgr.status_json()["lane"], "up");

        h.captured(Captured::Motion { dx: 4.0, dy: 2.0 }).await;
        let moved = h.datagram().await;
        assert!(matches!(moved, LaneBody::Move { route: 1, dx, dy, .. } if (dx, dy) == (4.0, 2.0)));
        let click = EventKind::Button {
            code: 272,
            pressed: true,
        };
        h.captured(Captured::Event(click)).await;
        assert!(matches!(h.datagram().await, LaneBody::Events { events, .. } if events.len() == 1));
        assert_eq!(h.sent_types(), ["events"]);
    }

    /// What was typed on one computer must not come to the next one.
    #[tokio::test]
    async fn the_next_computer_gets_no_event_of_the_one_before() {
        const OTHER_TX: [u8; 32] = [3; 32];
        const OTHER_RX: [u8; 32] = [4; 32];
        let mut h = Home::new().await;
        let other_keys = RawLaneKeys {
            tx: OTHER_TX,
            rx: OTHER_RX,
        };
        h.rig.link("other", Some(other_keys)).await;
        let mut config = settings("right");
        config
            .neighbours
            .insert("top".to_owned(), "other".to_owned());
        h.rig.mgr.apply_config(config).await;
        let from = h.rig.peer_sock.local_addr().expect("addr");
        for (edge, device, tx, rx, code) in [
            (Edge::Right, PEER, TX, RX, 30),
            (Edge::Top, "other", OTHER_TX, OTHER_RX, 48),
        ] {
            h.push(edge).await;
            assert_eq!(h.state(), "driving");
            let Value::Object(body) = json!({"route": 1, "lanePort": from.port()}) else {
                panic!("object")
            };
            let lane = Packet::new(packet::TYPE_KVM_LANE, body);
            h.rig.mgr.handle_packet(device, lane, Instant::now()).await;
            tokio::time::sleep(Duration::from_millis(5)).await;
            h.rig.mgr.tick(Instant::now()).await;
            let pong = LaneKey::new(&rx).seal_body(1, &LaneBody::Pong { t_us: 0 });
            h.rig.mgr.handle_datagram(&pong.expect("seal"), from).await;
            assert_eq!(h.rig.mgr.status_json()["lane"], "up");
            h.now = Instant::now();
            h.key(code, true).await;
            h.key(code, false).await;
            for after in [10, 30, 300] {
                h.rig.mgr.tick(h.now + Duration::from_millis(after)).await;
            }

            let (mut buf, mut packets, wait) = ([0; 400], 0, Duration::from_millis(50));
            let mut last = 0;
            while let Ok(came) =
                tokio::time::timeout(wait, h.rig.peer_sock.recv_from(&mut buf)).await
            {
                let (n, _) = came.expect("recv");
                let body = LaneKey::new(&tx).open_body(&buf[..n]);
                let (seq, body) = body.expect("for this computer");
                assert!(seq > last, "{seq} after {last}: it would be refused");
                last = seq;
                if let LaneBody::Events { events, .. } = body {
                    packets += 1;
                    assert!(events.len() <= 2, "{events:?}");
                    let ours = |e: &InputEvent| match e.kind {
                        EventKind::Key { code: typed, .. } => typed == code,
                        _ => false,
                    };
                    assert!(events.iter().all(ours), "{events:?}");
                }
            }
            assert_eq!(packets, 4, "two, and both again twice");
            h.rig.mgr.go_home("test", None).await;
            h.rig.mgr.tick(h.now + Duration::from_secs(1)).await;
            let more = tokio::time::timeout(wait, h.rig.peer_sock.recv_from(&mut buf)).await;
            assert!(more.is_err(), "nothing after leaving");
        }
    }

    #[tokio::test]
    async fn the_user_is_told_once_and_only_when_the_pointer_is_there() {
        let mut h = Home::new().await;
        let told = Rc::new(std::cell::Cell::new(0));
        let count = Rc::clone(&told);
        h.rig.mgr.on_first_crossing = Some(Box::new(move |_| count.set(count.get() + 1)));
        // The other computer refuses the first one.
        for (route, accepts, expected) in [(1, false, 0), (2, true, 1), (3, true, 1)] {
            h.now += Duration::from_secs(1);
            h.push(Edge::Right).await;
            assert_eq!(h.state(), "driving");
            if accepts {
                let body = json!({"route": route, "lanePort": 1});
                h.rig.packet(packet::TYPE_KVM_LANE, body).await;
            }
            assert_eq!(told.get(), expected, "crossing {route}");
            let back = json!({"route": route});
            h.rig.packet(packet::TYPE_KVM_RETURN, back).await;
            assert_eq!(h.state(), "home");
        }
    }

    /// The other computer ends the visit before first, when it was silent for too long, and then lets us in.
    #[tokio::test]
    async fn the_late_end_of_the_visit_before_does_not_end_the_new_one() {
        let mut h = Home::driving().await;
        h.rig.mgr.go_home("test", None).await;
        h.push(Edge::Right).await;
        assert_eq!(h.rig.mgr.status_json()["route"], 2);
        // Typed before the answer.
        h.key(30, true).await;
        h.rig.sent();
        let old = json!({ "route": 1 });
        h.rig.packet(packet::TYPE_KVM_RETURN, old).await;
        assert_eq!(h.state(), "driving");
        let lane = json!({"route": 2, "lanePort": 0, "mouse": false});
        h.rig.packet(packet::TYPE_KVM_LANE, lane).await;
        let driving = h.rig.mgr.sending.driving.as_ref().expect("still there");
        assert!(driving.no_mouse, "its answer is read");
        // The key is still held there.
        h.rig.sent();
        h.key(30, false).await;
        let sent = h.rig.sent();
        let [(name, body)] = &sent[..] else {
            panic!("{sent:?}")
        };
        assert_eq!((name.as_str(), &body["route"]), ("events", &json!(2)));
        assert_eq!(body["events"][0]["key"]["pressed"], false);
    }

    #[tokio::test]
    async fn an_enter_while_driving_is_not_accepted() {
        let mut h = Home::driving().await;
        let enter = json!({"route": 1, "edge": "left", "position": 0.5});
        h.rig.packet(packet::TYPE_KVM_ENTER, enter).await;
        assert_eq!(h.state(), "driving");
        assert_eq!(h.rig.sent(), []);
    }

    fn enter(route: u32) -> Value {
        json!({"route": route, "edge": "left", "position": 0.5})
    }

    impl Home {
        /// The peer drives this computer, through the left edge, with a key held.
        async fn driven() -> Self {
            let mut h = Self::new().await;
            h.rig.hold_key(1).await;
            h.rig.sent();
            assert_eq!(h.state(), "driven");
            let watched = h.capture.watched.borrow().clone();
            assert_eq!(watched.back, Some(Edge::Left));
            assert!(watched.driven && watched.open.is_empty());
            assert_eq!(h.capture.came_in.get(), Some((Edge::Left, 0.5)));
            h.now += Duration::from_millis(600);
            h
        }

        /// A Mac asks nobody and tries again by itself, but not again at once.
        fn tried_just_now(&mut self) {
            self.rig.mgr.sending.try_at = Some(Instant::now() + Duration::from_secs(60));
        }

        fn assert_given_back(&mut self, case: &str, body: Value) {
            assert_eq!(self.rig.rec.take(), [key(false)], "{case}: released once");
            assert_eq!(self.rig.sent(), [("return".to_owned(), body)], "{case}");
            assert_eq!(self.state(), "home", "{case}");
            assert_eq!(self.capture.watched.borrow().open, [Edge::Right], "{case}");
        }
    }

    /// Such as a lock, or a program of an administrator in front. The next `enter` is not accepted either, and says why.
    #[tokio::test]
    async fn what_stops_being_driven_is_said() {
        for (why, how) in [("raised", 0), ("locked", 1), ("remote", 2)] {
            let mut h = Home::driven().await;
            assert!(
                h.rig.rec.listens.get(),
                "somebody listens to the mouse here"
            );
            let reason = Reason::new(why, "a reason");
            h.rig.rec.hindrance.replace(Some(reason.clone()));
            match how {
                0 => h.captured(Captured::Hindered(reason)).await,
                // No news came, but the other computer asks whether this one is there.
                1 => h.rig.lane(1, &LaneBody::Ping { t_us: 5 }).await,
                _ => {
                    let ping = json!({"route": 1});
                    h.rig.packet(packet::TYPE_KVM_PING, ping).await;
                    let pong = h.rig.sent().remove(0);
                    assert_eq!(pong.0, "pong");
                    // The rest of what `assert_given_back` looks at.
                    assert_eq!(h.rig.rec.take(), [key(false)]);
                }
            }
            if how < 2 {
                h.assert_given_back(why, json!({"route": 1, "why": why}));
            }
            assert!(!h.rig.rec.listens.get(), "nobody drives, nobody listens");
            let here = format!("{why}_here");
            assert_eq!(h.last_end(), here);

            h.rig.mgr.sending.last_end = Value::Null;
            let marks = h.rig.mgr.changes.subscribe();
            let before = marks.borrow()[changes::KVM];
            h.rig.packet(packet::TYPE_KVM_ENTER, enter(2)).await;
            let refused = ("return".to_owned(), json!({"route": 2, "why": why}));
            assert_eq!(h.rig.sent(), [refused]);
            assert_eq!(marks.borrow()[changes::KVM], before + 1, "told once");
            let end = h.rig.mgr.status_json()["lastEnd"].take();
            assert_eq!((&end["why"], &end["device"]), (&json!(here), &json!(PEER)));
            let at = end["at"].as_i64().expect("a time");
            assert!(packet::now_secs().abs_diff(at) < 5, "{at}");
            assert_eq!((h.rig.rec.take(), h.state()), (vec![], "home".to_owned()));

            // It is over: at once, without a wait or a hand here.
            h.rig.rec.hindrance.replace(None);
            h.rig.packet(packet::TYPE_KVM_ENTER, enter(3)).await;
            assert_eq!(
                (h.state(), h.last_end()),
                ("driven".to_owned(), Value::Null)
            );
        }
        // The thread that listens is gone: no word for it.
        let mut h = Home::driven().await;
        h.captured(Captured::Hindered("no thread".into())).await;
        h.assert_given_back("no thread", json!({"route": 1}));
        assert_eq!(h.last_end(), Value::Null);
        h.rig.packet(packet::TYPE_KVM_ENTER, enter(2)).await;
        let refused = ("return".to_owned(), json!({"route": 2}));
        assert_eq!((h.rig.sent(), h.state()), (vec![refused], "home".into()));
        // Late news of a session that is over.
        h.captured(Captured::Hindered(Reason::new("raised", "late")))
            .await;
        assert_eq!((h.rig.sent(), h.last_end()), (vec![], Value::Null));
    }

    /// The refused one does not take the first one's place, and that one goes back at the next look.
    #[tokio::test]
    async fn a_second_computer_is_refused_and_the_first_one_goes_back() {
        let mut h = Home::driven().await;
        h.rig.link("other", None).await;
        let reason = Reason::new("raised", "a reason");
        h.rig.rec.hindrance.replace(Some(reason));
        let body = enter(7).as_object().expect("object").clone();
        let enter = Packet::new(packet::TYPE_KVM_ENTER, body);
        h.rig
            .mgr
            .handle_packet("other", enter, Instant::now())
            .await;
        let refused = ("return".to_owned(), json!({"route": 7, "why": "raised"}));
        assert_eq!(h.rig.sent(), [refused]);
        let status = h.rig.mgr.status_json();
        assert_eq!(status["lastEnd"]["device"], "other");
        assert_eq!(
            (h.state().as_str(), &status["device"]),
            ("driven", &json!(PEER))
        );
        assert_eq!(h.rig.rec.take(), [], "its keys stay");

        h.rig.lane(1, &LaneBody::Ping { t_us: 5 }).await;
        h.assert_given_back("the first", json!({"route": 1, "why": "raised"}));
        assert_eq!(h.rig.mgr.status_json()["lastEnd"]["device"], PEER);
    }

    #[tokio::test]
    async fn a_new_enter_clears_only_what_was_about_this_computer() {
        for (why, kept) in [("raised", json!("raised")), ("raised_here", Value::Null)] {
            let mut h = Home::new().await;
            h.rig.mgr.sending.last_end = json!({ "why": why, "device": PEER, "at": 1 });
            h.rig.packet(packet::TYPE_KVM_ENTER, enter(1)).await;
            assert_eq!((h.state(), h.last_end()), ("driven".to_owned(), kept));
        }
    }

    #[tokio::test]
    async fn why_the_other_computer_gave_it_back_is_kept_for_the_window() {
        for (said, kept) in [
            (json!("raised"), json!("raised")),
            (json!("locked"), json!("locked")),
            (json!("remote"), json!("remote")),
            (json!("a word of a later version"), json!("not_now")),
            (json!(7), Value::Null),
        ] {
            let mut h = Home::driving().await;
            let back = json!({"route": 1, "why": said});
            h.rig.packet(packet::TYPE_KVM_RETURN, back).await;
            assert_eq!((h.state(), h.last_end()), ("home".to_owned(), kept));
        }
    }

    #[tokio::test]
    async fn a_computer_without_a_mouse_says_so() {
        let mut h = Home::new().await;
        h.rig.rec.no_mouse.set(true);
        h.rig.packet(packet::TYPE_KVM_ENTER, enter(1)).await;
        assert_eq!(h.rig.sent()[0].1["mouse"], false);
        for (body, is_missing) in [
            (json!({"route": 1, "lanePort": 0}), false),
            (json!({"route": 1, "lanePort": 0, "mouse": false}), true),
        ] {
            let mut h = Home::driving().await;
            let marks = h.rig.mgr.changes.subscribe();
            let before = marks.borrow()[changes::KVM];
            h.rig.packet(packet::TYPE_KVM_LANE, body).await;
            assert_eq!(marks.borrow()[changes::KVM], before + 1, "told once");
            let status = h.rig.mgr.status_json();
            assert_eq!(
                (&status["noMouse"], &status["device"]),
                (&json!(is_missing), &json!(PEER))
            );
        }
    }

    /// The other computer must not take it for an ordinary way home.
    #[tokio::test]
    async fn a_daemon_that_stops_gives_nothing_back() {
        let mut h = Home::driven().await;
        h.rig.mgr.shutdown().await;
        assert_eq!(h.rig.rec.take(), [key(false)], "but it lets the keys go");
        assert_eq!(h.rig.sent(), []);
    }

    /// Such as when macOS takes the permission away: then nobody drives this computer any more.
    #[tokio::test]
    async fn keys_that_cannot_be_let_go_end_the_driving() {
        let mut h = Home::driven().await;
        h.rig.rec.broken.set(true);
        let silent = h.now + Duration::from_secs(4);
        h.rig.mgr.tick(silent).await;
        assert_eq!(h.state(), "home");
    }

    #[tokio::test]
    async fn a_push_at_the_edge_back_returns_the_pointer() {
        let mut h = Home::driven().await;
        h.push(Edge::Left).await;
        h.assert_given_back("push", json!({"route": 1, "position": 0.25}));

        // kvm.lock: the edge does not count.
        let mut h = Home::driven().await;
        let lock = |on| json!({"route": 1, "on": on});
        let changes = h.rig.mgr.changes.subscribe();
        h.rig.packet(packet::TYPE_KVM_LOCK, lock(true)).await;
        assert!(changes.has_changed().expect("open"), "a window is told");
        assert_eq!(h.rig.mgr.status_json()["locked"], true);
        h.push(Edge::Left).await;
        assert_eq!(h.state(), "driven");
        h.rig.packet(packet::TYPE_KVM_LOCK, lock(false)).await;
        assert_eq!(h.rig.mgr.status_json()["locked"], false);
        h.push(Edge::Left).await;
        assert_eq!(h.state(), "home");

        // Nor while something is dragged.
        let mut h = Home::driven().await;
        let button = json!({"code": 272, "pressed": true});
        let button = json!({"seq": 2, "moveSeq": 0, "fence": [0, 0], "button": button});
        let button = json!({"route": 1, "events": [button]});
        h.rig.packet(packet::TYPE_KVM_EVENTS, button).await;
        h.push(Edge::Left).await;
        assert_eq!(h.state(), "driven");
    }

    /// The device has a new link, and counts scaled pixels, or an older Weave does not.
    async fn links(h: &mut Home, is_scaled: bool) {
        h.rig.is_scaled = is_scaled;
        h.rig.link(PEER, None).await;
        h.rig.sent();
    }

    #[tokio::test]
    async fn a_step_that_goes_out_counts_scaled_pixels_if_both_do() {
        for (is_scaled, sums) in [(true, [0.5, 1.0, 1.5]), (false, [1.0, 2.0, 3.0])] {
            let mut h = Home::new().await;
            links(&mut h, is_scaled).await;
            h.capture.scale.set(Some(2.0));
            h.push(Edge::Right).await;
            assert_eq!(h.state(), "driving");
            let told = &h.rig.sent()[0].1["scale"];
            assert_eq!(*told, if is_scaled { json!(2.0) } else { Value::Null });
            // It counts from the crossing on.
            h.capture.scale.set(Some(3.0));
            for sum in sums {
                h.now += Duration::from_millis(50);
                h.captured(Captured::Motion { dx: 1.0, dy: -1.0 }).await;
                let sent = h.rig.sent();
                let [(kind, body)] = &sent[..] else {
                    panic!("{sent:?}")
                };
                assert_eq!(kind, "move");
                assert_eq!((&body["dx"], &body["dy"]), (&json!(sum), &json!(-sum)));
            }
        }
    }

    #[tokio::test]
    async fn a_wrong_scale_of_the_other_computer_is_held_in_its_limits() {
        let scales = [json!(0), json!(-2), json!("3"), json!(1000)];
        for (scale, want) in scales.into_iter().zip([1.0, 1.0, 1.0, 5.0]) {
            let mut h = Home::new().await;
            links(&mut h, true).await;
            let enter = json!({"route": 1, "edge": "left", "position": 0.5, "scale": scale});
            h.rig.packet(packet::TYPE_KVM_ENTER, enter).await;
            let driven = h.rig.mgr.sending.driven.as_ref().expect("driven");
            assert_eq!(driven.hand.to_bits(), f64::to_bits(want), "{scale}");
            // Who says nothing has none, whatever was said before.
            h.rig.enter_and_press(2).await;
            let driven = h.rig.mgr.sending.driven.as_ref().expect("driven");
            assert_eq!(driven.hand.to_bits(), f64::to_bits(1.0));
        }
    }

    /// 60 pixels of the hand and never more, whatever the two scales are, and also with an older Weave.
    #[tokio::test]
    async fn the_way_home_is_as_long_for_the_hand_at_each_scale() {
        let display = ScreenRect {
            x: 0,
            y: 0,
            width: 1000,
            height: 600,
        };
        let scales = [1.0, 1.5, 2.0];
        for theirs in scales {
            for ours in scales {
                for (is_scaled, is_seen) in
                    [(true, true), (true, false), (false, true), (false, false)]
                {
                    let mut h = Home::new().await;
                    h.rig.rec.scale.set(ours);
                    // The pointer is at the edge.
                    *h.rig.rec.place.borrow_mut() = Some((vec![display], 0.0, 300.0));
                    links(&mut h, is_scaled).await;
                    let mut enter = json!({"route": 1, "edge": "left", "position": 0.5});
                    if is_scaled {
                        enter["scale"] = json!(theirs);
                    }
                    h.rig.packet(packet::TYPE_KVM_ENTER, enter).await;
                    assert_eq!(h.rig.rec.is_scaled.get(), is_scaled);
                    h.now = Instant::now() + Duration::from_secs(1);
                    let mut hand = 0.0;
                    while h.state() == "driven" && hand < 300.0 {
                        hand += 3.0;
                        let comes_in = if is_scaled { 3.0 / theirs } else { 3.0 };
                        if is_seen {
                            // X11: the edge sees what was injected.
                            let seen = if is_scaled { comes_in * ours } else { comes_in };
                            h.push_by(Edge::Left, seen).await;
                        } else {
                            let ops = [InjectOp::Move {
                                dx: -comes_in,
                                dy: 0.0,
                            }];
                            h.rig.mgr.on_injected(&ops, h.now).await;
                        }
                        h.now += Duration::from_millis(20);
                    }
                    let case = format!("{theirs} to {ours}, {is_scaled} {is_seen}: {hand}");
                    assert!((57.0..=60.0).contains(&hand), "{case}");
                }
            }
        }
    }

    // The guard is there for the end of the flick that brought the pointer.
    #[tokio::test]
    async fn the_edge_back_is_closed_right_after_arriving() {
        let mut h = Home::new().await;
        h.rig.hold_key(1).await;
        h.now = Instant::now() + Duration::from_millis(260);
        for _ in 0..4 {
            h.push_by(Edge::Left, 50.0).await;
            h.now += Duration::from_millis(50);
        }
        assert_eq!(h.state(), "driven", "within 500 ms");
    }

    // On Wayland only the first touch of the edge is reported.
    #[tokio::test]
    async fn on_wayland_the_injected_motion_is_the_push() {
        async fn moves(h: &mut Home, dx: f64) {
            for _ in 0..5 {
                h.now += Duration::from_millis(50);
                let ops = [InjectOp::Move { dx, dy: 0.0 }];
                h.rig.mgr.on_injected(&ops, h.now).await;
            }
        }
        let mut h = Home::driven().await;
        moves(&mut h, -50.0).await;
        assert_eq!(h.state(), "driven", "somewhere in the middle");
        h.captured(Captured::AtBackEdge(None)).await;
        moves(&mut h, 2.0).await;
        moves(&mut h, -50.0).await;
        assert_eq!(h.state(), "driven", "it went 10 px away");
        h.captured(Captured::AtBackEdge(None)).await;
        moves(&mut h, -50.0).await;
        assert_eq!(h.state(), "home");
        assert_eq!(h.rig.sent(), [("return".to_owned(), json!({"route": 1}))]);

        // Our own portal says where it was.
        let mut h = Home::driven().await;
        // It slides along the edge.
        h.captured(Captured::AtBackEdge(Some(0.25))).await;
        h.captured(Captured::AtBackEdge(Some(0.75))).await;
        moves(&mut h, -50.0).await;
        h.assert_given_back("the height", json!({"route": 1, "position": 0.75}));
    }

    impl Home {
        /// The same on Wayland, where the peer has let the key go again, and is at `edge`, too.
        /// Control and Command change places in what the other computer types here.
        fn swaps(&mut self) {
            let peer = self.rig.mgr.peers.get_mut(PEER).expect("a peer");
            peer.receiver.swaps = true;
        }

        async fn driven_from(edge: &str) -> Self {
            let mut h = Self::driven().await;
            h.rig.mgr.apply_config(settings(edge)).await;
            h.capture.is_wayland.set(true);
            h.peer_key(2, false).await;
            h.rig.rec.take();
            h
        }

        async fn peer_key(&mut self, seq: u32, pressed: bool) {
            self.peer_types(seq, 30, pressed).await;
        }

        async fn peer_types(&mut self, seq: u32, code: u16, pressed: bool) {
            let press = json!({"seq": seq, "moveSeq": 0, "fence": [0, 0],
                "key": {"code": code, "pressed": pressed}});
            let events = json!({"route": 1, "events": [press]});
            self.rig.packet(packet::TYPE_KVM_EVENTS, events).await;
        }

        async fn hand_pushes(&mut self, edge: Edge, held: Held) {
            self.now += Duration::from_secs(1);
            for _ in 0..4 {
                let outward = 50.0;
                self.captured(Captured::Push {
                    edge,
                    outward,
                    position: Some(0.75),
                    corner: self.state() == "driven", // the way home is never harder
                    held,
                })
                .await;
                self.now += Duration::from_millis(50);
            }
        }
    }

    #[tokio::test]
    async fn only_who_leaves_home_through_a_top_corner_pushes_longer() {
        for (corner, ms) in [(false, 150), (true, 400)] {
            assert_eq!(Home::new().await.crosses_after(corner).await, Some(ms));
        }
        let mut h = Home::driven().await;
        for _ in 0..4 {
            h.captured(Captured::Push {
                edge: Edge::Left,
                outward: 50.0,
                position: Some(0.0),
                corner: true,
                held: Held::default(),
            })
            .await;
            h.now += Duration::from_millis(50);
        }
        assert_eq!(h.state(), "home", "0.15 s is enough for the way back");
    }

    // Issue 119.
    #[tokio::test]
    async fn on_wayland_a_hand_here_leads_the_pointer_away() {
        let free = Held::default();
        // To the computer that drives this one, or to any other.
        for (edge, name) in [(Edge::Left, "left"), (Edge::Right, "right")] {
            let mut h = Home::driven_from(name).await;
            let hand = h.capture.watched.borrow().hand.clone();
            assert!(hand.contains(&edge) && hand.contains(&Edge::Left));
            h.hand_pushes(edge, free).await;
            assert_eq!(
                (h.state().as_str(), h.capture.take()),
                ("driving", vec!["start".to_owned()])
            );
            let sent = h.rig.sent();
            let types: Vec<_> = sent.iter().map(|(kind, _)| kind.as_str()).collect();
            assert_eq!(
                types,
                ["return", "enter"],
                "in this order, or it is ignored there"
            );
            assert_eq!(sent[1].1["position"], 0.75);
            assert_eq!(h.capture.watched.borrow().hand, []);
        }

        // It may not go there: nobody is placed there, or that computer does not allow it.
        for (name, allows) in [("right", true), ("left", false)] {
            let mut h = Home::driven_from(name).await;
            if !allows {
                h.rig.link_with(PEER, None, false).await;
                h.rig.hold_key(1).await;
                h.peer_key(2, false).await;
                h.capture.take();
                h.rig.sent();
            }
            h.hand_pushes(Edge::Left, free).await;
            let ended = ("home", vec!["return".to_owned()]);
            assert_eq!((h.state().as_str(), h.sent_types()), ended, "{name}");
            assert_eq!(h.capture.take(), ["let go"], "{name}");
            // And its mouse does not come back at once.
            let enter = json!({"route": 2, "edge": "left", "position": 0.5});
            h.rig.packet(packet::TYPE_KVM_ENTER, enter).await;
            assert_eq!((h.state().as_str(), h.sent_types()), ended, "{name}");
        }

        // The input cannot be taken: the pointer is at home, and free.
        let mut h = Home::driven_from("left").await;
        *h.capture.refuses.borrow_mut() = Some("busy".into());
        h.hand_pushes(Edge::Left, free).await;
        assert_eq!(
            (h.state().as_str(), h.sent_types()),
            ("home", vec!["return".to_owned()])
        );
        assert_eq!(h.capture.take(), ["let go"]);
    }

    #[tokio::test]
    async fn a_hand_here_needs_the_same_push_as_at_home() {
        let free = Held::default();
        let button = Held {
            button: true,
            ..free
        };
        let mut h = Home::driven_from("left").await;
        h.hand_pushes(Edge::Left, button).await;
        assert_eq!(
            (h.state().as_str(), h.capture.take()),
            ("driven", vec!["let go".to_owned(); 4])
        );

        for holds_key in [false, true] {
            let mut h = Home::driven_from("left").await;
            if holds_key {
                // Its key goes to the program here, and must be let go there, too.
                h.peer_key(3, true).await;
            } else {
                // Scroll Lock over there.
                let lock = json!({"route": 1, "on": true});
                h.rig.packet(packet::TYPE_KVM_LOCK, lock).await;
            }
            h.push_by(Edge::Left, 1.0).await;
            assert_eq!(h.state(), "driven", "one pixel is no hand");
            h.capture.take();
            h.rig.sent();
            h.hand_pushes(Edge::Left, free).await;
            let ended = ("home", vec!["return".to_owned()]);
            assert_eq!((h.state().as_str(), h.sent_types()), ended);
            assert_eq!(h.capture.take(), ["let go"], "it does not go over");
        }
        h.rig.sent();

        // What it sends may come back late, in between, and must not add up to a push.
        let before = h.capture.injected.get();
        for n in 1..20 {
            let outward = 50.0;
            h.captured(Captured::Push {
                edge: Edge::Left,
                outward,
                position: None,
                corner: false,
                held: free,
            })
            .await;
            for _ in 0..2 {
                let moved = json!({"route": 1, "moveSeq": n, "dx": 0.0, "dy": f64::from(n)});
                h.rig.packet(packet::TYPE_KVM_MOVE, moved).await;
            }
            assert_eq!(
                h.capture.injected.get(),
                before + n,
                "a packet that comes twice is nothing new"
            );
            h.now += Duration::from_millis(50);
        }
        assert_eq!(h.state(), "driven");

        // Not far enough, too soon, and with a pause.
        h.now += Duration::from_secs(1);
        for (outward, pause) in [(50.0, 700), (50.0, 10), (50.0, 0)] {
            let (edge, held) = (Edge::Left, free);
            h.captured(Captured::Push {
                edge,
                outward,
                position: None,
                corner: false,
                held,
            })
            .await;
            assert_eq!(h.state(), "driven");
            h.now += Duration::from_millis(pause);
        }
        assert_eq!(
            h.capture.take(),
            Vec::<String>::new(),
            "it is held meanwhile"
        );

        // The other computer leaves in the middle: the same push goes on.
        h.rig
            .packet(packet::TYPE_KVM_LEAVE, json!({"route": 1}))
            .await;
        assert_eq!(h.state(), "home");
        h.hand_pushes(Edge::Left, free).await;
        assert_eq!(
            (h.state().as_str(), h.sent_types()),
            ("driving", vec!["enter".to_owned()])
        );
    }

    #[tokio::test]
    async fn a_hand_that_was_seen_at_the_edge_has_its_pointer_at_once() {
        let mut h = Home::driven_from("left").await;
        h.now += Duration::from_secs(1);
        h.captured(Captured::Motion { dx: 1.0, dy: 0.0 }).await;
        assert_eq!(h.state(), "driven", "one pixel is no hand");
        h.capture.take();
        h.captured(Captured::Motion { dx: 9.0, dy: 0.0 }).await;
        assert_eq!(
            (h.state().as_str(), h.capture.take()),
            ("home", vec!["let go".to_owned()])
        );
    }

    #[tokio::test]
    #[cfg(target_os = "linux")]
    async fn a_window_that_covered_the_screen_is_forgotten_and_nothing_else() {
        for (why, kept) in [("covered", Value::Null), ("lost", json!("lost"))] {
            for closes in [false, true] {
                let mut h = Home::new().await;
                h.rig.mgr.sending.last_end = json!({ "why": why, "device": PEER, "at": 1 });
                match closes {
                    true => h.rig.mgr.close_capture("test".into()).await,
                    false => h.rig.mgr.on_captured(Captured::Uncovered, h.now).await,
                }
                assert_eq!(h.last_end(), kept, "{why}, closed: {closes}");
            }
        }
    }

    #[tokio::test]
    async fn what_the_other_computer_sends_waits_until_home_has_the_input() {
        let press = |pressed| InjectOp::Key { code: 30, pressed };
        let mut h = Home::driven_from("left").await;
        h.capture.is_away.set(true);
        h.peer_key(3, true).await;
        h.peer_key(4, false).await;
        assert_eq!(h.rig.rec.take(), [], "we would get it ourselves");
        assert_eq!(h.capture.injected.get(), 4, "the push here ends");
        h.captured(Captured::Home).await;
        assert_eq!(h.rig.rec.take(), [], "the hand pushes on");
        // What comes now is behind it.
        h.capture.is_away.set(false);
        h.peer_key(5, true).await;
        assert_eq!(h.rig.rec.take(), [press(true), press(false), press(true)]);
        h.capture.is_away.set(true);
        h.peer_key(6, false).await;
        h.peer_key(7, true).await;
        h.capture.is_away.set(false);
        h.captured(Captured::Home).await;
        assert_eq!(h.rig.rec.take(), [press(false), press(true)]);
        assert_eq!(
            h.capture.injected.get(),
            9,
            "it may come back to us only now"
        );
        h.captured(Captured::Home).await;
        assert_eq!(h.rig.rec.take(), [], "once");

        // Its session ends, and the capture, too: the key is let go all the same.
        h.capture.is_away.set(true);
        h.rig
            .packet(packet::TYPE_KVM_LEAVE, json!({"route": 1}))
            .await;
        assert_eq!(h.rig.rec.take(), []);
        h.rig.mgr.close_capture("test".into()).await;
        assert_eq!(h.rig.rec.take(), [press(false)]);

        // The hand takes the computer back before that, and does not go over.
        let mut h = Home::driven_from("left").await;
        h.capture.is_away.set(true);
        h.peer_key(3, true).await;
        h.peer_key(4, false).await;
        h.hand_pushes(Edge::Left, Held::default()).await;
        assert_eq!((h.state().as_str(), h.rig.rec.take()), ("home", vec![]));
        h.capture.is_away.set(false);
        h.captured(Captured::Home).await;
        assert_eq!(h.rig.rec.take(), [press(false)], "nothing is typed then");
    }

    /// What waits is typed only if the other computer has left by itself.
    #[tokio::test]
    async fn nothing_that_waits_is_typed_after_the_end() {
        let key = |code, pressed| InjectOp::Key { code, pressed };
        for end in ["leaves", "locked", "gone", "off", "stuck"] {
            let mut h = Home::driven_from("left").await;
            h.capture.is_away.set(true);
            h.peer_key(3, true).await;
            let route = json!({"route": 1});
            let locked = Captured::Hindered("the screen is locked".into());
            match end {
                "leaves" => h.rig.packet(packet::TYPE_KVM_LEAVE, route).await,
                "locked" => h.captured(locked).await,
                "gone" => h.rig.mgr.on_link_lost(PEER).await,
                // Home never takes it back.
                "stuck" => {
                    let off = h.rig.mgr.stop_receiving();
                    let off = tokio::time::timeout(Duration::from_secs(5), off).await;
                    off.expect("a wait without an end");
                }
                _ => {
                    h.capture.take();
                    let home = async {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        let early = h.rig.rec.take();
                        let is_key = |op: &InjectOp| matches!(op, InjectOp::Key { .. });
                        assert!(!early.iter().any(is_key), "it is not home yet: {early:?}");
                        h.capture.is_away.set(false);
                    };
                    tokio::join!(h.rig.mgr.stop_receiving(), home);
                    assert!(h.capture.take().contains(&"let go".to_owned()));
                }
            }
            h.capture.is_away.set(false);
            h.captured(Captured::Home).await;
            let typed = h.rig.rec.take();
            assert_eq!(typed.contains(&key(30, true)), end == "leaves", "{end}");
            assert_eq!(typed.last(), Some(&key(30, false)), "{end}: it is let go");
        }
    }

    #[tokio::test]
    async fn a_button_that_was_let_go_and_came_to_us_is_let_go_at_home() {
        let button = |pressed| InjectOp::Button { code: 272, pressed };
        let mut h = Home::driven_from("left").await;
        h.capture.is_away.set(true);
        h.captured(Captured::Swallowed(button(false))).await;
        assert_eq!(h.rig.rec.take(), [button(true)], "to us, too");
        h.capture.is_away.set(false);
        h.captured(Captured::Home).await;
        assert_eq!(h.rig.rec.take(), [button(false)]);
        assert_eq!(h.state(), "driven");
    }

    #[tokio::test]
    async fn a_key_that_came_to_us_is_sent_home_again() {
        let key = |code, pressed| InjectOp::Key { code, pressed };
        let mut h = Home::driven_from("left").await;
        h.swaps();
        // Control over there is Super here.
        let (sent, code) = (29, 125);
        for (seq, pressed) in [(3, true), (4, false)] {
            h.peer_types(seq, sent, pressed).await;
            h.rig.rec.take();
            h.capture.is_away.set(true);
            // First the other one, which is not how it is now.
            for pressed in [!pressed, pressed] {
                h.captured(Captured::Swallowed(key(code, pressed))).await;
            }
            assert_eq!(h.rig.rec.take(), [key(code, !pressed)], "to us, too");
            h.capture.is_away.set(false);
            h.captured(Captured::Home).await;
            assert_eq!(h.rig.rec.take(), [key(code, pressed)]);
        }
    }

    #[tokio::test]
    async fn what_waits_is_swapped_like_the_rest() {
        let mut h = Home::driven_from("left").await;
        h.swaps();
        h.capture.is_away.set(true);
        h.peer_types(3, 29, true).await;
        h.capture.is_away.set(false);
        h.captured(Captured::Home).await;
        let (code, pressed) = (125, true);
        assert_eq!(h.rig.rec.take(), [InjectOp::Key { code, pressed }]);
    }

    #[tokio::test]
    async fn nothing_that_waits_is_typed_when_the_capture_closes() {
        let mut h = Home::driven_from("left").await;
        h.capture.is_away.set(true);
        h.peer_types(3, 30, true).await;
        h.peer_types(4, 30, false).await;
        h.rig.mgr.close_capture("test".into()).await;
        let (code, pressed) = (30, false);
        assert_eq!(h.rig.rec.take(), [InjectOp::Key { code, pressed }]);
    }

    #[tokio::test]
    async fn what_waits_is_not_for_the_next_backend() {
        let mut h = Home::driven_from("left").await;
        h.capture.is_away.set(true);
        h.peer_key(3, true).await;
        h.rig.mgr.close_backend("test".to_owned()).await;
        assert_eq!(h.rig.mgr.sending.waiting, []);
    }

    // Capture.swift checkReturn(), called by InjectRelative.swift with the place after the motion.
    #[tokio::test]
    async fn a_mac_notices_the_push_in_what_it_injects() {
        /// Five motions, each of which leaves the pointer at `x`, 300 from the top.
        async fn moves(h: &mut Home, dx: f64, x: f64) {
            for _ in 0..5 {
                h.now += Duration::from_millis(50);
                if let Some(place) = &mut *h.rig.rec.place.borrow_mut() {
                    place.1 = x;
                }
                let ops = [InjectOp::Move { dx, dy: 0.0 }];
                h.rig.mgr.on_injected(&ops, h.now).await;
            }
        }
        async fn driven() -> Home {
            let display = ScreenRect {
                x: 0,
                y: 0,
                width: 1001,
                height: 601,
            };
            let h = Home::driven().await;
            *h.rig.rec.place.borrow_mut() = Some((vec![display], 500.0, 300.0));
            h
        }
        let back = [("return".to_owned(), json!({"route": 1, "position": 0.5}))];

        let mut h = driven().await;
        moves(&mut h, -50.0, 500.0).await;
        assert_eq!(h.state(), "driven", "somewhere in the middle");
        moves(&mut h, 50.0, 1000.0).await;
        assert_eq!(h.state(), "driven", "the other edge does not lead back");
        moves(&mut h, -10.0, 0.0).await;
        assert_eq!(h.state(), "driven", "50 px");
        moves(&mut h, -10.0, 0.0).await;
        assert_eq!(h.rig.sent(), back);
        assert_eq!(h.state(), "home");

        // A step back in between.
        let mut h = driven().await;
        moves(&mut h, -10.0, 0.0).await;
        moves(&mut h, 2.0, 10.0).await;
        moves(&mut h, -10.0, 0.0).await;
        assert_eq!(h.state(), "driven", "50 px: the push started again");

        // A second display appears beyond the edge during the push: the desktop goes on there.
        let mut h = driven().await;
        moves(&mut h, -10.0, 0.0).await;
        let second = ScreenRect {
            x: -800,
            y: 0,
            width: 800,
            height: 601,
        };
        if let Some(place) = &mut *h.rig.rec.place.borrow_mut() {
            place.0.push(second);
        }
        moves(&mut h, -10.0, 0.0).await;
        assert_eq!(h.state(), "driven", "an inner edge");
        moves(&mut h, -11.0, -800.0).await;
        assert_eq!(h.state(), "driven", "55 px: the push started again");
        moves(&mut h, -11.0, -800.0).await;
        assert_eq!(h.state(), "home", "the edge is further out now");

        // The rules of every edge count here, too.
        let mut h = driven().await;
        let lock = json!({"route": 1, "on": true});
        h.rig.packet(packet::TYPE_KVM_LOCK, lock).await;
        moves(&mut h, -50.0, 0.0).await;
        assert_eq!(h.state(), "driven");
    }

    // kvm.js "local input takes control back"; localwatch.c.
    #[tokio::test]
    async fn using_this_computer_takes_it_back() {
        let returned = json!({"route": 1});
        let mut h = Home::driven().await;
        h.captured(Captured::Motion { dx: 2.0, dy: 1.0 }).await;
        assert_eq!(h.state(), "driven", "only bumped");
        h.captured(Captured::Motion { dx: 2.0, dy: 1.0 }).await;
        h.assert_given_back("mouse", returned.clone());

        let mut h = Home::driven().await;
        let click = EventKind::Button {
            code: 272,
            pressed: true,
        };
        h.captured(Captured::Event(click)).await;
        h.assert_given_back("click", returned.clone());

        let mut h = Home::driven().await;
        for code in [30, CTRL, ALT, SUPER] {
            h.key(code, true).await;
        }
        assert_eq!(h.state(), "driven", "typing goes to the program here");
        h.key(ESC, true).await;
        h.assert_given_back("chord", returned);
        assert_eq!(
            h.rig.mgr.status_json()["send"],
            true,
            "only their session ends"
        );
    }

    // A driving computer must not be able to keep it by entering again.
    #[tokio::test]
    async fn entering_again_does_not_stop_the_user_here() {
        let mut h = Home::driven().await;
        for code in [CTRL, ALT, SUPER] {
            h.key(code, true).await;
        }
        h.rig.packet(packet::TYPE_KVM_ENTER, enter(2)).await;
        let leave = json!({"route": 2});
        h.rig.packet(packet::TYPE_KVM_LEAVE, leave).await;
        assert_eq!(h.state(), "home");
        h.rig.packet(packet::TYPE_KVM_ENTER, enter(3)).await;
        assert!(h.rig.rec.listens.get(), "to this one as well");
        h.rig.sent();
        h.key(ESC, true).await;
        assert_eq!(
            h.rig.sent(),
            [("return".to_owned(), json!({"route": 3}))],
            "the chord still counts"
        );

        h.rig.packet(packet::TYPE_KVM_ENTER, enter(4)).await;
        assert_eq!(h.state(), "home");
        assert_eq!(
            h.rig.sent(),
            [("return".to_owned(), json!({"route": 4}))],
            "refused at once"
        );
        let later = h.now + TAKEN_BACK;
        assert_eq!(h.rig.mgr.sending.refuses(PEER, later), None);
    }

    impl Home {
        /// `PEER` comes in, the mouse here is used `after` that, and `PEER` has to wait for so many seconds.
        async fn wins(&mut self, after: Duration) -> u64 {
            let now = self.now;
            self.rig.mgr.on_driven(PEER, Edge::Left, now).await;
            self.now += after;
            self.captured(Captured::Motion { dx: 9.0, dy: 0.0 }).await;
            assert_eq!(self.state(), "home");
            self.waits()
        }

        fn waits(&self) -> u64 {
            let refuses = |device, s| {
                let at = self.now + Duration::from_secs(s);
                self.rig.mgr.sending.refuses(device, at)
            };
            assert_eq!(refuses("another", 1), None);
            let wait = (0..99).find(|s| refuses(PEER, *s).is_none());
            for s in 1..wait.expect("an end") {
                assert_eq!(refuses(PEER, s), Some(json!({"why": "not_now"})));
            }
            wait.expect("an end")
        }
    }

    // In with one mouse, 5 s of work, a touch of the other mouse, and back 5 s later.
    #[tokio::test]
    async fn who_works_at_both_computers_does_not_wait() {
        let mut h = Home::new().await;
        for _ in 0..6 {
            assert_eq!(h.wins(Duration::from_secs(5)).await, 1);
            h.now += Duration::from_secs(5);
        }
        // Also after a visit that was sent home twice.
        for (pause, after, wait) in [(10, 400, 1), (5, 400, 2), (5, 2000, 1)] {
            h.now += Duration::from_secs(pause);
            let after = Duration::from_millis(after);
            assert_eq!(h.wins(after).await, wait);
        }
        // How long the one before was here does not count.
        h.now += Duration::from_secs(2);
        let now = h.now;
        h.rig.mgr.on_driven("another", Edge::Left, now).await;
        h.now += Duration::from_secs(3);
        assert_eq!(h.wins(Duration::from_millis(400)).await, 2);
    }

    #[tokio::test]
    async fn who_has_to_wait_is_told_so_also_over_a_new_link() {
        let mut h = Home::new().await;
        let wait = Duration::from_secs(4);
        let until = Instant::now() + wait;
        h.rig.mgr.sending.waits = vec![(PEER.to_owned(), until, wait)];
        h.rig.packet(packet::TYPE_KVM_ENTER, enter(1)).await;
        let refused = json!({"route": 1, "why": "not_now"});
        assert_eq!(h.rig.sent(), [("return".to_owned(), refused)]);
        assert_eq!(h.state(), "home");
        h.rig.mgr.on_link_lost(PEER).await;
        assert!(h.rig.mgr.sending.refuses(PEER, Instant::now()).is_some());
    }

    // It was no hand.
    #[tokio::test]
    async fn what_the_desktop_ends_does_not_count() {
        let mut h = Home::driven().await;
        h.captured(Captured::Hindered("no thread".into())).await;
        assert_eq!(
            (h.state().as_str(), h.rig.mgr.sending.waits.len()),
            ("home", 0)
        );
    }

    #[tokio::test]
    async fn guests_who_take_turns_do_not_keep_it_from_the_hand() {
        let mut h = Home::new().await;
        let mut lost = 0;
        // One minute. The next one comes in after 200 ms, while the hand here moves.
        for turn in 0..300 {
            let (guest, now) = ([PEER, "another"][turn % 2], h.now);
            if h.rig.mgr.sending.refuses(guest, now).is_none() {
                h.rig.mgr.on_driven(guest, Edge::Left, now).await;
            }
            lost += u32::from(h.state() == "driven");
            h.now += Duration::from_millis(200);
            h.captured(Captured::Motion { dx: 9.0, dy: 0.0 }).await;
        }
        assert!((5..30).contains(&lost), "{lost} of 300");
    }

    // Else it would have the pointer for a third of a second each time, without an end.
    #[tokio::test]
    async fn who_comes_in_again_and_again_waits_longer_each_time() {
        let soon = Duration::from_millis(400);
        let mut h = Home::new().await;
        for wait in [1, 2, 4, 8, 16, 30, 30] {
            assert_eq!(h.wins(soon).await, wait);
            h.now += Duration::from_secs(wait);
        }
        // A visit in peace, and it begins anew.
        assert_eq!(h.wins(SOON).await, 1);
        h.now += Duration::from_secs(1);
        assert_eq!(h.wins(soon).await, 2);

        // Going over there oneself: only this one is forgotten.
        let until = h.now + LONGEST_WAIT;
        let another = ("another".to_owned(), until, LONGEST_WAIT);
        h.rig.mgr.sending.waits.push(another.clone());
        h.push(Edge::Right).await;
        assert_eq!(h.state(), "driving");
        assert_eq!(h.rig.mgr.sending.waits, [another]);
        h.rig.mgr.sending.waits.clear();
        h.rig.mgr.go_home("test", None).await;
        assert_eq!(h.wins(soon).await, 1);

        // The emergency keys count, too.
        for wait in [2, 4] {
            h.now += Duration::from_secs(wait / 2);
            let now = h.now;
            h.rig.mgr.on_driven(PEER, Edge::Left, now).await;
            for (code, pressed) in [CTRL, ALT, SUPER, ESC].map(|code| (code, true)) {
                h.key(code, pressed).await;
            }
            assert_eq!((h.state().as_str(), h.waits()), ("home", wait));
        }
        // So does a click.
        h.now += Duration::from_secs(4);
        let now = h.now;
        h.rig.mgr.on_driven(PEER, Edge::Left, now).await;
        h.now += Duration::from_millis(400);
        let (code, pressed) = (0x110, true);
        h.captured(Captured::Event(EventKind::Button { code, pressed }))
            .await;
        assert_eq!((h.state().as_str(), h.waits()), ("home", 8));
    }

    #[tokio::test]
    async fn a_push_does_not_go_on_after_unpairing() {
        let mut h = Home::new().await;
        h.now += Duration::from_secs(1);
        h.push_by(Edge::Right, 100.0).await;
        h.rig.mgr.on_link_lost(PEER).await;
        h.now += Duration::from_millis(100);
        h.push_by(Edge::Right, 100.0).await;
        assert_eq!((h.state().as_str(), h.rig.sent()), ("home", vec![]));
        assert_eq!(h.capture.take(), ["let go"]);
    }

    #[tokio::test]
    async fn only_a_second_opening_in_a_second_waits() {
        let mut h = Home::driven().await;
        let sending = &mut h.rig.mgr.sending;
        sending.open_at = None;
        let start = Instant::now();
        for (after, at) in [(0, 0), (10, 1000), (1500, 2000), (3500, 3500), (3999, 4500)] {
            let ms = |ms| start + Duration::from_millis(ms);
            assert_eq!(sending.next_opening(ms(after)), ms(at), "{after} ms");
        }
    }

    // Each try can be a question to the user, who has just said no.
    #[tokio::test]
    async fn a_mac_tries_a_failed_capture_again_every_two_seconds() {
        let mut h = Home::driven().await;
        let sending = &mut h.rig.mgr.sending;
        let start = Instant::now();
        assert!(!sending.may_try(start), "nothing failed");
        for (after, may) in [
            (0, true),
            (1900, false),
            (2000, true),
            (3900, false),
            (4000, true),
        ] {
            sending.failed = true;
            assert_eq!(
                sending.may_try(start + Duration::from_millis(after)),
                may,
                "{after} ms"
            );
            assert_eq!(sending.failed, !may);
        }
    }

    /// With the app closed nobody asks, so the clock has to do it.
    #[tokio::test]
    async fn a_capture_that_hung_is_tried_again_by_the_clock() {
        let tries = async {
            for (why, is_tried) in [("mouse_hung", true), ("not_possible", false)] {
                let mut h = Home::new().await;
                h.rig.mgr.sending.opening = false;
                assert_eq!(h.rig.mgr.next_timer_deadline(), None);
                h.captured(Captured::Closed(Reason::new(why, "it hangs")))
                    .await;
                let status = h.rig.mgr.status_json();
                assert_eq!(status["captureWhy"], why);
                let at = h.rig.mgr.next_timer_deadline();
                let now = Instant::now();
                assert_eq!(at.is_some_and(|at| at <= now), is_tried);
                // The clock may be asked a moment earlier than all this.
                let now = now.checked_sub(Duration::from_secs(1)).unwrap_or(now);
                h.rig.mgr.tick(now).await;
                assert_eq!(h.rig.mgr.sending.opening, is_tried, "{why}");
                // It hangs still: not at once, but every two seconds.
                if is_tried {
                    let hangs = Capture::none(Reason::new(why, "it still hangs"));
                    h.rig.mgr.on_capture_opened(hangs).await;
                    for (after, is_time) in [(1900, false), (2000, true)] {
                        h.rig.mgr.tick(now + Duration::from_millis(after)).await;
                        assert_eq!(h.rig.mgr.sending.opening, is_time, "{after} ms");
                    }
                }
            }
        };
        tokio::task::LocalSet::new().run_until(tries).await;
    }

    #[tokio::test]
    async fn a_refused_capture_is_not_asked_for_again() {
        let mut h = Home::driven().await;
        h.tried_just_now();
        h.rig.mgr.sending.opening = true;
        h.rig.mgr.on_capture_opened(Capture::none("refused")).await;
        assert!(!h.rig.mgr.sending.opening);
        h.rig.hold_key(2).await;
        assert!(!h.rig.mgr.sending.opening, "nor when it is entered again");
    }

    fn button(pressed: bool) -> InjectOp {
        let code = 0x110;
        InjectOp::Button { code, pressed }
    }

    #[tokio::test]
    async fn a_button_that_was_held_at_home_brings_the_pointer_back_and_is_let_go_there() {
        let mut h = Home::driving().await;
        h.captured(Captured::MissedRelease(0x110)).await;
        assert_eq!(h.rig.rec.take(), [button(true)], "only the capture sees it");
        h.assert_home_once("held", true, "stop Right 0.25");
        assert_eq!(h.last_end(), Value::Null, "the user did it");
        h.captured(Captured::GiveRelease(0x110)).await;
        assert_eq!(h.rig.rec.take(), [button(false)]);
    }

    #[tokio::test]
    async fn a_button_is_let_go_at_home_if_the_capture_ends_during_the_repair() {
        for end in ["off", "closed", "stop"] {
            let mut h = Home::driving().await;
            h.captured(Captured::MissedRelease(0x110)).await;
            assert_eq!(h.rig.rec.take(), [button(true)]);
            match end {
                "off" => {
                    let mut config = settings("right");
                    config.send = false;
                    h.rig.mgr.configure_sending(config).await;
                }
                "closed" => h.captured(Captured::Closed("ended".into())).await,
                _ => h.rig.mgr.shutdown().await,
            }
            assert_eq!(h.rig.rec.take(), [button(false)], "{end}");
        }
    }

    #[tokio::test]
    async fn a_button_let_go_during_the_push_ends_the_push() {
        for missed in [false, true] {
            let mut h = Home::new().await;
            for n in 0..4 {
                if missed && n == 3 {
                    h.captured(Captured::MissedRelease(0x110)).await;
                    assert_eq!(h.rig.rec.take(), [button(true)]);
                }
                h.push_by(Edge::Right, 50.0).await;
                h.now += Duration::from_millis(50);
            }
            assert_eq!(h.state() == "home", missed, "the push starts again");
        }

        // The same if home says at the next touch of the edge that something is held.
        let mut h = Home::new().await;
        h.push_by(Edge::Right, 50.0).await;
        h.capture.take();
        let button = true;
        let held = Held {
            button,
            ..Held::default()
        };
        let (edge, outward, position) = (Edge::Right, 0.0, None);
        h.captured(Captured::Push {
            edge,
            outward,
            position,
            corner: false,
            held,
        })
        .await;
        assert_eq!(h.capture.take(), ["let go"]);
        h.now += Duration::from_millis(200);
        h.push_by(Edge::Right, 50.0).await;
        assert_eq!(h.state(), "home");

        h.captured(Captured::TakeAgain(Edge::Right, 8.0)).await;
        let (dx, dy) = (8.0, 0.0);
        assert_eq!(h.rig.rec.take(), [InjectOp::Move { dx, dy }], "outward");
    }

    #[tokio::test]
    async fn without_the_right_to_inject_the_input_is_only_given_back() {
        let mut h = Home::driving().await;
        h.rig.mgr.backend = super::super::Backend::none("receive off");
        h.captured(Captured::MissedRelease(0x110)).await;
        assert_eq!(h.capture.take(), ["cannot repair", "stop Right 0.25"]);
        assert_eq!(h.state(), "home");
    }

    #[tokio::test]
    async fn receiving_off_or_broken_gives_back() {
        let mut h = Home::driven().await;
        h.rig.mgr.stop_receiving().await;
        assert_eq!(h.rig.sent(), [("return".to_owned(), json!({"route": 1}))]);
        assert_eq!(h.state(), "home");

        let mut h = Home::driven().await;
        h.rig
            .packet(packet::TYPE_KVM_LEAVE, json!({"route": 1}))
            .await;
        assert_eq!(h.rig.sent(), [], "it knows");
        assert_eq!(h.state(), "home");
    }

    #[tokio::test]
    async fn the_last_computer_to_come_drives() {
        let mut h = Home::driven().await;
        h.rig.link("other", None).await;
        let enter = json!({"route": 1, "edge": "top", "position": 0.5});
        let body = enter.as_object().expect("object").clone();
        let enter = Packet::new(packet::TYPE_KVM_ENTER, body);
        h.rig
            .mgr
            .handle_packet("other", enter, Instant::now())
            .await;
        assert_eq!(h.rig.rec.take()[0], key(false), "released first");
        assert_eq!(h.sent_types(), ["lane", "return"]);
        let status = h.rig.mgr.status_json();
        assert_eq!(
            (&status["state"], &status["device"]),
            (&json!("driven"), &json!("other"))
        );
        assert_eq!(h.capture.watched.borrow().back, Some(Edge::Top));
    }

    // It helps a computer whose lane is blocked to know that this one is alive.
    #[tokio::test]
    async fn a_tls_ping_is_answered_while_driven() {
        let mut h = Home::driven().await;
        for route in [1, 2] {
            h.rig
                .packet(packet::TYPE_KVM_PING, json!({"route": route}))
                .await;
        }
        assert_eq!(h.rig.sent(), [("pong".to_owned(), json!({"route": 1}))]);
    }

    #[tokio::test]
    async fn cross_modifier_reaches_the_edge() {
        let mut h = Home::new().await;
        let mut config = settings("right");
        config.cross_modifier = "control".to_owned();
        h.rig.mgr.apply_config(config).await;
        h.push(Edge::Right).await;
        assert_eq!(h.state(), "home");
    }

    #[tokio::test]
    async fn a_tls_pong_keeps_it_alive() {
        let mut h = Home::driving().await;
        let start = Instant::now();
        h.accept(0).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        h.rig
            .packet(packet::TYPE_KVM_PONG, json!({"route": 1}))
            .await;
        h.rig.mgr.tick(start + Duration::from_millis(2100)).await;
        assert_eq!(h.state(), "driving");
    }

    #[tokio::test]
    async fn on_wayland_the_moves_that_arrive_are_the_push() {
        let mut h = Home::driven().await;
        tokio::time::sleep(Duration::from_millis(510)).await;
        h.captured(Captured::AtBackEdge(None)).await;
        for n in 1..=5 {
            let body = json!({"route": 1, "moveSeq": n, "dx": -50 * n, "dy": 0});
            h.rig.packet(packet::TYPE_KVM_MOVE, body).await;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(h.state(), "home");
    }

    #[tokio::test]
    async fn receive_off_while_driving_keeps_the_lane() {
        let mut h = Home::driving().await;
        h.rig.mgr.stop_receiving().await;
        assert!(h.rig.mgr.lane_socket.is_some());
        assert_eq!(h.state(), "driving");
    }

    #[tokio::test]
    async fn entering_again_keeps_the_mouse_grace() {
        let mut h = Home::driven().await;
        tokio::time::sleep(Duration::from_millis(310)).await;
        let enter = json!({"route": 2, "edge": "left", "position": 0.5});
        h.rig.packet(packet::TYPE_KVM_ENTER, enter).await;
        h.now = Instant::now();
        let (code, pressed) = (272, true);
        h.captured(Captured::Event(EventKind::Button { code, pressed }))
            .await;
        assert_eq!(h.state(), "home");
    }

    #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
    #[tokio::test]
    async fn the_pointer_is_home_when_the_desktop_ends_the_capture() {
        let mut h = Home::driving().await;
        h.captured(Captured::Ended).await;
        assert_eq!(h.state(), "home");
    }

    #[tokio::test]
    async fn a_capture_that_ended_is_not_asked_for_again() {
        let mut h = Home::driven().await;
        h.tried_just_now();
        h.rig.mgr.sending.opening = false;
        h.captured(Captured::Closed("gone".into())).await;
        h.rig.hold_key(2).await;
        assert!(!h.rig.mgr.sending.opening);
    }

    #[cfg(feature = "drag")]
    mod drags {
        use std::cell::{Cell, RefCell};
        use std::sync::Arc;

        use tokio::sync::mpsc::UnboundedReceiver;
        use tokio::task::LocalSet;

        use super::super::super::carry::tests::Fake;
        use super::super::super::news::About;
        use super::*;

        const LEFT: u16 = 272;

        /// A [`Home`] whose neighbour gets dragged files.
        struct Drags {
            home: Home,
            mac: Arc<Fake>,
            ctl: UnboundedReceiver<KvmCtl>,
            /// Where files went, and how many.
            sent: Rc<RefCell<Vec<(String, usize)>>>,
            /// What the daemon answers to both questions.
            refuses: Rc<Cell<Option<&'static str>>>,
        }

        impl Drags {
            async fn new() -> Self {
                let mut home = Home::new().await;
                let (ctl_tx, ctl) = mpsc::unbounded_channel();
                home.rig.mgr.ctl_tx = ctl_tx;
                let mac = Fake::new();
                *home.capture.system.borrow_mut() = Some(Arc::clone(&mac) as _);
                let (sent, refuses) = (Rc::default(), Rc::default());
                let answers: Rc<Cell<Option<&'static str>>> = Rc::clone(&refuses);
                let list: Rc<RefCell<Vec<_>>> = Rc::clone(&sent);
                home.rig.mgr.files = Some(Rc::new(move |device, paths, sends| {
                    if sends {
                        list.borrow_mut().push((device, paths.len()));
                    }
                    let answer = answers.get().map(|why| Reason::new(why, "a test"));
                    Box::pin(std::future::ready(answer.map_or(Ok(()), Err)))
                }));
                home.rig.mgr.apply_config(Self::settings()).await;
                assert_eq!(home.capture.watched.borrow().drags, [Edge::Right]);
                home.capture.take();
                Self {
                    home,
                    mac,
                    ctl,
                    sent,
                    refuses,
                }
            }

            /// At the top edge is another computer, which is not there now.
            fn settings() -> KvmConfig {
                let mut settings = settings("right");
                settings.drags = vec![PEER.to_owned(), "other".to_owned()];
                let top = "top".to_owned();
                settings.neighbours.insert(top, "other".to_owned());
                settings
            }

            async fn drag_by(&mut self, outward: f64, position: Option<f64>) {
                let held = Held {
                    button: true,
                    caps_lock: Some(true),
                    ..Held::default()
                };
                let edge = Edge::Right;
                let push = Captured::Push {
                    edge,
                    outward,
                    position,
                    corner: false,
                    held,
                };
                self.home.captured(push).await;
            }

            /// Pushes with a drag for long enough to be asked about.
            async fn push(&mut self) {
                self.home.now += Duration::from_secs(1);
                for _ in 0..4 {
                    self.drag_by(50.0, Some(0.25)).await;
                    self.home.now += Duration::from_millis(50);
                }
            }

            /// The next message to the daemon's loop.
            async fn answered(&mut self) {
                let ctl = tokio::time::timeout(Duration::from_secs(10), self.ctl.recv()).await;
                let ctl = ctl.expect("nobody was asked").expect("open");
                self.home.rig.mgr.handle_ctl(ctl).await;
            }

            async fn carrying(accepted: bool) -> Self {
                let mut drags = Self::new().await;
                drags.push().await;
                assert_eq!(drags.home.state(), "home", "the drag has not ended yet");
                drags.answered().await;
                assert_eq!(drags.home.state(), "driving");
                assert_eq!(drags.home.capture.take(), ["start"]);
                let sent = drags.home.rig.sent();
                let types: Vec<_> = sent.iter().map(|(name, _)| name.as_str()).collect();
                assert_eq!(types, ["enter"], "nothing of a button");
                assert_eq!(sent[0].1["files"], 2);
                assert_eq!(sent[0].1["capsLock"], true);
                if accepted {
                    let lane = json!({ "route": 1, "lanePort": 0 });
                    drags.home.rig.packet(packet::TYPE_KVM_LANE, lane).await;
                }
                drags
            }

            async fn button(&mut self, code: u16, pressed: bool) {
                let kind = EventKind::Button { code, pressed };
                self.home.captured(Captured::Event(kind)).await;
            }

            /// Lets go. The other computer hears of no button, only `says`: how many files come now.
            async fn assert_let_go(&mut self, sent: usize, says: &[u64], case: &str) {
                self.home.rig.sent();
                self.button(LEFT, false).await;
                tokio::task::yield_now().await;
                assert_eq!(self.sent.borrow().len(), sent, "{case}");
                self.assert_says(says, case);
            }

            /// Nothing else was sent since the last look.
            fn assert_says(&mut self, files: &[u64], case: &str) {
                let sent = self.home.rig.sent();
                let ping = |n: &u64| ("ping".to_owned(), json!({ "route": 1, "files": n }));
                let expected: Vec<_> = files.iter().map(ping).collect();
                assert_eq!(sent, expected, "{case}");
            }
        }

        async fn local<T>(test: impl Future<Output = T>) -> T {
            LocalSet::new().run_until(test).await
        }

        #[tokio::test]
        async fn files_are_sent_once_when_the_button_is_let_go_over_there() {
            local(async {
                let mut drags = Drags::carrying(true).await;
                let motion = Captured::Motion { dx: 5.0, dy: 0.0 };
                drags.home.captured(motion).await;
                for pressed in [true, false] {
                    drags.button(273, pressed).await;
                }
                assert_eq!(drags.home.sent_types().len(), 3, "a move and a click");
                let looks = drags.home.rig.mgr.changes.subscribe();
                drags.assert_let_go(1, &[2], "a drop").await;
                assert!(looks.has_changed().expect("open"), "the pop-up is told");
                assert_eq!(*drags.sent.borrow(), [(PEER.to_owned(), 2)]);
                {
                    let news = drags.home.rig.mgr.news.borrow();
                    let newest = news.drags.back().map(|drag| &drag.about);
                    let goes = matches!(newest, Some(About::Goes(c)) if (&*c.device, c.files) == (PEER, 2));
                    assert!(goes && news.drags.len() == 1, "{news:?}");
                }
                assert_eq!(drags.home.state(), "driving", "the pointer stays there");
                // From now on it is an ordinary button.
                for pressed in [true, false] {
                    drags.button(LEFT, pressed).await;
                }
                assert_eq!(drags.home.sent_types(), ["events", "events"]);
                assert_eq!(drags.sent.borrow().len(), 1);
            })
            .await;
        }

        #[tokio::test]
        async fn a_press_first_means_that_the_drop_was_missed() {
            local(async {
                let mut drags = Drags::carrying(true).await;
                for pressed in [true, false] {
                    drags.button(LEFT, pressed).await;
                }
                let sent = drags.home.sent_types();
                assert_eq!(sent, ["ping", "events", "events"], "a click");
                assert!(drags.sent.borrow().is_empty());
            })
            .await;
        }

        #[tokio::test]
        async fn escape_there_sends_nothing_and_stays_here() {
            local(async {
                let mut drags = Drags::carrying(true).await;
                for pressed in [true, false] {
                    drags.home.key(ESC, pressed).await;
                }
                drags.assert_says(&[0], "Escape");
                assert_eq!(drags.home.state(), "driving");
                drags.assert_let_go(0, &[], "after Escape").await;
                // The next one is for the other computer.
                for pressed in [true, false] {
                    drags.home.key(ESC, pressed).await;
                }
                assert_eq!(drags.home.sent_types(), ["events", "events"]);
            })
            .await;
        }

        #[tokio::test]
        async fn whoever_comes_home_while_carrying_sends_nothing() {
            local(async {
                for case in ["edge", "keys", "emergency", "link", "silent", "off"] {
                    let mut drags = Drags::carrying(true).await;
                    let home = &mut drags.home;
                    match case {
                        "edge" => {
                            let back = json!({ "route": 1, "position": 0.5 });
                            home.rig.packet(packet::TYPE_KVM_RETURN, back).await;
                        }
                        "keys" => {
                            for pressed in [true, false, true, false] {
                                home.key(RIGHT_ALT, pressed).await;
                            }
                        }
                        "emergency" => {
                            for code in [CTRL, ALT, SUPER, ESC] {
                                home.key(code, true).await;
                            }
                            assert_eq!(home.last_end(), "emergency");
                        }
                        "link" => home.rig.mgr.on_link_lost(PEER).await,
                        "silent" => {
                            let later = Instant::now() + Duration::from_secs(5);
                            home.rig.mgr.tick(later).await;
                        }
                        _ => home.rig.mgr.apply_config(KvmConfig::default()).await,
                    }
                    assert_eq!(home.state(), "home", "{case}");
                    drags.assert_let_go(0, &[], case).await;
                }
            })
            .await;
        }

        #[tokio::test]
        async fn scroll_lock_keeps_the_pointer_there_and_the_files() {
            local(async {
                let mut drags = Drags::carrying(true).await;
                drags.home.key(SCROLL_LOCK, true).await;
                drags.home.key(SCROLL_LOCK, false).await;
                assert_eq!(drags.home.sent_types(), ["lock"]);
                drags.assert_let_go(1, &[2], "locked").await;
            })
            .await;
        }

        #[tokio::test]
        async fn a_refusal_is_told() {
            local(async {
                // At the edge: no Escape, and the drag goes on here.
                let mut drags = Drags::new().await;
                drags.refuses.set(Some("is_folder"));
                drags.push().await;
                drags.answered().await;
                assert_eq!(drags.home.state(), "home");
                assert_eq!(drags.home.last_end(), "is_folder");
                let stays = |drags: &Drags| {
                    let news = drags.home.rig.mgr.news.borrow();
                    let newest = news.drags.back().map(|drag| &drag.about);
                    matches!(newest, Some(About::Stays(why)) if why == "a test")
                };
                assert!(stays(&drags));
                assert!(drags.mac.world().escapes.is_empty());
                // The next push asks again.
                drags.refuses.set(None);
                drags.push().await;
                drags.answered().await;
                assert_eq!(drags.home.state(), "driving");
                assert_eq!(drags.home.last_end(), Value::Null);

                // At the drop.
                let mut drags = Drags::carrying(true).await;
                drags.refuses.set(Some("too_many"));
                drags.assert_let_go(1, &[2], "refused").await;
                drags.answered().await;
                drags.assert_says(&[0], "none will come");
                assert!(stays(&drags));
                let known = drags.home.rig.mgr.news.borrow().drags.len();
                assert_eq!(known, 1, "not also that they go");
                assert_eq!(drags.home.last_end(), "too_many");
                assert_eq!(drags.home.state(), "driving");
                // The pointer is on another one by now, or brings the next files.
                let reason = Reason::new("too_many", "a test");
                drags.home.rig.mgr.on_drop_refused("other", &reason);
                drags.assert_says(&[], "another one");
                let mut drags = Drags::carrying(true).await;
                drags.home.rig.mgr.on_drop_refused(PEER, &reason);
                drags.assert_says(&[], "the next files");
            })
            .await;
        }

        /// The push has ended before the answer. That matters only if the drag is lost, too.
        #[tokio::test]
        async fn a_late_refusal_is_told_only_after_escape() {
            local(async {
                for (why, told) in [
                    ("drag_no_end", "drag_no_end".into()),
                    ("is_folder", Value::Null),
                ] {
                    let mut drags = Drags::new().await;
                    let answer = Err(Reason::new(why, "a test"));
                    let answer = KvmCtl::DragAnswered(PEER.to_owned(), answer);
                    drags.home.rig.mgr.handle_ctl(answer).await;
                    assert_eq!(drags.home.last_end(), told, "{why}");
                }
            })
            .await;
        }

        /// With it nobody could drag files there: macOS takes a held key for something else.
        #[tokio::test]
        async fn with_a_key_for_crossing_no_file_crosses() {
            local(async {
                for flags in [0, 0x4_0000] {
                    let mut drags = Drags::new().await;
                    let mut config = Drags::settings();
                    config.cross_modifier = "control".to_owned();
                    drags.home.rig.mgr.apply_config(config).await;
                    drags.mac.world().flags = flags;
                    drags.push().await;
                    drags.answered().await;
                    assert_eq!(drags.home.state(), "home");
                    assert_eq!(drags.home.last_end(), "drag_cross_key", "{flags}");
                    assert!(drags.mac.world().escapes.is_empty());
                }
            })
            .await;
        }

        /// On GNOME our Escape needs what lets others control this computer.
        #[tokio::test]
        async fn without_the_right_to_press_escape_nothing_crosses() {
            local(async {
                let mut drags = Drags::new().await;
                drags.home.capture.injects_escape.set(true);
                drags.push().await;
                drags.answered().await;
                assert_eq!(drags.home.state(), "driving", "it has the right");

                let mut drags = Drags::new().await;
                drags.home.capture.injects_escape.set(true);
                drags.home.rig.mgr.backend = super::super::super::Backend::none("off");
                drags.push().await;
                drags.answered().await;
                assert_eq!(drags.home.state(), "home");
                assert_eq!(drags.home.last_end(), "drag_needs_control");
                assert!(drags.mac.world().escapes.is_empty());
                assert_eq!(drags.home.capture.take(), ["let go"]);
            })
            .await;
        }

        /// The capture says that home has the input again.
        #[tokio::test]
        async fn escape_is_pressed_and_let_go_at_home() {
            local(async {
                let mut drags = Drags::new().await;
                drags.home.captured(Captured::Escape).await;
                let keys = [true, false].map(|pressed| InjectOp::Key { code: 1, pressed });
                assert_eq!(drags.home.rig.rec.take(), keys);
            })
            .await;
        }

        /// GNOME holds the pointer at the edge, so every push that ends must give it back.
        #[tokio::test]
        async fn a_push_that_ends_lets_go_but_not_while_a_drag_is_asked_about() {
            local(async {
                let mut drags = Drags::new().await;
                drags.drag_by(50.0, Some(0.5)).await;
                assert!(drags.home.capture.take().is_empty(), "it goes on");
                drags.drag_by(-1.0, None).await;
                assert_eq!(drags.home.capture.take(), ["let go"]);
                drags.push().await;
                for _ in 0..3 {
                    drags.drag_by(1.0, Some(0.5)).await;
                }
                assert!(drags.home.capture.take().is_empty(), "asked");
                drags.answered().await;
                assert_eq!(drags.home.capture.take(), ["start"]);
            })
            .await;
        }

        #[tokio::test]
        async fn nothing_is_sent_to_a_computer_that_did_not_answer_yet() {
            local(async {
                let mut drags = Drags::carrying(false).await;
                drags.assert_let_go(0, &[0], "not accepted").await;
            })
            .await;
        }

        #[tokio::test]
        async fn a_held_button_without_files_stays_here_as_always() {
            local(async {
                let mut drags = Drags::new().await;
                // Marked text, or a window.
                drags.mac.world().drag_ends();
                drags.push().await;
                drags.answered().await;
                assert_eq!(drags.home.state(), "home");
                assert_eq!(drags.home.last_end(), Value::Null);
                assert!(drags.home.rig.mgr.news.borrow().drags.is_empty());
                assert_eq!(drags.home.capture.take(), ["let go"]);

                // The device may not get dragged files: nobody is asked.
                drags.home.rig.mgr.apply_config(settings("right")).await;
                assert!(drags.home.capture.watched.borrow().drags.is_empty());
                drags.push().await;
                assert!(drags.ctl.try_recv().is_err());
                // And the bare pointer crosses.
                drags.home.push(Edge::Right).await;
                assert_eq!(drags.home.state(), "driving");
            })
            .await;
        }

        /// The drag has got its Escape, and does not cross any more.
        #[tokio::test]
        async fn what_ends_the_push_ends_the_crossing() {
            local(async {
                for case in [
                    "leaves", "let go", "link", "off", "home", "another", "replaced",
                ] {
                    let mut drags = Drags::new().await;
                    if case == "replaced" {
                        drags.home.rig.link("other", None).await;
                    }
                    drags.push().await;
                    drags.home.capture.take();
                    // The drag has ended, and nobody has read the answer yet.
                    let answer = drags.ctl.recv().await.expect("open");
                    match case {
                        "leaves" => {
                            drags.drag_by(-1.0, None).await;
                            assert_eq!(drags.home.capture.take(), ["let go"], "at once");
                        }
                        "let go" => {
                            drags.mac.world().let_go();
                            drags.home.push_by(Edge::Right, 1.0).await;
                        }
                        "link" => {
                            drags.home.rig.mgr.on_link_lost(PEER).await;
                            drags.home.rig.link(PEER, None).await;
                        }
                        // From now on nobody tells that the pointer leaves the edge.
                        "another" => drags.home.rig.link("other", None).await,
                        "replaced" => {
                            let mut config = Drags::settings();
                            config.neighbours = settings("right").neighbours;
                            let there = config.neighbours.get_mut("right").expect("placed");
                            *there = "other".to_owned();
                            drags.home.rig.mgr.apply_config(config).await;
                        }
                        "off" => {
                            let mgr = &mut drags.home.rig.mgr;
                            mgr.apply_config(settings("right")).await;
                            mgr.apply_config(Drags::settings()).await;
                        }
                        _ => drags.home.rig.mgr.handle_ctl(KvmCtl::GoHome).await,
                    }
                    drags.home.rig.mgr.handle_ctl(answer).await;
                    assert_eq!(drags.home.state(), "home", "{case}");
                    // Who did not let go has lost their drag, and hears of it.
                    let why = match case {
                        "let go" => Value::Null,
                        _ => "drag_no_end".into(),
                    };
                    assert_eq!(drags.home.last_end(), why, "{case}");
                    assert_eq!(drags.home.capture.take().last().unwrap(), "let go");
                    drags.assert_let_go(0, &[], case).await;
                }
            })
            .await;
        }

        #[tokio::test]
        async fn a_button_let_go_while_the_capture_starts_brings_the_pointer_home() {
            local(async {
                for case in ["let go", "let go and pressed", "no capture"] {
                    let mut drags = Drags::new().await;
                    drags.push().await;
                    let ctl = drags.ctl.recv().await.expect("open");
                    match case {
                        "let go" => drags.mac.world().let_go(),
                        "let go and pressed" => drags.mac.world().press_again(),
                        _ => *drags.home.capture.refuses.borrow_mut() = Some("gone".into()),
                    }
                    drags.home.rig.mgr.handle_ctl(ctl).await;
                    assert_eq!(drags.home.state(), "home", "{case}");
                    let started: &[&str] = match case {
                        "no capture" => &["let go"],
                        _ => &["start", "stop Right 0.25", "let go"],
                    };
                    assert_eq!(drags.home.capture.take(), started, "{case}");
                    assert!(drags.home.sent_types().is_empty(), "{case}");
                    drags.assert_let_go(0, &[], case).await;
                }
            })
            .await;
        }

        #[tokio::test]
        async fn a_drag_that_waits_goes_on_here_when_nothing_is_watched_any_more() {
            local(async {
                for case in ["off", "no neighbour", "the capture ended"] {
                    let mut drags = Drags::new().await;
                    let (goes_on, hangs) = std::sync::mpsc::channel();
                    drags.mac.world().hangs = Some(hangs);
                    drags.push().await;
                    let mgr = &mut drags.home.rig.mgr;
                    match case {
                        "off" => mgr.apply_config(KvmConfig::default()).await,
                        "no neighbour" => {
                            let mut config = Drags::settings();
                            config.neighbours.clear();
                            mgr.apply_config(config).await;
                        }
                        _ => mgr.capture_failed("it ended".into()).await,
                    }
                    drop(goes_on);
                    drags.answered().await;
                    assert!(drags.mac.world().escapes.is_empty(), "{case}");
                }
            })
            .await;
        }

        #[tokio::test]
        async fn a_pasteboard_that_hangs_holds_nothing_up() {
            local(async {
                let mut drags = Drags::new().await;
                let (goes_on, hangs) = std::sync::mpsc::channel();
                drags.mac.world().hangs = Some(hangs);
                drags.push().await;
                // The bare pointer goes over and comes back meanwhile, and no other drag is asked about.
                drags.home.push(Edge::Right).await;
                assert_eq!(drags.home.state(), "driving");
                drags.home.rig.mgr.handle_ctl(KvmCtl::GoHome).await;
                drags.push().await;
                assert!(drags.ctl.try_recv().is_err());
                drop(goes_on);
                drags.answered().await;
                assert_eq!(drags.home.state(), "home");
                assert!(drags.mac.world().escapes.is_empty());
                // Now it answers again.
                drags.push().await;
                drags.answered().await;
                assert_eq!(drags.home.state(), "driving");
            })
            .await;
        }
    }
}
