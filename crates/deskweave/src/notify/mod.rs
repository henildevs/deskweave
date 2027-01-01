// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: linux/notifs.js, shared/notifacts.js,
// shared/imgsize.js

//! The notifications of paired devices (`kdeconnect.notification`), in memory only. What they say
//! is never logged. So nothing that holds it has `Debug`.

// A Mac has no pop-ups yet, so there nobody uses what is only for them.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

pub mod clean;
#[cfg(target_os = "linux")]
pub mod linux;

use std::cell::RefCell;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};

use deskweave_core::ipc::ErrorCode;
use deskweave_core::paths;
use log::{debug, warn};
use rustls::ClientConfig;
use serde_json::{Map, Value};
use tokio::net::TcpStream;
use tokio::sync::{Notify, Semaphore};
use tokio::task::{JoinHandle, JoinSet};

use crate::changes::{self, Changes};
use crate::devices::Registry;
use crate::features::{self, Refusal};
use crate::few::FewMap;
use crate::fsutil;
use crate::json::json;
use crate::link::{CONNECT_TIMEOUT, LinkContext};
use crate::packet::{self, Packet};
use crate::payload::{self, PayloadLimits};
use crate::saving::{self, Saving, Turn};
use deskweave_core::test_env;

/// For each device.
const MAX_ENTRIES: usize = 50;
const MAX_KEY_BYTES: usize = 1024;
const MAX_REPLY_ID_BYTES: usize = 128;
const MAX_BUTTONS: usize = 3;
const MAX_BUTTON_BYTES: usize = 256;
const MAX_APP: usize = 100;
const MAX_TITLE: usize = 200;
const MAX_TEXT: usize = 1000;
const MAX_BUTTON: usize = 40;
const MAX_REPLY: usize = 5000;
/// A phone has 25 ports for icons.
const MAX_TASKS: usize = 26;
const MAX_ICON_CALLS: usize = 4;
const MAX_ICON_BYTES: usize = 256 * 1024;
const MAX_ICON_PIXELS: u32 = 1024;
const MAX_HASH_BYTES: usize = 64;
/// All icons of one device together.
const MAX_ICONS_BYTES: usize = 4 * 1024 * 1024;
/// A pop-up waits this long for its icon, also for the disk.
const ICON_WAIT: Duration = Duration::from_secs(3);
/// Each device can show this many pop-ups at once, and then one more for each second.
const MAX_BURST: u32 = 5;
/// For closing the pop-ups when receiving is turned off. Longer than one question to the
/// desktop may take, and shorter than the 5 s that the command waits.
const STOP_WAIT: Duration = Duration::from_secs(4);
/// This long after its link began, a phone is asked again. After twice that, what it did not list
/// is gone there too.
const SYNC_STEP: Duration = Duration::from_secs(5);
/// The app names of our own pop-ups, which another program may send back to us: this version's, and that
/// of an older one on the other computer.
const OWN_APPS: [&str; 2] = [deskweave_core::name!(), deskweave_core::name::OLD_NAME];

fn is_our_own(packet: &Packet) -> bool {
    let app = packet.body_str("appName").unwrap_or_default();
    OWN_APPS.contains(&clean::line(app, MAX_APP).as_str())
}

struct Entry {
    /// Our number for it.
    n: u64,
    device: String,
    /// The device's own name for it.
    key: String,
    app: String,
    title: String,
    text: String,
    /// As they came: the phone finds a button by its exact label.
    buttons: Vec<String>,
    /// What the last list showed. A press means what the user saw.
    listed: Option<u64>,
    reply_id: Option<String>,
    clearable: bool,
    /// Not mentioned since the link began.
    unconfirmed: bool,
    /// When the phone showed it, in milliseconds. A phone lists its most important one first.
    time: u128,
    icon: Option<Icon>,
    /// What the desktop shows for it.
    on_desktop: Option<OnDesktop>,
    draw: Draw,
}

/// What the desktop still has to do for an entry.
#[derive(PartialEq)]
enum Draw {
    Nothing,
    /// Change the pop-up that is there. The user has seen it.
    Update,
    /// A new one, so that the user sees it.
    Alert,
}

struct OnDesktop {
    /// The desktop's number for it.
    id: u32,
    /// `false`: it timed out. The desktop may still have it in a list of old ones.
    is_open: bool,
    /// Our number of what it says. An update can be from another person.
    n: u64,
    can_reply: bool,
    /// The number of its icon.
    icon: Option<u64>,
    /// `None`: it is about to change, so we do not know what the user sees.
    look: Option<u64>,
}

impl OnDesktop {
    /// Whether the user would see another pop-up. `replies`: the desktop has a field for a reply.
    fn differs(&self, entry: &Entry, replies: bool) -> bool {
        let field = replies && self.can_reply != entry.reply_id.is_some();
        let icon = self.icon != entry.icon.as_ref().map(|i| i.number);
        self.is_open && (field || icon || self.look != Some(entry.look()))
    }
}

struct Icon {
    /// Never used again, because desktops remember a picture by its path.
    number: u64,
    /// What the phone calls this picture, or empty.
    hash: String,
    /// `None`: it is on its way.
    file: Option<IconFile>,
}

struct IconFile {
    path: PathBuf,
    size: usize,
}

impl Drop for IconFile {
    fn drop(&mut self) {
        let path = self.path.clone();
        drop(saving::save(&self.path, Turn::Later, move || {
            let _ = fs::remove_file(path); // it may never have been written
            Ok(())
        }));
    }
}

impl Entry {
    /// The same number: a pop-up of it would say the same, with the same buttons.
    fn look(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        (&self.app, &self.title, &self.text, &self.buttons).hash(&mut hasher);
        hasher.finish()
    }

    /// Of this message and no other one: after a restart its number can belong to another chat that
    /// looks the same. A text: not every program reads such a large number right.
    fn version(&self) -> String {
        let mut hasher = DefaultHasher::new();
        (&self.device, &self.key, self.look()).hash(&mut hasher);
        format!("{:016x}", hasher.finish())
    }
}

/// All that a pop-up needs.
#[derive(Default)]
pub struct PopUp {
    device: String,
    key: String,
    n: u64,
    look: u64,
    icon_number: Option<u64>,
    /// The desktop's number of the pop-up to replace, or 0.
    pub replaces: u32,
    pub title: String,
    /// Shown above the text, so that nobody can pretend to be a program of this computer.
    pub from: String,
    pub text: String,
    pub device_name: String,
    /// As they came.
    pub buttons: Vec<String>,
    pub can_reply: bool,
    /// GNOME shows it over a full-screen program and in "Do not disturb", until it is closed.
    pub urgent: bool,
    pub icon: Option<PathBuf>,
}

/// What the desktop has to do.
pub enum Job {
    Close(u32),
    Show(Box<PopUp>),
    /// Nothing for now, or until then.
    Wait(Option<Instant>),
    /// Receiving is off.
    Stop,
}

/// What the desktop tells about the pop-up with this number.
pub enum Event {
    Pressed {
        id: u32,
        button: usize,
    },
    Replied {
        id: u32,
        text: String,
    },
    Closed {
        id: u32,
        timed_out: bool,
    },
    /// The desktop showed it, but too late: nobody knows any more what it is.
    TooLate {
        id: u32,
    },
    /// Another notification service took over. It never heard of our pop-ups.
    NewService,
    /// What the service does.
    Service {
        /// Its pop-ups have a field for a reply.
        replies: bool,
        /// It can change a pop-up without showing it as a new one.
        updates: bool,
    },
}

enum Answer<'a> {
    /// The label as it came. `None`: there is no such button.
    Button(Option<String>),
    Reply(&'a str),
}

/// What a packet asks for.
struct Applied {
    n: u64,
    /// The user has not seen this, and may be disturbed.
    is_news: bool,
    /// The number of the icon to fetch.
    fetch: Option<u64>,
}

#[derive(Default)]
struct Store {
    /// Never used again, also after receiving was off: `reply 3` must not reach another person.
    last_n: u64,
    last_icon: u64,
    /// The oldest first.
    entries: Vec<Entry>,
    /// The desktop's numbers of pop-ups without an entry.
    to_close: Vec<u32>,
    /// For each device, see `may_show`.
    next_pop_up: FewMap<String, Instant>,
    /// See `Event::Service`.
    replies: bool,
    updates: bool,
    /// Told when there may be something to do on the desktop.
    wake: Rc<Notify>,
    changes: Changes,
}

impl Store {
    /// `icon_offered`: the packet has an icon that can be fetched. Returns `None` if there is no
    /// entry for it now.
    fn apply(&mut self, device: &str, packet: &Packet, icon_offered: bool) -> Option<Applied> {
        let key = match packet.body.get("id") {
            Some(Value::String(id)) => id.clone(),
            // KDE Connect on a computer.
            Some(Value::Number(id)) if id.is_i64() || id.is_u64() => id.to_string(),
            _ => String::new(),
        };
        if key.is_empty() || key.len() > MAX_KEY_BYTES {
            debug!("notifications: ignoring one from {device} without a usable id");
            return None;
        }
        let known = |e: &Entry| e.device == device && e.key == key;
        if packet.body_bool("isCancel") == Some(true) {
            self.remove(known);
            return None;
        }
        let at = self.entries.iter().position(known);
        let field = |name| packet.body_str(name).unwrap_or_default();
        let app = clean::line(field("appName"), MAX_APP);
        let title = clean::line(field("title"), MAX_TITLE);
        let mut text = clean::text(field("text"), MAX_TEXT);
        if title.is_empty() && text.is_empty() {
            text = clean::text(field("ticker"), MAX_TEXT);
        }
        let labels = packet.body.get("actions").and_then(Value::as_array);
        let labels = labels.into_iter().flatten().filter_map(Value::as_str);
        let labels = labels.filter(|l| l.len() <= MAX_BUTTON_BYTES && !button(l).is_empty());
        let reply_id = Some(field("requestReplyId"));
        let reply_id = reply_id.filter(|id| !id.is_empty() && id.len() <= MAX_REPLY_ID_BYTES);

        let now = UNIX_EPOCH.elapsed().map_or(0, |t| t.as_millis());

        let mut entry = Entry {
            n: self.last_n + 1,
            device: device.to_owned(),
            app,
            title,
            text,
            buttons: labels.take(MAX_BUTTONS).map(str::to_owned).collect(),
            listed: None,
            reply_id: reply_id.map(str::to_owned),
            clearable: packet.body_bool("isClearable") == Some(true),
            unconfirmed: false,
            // Its clock may be wrong, but nothing is from the future.
            time: field("time").parse().unwrap_or(now).min(now),
            key,
            icon: None,
            on_desktop: None,
            draw: Draw::Nothing,
        };
        let hash = Some(field("payloadHash")).filter(|h| h.len() <= MAX_HASH_BYTES);
        let hash = hash.unwrap_or_default();
        let (mut is_new, mut place) = (true, None);
        if let Some(at) = at {
            let old = self.entries.remove(at);
            let same_text = old.text == entry.text;
            // With another title it can be from another person, and gets another number. Without a
            // title, the text may name the person.
            if (&old.app, &old.title) == (&entry.app, &entry.title)
                && (same_text || !entry.title.is_empty())
            {
                (entry.n, entry.listed) = (old.n, old.listed);
                if same_text {
                    // Not newer: a phone lists everything again after each connection.
                    entry.time = old.time;
                    place = Some(at);
                    is_new = false;
                }
            }
            (entry.on_desktop, entry.draw) = (old.on_desktop, old.draw);
            // The phone sends a picture again only when it is another one.
            let same = |i: &Icon| i.hash == hash && (i.file.is_some() || !icon_offered);
            entry.icon = old.icon.filter(|i| !hash.is_empty() && same(i));
        }
        let mut fetch = None;
        if icon_offered && entry.icon.is_none() {
            self.last_icon += 1;
            fetch = Some(self.last_icon);
            entry.icon = Some(Icon {
                number: self.last_icon,
                hash: hash.to_owned(),
                file: None,
            });
        }
        let is_news = is_new && packet.body_bool("silent") != Some(true);
        let n = entry.n;
        self.last_n = self.last_n.max(n);
        let place = place.unwrap_or_else(|| {
            let older = self.entries.iter().rposition(|e| e.time <= entry.time);
            older.map_or(0, |at| at + 1)
        });
        self.entries.insert(place, entry);
        let mut of_device = self.entries.iter().filter(|e| e.device == device);
        if let Some(oldest) = of_device.next().map(|e| e.n)
            && of_device.count() >= MAX_ENTRIES
        {
            self.remove(|e| e.n == oldest);
            if oldest == n {
                return None;
            }
        }
        Some(Applied { n, is_news, fetch })
    }

    /// Returns the last one of them.
    fn remove(&mut self, which: impl Fn(&Entry) -> bool) -> Option<Entry> {
        let mut last = None;
        for entry in self.entries.extract_if(.., |e| which(e)) {
            self.to_close.extend(entry.on_desktop.iter().map(|p| p.id));
            last = Some(entry);
        }
        if last.is_some() {
            self.changes.mark(changes::NOTIFICATIONS);
        }
        self.wake.notify_one();
        last
    }

    /// Lets the desktop show what `apply` found.
    fn draw(&mut self, applied: &Applied, now: Instant) {
        let Some(at) = self.entries.iter().position(|e| e.n == applied.n) else {
            return;
        };
        let device = self.entries[at].device.clone();
        let next = self.next_pop_up.get_or_insert_with(device, || now);
        if applied.is_news && may_show(next, MAX_BURST, now) {
            self.entries[at].draw = Draw::Alert;
        } else {
            self.update(at);
        }
    }

    /// Lets the pop-up of this entry change, if there is one that looks different.
    fn update(&mut self, at: usize) {
        let entry = &mut self.entries[at];
        let shown = entry.on_desktop.as_ref();
        if self.updates
            && entry.draw != Draw::Alert
            && shown.is_some_and(|p| p.differs(entry, self.replies))
        {
            entry.draw = Draw::Update;
        }
    }

    /// Writes an icon, for [`Self::icon_is_there`]. `None`: nobody waits for it any more, or it cannot be used.
    fn write_icon(&self, number: u64, bytes: Vec<u8>, folder: &Path) -> Option<(IconFile, Saving)> {
        // Without an entry, the phone took the notification back meanwhile.
        self.waits_for(number).filter(|_| is_small_png(&bytes))?;
        let file = IconFile {
            path: folder.join(format!("{number}.png")),
            size: bytes.len(),
        };
        let path = file.path.clone();
        let write = move || fsutil::write_private(&path, &bytes);
        let saving = saving::save(&file.path, Turn::Later, write);
        Some((file, saving))
    }

    fn waits_for(&self, number: u64) -> Option<usize> {
        let is_it = |e: &Entry| e.icon.as_ref().is_some_and(|i| i.number == number);
        self.entries.iter().position(is_it)
    }

    /// `None`: the icon did not come, or cannot be used.
    fn icon_is_there(&mut self, number: u64, file: Option<IconFile>) {
        self.wake.notify_one();
        let Some(at) = self.waits_for(number) else {
            return;
        };
        let device = self.entries[at].device.clone();
        let files = self
            .of(&device)
            .filter_map(|e| e.icon.as_ref()?.file.as_ref());
        let used: usize = files.map(|f| f.size).sum();
        let file = file.filter(|file| used + file.size <= MAX_ICONS_BYTES);
        match (&mut self.entries[at].icon, file) {
            (Some(icon), Some(file)) => icon.file = Some(file),
            (icon, _) => *icon = None,
        }
    }

    fn next_job(&mut self, name_of: impl Fn(&str) -> String, now: Instant) -> Job {
        if let Some(id) = self.to_close.pop() {
            return Job::Close(id);
        }
        let mut turn: Option<Instant> = None;
        for e in &mut self.entries {
            let icon = e.icon.as_ref().map(|i| i.file.as_ref());
            if e.draw == Draw::Nothing || matches!(icon, Some(None)) {
                continue;
            }
            let mut replaces = 0;
            if e.draw == Draw::Alert {
                // Plasma does not show a pop-up again that timed out, so an alert gets a new one.
                if let Some(old) = e.on_desktop.take() {
                    return Job::Close(old.id);
                }
            } else {
                let old = e.on_desktop.as_ref();
                let Some(old) = old.filter(|p| p.differs(e, self.replies)) else {
                    e.draw = Draw::Nothing; // closed meanwhile, or as it was
                    continue;
                };
                // Only with a full account, so that updates never take the place of news.
                let next = self
                    .next_pop_up
                    .get_or_insert_with(e.device.clone(), || now);
                if !may_show(next, 1, now) {
                    turn = Some(turn.map_or(*next, |turn| turn.min(*next)));
                    continue;
                }
                replaces = old.id;
                e.on_desktop.iter_mut().for_each(|p| p.look = None);
            }
            e.draw = Draw::Nothing;
            let device_name = name_of(&e.device);
            let from = match e.app.as_str() {
                "" => device_name.clone(),
                app => format!("{device_name} · {app}"),
            };
            // A phone can be told to leave out everything but the name of the app.
            let mut titles = [&e.title, &e.app].into_iter().filter(|t| !t.is_empty());
            return Job::Show(Box::new(PopUp {
                device: e.device.clone(),
                key: e.key.clone(),
                n: e.n,
                look: e.look(),
                icon_number: e.icon.as_ref().map(|i| i.number),
                replaces,
                title: titles.next().unwrap_or(&device_name).clone(),
                from,
                text: e.text.clone(),
                buttons: e.buttons.clone(),
                can_reply: e.reply_id.is_some(),
                urgent: false,
                icon: icon.flatten().map(|f| f.path.clone()),
                device_name,
            }));
        }
        Job::Wait(turn)
    }

    /// The desktop shows it, as `id`.
    fn is_shown(&mut self, id: u32, pop_up: PopUp) {
        let is_it = |e: &Entry| e.device == pop_up.device && e.key == pop_up.key;
        let Some(at) = self.entries.iter().position(is_it) else {
            self.to_close.push(id); // gone meanwhile
            return;
        };
        self.entries[at].on_desktop = Some(OnDesktop {
            id,
            is_open: true,
            n: pop_up.n,
            can_reply: pop_up.can_reply,
            icon: pop_up.icon_number,
            look: Some(pop_up.look),
        });
        self.update(at); // changed meanwhile
    }

    fn forget_desktop(&mut self) {
        self.to_close.clear();
        self.entries.iter_mut().for_each(|e| e.on_desktop = None);
    }

    fn lost_link(&mut self, device: &str) {
        let mut is_new = false;
        for entry in self.of(device) {
            is_new |= entry.reply_id.take().is_some();
            // Nobody fetches it any more.
            entry.icon.take_if(|i| i.file.is_none());
        }
        if is_new {
            self.changes.mark(changes::NOTIFICATIONS);
        }
        self.wake.notify_one();
    }

    fn of(&mut self, device: &str) -> impl Iterator<Item = &mut Entry> {
        self.entries.iter_mut().filter(move |e| e.device == device)
    }

    /// The newest first. `peek`: for the window, which names the version that it shows instead.
    fn list(&mut self, peek: bool) -> Vec<Value> {
        let newest = self.entries.iter_mut().rev();
        newest
            .map(|e| {
                if !peek {
                    e.listed = Some(e.look());
                }
                json!({
                    "n": e.n,
                    "version": e.version(),
                    "device": e.device,
                    "app": e.app,
                    "title": e.title,
                    "text": e.text,
                    "buttons": e.buttons.iter().map(|b| button(b)).collect::<Vec<_>>(),
                    "canReply": e.reply_id.is_some(),
                    "onScreen": e.on_desktop.as_ref().is_some_and(|p| p.is_open),
                })
            })
            .collect()
    }
}

/// A label for the eye.
fn button(label: &str) -> String {
    clean::line(label, MAX_BUTTON)
}

/// The start of a PNG file with a sensible size. The desktop decodes it.
fn is_small_png(bytes: &[u8]) -> bool {
    let Some(header) = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR") else {
        return false;
    };
    let size = |at: usize| {
        let bytes = header.get(at..at + 4)?.try_into().ok()?;
        Some(u32::from_be_bytes(bytes))
    };
    [size(0), size(4)]
        .iter()
        .all(|size| size.is_some_and(|s| (1..=MAX_ICON_PIXELS).contains(&s)))
}

/// Whether a device may show one more pop-up, if it can show `burst` at once. Its account is full
/// again at `next`.
fn may_show(next: &mut Instant, burst: u32, now: Instant) -> bool {
    let from = (*next).max(now);
    let allowed = from <= now + Duration::from_secs(1) * (burst - 1);
    if allowed {
        *next = from + Duration::from_secs(1);
    }
    allowed
}

/// What exists only while receiving is on.
struct Running {
    registry: Weak<RefCell<Registry>>,
    limits: PayloadLimits,
    sync_step: Duration,
    /// For each device with a link. They end with the link.
    tasks: FewMap<String, Tasks>,
    /// `None`: there is no desktop to show them.
    pop_ups: Option<JoinHandle<()>>,
    client_cfg: Arc<ClientConfig>,
    icons: PathBuf,
}

struct Tasks {
    all: JoinSet<()>,
    /// Connections for icons.
    calls: Rc<Semaphore>,
}

impl Default for Tasks {
    fn default() -> Self {
        Self {
            all: JoinSet::new(),
            calls: Rc::new(Semaphore::new(MAX_ICON_CALLS)),
        }
    }
}

#[derive(Default)]
pub struct Notifications {
    store: Store,
    running: Option<Running>,
    /// Why the last pop-up did not show.
    problem: Option<&'static str>,
}

impl Notifications {
    pub fn new(changes: Changes) -> Self {
        let mut new = Self::default();
        new.store.changes = changes;
        new
    }

    pub fn on_packet(
        &mut self,
        device: &str,
        peer_ip: Option<IpAddr>,
        cert: Vec<u8>,
        is_phone: bool,
        mut packet: Packet,
    ) {
        let Some(running) = &mut self.running else {
            debug!("notifications: ignoring one from {device}, receiving is off");
            return;
        };
        // A phone never shows ours, but can have another app of this name.
        if !is_phone && is_our_own(&packet) {
            debug!("notifications: ignoring our own, sent back by {device}");
            return;
        }
        let limits = running.limits;
        let port = payload::port_in_range(&packet, &limits);
        let tasks = running
            .tasks
            .get_or_insert_with(device.to_owned(), Default::default);
        while tasks.all.try_join_next().is_some() {}
        let call = peer_ip.zip(port.ok());
        let call = call.filter(|_| tasks.all.len() < MAX_TASKS);

        let fits = payload::parse_payload_fields(&packet, MAX_ICON_BYTES, &limits).is_ok();
        // Without a notification service, nothing would show them.
        let shows = running.pop_ups.is_some() && self.problem.is_none();
        let applied = (self.store).apply(device, &packet, call.is_some() && fits && shows);
        if let Some(applied) = &applied {
            self.store.draw(applied, Instant::now());
            self.store.changes.mark(changes::NOTIFICATIONS);
        }
        self.store.wake.notify_one();

        let Some((ip, port)) = call else { return };
        packet.keep_payload();
        let number = applied.and_then(|a| a.fetch);
        let (registry, calls) = (Weak::clone(&running.registry), Rc::clone(&tasks.calls));
        let cfg = Arc::clone(&running.client_cfg);
        // A phone gives each icon a port and waits there, so if we do not want it or it is too
        // slow, we call once and hang up.
        let icon = async move {
            if let Some(number) = number {
                let mut has_come = false;
                // It has its place until it is written, so a slow disk does not fill the memory.
                let file = async {
                    let _call = calls.acquire().await;
                    let bytes = payload::fetch(cfg, ip, &cert, &packet, MAX_ICON_BYTES, &limits);
                    let bytes = bytes.await.ok()?;
                    has_come = true;
                    let (file, saving) = {
                        let registry = registry.upgrade()?;
                        let all = &registry.borrow().notifications;
                        let icons = &all.running.as_ref()?.icons;
                        all.store.write_icon(number, bytes, icons)?
                    };
                    // The registry must be free meanwhile. If the time is over, the file goes, and what still waits with it.
                    saving.await.ok()?;
                    Some(file)
                };
                let file = tokio::time::timeout(ICON_WAIT, file).await.ok().flatten();
                if let Some(registry) = registry.upgrade() {
                    let all = &mut registry.borrow_mut().notifications;
                    all.store.icon_is_there(number, file);
                }
                if has_come {
                    return;
                }
            }
            let _call = calls.acquire().await;
            let _ = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((ip, port))).await;
        };
        tasks.all.spawn_local(crate::task::boxed(icon));
    }

    /// Without a desktop, so that a test can see what arrives.
    #[cfg(test)]
    pub(crate) fn turn_on(&mut self, client_cfg: Arc<ClientConfig>) {
        self.running = Some(Running {
            registry: Weak::new(),
            limits: PayloadLimits::default(),
            sync_step: SYNC_STEP,
            tasks: FewMap::default(),
            pop_ups: None,
            client_cfg,
            icons: PathBuf::new(),
        });
    }

    pub fn is_on(&self) -> bool {
        self.running.is_some()
    }

    /// The list stays: a short gap must not take away unread messages.
    pub fn link_lost(&mut self, device: &str) {
        if let Some(running) = &mut self.running {
            running.tasks.remove(device);
        }
        self.store.lost_link(device);
    }

    /// The device was unpaired, or may not send them any more.
    pub fn forget(&mut self, device: &str) {
        self.link_lost(device);
        self.store.remove(|e| e.device == device);
        self.store.next_pop_up.remove(device);
    }

    /// The answer of the control command.
    pub fn status(&mut self, peek: bool) -> Value {
        let has_pop_ups = self.running.as_ref().map(|r| r.pop_ups.is_some());
        let reason = match has_pop_ups {
            None => Some("receiving is off"),
            Some(false) if cfg!(target_os = "macos") => {
                Some("there are none on a Mac yet, only this list")
            }
            Some(false) if cfg!(windows) => Some("there are none on Windows yet, only this list"),
            Some(_) => self.problem,
        };
        json!({
            "receive": self.running.is_some(),
            "backend": if reason.is_none() { "dbus" } else { "none" },
            "reason": reason,
            "items": self.store.list(peek),
        })
    }
}

/// The phone answers a request with everything it shows. The first one can come too early for it.
async fn sync(registry: Weak<RefCell<Registry>>, device: String, step: Duration) {
    tokio::time::sleep(step).await;
    if let Some(registry) = registry.upgrade() {
        let request = request("request", json!(true));
        (registry.borrow()).send_to_peer_if_capable(&device, &request);
    }
    tokio::time::sleep(step).await;
    if let Some(registry) = registry.upgrade() {
        let store = &mut registry.borrow_mut().notifications.store;
        store.remove(|e| e.device == device && e.unconfirmed);
    }
}

fn request(field: &str, value: Value) -> Packet {
    packet_with(packet::TYPE_NOTIFICATION_REQUEST, &[(field, value)])
}

fn packet_with(packet_type: &str, fields: &[(&str, Value)]) -> Packet {
    let mut body = Map::new(); // `collect` would add 4 KB to the program
    for (name, value) in fields {
        body.insert((*name).to_owned(), value.clone());
    }
    Packet::new(packet_type, body)
}

/// In its turn: a picture that still waits to be written would make the folder again.
fn remove(icons: PathBuf) {
    if saving::rests() && !icons.exists() {
        return;
    }
    drop(saving::save(&icons.clone(), Turn::Later, move || {
        let _ = fs::remove_dir_all(icons);
        Ok(())
    }));
}

/// Turns receiving on or off. Off forgets everything at once.
pub async fn switch(ctx: &LinkContext, limits: PayloadLimits, on: bool) {
    let registry = &ctx.registry;
    let icons = paths::runtime_dir().map(|dir| dir.join("icons"));
    let icons = icons.unwrap_or_default(); // the daemon does not start without one
    let is_on = registry.borrow().notifications.running.is_some();
    if !is_on {
        remove(icons.clone()); // after a crash
    }
    if on == is_on {
        return;
    }
    if on {
        start(ctx, limits, icons);
        return;
    }
    let pop_ups = {
        let mut registry = registry.borrow_mut();
        let running = registry.notifications.running.take();
        registry.notifications.store.remove(|_| true);
        registry.notifications.store.entries = Vec::new();
        registry.send_to_capable_peers(&request("request", json!(false)));
        running.and_then(|r| r.pop_ups)
    };
    if let Some(mut task) = pop_ups
        && tokio::time::timeout(STOP_WAIT, &mut task).await.is_err()
    {
        task.abort();
    }
    let store = &mut registry.borrow_mut().notifications.store;
    (store.to_close, store.next_pop_up) = (Vec::new(), FewMap::default());
    remove(icons);
}

fn start(ctx: &LinkContext, limits: PayloadLimits, icons: PathBuf) {
    let mut sync_step = SYNC_STEP;
    if ctx.is_test()
        && let Some(ms) = test_env::var("DESKWEAVE_NOTIFY_SYNC_MS")
        && let Ok(ms) = ms.parse()
    {
        sync_step = Duration::from_millis(ms);
    }
    let mut registry = ctx.registry.borrow_mut();
    let all = &mut registry.notifications;
    all.problem = None;
    #[cfg(target_os = "linux")]
    let pop_ups = match crate::dbus::bus_address() {
        Ok(bus) => {
            let (registry, wake) = (Rc::clone(&ctx.registry), Rc::clone(&all.store.wake));
            Some(crate::task::spawn(linux::run(registry, wake, bus)))
        }
        Err(problem) => {
            all.problem = Some(problem);
            None
        }
    };
    #[cfg(not(target_os = "linux"))]
    let pop_ups = None;
    all.running = Some(Running {
        registry: Rc::downgrade(&ctx.registry),
        limits,
        sync_step,
        tasks: FewMap::default(),
        pop_ups,
        client_cfg: Arc::clone(&ctx.client_cfg),
        icons,
    });
    let linked = registry.devices.values();
    let linked = linked.filter(|d| d.paired && d.link.is_some());
    for device in linked.map(|d| d.id.clone()).collect::<Vec<_>>() {
        registry.notifications_ready(&device);
    }
}

impl Registry {
    /// A paired device has a new link.
    pub fn notifications_ready(&mut self, device: &str) {
        if !self.allows(device, features::NOTIFICATIONS_RECEIVE) {
            return;
        }
        let is_phone = self.peer_accepts_packet(device, packet::TYPE_NOTIFICATION_REPLY);
        let Some(running) = &mut self.notifications.running else {
            return;
        };
        // The old link may still be there. The phone took its reply IDs back with it.
        self.notifications.store.lost_link(device);
        let mut tasks = Tasks::default();
        if is_phone {
            // A computer never lists its notifications again, so it keeps those it has.
            let registry = Weak::clone(&running.registry);
            let sync = sync(registry, device.to_owned(), running.sync_step);
            tasks.all.spawn_local(crate::task::boxed(sync));
            let entries = self.notifications.store.of(device);
            entries.for_each(|e| e.unconfirmed = true);
        }
        running.tasks.insert(device.to_owned(), tasks);
        self.send_to_peer_if_capable(device, &request("request", json!(true)));
    }

    /// Does what the control command asks for: `dismiss`, `action` or `reply`. With a `version`, only
    /// if the notification is still like that.
    pub fn change_notification(&mut self, what: &str, value: &Value) -> Result<(), Refusal> {
        let refuse = |code, msg: &str| Err(Refusal(code, msg.to_owned(), None));
        let (n, button, text) = match what {
            "dismiss" => (value.get("n").unwrap_or(value), 0, ""),
            "action" => match value["button"].as_u64() {
                Some(button @ 1..=3) => (&value["n"], button as usize, ""),
                _ => return refuse(ErrorCode::BadArgs, "'button' must be 1, 2 or 3"),
            },
            "reply" => match value["text"].as_str() {
                Some(text) => (&value["n"], 0, text),
                None => return refuse(ErrorCode::BadArgs, "'text' must be a string"),
            },
            _ => return refuse(ErrorCode::BadArgs, "unknown argument"),
        };
        let Some(n) = n.as_u64() else {
            return refuse(ErrorCode::BadArgs, "a notification has a number");
        };
        let entries = &self.notifications.store.entries;
        let Some(entry) = entries.iter().find(|e| e.n == n) else {
            return refuse(
                ErrorCode::NotFound,
                &format!("there is no notification {n}"),
            );
        };
        let is_as_seen = match value.get("version") {
            Some(version) => *version == entry.version(),
            None => what != "action" || entry.listed == Some(entry.look()),
        };
        if !is_as_seen {
            let msg = "this notification has changed since the last list: look again";
            return refuse(ErrorCode::BadState, msg);
        }
        match what {
            "dismiss" => {
                if let Some(entry) = self.notifications.store.remove(|e| e.n == n)
                    && entry.clearable
                {
                    let cancel = request("cancel", json!(entry.key));
                    self.send_to_peer_if_capable(&entry.device, &cancel);
                }
                Ok(())
            }
            "action" => {
                let label = entry.buttons.get(button - 1).cloned();
                self.answer_notification(n, &Answer::Button(label))
            }
            _ => self.answer_notification(n, &Answer::Reply(text)),
        }
    }

    /// Sends it to the device of this notification, which must be there.
    fn answer_notification(&mut self, n: u64, answer: &Answer) -> Result<(), Refusal> {
        let refuse = |msg: &str| Err(Refusal(ErrorCode::BadState, msg.to_owned(), None));
        let entries = &self.notifications.store.entries;
        let Some(at) = entries.iter().position(|e| e.n == n) else {
            return refuse("this notification is gone");
        };
        let entry = &entries[at];
        if !self.has_link(&entry.device) {
            return refuse("the device is not connected");
        }
        let packet = match answer {
            Answer::Button(None) => return refuse("this notification has no such button"),
            Answer::Button(Some(label)) => {
                let fields = [("key", json!(entry.key)), ("action", json!(label))];
                packet_with(packet::TYPE_NOTIFICATION_ACTION, &fields)
            }
            Answer::Reply(text) => {
                if text.trim().is_empty() || text.chars().count() > MAX_REPLY {
                    let msg = "a reply has 1 to 5000 characters";
                    return Err(Refusal(ErrorCode::BadArgs, msg.to_owned(), None));
                }
                let Some(id) = &entry.reply_id else {
                    let msg = "this notification takes no reply, or it was answered already";
                    return refuse(msg);
                };
                let fields = [("requestReplyId", json!(id)), ("message", json!(text))];
                packet_with(packet::TYPE_NOTIFICATION_REPLY, &fields)
            }
        };
        if !self.send_to_peer_if_capable(&entry.device, &packet) {
            return refuse("the device does not accept this");
        }
        if let Answer::Reply(_) = answer {
            let store = &mut self.notifications.store;
            // The phone takes each reply ID once. The pop-up loses its field for it.
            store.entries[at].reply_id = None;
            store.changes.mark(changes::NOTIFICATIONS);
            store.update(at);
            store.wake.notify_one();
        }
        Ok(())
    }

    pub fn next_pop_up_job(&mut self) -> Job {
        let trust = &self.trust;
        let name = |id: &str| trust.get(id).map_or("?", |d| d.shown_name()).to_owned();
        match self.notifications.store.next_job(name, Instant::now()) {
            Job::Wait(_) if self.notifications.running.is_none() => Job::Stop,
            job => job,
        }
    }

    pub fn pop_up_is_shown(&mut self, id: u32, pop_up: PopUp) {
        self.notifications.problem = None;
        self.notifications.store.is_shown(id, pop_up);
        self.changes.mark(changes::NOTIFICATIONS);
    }

    /// Those that wait would fail too. They stay in the list.
    pub fn pop_up_failed(&mut self, problem: &'static str, lost_desktop: bool) {
        debug!("notifications: no pop-up: {problem}");
        self.changes.mark(changes::NOTIFICATIONS);
        let all = &mut self.notifications;
        all.problem = Some(problem);
        let entries = all.store.entries.iter_mut();
        entries.for_each(|e| e.draw = Draw::Nothing);
        if lost_desktop {
            all.store.forget_desktop();
        }
    }

    pub fn on_pop_up_event(&mut self, event: Event) {
        if matches!(event, Event::NewService | Event::Closed { .. }) {
            self.changes.mark(changes::NOTIFICATIONS);
        }
        let store = &mut self.notifications.store;
        let (id, button, text) = match event {
            Event::NewService => return store.forget_desktop(),
            Event::Service { replies, updates } => {
                (store.replies, store.updates) = (replies, updates);
                return;
            }
            Event::TooLate { id } => {
                let has_it = |e: &Entry| e.on_desktop.as_ref().is_some_and(|p| p.id == id);
                if !store.entries.iter().any(has_it) {
                    store.to_close.push(id);
                }
                return;
            }
            Event::Pressed { id, button } => (id, Some(button), String::new()),
            Event::Replied { id, text } => (id, None, text),
            Event::Closed { id, timed_out } => {
                // The phone is not told: a stray click must not delete an unread message there.
                for entry in &mut store.entries {
                    if let Some(shown) = entry.on_desktop.as_mut().filter(|p| p.id == id) {
                        shown.is_open = false;
                        entry.on_desktop.take_if(|_| !timed_out);
                    }
                }
                return;
            }
        };
        let is_it = |e: &&mut Entry| e.on_desktop.as_ref().is_some_and(|p| p.id == id);
        let Some(entry) = store.entries.iter_mut().find(is_it) else {
            return;
        };
        let (n, look) = (entry.n, entry.look());
        // A button can mean something else with another text. A reply goes to the same person.
        let is_outdated = entry.on_desktop.as_ref().is_some_and(|shown| match button {
            Some(_) => shown.look != Some(look),
            None => shown.n != n,
        });
        if is_outdated {
            entry.draw = Draw::Alert; // the user decides again, on what they see then
            return;
        }
        let answer = match button {
            Some(button) => Answer::Button(entry.buttons.get(button).cloned()),
            None => Answer::Reply(&text),
        };
        if let Err(refusal) = self.answer_notification(n, &answer) {
            warn!("notifications: no answer sent: {}", refusal.1);
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn packet(body: Value) -> Packet {
        let body = body.as_object().expect("an object").clone();
        Packet::new(packet::TYPE_NOTIFICATION, body)
    }

    fn put(store: &mut Store, device: &str, body: Value) {
        store.apply(device, &packet(body), false);
    }

    fn after(bodies: &[Value]) -> Store {
        let mut store = Store::default();
        for body in bodies {
            put(&mut store, "phone", body.clone());
        }
        store
    }

    fn numbers(store: &mut Store) -> Vec<u64> {
        let list = store.list(false);
        list.iter().filter_map(|e| e["n"].as_u64()).collect()
    }

    #[test]
    fn ids() {
        let long = "k".repeat(1024);
        for (id, key) in [
            (json!("0|org.app|1|null|10"), Some("0|org.app|1|null|10")),
            (json!(7), Some("7")),
            (json!(-7), Some("-7")),
            (json!(u64::MAX), Some("18446744073709551615")),
            (json!(long), Some(long.as_str())),
            (json!(format!("{long}k")), None),
            (json!(""), None),
            (json!(7.5), None),
            (json!(true), None),
            (json!(["a"]), None),
            (Value::Null, None),
        ] {
            let store = after(&[json!({ "id": id })]);
            let got = store.entries.first().map(|e| e.key.as_str());
            assert_eq!(got, key, "{id}");
        }
        assert!(after(&[json!({ "title": "x" })]).entries.is_empty());
    }

    #[test]
    fn each_field_missing_wrong_or_at_its_limit() {
        let of = |field: &str, value: Value| {
            let mut store = after(&[json!({ "id": "a", field: value })]);
            store.list(false).remove(0)
        };
        for (field, shown_as, limit) in [
            ("appName", "app", 100),
            ("title", "title", 200),
            ("text", "text", 1000),
            ("ticker", "text", 1000),
        ] {
            assert_eq!(of("other", json!("x"))[shown_as], "", "{field}");
            assert_eq!(of(field, json!(5))[shown_as], "", "{field}");
            let most = "\u{e9}".repeat(limit);
            assert_eq!(of(field, json!(most))[shown_as], json!(most), "{field}");
            let cut = format!("{}…", "\u{e9}".repeat(limit - 1));
            let over = json!(format!("{most}\u{e9}"));
            assert_eq!(of(field, over)[shown_as], json!(cut), "{field}");
        }
        for (id, can_reply) in [
            (json!("r".repeat(128)), true),
            (json!("r".repeat(129)), false),
            (json!(""), false),
            (json!(1), false),
        ] {
            let entry = of("requestReplyId", id.clone());
            assert_eq!(entry["canReply"], can_reply, "{id}");
        }
        for (value, clearable) in [(json!(true), true), (json!("true"), false)] {
            let store = after(&[json!({ "id": "a", "isClearable": value })]);
            assert_eq!(store.entries[0].clearable, clearable);
        }
        assert!(!after(&[json!({ "id": "a" })]).entries[0].clearable);
        let kept = after(&[
            json!({ "id": "a" }),
            json!({ "id": "a", "isCancel": "true" }),
        ]);
        assert_eq!(kept.entries.len(), 1);
    }

    #[test]
    fn the_ticker_only_replaces_missing_text() {
        for (title, text, shown) in [
            (Some("T"), None, ""),
            (None, Some("x"), "x"),
            (None, None, "tick"),
            (Some("\u{200b}"), Some(" "), "tick"),
        ] {
            let mut body = json!({ "id": "a", "ticker": "tick" });
            if let Some(title) = title {
                body["title"] = json!(title);
            }
            if let Some(text) = text {
                body["text"] = json!(text);
            }
            assert_eq!(after(&[body]).entries[0].text, shown, "{title:?} {text:?}");
        }
    }

    #[test]
    fn three_usable_buttons_are_kept_as_they_came() {
        let raw = "Mark\u{2063} as read";
        let (most, over) = ("b".repeat(256), "b".repeat(257));
        let actions = json!([over, 5, "", "\u{200b}", raw, most, "third", "fourth"]);
        let mut store = after(&[json!({ "id": "a", "actions": actions })]);
        assert_eq!(store.entries[0].buttons, [raw, most.as_str(), "third"]);
        let cut = format!("{}…", "b".repeat(39));
        let shown = json!(["Mark as read", cut, "third"]);
        assert_eq!(store.list(false)[0]["buttons"], shown);
        for wrong in [json!("Open"), json!({ "a": "Open" }), Value::Null] {
            let store = after(&[json!({ "id": "a", "actions": wrong })]);
            assert!(store.entries[0].buttons.is_empty());
        }
    }

    // TwinDesk's notif-guard.js, "is it ours".
    #[test]
    fn our_own_pop_up_is_not_taken_back() {
        for (app, ours) in [
            ("Weave", true),
            (" We\u{200b}ave ", true),
            // An older version on the other computer.
            ("Deskweave", true),
            ("WhatsApp", false),
            ("Weave Notes", false),
        ] {
            let packet = packet(json!({ "id": "a", "appName": app }));
            assert_eq!(is_our_own(&packet), ours, "{app:?}");
        }
    }

    #[test]
    fn an_update_keeps_its_number_and_a_number_never_returns() {
        let mut store = after(&[
            json!({ "id": "a", "title": "one" }),
            json!({ "id": "b", "title": "two" }),
        ]);
        assert_eq!(numbers(&mut store), [2, 1]);
        // Listed again as it is: not newer.
        put(&mut store, "phone", json!({ "id": "a", "title": "one" }));
        assert_eq!(numbers(&mut store), [2, 1]);
        let more = json!({ "id": "a", "title": "one", "text": "more" });
        put(&mut store, "phone", more);
        assert_eq!(numbers(&mut store), [1, 2]);
        // The same key on another device is another notification.
        put(&mut store, "tablet", json!({ "id": "a", "title": "x" }));
        assert_eq!(numbers(&mut store), [3, 1, 2]);
        put(&mut store, "phone", json!({ "id": "a", "isCancel": true }));
        put(&mut store, "phone", json!({ "id": "?", "isCancel": true }));
        assert_eq!(numbers(&mut store), [3, 2]);
        put(&mut store, "phone", json!({ "id": "a", "title": "one" }));
        assert_eq!(numbers(&mut store), [4, 3, 2]);
    }

    #[test]
    fn the_51st_pushes_out_the_oldest_of_its_device() {
        let mut store = after(&[]);
        put(&mut store, "tablet", json!({ "id": 0 }));
        for id in 1..=51 {
            put(&mut store, "phone", json!({ "id": id }));
        }
        assert_eq!(store.entries.len(), 51);
        assert_eq!(store.entries[0].device, "tablet");
        assert_eq!(store.entries[1].key, "2");
        assert_eq!(numbers(&mut store).len(), 51);
    }

    // A chat app can use the same key for its next message, from somebody else.
    #[test]
    fn a_reply_never_reaches_another_person() {
        let mut store = after(&[json!({ "id": "a", "text": "Alice: hi" })]);
        put(&mut store, "phone", json!({ "id": "a", "text": "Bob: hi" }));
        assert_eq!(numbers(&mut store), [2]);
        for (app, title) in [("Chat", "Bob"), ("Bank", "Alice")] {
            let actions = json!(["Mark as read"]);
            let of = |app: &str, title: &str| json!({ "id": "a", "appName": app, "title": title, "actions": actions });
            let mut store = after(&[of("Chat", "Alice")]);
            assert_eq!(numbers(&mut store), [1]);
            put(&mut store, "phone", of(app, title));
            assert!(store.entries[0].listed.is_none());
            assert_eq!(numbers(&mut store), [2]);
        }
    }

    #[test]
    fn a_phone_that_lists_the_newest_first_changes_nothing() {
        let list: Vec<_> = (1..=60)
            .rev()
            .map(|time| json!({ "id": time, "time": time.to_string() }))
            .collect();
        let mut store = after(&list);
        let keys = |store: &Store| -> Vec<String> {
            store.entries.iter().map(|e| e.key.clone()).collect()
        };
        let newest: Vec<_> = (11..=60).map(|time| time.to_string()).collect();
        assert_eq!(keys(&store), newest);
        let before = numbers(&mut store);
        for body in &list {
            put(&mut store, "phone", body.clone());
        }
        assert_eq!(keys(&store), newest);
        assert_eq!(numbers(&mut store), before);
        // Without a time it is from now, and so is one from the future.
        put(&mut store, "phone", json!({ "id": "x" }));
        assert_eq!(keys(&store)[49], "x");
        let future = u128::MAX.to_string();
        for id in 100..150 {
            put(&mut store, "phone", json!({ "id": id, "time": future }));
        }
        put(&mut store, "phone", json!({ "id": "y" }));
        assert_eq!(keys(&store)[49], "y");
    }

    #[test]
    fn a_lost_link_takes_only_the_reply_ids_and_unpairing_takes_all() {
        let mut all = Notifications::default();
        for device in ["phone", "tablet"] {
            let body = json!({ "id": "a", "requestReplyId": "r" });
            put(&mut all.store, device, body);
        }
        all.link_lost("phone");
        let can_reply = |all: &mut Notifications| -> Vec<bool> {
            let items = all.status(false)["items"]
                .as_array()
                .expect("items")
                .clone();
            items.iter().map(|e| e["canReply"] == true).collect()
        };
        assert_eq!(can_reply(&mut all), [true, false]);
        let now = Instant::now();
        all.store.next_pop_up.insert("tablet".to_owned(), now);
        all.forget("tablet");
        assert!(all.store.next_pop_up.is_empty());
        assert_eq!(can_reply(&mut all), [false]);
    }

    /// Like a packet long after the last one, and what the desktop has to do then.
    fn jobs(store: &mut Store, body: Value, icon_offered: bool) -> Vec<Job> {
        store.next_pop_up.clear();
        if let Some(applied) = store.apply("phone", &packet(body), icon_offered) {
            store.draw(&applied, Instant::now());
        }
        all_jobs(store, Instant::now())
    }

    fn all_jobs(store: &mut Store, now: Instant) -> Vec<Job> {
        let next = || match store.next_job(|_| "Phone".to_owned(), now) {
            Job::Wait(_) => None,
            job => Some(job),
        };
        std::iter::from_fn(next).collect()
    }

    /// Of a desktop that can do everything.
    fn plasma() -> Store {
        Store {
            replies: true,
            updates: true,
            ..Store::default()
        }
    }

    /// The desktop shows what is asked for with this number, slowly. Returns what it was.
    fn show(store: &mut Store, jobs: Vec<Job>, id: u32) -> String {
        store.next_pop_up.clear();
        let mut done = Vec::new();
        for job in jobs {
            match job {
                Job::Close(id) => done.push(format!("close {id}")),
                Job::Show(pop_up) => {
                    done.push(format!("{} at {}", pop_up.title, pop_up.replaces));
                    store.is_shown(id, *pop_up);
                }
                _ => {}
            }
        }
        done.join(", ")
    }

    #[test]
    fn only_news_pops_up_and_a_silent_update_replaces() {
        let news =
            |title: &str, silent: bool| json!({ "id": "a", "title": title, "silent": silent });
        let mut store = plasma();
        for (body, id, expected) in [
            (news("1", true), 0, ""),
            (news("1", false), 0, ""), // listed already
            (news("2", false), 7, "2 at 0"),
            (news("2", false), 0, ""),
            (news("3", true), 7, "3 at 7"),
            // Other buttons alone are no news.
            (
                json!({ "id": "a", "title": "3", "actions": ["x"] }),
                7,
                "3 at 7",
            ),
            (
                json!({ "id": "a", "title": "3", "actions": ["x"], "requestReplyId": "r" }),
                7,
                "3 at 7",
            ),
            (news("4", false), 8, "close 7, 4 at 0"),
            (json!({ "id": "a", "isCancel": true }), 0, "close 8"),
            (json!({ "id": "a", "isCancel": true }), 0, ""),
        ] {
            let todo = jobs(&mut store, body.clone(), false);
            assert_eq!(show(&mut store, todo, id), expected, "{body}");
        }
        // Timed out: nothing silent brings it back.
        let todo = jobs(&mut store, news("5", false), false);
        show(&mut store, todo, 9);
        store.entries[0].on_desktop.as_mut().expect("shown").is_open = false;
        let silent = json!({ "id": "a", "title": "5", "text": "x", "silent": true });
        assert!(jobs(&mut store, silent, false).is_empty());
        assert_eq!(store.list(false)[0]["onScreen"], false);
        let todo = jobs(&mut store, news("7", false), false);
        assert_eq!(show(&mut store, todo, 10), "close 9, 7 at 0");
        store.remove(|_| true);
        let todo = all_jobs(&mut store, Instant::now());
        assert_eq!(show(&mut store, todo, 0), "close 10");
    }

    /// After a restart, a number can belong to another chat that looks the same.
    #[test]
    fn a_version_is_of_one_message_only() {
        let mut store = Store::default();
        for (device, id) in [("phone", "a"), ("phone", "b"), ("tablet", "a")] {
            let same = json!({ "id": id, "title": "Alice", "text": "Yes?" });
            store.apply(device, &packet(same), false).expect("new");
        }
        let versions: std::collections::HashSet<_> =
            store.entries.iter().map(Entry::version).collect();
        assert_eq!(versions.len(), 3);
        let looks: std::collections::HashSet<_> = store.entries.iter().map(Entry::look).collect();
        assert_eq!(looks.len(), 1);
    }

    #[test]
    fn what_changes_while_the_desktop_is_busy_is_not_lost() {
        let news = |title: &str| json!({ "id": "a", "title": title, "silent": true });
        let mut store = plasma();
        let first = json!({ "id": "a", "title": "Alice" });
        let todo = jobs(&mut store, first.clone(), false);
        assert!(jobs(&mut store, news("Bob"), false).is_empty());
        assert_eq!(show(&mut store, todo, 7), "Alice at 0");
        let shown = store.entries[0].on_desktop.as_ref().expect("shown");
        assert_ne!(shown.n, store.entries[0].n, "a press on it is not for Bob");
        let todo = all_jobs(&mut store, Instant::now());
        assert_eq!(show(&mut store, todo, 7), "Bob at 7");
        // Taken back.
        let todo = jobs(&mut store, first, false);
        put(&mut store, "phone", json!({ "id": "a", "isCancel": true }));
        assert_eq!(show(&mut store, todo, 8), "close 7, Alice at 0");
        let todo = all_jobs(&mut store, Instant::now());
        assert_eq!(show(&mut store, todo, 0), "close 8");
    }

    #[test]
    fn a_change_that_the_desktop_did_not_confirm_is_drawn_again() {
        let news = |text: &str| json!({ "id": "a", "title": "Bank", "text": text });
        let silent = |text: &str| {
            json!({
                "id": "a", "title": "Bank", "text": text, "silent": true,
            })
        };
        let mut store = plasma();
        let todo = jobs(&mut store, news("5"), false);
        show(&mut store, todo, 7);
        assert_eq!(jobs(&mut store, silent("5000"), false).len(), 1);
        // The user may see 5000 now.
        let todo = jobs(&mut store, silent("5"), false);
        assert_eq!(show(&mut store, todo, 7), "Bank at 7");
    }

    #[test]
    fn over_the_limit_a_pop_up_changes_later() {
        let mut store = plasma();
        let news = |title: &str, text: &str| json!({ "id": "a", "title": title, "text": text });
        let todo = jobs(&mut store, news("Alice", "1"), false);
        show(&mut store, todo, 7);
        let (now, second) = (Instant::now(), Duration::from_secs(1));
        store
            .next_pop_up
            .insert("phone".to_owned(), now + 5 * second);
        for (title, text) in [("Alice", "2"), ("Alice", "3"), ("Bob", "3")] {
            let applied = store.apply("phone", &packet(news(title, text)), false);
            store.draw(&applied.expect("an entry"), now);
            let job = store.next_job(|_| "Phone".to_owned(), now);
            assert!(matches!(job, Job::Wait(Some(at)) if at == now + 5 * second));
        }
        assert!(all_jobs(&mut store, now + 4 * second).is_empty());
        let todo = all_jobs(&mut store, now + 5 * second);
        assert_eq!(show(&mut store, todo, 7), "Bob at 7", "the last one");
    }

    #[test]
    fn five_pop_ups_at_once_and_then_one_each_second() {
        let start = Instant::now();
        let mut next = start;
        let mut allowed = |ms: u64, burst: u32| {
            let now = start + Duration::from_millis(ms);
            (0..10).filter(|_| may_show(&mut next, burst, now)).count()
        };
        let counts = [0, 900, 1000, 1500, 3000, 60_000].map(|ms| allowed(ms, 5));
        assert_eq!(counts, [5, 0, 1, 0, 2, 5]);
        // An update needs a full account, and leaves room for four.
        assert_eq!(allowed(64_900, 1), 0);
        assert_eq!((allowed(65_000, 1), allowed(65_000, 5)), (1, 4));
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        png.extend(width.to_be_bytes());
        png.extend(height.to_be_bytes());
        png
    }

    // TwinDesk's imgsize.js, its PNG cases.
    #[test]
    fn an_icon_is_a_small_png() {
        for (width, height, fits) in [
            (64, 64, true),
            (1, 1024, true),
            (0, 1, false),
            (1, 0, false),
            (1025, 1, false),
            (1, 1025, false),
            (2048, 2048, false),
            (50_000, 50_000, false),
        ] {
            let png = png(width, height);
            assert_eq!(is_small_png(&png), fits, "{width} x {height}");
            assert!(!is_small_png(&png[..23]));
            assert!(!is_small_png(&png[1..]));
        }
        assert!(is_small_png(include_bytes!(
            "../../tests/fixtures/tiny.png"
        )));
        assert!(!is_small_png(&[0; 100]));
        assert!(!is_small_png(&[0xff, 0xd8, 0xff]));
    }

    impl Store {
        fn icon_arrived(&mut self, number: u64, bytes: Option<&[u8]>, folder: &Path) {
            let written = bytes.and_then(|bytes| self.write_icon(number, bytes.to_vec(), folder));
            let file = written.and_then(|(file, saving)| saving.wait().map(|()| file).ok());
            self.icon_is_there(number, file);
        }
    }

    fn files_in(folder: &tempfile::TempDir) -> usize {
        saving::all_until(Turn::Later).wait().expect("all");
        fs::read_dir(folder.path()).expect("list").count()
    }

    #[test]
    fn an_icon_is_kept_while_its_hash_is() {
        let folder = tempfile::tempdir().expect("a folder");
        let files = || files_in(&folder);
        let news = |text: &str, hash: Value| {
            json!({
                "id": "a", "title": "x", "text": text, "payloadHash": hash,
            })
        };
        let mut store = plasma();
        assert!(
            jobs(&mut store, news("1", json!("h1")), true).is_empty(),
            "it waits"
        );
        store.icon_arrived(1, Some(&png(9, 9)), folder.path());
        let Some(Job::Show(pop_up)) = all_jobs(&mut store, Instant::now()).pop() else {
            panic!("no pop-up");
        };
        let path = pop_up.icon.expect("an icon");
        assert_eq!(path, folder.path().join("1.png"));
        assert_eq!(fs::read(&path).expect("the icon"), png(9, 9));

        let mut icon_after = |body: Value, offered: bool| {
            jobs(&mut store, body, offered);
            store.entries[0].icon.as_ref().map(|i| i.number)
        };
        assert_eq!(icon_after(news("2", json!("h1")), false), Some(1));
        // Another link: the phone sends it again.
        assert_eq!(icon_after(news("2", json!("h1")), true), Some(1));
        assert_eq!(files(), 1);
        assert_eq!(icon_after(news("2", json!("h2")), true), Some(2));
        assert_eq!(files(), 0, "the old one is gone");
        assert_eq!(icon_after(news("2", json!("h2")), false), Some(2));
        assert_eq!(icon_after(news("2", json!("h3")), false), None);
        // A hash that is missing or too long says nothing.
        for hash in [Value::Null, json!("h".repeat(65))] {
            let number = icon_after(news("3", hash.clone()), true);
            assert!(number > Some(2), "{hash}");
            assert_eq!(icon_after(news("3", hash), false), None);
        }

        // Too late, or no icon: the pop-up comes without.
        for bytes in [None, Some(&b"GIF89a"[..])] {
            jobs(&mut store, news("4", json!("late")), true);
            let number = store.last_icon;
            store.icon_arrived(number, bytes, folder.path());
            assert!(store.entries[0].icon.is_none());
        }
        // Taken back meanwhile.
        jobs(&mut store, news("5", json!("h5")), true);
        put(&mut store, "phone", json!({ "id": "a", "isCancel": true }));
        store.icon_arrived(store.last_icon, Some(&png(9, 9)), folder.path());
        assert_eq!(files(), 0);
    }

    #[test]
    fn all_icons_of_a_device_together_have_a_limit() {
        let folder = tempfile::tempdir().expect("a folder");
        let mut store = after(&[]);
        let mut big = png(9, 9);
        big.resize(MAX_ICON_BYTES, 0);
        for id in 0..17 {
            store.apply("phone", &packet(json!({ "id": id })), true);
            store.icon_arrived(store.last_icon, Some(&big), folder.path());
        }
        let with_icon = store.entries.iter().filter(|e| e.icon.is_some());
        assert_eq!(with_icon.count(), 16);
        store.apply("tablet", &packet(json!({ "id": 0 })), true);
        store.icon_arrived(store.last_icon, Some(&big), folder.path());
        assert!(store.of("tablet").all(|e| e.icon.is_some()));
        store.remove(|_| true);
        assert_eq!(files_in(&folder), 0);
    }
}
