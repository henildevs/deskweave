// SPDX-License-Identifier: GPL-3.0-only

//! See the other screen (`docs/plan/11-screen.md`): who asks, who answers, and the sign while somebody looks. One session
//! at a time, in one direction. The picture itself is the work of another program, tied to this one by a line.

mod lock;
mod media;
pub mod start;
#[cfg(test)]
mod tests;

use std::cell::{OnceCell, RefCell};
use std::net::UdpSocket;
use std::rc::Rc;
use std::time::Duration;

use deskweave_core::clock::Clock;
use deskweave_core::ipc::{ErrorCode, ScreenEnd, ScreenNow, ScreenStatus};
use deskweave_core::name;
use deskweave_core::screen_line::{ENDS, FromMedia, LOST, NOES, ToMedia, VERSION, is_base64};
use log::{debug, info};
use serde_json::Value;
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::changes::{self, Changes};
use crate::devices::{Registry, ScreenEvent};
use crate::features::{self, Refusal};
use crate::few::FewMap;
use crate::json::json;
use crate::packet::{
    self, PAYLOAD_PORT_MAX, PAYLOAD_PORT_MIN, Packet, TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW,
};
use crate::saving::Saving;
use crate::task::{self, Boxed};
pub use lock::locked;
use media::Media;
use start::{NotThere, Role, Started};

/// "asking" comes at once, so without it nobody is there.
const ANSWERS: Duration = Duration::from_secs(5);
/// The app may start first.
const APP_OPENS: Duration = Duration::from_secs(10);
/// Somebody has to read and decide.
const QUESTION: Duration = Duration::from_secs(30);
/// A press that was meant for what stood there before does not count.
const TOO_EARLY: Duration = Duration::from_millis(500);
/// The program names its key.
const STARTS: Duration = Duration::from_secs(5);
/// The two programs find each other.
const CONNECTS: Duration = Duration::from_secs(10);
/// The desktop or macOS asks, too, and somebody has to look for the answer.
const DESKTOP: Duration = Duration::from_secs(60);
/// Then the first picture comes, or the desktop asks.
const FIRST_PICTURE: Duration = Duration::from_secs(15);
/// All of the above at the other computer, before its yes.
const WAITS: Duration = Duration::from_secs(50);
/// After a no or a stop the next question waits so long, and each time twice as long, up to an hour.
const AFTER_NO: Duration = Duration::from_secs(60);
const LONGEST_REST: Duration = Duration::from_secs(3600);
/// After a question that ended by itself. Who asks can do that, too, so many of them have to stop as well.
const AFTER_END: Duration = Duration::from_secs(5);
/// Nobody said no, so whoever was away is asked again soon.
const LONGEST_AFTER_END: Duration = Duration::from_secs(300);
/// Nothing is started so long after this screen was locked: with "Always" the other computer needs nobody to ask again.
const AFTER_LOCK: Duration = Duration::from_secs(2);
/// With "Always" each start costs the other computer so long, however it ends.
const A_START: Duration = Duration::from_secs(20);
/// So much of it may be open when the next one begins. So three can begin at once.
const OPEN_STARTS: Duration = Duration::from_secs(40);
/// The sign stands at least so long, from the first picture on.
const SIGN: Duration = Duration::from_secs(5);
/// Both a key of P-256 with its frame and one for the curves of tomorrow fit.
const MAX_KEY: usize = 200;
/// The program for `Role::Show` or `Role::View` does not start.
const NOTHING_COMES: [&str; 2] = ["nothing_to_show", "no_view"];

/// What the service has to do here for a session.
pub trait Desk {
    fn app_is_open(&self) -> bool;
    fn icon_is_shown(&self) -> bool;
    /// Or brings it to the front.
    fn open_app(&self);
    /// While it holds, no other computer uses this one. Done when that counts.
    fn hold_mouse(&self, on: bool) -> Boxed<()>;
    /// Done when this computer is locked.
    fn locked(&self) -> Boxed<()>;
}

/// [`start::start`], or what a test puts there.
pub type Start = Box<dyn Fn(Role, UdpSocket) -> Result<Started, NotThere>>;

pub enum Answer {
    Once,
    Always,
    No,
}

/// What the app gives for the view that opens here.
pub struct View {
    pub scale: f64,
    pub dark: bool,
    /// Only the program looks into them.
    pub words: Value,
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    /// We ask. Nothing came back yet.
    Asked,
    /// Somebody there has to answer.
    Waits,
    /// It may always look, but without a sign it does not begin.
    NoSign,
    /// `shown`: since when people see it.
    Question { shown: Option<Instant> },
    /// The program starts.
    Starts,
    /// The two programs look for each other.
    Connects,
    /// They are connected. `asks`: the desktop. `drawn`: there was a picture.
    On { asks: bool, drawn: bool },
    /// It is over, but the program is not gone.
    Ends,
}

struct Session {
    /// Given by who looks, so two computers can give the same one.
    number: u64,
    /// Ours alone.
    own: u64,
    device: String,
    /// The other one sees this screen, or wants to.
    shows: bool,
    /// Its link when it began. With another one it is over.
    link: Option<u64>,
    stage: Stage,
    /// Until then the next thing has to happen.
    limit: Option<Instant>,
    /// No other computer uses this one, so none can answer.
    held: bool,
    always: bool,
    /// The highest version that both know.
    version: u32,
    /// It was allowed here, and the sign stands.
    seen: bool,
    /// The desktop asked the person here, too.
    was_asked: bool,
    /// Then it began, in seconds.
    began: i64,
    /// The same on a clock that nobody sets.
    runs_since: Instant,
    /// The other one has got a picture, or that the screen is off.
    has_shown: bool,
    /// The same on the clock here.
    since: Option<String>,
    /// Its name, from then on.
    name: Option<String>,
    /// So many screens the other one can choose from, if that is more than one.
    screens: Option<u8>,
    /// Stopped or removed by somebody here: a late word of the program does not bring the sign back.
    is_known: bool,
    view: Option<View>,
    /// The port and the key of the other program.
    other: Option<(u16, String)>,
    port: u16,
    media: Option<Media>,
}

/// So long nobody is asked again.
struct Rest {
    until: Instant,
    time: Duration,
    /// "no", "stopped", "permission", "no_answer" or "closed".
    why: &'static str,
}

#[derive(Default)]
struct State {
    now: Option<Session>,
    last: Option<ScreenEnd>,
    /// Who has just seen this screen, and until when that is said. Apart from `now`, so that it can look again.
    sign: Option<(ScreenNow, Instant)>,
    /// The number of our newest attempt.
    number: u64,
    /// The newest [`Session::own`].
    own: u64,
    /// The newest attempt of each device on its link.
    heard: FewMap<String, u64>,
    rests: FewMap<String, Rest>,
    /// Until when the starts with "Always" of each device cost.
    starts: FewMap<String, Instant>,
    /// When the program last said that this screen is locked.
    locked: Option<Instant>,
    /// Of the newest program.
    program: Option<JoinHandle<()>>,
    /// The service stops, and begins nothing.
    stops: bool,
}

pub struct Screen {
    registry: Rc<RefCell<Registry>>,
    changes: Changes,
    start: Start,
    desk: OnceCell<Box<dyn Desk>>,
    state: RefCell<State>,
    /// The limit or the sign may be another one now.
    again: Notify,
    events: RefCell<Option<UnboundedReceiver<ScreenEvent>>>,
}

fn refuse(why: &'static str, text: &str) -> Refusal {
    Refusal(ErrorCode::BadState, text.to_owned(), Some(why))
}

fn after(time: Duration) -> Option<Instant> {
    Some(Instant::now() + time)
}

/// Whole seconds, unless nothing is left.
fn seconds(left: Duration) -> Option<u64> {
    (!left.is_zero()).then_some((left + Duration::from_millis(999)).as_secs())
}

/// What the other computer or the program says, if we know it.
fn known(why: &str) -> &'static str {
    let all = NOES.into_iter().chain(ENDS);
    all.into_iter()
        .find(|name| *name == why)
        .unwrap_or("broken")
}

/// The app has a sentence for each word of these lists, and for no other one.
fn is_listed(why: &str) -> bool {
    NOES.iter()
        .chain(&ENDS)
        .chain(&LOST)
        .any(|name| *name == why)
}

fn link_id(registry: &Registry, device: &str) -> Option<u64> {
    let device = registry.devices.get(device)?;
    device.link.as_ref().map(|link| link.id)
}

/// The first free port of those that the firewall lets in for files.
fn open_socket(registry: &Registry, session: &Session) -> Option<(UdpSocket, u16)> {
    let mut ours = registry.link_for(&session.device, session.says())?.ours;
    let mut ports = PAYLOAD_PORT_MIN..=PAYLOAD_PORT_MAX;
    ports.find_map(|port| {
        ours.set_port(port);
        Some((UdpSocket::bind(ours).ok()?, port))
    })
}

impl Session {
    /// What stays of it when it is over: somebody here has to see it.
    fn sign(&self) -> ScreenNow {
        ScreenNow {
            number: self.number,
            device: self.device.clone(),
            shows: true,
            stage: "ends".to_owned(),
            seen: true,
            name: self.name.clone(),
            since: self.since.clone(),
            screens: self.screens,
            leave_open: false,
        }
    }

    fn new(number: u64, device: &str, shows: bool, stage: Stage, limit: Duration) -> Self {
        Self {
            number,
            own: 0,
            device: device.to_owned(),
            shows,
            link: None,
            stage,
            limit: after(limit),
            held: false,
            always: false,
            version: VERSION,
            seen: false,
            was_asked: false,
            began: 0,
            runs_since: Instant::now(),
            has_shown: false,
            since: None,
            name: None,
            screens: None,
            is_known: false,
            view: None,
            other: None,
            port: 0,
            media: None,
        }
    }

    fn go(&mut self, stage: Stage, limit: Option<Duration>) {
        self.stage = stage;
        self.limit = limit.and_then(after);
    }

    /// Its program may say from how many screens. Also when it has just ended: the sign stands a little longer.
    fn may_choose(&self, own: u64) -> bool {
        self.own == own && self.shows && matches!(self.stage, Stage::On { .. } | Stage::Ends)
    }

    /// The type of what we send in it.
    fn says(&self) -> &'static str {
        if self.shows {
            TYPE_SCREEN_SHOW
        } else {
            TYPE_SCREEN_LOOK
        }
    }

    /// Whether what the desktop gives for the next time is saved: before the first picture, and also when the look is over, as
    /// the old one may be worth nothing then. After a "Stop" there is no "Always" to which it could belong.
    fn may_renew(&self) -> bool {
        let (asks, drawn) = (false, false);
        let is_time = self.stage == Stage::On { asks, drawn } || self.stage == Stage::Ends;
        self.shows && self.always && is_time
    }

    /// Before our yes, or theirs.
    fn is_asked(&self) -> bool {
        matches!(
            self.stage,
            Stage::Asked | Stage::Waits | Stage::NoSign | Stage::Question { .. } | Stage::Starts
        )
    }

    fn tell(&self, message: ToMedia) {
        if let Some(media) = &self.media {
            media.tell(message);
        }
    }
}

impl State {
    /// The session of this number with this device, unless it is over.
    fn session(&mut self, device: &str, number: u64, shows: bool) -> Option<&mut Session> {
        let now = self.now.as_mut();
        now.filter(|s| {
            s.device == device && s.number == number && s.shows == shows && s.stage != Stage::Ends
        })
    }

    fn begin(&mut self, mut session: Session) {
        self.own += 1;
        session.own = self.own;
        (self.now, self.last) = (Some(session), None);
    }

    /// The seconds until this device may ask again.
    fn rests(&self, device: &str) -> Option<u64> {
        seconds(self.rests.get(device)?.until - Instant::now())
    }

    /// The seconds until this device may begin again with "Always".
    fn starts_again(&self, device: &str) -> Option<u64> {
        let open = *self.starts.get(device)? - Instant::now();
        seconds(open.saturating_sub(OPEN_STARTS))
    }

    /// It begins with "Always".
    fn count_start(&mut self, device: String) {
        let now = Instant::now();
        self.starts.retain(|_, until| *until > now);
        let until = self.starts.get_or_insert_with(device, || now);
        // Also when an answer comes in between: nobody waits longer than one start costs.
        *until = (*until + A_START).min(now + OPEN_STARTS + A_START);
    }

    fn rest(&mut self, device: &str, why: &str) {
        let (why, least, longest) = match why {
            "no" => ("no", AFTER_NO, LONGEST_REST),
            "stopped" => ("stopped", AFTER_NO, LONGEST_REST),
            "permission" => ("permission", AFTER_NO, LONGEST_REST),
            "no_answer" => ("no_answer", AFTER_NO, LONGEST_AFTER_END),
            // Most often who asked has closed it, so nobody here is blamed.
            _ => ("closed", AFTER_END, LONGEST_AFTER_END),
        };
        let now = Instant::now();
        let before = self.rests.get(device);
        let before = before.filter(|rest| now < rest.until + LONGEST_REST);
        let (time, why) = match before {
            None => (least, why),
            // Two presses are one no.
            Some(rest) if rest.until > now && rest.time >= least => (rest.time, rest.why),
            Some(rest) => match (rest.time * 2).clamp(least, longest) {
                time if time > rest.time => (time, why),
                // What ends in another way does not shorten the wait after a no.
                _ => (rest.time, rest.why),
            },
        };
        let until = now + time;
        self.rests
            .insert(device.to_owned(), Rest { until, time, why });
    }
}

impl Screen {
    pub fn new(registry: &Rc<RefCell<Registry>>, start: Start) -> Rc<Self> {
        let (tx, events) = unbounded_channel();
        registry.borrow_mut().set_screen_tx(tx);
        let changes = registry.borrow().changes.clone();
        Rc::new(Self {
            registry: Rc::clone(registry),
            changes,
            start,
            desk: OnceCell::new(),
            state: RefCell::default(),
            again: Notify::new(),
            events: RefCell::new(Some(events)),
        })
    }

    pub fn run(self: &Rc<Self>, desk: Box<dyn Desk>) {
        let _ = self.desk.set(desk);
        let Some(mut events) = self.events.take() else {
            return;
        };
        let screen = Rc::clone(self);
        task::spawn(async move {
            let mut lock = None;
            loop {
                let (limit, looks) = {
                    let state = screen.state.borrow();
                    let now = state.now.as_ref();
                    let sign = state.sign.as_ref().map(|(_, until)| *until);
                    let limits = now.and_then(|s| s.limit).into_iter().chain(sign);
                    let looks = now.is_some_and(|s| !s.shows && s.stage != Stage::Ends);
                    (limits.min(), looks)
                };
                // Nobody sees the picture behind a lock.
                lock = looks.then(|| lock.take().unwrap_or_else(|| screen.desk().locked()));
                tokio::select! {
                    event = events.recv() => match event {
                        Some(ScreenEvent::Packet(device, link, packet)) => {
                            screen.on_packet(&device, link, &packet);
                        }
                        Some(ScreenEvent::Link(device)) => screen.on_link(&device),
                        None => return,
                    },
                    () = screen.again.notified() => {}
                    () = task::wait_deadline(limit.map(Instant::into_std)) => screen.on_limit(),
                    () = async { if let Some(lock) = &mut lock { lock.await } }, if looks => {
                        screen.end("locked_home", true);
                    }
                }
                screen.look_at_sign();
            }
        });
    }

    fn desk(&self) -> &dyn Desk {
        &**self.desk.get().expect("it runs")
    }

    /// The app is open or closed, or the icon is seen or not. The app says so, too.
    pub fn sign_changed(&self) {
        self.changed();
    }

    fn changed(&self) {
        self.changes.mark(changes::SCREEN);
        self.again.notify_one();
    }

    pub fn status(&self) -> ScreenStatus {
        let state = self.state.borrow();
        let now = state.now.as_ref().map(|s| ScreenNow {
            number: s.number,
            device: s.device.clone(),
            shows: s.shows,
            stage: match s.stage {
                Stage::Asked => "asked",
                Stage::Waits => "waits",
                Stage::Question { .. } if s.held => "question",
                Stage::On { drawn: true, .. } => "on",
                // It can still end without a picture.
                Stage::NoSign
                | Stage::Question { .. }
                | Stage::Starts
                | Stage::Connects
                | Stage::On { .. } => "starts",
                Stage::Ends => "ends",
            }
            .to_owned(),
            seen: s.seen,
            name: s.name.clone(),
            since: s.since.clone(),
            screens: s.screens,
            leave_open: s.shows && !self.desk().icon_is_shown(),
        });
        let last = state.last.clone();
        let sign = state.sign.as_ref().map(|(sign, _)| sign.clone());
        ScreenStatus { now, last, sign }
    }

    /// Who sees this screen.
    pub fn seen_by(&self) -> Option<ScreenNow> {
        let status = self.status();
        status.now.filter(|now| now.seen).or(status.sign)
    }

    fn send(&self, session: &Session, body: Value) -> bool {
        let packet = Packet::screen(session.says(), session.number, body);
        let registry = self.registry.borrow();
        registry.send_to_peer_if_capable(&session.device, &packet)
    }

    /// This may go on: the right, its link, and what the other one takes are as when it began.
    fn still_may(&self, session: &Session) -> bool {
        let registry = self.registry.borrow();
        let link = registry.link_for(&session.device, session.says());
        link.is_some_and(|link| Some(link.id) == session.link)
    }

    /// This computer wants to see the screen of `device`.
    pub fn ask(&self, device: &str, view: View) -> Result<(), Refusal> {
        {
            let registry = self.registry.borrow();
            let name = registry.shown_name(device).unwrap_or(device);
            // Paused, or locked by the administrator.
            registry.features.check(features::SCREEN_SHOW)?;
            if !registry.allows(device, features::SCREEN_SHOW) {
                let text = format!(
                    "{name} is not asked for its screen. To allow it, type:  \
                     deskweave allow {device} {}",
                    features::SCREEN_SHOW
                );
                return Err(refuse("not_allowed", &text));
            }
            if !registry.has_link(device) {
                return Err(refuse("not_connected", &format!("{name} is not connected")));
            }
            if !registry.peer_accepts_packet(device, TYPE_SCREEN_LOOK) {
                let text = format!("{name} does not allow it, or has an older {}", name!());
                return Err(refuse("not_there", &text));
            }
        }
        let mut state = self.state.borrow_mut();
        if state.now.is_some() || state.stops {
            return Err(refuse("busy", "one screen at a time"));
        }
        state.number += 1;
        let mut session = Session::new(state.number, device, false, Stage::Asked, ANSWERS);
        session.view = Some(view);
        session.link = link_id(&self.registry.borrow(), device);
        if !self.send(&session, json!({ "do": "ask", "version": VERSION })) {
            return Err(refuse("not_connected", "it is not connected any more"));
        }
        state.begin(session);
        drop(state);
        self.changed();
        Ok(())
    }

    fn on_packet(self: &Rc<Self>, device: &str, link: u64, packet: &Packet) {
        if link_id(&self.registry.borrow(), device) != Some(link) {
            return debug!("screen: {device} said it on a link that is gone");
        }
        let Some(number) = packet.body.get("number").and_then(Value::as_u64) else {
            return debug!("screen: a packet without a number from {device}");
        };
        let shows = packet.packet_type == TYPE_SCREEN_LOOK;
        let what = packet.body_str("do").unwrap_or_default();
        if shows && what == "ask" {
            return self.on_ask(device, number, packet);
        }
        let mut state = self.state.borrow_mut();
        let Some(session) = state.session(device, number, shows) else {
            return debug!("screen: {what} from {device} comes too late");
        };
        let field = |name| packet.body.get(name).and_then(Value::as_u64);
        match (what, session.stage) {
            ("asking", Stage::Asked) => {
                let version = field("version").and_then(|v| u32::try_from(v).ok());
                session.version = version.unwrap_or(0).min(VERSION);
                session.go(Stage::Waits, Some(WAITS));
                let is_new_enough = session.version > 0;
                drop(state);
                if !is_new_enough {
                    self.end("version", true);
                }
                self.changed();
            }
            ("yes", Stage::Waits) | ("key", Stage::Connects) if session.other.is_none() => {
                let port = field("port").and_then(|p| u16::try_from(p).ok());
                let key = packet.body_str("key").filter(|key| is_key(key));
                let (Some(port @ 1..), Some(key)) = (port, key) else {
                    drop(state);
                    return self.end("broken", true);
                };
                session.other = Some((port, key.to_owned()));
                if shows {
                    self.name_the_other(session);
                } else {
                    drop(state);
                    self.begin(Role::View);
                }
            }
            ("no" | "end", _) => {
                let why = known(packet.body_str("why").unwrap_or_default());
                let again = field("again").filter(|_| !shows);
                drop(state);
                self.end(why, false);
                if let Some(last) = &mut self.state.borrow_mut().last {
                    last.again = again.map(|s| s.min(LONGEST_REST.as_secs()));
                }
            }
            _ => {
                drop(state);
                self.end("broken", true);
            }
        }
    }

    /// `device` wants to see this screen.
    fn on_ask(self: &Rc<Self>, device: &str, number: u64, packet: &Packet) {
        let version = packet.body.get("version").and_then(Value::as_u64);
        let version = u32::try_from(version.unwrap_or(0)).unwrap_or(VERSION);
        let mut session = Session::new(number, device, true, Stage::NoSign, APP_OPENS);
        session.version = version.min(VERSION);
        session.link = link_id(&self.registry.borrow(), device);
        // The right has gone since then, or it does not take an answer.
        if !self.still_may(&session) {
            return debug!("screen: {device} asks and is gone");
        }
        let no = |why: &str, again: Option<u64>| {
            self.send(&session, json!({ "do": "no", "why": why, "again": again }));
        };
        let mut state = self.state.borrow_mut();
        if number <= state.heard.get(device).copied().unwrap_or(0) {
            return debug!("screen: an old question from {device}");
        }
        state.heard.insert(device.to_owned(), number);
        if state.stops {
            return no("busy", None);
        }
        if (state.locked).is_some_and(|at| at.elapsed() < AFTER_LOCK) {
            return no("locked", None);
        }
        if let Some(now) = &state.now {
            // Both asked at the same moment. The other one decides in the same way.
            if now.stage != Stage::Asked || now.device != device {
                return no("busy", None);
            }
            if *self.registry.borrow().our_id < *device {
                return;
            }
            drop(state);
            self.end("busy", false);
            state = self.state.borrow_mut();
        }
        // One place for the sign: the name that stands there keeps its time.
        if (state.sign.as_ref()).is_some_and(|(sign, _)| sign.device != device) {
            return no("busy", None);
        }
        if let Some(again) = state.rests(device) {
            let why = state.rests.get(device).map_or("no", |rest| rest.why);
            return no(why, Some(again));
        }
        if version == 0 {
            return no("broken", None);
        }
        let always =
            (self.registry.borrow().trust.get(device)).is_some_and(|d| d.always_sees.is_some());
        if let Some(again) = state.starts_again(device).filter(|_| always) {
            return no("closed", Some(again));
        }
        session.always = always;
        if !always {
            session.stage = Stage::Question { shown: None };
        }
        self.send(&session, json!({ "do": "asking", "version": VERSION }));
        let has_sign = self.desk().icon_is_shown() || self.desk().app_is_open();
        let needs_app = !session.always || !has_sign;
        state.begin(session);
        let own = state.own;
        drop(state);
        info!("screen: {device} wants to see this screen");
        if needs_app {
            self.desk().open_app();
        }
        self.hold(own);
        self.changed();
    }

    /// Who asks must not answer itself, so its mouse waits, as that of all others.
    fn hold(self: &Rc<Self>, own: u64) {
        let (screen, holds) = (Rc::clone(self), self.desk().hold_mouse(true));
        task::spawn(async move {
            holds.await;
            if let Some(session) = &mut screen.state.borrow_mut().now
                && session.own == own
            {
                session.held = true;
            }
            screen.changed();
        });
    }

    fn let_go(&self) {
        task::spawn(self.desk().hold_mouse(false));
    }

    /// The question is on the screen.
    pub fn shown(&self, device: &str, number: u64) {
        if let Some(session) = self.state.borrow_mut().session(device, number, true)
            && session.held
            && session.stage == (Stage::Question { shown: None })
        {
            let shown = Some(Instant::now());
            session.go(Stage::Question { shown }, Some(QUESTION));
        }
        self.again.notify_one();
    }

    /// Of a person at this computer. Gives back what is still to be saved.
    pub fn answer(
        self: &Rc<Self>,
        device: &str,
        number: u64,
        answer: &Answer,
    ) -> Result<Option<Saving>, Refusal> {
        {
            let mut state = self.state.borrow_mut();
            let session = state.session(device, number, true);
            // What it rests on may be gone, and that is not heard yet.
            let session = session.filter(|s| self.still_may(s));
            let Some((session, shown)) = session.and_then(|s| match s.stage {
                Stage::Question { shown } => Some((s, shown)),
                _ => None,
            }) else {
                return Err(refuse("over", "nobody asks any more"));
            };
            if shown.is_none_or(|at| at.elapsed() < TOO_EARLY) {
                return Err(refuse("too_early", "the question has just come"));
            }
            session.always = matches!(answer, Answer::Always);
        }
        if matches!(answer, Answer::No) {
            self.end("no", true);
            return Ok(None);
        }
        self.state.borrow_mut().rests.remove(device);
        let mut saving = None;
        if matches!(answer, Answer::Always) {
            saving = self.registry.borrow_mut().trust.set_always(device, true);
            self.changes.mark(changes::DEVICES);
        }
        self.begin(Role::Show);
        Ok(saving)
    }

    /// It is allowed, on both sides for `View`: the program can start.
    fn begin(self: &Rc<Self>, role: Role) {
        let is_started = {
            let mut state = self.state.borrow_mut();
            let always = state.now.as_ref().filter(|s| s.shows && s.always);
            if let Some(device) = always.map(|s| s.device.clone()) {
                state.count_start(device);
            }
            let Some(session) = &mut state.now else {
                return;
            };
            if role == Role::Show {
                let registry = self.registry.borrow();
                session.name = registry.shown_name(&session.device).map(str::to_owned);
                (session.seen, session.began) = (true, packet::now_secs());
                session.runs_since = Instant::now();
                session.since = Clock::at(session.began).map(|clock| clock.time());
            }
            session.go(Stage::Starts, Some(STARTS));
            let started = self.start_program(role, session);
            started.map(|program| state.program = Some(program))
        };
        // The sign stands before anything can be seen.
        self.changed();
        if is_started.is_err() {
            self.end(NOTHING_COMES[usize::from(role == Role::View)], true);
        }
    }

    fn start_program(
        self: &Rc<Self>,
        role: Role,
        session: &mut Session,
    ) -> Result<JoinHandle<()>, NotThere> {
        let registry = self.registry.borrow();
        let device = registry.trust.get(&session.device).ok_or(NotThere)?;
        let socket = open_socket(&registry, session);
        let (socket, port) = socket.ok_or(NotThere)?;
        let started = (self.start)(role, socket)?;
        session.port = port;
        let socket = started.socket.clone();
        let first = match session.view.take() {
            Some(View { scale, dark, words }) => ToMedia::View {
                name: device.shown_name().to_owned(),
                colour: device.shown_colour().unwrap_or_default().to_owned(),
                scale,
                dark,
                words,
                socket,
            },
            None => {
                let token = device.always_sees.as_ref().filter(|_| session.always);
                ToMedia::Show {
                    always: session.always,
                    token: token.map(|t| t.0.clone()).filter(|t| !t.is_empty()),
                    socket,
                }
            }
        };
        let (media, program) = media::tie(self, session.own, started);
        media.tell(first);
        session.media = Some(media);
        Ok(program)
    }

    /// The program hears where the other end is, and which key it has.
    fn name_the_other(&self, session: &Session) {
        let registry = self.registry.borrow();
        let link = registry.devices.get(&session.device);
        let link = link.and_then(|device| device.link.as_ref());
        if let (Some(link), Some((port, key))) = (link, &session.other) {
            session.tell(ToMedia::Peer {
                address: link.addr.ip().to_canonical(),
                port: *port,
                key: key.clone(),
                version: session.version,
            });
        }
    }

    /// A word of the program of session `own`.
    fn on_media(self: &Rc<Self>, own: u64, message: FromMedia) {
        let mut state = self.state.borrow_mut();
        if let (FromMedia::Screens { of }, Some(s)) = (&message, &mut state.now)
            && s.may_choose(own)
        {
            // It never changes, see docs/protocol.md.
            s.screens = s.screens.max(Some(*of));
            return self.changed();
        }
        // Also when the other computer has just ended it.
        match (&message, &state.now) {
            (FromMedia::Token { token }, Some(s)) if s.own == own && s.may_renew() => {
                // Without it the desktop asks once more. The answer to write it to is gone since long.
                let token = token.clone();
                return (self.registry.borrow_mut().trust).set_token(&s.device, token);
            }
            // Its own word holds nobody else up.
            (FromMedia::Ended { why }, Some(s)) if s.own == own && s.shows && why == "locked" => {
                state.locked = Some(Instant::now());
            }
            (FromMedia::Drawing, Some(s))
                if s.own == own && s.shows && matches!(s.stage, Stage::On { .. } | Stage::Ends) =>
            {
                // Also if somebody has just stopped it: the picture has left.
                let (at, name) = (s.began, s.name.as_deref());
                (self.registry.borrow_mut().trust).looked(&s.device, at, name, None);
                self.changes.mark(changes::DEVICES);
                if !s.is_known {
                    state.sign = Some((s.sign(), Instant::now() + SIGN));
                }
                if let Some(s) = &mut state.now {
                    s.has_shown = true;
                }
            }
            _ => {}
        }
        let session = state.now.as_mut();
        let Some(session) = session.filter(|s| s.own == own && s.stage != Stage::Ends) else {
            return;
        };
        match (message, session.stage) {
            (FromMedia::Key { key }, Stage::Starts) if is_key(&key) => {
                session.go(Stage::Connects, Some(CONNECTS));
                let what = if session.shows { "yes" } else { "key" };
                let body = json!({ "do": what, "port": session.port, "key": key });
                self.send(session, body);
                if !session.shows {
                    self.name_the_other(session);
                }
            }
            (FromMedia::Connected, Stage::Connects) => {
                // At the other end the picture comes when it comes.
                let limit = session.shows.then_some(FIRST_PICTURE);
                let (asks, drawn) = (false, false);
                session.go(Stage::On { asks, drawn }, limit);
            }
            (FromMedia::Desktop { asks }, Stage::On { drawn, .. }) if session.shows => {
                debug!("screen: the desktop asks: {asks}");
                let limit = match (asks, drawn) {
                    (true, _) => Some(DESKTOP),
                    (false, false) => Some(FIRST_PICTURE),
                    (false, true) => None,
                };
                session.go(Stage::On { asks, drawn }, limit);
                session.was_asked |= asks;
                drop(state);
                if asks {
                    self.hold(own);
                } else {
                    self.let_go();
                }
            }
            (FromMedia::Steady, _) if session.shows => {
                info!("screen: Windows sends pictures by itself, so only what changed is compared");
            }
            (FromMedia::Drawing, Stage::On { .. }) => {
                let (asks, drawn) = (false, true);
                session.go(Stage::On { asks, drawn }, None);
                if session.shows {
                    self.let_go();
                }
            }
            // Somebody has stopped it in the desktop, or said no to it, and means the same as with our "Stop". Without a
            // question it is only the permission of macOS that is missing.
            (FromMedia::Ended { why }, _)
                if session.shows
                    && (why == "stopped" || why == "permission" && session.was_asked) =>
            {
                let device = session.device.clone();
                drop(state);
                drop(self.not_now(&device, known(&why)));
            }
            (FromMedia::Ended { why }, _) => {
                drop(state);
                self.end(known(&why), true);
            }
            _ => {
                drop(state);
                self.end("broken", true);
            }
        }
        self.changed();
    }

    /// The program of session `own` is gone.
    fn program_gone(&self, own: u64) {
        let is_it = |s: &mut Session| s.own == own && s.stage == Stage::Ends;
        let gone = self.state.borrow_mut().now.take_if(is_it);
        // Here, whatever it did: whoever does not go is killed.
        if let Some(s) = gone.filter(|s| s.shows) {
            // The end is now and not when somebody pressed "Stop": until here a picture could leave.
            let seconds = u32::try_from(s.runs_since.elapsed().as_secs()).ok();
            if s.has_shown {
                (self.registry.borrow_mut().trust).looked(&s.device, s.began, None, seconds);
            }
            self.changes.mark(changes::DEVICES);
            self.let_go();
        }
        self.changed();
    }

    fn on_limit(&self) {
        let mut state = self.state.borrow_mut();
        let is_over = |(_, until): &mut (ScreenNow, Instant)| *until <= Instant::now();
        if state.sign.take_if(is_over).is_some() {
            self.changed();
        }
        // It may be another session than the one that was waited for.
        let now = state.now.as_ref();
        let now = now.filter(|s| s.limit.is_some_and(|limit| limit <= Instant::now()));
        let why = match now.map(|s| (s.stage, s.shows)) {
            None => return,
            Some((Stage::Question { shown: None } | Stage::NoSign, _)) => "no_sign",
            Some((Stage::Question { .. }, _)) => "no_answer",
            Some((Stage::Starts, shows)) => NOTHING_COMES[usize::from(!shows)],
            Some((Stage::On { asks: true, .. }, _)) => "no_answer",
            Some((Stage::On { .. }, _)) => "nothing_to_show",
            _ => "silent",
        };
        drop(state);
        self.end(why, true);
    }

    /// Without a sign nobody sees this screen.
    fn look_at_sign(self: &Rc<Self>) {
        let is_open = self.desk().app_is_open();
        let has_sign = is_open || self.desk().icon_is_shown();
        let state = self.state.borrow();
        let now = state.now.as_ref().filter(|s| s.shows);
        let Some((stage, held, has_begun)) = now.map(|s| (s.stage, s.held, s.seen)) else {
            return;
        };
        drop(state);
        match stage {
            Stage::NoSign if has_sign && held => self.begin(Role::Show),
            // Who closes the question says no.
            Stage::Question { shown: Some(_) } if !is_open => self.end("no", true),
            Stage::Ends => {}
            _ if has_begun && !has_sign => self.end("no_sign", true),
            _ => {}
        }
    }

    /// A person here looks no longer.
    pub fn close(&self, device: &str, number: u64) {
        let is_it = (self.state.borrow_mut())
            .session(device, number, false)
            .is_some();
        if is_it {
            self.end("closed", true);
        }
    }

    /// A person at this computer lets `device` see it no longer. That means "not now": "Always" is over, too, and the next
    /// question waits as after a no. It goes by the device alone, as the session that was meant may have ended just before,
    /// and with "Always" the next one may have begun. Gives back what is still to be saved.
    pub fn stop_device(&self, device: &str) -> Option<Saving> {
        self.not_now(device, "stopped")
    }

    /// `why`: "stopped", or "permission" after a no to the question of the desktop.
    fn not_now(&self, device: &str, why: &str) -> Option<Saving> {
        let saving = self.registry.borrow_mut().trust.set_always(device, false);
        self.changes.mark(changes::DEVICES);
        if why == "stopped" {
            self.forget_sign(device);
        }
        let mut state = self.state.borrow_mut();
        let now = state.now.as_ref();
        let now = now.filter(|s| s.shows && s.device == device && s.stage != Stage::Ends);
        match now.map(|s| s.seen) {
            // To its question that is a no.
            Some(false) => {
                drop(state);
                self.end("no", true);
            }
            seen => {
                state.rest(device, why);
                drop(state);
                if seen.is_some() {
                    self.end(why, true);
                }
            }
        }
        saving
    }

    /// Only for what somebody does here: "Stop", or `device` is removed. Nothing that comes from the network ends the sign early.
    pub fn forget_sign(&self, device: &str) {
        let state = &mut *self.state.borrow_mut();
        if let Some(now) = state.now.as_mut().filter(|s| s.device == device) {
            now.is_known = true;
        }
        if state
            .sign
            .take_if(|(sign, _)| sign.device == device)
            .is_some()
        {
            self.changed();
        }
    }

    /// The one way in which a session ends. `tell`: the other computer does not know it yet.
    fn end(&self, why: &str, tell: bool) {
        let mut state = self.state.borrow_mut();
        let Some(mut session) = state.now.take() else {
            return;
        };
        if session.stage == Stage::Ends {
            state.now = Some(session);
            return;
        }
        info!("screen: the session with {} is over: {why}", session.device);
        debug_assert!(is_listed(why), "{why}");
        let is_asked = session.shows && session.is_asked();
        // The desktop may ask as well, and "Always" must not bring its question up again and again.
        if is_asked && !session.seen || session.shows && why == "no_answer" {
            state.rest(&session.device, why);
        }
        if tell {
            let what = if is_asked { "no" } else { "end" };
            let again = state.rests(&session.device).filter(|_| session.shows);
            self.send(&session, json!({ "do": what, "why": why, "again": again }));
        }
        state.last = Some(ScreenEnd {
            number: session.number,
            device: session.device.clone(),
            shows: session.shows,
            asked: matches!(session.stage, Stage::Asked | Stage::Waits),
            why: why.to_owned(),
            again: None,
        });
        // Until the program is gone the sign stays, and a question of the desktop may still stand.
        if session.media.take().is_some() {
            session.go(Stage::Ends, None);
            state.now = Some(session);
        } else if session.shows {
            self.let_go();
        }
        drop(state);
        self.changed();
    }

    /// It has a new link, or none, or is not paired any more.
    fn on_link(&self, device: &str) {
        let mut state = self.state.borrow_mut();
        state.heard.remove(device);
        let now = state.now.as_ref().filter(|s| s.device == device);
        let now = now.map(|session| (session.shows, session.link));
        // It came back, and only its new lists say why it went.
        let last = state.last.as_mut();
        let last = last.filter(|last| last.device == device && last.why == "lost" && !last.shows);
        let why = self.why_lost(device, now.is_some_and(|(shows, _)| shows));
        let link = link_id(&self.registry.borrow(), device);
        // The news of the link that it began with can come after it.
        let is_over = now.is_some_and(|(_, began)| began != link || why != "lost");
        if now.is_none()
            && let Some(last) = last
        {
            debug_assert!(is_listed(why), "{why}");
            why.clone_into(&mut last.why);
            self.changes.mark(changes::SCREEN);
        }
        drop(state);
        if is_over {
            self.end(why, false);
        }
        if why == "unpaired" {
            let state = &mut *self.state.borrow_mut();
            state.rests.remove(device);
            state.starts.remove(device);
        }
    }

    /// Why nobody sees the screen any more, now that the link of `device` is another one.
    fn why_lost(&self, device: &str, shows: bool) -> &'static str {
        let registry = self.registry.borrow();
        let right = if shows {
            features::SCREEN_LOOK
        } else {
            features::SCREEN_SHOW
        };
        if registry.trust.get(device).is_none() {
            "unpaired"
        } else if registry.features.is_paused() {
            "paused"
        } else if !registry.allows(device, right) {
            "forbidden"
        } else if !shows
            && registry.has_link(device)
            && !registry.peer_accepts_packet(device, TYPE_SCREEN_LOOK)
        {
            "not_there"
        } else {
            "lost"
        }
    }

    /// The service stops. Nothing goes on that takes a picture.
    pub async fn stop(&self) {
        let shows = self.state.borrow().now.as_ref().is_some_and(|s| s.shows);
        self.end(if shows { "stopped" } else { "closed" }, true);
        let program = {
            let mut state = self.state.borrow_mut();
            state.stops = true;
            state.program.take()
        };
        if let Some(program) = program {
            let _ = program.await;
        }
    }
}

fn is_key(key: &str) -> bool {
    (1..=MAX_KEY).contains(&key.len()) && is_base64(key)
}
