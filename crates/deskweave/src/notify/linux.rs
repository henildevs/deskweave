// SPDX-License-Identifier: GPL-3.0-only

//! The desktop's notification service, over D-Bus (`org.freedesktop.Notifications`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::OsString;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::rc::Rc;
use std::time::{Duration, Instant};

use log::debug;
use tokio::net::UnixStream;
use tokio::sync::Notify;
use zbus::address::transport::{Transport, UnixSocket};
use zbus::connection::Builder;
use zbus::export::futures_core::Stream;
use zbus::export::serde::Serialize;
use zbus::message::{Flags, Type};
use zbus::zvariant::{DynamicType, Value};
use zbus::{Address, Message, MessageStream};

use super::{Event, Job, PopUp};
use crate::devices::Registry;

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const BUS_NAME: &str = "org.freedesktop.DBus";
const TIMEOUT: Duration = Duration::from_secs(3);
/// Only what the service itself sends, and when another one takes its place.
const RULES: [&str; 2] = [
    "type='signal',sender='org.freedesktop.Notifications',path='/org/freedesktop/Notifications',\
     interface='org.freedesktop.Notifications'",
    "type='signal',sender='org.freedesktop.DBus',member='NameOwnerChanged',\
     arg0='org.freedesktop.Notifications'",
];

/// A text for the user. It never holds a text of D-Bus, which can quote what we sent.
pub type Problem = &'static str;
const NO_BUS: Problem = "there is no session bus";
const LOST: Problem = "the connection to the session bus was lost";
const NOT_ANSWERING: Problem = "the notification service of this desktop is not answering";
const NO_SERVICE: Problem = "this desktop has no notification service that works";
/// Only this pop-up does not come. The next one can.
const REFUSED: Problem = "it was refused, or came at a bad moment";

/// Where the session bus is, if it is a Unix socket. The way of `zbus` to find out and to connect
/// needs a second thread.
pub fn bus_path() -> Result<PathBuf, Problem> {
    let address = Address::session().map_err(|_| NO_BUS)?;
    match address.transport() {
        Transport::Unix(unix) => match unix.path() {
            UnixSocket::File(path) => Ok(path.clone()),
            UnixSocket::Abstract(name) => {
                let mut path = OsString::from("\0");
                path.push(name);
                Ok(path.into())
            }
            _ => Err(NO_BUS),
        },
        _ => Err(NO_BUS),
    }
}

/// Shows the pop-ups, one after the other, until receiving is turned off.
pub async fn run(registry: Rc<RefCell<Registry>>, wake: Rc<Notify>, path: PathBuf) {
    let mut on_event = |event| registry.borrow_mut().on_pop_up_event(event);
    // Only from the first pop-up on.
    let mut bus: Option<Bus> = None;
    loop {
        let job = registry.borrow_mut().next_pop_up_job();
        let result = match (job, &mut bus) {
            (Job::Stop, _) => return,
            (Job::Wait(_), None) => {
                wake.notified().await;
                Ok(())
            }
            (Job::Wait(turn), Some(bus)) => tokio::select! {
                () = wake.notified() => Ok(()),
                () = tokio::time::sleep_until(turn.unwrap_or_else(Instant::now).into()),
                    if turn.is_some() => Ok(()),
                event = bus.event() => event.map(&mut on_event),
            },
            (Job::Close(_), None) => Ok(()),
            (Job::Close(id), Some(bus)) => bus.close(id).await,
            (Job::Show(pop_up), _) => {
                let is_on = || registry.borrow().notifications.is_on();
                let id = show(&mut bus, &path, &pop_up, &is_on, &mut on_event).await;
                id.map(|id| registry.borrow_mut().pop_up_is_shown(id, *pop_up))
            }
        };
        match result {
            Ok(()) => {}
            Err(REFUSED) => debug!("notifications: no pop-up: {REFUSED}"),
            Err(problem) => {
                if problem == LOST {
                    bus = None;
                }
                (registry.borrow_mut()).pop_up_failed(problem, bus.is_none());
            }
        }
    }
}

/// One pop-up when the pointer went to another computer for the first time. It has its own
/// connection, because receiving may be off. Without a notification service nothing happens.
pub async fn say_where(name: String) {
    let pop_up = PopUp {
        title: format!("The pointer is on {name}"),
        from: "Press Right Alt twice to come back.".to_owned(),
        device_name: name,
        ..PopUp::default()
    };
    let show = async { show(&mut None, &bus_path()?, &pop_up, &|| true, &mut |_| ()).await };
    if let Err(problem) = show.await {
        debug!("kvm: no pop-up: {problem}");
    }
}

/// `is_wanted`: asked once more just before, because to find the service can take seconds.
async fn show(
    bus: &mut Option<Bus>,
    path: &Path,
    pop_up: &PopUp,
    is_wanted: &dyn Fn() -> bool,
    on_event: &mut dyn FnMut(Event),
) -> Result<u32, Problem> {
    let bus = match bus {
        Some(bus) => bus,
        None => bus.insert(Bus::connect(path).await?),
    };
    bus.show(pop_up, is_wanted, on_event).await
}

struct Bus {
    /// Everything that arrives, in order: an answer never overtakes a signal.
    stream: MessageStream,
    /// `None`: not asked yet, or another one took over.
    service: Option<Service>,
    /// The numbers of the calls of `Notify` that were not answered in time.
    late: Vec<NonZeroU32>,
}

/// What we know about the notification service.
#[derive(Clone, Default)]
struct Service {
    /// The unique name of its connection. Nobody else ever gets it.
    name: String,
    markup: bool,
    actions: bool,
    replies: bool,
}

impl Bus {
    async fn connect(path: &Path) -> Result<Self, Problem> {
        let connect = async {
            let socket = UnixStream::connect(path).await.map_err(|_| NO_BUS)?;
            let connection = Builder::unix_stream(socket).max_queued(8).build();
            let mut bus = Self {
                stream: connection.await.map_err(|_| NO_BUS)?.into(),
                service: None,
                late: Vec::new(),
            };
            for rule in RULES {
                let add = to_bus("AddMatch", &rule);
                bus.call(add, &mut |_| ()).await.map_err(|_| NO_BUS)?;
            }
            Ok(bus)
        };
        let result = tokio::time::timeout(TIMEOUT, connect).await;
        result.unwrap_or(Err(NOT_ANSWERING))
    }

    async fn next(&mut self) -> Result<Message, Problem> {
        let stream = &mut self.stream;
        let next = std::future::poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx)).await;
        next.and_then(Result::ok).ok_or(LOST)
    }

    /// Sends one call and waits for its answer. What happens meanwhile goes to `on_event`.
    async fn call(
        &mut self,
        message: Call,
        on_event: &mut dyn FnMut(Event),
    ) -> Result<Message, Problem> {
        let message = message.map_err(|_| REFUSED)?;
        self.send(&message).await?;
        let serial = message.primary_header().serial_num();
        let to = message.header().destination().map(ToString::to_string);
        let answer = async {
            loop {
                let message = self.next().await?;
                let header = message.header();
                // Any program can send us an answer that nobody asked it for.
                let sender = header.sender().map(|s| s.as_str());
                if header.reply_serial() == Some(serial)
                    && (sender == Some(BUS_NAME) || sender == to.as_deref())
                {
                    match message.message_type() {
                        Type::MethodReturn => return Ok(message),
                        Type::Error => return Err(REFUSED),
                        _ => {}
                    }
                }
                self.read(&message).into_iter().for_each(&mut *on_event);
            }
        };
        let answer = tokio::time::timeout(TIMEOUT, answer).await;
        answer.unwrap_or_else(|_| {
            if message.header().member().is_some_and(|m| m == "Notify") {
                self.late.push(serial);
            }
            Err(NOT_ANSWERING)
        })
    }

    async fn send(&self, message: &Message) -> Result<(), Problem> {
        let connection = zbus::Connection::from(&self.stream);
        let send = tokio::time::timeout(TIMEOUT, connection.send(message)).await;
        // Half a message may be out.
        send.ok().and_then(Result::ok).ok_or(LOST)
    }

    fn read(&mut self, message: &Message) -> Option<Event> {
        let (header, body) = (message.header(), message.body());
        let (sender, kind) = (header.sender()?.as_str(), message.message_type());
        let member = header.member().map_or("", |m| m.as_str());
        if (kind, member, sender) == (Type::Signal, "NameOwnerChanged", BUS_NAME) {
            (self.service, self.late) = (None, Vec::new());
            return Some(Event::NewService);
        }
        // Any program can send us a signal, without the rules above.
        if self.service.as_ref().is_none_or(|s| s.name != sender) {
            return None;
        }
        if kind == Type::MethodReturn {
            let serial = header.reply_serial()?;
            let at = self.late.iter().position(|late| *late == serial)?;
            self.late.swap_remove(at);
            let id = body.deserialize().ok()?;
            return Some(Event::TooLate { id });
        }
        if kind != Type::Signal {
            return None;
        }
        match member {
            "ActionInvoked" => {
                let (id, key) = body.deserialize::<(u32, &str)>().ok()?;
                let button = key.strip_prefix('a')?.parse().ok()?;
                Some(Event::Pressed { id, button })
            }
            "NotificationReplied" => {
                let (id, text) = body.deserialize::<(u32, &str)>().ok()?;
                let text = text.to_owned();
                Some(Event::Replied { id, text })
            }
            "NotificationClosed" => {
                let (id, reason) = body.deserialize::<(u32, u32)>().ok()?;
                let timed_out = reason == 1;
                Some(Event::Closed { id, timed_out })
            }
            _ => None,
        }
    }

    /// Waits until the user does something with one of the pop-ups.
    async fn event(&mut self) -> Result<Event, Problem> {
        loop {
            let message = self.next().await?;
            if let Some(event) = self.read(&message) {
                return Ok(event);
            }
        }
    }

    /// Finds out which program is the notification service, and what it can do.
    async fn ask(&mut self, on_event: &mut dyn FnMut(Event)) -> Result<Service, Problem> {
        // Some desktops start it only when it is needed. It can run and refuse this.
        let start = to_bus("StartServiceByName", &(NAME, 0u32));
        let _ = self.call(start, on_event).await;
        let name = self.call(to_bus("GetNameOwner", &NAME), on_event).await?;
        let name: String = name.body().deserialize().map_err(|_| REFUSED)?;
        self.service = Some(Service {
            name: name.clone(),
            ..Service::default()
        });
        let can = to_service(&name, "GetCapabilities", &());
        let can = self.call(can, on_event).await?;
        let can: Vec<String> = can.body().deserialize().map_err(|_| REFUSED)?;
        let can = |what| can.iter().any(|c| c == what);
        let about = to_service(&name, "GetServerInformation", &());
        let about = self.call(about, on_event).await?;
        let about: (String, String, String, String) =
            about.body().deserialize().map_err(|_| REFUSED)?;
        let service = Service {
            name,
            markup: can("body-markup"),
            actions: can("actions"),
            replies: can("actions") && can("inline-reply"),
        };
        on_event(Event::Service {
            replies: service.replies,
            // GNOME shows each change like a new one.
            updates: about.0 != "gnome-shell",
        });
        if self.service.is_some() {
            self.service = Some(service.clone());
        }
        Ok(service)
    }

    /// Returns the number that the desktop gave it.
    async fn show(
        &mut self,
        pop_up: &PopUp,
        is_wanted: &dyn Fn() -> bool,
        on_event: &mut dyn FnMut(Event),
    ) -> Result<u32, Problem> {
        let service = match &self.service {
            Some(service) => service.clone(),
            None => {
                let asked = self.ask(on_event).await;
                asked
                    .inspect_err(|_| self.service = None)
                    .map_err(|problem| {
                        if problem == REFUSED {
                            NO_SERVICE
                        } else {
                            problem
                        }
                    })?
            }
        };
        if !is_wanted() {
            return Err(REFUSED);
        }
        let id = self.notify(&service, pop_up, on_event).await?;
        // Another service took over meanwhile, or the same one again. Whose number is it?
        self.service.is_some().then_some(id).ok_or(REFUSED)
    }

    async fn notify(
        &mut self,
        service: &Service,
        pop_up: &PopUp,
        on_event: &mut dyn FnMut(Event),
    ) -> Result<u32, Problem> {
        let body = body(&pop_up.from, &pop_up.text, service.markup);
        let labels: Vec<String> = pop_up.buttons.iter().map(|b| super::button(b)).collect();
        let mut actions = Vec::new();
        if service.actions {
            for (key, label) in ["a0", "a1", "a2"].into_iter().zip(&labels) {
                actions.extend([key, label]);
            }
        }
        if pop_up.can_reply && service.replies {
            actions.extend(["inline-reply", "Reply"]);
        }
        let mut hints = HashMap::from([
            ("urgency", Value::U8(1)),
            // Else one click makes GNOME close all of ours.
            ("resident", Value::Bool(true)),
            // KDE Connect on this computer does not send it back to the phone.
            (
                "x-kdeconnect-source-device",
                Value::from(&pop_up.device_name),
            ),
        ]);
        if let Some(icon) = pop_up.icon.as_ref().and_then(|i| i.to_str()) {
            hints.insert("image-path", Value::from(icon));
        }
        let (app, icon, expires) = (super::OWN_APP, "", -1);
        let arguments = (
            app,
            pop_up.replaces,
            icon,
            &pop_up.title,
            &body,
            actions,
            hints,
            expires,
        );
        let notify = to_service(&service.name, "Notify", &arguments);
        let answer = self.call(notify, on_event).await?;
        answer.body().deserialize().map_err(|_| REFUSED)
    }

    /// Does not wait: the answer says nothing that we need.
    async fn close(&mut self, id: u32) -> Result<(), Problem> {
        let Some(service) = &self.service else {
            return Ok(());
        };
        let message = Message::method_call(PATH, "CloseNotification")
            .and_then(|m| m.with_flags(Flags::NoReplyExpected))
            .and_then(|m| m.destination(&*service.name)?.interface(NAME)?.build(&id))
            .map_err(|_| REFUSED)?;
        self.send(&message).await
    }
}

type Call = zbus::Result<Message>;

fn to_bus(method: &str, body: &(impl Serialize + DynamicType)) -> Call {
    let message = Message::method_call("/org/freedesktop/DBus", method)?;
    message.destination(BUS_NAME)?.build(body)
}

/// To its unique name, so that no other service gets what belongs to this one.
fn to_service(name: &str, method: &str, body: &(impl Serialize + DynamicType)) -> Call {
    let message = Message::method_call(PATH, method)?;
    message.destination(name)?.interface(NAME)?.build(body)
}

/// The specification allows markup in the body only, and only some desktops read it.
fn body(from: &str, text: &str, markup: bool) -> String {
    let mut body = format!("{from}\n{text}");
    body.truncate(body.trim_end().len());
    if !markup {
        return body;
    }
    // GNOME shows the entities of quotes as they are.
    let body = body.replace('&', "&amp;").replace('<', "&lt;");
    body.replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_desktop_that_reads_markup_gets_it_escaped() {
        let (from, text) = ("Chat <b> · Phone", "a & b\n<a href=\"x\">&amp;</a>");
        let plain = "Chat <b> · Phone\na & b\n<a href=\"x\">&amp;</a>";
        assert_eq!(body(from, text, false), plain);
        let escaped = "Chat &lt;b&gt; · Phone\na &amp; b\n&lt;a href=\"x\"&gt;&amp;amp;&lt;/a&gt;";
        assert_eq!(body(from, text, true), escaped);
        assert_eq!(body("Chat", "", true), "Chat");
    }
}
