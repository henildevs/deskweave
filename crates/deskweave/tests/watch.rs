// SPDX-License-Identifier: GPL-3.0-only

//! Hearing of changes (`watch`), and the commands that a window needs.

mod common;

use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use common::peer::*;
use common::{DaemonGuard, DaemonOptions, WAIT_TIMEOUT, break_trust, wait_until};
use deskweave::packet::{self, Packet};
use deskweave_core::ipc::{self, ErrorBody, ErrorCode, Request};
use serde_json::{Map, Value, json};

const TOPICS: [&str; 6] = [
    "devices",
    "files",
    "clipboard",
    "kvm",
    "notifications",
    "settings",
];
/// Longer than the pause between two lines, also on a slow computer.
const QUIET: Duration = Duration::from_millis(1200);

fn call(daemon: &DaemonGuard, cmd: &str, args: Value) -> Result<Value, ErrorBody> {
    let answer = daemon.ipc_call(cmd, args.as_object().cloned().expect("a map"));
    answer.result.ok_or_else(|| answer.error.expect("an error"))
}

struct Watcher(BufReader<UnixStream>);

impl Watcher {
    /// Has read the first line, which names all topics.
    fn start(daemon: &DaemonGuard, args: Value) -> Result<Self, ErrorBody> {
        let stream = UnixStream::connect(daemon.socket_path()).expect("connect");
        let mut watcher = Self(BufReader::new(stream));
        let args = args.as_object().cloned().expect("a map");
        let (id, cmd) = (7, "watch".to_owned());
        let request = ipc::encode_request(&Request { id, cmd, args });
        watcher.0.get_mut().write_all(&request).expect("write");
        let answer = watcher.read(WAIT_TIMEOUT).expect("an answer");
        let answer = ipc::decode_response(answer.as_bytes()).expect("decode");
        assert_eq!(answer.id, 7);
        if let Some(error) = answer.error {
            return Err(error);
        }
        assert_eq!(answer.result, Some(json!({ "topics": TOPICS })));
        assert_eq!(watcher.line(), Some(json!({ "changed": TOPICS })));
        Ok(watcher)
    }

    fn read(&mut self, wait: Duration) -> Option<String> {
        self.0.get_ref().set_read_timeout(Some(wait)).expect("set");
        let mut line = String::new();
        match self.0.read_line(&mut line) {
            Ok(_) => Some(line).filter(|line| !line.is_empty()),
            Err(e) if [ErrorKind::WouldBlock, ErrorKind::TimedOut].contains(&e.kind()) => None,
            Err(e) => panic!("{e}"),
        }
    }

    /// The next line. No line may say more than which topics have changed.
    fn line_in(&mut self, wait: Duration) -> Option<Value> {
        let line: Value = serde_json::from_str(&self.read(wait)?).expect("JSON");
        let fields = line.as_object().expect("an object");
        assert_eq!(fields.len(), 1, "{line}");
        if let Some(changed) = fields.get("changed") {
            let changed = changed.as_array().expect("a list");
            assert!(!changed.is_empty() && changed.iter().all(|t| TOPICS.iter().any(|x| t == x)));
        } else {
            assert_eq!(line, json!({ "front": true }));
        }
        Some(line)
    }

    fn line(&mut self) -> Option<Value> {
        self.line_in(WAIT_TIMEOUT)
    }

    /// Waits until a line names this topic.
    fn hears(&mut self, topic: &str) {
        loop {
            let line = self.line().unwrap_or_else(|| panic!("no line for {topic}"));
            let changed = line["changed"].as_array();
            if changed.is_some_and(|all| all.iter().any(|t| t == topic)) {
                return;
            }
        }
    }

    /// All lines until there is none for a while.
    fn lines(&mut self) -> Vec<Value> {
        std::iter::from_fn(|| self.line_in(QUIET)).collect()
    }

    /// What has changed until there is no line for a while, in the order of the topics.
    fn topics(&mut self) -> Vec<&'static str> {
        let lines = self.lines();
        let is_in = |topic: &&str| {
            let mut all = lines.iter().flat_map(|l| l["changed"].as_array());
            all.any(|changed| changed.iter().any(|t| t == topic))
        };
        TOPICS.into_iter().filter(is_in).collect()
    }
}

#[test]
fn a_watcher_hears_what_has_changed_and_nothing_else() {
    let daemon = DaemonGuard::start(DaemonOptions::default());
    let mut watcher = Watcher::start(&daemon, json!({ "of": "the future" })).expect("watch");
    assert_eq!(watcher.lines(), [json!(null); 0], "nothing has changed");
    let id = "c".repeat(32);
    let peer = RawLinkPeer::connect(
        &daemon,
        &id,
        "Secret name",
        common::capabilities(),
        make_cert_with_cn(&id),
    );
    assert_eq!(watcher.topics(), ["devices"]);
    peer.pair(&daemon);
    watcher.lines();

    // One change, one line.
    peer.send(&Packet::ping(None));
    assert_eq!(watcher.lines(), [json!({ "changed": ["devices"] })]);
    let args = json!({ "id": id, "label": "Studio" });
    call(&daemon, "device", args).expect("a label");
    assert_eq!(watcher.lines(), [json!({ "changed": ["devices"] })]);
    // Asking changes nothing.
    for cmd in ["status", "devices", "features", "files", "kvm", "clipboard"] {
        let _ = daemon.ipc_call(cmd, Map::new());
    }
    assert_eq!(watcher.lines(), [json!(null); 0]);

    if cfg!(feature = "clipboard") {
        let args = json!({ "sendConcealed": true });
        call(&daemon, "clipboard", args).expect("a setting");
        assert_eq!(watcher.topics(), ["clipboard", "settings"]);
    }
    if cfg!(all(feature = "kvm", target_os = "linux")) {
        let args = json!({ "place": { "device": id, "edge": "left" } });
        call(&daemon, "kvm", args).expect("a place");
        assert_eq!(watcher.topics(), ["kvm", "settings"]);
    }
    drop(peer);
    assert!(watcher.topics().contains(&"devices"));
    if cfg!(feature = "files") {
        daemon.choose("allow", &id, &["files"]);
        let topics = watcher.topics();
        assert!(["devices", "files"].iter().all(|t| topics.contains(t)));
    }
}

/// Nobody asks here before a line has come.
#[test]
fn a_watcher_hears_of_a_request_that_ran_out() {
    let daemon = DaemonGuard::start(DaemonOptions {
        pair_timeout_ms: Some(3000),
        ..DaemonOptions::default()
    });
    let mut watcher = Watcher::start(&daemon, json!({})).expect("watch");
    let id = "c".repeat(32);
    let cert = make_cert_with_cn(&id);
    let peer = RawLinkPeer::connect(&daemon, &id, "Phone", common::capabilities(), cert);
    watcher.hears("devices");
    peer.send(&Packet::pair_request(packet::now_secs()));
    let device = || daemon.find_device(&id).expect("the device");
    let mut left = None;
    loop {
        watcher.hears("devices");
        let now = device();
        if now["pair_state"] == "requested_by_peer" {
            left = now["expiresIn"].as_u64().or(left);
        } else if left.is_some() {
            assert_eq!(now["expiresIn"], json!(null));
            break;
        }
    }
    assert!(left.is_some_and(|left| left <= 3), "{left:?}");

    // Clocks that differ too much: the device cannot ask, and the user must learn why.
    assert_eq!(device()["why"], json!(null));
    peer.send(&Packet::pair_request(packet::now_secs() - 4000));
    watcher.hears("devices");
    assert_eq!(device()["why"], "clock");
    peer.send(&Packet::pair_request(packet::now_secs()));
    wait_until("a good request takes it back", || {
        device()["pair_state"] == "requested_by_peer" && device()["why"].is_null()
    });
}

#[cfg(feature = "files")]
#[test]
fn a_watcher_hears_of_a_batch_whose_next_file_never_came() {
    let daemon = DaemonGuard::start(DaemonOptions {
        env: vec![("DESKWEAVE_FILES_BATCH_GAP_MS", "2000".to_owned())],
        allow: &["files-receive"],
        ..DaemonOptions::default()
    });
    let peer = RawLinkPeer::connect_and_pair(&daemon, &"c".repeat(32), "Phone");
    let mut watcher = Watcher::start(&daemon, json!({})).expect("watch");
    let mut packet = Packet::ping(None);
    packet.packet_type = packet::TYPE_SHARE.to_owned();
    packet.body = Map::from_iter([
        ("filename".to_owned(), json!("a secret name")),
        ("numberOfFiles".to_owned(), json!(2)),
    ]);
    peer.send(&packet);
    loop {
        watcher.hears("files");
        let status = call(&daemon, "files", json!({})).expect("files");
        let batch = &status["transfers"][0];
        if batch["state"] == "done" {
            assert_eq!(
                (&batch["files"], &batch["filesDone"]),
                (&json!(2), &json!(1))
            );
            break;
        }
    }
}

#[test]
fn four_programs_may_watch_and_one_of_them_is_the_window() {
    let daemon = DaemonGuard::start(DaemonOptions::default());
    let watch = |args: Value| Watcher::start(&daemon, args);
    let window = json!({ "window": true });
    let mut first = watch(window.clone()).expect("the window");
    let mut others: Vec<Watcher> = (0..3).map(|_| watch(json!({})).expect("watch")).collect();

    let fifth = watch(json!({})).err().expect("refused");
    assert_eq!((fifth.code, fifth.why), (ErrorCode::BadState, None));
    // A second window learns it also now.
    let second = watch(window.clone()).err().expect("refused");
    assert_eq!(second.code, ErrorCode::BadState);
    assert_eq!(second.why.as_deref(), Some("window_open"));
    assert_eq!(first.line(), Some(json!({ "front": true })));
    assert_eq!(others[0].lines(), [json!(null); 0]);

    // What a watcher sends is read, and nothing else.
    let shutdown = b"{\"id\":1,\"cmd\":\"shutdown\"}\n";
    others[0].0.get_mut().write_all(shutdown).expect("write");
    assert_eq!(others[0].lines(), [json!(null); 0]);

    // Whoever goes makes room.
    others.pop();
    wait_until("room for another", || {
        others.extend(watch(json!({})).ok());
        others.len() == 3
    });
    drop(first);
    wait_until("room for a window", || watch(window.clone()).is_ok());
}

#[test]
fn connect_answers_with_what_became_of_it() {
    let (a, b) = (
        DaemonGuard::start(DaemonOptions::default()),
        DaemonGuard::start(DaemonOptions::default()),
    );
    let connect = |address: &str| call(&a, "connect", json!({ "address": address }));
    let wrong = connect("not an address").expect_err("refused");
    assert_eq!(wrong.why.as_deref(), Some("bad_address"));

    // Nobody listens there.
    let port = common::free_ports(1);
    let none = connect(&format!("127.0.0.1:{port}")).expect_err("refused");
    assert_eq!(none.code, ErrorCode::NotConnected);
    assert_eq!(none.why.as_deref(), Some("no_answer"));

    // Something listens there and says nothing: the answer comes all the same.
    let silent = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
    let address = silent.local_addr().expect("address").to_string();
    let out = a.run_cli(&["connect", &address]);
    assert_eq!(out.status.code(), Some(1));
    let error = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(error, format!("error: no answer from {address}\n"));

    let there = connect(&format!("127.0.0.1:{}", b.tcp_port)).expect("connected");
    assert_eq!(there, json!({ "connected": true, "id": b.device_id }));
    assert_eq!(a.find_device(&b.device_id).expect("b")["connected"], true);
}

#[test]
fn a_device_gets_a_label_and_a_colour() {
    let mut daemon = DaemonGuard::start(DaemonOptions::default());
    let id = "c".repeat(32);
    let peer = RawLinkPeer::connect_and_pair(&daemon, &id, "laptop-4711");
    let change = |daemon: &DaemonGuard, args: Value| {
        let mut args = args;
        args["id"] = json!(id);
        call(daemon, "device", args)
    };
    let label = "  Stu\u{1b}\u{202e}dio;  ";
    let entry = change(&daemon, json!({ "label": label, "colour": "plum" })).expect("saved");
    assert_eq!(
        (&entry["label"], &entry["colour"]),
        (&json!("Studio"), &json!("plum"))
    );
    assert_eq!(entry["name"], "laptop-4711");
    let entry = change(&daemon, json!({ "label": "ä".repeat(40) })).expect("saved");
    assert_eq!(entry["label"], json!("ä".repeat(32)));
    change(&daemon, json!({ "label": "Studio" })).expect("saved");
    for wrong in [
        json!({ "colour": "pink" }),
        json!({ "colour": null }),
        json!({ "label": 5 }),
    ] {
        let error = change(&daemon, wrong).expect_err("refused");
        assert_eq!(error.code, ErrorCode::BadArgs);
    }

    // The CLI shows it and takes it.
    let out = daemon.run_cli(&["devices"]);
    let out = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(out.starts_with(&format!("Studio  {id}  paired")), "{out}");
    for name in ["studio", "laptop-4711"] {
        assert!(daemon.run_cli(&["ping", name]).status.success(), "{name}");
    }

    // The link ends with the daemon, and it says when that was.
    let before = packet::now_secs();
    assert_eq!(
        daemon.find_device(&id).expect("device")["lastSeen"],
        json!(null)
    );
    daemon.stop();
    drop(peer);
    let daemon = DaemonGuard::start_in(
        std::mem::replace(&mut daemon.tmp, DaemonGuard::new_temp()),
        DaemonOptions::default(),
    );
    let entry = daemon.find_device(&id).expect("device");
    assert_eq!(
        (&entry["label"], &entry["colour"]),
        (&json!("Studio"), &json!("plum"))
    );
    let since = |field: &str| packet::now_secs() - entry[field].as_i64().expect("a time");
    assert!(
        (0..60).contains(&since("pairedAt")) && since("lastSeen") <= packet::now_secs() - before
    );

    let entry = change(&daemon, json!({ "label": "" })).expect("saved");
    assert_eq!(
        (&entry["label"], &entry["colour"]),
        (&json!(null), &json!("plum"))
    );
    break_trust(&daemon);
    let error = change(&daemon, json!({ "label": "New" })).expect_err("refused");
    assert_eq!(error.why.as_deref(), Some("not_saved"));
    assert_eq!(
        daemon.find_device(&id).expect("device")["label"],
        json!(null)
    );
    let error = call(
        &daemon,
        "device",
        json!({ "id": "d".repeat(32), "label": "x" }),
    );
    assert_eq!(error.expect_err("unknown").code, ErrorCode::NotFound);
}

#[test]
fn it_is_saved_when_a_device_goes() {
    let mut daemon = DaemonGuard::start(DaemonOptions::default());
    let ids = ["c", "d", "e"].map(|c| c.repeat(32));
    let peers = ids
        .each_ref()
        .map(|id| RawLinkPeer::connect_and_pair(&daemon, id, "Laptop"));
    let out = daemon.run_cli(&["unpair", &ids[1]]);
    assert!(out.status.success());
    // Somebody ends the trust by hand: the file must not come back.
    std::fs::remove_file(daemon.trusted_path(&ids[2])).expect("remove");
    drop(peers);
    wait_until("the time", || {
        let device = daemon.find_device(&ids[0]).expect("the device");
        device["lastSeen"].as_i64().is_some_and(|at| at > 0)
    });
    // Unpaired: nothing of it is kept.
    wait_until("it is gone", || daemon.find_device(&ids[1]).is_none());
    assert!(!daemon.trusted_path(&ids[1]).exists());
    wait_until("its link ended", || {
        daemon.find_device(&ids[2]).expect("the device")["connected"] == json!(false)
    });
    daemon.stop();
    assert!(!daemon.trusted_path(&ids[2]).exists());
    let saved = std::fs::read_to_string(daemon.trusted_path(&ids[0])).expect("read");
    assert!(saved.contains("lastSeen"), "{saved}");
}

/// One type of a feature is enough: a phone does not know all of ours.
#[cfg(feature = "files")]
#[test]
fn a_device_shows_what_the_other_side_allows() {
    let daemon = DaemonGuard::start(DaemonOptions::default());
    let id = "c".repeat(32);
    let connect = |incoming: &[&'static str], outgoing: &[&'static str]| {
        let mut lists = common::capabilities();
        lists.incoming = incoming.to_vec();
        lists.outgoing = outgoing.to_vec();
        let peer = RawLinkPeer::connect_and_pair_as(&daemon, &id, "Phone", lists);
        let entry = daemon.find_device(&id).expect("the device");
        let _ = daemon.run_cli(&["unpair", &id]);
        drop(peer);
        wait_until("it is gone", || daemon.find_device(&id).is_none());
        entry["theyAllow"].clone()
    };
    let share = "kdeconnect.share.request";
    assert_eq!(connect(&[share], &[]), json!(["files-send"]));
    assert_eq!(connect(&[], &[share]), json!(["files-receive"]));
    assert_eq!(connect(&["kdeconnect.ping"], &["of.the.future"]), json!([]));
}

/// The whole map or nothing of it.
#[cfg(all(feature = "kvm", target_os = "linux"))]
#[test]
fn the_places_change_together_or_not_at_all() {
    let tmp = DaemonGuard::new_temp();
    let ids = ["a", "b", "c", "d"].map(|c| c.repeat(32));
    for (id, kind) in ids.iter().zip(["desktop", "laptop", "phone", "tablet"]) {
        write_trusted(&tmp.path().join("data"), id, kind, Some(json!([])));
    }
    let daemon = DaemonGuard::start_in(tmp, DaemonOptions::default());
    let place = |places: Value| call(&daemon, "kvm", json!({ "places": places }));
    let now = || call(&daemon, "kvm", json!({})).expect("kvm")["neighbours"].clone();
    let [one, two, phone, tablet] = &ids;

    let map = json!({ "left": one, "right": two });
    assert_eq!(place(map.clone()).expect("placed")["neighbours"], map);
    let moved = json!({ "top": one, "right": two });
    place(moved.clone()).expect("moved");
    let unknown = "e".repeat(32);
    for wrong in [
        json!({ "left": one, "right": unknown }),
        json!({ "left": one, "right": one }),
        json!({ "left": one, "right": phone }),
        json!({ "left": one, "right": tablet }),
        json!({ "left": one, "middle": two }),
        json!({ "left": one, "right": 5 }),
        json!([one, two]),
        json!(null),
    ] {
        place(wrong.clone()).expect_err(&wrong.to_string());
        assert_eq!(now(), moved, "{wrong}");
    }
    // One that is no longer paired stays where it is while another one moves, and goes nowhere else.
    assert!(daemon.run_cli(&["unpair", two]).status.success());
    let moved = json!({ "left": one, "right": two });
    assert_eq!(place(moved.clone()).expect("moved")["neighbours"], moved);
    place(json!({ "left": one, "top": two })).expect_err("not paired");
    let args = json!({ "places": {}, "unplace": one });
    call(&daemon, "kvm", args).expect_err("two changes at once");
    assert_eq!(now(), moved);
    assert_eq!(place(json!({})).expect("empty")["neighbours"], json!({}));
    let saved = std::fs::read_to_string(daemon.config_dir.join("config.json")).expect("read");
    assert!(!saved.contains(one), "{saved}");
}
