// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: shared/traymenu.js

//! The icon in the Linux panel (`org.kde.StatusNotifierItem`) and its menu
//! (`com.canonical.dbusmenu`), on a D-Bus connection of their own. Over the same one go two pop-ups:
//! when somebody wants to connect, and about files that are dragged over the edge.

use deskweave_core::name;
use std::collections::HashMap;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use log::info;
use zbus::Message;
use zbus::export::serde::{Serialize, Serializer};
use zbus::message::{Builder, Flags, Type};
use zbus::zvariant::{
    self, Array, Dict, ObjectPath, SerializeValue, Signature, Structure, StructureBuilder,
    Type as _, Value,
};

use crate::changes::Changes;
use crate::dbus::{self, BUS_NAME, NO_BUS, Problem, TIMEOUT, to_bus};

const ITEM: &str = "org.kde.StatusNotifierItem";
/// Where every panel looks for it.
const ITEM_PATH: &str = "/StatusNotifierItem";
const MENU: &str = "com.canonical.dbusmenu";
const MENU_PATH: &str = "/MenuBar";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
/// It knows all icons, and the panels ask it.
const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";
const FILE_MANAGER: &str = "org.freedesktop.FileManager1";
const FILE_MANAGER_PATH: &str = "/org/freedesktop/FileManager1";
const RULES: [&str; 3] = [
    "type='signal',sender='org.freedesktop.DBus',member='NameOwnerChanged',\
     arg0='org.kde.StatusNotifierWatcher'",
    "type='signal',sender='org.freedesktop.DBus',member='NameOwnerChanged',\
     arg0='org.freedesktop.Notifications'",
    "type='signal',sender='org.freedesktop.Notifications',\
     interface='org.freedesktop.Notifications'",
];
/// Many changes at once are one new look.
const PAUSE: Duration = Duration::from_millis(250);
const MAX_STOPS: usize = 8;
/// After a failure.
const AGAIN: Duration = Duration::from_secs(30);
/// For a desktop that is slow to say the number of a pop-up. Else it takes no time.
pub const TIME_TO_LEAVE: Duration = Duration::from_millis(1500);
/// What a panel sends is far smaller. A larger one would need a hundred times its size to read.
const MAX_BODY: u32 = 16 * 1024;
/// So that nobody in the network can fill the screen. For each of the two kinds.
const BETWEEN_POP_UPS: Duration = Duration::from_secs(10);

/// What there is to see.
#[derive(Default)]
pub struct View {
    pub paused: bool,
    /// The names of the paired devices that are here.
    pub connected: Vec<String>,
    /// "home", or with the name of the other device "driving" or "driven".
    pub pointer: (&'static str, String),
    /// The number of each transfer, the name of the device, and whether it comes from there.
    pub moving: Vec<(u64, String, bool)>,
    /// Whether there is a window to open.
    pub window: bool,
    /// Those who want to connect now.
    pub requests: Vec<Request>,
    /// About dragged files.
    pub note: Option<Note>,
    /// When there will be something else to see, if nothing changes before.
    pub again: Option<Instant>,
}

/// What a pop-up says about dragged files.
pub struct Note {
    /// Another drag has a higher one.
    pub number: u64,
    pub stage: Stage,
    pub title: String,
    pub body: String,
    /// What "Show in folder" shows.
    pub files: Vec<PathBuf>,
}

/// A pop-up goes only on from one to the next, so each drag changes it twice at most.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    /// The button is still held.
    #[default]
    Held,
    #[cfg_attr(not(feature = "drag"), expect(dead_code))]
    OnTheWay,
    /// It stays until the user closes it. All others go when there is nothing more to say.
    End,
}

pub struct Request {
    /// The ID of the device and the code: another request has another code.
    pub key: (String, String),
    pub name: String,
    pub is_phone: bool,
}

/// What the user wants.
#[derive(Debug, PartialEq)]
pub enum Press {
    GoHome,
    Stop(u64),
    Pause(bool),
    Open,
    Quit,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum State {
    #[default]
    Nobody,
    Connected,
    /// The pointer is on the other one.
    Away,
    /// The other one uses this computer.
    Used,
    Moving,
    Off,
}

impl View {
    fn state(&self) -> State {
        match self.pointer.0 {
            _ if self.paused => State::Off,
            "driving" => State::Away,
            "driven" => State::Used,
            _ if !self.moving.is_empty() => State::Moving,
            _ if !self.connected.is_empty() => State::Connected,
            _ => State::Nobody,
        }
    }

    fn menu(&self) -> Vec<Item> {
        let device = &self.pointer.1;
        let how = match self.state() {
            State::Off => "Turned off for now".to_owned(),
            State::Away => format!("The pointer is on {device}"),
            State::Used => format!("{device} uses this computer"),
            _ if self.connected.is_empty() => "Nobody is here".to_owned(),
            _ => format!("Connected: {}", self.connected.join(", ")),
        };
        let mut items = vec![Item::text(HOW, how)];
        if self.state() == State::Away {
            items.push(Item::button(GO_HOME, "Bring the pointer back"));
        }
        if !self.moving.is_empty() {
            items.push(Item::line(LINE));
        }
        for (transfer, device, comes) in self.moving.iter().take(MAX_STOPS) {
            // Its own number, so that a click on an old menu never stops another one.
            if let Ok(id) = i32::try_from(transfer + FIRST_STOP) {
                let what = if *comes {
                    "receiving from"
                } else {
                    "sending to"
                };
                items.push(Item::button(id, &format!("Stop {what} {device}")));
            }
        }
        items.push(Item::line(LINE + 1));
        items.push(if self.paused {
            Item::button(GO_ON, "Turn on again")
        } else {
            Item::button(PAUSE_ALL, "Turn off for now")
        });
        if self.window {
            items.push(Item::button(OPEN, concat!("Open ", name!())));
        }
        let quit = "Quit (this computer cannot be reached then)";
        items.push(Item::button(QUIT, quit));
        items
    }
}

const HOW: i32 = 1;
const GO_HOME: i32 = 2;
/// Two numbers, so that a click on an old menu never does the opposite.
const PAUSE_ALL: i32 = 3;
const GO_ON: i32 = 8;
const OPEN: i32 = 4;
const QUIT: i32 = 5;
const LINE: i32 = 6;
const FIRST_STOP: u64 = 100;

#[derive(Debug, PartialEq)]
struct Item {
    id: i32,
    /// Empty: a line between two parts.
    label: String,
    enabled: bool,
}

impl Item {
    /// One `_` would mark the next letter as a shortcut.
    fn text(id: i32, label: String) -> Self {
        Self {
            id,
            label: label.replace('_', "__"),
            enabled: false,
        }
    }

    fn button(id: i32, label: &str) -> Self {
        let text = Self::text(id, label.to_owned());
        Self {
            enabled: true,
            ..text
        }
    }

    fn line(id: i32) -> Self {
        Self::text(id, String::new())
    }

    fn properties(&self) -> Entries {
        if self.label.is_empty() {
            return vec![("type", "separator".into())];
        }
        let label = self.label.clone().into();
        vec![("label", label), ("enabled", self.enabled.into())]
    }
}

type Entries = Vec<(&'static str, Value<'static>)>;

/// Shows the icon while it is on, until the daemon stops. `view`: `None` while it is off. `shown`
/// hears whether there is a panel for it, often without a change. `wait`: for tests, in place of the
/// two long times.
pub async fn run(
    changes: &Changes,
    view: impl Fn() -> Option<View>,
    press: impl Fn(Press),
    stops: impl Fn() -> bool,
    shown: impl Fn(bool),
    wait: Option<Duration>,
) {
    let view = || if stops() { None } else { view() };
    let mut changed = changes.subscribe();
    let mut is_first = true;
    loop {
        while view().is_none() {
            is_first = true;
            if stops() {
                return;
            }
            let _ = changed.changed().await;
        }
        if let Err(problem) = show(changes, &view, &press, &shown, wait, &mut is_first).await {
            if is_first {
                info!("no icon in the panel: {problem}");
            }
            shown(false);
            // Once by itself, because the desktop can start after us. Then only when something
            // changes: a daemon at rest does not wake up.
            let mut later = changes.subscribe();
            let again = async {
                tokio::time::sleep(wait.unwrap_or(AGAIN)).await;
                if !is_first {
                    let _ = later.changed().await;
                }
            };
            let off = async {
                while view().is_some() {
                    let _ = changed.changed().await;
                    tokio::time::sleep(PAUSE).await;
                }
            };
            tokio::select! {
                () = again => {}
                () = off => {}
            }
            is_first = false;
        }
    }
}

/// Until it is turned off.
async fn show(
    changes: &Changes,
    view: &impl Fn() -> Option<View>,
    press: &impl Fn(Press),
    shown: &impl Fn(bool),
    wait: Option<Duration>,
    is_first: &mut bool,
) -> Result<(), Problem> {
    let connect = async { dbus::connect(&dbus::bus_path()?).await };
    let connected = tokio::time::timeout(TIMEOUT, connect).await;
    let mut stream = connected.unwrap_or(Err(NO_BUS))?;
    // The next loss is a new one.
    *is_first = true;
    let connection = zbus::Connection::from(&stream);
    let name = connection.unique_name().map(ToString::to_string);
    let mut icon = Icon {
        name: name.unwrap_or_default(),
        out: RULES
            .iter()
            .filter_map(|r| to_bus("AddMatch", r).ok())
            .collect(),
        between_pop_ups: wait.unwrap_or(BETWEEN_POP_UPS),
        ..Icon::default()
    };
    let mut changed = changes.subscribe();
    // Before anything is read: else a panel that comes now gets an empty menu.
    let Some(first) = view() else { return Ok(()) };
    // How a drag ended before this connection may have been told long ago.
    let ended = first.note.as_ref().filter(|n| n.stage == Stage::End);
    icon.said = ended.map_or_else(Default::default, |n| (n.number, n.stage));
    icon.update(first);
    icon.register();
    icon.send(to_bus("NameHasOwner", &WATCHER));
    let mut next_look = Instant::now() + PAUSE;
    loop {
        for message in std::mem::take(&mut icon.out) {
            dbus::send(&stream, &message).await?;
        }
        icon.wishes.drain(..).for_each(press);
        icon.has_panel.into_iter().for_each(shown);
        let again = icon.view.again;
        let look = async {
            tokio::time::sleep_until(next_look.into()).await;
            let again = async {
                match again {
                    Some(at) => tokio::time::sleep_until(at.into()).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                _ = changed.changed() => {}
                () = again => {}
            }
        };
        let turn = [icon.next_request(), icon.next_note()];
        let turn = turn.into_iter().flatten().min();
        tokio::select! {
            message = dbus::next(&mut stream) => icon.read(&message?),
            () = look => {
                let Some(view) = view() else { break };
                icon.update(view);
                next_look = Instant::now() + PAUSE;
            }
            () = tokio::time::sleep_until(turn.unwrap_or_else(Instant::now).into()),
                if turn.is_some() => icon.show_pop_ups(),
        }
    }
    // A pop-up would stay with a button that does nothing.
    for kind in [REQUEST, FILES] {
        icon.close_pop_up(kind);
    }
    let leave = async {
        loop {
            for message in std::mem::take(&mut icon.out) {
                dbus::send(&stream, &message).await?;
            }
            if icon.pop_ups.iter().all(Option::is_none) {
                return Ok(());
            }
            icon.read(&dbus::next(&mut stream).await?);
        }
    };
    let left = tokio::time::timeout(TIME_TO_LEAVE, leave).await;
    left.unwrap_or(Ok(()))
}

#[derive(Default)]
struct Icon {
    /// Of our connection.
    name: String,
    /// What goes out next.
    out: Vec<Message>,
    /// What the user has clicked.
    wishes: Vec<Press>,
    /// `None`: the bus has not answered yet.
    has_panel: Option<bool>,
    view: View,
    items: Vec<Item>,
    /// Of the menu.
    revision: u32,
    /// One [`REQUEST`] and one about [`FILES`].
    pop_ups: [Option<PopUp>; 2],
    /// The request that has the pop-up.
    asks: (String, String),
    /// The requests that had their pop-up.
    told: Vec<(String, String)>,
    /// What the pop-up about files said last, and of which drag.
    said: (u64, Stage),
    /// When the last ones came, not counting their changes.
    last: [Option<Instant>; 2],
    between_pop_ups: Duration,
}

const REQUEST: usize = 0;
const FILES: usize = 1;

/// One on the screen.
struct PopUp {
    /// Of our last call for it.
    serial: NonZeroU32,
    /// Its number, and the unique name of the program that shows it.
    shown: Option<(u32, String)>,
    /// That program is the notification service.
    is_sure: bool,
    /// It is closed as soon as we know its number.
    is_over: bool,
    /// What its button shows, and what lets the file manager come to the front.
    files: Vec<PathBuf>,
    token: String,
}

impl Icon {
    /// Only a text that D-Bus does not allow could make a message fail, and there is none.
    fn send(&mut self, message: zbus::Result<Message>) {
        self.out.extend(message);
    }

    /// If no panel shows icons, the bus drops this.
    fn register(&mut self) {
        let path = "/StatusNotifierWatcher";
        let call = call(WATCHER, path, WATCHER, "RegisterStatusNotifierItem")
            .and_then(|m| m.with_flags(Flags::NoAutoStart));
        self.send(build(call, vec![self.name.clone().into()]));
    }

    /// Tells the panel only what is new for it.
    fn update(&mut self, view: View) {
        let (before, items) = (self.view.state(), view.menu());
        self.view = view;
        if self.view.state() != before {
            for name in ["NewIcon", "NewToolTip"] {
                self.send(build(Message::signal(ITEM_PATH, ITEM, name), Vec::new()));
            }
        }
        if items != self.items {
            self.items = items;
            self.revision += 1;
            let signal = Message::signal(MENU_PATH, MENU, "LayoutUpdated");
            self.send(build(signal, vec![self.revision.into(), 0i32.into()]));
        }
        let waits = |key: &(String, String)| self.view.requests.iter().any(|r| r.key == *key);
        self.told.retain(waits);
        if !waits(&self.asks) {
            self.close_pop_up(REQUEST);
        }
        let now = self.view.note.as_ref().map(|note| note.number);
        if self.said.1 != Stage::End && now != Some(self.said.0) {
            self.close_pop_up(FILES);
        }
    }

    fn after_a_pause(&self, kind: usize) -> Instant {
        self.last[kind].map_or_else(Instant::now, |last| last + self.between_pop_ups)
    }

    /// When the next request may show itself. One pop-up at a time.
    fn next_request(&self) -> Option<Instant> {
        let is_new = |r: &Request| !self.told.contains(&r.key);
        let waits = self.pop_ups[REQUEST].is_none() && self.view.requests.iter().any(is_new);
        waits.then(|| self.after_a_pause(REQUEST))
    }

    /// When the news about dragged files may show itself. A change of the same drag does not wait, except
    /// for the number of the pop-up.
    fn next_note(&self) -> Option<Instant> {
        let note = self.view.note.as_ref()?;
        let has_number = self.pop_ups[FILES]
            .as_ref()
            .is_none_or(|p| p.shown.is_some());
        let is_new = (note.number, note.stage) > self.said;
        (has_number && is_new).then(|| match note.number == self.said.0 {
            true => Instant::now(),
            false => self.after_a_pause(FILES),
        })
    }

    fn show_pop_ups(&mut self) {
        let is_due = |at: Option<Instant>| at.is_some_and(|at| at <= Instant::now());
        if is_due(self.next_request()) {
            self.show_request();
        }
        if is_due(self.next_note()) {
            self.show_note();
        }
    }

    /// The one about files is always the same one, as long as it is there: so its button never belongs to
    /// something that is forgotten.
    fn show_note(&mut self) {
        let Some(note) = self.view.note.take() else {
            return;
        };
        if note.number != self.said.0 {
            self.last[FILES] = Some(Instant::now());
        }
        self.said = (note.number, note.stage);
        let actions = match note.files.is_empty() {
            true => Vec::new(),
            false => vec!["show", "Show in folder"],
        };
        self.notify(FILES, note.title, note.body, actions);
        if let Some(pop_up) = &mut self.pop_ups[FILES] {
            pop_up.files = note.files;
        }
    }

    /// There is no "Yes" in it: that is worth nothing before the user has seen the code.
    fn show_request(&mut self) {
        let mut requests = self.view.requests.iter();
        let Some(request) = requests.find(|r| !self.told.contains(&r.key)) else {
            return;
        };
        let kind = if request.is_phone {
            "phone"
        } else {
            "computer"
        };
        let name = &request.name;
        let title = format!("A {kind} that calls itself \u{201c}{name}\u{201d} wants to connect");
        let (body, actions) = if self.view.window {
            let body = concat!("Compare the code in ", name!(), " before you accept.");
            (body, vec!["look", "Look"])
        } else {
            ("To see the code, type:  deskweave devices", Vec::new())
        };
        self.asks = request.key.clone();
        self.told.push(request.key.clone());
        self.last[REQUEST] = Some(Instant::now());
        self.notify(REQUEST, title, body.to_owned(), actions);
    }

    /// Shows a pop-up, or changes the one of this kind that is there.
    fn notify(&mut self, kind: usize, title: String, body: String, actions: Vec<&'static str>) {
        let before = self.pop_ups[kind].take().and_then(|p| p.shown);
        // Resident: else one click makes GNOME close all of ours.
        let hints = vec![("urgency", Value::U8(1)), ("resident", true.into())];
        let notify = Message::method_call(NOTIFICATIONS_PATH, "Notify")
            .and_then(|m| m.destination(NOTIFICATIONS)?.interface(NOTIFICATIONS));
        let arguments = vec![
            name!().into(),
            before.map_or(0, |shown| shown.0).into(),
            "".into(),
            title.into(),
            body.into(),
            actions.into(),
            dict(hints),
            (-1i32).into(),
        ];
        let notify = build(notify, arguments);
        self.pop_ups[kind] = notify.as_ref().ok().map(|notify| PopUp {
            serial: notify.primary_header().serial_num(),
            shown: None,
            is_sure: false,
            is_over: false,
            files: Vec::new(),
            token: String::new(),
        });
        self.send(notify);
    }

    /// The file manager comes by itself if it does not run yet. Nobody waits for it.
    fn show_files(&mut self, files: &[PathBuf], token: String) {
        let files: Vec<String> = files.iter().map(|path| uri(path)).collect();
        let call = call(FILE_MANAGER, FILE_MANAGER_PATH, FILE_MANAGER, "ShowItems");
        self.send(build(call, vec![files.into(), token.into()]));
    }

    fn close_pop_up(&mut self, kind: usize) {
        if let Some(pop_up) = self.pop_ups[kind].as_mut().filter(|p| p.shown.is_none()) {
            pop_up.is_over = true;
        } else if let Some((id, service)) = self.pop_ups[kind].take().and_then(|p| p.shown) {
            let (path, name) = (NOTIFICATIONS_PATH, NOTIFICATIONS);
            let close = call(&service, path, name, "CloseNotification");
            self.send(build(close, vec![id.into()]));
        }
    }

    /// The answer to one of our two calls for the pop-up: its number, and then who the notification
    /// service is. Any program can send an answer to the first one.
    fn read_answer(&mut self, message: &Message, fields: &[Value]) {
        let header = message.header();
        let sender = header.sender().map_or("", |s| s.as_str());
        let answers = |p: &Option<PopUp>| p.as_ref().map(|p| p.serial) == header.reply_serial();
        let Some(kind) = self.pop_ups.iter().position(answers) else {
            return;
        };
        let Some(pop_up) = &mut self.pop_ups[kind] else {
            return;
        };
        let is_answer = message.message_type() == Type::MethodReturn;
        match (&pop_up.shown, fields) {
            (Some((_, service)), _) if sender != BUS_NAME => {}
            (Some((_, service)), [Value::Str(name)]) => {
                pop_up.is_sure = is_answer && name.as_str() == service;
            }
            (Some(_), _) => pop_up.is_sure = false,
            (None, [Value::U32(id)]) if is_answer => {
                pop_up.shown = Some((*id, sender.to_owned()));
                if pop_up.is_over {
                    self.close_pop_up(kind);
                } else if let Ok(ask) = to_bus("GetNameOwner", &NOTIFICATIONS) {
                    pop_up.serial = ask.primary_header().serial_num();
                    self.out.push(ask);
                }
            }
            (None, _) => self.pop_ups[kind] = None,
        }
    }

    /// Any program can send us anything.
    fn read(&mut self, message: &Message) {
        let body = message.body();
        let is_small = message.primary_header().body_len() <= MAX_BODY;
        let fields = is_small.then(|| body.deserialize::<Structure>().ok());
        let fields = fields
            .flatten()
            .map_or_else(Vec::new, Structure::into_fields);
        let header = message.header();
        let sender = header.sender().map(|s| s.as_str());
        let member = header.member().map_or("", |m| m.as_str());
        match (message.message_type(), &fields[..]) {
            (Type::Signal, [Value::Str(name), Value::Str(old), Value::Str(now)])
                if sender == Some(BUS_NAME) && member == "NameOwnerChanged" =>
            {
                if name == WATCHER {
                    self.has_panel = Some(!now.is_empty());
                    if !now.is_empty() {
                        self.register();
                    }
                }
                // What it has shown went with it.
                for pop_up in &mut self.pop_ups {
                    let shown = pop_up.as_ref().and_then(|p| p.shown.as_ref());
                    if name == NOTIFICATIONS && shown.is_some_and(|s| s.1 == old.as_str()) {
                        *pop_up = None;
                    }
                }
            }
            (Type::Signal, [Value::U32(id), what]) => {
                let is_it = |pop_up: &Option<PopUp>| {
                    let pop_up = pop_up.as_ref().filter(|pop_up| pop_up.is_sure);
                    let shown = pop_up.and_then(|pop_up| pop_up.shown.as_ref());
                    shown.is_some_and(|(i, service)| i == id && sender == Some(service))
                };
                let Some(kind) = self.pop_ups.iter().position(is_it) else {
                    return;
                };
                let Some(pop_up) = &mut self.pop_ups[kind] else {
                    return;
                };
                match (member, what) {
                    ("ActionInvoked", Value::Str(key)) if kind == REQUEST && key == "look" => {
                        self.close_pop_up(kind);
                        self.wishes.push(Press::Open);
                    }
                    ("ActionInvoked", Value::Str(key)) if key == "show" => {
                        let (files, token) = (&mut pop_up.files, &mut pop_up.token);
                        let (files, token) = (std::mem::take(files), std::mem::take(token));
                        if !files.is_empty() {
                            self.close_pop_up(kind);
                            self.show_files(&files, token);
                        }
                    }
                    // It comes before the press.
                    ("ActivationToken", Value::Str(token)) => pop_up.token = token.to_string(),
                    ("NotificationClosed", _) => self.pop_ups[kind] = None,
                    _ => {}
                }
            }
            (Type::Signal, _) => {}
            // Of all that we ask the bus, only this has such an answer.
            (Type::MethodReturn, [Value::Bool(there)]) if sender == Some(BUS_NAME) => {
                self.has_panel = Some(*there);
            }
            (Type::MethodReturn | Type::Error, fields) => self.read_answer(message, fields),
            (Type::MethodCall, fields) => {
                let answer = self.answer(message, fields).unwrap_or_else(|| {
                    let name = "org.freedesktop.DBus.Error.UnknownMethod";
                    let text = "There is no such thing here.";
                    build(Message::error(&header, name), vec![text.into()])
                });
                let flags = message.primary_header().flags();
                if !flags.contains(Flags::NoReplyExpected) {
                    self.send(answer);
                }
            }
        }
    }

    /// `None`: not a question that we know.
    fn answer(&mut self, call: &Message, fields: &[Value]) -> Option<zbus::Result<Message>> {
        let header = call.header();
        let path = header.path()?.as_str();
        let of = match (path, header.interface()?.as_str()) {
            (ITEM_PATH | MENU_PATH, PROPERTIES) => PROPERTIES,
            (ITEM_PATH, ITEM) => ITEM,
            (MENU_PATH, MENU) => MENU,
            _ => return None,
        };
        let reply = Message::method_return(&header);
        // 0 is the menu itself.
        let item = |id: i32| match id {
            0 => Some(vec![("children-display", "submenu".into())]),
            _ => (self.items.iter().find(|item| item.id == id)).map(Item::properties),
        };
        let fields = match (of, header.member()?.as_str(), fields) {
            (PROPERTIES, "GetAll", [Value::Str(interface)]) => {
                let all = Body::All(self.properties(interface, path)?);
                return Some(reply.and_then(|r| r.build(&all)));
            }
            (PROPERTIES, "Get", [Value::Str(interface), Value::Str(name)]) => {
                let mut all = self.properties(interface, path)?.into_iter();
                let (_, property) = all.find(|p| p.0 == name.as_str())?;
                return Some(reply.and_then(|r| r.build(&Body::One(property))));
            }
            (ITEM, "Activate", _) => {
                self.wishes.extend(self.view.window.then_some(Press::Open));
                Vec::new()
            }
            (ITEM, "SecondaryActivate" | "ContextMenu" | "Scroll", _) => Vec::new(),
            (MENU, "GetLayout", [Value::I32(parent), ..]) => {
                let child = |i: &Item| layout(i.id, i.properties(), Vec::new());
                let children = self.items.iter().filter(|_| *parent == 0).map(child);
                let layout = layout(*parent, item(*parent)?, children.collect());
                vec![self.revision.into(), layout]
            }
            (MENU, "GetGroupProperties", [Value::Array(ids), _]) => {
                let all = std::iter::once(0).chain(self.items.iter().map(|i| i.id));
                let wanted = all.filter(|id| ids.is_empty() || ids.contains(&(*id).into()));
                let items = wanted.filter_map(|id| Some((id, item(id)?)));
                let items = items.map(|(id, all)| structure(vec![id.into(), dict(all)]));
                vec![array(
                    <(i32, HashMap<&str, Value>)>::SIGNATURE,
                    items.collect(),
                )]
            }
            (MENU, "GetProperty", [Value::I32(id), Value::Str(name)]) => {
                let mut all = item(*id)?.into_iter();
                vec![variant(all.find(|p| p.0 == name.as_str())?.1)]
            }
            (MENU, "Event", event @ [Value::I32(_), Value::Str(_), ..]) => {
                let wish = self.wish(event);
                self.wishes.extend(wish);
                Vec::new()
            }
            (MENU, "EventGroup", [Value::Array(events)]) => {
                let mut unknown = Vec::new();
                for event in events.iter() {
                    let Value::Structure(event) = event else {
                        return None;
                    };
                    if let [Value::I32(id), ..] = event.fields()
                        && item(*id).is_none()
                    {
                        unknown.push((*id).into());
                    }
                    let wish = self.wish(event.fields());
                    self.wishes.extend(wish);
                }
                vec![array(&Signature::I32, unknown)]
            }
            // The panel has heard of all that is new.
            (MENU, "AboutToShow", _) => vec![false.into()],
            (MENU, "AboutToShowGroup", _) => {
                let none = || array(&Signature::I32, Vec::new());
                vec![none(), none()]
            }
            _ => return None,
        };
        Some(build(reply, fields))
    }

    /// What this event asks for, if the menu offers it now.
    fn wish(&self, event: &[Value]) -> Option<Press> {
        let [Value::I32(id), Value::Str(event), ..] = event else {
            return None;
        };
        let item = self.items.iter().find(|item| item.id == *id)?;
        if event != "clicked" || !item.enabled {
            return None;
        }
        Some(match *id {
            GO_HOME => Press::GoHome,
            PAUSE_ALL => Press::Pause(true),
            GO_ON => Press::Pause(false),
            OPEN => Press::Open,
            QUIT => Press::Quit,
            stop => Press::Stop(u64::try_from(stop).ok()? - FIRST_STOP),
        })
    }

    fn properties(&self, interface: &str, path: &str) -> Option<Vec<(&'static str, Property)>> {
        let state = self.view.state();
        let menu = Value::ObjectPath(ObjectPath::from_static_str_unchecked(MENU_PATH));
        let no_picture = array(Picture::SIGNATURE, Vec::new());
        let hint = vec!["".into(), no_picture, name!().into(), state.hint().into()];
        let all = match (path, interface) {
            (ITEM_PATH, ITEM) => vec![
                ("Category", "ApplicationStatus".into()),
                ("Id", "deskweave".into()),
                ("Title", name!().into()),
                ("Status", "Active".into()),
                ("IconName", "".into()),
                ("ToolTip", structure(hint)),
                ("ItemIsMenu", (!self.view.window).into()),
                ("Menu", menu),
            ],
            (MENU_PATH, MENU) => vec![
                ("Version", 3u32.into()),
                ("Status", "normal".into()),
                ("TextDirection", "ltr".into()),
            ],
            _ => return None,
        };
        let all = all
            .into_iter()
            .map(|(name, value)| (name, Property::Value(value)));
        let mut all: Vec<_> = all.collect();
        if path == ITEM_PATH {
            all.push(("IconPixmap", Property::Pixels(pictures(state))));
        }
        Some(all)
    }
}

fn uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut uri = "file://".to_owned();
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            uri.push(char::from(b));
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri
}

/// A call that nobody answers.
fn call<'a>(
    to: &'a str,
    path: &'a str,
    interface: &'a str,
    member: &'a str,
) -> zbus::Result<Builder<'a>> {
    let call = Message::method_call(path, member)?.with_flags(Flags::NoReplyExpected)?;
    call.destination(to)?.interface(interface)
}

/// All messages have the same type of body: each other type is a kilobyte of code or more.
fn build(message: zbus::Result<Builder>, fields: Vec<Value<'static>>) -> zbus::Result<Message> {
    message?.build(&match structure(fields) {
        Value::Structure(body) => Body::Fields(body),
        _ => Body::Empty,
    })
}

fn variant(value: Value) -> Value {
    Value::Value(Box::new(value))
}

fn structure(fields: Vec<Value<'static>>) -> Value<'static> {
    let mut structure = StructureBuilder::new();
    fields
        .into_iter()
        .for_each(|field| structure.push_value(field));
    // It fails only without a field, see `build`.
    structure.build().map_or(Value::U8(0), Value::Structure)
}

fn array(of: &Signature, items: Vec<Value<'static>>) -> Value<'static> {
    let mut array = Array::new(of);
    for item in items {
        // It fails only for another type.
        let _ = array.append(item);
    }
    array.into()
}

fn dict(entries: Entries) -> Value<'static> {
    let mut dict = Dict::new(&Signature::Str, &Signature::Variant);
    for (name, value) in entries {
        let _ = dict.append(name.into(), variant(value));
    }
    dict.into()
}

/// One entry of the menu, with those below it.
fn layout(id: i32, properties: Entries, children: Vec<Value<'static>>) -> Value<'static> {
    let children = children.into_iter().map(variant).collect();
    let children = array(&Signature::Variant, children);
    structure(vec![id.into(), dict(properties), children])
}

enum Property {
    Value(Value<'static>),
    /// As a [`Value`], each byte of a picture would need a hundred.
    Pixels(Vec<Picture>),
}

impl Serialize for Property {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Value(value) => value.serialize(to),
            Self::Pixels(pictures) => SerializeValue(pictures).serialize(to),
        }
    }
}

impl zvariant::Type for Property {
    const SIGNATURE: &'static Signature = &Signature::Variant;
}

enum Body {
    Empty,
    Fields(Structure<'static>),
    One(Property),
    All(Vec<(&'static str, Property)>),
}

impl Serialize for Body {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Empty => to.serialize_unit(),
            Self::Fields(body) => body.serialize(to),
            Self::One(property) => property.serialize(to),
            Self::All(all) => to.collect_map(all.iter().map(|(name, value)| (name, value))),
        }
    }
}

impl zvariant::DynamicType for Body {
    fn signature(&self) -> Signature {
        match self {
            Self::Empty => Signature::Unit,
            Self::Fields(body) => body.signature().clone(),
            Self::One(_) => Signature::Variant,
            Self::All(_) => <HashMap<&str, Property>>::SIGNATURE.clone(),
        }
    }
}

impl State {
    /// Some panels read markup here, so it has no name in it.
    fn hint(self) -> &'static str {
        match self {
            Self::Nobody => "Nobody is here",
            Self::Connected => "Connected",
            Self::Away => "The pointer is on another computer",
            Self::Used => "Another computer uses this one",
            Self::Moving => "Something is on its way",
            Self::Off => "Turned off for now",
        }
    }
}

/// Width, height, and the pixels: alpha, red, green and blue.
type Picture = (i32, i32, Vec<u8>);

/// The pictures are drawn on so many fields in each direction.
const SIDE: usize = 22;
/// Seen as well on a white panel as on a black one. The state is told by the shape alone.
const GREY: [u8; 4] = [0xff, 0x80, 0x84, 0x88];

fn pictures(state: State) -> Vec<Picture> {
    let fields = draw(state);
    let picture = |zoom: usize| {
        let side = SIDE * zoom;
        let field = |at: usize| fields[at / side / zoom][at % side / zoom];
        let pixel = |at| if field(at) { GREY } else { [0; 4] };
        let size = i32::try_from(side).unwrap_or_default();
        (size, size, (0..side * side).flat_map(pixel).collect())
    };
    vec![picture(1), picture(2)]
}

/// Two small computers, this one on the left. The one with the pointer is filled, and below them is
/// what goes on between them.
fn draw(state: State) -> [[bool; SIDE]; SIDE] {
    let mut fields = [[false; SIDE]; SIDE];
    let mut fill = |left: usize, top: usize, width: usize, height: usize, on: bool| {
        for row in &mut fields[top..top + height] {
            row[left..left + width].fill(on);
        }
    };
    let filled = match state {
        State::Nobody | State::Used => [true, false],
        State::Connected | State::Moving => [true, true],
        State::Away => [false, true],
        State::Off => [false, false],
    };
    for (left, filled) in [0, 12].into_iter().zip(filled) {
        fill(left, 1, 10, 8, true);
        fill(left + 1, 2, 8, 6, filled);
        fill(left + 4, 9, 2, 2, true);
        fill(left + 2, 11, 6, 1, true);
    }
    match state {
        State::Nobody => {}
        // A cable.
        State::Connected => {
            fill(4, 14, 2, 5, true);
            fill(16, 14, 2, 5, true);
            fill(4, 17, 14, 2, true);
        }
        State::Away | State::Used => {
            fill(4, 17, 14, 2, true);
            for i in 0..4 {
                let left = if state == State::Away { 17 - i } else { 4 + i };
                fill(left, 17 - i, 1, 2 + 2 * i, true);
            }
        }
        State::Moving => {
            for left in [4, 10, 16] {
                fill(left, 17, 2, 2, true);
            }
        }
        // Crossed out.
        State::Off => {
            for i in 0..7 {
                fill(7 + i, 14 + i, 2, 1, true);
                fill(13 - i, 14 + i, 2, 1, true);
            }
        }
    }
    fields
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_state_has_a_picture_of_its_own() {
        use State::{Away, Connected, Moving, Nobody, Off, Used};
        let all = [Nobody, Connected, Away, Used, Moving, Off].map(draw);
        for (i, picture) in all.iter().enumerate() {
            assert!(!all[..i].contains(picture), "picture {i}");
        }
        let [small, large] = &pictures(Nobody)[..] else {
            panic!("two sizes");
        };
        assert_eq!((small.0, small.1, small.2.len()), (22, 22, 22 * 22 * 4));
        assert_eq!((large.0, large.1, large.2.len()), (44, 44, 44 * 44 * 4));
        let (clear, grey) = ([0; 4], [0xff, 0x80, 0x84, 0x88]);
        assert_eq!((&small.2[..4], &small.2[88..92]), (&clear[..], &grey[..]));
        assert_eq!((&large.2[..4], &large.2[352..356]), (&clear[..], &grey[..]));
    }

    fn labels(view: &View) -> Vec<String> {
        let items = view.menu().into_iter();
        let items = items.filter(|item| !item.label.is_empty());
        items.map(|item| item.label).collect()
    }

    const QUIT_TEXT: &str = "Quit (this computer cannot be reached then)";

    /// From traymenu.js: only what is possible now is in the menu.
    #[test]
    fn the_menu_has_only_what_can_be_done_now() {
        let mut view = View::default();
        assert_eq!(view.state(), State::Nobody);
        assert_eq!(
            labels(&view),
            ["Nobody is here", "Turn off for now", QUIT_TEXT]
        );

        view.window = true;
        view.connected = vec!["Desk".to_owned(), "my_phone".to_owned()];
        assert_eq!(view.state(), State::Connected);
        let how = "Connected: Desk, my__phone";
        let end = ["Turn off for now", "Open Weave", QUIT_TEXT];
        assert_eq!(labels(&view), [&[how], &end[..]].concat());

        view.moving = vec![
            (3, "my_phone".to_owned(), true),
            (4, "Desk".to_owned(), false),
        ];
        assert_eq!(view.state(), State::Moving);
        let stops = ["Stop receiving from my__phone", "Stop sending to Desk"];
        assert_eq!(labels(&view), [&[how], &stops[..], &end[..]].concat());

        view.pointer = ("driven", "Desk".to_owned());
        assert_eq!(view.state(), State::Used);
        assert_eq!(labels(&view)[0], "Desk uses this computer");

        view.pointer = ("driving", "Desk".to_owned());
        assert_eq!(view.state(), State::Away);
        let home = ["The pointer is on Desk", "Bring the pointer back"];
        assert_eq!(labels(&view), [&home[..], &stops[..], &end[..]].concat());

        view.paused = true;
        assert_eq!(view.state(), State::Off);
        let labels = labels(&view);
        assert_eq!(labels[0], "Turned off for now");
        assert!(labels.contains(&"Turn on again".to_owned()), "{labels:?}");
    }

    #[test]
    fn many_transfers_do_not_fill_the_screen() {
        let moving = (1..=1000).map(|id| (id, "Desk".to_owned(), true));
        let view = View {
            moving: moving.collect(),
            ..View::default()
        };
        assert_eq!(labels(&view).len(), MAX_STOPS + 3);
        let mut ids: Vec<i32> = view.menu().iter().map(|item| item.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), view.menu().len());
    }

    #[test]
    fn a_strange_name_is_still_one_address() {
        let strange = uri(Path::new("/a b/\u{e4}#?%.txt"));
        assert_eq!(strange, "file:///a%20b/%C3%A4%23%3F%25.txt");
    }
}
