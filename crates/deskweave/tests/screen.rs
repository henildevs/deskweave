// SPDX-License-Identifier: GPL-3.0-only
//! To see the other screen, with the whole service and a made-up device. The parts are tested in `src/screen/tests.rs`.

#![cfg(all(feature = "screen", target_os = "linux"))]

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::thread;
use std::time::Duration;

use common::looks::{self, answers, asks, heard, hears, is_seen, look, screen, status};
use common::peer::RawLinkPeer;
use common::put_program::put_program;
use common::watcher::Watcher;
use common::{DAEMON_BIN, DaemonGuard, DaemonOptions, wait_until};
use deskweave::packet::{Packet, TYPE_SCREEN_LOOK, now_secs};
use serde_json::{Value, json};

const ID: &str = "abcdefabcdefabcdefabcdefabcdefab";
const OTHER: &str = "bcdefabcdefabcdefabcdefabcdefabc";
const RIGHTS: &[&str] = &["screen-look", "screen-show"];

/// A daemon with an app next to it that notes each start.
fn with_app() -> DaemonGuard {
    with(false)
}

/// And with a program that has a picture.
fn with(media: bool) -> DaemonGuard {
    let tmp = DaemonGuard::new_temp();
    let program = tmp.path().join("deskweaved");
    put_program(&program, fs::read(DAEMON_BIN).expect("read"));
    let script = "#!/bin/sh\necho start >> \"$0.log\"\n";
    put_program(&tmp.path().join("deskweave-ui"), script);
    let env = media.then(|| looks::media(tmp.path()));
    let options = DaemonOptions {
        program: Some(program),
        allow: RIGHTS,
        env: env.into_iter().collect(),
        ..DaemonOptions::default()
    };
    DaemonGuard::start_in(tmp, options)
}

/// How often the app was opened.
fn starts(daemon: &DaemonGuard) -> usize {
    let log = daemon.tmp.path().join("deskweave-ui.log");
    fs::read_to_string(log).unwrap_or_default().lines().count()
}

fn app(daemon: &DaemonGuard) -> Watcher {
    Watcher::start(daemon, json!({ "window": true })).expect("watch")
}

#[test]
fn the_question_opens_the_app_and_a_yes_has_nothing_to_show_yet() {
    let daemon = with_app();
    let peer = RawLinkPeer::connect_and_pair(&daemon, ID, "Laptop");
    asks(&peer, 1);
    wait_until("the app", || starts(&daemon) == 1);
    wait_until("asking", || heard(&peer) == ["asking"]);
    let now = &status(&daemon)["now"];
    let expected = json!({ "device": ID, "leaveOpen": true, "number": 1, "shows": true, "seen": false, "since": null, "stage": "question" });
    assert_eq!(*now, expected);

    let mut app = app(&daemon);
    let once = json!({ "do": "once", "id": ID, "number": 1 });
    assert_eq!(screen(&daemon, once), Err("too_early".to_owned()));
    // The number alone is not enough: the other computer chooses it.
    for what in ["shown", "once", "always", "no", "stop", "close"] {
        let without = screen(&daemon, json!({ "do": what, "number": 1 }));
        assert_eq!(without, Err("missing or invalid 'id'".to_owned()), "{what}");
    }
    answers(&daemon, ID, 1, "once");
    // There is no program yet that takes a picture.
    wait_until("the end", || {
        heard(&peer) == ["asking", "no nothing_to_show"]
    });
    app.hears("screen");
    let status = status(&daemon);
    assert_eq!(
        (&status["now"], &status["last"]["why"]),
        (&Value::Null, &json!("nothing_to_show"))
    );

    // The next one brings the open app to the front.
    asks(&peer, 2);
    let front = json!({ "front": true });
    wait_until("it is called", || app.line().as_ref() == Some(&front));
    assert_eq!(starts(&daemon), 1);
    assert_eq!(answers(&daemon, ID, 2, "always").get("warning"), None);
    let device = || daemon.find_device(ID).expect("listed");
    assert_eq!(device()["screenAlways"], true);
    // It counts without a question, and only until somebody takes it away.
    asks(&peer, 3);
    wait_until("no question", || heard(&peer).len() == 6);
    screen(&daemon, json!({ "do": "forget", "id": ID })).expect("forgotten");
    assert_eq!(device().get("screenAlways"), None);
}

#[test]
fn a_command_of_the_user_neither_answers_nor_sets_always() {
    let help = std::process::Command::new(env!("CARGO_BIN_EXE_deskweave"))
        .arg("--help")
        .output();
    let help = String::from_utf8(help.expect("run").stdout).expect("text");
    assert!(!help.contains("always") && !help.contains("Once"), "{help}");
    let daemon = with_app();
    let _peer = RawLinkPeer::connect_and_pair(&daemon, ID, "Laptop");
    let always = json!({ "do": "always", "id": ID, "number": 1 });
    assert_eq!(
        screen(&daemon, always),
        Err("over".to_owned()),
        "nobody has asked"
    );
    let made_up = screen(&daemon, json!({ "do": "allow", "id": ID }));
    assert_eq!(made_up, Err("missing or invalid 'do'".to_owned()));
}

#[test]
fn it_asks_only_with_the_right_and_words_that_fit() {
    let daemon = with_app();
    let mut peer = RawLinkPeer::connect_and_pair(&daemon, ID, "Laptop");
    let ask = |scale: f64, words: &Value| json!({ "do": "ask", "id": ID, "scale": scale, "words": words });
    let words = json!({ "name": "a picture" });
    let long = json!({ "name": "A".repeat(1_045_000) });
    for bad in [ask(0.0, &words), ask(1.0, &long)] {
        assert_eq!(
            screen(&daemon, bad),
            Err("these words cannot be shown".to_owned())
        );
    }
    let mut grey = ask(1.0, &words);
    grey["dark"] = json!("grey");
    let refused = Err("missing or invalid 'dark'".to_owned());
    assert_eq!(screen(&daemon, grey), refused);
    let status = screen(&daemon, ask(1.0, &words)).expect("asks");
    assert_eq!(status["now"]["stage"], "asked");
    let is_asked = || {
        let packets = peer.packets.lock().expect("packets");
        packets
            .iter()
            .any(|p| p.packet_type == TYPE_SCREEN_LOOK && p.body_str("do") == Some("ask"))
    };
    wait_until("the question", is_asked);
    let close = json!({ "do": "close", "id": ID, "number": 1 });
    screen(&daemon, close).expect("closed");

    peer.choose(&daemon, "deny", &["screen-show"]);
    assert_eq!(
        screen(&daemon, ask(1.0, &words)),
        Err("not_allowed".to_owned())
    );
    peer.choose(&daemon, "deny", &["screen-look"]);
    asks(&peer, 9);
    thread::sleep(Duration::from_millis(300));
    assert_eq!(
        (heard(&peer), &looks::status(&daemon)["now"]),
        (vec![], &Value::Null)
    );
}

/// "Always" is gone with the right, with a pause, and with a policy that comes with the next start.
#[test]
fn always_is_forgotten_with_what_it_rests_on() {
    let mut daemon = with_app();
    let mut peer = RawLinkPeer::connect_and_pair(&daemon, ID, "Laptop");
    let saved = |daemon: &DaemonGuard| {
        let text = fs::read_to_string(daemon.trusted_path(ID)).expect("read");
        serde_json::from_str::<Value>(&text).expect("JSON")["alwaysSees"].is_string()
    };
    // By hand, as an answer comes only after a question.
    let allow = |daemon: &mut DaemonGuard| {
        daemon.stop();
        let path = daemon.trusted_path(ID);
        let mut record: Value =
            serde_json::from_str(&fs::read_to_string(&path).expect("read")).expect("JSON");
        record["alwaysSees"] = json!("a token");
        fs::write(&path, record.to_string()).expect("write");
    };
    let start = |daemon: &mut DaemonGuard, policy| {
        let program = Some(daemon.tmp.path().join("deskweaved"));
        let options = DaemonOptions {
            program,
            allow: RIGHTS,
            policy,
            ..DaemonOptions::default()
        };
        *daemon = daemon.again(options);
    };
    allow(&mut daemon);
    start(&mut daemon, None);
    assert!(saved(&daemon), "a start alone forgets nothing");
    peer.connect_again(&daemon);
    daemon
        .ipc_call("pause", json!({ "on": true }))
        .result
        .expect("paused");
    assert!(!saved(&daemon));

    daemon
        .ipc_call("pause", json!({ "on": false }))
        .result
        .expect("on");
    allow(&mut daemon);
    let folder = daemon.tmp.path().join("policy");
    fs::create_dir(&folder).expect("mkdir");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).expect("chmod");
    let policy = folder.join("policy.json");
    fs::write(&policy, json!({ "off": ["screen-look"] }).to_string()).expect("write");
    fs::set_permissions(&policy, fs::Permissions::from_mode(0o644)).expect("chmod");
    start(&mut daemon, Some(policy));
    wait_until("it is forgotten", || !saved(&daemon));
    // Locked for both: neither a question nor an answer.
    peer.connect_again(&daemon);
    asks(&peer, 1);
    thread::sleep(Duration::from_millis(300));
    assert!(heard(&peer).is_empty());
}

/// On a desktop without an icon the app is the sign, so it has to come first.
#[test]
fn always_begins_when_the_app_is_there() {
    let daemon = with(true);
    let mut peer = RawLinkPeer::connect_and_pair(&daemon, ID, "Laptop");
    asks(&peer, 1);
    let first = app(&daemon);
    answers(&daemon, ID, 1, "always");
    is_seen(&daemon, &peer, 1);
    let now = &status(&daemon)["now"];
    assert_eq!(
        (&now["seen"], &now["leaveOpen"]),
        (&json!(true), &json!(true))
    );

    // When it began is on the page of that computer, and in its file.
    let began = || daemon.find_device(ID).expect("listed")["lastLook"].as_i64();
    wait_until("the look counts", || began().is_some());
    let ago = now_secs() - began().expect("a look");
    assert!((0..60).contains(&ago), "{ago}");
    let saved = || {
        let text = fs::read_to_string(daemon.trusted_path(ID)).expect("read");
        serde_json::from_str::<Value>(&text).expect("JSON")["lastLook"].as_i64()
    };
    wait_until("it is saved", || saved() == began());

    // Who closes the sign ends the picture.
    drop(first);
    hears(&peer, "end no_sign");
    let is_gone = || wait_until("its end", || status(&daemon)["now"].is_null());
    is_gone();
    let look_for = || daemon.find_device(ID).expect("listed")["lastLookFor"].as_u64();
    assert!(look_for().is_some_and(|seconds| seconds < 60));
    let notes = || {
        daemon
            .ipc_call("devices", json!({}))
            .result
            .expect("a list")["gone"]
            .clone()
    };
    assert_eq!(notes(), json!([]));

    let before = starts(&daemon);
    asks(&peer, 2);
    wait_until("the app is opened", || starts(&daemon) == before + 1);
    hears(&peer, "asking");
    let _second = app(&daemon);
    is_seen(&daemon, &peer, 2);

    // Stop means "not now", so the next time is a question again.
    let stop = json!({ "do": "stop", "id": ID });
    assert_eq!(screen(&daemon, stop).expect("stopped").get("warning"), None);
    hears(&peer, "end stopped");
    assert_eq!(
        daemon.find_device(ID).expect("listed").get("screenAlways"),
        None
    );
    is_gone();
    asks(&peer, 3);
    hears(&peer, "no stopped");

    // It ends the pair, and that stays until somebody here has read it. The name is that of the sign.
    peer.name = "Studio".to_owned();
    peer.connect_again(&daemon);
    assert_eq!(daemon.find_device(ID).expect("listed")["name"], "Studio");
    peer.send(&Packet::pair_reject());
    wait_until("the note", || notes()[0]["lastLookFor"].is_u64());
    assert_eq!(notes()[0]["name"], "Laptop");
    let at = notes()[0]["lastLook"].as_u64().expect("a time");
    let file = daemon.trusted_path(ID).with_extension("gone");
    wait_until("it is saved", || file.exists());
    for (number, stays) in [(at + 1, true), (at, false), (at, false)] {
        let read = json!({ "do": "read", "id": ID, "number": number });
        assert_eq!(screen(&daemon, read).expect("read").get("warning"), None);
        assert_eq!((file.exists(), notes() == json!([])), (stays, !stays));
    }
}

/// Every open app hears of it, and "OK" is answered when the file is gone, or cannot go.
#[test]
fn a_note_that_was_read_is_gone_for_every_app() {
    let tmp = DaemonGuard::new_temp();
    let folder = tmp.path().join("data/trusted");
    fs::create_dir_all(&folder).expect("mkdir");
    for (id, at) in [(ID, 5), (OTHER, 6)] {
        let note = json!({ "name": "Laptop", "lastLook": at }).to_string();
        fs::write(folder.join(format!("{id}.gone")), note).expect("write");
    }
    let daemon = DaemonGuard::start_in(tmp, DaemonOptions::default());
    let notes = || {
        let all = daemon.ipc_call("devices", json!({})).result;
        all.expect("a list")["gone"]
            .as_array()
            .expect("notes")
            .len()
    };
    assert_eq!(notes(), 2);
    let file = daemon.trusted_path(ID).with_extension("gone");
    fs::remove_file(&file).expect("remove");
    fs::create_dir(&file).expect("mkdir");
    let mut other_app = app(&daemon);
    for (id, at, stays) in [(ID, 5, true), (OTHER, 6, false)] {
        other_app.lines();
        let read = json!({ "do": "read", "id": id, "number": at });
        let answer = screen(&daemon, read).expect("read");
        assert_eq!(answer.get("warning").is_some(), stays, "{answer}");
        other_app.hears("devices");
        assert_eq!(
            daemon.trusted_path(id).with_extension("gone").exists(),
            stays
        );
    }
    assert_eq!(notes(), 0);
}

/// The service waits for the program, and its end is the end of the look.
#[test]
fn a_look_has_its_end_also_if_the_service_stops() {
    let mut daemon = with(true);
    let peer = RawLinkPeer::connect_and_pair(&daemon, ID, "Laptop");
    let _app = app(&daemon);
    asks(&peer, 1);
    answers(&daemon, ID, 1, "always");
    is_seen(&daemon, &peer, 1);
    wait_until("the look counts", || {
        daemon.find_device(ID).expect("listed")["lastLook"].is_i64()
    });
    assert_eq!(daemon.stop().code(), Some(0));
    let text = fs::read_to_string(daemon.trusted_path(ID)).expect("read");
    let saved: Value = serde_json::from_str(&text).expect("JSON");
    assert!(saved["lastLookFor"].is_u64(), "{:?}", saved["lastLook"]);
}

/// Each look counts from its first picture on, also if the service is killed during it. The note has them all.
#[test]
fn every_look_is_counted() {
    let mut daemon = with(true);
    let mut peer = RawLinkPeer::connect_and_pair(&daemon, ID, "Laptop");
    // They may begin on two days.
    let many = |looks: &Value| -> u64 {
        let days = looks.as_array().into_iter().flatten();
        days.map(|day| day[1].as_u64().expect("how many")).sum()
    };
    let first_app = app(&daemon);
    asks(&peer, 1);
    answers(&daemon, ID, 1, "always");
    is_seen(&daemon, &peer, 1);
    let saved = || {
        let text = fs::read_to_string(daemon.trusted_path(ID)).expect("read");
        many(&serde_json::from_str::<Value>(&text).expect("JSON")["looks"])
    };
    wait_until("it is saved", || saved() == 1);
    daemon.crash();
    drop(first_app);

    let media = daemon.tmp.path().join("media");
    let media = media.to_str().expect("a path of letters").to_owned();
    let daemon = daemon.again(DaemonOptions {
        allow: RIGHTS,
        env: vec![("DESKWEAVE_MEDIA_PROGRAM", media)],
        ..DaemonOptions::default()
    });
    let listed = || many(&daemon.find_device(ID).expect("listed")["looks"]);
    assert_eq!(listed(), 1);
    // Two in one second are one.
    let first = daemon.find_device(ID).expect("listed")["lastLook"].as_i64();
    wait_until("the next second", || Some(now_secs()) > first);
    let _app = app(&daemon);
    peer.connect_again(&daemon);
    asks(&peer, 2);
    is_seen(&daemon, &peer, 2);
    wait_until("both count", || listed() == 2);
    peer.send(&Packet::pair_reject());
    let note = || {
        let all = daemon.ipc_call("devices", json!({})).result;
        all.expect("a list")["gone"][0].clone()
    };
    wait_until("the note", || note()["lastLookFor"].is_u64());
    assert_eq!(many(&note()["looks"]), 2);
}

/// The other side was a moment faster, and the sign was still to be seen.
#[test]
fn stop_counts_also_when_it_comes_late() {
    let daemon = with(true);
    let peer = RawLinkPeer::connect_and_pair(&daemon, ID, "Laptop");
    let _app = app(&daemon);
    asks(&peer, 1);
    answers(&daemon, ID, 1, "always");
    is_seen(&daemon, &peer, 1);
    peer.send(&look(1, json!({ "do": "end", "why": "closed" })));
    wait_until("its end", || status(&daemon)["now"].is_null());
    screen(&daemon, json!({ "do": "stop", "id": ID })).expect("stopped");
    assert_eq!(
        daemon.find_device(ID).expect("listed").get("screenAlways"),
        None
    );
    asks(&peer, 2);
    hears(&peer, "no stopped");
}

#[test]
fn closing_the_app_with_the_question_is_a_no() {
    let daemon = with_app();
    let peer = RawLinkPeer::connect_and_pair(&daemon, ID, "Laptop");
    let window = app(&daemon);
    asks(&peer, 1);
    looks::stands_at(&daemon, "question");
    let shown = json!({ "do": "shown", "id": ID, "number": 1 });
    screen(&daemon, shown).expect("shown");
    drop(window);
    hears(&peer, "no no");
}

#[test]
fn who_looks_hears_that_the_service_stops() {
    let mut daemon = with(true);
    let peer = RawLinkPeer::connect_and_pair(&daemon, ID, "Laptop");
    asks(&peer, 1);
    let _app = app(&daemon);
    answers(&daemon, ID, 1, "once");
    is_seen(&daemon, &peer, 1);
    daemon.stop();
    hears(&peer, "end stopped");
}

/// It holds until then, so it is a warning and no refusal.
#[test]
fn an_always_that_cannot_be_saved_says_so() {
    let daemon = with(true);
    let peer = RawLinkPeer::connect_and_pair(&daemon, ID, "Laptop");
    let _app = app(&daemon);
    asks(&peer, 1);
    common::break_trust(&daemon);
    let warning = answers(&daemon, ID, 1, "always")["warning"].clone();
    let warning = warning.to_string();
    assert!(warning.contains("asks again after a restart"), "{warning}");
    is_seen(&daemon, &peer, 1);
    let stop = json!({ "do": "stop", "id": ID });
    let warning = screen(&daemon, stop).expect("stopped")["warning"].to_string();
    assert!(warning.contains("on again after a restart"), "{warning}");
}
