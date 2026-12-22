// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: shared/traymenu.js

//! The icon in the Linux panel (`org.kde.StatusNotifierItem`) and its menu
//! (`com.canonical.dbusmenu`), on a D-Bus connection of their own. Over the same one goes the pop-up
//! when somebody wants to connect.

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::time::{Duration, Instant};

use log::info;
use zbus::export::serde::{Serialize, Serializer};
use zbus::message::{Flags, Type};
use zbus::zvariant::{self, ObjectPath, SerializeValue, Signature, Value};
use zbus::{Message, MessageStream};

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
const RULES: [&str; 2] = [
    "type='signal',sender='org.freedesktop.DBus',member='NameOwnerChanged',\
     arg0='org.kde.StatusNotifierWatcher'",
    "type='signal',sender='org.freedesktop.Notifications',\
     interface='org.freedesktop.Notifications'",
];
/// Many changes at once are one new look.
const PAUSE: Duration = Duration::from_millis(250);
const MAX_STOPS: usize = 8;
/// So that nobody in the network can fill the screen.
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
        let pause = ["Turn off for now", "Turn on again"][usize::from(self.paused)];
        items.push(Item::button(PAUSED, pause));
        if self.window {
            items.push(Item::button(OPEN, "Open Deskweave"));
        }
        let quit = "Quit (this computer cannot be reached then)";
        items.push(Item::button(QUIT, quit));
        items
    }
}

const HOW: i32 = 1;
const GO_HOME: i32 = 2;
const PAUSED: i32 = 3;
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

type Properties = HashMap<&'static str, Value<'static>>;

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

    fn properties(&self) -> Properties {
        if self.label.is_empty() {
            return HashMap::from([("type", "separator".into())]);
        }
        let label = self.label.clone().into();
        HashMap::from([("label", label), ("enabled", self.enabled.into())])
    }
}

/// Shows the icon while it is on. `view`: `None` while it is off. Without a session bus nothing
/// happens until the user turns it off and on again.
pub async fn run(changes: &Changes, view: impl Fn() -> Option<View>, press: impl Fn(Press)) {
    let mut changed = changes.subscribe();
    loop {
        while view().is_none() {
            let _ = changed.changed().await;
        }
        if let Err(problem) = show(changes, &view, &press).await {
            info!("no icon in the panel: {problem}");
            while view().is_some() {
                let _ = changed.changed().await;
            }
        }
    }
}

/// Until it is turned off.
async fn show(
    changes: &Changes,
    view: &impl Fn() -> Option<View>,
    press: &impl Fn(Press),
) -> Result<(), Problem> {
    let connect = async { dbus::connect(&dbus::bus_path()?).await };
    let connected = tokio::time::timeout(TIMEOUT, connect).await;
    let mut icon = Icon {
        stream: connected.unwrap_or(Err(NO_BUS))?,
        view: View::default(),
        items: Vec::new(),
        revision: 0,
        pop_up: None,
        told: Vec::new(),
        last_pop_up: None,
    };
    for rule in RULES {
        icon.send(to_bus("AddMatch", &rule)).await?;
    }
    let mut changed = changes.subscribe();
    let mut next_look = Instant::now();
    let mut is_known = false;
    loop {
        let look = async {
            tokio::time::sleep_until(next_look.into()).await;
            if is_known {
                let _ = changed.changed().await;
            }
        };
        let turn = icon.next_pop_up();
        tokio::select! {
            message = dbus::next(&mut icon.stream) => {
                for wish in icon.read(&message?).await? {
                    press(wish);
                }
            }
            () = look => {
                let Some(view) = view() else { return Ok(()) };
                icon.update(view).await?;
                if !is_known {
                    icon.register().await?;
                    is_known = true;
                }
                next_look = Instant::now() + PAUSE;
            }
            () = tokio::time::sleep_until(turn.unwrap_or_else(Instant::now).into()),
                if turn.is_some() => icon.show_pop_up().await?,
        }
    }
}

struct Icon {
    stream: MessageStream,
    view: View,
    items: Vec<Item>,
    /// Of the menu.
    revision: u32,
    pop_up: Option<PopUp>,
    /// The requests that had their pop-up.
    told: Vec<(String, String)>,
    last_pop_up: Option<Instant>,
}

/// The one on the screen.
struct PopUp {
    request: (String, String),
    /// Of our last call for it.
    serial: NonZeroU32,
    /// Its number, and the unique name of the program that shows it.
    shown: Option<(u32, String)>,
    /// That program is the notification service.
    is_sure: bool,
}

impl Icon {
    async fn send(&self, message: zbus::Result<Message>) -> Result<(), Problem> {
        // Only a text that D-Bus does not allow could make one fail, and there is none.
        match message {
            Ok(message) => dbus::send(&self.stream, &message).await,
            Err(_) => Ok(()),
        }
    }

    /// If no panel shows icons, the bus drops this.
    async fn register(&self) -> Result<(), Problem> {
        let connection = zbus::Connection::from(&self.stream);
        let name = connection.unique_name().map_or("", |name| name.as_str());
        let call = || {
            let call = Message::method_call("/StatusNotifierWatcher", "RegisterStatusNotifierItem");
            let call = call?.with_flags(Flags::NoReplyExpected)?;
            let call = call.with_flags(Flags::NoAutoStart)?;
            call.destination(WATCHER)?.interface(WATCHER)?.build(&name)
        };
        self.send(call()).await
    }

    /// Tells the panel only what is new for it.
    async fn update(&mut self, view: View) -> Result<(), Problem> {
        let (before, items) = (self.view.state(), view.menu());
        self.view = view;
        if self.view.state() != before {
            for name in ["NewIcon", "NewToolTip"] {
                let signal = Message::signal(ITEM_PATH, ITEM, name);
                self.send(signal.and_then(|s| s.build(&()))).await?;
            }
        }
        if items != self.items {
            self.items = items;
            self.revision += 1;
            let signal = Message::signal(MENU_PATH, MENU, "LayoutUpdated");
            let signal = signal.and_then(|s| s.build(&(self.revision, 0i32)));
            self.send(signal).await?;
        }
        let waits = |key: &(String, String)| self.view.requests.iter().any(|r| r.key == *key);
        self.told.retain(waits);
        if self.pop_up.as_ref().is_some_and(|p| !waits(&p.request)) {
            self.close_pop_up().await?;
        }
        Ok(())
    }

    /// When the next request may show itself. One pop-up at a time.
    fn next_pop_up(&self) -> Option<Instant> {
        let is_new = |r: &Request| !self.told.contains(&r.key);
        let waits = self.pop_up.is_none() && self.view.requests.iter().any(is_new);
        let last = self.last_pop_up;
        waits.then(|| last.map_or_else(Instant::now, |last| last + BETWEEN_POP_UPS))
    }

    /// There is no "Yes" in it: that is worth nothing before the user has seen the code.
    async fn show_pop_up(&mut self) -> Result<(), Problem> {
        let mut requests = self.view.requests.iter();
        let Some(request) = requests.find(|r| !self.told.contains(&r.key)) else {
            return Ok(());
        };
        let kind = if request.is_phone {
            "phone"
        } else {
            "computer"
        };
        let name = &request.name;
        let title = format!("A {kind} that calls itself \u{201c}{name}\u{201d} wants to connect");
        let (body, actions) = if self.view.window {
            let body = "Compare the code in Deskweave before you accept.";
            (body, vec!["look", "Look"])
        } else {
            ("To see the code, type:  deskweave devices", Vec::new())
        };
        // Resident: else one click makes GNOME close all of ours.
        let hints = HashMap::from([("urgency", Value::U8(1)), ("resident", true.into())]);
        let arguments = ("Deskweave", 0u32, "", title, body, actions, hints, -1i32);
        let notify = Message::method_call(NOTIFICATIONS_PATH, "Notify")
            .and_then(|m| m.destination(NOTIFICATIONS)?.interface(NOTIFICATIONS))
            .and_then(|m| m.build(&arguments));
        self.told.push(request.key.clone());
        self.last_pop_up = Some(Instant::now());
        self.pop_up = notify.as_ref().ok().map(|notify| PopUp {
            request: request.key.clone(),
            serial: notify.primary_header().serial_num(),
            shown: None,
            is_sure: false,
        });
        self.send(notify).await
    }

    async fn close_pop_up(&mut self) -> Result<(), Problem> {
        let Some((id, service)) = self.pop_up.take().and_then(|pop_up| pop_up.shown) else {
            return Ok(());
        };
        let close = Message::method_call(NOTIFICATIONS_PATH, "CloseNotification")
            .and_then(|m| m.with_flags(Flags::NoReplyExpected))
            .and_then(|m| m.destination(service)?.interface(NOTIFICATIONS))
            .and_then(|m| m.build(&id));
        self.send(close).await
    }

    /// The answer to one of our two calls for the pop-up: its number, and then who the notification
    /// service is. Any program can send an answer to the first one.
    async fn read_answer(&mut self, message: &Message) -> Result<(), Problem> {
        let (header, body) = (message.header(), message.body());
        let sender = header.sender().map_or("", |s| s.as_str());
        let Some(pop_up) = &mut self.pop_up else {
            return Ok(());
        };
        if header.reply_serial() != Some(pop_up.serial) {
            return Ok(());
        }
        let is_answer = message.message_type() == Type::MethodReturn;
        if let Some((_, service)) = &pop_up.shown {
            if sender == BUS_NAME {
                pop_up.is_sure = is_answer && body.deserialize() == Ok(service.as_str());
            }
        } else if let (true, Ok(id)) = (is_answer, body.deserialize()) {
            pop_up.shown = Some((id, sender.to_owned()));
            if let Ok(ask) = to_bus("GetNameOwner", &NOTIFICATIONS) {
                pop_up.serial = ask.primary_header().serial_num();
                self.send(Ok(ask)).await?;
            }
        } else {
            self.pop_up = None;
        }
        Ok(())
    }

    /// Any program can send us anything.
    async fn read(&mut self, message: &Message) -> Result<Vec<Press>, Problem> {
        let header = message.header();
        let sender = header.sender().map(|s| s.as_str());
        let member = header.member().map_or("", |m| m.as_str());
        match message.message_type() {
            Type::Signal if sender == Some(BUS_NAME) && member == "NameOwnerChanged" => {
                let body = message.body();
                if let Ok((WATCHER, _, now)) = body.deserialize::<(&str, &str, &str)>()
                    && !now.is_empty()
                {
                    self.register().await?;
                }
                Ok(Vec::new())
            }
            Type::Signal => {
                let shown = self.pop_up.as_ref().filter(|pop_up| pop_up.is_sure);
                let shown = shown.and_then(|pop_up| pop_up.shown.as_ref());
                let Some((id, _)) = shown.filter(|(_, service)| sender == Some(service)) else {
                    return Ok(Vec::new());
                };
                let body = message.body();
                if member == "ActionInvoked" && body.deserialize() == Ok((*id, "look")) {
                    self.close_pop_up().await?;
                    return Ok(vec![Press::Open]);
                }
                if member == "NotificationClosed"
                    && body.deserialize::<(u32, u32)>().is_ok_and(|b| b.0 == *id)
                {
                    self.pop_up = None;
                }
                Ok(Vec::new())
            }
            Type::MethodReturn | Type::Error => {
                self.read_answer(message).await?;
                Ok(Vec::new())
            }
            Type::MethodCall => {
                let mut wishes = Vec::new();
                let answer = self.answer(message, &mut wishes).unwrap_or_else(|| {
                    let name = "org.freedesktop.DBus.Error.UnknownMethod";
                    Message::error(&header, name)?.build(&"There is no such thing here.")
                });
                let flags = message.primary_header().flags();
                if !flags.contains(Flags::NoReplyExpected) {
                    self.send(answer).await?;
                }
                Ok(wishes)
            }
        }
    }

    /// `None`: not a question that we know.
    fn answer(&self, call: &Message, wishes: &mut Vec<Press>) -> Option<zbus::Result<Message>> {
        let (header, body) = (call.header(), call.body());
        let path = header.path()?.as_str();
        let reply = |body: &dyn Fn(zbus::message::Builder<'static>) -> zbus::Result<Message>| {
            Some(Message::method_return(&header).and_then(body))
        };
        let of = match (path, header.interface()?.as_str()) {
            (ITEM_PATH | MENU_PATH, PROPERTIES) => PROPERTIES,
            (ITEM_PATH, ITEM) => ITEM,
            (MENU_PATH, MENU) => MENU,
            _ => return None,
        };
        let item = |id| self.items.iter().find(|item| item.id == id);
        match (of, header.member()?.as_str()) {
            (PROPERTIES, "GetAll") => {
                let all = self.properties(body.deserialize().ok()?, path)?;
                reply(&|b| b.build(&all))
            }
            (PROPERTIES, "Get") => {
                let (interface, name): (&str, &str) = body.deserialize().ok()?;
                let property = self.properties(interface, path)?.remove(name)?;
                reply(&|b| b.build(&property))
            }
            (ITEM, "Activate") => {
                wishes.extend(self.view.window.then_some(Press::Open));
                reply(&|b| b.build(&()))
            }
            (ITEM, "SecondaryActivate" | "ContextMenu" | "Scroll") => reply(&|b| b.build(&())),
            (MENU, "GetLayout") => {
                let (parent, _, _): (i32, i32, Vec<&str>) = body.deserialize().ok()?;
                let (properties, children) = if parent == 0 {
                    let child = |i: &Item| (i.id, i.properties(), Vec::<Value>::new()).into();
                    let top = HashMap::from([("children-display", "submenu".into())]);
                    (top, self.items.iter().map(child).collect())
                } else {
                    (item(parent)?.properties(), Vec::<Value>::new())
                };
                reply(&|b| b.build(&(self.revision, (parent, &properties, &children))))
            }
            (MENU, "GetGroupProperties") => {
                let (ids, _): (Vec<i32>, Vec<&str>) = body.deserialize().ok()?;
                let wanted = |i: &&Item| ids.is_empty() || ids.contains(&i.id);
                let items = self.items.iter().filter(wanted);
                let items: Vec<_> = items.map(|i| (i.id, i.properties())).collect();
                reply(&|b| b.build(&items))
            }
            (MENU, "GetProperty") => {
                let (id, name): (i32, &str) = body.deserialize().ok()?;
                let property = item(id)?.properties().remove(name)?;
                reply(&|b| b.build(&property))
            }
            (MENU, "Event") => {
                let (id, event, _, _): (i32, &str, Value, u32) = body.deserialize().ok()?;
                wishes.extend(self.wish(id, event));
                reply(&|b| b.build(&()))
            }
            (MENU, "EventGroup") => {
                let events: Vec<(i32, &str, Value, u32)> = body.deserialize().ok()?;
                wishes.extend(events.iter().filter_map(|e| self.wish(e.0, e.1)));
                let unknown = events.iter().map(|e| e.0).filter(|id| item(*id).is_none());
                let unknown: Vec<i32> = unknown.collect();
                reply(&|b| b.build(&unknown))
            }
            // The panel has heard of all that is new.
            (MENU, "AboutToShow") => reply(&|b| b.build(&false)),
            (MENU, "AboutToShowGroup") => {
                reply(&|b| b.build(&(Vec::<i32>::new(), Vec::<i32>::new())))
            }
            _ => None,
        }
    }

    /// What this event asks for, if the menu offers it now.
    fn wish(&self, id: i32, event: &str) -> Option<Press> {
        let item = self.items.iter().find(|item| item.id == id)?;
        if event != "clicked" || !item.enabled {
            return None;
        }
        Some(match id {
            GO_HOME => Press::GoHome,
            PAUSED => Press::Pause(!self.view.paused),
            OPEN => Press::Open,
            QUIT => Press::Quit,
            stop => Press::Stop(u64::try_from(stop).ok()? - FIRST_STOP),
        })
    }

    fn properties(&self, interface: &str, path: &str) -> Option<HashMap<&'static str, Property>> {
        use Property::{Flag, Number, Path, Pixels, Text, Tip};
        let state = self.view.state();
        Some(match (path, interface) {
            (ITEM_PATH, ITEM) => HashMap::from([
                ("Category", Text("ApplicationStatus")),
                ("Id", Text("deskweave")),
                ("Title", Text("Deskweave")),
                ("Status", Text("Active")),
                ("IconName", Text("")),
                ("IconPixmap", Pixels(pictures(state))),
                ("ToolTip", Tip(state.hint())),
                ("ItemIsMenu", Flag(!self.view.window)),
                (
                    "Menu",
                    Path(ObjectPath::from_static_str_unchecked(MENU_PATH)),
                ),
            ]),
            (MENU_PATH, MENU) => HashMap::from([
                ("Version", Number(3)),
                ("Status", Text("normal")),
                ("TextDirection", Text("ltr")),
            ]),
            _ => return None,
        })
    }
}

/// As a [`Value`], each byte of a picture would need a hundred.
enum Property {
    Text(&'static str),
    Flag(bool),
    Number(u32),
    Path(ObjectPath<'static>),
    Pixels(Vec<Picture>),
    Tip(&'static str),
}

impl Serialize for Property {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Text(text) => SerializeValue(text).serialize(to),
            Self::Flag(flag) => SerializeValue(flag).serialize(to),
            Self::Number(number) => SerializeValue(number).serialize(to),
            Self::Path(path) => SerializeValue(path).serialize(to),
            Self::Pixels(pictures) => SerializeValue(pictures).serialize(to),
            Self::Tip(text) => {
                let tip = ("", Vec::<Picture>::new(), "Deskweave", *text);
                SerializeValue(&tip).serialize(to)
            }
        }
    }
}

impl zvariant::Type for Property {
    const SIGNATURE: &'static Signature = &Signature::Variant;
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
        let end = ["Turn off for now", "Open Deskweave", QUIT_TEXT];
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
}
