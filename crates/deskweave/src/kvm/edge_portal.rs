// SPDX-License-Identifier: GPL-3.0-only

//! The pointer at an edge, through the InputCapture portal, on KDE Plasma 6 and on GNOME.
//! The desktop talks over two sockets: D-Bus says where a capture begins and ends, and libei
//! brings the input. Both are read in [`Portal::next`] only. It can be dropped at any time: what goes
//! on lies in the struct.

use std::collections::VecDeque;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::pin::Pin;
use std::rc::Rc;
use std::time::{Duration, Instant};

use reis::ei::{self, button::ButtonState, keyboard::KeyState};
use reis::event::{DeviceCapability, EiEvent};
use reis::tokio::EiConvertEventStream;
use tokio::time::timeout;
use zbus::Message;
use zbus::export::futures_core::Stream;
use zbus::export::serde::Serialize;
use zbus::message::Type;
use zbus::zvariant::{self, DynamicType, OwnedObjectPath, Value};

use deskweave_core::portal::{BROKEN_OFF, Refused, response, serial};
pub(super) use deskweave_core::portal::{
    CALL, GNOME, KDE, Options, PATH, PORTAL_ENDED, Results, SAVER, SAVER_PATH, SHIELD, SHIELD_PATH,
    SILENT, START, answer, ask, ask_lock, call, create_session, find_portal, is_from, is_locked,
    portal_version, read, session_in, take, text, watch_name,
};

use super::again::{End, LOCKED, LOCKS, was_locked};
use super::crossing::{desktop, entry_point, in_top_corner, outer_edges, position};
use super::lane::{EventKind, ScrollAxis};
use super::receiver::{Edge, ScreenRect};
use super::remote_desktop::{Token, unless_it_ends};
use super::wayland_capture::{Input, Told};
use crate::dbus::{self, BUS_NAME, Problem};
use crate::features::Reason;
use crate::task::{spawn, wait_deadline};

/// For all that the pointer waits for: giving the input back, and what the portal says about a
/// capture that has begun already. After that the socket is dropped, and home has the input again.
pub(super) const RELEASE: Duration = Duration::from_secs(1);
/// Where an opening on KDE fails, but the permission is there: so often again, and after this time.
const TRIES: u32 = 5;
const AGAIN: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 2000 });
/// So long after the first sign of a hand it has moved the mouse onto a screen that is there. See [`Wait`].
const MOVES: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 10_000 });
const CAPTURE: &str = "org.freedesktop.portal.InputCapture";
/// Of GNOME. It says when somebody uses the mouse or the keyboard, and needs no permission.
const IDLE: &str = "org.gnome.Mutter.IdleMonitor";
const IDLE_PATH: &str = "/org/gnome/Mutter/IdleMonitor/Core";

const SCREENS: &str = "org.gnome.Mutter.DisplayConfig";
const SCREENS_PATH: &str = "/org/gnome/Mutter/DisplayConfig";

/// On GNOME 46 to 48 the input does not come back if GNOME's part of the portal hangs.
pub const STUCK: &str = "the desktop does not take the mouse back; if it does not come back by itself, press Super+Shift+Escape";

/// From here to there, both included.
type Line = (i32, i32, i32, i32);

#[derive(Debug, Clone, Copy, PartialEq)]
enum Step {
    Zones,
    /// For this set of zones.
    Barriers(u32),
    Enable,
}

/// Before GNOME 48, when it has ended a capture itself, as when a screen goes: the pointer stands where no screen may be then,
/// and GNOME can crash if a window opens, also the question for a new session. So the edges are off until the mouse has moved.
enum Wait {
    /// Until the input is home.
    Home,
    /// Asked for the watch, with this serial.
    Asked(u32),
    /// Who watches, and the number of the watch. It ends by itself when it has told.
    Watch(String, u32),
    Until(Instant),
}

/// A step that is not answered yet: the serial of the call, the name of its request, the limit.
type Waiting = (Step, u32, String, Instant);
type Sending = Pin<Box<dyn Future<Output = Result<(), Problem>>>>;

pub struct Portal {
    bus: dbus::Connection,
    /// Not sent yet. If it was dropped, half a message could be out.
    out: Option<Sending>,
    /// Who the portal is on the bus. A new one knows nothing of our session.
    portal: String,
    /// [`GNOME`] or [`KDE`].
    own: &'static str,
    session: OwnedObjectPath,
    /// Who says when the desktop locks and unlocks, and whether it is locked. At a lock the input goes home, and it goes over
    /// again after the unlock. GNOME up to 51 ends the session, too, but a newer one may keep it. `None` until somebody has that
    /// name on KDE, and on a GNOME that cannot lock.
    saver: Option<(String, bool)>,
    /// The edges can be set again on the same session. Before GNOME 50 no motion comes after that.
    again: bool,
    /// Before GNOME 48. There this session is never closed, see [`Self::close`].
    is_old: bool,
    wait: Option<Wait>,
    /// GNOME or its portal has ended the session.
    has_ended: bool,
    /// The permission is saved, so another session begins without a question. Only on GNOME, which ends the session at a
    /// lock, too. When KDE ends it, a part of KDE has ended, and it begins again at once.
    is_kept: bool,
    context: ei::Context,
    _connection: reis::event::Connection,
    input: EiConvertEventStream,
    edges: Vec<Edge>,
    screens: Vec<ScreenRect>,
    /// The call that asks GNOME for the scales of its screens.
    scales_asked: u32,
    /// Where each screen begins, and by how much a step on it is larger than one in scaled pixels.
    scales: Vec<((i32, i32), f64)>,
    /// The number of a barrier is its place here, from 1.
    barriers: Vec<(Edge, Line)>,
    /// The barriers have to be set.
    stale: bool,
    /// `Enable` was sent on this session.
    enabled: bool,
    step: Option<Waiting>,
    requests: u32,
    /// The input is ours: the number of this capture, and where it began.
    active: Option<(u32, Edge, (f64, f64))>,
    /// KDE names a place that is one motion too far, and then sends this motion. Until it has come, the place is not known.
    ahead: bool,
    /// The next motion does not count. A move that GNOME made itself, as when we give the input back, comes as the first motion
    /// of what the edge takes next. If it was the hand, the place has it already, except for what went beyond the edge.
    skips: bool,
    given_back: u32,
    /// It was given back: until when GNOME must have stopped sending it. The answer to the call says
    /// nothing about that, as the portal does not wait for GNOME.
    release: Option<Instant>,
    /// The capture that the input belongs to.
    sending: u32,
    /// The portal must have said by then that this one began.
    silent: Option<Instant>,
    /// The input has ended. Until then the bus may say that the portal went, or else somebody ended the session.
    over: Option<Instant>,
    early: Vec<Input>,
    ready: VecDeque<Told>,
}

/// No hand gets so far at once, in pixels: more than three displays of 8K side by side. After a much larger step the other computer
/// would refuse all that follows (`MAX_MOTION_TOTAL` in `receiver.rs`).
const FAR: f32 = 1e5;

/// Nothing that is no number may get further: a place would never be one again.
fn number(value: f32) -> f64 {
    match value.is_finite() {
        true => value.clamp(-FAR, FAR).into(),
        false => 0.0,
    }
}

/// See [`Portal::scales`], from GNOME's answer: a number, what is plugged in, the screens, and more. GNOME 46 counts its
/// desktop in real pixels, and so the steps, too ("physical", 2). Newer ones count both scaled ("logical", 1).
/// Read bit by bit: a type for all of it would cost 70 KB.
fn scales(message: &Message) -> Option<Vec<((i32, i32), f64)>> {
    let body = message.body();
    let state = body.deserialize::<zvariant::Structure>().ok()?;
    let [_, _, Value::Array(screens), Value::Dict(more)] = state.fields() else {
        return None;
    };
    let is_real = |(name, value): (&Value, &Value)| {
        *name == Value::from("layout-mode")
            && matches!(value, Value::Value(mode) if **mode == Value::U32(2))
    };
    if !more.iter().any(is_real) {
        return None;
    }
    let screen = |screen: &Value| {
        let Value::Structure(screen) = screen else {
            return None;
        };
        match screen.fields() {
            [Value::I32(x), Value::I32(y), Value::F64(scale), ..] => {
                // `clamp` would let NaN through, and the pointer would stand still.
                let scale = if *scale > 1.0 { scale.min(5.0) } else { 1.0 };
                Some(((*x, *y), scale))
            }
            _ => None,
        }
    };
    screens.iter().map(screen).collect()
}

/// The major version of GNOME. One that is newer than all that were tried is taken for the newest one. `None`: another
/// desktop that names itself after GNOME, too, like Phosh.
async fn gnome_version(bus: &mut dbus::Connection) -> Result<Option<u32>, Reason> {
    let get = ("org.freedesktop.DBus.Properties", "Get");
    let version = ("org.gnome.Shell", "ShellVersion");
    let version = call(version.0, "/org/gnome/Shell", get.0, get.1, &version);
    let version = match ask(bus, &version, CALL).await {
        Err(e) if is_error(&e, NOBODY) => return Ok(None),
        version => version?.body(),
    };
    let version = version.deserialize::<Value>().map(String::try_from);
    let version = version.map_err(text)?.map_err(text)?;
    match version.split('.').next().and_then(|v| v.parse().ok()) {
        Some(major @ (46 | 48..)) => Ok(Some(major)),
        // 47 stands still when a second session begins.
        _ => {
            let text = format!("GNOME {version} cannot do this. 46, 48 and newer ones can.");
            Err(Reason::new("not_possible", text))
        }
    }
}

/// See [`Portal::saver`]. First come the rules and then the question, so nothing is missed between them. What comes before
/// the answer is older than it. And nothing may be asked after it, as that would skip what comes meanwhile.
async fn find_saver(
    bus: &mut dbus::Connection,
    is_kde: bool,
) -> Result<Option<(String, bool)>, String> {
    let (path, name) = match is_kde {
        true => (SAVER_PATH, SAVER),
        false => (SHIELD_PATH, SHIELD),
    };
    let rule = format!("type='signal',path='{path}',interface='{name}',member='ActiveChanged'");
    let watch = dbus::to_bus("AddMatch", &rule).map_err(text)?;
    ask(bus, &watch, CALL).await?;
    if is_kde {
        watch_name(bus, SAVER).await?;
    }
    let answer = match ask_lock(bus, !is_kde, CALL).await {
        // GNOME without a lock screen, as in a session that GDM did not start.
        Err(e) if !is_kde && is_unknown(&e) => return Ok(None),
        // Not yet, or never. If it comes, all is opened anew.
        Err(e) if is_error(&e, NOBODY) => return Ok(None),
        answer => answer?,
    };
    let who = answer.header().sender().map(ToString::to_string);
    let is_locked = answer.body().deserialize().map_err(text)?;
    Ok(Some((who.ok_or("nobody said it")?, is_locked)))
}

/// Waits until the desktop has ended a session that is turned off, as GNOME does at a lock. It may never come. An error: the portal
/// is gone, too.
async fn has_closed(bus: &mut dbus::Connection, portal: &str, session: &str) -> Result<(), String> {
    // It may have said so while it was turned off.
    let get = ("org.freedesktop.DBus.Properties", "Get");
    let version = &("org.freedesktop.portal.Session", "version");
    let version = call(portal, session, get.0, get.1, version);
    if (ask(bus, &version, RELEASE).await).is_err_and(|e| is_unknown(&e)) {
        return Ok(());
    }
    loop {
        let message = read(bus).await?;
        if is_from(&message, portal) && message.header().member().is_some_and(|m| m == "Closed") {
            return Ok(());
        }
    }
}

/// The portal runs, and says that it has no such part. So does the one of KDE 5.27.
fn is_unknown(error: &str) -> bool {
    is_error(error, &["UnknownMethod", "UnknownInterface"])
}

/// Nobody on the bus has that name.
const NOBODY: &[&str] = &["ServiceUnknown", "NameHasNoOwner"];

/// One of these errors of D-Bus.
fn is_error(error: &str, names: &[&str]) -> bool {
    let ends = |name: &&str| error.ends_with(&format!(": org.freedesktop.DBus.Error.{name}"));
    names.iter().any(ends)
}

/// How far it is from there to this line.
fn distance((x1, y1, x2, y2): Line, (x, y): (f64, f64)) -> f64 {
    let (dx, dy) = (
        x - x.clamp(x1.into(), x2.into()),
        y - y.clamp(y1.into(), y2.into()),
    );
    dx.hypot(dy)
}

impl From<Refused> for Reason {
    fn from(refused: Refused) -> Self {
        match refused {
            Refused::Else(text) => text.into(),
            no => Self::new("portal_refused", no.to_string()),
        }
    }
}

type Connected = (ei::Context, reis::event::Connection, EiConvertEventStream);

/// The socket for the input of a session.
pub(super) async fn connect_input(
    bus: &mut dbus::Connection,
    portal: &str,
    interface: &str,
    session: &OwnedObjectPath,
    kind: ei::handshake::ContextType,
) -> Result<Connected, Reason> {
    let options = &(session, Options::new());
    let connect = call(portal, PATH, interface, "ConnectToEIS", options);
    let socket = ask(bus, &connect, CALL).await?.body();
    let socket = OwnedFd::from(socket.deserialize::<zvariant::OwnedFd>().map_err(text)?);
    let context = ei::Context::new(UnixStream::from(socket))?;
    let greeted = timeout(CALL, context.handshake_tokio("weave", kind)).await;
    let (connection, input) = greeted.map_err(|_| SILENT)?.map_err(text)?;
    Ok((context, connection, input))
}

/// Without another reason it is not possible.
fn possible(e: Reason) -> Reason {
    let why = e.why.or(Some("not_possible"));
    Reason { why, ..e }
}

impl Portal {
    /// Waits as long as the user takes to answer. `None`: a KDE without this, or no GNOME after all, and
    /// nobody was asked.
    pub async fn open(
        bus: &dbus::Address,
        token: &Token,
        is_kde: bool,
    ) -> Result<Option<Self>, Reason> {
        let mut asks = false;
        let mut opened = Self::connect(bus, token, is_kde, &mut asks).await;
        // KWin or the portal may just be starting again. With a permission nobody is asked, and a no has no permission left.
        for _ in 0..TRIES {
            match &opened {
                // One that is silent has had its time.
                Err(e)
                    if is_kde
                        && !asks
                        && e.why.is_none()
                        && e.text != SILENT
                        && token.is_saved() =>
                {
                    log::debug!("kvm: it is tried again: {}", e.text);
                }
                _ => break,
            }
            tokio::time::sleep(AGAIN).await;
            // The rights may have gone meanwhile, and the permission with them.
            if token.for_a_start().await.is_none() {
                break;
            }
            opened = Self::connect(bus, token, is_kde, &mut asks).await;
        }
        opened.map_err(possible)
    }

    /// Whether this portal saves a permission. An older one can be there with a new desktop.
    async fn is_kept(
        bus: &mut dbus::Connection,
        portal: &str,
        token: &Token,
        is_kde: bool,
    ) -> Result<bool, Reason> {
        match portal_version(bus, portal, CAPTURE).await {
            // The one of KDE 5.27 has no version, and says more later. Where a permission was saved it had one, and has one
            // again in a moment.
            Err(_) if is_kde && !token.is_saved() => Ok(false),
            version => Ok(version? >= 2),
        }
    }

    /// `asks`: this may have asked the user, whatever is saved.
    async fn connect(
        path: &dbus::Address,
        token: &Token,
        is_kde: bool,
        asks: &mut bool,
    ) -> Result<Option<Self>, Reason> {
        let mut bus = dbus::connect(path).await?;
        // KDE counts as the newest GNOME: all from 6.3 to 6.8 are alike.
        let (own, major) = if is_kde {
            (KDE, 51)
        } else {
            match gnome_version(&mut bus).await? {
                Some(major) => (GNOME, major),
                None => return Ok(None),
            }
        };

        let portal = find_portal(&mut bus).await?;
        // The desktop's own part, if it has only just been started, has its name before it can do anything.
        let get = &(
            "org.freedesktop.impl.portal.InputCapture",
            "SupportedCapabilities",
        );
        let get = call(own, PATH, "org.freedesktop.DBus.Properties", "Get", get);
        let is_there = async {
            while ask(&mut bus, &get, CALL).await.is_err() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let _ = timeout(START, is_there).await;
        let is_kept = major >= 51 && Self::is_kept(&mut bus, &portal, token, is_kde).await?;
        *asks = !is_kept;
        if is_kept && !is_kde {
            // Else its end looks like a stop by hand. The others are opened anew then.
            watch_name(&mut bus, own).await?;
        }
        let opened = async {
            let session = if is_kept {
                Self::begin_again(&mut bus, &portal, token, is_kde).await?
            } else {
                let options = Options::from([
                    ("handle_token", "weave".into()),
                    ("session_handle_token", "weave".into()),
                    ("capabilities", 3_u32.into()), // keyboard and pointer
                ]);
                let create = call(&portal, PATH, CAPTURE, "CreateSession", &("", options));
                unless_it_ends().await;
                match ask(&mut bus, &create, CALL).await {
                    Err(e) if is_kde && is_unknown(&e) => return Ok(None),
                    asked => asked?,
                };
                let mut created = answer(&mut bus, &portal, "/weave", None).await?;
                // An earlier no does not count any more.
                token.renew(None, &mut created).await;
                session_in(&mut created)?
            };
            let kind = ei::handshake::ContextType::Receiver;
            let input = connect_input(&mut bus, &portal, CAPTURE, &session, kind).await?;
            Ok(Some((session, input)))
        };
        let opened: Result<_, Reason> = opened.await;
        let opened = match opened {
            // On KDE a no is always 1, and this means that KWin or KDE's part of the portal has ended.
            Err(e) if is_kde && e.text == BROKEN_OFF => Err(BROKEN_OFF.into()),
            opened => opened,
        };
        let opened = match opened {
            Err(e) if is_kept || is_kde => return Err(Self::why_not(path, token, e, is_kde).await),
            opened => opened?,
        };
        let Some((session, (context, connection, input))) = opened else {
            return Ok(None);
        };
        let saver = find_saver(&mut bus, is_kde).await?;
        Ok(Some(Self {
            bus,
            out: None,
            portal,
            own,
            session,
            saver,
            again: major >= 50,
            is_old: major < 48,
            wait: None,
            has_ended: false,
            is_kept: is_kept && !is_kde,
            context,
            _connection: connection,
            input,
            edges: Vec::new(),
            screens: Vec::new(),
            scales_asked: 0,
            scales: Vec::new(),
            barriers: Vec::new(),
            stale: false,
            enabled: false,
            step: None,
            requests: 0,
            active: None,
            ahead: false,
            skips: false,
            given_back: 0,
            release: None,
            sending: 0,
            silent: None,
            over: None,
            early: Vec::new(),
            ready: VecDeque::new(),
        }))
    }

    /// Where the screen is locked in the meantime, GNOME refuses, or its portal ends. Then nobody has said no.
    async fn why_not(bus: &dbus::Address, token: &Token, e: Reason, is_kde: bool) -> Reason {
        let was_locked = was_locked(bus, true, End::Refused, LOCKS);
        if !is_kde && (e.why == Some(LOCKED) || was_locked.await == Some(true)) {
            return Reason::new(LOCKED, "the screen is locked");
        }
        if e.why == Some("portal_refused") {
            token.save(String::new(), false).await;
        }
        e
    }

    /// With the permission of the last time. Without one the desktop asks.
    async fn begin_again(
        bus: &mut dbus::Connection,
        portal: &str,
        token: &Token,
        is_kde: bool,
    ) -> Result<OwnedObjectPath, Reason> {
        if !is_kde && is_locked(bus, true).await == Some(true) {
            // It would refuse.
            return Err(Reason::new(LOCKED, "the screen is locked"));
        }
        let options = Options::from([("session_handle_token", "weave".into())]);
        let create = call(portal, PATH, CAPTURE, "CreateSession2", &(options,));
        let created = ask(bus, &create, CALL).await?.body();
        let session = session_in(&mut created.deserialize().map_err(text)?)?;
        let (saved, _asked) = token.hand_over().await;
        let mut options = Options::from([
            ("handle_token", "weave".into()),
            ("capabilities", 3_u32.into()), // keyboard and pointer
            ("persist_mode", 2_u32.into()), // until the user takes it back
        ]);
        if let Some((saved, _)) = &saved {
            options.insert("restore_token", saved.as_str().into());
        }
        let start = call(portal, PATH, CAPTURE, "Start", &(&session, "", options));
        ask(bus, &start, CALL).await?;
        let mut started = answer(bus, portal, "/weave", None).await?;
        token.renew(saved, &mut started).await;
        Ok(session)
    }

    /// An edge that is not wanted any more stays until the next change, and only gives back what it
    /// takes. So it needs no new session, which would ask the user.
    pub fn watch(&mut self, edges: Vec<Edge>) {
        if edges.iter().any(|e| !self.edges.contains(e)) {
            let first = self.edges.is_empty();
            self.edges = edges;
            self.set(first);
        }
    }

    /// The barriers have to be set, for the first time or again.
    fn set(&mut self, first: bool) {
        // The new session takes the screens and edges as they are then.
        if self.wait.is_some() {
            return;
        }
        match first || self.again {
            true => self.stale = true,
            false => self.ready.push_back(Told::Anew),
        }
    }

    /// The screens have changed, or the desktop has taken the edges away.
    fn changed(&mut self) {
        if self.is_old && self.is_away() && self.wait.is_none() {
            self.wait = Some(Wait::Home);
        }
        self.set(false);
    }

    fn watch_hand(&mut self) {
        if std::mem::take(&mut self.enabled) {
            self.call("Disable", &(self.session.clone(), Options::new()));
        }
        let watch = call(IDLE, IDLE_PATH, IDLE, "AddUserActiveWatch", &());
        self.wait = Some(Wait::Asked(self.send(watch)));
    }

    /// Whether this was about the watch.
    fn is_watch(&mut self, message: &Message) -> bool {
        let header = message.header();
        let id = message.body().deserialize::<u32>();
        self.wait = Some(match &self.wait {
            Some(Wait::Asked(serial))
                if header.reply_serial().is_some_and(|s| s.get() == *serial) =>
            {
                match (id, header.sender()) {
                    (Ok(id), Some(who)) => Wait::Watch(who.to_string(), id),
                    // Nobody watches, so only the time is left.
                    _ => Wait::Until(Instant::now() + MOVES),
                }
            }
            Some(Wait::Watch(who, watch))
                if is_from(message, who)
                    && header.member().is_some_and(|m| m == "WatchFired")
                    && id.is_ok_and(|id| id == *watch) =>
            {
                Wait::Until(Instant::now() + MOVES)
            }
            _ => return false,
        });
        true
    }

    /// GNOME says no more than that, also when its part of the portal went. The bus says that a moment later.
    fn input_ended(&mut self) {
        self.has_ended = true;
        if self.is_kept {
            (self.step, self.release, self.silent) = (None, None, None);
            self.stale = false;
            self.over = Some(Instant::now() + RELEASE);
        } else {
            self.ready.push_back(self.ended());
        }
    }

    /// What to do when the session has ended. The desktop asks before another one, but not where the permission is
    /// saved: there it must not begin again after somebody stopped it.
    fn ended(&self) -> Told {
        if self.is_kept {
            Told::Ended
        } else {
            Told::Anew
        }
    }

    /// Sends a call to the portal, and returns its serial.
    fn call(&mut self, method: &str, body: &(impl Serialize + DynamicType)) -> u32 {
        self.send(call(&self.portal, PATH, CAPTURE, method, body))
    }

    fn send(&mut self, message: Message) -> u32 {
        let serial = serial(&message);
        let (before, bus) = (self.out.take(), Rc::clone(&self.bus.to));
        self.out = Some(Box::pin(async move {
            if let Some(before) = before {
                before.await?;
            }
            dbus::send(&bus, &message).await
        }));
        serial
    }

    fn begin(&mut self, step: Step) {
        self.requests += 1;
        let request = format!("weave{}", self.requests);
        let session = self.session.clone();
        let options = Options::from([("handle_token", request.as_str().into())]);
        let serial = match step {
            Step::Zones => {
                if self.own == GNOME {
                    self.scales_asked =
                        self.send(call(SCREENS, SCREENS_PATH, SCREENS, "GetCurrentState", &()));
                }
                self.call("GetZones", &(session, options))
            }
            Step::Barriers(zones) => {
                let barrier = |(id, (_, line)): (u32, &(Edge, Line))| {
                    Options::from([("barrier_id", id.into()), ("position", (*line).into())])
                };
                let barriers: Vec<_> = (1..).zip(&self.barriers).map(barrier).collect();
                self.call("SetPointerBarriers", &(session, options, barriers, zones))
            }
            Step::Enable => {
                self.enabled = true;
                self.call("Enable", &(session, Options::new()))
            }
        };
        self.step = Some((step, serial, request, Instant::now() + CALL));
    }

    /// See [`super::capture::Capture::scale`].
    pub fn scale(&self) -> f64 {
        let Some((_, _, (x, y))) = self.active else {
            return 1.0;
        };
        // The place may lie just outside of the screen.
        let far = |s: &&ScreenRect| {
            let beyond = |at: f64, start: i32, len: u32| {
                (f64::from(start) - at).max(at - f64::from(start) - f64::from(len))
            };
            beyond(x, s.x, s.width).max(beyond(y, s.y, s.height))
        };
        let screen = self.screens.iter().min_by(|a, b| far(a).total_cmp(&far(b)));
        let scale = screen.and_then(|s| self.scales.iter().find(|(at, _)| *at == (s.x, s.y)));
        scale.map_or(1.0, |(_, scale)| *scale)
    }

    fn is_home(&mut self) {
        if self.release.take().is_some() {
            self.ready.push_back(Told::Home);
        }
    }

    /// Gives the input back, with the pointer so many pixels inside the edge.
    pub fn release(&mut self, inside: f64) {
        self.ready.extend(self.early.drain(..).map(Told::Input));
        self.ready.retain(Told::stays);
        let stretch = self.stretch();
        let Some((id, edge, (x, y))) = self.active.take() else {
            return;
        };
        self.given_back = id;
        // On the screen, whatever the desktop has said.
        let at = stretch.map(|s| {
            let (left, top) = (f64::from(s.x), f64::from(s.y));
            let along =
                |at: f64, start: f64, len: u32| at.max(start).min(start + f64::from(len) - 1.0);
            match edge {
                Edge::Left => (left + inside, along(y, top, s.height)),
                Edge::Right => (left + 1.0 - inside, along(y, top, s.height)),
                Edge::Top => (along(x, left, s.width), top + inside),
                Edge::Bottom => (along(x, left, s.width), top + 1.0 - inside),
            }
        });
        let mut options = Options::from([("activation_id", id.into())]);
        // Else the pointer stays where it is.
        if let Some(at) = at.filter(|_| !self.ahead || inside > 1.0) {
            options.insert("cursor_position", at.into());
        }
        self.call("Release", &(self.session.clone(), options));
        self.release = Some(Instant::now() + RELEASE);
    }

    /// What was taken cannot go on, so the input goes home now.
    fn comes_home(&mut self) {
        if self.active.is_some() {
            self.release(1.0);
            self.ready.push_back(Told::Lost);
        }
    }

    /// From the first sign of a capture, which comes before the portal's, until GNOME has really ended it.
    pub fn is_away(&self) -> bool {
        self.is_early() || self.active.is_some() || self.release.is_some()
    }

    pub fn is_locked(&self) -> bool {
        self.saver.as_ref().is_some_and(|(_, is_locked)| *is_locked)
    }

    /// `Err`: it has ended, and must be closed.
    pub async fn next(&mut self) -> Result<Told, String> {
        loop {
            if let Some(told) = self.ready.pop_front() {
                return Ok(told);
            }
            if matches!(self.wait, Some(Wait::Home)) && self.step.is_none() && self.active.is_none()
            {
                self.watch_hand();
            }
            if self.stale && self.step.is_none() && self.active.is_none() {
                self.stale = false;
                if self.enabled {
                    // Else GNOME takes the new ones, and they do nothing.
                    self.call("Disable", &(self.session.clone(), Options::new()));
                }
                self.begin(Step::Zones);
            }
            let asks = match self.wait {
                Some(Wait::Until(at)) => Some(at),
                _ => None,
            };
            let limits = [
                asks,
                self.step.as_ref().map(|step| step.3),
                self.release,
                self.silent,
                self.over,
            ];
            let is_open = self.over.is_none();
            let limit = limits.into_iter().flatten().min();
            let Self {
                bus, out, input, ..
            } = self;
            let sent = async {
                match out {
                    Some(out) => out.await,
                    None => std::future::pending().await,
                }
            };
            // The limits come last: if we stood still ourselves, the answer may be there already.
            tokio::select! {
                biased;
                sent = sent => {
                    self.out = None;
                    sent?;
                }
                message = read(bus) => self.message(&message?)?,
                event = std::future::poll_fn(|cx| Pin::new(&mut *input).poll_next(cx)), if is_open => {
                    match event {
                        Some(Ok(event)) => self.event(event)?,
                        _ => self.input_ended(),
                    }
                }
                () = wait_deadline(limit) => {
                    if !is_open {
                        return Ok(self.ended());
                    }
                    if asks.is_some_and(|at| at <= Instant::now()) {
                        self.wait = None;
                        return Ok(Told::Anew);
                    }
                    let stuck = self.release.is_some_and(|limit| limit <= Instant::now());
                    return Err(if stuck { STUCK } else { SILENT }.into());
                }
            }
        }
    }

    /// Whether this is GNOME's answer about its screens. Nothing else depends on it: without it a step counts as it comes.
    fn says_scales(&mut self, message: &Message) -> bool {
        let to = message.header().reply_serial();
        let is_it = to.is_some_and(|to| to.get() == self.scales_asked);
        if is_it {
            self.scales = scales(message).unwrap_or_default();
        }
        is_it
    }

    fn message(&mut self, message: &Message) -> Result<(), String> {
        let header = message.header();
        if let Some((who, is_locked)) = &mut self.saver
            && is_from(message, who)
            && header.member().is_some_and(|m| m == "ActiveChanged")
        {
            *is_locked = message.body().deserialize().unwrap_or(*is_locked);
            if *is_locked {
                self.comes_home();
            }
            return Ok(());
        }
        let names = message.body();
        let names = names.deserialize::<(&str, &str, &str)>();
        if is_from(message, BUS_NAME)
            && names.is_ok_and(|(name, _, new)| name == SAVER && !new.is_empty())
        {
            // KWin has begun anew, or has the lock screen only now.
            self.ready.push_back(Told::Anew);
            return Ok(());
        }
        if self.says_scales(message) || self.is_watch(message) || !is_from(message, &self.portal) {
            return Ok(());
        }
        let failed = message.message_type() == Type::Error;
        if let Some(to) = header.reply_serial() {
            let to = to.get();
            return match &self.step {
                Some((_, serial, ..)) if failed && *serial == to => self.no_edges(),
                Some((Step::Enable, serial, ..)) if *serial == to => {
                    self.step = None;
                    Ok(())
                }
                _ => Ok(()),
            };
        }
        if let Some((step, _, request, _)) = &self.step
            && let Some(answer) = response(message, request)
        {
            return match (*step, answer) {
                (Step::Zones, Ok(results)) => self.zones(results),
                (Step::Barriers(_), Ok(_)) => {
                    self.begin(Step::Enable);
                    Ok(())
                }
                _ => self.no_edges(),
            };
        }
        let more = message.body().deserialize::<(OwnedObjectPath, Results)>();
        let mut more = more.map(|(_, more)| more).unwrap_or_default();
        let id = take(&mut more, "activation_id");
        match header.member().map_or("", |m| m.as_str()) {
            "Activated" => {
                let at = take::<(f64, f64)>(&mut more, "cursor_position");
                let (Some(id), Some(at)) = (id, at) else {
                    return Err("the desktop does not say where the pointer is".into());
                };
                if id <= self.given_back {
                    return Ok(()); // It is over already.
                }
                let barrier = take::<u32>(&mut more, "barrier_id").and_then(|b| b.checked_sub(1));
                let barrier = barrier.and_then(|b| self.barriers.get(usize::try_from(b).ok()?));
                // KDE 6.3 names none.
                let far = |barrier: &&(Edge, Line)| distance(barrier.1, at);
                let nearest = || {
                    self.barriers
                        .iter()
                        .min_by(|a, b| far(a).total_cmp(&far(b)))
                };
                let edge = barrier
                    .or_else(nearest)
                    .ok_or("the desktop names no edge")?
                    .0;
                self.active = Some((id, edge, at));
                self.ahead = self.own == KDE;
                if id >= self.sending {
                    self.silent = None;
                }
                self.ready.push_back(Told::Begin(edge));
                self.ready.extend(self.early.drain(..).map(Told::Input));
            }
            "Deactivated" => {
                let id = id.unwrap_or(self.given_back);
                if self.active.is_some_and(|a| a.0 == id) {
                    self.ready.push_back(Told::Lost);
                    // After the keys that end each capture, the desktop has no barriers any more.
                    self.changed();
                    self.active = None;
                    self.given_back = id;
                } else if id == self.given_back {
                    self.is_home(); // Whatever becomes of our call.
                }
            }
            "ZonesChanged" => self.changed(),
            // We may have caused it ourselves, in the first step.
            "Disabled" if self.step.is_none() => self.changed(),
            // The screen was locked, or the user ended it.
            "Closed" => {
                self.has_ended = true;
                self.ready.push_back(self.ended());
            }
            _ => {}
        }
        Ok(())
    }

    /// No edge now. That is no surprise if the screens have changed in the meantime.
    fn no_edges(&mut self) -> Result<(), String> {
        self.step = None;
        self.stale
            .then_some(())
            .ok_or_else(|| "the desktop refused the edges".into())
    }

    fn zones(&mut self, mut results: Results) -> Result<(), String> {
        let zones = take::<Vec<(u32, u32, i32, i32)>>(&mut results, "zones");
        let (Some(zones), Some(set)) = (zones, take(&mut results, "zone_set")) else {
            return Err("the desktop does not say where its screens are".into());
        };
        let rect = |(width, height, x, y)| ScreenRect {
            x,
            y,
            width,
            height,
        };
        let screens: Vec<_> = zones.into_iter().map(rect).collect();
        self.barriers.clear();
        for &edge in &self.edges {
            for s in outer_edges(&screens, edge) {
                let right = s.x.saturating_add_unsigned(s.width - 1);
                let bottom = s.y.saturating_add_unsigned(s.height - 1);
                // A barrier lies between two pixels, at the outer side of the last one.
                let line = match edge {
                    Edge::Left => (s.x, s.y, s.x, bottom),
                    Edge::Right => (s.x.saturating_add(1), s.y, s.x.saturating_add(1), bottom),
                    Edge::Top => (s.x, s.y, right, s.y),
                    Edge::Bottom => (s.x, s.y.saturating_add(1), right, s.y.saturating_add(1)),
                };
                // Only one at each place: a pointer that comes from beyond the edge would never get through many (docs/architecture.md).
                self.barriers.push((edge, line));
            }
        }
        self.screens = screens;
        self.begin(Step::Barriers(set));
        Ok(())
    }

    /// The stretch of the edge where the pointer is. KDE names the place where the hand would be, which can be 100 pixels beyond it.
    fn stretch(&self) -> Option<ScreenRect> {
        let (_, edge, (x, y)) = self.active?;
        let (x, y) = (x.floor() as i32, y.floor() as i32);
        let far = |s: &ScreenRect| {
            let beyond = |at: i32, start: i32, len: u32| {
                at.abs_diff(at.clamp(start, start.saturating_add_unsigned(len - 1)))
            };
            let (x, y) = (beyond(x, s.x, s.width), beyond(y, s.y, s.height));
            match edge {
                // Not known yet: it can be too far in both directions.
                _ if self.ahead => (x.max(y), 0),
                Edge::Left | Edge::Right => (y, x),
                Edge::Top | Edge::Bottom => (x, y),
            }
        };
        outer_edges(&self.screens, edge).into_iter().min_by_key(far)
    }

    /// The hand moves on while the desktop holds the pointer at the edge. Without us the pointer would slide along it, so there it
    /// crosses, or is given back.
    pub fn slides(&mut self, dx: f64, dy: f64) {
        // Back first: only then the stretch is known.
        if std::mem::take(&mut self.ahead)
            && let Some((_, _, (x, y))) = &mut self.active
        {
            (*x, *y) = (*x - dx, *y - dy);
            return self.slides(0.0, 0.0);
        }
        let Some(s) = self.stretch() else { return };
        let Some((_, edge, (x, y))) = &mut self.active else {
            return;
        };
        let (along, step, start, len) = match edge {
            Edge::Left | Edge::Right => (y, dy, s.y, s.height),
            Edge::Top | Edge::Bottom => (x, dx, s.x, s.width),
        };
        let start = f64::from(start);
        *along = (*along + step).clamp(start, start + f64::from(len) - 1.0);
    }

    pub fn in_corner(&self) -> bool {
        let (Some((_, edge, (x, y))), Some(s)) = (self.active, self.stretch()) else {
            return false;
        };
        match edge {
            Edge::Left | Edge::Right => in_top_corner(&self.screens, edge, s.x.into(), y),
            Edge::Top | Edge::Bottom => in_top_corner(&self.screens, edge, x, s.y.into()),
        }
    }

    /// Where the pointer is at the edge, as in [`position`].
    pub fn place(&self) -> Option<f64> {
        let (_, edge, (x, y)) = self.active?;
        let (x, y) = (x.floor() as i32, y.floor() as i32);
        Some(position(desktop(&self.screens), edge, x, y))
    }

    /// The input will be given back at this place of `edge`, and not where it was taken.
    pub fn come_home_at(&mut self, edge: Edge, position: f64) {
        if let Some((_, of, at)) = &mut self.active
            && let Some((x, y)) = entry_point(&self.screens, edge, position)
        {
            (*of, *at) = (edge, (x.into(), y.into()));
            self.ahead = false;
        }
    }

    fn event(&mut self, event: EiEvent) -> Result<(), String> {
        use ScrollAxis::{Horizontal, Vertical};
        let axis = |axis, value| {
            (value != 0.0).then_some(Input::Event(EventKind::ScrollSmooth { axis, value }))
        };
        let wheel =
            |axis, v120| (v120 != 0).then_some(Input::Event(EventKind::Scroll { axis, v120 }));
        let events = match event {
            EiEvent::SeatAdded(e) => {
                // GNOME makes no pointer at all if one of the three is missing.
                let pointer = DeviceCapability::Pointer | DeviceCapability::Button;
                let keys = DeviceCapability::Scroll | DeviceCapability::Keyboard;
                e.seat.bind_capabilities(pointer | keys);
                return self.context.flush().map_err(|e| e.to_string());
            }
            EiEvent::DeviceStartEmulating(e) => {
                if e.sequence != self.sending {
                    self.skips = self.own == GNOME;
                }
                self.sending = e.sequence;
                if self.is_early() {
                    self.silent = Some(Instant::now() + RELEASE);
                }
                return Ok(());
            }
            EiEvent::DeviceStopEmulating(_) => {
                // New edges, which come with `Disable`, end what has just begun, and the portal does not say
                // so. On GNOME 50 that is each time when another computer comes in through another edge.
                if self.step.is_some() && self.sending > self.given_back {
                    self.given_back = self.sending;
                    self.ready.extend(self.early.drain(..).map(Told::Input));
                    self.ready.retain(Told::stays);
                    self.ready.extend(self.active.take().map(|_| Told::Lost));
                }
                // Else what waits for the input to be home waits without end if the portal never says a word.
                if !self.is_early() {
                    self.silent = None;
                }
                if self.sending == self.given_back {
                    self.is_home();
                }
                return Ok(());
            }
            EiEvent::PointerMotion(_) if std::mem::take(&mut self.skips) => return Ok(()),
            EiEvent::PointerMotion(e) => {
                let (dx, dy) = (number(e.dx), number(e.dy));
                [Some(Input::Motion { dx, dy }), None]
            }
            EiEvent::Button(e) => [Input::button(e.button, e.state == ButtonState::Press), None],
            EiEvent::ScrollDelta(e) => {
                [axis(Vertical, number(e.dy)), axis(Horizontal, number(e.dx))]
            }
            EiEvent::ScrollDiscrete(e) => [
                wheel(Vertical, e.discrete_dy),
                wheel(Horizontal, e.discrete_dx),
            ],
            EiEvent::KeyboardKey(e) => [Input::key(e.key, e.state == KeyState::Press), None],
            EiEvent::KeyboardModifiers(e) => [Some(Input::Modifiers(e.depressed)), None],
            // Another keyboard layout. The same session goes on with the keyboard that comes next, but that one says nothing
            // before the input is taken again.
            EiEvent::DeviceRemoved(e) if self.is_old && e.device.keymap().is_some() => {
                self.comes_home();
                return Ok(());
            }
            // GNOME 46 says nothing else when a screen comes or goes. On 50 new barriers do it, too.
            EiEvent::DeviceRemoved(_) if !self.again => {
                self.changed();
                return Ok(());
            }
            EiEvent::Disconnected(_) => {
                self.input_ended();
                return Ok(());
            }
            _ => return Ok(()),
        };
        for event in events.into_iter().flatten() {
            match self.is_early() {
                true => self.early.push(event),
                false => self.ready.push_back(Told::Input(event)),
            }
        }
        if self.active.is_none() {
            self.ready.retain(Told::stays);
        }
        Ok(())
    }

    /// The input is of a capture of which the portal has not told us yet.
    fn is_early(&self) -> bool {
        self.sending > self.given_back && self.active.is_none_or(|a| a.0 != self.sending)
    }

    /// Whether it stays open while nobody is there. It shows no sign for sharing then, and another one would ask again.
    pub fn stays(&self) -> bool {
        self.is_old
    }

    /// Gives the input back and takes the edges away, but does not close the session. Whether that is done.
    async fn turn_off(&mut self) -> bool {
        // GNOME does not take the input back. Only the end of the session helps then.
        if self.release.is_some_and(|limit| limit <= Instant::now()) {
            return false;
        }
        self.release(1.0);
        if let Some(Wait::Watch(who, id)) = self.wait.take() {
            self.send(call(&who, IDLE_PATH, IDLE, "RemoveWatch", &id)); // This connection stays.
        }
        if let Some(out) = self.out.take() {
            let _ = timeout(RELEASE, out).await;
        }
        let options = (self.session.clone(), Options::new());
        let disable = call(&self.portal, PATH, CAPTURE, "Disable", &options);
        !self.enabled || ask(&mut self.bus, &disable, RELEASE).await.is_ok()
    }

    /// The input is home when this is done, also if the portal hangs or has ended.
    pub async fn close(mut self) {
        let is_off = self.is_old && !self.has_ended && self.turn_off().await;
        let Self {
            mut bus,
            out,
            portal,
            own,
            session,
            context,
            input,
            _connection,
            ..
        } = self;
        drop((context, input, _connection));
        if let Some(out) = out {
            let _ = timeout(RELEASE, out).await;
        }
        if is_off {
            // Before GNOME 48 the session stays, turned off, and so its connection: the keyboard layout can be changed then.
            spawn(async move {
                if has_closed(&mut bus, &portal, &session).await.is_ok() {
                    Self::end(bus, &portal, own, &session).await;
                }
            });
        } else {
            Self::end(bus, &portal, own, &session).await;
        }
    }

    async fn end(mut bus: dbus::Connection, portal: &str, own: &str, session: &OwnedObjectPath) {
        // On GNOME 46 and KDE 6.7.4 the socket is not enough. If the portal does not end the session, its own part does.
        for (to, interface) in [
            (portal, "org.freedesktop.portal.Session"),
            (own, "org.freedesktop.impl.portal.Session"),
        ] {
            let close = call(to, session, interface, "Close", &());
            match ask(&mut bus, &close, RELEASE).await {
                Ok(_) => return,
                Err(e) => log::debug!("kvm: Wayland: {e}"),
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::cell::{Cell, RefCell};
    use std::collections::HashSet;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::rc::Rc;

    use reis::PendingRequestResult::Request;
    use reis::eis;
    use reis::handshake::EisHandshaker;
    use reis::request::{self, EisRequest, EisRequestConverter};
    use tokio::net::UnixListener;
    use tokio::task::LocalSet;
    use zbus::connection::Builder;
    use zbus::zvariant::ObjectPath;

    use deskweave_core::portal::PORTAL;

    use super::super::remote_desktop::tests::{self as controlled, asked};
    use super::super::remote_desktop::{RemoteDesktop, last_answers};
    use crate::saving::{self, Turn};

    use super::*;
    use crate::task::spawn;

    /// The pointer is given back where it is.
    const STAYS: (f64, f64) = (-1.0, -1.0);
    const LEFT: u32 = 0x110;
    const SESSION: &str = "/org/freedesktop/portal/desktop/session/1/weave";
    const REQUEST: &str = "/org/freedesktop/portal/desktop/request/1/";
    const US: &str = ":1.1";
    const THEM: &str = ":1.7";

    /// In place of a version of GNOME.
    const PLASMA: &str = "KDE";
    /// It calls itself GNOME, too, and has no GNOME Shell.
    const PHOSH: &str = "Phosh";

    struct World {
        version: &'static str,
        /// What was asked, in this order.
        asked: Vec<String>,
        /// It does not answer this one.
        silent: &'static str,
        /// It answers this one with an error.
        refuses: &'static str,
        error: &'static str,
        /// What it says to each request. 0 is yes.
        code: u32,
        /// It does not say it as long as this is set.
        waits: Rc<Cell<bool>>,
        /// The rights go a moment after the first question, in the pause before the next try.
        forgets: bool,
        /// After so many of them it says yes.
        soon: usize,
        zones: Vec<(u32, u32, i32, i32)>,
        /// How GNOME counts its desktop, and where each screen begins, with its scale. `None`: it does not say.
        layout: Option<Layout>,
        barriers: Vec<(u32, Line)>,
        given_back: Vec<(u32, (f64, f64))>,
        pointer: Option<(eis::Context, request::Device)>,
        /// The last capture whose input it sent.
        sent: std::cell::Cell<u32>,
        seat: Option<request::Seat>,
        /// The other end of the input has been closed.
        let_go: bool,
        /// The input says goodbye when it is let go.
        says_end: bool,
        /// GNOME's part of the portal stands still. The portal answers all the same.
        stuck: bool,
        /// The barrier that the pointer touches. 0: the portal does not say it, as on KDE 6.3.
        barrier: u32,
        /// Another program answers all that concerns the portal, and is quicker.
        stranger: bool,
        /// Weave has closed its connection.
        left: bool,
        /// The portal is gone, so the bus answers for it.
        dead: bool,
        /// The version of the portal. 0: it has none.
        portal: u32,
        /// `None`: it does not say.
        locked: Option<bool>,
        /// The lock changes to this when it gets this call, or this rule.
        meanwhile: Option<(&'static str, bool)>,
        /// What it is to tell of.
        rules: Vec<String>,
        /// The lock screen comes right after it was asked for in vain.
        comes: bool,
        /// The portal ends instead of not answering.
        ends: bool,
        /// The answer about the lock from which on it is locked. 0: none.
        locks_at: usize,
        /// The token that it was given, and the one that it gives.
        came: Option<String>,
        gives: Option<&'static str>,
        /// With the bus and the token.
        dir: tempfile::TempDir,
    }

    impl World {
        fn token(&self) -> Token {
            let ours = self.dir.path().join("token");
            Token { ours, old: None }
        }

        fn is_to_tell(&self, signal: &str, of: &str) -> bool {
            let is_it = |rule: &String| rule.contains(signal) && rule.contains(of);
            self.rules.iter().any(is_it)
        }
    }

    type Layout = (u32, Vec<(i32, i32, f64)>);
    type Name = (String, String, String, String);
    type Mode = (String, i32, i32, f64, f64, Vec<f64>, Results);
    /// What GNOME says about its screens.
    type State = (
        u32,
        Vec<(Name, Vec<Mode>, Results)>,
        Vec<(i32, i32, f64, u32, bool, Vec<Name>, Results)>,
        Results,
    );

    /// The bus, GNOME Shell and the portal, played by the test.
    #[derive(Clone)]
    pub struct Desk {
        bus: zbus::Connection,
        world: Rc<RefCell<World>>,
    }

    pub fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    pub async fn until(what: &str, is: impl Fn() -> bool) {
        let wait = async {
            while !is() {
                tokio::time::sleep(ms(1)).await;
            }
        };
        timeout(Duration::from_secs(20), wait).await.expect(what);
    }

    pub async fn soon<T>(what: impl Future<Output = T>) -> T {
        let what = timeout(Duration::from_secs(20), what).await;
        what.expect("nothing came")
    }

    /// Polls it one time, and drops it.
    async fn once(portal: &mut Portal) -> Option<Result<Told, String>> {
        tokio::select! {
            biased;
            told = portal.next() => Some(told),
            () = std::future::ready(()) => None,
        }
    }

    pub fn motion(dx: f64) -> Input {
        Input::Motion { dx, dy: 0.0 }
    }

    fn button(state: u32) -> Input {
        Input::button(LEFT, state != 0).expect("a button")
    }

    pub fn try_all(test: impl Future<Output = ()>) {
        let mut runtime = tokio::runtime::Builder::new_current_thread();
        let runtime = runtime.enable_all().build().expect("runtime");
        LocalSet::new().block_on(&runtime, test);
    }

    impl Desk {
        async fn accept(socket: &UnixListener, world: &Rc<RefCell<World>>) -> Self {
            let (stream, _) = socket.accept().await.expect("accept");
            let bus = Builder::unix_stream(stream).server(zbus::Guid::generate());
            let bus = bus.expect("server").p2p().build_message_stream();
            let mut calls = bus.await.expect("bus");
            let desk = Self {
                bus: zbus::Connection::from(&calls),
                world: Rc::clone(world),
            };
            let us = desk.clone();
            spawn(async move {
                while let Some(call) = dbus::tests::heard(&mut calls).await {
                    us.answer(&call).await;
                }
                us.world.borrow_mut().left = true;
            });
            desk
        }

        fn times(&self, name: &str) -> usize {
            self.world
                .borrow()
                .asked
                .iter()
                .filter(|a| *a == name)
                .count()
        }

        /// The desktop ends the session.
        pub async fn ends(&self) {
            let session = "org.freedesktop.portal.Session";
            self.signal(session, "Closed", &()).await;
        }

        async fn signal(&self, interface: &str, name: &str, body: &(impl Serialize + DynamicType)) {
            let path = if name == "Closed" { SESSION } else { PATH };
            let signal = Message::signal(path, interface, name).expect("signal");
            let signal = signal.sender(THEM).expect("sender").build(body);
            self.bus.send(&signal.expect("signal")).await.expect("send");
        }

        /// Somebody uses the mouse or the keyboard, as this watch says.
        async fn moves(&self, who: &'static str, watch: u32) {
            let signal = Message::signal(IDLE_PATH, IDLE, "WatchFired").expect("signal");
            let signal = signal.sender(who).expect("sender").build(&watch);
            self.bus.send(&signal.expect("signal")).await.expect("send");
        }

        pub async fn says(&self, name: &str, id: u32, at: (f64, f64)) {
            let mut more =
                Options::from([("activation_id", id.into()), ("cursor_position", at.into())]);
            let barrier = self.world.borrow().barrier;
            if barrier != 0 {
                more.insert("barrier_id", barrier.into());
            }
            let session = ObjectPath::try_from(SESSION).expect("path");
            self.signal(CAPTURE, name, &(session, more)).await;
        }

        /// The screen is locked, or not any more, as this one on the bus says.
        pub async fn locks(&self, who: &'static str, is_locked: bool) {
            let (path, name) = match self.world.borrow().version {
                PLASMA => (SAVER_PATH, SAVER),
                _ => (SHIELD_PATH, SHIELD),
            };
            if !self.world.borrow().is_to_tell("ActiveChanged", name) {
                return;
            }
            let signal = Message::signal(path, name, "ActiveChanged").expect("signal");
            let signal = signal.sender(who).expect("sender").build(&is_locked);
            self.bus.send(&signal.expect("signal")).await.expect("send");
        }

        /// A name on the bus gets or loses its owner, as this one says.
        async fn owner(&self, who: &'static str, name: &str, old: &str, new: &str) {
            if !self.world.borrow().is_to_tell("NameOwnerChanged", name) {
                return;
            }
            let signal = Message::signal("/org/freedesktop/DBus", BUS_NAME, "NameOwnerChanged");
            let signal = signal.expect("signal").sender(who).expect("sender");
            let signal = signal.build(&(name, old, new)).expect("signal");
            self.bus.send(&signal).await.expect("send");
        }

        async fn answer(&self, call: &Message) {
            let (header, body) = (call.header(), call.body());
            let name = header.member().expect("a name").to_string();
            let to = header.destination().map(ToString::to_string);
            let mut results = Options::new();
            let (silent, refuses, error, code) = {
                let mut world = self.world.borrow_mut();
                let own = match to.as_deref() {
                    Some(GNOME) => "GNOME: ",
                    Some(KDE) => "KDE: ",
                    _ => "",
                };
                // Between the steps of the portal, and none of them waits for it.
                if name != "GetCurrentState" {
                    world.asked.push(format!("{own}{name}"));
                }
                if name == "GetZones" {
                    let zones = world.zones.clone();
                    results = [("zones", zones.into()), ("zone_set", 5_u32.into())].into();
                }
                // The desktop's own part has just been started.
                let get = match world.version {
                    PLASMA => "KDE: Get",
                    _ => "GNOME: Get",
                };
                let early = world.asked.iter().filter(|a| *a == get).count() < 3;
                let refuses = world.refuses == name
                    || name == "Get" && own.is_empty() && world.portal == 0
                    || early && (!own.is_empty() && name == "Get" || name == "CreateSession");
                let times = world.asked.iter().filter(|a| *a == "Start").count();
                let code = if times > world.soon { 0 } else { world.code };
                (world.silent == name, refuses, world.error, code)
            };
            let what = body.deserialize::<&str>().unwrap_or_default();
            if name == "AddMatch" {
                self.world.borrow_mut().rules.push(what.into());
            }
            let meanwhile = self.world.borrow().meanwhile;
            if let Some((_, is_locked)) =
                meanwhile.filter(|(when, _)| name == *when || what.contains(when))
            {
                self.world.borrow_mut().locked = Some(is_locked);
                self.locks(":1.3", is_locked).await;
            }
            let dead = self.world.borrow().dead && to.as_deref() == Some(THEM);
            let locked = {
                let world = self.world.borrow();
                let times = world.asked.iter().filter(|a| *a == "GetActive").count();
                let locks = world.locks_at > 0 && times >= world.locks_at;
                if locks { Some(true) } else { world.locked }
            };
            let is_other =
                to.as_deref() == Some("org.gnome.Shell") && self.world.borrow().version == PHOSH;
            let refuses = refuses || dead || is_other || name == "GetActive" && locked.is_none();
            let layout = self.world.borrow().layout.clone();
            let refuses = refuses || name == "GetCurrentState" && layout.is_none();
            if silent {
                if self.world.borrow().ends {
                    self.owner(BUS_NAME, PORTAL, THEM, "").await;
                }
                return;
            }
            if self.world.borrow().stranger && to.as_deref() == Some(THEM) {
                let error = Message::error(&header, "org.example.No").expect("error");
                let error = error.sender(":1.9").expect("sender").build(&());
                self.bus.send(&error.expect("error")).await.expect("send");
            }
            let from = match to.as_deref() {
                _ if dead => BUS_NAME,
                Some(BUS_NAME) => BUS_NAME,
                Some(SAVER | "org.gnome.Shell" | SCREENS) => ":1.3",
                _ => THEM,
            };
            let reply = |body: &dyn Fn(zbus::message::Builder) -> zbus::Result<Message>| {
                let reply = Message::method_return(&header).expect("reply");
                body(reply.sender(from).expect("sender")).expect("reply")
            };
            let request = |token: &str| format!("{REQUEST}{token}");
            let mut done = None;
            let reply = match name.as_str() {
                _ if refuses => {
                    let error = Message::error(&header, error).expect("error");
                    error
                        .sender(from)
                        .expect("sender")
                        .build(&())
                        .expect("error")
                }
                "Hello" => reply(&|m| m.build(&US)),
                "StartServiceByName" => reply(&|m| m.build(&1_u32)),
                "GetNameOwner" => reply(&|m| m.build(&THEM)),
                "Get" => {
                    let world = self.world.borrow();
                    let (_, what) = body.deserialize::<(&str, &str)>().expect("a name");
                    let version = match what {
                        "version" => Value::from(world.portal),
                        _ => world.version.into(),
                    };
                    reply(&|m| m.build(&version))
                }
                "GetCurrentState" => {
                    let (mode, screens) = layout.expect("an answer");
                    let name = || ["DP-1", "A", "B", "C"].map(ToOwned::to_owned).into();
                    let screen = |(x, y, scale)| {
                        let names: Vec<Name> = vec![name()];
                        (x, y, scale, 0, true, names, Results::new())
                    };
                    let screens: Vec<_> = screens.into_iter().map(screen).collect();
                    let hz = (
                        "mode".to_owned(),
                        3840,
                        2160,
                        60.0,
                        2.0,
                        vec![1.0, 2.0],
                        Results::new(),
                    );
                    let plugged = vec![(name(), vec![hz], Results::new())];
                    let mode = zvariant::OwnedValue::try_from(Value::from(mode)).expect("a number");
                    let state: State = (
                        7,
                        plugged,
                        screens,
                        [("layout-mode".to_owned(), mode)].into(),
                    );
                    reply(&|m| m.build(&state))
                }
                "AddUserActiveWatch" => reply(&|m| m.build(&7_u32)),
                "GetActive" => {
                    let locked = locked.expect("an answer");
                    reply(&|m| m.build(&locked))
                }
                "CreateSession2" => {
                    let session = ObjectPath::try_from(SESSION).expect("path");
                    let results = Options::from([("session_handle", session.into())]);
                    reply(&|m| m.build(&(&results,)))
                }
                "Start" => {
                    let start = body.deserialize::<(OwnedObjectPath, &str, Results)>();
                    let (session, _, mut options) = start.expect("body");
                    assert_eq!(session.as_str(), SESSION);
                    assert_eq!(take(&mut options, "capabilities"), Some(3_u32));
                    assert_eq!(take(&mut options, "persist_mode"), Some(2_u32));
                    let mut world = self.world.borrow_mut();
                    if world.forgets {
                        let token = world.token();
                        spawn(async move {
                            tokio::time::sleep(ms(5)).await;
                            token.forget(true);
                        });
                    }
                    world.came = take(&mut options, "restore_token");
                    let token = world.gives.filter(|_| code == 0);
                    results.extend(token.map(|t| ("restore_token", t.into())));
                    done = Some(request("weave"));
                    reply(&|m| m.build(&ObjectPath::try_from(request("weave")).expect("path")))
                }
                "CreateSession" => {
                    let session = ObjectPath::try_from(SESSION).expect("path");
                    results = [("session_handle", session.into())].into();
                    done = Some(request("weave"));
                    reply(&|m| m.build(&ObjectPath::try_from(request("weave")).expect("path")))
                }
                "ConnectToEIS" => {
                    let (here, there) = UnixStream::pair().expect("pair");
                    spawn(self.clone().input(here));
                    let there = zvariant::Fd::from(OwnedFd::from(there));
                    reply(&|m| m.build(&there))
                }
                "GetZones" | "SetPointerBarriers" => {
                    let fields = body.deserialize::<zvariant::Structure>().expect("body");
                    let fields = fields.into_fields();
                    let options = fields[1].try_clone().expect("options");
                    let mut options = Results::try_from(options).expect("options");
                    let token = take::<String>(&mut options, "handle_token").expect("token");
                    if let Some(Value::Array(barriers)) = fields.get(2) {
                        let barriers = barriers.iter().map(|b| {
                            let b = b.try_clone().expect("barrier");
                            let mut b = Results::try_from(b).expect("barrier");
                            let id = take(&mut b, "barrier_id").expect("id");
                            (id, take(&mut b, "position").expect("position"))
                        });
                        let barriers: Vec<(u32, Line)> = barriers.collect();
                        let places: HashSet<_> = barriers.iter().map(|barrier| barrier.1).collect();
                        assert_eq!(places.len(), barriers.len(), "one line at each place");
                        self.world.borrow_mut().barriers = barriers;
                        assert!(matches!(fields[3], Value::U32(5)), "the set of zones");
                    }
                    done = Some(request(&token));
                    let path = ObjectPath::try_from(request(&token)).expect("path");
                    reply(&|m| m.build(&path))
                }
                "Release" => {
                    let release = body.deserialize::<(OwnedObjectPath, Results)>();
                    let (session, mut more) = release.expect("body");
                    assert_eq!(session.as_str(), SESSION);
                    let id = take(&mut more, "activation_id").expect("id");
                    let at = take(&mut more, "cursor_position").unwrap_or(STAYS);
                    self.world.borrow_mut().given_back.push((id, at));
                    reply(&|m| m.build(&()))
                }
                _ => reply(&|m| m.build(&())),
            };
            self.bus.send(&reply).await.expect("send");
            if name == "GetActive" && self.world.borrow().comes {
                self.owner(BUS_NAME, SAVER, "", ":1.4").await;
            }
            if self.world.borrow().stranger && name == "CreateSession" {
                let path = format!("{REQUEST}weave");
                let no = Message::signal(path, "org.freedesktop.portal.Request", "Response");
                let no = no.expect("signal").sender(":1.9").expect("sender");
                let no = no.build(&(1_u32, Options::new())).expect("signal");
                self.bus.send(&no).await.expect("send");
            }
            if name == "Release" && !refuses && !self.world.borrow().stuck {
                self.stops();
            }
            if name == "Disable" {
                self.says("Disabled", 0, (0.0, 0.0)).await;
            }
            if let Some(path) = done {
                let interface = "org.freedesktop.portal.Request";
                let signal = Message::signal(path, interface, "Response").expect("signal");
                let signal = signal.sender(THEM).expect("sender").build(&(code, results));
                let waits = Rc::clone(&self.world.borrow().waits);
                while waits.get() {
                    tokio::time::sleep(ms(1)).await;
                }
                self.bus.send(&signal.expect("signal")).await.expect("send");
            }
        }

        async fn input(self, socket: UnixStream) {
            let context = eis::Context::new(socket).expect("context");
            let mut greet = Some(EisHandshaker::new(&context, 1));
            let mut talk: Option<EisRequestConverter> = None;
            while !self.world.borrow().let_go && context.read().is_ok() {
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
                        let all = DeviceCapability::Pointer
                            | DeviceCapability::Button
                            | DeviceCapability::Scroll
                            | DeviceCapability::Keyboard;
                        let _seat = converter.handle().add_seat(Some("seat"), all);
                        (greet, talk) = (None, Some(converter));
                    }
                }
                while let Some(request) = talk.as_mut().and_then(EisRequestConverter::next_request)
                {
                    if let EisRequest::Bind(bind) = request {
                        let kind = eis::device::DeviceType::Virtual;
                        let can = bind.capabilities;
                        let device = bind.seat.add_device(Some("all"), kind, can, |_| {});
                        device.resumed();
                        let mut world = self.world.borrow_mut();
                        world.pointer = Some((context.clone(), device));
                        world.seat = Some(bind.seat);
                    }
                }
                let _ = context.flush();
                tokio::time::sleep(ms(1)).await;
            }
            if let Some(talk) = talk.filter(|_| self.world.borrow().says_end) {
                talk.handle()
                    .disconnected(eis::connection::DisconnectReason::Disconnected, None);
                let _ = context.flush();
            }
            self.world.borrow_mut().let_go = true;
        }

        /// The input of this capture, and then these events.
        pub fn sends(&self, id: Option<u32>, events: &[Input]) {
            let world = self.world.borrow();
            let (context, device) = world.pointer.as_ref().expect("a pointer");
            if let Some(id) = id {
                device.start_emulating(id);
                // GNOME begins with one that does not count, and it can be any number.
                if world.sent.replace(id) != id && world.version != PLASMA {
                    let pointer = device.interface::<eis::Pointer>().expect("pointer");
                    pointer.motion_relative(-250.0, -250.0);
                    device.frame(0);
                }
            }
            for event in events {
                match *event {
                    Input::Motion { dx, dy } => {
                        let pointer = device.interface::<eis::Pointer>().expect("pointer");
                        pointer.motion_relative(dx as f32, dy as f32);
                    }
                    Input::Event(EventKind::ScrollSmooth { axis, value }) => {
                        let scroll = device.interface::<eis::Scroll>().expect("scroll");
                        let v = value as f32;
                        let is_vertical = axis == ScrollAxis::Vertical;
                        let (x, y) = if is_vertical { (0.0, v) } else { (v, 0.0) };
                        scroll.scroll(x, y);
                    }
                    Input::Event(EventKind::Scroll { axis, v120 }) => {
                        let scroll = device.interface::<eis::Scroll>().expect("scroll");
                        let is_vertical = axis == ScrollAxis::Vertical;
                        let (x, y) = if is_vertical { (0, v120) } else { (v120, 0) };
                        scroll.scroll_discrete(x, y);
                    }
                    Input::Event(EventKind::Key { code, pressed }) => {
                        let state = match pressed {
                            false => eis::keyboard::KeyState::Released,
                            true => eis::keyboard::KeyState::Press,
                        };
                        let keyboard = device.interface::<eis::Keyboard>().expect("keyboard");
                        keyboard.key(code.into(), state);
                    }
                    Input::Event(EventKind::Button { code, pressed }) => {
                        let state = match pressed {
                            false => eis::button::ButtonState::Released,
                            true => eis::button::ButtonState::Press,
                        };
                        let device = device.interface::<eis::Button>().expect("button");
                        device.button(code.into(), state);
                    }
                    Input::Modifiers(_) => panic!("not made"),
                }
                device.frame(0);
            }
            context.flush().expect("flush");
        }

        /// A keyboard of its own, with a layout.
        fn keyboard(&self) -> request::Device {
            let world = self.world.borrow();
            let layout = tempfile::tempfile().expect("a file");
            let (kind, can) = (eis::device::DeviceType::Virtual, DeviceCapability::Keyboard);
            let seat = world.seat.as_ref().expect("a seat");
            let keys = seat.add_device(Some("keys"), kind, can.into(), |device| {
                let keys = device.interface::<eis::Keyboard>().expect("keyboard");
                keys.keymap(
                    eis::keyboard::KeymapType::Xkb,
                    1,
                    std::os::fd::AsFd::as_fd(&layout),
                );
            });
            keys.resumed();
            self.flush();
            keys
        }

        fn flush(&self) {
            let world = self.world.borrow();
            let (context, _) = world.pointer.as_ref().expect("a pointer");
            context.flush().expect("flush");
        }

        /// Where the pointer was given back last.
        pub fn given_back(&self) -> Option<(f64, f64)> {
            self.world.borrow().given_back.last().map(|(_, at)| *at)
        }

        /// GNOME has taken the input back.
        pub fn stops(&self) {
            let world = self.world.borrow();
            let (context, device) = world.pointer.as_ref().expect("a pointer");
            device.stop_emulating();
            context.flush().expect("flush");
        }

        pub fn stuck(&self, stuck: bool) {
            self.world.borrow_mut().stuck = stuck;
        }

        /// It has been asked so often.
        async fn asked(&self, name: &str, times: usize) {
            let count = || {
                self.world
                    .borrow()
                    .asked
                    .iter()
                    .filter(|a| *a == name)
                    .count()
            };
            until(name, || count() >= times).await;
            assert_eq!(count(), times, "{name}");
        }

        /// The portal, as far as it goes by itself.
        /// Returns how often it said that home has the input again.
        async fn settles(&self, portal: &mut Portal) -> usize {
            let mut home = 0;
            let settled = async {
                while portal.step.is_some()
                    || portal.release.is_some()
                    || portal.stale
                    || !portal.ready.is_empty()
                {
                    let told = timeout(ms(1), portal.next()).await;
                    home += usize::from(told == Ok(Ok(Told::Home)));
                    assert!(matches!(told, Err(_) | Ok(Ok(Told::Home))), "{told:?}");
                }
            };
            soon(settled).await;
            home
        }
    }

    async fn desk(
        version: &'static str,
        change: impl FnOnce(&mut World),
    ) -> (Desk, Result<Option<Portal>, Reason>) {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("bus");
        let socket = UnixListener::bind(&path).expect("socket");
        let mut world = World {
            version,
            asked: Vec::new(),
            silent: "",
            refuses: "",
            error: "org.example.No",
            code: 0,
            waits: Rc::default(),
            zones: vec![(1920, 1080, 0, 0)],
            layout: None,
            barriers: Vec::new(),
            given_back: Vec::new(),
            pointer: None,
            sent: 0.into(),
            seat: None,
            let_go: false,
            says_end: false,
            stuck: false,
            barrier: 1,
            stranger: false,
            left: false,
            dead: false,
            portal: 2,
            locked: Some(false),
            meanwhile: None,
            rules: Vec::new(),
            forgets: false,
            soon: usize::MAX,
            comes: false,
            ends: false,
            locks_at: 0,
            came: None,
            gives: Some("new"),
            dir,
        };
        change(&mut world);
        let token = world.token();
        let portal =
            spawn(async move { Portal::open(&path.into(), &token, version == PLASMA).await });
        let world = Rc::new(RefCell::new(world));
        let desk = Desk::accept(&socket, &world).await;
        // It may ask about a lock once more.
        spawn(async move {
            loop {
                Desk::accept(&socket, &world).await;
            }
        });
        let portal = soon(portal).await.expect("open");
        (desk, portal)
    }

    /// With an edge at the right.
    pub async fn ready(version: &'static str) -> (Desk, Portal) {
        ready_at(version, None).await
    }

    /// The same, on a desktop of real pixels with this scale.
    pub async fn ready_at(version: &'static str, scale: Option<f64>) -> (Desk, Portal) {
        let layout = scale.map(|scale| (2, vec![(0, 0, scale)]));
        let (desk, portal) = desk(version, |world| world.layout = layout).await;
        let mut portal = portal.expect("a session").expect("GNOME");
        portal.watch(vec![Edge::Right]);
        desk.settles(&mut portal).await;
        let bound = async {
            while desk.world.borrow().pointer.is_none() {
                assert!(timeout(ms(1), portal.next()).await.is_err());
            }
        };
        soon(bound).await;
        (desk, portal)
    }

    pub async fn takes(desk: &Desk, portal: &mut Portal, id: u32) {
        desk.says("Activated", id, (1920.0, 300.0)).await;
        assert_eq!(soon(portal.next()).await, Ok(Told::Begin(Edge::Right)));
        desk.sends(Some(id), &[motion(4.0)]);
        assert_eq!(soon(portal.next()).await, Ok(Told::Input(motion(4.0))));
    }

    #[test]
    fn an_old_gnome_is_not_asked_and_an_unknown_new_one_is() {
        try_all(async {
            for version in ["45.9", "47.0", "nonsense", ""] {
                let (desk, portal) = desk(version, |_| ()).await;
                let why = portal.err().expect(version);
                assert_eq!(why.why, Some("not_possible"));
                assert!(why.text.contains(version), "{}", why.text);
                let world = desk.world.borrow();
                assert!(!world.asked.iter().any(|a| a.starts_with("CreateSession")));
            }
            for version in ["51", "51.0", "51.rc", "52.2", "100.1"] {
                let (_desk, portal) = desk(version, |_| ()).await;
                let portal = portal.expect(version).expect("GNOME");
                assert!(portal.again && portal.is_kept, "{version}");
            }
        });
    }

    /// GNOME asks by itself where the token is missing or not known to it. Then the test answers for the user.
    #[test]
    fn from_51_2_on_and_on_kde_the_permission_is_saved_and_each_is_used_once() {
        try_all(async {
            for desktop in ["51.2", PLASMA] {
                let mut saved = None;
                for (gives, code) in [
                    (Some("zero"), 1),
                    (Some("one"), 0),
                    (Some("two"), 0),
                    (None, 0), // The user does not want it to be remembered.
                    (Some("three"), 0),
                    (Some("four"), 1),
                    (Some("five"), 0),
                ] {
                    let (desk, portal) = desk(desktop, |w| {
                        (w.gives, w.code) = (gives, code);
                        if let Some(saved) = &saved {
                            std::fs::write(w.token().ours, saved).expect("write");
                        }
                    })
                    .await;
                    let why = portal.map(|p| assert!(p.is_some())).err().map(|e| e.why);
                    assert_eq!(why, (code != 0).then_some(Some("portal_refused")));
                    let world = desk.world.borrow();
                    let had = saved.take().filter(|saved: &String| !saved.is_empty());
                    assert_eq!(world.came, had, "before {gives:?}");
                    assert!(!world.asked.contains(&"CreateSession".into()));
                    let file = world.token().ours;
                    let now = std::fs::read_to_string(&file).ok();
                    // Only a no leaves an empty file.
                    let left = if code == 0 { gives } else { Some("") };
                    assert_eq!(now.as_deref(), left);
                    assert_eq!(world.token().is_empty(), code != 0);
                    if left.is_some() {
                        let mode = std::fs::metadata(file).expect("a file").permissions();
                        assert_eq!(mode.mode() & 0o777, 0o600);
                    }
                    saved = now;
                }
            }
        });
    }

    #[test]
    fn a_locked_screen_does_not_cost_the_permission() {
        try_all(async {
            let (desk, portal) = desk("51.2", |w| {
                w.locked = Some(true);
                std::fs::write(w.token().ours, "one").expect("write");
            })
            .await;
            assert_eq!(portal.err().expect("locked").why, Some(LOCKED));
            let world = desk.world.borrow();
            assert!(!world.asked.iter().any(|a| a.starts_with("CreateSession")));
            assert_eq!(world.token().read(), Some(("one".into(), false)));
        });
    }

    #[test]
    fn a_lock_while_it_opens_is_not_a_no() {
        try_all(async {
            let refused = Some("portal_refused");
            let broken = Some("not_possible");
            // GNOME says only a moment later that it is locked, or nobody can tell.
            for (gnome, code, refuses, locked, locks_at, why, left) in [
                ("51.2", 1, "", Some(false), 3, Some(LOCKED), "one"),
                (
                    "51.2",
                    0,
                    "ConnectToEIS",
                    Some(false),
                    3,
                    Some(LOCKED),
                    "new",
                ),
                ("51.2", 1, "", None, 0, refused, ""),
                ("51.2", 0, "ConnectToEIS", Some(false), 0, broken, "new"),
                ("51.2", 0, "Start", Some(false), 0, broken, "one"),
                ("51.2", 0, "", None, 0, None, "new"),
                (PLASMA, 0, "ConnectToEIS", Some(false), 0, broken, "new"),
                (PLASMA, 0, "Start", Some(false), 0, broken, "one"),
                // It has no permission that could be kept.
                ("50.1", 1, "", Some(true), 0, refused, "no file"),
            ] {
                let (desk, portal) = desk(gnome, |w| {
                    (w.code, w.refuses, w.locked) = (code, refuses, locked);
                    w.locks_at = locks_at;
                    if code == 0 && locked.is_none() {
                        // GNOME without a lock screen, as in a session that GDM did not start.
                        w.error = "org.freedesktop.DBus.Error.UnknownMethod";
                    }
                    if gnome != "50.1" {
                        std::fs::write(w.token().ours, "one").expect("write");
                    }
                })
                .await;
                assert_eq!(portal.err().and_then(|e| e.why), why);
                let token = std::fs::read_to_string(desk.world.borrow().token().ours);
                assert_eq!(token.unwrap_or("no file".into()), left);
                // Only KDE is tried again.
                let starts = match gnome {
                    "50.1" => 0,
                    PLASMA => 6,
                    _ => 1,
                };
                assert_eq!(desk.times("Start"), starts, "{gnome} {code} {refuses}");
            }
        });
    }

    #[test]
    fn an_older_portal_with_a_new_desktop_asks_at_each_start() {
        try_all(async {
            for (desktop, version) in [("51.2", 1), (PLASMA, 1), (PLASMA, 0)] {
                let (desk, portal) = desk(desktop, |w| w.portal = version).await;
                let portal = portal.expect("a session").expect("a portal");
                assert_eq!(portal.ended(), Told::Anew);
                let world = desk.world.borrow();
                assert!(!world.asked.contains(&"Start".into()));
                assert!(!world.token().ours.exists());
            }
        });
    }

    #[test]
    fn a_no_is_a_no() {
        try_all(async {
            let (_desk, portal) = desk("46.0", |w| w.code = 1).await;
            assert_eq!(portal.err().expect("no").why, Some("portal_refused"));
        });
    }

    #[test]
    fn only_a_portal_of_kde_that_knows_no_capture_leaves_it_to_others() {
        try_all(async {
            let unknown = ["UnknownMethod", "UnknownInterface"];
            let others = ["ServiceUnknown", "NoReply", "UnknownObject", "AccessDenied"];
            for name in unknown.into_iter().chain(others) {
                let error: &str = Box::leak(format!("org.freedesktop.DBus.Error.{name}").into());
                for version in [PLASMA, "50.1"] {
                    let refuse = |w: &mut World| {
                        (w.refuses, w.error) = ("CreateSession", error);
                        w.portal = if version == PLASMA { 0 } else { 2 };
                    };
                    let (_desk, portal) = desk(version, refuse).await;
                    let is_left = version == PLASMA && unknown.contains(&name);
                    match portal {
                        Ok(None) => assert!(is_left, "{name} {version}"),
                        Ok(Some(_)) => panic!("{name} {version}"),
                        Err(e) => {
                            assert!(!is_left, "{name} {version}");
                            assert_eq!(e.why, Some("not_possible"));
                        }
                    }
                }
            }
            assert!(!is_unknown(SILENT) && !is_unknown(PORTAL_ENDED));
            let (_desk, portal) = desk(PLASMA, |w| (w.code, w.portal) = (1, 0)).await;
            assert_eq!(portal.err().expect("no").why, Some("portal_refused"));
        });
    }

    #[test]
    fn no_capture_is_asked_for_after_the_end() {
        try_all(async {
            for version in ["50.1", "51.2", PLASMA] {
                assert!(desk(version, |_| ()).await.1.is_ok(), "{version}");
            }
            last_answers().await;
            for version in ["50.1", "51.2", PLASMA] {
                let opens = timeout(ms(500), desk(version, |_| ())).await;
                assert!(opens.is_err(), "{version}");
            }
        });
    }

    /// The capture and the control are asked for at the same time.
    #[test]
    fn the_end_waits_for_each_answer() {
        for (desktop, is_control_first) in [("51.2", true), (PLASMA, false)] {
            let each = move || {
                try_all(async {
                    let dir = tempfile::tempdir().expect("temp dir");
                    let (bus, ours) = (dir.path().join("bus"), dir.path().join("control"));
                    std::fs::write(&ours, "one").expect("write");
                    let mut world = controlled::World::new();
                    world.waits = true;
                    let world = controlled::serve(&bus, world);
                    let token = Token { ours, old: None };
                    let other = RefCell::new(PathBuf::new());
                    let waits = Rc::new(Cell::new(true));
                    let captures = async {
                        until("the control is asked for", || asked() == 1).await;
                        let captures = desk(desktop, |w| {
                            w.waits = Rc::clone(&waits);
                            let ours = w.token().ours;
                            std::fs::write(&ours, "one").expect("write");
                            *other.borrow_mut() = ours;
                        });
                        captures.await
                    };
                    let end = async {
                        until("both are asked", || asked() == 2).await;
                        let answers = async {
                            world.borrow_mut().waits = !is_control_first;
                            waits.set(is_control_first);
                            tokio::time::sleep(ms(40)).await;
                            world.borrow_mut().waits = false;
                            waits.set(false);
                        };
                        let ends = async {
                            last_answers().await;
                            let _ = saving::all_until(Turn::First).await;
                            for file in [&token.ours, &*other.borrow()] {
                                let saved = std::fs::read_to_string(file).expect("a file");
                                assert_eq!(saved, "new", "{desktop}");
                            }
                        };
                        tokio::join!(ends, answers);
                    };
                    let bus = bus.into();
                    let controls = RemoteDesktop::open(&bus, &token, desktop != PLASMA, true);
                    let _ = tokio::join!(controls, captures, end);
                });
            };
            std::thread::spawn(each).join().expect(desktop);
        }
    }

    #[test]
    fn what_ends_kdes_question_is_no_no() {
        try_all(async {
            let refused = Some("portal_refused");
            let broken = Some("not_possible");
            for (desktop, code, soon, saved, why, asked, left) in [
                // KWin is there again after a moment.
                (PLASMA, 2, 3, "one", None, 4, "new"),
                (PLASMA, 2, 99, "one", broken, 6, "one"),
                // Without a permission each try would ask the user.
                (PLASMA, 2, 99, "", broken, 1, ""),
                (PLASMA, 1, 99, "one", refused, 1, ""),
                (PLASMA, 1, 99, "", refused, 1, ""),
                // GNOME may mean a no with each of them.
                ("51.2", 2, 99, "one", refused, 1, ""),
            ] {
                let (desk, portal) = desk(desktop, |w| {
                    (w.code, w.soon) = (code, soon);
                    std::fs::write(w.token().ours, saved).expect("write");
                })
                .await;
                let case = format!("{desktop} {code} {soon} {saved}");
                assert_eq!(portal.err().and_then(|e| e.why), why, "{case}");
                let world = desk.world.borrow();
                let starts = world.asked.iter().filter(|a| *a == "Start").count();
                assert_eq!(starts, asked, "{case}");
                let now = std::fs::read_to_string(world.token().ours).expect("a file");
                assert_eq!(now, left, "{case}");
            }
        });
    }

    #[test]
    fn nothing_is_tried_again_when_the_rights_have_gone() {
        try_all(async {
            let (desk, portal) = desk(PLASMA, |w| {
                (w.code, w.forgets) = (2, true);
                std::fs::write(w.token().ours, "one").expect("write");
            })
            .await;
            assert!(portal.is_err());
            let world = desk.world.borrow();
            let starts = world.asked.iter().filter(|a| *a == "Start").count();
            assert_eq!(starts, 1);
        });
    }

    #[test]
    fn a_portal_that_would_ask_is_not_tried_again() {
        try_all(async {
            // The older one asks each time. And one that does not tell its version may only be about to start.
            for (version, asked) in [(1, 1), (0, 0)] {
                let (desk, portal) = desk(PLASMA, |w| {
                    (w.portal, w.code) = (version, 2);
                    std::fs::write(w.token().ours, "one").expect("write");
                })
                .await;
                assert_eq!(portal.err().expect("an error").why, Some("not_possible"));
                assert_eq!(desk.times("CreateSession"), asked, "version {version}");
                assert!(desk.world.borrow().token().is_saved());
            }
        });
    }

    #[test]
    fn a_no_to_an_older_portal_of_kde_is_marked_until_a_yes() {
        try_all(async {
            for (code, saved, marked) in [(1, None, true), (0, Some(""), false), (2, None, false)] {
                let (desk, portal) = desk(PLASMA, |w| {
                    (w.portal, w.code) = (1, code);
                    if let Some(saved) = saved {
                        std::fs::write(w.token().ours, saved).expect("write");
                    }
                })
                .await;
                assert_eq!(portal.is_err(), code != 0);
                assert_eq!(desk.world.borrow().token().is_empty(), marked, "{code}");
            }
        });
    }

    #[test]
    fn a_portal_of_kde_that_is_silent_or_ends_is_not_left_to_others() {
        try_all(async {
            for (ends, text) in [(false, SILENT), (true, PORTAL_ENDED)] {
                for (version, call) in [(0, "CreateSession"), (2, "CreateSession2")] {
                    let (_desk, portal) = desk(PLASMA, |w| {
                        (w.portal, w.silent, w.ends) = (version, call, ends);
                    })
                    .await;
                    let e = portal.err().expect("an error");
                    assert_eq!((e.text.as_str(), e.why), (text, Some("not_possible")));
                }
            }
        });
    }

    #[test]
    fn on_kde_new_edges_are_set_without_another_question() {
        try_all(async {
            let (desk, mut portal) = ready(PLASMA).await;
            takes(&desk, &mut portal, 1).await;
            portal.release(1.0);
            desk.settles(&mut portal).await;
            portal.watch(vec![Edge::Right, Edge::Left]);
            desk.settles(&mut portal).await;
            let steps = ["Disable", "GetZones", "SetPointerBarriers", "Enable"];
            assert!(
                desk.world
                    .borrow()
                    .asked
                    .ends_with(&steps.map(String::from))
            );
            desk.asked("CreateSession2", 1).await;
            desk.asked("Get", 1).await; // Of the portal. Nor is GNOME Shell asked for a version.
            assert_eq!(desk.world.borrow().barriers.len(), 2);
            takes(&desk, &mut portal, 2).await;

            // Its own part ends the session if the portal is gone.
            desk.world.borrow_mut().dead = true;
            soon(portal.close()).await;
            desk.asked("KDE: Close", 1).await;

            // A KDE that does not take them.
            let (desk, mut portal) = ready(PLASMA).await;
            desk.world.borrow_mut().refuses = "SetPointerBarriers";
            portal.watch(vec![Edge::Right, Edge::Left]);
            let refused = Err("the desktop refused the edges".into());
            assert_eq!(soon(portal.next()).await, refused);
        });
    }

    #[test]
    fn a_lock_that_changes_while_it_opens_is_known() {
        try_all(async {
            let whens = ["CreateSession2", "ConnectToEIS", "ActiveChanged"];
            let gnome = whens.map(|when| ("51.2", when));
            let kde = whens.map(|when| (PLASMA, when));
            for (version, when) in gnome.into_iter().chain(kde).chain([(PLASMA, SAVER)]) {
                for is_locked in [true, false] {
                    if version != PLASMA && !is_locked {
                        continue; // Where GNOME is locked it does not open, but waits for the unlock.
                    }
                    let (_desk, portal) = desk(version, |w| {
                        (w.locked, w.meanwhile) = (Some(!is_locked), Some((when, is_locked)));
                    })
                    .await;
                    let mut portal = portal.expect("a session").expect("a portal");
                    assert!(timeout(ms(20), portal.next()).await.is_err());
                    assert_eq!(portal.is_locked(), is_locked, "{version} {when}");
                }
            }
        });
    }

    #[test]
    fn a_kde_whose_lock_screen_comes_later_is_opened_anew() {
        try_all(async {
            for name in ["ServiceUnknown", "NameHasNoOwner"] {
                let error: &str = Box::leak(format!("org.freedesktop.DBus.Error.{name}").into());
                let none = |w: &mut World| (w.locked, w.error) = (None, error);
                let (desk, portal) = desk(PLASMA, none).await;
                let mut portal = portal.expect("a session").expect("KDE");
                assert!(!portal.is_locked());
                desk.owner(":1.9", SAVER, "", ":1.4").await;
                desk.owner(BUS_NAME, SAVER, ":1.4", "").await;
                desk.owner(BUS_NAME, PORTAL, "", THEM).await;
                assert!(timeout(ms(20), portal.next()).await.is_err());
                desk.owner(BUS_NAME, SAVER, "", ":1.4").await;
                assert_eq!(soon(portal.next()).await, Ok(Told::Anew));

                // Right after the question.
                let comes = |w: &mut World| {
                    none(w);
                    w.comes = true;
                };
                let (_desk, portal) = self::desk(PLASMA, comes).await;
                let mut portal = portal.expect("a session").expect("KDE");
                assert_eq!(soon(portal.next()).await, Ok(Told::Anew));
            }
        });
    }

    #[test]
    fn a_desktop_that_does_not_say_whether_it_is_locked_is_not_opened() {
        try_all(async {
            for (version, name) in [
                (PLASMA, "NoReply"),
                (PLASMA, "UnknownMethod"),
                (PLASMA, "AccessDenied"),
                ("51.2", "NoReply"),
                ("51.2", "AccessDenied"),
                ("50.1", "NoReply"),
            ] {
                let error: &str = Box::leak(format!("org.freedesktop.DBus.Error.{name}").into());
                let (_desk, portal) = desk(version, |w| (w.locked, w.error) = (None, error)).await;
                assert!(portal.is_err(), "{version} {name}");
            }
            for version in [PLASMA, "51.2"] {
                let (_desk, portal) = desk(version, |w| w.silent = "GetActive").await;
                assert_eq!(portal.err().expect("silence").text, SILENT);
            }
        });
    }

    #[test]
    fn a_lock_brings_the_input_home() {
        try_all(async {
            let (_desk, portal) = desk(PLASMA, |w| w.locked = Some(true)).await;
            assert!(portal.expect("a session").expect("KDE").is_locked());

            // GNOME up to 51 ends the session, too, but that comes later.
            for version in [PLASMA, "51.2", "50.1"] {
                let (desk, mut portal) = ready(version).await;
                assert!(!portal.is_locked());
                takes(&desk, &mut portal, 1).await;
                // Not everybody may say so.
                desk.locks(":1.9", true).await;
                desk.locks(":1.3", false).await;
                // Read after the two above, so nothing came of them.
                desk.says("Activated", 1, (1920.0, 300.0)).await;
                assert_eq!(soon(portal.next()).await, Ok(Told::Begin(Edge::Right)));
                assert!(!portal.is_locked());
                desk.locks(":1.3", true).await;
                assert_eq!(soon(portal.next()).await, Ok(Told::Lost));
                assert_eq!(soon(portal.next()).await, Ok(Told::Home));
                assert!(portal.is_locked());
                let place = if version == PLASMA {
                    STAYS
                } else {
                    (1919.0, 300.0)
                };
                assert_eq!(desk.given_back(), Some(place));
                desk.locks(":1.3", false).await;
                let unlocked = async {
                    while portal.is_locked() {
                        assert!(timeout(ms(1), portal.next()).await.is_err());
                    }
                };
                soon(unlocked).await;
                takes(&desk, &mut portal, 2).await;
            }
        });
    }

    #[test]
    fn the_pointer_slides_along_the_edge_while_the_desktop_holds_it() {
        try_all(async {
            let (desk, mut portal) = ready("50.1").await;
            desk.says("Activated", 1, (1920.0, 300.0)).await;
            assert_eq!(soon(portal.next()).await, Ok(Told::Begin(Edge::Right)));
            for (dy, corner, home) in [
                (-200.0, false, 100.0),
                (-20.0, false, 80.0),
                (-0.5, true, 79.5),
                (-500.0, true, 0.0),
                (5000.0, false, 1079.0),
            ] {
                portal.slides(-7.0, dy);
                assert_eq!(portal.in_corner(), corner, "{home}");
                assert_eq!(portal.place(), Some(f64::floor(home) / 1079.0));
            }
            portal.release(1.0);
            assert_eq!(given(&desk, &mut portal, 1).await, (1919.0, 1079.0));
            // Nothing is held any more.
            portal.slides(0.0, -5000.0);
            assert!(!portal.in_corner());
        });
    }

    /// Where the input of this capture was given back.
    async fn given(desk: &Desk, portal: &mut Portal, id: u32) -> (f64, f64) {
        let given = async {
            loop {
                if let Some((last, at)) = desk.world.borrow().given_back.last()
                    && *last == id
                {
                    return *at;
                }
                let _ = timeout(ms(1), portal.next()).await;
            }
        };
        soon(given).await
    }

    /// A move that GNOME made itself comes as the first motion, see [`Desk::sends`].
    #[test]
    fn only_the_first_motion_of_gnome_does_not_count() {
        try_all(async {
            let real = Input::Motion { dx: 4.0, dy: 7.0 };
            for (version, home) in [("51.2", (1919.0, 321.0)), (PLASMA, (1919.0, 307.0))] {
                let (desk, mut portal) = ready(version).await;
                for id in 1..4 {
                    desk.says("Activated", id, (1920.0, 300.0)).await;
                    desk.sends(Some(id), &[real, real]);
                    // The same one starts again.
                    desk.sends(Some(id), &[real]);
                    assert_eq!(soon(portal.next()).await, Ok(Told::Begin(Edge::Right)));
                    for _ in 0..3 {
                        assert_eq!(soon(portal.next()).await, Ok(Told::Input(real)));
                        portal.slides(4.0, 7.0);
                    }
                    portal.release(1.0);
                    assert_eq!(given(&desk, &mut portal, id).await, home);
                }
            }
        });
    }

    #[test]
    fn whatever_the_desktop_says_the_pointer_comes_home_on_the_screen() {
        try_all(async {
            for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
                let (desk, portal) = desk("51.2", |_| ()).await;
                let mut portal = portal.expect("a session").expect("GNOME");
                portal.watch(vec![edge]);
                desk.settles(&mut portal).await;
                for (id, at, (x, y)) in [
                    (1, (f64::NAN, f64::NAN), (0.0, 0.0)),
                    (2, (f64::INFINITY, -1e300), (1919.0, 0.0)),
                    (3, (-1e300, f64::INFINITY), (0.0, 1079.0)),
                    (4, (300.0, 500.0), (300.0, 500.0)),
                ] {
                    desk.says("Activated", id, at).await;
                    assert_eq!(soon(portal.next()).await, Ok(Told::Begin(edge)));
                    portal.release(1.0);
                    let home = match edge {
                        Edge::Left => (1.0, y),
                        Edge::Right => (1919.0, y),
                        Edge::Top => (x, 1.0),
                        Edge::Bottom => (x, 1079.0),
                    };
                    let given = given(&desk, &mut portal, id).await;
                    assert_eq!(given, home, "{edge:?} {at:?}");
                }
            }
        });
    }

    #[test]
    fn no_step_is_further_than_a_hand_gets() {
        try_all(async {
            let (desk, mut portal) = ready("51.2").await;
            let motion = |dx, dy| Input::Motion { dx, dy };
            let axis = ScrollAxis::Vertical;
            let scroll = |value| Input::Event(EventKind::ScrollSmooth { axis, value });
            desk.says("Activated", 1, (1920.0, 300.0)).await;
            assert_eq!(soon(portal.next()).await, Ok(Told::Begin(Edge::Right)));
            for (sent, told) in [
                (motion(f64::NAN, 7.0), motion(0.0, 7.0)),
                (motion(3e38, -3e38), motion(1e5, -1e5)),
                (scroll(-3e38), scroll(-1e5)),
                (scroll(3.0), scroll(3.0)),
            ] {
                desk.sends(Some(1), &[sent]);
                assert_eq!(soon(portal.next()).await, Ok(Told::Input(told)));
            }
        });
    }

    /// Up to a motion beyond the edge, and beyond the end of its stretch.
    #[test]
    fn kde_names_a_place_beyond_a_screen_and_it_comes_home_on_this_one() {
        try_all(async {
            let staggered = [(1280, 720, 0, 0), (1280, 720, 1280, 400)];
            let below = [(1280, 720, 0, 0), (1360, 720, 0, 720)];
            for (zones, at, by, inside, home) in [
                (
                    staggered,
                    (2661.0, 395.0),
                    Some(-10.0),
                    1.0,
                    (2559.0, 405.0),
                ),
                (staggered, (1283.0, 412.0), Some(20.0), 1.0, (1279.0, 392.0)),
                (staggered, (2661.0, 395.0), None, 200.0, (2360.0, 400.0)),
                (below, (1379.0, 725.0), Some(10.0), 1.0, (1279.0, 715.0)),
                (below, (1379.0, 715.0), Some(-10.0), 1.0, (1359.0, 725.0)),
            ] {
                for edge in [Edge::Right, Edge::Bottom] {
                    // The same on its side.
                    let turned = |(a, b)| if edge == Edge::Right { (a, b) } else { (b, a) };
                    let zones = zones.map(|(width, height, x, y)| {
                        let ((width, height), (x, y)) = (turned((width, height)), turned((x, y)));
                        (width as u32, height as u32, x, y)
                    });
                    let (desk, portal) = desk(PLASMA, |w| w.zones = zones.into()).await;
                    let mut portal = portal.expect("a session").expect("KDE");
                    portal.watch(vec![edge]);
                    desk.settles(&mut portal).await;
                    let flip = |(a, b)| if edge == Edge::Right { (a, b) } else { (b, a) };
                    desk.says("Activated", 1, flip(at)).await;
                    let begins = async { while portal.next().await != Ok(Told::Begin(edge)) {} };
                    soon(begins).await;
                    if let Some(by) = by {
                        let (dx, dy) = flip((90.0, by));
                        portal.slides(dx, dy);
                    }
                    portal.release(inside);
                    assert_eq!(given(&desk, &mut portal, 1).await, flip(home), "{at:?}");
                }
            }
        });
    }

    #[test]
    fn kde_names_a_place_beyond_the_edge() {
        try_all(async {
            // The second screen stands lower.
            let zones = vec![(1280, 720, 0, 0), (1280, 720, 1280, 400)];
            let (desk, portal) = desk(PLASMA, |world| world.zones = zones).await;
            let mut portal = portal.expect("a session").expect("a desktop");
            portal.watch(vec![Edge::Right]);
            desk.settles(&mut portal).await;
            for (id, at, corner, slid) in [
                (1, (1378.0, 12.0), true, false),
                (2, (1283.0, 90.0), false, true),
                (3, (2661.0, 412.0), true, true),
                (4, (2563.0, 500.0), false, false),
            ] {
                // Of two motions up by 11 the first one is in the place already, and it is one too far.
                desk.says("Activated", id, at).await;
                let begins = async { while portal.next().await != Ok(Told::Begin(Edge::Right)) {} };
                soon(begins).await;
                assert_eq!(portal.in_corner(), corner, "{at:?}");
                portal.slides(0.0, -11.0);
                portal.slides(0.0, -22.0);
                assert_eq!(portal.in_corner(), corner || slid, "{at:?}");
                portal.release(1.0);
                let (last, top) = match at.0 > 2000.0 {
                    true => (2559.0, 400.0),
                    false => (1279.0, 0.0),
                };
                let (x, y) = (last, f64::max(at.1 - 11.0, top));
                assert_eq!(given(&desk, &mut portal, id).await, (x, y));
            }
            // Without a motion. What was dragged has to be let go inside, and who comes home does so at a height of its own.
            for (id, inside, home, place) in [
                (5, 1.0, None, STAYS),
                (6, 200.0, None, (1080.0, 100.0)),
                (7, 1.0, Some(0.0), (1279.0, 0.0)),
            ] {
                desk.says("Activated", id, (1378.0, 100.0)).await;
                let begins = async { while portal.next().await != Ok(Told::Begin(Edge::Right)) {} };
                soon(begins).await;
                if let Some(position) = home {
                    portal.come_home_at(Edge::Right, position);
                }
                portal.release(inside);
                assert_eq!(given(&desk, &mut portal, id).await, place);
            }
        });
    }

    #[test]
    fn an_edge_that_the_desktop_does_not_name_is_the_nearest_one() {
        try_all(async {
            let (desk, portal) = desk(PLASMA, |w| w.barrier = 0).await;
            let mut portal = portal.expect("a session").expect("KDE");
            portal.watch(vec![Edge::Left, Edge::Right, Edge::Top, Edge::Bottom]);
            desk.settles(&mut portal).await;
            let touched = [
                ((1925.0, 300.0), Edge::Right),
                ((-4.0, 300.0), Edge::Left),
                ((900.0, -4.0), Edge::Top),
                ((900.0, 1084.0), Edge::Bottom),
                // In the corners.
                ((1925.0, 0.0), Edge::Right),
                ((1919.0, -4.0), Edge::Top),
                ((-4.0, 1079.0), Edge::Left),
                ((0.0, 1084.0), Edge::Bottom),
            ];
            for (id, (at, edge)) in (1..).zip(touched) {
                desk.says("Activated", id, at).await;
                assert_eq!(soon(portal.next()).await, Ok(Told::Begin(edge)), "{at:?}");
                desk.says("Deactivated", id, at).await;
                assert_eq!(soon(portal.next()).await, Ok(Told::Lost));
                desk.settles(&mut portal).await;
            }
        });
    }

    #[test]
    fn a_question_that_is_dropped_at_each_step_goes_on_and_is_not_asked_twice() {
        try_all(async {
            let (desk, portal) = desk("46.0", |_| ()).await;
            let mut portal = portal.expect("a session").expect("GNOME");
            portal.watch(vec![Edge::Right, Edge::Bottom]);
            let polls = async {
                while portal.step.is_some() || portal.stale {
                    assert!(once(&mut portal).await.is_none());
                    tokio::task::yield_now().await;
                }
            };
            soon(polls).await;
            let steps = ["GetZones", "SetPointerBarriers", "Enable"];
            assert!(
                desk.world
                    .borrow()
                    .asked
                    .ends_with(&steps.map(String::from))
            );
            let lines = [(1, (1920, 0, 1920, 1079)), (2, (0, 1080, 1919, 1080))];
            assert_eq!(desk.world.borrow().barriers, lines);
        });
    }

    #[test]
    fn it_begins_at_an_edge_and_gives_back_inside_of_it() {
        try_all(async {
            let (desk, mut portal) = ready("50.1").await;
            for (id, inside, x) in [(1, 1.0, 1919.0), (2, 200.0, 1720.0)] {
                takes(&desk, &mut portal, id).await;
                portal.release(inside);
                assert_eq!(desk.settles(&mut portal).await, 1);
                let given_back = desk.world.borrow().given_back.last().copied();
                assert_eq!(given_back, Some((id, (x, 300.0))));
            }
        });
    }

    #[test]
    fn input_that_comes_before_the_word_of_the_portal_is_not_lost() {
        try_all(async {
            let (desk, mut portal) = ready("50.1").await;
            desk.sends(Some(1), &[motion(4.0), motion(5.0)]);
            let early = async {
                while portal.early.len() < 2 {
                    assert!(timeout(ms(1), portal.next()).await.is_err());
                }
            };
            soon(early).await;
            assert!(portal.is_away());
            desk.says("Activated", 1, (1920.0, 300.0)).await;
            for told in [
                Told::Begin(Edge::Right),
                Told::Input(motion(4.0)),
                Told::Input(motion(5.0)),
            ] {
                assert_eq!(soon(portal.next()).await, Ok(told));
            }
            assert!(portal.silent.is_none());
        });
    }

    #[test]
    fn a_capture_that_is_over_before_the_word_of_the_portal_is_not_waited_for_without_end() {
        try_all(async {
            let (desk, mut portal) = ready("50.1").await;
            desk.sends(Some(1), &[motion(4.0)]);
            desk.stops();
            assert_eq!(soon(portal.next()).await, Err(SILENT.into()));
        });
    }

    #[test]
    fn a_capture_that_new_edges_end_is_over_without_a_word_of_the_portal() {
        try_all(async {
            let (desk, mut portal) = ready("50.1").await;
            portal.watch(vec![Edge::Right, Edge::Left]);
            assert!(once(&mut portal).await.is_none());
            desk.sends(Some(1), &[motion(4.0), button(0)]);
            desk.stops();
            assert_eq!(soon(portal.next()).await, Ok(Told::Input(button(0))));
            assert!(!portal.is_away() && portal.silent.is_none());
            // Or it comes too late.
            desk.says("Activated", 1, (1920.0, 300.0)).await;
            desk.settles(&mut portal).await;
            takes(&desk, &mut portal, 2).await;
            portal.release(1.0);
            assert_eq!(desk.settles(&mut portal).await, 1);

            // Or just before the edges change.
            desk.world.borrow_mut().silent = "GetZones";
            portal.watch(vec![Edge::Right, Edge::Top]);
            assert!(once(&mut portal).await.is_none());
            takes(&desk, &mut portal, 3).await;
            desk.stops();
            assert_eq!(soon(portal.next()).await, Ok(Told::Lost));
            assert!(!portal.is_away() && portal.silent.is_none());
        });
    }

    #[test]
    fn a_release_that_is_read_with_the_giving_back_is_kept_and_motion_is_not() {
        try_all(async {
            let (desk, mut portal) = ready("50.1").await;
            takes(&desk, &mut portal, 1).await;
            portal
                .ready
                .extend([motion(4.0), button(0)].map(Told::Input));
            portal.release(1.0);
            assert_eq!(soon(portal.next()).await, Ok(Told::Input(button(0))));
            // And one that comes a little later.
            desk.sends(None, &[motion(4.0), button(0)]);
            assert_eq!(soon(portal.next()).await, Ok(Told::Input(button(0))));
        });
    }

    #[test]
    fn input_that_the_portal_says_nothing_about_ends_it() {
        try_all(async {
            let (desk, mut portal) = ready("50.1").await;
            desk.sends(Some(1), &[motion(4.0)]);
            assert_eq!(soon(portal.next()).await, Err(SILENT.into()));
        });
    }

    #[test]
    fn a_portal_that_does_not_give_back_is_left_and_gnome_ends_the_session() {
        try_all(async {
            // The last one: GNOME's part stands still, and the portal says that all is well.
            for (silent, refuses) in [("Release", ""), ("", "Release"), ("", "")] {
                let (desk, mut portal) = ready("46.0").await;
                takes(&desk, &mut portal, 1).await;
                {
                    let mut world = desk.world.borrow_mut();
                    (world.silent, world.refuses, world.stuck) = (silent, refuses, true);
                }
                portal.release(1.0);
                assert_eq!(soon(portal.next()).await, Err(STUCK.into()));
                {
                    let mut world = desk.world.borrow_mut();
                    (world.silent, world.refuses) = ("", "Close");
                }
                soon(portal.close()).await;
                until("the input is let go", || desk.world.borrow().let_go).await;
                desk.asked("Close", 1).await;
                desk.asked("GNOME: Close", 1).await;
            }
        });
    }

    #[test]
    fn a_portal_that_is_gone_is_not_waited_for() {
        try_all(async {
            let (_desk, portal) = desk("46.0", |w| w.dead = true).await;
            assert_ne!(portal.err().expect("gone").text, SILENT);

            let (desk, portal) = ready("46.0").await;
            desk.world.borrow_mut().dead = true;
            let start = Instant::now();
            soon(portal.close()).await;
            assert!(start.elapsed() < RELEASE);
            desk.asked("GNOME: Close", 1).await;
        });
    }

    #[test]
    fn a_capture_that_ends_well_asks_only_the_portal() {
        try_all(async {
            for version in ["48.0", "50.1", PLASMA] {
                let (desk, portal) = ready(version).await;
                soon(portal.close()).await;
                desk.asked("Close", 1).await;
                desk.asked("GNOME: Close", 0).await;
                desk.asked("Disable", 0).await;
            }
        });
    }

    #[test]
    fn before_48_a_session_is_turned_off_and_stays_until_the_desktop_ends_it() {
        try_all(async {
            // The last one gets no version of the session, but not because it has ended.
            for (is_away, refuses) in [(false, ""), (true, ""), (false, "Get")] {
                let (desk, mut portal) = ready("46.0").await;
                assert!(portal.stays());
                if is_away {
                    takes(&desk, &mut portal, 1).await;
                }
                desk.world.borrow_mut().refuses = refuses;
                soon(portal.close()).await;
                until("the input is let go", || desk.world.borrow().let_go).await;
                desk.asked("Release", usize::from(is_away)).await;
                desk.asked("Disable", 1).await;
                desk.asked("Get", 2).await;
                // Somebody else says that it has ended.
                let closed = Message::signal(SESSION, "org.freedesktop.portal.Session", "Closed");
                let closed = closed.expect("signal").sender(":1.66").expect("sender");
                let closed = closed.build(&()).expect("signal");
                desk.bus.send(&closed).await.expect("send");
                // It is only off, as a moment before it ends.
                desk.says("Disabled", 0, (0.0, 0.0)).await;
                // It is still there, and what comes is read: 10 MB would not wait anywhere.
                let news = Message::signal(SESSION, "org.example.News", "News").expect("signal");
                let news = news
                    .sender(THEM)
                    .expect("sender")
                    .build(&vec![0_u8; 10_000]);
                let news = news.expect("signal");
                for _ in 0..1000 {
                    soon(desk.bus.send(&news)).await.expect("it is there");
                }
                desk.asked("Close", 0).await;
                desk.asked("GNOME: Close", 0).await;
                assert!(!desk.world.borrow().left);
                desk.ends().await;
                desk.asked("Close", 1).await;
                until("no connection stays", || desk.world.borrow().left).await;
            }
        });
    }

    #[test]
    fn before_48_a_session_that_has_ended_while_it_was_turned_off_is_closed() {
        try_all(async {
            let (desk, portal) = ready("46.0").await;
            {
                let mut world = desk.world.borrow_mut();
                world.refuses = "Get";
                world.error = "org.freedesktop.DBus.Error.UnknownMethod";
            }
            soon(portal.close()).await;
            desk.asked("Close", 1).await;
            until("no connection stays", || desk.world.borrow().left).await;
        });
    }

    #[test]
    fn before_48_a_session_that_stays_goes_with_the_portal() {
        try_all(async {
            let (desk, portal) = ready("46.0").await;
            soon(portal.close()).await;
            desk.asked("Get", 2).await;
            desk.owner(BUS_NAME, PORTAL, THEM, "").await;
            until("no connection stays", || desk.world.borrow().left).await;
            desk.asked("Close", 0).await;
        });
    }

    #[test]
    fn before_48_a_session_that_cannot_stay_is_closed() {
        try_all(async {
            // The edges would still take the pointer.
            let (desk, portal) = ready("46.0").await;
            desk.world.borrow_mut().refuses = "Disable";
            soon(portal.close()).await;
            desk.asked("Close", 1).await;
            // GNOME has ended it already, as at a lock.
            for by_input in [false, true] {
                let (desk, mut portal) = ready("46.0").await;
                if by_input {
                    let mut world = desk.world.borrow_mut();
                    (world.let_go, world.pointer) = (true, None);
                } else {
                    desk.ends().await;
                }
                assert_eq!(soon(portal.next()).await, Ok(Told::Anew));
                soon(portal.close()).await;
                desk.asked("Disable", 0).await;
                desk.asked("Close", 1).await;
            }
        });
    }

    #[test]
    fn before_48_another_keyboard_layout_ends_nothing_and_a_screen_does() {
        try_all(async {
            for version in ["46.0", "49.0"] {
                let (desk, mut portal) = ready(version).await;
                let mut keys = desk.keyboard();
                for _ in 0..3 {
                    keys.remove();
                    keys = desk.keyboard();
                }
                if version == "46.0" {
                    assert!(timeout(ms(50), portal.next()).await.is_err());
                    takes(&desk, &mut portal, 1).await;
                    // The keyboard that is taken has gone, and with it the keys that bring the pointer home.
                    keys.remove();
                    desk.keyboard();
                    assert_eq!(soon(portal.next()).await, Ok(Told::Lost));
                    assert_eq!(desk.settles(&mut portal).await, 1);
                    assert_eq!(desk.given_back(), Some((1919.0, 300.0)));
                    takes(&desk, &mut portal, 2).await;
                    portal.release(1.0);
                    assert_eq!(desk.settles(&mut portal).await, 1);
                    let world = desk.world.borrow();
                    world.pointer.as_ref().expect("a pointer").1.remove();
                    drop(world);
                    desk.flush();
                }
                assert_eq!(soon(portal.next()).await, Ok(Told::Anew));
            }
        });
    }

    #[test]
    fn before_48_a_screen_that_goes_while_the_input_is_away_asks_when_the_mouse_has_moved() {
        try_all(async {
            // What tells of it first.
            for (first, refuses) in [
                ("", ""),
                ("ZonesChanged", "AddUserActiveWatch"),
                ("Disabled", ""),
            ] {
                let (desk, mut portal) = ready("46.0").await;
                desk.world.borrow_mut().refuses = refuses;
                takes(&desk, &mut portal, 1).await;
                if first.is_empty() {
                    let pointer = desk.world.borrow().pointer.clone();
                    pointer.expect("a pointer").1.remove();
                    desk.flush();
                } else {
                    desk.says(first, 0, (0.0, 0.0)).await;
                }
                assert!(timeout(ms(20), portal.next()).await.is_err());
                desk.asked("Disable", 0).await; // Not before GNOME says that it is over.
                let mut sign = Instant::now();
                desk.says("Deactivated", 1, (0.0, 0.0)).await;
                assert_eq!(soon(portal.next()).await, Ok(Told::Lost));
                if refuses.is_empty() {
                    assert!(timeout(ms(50), portal.next()).await.is_err());
                    desk.says("ZonesChanged", 0, (0.0, 0.0)).await;
                    desk.says("Disabled", 0, (0.0, 0.0)).await;
                    portal.watch(vec![Edge::Right, Edge::Left]);
                    desk.moves(THEM, 8).await; // The watch of another program.
                    desk.moves(":1.66", 7).await; // Not from GNOME.
                    assert!(timeout(ms(50), portal.next()).await.is_err());
                    sign = Instant::now();
                    desk.moves(THEM, 7).await;
                }
                assert_eq!(soon(portal.next()).await, Ok(Told::Anew));
                assert!(sign.elapsed() >= MOVES);
                desk.asked("Disable", 1).await;
                portal.close().await;
                // It is off already, and the watch has ended by itself.
                for (name, times) in [
                    ("AddUserActiveWatch", 1),
                    ("RemoveWatch", 0),
                    ("Disable", 1),
                    ("GetZones", 1),
                    ("CreateSession", 1),
                ] {
                    desk.asked(name, times).await;
                }
            }
        });
    }

    #[test]
    fn before_48_the_watch_goes_with_the_session_and_newer_ones_have_none() {
        try_all(async {
            for (version, watches) in [("46.0", 1), ("49.0", 0)] {
                let (desk, mut portal) = ready(version).await;
                takes(&desk, &mut portal, 1).await;
                desk.says("Deactivated", 1, (0.0, 0.0)).await;
                assert_eq!(soon(portal.next()).await, Ok(Told::Lost));
                match watches {
                    0 => assert_eq!(soon(portal.next()).await, Ok(Told::Anew)),
                    _ => assert!(timeout(ms(50), portal.next()).await.is_err()),
                }
                desk.asked("AddUserActiveWatch", watches).await;
                portal.close().await;
                desk.asked("RemoveWatch", watches).await;
            }
        });
    }

    #[test]
    fn before_48_a_lock_ends_the_wait_for_the_mouse() {
        try_all(async {
            let (desk, mut portal) = ready("46.0").await;
            takes(&desk, &mut portal, 1).await;
            desk.says("Deactivated", 1, (0.0, 0.0)).await;
            assert_eq!(soon(portal.next()).await, Ok(Told::Lost));
            assert!(timeout(ms(50), portal.next()).await.is_err());
            desk.asked("AddUserActiveWatch", 1).await;
            desk.ends().await;
            assert_eq!(soon(portal.next()).await, Ok(Told::Anew));
            portal.close().await;
            until("no connection stays", || desk.world.borrow().left).await;
        });
    }

    #[test]
    fn a_portal_that_ends_or_ends_the_session_is_noticed() {
        try_all(async {
            let (desk, mut portal) = ready("50.1").await;
            takes(&desk, &mut portal, 1).await;
            let changed = |from: &'static str, old: &str, new: &str| {
                let signal = Message::signal("/org/freedesktop/DBus", BUS_NAME, "NameOwnerChanged");
                let signal = signal.expect("signal").sender(from).expect("sender");
                signal.build(&(PORTAL, old, new)).expect("signal")
            };
            desk.asked("AddMatch", 2).await; // Of the portal, and of the lock.
            // One that only begins is not one that has ended.
            desk.bus
                .send(&changed(BUS_NAME, "", THEM))
                .await
                .expect("send");
            // And nobody else on the bus speaks for it, or about it.
            desk.bus
                .send(&changed(":1.9", THEM, ""))
                .await
                .expect("send");
            let closed = Message::signal(SESSION, "org.freedesktop.portal.Session", "Closed");
            let closed = closed.expect("signal").sender(":1.9").expect("sender");
            let closed = closed.build(&()).expect("signal");
            desk.bus.send(&closed).await.expect("send");
            portal.release(1.0);
            desk.settles(&mut portal).await;
            takes(&desk, &mut portal, 2).await;
            desk.bus
                .send(&changed(BUS_NAME, THEM, ""))
                .await
                .expect("send");
            let ended = soon(portal.next()).await;
            assert_eq!(ended, Err("the portal of the desktop ended".into()));

            // Where another session begins without a question, it may have been somebody who stopped it.
            for (version, told) in [
                ("50.1", Told::Anew),
                ("51.2", Told::Ended),
                (PLASMA, Told::Anew),
            ] {
                let (desk, mut portal) = ready(version).await;
                desk.ends().await;
                assert_eq!(soon(portal.next()).await, Ok(told));

                let (desk, mut portal) = ready(version).await;
                {
                    let mut world = desk.world.borrow_mut();
                    (world.let_go, world.pointer) = (true, None);
                }
                assert_eq!(soon(portal.next()).await, Ok(told));
            }

            // Unless GNOME's part of the portal ended. The input says first that it ended, and not why.
            for says_end in [false, true] {
                let (desk, mut portal) = ready("51.2").await;
                takes(&desk, &mut portal, 1).await;
                {
                    let mut world = desk.world.borrow_mut();
                    (world.says_end, world.let_go, world.pointer) = (says_end, true, None);
                }
                let noticed = async {
                    while portal.over.is_none() {
                        assert!(timeout(ms(1), portal.next()).await.is_err());
                    }
                };
                soon(noticed).await;
                // The time is not over before the test says so.
                portal.over = portal.over.map(|over| over + ms(60_000));
                desk.owner(BUS_NAME, GNOME, ":1.7", "").await;
                assert_eq!(soon(portal.next()).await, Err(PORTAL_ENDED.into()));
            }
        });
    }

    #[test]
    fn a_desktop_that_only_names_itself_after_gnome_is_left_to_the_layer_shell() {
        try_all(async {
            for name in ["ServiceUnknown", "NameHasNoOwner"] {
                let error: &str = Box::leak(format!("org.freedesktop.DBus.Error.{name}").into());
                let (desk, portal) = desk(PHOSH, |w| w.error = error).await;
                assert!(portal.expect("no error").is_none());
                assert_eq!(
                    desk.times("CreateSession") + desk.times("CreateSession2"),
                    0
                );
            }
            // A GNOME Shell that does not answer is no such desktop.
            let no = "org.freedesktop.DBus.Error.NoReply";
            let (_desk, portal) = desk(PHOSH, |w| w.error = no).await;
            assert!(portal.is_err());
        });
    }

    #[test]
    fn input_that_the_desktop_takes_back_is_lost_but_not_what_we_give_back() {
        try_all(async {
            let (desk, mut portal) = ready("50.1").await;
            takes(&desk, &mut portal, 1).await;
            desk.says("Deactivated", 1, (0.0, 0.0)).await;
            assert_eq!(soon(portal.next()).await, Ok(Told::Lost));
            // After its emergency keys GNOME has no barriers any more.
            desk.settles(&mut portal).await;
            desk.asked("SetPointerBarriers", 2).await;

            takes(&desk, &mut portal, 2).await;
            desk.world.borrow_mut().silent = "Release";
            portal.release(1.0);
            desk.says("Deactivated", 2, (0.0, 0.0)).await;
            // It is home, so it does not matter that the call is never answered.
            assert_eq!(desk.settles(&mut portal).await, 1);
            takes(&desk, &mut portal, 3).await;
        });
    }

    #[test]
    fn the_end_of_an_older_capture_is_not_the_end_of_this_one() {
        try_all(async {
            let (desk, mut portal) = ready("50.1").await;
            takes(&desk, &mut portal, 1).await;
            desk.says("Deactivated", 1, (0.0, 0.0)).await;
            assert_eq!(soon(portal.next()).await, Ok(Told::Lost));
            assert!(!portal.is_away());
            desk.says("Activated", 2, (1920.0, 300.0)).await;
            assert_eq!(soon(portal.next()).await, Ok(Told::Begin(Edge::Right)));
            assert!(portal.is_away());
            desk.stuck(true);
            portal.release(1.0);
            desk.stops();
            desk.sends(Some(2), &[button(0)]);
            assert_eq!(soon(portal.next()).await, Ok(Told::Input(button(0))));
            assert!(portal.is_away(), "not home before GNOME has done it");
            desk.stops();
            assert_eq!(soon(portal.next()).await, Ok(Told::Home));
            assert!(!portal.is_away());
        });
    }

    #[test]
    fn new_screens_get_new_edges_when_the_input_is_home() {
        let test = async |version, create| {
            let (desk, mut portal) = ready(version).await;
            takes(&desk, &mut portal, 1).await;
            desk.world.borrow_mut().zones.push((1280, 720, 1920, 200));
            desk.says("ZonesChanged", 0, (0.0, 0.0)).await;
            let heard = async {
                while !portal.stale {
                    assert!(timeout(ms(1), portal.next()).await.is_err());
                }
            };
            soon(heard).await;
            assert!(timeout(ms(1), portal.next()).await.is_err());
            assert!(portal.step.is_none(), "not while it is ours");
            portal.release(1.0);
            desk.settles(&mut portal).await;
            let lines = [
                (1920, 0, 1920, 199),
                (1920, 920, 1920, 1079),
                (3200, 200, 3200, 919),
            ];
            let barriers: Vec<_> = (1..).zip(lines).collect();
            assert_eq!(desk.world.borrow().barriers, barriers);
            desk.asked(create, 1).await;
            let steps = ["Disable", "GetZones", "SetPointerBarriers", "Enable"];
            assert!(
                desk.world
                    .borrow()
                    .asked
                    .ends_with(&steps.map(String::from))
            );
            // The height counts along the new screens, without a new session.
            desk.world.borrow_mut().barrier = 3;
            desk.says("Activated", 2, (3200.0, 559.0)).await;
            assert_eq!(soon(portal.next()).await, Ok(Told::Begin(Edge::Right)));
            desk.sends(Some(2), &[]);
            assert_eq!(portal.place(), Some(559.0 / 1079.0));
            portal.come_home_at(Edge::Right, 0.5);
            portal.release(1.0);
            desk.settles(&mut portal).await;
            assert_eq!(desk.given_back(), Some((3199.0, 540.0)));
        };
        try_all(async {
            test("50.1", "CreateSession").await;
            test("51.2", "CreateSession2").await;
        });
    }

    #[test]
    fn edges_that_are_refused_count_only_if_the_screens_are_still_the_same() {
        try_all(async {
            let (desk, mut portal) = ready("50.1").await;
            desk.world.borrow_mut().refuses = "GetZones";
            portal.set(false);
            assert_eq!(
                soon(portal.next()).await,
                Err("the desktop refused the edges".into())
            );

            let (desk, mut portal) = ready("50.1").await;
            desk.world.borrow_mut().refuses = "GetZones";
            portal.set(false);
            assert!(once(&mut portal).await.is_none());
            portal.set(false);
            desk.asked("GetZones", 2).await;
            desk.world.borrow_mut().refuses = "";
            desk.settles(&mut portal).await;
            desk.asked("Enable", 2).await;
            desk.says("Disabled", 0, (0.0, 0.0)).await;
            let again = async {
                let asked = |a: &&String| *a == "GetZones";
                while desk.world.borrow().asked.iter().filter(asked).count() < 4 {
                    assert!(timeout(ms(1), portal.next()).await.is_err());
                }
            };
            soon(again).await;
        });
    }

    #[test]
    fn a_step_that_is_not_answered_ends_it() {
        try_all(async {
            let (desk, mut portal) = ready("50.1").await;
            desk.world.borrow_mut().silent = "GetZones";
            portal.set(false);
            assert!(once(&mut portal).await.is_none());
            portal.step.as_mut().expect("a step").3 = Instant::now();
            assert_eq!(soon(portal.next()).await, Err(SILENT.into()));
        });
    }

    #[test]
    fn a_shell_that_does_not_answer_is_not_another_desktop() {
        try_all(async {
            tokio::time::pause();
            let (_desk, portal) = desk("46.0", |w| w.silent = "Get").await;
            assert_eq!(portal.err().expect("silent").why, Some("not_possible"));
        });
    }

    #[test]
    fn nobody_else_answers_for_the_portal_while_it_opens() {
        try_all(async {
            let (desk, portal) = desk("46.0", |w| w.stranger = true).await;
            assert_eq!(portal.expect("open").expect("GNOME").portal, THEM);
            desk.asked("ConnectToEIS", 1).await;
        });
    }

    #[test]
    fn without_a_screen_there_is_no_edge_until_one_comes() {
        try_all(async {
            let (desk, mut portal) = ready("50.1").await;
            let zones = std::mem::take(&mut desk.world.borrow_mut().zones);
            for (zones, disabled) in [(Vec::new(), 1), (zones, 2)] {
                let edges = zones.len();
                desk.world.borrow_mut().zones = zones;
                portal.set(false);
                desk.settles(&mut portal).await;
                desk.asked("Disable", disabled).await;
                assert_eq!(desk.world.borrow().barriers.len(), edges);
            }
        });
    }

    #[test]
    fn each_edge_has_its_barrier_and_its_place() {
        try_all(async {
            let (desk, mut portal) = ready("50.1").await;
            desk.world.borrow_mut().zones = vec![(1920, 1080, 100, 50)];
            portal.watch(vec![Edge::Left, Edge::Right, Edge::Top, Edge::Bottom]);
            desk.settles(&mut portal).await;
            for (id, edge, line, at, back) in [
                (
                    1,
                    Edge::Left,
                    (100, 50, 100, 1129),
                    (100., 300.),
                    (101., 300.),
                ),
                (
                    2,
                    Edge::Right,
                    (2020, 50, 2020, 1129),
                    (2020., 300.),
                    (2019., 300.),
                ),
                (3, Edge::Top, (100, 50, 2019, 50), (500., 50.), (500., 51.)),
                (
                    4,
                    Edge::Bottom,
                    (100, 1130, 2019, 1130),
                    (500., 1130.),
                    (500., 1129.),
                ),
            ] {
                assert_eq!(desk.world.borrow().barriers[id as usize - 1], (id, line));
                desk.world.borrow_mut().barrier = id;
                desk.says("Activated", id, at).await;
                assert_eq!(soon(portal.next()).await, Ok(Told::Begin(edge)));
                desk.sends(Some(id), &[]);
                portal.release(1.0);
                desk.settles(&mut portal).await;
                let given_back = desk.world.borrow().given_back.last().copied();
                assert_eq!(given_back, Some((id, back)), "{edge:?}");
            }
            // A screen at the end of all numbers. Such a line is refused, but nothing breaks.
            desk.world.borrow_mut().zones = vec![(9, 9, i32::MAX - 8, i32::MAX - 8)];
            portal.set(false);
            desk.settles(&mut portal).await;
        });
    }

    /// Two screens, the right one twice as high and lower: together 2000 x 1250.
    #[test]
    fn the_place_counts_along_the_whole_desktop() {
        try_all(async {
            let (desk, mut portal) = ready("50.1").await;
            desk.world.borrow_mut().zones = vec![(1000, 500, 0, 0), (1000, 1000, 1000, 250)];
            portal.watch(vec![Edge::Left, Edge::Right, Edge::Top, Edge::Bottom]);
            desk.settles(&mut portal).await;
            assert_eq!(portal.place(), None);
            portal.come_home_at(Edge::Left, 0.5);
            // Each edge has two barriers, one on each screen.
            for (id, edge, at, place, home, back) in [
                (1, Edge::Left, (-0.2, 124.9), 124. / 1249., 0.0, (1., 0.)),
                (2, Edge::Left, (999.6, 1249.9), 1.0, 1.0, (1001., 1249.)),
                (
                    3,
                    Edge::Right,
                    (1000.3, 100.0),
                    100. / 1249.,
                    1.0,
                    (1999., 1249.),
                ),
                (
                    4,
                    Edge::Right,
                    (2000.7, 250.0),
                    250. / 1249.,
                    0.0,
                    (999., 0.),
                ),
                (
                    5,
                    Edge::Top,
                    (500.5, -1.0),
                    500. / 1999.,
                    1.0,
                    (1999., 251.),
                ),
                (7, Edge::Bottom, (0.0, 500.0), 0.0, 0.25, (500., 499.)),
            ] {
                desk.world.borrow_mut().barrier = id;
                desk.says("Activated", id, at).await;
                assert_eq!(soon(portal.next()).await, Ok(Told::Begin(edge)));
                desk.sends(Some(id), &[]);
                assert_eq!(portal.place(), Some(place), "{id}");
                portal.come_home_at(edge, home);
                portal.release(1.0);
                assert_eq!(portal.place(), None);
                desk.settles(&mut portal).await;
                assert_eq!(desk.given_back(), Some(back), "{id}");
            }
        });
    }

    /// Two screens, the right one with a scale of 200 %. In a layout of real pixels GNOME makes the steps larger there.
    #[test]
    fn the_scale_is_that_of_the_screen_that_the_pointer_leaves() {
        let screens = || vec![(0, 0, 1.0), (1000, 250, 2.0)];
        for (layout, left, right) in [
            (Some((2, screens())), 1.0, 2.0),
            (Some((1, screens())), 1.0, 1.0),
            (
                Some((2, vec![(0, 0, f64::NAN), (1000, 250, 99.0)])),
                1.0,
                5.0,
            ),
            (None, 1.0, 1.0),
        ] {
            try_all(async move {
                let (desk, portal) = desk("46.0", |world| {
                    world.zones = vec![(1000, 500, 0, 0), (1000, 1000, 1000, 250)];
                    world.layout = layout;
                })
                .await;
                let mut portal = portal.expect("opens").expect("a portal");
                portal.watch(vec![Edge::Left, Edge::Right]);
                desk.settles(&mut portal).await;
                assert_eq!(portal.scale().to_bits(), 1_f64.to_bits(), "at home");
                for (id, at, scale) in [(1, (0.0, 100.0), left), (2, (2000.0, 600.0), right)] {
                    desk.world.borrow_mut().barrier = 0;
                    desk.says("Activated", id, at).await;
                    assert!(matches!(soon(portal.next()).await, Ok(Told::Begin(_))));
                    assert_eq!(portal.scale().to_bits(), f64::to_bits(scale), "{at:?}");
                    desk.sends(Some(id), &[]);
                    portal.release(1.0);
                    desk.settles(&mut portal).await;
                }
            });
        }
    }

    #[test]
    fn a_scale_that_changes_counts_from_the_next_crossing_on() {
        try_all(async {
            let (desk, mut portal) = ready_at("50.1", Some(2.0)).await;
            for (id, scale) in [(1, 2.0), (2, 3.0)] {
                takes(&desk, &mut portal, id).await;
                assert_eq!(portal.scale().to_bits(), f64::to_bits(scale), "{id}");
                portal.release(1.0);
                desk.settles(&mut portal).await;
                desk.world.borrow_mut().layout = Some((2, vec![(0, 0, 3.0)]));
                let asked = portal.scales_asked;
                desk.says("ZonesChanged", 0, (0.0, 0.0)).await;
                let asks_again = async {
                    while portal.scales_asked == asked {
                        assert!(timeout(ms(1), portal.next()).await.is_err());
                    }
                };
                soon(asks_again).await;
                desk.settles(&mut portal).await;
            }
        });
    }

    #[test]
    fn all_input_arrives_as_it_was() {
        try_all(async {
            let (desk, mut portal) = ready("50.1").await;
            takes(&desk, &mut portal, 1).await;
            use ScrollAxis::{Horizontal, Vertical};
            let key = |pressed| Input::key(30, pressed).expect("a key");
            let axis = |axis, value| Input::Event(EventKind::ScrollSmooth { axis, value });
            let wheel = |axis, v120| Input::Event(EventKind::Scroll { axis, v120 });
            let (dx, dy) = (3.0, -5.0);
            let events = [
                Input::Motion { dx, dy },
                button(1),
                button(0),
                axis(Vertical, 10.0),
                axis(Horizontal, -7.0),
                wheel(Vertical, 120),
                wheel(Horizontal, -120),
                key(true),
                key(false),
            ];
            desk.sends(None, &events);
            for event in events {
                assert_eq!(soon(portal.next()).await, Ok(Told::Input(event)));
            }
        });
    }

    #[test]
    fn before_50_other_edges_need_a_new_session_but_fewer_do_not() {
        try_all(async {
            let (desk, mut portal) = ready("49.0").await;
            portal.watch(Vec::new());
            portal.watch(vec![Edge::Right]);
            assert!(timeout(ms(1), portal.next()).await.is_err());
            portal.watch(vec![Edge::Right, Edge::Left]);
            assert_eq!(soon(portal.next()).await, Ok(Told::Anew));
            desk.says("ZonesChanged", 0, (0.0, 0.0)).await;
            assert_eq!(soon(portal.next()).await, Ok(Told::Anew));
            // The emergency keys, which leave no barriers.
            takes(&desk, &mut portal, 1).await;
            desk.says("Deactivated", 1, (0.0, 0.0)).await;
            assert_eq!(soon(portal.next()).await, Ok(Told::Lost));
            assert_eq!(soon(portal.next()).await, Ok(Told::Anew));
            {
                let world = desk.world.borrow();
                let (context, device) = world.pointer.as_ref().expect("a pointer");
                device.remove();
                context.flush().expect("flush");
            }
            assert_eq!(soon(portal.next()).await, Ok(Told::Anew));
            desk.asked("GetZones", 1).await;
        });
    }
}
