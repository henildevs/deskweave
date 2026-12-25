// SPDX-License-Identifier: GPL-3.0-only

//! Being controlled comes back by itself after the desktop has ended it (GNOME, KDE): at the next crossing,
//! after a lock of the screen or when the portal has gone. Not when somebody stopped it by hand.

use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use log::{debug, info};
use serde_json::json;
use tokio::time::{sleep, timeout};
use zbus::Message;
use zbus::message::Flags;

use super::edge_portal::{PORTAL_ENDED, RELEASE, ask};
use super::remote_desktop::{RemoteDesktop, Token};
use super::wayland::{WaylandBackend, is_gnome};
use super::{Backend, KvmCtl, KvmManager, body_u32};
use crate::dbus;
use crate::features::Reason;
use crate::packet::{self, Packet};

/// So long an `enter` waits for the desktop. It needs 10 to 60 ms, and the other computer waits for 1 s.
const KEEP: Duration = Duration::from_millis(500);
/// GNOME ends the control first, and says a moment later that it is locked.
const LOCKS: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 2000 });
const LOOK: Duration = Duration::from_millis(100);

const AFTER_LOCK: &str = "after_lock";
const PORTAL_GONE: &str = "portal_gone";

/// The app has words of its own for each.
fn because(why: &'static str) -> Reason {
    let text = match why {
        AFTER_LOCK => "the screen was locked; it comes back at the next crossing",
        PORTAL_GONE => "the portal of the desktop ended; it comes back at the next crossing",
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
    pub is_gnome: bool,
}

impl Desktop {
    pub fn here() -> Result<Self, Reason> {
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        Ok(Self {
            bus: dbus::bus_path()?,
            token: Token::here()?,
            is_gnome: is_gnome(&desktop),
        })
    }

    pub async fn open(&self) -> Result<RemoteDesktop, Reason> {
        RemoteDesktop::open(&self.bus, &self.token, self.is_gnome).await
    }

    /// `None` if nobody can tell. Two questions, 1 s at most for each.
    async fn is_locked(&self) -> Option<bool> {
        let mut bus = timeout(RELEASE, dbus::connect(&self.bus))
            .await
            .ok()?
            .ok()?;
        for (to, path, interface) in [
            // Not the name `org.gnome.ScreenSaver`: a program of 33 MB is started for that.
            (
                "org.gnome.Shell",
                "/org/gnome/ScreenSaver",
                "org.gnome.ScreenSaver",
            ),
            (
                "org.freedesktop.ScreenSaver",
                "/org/freedesktop/ScreenSaver",
                "org.freedesktop.ScreenSaver",
            ),
        ] {
            let question = Message::method_call(path, "GetActive").and_then(|m| {
                let question = m.destination(to)?.interface(interface)?;
                question.with_flags(Flags::NoAutoStart)?.build(&())
            });
            let answer = ask(&mut bus, &question.ok()?, RELEASE).await;
            if let Some(locked) = answer.ok().and_then(|a| a.body().deserialize().ok()) {
                return Some(locked);
            }
        }
        None
    }

    /// Whether a lock was why it ended, or did not begin.
    async fn was_locked(&self, end: End) -> Option<bool> {
        let until = Instant::now() + LOCKS;
        loop {
            let locked = self.is_locked().await;
            let is_clear = locked == Some(true) || end == End::Portal && locked.is_some();
            if is_clear || Instant::now() > until {
                return locked;
            }
            sleep(LOOK).await;
        }
    }

    /// Never where it is locked, or where nobody can tell: only GNOME refuses that itself.
    async fn open_again(&self) -> Result<Backend, Reason> {
        match self.is_locked().await {
            Some(false) => {
                let portal = WaylandBackend::Portal(Box::new(self.open().await?));
                Ok(Backend::Wayland(portal))
            }
            Some(true) => Err(because(AFTER_LOCK)),
            None => Err("the desktop does not say whether it is locked".into()),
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
    knock: Option<Knock>,
    pub(super) desktop: Option<Rc<Desktop>>,
}

impl Again {
    pub fn deadline(&self) -> Option<Instant> {
        self.knock.as_ref().map(|k| k.until)
    }
}

impl KvmManager {
    pub(super) async fn portal_ended(&mut self, e: &str) {
        self.backend_gone(because("desktop_ended")).await;
        let is_portal = e == PORTAL_ENDED;
        self.find_out(if is_portal { End::Portal } else { End::Session });
    }

    fn desktop(&mut self) -> Option<Rc<Desktop>> {
        if self.again.desktop.is_none() {
            self.again.desktop = Desktop::here().ok().map(Rc::new);
        }
        self.again.desktop.clone()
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
        tokio::task::spawn_local(async move {
            let _ = ctl_tx.send(match ended {
                Some(end) => KvmCtl::DesktopEnded(end, desktop.was_locked(end).await),
                None => {
                    let opened = desktop.open_again().await;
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
        let may = self.again.may && peer.may.strong_count() > 0;
        if !is_enter || !may {
            return;
        }
        let Some(desktop) = self.desktop().filter(|d| d.token.is_saved()) else {
            return;
        };
        let knock = Knock {
            device: device.to_owned(),
            route,
            packet: packet.clone(),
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
        if self.again.deadline().is_some_and(|until| now >= until) {
            self.forget_knock(None);
        }
    }

    /// Nobody wants to be controlled any more.
    pub(super) fn not_again(&mut self) {
        self.forget_knock(None);
        self.again.may = false;
    }

    /// A backend was opened, or not.
    pub(super) async fn after_opening(&mut self) {
        self.knock_tick(Instant::now());
        if self.is_active() {
            if std::mem::take(&mut self.again.may) {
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
        if why == Some("portal_refused") {
            self.again.may = false;
            self.find_out(End::Refused);
        } else if self.again.may && why != Some(AFTER_LOCK) {
            // It did not work this time.
            self.backend = Backend::none(because(PORTAL_GONE));
        }
        let is_locked = why == Some(AFTER_LOCK);
        if let Some(knock) = self.again.knock.take() {
            self.turn_away(&knock, if is_locked { "locked" } else { "not_now" });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use serde_json::Value as Json;
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    use super::super::edge_portal::tests::{ms, try_all};
    use super::super::remote_desktop::tests::{World, serve};
    use super::super::service::wait_deadline;
    use super::super::tests::Rig;
    use super::*;

    const ENTER: &str = packet::TYPE_KVM_ENTER;
    const OTHER: &str = "other";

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
        _dir: tempfile::TempDir,
    }

    impl Home {
        async fn new(change: impl FnOnce(&mut World)) -> Self {
            let dir = tempfile::tempdir().expect("temp dir");
            let mut world = World::new();
            change(&mut world);
            let (bus, token) = (dir.path().join("bus"), dir.path().join("token"));
            let world = serve(&bus, world);
            let (ctl_tx, ctl) = unbounded_channel();
            let mut rig = Rig::new().await;
            rig.link(OTHER, None).await;
            rig.mgr.ctl_tx = ctl_tx;
            rig.mgr.again.desktop = Some(Rc::new(Desktop {
                bus,
                token: Token {
                    ours: token,
                    old: None,
                },
                is_gnome: true,
            }));
            let mut home = Self {
                rig,
                ctl,
                world,
                sent: Vec::new(),
                _dir: dir,
            };
            home.open().await;
            home
        }

        /// As when the user allows it.
        async fn open(&mut self) {
            let desktop = self.rig.mgr.desktop().expect("a desktop");
            let opened = desktop.open().await;
            let opened = opened.map(|p| Backend::Wayland(WaylandBackend::Portal(Box::new(p))));
            self.rig.mgr.backend = Backend::none("nothing yet");
            self.rig.mgr.opening = true;
            let opened = KvmCtl::BackendOpened(opened.unwrap_or_else(Backend::none));
            self.rig.mgr.handle_ctl(opened).await;
        }

        async fn go_on(&mut self, what: &str, is: impl Fn(&Self) -> bool) {
            let since = Instant::now();
            while !is(self) {
                assert!(since.elapsed() < ms(10_000), "{what}: {:?}", self.sent);
                let mgr = &mut self.rig.mgr;
                let deadline = mgr.next_timer_deadline();
                tokio::select! {
                    Some(ctl) = self.ctl.recv() => mgr.handle_ctl(ctl).await,
                    captured = mgr.next_captured() => mgr.on_captured(captured, Instant::now()).await,
                    () = wait_deadline(deadline) => mgr.on_tick().await,
                    () = sleep(ms(1)) => {}
                }
                self.sent.extend(self.rig.sent());
            }
        }

        async fn why(&mut self, why: &str) {
            let is = |home: &Self| home.rig.mgr.status_json()["why"] == why;
            self.go_on(why, is).await;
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

        /// Not even in a while, and nobody is asked for anything.
        async fn stays_off(&mut self, why: &str) {
            let asked = self.world.borrow().asked.len();
            self.rig.packet(ENTER, enter(90)).await;
            let since = Instant::now();
            self.go_on("a while", |_| since.elapsed() > ms(100)).await;
            assert_eq!(self.world.borrow().asked.len(), asked);
            assert!(self.sent.is_empty(), "{:?}", self.sent);
            assert_eq!(self.rig.mgr.status_json()["why"], why);
        }
    }

    #[test]
    fn it_comes_back_after_a_lock_and_not_before() {
        try_all(async {
            let mut home = Home::new(|_| ()).await;
            home.rig.packet(ENTER, enter(1)).await;
            home.is_let_in(1).await;
            // GNOME says only a moment later that it is locked.
            let world = home.world.clone();
            tokio::task::spawn_local(async move {
                sleep(ms(150)).await;
                world.borrow_mut().locked = Some(true);
            });
            home.ends(false, AFTER_LOCK).await;
            for route in [2, 3] {
                home.rig.packet(ENTER, enter(route)).await;
                home.is_sent_back(route, "locked").await;
            }
            assert_eq!(home.asked("Start"), 1, "nothing at the lock screen");
            assert_eq!(home.rig.mgr.status_json()["why"], AFTER_LOCK);
            home.world.borrow_mut().locked = Some(false);
            home.rig.mgr.sending.failed = true;
            home.rig.packet(ENTER, enter(4)).await;
            home.is_let_in(4).await;
            assert!(!home.rig.mgr.sending.failed, "no way home");
            let arrived = |home: &Home| !home.world.borrow().got.is_empty();
            home.go_on("the pointer", arrived).await;
            assert_eq!(home.world.borrow().came.as_deref(), Some("new"));
            assert_eq!(home.rig.mgr.status_json()["backend"], "libei");
            // And after the next one.
            home.world.borrow_mut().locked = Some(true);
            home.ends(false, AFTER_LOCK).await;
        });
    }

    #[test]
    fn it_stays_off_when_somebody_stopped_it() {
        try_all(async {
            let mut home = Home::new(|_| ()).await;
            home.ends(false, "stopped_here").await;
            home.stays_off("stopped_here").await;
            // Until it is allowed again. Then a lock counts.
            home.open().await;
            home.world.borrow_mut().locked = Some(true);
            home.ends(false, AFTER_LOCK).await;
        });
    }

    #[test]
    fn it_stays_off_where_nobody_can_tell_a_lock() {
        try_all(async {
            for portal in [false, true] {
                let mut home = Home::new(|w| w.locked = None).await;
                home.ends(portal, "desktop_ended").await;
                let since = Instant::now();
                home.go_on("it is known", |_| since.elapsed() > ms(500))
                    .await;
                home.stays_off("desktop_ended").await;
            }
        });
    }

    #[test]
    fn it_comes_back_when_the_service_started_on_a_locked_screen() {
        try_all(async {
            for (is_locked, why) in [(false, "portal_refused"), (true, AFTER_LOCK)] {
                let mut home = Home::new(|_| ()).await;
                {
                    let mut world = home.world.borrow_mut();
                    (world.code, world.locked) = (2, Some(is_locked));
                }
                home.open().await;
                home.why(why).await;
                let since = Instant::now();
                home.go_on("it is known", |_| since.elapsed() > ms(500))
                    .await;
                if !is_locked {
                    // The user said no.
                    home.stays_off(why).await;
                    continue;
                }
                {
                    let mut world = home.world.borrow_mut();
                    (world.code, world.locked) = (0, Some(false));
                }
                home.rig.packet(ENTER, enter(1)).await;
                home.is_let_in(1).await;
            }
        });
    }

    #[test]
    fn nobody_is_asked_without_a_permission() {
        try_all(async {
            for portal in [false, true] {
                let mut home = Home::new(|w| w.gives = None).await;
                home.world.borrow_mut().locked = Some(!portal);
                World::ends(&home.world, portal).await;
                let since = Instant::now();
                home.go_on("it is known", |_| since.elapsed() > ms(500))
                    .await;
                home.stays_off("desktop_ended").await;
            }
            // Nor for a device that may not drive any more.
            let mut home = Home::new(|_| ()).await;
            home.ends(true, "portal_gone").await;
            home.rig.may = Rc::new(());
            home.stays_off("portal_gone").await;
            // It was there at the end, and is gone at the crossing.
            let mut home = Home::new(|_| ()).await;
            home.ends(true, "portal_gone").await;
            let token = home
                .rig
                .mgr
                .desktop()
                .expect("a desktop")
                .token
                .ours
                .clone();
            std::fs::remove_file(token).expect("remove");
            home.stays_off("portal_gone").await;
        });
    }

    #[test]
    fn nobody_waits_long_and_the_opening_goes_on() {
        try_all(async {
            let mut home = Home::new(|_| ()).await;
            home.ends(true, "portal_gone").await;
            home.world.borrow_mut().slow = ms(1300);
            for route in [1, 2] {
                let since = Instant::now();
                home.rig.packet(ENTER, enter(route)).await;
                assert!(since.elapsed() < ms(100), "the service waits");
                home.is_sent_back(route, "not_now").await;
                assert!(since.elapsed() >= KEEP);
                assert!(since.elapsed() < ms(900), "the other computer gives up");
            }
            let is_open = |home: &Home| home.rig.mgr.is_active();
            home.go_on("it opens", is_open).await;
            assert_eq!(home.asked("Start"), 2, "a permission was lost");
            assert!(home.sent.is_empty(), "{:?}", home.sent);
            home.rig.packet(ENTER, enter(3)).await;
            home.is_let_in(3).await;
        });
    }

    #[test]
    fn what_does_not_work_once_is_tried_again() {
        try_all(async {
            let mut home = Home::new(|_| ()).await;
            home.ends(true, "portal_gone").await;
            // Nobody can tell a lock for a moment.
            home.world.borrow_mut().locked = None;
            home.rig.packet(ENTER, enter(7)).await;
            home.is_sent_back(7, "not_now").await;
            assert_eq!(home.asked("Start"), 1);
            home.world.borrow_mut().locked = Some(false);
            let opened = KvmCtl::BackendOpened(Backend::none("the desktop does not answer"));
            home.rig.mgr.handle_ctl(opened).await;
            home.why("portal_gone").await;
            home.rig.packet(ENTER, enter(1)).await;
            home.is_let_in(1).await;
        });
    }

    #[test]
    fn who_does_not_wait_any_more_does_not_come_in() {
        try_all(async {
            for end in ["leave", "gone", "no right", "off", "another"] {
                let mut home = Home::new(|_| ()).await;
                home.ends(true, "portal_gone").await;
                home.world.borrow_mut().slow = ms(100);
                home.rig.packet(ENTER, enter(1)).await;
                match end {
                    "leave" => {
                        // An old one says nothing about this.
                        let leave = packet::TYPE_KVM_LEAVE;
                        home.rig.packet(leave, json!({"route": 9})).await;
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
                        home.is_let_in(5).await;
                        continue;
                    }
                }
                let is_done = |home: &Home| !home.rig.mgr.opening;
                home.go_on(end, is_done).await;
                assert_eq!(home.rig.mgr.is_active(), end != "off", "{end}");
                assert!(!home.sent.iter().any(|(name, _)| name == "lane"), "{end}");
                assert_eq!(home.rig.mgr.status_json()["sessions"], json!([]), "{end}");
            }
        });
    }
}
