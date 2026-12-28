// SPDX-License-Identifier: GPL-3.0-only

//! The screen on GNOME and KDE, which give it only through their portal (`org.freedesktop.portal.ScreenCast`): the desktop
//! asks the person, and then PipeWire brings the pictures. With the token of an earlier yes it asks nobody.
//!
//! D-Bus and PipeWire have a thread of their own here. Always the newest picture waits for who packs them, and the
//! desktop gets the others back at once. While nobody fetches anything, it draws nothing for us. Its sign goes with the
//! session, and that ends with [`Portal`] or with this program.

use std::fs::File;
use std::io::{Read as _, Write as _};
use std::os::fd::{AsFd, AsRawFd as _, BorrowedFd, FromRawFd as _, OwnedFd};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use deskweave_core::dbus;
use deskweave_core::portal::{
    CALL, GNOME, KDE, Options, PATH, Refused, Results, SAVER, SHIELD, SILENT, answer, ask,
    ask_lock, call, create_session, find_portal, is_from, portal_number, read, take, text,
    watch_name,
};
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use tokio::sync::Notify;
use zbus::Message;
use zbus::message::Flags;
use zbus::zvariant::{self, OwnedObjectPath, Value};

use self::displays::Displays;
use super::pipewire::{New, Number, Picture, PipeWire, Size, Stream};
use super::{Ask, End, News, NotOpen, Pointer, Shape, Told};
use crate::process;
use crate::tiles::{Frame, Rect};

mod displays;

const CAST: &str = "org.freedesktop.portal.ScreenCast";
/// From this version on it can remember a yes. GNOME and KDE have it since 2022.
const REMEMBERS: u32 = 4;
const MONITOR: u32 = 1;
/// The pointer: not there, in the picture, or beside it.
const HIDDEN: u32 = 1;
const EMBEDDED: u32 = 2;
const BESIDE: u32 = 4;
/// From this version on GNOME gives the pointer beside the picture.
const GNOME_BESIDE: u32 = 51;
/// Something new lies here, and for so long nobody has asked for it: nobody looks.
const NOBODY: Duration = Duration::from_secs(1);
/// So long no picture came: then the desktop has time to draw one that may be missing.
const QUIET: Duration = Duration::from_millis(250);
/// So many places, and it is taken for all of the screen.
const MOST_CHANGES: usize = 256;
/// The desktop's sign has to go, also if it is slow to answer.
const CLOSE: Duration = Duration::from_millis(500);
/// The desktop ends the pictures first, and says up to 0.3 s later why.
const SAYS_WHY: Duration = Duration::from_millis(700);
/// GNOME tells there that the displays have changed.
const LAYOUT: &str = "org.gnome.Mutter.DisplayConfig";
/// So long it has to say whether it is locked.
const SAYS_LOCK: Duration = Duration::from_secs(2);
/// More is no token.
const LONGEST_TOKEN: usize = 4096;

/// What both threads know.
struct State {
    /// The newest picture that nobody has fetched.
    waits: Option<(Number, Picture)>,
    /// Where it is different from the last one that was fetched. `None`: anywhere.
    changes: Option<Vec<Rect>>,
    /// Pictures that were fetched, and are not needed any more.
    done: Vec<Number>,
    size: Option<Size>,
    place: Option<(i32, i32)>,
    moved: bool,
    shape: Option<Shape>,
    /// When somebody asked for something the last time, or when something new came after all was fetched. Who sleeps until
    /// the bell rings has asked long ago.
    asked: Instant,
    /// Nobody has, so the desktop draws nothing for us until somebody does.
    is_paused: bool,
    end: Option<End>,
    /// Nobody needs it any more.
    is_over: bool,
}

struct Shared {
    state: Mutex<State>,
    /// Readable: there is something new.
    bell: File,
    /// The other way round.
    wake: Notify,
}

impl Shared {
    fn new() -> std::io::Result<Self> {
        // SAFETY: it takes no pointer.
        let bell = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if bell < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let state = State {
            waits: None,
            changes: None,
            done: Vec::new(),
            size: None,
            place: None,
            moved: false,
            shape: None,
            asked: Instant::now(),
            is_paused: false,
            end: None,
            is_over: false,
        };
        Ok(Self {
            state: Mutex::new(state),
            // SAFETY: it is new, and nobody else has it.
            bell: File::from(unsafe { OwnedFd::from_raw_fd(bell) }),
            wake: Notify::new(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// For who fetches: nothing comes any more after the end.
    fn lock_open(&self) -> Result<MutexGuard<'_, State>, End> {
        let state = self.lock();
        match &state.end {
            Some(end) => Err(end.clone()),
            None => Ok(state),
        }
    }

    fn ring(&self) {
        // It cannot be full: nobody rings so often.
        let _ = (&self.bell).write(&1_u64.to_ne_bytes());
    }

    /// Until it rings, but only for so long.
    fn wait(&self, limit: Duration) {
        let mut bell = libc::pollfd {
            fd: self.bell.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: it is one entry, and it lives until the call is over.
        unsafe { libc::poll(&raw mut bell, 1, limit.as_millis() as i32) };
        self.silence();
    }

    fn silence(&self) {
        let _ = (&self.bell).read(&mut [0; 8]);
    }
}

impl State {
    /// Takes over what is in it. Gives back the buffer that is not needed any more.
    fn take(&mut self, new: New) -> Option<Number> {
        // While it is paused only a person who looks counts, and no picture that was on its way.
        if !self.is_paused && self.waits_since().is_none() {
            self.asked = Instant::now();
        }
        if let Some(pointer) = new.pointer {
            self.moved |= pointer.place != self.place;
            self.place = pointer.place;
            if pointer.shape.is_some() {
                (self.shape, self.moved) = (pointer.shape, true);
            }
        }
        let Some(picture) = new.picture else {
            return Some(new.number);
        };
        let is_as_large = self.size == Some(picture.size);
        match (&mut self.changes, new.changes) {
            (Some(all), Some(new)) if is_as_large && all.len() + new.len() <= MOST_CHANGES => {
                all.extend(new);
            }
            (all, _) => *all = None,
        }
        self.size = Some(picture.size);
        let old = self.waits.replace((new.number, picture));
        old.map(|(number, _)| number)
    }

    /// So the desktop shall draw, also if it hears of the pause only after this. Whether there was one.
    fn somebody_asks(&mut self) -> bool {
        self.asked = Instant::now();
        std::mem::take(&mut self.is_paused)
    }

    /// Since when somebody could have fetched something.
    fn waits_since(&self) -> Option<Instant> {
        (self.waits.is_some() || self.moved).then_some(self.asked)
    }
}

/// The side of who packs the pictures.
pub struct Portal {
    shared: Arc<Shared>,
    /// The picture that was fetched last, until the next one is wanted.
    here: Option<(Number, Picture)>,
    changes: Vec<Rect>,
    /// The size of the display as programs see it.
    logical: Logical,
    /// Of the first picture. The desktop does not say when it changes.
    scale: Option<u16>,
    thread: Option<JoinHandle<()>>,
}

/// The size of a display as programs see it, if the desktop says it.
type Logical = Option<(i32, i32)>;

/// In 120ths.
fn scale(width: u16, logical: Logical) -> u16 {
    let logical = logical.and_then(|(width, _)| u32::try_from(width).ok());
    logical
        .filter(|logical| *logical > 0)
        .map_or(120, |logical| {
            ((u32::from(width) * 120 + logical / 2) / logical).clamp(1, 1200) as u16
        })
}

/// KDE draws a display that is turned into a picture that is not (6.8).
fn is_squeezed(width: u16, height: u16, logical: Logical) -> bool {
    logical.is_some_and(|(w, h)| {
        let (one, other) = (
            i64::from(width) * i64::from(h),
            i64::from(height) * i64::from(w),
        );
        (one - other).abs() * 20 > one.max(other)
    })
}

fn broken(e: impl std::fmt::Display) -> End {
    End::Broken(e.to_string())
}

impl Portal {
    /// Waits as long as the person takes to answer.
    pub fn open(wish: Ask) -> Result<Self, NotOpen> {
        let shared = Arc::new(Shared::new().map_err(text)?);
        let (tell, told) = mpsc::channel();
        let theirs = Arc::clone(&shared);
        let thread = thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            match runtime {
                Ok(runtime) => runtime.block_on(work(wish, &theirs, &tell)),
                Err(e) => drop(tell.send(Err(text(e).into()))),
            }
        });
        let gone = || Err("its thread has ended".into());
        let logical = told.recv().unwrap_or_else(|_| gone())?;
        Ok(Self {
            shared,
            here: None,
            changes: Vec::new(),
            logical,
            scale: None,
            thread: Some(thread),
        })
    }

    /// Somebody looks, so the desktop shall go on.
    pub fn want_picture(&mut self) {
        let mut state = self.shared.lock();
        let was_paused = state.somebody_asks();
        let old = self.here.take().map(|(number, _)| number);
        if was_paused || old.is_some() {
            state.done.extend(old);
            self.shared.wake.notify_one();
        }
    }

    /// Waits for nothing. The last call before each wait for the descriptor.
    pub fn news(&mut self) -> Result<News, End> {
        self.shared.silence();
        let mut state = self.shared.lock_open()?;
        state.asked = Instant::now();
        Ok(News {
            picture: state.waits.is_some(),
            pointer: state.moved,
            ..News::default()
        })
    }

    /// The newest picture, and where it is different from the one before. Without news it is the same one again, until the next
    /// one is wanted.
    pub fn grab(&mut self) -> Result<(Frame<'_>, &[Rect]), End> {
        let mut state = self.shared.lock_open()?;
        // What `news` promised was thrown away if nobody came for it in time. Then the desktop has to draw again.
        let mut has_waited = false;
        while self.here.is_none() && state.waits.is_none() {
            has_waited = true;
            state.somebody_asks();
            self.shared.wake.notify_one();
            drop(state);
            self.shared.wait(NOBODY / 2);
            state = self.shared.lock_open()?;
        }
        if has_waited {
            // To wait has silenced the bell, and the pointer may have news, too.
            self.shared.ring();
        }
        self.changes.clear();
        if let Some(new) = state.waits.take() {
            let everywhere = Rect {
                x: 0,
                y: 0,
                width: new.1.size.width,
                height: new.1.size.height,
            };
            let changes = state.changes.replace(Vec::new());
            self.changes = changes.unwrap_or_else(|| vec![everywhere]);
            if let Some((old, _)) = self.here.replace(new) {
                state.done.push(old);
                self.shared.wake.notify_one();
            }
        }
        drop(state);
        let (_, picture) = self.here.as_ref().ok_or_else(|| broken("no picture yet"))?;
        let Size { width, height } = picture.size;
        let scale = match self.scale {
            Some(scale) => scale,
            None if is_squeezed(width, height, self.logical) => {
                return Err(broken("a display that is turned"));
            }
            None => *self.scale.insert(scale(width, self.logical)),
        };
        let frame = Frame::new(width, height, scale, picture.stride, picture.bytes());
        Ok((
            frame.ok_or_else(|| broken("a picture that does not fit"))?,
            &self.changes,
        ))
    }

    pub fn pointer(&mut self) -> Result<Pointer, End> {
        let mut state = self.shared.lock_open()?;
        (state.asked, state.moved) = (Instant::now(), false);
        let place = state.place.zip(state.size).and_then(|((x, y), size)| {
            let on = |at: i32, all: u16| u16::try_from(at).ok().filter(|at| *at < all);
            Some((on(x, size.width)?, on(y, size.height)?))
        });
        Ok(Pointer {
            place,
            shape: state.shape.take(),
        })
    }
}

impl AsFd for Portal {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.shared.bell.as_fd()
    }
}

impl Drop for Portal {
    fn drop(&mut self) {
        self.shared.lock().is_over = true;
        self.shared.wake.notify_one();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The display that the person has chosen.
struct Shown {
    /// The number of its pictures at PipeWire.
    node: u32,
    logical: Logical,
    /// As it is called on Wayland, if the desktop says it (KDE, since 2026).
    name: Option<String>,
}

/// A session that the desktop has said yes to.
struct Session {
    bus: dbus::Connection,
    portal: String,
    path: OwnedObjectPath,
    shown: Shown,
}

async fn work(mut wish: Ask, shared: &Shared, tell: &mpsc::Sender<Result<Logical, NotOpen>>) {
    // Before the pictures, so that no display goes unseen.
    let mut displays = Displays::here();
    let (session, stream, pipewire) = match open(&mut wish).await {
        Ok(all) => all,
        Err(e) => return drop(tell.send(Err(e))),
    };
    shared.lock().asked = Instant::now();
    if tell.send(Ok(session.shown.logical)).is_err() {
        return;
    }
    let Session {
        mut bus,
        portal,
        path,
        shown,
    } = session;
    let listen = async {
        match &mut displays {
            Some(displays) => displays.listen().await,
            None => std::future::pending().await,
        }
    };
    let end = tokio::select! {
        end = run(&mut bus, &portal, &path, stream, shared) => end,
        never = listen => never,
    };
    if let Err(mut end) = end {
        if !matches!(end, End::Locked | End::Gone) {
            end = reason(&mut bus, &portal, &path, end).await;
        }
        // The desktop closes the session then, too.
        if matches!(end, End::Stopped) && has_hung_up(&pipewire) {
            end = broken("PipeWire has ended");
        } else if matches!(end, End::Stopped)
            && displays.is_some_and(|mut all| all.has_just_lost(shown.name.as_deref()))
        {
            end = End::Gone;
        }
        shared.lock().end = Some(end.clone());
        shared.ring();
        (wish.tell)(Told::Ended(end));
    }
    close(&mut bus, &portal, &path).await;
}

/// Ends the session, and with it the sign of the desktop. If the portal is gone, its part that is the desktop's own may still
/// have the session and show the sign (GNOME), and nobody else would tell it.
async fn close(bus: &mut dbus::Connection, portal: &str, session: &str) {
    for (to, interface) in [
        (portal, "org.freedesktop.portal.Session"),
        (GNOME, "org.freedesktop.impl.portal.Session"),
        (KDE, "org.freedesktop.impl.portal.Session"),
    ] {
        let close = Message::method_call(session, "Close").and_then(|close| {
            let close = close.destination(to)?.interface(interface)?;
            close.with_flags(Flags::NoAutoStart)?.build(&())
        });
        let Ok(close) = close else { return };
        if ask(bus, &close, CLOSE).await.is_ok() {
            return;
        }
    }
}

/// The last one is another handle for the connection to PipeWire, only to see whether that is still there.
async fn open(wish: &mut Ask) -> Result<(Session, Stream, OwnedFd), NotOpen> {
    // First, so that nobody is asked for nothing.
    let pipewire = PipeWire::find()?;
    let bus = dbus::connect(&dbus::bus_path()?).await?;
    let (session, file) = begin(bus, wish).await?;
    let connection = file.try_clone().map_err(text)?;
    let stream = pipewire.stream(file, session.shown.node)?;
    Ok((session, stream, connection))
}

/// KDE, and a GNOME that is new enough. On older GNOME the desktop draws the pointer into the picture, and also where nobody says
/// what it is.
async fn is_beside(bus: &mut dbus::Connection) -> bool {
    if let Ok(question) = dbus::to_bus("NameHasOwner", &"org.kde.KWin")
        && let Ok(answer) = ask(bus, &question, CALL).await
        && let Ok(true) = answer.body().deserialize()
    {
        return true;
    }
    let get = Message::method_call("/org/gnome/Shell", "Get").and_then(|get| {
        let get = get.destination("org.gnome.Shell")?;
        let get = get.interface("org.freedesktop.DBus.Properties")?;
        let get = get.with_flags(Flags::NoAutoStart)?;
        get.build(&("org.gnome.Shell", "ShellVersion"))
    });
    let Ok(get) = get else { return false };
    let Ok(answer) = ask(bus, &get, CALL).await else {
        return false;
    };
    let body = answer.body();
    let version = body.deserialize::<Value>().ok();
    version.is_some_and(|version| {
        let version = version.downcast_ref::<&str>().unwrap_or_default();
        let first = version.split('.').next().unwrap_or_default();
        first.parse().is_ok_and(|first: u32| first >= GNOME_BESIDE)
    })
}

/// All that the desktop has to say yes to. Also gives the way to PipeWire, and the number of the pictures there.
async fn begin(mut bus: dbus::Connection, wish: &mut Ask) -> Result<(Session, OwnedFd), NotOpen> {
    let portal = find_portal(&mut bus).await?;
    for own in [GNOME, KDE] {
        watch_name(&mut bus, own).await?;
    }
    for (of, what) in [
        (SHIELD, "ActiveChanged"),
        (SAVER, "ActiveChanged"),
        (LAYOUT, "MonitorsChanged"),
    ] {
        let rule = format!("type='signal',interface='{of}',member='{what}'");
        let watch = dbus::to_bus("AddMatch", &rule).map_err(text)?;
        ask(&mut bus, &watch, CALL).await?;
    }
    must_be_open(&mut bus).await?;
    let version = portal_number(&mut bus, &portal, CAST, "version").await?;
    let pointers = portal_number(&mut bus, &portal, CAST, "AvailableCursorModes").await?;
    // The first request, and the portal keeps what it finds out about this connection. No picture is here yet.
    process::can_be_seen(true);
    let path = create_session(&mut bus, &portal, CAST, "screen").await;
    process::can_be_seen(false);
    let path = path.map_err(text)?;
    let wanted = if is_beside(&mut bus).await {
        [BESIDE, EMBEDDED]
    } else {
        [EMBEDDED, HIDDEN]
    };
    let pointer = wanted.into_iter().find(|p| pointers & p != 0);
    let mut request = "select";
    let mut options = Options::from([
        ("handle_token", request.into()),
        ("types", MONITOR.into()),
        ("multiple", false.into()),
        ("cursor_mode", pointer.unwrap_or(HIDDEN).into()),
    ]);
    let remembers = wish.always && version >= REMEMBERS;
    if remembers {
        options.insert("persist_mode", 2_u32.into()); // until the person takes it back
        if let Some(token) = wish.token.as_deref().filter(|token| is_token(token)) {
            options.insert("restore_token", token.into());
        }
    }
    let select = call(&portal, PATH, CAST, "SelectSources", &(&path, &options));
    if let Err(e) = ask(&mut bus, &select, CALL).await {
        // One that the portal cannot read at all. Then it asks the person. The name of the refused request is still in use.
        options.remove("restore_token").ok_or(e)?;
        request = "again";
        options.insert("handle_token", request.into());
        let select = call(&portal, PATH, CAST, "SelectSources", &(&path, options));
        ask(&mut bus, &select, CALL).await?;
    }
    let selected = answer(&mut bus, &portal, &format!("/{request}"), Some(CALL)).await;
    selected.map_err(text)?;

    // Nobody can know before whether the desktop asks this time.
    (wish.tell)(Told::Asks(true));
    let started = start(&mut bus, &portal, &path).await;
    (wish.tell)(Told::Asks(false));
    let mut started = started?;
    if wish.always {
        let token = take::<String>(&mut started, "restore_token");
        let token = token.filter(|token| remembers && is_token(token));
        (wish.tell)(Told::Token(token.unwrap_or_default()));
    }
    let shown = shown_in(&mut started).ok_or("the desktop gave no display")?;
    let options = &(&path, Options::new());
    let remote = call(&portal, PATH, CAST, "OpenPipeWireRemote", options);
    let remote = ask(&mut bus, &remote, CALL).await?.body();
    let remote = remote.deserialize::<zvariant::OwnedFd>().map_err(text)?;
    // The person may have taken a while to answer. From here on nothing on the bus is passed over.
    must_be_open(&mut bus).await?;
    let session = Session {
        bus,
        portal,
        path,
        shown,
    };
    Ok((session, remote.into()))
}

/// Nothing begins while it is locked, or while the desktop does not say it. Not each desktop knows.
async fn must_be_open(bus: &mut dbus::Connection) -> Result<(), NotOpen> {
    for is_gnome in [true, false] {
        match ask_lock(bus, is_gnome, SAYS_LOCK).await {
            Ok(answer) if answer.body().deserialize::<bool>().map_err(text)? => {
                return Err(NotOpen::Locked);
            }
            Err(e) if e == SILENT => return Err(e.into()),
            _ => {}
        }
    }
    Ok(())
}

/// Whether the other end of the connection is gone.
fn has_hung_up(connection: &OwnedFd) -> bool {
    let mut poll = libc::pollfd {
        fd: connection.as_raw_fd(),
        events: 0,
        revents: 0,
    };
    // SAFETY: it is one, and it waits for nothing.
    unsafe { libc::poll(&raw mut poll, 1, 0) == 1 && poll.revents & libc::POLLHUP != 0 }
}

/// Why the session ends, or will soon, if this says so.
fn reason_in(message: &Message, portal: &str, session: &str) -> Option<End> {
    let header = message.header();
    match header.member()?.as_str() {
        "Closed" if is_from(message, portal) && header.path()?.as_str() == session => {
            Some(End::Stopped)
        }
        // Who sent it does not matter: more than an end cannot come of it.
        "ActiveChanged" => message
            .body()
            .deserialize::<bool>()
            .ok()?
            .then_some(End::Locked),
        // Any change of any display: the picture could be of something else then.
        "MonitorsChanged" => Some(End::Gone),
        _ => None,
    }
}

/// The stream or the session has ended. A stop by the person is only taken for the reason if there is no better one: it
/// takes the permission away.
async fn reason(bus: &mut dbus::Connection, portal: &str, session: &str, mut end: End) -> End {
    let until = tokio::time::Instant::now() + SAYS_WHY;
    while let Ok(Ok(message)) = tokio::time::timeout_at(until, read(bus)).await {
        match reason_in(&message, portal, session) {
            Some(End::Stopped) => end = End::Stopped,
            Some(better) => return better,
            None => {}
        }
    }
    end
}

async fn start(
    bus: &mut dbus::Connection,
    portal: &str,
    session: &OwnedObjectPath,
) -> Result<Results, NotOpen> {
    let options = Options::from([("handle_token", "start".into())]);
    let start = call(portal, PATH, CAST, "Start", &(session, "", options));
    ask(bus, &start, CALL).await?;
    match answer(bus, portal, "/start", None).await {
        // A lock may have taken the question away. That is no word of the person.
        Err(Refused::No) => Err(must_be_open(bus).await.err().unwrap_or(NotOpen::SaidNo)),
        started => Ok(started.map_err(text)?),
    }
}

/// So it can go over the line to the service, and into a file.
fn is_token(token: &str) -> bool {
    (1..=LONGEST_TOKEN).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_graphic())
}

fn shown_in(started: &mut Results) -> Option<Shown> {
    let Value::Array(streams) = Value::from(started.remove("streams")?) else {
        return None;
    };
    let Some(Value::Structure(stream)) = streams.first() else {
        return None;
    };
    let [Value::U32(node), Value::Dict(more)] = stream.fields() else {
        return None;
    };
    let said = |what: &str| {
        let (_, said) = more.iter().find(|(name, _)| **name == Value::from(what))?;
        match said {
            Value::Value(said) => said.try_clone().ok(),
            _ => None,
        }
    };
    Some(Shown {
        node: *node,
        logical: said("size").and_then(|size| size.try_into().ok()),
        name: said("mapping_id").and_then(|name| name.try_into().ok()),
    })
}

/// Until nobody needs it any more, or the desktop ends it.
async fn run(
    bus: &mut dbus::Connection,
    portal: &str,
    session: &str,
    stream: Stream,
    shared: &Shared,
) -> Result<(), End> {
    let file = stream.file().map_err(broken)?;
    // SAFETY: it owns the file, and nobody takes it out.
    let file = unsafe { AsyncFd::register_with_interest(file, Interest::READABLE) };
    let file = file.map_err(broken)?;
    let mut switch = Switch {
        memory: Memory::default(),
        came: Instant::now(),
        is_off: false,
        is_first: true,
    };
    // Also the very first picture can be missing.
    switch.memory.begins();
    let mut flow = Flow { stream, switch };
    loop {
        let is_done = flow.stream.turn().map_err(End::Broken)?;
        flow.pass_on(shared).map_err(End::Broken)?;
        let limit = {
            let mut state = shared.lock();
            if state.is_over {
                return Ok(());
            }
            let is_paused = flow.stream.is_paused();
            let (active, limit) = flow.switch.turn(&mut state, is_paused, Instant::now());
            if let Some(active) = active {
                flow.stream.set_active(active);
            }
            limit
        };
        if !is_done {
            tokio::task::yield_now().await;
            continue;
        }
        let limit = async {
            match limit {
                Some(limit) => tokio::time::sleep_until(limit.into()).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            // It counts as empty before it is read, so nothing is missed.
            ready = file.readable() => ready.map_err(broken)?.clear_ready(),
            said = read(bus) => {
                if let Some(end) = reason_in(&said.map_err(End::Broken)?, portal, session) {
                    return Err(end);
                }
            }
            () = shared.wake.notified() => {}
            () = limit => {}
        }
    }
}

/// Guesses whether the desktop had memory for each picture. If it has none, it leaves the picture out, also when that was the
/// last change for a long time (GNOME 46). It does not tell us.
#[derive(Default)]
struct Memory {
    /// When a buffer was given back. A desktop that has much to do sees it only after some pictures more.
    back: Vec<Instant>,
    /// It may have been too little.
    was_short: bool,
    /// So often it was switched on, and no picture came.
    tries: u32,
}

impl Memory {
    /// Something has come, and `away` buffers are not with us now. After the first picture of a stream nothing is missing: it
    /// shows all that there is. With three buffers in all (KDE) this would never end otherwise.
    fn came(&mut self, away: usize, is_first: bool, now: Instant) {
        self.back.retain(|at| now.duration_since(*at) < QUIET);
        self.was_short |= !is_first && away <= self.back.len() + 1;
    }

    /// It was switched on again. The desktop draws at once then, but that picture can be left out, too.
    fn begins(&mut self) {
        self.was_short = true;
        self.tries = (self.tries + 1).min(5);
    }

    fn has_begun(&mut self) {
        (self.was_short, self.tries) = (false, 0);
    }

    /// So long after the last sign of life it is switched off and on. Longer each time, for a desktop that is slow or dark.
    fn patience(&self) -> Option<Duration> {
        self.was_short.then(|| QUIET * (1 << self.tries))
    }
}

struct Flow {
    stream: Stream,
    switch: Switch,
}

struct Switch {
    memory: Memory,
    /// When the last picture came, or when it was switched on again.
    came: Instant,
    /// The desktop draws nothing for us, until it is switched on again. Then it draws all of the screen.
    is_off: bool,
    /// The next picture is the first one after that.
    is_first: bool,
}

impl Flow {
    fn give_back(&mut self, number: Number) {
        self.stream.give_back(number);
        self.switch.memory.back.push(Instant::now());
    }

    /// What came goes to the other thread, and what that has done with goes back.
    fn pass_on(&mut self, shared: &Shared) -> Result<(), String> {
        let mut is_new = false;
        while let Some(mut new) = self.stream.next()? {
            let away = self.stream.away();
            let switch = &mut self.switch;
            switch.memory.came(away, switch.is_first, Instant::now());
            if new.picture.is_some() {
                switch.came = Instant::now();
                if std::mem::take(&mut switch.is_first) {
                    new.changes = None;
                    switch.memory.has_begun();
                }
            }
            let old = shared.lock().take(new);
            if let Some(old) = old {
                self.give_back(old);
            }
            is_new = true;
        }
        if is_new {
            shared.ring();
        }
        let done = std::mem::take(&mut shared.lock().done);
        for number in done {
            self.give_back(number);
        }
        Ok(())
    }
}

impl Switch {
    /// Whether the desktop shall draw from now on, if that is new: not while nobody looks, and not for a moment when a picture may
    /// be missing. Then until when somebody has to come here again, if nothing happens. `is_paused`: the desktop has heard that it
    /// shall not draw. That can take a while.
    fn turn(
        &mut self,
        state: &mut State,
        is_paused: bool,
        now: Instant,
    ) -> (Option<bool>, Option<Instant>) {
        if self.is_off {
            if state.is_paused || !is_paused {
                return (None, None);
            }
            (self.is_off, self.is_first, self.came) = (false, true, now);
            self.memory.begins();
            return (Some(true), None);
        }
        let nobody = state.waits_since().map(|since| since + NOBODY);
        let quiet = (self.memory.patience()).map(|patience| self.came + patience);
        let limit = nobody.into_iter().chain(quiet).min();
        if limit.is_none_or(|limit| limit > now) {
            return (None, limit);
        }
        if nobody.is_some_and(|nobody| nobody <= now) {
            state.is_paused = true;
            // It will be old when somebody asks again.
            let old = state.waits.take().map(|(number, _)| number);
            state.done.extend(old);
            state.moved = false;
        }
        self.memory.was_short = false;
        self.is_off = true;
        (Some(false), None)
    }
}

#[cfg(test)]
mod tests;
