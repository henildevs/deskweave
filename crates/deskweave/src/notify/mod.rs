// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: linux/notifs.js, shared/notifacts.js

//! The notifications of paired devices (`kdeconnect.notification`), in memory only. What they say
//! is never logged. So nothing that holds it has `Debug`.

pub mod clean;

use std::cell::RefCell;
use std::collections::HashMap;
use std::net::IpAddr;
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::time::{Duration, UNIX_EPOCH};

use deskweave_core::ipc::ErrorCode;
use log::debug;
use serde_json::{Map, Value, json};
use tokio::net::TcpStream;
use tokio::task::JoinSet;

use crate::devices::Registry;
use crate::features::Refusal;
use crate::link::{CONNECT_TIMEOUT, LinkContext};
use crate::packet::{self, Packet};
use crate::payload::{self, PayloadLimits};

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
/// This long after its link began, a phone is asked again. After twice that, what it did not list
/// is gone there too.
const SYNC_STEP: Duration = Duration::from_secs(5);
/// The app name of our own pop-ups, which another program may send back to us.
const OWN_APP: &str = "Deskweave";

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
    /// The buttons that the last list showed. A press means what the user saw.
    shown: Vec<String>,
    reply_id: Option<String>,
    clearable: bool,
    /// Not mentioned since the link began.
    unconfirmed: bool,
    /// When the phone showed it, in milliseconds. A phone lists its most important one first.
    time: u128,
}

#[derive(Default)]
struct Store {
    /// Never used again, also after receiving was off: `reply 3` must not reach another person.
    last_n: u64,
    /// The oldest first.
    entries: Vec<Entry>,
}

impl Store {
    fn apply(&mut self, device: &str, packet: &Packet) {
        let key = match packet.body.get("id") {
            Some(Value::String(id)) => id.clone(),
            // KDE Connect on a computer.
            Some(Value::Number(id)) if id.is_i64() || id.is_u64() => id.to_string(),
            _ => String::new(),
        };
        if key.is_empty() || key.len() > MAX_KEY_BYTES {
            debug!("notifications: ignoring one from {device} without a usable id");
            return;
        }
        let known = |e: &Entry| e.device == device && e.key == key;
        let at = self.entries.iter().position(known);
        if packet.body_bool("isCancel") == Some(true) {
            if let Some(at) = at {
                self.entries.remove(at);
            }
            return;
        }
        let field = |name| packet.body_str(name).unwrap_or_default();
        let app = clean::line(field("appName"), MAX_APP);
        if app == OWN_APP {
            debug!("notifications: ignoring our own, sent back by {device}");
            return;
        }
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
            shown: Vec::new(),
            reply_id: reply_id.map(str::to_owned),
            clearable: packet.body_bool("isClearable") == Some(true),
            unconfirmed: false,
            // Its clock may be wrong, but nothing is from the future.
            time: field("time").parse().unwrap_or(now).min(now),
            key,
        };
        if let Some(at) = at {
            let old = self.entries.remove(at);
            let same_text = old.text == entry.text;
            // With another title it can be from another person, and gets another number. Without a
            // title, the text may name the person.
            if (&old.app, &old.title) == (&entry.app, &entry.title)
                && (same_text || !entry.title.is_empty())
            {
                (entry.n, entry.shown) = (old.n, old.shown);
                if same_text {
                    // Not newer: a phone lists everything again after each connection.
                    entry.time = old.time;
                    self.entries.insert(at, entry);
                    return;
                }
            }
        }
        self.last_n = self.last_n.max(entry.n);
        let older = self.entries.iter().rposition(|e| e.time <= entry.time);
        self.entries.insert(older.map_or(0, |at| at + 1), entry);
        let of_device = |e: &&Entry| e.device == device;
        if self.entries.iter().filter(of_device).count() > MAX_ENTRIES
            && let Some(oldest) = self.entries.iter().position(|e| e.device == device)
        {
            self.entries.remove(oldest);
        }
    }

    fn of(&mut self, device: &str) -> impl Iterator<Item = &mut Entry> {
        self.entries.iter_mut().filter(move |e| e.device == device)
    }

    /// The newest first.
    fn list(&mut self) -> Vec<Value> {
        let newest = self.entries.iter_mut().rev();
        newest
            .map(|e| {
                e.shown.clone_from(&e.buttons);
                json!({
                    "n": e.n,
                    "device": e.device,
                    "app": e.app,
                    "title": e.title,
                    "text": e.text,
                    "buttons": e.buttons.iter().map(|b| button(b)).collect::<Vec<_>>(),
                    "canReply": e.reply_id.is_some(),
                    "onScreen": false,
                })
            })
            .collect()
    }
}

/// A label for the eye.
fn button(label: &str) -> String {
    clean::line(label, MAX_BUTTON)
}

/// One type for both tasks: each type of task adds 5 KB to the program.
type Task = Pin<Box<dyn Future<Output = ()>>>;

/// What exists only while receiving is on.
struct Running {
    registry: Weak<RefCell<Registry>>,
    limits: PayloadLimits,
    sync_step: Duration,
    /// For each device with a link. They end with the link.
    tasks: HashMap<String, JoinSet<()>>,
}

#[derive(Default)]
pub struct Notifications {
    store: Store,
    running: Option<Running>,
}

impl Notifications {
    pub fn on_packet(&mut self, device: &str, peer_ip: Option<IpAddr>, packet: &Packet) {
        let Some(running) = &mut self.running else {
            debug!("notifications: ignoring one from {device}, receiving is off");
            return;
        };
        if let (Some(ip), Ok(port)) = (peer_ip, payload::port_in_range(packet, &running.limits)) {
            let tasks = running.tasks.entry(device.to_owned()).or_default();
            while tasks.try_join_next().is_some() {}
            if tasks.len() < MAX_TASKS {
                tasks.spawn_local(Box::pin(release_icon(ip, port)) as Task);
            }
        }
        self.store.apply(device, packet);
    }

    /// The list stays: a short gap must not take away unread messages.
    pub fn link_lost(&mut self, device: &str) {
        if let Some(running) = &mut self.running {
            running.tasks.remove(device);
        }
        self.store.of(device).for_each(|e| e.reply_id = None);
    }

    /// The device was unpaired.
    pub fn forget(&mut self, device: &str) {
        self.link_lost(device);
        self.store.entries.retain(|e| e.device != device);
    }

    /// The answer of the control command.
    pub fn status(&mut self) -> Value {
        json!({
            "receive": self.running.is_some(),
            "backend": "none",
            "reason": "this version has no pop-ups",
            "items": self.store.list(),
        })
    }
}

/// A phone gives each icon a port and waits there. We do not show icons yet, so we end its wait.
async fn release_icon(ip: IpAddr, port: u16) {
    let _ = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((ip, port))).await;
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
        (store.entries).retain(|e| e.device != device || !e.unconfirmed);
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

/// Turns receiving on or off. Off forgets everything at once.
pub fn switch(ctx: &LinkContext, limits: PayloadLimits, on: bool) {
    let mut registry = ctx.registry.borrow_mut();
    if on == registry.notifications.running.is_some() {
        return;
    }
    if !on {
        registry.notifications.running = None;
        registry.notifications.store.entries = Vec::new();
        registry.send_to_capable_peers(&request("request", json!(false)));
        return;
    }
    let mut sync_step = SYNC_STEP;
    if ctx.test_mode
        && let Ok(ms) = std::env::var("DESKWEAVE_NOTIFY_SYNC_MS")
        && let Ok(ms) = ms.parse()
    {
        sync_step = Duration::from_millis(ms);
    }
    registry.notifications.running = Some(Running {
        registry: Rc::downgrade(&ctx.registry),
        limits,
        sync_step,
        tasks: HashMap::new(),
    });
    let linked = registry.devices.values();
    let linked = linked.filter(|d| d.paired && d.link.is_some());
    for device in linked.map(|d| d.id.clone()).collect::<Vec<_>>() {
        registry.notifications_ready(&device);
    }
}

impl Registry {
    /// A paired device has a new link, or a linked one was paired.
    pub fn notifications_ready(&mut self, device: &str) {
        let is_phone = self.peer_accepts_packet(device, packet::TYPE_NOTIFICATION_REPLY);
        let Some(running) = &mut self.notifications.running else {
            return;
        };
        // The old link may still be there. The phone took its reply IDs back with it.
        let entries = self.notifications.store.of(device);
        entries.for_each(|e| e.reply_id = None);
        let mut tasks = JoinSet::new();
        if is_phone {
            // A computer never lists its notifications again, so it keeps those it has.
            let registry = Weak::clone(&running.registry);
            let sync = sync(registry, device.to_owned(), running.sync_step);
            tasks.spawn_local(Box::pin(sync) as Task);
            let entries = self.notifications.store.of(device);
            entries.for_each(|e| e.unconfirmed = true);
        }
        running.tasks.insert(device.to_owned(), tasks);
        self.send_to_peer_if_capable(device, &request("request", json!(true)));
    }

    /// Does what the control command asks for: `dismiss`, `action` or `reply`.
    pub fn change_notification(&mut self, what: &str, value: &Value) -> Result<(), Refusal> {
        let refuse = |code, msg: &str| Err(Refusal(code, msg.to_owned()));
        let (n, button, text) = match what {
            "dismiss" => (value, 0, ""),
            "action" => match value["button"].as_u64() {
                Some(button @ 1..=3) => (&value["n"], button as usize, ""),
                _ => return refuse(ErrorCode::BadArgs, "'button' must be 1, 2 or 3"),
            },
            "reply" => match value["text"].as_str() {
                Some(text) if text.trim().is_empty() => {
                    return refuse(ErrorCode::BadArgs, "the reply is empty");
                }
                Some(text) if text.chars().count() > MAX_REPLY => {
                    return refuse(ErrorCode::BadArgs, "a reply has at most 5000 characters");
                }
                Some(text) => (&value["n"], 0, text),
                None => return refuse(ErrorCode::BadArgs, "'text' must be a string"),
            },
            _ => return refuse(ErrorCode::BadArgs, "unknown argument"),
        };
        let Some(n) = n.as_u64() else {
            return refuse(ErrorCode::BadArgs, "a notification has a number");
        };
        let entries = &mut self.notifications.store.entries;
        let Some(at) = entries.iter().position(|e| e.n == n) else {
            return refuse(
                ErrorCode::NotFound,
                &format!("there is no notification {n}"),
            );
        };
        if what == "dismiss" {
            let entry = entries.remove(at);
            if entry.clearable {
                let cancel = request("cancel", json!(entry.key));
                self.send_to_peer_if_capable(&entry.device, &cancel);
            }
            return Ok(());
        }

        let entry = &self.notifications.store.entries[at];
        let device = entry.device.clone();
        if !self.has_link(&device) {
            return refuse(ErrorCode::BadState, "the device is not connected");
        }
        let packet = if what == "action" {
            let Some(label) = entry.shown.get(button - 1) else {
                return refuse(ErrorCode::BadState, "this notification has no such button");
            };
            let fields = [("key", json!(entry.key)), ("action", json!(label))];
            packet_with(packet::TYPE_NOTIFICATION_ACTION, &fields)
        } else {
            let Some(id) = &entry.reply_id else {
                let msg = "this notification takes no reply, or it was answered already";
                return refuse(ErrorCode::BadState, msg);
            };
            let fields = [("requestReplyId", json!(id)), ("message", json!(text))];
            packet_with(packet::TYPE_NOTIFICATION_REPLY, &fields)
        };
        if !self.send_to_peer_if_capable(&device, &packet) {
            return refuse(ErrorCode::BadState, "the device does not accept this");
        }
        if what == "reply" {
            // The phone takes each reply ID once.
            self.notifications.store.entries[at].reply_id = None;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(body: Value) -> Packet {
        let body = body.as_object().expect("an object").clone();
        Packet::new(packet::TYPE_NOTIFICATION, body)
    }

    fn after(bodies: &[Value]) -> Store {
        let mut store = Store::default();
        for body in bodies {
            store.apply("phone", &packet(body.clone()));
        }
        store
    }

    fn numbers(store: &mut Store) -> Vec<u64> {
        let list = store.list();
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
            store.list().remove(0)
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
        assert_eq!(store.list()[0]["buttons"], shown);
        for wrong in [json!("Open"), json!({ "a": "Open" }), Value::Null] {
            let store = after(&[json!({ "id": "a", "actions": wrong })]);
            assert!(store.entries[0].buttons.is_empty());
        }
    }

    // TwinDesk's notif-guard.js, "is it ours".
    #[test]
    fn our_own_pop_up_is_not_taken_back() {
        for (app, kept) in [
            ("Deskweave", false),
            (" Desk\u{200b}weave ", false),
            ("WhatsApp", true),
            ("Deskweave Notes", true),
        ] {
            let store = after(&[json!({ "id": "a", "appName": app })]);
            assert_eq!(!store.entries.is_empty(), kept, "{app:?}");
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
        store.apply("phone", &packet(json!({ "id": "a", "title": "one" })));
        assert_eq!(numbers(&mut store), [2, 1]);
        let more = json!({ "id": "a", "title": "one", "text": "more" });
        store.apply("phone", &packet(more));
        assert_eq!(numbers(&mut store), [1, 2]);
        // The same key on another device is another notification.
        store.apply("tablet", &packet(json!({ "id": "a", "title": "x" })));
        assert_eq!(numbers(&mut store), [3, 1, 2]);
        store.apply("phone", &packet(json!({ "id": "a", "isCancel": true })));
        store.apply("phone", &packet(json!({ "id": "?", "isCancel": true })));
        assert_eq!(numbers(&mut store), [3, 2]);
        store.apply("phone", &packet(json!({ "id": "a", "title": "one" })));
        assert_eq!(numbers(&mut store), [4, 3, 2]);
    }

    #[test]
    fn the_51st_pushes_out_the_oldest_of_its_device() {
        let mut store = after(&[]);
        store.apply("tablet", &packet(json!({ "id": 0 })));
        for id in 1..=51 {
            store.apply("phone", &packet(json!({ "id": id })));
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
        store.apply("phone", &packet(json!({ "id": "a", "text": "Bob: hi" })));
        assert_eq!(numbers(&mut store), [2]);
        for (app, title) in [("Chat", "Bob"), ("Bank", "Alice")] {
            let actions = json!(["Mark as read"]);
            let of = |app: &str, title: &str| json!({ "id": "a", "appName": app, "title": title, "actions": actions });
            let mut store = after(&[of("Chat", "Alice")]);
            assert_eq!(numbers(&mut store), [1]);
            store.apply("phone", &packet(of(app, title)));
            assert!(store.entries[0].shown.is_empty());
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
            store.apply("phone", &packet(body.clone()));
        }
        assert_eq!(keys(&store), newest);
        assert_eq!(numbers(&mut store), before);
        // Without a time it is from now, and so is one from the future.
        store.apply("phone", &packet(json!({ "id": "x" })));
        assert_eq!(keys(&store)[49], "x");
        let future = u128::MAX.to_string();
        for id in 100..150 {
            store.apply("phone", &packet(json!({ "id": id, "time": future })));
        }
        store.apply("phone", &packet(json!({ "id": "y" })));
        assert_eq!(keys(&store)[49], "y");
    }

    #[test]
    fn a_lost_link_takes_only_the_reply_ids_and_unpairing_takes_all() {
        let mut all = Notifications::default();
        for device in ["phone", "tablet"] {
            let body = json!({ "id": "a", "requestReplyId": "r" });
            all.store.apply(device, &packet(body));
        }
        all.link_lost("phone");
        let can_reply = |all: &mut Notifications| -> Vec<bool> {
            let items = all.status()["items"].as_array().expect("items").clone();
            items.iter().map(|e| e["canReply"] == true).collect()
        };
        assert_eq!(can_reply(&mut all), [true, false]);
        all.forget("tablet");
        assert_eq!(can_reply(&mut all), [false]);
    }
}
