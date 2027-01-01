// SPDX-License-Identifier: GPL-3.0-only

//! Moves the pointer and types here through the RemoteDesktop portal (GNOME, KDE): over D-Bus it gives the
//! right to do that and a socket, on which libei takes the input. Both are read in [`RemoteDesktop::next`]
//! only, which can be dropped at any time.

use std::cell::Cell;
use std::io::ErrorKind;
use std::os::fd::{AsFd, BorrowedFd};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use deskweave_core::screen_line::ANSWERS;
use reis::ei::{self, button::ButtonState, keyboard::KeyState};
use reis::event::{Device, DeviceCapability, EiEvent};
use reis::tokio::EiConvertEventStream;
use tokio::time::{sleep, timeout};
use zbus::export::futures_core::Stream;
use zbus::zvariant::OwnedObjectPath;

use super::crossing::landing_point;
use super::edge_portal::{
    CALL, GNOME, KDE, Options, PATH, PORTAL_ENDED, RELEASE, Results, START, answer, ask, call,
    connect_input, create_session, find_portal, is_from, portal_version, read, take, text,
    watch_name,
};
use super::lane::ScrollAxis;
use super::late::{Late, Reader};
use super::receiver::{InjectOp, ScreenRect};
use crate::dbus;
use crate::features::Reason;
use crate::fsutil;
use crate::saving::{self, Turn};

const REMOTE: &str = "org.freedesktop.portal.RemoteDesktop";

/// The files of permissions that are forgotten, while the disk does not have that yet. For all [`Token`]s of a file.
static FORGOTTEN: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn forgotten() -> MutexGuard<'static, Vec<PathBuf>> {
    FORGOTTEN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the desktop gave the last time, so that it does not ask the user again. By its documents each is good for one start.
#[derive(Clone)]
pub struct Token {
    pub(super) ours: PathBuf,
    /// Up to 0.1 a library kept it, in a file that a real Lan Mouse uses, too.
    pub(super) old: Option<PathBuf>,
}

thread_local! {
    /// How many starts have a saved yes and no answer yet, and when the last of them got it.
    static ASKED: Cell<(usize, Option<Instant>)> = const { Cell::new((0, None)) };
    static ENDS: Cell<bool> = const { Cell::new(false) };
}

/// The desktop has a saved yes and has not answered. Until what it answered is saved, that yes is worth nothing.
pub(super) struct Asked(());

impl Asked {
    fn new() -> Self {
        ASKED.set((ASKED.get().0 + 1, Some(Instant::now())));
        Self(())
    }
}

impl Drop for Asked {
    fn drop(&mut self) {
        let (asked, last) = ASKED.get();
        ASKED.set((asked - 1, last));
    }
}

/// So many answers may still come by themselves. Later than that a person is asked.
pub(super) fn owed() -> usize {
    match ASKED.get() {
        (asked, Some(last)) if last.elapsed() < ANSWERS => asked,
        _ => 0,
    }
}

/// The service ends: nothing is asked from now on, and this waits for what the desktop owes.
pub(super) async fn last_answers() {
    ENDS.set(true);
    while owed() > 0 {
        sleep(Duration::from_millis(5)).await;
    }
}

/// Before each question. After [`last_answers`] this does not return: the end of the program ends it.
pub(super) async fn unless_it_ends() {
    if ENDS.get() {
        std::future::pending::<()>().await;
    }
}

impl Token {
    pub fn here() -> Result<Self, String> {
        let folder = |name| std::env::var_os(name).filter(|v| !v.is_empty());
        let cache = folder("XDG_CACHE_HOME").map(PathBuf::from);
        let cache = cache.or_else(|| Some(Path::new(&folder("HOME")?).join(".cache")));
        Ok(Self {
            ours: deskweave_core::paths::data_dir()
                .map_err(text)?
                .join("kvm-restore-token"),
            old: cache.map(|cache| cache.join("lan-mouse/remote-desktop.token")),
        })
    }

    /// The one for the capture, on GNOME from 51 on and on KDE, both with version 2 of the portal.
    pub fn of_capture() -> Result<Self, String> {
        let ours = deskweave_core::paths::data_dir().map_err(text)?;
        let ours = ours.join("capture.token");
        Ok(Self { ours, old: None })
    }

    /// Nobody may use it any more: the next time the desktop asks. An empty file, as without one the old one would count.
    /// `only_ours`: without a file of ours there is nothing to forget, and an empty one would be a "no" of the user.
    pub fn forget(&self, only_ours: bool) {
        let is_over = move |token: &Self| {
            if only_ours {
                token.read().is_none()
            } else {
                token.is_empty()
            }
        };
        if saving::rests() && is_over(self) {
            return;
        }
        let token = self.clone();
        forgotten().push(self.ours.clone());
        // It looks again in its turn: a new one may still be on its way to the disk.
        drop(saving::save(&self.ours, Turn::First, move || {
            let done = match is_over(&token) {
                true => Ok(()),
                false => fsutil::write_private(&token.ours, b""),
            };
            token.counts_again();
            done
        }));
    }

    /// Somebody said no. Where an old one could count, also: it is not to be saved.
    pub(super) fn is_empty(&self) -> bool {
        std::fs::metadata(&self.ours).is_ok_and(|file| file.len() == 0)
    }

    /// For a start: also what was forgotten a moment ago counts.
    pub(super) async fn for_a_start(&self) -> Option<(String, bool)> {
        let _ = saving::all_until(Turn::First).await;
        self.read()
    }

    /// For who gives it to the desktop, and keeps the second until the answer is saved.
    pub(super) async fn hand_over(&self) -> (Option<(String, bool)>, Option<Asked>) {
        let saved = self.for_a_start().await;
        unless_it_ends().await;
        let asked = saved.is_some().then(Asked::new);
        (saved, asked)
    }

    /// And whether it is the old one.
    pub(super) fn read(&self) -> Option<(String, bool)> {
        let (read, is_old) = match std::fs::read_to_string(&self.ours) {
            Err(e) if e.kind() == ErrorKind::NotFound => {
                (std::fs::read_to_string(self.old.as_ref()?), true)
            }
            ours => (ours, false),
        };
        let token = read.ok()?.trim().to_owned();
        (!token.is_empty()).then_some((token, is_old))
    }

    /// For what is decided now: one that was forgotten a moment ago is none, whatever the disk still has.
    pub fn is_saved(&self) -> bool {
        !forgotten().contains(&self.ours) && self.read().is_some()
    }

    fn counts_again(&self) {
        forgotten().retain(|file| *file != self.ours);
    }

    /// Saves what a start has brought, in place of the one that it was given. That one is used up. So if this is lost in a
    /// crash, the desktop asks once more, and nothing worse.
    pub(super) async fn renew(&self, used: Option<(String, bool)>, started: &mut Results) {
        let new = take::<String>(started, "restore_token");
        match new {
            Some(new) => self.save(new, used.is_some_and(|(_, is_old)| is_old)).await,
            // With the one that it was given the next start might ask, by itself.
            None if self.old.is_some() => self.save(String::new(), false).await,
            // Nobody said no: see `is_empty`.
            None => {
                self.counts_again();
                let ours = self.ours.clone();
                let remove = move || {
                    let _ = std::fs::remove_file(ours);
                    Ok(())
                };
                let _ = saving::save(&self.ours, Turn::First, remove).await;
            }
        }
    }

    pub(super) async fn save(&self, token: String, was_old: bool) {
        // This takes the place of a forgetting that still waits for the disk.
        self.counts_again();
        let to = self.clone();
        let write = move || {
            fsutil::write_private(&to.ours, token.as_bytes())?;
            if let Some(old) = to.old.filter(|_| was_old) {
                // Only the file: the folder may belong to Lan Mouse.
                let _ = std::fs::remove_file(old);
            }
            Ok(())
        };
        if let Err(e) = saving::save(&self.ours, Turn::First, write).await {
            log::warn!("kvm: the desktop will ask again at the next start: {e}");
        }
    }
}

const CLOSED: &str = "the desktop ended the session";

pub struct RemoteDesktop {
    portal: String,
    session: OwnedObjectPath,
    context: ei::Context,
    connection: reis::event::Connection,
    input: EiConvertEventStream,
    /// Those that take input now. GNOME and KDE have three: a pointer to push, one to place, and a keyboard.
    devices: Vec<Device>,
    /// How often one of them began.
    begun: u32,
    late: Late,
    is_gnome: bool,
    /// Last, as all is dropped in this order: see [`Self::close`].
    bus: dbus::Connection,
}

/// The clock of the desktop, in microseconds.
fn now() -> u64 {
    super::clock(libc::CLOCK_MONOTONIC).as_micros() as u64
}

fn screens(device: &Device) -> impl Iterator<Item = ScreenRect> {
    let number = |n: u32| i32::try_from(n).unwrap_or(i32::MAX);
    device.regions().iter().map(move |r| ScreenRect {
        x: number(r.x),
        y: number(r.y),
        width: r.width,
        height: r.height,
    })
}

impl RemoteDesktop {
    /// Waits as long as the user takes to answer.
    /// `again`: not without a permission, which may go while this begins.
    pub async fn open(
        bus: &dbus::Address,
        token: &Token,
        is_gnome: bool,
        again: bool,
    ) -> Result<Self, Reason> {
        let mut bus = dbus::connect(bus).await?;
        let portal = find_portal(&mut bus).await?;
        if portal_version(&mut bus, &portal, REMOTE).await? < 2 {
            return Err("the portal of the desktop is too old".into());
        }
        // When it ends, the session ends as if somebody had stopped it here. The bus says before that which it was.
        watch_name(&mut bus, if is_gnome { GNOME } else { KDE }).await?;
        let session = create_session(&mut bus, &portal, REMOTE, "control").await?;
        Self::ask_user(&mut bus, &portal, &session, token, again).await?;
        let kind = ei::handshake::ContextType::Sender;
        let input = connect_input(&mut bus, &portal, REMOTE, &session, kind).await?;
        let (context, connection, input) = input;
        let mut new = Self {
            bus,
            portal,
            session,
            context,
            connection,
            input,
            devices: Vec::new(),
            begun: 0,
            late: Late::default(),
            is_gnome,
        };
        let all = DeviceCapability::Pointer
            | DeviceCapability::PointerAbsolute
            | DeviceCapability::Keyboard;
        let come = async {
            while !all.iter().all(|one| new.can(one)) {
                new.flush()?;
                new.step().await?;
            }
            Ok::<_, String>(())
        };
        // One may be missing, and the others still work.
        timeout(START, come).await.unwrap_or(Ok(()))?;
        if new.devices.is_empty() {
            return Err("the desktop gave no mouse and no keyboard".into());
        }
        Ok(new)
    }

    async fn ask_user(
        bus: &mut dbus::Connection,
        portal: &str,
        session: &OwnedObjectPath,
        token: &Token,
        again: bool,
    ) -> Result<(), Reason> {
        let (saved, _asked) = token.hand_over().await;
        if again && saved.is_none() {
            return Err("nobody may control this computer any more".into());
        }
        let mut options = Options::from([
            ("handle_token", "select".into()),
            ("types", 3_u32.into()),        // keyboard and pointer
            ("persist_mode", 2_u32.into()), // until the user takes it back
        ]);
        if let Some((saved, _)) = &saved {
            options.insert("restore_token", saved.as_str().into());
        }
        let select = call(portal, PATH, REMOTE, "SelectDevices", &(session, options));
        ask(bus, &select, CALL).await?;
        answer(bus, portal, "/select", Some(CALL)).await?;
        let options = Options::from([("handle_token", "start".into())]);
        let start = call(portal, PATH, REMOTE, "Start", &(session, "", options));
        ask(bus, &start, CALL).await?;
        let mut started = answer(bus, portal, "/start", None).await?;
        token.renew(saved, &mut started).await;
        Ok(())
    }

    fn can(&self, what: DeviceCapability) -> bool {
        self.devices.iter().any(|d| d.has_capability(what))
    }

    fn event(&mut self, event: EiEvent) -> Result<(), String> {
        match event {
            EiEvent::SeatAdded(e) => e.seat.bind_capabilities(
                DeviceCapability::Pointer
                    | DeviceCapability::PointerAbsolute
                    | DeviceCapability::Button
                    | DeviceCapability::Scroll
                    | DeviceCapability::Keyboard,
            ),
            EiEvent::DeviceResumed(e) => {
                self.begun += 1;
                let device = e.device.device();
                device.start_emulating(self.connection.serial(), self.begun);
                self.devices.push(e.device);
            }
            EiEvent::DevicePaused(e) => self.without(&e.device),
            EiEvent::DeviceRemoved(e) => self.without(&e.device),
            EiEvent::Disconnected(e) => {
                return Err(format!("the desktop closed the input: {:?}", e.reason));
            }
            _ => {}
        }
        Ok(())
    }

    /// The desktop lets go of what this device held. Nothing is pressed again when it comes back.
    fn without(&mut self, device: &Device) {
        // The first one that can has pressed it.
        let keys = self.device::<ei::Keyboard>();
        let keys = keys.is_some_and(|(first, _)| first == device);
        let buttons = self.device::<ei::Button>();
        let buttons = buttons.is_some_and(|(first, _)| first == device);
        self.devices.retain(|d| d != device);
        self.late.let_go(keys, buttons);
    }

    fn device<T: ei::Interface>(&self) -> Option<(&Device, T)> {
        let mut with = self.devices.iter().map(|d| (d, d.interface::<T>()));
        with.find_map(|(device, it)| Some((device, it?)))
    }

    /// Returns the device that did it.
    fn device_for(&self, op: InjectOp) -> Option<&Device> {
        let along = |axis, v: f32| match axis {
            ScrollAxis::Vertical => (0.0, v),
            ScrollAxis::Horizontal => (v, 0.0),
        };
        Some(match op {
            InjectOp::Warp { edge, position } => {
                let all: Vec<ScreenRect> = self.devices.iter().flat_map(screens).collect();
                let (x, y) = landing_point(&all, edge, position)?;
                let is_there = |r: ScreenRect| {
                    (r.x..r.x.saturating_add_unsigned(r.width)).contains(&x)
                        && (r.y..r.y.saturating_add_unsigned(r.height)).contains(&y)
                };
                let device = self.devices.iter().find(|d| screens(d).any(is_there))?;
                let pointer = device.interface::<ei::PointerAbsolute>()?;
                pointer.motion_absolute(x as f32, y as f32);
                device
            }
            InjectOp::Move { dx, dy } => {
                let (device, pointer) = self.device::<ei::Pointer>()?;
                pointer.motion_relative(dx as f32, dy as f32);
                device
            }
            InjectOp::Button { code, pressed } => {
                let (device, button) = self.device::<ei::Button>()?;
                let state = match pressed {
                    true => ButtonState::Press,
                    false => ButtonState::Released,
                };
                button.button(code.into(), state);
                device
            }
            InjectOp::Key { code, pressed } => {
                let (device, keyboard) = self.device::<ei::Keyboard>()?;
                let state = match pressed {
                    true => KeyState::Press,
                    false => KeyState::Released,
                };
                keyboard.key(code.into(), state);
                device
            }
            // GNOME drops a part of a step there. A step is 10 of what it takes instead.
            InjectOp::Scroll { axis, v120 } if self.is_gnome && v120 % 120 != 0 => {
                let (device, scroll) = self.device::<ei::Scroll>()?;
                let (x, y) = along(axis, v120 as f32 / 12.0);
                scroll.scroll(x, y);
                device
            }
            InjectOp::Scroll { axis, v120 } => {
                let (device, scroll) = self.device::<ei::Scroll>()?;
                match axis {
                    ScrollAxis::Vertical => scroll.scroll_discrete(0, v120),
                    ScrollAxis::Horizontal => scroll.scroll_discrete(v120, 0),
                }
                device
            }
            InjectOp::ScrollSmooth { axis, value } => {
                let (device, scroll) = self.device::<ei::Scroll>()?;
                let (x, y) = along(axis, value as f32);
                scroll.scroll(x, y);
                device
            }
            InjectOp::KeyRepeat { .. } | InjectOp::CapsLock { .. } => return None,
        })
    }

    /// Whether it has ended because the portal went, or its part that is the desktop's own. The input can say first that it
    /// ended, and does not say why. The bus tells of the portal before it tells that the session is closed.
    pub async fn has_portal_ended(&mut self, e: &str) -> bool {
        if e == PORTAL_ENDED || e == CLOSED {
            return e == PORTAL_ENDED;
        }
        let why = async {
            loop {
                if let Err(e) = hear(&mut self.bus, &self.portal, &self.session).await {
                    return e == PORTAL_ENDED;
                }
            }
        };
        timeout(RELEASE, why).await.unwrap_or(false)
    }

    /// The desktop lets go of all that is held when the socket is closed, also if it reads that only later.
    pub async fn close(self) {
        let Self {
            mut bus,
            portal,
            session,
            context,
            connection,
            input,
            devices,
            ..
        } = self;
        // The socket first: GNOME 46 can crash when a session ends that still has one.
        drop((context, connection, input, devices));
        let interface = "org.freedesktop.portal.Session";
        let close = call(&portal, &session, interface, "Close", &());
        if let Err(e) = ask(&mut bus, &close, RELEASE).await {
            log::debug!("kvm: Wayland: {e}");
        }
    }
}

/// The next message on the bus. `Err` when it says that all has ended.
async fn hear(bus: &mut dbus::Connection, portal: &str, session: &str) -> Result<(), String> {
    let message = read(bus).await?;
    let header = message.header();
    let ours = header.path().is_some_and(|p| p.as_str() == session);
    let is_end = header.member().is_some_and(|m| m == "Closed");
    match ours && is_end && is_from(&message, portal) {
        true => Err(CLOSED.into()),
        false => Ok(()),
    }
}

impl Reader for RemoteDesktop {
    fn late(&self) -> &Late {
        &self.late
    }

    fn late_mut(&mut self) -> &mut Late {
        &mut self.late
    }

    fn socket(&self) -> BorrowedFd<'_> {
        self.context.as_fd()
    }

    fn flush(&self) -> Result<bool, String> {
        match self.context.flush().map_err(std::io::Error::from) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == ErrorKind::WouldBlock => Ok(false),
            Err(e) => Err(text(e)),
        }
    }

    fn write(&mut self, op: InjectOp) -> bool {
        let device = self.device_for(op);
        if let Some(device) = device {
            device.device().frame(self.connection.serial(), now());
        }
        device.is_some()
    }

    async fn step(&mut self) -> Result<(), String> {
        let Self { bus, input, .. } = self;
        tokio::select! {
            said = hear(bus, &self.portal, &self.session) => said,
            event = std::future::poll_fn(|cx| Pin::new(&mut *input).poll_next(cx)) => match event {
                Some(Ok(event)) => self.event(event),
                Some(Err(e)) => Err(text(e)),
                None => Err("the desktop closed the input".into()),
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::cell::RefCell;
    use std::os::fd::OwnedFd;
    use std::os::unix::fs::PermissionsExt;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use crate::task::spawn;
    use reis::PendingRequestResult::Request;
    use reis::eis;
    use reis::handshake::EisHandshaker;
    use reis::request::{self, EisRequest, EisRequestConverter};
    use serde_json::json;
    use tokio::net::{UnixListener, UnixStream};
    use zbus::Message;
    use zbus::connection::Builder;
    use zbus::export::serde::Serialize;
    use zbus::message::Flags;
    use zbus::zvariant::{self, DynamicType, Value};

    use super::super::Backend;
    use super::super::LONGEST;
    use super::super::capture::Captured;
    use super::super::edge_portal::Results;
    use super::super::edge_portal::tests::{ms, soon, try_all, until};
    use super::super::receiver::Edge;
    use super::super::tests::{PEER, Rig};
    use super::super::wayland::WaylandBackend;
    use super::*;
    use crate::packet;

    const SESSION: &str = "/org/freedesktop/portal/desktop/session/1/control";
    const REQUEST: &str = "/org/freedesktop/portal/desktop/request/1/";
    const THEM: &str = ":1.7";
    const LEFT: u16 = 272;

    #[derive(Default)]
    pub struct World {
        pub asked: Vec<String>,
        /// The rules for the signals that it is to get.
        watched: Vec<String>,
        /// It does not answer this one.
        pub silent: &'static str,
        /// What it says when it is to start, and after how long. 0 is yes.
        pub code: u32,
        pub slow: Duration,
        /// It does not start as long as this is set.
        pub waits: bool,
        /// Whether it is locked, if it says so. The lock can come when it is asked for this time.
        pub locked: Option<bool>,
        pub locks_at: usize,
        /// Else it is GNOME. Each has a name of its own for that question.
        pub is_kde: bool,
        /// The token that it was given, and the one that it gives.
        pub came: Option<String>,
        pub gives: Option<&'static str>,
        /// One pointer that can be placed for each of these lists of screens.
        screens: Vec<Vec<(u32, u32, u32, u32)>>,
        devices: Vec<request::Device>,
        /// Those that may send input.
        begun: Vec<request::Device>,
        context: Option<eis::Context>,
        /// The desktop reads nothing.
        pub stands: bool,
        pub got: Vec<String>,
        /// The clock of the last input.
        time: u64,
        /// The other end is closed: the input, and D-Bus.
        pub no_input: bool,
        no_bus: bool,
        /// Where the last session was made.
        bus: Option<zbus::Connection>,
        /// Who waits for the end of a lock.
        pub waits_for_unlock: Option<zbus::Connection>,
    }

    impl World {
        pub fn new() -> Self {
            Self {
                locked: Some(false),
                gives: Some("new"),
                screens: vec![vec![(0, 0, 1280, 720)]],
                ..Self::default()
            }
        }

        /// GNOME says that the lock has changed.
        pub async fn lock_changes(world: &Rc<RefCell<Self>>, locked: bool) {
            world.borrow_mut().locked = Some(locked);
            let bus = world.borrow().waits_for_unlock.clone();
            let bus = bus.expect("nobody waits");
            let world = world.clone();
            let name = ("org.gnome.ScreenSaver", "ActiveChanged");
            let desk = Desk { bus, world };
            desk.signal("/org/gnome/ScreenSaver", name, &locked).await;
        }

        pub fn close_input(&self) {
            let context = self.context.as_ref().expect("input");
            let socket = context.as_fd().try_clone_to_owned().expect("socket");
            let socket = std::os::unix::net::UnixStream::from(socket);
            socket.shutdown(std::net::Shutdown::Both).expect("shutdown");
        }

        /// The session ends, or the whole portal.
        pub async fn ends(world: &Rc<RefCell<Self>>, portal: bool) {
            let bus = world.borrow().bus.clone().expect("a session");
            let world = world.clone();
            let desk = Desk { bus, world };
            if portal {
                let owner = (dbus::BUS_NAME, "NameOwnerChanged");
                let names = ("org.freedesktop.portal.Desktop", THEM, "");
                desk.signal("/org/freedesktop/DBus", owner, &names).await;
            } else {
                let session = ("org.freedesktop.portal.Session", "Closed");
                desk.signal(SESSION, session, &(Options::new(),)).await;
            }
        }
    }

    /// So many answers are owed. From now on their time is not over before the test says so, however busy this machine is.
    pub fn asked() -> usize {
        let (asked, _) = ASKED.get();
        ASKED.set((asked, Some(Instant::now() + ms(60_000))));
        asked
    }

    /// The same desktop for each connection to this bus.
    pub fn serve(path: &Path, world: World) -> Rc<RefCell<World>> {
        let socket = UnixListener::bind(path).expect("socket");
        let world = Rc::new(RefCell::new(world));
        let shared = world.clone();
        spawn(async move {
            while let Ok((stream, _)) = socket.accept().await {
                spawn(Desk::talk(stream, shared.clone()));
            }
        });
        world
    }

    /// The bus, the portal and the desktop, played by the test.
    #[derive(Clone)]
    struct Desk {
        bus: zbus::Connection,
        world: Rc<RefCell<World>>,
    }

    impl Desk {
        async fn talk(stream: UnixStream, world: Rc<RefCell<World>>) -> Self {
            let bus = Builder::unix_stream(stream).server(zbus::Guid::generate());
            let bus = bus.expect("server").p2p().build_message_stream();
            let mut calls = bus.await.expect("bus");
            let desk = Self {
                bus: zbus::Connection::from(&calls),
                world,
            };
            let us = desk.clone();
            spawn(async move {
                while let Some(call) = dbus::tests::heard(&mut calls).await {
                    us.answer(&call).await;
                }
                us.world.borrow_mut().no_bus = true;
            });
            desk
        }

        async fn signal(
            &self,
            path: &str,
            name: (&str, &str),
            body: &(impl Serialize + DynamicType),
        ) {
            let signal = Message::signal(path, name.0, name.1).expect("signal");
            let from = if name.0 == dbus::BUS_NAME {
                name.0
            } else {
                THEM
            };
            let signal = signal.sender(from).expect("sender").build(body);
            // Who has left the bus does not hear it.
            let _ = self.bus.send(&signal.expect("signal")).await;
        }

        async fn answer(&self, call: &Message) {
            let (header, body) = (call.header(), call.body());
            let name = header.member().expect("a name").to_string();
            let is_bus = header
                .destination()
                .is_some_and(|to| to.as_str() == dbus::BUS_NAME);
            {
                let mut world = self.world.borrow_mut();
                world.asked.push(name.clone());
                if world.silent == name {
                    return;
                }
            }
            let reply = |body: &dyn Fn(zbus::message::Builder) -> zbus::Result<Message>| {
                let reply = Message::method_return(&header).expect("reply");
                let from = if is_bus { dbus::BUS_NAME } else { THEM };
                body(reply.sender(from).expect("sender")).expect("reply")
            };
            let mut done = None;
            let reply = match name.as_str() {
                "Hello" => reply(&|m| m.build(&":1.1")),
                "AddMatch" => {
                    let rule = body.deserialize::<&str>().expect("a rule");
                    self.world.borrow_mut().watched.push(rule.to_owned());
                    if rule.contains("ActiveChanged") {
                        self.world.borrow_mut().waits_for_unlock = Some(self.bus.clone());
                    }
                    reply(&|m| m.build(&()))
                }
                "StartServiceByName" => reply(&|m| m.build(&1_u32)),
                "GetNameOwner" => reply(&|m| m.build(&THEM)),
                "GetActive" => {
                    let flags = header.primary().flags();
                    assert!(flags.contains(Flags::NoAutoStart), "it may start a program");
                    let mut world = self.world.borrow_mut();
                    if world.asked.iter().filter(|a| **a == name).count() == world.locks_at {
                        world.locked = Some(true);
                    }
                    let kde = "org.freedesktop.ScreenSaver";
                    let (to, path, interface) = match world.is_kde {
                        true => (kde, "/org/freedesktop/ScreenSaver", kde),
                        false => (
                            "org.gnome.Shell",
                            "/org/gnome/ScreenSaver",
                            "org.gnome.ScreenSaver",
                        ),
                    };
                    let is_known = header.destination().is_some_and(|n| n == to)
                        && header.path().is_some_and(|n| n == path)
                        && header.interface().is_some_and(|n| n == interface);
                    match world.locked.filter(|_| is_known) {
                        Some(locked) => reply(&|m| m.build(&locked)),
                        None => {
                            let unknown = "org.freedesktop.DBus.Error.ServiceUnknown";
                            let no = Message::error(&header, unknown).expect("error");
                            let no = no.sender(dbus::BUS_NAME).expect("sender");
                            no.build(&()).expect("error")
                        }
                    }
                }
                "Get" => reply(&|m| m.build(&Value::from(2_u32))),
                "CreateSession" => {
                    // The part of GNOME is there only at the third time.
                    let tries = |w: &World| w.asked.iter().filter(|a| **a == name).count();
                    // KDE lets it begin while it is locked.
                    let is_locked = {
                        let world = self.world.borrow();
                        !world.is_kde && world.locked == Some(true)
                    };
                    let code = u32::from(tries(&self.world.borrow()) < 3 || is_locked);
                    self.world.borrow_mut().bus = Some(self.bus.clone());
                    let results = [("session_handle", SESSION.into())].into();
                    done = Some(("control", code, results));
                    reply(&|m| m.build(&()))
                }
                "SelectDevices" => {
                    let select = body.deserialize::<(OwnedObjectPath, Results)>();
                    let (_, mut options) = select.expect("options");
                    assert_eq!(take(&mut options, "types"), Some(3_u32));
                    assert_eq!(take(&mut options, "persist_mode"), Some(2_u32));
                    self.world.borrow_mut().came = take(&mut options, "restore_token");
                    done = Some(("select", 0, Options::new()));
                    reply(&|m| m.build(&()))
                }
                "Start" => {
                    let world = self.world.borrow();
                    let token = world.gives.map(|t| ("restore_token", t.into()));
                    done = Some(("start", world.code, token.into_iter().collect()));
                    reply(&|m| m.build(&()))
                }
                "ConnectToEIS" => {
                    let (here, there) = std::os::unix::net::UnixStream::pair().expect("pair");
                    spawn(self.clone().input(here));
                    let there = zvariant::Fd::from(OwnedFd::from(there));
                    reply(&|m| m.build(&there))
                }
                _ => reply(&|m| m.build(&())),
            };
            // Who hangs up does not wait for it.
            let _ = self.bus.send(&reply).await;
            if let Some((path, code, results)) = done {
                if path == "start" {
                    let slow = self.world.borrow().slow;
                    tokio::time::sleep(slow).await;
                    while self.world.borrow().waits {
                        tokio::time::sleep(ms(1)).await;
                    }
                }
                let name = ("org.freedesktop.portal.Request", "Response");
                let path = format!("{REQUEST}{path}");
                self.signal(&path, name, &(code, results)).await;
            }
        }

        async fn input(self, socket: std::os::unix::net::UnixStream) {
            let context = eis::Context::new(socket).expect("context");
            self.world.borrow_mut().context = Some(context.clone());
            let mut greet = Some(EisHandshaker::new(&context, 1));
            let mut talk: Option<EisRequestConverter> = None;
            loop {
                while self.world.borrow().stands {
                    tokio::time::sleep(ms(1)).await;
                }
                // Also what came right before the end.
                let is_over = context.read().is_err();
                while let Some(Request(request)) = context.pending_request() {
                    if let Some(talk) = &mut talk {
                        talk.handle_request(request).expect("a request");
                    } else if let Some(greeted) = greet
                        .as_mut()
                        .expect("once")
                        .handle_request(request)
                        .expect("hello")
                    {
                        let converter = EisRequestConverter::new(&context, greeted, 1);
                        let all = reis::enumflags2::BitFlags::all();
                        let _seat = converter.handle().add_seat(Some("seat"), all);
                        (greet, talk) = (None, Some(converter));
                    }
                }
                while let Some(request) = talk.as_mut().and_then(EisRequestConverter::next_request)
                {
                    self.takes(request);
                }
                if is_over {
                    break;
                }
                let _ = context.flush();
                tokio::time::sleep(ms(1)).await;
            }
            self.world.borrow_mut().no_input = true;
        }

        fn takes(&self, request: EisRequest) {
            let mut world = self.world.borrow_mut();
            let is_down = |pressed| if pressed { "down" } else { "up" };
            if let EisRequest::DeviceStartEmulating(start) = &request {
                world.begun.push(start.device.clone());
            }
            // The protocol: all else is ignored.
            let device = request.device();
            if device.is_some_and(|device| !world.begun.contains(device)) {
                return;
            }
            let got = match request {
                EisRequest::Bind(bind) => {
                    let kind = eis::device::DeviceType::Virtual;
                    let add = |can, screens: &[(u32, u32, u32, u32)]| {
                        let device = bind.seat.add_device(None, kind, can, |device| {
                            for (x, y, w, h) in screens {
                                device.device().region(*x, *y, *w, *h, 1.0);
                            }
                        });
                        device.resumed();
                        device
                    };
                    let hand = DeviceCapability::Button | DeviceCapability::Scroll;
                    let placed = |s: &Vec<_>| add(hand | DeviceCapability::PointerAbsolute, s);
                    let mut all: Vec<_> = world.screens.iter().map(placed).collect();
                    all.push(add(hand | DeviceCapability::Pointer, &[]));
                    all.push(add(DeviceCapability::Keyboard.into(), &[]));
                    world.devices = all;
                    return;
                }
                EisRequest::Frame(frame) => {
                    world.time = frame.time;
                    return;
                }
                EisRequest::PointerMotion(m) => format!("by {} {}", m.dx, m.dy),
                EisRequest::PointerMotionAbsolute(m) => {
                    format!("at {} {}", m.dx_absolute, m.dy_absolute)
                }
                EisRequest::Button(b) => {
                    let pressed = b.state == eis::button::ButtonState::Press;
                    format!("button {} {}", b.button, is_down(pressed))
                }
                EisRequest::KeyboardKey(k) => {
                    let pressed = k.state == eis::keyboard::KeyState::Press;
                    format!("key {} {}", k.key, is_down(pressed))
                }
                EisRequest::ScrollDelta(s) => format!("smooth {} {}", s.dx, s.dy),
                EisRequest::ScrollDiscrete(s) => {
                    format!("step {} {}", s.discrete_dx, s.discrete_dy)
                }
                _ => return,
            };
            world.got.push(got);
        }

        fn stands(&self, stands: bool) {
            self.world.borrow_mut().stands = stands;
        }

        /// The input since the last call, when `last` has come. The service goes on meanwhile.
        async fn got(&self, remote: &mut RemoteDesktop, last: &str) -> Vec<String> {
            let came = until(last, || {
                self.world.borrow().got.last().is_some_and(|l| l == last)
            });
            tokio::select! {
                ended = remote.next() => panic!("{ended:?}"),
                () = came => {}
            }
            std::mem::take(&mut self.world.borrow_mut().got)
        }

        /// The desktop stands still, and its socket is full.
        fn hangs(&self, remote: &mut RemoteDesktop) {
            self.stands(true);
            while remote.go_on() == Ok(true) {
                remote.apply(moved(1.0)).expect("it works");
            }
        }
    }

    fn moved(dx: f64) -> InjectOp {
        InjectOp::Move { dx, dy: 0.0 }
    }

    fn key(code: u16, pressed: bool) -> InjectOp {
        InjectOp::Key { code, pressed }
    }

    fn left(pressed: bool) -> InjectOp {
        InjectOp::Button {
            code: LEFT,
            pressed,
        }
    }

    fn wheel(v120: i32) -> InjectOp {
        InjectOp::Scroll {
            axis: ScrollAxis::Vertical,
            v120,
        }
    }

    fn all(remote: &mut RemoteDesktop, ops: &[InjectOp]) {
        for op in ops {
            remote.apply(*op).expect("it works");
        }
    }

    async fn open(
        token: &Token,
        is_gnome: bool,
        change: impl FnOnce(&mut World),
    ) -> (Desk, Result<RemoteDesktop, Reason>) {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("bus");
        let socket = UnixListener::bind(&path).expect("socket");
        let accept = async {
            let (stream, _) = socket.accept().await.expect("accept");
            let mut world = World::new();
            change(&mut world);
            Desk::talk(stream, Rc::new(RefCell::new(world))).await
        };
        let bus = path.into();
        let both =
            async { tokio::join!(accept, RemoteDesktop::open(&bus, token, is_gnome, false)) };
        soon(both).await
    }

    fn tokens(dir: &tempfile::TempDir) -> Token {
        Token {
            ours: dir.path().join("ours/token"),
            old: Some(dir.path().join("old")),
        }
    }

    async fn ready(is_gnome: bool, change: impl FnOnce(&mut World)) -> (Desk, RemoteDesktop) {
        let dir = tempfile::tempdir().expect("temp dir");
        let (desk, remote) = open(&tokens(&dir), is_gnome, change).await;
        (desk, remote.expect("it opens"))
    }

    #[test]
    fn the_token_of_the_library_is_taken_over_and_each_is_used_once() {
        try_all(async {
            let dir = tempfile::tempdir().expect("temp dir");
            let token = tokens(&dir);
            let old = token.old.as_ref().expect("old");
            std::fs::write(old, "old\n").expect("write");
            let (desk, remote) = open(&token, false, |_| ()).await;
            remote.expect("it opens");
            assert_eq!(desk.world.borrow().came.as_deref(), Some("old"));
            assert!(!old.exists());
            let mode = |p: &Path| std::fs::metadata(p).expect("file").permissions().mode();
            assert_eq!(mode(&token.ours) & 0o777, 0o600);
            // That of a real Lan Mouse, which has come since then.
            std::fs::write(old, "theirs").expect("write");
            let (desk, remote) = open(&token, false, |w| w.gives = Some("newer")).await;
            remote.expect("it opens");
            assert_eq!(desk.world.borrow().came.as_deref(), Some("new"));
            let read = |p: &Path| std::fs::read_to_string(p).expect("read");
            assert_eq!(
                (read(&token.ours), read(old)),
                ("newer".into(), "theirs".into())
            );
        });
    }

    /// The "no" is still on its way to the disk. It is said outside of a runtime, where a test does not wait for it.
    #[test]
    fn a_start_waits_for_what_was_forgotten_a_moment_ago() {
        let dir = tempfile::tempdir().expect("temp dir");
        let token = tokens(&dir);
        std::fs::create_dir(dir.path().join("ours")).expect("mkdir");
        std::fs::write(&token.ours, "ours").expect("write");
        let (go, wait) = std::sync::mpsc::channel::<()>();
        drop(saving::save(
            &dir.path().join("slow"),
            Turn::First,
            move || {
                let _ = wait.recv();
                Ok(())
            },
        ));
        assert!(token.is_saved());
        token.forget(false);
        assert!(
            token.read().is_some() && !token.is_saved(),
            "the disk still has it"
        );
        std::thread::spawn(move || {
            std::thread::sleep(ms(50));
            drop(go);
        });
        try_all(async {
            assert_eq!(token.for_a_start().await, None);
            token.save("new".into(), false).await;
            assert!(token.is_saved());
        });
    }

    #[test]
    fn the_end_waits_only_for_an_answer_that_comes_by_itself() {
        try_all(async {
            let dir = tempfile::tempdir().expect("temp dir");
            let token = tokens(&dir);
            let (saved, asked) = token.hand_over().await;
            assert!(saved.is_none() && asked.is_none() && owed() == 0);
            token.save("saved".into(), false).await;
            // Refused, or broken off.
            drop(token.hand_over().await);
            assert_eq!(owed(), 0);

            let (saved, first) = token.hand_over().await;
            assert_eq!((saved, owed()), (Some(("saved".into(), false)), 1));
            sleep(ms(100)).await;
            let since = Instant::now();
            let (_, second) = token.hand_over().await;
            let late = timeout(ms(50), async {
                tokio::task::yield_now().await;
                token.hand_over().await
            });
            let (late, ()) = tokio::join!(late, soon(last_answers()));
            assert!(late.is_err(), "given to the desktop after the end");
            assert!(since.elapsed() >= ANSWERS, "the last one counts");

            // By now a person is asked.
            assert!(first.is_some() && second.is_some());
            tokio::select! {
                biased;
                () = last_answers() => {}
                () = std::future::ready(()) => panic!("it waits for a person"),
            }
        });
    }

    #[test]
    fn what_is_saved_counts_after_a_forgetting_that_never_got_to_the_disk() {
        try_all(async {
            let dir = tempfile::tempdir().expect("temp dir");
            let token = tokens(&dir);
            token.save("first".into(), false).await;
            let slow = saving::slow(&dir.path().join("slow"));
            token.forget(false);
            let mut saves = std::pin::pin!(token.save("second".into(), false));
            tokio::select! {
                biased;
                () = &mut saves => panic!("the disk is not that fast"),
                () = std::future::ready(()) => {}
            }
            drop(slow);
            saves.await;
            assert!(token.is_saved());
            assert_eq!(token.read(), Some(("second".into(), false)));
        });
    }

    #[test]
    fn who_did_not_allow_control_before_is_asked() {
        try_all(async {
            let dir = tempfile::tempdir().expect("temp dir");
            let token = tokens(&dir);
            let old = token.old.as_ref().expect("old");
            std::fs::write(old, "theirs").expect("write");
            token.forget(false);
            let (desk, remote) = open(&token, false, |w| w.code = 1).await;
            assert_eq!(remote.err().expect("no").why, Some("portal_refused"));
            assert_eq!(desk.world.borrow().came, None);
            let (desk, remote) = open(&token, false, |_| ()).await;
            remote.expect("it opens");
            assert_eq!(desk.world.borrow().came, None);
            assert_eq!(std::fs::read(old).expect("read"), b"theirs");
            assert_eq!(std::fs::read(&token.ours).expect("read"), b"new");
        });
    }

    #[test]
    fn a_token_that_cannot_be_saved_or_does_not_come_loses_nothing() {
        try_all(async {
            let dir = tempfile::tempdir().expect("temp dir");
            let token = tokens(&dir);
            let old = token.old.as_ref().expect("old");
            std::fs::write(old, "old").expect("write");
            let (_, remote) = open(&token, false, |w| w.gives = None).await;
            remote.expect("it opens");
            // What it was given is used up, and the old one stays where it is.
            assert!(old.exists() && !token.is_saved());
            std::fs::remove_file(&token.ours).expect("it is empty");
            // A folder where the new file is written first.
            std::fs::create_dir_all(dir.path().join("ours/token.tmp")).expect("folder");
            let (desk, remote) = open(&token, false, |_| ()).await;
            remote.expect("it opens");
            assert_eq!(desk.world.borrow().came.as_deref(), Some("old"));
            assert!(old.exists() && !token.ours.exists());
            // One of ours, and then none any more: with it the next start would ask by itself.
            std::fs::remove_dir(dir.path().join("ours/token.tmp")).expect("remove");
            std::fs::write(&token.ours, "ours").expect("write");
            let (desk, remote) = open(&token, false, |w| w.gives = None).await;
            remote.expect("it opens");
            assert_eq!(desk.world.borrow().came.as_deref(), Some("ours"));
            assert!(!token.is_saved());
        });
    }

    #[test]
    fn the_user_has_time_to_answer() {
        try_all(async {
            let dir = tempfile::tempdir().expect("temp dir");
            tokio::time::pause();
            let thinks = CALL + Duration::from_secs(5);
            let (_, remote) = open(&tokens(&dir), false, |w| w.slow = thinks).await;
            tokio::time::resume();
            remote.expect("it opens");
        });
    }

    #[test]
    fn a_portal_that_does_not_answer_is_not_waited_for_and_nothing_is_left() {
        try_all(async {
            let dir = tempfile::tempdir().expect("temp dir");
            for silent in ["SelectDevices", "ConnectToEIS"] {
                tokio::time::pause();
                let opened = open(&tokens(&dir), false, |w| w.silent = silent).await;
                tokio::time::resume();
                let (desk, remote) = opened;
                assert!(remote.is_err(), "{silent}");
                until("the session ends", || desk.world.borrow().no_bus).await;
            }
        });
    }

    #[test]
    fn all_input_arrives_as_it_was() {
        try_all(async {
            let ops = [
                InjectOp::Warp {
                    edge: Edge::Right,
                    position: 0.25,
                },
                moved(-3.5),
                left(true),
                left(false),
                wheel(-240),
                wheel(60),
                InjectOp::Scroll {
                    axis: ScrollAxis::Horizontal,
                    v120: 120,
                },
                InjectOp::ScrollSmooth {
                    axis: ScrollAxis::Horizontal,
                    value: 7.5,
                },
                key(42, true),
                InjectOp::KeyRepeat { code: 42 },
                InjectOp::CapsLock { on: true },
                key(42, false),
                // It is not held.
                key(42, false),
                moved(1.0),
            ];
            for (is_gnome, half) in [(true, "smooth 0 5"), (false, "step 0 60")] {
                let (desk, mut remote) = ready(is_gnome, |_| ()).await;
                all(&mut remote, &ops);
                let want = [
                    "at 1278 180",
                    "by -3.5 0",
                    "button 272 down",
                    "button 272 up",
                    "step 0 -240",
                    half,
                    "step 120 0",
                    "smooth 7.5 0",
                    "key 42 down",
                    "key 42 up",
                    "by 1 0",
                ];
                assert_eq!(desk.got(&mut remote, "by 1 0").await, want);
                let late = now() - desk.world.borrow().time;
                assert!(late < 20_000_000, "the clock of the desktop: {late}");
            }
        });
    }

    #[test]
    fn it_comes_in_on_the_screen_that_is_at_that_edge() {
        let (small, tall) = ((0, 300, 1000, 500), (1000, 0, 1920, 1080));
        try_all(async {
            // One pointer for all of them, or one for each.
            for screens in [vec![vec![small, tall]], vec![vec![small], vec![tall]]] {
                let (desk, mut remote) = ready(true, |w| w.screens = screens).await;
                for (edge, position, want) in [
                    (Edge::Right, 0.9, "at 2918 971"),
                    (Edge::Left, 0.5, "at 1 540"),
                    // The small one does not go so far down.
                    (Edge::Left, 0.9, "at 1001 971"),
                    (Edge::Top, 0.1, "at 292 301"),
                ] {
                    all(&mut remote, &[InjectOp::Warp { edge, position }]);
                    assert_eq!(desk.got(&mut remote, want).await, [want]);
                }
            }
        });
    }

    #[test]
    fn a_desktop_without_a_pointer_that_can_be_placed_still_takes_the_rest() {
        try_all(async {
            let (desk, mut remote) = ready(true, |w| w.screens = Vec::new()).await;
            let (edge, position) = (Edge::Left, 0.5);
            all(&mut remote, &[InjectOp::Warp { edge, position }]);
            all(&mut remote, &[moved(2.0)]);
            assert_eq!(desk.got(&mut remote, "by 2 0").await, ["by 2 0"]);
        });
    }

    #[test]
    fn a_desktop_that_stands_still_for_a_moment_gets_everything_in_order() {
        try_all(async {
            let (desk, mut remote) = ready(true, |_| ()).await;
            all(&mut remote, &[key(31, true)]);
            desk.hangs(&mut remote);
            all(&mut remote, &[moved(1000.0), moved(2000.0), key(31, false)]);
            all(&mut remote, &[key(32, true), moved(7.0), key(32, false)]);
            desk.stands(false);
            let got = desk.got(&mut remote, "key 32 up").await;
            let end = got.iter().rposition(|g| g == "key 31 up").expect("up");
            assert_eq!(got[0], "key 31 down");
            assert_eq!(
                got[end..],
                ["key 31 up", "key 32 down", "by 7 0", "key 32 up"]
            );
            let by = |g: &String| {
                g.strip_prefix("by ")?
                    .split(' ')
                    .next()?
                    .parse::<f64>()
                    .ok()
            };
            let sum: f64 = got[..end].iter().filter_map(by).sum();
            assert!(sum > 3000.0, "{sum}");
            assert_eq!(remote.hindrance(), None);
        });
    }

    /// It ends the session, and the desktop holds nothing when it goes on. After that all is as before.
    async fn gives_up(desk: &Desk, remote: &mut RemoteDesktop) {
        let reason = soon(remote.next()).await.expect("it still works");
        gave_up(desk, remote, reason).await;
    }

    async fn gave_up(desk: &Desk, remote: &mut RemoteDesktop, reason: Reason) {
        assert_eq!(reason.why, Some("hangs"));
        assert_eq!(remote.hindrance(), Some(reason));
        // What `mod.rs` lets go at the end of a session, and one that comes too late.
        all(
            remote,
            &[key(42, false), key(30, false), left(false), key(33, true)],
        );
        assert!(timeout(ms(20), remote.next()).await.is_err(), "said twice");
        desk.stands(false);
        let got = desk.got(remote, "button 272 up").await;
        let not_by: Vec<&String> = got.iter().filter(|g| !g.starts_with("by ")).collect();
        let want = [
            "key 42 down",
            "button 272 down",
            "key 42 up",
            "button 272 up",
        ];
        assert_eq!(not_by, want);
        assert_eq!(remote.hindrance(), None);
        all(remote, &[key(30, true), key(30, false)]);
        let got = desk.got(remote, "key 30 up").await;
        assert_eq!(got, ["key 30 down", "key 30 up"]);
    }

    #[test]
    fn a_desktop_that_stands_still_for_too_long_is_not_typed_into() {
        try_all(async {
            let (desk, mut remote) = ready(true, |_| ()).await;
            // From here on, because the desktop may stand still with the first keys unread.
            let since = Instant::now();
            all(&mut remote, &[key(42, true), left(true)]);
            desk.hangs(&mut remote);
            all(&mut remote, &[key(30, true)]);
            // The mouse goes on for longer than that, and is a few steps only.
            let scroll = async {
                loop {
                    all(&mut remote, &[moved(1.0), wheel(8)]);
                    if let Ok(reason) = timeout(ms(1), remote.next()).await {
                        return reason.expect("it still works");
                    }
                }
            };
            let reason = soon(scroll).await;
            assert!(since.elapsed() >= LONGEST, "{:?}", since.elapsed());
            gave_up(&desk, &mut remote, reason).await;
        });
    }

    #[test]
    fn too_many_keys_for_a_desktop_that_stands_still_are_not_typed() {
        try_all(async {
            let (desk, mut remote) = ready(true, |_| ()).await;
            all(&mut remote, &[key(42, true), left(true)]);
            desk.hangs(&mut remote);
            for _ in 0..5001 {
                all(&mut remote, &[key(30, true), key(30, false)]);
            }
            gives_up(&desk, &mut remote).await;
        });
    }

    #[test]
    fn a_few_keys_also_show_that_the_desktop_stands_still() {
        try_all(async {
            let (desk, mut remote) = ready(true, |_| ()).await;
            all(&mut remote, &[key(42, true), left(true)]);
            let _ = desk.got(&mut remote, "button 272 down").await;
            // It has read all, so waiting is no sign.
            assert!(timeout(LONGEST + ms(100), remote.next()).await.is_err());
            desk.stands(true);
            all(&mut remote, &[key(30, true), key(30, false)]);
            let reason = soon(remote.next()).await.expect("it still works");
            assert_eq!(reason.why, Some("hangs"));
            all(&mut remote, &[key(31, true), key(42, false), left(false)]);
            assert_eq!(remote.hindrance(), Some(reason));
            desk.stands(false);
            let want = ["key 30 down", "key 30 up", "key 42 up", "button 272 up"];
            assert_eq!(desk.got(&mut remote, "button 272 up").await, want);
            assert_eq!(remote.hindrance(), None);
        });
    }

    #[test]
    fn a_device_that_comes_back_holds_nothing() {
        try_all(async {
            let (desk, mut remote) = ready(true, |_| ()).await;
            all(&mut remote, &[key(42, true), left(true)]);
            let _ = desk.got(&mut remote, "button 272 down").await;
            // The second pointer goes, which has pressed nothing.
            desk.world.borrow().devices[1].paused();
            while remote.can(DeviceCapability::Pointer) {
                let _ = timeout(ms(1), remote.next()).await;
            }
            assert!(!remote.late.is_idle(left(false)) && !remote.late.is_idle(key(42, false)));
            let paused = |paused: bool| {
                let world = desk.world.borrow();
                let keyboard = world.devices.last().expect("a keyboard");
                match paused {
                    true => keyboard.paused(),
                    false => keyboard.resumed(),
                }
            };
            paused(true);
            let is_gone = |r: &RemoteDesktop| !r.can(DeviceCapability::Keyboard);
            let since = Instant::now();
            while !is_gone(&remote) && since.elapsed() < ms(10_000) {
                let _ = timeout(ms(1), remote.next()).await;
            }
            // Nobody takes this one.
            all(&mut remote, &[key(30, true)]);
            paused(false);
            while is_gone(&remote) && since.elapsed() < ms(20_000) {
                let _ = timeout(ms(1), remote.next()).await;
            }
            all(&mut remote, &[key(30, false), key(42, false), left(false)]);
            all(&mut remote, &[key(31, true)]);
            let got = desk.got(&mut remote, "key 31 down").await;
            assert_eq!(got, ["button 272 up", "key 31 down"]);
        });
    }

    #[test]
    fn the_end_is_noticed_without_any_input() {
        try_all(async {
            let session = ("org.freedesktop.portal.Session", "Closed");
            let (desk, mut remote) = ready(true, |_| ()).await;
            // Of another program.
            let other = "/org/freedesktop/portal/desktop/session/2/x";
            desk.signal(other, session, &(Options::new(),)).await;
            assert!(timeout(ms(20), remote.next()).await.is_err());
            // Of ours, but not from the portal.
            let closed = Message::signal(SESSION, session.0, session.1).expect("signal");
            let closed = closed.sender(":1.9").expect("sender");
            let closed = closed.build(&(Options::new(),)).expect("signal");
            desk.bus.send(&closed).await.expect("send");
            assert!(timeout(ms(20), remote.next()).await.is_err());
            desk.signal(SESSION, session, &(Options::new(),)).await;
            assert!(soon(remote.next()).await.is_err());

            let (desk, mut remote) = ready(true, |_| ()).await;
            let owner = (dbus::BUS_NAME, "NameOwnerChanged");
            let names = ("org.freedesktop.portal.Desktop", THEM, "");
            desk.signal("/org/freedesktop/DBus", owner, &names).await;
            assert!(soon(remote.next()).await.is_err());

            // The part that is the desktop's own begins and ends. Then the session and the input end, too.
            // Several times, as the input may say so before the bus does.
            for (is_gnome, name) in [(true, GNOME), (false, KDE)].repeat(5) {
                let (desk, mut remote) = ready(is_gnome, |_| ()).await;
                assert!(
                    desk.world
                        .borrow()
                        .watched
                        .iter()
                        .any(|rule| rule.contains(name))
                );
                let bus = "/org/freedesktop/DBus";
                desk.signal(bus, owner, &(name, "", ":1.7")).await;
                assert!(timeout(ms(20), remote.next()).await.is_err());
                desk.signal(bus, owner, &(name, ":1.7", "")).await;
                desk.signal(SESSION, session, &(Options::new(),)).await;
                desk.world.borrow().close_input();
                let end = soon(remote.next()).await.expect_err("the end");
                assert!(remote.has_portal_ended(&end).await, "{end}");
            }
            // Only the session, and nothing at all. That one takes the whole time.
            for says in [true, false] {
                let (desk, mut remote) = ready(true, |_| ()).await;
                if says {
                    desk.signal(SESSION, session, &(Options::new(),)).await;
                }
                desk.world.borrow().close_input();
                let end = soon(remote.next()).await.expect_err("the end");
                assert!(!remote.has_portal_ended(&end).await, "{end}");
            }
            // The reason comes after the end of the input.
            let (desk, mut remote) = ready(true, |_| ()).await;
            desk.world.borrow().close_input();
            let end = soon(remote.next()).await.expect_err("the end");
            let bus = "/org/freedesktop/DBus";
            desk.signal(bus, owner, &(GNOME, ":1.7", "")).await;
            assert!(remote.has_portal_ended(&end).await, "{end}");

            let (desk, mut remote) = ready(true, |_| ()).await;
            desk.world.borrow().close_input();
            assert!(soon(remote.next()).await.is_err());
        });
    }

    #[test]
    fn the_end_is_passed_on() {
        try_all(async {
            let (desk, remote) = ready(true, |_| ()).await;
            let mut rig = Rig::new().await;
            rig.mgr.backend = Backend::Wayland(WaylandBackend::Portal(Box::new(remote)));
            let session = ("org.freedesktop.portal.Session", "Closed");
            desk.signal(SESSION, session, &(Options::new(),)).await;
            let captured = soon(rig.mgr.next_captured()).await;
            assert!(matches!(captured, Captured::BackendEnded(_)));
        });
    }

    #[test]
    fn it_ends_at_once_also_while_the_desktop_stands_still() {
        try_all(async {
            for hangs in [false, true] {
                let (desk, mut remote) = ready(true, |_| ()).await;
                all(&mut remote, &[key(42, true)]);
                if hangs {
                    desk.hangs(&mut remote);
                    all(&mut remote, &[key(42, false)]);
                }
                soon(remote.close()).await;
                assert!(desk.world.borrow().asked.contains(&"Close".into()));
                desk.stands(false);
                until("it lets go", || desk.world.borrow().no_input).await;
                until("no bus", || desk.world.borrow().no_bus).await;
            }
        });
    }

    /// The manager goes on until this is so.
    async fn goes_on(rig: &mut Rig, what: &str, is: impl Fn() -> bool) {
        let is = until(what, is);
        tokio::pin!(is);
        loop {
            tokio::select! {
                () = &mut is => return,
                captured = rig.mgr.next_captured() => {
                    rig.mgr.on_captured(captured, Instant::now()).await;
                }
            }
        }
    }

    #[test]
    fn nothing_stays_pressed_whatever_ends_while_the_desktop_stands_still() {
        try_all(async {
            for end in ["too long", "gone", "let go and gone", "off"] {
                let (desk, remote) = ready(true, |_| ()).await;
                let mut rig = Rig::new().await;
                rig.mgr.backend = Backend::Wayland(WaylandBackend::Portal(Box::new(remote)));
                rig.enter_and_press(1).await;
                let has = |what: &str| desk.world.borrow().got.iter().any(|g| g == what);
                goes_on(&mut rig, "the key", || has("key 30 down")).await;
                let Backend::Wayland(WaylandBackend::Portal(remote)) = &mut rig.mgr.backend else {
                    unreachable!()
                };
                desk.hangs(remote);
                // Nobody is to read these: another one may control this computer, so the backend stays.
                for seq in 2..12 {
                    let (code, pressed) = match (end, seq) {
                        ("let go and gone", 2) => (30, false),
                        _ => (48, seq % 2 == 0),
                    };
                    let press = json!({"seq": seq, "moveSeq": 0, "fence": [0, 0],
                        "key": {"code": code, "pressed": pressed}});
                    let body = json!({"route": 1, "events": [press]});
                    rig.packet(packet::TYPE_KVM_EVENTS, body).await;
                }
                rig.sent();
                match end {
                    // Also when the right is taken away.
                    "gone" | "let go and gone" => rig.mgr.on_link_lost(PEER).await,
                    "off" => rig.mgr.stop_receiving().await,
                    _ => {
                        let since = Instant::now();
                        let over = || since.elapsed() > LONGEST + ms(100);
                        goes_on(&mut rig, "the limit", over).await;
                        let hangs = json!({"route": 1, "why": "hangs"});
                        assert_eq!(rig.sent(), [("return".to_owned(), hangs)]);
                        // It cannot come in again before the desktop goes on.
                        let enter = |n| json!({"route": n, "edge": "left", "position": 0.5});
                        rig.packet(packet::TYPE_KVM_ENTER, enter(2)).await;
                        assert_eq!(rig.sent()[0].0, "return");
                        assert_eq!(rig.mgr.status_json()["backend"], "libei");
                    }
                }
                desk.stands(false);
                if end == "off" {
                    until("the input ends", || desk.world.borrow().no_input).await;
                    continue;
                }
                goes_on(&mut rig, end, || has("key 30 up")).await;
                assert!(!has("key 48 down"), "{end}");
                assert_eq!(rig.mgr.status_json()["sessions"], json!([]), "{end}");
                if end == "too long" {
                    rig.enter_and_press(3).await;
                    let twice = || {
                        let world = desk.world.borrow();
                        world.got.iter().filter(|g| *g == "key 30 down").count() == 2
                    };
                    goes_on(&mut rig, "the key again", twice).await;
                }
            }
        });
    }
}
