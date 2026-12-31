// SPDX-License-Identifier: GPL-3.0-only

//! Being controlled comes back by itself after the desktop has ended it (GNOME, KDE): at the next crossing,
//! after a lock of the screen or when the portal has gone. Not when somebody stopped it by hand. The capture comes
//! back by the same rule, but as soon as the screen is unlocked. On KDE a lock does not end it.
//!
//! And both are open only while a paired computer is there that may use them: as long as one of them is, GNOME
//! shows its sign for sharing.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use log::{debug, info};
use tokio::time::{sleep, timeout};
use zbus::Message;

use super::edge_portal::{CALL, PORTAL_ENDED, RELEASE, SHIELD_PATH, ask, is_locked, read};
use super::remote_desktop::{RemoteDesktop, Token};
use super::wayland::{WaylandBackend, is_gnome};
use super::{Backend, KvmCtl, KvmManager, PeerState, body_u32, systems_here};
use crate::dbus;
use crate::features::Reason;
use crate::identity::KvmConfig;
use crate::json::json;
use crate::packet::{self, Packet};

/// So long an `enter` waits for the desktop. It needs 10 to 60 ms, and the other computer waits for 1 s.
const KEEP: Duration = Duration::from_millis(500);
/// GNOME ends the control first, and says up to 0.3 s later that it is locked. What a lock and a stop by hand send at the end is
/// the same. So a lock in this time after a stop is taken for the reason: no longer than it must be.
pub(super) const LOCKS: Duration = Duration::from_millis(700);
const LOOK: Duration = Duration::from_millis(100);
/// So long a permission of the desktop stays in use when the last computer that may use it has gone: the network of
/// a laptop may be away for a moment. It opens again without a question, within [`KEEP`].
const LEFT: Duration = Duration::from_secs(60);
/// The same where the desktop would ask again. A lock of the screen ends it there anyway.
const LEFT_ASKS: Duration = Duration::from_secs(600);

/// A capture cannot begin now.
pub(super) const LOCKED: &str = "locked";
const AFTER_LOCK: &str = "after_lock";
const PORTAL_GONE: &str = "portal_gone";
const NOBODY: &str = "nobody_here";

/// The app has words of its own for each.
fn because(why: &'static str) -> Reason {
    let text = match why {
        AFTER_LOCK => "the screen was locked; it comes back at the next crossing",
        PORTAL_GONE => "the portal of the desktop ended; it comes back at the next crossing",
        NOBODY => "closed; it opens when a computer is here that may use it",
        "stopped_here" => "it was stopped on this computer; to go on, allow be-controlled again",
        _ => "the desktop ended it; it may have been a lock; to go on, allow be-controlled again",
    };
    Reason::new(why, text)
}

/// What ended.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum End {
    Session,
    Portal,
    /// Nothing: it did not begin.
    Refused,
}

pub struct Desktop {
    pub bus: PathBuf,
    pub token: Token,
    /// The one for the capture.
    pub capture: Token,
    pub is_gnome: bool,
    /// GNOME or KDE on Wayland: it gives a permission, and may show that it is in use.
    pub gives: bool,
    /// [`LOCKS`]
    pub locks: Duration,
}

/// GNOME and KDE. The others give nothing, and show no sign.
fn gives(desktop: &str) -> bool {
    is_gnome(desktop) || desktop.contains("KDE")
}

async fn connect(bus: &Path) -> Option<dbus::Connection> {
    timeout(RELEASE, dbus::connect(bus)).await.ok()?.ok()
}

/// Whether a lock was why it ended, or did not begin.
pub(super) async fn was_locked(
    bus: &Path,
    is_gnome: bool,
    end: End,
    locks: Duration,
) -> Option<bool> {
    let until = Instant::now() + locks;
    let mut bus = connect(bus).await?;
    loop {
        let locked = is_locked(&mut bus, is_gnome).await;
        let is_clear = locked == Some(true) || end == End::Portal && locked.is_some();
        if is_clear || Instant::now() > until {
            return locked;
        }
        sleep(LOOK).await;
    }
}

impl Desktop {
    pub fn here() -> Result<Self, Reason> {
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        Ok(Self {
            bus: dbus::bus_path()?,
            token: Token::here()?,
            capture: Token::of_capture()?,
            is_gnome: is_gnome(&desktop),
            gives: systems_here().0 && gives(&desktop),
            locks: LOCKS,
        })
    }

    /// The permissions go with the rights. Who is only controlled needs the capture, too: the pointer goes home through it.
    /// A pause keeps them.
    pub fn forget(&self, config: &KvmConfig) {
        if config.receive || config.paused {
            return;
        }
        self.token.forget(false);
        if !config.send {
            self.capture.forget(true);
        }
    }

    /// `again`: only with the permission that is saved. Nobody waits for a question.
    pub async fn open(&self, again: bool) -> Result<RemoteDesktop, Reason> {
        RemoteDesktop::open(&self.bus, &self.token, self.is_gnome, again).await
    }

    async fn was_locked(&self, end: End) -> Option<bool> {
        was_locked(&self.bus, self.is_gnome, end, self.locks).await
    }

    /// Waits until GNOME is unlocked. `Err`: nobody can tell any more.
    async fn unlocked(&self) -> Result<(), String> {
        let mut bus = connect(&self.bus).await.ok_or("no bus")?;
        let rule = format!("type='signal',path='{SHIELD_PATH}',member='ActiveChanged'");
        let watch = dbus::to_bus("AddMatch", &rule).map_err(|e| e.to_string())?;
        ask(&mut bus, &watch, CALL).await?;
        // Who sent it does not matter: GNOME itself is asked after each.
        while is_locked(&mut bus, true).await.ok_or("no answer")? {
            let changed = |m: &Message| m.header().member().is_some_and(|m| m == "ActiveChanged");
            while !changed(&read(&mut bus).await?) {}
        }
        Ok(())
    }

    /// Never where it is locked, or where nobody can tell: only GNOME refuses that itself. After a rest (`rests`), where
    /// nothing has gone wrong, more is tried: KDE while it is locked, and GNOME without its login screen, which has no lock
    /// to ask about.
    async fn open_again(&self, rests: bool) -> Result<Backend, Reason> {
        let locked = match connect(&self.bus).await {
            Some(mut bus) => is_locked(&mut bus, self.is_gnome).await,
            None => None,
        };
        match locked {
            // KDE can be controlled while it is locked, too. It does not ask: the permission is there.
            Some(true) if self.is_gnome || !rests => Err(because(AFTER_LOCK)),
            None if !(self.is_gnome && rests) => {
                Err("the desktop does not say whether it is locked".into())
            }
            _ => {
                let portal = WaylandBackend::Portal(Box::new(self.open(true).await?));
                Ok(Backend::Wayland(portal))
            }
        }
    }
}

/// An `enter` that waits for the desktop.
struct Knock {
    device: String,
    route: u32,
    packet: Packet,
    until: Instant,
}

#[derive(Default)]
pub struct Again {
    /// The next crossing may open it again.
    may: bool,
    /// Closed because nobody was there. The next computer that may control this one opens it.
    rests: bool,
    /// Nobody is there: then the control closes, and then the capture.
    control_until: Option<Instant>,
    capture_until: Option<Instant>,
    knock: Option<Knock>,
    pub(super) desktop: Option<Rc<Desktop>>,
    /// How often the portal has ended the capture in a short time, and when last.
    portal_ends: Option<(u32, Instant)>,
}

impl Again {
    pub fn deadline(&self) -> Option<Instant> {
        let knock = self.knock.as_ref().map(|k| k.until);
        let all = [knock, self.control_until, self.capture_until];
        all.into_iter().flatten().min()
    }

    /// A person turned it on or allowed it, so the ends of the portal before that do not count.
    pub(super) fn counts_anew(&mut self) {
        self.portal_ends = None;
    }
}

impl KvmManager {
    pub(super) async fn portal_ended(&mut self, e: &str) {
        let is_portal = match &mut self.backend {
            Backend::Wayland(backend) => backend.has_portal_ended(e).await,
            _ => e == PORTAL_ENDED,
        };
        self.backend_gone(because("desktop_ended")).await;
        self.find_out(if is_portal { End::Portal } else { End::Session });
    }

    fn desktop(&mut self) -> Option<Rc<Desktop>> {
        // Unit tests may run on somebody's desktop.
        if self.again.desktop.is_none() && !cfg!(test) {
            self.again.desktop = Desktop::here().ok().map(Rc::new);
        }
        self.again.desktop.clone()
    }

    /// Also after each answer of the desktop: it may have come when the right was gone.
    pub(super) fn forget_permissions(&mut self) {
        if let Some(desktop) = self.desktop() {
            desktop.forget(&self.sending.config);
        }
    }

    /// Finds out in the background whether it was a lock.
    pub(super) fn find_out(&mut self, end: End) {
        if let Some(desktop) = self.desktop() {
            self.ask_desktop(desktop, Some(end));
        }
    }

    /// Why it ended, or else to open again. One task for both: each kind of task is 2.5 KB of program.
    fn ask_desktop(&self, desktop: Rc<Desktop>, ended: Option<End>) {
        let ctl_tx = self.ctl_tx.clone();
        let rests = self.again.rests;
        crate::task::spawn(async move {
            let _ = ctl_tx.send(match ended {
                Some(end) => KvmCtl::DesktopEnded(end, desktop.was_locked(end).await),
                None => {
                    let opened = desktop.open_again(rests).await;
                    KvmCtl::BackendOpened(opened.unwrap_or_else(Backend::none))
                }
            });
        });
    }

    pub(super) fn on_desktop_ended(&mut self, end: End, locked: Option<bool>) {
        if !self.receive || self.is_active() || self.opening {
            return;
        }
        // Without it the desktop would ask, and nobody has asked for that.
        let has_token = self.desktop().is_some_and(|d| d.token.is_saved());
        let why = match (end, locked) {
            (_, Some(true)) if has_token => AFTER_LOCK,
            (End::Portal, Some(false)) if has_token => PORTAL_GONE,
            (End::Refused, _) => return,
            (End::Session, Some(false)) => "stopped_here",
            _ => "desktop_ended",
        };
        self.again.may = matches!(why, AFTER_LOCK | PORTAL_GONE);
        let reason = because(why);
        info!("kvm: {}", reason.text);
        self.backend = Backend::none(reason);
        self.mark();
    }

    /// The desktop ended the capture (`has_ended`), or is locked, so that none can begin. It stays off until this is known.
    pub(super) fn wait_for_capture(&mut self, has_ended: bool) {
        self.sending.stopped = true;
        let Some(desktop) = self.desktop() else {
            return;
        };
        let ctl_tx = self.ctl_tx.clone();
        crate::task::spawn(async move {
            let was_locked = !has_ended || desktop.was_locked(End::Session).await == Some(true);
            if was_locked && desktop.unlocked().await.is_ok() {
                let _ = ctl_tx.send(KvmCtl::CaptureMayBegin);
            }
        });
    }

    /// The capture ended for this reason. If that was the portal, which nobody stopped, and the desktop does not ask, then it
    /// begins again after 1, 2, 4 and 8 s. After that it stays off.
    pub(super) fn capture_again(&mut self, reason: &Reason, now: Instant) {
        const TRIES: u32 = 4;
        const CALM: Duration = Duration::from_secs(60);
        let Some(desktop) = self.desktop().filter(|_| reason.text == PORTAL_ENDED) else {
            return;
        };
        let lately = self.again.portal_ends.filter(|(_, at)| now < *at + CALM);
        let tries = lately.map_or(0, |(tries, _)| tries);
        if tries == TRIES {
            return;
        }
        self.again.portal_ends = Some((tries + 1, now));
        let ctl_tx = self.ctl_tx.clone();
        crate::task::spawn(async move {
            sleep(Duration::from_secs(1 << tries)).await;
            if desktop.capture.for_a_start().await.is_some() {
                let _ = ctl_tx.send(KvmCtl::CaptureAgain);
            }
        });
    }

    /// A packet while nobody can control this computer. An `enter` opens it again in the background.
    pub(super) fn on_knock(&mut self, device: &str, packet: &Packet, now: Instant) {
        let (Some(route), Some(peer)) = (body_u32(packet, "route"), self.peers.get(device)) else {
            return;
        };
        if packet.packet_type == packet::TYPE_KVM_LEAVE {
            let knock = &mut self.again.knock;
            knock.take_if(|k| k.device == device && k.route == route);
            return;
        }
        let is_enter = packet.packet_type == packet::TYPE_KVM_ENTER;
        let may = (self.again.may || self.again.rests) && peer.may_control();
        if !is_enter || !may {
            return;
        }
        let Some(desktop) = self.desktop().filter(|d| d.token.is_saved()) else {
            return;
        };
        let mut packet = packet.clone();
        // What `handle_packet` reads of it. The rest can be long.
        let read = ["route", "edge", "position", "files", "capsLock", "scale"];
        packet.body.retain(|key, _| read.contains(&key.as_str()));
        let knock = Knock {
            device: device.to_owned(),
            route,
            packet,
            until: now + KEEP,
        };
        let before = self.again.knock.replace(knock);
        if let Some(before) = before.filter(|k| k.device != device) {
            self.turn_away(&before, "not_now");
        }
        if self.opening {
            return;
        }
        self.opening = true;
        // It goes on when nobody waits any more: the permission is good for one start.
        self.ask_desktop(desktop, None);
    }

    fn turn_away(&self, knock: &Knock, why: &str) {
        debug!("kvm: {} cannot come in: {why}", knock.device);
        let body = json!({ "why": why });
        let back = Packet::kvm(packet::TYPE_KVM_RETURN, knock.route, body);
        self.send_tls(&knock.device, back);
    }

    /// Nobody waits any more, for a while or because `device` is gone.
    pub(super) fn forget_knock(&mut self, device: Option<&str>) {
        let of = |k: &mut Knock| device.is_none_or(|device| k.device == device);
        if let Some(knock) = self.again.knock.take_if(of) {
            self.turn_away(&knock, "not_now");
        }
    }

    pub(super) fn knock_tick(&mut self, now: Instant) {
        if self.again.knock.as_ref().is_some_and(|k| now >= k.until) {
            self.forget_knock(None);
            if self.opening {
                // Nobody has to wait for so long, but for a question of the desktop.
                self.is_starting();
            }
        }
    }

    /// Nobody wants to be controlled any more.
    pub(super) fn not_again(&mut self) {
        self.forget_knock(None);
        (self.again.may, self.again.rests) = (false, false);
        self.again.control_until = None;
    }

    /// Being controlled is turned on. It opens as soon as somebody is there for it, see [`Self::hold_control`].
    pub(super) fn waits_for_somebody(&mut self) -> bool {
        self.again.rests = self.desktop().is_some_and(|desktop| desktop.gives);
        if self.again.rests {
            self.backend = Backend::none(because(NOBODY));
            self.mark();
        }
        self.again.rests
    }

    /// Somebody has just allowed it, and is here for a question of the desktop.
    pub(super) fn may_ask_now(&mut self) -> bool {
        let is_saved = self.desktop().is_some_and(|d| d.token.is_saved());
        !self.again.rests || !is_saved
    }

    /// How long a permission stays in use without anybody who may use it.
    fn left(token: &Token) -> Duration {
        if token.is_saved() { LEFT } else { LEFT_ASKS }
    }

    /// The permission to be controlled is in use only while a computer is connected that may control this one, and
    /// [the capture](Self::holds_capture) only while one is connected that this one may control, and that stands at an edge,
    /// or that may need it to go home.
    pub(super) fn hold_control(&mut self) {
        let Some(desktop) = self.desktop().filter(|desktop| desktop.gives) else {
            return;
        };
        if self.peers.values().any(PeerState::may_control) {
            self.again.control_until = None;
            if self.again.rests && self.receive && !self.opening {
                if desktop.token.is_saved() {
                    self.opening = true;
                    self.ask_desktop(desktop, None);
                } else {
                    self.start_receiving();
                }
            }
        } else if self.is_active() {
            let until = Instant::now() + Self::left(&desktop.token);
            self.again.control_until.get_or_insert(until);
        }
    }

    /// Whether the capture may be open. `is_here`: somebody is there for it.
    pub(super) async fn holds_capture(&mut self, is_here: bool) -> bool {
        let Some(desktop) = self.desktop().filter(|desktop| desktop.gives) else {
            return true;
        };
        if is_here || self.sending.capture.stays() {
            self.again.capture_until = None;
        } else if self.sending.capture.is_open() {
            let until = Instant::now() + Self::left(&desktop.capture);
            self.again.capture_until.get_or_insert(until);
        } else {
            // A question of the desktop is still open, or somebody said no.
            if !self.sending.opening && !self.sending.failed {
                self.close_capture(because(NOBODY)).await;
            }
            return false;
        }
        true
    }

    /// Nobody has come back.
    pub(super) async fn hold_tick(&mut self, now: Instant) {
        let is_over = |until: &mut Instant| now >= *until;
        if self.again.capture_until.take_if(is_over).is_some() && self.sending.capture.is_open() {
            self.close_capture(because(NOBODY)).await;
        }
        if self.again.control_until.take_if(is_over).is_some() && self.is_active() {
            self.give_release().await;
            self.close_backend(because(NOBODY)).await;
            self.again.rests = true;
        }
    }

    /// See [`Self::ready`].
    pub(super) fn say_who_is_ready(&self) {
        let gives = self.again.desktop.as_ref().is_some_and(|d| d.gives);
        let capture = &self.sending.capture;
        let is_open = capture.is_open() && capture.shows_sign();
        let is_active = self.is_active();
        let holds = gives && (is_open || is_active);
        let is_placed = |id| {
            let mut edges = self.sending.placed();
            edges.any(|edge| self.sending.neighbour(edge) == Some(id))
        };
        let mut peers = self.peers.iter();
        let stays = capture
            .reason()
            .is_some_and(|r| r.why == Some("portal_refused"))
            && peers.any(|(id, peer)| peer.ways.takes_enter && is_placed(id));
        if self.stays.replace(stays) != stays {
            self.mark();
        }
        let ready = (holds && self.pointer().0 == "home").then(|| {
            // Each only for the permission that is in use.
            let may = self.peers.iter().filter(|(id, peer)| {
                is_active && peer.may_control() || is_open && peer.ways.takes_enter && is_placed(id)
            });
            may.map(|(id, _)| id.clone()).collect::<Vec<_>>()
        });
        if *self.ready.borrow() != ready {
            self.ready.replace(ready);
            self.mark();
        }
    }

    /// A backend was opened, or not.
    pub(super) async fn after_opening(&mut self) {
        self.knock_tick(Instant::now());
        // Else the desktop was asked, and what it said counts.
        let has_rested = !self.may_ask_now();
        self.again.rests = false;
        self.hold_control();
        if self.is_active() {
            let no = self.desktop().is_some_and(|d| d.capture.is_empty());
            if std::mem::take(&mut self.again.may) && !no {
                // The desktop ended the capture, too, and the way home goes through that.
                self.sending.failed = false;
            }
            if let Some(knock) = self.again.knock.take() {
                let now = Instant::now();
                self.handle_packet(&knock.device, knock.packet, now).await;
            }
            return;
        }
        let why = self.backend.reason().and_then(|reason| reason.why);
        match why {
            Some(AFTER_LOCK) => {}
            Some("portal_refused") => {
                self.again.may = false;
                self.find_out(End::Refused);
            }
            // It did not work this time.
            _ if self.again.may || has_rested => self.backend = Backend::none(because(PORTAL_GONE)),
            // A lock while it starts looks like any other error.
            _ => self.find_out(End::Refused),
        }
        let is_locked = why == Some(AFTER_LOCK);
        // It may have been turned off and on meanwhile.
        self.again.may |= is_locked || has_rested && why != Some("portal_refused");
        if let Some(knock) = self.again.knock.take() {
            self.turn_away(&knock, if is_locked { "locked" } else { "not_now" });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::sync::Arc;

    use deskweave_core::screen_line::ANSWERS;
    use serde_json::Value as Json;
    use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
    use tokio::sync::{Semaphore, oneshot};

    use super::super::Allowed;
    use super::super::capture::{Capture, Captured, tests::Recorder};
    use super::super::edge_portal::tests::{ms, try_all, until};
    use super::super::late::Reader as _;
    use super::super::receiver::InjectOp;
    use super::super::remote_desktop::owed;
    use super::super::remote_desktop::tests::{World, serve};
    use super::super::service;
    use super::super::tests::{PEER, Rig};
    use crate::devices::KvmEvent;
    use crate::packet::Packet;
    use crate::saving::{self, Turn};
    use crate::task::{spawn, wait_deadline};
    use serde_json::json;

    use super::*;
    use crate::devices::Ways;
    use crate::features::{KVM_RECEIVE, KVM_SEND};

    const ENTER: &str = packet::TYPE_KVM_ENTER;
    const OTHER: &str = "other";
    const NEITHER: Ways = Ways {
        takes_enter: false,
        may_control: false,
        is_scaled: false,
    };

    fn enter(route: u32) -> Json {
        json!({"route": route, "edge": "right", "position": 0.25})
    }

    fn back(route: u32, why: &str) -> (String, Json) {
        ("return".into(), json!({"route": route, "why": why}))
    }

    /// The service with a desktop, controlled by nobody yet.
    struct Home {
        rig: Rig,
        ctl: UnboundedReceiver<KvmCtl>,
        world: Rc<RefCell<World>>,
        sent: Vec<(String, Json)>,
        /// So often it came to know whether it was a lock.
        known: usize,
        _dir: tempfile::TempDir,
    }

    impl Home {
        async fn new(change: impl FnOnce(&mut World)) -> Self {
            let dir = tempfile::tempdir().expect("temp dir");
            let mut world = World::new();
            change(&mut world);
            let is_gnome = !world.is_kde;
            let (bus, token) = (dir.path().join("bus"), dir.path().join("token"));
            let capture = dir.path().join("capture");
            let world = serve(&bus, world);
            let (ctl_tx, ctl) = unbounded_channel();
            let mut rig = Rig::new().await;
            rig.link(OTHER, None).await;
            rig.mgr.ctl_tx = ctl_tx;
            rig.mgr.sending.config.receive = true;
            // Where a lock comes in time, a busy machine must not be too late for it.
            let is_late = world.borrow().locks_at > 0;
            rig.mgr.again.desktop = Some(Rc::new(Desktop {
                bus,
                token: Token {
                    ours: token,
                    old: None,
                },
                capture: Token {
                    ours: capture,
                    old: None,
                },
                is_gnome,
                gives: true,
                locks: if is_late { ms(60_000) } else { LOCKS },
            }));
            let mut home = Self {
                rig,
                ctl,
                world,
                sent: Vec::new(),
                known: 0,
                _dir: dir,
            };
            home.open().await;
            home
        }

        /// As when the user allows it.
        async fn open(&mut self) {
            let desktop = self.rig.mgr.desktop().expect("a desktop");
            let opened = desktop.open(false).await;
            let opened = opened.map(|p| Backend::Wayland(WaylandBackend::Portal(Box::new(p))));
            self.rig.mgr.backend = Backend::none("nothing yet");
            self.rig.mgr.opening = true;
            let opened = KvmCtl::BackendOpened(opened.unwrap_or_else(Backend::none));
            self.rig.mgr.handle_ctl(opened).await;
        }

        async fn go_on(&mut self, what: &str, is: impl Fn(&Self) -> bool) {
            let since = Instant::now();
            while !is(self) {
                assert!(since.elapsed() < ms(20_000), "{what}: {:?}", self.sent);
                let mgr = &mut self.rig.mgr;
                let deadline = mgr.next_timer_deadline();
                tokio::select! {
                    Some(ctl) = self.ctl.recv() => {
                        self.known += usize::from(matches!(ctl, KvmCtl::DesktopEnded(..)));
                        mgr.handle_ctl(ctl).await;
                    }
                    captured = mgr.next_captured() => mgr.on_captured(captured, Instant::now()).await,
                    () = wait_deadline(deadline) => mgr.on_tick().await,
                    () = sleep(ms(1)) => {}
                }
                self.sent.extend(self.rig.sent());
            }
        }

        fn why_now(&self) -> Json {
            self.rig.mgr.status_json()["why"].clone()
        }

        async fn why(&mut self, why: &str) {
            self.go_on(why, |home| home.why_now() == why).await;
        }

        async fn known(&mut self, times: usize) {
            self.go_on("it is known", |home| home.known == times).await;
        }

        /// The session ends, for this reason in the end.
        async fn ends(&mut self, portal: bool, why: &str) {
            World::ends(&self.world, portal).await;
            self.why(why).await;
            self.sent.clear();
        }

        fn asked(&self, what: &str) -> usize {
            let world = self.world.borrow();
            world.asked.iter().filter(|a| *a == what).count()
        }

        fn is_locked(&self, is_locked: bool) {
            self.world.borrow_mut().locked = Some(is_locked);
        }

        /// Its time is not over before the test says so, however busy this machine is.
        async fn enter(&mut self, route: u32) {
            const { assert!(KEEP.as_millis() < 1000, "the other computer gives up") };
            let before = Instant::now();
            self.rig.packet(ENTER, enter(route)).await;
            if let Some(knock) = &mut self.rig.mgr.again.knock {
                assert!(knock.until >= before + KEEP && knock.until <= Instant::now() + KEEP);
                knock.until += ms(60_000);
            }
        }

        fn time_is_up(&mut self) {
            let knock = self.rig.mgr.again.knock.as_mut();
            knock.expect("nobody waits").until = Instant::now();
        }

        async fn is_let_in(&mut self, route: u32) {
            let is = |(name, body): &(String, Json)| name == "lane" && body["route"] == route;
            let is_in = |home: &Self| home.sent.iter().any(is);
            self.go_on("it comes in", is_in).await;
            assert_eq!(self.sent.len(), 1, "{:?}", self.sent);
            self.sent.clear();
        }

        async fn is_sent_back(&mut self, route: u32, why: &str) {
            self.go_on("it is sent back", |home| !home.sent.is_empty())
                .await;
            assert_eq!(std::mem::take(&mut self.sent), [back(route, why)]);
        }

        /// A crossing begins nothing.
        async fn stays_off(&mut self, why: &str) {
            self.enter(90).await;
            assert!(!self.rig.mgr.opening && self.rig.mgr.again.knock.is_none());
            assert!(self.rig.sent().is_empty() && self.sent.is_empty());
            assert_eq!(self.why_now(), why);
        }

        async fn apply(&mut self, receive: bool, again: bool) {
            let config = KvmConfig {
                receive,
                ..KvmConfig::default()
            };
            let again = Allowed {
                receive: again,
                capture: again,
                follows: false,
            };
            self.apply_all(config, again).await;
        }

        async fn apply_all(&mut self, config: KvmConfig, again: Allowed) {
            let (reply, _) = oneshot::channel();
            let apply = KvmCtl::Apply {
                config,
                again,
                reply,
            };
            self.rig.mgr.handle_ctl(apply).await;
        }
    }

    #[test]
    fn it_comes_back_after_a_lock_and_not_before() {
        try_all(async {
            for is_kde in [false, true] {
                let mut home = Home::new(|w| {
                    // GNOME says only a moment later that it is locked.
                    (w.is_kde, w.locks_at) = (is_kde, 3);
                })
                .await;
                home.enter(1).await;
                home.is_let_in(1).await;
                home.ends(false, AFTER_LOCK).await;
                for route in [2, 3] {
                    home.enter(route).await;
                    home.is_sent_back(route, "locked").await;
                }
                assert_eq!(home.asked("Start"), 1, "nothing at the lock screen");
                assert_eq!(home.why_now(), AFTER_LOCK);
                home.is_locked(false);
                home.rig.mgr.sending.failed = true;
                home.enter(4).await;
                home.is_let_in(4).await;
                assert!(!home.rig.mgr.sending.failed, "no way home");
                let arrived = |home: &Home| !home.world.borrow().got.is_empty();
                home.go_on("the pointer", arrived).await;
                assert_eq!(home.world.borrow().came.as_deref(), Some("new"));
                assert_eq!(home.rig.mgr.status_json()["backend"], "libei");
                // And after the next one.
                home.is_locked(true);
                home.ends(false, AFTER_LOCK).await;
            }
        });
    }

    #[test]
    fn it_comes_back_when_the_input_ended_before_the_portal() {
        try_all(async {
            let mut home = Home::new(|_| ()).await;
            home.world.borrow().close_input();
            let world = home.world.clone();
            crate::task::spawn(async move {
                sleep(ms(50)).await;
                World::ends(&world, true).await;
            });
            home.why(PORTAL_GONE).await;
            home.enter(1).await;
            home.is_let_in(1).await;
        });
    }

    #[test]
    fn nobody_is_asked_when_the_permission_went_meanwhile() {
        try_all(async {
            let mut home = Home::new(|_| ()).await;
            home.ends(true, PORTAL_GONE).await;
            let desktop = home.rig.mgr.desktop().expect("a desktop");
            std::fs::remove_file(&desktop.token.ours).expect("a token");
            let before = home.asked("Start");
            assert!(desktop.open_again(false).await.is_err());
            assert_eq!(home.asked("Start"), before);
        });
    }

    /// A neighbour at the right, and a capture for it, with a saved permission or without.
    async fn with_capture(is_saved: bool, change: impl FnOnce(&mut World)) -> (Home, KvmConfig) {
        let mut home = Home::new(change).await;
        let config = KvmConfig {
            receive: true,
            send: true,
            neighbours: [("right".to_owned(), OTHER.to_owned())].into(),
            ..KvmConfig::default()
        };
        home.rig.mgr.sending.capture = Capture::Recording(Recorder::default());
        // Else the rig lets none begin.
        home.rig.mgr.sending.opening = false;
        home.apply_all(config.clone(), Allowed::default()).await;
        if is_saved {
            let desktop = home.rig.mgr.desktop().expect("a desktop");
            std::fs::write(&desktop.capture.ours, "saved").expect("write");
        }
        (home, config)
    }

    impl Home {
        fn capture(&self) -> Json {
            self.rig.mgr.status_json()["captureReason"].clone()
        }

        /// This is what a test gets where people get a new capture.
        async fn capture_begins(&mut self) {
            self.go_on("the capture", |home| home.capture() == "in a test")
                .await;
        }

        /// Nor is anything left for the manager to hear.
        async fn nothing_waits(&mut self) {
            let desktop = self.rig.mgr.desktop().expect("a desktop");
            self.go_on("nothing waits", |_| Rc::strong_count(&desktop) == 2)
                .await;
            while let Ok(ctl) = self.ctl.try_recv() {
                self.rig.mgr.handle_ctl(ctl).await;
            }
        }

        async fn capture_ends(&mut self) {
            let mgr = &mut self.rig.mgr;
            mgr.on_captured(Captured::Ended, Instant::now()).await;
        }

        fn is_stopped(&self) -> bool {
            let status = self.rig.mgr.status_json();
            status["captureWhy"] == "control_stopped" && !self.rig.mgr.sending.opening
        }

        async fn capture_waits(&mut self) {
            let waits = |home: &Self| home.world.borrow().waits_for_unlock.is_some();
            self.go_on("it waits for the unlock", waits).await;
        }
    }

    #[test]
    fn the_capture_comes_back_when_the_screen_is_unlocked() {
        try_all(async {
            // Where the desktop asks, it asks after the unlock, and only for somebody who is there.
            let (mut home, _) = with_capture(false, |w| w.locks_at = 3).await;
            home.capture_ends().await;
            home.capture_waits().await;
            home.goes().await;
            World::lock_changes(&home.world, false).await;
            let waits = |home: &Home| home.rig.mgr.status_json()["captureWhy"] == NOBODY;
            home.go_on("nobody is there", waits).await;
            home.comes().await;
            home.capture_begins().await;

            let (mut home, config) = with_capture(true, |w| w.locks_at = 3).await;
            home.capture_ends().await;
            home.capture_waits().await;
            assert!(home.is_stopped());
            // Another setting, and a word that it is still locked, change nothing.
            let mut other = config.clone();
            other.cross_modifier = "control".to_owned();
            home.apply_all(other, Allowed::default()).await;
            let before = home.asked("GetActive");
            World::lock_changes(&home.world, true).await;
            home.go_on("it asks", |home| home.asked("GetActive") > before)
                .await;
            assert!(home.is_stopped());
            World::lock_changes(&home.world, false).await;
            home.capture_begins().await;
        });
    }

    #[test]
    fn a_capture_that_the_portal_ended_begins_again_if_nobody_is_asked() {
        try_all(async {
            let lately = Instant::now();
            let long_ago = lately.checked_sub(Duration::from_secs(61));
            let long_ago = long_ago.expect("a computer that runs for a minute");
            // The last is how often it has been tried after that, if it is tried.
            for (is_saved, why, ends, tries) in [
                (true, PORTAL_ENDED, None, Some(1)),
                (true, PORTAL_ENDED, Some((1, lately)), Some(2)),
                (true, PORTAL_ENDED, Some((4, long_ago)), Some(1)),
                (true, PORTAL_ENDED, Some((4, lately)), None),
                (true, "something else", None, None),
                (false, PORTAL_ENDED, None, None),
            ] {
                let (mut home, _) = with_capture(is_saved, |_| ()).await;
                home.rig.mgr.again.portal_ends = ends;
                let since = Instant::now();
                home.rig.mgr.capture_failed(why.into()).await;
                assert!(home.rig.mgr.sending.failed);
                assert_eq!(home.capture(), why, "until then people see why");
                if let Some(tries) = tries {
                    home.capture_begins().await;
                    // Each time it waits twice as long.
                    assert!(since.elapsed() >= Duration::from_secs(1 << (tries - 1)));
                    let counted = home.rig.mgr.again.portal_ends.map(|(tries, _)| tries);
                    assert_eq!(counted, Some(tries));
                } else {
                    home.nothing_waits().await;
                    assert_eq!(home.capture(), why);
                }
            }

            // It ends while the next one opens.
            let (mut home, _) = with_capture(true, |_| ()).await;
            let none = Capture::none(PORTAL_ENDED);
            home.rig.mgr.on_capture_opened(none).await;
            assert_eq!(home.capture(), PORTAL_ENDED);
            home.capture_begins().await;

            // Who turns it off in the meantime has the last word.
            let (mut home, config) = with_capture(true, |_| ()).await;
            home.rig.mgr.capture_failed(PORTAL_ENDED.into()).await;
            let send = false;
            let off = KvmConfig {
                send,
                ..config.clone()
            };
            home.apply_all(off, Allowed::default()).await;
            home.nothing_waits().await;
            assert_eq!(home.capture(), "send off");
            assert!(home.rig.mgr.again.portal_ends.is_some());
            home.apply_all(config.clone(), Allowed::default()).await;
            assert!(home.rig.mgr.again.portal_ends.is_none());

            // So does who allows it once more, but not a change of something else.
            home.rig.mgr.again.portal_ends = Some((4, lately));
            home.apply_all(config.clone(), Allowed::default()).await;
            assert!(home.rig.mgr.again.portal_ends.is_some());
            let capture = true;
            let again = Allowed {
                capture,
                ..Allowed::default()
            };
            home.apply_all(config, again).await;
            assert!(home.rig.mgr.again.portal_ends.is_none());
        });
    }

    #[test]
    fn a_capture_that_somebody_stopped_stays_off() {
        try_all(async {
            // Nobody can tell in the last one.
            for (is_saved, locked) in [(true, Some(false)), (false, Some(false)), (true, None)] {
                let (mut home, config) = with_capture(is_saved, |_| ()).await;
                home.world.borrow_mut().locked = locked;
                home.capture_ends().await;
                assert!(home.is_stopped());
                let desktop = home.rig.mgr.desktop().expect("a desktop");
                home.go_on("it is known", |_| Rc::strong_count(&desktop) == 2)
                    .await;
                let waits = home.world.borrow().waits_for_unlock.is_some();
                assert!(home.is_stopped() && !waits);
                // Neither another setting nor the return of the control begins it again.
                home.is_locked(false);
                let mut other = config.clone();
                other.neighbours = [("left".to_owned(), OTHER.to_owned())].into();
                home.apply_all(other.clone(), Allowed::default()).await;
                assert!(home.is_stopped());
                home.ends(true, PORTAL_GONE).await;
                home.enter(1).await;
                home.is_let_in(1).await;
                assert!(home.is_stopped());
                // Either right needs it.
                let id = if is_saved { KVM_SEND } else { KVM_RECEIVE };
                home.apply_all(other, Allowed::of(&[id])).await;
                home.capture_begins().await;
            }
        });
    }

    #[test]
    fn a_capture_that_begins_at_a_locked_screen_waits_for_the_unlock() {
        try_all(async {
            // Unlocked in the meantime, too.
            for is_locked in [true, false] {
                let (mut home, _) = with_capture(false, |_| ()).await;
                home.is_locked(is_locked);
                let at = Instant::now() + ms(100);
                home.rig.mgr.sending.open_at = Some(at);
                let locked = Capture::none(Reason::new(LOCKED, "the screen is locked"));
                home.rig.mgr.handle_ctl(KvmCtl::CaptureOpened(locked)).await;
                if is_locked {
                    home.capture_waits().await;
                    assert!(home.is_stopped());
                    World::lock_changes(&home.world, false).await;
                }
                home.capture_begins().await;
                assert!(Instant::now() >= at, "not yet");
            }
        });
    }

    #[test]
    fn the_permissions_go_with_the_rights_but_not_for_a_pause() {
        try_all(async {
            let (mut home, all) = with_capture(true, |_| ()).await;
            let desktop = home.rig.mgr.desktop().expect("a desktop");
            let saved = || {
                let all = crate::saving::all_until(crate::saving::Turn::First);
                all.wait().expect("all");
                (desktop.token.is_saved(), desktop.capture.is_saved())
            };
            let save = || {
                std::fs::write(&desktop.token.ours, "saved").expect("write");
                std::fs::write(&desktop.capture.ours, "saved").expect("write");
            };
            let with = |receive, send, paused| KvmConfig {
                receive,
                send,
                paused,
                ..all.clone()
            };
            for (config, left) in [
                (with(false, false, true), (true, true)),
                (with(true, false, false), (true, true)),
                (with(false, true, false), (false, true)),
                (with(false, false, false), (false, false)),
            ] {
                save();
                home.apply_all(config, Allowed::default()).await;
                assert_eq!(saved(), left);
                // The answer to a question that was open meanwhile.
                for late in [
                    KvmCtl::BackendOpened(Backend::none("late")),
                    KvmCtl::CaptureOpened(Capture::Recording(Recorder::default())),
                ] {
                    save();
                    home.rig.mgr.handle_ctl(late).await;
                    assert_eq!(saved(), left);
                }
            }
        });
    }

    /// Someone who may control this computer, or be controlled by it, is here or gone.
    impl Home {
        async fn goes(&mut self) {
            // The rig sends all from its own.
            for device in [OTHER, PEER] {
                self.rig.mgr.on_link_lost(device).await;
            }
        }

        async fn comes(&mut self) {
            for device in [OTHER, PEER] {
                self.rig.link(device, None).await;
            }
        }

        fn has(&self) -> (bool, bool) {
            let mgr = &self.rig.mgr;
            (mgr.is_active(), mgr.sending.capture.is_open())
        }

        fn stays(&self) -> bool {
            self.rig.mgr.say_who_is_ready();
            self.rig.mgr.stays.get()
        }

        fn ready(&self) -> Option<Vec<String>> {
            self.rig.mgr.say_who_is_ready();
            self.rig.mgr.ready.borrow().clone()
        }

        /// So much time has passed.
        async fn later(&mut self, after: Duration) {
            let now = Instant::now() + after;
            self.rig.mgr.tick(now).await;
        }
    }

    #[test]
    fn a_capture_that_would_leave_its_session_stays_and_is_no_sign() {
        try_all(async {
            let (mut home, _) = with_capture(false, |_| ()).await;
            home.go_on("both are open", |home| home.has() == (true, true))
                .await;
            // As before GNOME 48.
            let Capture::Recording(capture) = &home.rig.mgr.sending.capture else {
                unreachable!()
            };
            capture.stays.set(true);
            home.goes().await;
            home.later(LEFT_ASKS + ms(1000)).await;
            home.later(LEFT_ASKS * 2).await;
            assert_eq!(home.has(), (false, true));
            assert_eq!(home.ready(), None);
            assert_eq!(home.rig.mgr.status_json()["captureStays"], true);
            assert_eq!(home.rig.mgr.next_timer_deadline(), None, "it may sleep");
        });
    }

    #[test]
    fn ready_names_only_who_needs_what_is_in_use() {
        try_all(async {
            let (mut home, _) = with_capture(true, |_| ()).await;
            home.go_on("both are open", |home| home.has() == (true, true))
                .await;
            // This one is placed, and may not control this computer. The other one may only that.
            let ways = Ways {
                takes_enter: true,
                may_control: false,
                is_scaled: false,
            };
            home.rig.link_as(OTHER, None, ways).await;
            let only = |id: &str| Some(vec![id.to_owned()]);
            let both = Some(vec![OTHER.to_owned(), PEER.to_owned()]);
            assert_eq!(home.ready(), both);
            let Capture::Recording(capture) = &home.rig.mgr.sending.capture else {
                unreachable!()
            };
            let stays = Rc::clone(&capture.stays);
            stays.set(true);
            assert_eq!(home.ready(), only(PEER), "the edges show no sign");
            stays.set(false);
            let mgr = &mut home.rig.mgr;
            let open = std::mem::replace(
                &mut mgr.sending.capture,
                Capture::none(Reason::from("a no")),
            );
            assert_eq!(home.ready(), only(PEER));
            home.rig.mgr.sending.capture = open;
            home.rig.mgr.backend = Backend::none(because("stopped_here"));
            assert_eq!(home.ready(), only(OTHER));
        });
    }

    #[test]
    fn the_service_says_who_is_ready() {
        try_all(async {
            let (mut home, _) = with_capture(true, |_| ()).await;
            home.go_on("both are open", |home| home.has() == (true, true))
                .await;
            let ready = Rc::clone(&home.rig.mgr.ready);
            assert_eq!(*ready.borrow(), None);
            let ctl_tx = home.rig.mgr.ctl_tx.clone();
            let (_event_tx, event_rx) = unbounded_channel();
            let (stop_tx, stop_rx) = oneshot::channel();
            let pointer = Rc::default();
            let run = service::run(home.rig.mgr, event_rx, home.ctl, stop_rx, pointer);
            let user = async {
                let (reply, _status) = oneshot::channel();
                assert!(ctl_tx.send(KvmCtl::Status(reply)).is_ok());
                while ready.borrow().is_none() {
                    sleep(ms(1)).await;
                }
                drop(stop_tx);
            };
            timeout(ms(20_000), async { tokio::join!(run, user) })
                .await
                .expect("it says so");
            assert_eq!(
                *ready.borrow(),
                Some(vec![OTHER.to_owned(), PEER.to_owned()])
            );
        });
    }

    /// The service ends, and `user` does something meanwhile. What is saved stays as long as what comes back.
    async fn ends(
        home: Home,
        user: impl AsyncFnOnce(UnboundedSender<KvmEvent>),
    ) -> tempfile::TempDir {
        let (event_tx, event_rx) = unbounded_channel();
        let (stop_tx, stop_rx) = oneshot::channel();
        drop(stop_tx);
        let run = service::run(home.rig.mgr, event_rx, home.ctl, stop_rx, Rc::default());
        let user = async {
            // What comes together with the end may still be heard.
            sleep(ms(10)).await;
            user(event_tx).await;
        };
        let both = async { tokio::join!(run, user) };
        timeout(ms(20_000), both).await.expect("it ends");
        home._dir
    }

    #[test]
    fn the_end_waits_for_the_desktop_when_all_is_closed() {
        for is_taken_away in [false, true] {
            let each = move || {
                try_all(async {
                    let mut home = Home::new(|_| ()).await;
                    home.enter(1).await;
                    home.is_let_in(1).await;
                    let (desktop, world) = (home.rig.mgr.desktop().unwrap(), home.world.clone());
                    (world.borrow_mut().waits, world.borrow_mut().gives) = (true, Some("newest"));
                    let again = Rc::clone(&desktop);
                    spawn(async move { again.open(true).await.is_ok() });
                    until("it is asked", || home.asked("Start") == 2).await;
                    if is_taken_away {
                        home.apply(false, false).await;
                    }

                    let room = Arc::new(Semaphore::new(1));
                    let _dir = ends(home, async |event_tx| {
                        until("nobody controls it", || world.borrow().no_input).await;
                        let Json::Object(body) = enter(2) else {
                            panic!("object")
                        };
                        let comes = KvmEvent::IncomingPacket {
                            device_id: PEER.to_owned(),
                            packet: Packet::new(ENTER, body),
                            at: Instant::now(),
                            room: Some(Arc::clone(&room).try_acquire_owned().expect("room")),
                        };
                        assert!(event_tx.send(comes).is_ok());
                        sleep(ms(20)).await;
                        assert_eq!(
                            (owed(), room.available_permits()),
                            (1, 0),
                            "nobody heard it"
                        );
                        world.borrow_mut().waits = false;
                    })
                    .await;
                    let _ = saving::all_until(Turn::First).await;
                    let saved = desktop.token.read().map(|(saved, _)| saved);
                    assert_eq!(saved.is_none(), is_taken_away);
                    assert_ne!(saved.as_deref(), Some("new"), "that one is used up");
                });
            };
            std::thread::spawn(each).join().expect("this case");
        }
    }

    #[test]
    fn an_answer_that_the_service_has_not_heard_of_is_forgotten_with_the_right() {
        try_all(async {
            let mut home = Home::new(|_| ()).await;
            let (desktop, world) = (home.rig.mgr.desktop().unwrap(), home.world.clone());
            world.borrow_mut().waits = true;
            let again = Rc::clone(&desktop);
            spawn(async move { again.open(true).await.is_ok() });
            until("it is asked", || home.asked("Start") == 2).await;
            home.apply(false, false).await;
            let _ = saving::all_until(Turn::First).await;
            assert!(desktop.token.read().is_none());
            world.borrow_mut().waits = false;
            until("the answer is saved", || {
                owed() == 0 && desktop.token.read().is_some()
            })
            .await;
            let _dir = ends(home, async |_| ()).await;
            let _ = saving::all_until(Turn::First).await;
            assert!(desktop.token.read().is_none());
        });
    }

    #[test]
    fn nothing_is_asked_after_the_end_and_nobody_waits_for_who_wanted_to() {
        try_all(async {
            let mut home = Home::new(|_| ()).await;
            let (desktop, world) = (home.rig.mgr.desktop().unwrap(), home.world.clone());
            let before = home.asked("CreateSession");
            let slow = saving::slow(&desktop.token.ours.with_extension("slow"));
            let again = Rc::clone(&desktop);
            spawn(async move { again.open(true).await.is_ok() });
            // Until then it tried more than once.
            until("a session", || home.asked("CreateSession") == before + 1).await;
            let begun = Instant::now();
            let _dir = ends(home, async |_| ()).await;
            assert!(begun.elapsed() < ANSWERS, "{:?}", begun.elapsed());
            drop(slow);
            sleep(ms(50)).await;
            let world = world.borrow();
            let asked = world.asked.iter().filter(|a| *a == "SelectDevices");
            assert_eq!(asked.count(), 1, "the first time");
            assert!(desktop.token.is_saved());
        });
    }

    /// The pop-ups wait for 15 s until they say that a computer went. The menu and the app do not.
    #[test]
    #[cfg(feature = "icon")]
    fn who_is_away_for_a_moment_is_not_named() {
        use crate::arrivals::{AWAY, Arrivals};
        try_all(async {
            let (mut home, _) = with_capture(true, |_| ()).await;
            home.go_on("both are open", |home| home.has() == (true, true))
                .await;
            let (mut arrivals, mut known) = (Arrivals::new(AWAY, 0), None);
            let start = arrivals.now();
            let mut is_told = |home: &Home, second: u64| {
                let is_here = home.rig.mgr.peers.has(PEER);
                let mut computers = [(PEER, "Mac", is_here, &mut known)].into_iter();
                let lost = <(String, u64)>::default();
                arrivals.look(start + second * 1000, &mut computers, &lost, &|_| false);
                !arrivals.news.title.is_empty()
            };
            let both = Some(vec![OTHER.to_owned(), PEER.to_owned()]);
            let one = Some(vec![OTHER.to_owned()]);
            assert_eq!((is_told(&home, 0), home.ready()), (false, both.clone()));

            home.rig.mgr.on_link_lost(PEER).await;
            assert_eq!((is_told(&home, 1), home.ready()), (false, one.clone()));
            assert_eq!((is_told(&home, 15), home.ready()), (false, one.clone()));
            home.rig.link(PEER, None).await;
            assert_eq!((is_told(&home, 15), home.ready()), (false, both));

            home.rig.mgr.on_link_lost(PEER).await;
            assert_eq!((is_told(&home, 20), home.ready()), (false, one.clone()));
            assert_eq!((is_told(&home, 35), home.ready()), (true, one));
            home.rig.mgr.on_link_lost(OTHER).await;
            assert_eq!(home.ready(), Some(Vec::new()));
        });
    }

    #[test]
    fn a_permission_is_in_use_only_while_somebody_is_there_for_it() {
        try_all(async {
            for is_saved in [true, false] {
                let time = if is_saved { LEFT } else { LEFT_ASKS };
                let (mut home, _) = with_capture(is_saved, |_| ()).await;
                let desktop = home.rig.mgr.desktop().expect("a desktop");
                assert_eq!(home.rig.mgr.next_timer_deadline(), None, "it may sleep");
                // A break in the network ends nothing.
                home.goes().await;
                home.later(time - ms(1000)).await;
                assert!(home.has().1);
                home.comes().await;
                assert_eq!(home.rig.mgr.next_timer_deadline(), None);
                home.go_on("both are open", |home| home.has() == (true, true))
                    .await;
                home.later(LEFT_ASKS * 2).await;
                assert_eq!(home.has(), (true, true));
                let both = Some(vec![OTHER.to_owned(), PEER.to_owned()]);
                assert_eq!(home.ready(), both);
                let before = (home.asked("Start"), home.asked("Close"));

                home.goes().await;
                assert_eq!(home.ready(), Some(Vec::new()));
                home.later(time + ms(1000)).await;
                assert_eq!(home.has(), (false, false));
                let status = home.rig.mgr.status_json();
                assert_eq!(
                    (&status["why"], &status["captureWhy"]),
                    (&json!(NOBODY), &json!(NOBODY))
                );
                assert_eq!(home.ready(), None);
                assert_eq!(home.rig.mgr.next_timer_deadline(), None, "it may sleep");
                assert!(desktop.token.is_saved(), "the desktop would ask");
                let closed = |home: &Home| home.asked("Close") == before.1 + 1;
                home.go_on("the desktop knows", closed).await;

                // It comes back, and at once over the edge.
                home.comes().await;
                home.enter(1).await;
                home.is_let_in(1).await;
                assert_eq!(home.asked("Start"), before.0 + 1);
                home.capture_begins().await;
            }
        });
    }

    #[test]
    fn nobody_is_asked_before_somebody_is_there() {
        try_all(async {
            let (mut home, config) = with_capture(true, |_| ()).await;
            home.goes().await;
            // As at the start of the service, or after a pause.
            home.apply(false, false).await;
            assert_eq!(home.has(), (false, false));
            let desktop = home.rig.mgr.desktop().expect("a desktop");
            home.apply_all(config.clone(), Allowed::default()).await;
            assert!(!home.rig.mgr.opening);
            assert!(
                home.rig.mgr.may_ask_now(),
                "who allows it is here to answer"
            );
            desktop.token.save("saved".into(), false).await;
            for again in [Allowed::default(), Allowed::of(&[KVM_RECEIVE])] {
                home.apply_all(config.clone(), again).await;
                assert!(!home.rig.mgr.opening && !home.rig.mgr.sending.opening);
                assert_eq!((home.why_now(), home.asked("Start")), (json!(NOBODY), 1));
            }
            home.comes().await;
            home.go_on("it opens", |home| home.has().0).await;
            assert_eq!(home.asked("Start"), 2);
            home.capture_begins().await;
        });
    }

    #[test]
    fn a_right_that_comes_back_before_the_disk_knows_that_it_went_is_asked_for() {
        try_all(async {
            for (is_here, again) in [
                (true, Allowed::default()),
                (false, Allowed::of(&[KVM_RECEIVE])),
            ] {
                let (mut home, config) = with_capture(true, |_| ()).await;
                if !is_here {
                    home.goes().await;
                }
                let desktop = home.rig.mgr.desktop().expect("a desktop");
                let slow = crate::saving::slow(&desktop.token.ours.with_extension("slow"));
                home.apply(false, false).await;
                assert!(desktop.token.read().is_some(), "the disk still has it");
                home.apply_all(config, again).await;
                assert_eq!(home.why_now(), "portal_asks", "{is_here}");
                drop(slow);
                assert_eq!(desktop.token.for_a_start().await, None);
            }
        });
    }

    /// Nothing else happens then that could close it.
    #[test]
    fn the_service_wakes_up_when_a_time_is_over() {
        try_all(async {
            let (mut home, _) = with_capture(true, |_| ()).await;
            home.goes().await;
            let again = &home.rig.mgr.again;
            let (control, capture) = (again.control_until, again.capture_until);
            assert!(control.is_some() && capture.is_some());
            for (control, capture) in [(control, None), (None, capture)] {
                let mgr = &mut home.rig.mgr;
                (mgr.again.control_until, mgr.again.capture_until) = (control, capture);
                assert_eq!(mgr.next_timer_deadline(), control.or(capture));
            }
        });
    }

    #[test]
    fn an_answer_after_the_last_one_has_gone_holds_nothing_for_long() {
        try_all(async {
            let mut home = Home::new(|_| ()).await;
            home.goes().await;
            home.later(LEFT + ms(1000)).await;
            assert!(!home.has().0);
            // Somebody came for a moment, and the question was still open.
            home.open().await;
            assert!(home.has().0);
            home.later(LEFT_ASKS + ms(1000)).await;
            assert!(!home.has().0);
        });
    }

    #[test]
    fn what_fails_once_after_a_rest_is_tried_again() {
        try_all(async {
            let mut home = Home::new(|_| ()).await;
            home.goes().await;
            home.later(LEFT + ms(1000)).await;
            home.rig.mgr.opening = true;
            let broken = Backend::none(Reason::new("not_possible", "broken"));
            home.rig.mgr.handle_ctl(KvmCtl::BackendOpened(broken)).await;
            assert_eq!(home.why_now(), PORTAL_GONE);
            home.comes().await;
            home.enter(1).await;
            home.is_let_in(1).await;
        });
    }

    #[test]
    fn who_comes_and_goes_brings_one_question() {
        try_all(async {
            let (mut home, config) = with_capture(false, |_| ()).await;
            home.goes().await;
            home.later(LEFT_ASKS + ms(1000)).await;
            home.comes().await;
            for _ in 0..3 {
                assert!(home.rig.mgr.sending.opening);
                assert_eq!(home.capture(), "starting; the desktop may be asking");
                home.goes().await;
                home.comes().await;
            }
            // The answer is no: that counts, also for the next time.
            home.capture_begins().await;
            let no = || Capture::none(Reason::new("portal_refused", "no"));
            assert!(!home.stays(), "it asks");
            home.rig.mgr.handle_ctl(KvmCtl::CaptureOpened(no())).await;
            for _ in 0..3 {
                assert!(home.stays());
                home.goes().await;
                assert!(!home.stays(), "nobody is here to go to");
                home.later(LEFT_ASKS + ms(1000)).await;
                home.comes().await;
                home.go_on("it opens", |home| home.has().0).await;
                assert!(!home.rig.mgr.sending.opening);
                assert_eq!(home.rig.mgr.status_json()["captureWhy"], "portal_refused");
            }
            assert!(home.stays());
            let send = false;
            home.apply_all(KvmConfig { send, ..config }, Allowed::default())
                .await;
            assert!(!home.stays(), "nobody wants it");
        });
    }

    #[test]
    fn what_somebody_stopped_does_not_begin_when_a_computer_comes() {
        try_all(async {
            let mut home = Home::new(|_| ()).await;
            home.ends(false, "stopped_here").await;
            home.goes().await;
            home.comes().await;
            assert_eq!(home.why_now(), "stopped_here");
            assert!(!home.rig.mgr.opening);
            // Where nobody can tell a lock, GNOME itself can.
            for is_kde in [false, true] {
                let mut home = Home::new(|w| (w.is_kde, w.locked) = (is_kde, None)).await;
                home.goes().await;
                home.later(LEFT + ms(1000)).await;
                home.comes().await;
                home.go_on("it is tried", |home| !home.rig.mgr.opening)
                    .await;
                assert_eq!(home.has().0, !is_kde);
            }
            // KDE lets it in at a locked screen, too.
            let mut home = Home::new(|w| w.is_kde = true).await;
            home.goes().await;
            home.later(LEFT + ms(1000)).await;
            home.is_locked(true);
            home.comes().await;
            home.enter(1).await;
            home.is_let_in(1).await;
            // At a locked screen of GNOME it waits.
            let mut home = Home::new(|_| ()).await;
            home.goes().await;
            home.later(LEFT + ms(1000)).await;
            home.is_locked(true);
            home.comes().await;
            home.why(AFTER_LOCK).await;
            assert_eq!(home.asked("Start"), 1);
            home.is_locked(false);
            home.enter(1).await;
            home.is_let_in(1).await;
        });
    }

    /// Only who may use it counts, and only the first moment without anybody.
    #[test]
    fn who_may_not_use_it_holds_nothing() {
        try_all(async {
            let (mut home, _) = with_capture(true, |_| ()).await;
            home.goes().await;
            let until = |home: &Home| {
                let again = &home.rig.mgr.again;
                (again.control_until, again.capture_until)
            };
            let first = until(&home);
            assert!(first.0.is_some() && first.1.is_some());
            for _ in 0..2 {
                home.rig.link_as(OTHER, None, NEITHER).await;
                home.rig.mgr.update_capture().await;
                assert_eq!(until(&home), first);
                assert_eq!(home.ready(), Some(Vec::new()));
                home.rig.mgr.on_link_lost(OTHER).await;
                assert_eq!(until(&home), first);
            }
            home.rig.link_as(OTHER, None, NEITHER).await;
            home.later(LEFT + ms(1000)).await;
            assert_eq!(home.has(), (false, false));
        });
    }

    /// Else the words "Your desktop did not allow it" are not true, or nobody misses anything.
    #[test]
    fn the_mouse_stays_after_a_no_if_somebody_here_could_have_it() {
        try_all(async {
            for (why, takes_enter, is_placed, stays) in [
                ("portal_refused", true, true, true),
                ("portal_refused", false, true, false),
                ("portal_refused", true, false, false),
                ("not_possible", true, true, false),
            ] {
                let (mut home, _) = with_capture(true, |_| ()).await;
                home.goes().await;
                let ways = Ways {
                    takes_enter,
                    may_control: true,
                    is_scaled: false,
                };
                home.rig.link_as(OTHER, None, ways).await;
                let sending = &mut home.rig.mgr.sending;
                sending.capture = Capture::none(Reason::new(why, "no"));
                if !is_placed {
                    // The place of somebody who is not here.
                    sending.config.neighbours = [("right".to_owned(), "third".to_owned())].into();
                }
                let mix = (why, takes_enter, is_placed);
                assert_eq!(home.stays(), stays, "{mix:?}");
            }
        });
    }

    #[test]
    fn each_permission_counts_only_who_needs_it() {
        try_all(async {
            for mix in 0..16 {
                let [may_control, takes_enter, is_placed, is_here] =
                    [1, 2, 4, 8].map(|bit| mix & bit != 0);
                let (mut home, mut config) = with_capture(true, |_| ()).await;
                if !is_placed {
                    // The place of somebody who is not here.
                    config.neighbours = [("right".to_owned(), "third".to_owned())].into();
                    home.apply_all(config, Allowed::default()).await;
                }
                home.goes().await;
                let ways = Ways {
                    takes_enter,
                    may_control,
                    is_scaled: false,
                };
                if is_here {
                    home.rig.link_as(OTHER, None, ways).await;
                }
                home.later(LEFT + ms(1000)).await;
                let control = is_here && may_control;
                let capture = is_here && takes_enter && is_placed;
                assert_eq!(home.has(), (control, capture), "{mix}");
                let ready = (control || capture).then(|| vec![OTHER.to_owned()]);
                assert_eq!(home.ready(), ready, "{mix}");
                // Who comes alone opens only what it needs.
                home.goes().await;
                home.later(LEFT + ms(1000)).await;
                assert_eq!(home.has(), (false, false));
                if is_here {
                    home.rig.link_as(OTHER, None, ways).await;
                    let mgr = &home.rig.mgr;
                    assert_eq!((mgr.opening, mgr.sending.opening), (control, capture));
                }
            }
        });
    }

    /// The pointer goes home through the capture.
    #[test]
    fn a_guest_needs_the_capture_until_it_goes() {
        try_all(async {
            let (mut home, config) = with_capture(true, |_| ()).await;
            let neighbours = [].into();
            let config = KvmConfig {
                neighbours,
                ..config
            };
            home.enter(1).await;
            home.is_let_in(1).await;
            home.apply_all(config, Allowed::default()).await;
            assert_eq!(home.ready(), None, "somebody controls it");
            home.rig.mgr.update_capture().await;
            assert_eq!(home.rig.mgr.again.capture_until, None);
            home.later(LEFT_ASKS * 2).await;
            assert!(home.has().1);
        });
    }

    #[test]
    fn where_the_desktop_gives_nothing_all_stays_open() {
        for (desktop, gives_one) in [
            ("ubuntu:GNOME", true),
            ("KDE", true),
            ("sway", false),
            ("Hyprland", false),
            ("XFCE", false),
            ("", false),
        ] {
            assert_eq!(gives(desktop), gives_one, "{desktop}");
        }
        try_all(async {
            let (mut home, _) = with_capture(true, |_| ()).await;
            let desktop = home.rig.mgr.again.desktop.take().expect("a desktop");
            let Ok(mut desktop) = Rc::try_unwrap(desktop) else {
                panic!("nobody else has it");
            };
            desktop.gives = false;
            home.rig.mgr.again.desktop = Some(Rc::new(desktop));
            home.goes().await;
            assert_eq!(home.rig.mgr.next_timer_deadline(), None);
            home.later(LEFT_ASKS * 2).await;
            assert_eq!(home.has(), (true, true));
            assert_eq!(home.ready(), None);
            assert!(!home.rig.mgr.waits_for_somebody());
        });
    }

    /// Whichever of both the desktop says first.
    #[test]
    fn a_stop_by_hand_stays_one_when_the_portal_ends() {
        try_all(async {
            for stops_first in [true, false] {
                let (mut home, _) = with_capture(true, |_| ()).await;
                for stops in [stops_first, !stops_first] {
                    if stops {
                        home.capture_ends().await;
                    } else {
                        home.rig.mgr.capture_failed(PORTAL_ENDED.into()).await;
                    }
                }
                home.nothing_waits().await;
                home.goes().await;
                home.comes().await;
                let sending = &home.rig.mgr.sending;
                assert!(sending.stopped && !sending.opening && !home.has().1);
            }
            // The control: turned off in Weave before the portal ends, while that is found out, and after it.
            for when in 0..3 {
                let mut home = Home::new(|_| ()).await;
                if when == 0 {
                    home.apply(false, false).await;
                }
                World::ends(&home.world, true).await;
                if when == 2 {
                    home.why(PORTAL_GONE).await;
                }
                home.apply(false, false).await;
                home.goes().await;
                home.comes().await;
                home.enter(1).await;
                home.nothing_waits().await;
                assert!(!home.rig.mgr.opening && !home.has().0, "{when}");
            }
        });
    }

    /// Then it waits for somebody.
    #[test]
    fn after_the_end_of_the_portal_nobody_is_asked_while_nobody_is_there() {
        try_all(async {
            let (mut home, _) = with_capture(true, |_| ()).await;
            home.goes().await;
            home.rig.mgr.capture_failed(PORTAL_ENDED.into()).await;
            home.nothing_waits().await;
            assert!(!home.rig.mgr.sending.opening);
            assert_eq!(home.rig.mgr.status_json()["captureWhy"], NOBODY);
            home.comes().await;
            home.capture_begins().await;
        });
    }

    #[test]
    fn a_no_to_the_capture_stays_one_after_a_lock() {
        try_all(async {
            for said_no in [true, false] {
                let mut home = Home::new(|_| ()).await;
                let desktop = home.rig.mgr.desktop().expect("a desktop");
                if said_no {
                    desktop.capture.save(String::new(), false).await;
                }
                home.rig.mgr.sending.failed = true;
                home.ends(true, PORTAL_GONE).await;
                home.enter(1).await;
                home.is_let_in(1).await;
                assert_eq!(home.rig.mgr.sending.failed, said_no);
            }
        });
    }

    #[test]
    fn it_stays_off_when_somebody_stopped_it() {
        const { assert!(LOCKS.as_millis() <= 700, "stopped, and then locked") };
        try_all(async {
            let mut home = Home::new(|_| ()).await;
            home.ends(false, "stopped_here").await;
            assert!(home.asked("GetActive") <= 8);
            // A lock a while later was not the reason.
            home.is_locked(true);
            home.stays_off("stopped_here").await;
            home.is_locked(false);
            home.stays_off("stopped_here").await;
            // Another setting says nothing about this.
            home.apply(true, false).await;
            home.stays_off("stopped_here").await;
            // The user allows it again. The real way is not for a test.
            home.rig.mgr.opening = true;
            home.apply(true, true).await;
            assert_eq!(home.why_now(), "portal_asks");
            home.open().await;
            // Then a lock counts.
            home.is_locked(true);
            home.ends(false, AFTER_LOCK).await;
        });
    }

    #[test]
    fn it_stays_off_when_somebody_stops_it_right_after_a_crossing() {
        try_all(async {
            let mut home = Home::new(|_| ()).await;
            home.ends(true, PORTAL_GONE).await;
            home.enter(1).await;
            home.is_let_in(1).await;
            home.ends(false, "desktop_ended").await;
            // It is not known yet whether it was a lock.
            home.stays_off("desktop_ended").await;
            home.why("stopped_here").await;
            home.stays_off("stopped_here").await;
            assert_eq!(home.asked("Start"), 2, "it came back");
        });
    }

    #[test]
    fn it_stays_off_where_nobody_can_tell_a_lock() {
        try_all(async {
            for (portal, silent) in [(false, ""), (true, ""), (false, "GetActive")] {
                let mut home = Home::new(|w| w.locked = None).await;
                home.world.borrow_mut().silent = silent;
                home.ends(portal, "desktop_ended").await;
                home.known(1).await;
                home.world.borrow_mut().silent = "";
                home.stays_off("desktop_ended").await;
            }
        });
    }

    #[test]
    fn it_comes_back_when_the_service_started_on_a_locked_screen() {
        try_all(async {
            let (no, broken) = ("portal_refused", "not_possible");
            for (said, is_locked) in [(no, false), (no, true), (broken, false), (broken, true)] {
                let mut home = Home::new(|_| ()).await;
                home.is_locked(is_locked);
                if said == no {
                    home.world.borrow_mut().code = 2;
                    home.open().await;
                } else {
                    // The lock came while it started, and the portal refused one of the next steps.
                    let reason = Reason::new(broken, "AccessDenied");
                    home.rig.mgr.backend = Backend::none("nothing yet");
                    home.rig.mgr.opening = true;
                    let opened = KvmCtl::BackendOpened(Backend::none(reason));
                    home.rig.mgr.handle_ctl(opened).await;
                }
                home.known(1).await;
                assert_eq!(home.why_now(), if is_locked { AFTER_LOCK } else { said });
                if !is_locked {
                    home.stays_off(said).await;
                    continue;
                }
                home.world.borrow_mut().code = 0;
                home.is_locked(false);
                home.enter(1).await;
                home.is_let_in(1).await;
            }
        });
    }

    #[test]
    fn a_no_at_a_crossing_counts() {
        try_all(async {
            let mut home = Home::new(|_| ()).await;
            home.ends(true, PORTAL_GONE).await;
            home.world.borrow_mut().code = 2;
            home.enter(1).await;
            home.is_sent_back(1, "not_now").await;
            home.known(2).await;
            home.stays_off("portal_refused").await;
        });
    }

    #[test]
    fn nobody_is_asked_without_a_permission() {
        try_all(async {
            for portal in [false, true] {
                let mut home = Home::new(|w| w.gives = None).await;
                home.is_locked(!portal);
                home.ends(portal, "desktop_ended").await;
                home.known(1).await;
                home.stays_off("desktop_ended").await;
            }
            // Nor for a device that may not drive any more.
            let mut home = Home::new(|_| ()).await;
            home.ends(true, PORTAL_GONE).await;
            home.rig.may = Rc::new(());
            home.stays_off(PORTAL_GONE).await;
            // The next one is not given.
            let mut home = Home::new(|_| ()).await;
            home.ends(true, PORTAL_GONE).await;
            home.world.borrow_mut().gives = None;
            home.enter(1).await;
            home.is_let_in(1).await;
            home.ends(true, "desktop_ended").await;
            home.known(2).await;
            home.stays_off("desktop_ended").await;
            // It was there at the end, and is gone at the crossing.
            let mut home = Home::new(|_| ()).await;
            home.ends(true, PORTAL_GONE).await;
            let token = home.rig.mgr.desktop().expect("a desktop");
            std::fs::remove_file(&token.token.ours).expect("remove");
            home.stays_off(PORTAL_GONE).await;
        });
    }

    #[test]
    fn nobody_waits_long_and_the_opening_goes_on() {
        try_all(async {
            let mut home = Home::new(|_| ()).await;
            home.ends(true, PORTAL_GONE).await;
            home.world.borrow_mut().waits = true;
            for route in [1, 2] {
                home.enter(route).await;
                assert!(home.rig.mgr.opening, "the service waited for it");
                home.go_on("it is asked", |home| home.asked("Start") == 2)
                    .await;
                assert!(home.sent.is_empty(), "{:?}", home.sent);
                home.time_is_up();
                home.is_sent_back(route, "not_now").await;
                assert_eq!(home.why_now(), "portal_asks");
            }
            home.world.borrow_mut().waits = false;
            home.go_on("it opens", |home| home.rig.mgr.is_active())
                .await;
            assert_eq!(home.asked("Start"), 2, "a permission was lost");
            assert!(home.sent.is_empty(), "{:?}", home.sent);
            home.enter(3).await;
            home.is_let_in(3).await;
        });
    }

    #[test]
    fn who_waited_too_long_is_sent_back_also_when_it_opens_just_then() {
        try_all(async {
            let mut home = Home::new(|_| ()).await;
            home.ends(true, PORTAL_GONE).await;
            home.enter(1).await;
            let opened = home.ctl.recv().await.expect("it opens");
            home.time_is_up();
            home.rig.mgr.handle_ctl(opened).await;
            assert!(home.rig.mgr.is_active());
            assert_eq!(home.rig.sent(), [back(1, "not_now")]);
        });
    }

    #[test]
    fn of_who_waits_only_what_is_read_is_kept() {
        try_all(async {
            let mut home = Home::new(|_| ()).await;
            home.ends(true, PORTAL_GONE).await;
            let mut body = enter(1);
            // Whatever `handle_packet` asks an `enter` for.
            let (_, asks) = include_str!("mod.rs")
                .split_once("TYPE_KVM_ENTER => {")
                .expect("its arm");
            let (asks, _) = asks.split_once("TYPE_KVM_LEAVE => {").expect("the next");
            let parts: Vec<&str> = asks.split('"').collect();
            for part in parts.windows(2) {
                let before = part[0].lines().last().unwrap_or_default();
                if before.ends_with("get(") || before.contains("body_") {
                    body[part[1]] = json!(1);
                }
            }
            assert_eq!(body["scale"], 1, "they are found");
            let kept = body.clone();
            body["other"] = json!("long");
            home.rig.packet(ENTER, body).await;
            let knock = home.rig.mgr.again.knock.as_ref().expect("it waits");
            assert_eq!(Json::Object(knock.packet.body.clone()), kept);
        });
    }

    #[test]
    fn what_does_not_work_once_is_tried_again() {
        try_all(async {
            let mut home = Home::new(|_| ()).await;
            home.ends(true, PORTAL_GONE).await;
            // Nobody can tell a lock for a moment, with an answer or without one.
            home.world.borrow_mut().locked = None;
            for (route, silent) in [(7, ""), (8, "GetActive")] {
                home.world.borrow_mut().silent = silent;
                home.enter(route).await;
                home.is_sent_back(route, "not_now").await;
            }
            home.world.borrow_mut().silent = "";
            assert_eq!(home.asked("Start"), 1);
            home.is_locked(false);
            let opened = KvmCtl::BackendOpened(Backend::none("the desktop does not answer"));
            home.rig.mgr.handle_ctl(opened).await;
            home.why(PORTAL_GONE).await;
            home.enter(1).await;
            home.is_let_in(1).await;
        });
    }

    #[test]
    fn off_and_on_while_it_opens_loses_no_lock() {
        try_all(async {
            let mut home = Home::new(|_| ()).await;
            home.ends(true, PORTAL_GONE).await;
            home.is_locked(true);
            home.enter(1).await;
            let paused = KvmConfig {
                paused: true,
                ..KvmConfig::default()
            };
            home.apply_all(paused, Allowed::default()).await;
            home.apply(true, true).await;
            home.is_sent_back(1, "not_now").await;
            home.why(AFTER_LOCK).await;
            home.is_locked(false);
            home.enter(2).await;
            home.is_let_in(2).await;
        });
    }

    #[test]
    fn an_answer_that_comes_too_late_changes_nothing() {
        try_all(async {
            let mut home = Home::new(|_| ()).await;
            let late = || KvmCtl::DesktopEnded(End::Session, Some(true));
            home.rig.mgr.handle_ctl(late()).await;
            assert!(home.rig.mgr.is_active(), "it worked");
            home.ends(true, PORTAL_GONE).await;
            home.rig.mgr.opening = true;
            home.rig.mgr.handle_ctl(late()).await;
            assert_eq!(home.why_now(), PORTAL_GONE);
            home.rig.mgr.opening = false;
            home.rig.mgr.stop_receiving().await;
            home.rig.mgr.handle_ctl(late()).await;
            assert_eq!(home.why_now(), json!(null));
        });
    }

    #[test]
    fn who_does_not_wait_any_more_does_not_come_in() {
        try_all(async {
            for end in ["leave", "gone", "no right", "off", "another"] {
                let mut home = Home::new(|_| ()).await;
                home.ends(true, PORTAL_GONE).await;
                home.world.borrow_mut().waits = true;
                home.enter(1).await;
                match end {
                    "leave" => {
                        // An old one says nothing about this, and that of another device neither.
                        let leave = packet::TYPE_KVM_LEAVE;
                        home.rig.packet(leave, json!({"route": 9})).await;
                        let packet = Packet::kvm(leave, 1, json!({}));
                        let now = Instant::now();
                        home.rig.mgr.handle_packet(OTHER, packet, now).await;
                        assert!(home.rig.mgr.again.knock.is_some());
                        home.rig.packet(leave, json!({"route": 1})).await;
                    }
                    // And it is back before the desktop is.
                    "gone" => home.rig.link(super::super::tests::PEER, None).await,
                    "no right" => home.rig.may = Rc::new(()),
                    "off" => {
                        home.rig.mgr.stop_receiving().await;
                        assert_eq!(home.rig.sent(), [back(1, "not_now")]);
                    }
                    _ => {
                        let packet = Packet::kvm(ENTER, 5, enter(5));
                        let now = Instant::now();
                        home.rig.mgr.handle_packet(OTHER, packet, now).await;
                        home.is_sent_back(1, "not_now").await;
                        let knock = home.rig.mgr.again.knock.as_mut().expect("it waits");
                        knock.until += ms(60_000);
                        home.world.borrow_mut().waits = false;
                        home.is_let_in(5).await;
                        continue;
                    }
                }
                home.world.borrow_mut().waits = false;
                let is_done = |home: &Home| !home.rig.mgr.opening;
                home.go_on(end, is_done).await;
                assert_eq!(home.rig.mgr.is_active(), end != "off", "{end}");
                assert!(!home.sent.iter().any(|(name, _)| name == "lane"), "{end}");
                assert_eq!(home.rig.mgr.status_json()["sessions"], json!([]), "{end}");
            }
        });
    }

    #[test]
    fn what_waits_for_a_desktop_that_hangs_is_not_typed_once_the_right_is_gone() {
        try_all(async {
            for is_kde in [false, true] {
                let mut home = Home::new(|w| w.is_kde = is_kde).await;
                home.enter(1).await;
                home.is_let_in(1).await;
                let key = |seq: u32, code: u16, pressed: bool| json!({"seq": seq, "moveSeq": 0, "fence": [0, 0], "key": {"code": code, "pressed": pressed}});
                let held = json!({"route": 1, "events": [key(1, 30, true)]});
                home.rig.packet(packet::TYPE_KVM_EVENTS, held).await;
                let has =
                    |home: &Home, what: &str| home.world.borrow().got.iter().any(|l| l == what);
                home.go_on("a held key", |home| has(home, "key 30 down"))
                    .await;

                home.world.borrow_mut().stands = true;
                let Backend::Wayland(WaylandBackend::Portal(desktop)) = &mut home.rig.mgr.backend
                else {
                    panic!("no portal");
                };
                while desktop.go_on() == Ok(true) {
                    desktop
                        .apply(InjectOp::Move { dx: 1.0, dy: 0.0 })
                        .expect("it works");
                }
                let typed = json!({"route": 1, "events": [key(2, 32, true), key(3, 32, false)]});
                home.rig.packet(packet::TYPE_KVM_EVENTS, typed).await;
                // The desktop goes on in the same moment, before the service notices it.
                home.world.borrow_mut().stands = false;
                sleep(ms(100)).await;
                home.rig.mgr.stop_receiving().await;
                home.go_on("it is let go", |home| has(home, "key 30 up"))
                    .await;
                assert!(!has(&home, "key 32 down"), "typed without the right");
            }
        });
    }
}
