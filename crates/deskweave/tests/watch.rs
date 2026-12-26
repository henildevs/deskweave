// SPDX-License-Identifier: GPL-3.0-only

//! Hearing of changes (`watch`), and the commands that a window needs.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::thread;

use common::peer::*;
use common::watcher::Watcher;
use common::{DaemonGuard, DaemonOptions, break_config, break_trust, wait_until};
use deskweave::colour::Colour;
use deskweave::packet::{self, Packet};
use deskweave_core::ipc::{ErrorBody, ErrorCode};
use rustls::{ClientConnection, Stream};
use serde_json::{Map, Value, json};

fn call(daemon: &DaemonGuard, cmd: &str, args: Value) -> Result<Value, ErrorBody> {
    let answer = daemon.ipc_call(cmd, args.as_object().cloned().expect("a map"));
    answer.result.ok_or_else(|| answer.error.expect("an error"))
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
    watcher.hears_only(&["devices"]);
    peer.pair(&daemon);
    watcher.lines();

    // One change, one line.
    peer.send(&Packet::ping(None));
    assert_eq!(watcher.hears_only(&["devices"]), 1);
    let ours = call(&daemon, "settings", json!({})).expect("settings")["colour"].clone();
    let name = if ours == "sky" { "leaf" } else { "sky" };
    let picked = true;
    peer.send(&Colour { name, picked }.packet());
    assert_eq!(watcher.hears_only(&["devices"]), 1);
    let args = json!({ "id": id, "label": "Studio" });
    call(&daemon, "device", args).expect("a label");
    assert_eq!(watcher.hears_only(&["devices"]), 1);
    // Asking changes nothing.
    for cmd in ["status", "devices", "features", "files", "kvm", "clipboard"] {
        let _ = daemon.ipc_call(cmd, Map::new());
    }
    assert_eq!(watcher.lines(), [json!(null); 0]);

    if cfg!(feature = "clipboard") {
        let args = json!({ "sendConcealed": true });
        call(&daemon, "clipboard", args).expect("a setting");
        watcher.hears_only(&["clipboard", "settings"]);
    }
    if cfg!(all(feature = "kvm", target_os = "linux")) {
        let args = json!({ "place": { "device": id, "edge": "left" } });
        call(&daemon, "kvm", args).expect("a place");
        watcher.hears_only(&["kvm", "settings"]);
    }
    drop(peer);
    watcher.hears("devices");
    watcher.lines();
    if cfg!(feature = "files") {
        daemon.choose("allow", &id, &["files"]);
        watcher.hears_only(&["devices", "files", "settings"]);
    }
}

#[cfg(feature = "notifications")]
#[test]
fn a_watcher_hears_of_notifications() {
    let daemon = DaemonGuard::start(DaemonOptions {
        allow: &["notifications"],
        ..DaemonOptions::default()
    });
    let peer = RawLinkPeer::connect_and_pair(&daemon, &"c".repeat(32), "Phone");
    let mut watcher = Watcher::start(&daemon, json!({})).expect("watch");
    watcher.lines();
    // Silent: no pop-up, which would be a second reason to tell.
    let body = json!({ "id": "1", "appName": "Chat", "title": "a secret", "silent": true });
    let body = body.as_object().cloned().expect("an object");
    peer.send(&Packet::new(packet::TYPE_NOTIFICATION, body));
    assert_eq!(watcher.hears_only(&["notifications"]), 1);
    let list = call(&daemon, "notifications", json!({})).expect("the list");
    let n = &list["items"][0]["n"];
    call(&daemon, "notifications", json!({ "dismiss": n })).expect("dismissed");
    watcher.hears_only(&["notifications"]);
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
    call(&daemon, "refresh", json!({})).expect("tried again");
    watcher.hears("devices");
    assert_eq!(device()["why"], json!(null));
    peer.send(&Packet::pair_request(packet::now_secs() - 4000));
    wait_until("they still differ", || device()["why"] == "clock");
    peer.send(&Packet::pair_request(packet::now_secs()));
    wait_until("a good request takes it back", || {
        device()["pair_state"] == "requested_by_peer" && device()["why"].is_null()
    });
}

/// A window waits for this answer, before their yes and after it.
#[test]
fn a_watcher_hears_their_no() {
    let daemon = DaemonGuard::start(DaemonOptions::default());
    let mut watcher = Watcher::start(&daemon, json!({})).expect("watch");
    let id = "c".repeat(32);
    let cert = make_cert_with_cn(&id);
    let peer = RawLinkPeer::connect(&daemon, &id, "Studio", common::capabilities(), cert);
    daemon.wait_for_link(&id);
    let state = || daemon.find_device(&id).expect("the device")["pair_state"].clone();
    for said_yes in [false, true] {
        call(&daemon, "pair", json!({ "id": id, "confirm": true })).expect("asked");
        if said_yes {
            peer.send(&Packet::pair_accept());
            wait_until("their yes", || state() == "accepted_by_peer");
        }
        watcher.lines();
        peer.send(&Packet::pair_reject());
        watcher.hears("devices");
        assert_eq!(state(), "not_paired");
    }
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
        if !["waiting", "running"]
            .iter()
            .any(|state| batch["state"] == *state)
        {
            let how = ["state", "why", "files", "filesDone"].map(|key| &batch[key]);
            let [failed, incomplete] = ["failed", "incomplete"].map(|word| json!(word));
            assert_eq!(how, [&failed, &incomplete, &json!(2), &json!(1)]);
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

    // Something takes the call and never says who it is: the answer comes all the same.
    let silent = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
    let address = silent.local_addr().expect("address").to_string();
    let takes_the_call = thread::spawn(move || {
        let (mut tcp, _) = silent.accept().expect("accept");
        let mut identity = String::new();
        let mut reader = BufReader::with_capacity(1, &tcp);
        reader.read_line(&mut identity).expect("who calls");
        let (cert, key) = make_cert_with_cn(&"c".repeat(32));
        let name = "daemon".try_into().expect("a name");
        let config = raw_client_cfg(matching_ck(cert, key));
        let mut tls = ClientConnection::new(config, name).expect("TLS");
        Stream::new(&mut tls, &mut tcp).flush().expect("flush");
        assert!(!tls.is_handshaking());
        (tls, tcp)
    });
    let out = a.run_cli(&["connect", &address]);
    takes_the_call.join().expect("a call with TLS");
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
    assert_eq!(connect(&[share], &[]), json!(["files-send", "files-drag"]));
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
    // One that is no longer paired is at no edge, and another one can go there.
    assert!(daemon.run_cli(&["unpair", two]).status.success());
    assert_eq!(now(), json!({ "top": one }));
    place(json!({ "left": one, "right": two })).expect_err("not paired");
    let moved = json!({ "right": one });
    assert_eq!(place(moved.clone()).expect("moved")["neighbours"], moved);
    let args = json!({ "places": {}, "unplace": one });
    call(&daemon, "kvm", args).expect_err("two changes at once");
    assert_eq!(now(), moved);
    assert_eq!(place(json!({})).expect("empty")["neighbours"], json!({}));
    let saved = std::fs::read_to_string(daemon.config_dir.join("config.json")).expect("read");
    assert!(!saved.contains(one), "{saved}");
}

#[cfg(feature = "kvm")]
#[test]
fn control_and_command_change_places_and_stay_so() {
    let mut daemon = DaemonGuard::start(DaemonOptions::default());
    let set = |daemon: &DaemonGuard, args: Value| call(daemon, "kvm", args);
    assert_eq!(set(&daemon, json!({})).expect("kvm")["swapControl"], false);
    set(&daemon, json!({ "swapControl": "on" })).expect_err("no switch");
    let out = daemon.run_cli(&["kvm", "swap-control", "on"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && text.contains("change places"),
        "{text}"
    );
    daemon.stop();
    let tmp = std::mem::replace(&mut daemon.tmp, DaemonGuard::new_temp());
    let daemon = DaemonGuard::start_in(tmp, as_it_was());
    assert_eq!(set(&daemon, json!({})).expect("kvm")["swapControl"], true);
    assert!(
        daemon
            .run_cli(&["kvm", "swap-control", "off"])
            .status
            .success()
    );
    assert_eq!(set(&daemon, json!({})).expect("kvm")["swapControl"], false);
}

/// For a start that keeps `config.json`.
fn as_it_was() -> DaemonOptions {
    DaemonOptions {
        mdns: true,
        ..DaemonOptions::default()
    }
}

#[test]
fn the_settings_of_this_computer() {
    let mut daemon = DaemonGuard::start(DaemonOptions {
        device_name: Some("Desk".to_owned()),
        ..DaemonOptions::default()
    });
    let set = |daemon: &DaemonGuard, args: Value| call(daemon, "settings", args);
    let mut first = json!({
        "name": "Desk", "look": "system", "folder": "", "paused": false,
        "startAtLogin": false, "colour": Colour::first(&daemon.device_id).name,
    });
    // Only where there is an icon.
    if cfg!(feature = "icon") {
        first["icon"] = json!(false);
        if !cfg!(target_os = "macos") {
            first["arrivals"] = json!(true);
        }
    }
    assert_eq!(set(&daemon, json!({})), Ok(first.clone()));
    for wrong in [
        json!({ "name": "" }),
        json!({ "name": "x".repeat(33) }),
        json!({ "name": "My; rm" }),
        json!({ "name": "a\u{202e}b" }),
        json!({ "name": 5 }),
        json!({ "look": "pink" }),
        json!({ "folder": "relative" }),
        json!({ "paused": true }),
        json!({ "name": "A", "look": "dark" }),
    ] {
        let error = set(&daemon, wrong.clone()).expect_err(&wrong.to_string());
        assert_eq!(error.code, ErrorCode::BadArgs);
        // The window has words for a name that somebody typed.
        let is_name = !wrong["name"].is_null() && wrong["look"].is_null();
        assert_eq!(
            error.why.as_deref(),
            is_name.then_some("bad_name"),
            "{wrong}"
        );
    }
    assert_eq!(set(&daemon, json!({})), Ok(first.clone()));

    let mut watcher = Watcher::start(&daemon, json!({})).expect("watch");
    set(&daemon, json!({ "look": "dark" })).expect("saved");
    watcher.hears_only(&["settings"]);
    set(&daemon, json!({ "startAtLogin": false })).expect("off");
    watcher.hears_only(&["settings"]);
    let settings = set(&daemon, json!({ "name": "  Küche 2 " })).expect("saved");
    assert_eq!(settings["name"], "Desk", "until the next start");
    assert_eq!(
        (&settings["newName"], &settings["look"]),
        (&json!("Küche 2"), &json!("dark"))
    );
    #[cfg(feature = "files")]
    {
        let folder = daemon.tmp.path().join("here");
        let missing = set(&daemon, json!({ "folder": folder })).expect_err("missing");
        assert_eq!(missing.why.as_deref(), Some("folder_missing"));
        std::fs::create_dir(&folder).expect("mkdir");
        let settings = set(&daemon, json!({ "folder": folder })).expect("saved");
        assert_eq!(settings["folder"], json!(folder));
        set(&daemon, json!({ "folder": "" })).expect("Downloads again");
    }

    daemon.stop();
    let tmp = std::mem::replace(&mut daemon.tmp, DaemonGuard::new_temp());
    let daemon = DaemonGuard::start_in(tmp, as_it_was());
    let mut expected = json!({
        "name": "Küche 2", "look": "dark", "folder": "", "paused": false,
        "startAtLogin": false, "colour": first["colour"],
    });
    if cfg!(feature = "icon") {
        expected["icon"] = json!(false);
        if !cfg!(target_os = "macos") {
            expected["arrivals"] = json!(true);
        }
    }
    assert_eq!(set(&daemon, json!({})), Ok(expected.clone()));
    break_config(&daemon);
    let error = set(&daemon, json!({ "look": "light" })).expect_err("not saved");
    assert_eq!(error.why.as_deref(), Some("not_saved"));
    assert_eq!(set(&daemon, json!({})), Ok(expected));
}

/// The packet types that the daemon said it takes and sends on this link.
#[cfg(all(
    feature = "files",
    feature = "clipboard",
    feature = "kvm",
    feature = "notifications"
))]
fn lists(peer: &RawLinkPeer) -> [Vec<String>; 2] {
    ["incomingCapabilities", "outgoingCapabilities"].map(|field| {
        let list = peer.listed.body[field].as_array().expect("a list").iter();
        list.map(|t| t.as_str().expect("a type").to_owned())
            .collect()
    })
}

#[cfg(all(
    feature = "files",
    feature = "clipboard",
    feature = "kvm",
    feature = "notifications"
))]
#[test]
fn a_pause_wins_over_everything_and_forgets_nothing() {
    let only_ping = [
        ["kdeconnect.ping", "deskweave.colour"]
            .map(str::to_owned)
            .to_vec(),
        ["kdeconnect.ping", "deskweave.colour"]
            .map(str::to_owned)
            .to_vec(),
    ];
    let mut daemon = DaemonGuard::start(DaemonOptions {
        allow: &["files", "clipboard", "be-controlled", "notifications"],
        ..DaemonOptions::default()
    });
    let ids = ["c", "d"].map(|c| c.repeat(32));
    let connect = |id: &String| RawLinkPeer::connect_and_pair(&daemon, id, "Laptop");
    let mut peers = ids.each_ref().map(connect);
    let chosen = lists(&peers[0]);
    assert_ne!(chosen, only_ping);
    if cfg!(target_os = "linux") {
        let args = json!({ "places": { "left": ids[0] } });
        call(&daemon, "kvm", args).expect("placed");
    }
    let state = |daemon: &DaemonGuard| {
        let device = daemon.find_device(&ids[0]).expect("the device");
        device["features"]["files-send"].clone()
    };
    let is_paused = |daemon: &DaemonGuard| {
        let answers = ["status", "settings", "devices"];
        let answers = answers.map(|cmd| call(daemon, cmd, json!({})).expect(cmd)["paused"].clone());
        assert!(answers.iter().all(|a| *a == answers[0]), "{answers:?}");
        answers[0] == true
    };
    let clipboard = || call(&daemon, "clipboard", json!({})).expect("clipboard")["sync"].clone();
    assert_eq!((state(&daemon), clipboard()), (json!("on"), json!(true)));

    let out = daemon.run_cli(&["pause", "on"]);
    assert!(out.status.success(), "{out:?}");
    assert!(is_paused(&daemon));
    let is_connected = |id: &String| daemon.find_device(id).expect("device")["connected"] == true;
    assert!(
        !ids.iter().any(is_connected),
        "each link ends before the answer"
    );
    wait_until("every link ends", || {
        peers.iter().all(RawLinkPeer::is_closed)
    });
    assert_eq!(
        (state(&daemon), clipboard()),
        (json!("paused"), json!(false))
    );
    let features = call(&daemon, "features", json!({})).expect("features");
    for entry in features["features"].as_array().expect("a list") {
        assert_eq!(entry["devices"], json!([]), "{entry}");
        assert_ne!(entry["state"], "on", "{entry}");
    }

    // They come back with only ping and the colour, and nothing else passes.
    for peer in &mut peers {
        peer.connect_again(&daemon);
        assert_eq!(lists(peer), only_ping);
    }
    let mut text = Packet::ping(None);
    text.packet_type = packet::TYPE_SHARE.to_owned();
    text.body = Map::from_iter([("text".to_owned(), json!("a text"))]);
    peers[0].send(&text);
    let pings = || daemon.find_device(&ids[0]).expect("the device")["pings_received"].clone();
    let before = pings();
    peers[0].send(&Packet::ping(None));
    wait_until("the ping after it", || pings() != before);
    let files = call(&daemon, "files", json!({})).expect("files");
    assert_eq!(files["transfers"], json!([]));
    let send = json!({ "id": ids[0], "urls": ["https://example.org/"] });
    let refused = call(&daemon, "send", send.clone()).expect_err("refused");
    assert_eq!(refused.why.as_deref(), Some("paused"));

    // `allow` is saved, and does not get through.
    daemon.choose("deny", &ids[0], &["clipboard"]);
    let args = json!({ "id": ids[0], "features": ["clipboard"] });
    let allowed = call(&daemon, "allow", args).expect("saved");
    assert_eq!(allowed["warningWhy"], "paused");
    assert_eq!(allowed["features"]["clipboard"], "paused");
    assert!(
        daemon
            .saved_choice(&ids[0])
            .to_string()
            .contains("\"clipboard\"")
    );
    assert!(!peers[0].is_closed(), "it has the same lists");
    assert_eq!(clipboard(), json!(false));

    // After it, each device has what it had. Not at once: what still waits from the changes before
    // would also end the links.
    thread::sleep(std::time::Duration::from_millis(1300));
    assert!(daemon.run_cli(&["pause", "off"]).status.success());
    wait_until("the links end for the new lists", || {
        peers.iter().all(RawLinkPeer::is_closed)
    });
    for peer in &mut peers {
        peer.connect_again(&daemon);
        assert_eq!(lists(peer), chosen);
    }
    assert!(daemon.run_cli(&["pause", "on"]).status.success());

    daemon.stop();
    drop(peers);
    let tmp = std::mem::replace(&mut daemon.tmp, DaemonGuard::new_temp());
    let daemon = DaemonGuard::start_in(tmp, as_it_was());
    assert!(is_paused(&daemon), "also after a restart");
    let out = daemon.run_cli(&["status"]);
    let out = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(out.contains("everything is off for now"), "{out}");
    let out = daemon.run_cli(&["devices"]);
    let out = String::from_utf8_lossy(&out.stdout).into_owned();
    let expected = [
        "everything is off for now",
        "may: clipboard, files, be-controlled, notifications\n",
    ];
    assert!(expected.iter().all(|part| out.contains(part)), "{out}");

    let out = daemon.run_cli(&["pause", "off"]);
    assert!(out.status.success(), "{out:?}");
    assert!(!is_paused(&daemon));
    assert_eq!(state(&daemon), "on");
    let clipboard = call(&daemon, "clipboard", json!({})).expect("clipboard");
    assert_eq!(clipboard["sync"], true);
    if cfg!(target_os = "linux") {
        let kvm = call(&daemon, "kvm", json!({})).expect("kvm works after a start in a pause");
        assert_eq!(kvm["neighbours"], json!({ "left": ids[0] }));
    }
    let refused = call(&daemon, "send", send).expect_err("refused");
    assert_eq!(refused.code, ErrorCode::NotConnected, "sending works again");

    // Off always works, on again only if it is saved.
    break_config(&daemon);
    let paused = call(&daemon, "pause", json!({ "on": true })).expect("paused");
    assert_eq!(paused["warningWhy"], "not_saved");
    assert!(is_paused(&daemon));
    let refused = call(&daemon, "pause", json!({ "on": false })).expect_err("refused");
    assert_eq!(refused.why.as_deref(), Some("not_saved"));
    assert!(is_paused(&daemon));
    assert_eq!(state(&daemon), "paused");
}

/// Somebody sits there when the app opens. A device that is not here is called then, but not each time.
#[test]
fn who_is_missing_is_called_when_the_app_opens() {
    let tmp = DaemonGuard::new_temp();
    common::save_phone(&tmp, Ipv4Addr::LOCALHOST);
    let phone = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("listen");
    phone.set_nonblocking(true).expect("nonblocking");
    let options = DaemonOptions {
        discovery_targets: phone.local_addr().expect("address").to_string(),
        ..DaemonOptions::default()
    };
    let daemon = DaemonGuard::start_in(tmp, options);
    let calls = |within| {
        let until = std::time::Instant::now() + within;
        let mut calls = 0;
        while std::time::Instant::now() < until {
            calls += usize::from(phone.accept().is_ok());
            thread::sleep(std::time::Duration::from_millis(20));
        }
        calls
    };
    let second = std::time::Duration::from_secs(1);
    assert_eq!(calls(2 * second), 0, "nobody is there");
    for _ in 0..10 {
        drop(Watcher::start(&daemon, json!({})).expect("watch"));
    }
    assert_eq!(calls(3 * second), 1);
}

#[cfg(feature = "files")]
#[test]
fn a_missing_device_is_called_when_a_file_is_to_go_to_it() {
    let tmp = DaemonGuard::new_temp();
    let file = tmp.path().join("a.txt");
    std::fs::write(&file, "a").expect("write");
    let id = common::save_device(
        &tmp,
        "laptop",
        &[deskweave::features::FILES_SEND],
        Ipv4Addr::LOCALHOST,
    );
    let there = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("listen");
    there.set_nonblocking(true).expect("nonblocking");
    let options = DaemonOptions {
        discovery_targets: there.local_addr().expect("address").to_string(),
        ..DaemonOptions::default()
    };
    let daemon = DaemonGuard::start_in(tmp, options);
    thread::sleep(std::time::Duration::from_secs(1));
    assert!(there.accept().is_err(), "nobody asked for it yet");
    let answer = daemon.run_cli(&["send", &id, file.to_str().expect("path")]);
    let said = String::from_utf8_lossy(&answer.stderr);
    assert!(said.contains("not connected"), "{said}");
    wait_until("a call", || there.accept().is_ok());
}
