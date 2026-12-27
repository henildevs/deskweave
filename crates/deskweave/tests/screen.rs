// SPDX-License-Identifier: GPL-3.0-only
//! To see the other screen, with the whole service and a made-up device. The parts are tested in `src/screen/tests.rs`.

#![cfg(all(feature = "screen", target_os = "linux"))]

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::thread;
use std::time::Duration;

use common::peer::RawLinkPeer;
use common::put_program::put_program;
use common::watcher::Watcher;
use common::{DAEMON_BIN, DaemonGuard, DaemonOptions, wait_until};
use deskweave::packet::{Packet, TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW};
use deskweave_core::screen_line::WORDS;
use serde_json::{Map, Value, json};

const ID: &str = "abcdefabcdefabcdefabcdefabcdefab";
const RIGHTS: &[&str] = &["screen-look", "screen-show"];

/// A daemon with an app next to it that notes each start.
fn with_app() -> DaemonGuard {
    let tmp = DaemonGuard::new_temp();
    let program = tmp.path().join("deskweaved");
    put_program(&program, fs::read(DAEMON_BIN).expect("read"));
    let script = "#!/bin/sh\necho start >> \"$0.log\"\n";
    put_program(&tmp.path().join("deskweave-ui"), script);
    let options = DaemonOptions {
        program: Some(program),
        allow: RIGHTS,
        ..DaemonOptions::default()
    };
    DaemonGuard::start_in(tmp, options)
}

fn look(number: u64, what: &str, more: Value) -> Packet {
    let mut body = json!({ "do": what, "number": number });
    let more = more.as_object().expect("an object").clone();
    body.as_object_mut().expect("an object").extend(more);
    let Value::Object(body) = body else {
        unreachable!()
    };
    Packet::new(TYPE_SCREEN_LOOK, body)
}

fn asks(peer: &RawLinkPeer, number: u64) {
    peer.send(&look(number, "ask", json!({ "version": 1 })));
}

/// What the device heard about screens, without the numbers.
fn heard(peer: &RawLinkPeer) -> Vec<String> {
    let packets = peer.packets.lock().expect("packets");
    let about = packets.iter().filter(|p| p.packet_type == TYPE_SCREEN_SHOW);
    let words = about.map(|p| {
        let why = p.body_str("why").map(|why| format!(" {why}"));
        p.body_str("do").unwrap_or("?").to_owned() + &why.unwrap_or_default()
    });
    words.collect()
}

fn screen(daemon: &DaemonGuard, args: Value) -> Result<Value, String> {
    let answer = daemon.ipc_call("screen", args);
    let why = |error: deskweave_core::ipc::ErrorBody| error.why.unwrap_or(error.message);
    answer
        .result
        .ok_or_else(|| answer.error.map(why).expect("an error"))
}

fn status(daemon: &DaemonGuard) -> Value {
    screen(daemon, json!({})).expect("the status")
}

/// The question stands, and somebody has read it.
fn reads(daemon: &DaemonGuard, number: u64) {
    wait_until("the question", || {
        status(daemon)["now"]["stage"] == "question"
    });
    screen(daemon, json!({ "do": "shown", "number": number })).expect("shown");
    thread::sleep(Duration::from_millis(600));
}

#[test]
fn the_question_opens_the_app_and_a_yes_has_nothing_to_show_yet() {
    let daemon = with_app();
    let peer = RawLinkPeer::connect_and_pair(&daemon, ID, "Laptop");
    let log = daemon.tmp.path().join("deskweave-ui.log");
    let starts = || fs::read_to_string(&log).unwrap_or_default().lines().count();
    asks(&peer, 1);
    wait_until("the app", || starts() == 1);
    wait_until("asking", || heard(&peer) == ["asking"]);
    let now = &status(&daemon)["now"];
    let expected = json!({ "device": ID, "leaveOpen": true, "number": 1, "shows": true, "since": null, "stage": "question" });
    assert_eq!(*now, expected);

    let app = Watcher::start(&daemon, json!({ "window": true }));
    let mut app = app.expect("watch");
    let once = json!({ "do": "once", "number": 1 });
    assert_eq!(screen(&daemon, once.clone()), Err("too_early".to_owned()));
    reads(&daemon, 1);
    screen(&daemon, once).expect("a yes");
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
    assert_eq!(starts(), 1);
    reads(&daemon, 2);
    let always = screen(&daemon, json!({ "do": "always", "number": 2 }));
    assert_eq!(always.expect("a yes").get("warning"), None);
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
    let always = json!({ "do": "always", "number": 1 });
    assert_eq!(
        screen(&daemon, always),
        Err("over".to_owned()),
        "nobody has asked"
    );
    let made_up = screen(&daemon, json!({ "do": "allow", "id": ID }));
    assert!(made_up.expect_err("unknown").contains("unknown variant"));
}

#[test]
fn it_asks_only_with_the_right_and_whole_words() {
    let daemon = with_app();
    let mut peer = RawLinkPeer::connect_and_pair(&daemon, ID, "Laptop");
    let word = json!({ "width": 1, "height": 1, "dots": "8A==" });
    let words: Map<String, Value> = WORDS
        .map(|w| (w.to_owned(), word.clone()))
        .into_iter()
        .collect();
    let ask = |scale: f64, words: &Value| json!({ "do": "ask", "id": ID, "scale": scale, "words": words });
    let words = json!(words);
    for bad in [
        ask(0.0, &words),
        ask(1.0, &json!({})),
        ask(1.0, &json!({ "name": word })),
    ] {
        assert_eq!(
            screen(&daemon, bad),
            Err("these words cannot be shown".to_owned())
        );
    }
    let status = screen(&daemon, ask(1.0, &words)).expect("asks");
    assert_eq!(status["now"]["stage"], "asked");
    let is_asked = || {
        let packets = peer.packets.lock().expect("packets");
        packets
            .iter()
            .any(|p| p.packet_type == TYPE_SCREEN_LOOK && p.body_str("do") == Some("ask"))
    };
    wait_until("the question", is_asked);
    screen(&daemon, json!({ "do": "stop", "number": 1 })).expect("closed");

    peer.choose(&daemon, "deny", &["screen-show"]);
    assert_eq!(
        screen(&daemon, ask(1.0, &words)),
        Err("not_allowed".to_owned())
    );
    peer.choose(&daemon, "deny", &["screen-look"]);
    asks(&peer, 9);
    thread::sleep(Duration::from_millis(300));
    assert_eq!(
        (heard(&peer), &crate::status(&daemon)["now"]),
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
        serde_json::from_str::<Value>(&text).expect("JSON")["alwaysSees"] == true
    };
    // By hand, as an answer comes only after a question.
    let allow = |daemon: &mut DaemonGuard| {
        daemon.stop();
        let path = daemon.trusted_path(ID);
        let mut record: Value =
            serde_json::from_str(&fs::read_to_string(&path).expect("read")).expect("JSON");
        record["alwaysSees"] = json!(true);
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
