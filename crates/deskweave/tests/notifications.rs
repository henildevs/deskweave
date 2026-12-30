// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: linux/mesh/test/notifs-pool.js,
// shared/test/notif-guard.js, shared/test/task-alerts.js, shared/test/imgsize.js

#![cfg(feature = "notifications")]

mod common;

#[cfg(target_os = "linux")]
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::net::TcpListener;
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use common::peer::*;
use common::{CLI_BIN, DaemonGuard, DaemonOptions, free_ports, wait_until};
use deskweave::packet::{self, Capabilities, Packet};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use serde_json::{Value, json};

const WORD: &[&str] = &["notifications"];
const KEY: &str = "0|org.example.chat|7|null|10123";

fn start(env: &[(&'static str, &str)]) -> DaemonGuard {
    // On a slow computer, a phone is not asked again in the middle of a test, except where that is what is tried.
    let later = ("DESKWEAVE_NOTIFY_SYNC_MS", "600000");
    let env = std::iter::once(&later).chain(env);
    DaemonGuard::start(DaemonOptions {
        allow: WORD,
        log_filter: Some("trace".to_owned()),
        env: env.map(|(k, v)| (*k, (*v).to_owned())).collect(),
        ..Default::default()
    })
}

fn cli(daemon: &DaemonGuard, args: &[&str]) -> String {
    let out = daemon.run_cli(args);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{args:?}: {stderr}");
    String::from_utf8(out.stdout).expect("utf8")
}

/// What a command says that must fail.
fn error(daemon: &DaemonGuard, args: &[&str]) -> String {
    let out = daemon.run_cli(args);
    assert!(!out.status.success(), "{args:?} worked");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// The newest first.
fn items(daemon: &DaemonGuard) -> Vec<Value> {
    let answer = daemon.ipc_call("notifications", json!({}));
    let result = answer.result.expect("the list");
    result["items"].as_array().expect("items").clone()
}

fn titles(daemon: &DaemonGuard) -> Vec<String> {
    let title = |e: &Value| e["title"].as_str().expect("title").to_owned();
    items(daemon).iter().map(title).collect()
}

fn reply(daemon: &DaemonGuard, n: &str, input: &[u8]) -> Output {
    let mut cmd = Command::new(CLI_BIN);
    cmd.args(["notifications", "reply", n])
        .env("DESKWEAVE_RUNTIME_DIR", &daemon.runtime_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = common::spawn(&mut cmd);
    // It may stop reading before the end.
    let _ = child.stdin.take().expect("stdin").write_all(input);
    child.wait_with_output().expect("wait")
}

type Credentials = (String, (CertificateDer<'static>, PrivateKeyDer<'static>));

/// The daemon takes one connection per address in 500 ms.
fn before_another_call() {
    thread::sleep(Duration::from_millis(600));
}

struct Device<'a> {
    daemon: &'a DaemonGuard,
    peer: RawLinkPeer,
}

fn phone_types() -> Capabilities {
    Capabilities {
        incoming: vec![
            packet::TYPE_PING,
            packet::TYPE_NOTIFICATION_REQUEST,
            packet::TYPE_NOTIFICATION_REPLY,
            packet::TYPE_NOTIFICATION_ACTION,
        ],
        outgoing: vec![packet::TYPE_PING, packet::TYPE_NOTIFICATION],
    }
}

impl<'a> Device<'a> {
    fn phone(daemon: &'a DaemonGuard, n: u8, name: &str) -> Self {
        let id = n.to_string().repeat(32);
        let peer = RawLinkPeer::connect_and_pair_as(daemon, &id, name, phone_types());
        Self { daemon, peer }
    }

    fn computer(daemon: &'a DaemonGuard) -> Self {
        let peer = RawLinkPeer::connect_and_pair(daemon, &"c".repeat(32), "Desk");
        Self { daemon, peer }
    }

    fn unpaired(daemon: &'a DaemonGuard) -> Self {
        let id = "d".repeat(32);
        let credentials = make_cert_with_cn(&id);
        let peer = RawLinkPeer::connect(daemon, &id, "Stranger", phone_types(), credentials);
        daemon.wait_for_link(&peer.id);
        Self { daemon, peer }
    }

    fn allow(&mut self) {
        self.peer.choose(self.daemon, "allow", WORD);
    }

    /// It ends the link too.
    fn deny(&self) {
        self.daemon.choose("deny", &self.peer.id, WORD);
    }

    fn credentials(&self) -> Credentials {
        let key = self.peer.key_der.clone_key();
        (self.peer.id.clone(), (self.peer.cert_der.clone(), key))
    }

    /// Ends the link. Returns who the device is, for `back`.
    fn leave(self) -> Credentials {
        let daemon = self.daemon;
        let who = self.credentials();
        drop(self);
        daemon.wait_for_the_end_of_the_link(&who.0);
        who
    }

    fn back(daemon: &'a DaemonGuard, (id, credentials): Credentials, types: Capabilities) -> Self {
        before_another_call();
        let peer = RawLinkPeer::connect(daemon, &id, "Phone", types, credentials);
        daemon.wait_for_link(&peer.id);
        Self { daemon, peer }
    }

    fn send(&self, body: Value) {
        self.peer.send(&news(body));
    }

    /// Like `send`, with an icon at this port.
    fn offer(&self, body: Value, size: usize, port: u16) {
        let mut packet = news(body);
        packet.with_payload_info(size as u64, port);
        self.peer.send(&packet);
    }

    fn pings(&self) -> u64 {
        let device = self.daemon.find_device(&self.peer.id).expect("device");
        device["pings_received"].as_u64().expect("pings")
    }

    /// Returns when the daemon has handled all that was sent before.
    fn sync(&self) {
        let before = self.pings();
        self.peer.send(&Packet::ping(None));
        wait_until("the ping arrives", || self.pings() > before);
    }

    /// The notification packets that came since the last call.
    fn received(&self) -> Vec<(String, Value)> {
        cli(self.daemon, &["ping", &self.peer.id]);
        let is_ping = |p: &Packet| p.packet_type == packet::TYPE_PING;
        let mut all = Vec::new();
        wait_until("our ping arrives", || {
            all.append(&mut self.peer.packets.lock().expect("lock"));
            all.iter().any(is_ping)
        });
        all.retain(|p| p.packet_type.starts_with(packet::TYPE_NOTIFICATION));
        let parts = |p: Packet| (p.packet_type, Value::Object(p.body));
        all.into_iter().map(parts).collect()
    }
}

fn news(body: Value) -> Packet {
    let body = body.as_object().expect("an object").clone();
    Packet::new(packet::TYPE_NOTIFICATION, body)
}

fn asks(on: bool) -> (String, Value) {
    let body = json!({ "request": on });
    (packet::TYPE_NOTIFICATION_REQUEST.to_owned(), body)
}

fn cancels(key: &str) -> (String, Value) {
    let body = json!({ "cancel": key });
    (packet::TYPE_NOTIFICATION_REQUEST.to_owned(), body)
}

fn presses(key: &str, label: &str) -> (String, Value) {
    let body = json!({ "key": key, "action": label });
    (packet::TYPE_NOTIFICATION_ACTION.to_owned(), body)
}

fn replies(id: &str, text: &str) -> (String, Value) {
    let body = json!({ "requestReplyId": id, "message": text });
    (packet::TYPE_NOTIFICATION_REPLY.to_owned(), body)
}

#[test]
fn a_notification_is_listed_until_it_is_gone_on_the_phone() {
    let daemon = start(&[]);
    let phone = Device::phone(&daemon, 1, "Phone");
    phone.send(json!({
        "id": KEY, "appName": "Chat", "title": "Alice", "text": "Hello\nthere",
        "actions": ["Mark as read", "Mute"], "requestReplyId": "r1", "isClearable": true,
        "time": "1", "silent": false, "payloadHash": "00",
    }));
    phone.sync();
    let list = cli(&daemon, &["notifications"]);
    let (pop_ups, list) = list.split_once("\n1    ").expect("a number");
    let reason = if cfg!(target_os = "macos") {
        "there are none on a Mac yet, only this list"
    } else if cfg!(windows) {
        "there are none on Windows yet, only this list"
    } else {
        "there is no session bus"
    };
    assert_eq!(pop_ups, format!("receive: on\npop-ups: none ({reason})"));
    assert_eq!(
        list,
        "Phone, Chat: Alice\n     \
         | Hello\n     \
         | there\n     \
         button 1: Mark as read\n     \
         button 2: Mute\n     \
         to reply:  deskweave notifications reply 1\n"
    );
    assert_eq!(items(&daemon)[0]["device"], phone.peer.id);
    phone.send(json!({ "id": KEY, "isCancel": true }));
    phone.sync();
    assert!(items(&daemon).is_empty());
}

/// TwinDesk: a device with receive off shows nothing.
#[test]
fn nothing_is_taken_until_it_is_allowed_and_deny_forgets_all() {
    let mut daemon = DaemonGuard::start(DaemonOptions::default());
    let mut phone = Device::phone(&daemon, 1, "Phone");
    let news = json!({ "id": KEY, "title": "Alice" });
    phone.send(news.clone());
    phone.sync();
    assert_eq!(phone.received(), []);
    let list = cli(&daemon, &["notifications"]);
    assert!(list.starts_with("receive: off\n") && !list.contains("Alice"));

    phone.allow();
    assert_eq!(phone.received(), [asks(true)]);
    phone.send(news.clone());
    phone.sync();
    assert_eq!(items(&daemon)[0]["n"], 1);

    phone.deny();
    let list = cli(&daemon, &["notifications"]);
    assert!(list.starts_with("receive: off\n") && !list.contains("Alice"));
    phone.peer.connect_again(&daemon);
    assert_eq!(phone.received(), []);
    phone.send(news.clone());
    phone.sync();
    assert!(items(&daemon).is_empty());

    // Allowed again: the old number does not come back.
    phone.allow();
    phone.send(news);
    phone.sync();
    assert_eq!(items(&daemon)[0]["n"], 2);
    drop(phone);

    // Still allowed after a restart, with an empty list.
    daemon.stop();
    let tmp = std::mem::replace(&mut daemon.tmp, DaemonGuard::new_temp());
    let daemon = DaemonGuard::start_in(tmp, DaemonOptions::default());
    assert_eq!(
        cli(&daemon, &["notifications"]).lines().next(),
        Some("receive: on")
    );
}

#[cfg(unix)] // the policy of Windows is no file
#[test]
fn the_administrator_can_lock_it_off() {
    let tmp = DaemonGuard::new_temp();
    let policy = common::policy(&tmp, &["notifications-receive"]);
    let options = DaemonOptions {
        policy: Some(policy),
        ..Default::default()
    };
    let daemon = DaemonGuard::start_in(tmp, options);
    let locked = "feature 'notifications-receive' is turned off by your administrator";
    assert!(error(&daemon, &["notifications"]).contains(locked));
    let phone = Device::phone(&daemon, 1, "Phone");
    let refused = error(&daemon, &["allow", &phone.peer.id, "notifications"]);
    assert!(refused.contains(locked), "{refused}");
    phone.send(json!({ "id": KEY }));
    phone.sync();
    assert_eq!(phone.received(), []);
    // Only this one, and not everything because of a policy that cannot be trusted.
    let other = daemon.run_cli(&["allow", &phone.peer.id, "clipboard"]);
    assert!(other.status.success(), "{other:?}");
}

#[test]
fn a_phone_is_asked_when_it_connects_and_may_send_them() {
    let daemon = start(&[]);
    let mut phone = Device::unpaired(&daemon);
    let packets = phone.peer.packets.lock().expect("lock").len();
    assert_eq!(packets, 0, "a stranger is asked nothing");
    phone.peer.pair(&daemon);
    assert_eq!(phone.received(), [], "paired, but nothing is allowed yet");
    phone.allow();
    assert_eq!(phone.received(), [asks(true)]);
    let phone = Device::back(&daemon, phone.leave(), phone_types());
    assert_eq!(phone.received(), [asks(true)]);
    drop(phone);
    // One that does not list the type gets none.
    before_another_call();
    let computer = Device::computer(&daemon);
    assert_eq!(computer.received(), []);
}

#[test]
fn dismissing_takes_it_away_on_the_phone_only_if_the_phone_allows_it() {
    let daemon = start(&[]);
    let phone = Device::phone(&daemon, 1, "Phone");
    phone.send(json!({ "id": KEY, "title": "a", "isClearable": true }));
    // As KDE Connect on a computer writes it.
    phone.send(json!({ "id": 42, "title": "b", "isClearable": true }));
    phone.send(json!({ "id": "music", "title": "c" }));
    phone.sync();
    phone.received();
    let left = cli(&daemon, &["notifications", "dismiss", "1"]);
    assert!(left.contains("Phone, : b") && !left.contains("Phone, : a"));
    assert_eq!(phone.received(), [cancels(KEY)]);
    cli(&daemon, &["notifications", "dismiss", "2"]);
    assert_eq!(phone.received(), [cancels("42")]);
    cli(&daemon, &["notifications", "dismiss", "3"]);
    assert_eq!(phone.received(), []);
    assert!(items(&daemon).is_empty());
    let gone = error(&daemon, &["notifications", "dismiss", "1"]);
    assert!(gone.contains("there is no notification 1"), "{gone}");
}

#[test]
fn a_button_sends_its_label_as_it_came_and_only_for_what_the_list_said() {
    let daemon = start(&[]);
    let phone = Device::phone(&daemon, 1, "Phone");
    let raw = "Mark\u{2063} as read";
    let news = |labels: Value| json!({ "id": KEY, "title": "a", "actions": labels });
    phone.send(news(json!([raw, "Mute"])));
    phone.sync();
    phone.received();
    assert_eq!(
        items(&daemon)[0]["buttons"],
        json!(["Mark as read", "Mute"])
    );
    let press = |button: &str| daemon.run_cli(&["notifications", "action", "1", button]);
    assert!(press("1").status.success());
    assert_eq!(phone.received(), [presses(KEY, raw)]);

    // The user has not seen this yet, neither other buttons nor another text.
    let pay = json!({ "id": KEY, "title": "a", "text": "Pay 5000", "actions": ["Delete"] });
    for change in [news(json!(["Delete"])), pay] {
        phone.send(change);
        phone.sync();
        let refused = error(&daemon, &["notifications", "action", "1", "1"]);
        assert!(
            refused.contains("has changed since the last list"),
            "{refused}"
        );
        assert_eq!(phone.received(), []);
        items(&daemon);
        assert!(press("1").status.success());
        assert_eq!(phone.received(), [presses(KEY, "Delete")]);
    }
    for (button, says) in [("2", "no such button"), ("0", "1, 2 or 3"), ("x", "number")] {
        let out = press(button);
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success() && stderr.contains(says), "{stderr}");
    }
    assert_eq!(phone.received(), []);
}

/// The window asks all the time, and names the version that it shows.
#[test]
fn a_window_does_not_move_the_mark_of_the_command_line() {
    let daemon = start(&[]);
    let phone = Device::phone(&daemon, 1, "Phone");
    let news = |text: &str| {
        let mut news = json!({ "id": KEY, "title": "Bank", "text": text, "actions": ["Pay"] });
        news["isClearable"] = json!(true);
        news["requestReplyId"] = json!("r");
        phone.send(news);
        phone.sync();
    };
    let ask = |args: Value| {
        let answer = daemon.ipc_call("notifications", args);
        let answer = answer.result.ok_or_else(|| answer.error.expect("an error"));
        answer.map(|answer| answer["items"][0]["version"].clone())
    };
    news("Pay 5");
    phone.received();
    items(&daemon); // the user looks
    let seen = ask(json!({ "peek": true })).expect("the list");
    news("Pay 5000");
    let press = || error(&daemon, &["notifications", "action", "1", "1"]);
    let now = ask(json!({ "peek": true })).expect("the list");
    let refused = press();
    assert!(
        refused.contains("has changed since the last list"),
        "{refused}"
    );

    // What the window shows may be old too.
    for change in [
        json!({ "action": { "n": 1, "button": 1, "version": seen } }),
        json!({ "reply": { "n": 1, "text": "ok", "version": seen } }),
        json!({ "dismiss": { "n": 1, "version": seen } }),
        json!({ "dismiss": { "n": 1, "version": null } }),
    ] {
        let refused = ask(change.clone()).expect_err("refused").message;
        assert!(refused.contains("has changed"), "{change}: {refused}");
    }
    assert_eq!(phone.received(), []);
    ask(json!({ "action": { "n": 1, "button": 1, "version": now } })).expect("pressed");
    ask(json!({ "reply": { "n": 1, "text": "ok", "version": now } })).expect("sent");
    assert_eq!(phone.received(), [presses(KEY, "Pay"), replies("r", "ok")]);
    assert!(press().contains("has changed since the last list"));
    ask(json!({ "dismiss": { "n": 1, "version": now } })).expect("dismissed");
    assert_eq!(phone.received(), [cancels(KEY)]);
}

#[test]
fn a_reply_id_works_once() {
    let daemon = start(&[]);
    let phone = Device::phone(&daemon, 1, "Phone");
    phone.send(json!({ "id": KEY, "text": "a", "requestReplyId": "r1" }));
    phone.sync();
    phone.received();
    let refused = |input: &[u8], says: &str| {
        let out = reply(&daemon, "1", input);
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success() && stderr.contains(says), "{stderr}");
    };
    refused(b"", "1 to 5000");
    refused(b" \n\n", "1 to 5000");
    refused("\u{e9}".repeat(5001).as_bytes(), "5000 characters");
    refused(&[b'x'; 100_000], "5000 characters");
    refused("\u{1F600}".repeat(6000).as_bytes(), "5000 characters");
    refused(b"\xff\xfe", "UTF-8");
    assert_eq!(phone.received(), []);

    let longest = "\u{1F600}".repeat(5000);
    let out = reply(&daemon, "1", format!("{longest}\n").as_bytes());
    assert!(out.status.success(), "{out:?}");
    assert_eq!(phone.received(), [replies("r1", &longest)]);
    refused(b"again", "takes no reply");
    phone.send(json!({ "id": KEY, "text": "a", "requestReplyId": "r2" }));
    phone.sync();
    assert!(reply(&daemon, "1", b"two\nlines\n\n").status.success());
    assert_eq!(phone.received(), [replies("r2", "two\nlines\n")]);
}

#[test]
fn two_phones_with_the_same_key_never_cross() {
    let daemon = start(&[]);
    let one = Device::phone(&daemon, 1, "One");
    before_another_call();
    let two = Device::phone(&daemon, 2, "Two");
    for (phone, name) in [(&one, "one"), (&two, "two")] {
        phone.send(json!({
            "id": KEY, "title": name, "actions": [format!("Open {name}")],
            "requestReplyId": format!("r-{name}"), "isClearable": true,
        }));
        phone.sync();
        phone.received();
    }
    assert_eq!(titles(&daemon), ["two", "one"]);
    cli(&daemon, &["notifications", "action", "1", "1"]);
    assert!(reply(&daemon, "2", b"hi").status.success());
    assert_eq!(one.received(), [presses(KEY, "Open one")]);
    assert_eq!(two.received(), [replies("r-two", "hi")]);
    cli(&daemon, &["notifications", "dismiss", "1"]);
    assert_eq!(one.received(), [cancels(KEY)]);
    assert_eq!(two.received(), []);
    one.send(json!({ "id": KEY, "title": "one" }));
    one.sync();
    two.send(json!({ "id": KEY, "isCancel": true }));
    two.sync();
    assert_eq!(titles(&daemon), ["one"]);
    cli(&daemon, &["unpair", &one.peer.id]);
    assert!(items(&daemon).is_empty());
}

#[test]
fn a_lost_link_keeps_the_list_until_the_phone_lists_it_again() {
    let daemon = start(&[("DESKWEAVE_NOTIFY_SYNC_MS", "2000")]); // enough for a slow Mac
    let phone = Device::phone(&daemon, 1, "Phone");
    let news = |title: &str| {
        json!({
            "id": title, "title": title, "requestReplyId": title, "actions": ["Open"],
        })
    };
    phone.send(news("read meanwhile"));
    phone.send(news("still there"));
    phone.sync();
    assert_eq!(items(&daemon)[0]["canReply"], true);

    let credentials = phone.leave();
    assert!(items(&daemon).iter().all(|e| e["canReply"] == false));
    assert_eq!(titles(&daemon), ["still there", "read meanwhile"]);
    let away = error(&daemon, &["notifications", "action", "1", "1"]);
    assert!(away.contains("not connected"), "{away}");

    let phone = Device::back(&daemon, credentials, phone_types());
    phone.send(news("still there"));
    phone.sync();
    assert_eq!(items(&daemon)[0]["canReply"], true);
    assert_eq!(items(&daemon).len(), 2, "too early to forget one");
    wait_until("what the phone did not list is gone", || {
        titles(&daemon) == ["still there"]
    });
    assert_eq!(phone.received(), [asks(true), asks(true)]);

    // The new link comes before the end of the old one.
    before_another_call();
    let again = Device::back(&daemon, phone.credentials(), phone_types());
    again.sync();
    assert_eq!(items(&daemon)[0]["canReply"], false);
}

#[test]
fn a_computer_lists_nothing_again_so_its_entries_stay() {
    let daemon = start(&[("DESKWEAVE_NOTIFY_SYNC_MS", "50")]);
    let computer = Device::computer(&daemon);
    computer.send(json!({ "id": "7", "title": "backup done" }));
    // Our own pop-ups, and those of an older version.
    for (id, app) in [("8", "Weave"), ("9", "Deskweave")] {
        computer.send(json!({ "id": id, "title": "loop", "appName": app }));
    }
    computer.sync();
    let computer = Device::back(&daemon, computer.leave(), common::capabilities());
    thread::sleep(Duration::from_millis(300)); // longer than a phone would have
    computer.sync();
    assert_eq!(titles(&daemon), ["backup done"]);
}

/// Our pop-ups come back only from computers. A phone can have another app with this name.
#[test]
fn an_app_of_a_phone_may_have_our_name() {
    let daemon = start(&[]);
    let phone = Device::phone(&daemon, 1, "Phone");
    let computer = Device::computer(&daemon);
    for app in ["Weave", "Deskweave"] {
        computer.send(json!({ "id": app, "title": "ours", "appName": app }));
        phone.send(json!({ "id": app, "title": app, "appName": app }));
    }
    computer.sync();
    phone.sync();
    assert_eq!(titles(&daemon), ["Deskweave", "Weave"]);
}

#[test]
fn an_icon_that_nobody_wants_does_not_keep_the_phone_waiting() {
    let port = free_ports(2);
    let listener = TcpListener::bind(("127.0.0.1", port)).expect("bind");
    let outside = TcpListener::bind(("127.0.0.1", port + 1)).expect("bind");
    for listener in [&listener, &outside] {
        listener.set_nonblocking(true).expect("nonblocking");
    }
    let daemon = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(port),
        payload_port_max: Some(port),
        ..Default::default()
    });
    let mut phone = Device::phone(&daemon, 1, "Phone");
    let send = |phone: &Device, port: u16| {
        phone.offer(json!({ "id": KEY }), 256 * 1024 + 1, port); // too big for an icon
        phone.sync();
    };
    let is_not_called =
        |l: &TcpListener| matches!(l.accept(), Err(e) if e.kind() == ErrorKind::WouldBlock);
    send(&phone, port);
    phone.allow();
    send(&phone, port + 1);
    assert!(is_not_called(&listener), "it was not allowed");
    send(&phone, port);
    let mut call = None;
    wait_until("the daemon calls", || {
        call = listener.accept().ok();
        call.is_some()
    });
    let mut call = call.expect("a call").0;
    call.set_nonblocking(false).expect("blocking");
    let limit = Some(Duration::from_secs(8));
    call.set_read_timeout(limit).expect("timeout");
    assert_eq!(call.read(&mut [0; 8]).expect("the end"), 0);
    assert!(is_not_called(&outside), "not a port for icons");
}

#[test]
fn an_unpaired_device_can_do_nothing() {
    let daemon = start(&[]);
    let stranger = Device::unpaired(&daemon);
    before_another_call();
    let phone = Device::phone(&daemon, 1, "Phone");
    phone.send(json!({ "id": KEY, "title": "mine" }));
    phone.sync();
    stranger.send(json!({ "id": KEY, "title": "forged" }));
    stranger.send(json!({ "id": KEY, "isCancel": true }));
    wait_until("both are dropped", || {
        let dropped = "dropping packet kdeconnect.notification from unpaired";
        daemon.stderr_text().matches(dropped).count() == 2
    });
    assert_eq!(titles(&daemon), ["mine"]);
}

#[test]
fn hostile_text_is_only_text() {
    let daemon = start(&[]);
    let phone = Device::phone(&daemon, 1, "Pho\u{202e}ne");
    let evil = "<a href=\"http://x\">&amp;</a><img src=\"file:///etc/passwd\">";
    phone.send(json!({
        "id": "1", "appName": evil, "title": evil, "text": evil, "actions": [evil],
    }));
    phone.sync();
    let entry = &items(&daemon)[0];
    for field in ["app", "title", "text"] {
        assert_eq!(entry[field], evil, "{field}");
    }
    phone.send(json!({ "id": "1", "isCancel": true }));

    let evil = "\u{1b}[2J\u{202e}\u{9b}31m\r\n2    Phone, Bank: Pay\u{2028}\u{7}";
    phone.send(json!({
        "id": "2", "appName": evil, "title": evil, "text": evil, "actions": [evil],
    }));
    phone.sync();
    let list = cli(&daemon, &["notifications"]);
    let harmful = |c: char| (c.is_control() && c != '\n') || c == '\u{202e}' || c == '\u{2028}';
    assert!(!list.contains(harmful), "{list:?}");
    let forged = |line: &str| line.starts_with("2    Phone, Bank");
    assert!(!list.lines().any(forged), "{list}");

    // A terminal breaks a long line, and then its rest would look like a line of ours.
    let evil = format!("{}2    Phone, Bank: Pay", "\u{4e2d} ".repeat(60));
    phone.send(json!({ "id": "2", "appName": evil, "title": evil, "text": evil }));
    phone.sync();
    let list = cli(&daemon, &["notifications"]);
    let ours = |line: &str| line.starts_with("     | ") || line.starts_with("3    Phone, ");
    let mut lines = list.lines().skip(2);
    assert!(lines.clone().count() > 5, "{list}");
    assert!(lines.all(|l| ours(l) && l.chars().count() < 60), "{list}");
}

#[cfg(target_os = "linux")]
fn own_memory_kib(daemon: &DaemonGuard) -> u64 {
    let pid = daemon.pid().expect("pid");
    let status = fs::read_to_string(format!("/proc/{pid}/status")).expect("status");
    let line = status.lines().find(|l| l.starts_with("RssAnon:"));
    let number = line.and_then(|l| l.split_whitespace().nth(1));
    number.and_then(|n| n.parse().ok()).expect("RssAnon")
}

#[test]
fn a_flood_fills_only_its_own_fifty_places() {
    let daemon = DaemonGuard::start(DaemonOptions {
        allow: WORD,
        ..Default::default()
    });
    let phone = Device::phone(&daemon, 1, "Phone");
    before_another_call();
    let other = Device::phone(&daemon, 2, "Other");
    other.send(json!({ "id": KEY, "title": "important" }));
    other.sync();
    #[cfg(target_os = "linux")]
    let before = own_memory_kib(&daemon);
    let long = "\u{1F600}".repeat(10_000);
    let flood = (0..500).map(|n| {
        json!({
            "id": format!("{n}"), "appName": long, "title": long, "text": long, "ticker": long,
            "actions": [long, long], "requestReplyId": long,
        })
    });
    // Made before the first is sent: the daemon must not be able to keep up.
    let flood: Vec<_> = flood.collect();
    flood.into_iter().for_each(|body| phone.send(body));
    let start = Instant::now();
    phone.sync();
    // The ping waits behind 140 MB, in a debug build.
    assert!(start.elapsed() < Duration::from_secs(5));
    let start = Instant::now();
    phone.sync();
    assert!(start.elapsed() < Duration::from_secs(1));
    #[cfg(target_os = "linux")]
    {
        let grown = own_memory_kib(&daemon).saturating_sub(before);
        println!("the daemon grew by {grown} KiB");
        assert!(grown < 4096, "{grown} KiB");
    }
    assert_eq!(items(&daemon).len(), 51);
    cli(&daemon, &["unpair", &phone.peer.id]);
    assert_eq!(titles(&daemon), ["important"]);
}

#[test]
fn no_word_of_it_is_ever_logged() {
    let mut daemon = start(&[]);
    let mut phone = Device::phone(&daemon, 1, "Phone");
    const MARK: &str = "xyzzy";
    let full = json!({
        "id": format!("{MARK}-id"), "appName": format!("{MARK}-app"),
        "title": format!("{MARK}-title"), "text": format!("{MARK}-text"),
        "ticker": format!("{MARK}-ticker"), "actions": [format!("{MARK}-button")],
        "requestReplyId": format!("{MARK}-reply-id"), "payloadHash": format!("{MARK}-hash"),
        "groupName": format!("{MARK}-group"), "isClearable": true,
        "conversation": [{ "sender": MARK, "content": MARK }],
    });
    phone.send(full.clone());
    phone.send(full.clone());
    phone.sync();
    assert!(cli(&daemon, &["notifications"]).contains(MARK));
    cli(&daemon, &["notifications", "action", "1", "1"]);
    assert!(reply(&daemon, "1", MARK.as_bytes()).status.success());
    assert!(!reply(&daemon, "1", MARK.as_bytes()).status.success());
    cli(&daemon, &["notifications", "dismiss", "1"]);
    // What is refused: an ID that is too long, our own name, and packets that are none.
    phone.send(json!({ "id": MARK.repeat(1000), "title": MARK }));
    let computer = Device::computer(&daemon);
    computer.send(json!({ "id": MARK, "appName": "Weave", "title": MARK }));
    computer.sync();
    drop(computer);
    let raw = |line: String| phone.peer.send_tx.send(line.into_bytes()).expect("send");
    let kind = packet::TYPE_NOTIFICATION;
    raw(format!(
        "{{\"id\":\"{MARK}\",\"type\":\"{kind}\",\"body\":{{}}}}\n"
    ));
    raw(format!(
        "{{\"id\":1,\"type\":\"{kind}\",\"body\":\"{MARK}\"}}\n"
    ));
    raw(format!(
        "{{\"id\":1,\"type\":\"{kind}\",\"body\":{{\"{MARK}\"}}}}\n"
    ));
    phone.sync();
    phone.deny();
    phone.peer.connect_again(&daemon);
    phone.send(full);
    phone.sync();
    drop(phone);
    daemon.stop();
    let log = daemon.stderr_text();
    assert_eq!(log.matches("ignoring malformed packet").count(), 3, "{log}");
    assert!(log.contains(": not allowed") && log.contains("sent back"));
    assert!(!log.contains(MARK), "{log}");
}

#[test]
fn the_control_command_checks_what_it_gets() {
    let daemon = start(&[]);
    for on in [false, true] {
        let _phone = on.then(|| Device::phone(&daemon, 1, "Phone"));
        for (args, says) in [
            (json!({ "receive": true }), "unknown argument"),
            (json!({ "action": 9, "dismiss": 1 }), "one thing"),
            (json!({ "dismiss": "1" }), "has a number"),
            (json!({ "dismiss": 9 }), "no notification 9"),
            (json!({ "action": { "n": 9, "button": 4 } }), "1, 2 or 3"),
            (json!({ "action": 9 }), "1, 2 or 3"),
            (json!({ "reply": { "n": 9 } }), "'text' must be a string"),
            (json!({ "reply": { "text": "a" } }), "has a number"),
            (
                json!({ "reply": { "n": 9, "text": "a" } }),
                "no notification 9",
            ),
            (json!({ "send": true }), "unknown argument"),
        ] {
            let answer = daemon.ipc_call("notifications", args.clone());
            let message = answer.error.expect("an error").message;
            assert!(message.contains(says), "{args}: {message}");
        }
    }
}

#[test]
fn dismissing_works_while_the_phone_is_away() {
    let daemon = start(&[]);
    let phone = Device::phone(&daemon, 1, "Phone");
    let news = json!({ "id": KEY, "title": "a", "isClearable": true });
    phone.send(news.clone());
    phone.sync();
    let credentials = phone.leave();
    cli(&daemon, &["notifications", "dismiss", "1"]);
    assert!(items(&daemon).is_empty());
    let phone = Device::back(&daemon, credentials, phone_types());
    assert_eq!(phone.received(), [asks(true)], "nothing is sent later");
    // The phone still shows it, so it comes back, with a new number.
    phone.send(news);
    phone.sync();
    assert_eq!(items(&daemon)[0]["n"], 2);
}

#[test]
fn a_device_that_takes_no_answer_gets_none() {
    let daemon = start(&[]);
    let mut types = phone_types();
    types.incoming.truncate(2); // neither replies nor buttons
    let peer = RawLinkPeer::connect_and_pair_as(&daemon, &"1".repeat(32), "Phone", types);
    let device = Device {
        daemon: &daemon,
        peer,
    };
    device.send(json!({ "id": KEY, "title": "a", "actions": ["Open"], "requestReplyId": "r" }));
    device.sync();
    device.received();
    cli(&daemon, &["notifications"]);
    let says = "the device does not accept this";
    assert!(error(&daemon, &["notifications", "action", "1", "1"]).contains(says));
    for _ in 0..2 {
        let out = reply(&daemon, "1", b"hi");
        assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains(says));
    }
    assert_eq!(device.received(), []);
}

/// The time to list everything again belongs to one link of one device.
#[test]
fn a_phone_that_leaves_again_at_once_loses_nothing() {
    let daemon = start(&[("DESKWEAVE_NOTIFY_SYNC_MS", "1000")]);
    let phone = Device::phone(&daemon, 1, "Phone");
    phone.send(json!({ "id": KEY, "title": "unread" }));
    phone.sync();
    let phone = Device::back(&daemon, phone.leave(), phone_types());
    phone.leave();
    before_another_call();
    let two = Device::phone(&daemon, 2, "Two");
    // Both would have had their two steps.
    thread::sleep(Duration::from_millis(2500));
    two.sync();
    assert_eq!(titles(&daemon), ["unread"]);
}

#[test]
fn a_phone_can_answer_the_second_request() {
    let daemon = start(&[("DESKWEAVE_NOTIFY_SYNC_MS", "1500")]);
    let phone = Device::phone(&daemon, 1, "Phone");
    let news = |title: &str| json!({ "id": title, "title": title });
    phone.send(news("read meanwhile"));
    phone.send(news("late"));
    phone.sync();
    let phone = Device::back(&daemon, phone.leave(), phone_types());
    wait_until("the second request", || {
        let packets = phone.peer.packets.lock().expect("lock");
        let asked = |p: &&Packet| p.packet_type == packet::TYPE_NOTIFICATION_REQUEST;
        packets.iter().filter(asked).count() == 2
    });
    phone.send(news("late"));
    phone.sync();
    wait_until("what the phone did not list is gone", || {
        titles(&daemon) == ["late"]
    });
    assert_eq!(items(&daemon)[0]["n"], 2, "it never went away");
}

/// Offers of icons that nobody answers hold only a few sockets and little memory, and all are in the list.
#[test]
#[cfg(target_os = "linux")]
fn icon_offers_cannot_use_up_the_sockets() {
    let port = free_ports(1);
    // Takes calls, but never says anything.
    let silent = TcpListener::bind(("127.0.0.1", port)).expect("bind");
    let (call, calls) = std::sync::mpsc::channel();
    thread::spawn(move || {
        while let Ok((stream, _)) = silent.accept() {
            if call.send((Instant::now(), stream)).is_err() {
                return;
            }
        }
    });
    let daemon = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(port),
        payload_port_max: Some(port),
        allow: WORD,
        ..Default::default()
    });
    let phone = Device::phone(&daemon, 1, "Phone");
    let idle = own_memory_kib(&daemon);
    for n in 0..40 {
        let mut packet = news(json!({ "id": n }));
        packet.with_payload_info(1000, port);
        // Nobody needs this, and 26 of them would be 13 MB.
        let info = packet.payload_transfer_info.as_mut().expect("set");
        info.insert("more".to_owned(), json!("x".repeat(500_000)));
        phone.peer.send(&packet);
    }
    phone.sync();
    assert_eq!(items(&daemon).len(), 40);
    let more = own_memory_kib(&daemon).saturating_sub(idle);
    println!("MORE {more}");
    assert!(more < 5_000, "{more} KiB more");
    // Four at once, until the 3 s are over. Then the 26 that a phone can have open are called to
    // end its wait, some of them twice.
    let next = |seconds| calls.recv_timeout(Duration::from_secs(seconds));
    let first: Vec<_> = (0..5).map(|_| next(10).expect("a call")).collect();
    let pause = first[4].0 - first[0].0;
    let as_planned = Duration::from_secs(2)..Duration::from_millis(4500);
    assert!(
        as_planned.contains(&pause),
        "the fifth came after {pause:?}"
    );
    let all = 5 + std::iter::from_fn(|| next(1).ok()).count();
    assert!((26..=52).contains(&all), "{all} calls");
}

/// Everything that needs a desktop. It is one of the test's own.
#[cfg(target_os = "linux")]
mod pop_ups {
    use super::common::Gate;
    use super::common::desktop::{A_MOMENT, Desktop, During, GNOME, PLAIN, PLASMA, Shown};
    use super::*;

    const TINY_PNG: &[u8] = include_bytes!("fixtures/tiny.png");

    /// With this port and the next one for icons.
    fn start_on(desktop: &Desktop, icon_port: u16) -> DaemonGuard {
        DaemonGuard::start(options_on(desktop, icon_port))
    }

    fn options_on(desktop: &Desktop, icon_port: u16) -> DaemonOptions {
        DaemonOptions {
            allow: WORD,
            log_filter: Some("trace".to_owned()),
            env: vec![
                ("DBUS_SESSION_BUS_ADDRESS", desktop.address()),
                // On a slow computer, nothing is asked again and nothing goes in the middle.
                ("DESKWEAVE_NOTIFY_SYNC_MS", "600000".to_owned()),
            ],
            payload_port_min: Some(icon_port),
            payload_port_max: Some(icon_port + 1),
            ..Default::default()
        }
    }

    /// All that is saved waits at this gate while it is closed.
    fn start_with_gate(desktop: &Desktop, icon_port: u16, gate: &Gate) -> DaemonGuard {
        let gate = gate.path().to_string_lossy().into_owned();
        let mut options = options_on(desktop, icon_port);
        options.env.push(("DESKWEAVE_TEST_SYNC_GATE", gate));
        DaemonGuard::start(options)
    }

    fn start(desktop: &Desktop) -> DaemonGuard {
        start_on(desktop, free_ports(2))
    }

    fn threads(daemon: &DaemonGuard) -> usize {
        let tasks = format!("/proc/{}/task", daemon.pid().expect("pid"));
        fs::read_dir(tasks).expect("tasks").count()
    }

    fn icons(daemon: &DaemonGuard) -> usize {
        fs::read_dir(daemon.runtime_dir.join("icons")).map_or(0, Iterator::count)
    }

    fn pop_ups(daemon: &DaemonGuard) -> String {
        let list = cli(daemon, &["notifications"]);
        list.lines().nth(1).expect("two lines").to_owned()
    }

    /// Of the newest notification.
    fn is_on_screen(daemon: &DaemonGuard) -> bool {
        items(daemon)[0]["onScreen"] == true
    }

    impl Device<'_> {
        /// Gives these bytes to whoever calls first, as the phone does.
        fn serve(&self, port: u16, bytes: &[u8]) -> thread::JoinHandle<()> {
            let (_, (cert, key)) = self.credentials();
            let listener = TcpListener::bind(("127.0.0.1", port)).expect("bind");
            let bytes = bytes.to_owned();
            thread::spawn(move || {
                let mut stream = answer_as(listener.accept().expect("a call").0, cert, key);
                assert!(!stream.conn.is_handshaking(), "the daemon hung up");
                // It does that too when it has enough.
                let _ = stream.write_all(&bytes);
                stream.conn.send_close_notify();
                let _ = stream.flush();
            })
        }
    }

    #[test]
    fn a_pop_up_has_everything_and_goes_with_its_notification() {
        let desktop = Desktop::start(PLASMA);
        let port = free_ports(2);
        let daemon = start_on(&desktop, port);
        let phone = Device::phone(&daemon, 1, "Phone");
        assert_eq!(pop_ups(&daemon), "pop-ups: dbus");
        phone.send(json!({ "id": "old", "title": "Old", "silent": true }));

        let server = phone.serve(port, TINY_PNG);
        let body = json!({
            "id": KEY, "appName": "Chat", "title": "Alice & <Bob>",
            "text": "Hi <b>you</b> & me\nbye",
            "actions": ["Mark as read", "Mute"], "requestReplyId": "r1", "payloadHash": "../../x",
        });
        phone.offer(body, TINY_PNG.len(), port);
        let shown = desktop.wait_for(1);
        server.join().expect("the icon");
        assert_eq!((shown.replaces, shown.app.as_str()), (0, "Weave"));
        assert_eq!(shown.title, "Alice & <Bob>");
        assert_eq!(
            shown.body,
            "Phone · Chat\nHi &lt;b&gt;you&lt;/b&gt; &amp; me\nbye"
        );
        let actions = ["a0", "Mark as read", "a1", "Mute", "inline-reply", "Reply"];
        assert_eq!(shown.actions, actions);
        assert_eq!(shown.icon.as_deref(), Some(TINY_PNG));
        assert_eq!(shown.source_device, "Phone");
        assert!(shown.resident);
        wait_until("it is on screen", || is_on_screen(&daemon));
        assert_eq!(items(&daemon)[1]["onScreen"], false);
        assert_eq!(pop_ups(&daemon), "pop-ups: dbus");

        // Nothing of the phone is in the name of the file, and only the user can read it.
        let icon = daemon.runtime_dir.join("icons/1.png");
        assert_eq!(common::read_mode(&icon), 0o600);
        assert_eq!(common::read_mode(icon.parent().expect("folder")), 0o700);
        assert_eq!(icons(&daemon), 1);

        phone.send(json!({ "id": KEY, "isCancel": true }));
        wait_until("it is closed", || desktop.closed() == [shown.id]);
        wait_until("nothing is left", || {
            (icons(&daemon), threads(&daemon)) == (0, 1)
        });
    }

    #[test]
    fn a_silent_update_replaces_and_an_alert_pops_up_again() {
        let desktop = Desktop::start(PLASMA);
        let daemon = start(&desktop);
        let phone = Device::phone(&daemon, 1, "Phone");
        let news = |text: &str, silent: bool| {
            json!({
                "id": KEY, "title": "Alice", "text": text, "silent": silent,
            })
        };
        phone.send(news("one", false));
        assert_eq!(desktop.wait_for(1).id, 1);
        phone.send(news("one, again", true));
        let shown = desktop.wait_for(2);
        assert_eq!((shown.id, shown.replaces), (1, 1));
        phone.send(news("one, again", false)); // nothing new
        phone.send(news("two", false));
        assert_eq!(desktop.wait_for(3).id, 2);
        assert_eq!(desktop.closed(), [1]);

        desktop.close(2, 1); // timed out
        wait_until("it timed out", || !is_on_screen(&daemon));
        phone.send(news("two, again", true));
        phone.send(news("three", false));
        assert_eq!(desktop.wait_for(4).id, 3);
        assert_eq!(desktop.closed(), [1, 2]);
        desktop.close(3, 1);
        wait_until("it timed out", || !is_on_screen(&daemon));
        phone.send(json!({ "id": KEY, "isCancel": true }));
        wait_until("it left the history too", || desktop.closed() == [1, 2, 3]);
    }

    #[test]
    fn closing_a_pop_up_changes_nothing_on_the_phone() {
        let desktop = Desktop::start(GNOME);
        let daemon = start(&desktop);
        let phones: Vec<_> = (1..=2)
            .map(|n| {
                before_another_call();
                let phone = Device::phone(&daemon, n, "Phone");
                for id in 0..5 {
                    phone.send(json!({ "id": id, "title": "x", "isClearable": true }));
                }
                phone
            })
            .collect();
        wait_until("ten pop-ups", || desktop.shown().len() == 10);
        phones[0].received();
        phones[1].received();
        wait_until("all are on screen", || {
            items(&daemon).iter().all(|e| e["onScreen"] == true)
        });
        // As one click on "Clear" in GNOME.
        for (id, reason) in (1..=10).zip([2, 3, 4, 1, 2].into_iter().cycle()) {
            desktop.close(id, reason);
        }
        wait_until("all are closed", || {
            items(&daemon).iter().all(|e| e["onScreen"] == false)
        });
        assert_eq!(phones[0].received(), []);
        assert_eq!(phones[1].received(), []);
        assert_eq!(items(&daemon).len(), 10);

        cli(&daemon, &["notifications", "dismiss", "1"]);
        assert_eq!(phones[0].received(), [cancels("0")]);
    }

    #[test]
    fn a_dismissed_one_leaves_the_screen() {
        let desktop = Desktop::start(GNOME);
        let daemon = start(&desktop);
        let phone = Device::phone(&daemon, 1, "Phone");
        phone.send(json!({ "id": KEY, "title": "x", "isClearable": true }));
        phone.send(json!({ "id": "music", "title": "y" }));
        desktop.wait_for(2);
        phone.received();
        cli(&daemon, &["notifications", "dismiss", "1"]);
        assert_eq!(phone.received(), [cancels(KEY)]);
        cli(&daemon, &["notifications", "dismiss", "2"]);
        assert_eq!(phone.received(), [], "it cannot be dismissed there");
        wait_until("both are closed", || {
            let mut closed = desktop.closed();
            closed.sort_unstable();
            closed == [1, 2]
        });
    }

    #[test]
    fn a_button_sends_only_what_the_user_saw() {
        let news = |text: &str, title: &str, silent: bool| {
            json!({
                "id": KEY, "title": title, "text": text, "actions": ["Approve\u{2063}"],
                "silent": silent,
            })
        };
        let approves = [presses(KEY, "Approve\u{2063}")];
        let desktop = Desktop::start(GNOME);
        let daemon = start(&desktop);
        let phone = Device::phone(&daemon, 1, "Phone");
        phone.received();
        phone.send(news("Pay 5", "Bank", false));
        assert_eq!(desktop.wait_for(1).actions, ["a0", "Approve"]);
        phone.send(news("Pay 5000", "Bank", true));
        phone.sync();
        desktop.press(1, "a0");
        assert_eq!(desktop.wait_for(2).body, "Phone\nPay 5000");
        assert_eq!(phone.received(), []);
        assert_eq!(desktop.closed(), [1]);
        let others = [
            "a1",
            "a",
            "default",
            "inline-reply",
            "a99999999999999999999",
        ];
        for key in others.into_iter().chain(["a0"]) {
            desktop.press(2, key); // only the last one is there
        }
        let pressed = || {
            let pressed = phone.received();
            assert!(pressed.is_empty() || pressed == approves);
            !pressed.is_empty()
        };
        wait_until("the press", pressed);

        // From another person. The old message was perhaps not read yet, so it stays.
        phone.send(news("Pay 5000", "Bob", true));
        phone.send(json!({ "id": 2, "title": "later" }));
        assert_eq!(desktop.wait_for(3).title, "later");
        assert_eq!(desktop.closed(), [1]);
        desktop.press(2, "a0");
        assert_eq!(desktop.wait_for(4).title, "Bob");
        assert_eq!(phone.received(), []);

        // Pressed while it changes.
        let desktop = Desktop::start(PLASMA);
        let daemon = start(&desktop);
        let phone = Device::phone(&daemon, 1, "Phone");
        phone.received();
        phone.send(news("Pay 5", "Bank", false));
        desktop.wait_for(1);
        desktop.during(During::Press(1, "a0"));
        phone.send(news("Pay 5", "Bob", true));
        let shown = desktop.wait_for(3);
        assert_eq!((&*shown.title, shown.replaces), ("Bob", 0));
        assert_eq!(phone.received(), []);
        desktop.press(shown.id, "a0");
        wait_until("the press", || phone.received() == approves);
    }

    /// A reply goes to the person that the pop-up names.
    #[test]
    fn a_reply_to_an_older_message() {
        let desktop = Desktop::start(PLASMA);
        let daemon = start(&desktop);
        let phone = Device::phone(&daemon, 1, "Phone");
        let news = |title: &str, text: &str, silent: bool| {
            json!({
                "id": KEY, "title": title, "text": text, "requestReplyId": text, "silent": silent,
            })
        };
        phone.send(news("Alice", "1", false));
        // So many at once that the next update has to wait for seconds.
        (0..4).for_each(|n| phone.send(json!({ "id": n, "title": "x" })));
        desktop.wait_for(5);
        phone.received();
        phone.send(news("Alice", "2", true));
        phone.sync();
        desktop.reply(1, "to Alice");
        wait_until("the reply", || {
            phone.received() == [replies("2", "to Alice")]
        });
        phone.send(news("Bob", "3", true));
        phone.sync();
        desktop.reply(1, "to Alice");
        assert_eq!(desktop.wait_for(6).title, "Bob");
        assert_eq!(phone.received(), []);
    }

    #[test]
    fn a_silent_change_never_takes_a_pop_up_away() {
        let desktop = Desktop::start(PLASMA);
        let daemon = start(&desktop);
        let phone = Device::phone(&daemon, 1, "Phone");
        let on_screen = || {
            items(&daemon)
                .iter()
                .any(|e| e["title"] != "later" && e["onScreen"] == true)
        };
        let news = |title: &str| json!({ "id": KEY, "title": title, "silent": title != "+49 123" });
        phone.send(news("+49 123"));
        desktop.wait_for(1);
        phone.send(news("Alice"));
        let shown = desktop.wait_for(2);
        assert_eq!((&*shown.title, shown.replaces), ("Alice", 1));

        // The desktop says so too late. It is still the pop-up that we know.
        desktop.during(During::Wait(Duration::from_millis(3500)));
        phone.send(news("Bob"));
        wait_until("no answer", || pop_ups(&daemon).contains("not answering"));
        phone.send(json!({ "id": 2, "title": "later" }));
        desktop.wait_for(4);
        assert!(desktop.closed().is_empty() && on_screen());

        // Another service took over during an update: the old number is not used there.
        desktop.during(During::Restart);
        phone.send(news("Carol"));
        desktop.wait_for(5);
        wait_until("it is forgotten", || !on_screen());
        phone.send(json!({ "id": KEY, "title": "Dave" }));
        assert_eq!(desktop.wait_for(6).replaces, 0);
        assert!(desktop.closed().is_empty());
    }

    /// GNOME shows each change like a new pop-up.
    #[test]
    fn gnome_gets_only_news() {
        let desktop = Desktop::start(GNOME);
        let daemon = start(&desktop);
        let phone = Device::phone(&daemon, 1, "Phone");
        let news = |text: &str, silent: bool| {
            json!({
                "id": KEY, "title": "Alice", "text": text, "requestReplyId": "r1", "silent": silent,
            })
        };
        phone.send(news("one", false));
        desktop.wait_for(1);
        phone.send(news("two", true));
        phone.sync();
        assert!(reply(&daemon, "1", b"yes").status.success());
        thread::sleep(Duration::from_millis(1100)); // when an update may come
        phone.send(news("three", false));
        assert_eq!(desktop.wait_for(2).body, "Phone\nthree");
        assert_eq!(desktop.closed(), [1]);
    }

    /// A download, for example.
    #[test]
    fn silent_updates_come_rarely_and_leave_room_for_news() {
        let desktop = Desktop::start(PLASMA);
        let daemon = start(&desktop);
        let phone = Device::phone(&daemon, 1, "Phone");
        let start = Instant::now();
        phone.send(json!({ "id": "dl", "title": "Download", "text": "0" }));
        let update = |n: usize| {
            phone.send(
                json!({ "id": "dl", "title": "Download", "text": n.to_string(), "silent": true }),
            );
        };
        while start.elapsed() < Duration::from_millis(2500) {
            (1..200).for_each(update);
            phone.sync();
        }
        phone.send(json!({ "id": "chat", "title": "Bob" }));
        let is_there = |title: &str, body: &str| {
            let shown = desktop.shown();
            shown.iter().any(|s| s.title == title && s.body == body)
        };
        wait_until("Bob", || is_there("Bob", "Phone"));
        update(200);
        wait_until("the last one", || is_there("Download", "Phone\n200"));
        let (shown, seconds) = (desktop.shown().len(), start.elapsed().as_secs() as usize);
        assert!(shown <= seconds + 3, "{shown} in {seconds} s");
    }

    #[test]
    fn a_reply_in_the_pop_up_goes_out_once() {
        let desktop = Desktop::start(PLASMA);
        let daemon = start(&desktop);
        let phone = Device::phone(&daemon, 1, "Phone");
        let news = |text: &str, id: &str, silent: bool| {
            json!({
                "id": KEY, "title": "Alice", "text": text, "requestReplyId": id, "silent": silent,
            })
        };
        phone.send(news("hi", "r1", false));
        let shown = desktop.wait_for(1);
        assert_eq!(shown.actions, ["inline-reply", "Reply"]);
        phone.received();
        for refused in ["", " \n", &"x".repeat(5001)] {
            desktop.reply(1, refused);
        }
        desktop.reply(1, "h\u{e9}llo");
        let shown = desktop.wait_for(2);
        assert_eq!(
            (shown.id, shown.actions),
            (1, vec![]),
            "it takes no other one"
        );
        assert_eq!(phone.received(), [replies("r1", "h\u{e9}llo")]);
        desktop.reply(1, "again");
        thread::sleep(A_MOMENT);
        assert_eq!(phone.received(), []);

        phone.send(news("hi", "r2", true));
        assert_eq!(desktop.wait_for(3).actions, ["inline-reply", "Reply"]);
        wait_until("on screen", || is_on_screen(&daemon));
        desktop.reply(1, "more");
        desktop.wait_for(4);
        assert_eq!(phone.received(), [replies("r2", "more")]);
    }

    #[test]
    fn a_desktop_gets_only_what_it_can_do() {
        let mut desktop = Desktop::start(GNOME);
        let daemon = start(&desktop);
        let phone = Device::phone(&daemon, 1, "Phone");
        let news = |text: &str| {
            json!({
                "id": KEY, "appName": "Chat", "text": text, "actions": ["Mute"],
                "requestReplyId": "r1",
            })
        };
        phone.send(news("a < b"));
        let shown = desktop.wait_for(1);
        assert_eq!(shown.actions, ["a0", "Mute"], "no field for a reply");
        assert_eq!(shown.title, "Chat", "without a title, the app");
        assert_eq!(shown.body, "Phone · Chat\na &lt; b");
        phone.received();
        assert!(reply(&daemon, "1", b"from the terminal").status.success());
        assert_eq!(phone.received(), [replies("r1", "from the terminal")]);

        // Another service: what the first one could and showed is forgotten.
        desktop.stop_service();
        desktop.next_id(1);
        desktop.start_service(PLAIN, true);
        wait_until("nothing is on screen", || !is_on_screen(&daemon));
        desktop.press(1, "a0");
        desktop.reply(1, "x");
        thread::sleep(A_MOMENT);
        assert_eq!(phone.received(), [], "1 is of another program now");
        phone.send(news("c < d"));
        let shown = desktop.wait_for(2);
        assert_eq!((shown.id, shown.replaces), (1, 0));
        assert_eq!(
            (shown.actions, shown.body.as_str()),
            (vec![], "Phone · Chat\nc < d")
        );
        assert!(desktop.closed().is_empty());
    }

    /// At the login the bus can begin after Weave.
    #[test]
    fn a_bus_that_comes_late_gets_the_next_one() {
        let mut desktop = Desktop::without_service();
        desktop.stop_bus();
        let daemon = start(&desktop);
        let phone = Device::phone(&daemon, 1, "Phone");
        phone.send(json!({ "id": 1, "title": "1" }));
        let none = "pop-ups: none (there is no session bus)";
        wait_until("the reason", || pop_ups(&daemon) == none);
        desktop.start_bus();
        desktop.start_service(GNOME, true);
        phone.send(json!({ "id": 2, "title": "2" }));
        desktop.wait_for(1);
        assert_ne!(pop_ups(&daemon), none);
    }

    /// Nor does it look for one somewhere else.
    #[test]
    fn a_bus_that_is_no_socket_is_none() {
        let odd = "the session bus is at an address that Weave cannot use";
        for (address, why) in [
            ("tcp:host=127.0.0.1,port=1", odd),
            ("autolaunch:", odd),
            ("", "there is no session bus"),
        ] {
            let daemon = super::start(&[("DBUS_SESSION_BUS_ADDRESS", address)]);
            let phone = Device::phone(&daemon, 1, "Phone");
            phone.send(json!({ "id": 1, "title": "1" }));
            phone.sync();
            let none = format!("pop-ups: none ({why})");
            wait_until("the reason", || pop_ups(&daemon) == none);
        }
    }

    #[test]
    fn without_a_service_the_list_works() {
        let mut desktop = Desktop::without_service();
        let port = free_ports(2);
        let daemon = start_on(&desktop, port);
        let phone = Device::phone(&daemon, 1, "Phone");
        phone.send(json!({ "id": 1, "title": "1" }));
        phone.sync();
        let none = "pop-ups: none (this desktop has no notification service that works)";
        wait_until("the reason", || pop_ups(&daemon) == none);

        // No icon is fetched for it. The phone does not wait either.
        let silent = TcpListener::bind(("127.0.0.1", port)).expect("bind");
        phone.offer(json!({ "id": 1, "title": "1", "text": "x" }), 1000, port);
        let mut call = silent.accept().expect("a call").0;
        assert_eq!(call.read(&mut [0; 9]).expect("the end"), 0);

        // One that never answers delays nothing else. Nobody may still be looking for one: what comes
        // meanwhile is not tried.
        wait_until("both have failed", || {
            let failed = "no pop-up: this desktop has no notification service that works";
            daemon.stderr_text().matches(failed).count() == 2
        });
        desktop.start_service(GNOME, false);
        phone.send(json!({ "id": 2, "title": "2" }));
        phone.send(json!({ "id": 3, "title": "3" }));
        let start = Instant::now();
        phone.sync();
        assert_eq!(titles(&daemon), ["3", "2", "1"]);
        assert!(start.elapsed() < Duration::from_secs(1));
        let none = "pop-ups: none (the notification service of this desktop is not answering)";
        wait_until("the reason", || pop_ups(&daemon) == none);

        desktop.stop_service();
        desktop.start_service(GNOME, true);
        thread::sleep(A_MOMENT);
        assert_eq!(desktop.shown().len(), 0, "it is not tried again by itself");
        phone.send(json!({ "id": 4, "title": "4" }));
        assert_eq!(desktop.wait_for(1).title, "4");
        wait_until("no reason", || pop_ups(&daemon) == "pop-ups: dbus");
    }

    /// One pop-up, and what the desktop or another program does before it says that it is there.
    #[test]
    fn a_busy_desktop_loses_nothing() {
        let desktop = Desktop::start(GNOME);
        let daemon = start(&desktop);
        let phone = Device::phone(&daemon, 1, "Phone");
        phone.received();
        let news = |id: &str| json!({ "id": id, "title": id, "actions": ["Open"] });
        let works = |id: u32, key: &str| {
            wait_until("on screen", || is_on_screen(&daemon));
            desktop.press(id, "a0");
            wait_until("the press", || phone.received() == [presses(key, "Open")]);
        };
        // Another service takes over, or the same one again: nobody knows whose number it is.
        desktop.during(During::Restart);
        phone.send(news("restart"));
        desktop.wait_for(1);
        let refusals = || {
            daemon
                .stderr_text()
                .matches("no pop-up: it was refused")
                .count()
        };
        wait_until("it is given up", || refusals() == 1);
        assert_eq!(items(&daemon)[0]["onScreen"], false);

        // Another program answers first.
        desktop.during(During::Forge);
        phone.send(news("forged"));
        desktop.wait_for(2);
        works(2, "forged");

        // One is refused, and the other waits meanwhile.
        desktop.during(During::Refuse);
        phone.send(news("refused"));
        desktop.wait_for(3);
        phone.send(news("after"));
        assert_eq!(desktop.wait_for(4).title, "after");
        works(4, "after");
        assert_eq!(items(&daemon)[1]["onScreen"], false);
        assert_eq!(
            (pop_ups(&daemon), refusals()),
            ("pop-ups: dbus".to_owned(), 2)
        );

        // Too late: nobody knows any more what it is, so it is closed.
        desktop.during(During::Wait(Duration::from_millis(3500)));
        phone.send(news("late"));
        wait_until("it is closed", || desktop.closed() == [5]);

        // Taken away while the desktop is busy.
        desktop.during(During::Wait(Duration::from_millis(2300)));
        thread::sleep(Duration::from_secs(1));
        phone.send(news("off"));
        desktop.wait_for(6);
        phone.deny();
        wait_until("all that it knows are closed", || {
            let mut closed = desktop.closed();
            closed.sort_unstable();
            closed == [2, 4, 5, 6]
        });
    }

    #[test]
    fn a_refused_pop_up_does_not_cost_the_next_one_its_icon() {
        let desktop = Desktop::start(GNOME);
        let port = free_ports(2);
        let daemon = start_on(&desktop, port);
        let phone = Device::phone(&daemon, 1, "Phone");
        desktop.during(During::Refuse);
        phone.send(json!({ "id": 1, "title": "refused" }));
        wait_until("the refusal", || {
            daemon.stderr_text().contains("no pop-up: it was refused")
        });
        assert_eq!(pop_ups(&daemon), "pop-ups: dbus");
        let server = phone.serve(port, TINY_PNG);
        phone.offer(json!({ "id": 2, "title": "x" }), TINY_PNG.len(), port);
        assert_eq!(desktop.wait_for(2).icon.as_deref(), Some(TINY_PNG));
        server.join().expect("the icon");
    }

    #[test]
    fn nothing_pops_up_after_it_was_taken_away() {
        let desktop = Desktop::start(GNOME);
        desktop.thinks(true);
        let daemon = start(&desktop);
        let phone = Device::phone(&daemon, 1, "Phone");
        let start = Instant::now();
        phone.send(json!({ "id": 1, "title": "x" }));
        phone.sync();
        thread::sleep(A_MOMENT);
        let id = &phone.peer.id;
        thread::scope(|scope| {
            scope.spawn(|| daemon.choose("deny", id, WORD)); // it waits until all is over
            wait_until("it is taken away", || items(&daemon).is_empty());
            desktop.thinks(false);
        });
        // After 3 s the daemon gives up on the desktop, and then nothing would be tested here.
        assert!(start.elapsed() < Duration::from_secs(3));
        assert_eq!(desktop.shown().len(), 0);
    }

    #[test]
    fn another_bus_and_another_link() {
        let mut desktop = Desktop::start(GNOME);
        let daemon = start(&desktop);
        let phone = Device::phone(&daemon, 1, "Phone");
        let news = json!({ "id": KEY, "title": "x", "actions": ["Open"] });
        phone.send(news.clone());
        desktop.wait_for(1);
        desktop.restart_bus();
        wait_until("nothing is on screen", || !is_on_screen(&daemon));
        let lost = "pop-ups: none (the connection to the session bus was lost)";
        wait_until("the reason", || pop_ups(&daemon) == lost);
        desktop.start_service(GNOME, true);
        phone.send(json!({ "id": 2, "title": "y", "actions": ["Open"] }));
        assert_eq!(desktop.wait_for(2).id, 2);

        // Without the phone it stays, but its buttons do nothing.
        wait_until("on screen", || is_on_screen(&daemon));
        let phone = phone.leave();
        desktop.press(2, "a0");
        wait_until("the refusal", || {
            daemon.stderr_text().contains("no answer sent")
        });
        assert!(desktop.closed().is_empty());
        let phone = Device::back(&daemon, phone, phone_types());
        phone.send(json!({ "id": 2, "isCancel": true }));
        wait_until("it is closed", || desktop.closed() == [2]);
        assert_eq!(phone.received(), [asks(true)]);
    }

    #[test]
    fn deny_takes_everything_of_the_device_from_the_desktop() {
        let desktop = Desktop::start(GNOME);
        let port = free_ports(2);
        let mut daemon = start_on(&desktop, port);
        let mut phone = Device::phone(&daemon, 1, "Phone");
        let other = Device::phone(&daemon, 2, "Other");
        let icon = |phone: &Device, id: u32| {
            let server = phone.serve(port, TINY_PNG);
            let body = json!({ "id": id, "title": "x", "payloadHash": "h" });
            phone.offer(body, TINY_PNG.len(), port);
            server.join().expect("the icon");
        };
        icon(&phone, 1);
        phone.send(json!({ "id": 2, "title": "y" }));
        desktop.wait_for(2);
        icon(&other, 1);
        desktop.wait_for(3);
        assert_eq!((desktop.is_connected(), icons(&daemon)), (true, 2));
        phone.deny();
        wait_until("they are closed", || {
            let mut closed = desktop.closed();
            closed.sort_unstable();
            closed == [1, 2]
        });
        wait_until("its icon is gone", || icons(&daemon) == 1);
        assert_eq!(items(&daemon).len(), 1, "the other device keeps its own");
        assert!(desktop.is_connected());

        // The last one.
        other.deny();
        wait_until("it is closed", || desktop.closed().contains(&3));
        wait_until("the icons are gone", || {
            !daemon.runtime_dir.join("icons").exists()
        });
        wait_until("D-Bus is closed", || !desktop.is_connected());
        wait_until("one thread", || threads(&daemon) == 1);

        phone.allow();
        icon(&phone, 1);
        assert_eq!(desktop.wait_for(4).id, 4);
        assert_eq!(icons(&daemon), 1);
        // The end of the program is the same.
        drop((phone, other));
        daemon.stop();
        wait_until("it is closed", || desktop.closed().contains(&4));
        assert!(!daemon.runtime_dir.join("icons").exists());
    }

    #[test]
    fn icons_that_a_crash_left_are_deleted() {
        let tmp = DaemonGuard::new_temp();
        let icons = tmp.path().join("runtime/icons");
        fs::create_dir_all(&icons).expect("the folder");
        fs::write(icons.join("7.png"), TINY_PNG).expect("an icon");
        let _receiving_is_off = DaemonGuard::start_in(tmp, DaemonOptions::default());
        wait_until("they are gone", || !icons.exists());
    }

    #[test]
    fn a_bad_icon_leaves_no_file_and_the_pop_up_comes_without() {
        let desktop = Desktop::start(GNOME);
        let port = free_ports(2);
        let daemon = start_on(&desktop, port);
        let phone = Device::phone(&daemon, 1, "Phone");
        let mut huge = TINY_PNG.to_vec();
        huge[16..24].copy_from_slice(&[0, 0, 0xea, 0x60, 0, 0, 0xea, 0x60]); // 60000 x 60000
        let text = b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>".as_slice();
        let half = &TINY_PNG[..TINY_PNG.len() / 2];
        for (n, (bytes, declared)) in [
            (huge.as_slice(), huge.len()),
            (text, text.len()),
            (half, TINY_PNG.len()),
        ]
        .into_iter()
        .enumerate()
        {
            let server = phone.serve(port, bytes);
            phone.offer(json!({ "id": n, "title": "x" }), declared, port);
            assert!(desktop.wait_for(n + 1).icon.is_none());
            server.join().expect("the icon");
        }
        phone.offer(json!({ "id": 3, "title": "x" }), 256 * 1024 + 1, port);
        assert!(desktop.wait_for(4).icon.is_none());
        phone.offer(json!({ "id": 4, "title": "x" }), 100, port + 2);
        assert!(desktop.wait_for(5).icon.is_none());
        assert_eq!(icons(&daemon), 0);
    }

    #[test]
    fn a_disk_that_hangs_costs_a_pop_up_only_its_icon() {
        let desktop = Desktop::start(GNOME);
        let (port, gate) = (free_ports(2), Gate::new());
        let daemon = start_with_gate(&desktop, port, &gate);
        let phone = Device::phone(&daemon, 1, "Phone");
        gate.close();
        let server = phone.serve(port, TINY_PNG);
        phone.offer(json!({ "id": 1, "title": "x" }), TINY_PNG.len(), port);
        gate.wait();
        assert!(desktop.wait_for(1).icon.is_none());
        server.join().expect("the icon");
        gate.open();
        wait_until("no file", || icons(&daemon) == 0);
    }

    /// Else a phone could fill the memory with what waits for the disk.
    #[test]
    fn while_the_disk_hangs_only_four_icons_are_fetched() {
        let desktop = Desktop::start(GNOME);
        let (port, gate) = (free_ports(2), Gate::new());
        let daemon = start_with_gate(&desktop, port, &gate);
        let phone = Device::phone(&daemon, 1, "Phone");
        let listener = TcpListener::bind(("127.0.0.1", port)).expect("bind");
        let (_, (cert, key)) = phone.credentials();
        let (call, calls) = std::sync::mpsc::channel();
        thread::spawn(move || {
            while let Ok((stream, _)) = listener.accept() {
                let (cert, key) = (cert.clone(), key.clone_key());
                let _ = call.send(Instant::now());
                thread::spawn(move || {
                    let mut stream = answer_as(stream, cert, key);
                    let _ = stream.write_all(TINY_PNG);
                    stream.conn.send_close_notify();
                    let _ = stream.flush();
                });
            }
        });
        gate.close();
        for n in 0..5 {
            phone.offer(json!({ "id": n, "title": "x" }), TINY_PNG.len(), port);
        }
        let next = || calls.recv_timeout(Duration::from_secs(10)).expect("a call");
        let all: Vec<_> = (0..5).map(|_| next()).collect();
        let pause = all[4] - all[0];
        // Until the 3 s of the others are over.
        assert!(pause > Duration::from_secs(2), "the fifth after {pause:?}");
        gate.open();
    }

    #[test]
    fn icons_that_never_come_hold_up_nobody_else() {
        let desktop = Desktop::start(GNOME);
        let port = free_ports(2);
        let daemon = start_on(&desktop, port);
        let phone = Device::phone(&daemon, 1, "Phone");
        before_another_call();
        let other = Device::phone(&daemon, 2, "Other");
        let _silent = TcpListener::bind(("127.0.0.1", port)).expect("bind");
        for n in 0..40 {
            let title = format!("{n}");
            phone.offer(json!({ "id": n, "title": title }), 1000, port);
        }
        phone.sync();
        let start = Instant::now();
        let server = other.serve(port + 1, TINY_PNG);
        other.offer(
            json!({ "id": 1, "title": "other" }),
            TINY_PNG.len(),
            port + 1,
        );
        let shown = desktop.wait_for(1);
        assert_eq!(
            (&*shown.title, shown.icon.as_deref()),
            ("other", Some(TINY_PNG))
        );
        server.join().expect("the icon");
        assert!(start.elapsed() < Duration::from_secs(2));
        // The limit of one device, after the 3 s that an icon has.
        wait_until("the pop-ups", || desktop.shown().len() == 6);
        assert!(desktop.shown()[1..].iter().all(|s| s.icon.is_none()));
        assert_eq!(items(&daemon).len(), 41);

        // The link ends during the wait: the pop-up comes at once.
        let late = json!({ "id": 2, "title": "late" });
        other.offer(late, 1000, port);
        other.sync();
        other.leave();
        assert_eq!(desktop.wait_for(7).title, "late");
    }

    #[test]
    fn a_flood_shows_a_few_and_other_programs_cannot_press() {
        let desktop = Desktop::start(GNOME);
        let daemon = start(&desktop);
        let phone = Device::phone(&daemon, 1, "Phone");
        let news = |n: usize| json!({ "id": n, "title": format!("{n}"), "actions": ["Open"] });
        let start = Instant::now();
        (0..5).for_each(|n| phone.send(news(n)));
        desktop.wait_for(5);
        for n in 5..500 {
            phone.send(news(n));
        }
        phone.sync();
        assert_eq!(items(&daemon).len(), 50);
        // The oldest left the list, and so the screen.
        wait_until("they are closed", || {
            let closed = desktop.closed();
            (1..=5).all(|id| closed.contains(&id))
        });
        phone.received();

        thread::sleep(Duration::from_millis(1100));
        phone.send(json!({ "id": "last", "title": "last", "actions": ["Open"] }));
        let last = || desktop.shown().pop().expect("a pop-up");
        wait_until("the last one", || last().title == "last");
        let last = last();
        let (shown, seconds) = (desktop.shown().len(), start.elapsed().as_secs() as usize);
        assert!((6..=6 + seconds).contains(&shown), "{shown} in {seconds} s");
        wait_until("on screen", || is_on_screen(&daemon));
        desktop.press_from_another_program(last.id, "a0");
        desktop.another_program_plays_the_bus();
        desktop.press(last.id + 1, "a0"); // of another program
        desktop.close(last.id + 1, 2);
        thread::sleep(A_MOMENT);
        assert_eq!(phone.received(), []);
        assert_eq!(items(&daemon)[0]["onScreen"], true);
        desktop.press(last.id, "a0");
        thread::sleep(A_MOMENT);
        assert_eq!(phone.received(), [presses("last", "Open")]);
    }

    #[test]
    fn hostile_text_stays_text_on_the_desktop() {
        let desktop = Desktop::start(PLASMA);
        let daemon = start(&desktop);
        let phone = Device::phone(&daemon, 1, "Phone");
        let evil = "<a href=\"http://x\">&amp;</a><img src=\"file:///etc/passwd\">";
        phone.send(json!({
            "id": "1", "appName": evil, "title": evil, "text": evil, "actions": [evil],
        }));
        let Shown {
            title,
            body,
            actions,
            ..
        } = desktop.wait_for(1);
        assert_eq!(title, evil, "never markup");
        let escaped = "&lt;a href=\"http://x\"&gt;&amp;amp;&lt;/a&gt;\
                       &lt;img src=\"file:///etc/passwd\"&gt;";
        assert_eq!(body, format!("Phone · {escaped}\n{escaped}"));
        assert_eq!(actions, ["a0", &format!("{}…", &evil[..39])]);
        phone.send(json!({ "id": "2", "appName": "a\u{202e}b\nc", "title": "\u{1b}[1m\r\nx" }));
        let shown = desktop.wait_for(2);
        assert_eq!(
            (shown.title.as_str(), shown.body.as_str()),
            ("[1m x", "Phone · ab c")
        );
    }

    /// zbus can write whole messages to a log.
    #[test]
    fn no_word_of_a_pop_up_is_logged() {
        const MARK: &str = "xyzzy";
        let desktop = Desktop::start(PLASMA);
        let mut daemon = start(&desktop);
        let phone = Device::phone(&daemon, 1, "Phone");
        let mark = |what: &str| format!("{MARK}-{what}");
        phone.send(json!({
            "id": mark("id"), "appName": mark("app"), "title": mark("title"), "text": mark("text"),
            "actions": [mark("button")], "requestReplyId": mark("reply"),
            "payloadHash": mark("hash"),
        }));
        assert!(desktop.wait_for(1).body.contains(MARK));
        wait_until("on screen", || is_on_screen(&daemon));
        desktop.press(1, "a0");
        desktop.reply(1, MARK);
        desktop.wait_for(2);
        desktop.reply(1, MARK);
        wait_until("the refusal", || {
            daemon.stderr_text().contains("no answer sent")
        });
        phone.deny();
        daemon.stop();
        let log = daemon.stderr_text();
        assert!(!log.contains(MARK), "{log}");
    }

    /// The budget of plan 08: with a pop-up on screen the daemon stays one thread, asleep.
    #[test]
    fn a_pop_up_costs_little() {
        let desktop = Desktop::start(GNOME);
        let daemon = start(&desktop);
        let phone = Device::phone(&daemon, 1, "Phone");
        phone.send(json!({ "id": 1, "title": "x", "silent": true }));
        phone.sync();
        items(&daemon);
        let before = own_memory_kib(&daemon);
        phone.send(json!({ "id": 2, "title": "x", "text": "y" }));
        desktop.wait_for(1);
        phone.sync();
        items(&daemon);
        let grown = own_memory_kib(&daemon).saturating_sub(before);
        let cpu = || {
            let stat = format!("/proc/{}/stat", daemon.pid().expect("pid"));
            let stat = fs::read_to_string(stat).expect("stat");
            let fields = stat.rsplit(')').next().expect("fields").split_whitespace();
            let ticks = fields
                .skip(11)
                .take(2)
                .map(|t| t.parse::<u64>().expect("ticks"));
            ticks.sum::<u64>()
        };
        let before = cpu();
        thread::sleep(Duration::from_secs(1));
        let used = cpu() - before;
        println!("the first pop-up: {grown} KiB, {used} ticks in the next second");
        assert!(grown <= 128, "{grown} KiB");
        assert!(threads(&daemon) == 1 && used <= 1, "{used} ticks");
    }
}
