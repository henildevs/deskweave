// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: linux/mesh/test/notifs-pool.js,
// shared/test/notif-guard.js, shared/test/task-alerts.js

#![cfg(feature = "notifications")]

mod common;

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
use serde_json::{Map, Value, json};

const ON: [&str; 3] = ["notifications", "receive", "on"];
const OFF: [&str; 3] = ["notifications", "receive", "off"];
const KEY: &str = "0|org.example.chat|7|null|10123";

fn start(env: &[(&'static str, &str)]) -> DaemonGuard {
    DaemonGuard::start(DaemonOptions {
        log_filter: Some("trace".to_owned()),
        env: env.iter().map(|(k, v)| (*k, (*v).to_owned())).collect(),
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
    let answer = daemon.ipc_call("notifications", Map::new());
    let result = answer.result.expect("the list");
    result["items"].as_array().expect("items").clone()
}

fn titles(daemon: &DaemonGuard) -> Vec<String> {
    let title = |e: &Value| e["title"].as_str().expect("title").to_owned();
    items(daemon).iter().map(title).collect()
}

fn reply(daemon: &DaemonGuard, n: &str, input: &[u8]) -> Output {
    let mut child = Command::new(CLI_BIN)
        .args(["notifications", "reply", n])
        .env("DESKWEAVE_RUNTIME_DIR", &daemon.runtime_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run deskweave");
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
        let device = Self { daemon, peer };
        device.wait_for_link(true);
        device
    }

    fn wait_for_link(&self, connected: bool) {
        wait_until("the state of the link", || {
            let device = self.daemon.find_device(&self.peer.id);
            device.is_some_and(|d| d["connected"] == connected)
        });
    }

    /// Ends the link. Returns who the device is, for `back`.
    fn leave(self) -> Credentials {
        let (daemon, id) = (self.daemon, self.peer.id.clone());
        let credentials = (self.peer.cert_der.clone(), self.peer.key_der.clone_key());
        drop(self);
        wait_until("the link ends", || {
            let device = daemon.find_device(&id);
            device.is_some_and(|d| d["connected"] == false)
        });
        (id, credentials)
    }

    fn back(daemon: &'a DaemonGuard, (id, credentials): Credentials, types: Capabilities) -> Self {
        before_another_call();
        let peer = RawLinkPeer::connect(daemon, &id, "Phone", types, credentials);
        let device = Self { daemon, peer };
        device.wait_for_link(true);
        device
    }

    fn send(&self, body: Value) {
        let body = body.as_object().expect("an object").clone();
        self.peer
            .send(&Packet::new(packet::TYPE_NOTIFICATION, body));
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
    cli(&daemon, &ON);
    let phone = Device::phone(&daemon, 1, "Phone");
    phone.send(json!({
        "id": KEY, "appName": "Chat", "title": "Alice", "text": "Hello\nthere",
        "actions": ["Mark as read", "Mute"], "requestReplyId": "r1", "isClearable": true,
        "time": "1", "silent": false, "payloadHash": "00",
    }));
    phone.sync();
    assert_eq!(
        cli(&daemon, &["notifications"]),
        "receive: on\n\
         pop-ups: none (this version has no pop-ups)\n\
         1    Phone, Chat: Alice\n     \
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
fn receiving_is_off_until_it_is_turned_on_and_off_forgets_all() {
    let mut daemon = start(&[]);
    let phone = Device::phone(&daemon, 1, "Phone");
    let news = json!({ "id": KEY, "title": "Alice" });
    phone.send(news.clone());
    phone.sync();
    assert_eq!(phone.received(), []);
    let list = cli(&daemon, &["notifications"]);
    assert!(list.starts_with("receive: off\n") && !list.contains("Alice"));

    let config = daemon.config_dir.join("config.json");
    let saved = || {
        let text = fs::read_to_string(&config).expect("config");
        serde_json::from_str::<Value>(&text).expect("json")["notifications"].clone()
    };
    cli(&daemon, &ON);
    assert_eq!(saved(), json!({ "receive": true }));
    assert_eq!(phone.received(), [asks(true)]);
    phone.send(news.clone());
    phone.sync();
    assert_eq!(items(&daemon)[0]["n"], 1);

    let answer = cli(&daemon, &OFF);
    assert!(answer.starts_with("receive: off\n") && !answer.contains("Alice"));
    assert_eq!(saved(), json!({ "receive": false }));
    assert_eq!(phone.received(), [asks(false)]);
    phone.send(news.clone());
    phone.sync();
    assert!(items(&daemon).is_empty());

    // On again: the old number does not come back.
    cli(&daemon, &["feature", "on", "notifications-receive"]);
    phone.send(news);
    phone.sync();
    assert_eq!(items(&daemon)[0]["n"], 2);
    drop(phone);

    // Still on after a restart, with an empty list.
    daemon.stop();
    let tmp = std::mem::replace(&mut daemon.tmp, DaemonGuard::new_temp());
    let options = DaemonOptions {
        mdns: true, // keeps the settings; no other computer hears it
        mdns_port: Some(common::free_udp_port()),
        ..Default::default()
    };
    let daemon = DaemonGuard::start_in(tmp, options);
    assert_eq!(
        cli(&daemon, &["notifications"]).lines().next(),
        Some("receive: on")
    );
}

#[test]
fn the_administrator_can_lock_it_off() {
    let tmp = DaemonGuard::new_temp();
    let policy = tmp.path().join("policy.json");
    fs::write(&policy, r#"{ "off": ["notifications-receive"] }"#).expect("write policy");
    let options = DaemonOptions {
        policy: Some(policy),
        ..Default::default()
    };
    let daemon = DaemonGuard::start_in(tmp, options);
    let locked = "feature 'notifications-receive' is turned off by your administrator";
    assert!(error(&daemon, &ON).contains(locked));
    assert!(error(&daemon, &["notifications"]).contains(locked));
    let phone = Device::phone(&daemon, 1, "Phone");
    phone.send(json!({ "id": KEY }));
    phone.sync();
    assert_eq!(phone.received(), []);
}

#[test]
fn a_phone_is_asked_when_it_connects_and_when_it_is_paired() {
    let daemon = start(&[]);
    cli(&daemon, &ON);
    let phone = Device::unpaired(&daemon);
    let packets = phone.peer.packets.lock().expect("lock").len();
    assert_eq!(packets, 0, "a stranger is asked nothing");
    phone.peer.pair(&daemon);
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
    cli(&daemon, &ON);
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
fn a_button_sends_the_label_that_was_shown_as_it_came() {
    let daemon = start(&[]);
    cli(&daemon, &ON);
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

    // The user has not seen the new ones yet.
    phone.send(news(json!(["Delete"])));
    phone.sync();
    assert!(press("2").status.success());
    assert_eq!(phone.received(), [presses(KEY, "Mute")]);
    // The answer to that press showed them.
    assert!(press("1").status.success());
    assert_eq!(phone.received(), [presses(KEY, "Delete")]);
    for (button, says) in [("2", "no such button"), ("0", "1, 2 or 3"), ("x", "number")] {
        let out = press(button);
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success() && stderr.contains(says), "{stderr}");
    }
    assert_eq!(phone.received(), []);
}

#[test]
fn a_reply_id_works_once() {
    let daemon = start(&[]);
    cli(&daemon, &ON);
    let phone = Device::phone(&daemon, 1, "Phone");
    phone.send(json!({ "id": KEY, "text": "a", "requestReplyId": "r1" }));
    phone.sync();
    phone.received();
    let refused = |input: &[u8], says: &str| {
        let out = reply(&daemon, "1", input);
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success() && stderr.contains(says), "{stderr}");
    };
    refused(b"", "empty");
    refused(b" \n\n", "empty");
    refused("\u{e9}".repeat(5001).as_bytes(), "at most 5000");
    refused(&[b'x'; 100_000], "at most 5000");
    refused("\u{1F600}".repeat(6000).as_bytes(), "at most 5000");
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
    cli(&daemon, &ON);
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
    let daemon = start(&[("DESKWEAVE_NOTIFY_SYNC_MS", "400")]);
    cli(&daemon, &ON);
    let phone = Device::phone(&daemon, 1, "Phone");
    let news = |title: &str| json!({ "id": title, "title": title, "requestReplyId": title, "actions": ["Open"] });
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
    let credentials = (phone.peer.cert_der.clone(), phone.peer.key_der.clone_key());
    let again = Device::back(&daemon, (phone.peer.id.clone(), credentials), phone_types());
    again.sync();
    assert_eq!(items(&daemon)[0]["canReply"], false);
}

#[test]
fn a_computer_lists_nothing_again_so_its_entries_stay() {
    let daemon = start(&[("DESKWEAVE_NOTIFY_SYNC_MS", "50")]);
    cli(&daemon, &ON);
    let computer = Device::computer(&daemon);
    computer.send(json!({ "id": "7", "title": "backup done" }));
    computer.send(json!({ "id": "8", "title": "loop", "appName": "Deskweave" }));
    computer.sync();
    let computer = Device::back(&daemon, computer.leave(), common::capabilities());
    thread::sleep(Duration::from_millis(300)); // longer than a phone would have
    computer.sync();
    assert_eq!(titles(&daemon), ["backup done"]);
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
    let phone = Device::phone(&daemon, 1, "Phone");
    let send = |port: u16| {
        let body = Map::from_iter([("id".to_owned(), json!(KEY))]);
        let mut packet = Packet::new(packet::TYPE_NOTIFICATION, body);
        packet.with_payload_info(1000, port);
        phone.peer.send(&packet);
        phone.sync();
    };
    let is_not_called =
        |l: &TcpListener| matches!(l.accept(), Err(e) if e.kind() == ErrorKind::WouldBlock);
    send(port);
    cli(&daemon, &ON);
    send(port + 1);
    assert!(is_not_called(&listener), "receiving was off");
    send(port);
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
    cli(&daemon, &ON);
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
    cli(&daemon, &ON);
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
    let daemon = DaemonGuard::start(DaemonOptions::default());
    cli(&daemon, &ON);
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
    cli(&daemon, &ON);
    let phone = Device::phone(&daemon, 1, "Phone");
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
    phone.send(json!({ "id": MARK, "appName": "Deskweave", "title": MARK }));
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
    cli(&daemon, &OFF);
    phone.send(full);
    phone.sync();
    drop(phone);
    daemon.stop();
    let log = daemon.stderr_text();
    assert_eq!(log.matches("ignoring malformed packet").count(), 3, "{log}");
    assert!(log.contains("receiving is off") && log.contains("sent back"));
    assert!(!log.contains(MARK), "{log}");
}

#[test]
fn the_control_command_checks_what_it_gets() {
    let daemon = start(&[]);
    for on in [false, true] {
        if on {
            cli(&daemon, &ON);
        }
        for (args, says) in [
            (json!({ "receive": 1 }), "'receive' must be a boolean"),
            (json!({ "receive": true, "dismiss": 1 }), "one thing"),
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
            let request = args.as_object().expect("args").clone();
            let answer = daemon.ipc_call("notifications", request);
            let message = answer.error.expect("an error").message;
            assert!(message.contains(says), "{args}: {message}");
        }
    }
}

#[test]
fn dismissing_works_while_the_phone_is_away() {
    let daemon = start(&[]);
    cli(&daemon, &ON);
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
    cli(&daemon, &ON);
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
    cli(&daemon, &ON);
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
    cli(&daemon, &ON);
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

/// Offers of icons that nobody answers hold at most as many sockets as a phone has ports.
#[test]
#[cfg(target_os = "linux")]
fn icon_offers_cannot_use_up_the_sockets() {
    let port = free_ports(1);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let runtime = runtime.expect("runtime");
    let _inside = runtime.enter();
    let socket = tokio::net::TcpSocket::new_v4().expect("socket");
    socket.bind(([127, 0, 0, 1], port).into()).expect("bind");
    // Nobody accepts, so the third caller waits.
    let _full = socket.listen(1).expect("listen");
    let daemon = DaemonGuard::start(DaemonOptions {
        payload_port_min: Some(port),
        payload_port_max: Some(port),
        ..Default::default()
    });
    cli(&daemon, &ON);
    let phone = Device::phone(&daemon, 1, "Phone");
    for n in 0..100 {
        let body = Map::from_iter([("id".to_owned(), json!(n))]);
        let mut packet = Packet::new(packet::TYPE_NOTIFICATION, body);
        packet.with_payload_info(1000, port);
        phone.peer.send(&packet);
    }
    phone.sync();
    let calls = fs::read_to_string("/proc/net/tcp").expect("sockets");
    let waiting = format!(" 0100007F:{port:04X} 02 ");
    let waiting = calls.lines().filter(|l| l.contains(&waiting)).count();
    assert!((20..=26).contains(&waiting), "{waiting} calls");
}
