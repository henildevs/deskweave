// SPDX-License-Identifier: GPL-3.0-only

//! What each part of the desktop's portal has in common: a request, and what the person or the desktop says to it.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use tokio::time::timeout;
use zbus::Message;
use zbus::export::serde::Serialize;
use zbus::message::Flags;
use zbus::zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Value};

use crate::dbus::{self, BUS_NAME};

/// For each question that needs no answer of the user. The first one may have to start the portal.
pub const CALL: Duration = Duration::from_secs(10);
/// So long the desktop's own part of the portal may take to start. If it has not, the portal says why.
pub const START: Duration = Duration::from_secs(2);
pub const PORTAL: &str = "org.freedesktop.portal.Desktop";
pub const PATH: &str = "/org/freedesktop/portal/desktop";
/// The part of the portal that is the desktop's own.
pub const GNOME: &str = "org.freedesktop.impl.portal.desktop.gnome";
pub const KDE: &str = "org.freedesktop.impl.portal.desktop.kde";
/// The lock screen of KDE.
pub const SAVER: &str = "org.freedesktop.ScreenSaver";
pub const SAVER_PATH: &str = "/org/freedesktop/ScreenSaver";
/// The one of GNOME.
pub const SHIELD: &str = "org.gnome.ScreenSaver";
pub const SHIELD_PATH: &str = "/org/gnome/ScreenSaver";
pub const PORTAL_ENDED: &str = "the portal of the desktop ended";
pub const BROKEN_OFF: &str = "the desktop has not let it, or broke off its question";
pub const SILENT: &str = "the desktop does not answer";

pub type Options<'a> = HashMap<&'a str, Value<'a>>;
pub type Results = HashMap<String, OwnedValue>;

/// Why a request brought nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// The person or the desktop said no.
    No,
    BrokenOff,
    Else(String),
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::No => "the desktop or the user said no",
            Self::BrokenOff => BROKEN_OFF,
            Self::Else(text) => text,
        })
    }
}

impl From<String> for Refused {
    fn from(text: String) -> Self {
        Self::Else(text)
    }
}

pub fn call(
    to: &str,
    path: &str,
    interface: &str,
    method: &str,
    body: &(impl Serialize + DynamicType),
) -> Message {
    let build = || {
        let message = Message::method_call(path, method)?;
        message.destination(to)?.interface(interface)?.build(body)
    };
    build().expect("the names are right, and it is short")
}

pub fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub fn serial(message: &Message) -> u32 {
    message.primary_header().serial_num().get()
}

/// Whether the portal has ended, or its part that is the desktop's own if that is watched. Both are started on demand, so
/// they may also begin only now.
pub fn has_ended(message: &Message) -> bool {
    let header = message.header();
    let changed = header.member().is_some_and(|m| m == "NameOwnerChanged");
    let body = message.body();
    let names = body.deserialize::<(&str, &str, &str)>();
    is_from(message, BUS_NAME)
        && changed
        && names.is_ok_and(|(name, old, _)| [PORTAL, GNOME, KDE].contains(&name) && !old.is_empty())
}

pub async fn read(bus: &mut dbus::Connection) -> Result<Message, String> {
    let message = dbus::next(bus).await?;
    match has_ended(&message) {
        true => Err(PORTAL_ENDED.into()),
        false => Ok(message),
    }
}

pub fn is_from(message: &Message, name: &str) -> bool {
    message
        .header()
        .sender()
        .is_some_and(|s| s.as_str() == name)
}

/// The reply to a call. If it went to the bus or to one program, nobody else can answer it.
pub async fn ask(
    bus: &mut dbus::Connection,
    message: &Message,
    limit: Duration,
) -> Result<Message, String> {
    let to = message.header().destination().map(ToString::to_string);
    let to = to.filter(|to| to == BUS_NAME || to.starts_with(':'));
    let reply = async {
        dbus::send(&bus.to, message).await?;
        loop {
            let reply = read(bus).await?;
            // The bus itself answers for a program that is gone.
            let from_it = |to| is_from(&reply, to) || is_from(&reply, BUS_NAME);
            if to.as_deref().is_some_and(|to| !from_it(to)) {
                continue;
            }
            let header = reply.header();
            if header.reply_serial().map(std::num::NonZero::get) == Some(serial(message)) {
                return match header.error_name() {
                    Some(name) => Err(format!("the desktop refused: {name}")),
                    None => Ok(reply.clone()),
                };
            }
        }
    };
    timeout(limit, reply).await.unwrap_or(Err(SILENT.into()))
}

/// What a request has brought, if this is the answer to it. `Err`: 1 when the user said no, 2 when it ended in another way.
pub fn response(message: &Message, request: &str) -> Option<Result<Results, u32>> {
    let header = message.header();
    let ours = header.path().is_some_and(|p| p.ends_with(request));
    if !ours || header.member().is_none_or(|m| m != "Response") {
        return None;
    }
    let (code, results) = message.body().deserialize::<(u32, Results)>().ok()?;
    Some(if code == 0 { Ok(results) } else { Err(code) })
}

pub fn take<T: TryFrom<Value<'static>>>(results: &mut Results, name: &str) -> Option<T> {
    T::try_from(results.remove(name)?.into()).ok()
}

/// The bus says from now on who has this name.
pub async fn watch_name(bus: &mut dbus::Connection, name: &str) -> Result<(), String> {
    let rule = format!("type='signal',sender='{BUS_NAME}',member='NameOwnerChanged',arg0='{name}'");
    let watch = dbus::to_bus("AddMatch", &rule).map_err(text)?;
    ask(bus, &watch, CALL).await.map(drop)
}

/// Starts the portal if it does not run, and gives its name on the bus. [`read`] tells from then on that it ended.
pub async fn find_portal(bus: &mut dbus::Connection) -> Result<String, String> {
    watch_name(bus, PORTAL).await?;
    let start = dbus::to_bus("StartServiceByName", &(PORTAL, 0_u32)).map_err(text)?;
    ask(bus, &start, CALL).await?;
    let owner = dbus::to_bus("GetNameOwner", &PORTAL).map_err(text)?;
    let owner = ask(bus, &owner, CALL).await?.body();
    owner.deserialize().map_err(text)
}

/// What the portal says to a request. Without a limit where the user is asked.
pub async fn answer(
    bus: &mut dbus::Connection,
    portal: &str,
    request: &str,
    limit: Option<Duration>,
) -> Result<Results, Refused> {
    let answer = async {
        loop {
            let message = read(bus).await?;
            if is_from(&message, portal)
                && let Some(answer) = response(&message, request)
            {
                let refused = |code| match code {
                    2 => Refused::BrokenOff,
                    _ => Refused::No,
                };
                return answer.map_err(refused);
            }
        }
    };
    match limit {
        Some(limit) => timeout(limit, answer)
            .await
            .unwrap_or(Err(SILENT.to_owned().into())),
        None => answer.await,
    }
}

/// A text by the specification, and so `RemoteDesktop` sends it. `InputCapture` sends a path.
pub fn session_in(created: &mut Results) -> Result<OwnedObjectPath, String> {
    let session = created.remove("session_handle").map(Value::from);
    let session = match session {
        Some(Value::ObjectPath(path)) => Some(path.into()),
        Some(Value::Str(text)) => OwnedObjectPath::try_from(text.as_str()).ok(),
        _ => None,
    };
    Ok(session.ok_or("the desktop gave no session")?)
}

/// A session of this part of the portal. `name` is for the request and the session, and only for this connection.
pub async fn create_session(
    bus: &mut dbus::Connection,
    portal: &str,
    interface: &str,
    name: &str,
) -> Result<OwnedObjectPath, Refused> {
    // The part of it that is GNOME's or KDE's, if it has only just been started, cannot do anything yet.
    let end = Instant::now() + START;
    loop {
        let options = Options::from([
            ("handle_token", name.into()),
            ("session_handle_token", name.into()),
        ]);
        let create = call(portal, PATH, interface, "CreateSession", &(options,));
        let created = async {
            ask(bus, &create, CALL).await?;
            answer(bus, portal, &format!("/{name}"), Some(CALL)).await
        };
        match created.await {
            Ok(mut created) => return Ok(session_in(&mut created)?),
            Err(e) if Instant::now() > end => return Err(e),
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
}

/// Nobody is started only to answer it.
fn question(
    to: &str,
    path: &str,
    interface: &str,
    method: &str,
    body: &(impl Serialize + DynamicType),
) -> Result<Message, String> {
    let question = Message::method_call(path, method).and_then(|m| {
        let question = m.destination(to)?.interface(interface)?;
        question.with_flags(Flags::NoAutoStart)?.build(body)
    });
    question.map_err(text)
}

/// Whether it is locked, in the words of the desktop.
pub async fn ask_lock(
    bus: &mut dbus::Connection,
    is_gnome: bool,
    limit: Duration,
) -> Result<Message, String> {
    // Not the name `org.gnome.ScreenSaver`: a program of 33 MB is started for that.
    let (to, path, interface) = if is_gnome {
        ("org.gnome.Shell", SHIELD_PATH, SHIELD)
    } else {
        (SAVER, SAVER_PATH, SAVER)
    };
    let question = question(to, path, interface, "GetActive", &())?;
    ask(bus, &question, limit).await
}

/// `None` if nobody can tell.
pub async fn is_locked(bus: &mut dbus::Connection, is_gnome: bool) -> Option<bool> {
    let answer = ask_lock(bus, is_gnome, Duration::from_secs(1)).await;
    answer.ok()?.body().deserialize().ok()
}

/// Done when the login service says that this session is locked. A dark screen without a lock is none: the words of the
/// desktop above do not tell the two apart. `Err`: the bus is gone. `bus`: the one of the system.
pub async fn until_locked(bus: &mut dbus::Connection) -> Result<(), String> {
    let (login, properties) = ("org.freedesktop.login1", "org.freedesktop.DBus.Properties");
    let rule = format!(
        "type='signal',sender='{login}',interface='{properties}',path_namespace='/org/freedesktop/login1/session'"
    );
    let watch = dbus::to_bus("AddMatch", &rule).map_err(text)?;
    ask(bus, &watch, CALL).await?;
    loop {
        // The service runs in no session. This is then the one that the person sees.
        let path = "/org/freedesktop/login1/session/auto";
        let hint = ("org.freedesktop.login1.Session", "LockedHint");
        let answer = ask(bus, &question(login, path, properties, "Get", &hint)?, CALL).await;
        // Without an answer nobody can tell, until the next change.
        if answer.is_ok_and(|a| matches!(a.body().deserialize(), Ok(Value::Bool(true)))) {
            return Ok(());
        }
        // Of any session, and anything about it: the answer above is what counts.
        while (dbus::next(bus).await?.header().member()).is_none_or(|m| m != "PropertiesChanged") {}
    }
}

/// The version of this part of the portal. 0: it does not say.
pub async fn portal_version(
    bus: &mut dbus::Connection,
    portal: &str,
    interface: &str,
) -> Result<u32, String> {
    portal_number(bus, portal, interface, "version").await
}

/// What this part of the portal says about itself. 0: it does not say.
pub async fn portal_number(
    bus: &mut dbus::Connection,
    portal: &str,
    interface: &str,
    name: &str,
) -> Result<u32, String> {
    let get = ("org.freedesktop.DBus.Properties", "Get");
    let number = call(portal, PATH, get.0, get.1, &(interface, name));
    let number = ask(bus, &number, CALL).await?.body();
    let number = number.deserialize::<Value>().map(u32::try_from);
    Ok(number.map_or(0, |n| n.unwrap_or(0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_call_with_far_too_long_an_answer_ends_with_an_error() {
        let (mut connection, mut bus) = dbus::tests::greeted().await;
        let call = dbus::to_bus("GetId", &()).expect("a call");
        let answer = Message::method_return(&call.header()).expect("an answer");
        let answer = answer.sender(BUS_NAME).expect("a sender");
        let answer = answer.build(&"x".repeat(2_000_000)).expect("build");
        let bus = tokio::io::AsyncWriteExt::write_all(&mut bus, answer.data());
        // It does not wait until its time is over.
        let asked = ask(&mut connection, &call, Duration::from_secs(600));
        let both = async { tokio::join!(asked, bus) };
        let (asked, sent) = timeout(dbus::TIMEOUT, both).await.expect("an end");
        sent.expect("write");
        let refused = "the desktop refused: org.freedesktop.DBus.Error.LimitsExceeded";
        assert_eq!(asked.map(|_| ()), Err(refused.to_owned()));
    }

    #[tokio::test]
    async fn only_a_real_lock_of_this_session_counts() {
        use tokio::io::AsyncWriteExt;
        let (mut connection, mut bus) = dbus::tests::greeted().await;
        let login = async {
            let watch = dbus::tests::message(&mut bus).await;
            assert!(watch.header().member().is_some_and(|m| m == "AddMatch"));
            assert!(watch.header().interface().is_some_and(|i| i == BUS_NAME));
            let rule = "type='signal',sender='org.freedesktop.login1',interface='org.freedesktop.DBus.Properties',\
                        path_namespace='/org/freedesktop/login1/session'";
            assert_eq!(watch.body().deserialize::<&str>(), Ok(rule));
            let done = Message::method_return(&watch.header()).expect("a reply");
            let done = done.sender(BUS_NAME).expect("a sender").build(&());
            // Locked between the two: it has to ask after it listens.
            bus.write_all(done.expect("build").data())
                .await
                .expect("write");
            // No login service, a dark screen or another session, and then the lock.
            for hint in [None, Some(false), Some(true)] {
                let asked = dbus::tests::message(&mut bus).await;
                let (path, body) = (asked.header().path().map(ToString::to_string), asked.body());
                let names = body.deserialize::<(&str, &str)>().expect("two names");
                assert_eq!(names, ("org.freedesktop.login1.Session", "LockedHint"));
                let header = asked.header();
                let to = [
                    header.destination().map(ToString::to_string),
                    header.interface().map(ToString::to_string),
                ];
                let wanted = ["org.freedesktop.login1", "org.freedesktop.DBus.Properties"];
                assert_eq!(to, wanted.map(|to| Some(to.to_owned())));
                assert!(header.primary().flags().contains(Flags::NoAutoStart));
                assert_eq!(
                    path.as_deref(),
                    Some("/org/freedesktop/login1/session/auto")
                );
                let answer = match hint {
                    Some(is) => {
                        let answer = Message::method_return(&asked.header()).expect("a reply");
                        answer
                            .sender(":1.4")
                            .expect("a sender")
                            .build(&Value::Bool(is))
                    }
                    None => {
                        let name = "org.freedesktop.DBus.Error.ServiceUnknown";
                        let answer = Message::error(&asked.header(), name).expect("an error");
                        answer.sender(BUS_NAME).expect("a sender").build(&"")
                    }
                };
                bus.write_all(answer.expect("build").data())
                    .await
                    .expect("write");
                if hint == Some(true) {
                    return bus;
                }
                // It goes on, and asks only when something has changed.
                let quiet = dbus::tests::message(&mut bus);
                let quiet = timeout(Duration::from_millis(50), quiet).await;
                assert!(quiet.is_err(), "it asks without a reason");
                let changed = Message::signal(
                    "/org/freedesktop/login1/session/_32",
                    "org.freedesktop.DBus.Properties",
                    "PropertiesChanged",
                );
                let changed = changed.expect("a signal").build(&()).expect("build");
                bus.write_all(changed.data()).await.expect("write");
            }
            bus
        };
        let both = async { tokio::join!(until_locked(&mut connection), login) };
        let (locked, _bus) = timeout(dbus::TIMEOUT, both).await.expect("an end");
        assert_eq!(locked, Ok(()));
    }
}
