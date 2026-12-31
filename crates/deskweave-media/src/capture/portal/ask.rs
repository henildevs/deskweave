// SPDX-License-Identifier: GPL-3.0-only

//! The part that talks to the desktop, in a process of its own: `deskweave-media ask`. It has the question, the session and
//! the reason why that ends. It never reads anything of the other computer.
//!
//! Its standard input is a pair of sockets. The other process writes there what is wanted, later one byte when it may ask, and
//! then nothing more: if it goes, the session ends. What it hears stands in [`super::words`].

use std::ffi::CStr;
use std::fs::File;
use std::io;
use std::os::fd::{AsFd as _, OwnedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::net::UnixStream;
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::time::Duration;

use deskweave_core::dbus;
use deskweave_core::portal::{
    CALL, GNOME, KDE, Options, PATH, Refused, Results, SAVER, SHIELD, SILENT, answer, ask,
    ask_lock, call, create_session, find_portal, is_from, portal_number, read, response, take,
    text, watch_name,
};
use tokio::io::AsyncReadExt as _;
use tokio::net::unix::OwnedWriteHalf;
use tokio::time::{Instant, sleep_until};
use zbus::Message;
use zbus::message::Flags;
use zbus::zvariant::{self, OwnedObjectPath, Value};

use super::Logical;
use super::displays::Displays;
use super::words::{self, LONGEST_TOKEN, Word};
use crate::capture::{Ask, End, NotOpen, Told};
use crate::line::ANSWERS;
use crate::process;

/// The word that begins this process.
pub const NAME: &CStr = c"ask";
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
/// The desktop's sign has to go, also if it is slow to answer.
const CLOSE: Duration = Duration::from_millis(500);
/// The desktop ends the pictures first, and says up to 0.3 s later why.
pub const SAYS_WHY: Duration = Duration::from_millis(700);
const OVER: &str = "nobody looks any more";
/// GNOME tells there that the displays have changed.
const LAYOUT: &str = "org.gnome.Mutter.DisplayConfig";
/// So long it has to say whether it is locked.
const SAYS_LOCK: Duration = Duration::from_secs(2);

/// `false`: this process was not started for it.
pub fn asks() -> bool {
    if std::env::args_os()
        .nth(1)
        .is_none_or(|word| word.as_bytes() != NAME.to_bytes())
    {
        return false;
    }
    process::protect();
    if let Err(why) = begun() {
        process::log(&format!("the part that asks: {why}"));
    }
    true
}

fn begun() -> io::Result<()> {
    let mut socket = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    let (always, token) = words::read_wish(&mut socket)?;
    let says = File::from(OwnedFd::from(socket.try_clone()?));
    if process::fence(true).is_err() {
        return Ok(());
    }
    socket.set_nonblocking(true)?;
    process::block_on(pin!(async {
        if let Ok(socket) = tokio::net::UnixStream::from_std(socket) {
            serve(socket, says, always, token).await;
        }
    }))
}

async fn serve(socket: tokio::net::UnixStream, says: File, always: bool, token: Option<String>) {
    let (mut from, mut to) = socket.into_split();
    // The other end is known now, so the desktop may ask.
    if !matches!(from.read(&mut [0]).await, Ok(1)) {
        return;
    }
    let gone = async { while matches!(from.read(&mut [0; 64]).await, Ok(1..)) {} };
    let says = Arc::new(says);
    let told = Arc::clone(&says);
    let wish = Ask {
        always,
        token,
        tell: Box::new(move |what| words::say(&told, Word::Told(what))),
    };
    work(wish, &says, &mut to, gone).await;
}

/// The question, and then the session until the desktop ends it or `gone` is over.
async fn work(mut wish: Ask, says: &File, to: &mut OwnedWriteHalf, gone: impl Future<Output = ()>) {
    let mut gone = pin!(gone);
    // Before the pictures, so that no display goes unseen.
    let mut displays = Displays::here();
    let bus = async {
        let bus = dbus::connect(&dbus::bus_path()?).await?;
        // The bus and the displays are open, and there is nothing else to open.
        process::fence(false).map_err(|_| "no fence")?;
        Ok(bus)
    };
    let bus = tokio::select! {
        () = &mut gone => return,
        bus = bus => bus,
    };
    let begun = match bus {
        Ok(bus) => begin(bus, &mut wish, gone.as_mut()).await,
        Err(why) => Err(why),
    };
    let (session, file) = match begun {
        Ok(all) => all,
        Err(why) => return words::say(says, Word::Refused(why)),
    };
    let Session {
        mut bus,
        portal,
        path,
        shown,
    } = session;
    // If it fails, the other process is gone, and that is heard below.
    let begun = Word::Begun(shown.node, shown.logical);
    let _ = words::hand_over(to, begun, &file).await;
    drop(file);
    let listen = async {
        match &mut displays {
            Some(displays) => displays.listen().await,
            None => std::future::pending().await,
        }
    };
    let end = tokio::select! {
        end = ends(&mut bus, &portal, &path) => Some(end),
        never = listen => never,
        () = gone => None,
    };
    if let Some(mut end) = end {
        if !matches!(end, End::Locked | End::Gone) {
            end = reason(&mut bus, &portal, &path, end).await;
        }
        // The desktop closes the session then, too.
        if matches!(end, End::Stopped)
            && displays.is_some_and(|mut all| all.has_just_lost(shown.name.as_deref()))
        {
            end = End::Gone;
        }
        words::say(says, Word::Told(Told::Ended(end)));
    }
    close(&mut bus, &portal, &path).await;
}

/// Until the desktop ends it.
async fn ends(bus: &mut dbus::Connection, portal: &str, session: &str) -> End {
    loop {
        match read(bus).await {
            Ok(said) => {
                if let Some(end) = reason_in(&said, portal, session) {
                    return end;
                }
            }
            Err(why) => return End::Broken(why),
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

/// All that has to be there before the desktop asks: the portal, its version, the pointers that it can give, and the session.
async fn made(bus: &mut dbus::Connection) -> Result<(String, u32, u32, OwnedObjectPath), NotOpen> {
    let portal = find_portal(bus).await?;
    for own in [GNOME, KDE] {
        watch_name(bus, own).await?;
    }
    for (of, what) in [
        (SHIELD, "ActiveChanged"),
        (SAVER, "ActiveChanged"),
        (LAYOUT, "MonitorsChanged"),
    ] {
        let rule = format!("type='signal',interface='{of}',member='{what}'");
        let watch = dbus::to_bus("AddMatch", &rule).map_err(text)?;
        ask(bus, &watch, CALL).await?;
    }
    must_be_open(bus).await?;
    let version = portal_number(bus, &portal, CAST, "version").await?;
    let pointers = portal_number(bus, &portal, CAST, "AvailableCursorModes").await?;
    // The first request, and the portal keeps what it finds out about this connection. No picture is here yet.
    process::can_be_seen(true);
    let path = create_session(bus, &portal, CAST, "screen").await;
    process::can_be_seen(false);
    Ok((portal, version, pointers, path.map_err(text)?))
}

/// All that the desktop has to say yes to. Also gives the way to PipeWire, and the number of the pictures there. If `gone` is
/// over before that, it is an error.
async fn begin(
    mut bus: dbus::Connection,
    wish: &mut Ask,
    mut gone: Pin<&mut impl Future<Output = ()>>,
) -> Result<(Session, OwnedFd), NotOpen> {
    let (portal, version, pointers, path) = tokio::select! {
        biased;
        () = &mut gone => return Err(OVER.into()),
        made = made(&mut bus) => made?,
    };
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
    let mut limit = Duration::ZERO;
    if remembers {
        options.insert("persist_mode", 2_u32.into()); // until the person takes it back
        if let Some(token) = wish.token.as_deref().filter(|token| is_token(token)) {
            options.insert("restore_token", token.into());
            limit = ANSWERS;
        }
    }
    let select = call(&portal, PATH, CAST, "SelectSources", &(&path, &options));
    if let Err(e) = ask(&mut bus, &select, CALL).await {
        // One that the portal cannot read at all. Then it asks the person. The name of the refused request is still in use.
        options.remove("restore_token").ok_or(e)?;
        limit = Duration::ZERO;
        request = "again";
        options.insert("handle_token", request.into());
        let select = call(&portal, PATH, CAST, "SelectSources", &(&path, options));
        ask(&mut bus, &select, CALL).await?;
    }
    let selected = answer(&mut bus, &portal, &format!("/{request}"), Some(CALL)).await;
    selected.map_err(text)?;

    // Nobody can know before whether the desktop asks this time.
    (wish.tell)(Told::Asks(true));
    let started = start(&mut bus, &portal, &path, gone, limit).await;
    (wish.tell)(Told::Asks(false));
    let (mut started, over) = started?;
    if wish.always {
        let token = take::<String>(&mut started, "restore_token");
        let token = token.filter(|token| remembers && is_token(token));
        (wish.tell)(Told::Token(token.unwrap_or_default()));
    }
    if let Some(why) = over {
        close(&mut bus, &portal, &path).await;
        return Err(why);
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
    let until = Instant::now() + SAYS_WHY;
    while let Ok(Ok(message)) = tokio::time::timeout_at(until, read(bus)).await {
        match reason_in(&message, portal, session) {
            Some(End::Stopped) => end = End::Stopped,
            Some(better) => return better,
            None => {}
        }
    }
    end
}

/// Its answer, and why nothing may begin all the same. After `gone` or a lock the desktop has only `limit` for it: a question
/// would still be there, and whoever unlocks it could say yes without a thought.
async fn start(
    bus: &mut dbus::Connection,
    portal: &str,
    session: &OwnedObjectPath,
    mut gone: Pin<&mut impl Future<Output = ()>>,
    limit: Duration,
) -> Result<(Results, Option<NotOpen>), NotOpen> {
    let options = Options::from([("handle_token", "start".into())]);
    let start = call(portal, PATH, CAST, "Start", &(session, "", options));
    ask(bus, &start, CALL).await?;
    // Why nothing may begin any more, and until when it is waited for all the same.
    let mut over: Option<(NotOpen, Instant)> = None;
    loop {
        let message = tokio::select! {
            biased;
            () = &mut gone, if over.is_none() => {
                over = Some((OVER.into(), Instant::now() + limit));
                None
            }
            message = read(bus) => Some(message?),
            () = sleep_until(over.as_ref().map_or_else(Instant::now, |over| over.1)), if over.is_some() => None,
        };
        let is_locked = message
            .as_ref()
            .and_then(|message| reason_in(message, portal, session));
        if let (None, Some(End::Locked)) = (&over, is_locked) {
            over = Some((NotOpen::Locked, Instant::now() + limit));
        }
        if let Some((why, _)) = over.take_if(|over| over.1 <= Instant::now()) {
            close(bus, portal, session).await;
            return Err(why);
        }
        let Some(message) = message else { continue };
        if !is_from(&message, portal) {
            continue;
        }
        return match response(&message, "/start") {
            None => continue,
            Some(Ok(started)) => Ok((started, over.map(|(why, _)| why))),
            Some(Err(2)) => Err(text(Refused::BrokenOff).into()),
            // A lock may have taken the question away. That is no word of the person.
            Some(Err(_)) => Err(must_be_open(bus).await.err().unwrap_or(NotOpen::SaidNo)),
        };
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

#[cfg(test)]
mod tests;
