// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: shared/traymenu.js

//! The icon in the Linux panel (`org.kde.StatusNotifierItem`) and its menu
//! (`com.canonical.dbusmenu`), on a D-Bus connection of their own. Over the same one go pop-ups:
//! about files that are dragged over the edge, and when a computer goes or is back. None says that somebody wants to
//! connect: that begins in the app of both, or with the command.

use deskweave_core::{bus, name};
use std::collections::HashMap;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use zbus::Message;
use zbus::export::serde::{Serialize, Serializer};
use zbus::message::{Builder, Flags, Type};
use zbus::zvariant::{
    self, Array, Dict, ObjectPath, SerializeValue, Signature, Structure, StructureBuilder,
    Type as _, Value,
};

use crate::changes::Changes;
use crate::dbus::{self, BUS_NAME, ENTRY, NO_BUS, Problem, TIMEOUT, to_bus};
use crate::icon_view::{Item, PAUSE, Press, State, TIME_TO_LEAVE, View, draw, press};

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
/// What a panel sends is far smaller. A larger one would need a hundred times its size to read.
const MAX_BODY: u32 = 16 * 1024;

/// Between two drags: each has a pop-up of its own, and nobody drags faster than that.
const BETWEEN_DRAGS: Duration = Duration::from_secs(1);
/// Each urgent pop-up is worth so much time, and there are none while that lies this far ahead: about ten at
/// once, and then one each ten seconds. A device that may drag files here cannot lay more than that over a film.
const LOUD_EACH: Duration = Duration::from_secs(10);
const LOUD_AHEAD: Duration = Duration::from_secs(90);
/// So many answers of the notification service may be missing before it is asked for nothing more.
const MAX_LATE: usize = 4;

/// What a pop-up says about dragged files.
#[derive(Clone)]
pub struct Note {
    /// Another drag has a higher one.
    pub number: u64,
    pub stage: Stage,
    /// It goes on within a stage. At the end: how many are here, as more can come after all.
    pub step: u64,
    /// There is nothing new to say, and what is there stays.
    pub waits: bool,
    /// The hand of the user is here, and has just done something that this answers.
    pub by_hand: bool,
    pub title: String,
    pub body: String,
    /// What "Show in folder" shows.
    pub files: Vec<PathBuf>,
}

/// A pop-up goes only on from one to the next.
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

type Entries = Vec<(&'static str, Value<'static>)>;

/// Until it is turned off.
pub async fn show(
    changes: &Changes,
    view: &impl Fn() -> Option<View>,
    press: &impl Fn(Press),
    shown: &impl Fn(bool),
    wait: Option<Duration>,
    is_first: &mut bool,
) -> Result<(), Problem> {
    let connect = async { dbus::connect(&dbus::bus_address()?).await };
    let connected = tokio::time::timeout(TIMEOUT, connect).await;
    let mut stream = connected.unwrap_or(Err(NO_BUS))?;
    // The next loss is a new one.
    *is_first = true;
    let mut icon = Icon {
        name: stream.name.clone(),
        out: RULES
            .iter()
            .filter_map(|r| to_bus("AddMatch", r).ok())
            .collect(),
        ..Icon::default()
    };
    let mut changed = changes.subscribe();
    // Before anything is read: else a panel that comes now gets an empty menu.
    let Some(first) = view() else { return Ok(()) };
    // How a drag ended before this connection may have been told long ago.
    let ended = first.notes.iter().filter(|n| n.stage == Stage::End);
    icon.said = ended.map(|n| (n.number, n.stage, n.step)).collect();
    icon.told_arrivals = first.arrivals.number;
    icon.note_pause = wait.unwrap_or(BETWEEN_DRAGS);
    icon.update(first);
    icon.register();
    icon.send(to_bus("NameHasOwner", &WATCHER));
    let mut next_look = Instant::now() + PAUSE;
    loop {
        if let Some((files, token)) = icon.shows.take() {
            // The file manager would say nothing, or something of its own.
            if is_there(&files).await {
                icon.show_files(&files, token);
            } else {
                let title = "The folder is not there any more".to_owned();
                let body = "It was moved or deleted, or its disk is not connected.".to_owned();
                icon.notify(CAME, title, body, Vec::new(), 1);
            }
        }
        for message in std::mem::take(&mut icon.out) {
            dbus::send(&stream.to, &message).await?;
        }
        icon.wishes.drain(..).for_each(press);
        icon.has_panel.into_iter().for_each(shown);
        let again = icon.view.again;
        let look = async {
            tokio::time::sleep_until(next_look.into()).await;
            let change = changed.changed();
            match again {
                Some(at) => _ = tokio::time::timeout_at(at.into(), change).await,
                None => _ = change.await,
            }
        };
        let note = icon.next_note().map(|next| next.0);
        let turn = [note, icon.next_arrivals()];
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
    for kind in 0..icon.pop_ups.len() {
        icon.close_pop_up(kind);
    }
    let leave = async {
        loop {
            for message in std::mem::take(&mut icon.out) {
                dbus::send(&stream.to, &message).await?;
            }
            if icon.pop_ups.iter().all(Option::is_none) && icon.late.is_empty() {
                return Ok(());
            }
            icon.read(&dbus::next(&mut stream).await?);
        }
    };
    let left = tokio::time::timeout(TIME_TO_LEAVE, leave).await;
    left.unwrap_or(Ok(()))
}

/// Whether the folder of these files is there. A disk that does not answer counts as there.
async fn is_there(files: &[PathBuf]) -> bool {
    let folder = files.last().and_then(|file| file.parent());
    let Some(folder) = folder.map(Path::to_owned) else {
        return false;
    };
    let look = tokio::task::spawn_blocking(move || folder.is_dir());
    let there = tokio::time::timeout(TIMEOUT, look).await;
    there.is_ok_and(|there| there.unwrap_or(true)) || files.is_empty()
}

#[derive(Default)]
struct Icon {
    /// Of our connection.
    name: String,
    /// What goes out next.
    out: Vec<Message>,
    /// What the user has clicked.
    wishes: Vec<Press>,
    /// The files that the user wants to see, and what lets the file manager come to the front.
    shows: Option<(Vec<PathBuf>, String)>,
    /// `None`: the bus has not answered yet.
    has_panel: Option<bool>,
    view: View,
    items: Vec<Item>,
    /// Of the menu.
    revision: u32,
    /// One about dragged [`FILES`], one about [`ARRIVALS`], one about files that [`CAME`], one when
    /// the mouse [`STAYS`], and the last ones that say what is missing.
    pop_ups: [Option<PopUp>; MISSING + 4],
    /// The number of the last news about those.
    told_arrivals: u64,
    /// Our question whether a pop-up can be pressed here. That one waits for the answer.
    can_press: Option<NonZeroU32>,
    /// Our calls for pop-ups that are over, but have no answer yet. When it comes, they are closed.
    late: Vec<NonZeroU32>,
    /// What was said last of each drag that there still is something to say about.
    said: Vec<(u64, Stage, u64)>,
    /// The drag that the pop-up about files is about, and how far it is there.
    about: (u64, Stage),
    /// What it said last was urgent.
    is_loud: bool,
    /// See [`LOUD_EACH`].
    loud_until: Option<Instant>,
    /// When the last one about files came, not counting its changes.
    last: Option<Instant>,
    /// Between two of them.
    note_pause: Duration,
}

const FILES: usize = 0;
const ARRIVALS: usize = 1;
const CAME: usize = 2;
const STAYS: usize = 3;
/// From here on.
const MISSING: usize = 4;

/// The button of a pop-up about these files.
fn button(files: &[PathBuf]) -> Vec<&'static str> {
    match files.is_empty() {
        true => Vec::new(),
        false => vec!["show", "Show in folder"],
    }
}

/// One on the screen.
struct PopUp {
    /// Of our last call for it, and when that was.
    serial: NonZeroU32,
    asked: Instant,
    /// The older one that it takes the place of.
    replaces: Option<(u32, String)>,
    /// Its number, and the unique name of the program that shows it.
    shown: Option<(u32, String)>,
    /// That program is the notification service.
    is_sure: bool,
    /// See [`News::job`] and [`News::device`].
    job: u64,
    device: String,
    /// See [`News::waits`].
    waits: bool,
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
        if !self.view.stays {
            self.close_pop_up(STAYS);
        } else if !self.view.told_stays.get() && self.can_press.is_none() {
            let ask = Message::method_call(NOTIFICATIONS_PATH, "GetCapabilities")
                .and_then(|m| m.destination(NOTIFICATIONS)?.interface(NOTIFICATIONS));
            let ask = build(ask, Vec::new());
            self.can_press = (ask.as_ref().ok()).map(|ask| ask.primary_header().serial_num());
            self.send(ask);
        }
        // It goes on, or somebody has stopped it.
        let waiting = &self.view.waiting;
        let is_over = |p: &PopUp| p.waits && !waiting.contains(&p.job);
        let is_over = |kind: &usize| self.pop_ups[*kind].as_ref().is_some_and(is_over);
        for kind in (MISSING..self.pop_ups.len())
            .filter(is_over)
            .collect::<Vec<_>>()
        {
            self.close_pop_up(kind);
        }
        let notes = &self.view.notes;
        let is_there = |number| notes.iter().any(|note| note.number == number);
        self.said.retain(|said| is_there(said.0));
        if self.about.1 != Stage::End && !is_there(self.about.0) {
            self.close_pop_up(FILES);
        }
    }

    /// When which news about dragged files may show itself. A change of the same drag does not wait, except
    /// for the number of the pop-up.
    fn next_note(&self) -> Option<(Instant, usize)> {
        let notes = &self.view.notes;
        let is_new = |note: &Note| {
            let said = self.said.iter().find(|said| said.0 == note.number);
            // How far it is, is said only in the pop-up that is there: two drags do not take turns, and what
            // the user closes stays closed until the end.
            let is_there = note.number == self.about.0 && self.pop_ups[FILES].is_some();
            let is_step = is_there || note.stage == Stage::End;
            let step = if is_step { note.step } else { 0 };
            !note.waits && said.map(|said| (said.1, said.2)) < Some((note.stage, step))
        };
        // Nothing hides what the user holds.
        let at = match notes.iter().rposition(|note| note.stage == Stage::Held) {
            Some(held) => Some(held).filter(|held| is_new(&notes[*held])),
            None => notes.iter().position(is_new),
        }?;
        if self.late.len() >= MAX_LATE {
            return None;
        }
        let mut next = Instant::now();
        if let Some(asked) = self.pop_ups[FILES].as_ref().filter(|p| p.shown.is_none()) {
            next = asked.asked + TIMEOUT;
        }
        if notes[at].number != self.about.0
            && let Some(last) = self.last
        {
            next = next.max(last + self.note_pause);
        }
        Some((next, at))
    }

    fn show_pop_ups(&mut self) {
        let is_due = |at: Instant| at <= Instant::now();
        if let Some((_, at)) = self.next_note().filter(|next| is_due(next.0)) {
            self.show_note(at);
        }
        if self.next_arrivals().is_some_and(is_due) {
            self.told_arrivals = self.view.arrivals.number;
            let news = self.view.arrivals.clone();
            if news.waits && !self.view.waiting.contains(&news.job) {
                return;
            }
            // Its sender was slow and has gone on: what was missing is told anew.
            let is_same = |p: &PopUp| p.job != 0 && p.job == news.job;
            for kind in MISSING..self.pop_ups.len() {
                if self.pop_ups[kind].as_ref().is_some_and(is_same) {
                    self.close_pop_up(kind);
                }
            }
            let (kind, files) = match news.files {
                None => (ARRIVALS, Vec::new()),
                Some(files) if news.stays => (self.free_or_oldest(&news.device), files),
                Some(files) => (CAME, files),
            };
            // A new one, for the reason in `show_note`.
            self.close_pop_up(kind);
            let button = match news.opens {
                true => vec!["look", "Change"],
                false => button(&files),
            };
            self.notify(kind, news.title, news.body, button, 1);
            if let Some(pop_up) = &mut self.pop_ups[kind] {
                pop_up.files = files;
                (pop_up.job, pop_up.device) = (news.job, news.device);
                pop_up.waits = news.waits;
            }
        }
    }

    fn next_arrivals(&self) -> Option<Instant> {
        let is_new = self.view.arrivals.is_new(self.told_arrivals);
        (is_new && self.late.len() < MAX_LATE).then(Instant::now)
    }

    /// There is one about files at a time. Another drag gets a new one, never the old one with new words: GNOME
    /// shows no change of one that it once kept back, because too many others waited.
    fn show_note(&mut self, at: usize) {
        let note = self.view.notes[at].clone();
        let is_first = !self.said.iter().any(|said| said.0 == note.number);
        if note.number != self.about.0 {
            self.close_pop_up(FILES);
            self.last = Some(Instant::now());
            self.is_loud = false;
        }
        self.about = (note.number, note.stage);
        self.said.retain(|said| said.0 != note.number);
        // GNOME shows only what is urgent while a program fills the screen, or many wait. But that stays until
        // the user closes it. So it is said once more, calmly. And that twice: without animations GNOME looks at how
        // urgent a change is only after it has decided how long it stays, so the first one still counts as urgent.
        let now = Instant::now();
        let loud = self.loud_until.map_or(now, |until| until.max(now));
        let is_urgent =
            note.by_hand && (is_first || note.stage == Stage::Held) && loud < now + LOUD_AHEAD;
        if is_urgent {
            self.loud_until = Some(loud + LOUD_EACH);
        }
        let was_loud = std::mem::replace(&mut self.is_loud, is_urgent);
        self.said.push(match is_urgent || was_loud {
            true => (note.number, Stage::Held, 0),
            false => (note.number, note.stage, note.step),
        });
        let urgency = if is_urgent { 2 } else { 1 };
        self.notify(FILES, note.title, note.body, button(&note.files), urgency);
        if let Some(pop_up) = &mut self.pop_ups[FILES] {
            pop_up.files = note.files;
        }
    }

    /// Shows a pop-up, or changes the one of this kind that is there.
    fn notify(
        &mut self,
        kind: usize,
        title: String,
        body: String,
        actions: Vec<&'static str>,
        urgency: u8,
    ) {
        let before = self.pop_ups[kind].take();
        let unanswered = before.as_ref().filter(|p| p.shown.is_none());
        self.late.extend(unanswered.map(|p| p.serial));
        let is_sure = before.as_ref().is_some_and(|p| p.is_sure);
        let replaces = before.and_then(|p| p.shown);
        let before = replaces.as_ref().map_or(0, |shown| shown.0);
        // Resident: else one click makes GNOME close all of ours.
        let mut hints = vec![
            ("urgency", Value::U8(urgency)),
            ("resident", true.into()),
            ("desktop-entry", ENTRY.into()),
        ];
        if kind == ARRIVALS {
            // It does not stay in the list of the desktop: soon it is not true any more.
            hints.push(("transient", true.into()));
        }
        let notify = Message::method_call(NOTIFICATIONS_PATH, "Notify")
            .and_then(|m| m.destination(NOTIFICATIONS)?.interface(NOTIFICATIONS));
        let arguments = vec![
            name!().into(),
            before.into(),
            ENTRY.into(),
            title.into(),
            body.into(),
            actions.into(),
            dict(hints),
            (-1i32).into(),
        ];
        let notify = build(notify, arguments);
        self.pop_ups[kind] = notify.as_ref().ok().map(|notify| PopUp {
            serial: notify.primary_header().serial_num(),
            asked: Instant::now(),
            replaces,
            shown: None,
            is_sure,
            job: 0,
            device: String::new(),
            waits: false,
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

    /// GNOME shows the button only to who points at it. So a click on the words does the same, and they say so.
    fn show_stays(&mut self, can: &[Value]) {
        if !self.view.stays || self.view.told_stays.replace(true) {
            return;
        }
        let can_press = matches!(can, [Value::Array(can)] if can.contains(&"actions".into()));
        let mut body = "Your desktop did not allow it.".to_owned();
        if can_press {
            body.push_str(" Click here to be asked again.");
        }
        let title = "The mouse stays on this computer".to_owned();
        let actions = vec!["default", "Ask again", "again", "Ask again"];
        self.notify(STAYS, title, body, actions, 1);
    }

    /// Whoever was away finds each one that says what is missing, but not without end. If all places are taken, a device
    /// loses one of its own first, so it cannot push out what is said of the others.
    fn free_or_oldest(&self, device: &str) -> usize {
        let kinds = MISSING..self.pop_ups.len();
        let order = |kind: &usize| {
            let pop_up = self.pop_ups[*kind].as_ref();
            let is_other = pop_up.is_some_and(|pop_up| pop_up.device != device);
            (is_other, pop_up.map(|pop_up| pop_up.asked))
        };
        kinds.min_by_key(order).unwrap_or(CAME)
    }

    fn close_pop_up(&mut self, kind: usize) {
        match self.pop_ups[kind].take() {
            Some(PopUp {
                shown: Some((id, service)),
                ..
            }) => self.close(id, &service),
            Some(asked) => self.late.push(asked.serial),
            None => {}
        }
    }

    fn close(&mut self, id: u32, service: &str) {
        let close = call(
            service,
            NOTIFICATIONS_PATH,
            NOTIFICATIONS,
            "CloseNotification",
        );
        self.send(build(close, vec![id.into()]));
    }

    /// The answer to one of our two calls for the pop-up: its number, and then who the notification
    /// service is. Any program can send an answer to the first one.
    fn read_answer(&mut self, message: &Message, fields: &[Value]) {
        let header = message.header();
        let sender = header.sender().map_or("", |s| s.as_str());
        let is_answer = message.message_type() == Type::MethodReturn;
        if let Some(at) = (self.late.iter()).position(|late| Some(*late) == header.reply_serial()) {
            self.late.swap_remove(at);
            if let ([Value::U32(id)], true) = (fields, is_answer) {
                self.close(*id, sender);
            }
            return;
        }
        if self.can_press.is_some() && self.can_press == header.reply_serial() {
            self.can_press = None;
            self.show_stays(if is_answer { fields } else { &[] });
            return;
        }
        let answers = |p: &Option<PopUp>| p.as_ref().map(|p| p.serial) == header.reply_serial();
        let Some(kind) = self.pop_ups.iter().position(answers) else {
            return;
        };
        let Some(pop_up) = &mut self.pop_ups[kind] else {
            return;
        };
        match (&pop_up.shown, fields) {
            (Some((_, service)), _) if sender != BUS_NAME => {}
            (Some((_, service)), [Value::Str(name)]) => {
                pop_up.is_sure = is_answer && name.as_str() == service;
            }
            (Some(_), _) => pop_up.is_sure = false,
            (None, [Value::U32(id)]) if is_answer => {
                let shown = (*id, sender.to_owned());
                // Only a new one, or one of another program, is worth the question.
                pop_up.is_sure &= pop_up.replaces.as_ref() == Some(&shown);
                pop_up.shown = Some(shown);
                if !pop_up.is_sure
                    && let Ok(ask) = to_bus("GetNameOwner", &NOTIFICATIONS)
                {
                    pop_up.serial = ask.primary_header().serial_num();
                    self.out.push(ask);
                }
            }
            (None, _) => {
                let replaced = pop_up.replaces.take();
                // The one that it was to replace may be unknown by now. So the same comes as a new one. It is
                // no first word: that would be urgent, and its calm change refused again, without end.
                if replaced.is_some() && kind == FILES {
                    for said in self.said.iter_mut().filter(|s| s.0 == self.about.0) {
                        (said.1, said.2) = (Stage::Held, 0);
                    }
                }
                // Or it is still on the screen, with words that are not true any more.
                if let Some((id, service)) = replaced {
                    self.close(id, &service);
                }
                self.pop_ups[kind] = None;
            }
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
                    ("ActionInvoked", Value::Str(key)) if key == "look" => {
                        self.close_pop_up(kind);
                        self.wishes.push(Press::Open);
                    }
                    // Its button, or a click on its words.
                    ("ActionInvoked", Value::Str(_)) if kind == STAYS => {
                        self.close_pop_up(kind);
                        self.wishes.push(Press::AskAgain);
                    }
                    ("ActionInvoked", Value::Str(key)) if key == "show" => {
                        let (files, token) = (&mut pop_up.files, &mut pop_up.token);
                        let (files, token) = (std::mem::take(files), std::mem::take(token));
                        if !files.is_empty() {
                            self.close_pop_up(kind);
                            self.shows = Some((files, token));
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
            _ => (self.items.iter().find(|item| item.id == id)).map(properties),
        };
        let fields = match (of, header.member()?.as_str(), fields) {
            (PROPERTIES, "GetAll", [Value::Str(interface)]) => {
                let all = Body::All(self.properties(interface, path)?);
                return Some(bus::build(reply, &all));
            }
            (PROPERTIES, "Get", [Value::Str(interface), Value::Str(name)]) => {
                let mut all = self.properties(interface, path)?.into_iter();
                let (_, property) = all.find(|p| p.0 == name.as_str())?;
                return Some(bus::build(reply, &Body::One(property)));
            }
            (ITEM, "Activate", _) => {
                self.wishes.extend(self.view.window.then_some(Press::Open));
                Vec::new()
            }
            (ITEM, "SecondaryActivate" | "ContextMenu" | "Scroll", _) => Vec::new(),
            (MENU, "GetLayout", [Value::I32(parent), ..]) => {
                let child = |i: &Item| layout(i.id, properties(i), Vec::new());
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
        if event != "clicked" {
            return None;
        }
        press(&self.items, *id)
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

/// Of one entry of the menu.
fn properties(item: &Item) -> Entries {
    if item.label.is_empty() {
        return vec![("type", "separator".into())];
    }
    let label = item.label.clone().into();
    vec![("label", label), ("enabled", item.enabled.into())]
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
    bus::start(to, path, interface, member)?.with_flags(Flags::NoReplyExpected)
}

/// All messages have the same type of body: each other type is a kilobyte of code or more.
fn build(message: zbus::Result<Builder>, fields: Vec<Value<'static>>) -> zbus::Result<Message> {
    let body = match structure(fields) {
        Value::Structure(body) => Body::Fields(body),
        _ => Body::Empty,
    };
    bus::build(message, &body)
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

/// Width, height, and the pixels: alpha, red, green and blue. The colour is the full one, also where the
/// pixel is partly covered: panels read it like a PNG.
type Picture = (i32, i32, Vec<u8>);

/// Seen as well on a white panel as on a black one. The state is told by the shape alone.
const GREY: [u8; 3] = [0x80, 0x84, 0x88];

fn pictures(state: State) -> Vec<Picture> {
    let picture = |side: usize| {
        let size = i32::try_from(side).unwrap_or_default();
        let [red, green, blue] = GREY;
        let pixel = |covered| match covered {
            0 => [0; 4],
            _ => [covered, red, green, blue],
        };
        let pixels = draw(state, side).into_iter().flat_map(pixel);
        (size, size, pixels.collect())
    };
    [22, 44].map(picture).into()
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;

    /// Serial apart: each message has its own.
    #[test]
    fn a_message_is_the_one_of_the_builder() {
        let new = || bus::start(WATCHER, "/a", ITEM, "Do");
        let bytes = |message: zbus::Result<Message>| {
            let mut bytes = message.expect("a message").data().to_vec();
            bytes[8..12].fill(0);
            bytes
        };
        let pictures = || Property::Pixels(pictures(State::Nobody));
        let Value::Structure(fields) = structure(vec![1_i32.into(), variant("x".into())]) else {
            panic!("fields");
        };
        let all = vec![
            ("Id", Property::Value("weave".into())),
            ("IconPixmap", pictures()),
        ];
        for body in [
            Body::Empty,
            Body::Fields(fields),
            Body::One(pictures()),
            Body::All(all),
            Body::All(Vec::new()),
        ] {
            let theirs = new().and_then(|message| message.build(&body));
            let ours = bus::build(new(), &body);
            assert_eq!(
                bytes(ours),
                bytes(theirs),
                "{}",
                zvariant::DynamicType::signature(&body)
            );
        }
    }

    #[test]
    fn a_panel_gets_two_sizes() {
        let [small, large] = &pictures(State::Nobody)[..] else {
            panic!("two sizes");
        };
        assert_eq!((small.0, small.1, small.2.len()), (22, 22, 22 * 22 * 4));
        assert_eq!((large.0, large.1, large.2.len()), (44, 44, 44 * 44 * 4));
        for (side, picture) in [(22, &small.2), (44, &large.2)] {
            let covered = draw(State::Nobody, side);
            assert!(covered.iter().any(|part| (1..255).contains(part)));
            for (pixel, part) in picture.chunks(4).zip(covered) {
                let grey = [part, 0x80, 0x84, 0x88];
                assert_eq!(pixel, if part == 0 { [0; 4] } else { grey });
            }
        }
    }

    /// The same grey on both panels.
    #[test]
    fn the_states_can_be_told_apart_on_a_light_and_a_dark_panel() {
        use State::{Away, Connected, Moving, Nobody, Off, Used};
        for panel in [0xf6u8, 0x1c] {
            let seen = [Nobody, Connected, Away, Used, Moving, Off].map(|state| {
                let pixels = pictures(state).swap_remove(0).2;
                let mixed = pixels.chunks(4).map(|pixel| {
                    let part = f32::from(pixel[0]) / 255.0;
                    f32::from(pixel[2]) * part + f32::from(panel) * (1.0 - part)
                });
                mixed.collect::<Vec<_>>()
            });
            for (i, one) in seen.iter().enumerate() {
                for other in &seen[..i] {
                    let both = one.iter().zip(other);
                    let clear = both.filter(|(a, b)| (**a - **b).abs() > 50.0).count();
                    assert!(clear >= 22, "picture {i} on {panel:x}: {clear}");
                }
            }
        }
    }

    #[test]
    fn a_strange_name_is_still_one_address() {
        let strange = uri(Path::new("/a b/\u{e4}#?%.txt"));
        assert_eq!(strange, "file:///a%20b/%C3%A4%23%3F%25.txt");
    }

    fn now_stays(icon: &mut Icon, stays: bool) {
        let told_stays = Rc::clone(&icon.view.told_stays);
        icon.update(View {
            stays,
            told_stays,
            ..View::default()
        });
    }

    /// The words of each pop-up that goes out, after the desktop has said what it can do. Nothing: it does not know the
    /// question.
    fn told(icon: &mut Icon, stays: bool, can: &[&'static str]) -> Vec<String> {
        now_stays(icon, stays);
        after_the_answer(icon, can)
    }

    fn after_the_answer(icon: &mut Icon, can: &[&'static str]) -> Vec<String> {
        let is = |m: &Message, name: &str| m.header().member().is_some_and(|m| m == name);
        let asked = std::mem::take(&mut icon.out);
        for ask in asked.iter().filter(|m| is(m, "GetCapabilities")) {
            let names = can.iter().map(|can| (*can).into()).collect();
            let answer = if can.is_empty() {
                let unknown = "org.freedesktop.DBus.Error.UnknownMethod";
                build(Message::error(&ask.header(), unknown), vec!["no".into()])
            } else {
                let answer = Message::method_return(&ask.header());
                build(answer, vec![array(&Signature::Str, names)])
            };
            icon.read(&answer.expect("an answer"));
        }
        let shown = icon.out.iter().filter(|m| is(m, "Notify"));
        let body = |m: &Message| {
            let body = m.body();
            let fields: Structure = body.deserialize().expect("fields");
            match &fields.fields()[4] {
                Value::Str(body) => body.to_string(),
                other => panic!("{other:?}"),
            }
        };
        let shown = shown.map(body).collect();
        icon.out.clear();
        shown
    }

    #[test]
    fn that_the_mouse_stays_is_told_once() {
        let mut icon = Icon::default();
        let can = &["body", "actions"][..];
        let none: [&str; 0] = [];
        assert_eq!(told(&mut icon, false, can), none);
        let long = "Your desktop did not allow it. Click here to be asked again.";
        assert_eq!(told(&mut icon, true, can), [long]);
        assert_eq!(told(&mut icon, true, can), none, "nothing new");
        assert!(icon.pop_ups[STAYS].is_some());
        assert_eq!(told(&mut icon, false, can), none);
        assert!(icon.pop_ups[STAYS].is_none(), "it is asking, or may go now");
        assert_eq!(told(&mut icon, true, can), none, "who said no knows it");
        // The icon was turned off and on, or the bus was gone.
        let mut next = Icon::default();
        next.view.told_stays = Rc::clone(&icon.view.told_stays);
        assert_eq!(told(&mut next, true, can), none, "it is no new start");
        // Where nothing can be pressed, or the desktop does not say it.
        let short = "Your desktop did not allow it.";
        assert_eq!(told(&mut Icon::default(), true, &["body"]), [short]);
        assert_eq!(told(&mut Icon::default(), true, &[]), [short]);
        // It may go again before the desktop has answered.
        let mut icon = Icon::default();
        now_stays(&mut icon, true);
        let asked = std::mem::take(&mut icon.out);
        now_stays(&mut icon, false);
        icon.out.extend(asked);
        assert_eq!(after_the_answer(&mut icon, can), none);
        assert_eq!(told(&mut icon, true, can), [long], "nobody knows it yet");
    }

    #[test]
    fn a_click_on_it_asks_again_and_the_cross_does_not() {
        let shows = ":1.9";
        let tell = |member: &str, id: u32, what: Value<'static>| {
            let signal = Message::signal(NOTIFICATIONS_PATH, NOTIFICATIONS, member);
            build(signal.and_then(|m| m.sender(shows)), vec![id.into(), what]).expect("a signal")
        };
        let closed = tell("NotificationClosed", 7, 2u32.into());
        for (message, asks) in [
            (tell("ActionInvoked", 7, "default".into()), true),
            (tell("ActionInvoked", 7, "again".into()), true),
            (tell("ActionInvoked", 8, "default".into()), false),
            (closed, false),
        ] {
            let mut icon = Icon::default();
            told(&mut icon, true, &["actions"]);
            let pop_up = icon.pop_ups[STAYS].as_mut().expect("it is told");
            (pop_up.shown, pop_up.is_sure) = (Some((7, shows.to_owned())), true);
            icon.read(&message);
            assert_eq!(
                icon.wishes,
                if asks { vec![Press::AskAgain] } else { vec![] }
            );
        }
    }
}
