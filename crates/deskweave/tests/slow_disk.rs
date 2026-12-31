// SPDX-License-Identifier: GPL-3.0-only

//! A disk that needs long for each file. The daemon has one thread, so nothing on it may wait for that.

mod common;

use std::fs;
#[cfg(feature = "screen")]
use std::io::{BufRead, BufReader, Read};
use std::time::{Duration, Instant};

use common::peer::{RawLinkPeer, write_trusted};
use common::{DaemonGuard, DaemonOptions, Gate, break_trust, wait_until};
use deskweave::colour::{COLOURS, Colour};
use serde_json::{Value, json};
use tempfile::TempDir;

const ID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
/// Of one sync. A save has two, but only one on Windows.
const SLOW: Duration = Duration::from_millis(500);
/// The quickest of several tries. It is less than 1 ms, and was at most 7 ms on a Mac that had much else to do.
const AT_ONCE: Duration = Duration::from_millis(100);

fn slow() -> DaemonOptions {
    DaemonOptions {
        env: vec![("DESKWEAVE_TEST_SYNC_MS", SLOW.as_millis().to_string())],
        ..DaemonOptions::default()
    }
}

/// The disk is slow, and one device is paired already.
fn with_a_device(may: Value) -> DaemonGuard {
    let tmp = DaemonGuard::new_temp();
    write_trusted(&tmp.path().join("data"), ID, "laptop", Some(may));
    DaemonGuard::start_in(tmp, slow())
}

fn colours(peer: &RawLinkPeer) {
    let new = |name: &&'static str| Colour { name, picked: true }.packet();
    peer.send_together(&COLOURS[1..].iter().map(new).collect::<Vec<_>>());
}

fn saved(d: &DaemonGuard, id: &str) -> Value {
    let text = fs::read_to_string(d.trusted_path(id)).expect("read");
    serde_json::from_str(&text).expect("never half a file")
}

fn call(d: &DaemonGuard, cmd: &str, args: Value) -> Value {
    let answer = d.ipc_call(cmd, args);
    answer
        .result
        .unwrap_or_else(|| panic!("{cmd}: {:?}", answer.error))
}

/// While the disk stands still, however long that takes. A busy Mac lets the daemon stand for 500 ms at times, without any
/// disk. But a wait of its own would come with each change.
#[test]
fn others_get_their_answer_while_the_disk_is_slow() {
    let (disk, mut d) = at_a_gate(DaemonOptions::default(), DaemonGuard::new_temp());
    let peer = RawLinkPeer::connect_and_pair(&d, ID, "Peer");
    // Then what pairing has written is there, too.
    call(&d, "settings", json!({ "name": "Before" }));
    let name = |n| call(&d, "settings", json!({ "name": format!("Name {n}") }));
    let label = |n| {
        call(
            &d,
            "device",
            json!({ "id": ID, "label": format!("Label {n}") }),
        )
    };
    let changes: [(&str, &(dyn Fn(usize) -> Value + Sync)); 2] =
        [("name", &name), ("label", &label)];
    for (what, change) in changes {
        let longest = (0..5).map(|n| {
            disk.close();
            std::thread::scope(|scope| {
                let change = scope.spawn(move || change(n));
                disk.wait();
                let longest = others_are_answered(&d);
                assert!(
                    !change.is_finished(),
                    "{what}: answered before it was saved"
                );
                disk.open();
                change.join().expect("saved");
                longest
            })
        });
        is_at_once(what, longest.min());
    }
    let colour = |name| peer.send(&Colour { name, picked: true }.packet());
    let has = |name| d.find_device(ID).expect("listed")["colour"] == name;
    let longest = (1..6).map(|n| {
        disk.close();
        colour(COLOURS[n]);
        disk.wait();
        let longest = others_are_answered(&d);
        disk.open();
        // Nobody waits for a colour. The next change of the user comes after it.
        name(n);
        longest
    });
    is_at_once("colour", longest.min());

    // It is there all the same, also if this is the end.
    disk.close();
    colour(COLOURS[0]);
    wait_until("the last colour", || has(COLOURS[0]));
    disk.wait();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(SLOW);
            disk.open();
        });
        assert_eq!(d.stop().code(), Some(0));
    });
    let saved = saved(&d, ID);
    assert_eq!(saved["ownColour"]["colour"], COLOURS[0]);
    assert_eq!(saved["label"], "Label 4");
}

/// At the gate only the first sync of a save stands still. Here they get their answer until all of it is over.
#[test]
fn others_get_their_answer_until_a_save_is_over() {
    // A busy Mac lets the daemon stand for half a second at times, so one sync is twice as long.
    let sync = 2 * SLOW;
    let d = DaemonGuard::start(DaemonOptions {
        env: vec![("DESKWEAVE_TEST_SYNC_MS", sync.as_millis().to_string())],
        ..DaemonOptions::default()
    });
    std::thread::scope(|scope| {
        let change = scope.spawn(|| call(&d, "settings", json!({ "name": "Slow" })));
        let mut longest = Duration::ZERO;
        while !change.is_finished() {
            longest = longest.max(others_are_answered(&d));
        }
        change.join().expect("saved");
        println!("the longest answer took {longest:?}");
        assert!(longest < sync * 9 / 10, "{longest:?}");
    });
}

#[cfg(feature = "files")]
#[test]
fn a_right_comes_when_it_is_saved_and_goes_at_once() {
    let (disk, d) = with_a_gate();
    let may = || {
        let device = d.find_device(ID).expect("listed");
        device["features"]["files-receive"] == "on"
    };
    let choose = |verb| call(&d, verb, json!({ "id": ID, "features": ["files"] }));
    std::thread::scope(|scope| {
        disk.close();
        let given = scope.spawn(|| choose("allow"));
        disk.wait();
        assert!(!may(), "it is not saved yet");
        disk.open();
        given.join().expect("allowed");
        assert!(may());

        disk.close();
        let taken = scope.spawn(|| choose("deny"));
        wait_until("it is gone before that is saved", || !may());
        assert!(!taken.is_finished(), "answered before it was saved");
        disk.open();
        taken.join().expect("taken away");
    });
    assert_eq!(d.saved_choice(ID), json!([]));
}

/// Turned off for all at once, no file keeps "Always", and whoever turns it on again waits for that: any moment could be the
/// end.
#[cfg(feature = "screen")]
#[test]
fn on_again_never_comes_before_off() {
    let ids = ["a", "b", "c"].map(|id| id.repeat(32));
    let start = || {
        let tmp = DaemonGuard::new_temp();
        for id in &ids {
            write_trusted(&tmp.path().join("data"), id, "laptop", None);
            let file = tmp.path().join("data/trusted").join(format!("{id}.json"));
            let text = fs::read_to_string(&file).expect("read");
            let mut always: Value = serde_json::from_str(&text).expect("JSON");
            always["alwaysSees"] = json!("");
            fs::write(&file, always.to_string()).expect("write");
        }
        // Less than elsewhere: the last answer comes after six files, and nobody waits longer than 5 s for one.
        let env = vec![("DESKWEAVE_TEST_SYNC_MS", "200".to_owned())];
        let options = DaemonOptions {
            env,
            ..DaemonOptions::default()
        };
        DaemonGuard::start_in(tmp, options)
    };
    let always = |d: &DaemonGuard| {
        let has = |id: &&String| !saved(d, id)["alwaysSees"].is_null();
        ids.iter().filter(has).count()
    };
    // They are asked in this order. The answer is read later.
    let turn = |d: &DaemonGuard, on: bool| d.ipc_ask("pause", json!({ "on": !on }));
    fn answer(asked: impl Read) {
        let mut line = String::new();
        let read = BufReader::new(asked).read_line(&mut line);
        assert!(line.contains("result"), "{read:?} {line}");
    }

    let d = start();
    assert_eq!(always(&d), 3);
    answer(turn(&d, false));
    assert_eq!(always(&d), 0, "off is answered");

    let d = start();
    let _off = turn(&d, false);
    wait_until("it is off", || is_paused(&d));
    answer(turn(&d, true));
    assert_eq!(always(&d), 0, "on is answered");

    // Off once more before that: the last one counts, also after the next start.
    let mut d = start();
    let _off = turn(&d, false);
    wait_until("it is off", || is_paused(&d));
    let on = turn(&d, true);
    others_are_answered(&d);
    let last = turn(&d, false);
    answer(on);
    answer(last);
    assert!(is_paused(&d));
    assert_eq!(d.stop().code(), Some(0));
    let config = fs::read_to_string(d.config_dir.join("config.json")).expect("read");
    let config: Value = serde_json::from_str(&config).expect("JSON");
    assert_eq!((&config["paused"], always(&d)), (&json!(true), 0));

    // It is on already, and somebody says so again. That one does not take the last one for itself.
    let d = start();
    let older = turn(&d, true);
    others_are_answered(&d);
    let _off = turn(&d, false);
    wait_until("it is off", || is_paused(&d));
    let last = turn(&d, true);
    others_are_answered(&d);
    answer(older);
    assert!(is_paused(&d) || always(&d) == 0, "on too early");
    answer(last);
    assert_eq!((is_paused(&d), always(&d)), (false, 0));
}

/// What still waits for the disk must not bring it back.
#[test]
fn an_ended_pairing_stays_away() {
    let mut d = DaemonGuard::start(slow());
    let peer = RawLinkPeer::connect_and_pair(&d, ID, "Peer");
    colours(&peer);
    wait_until("a colour", || {
        d.find_device(ID).expect("listed")["colour"] == COLOURS[5]
    });
    let answer = call(&d, "unpair", json!({ "id": ID }));
    assert_eq!(answer["warning"], Value::Null);
    assert!(!d.trusted_path(ID).exists());
    // It has a link all the time, so its "last seen" is new.
    assert_eq!(d.stop().code(), Some(0));
    assert!(!d.trusted_path(ID).exists());
}

/// Killed at any moment: what was answered is there, and what was not is there or not.
#[cfg(feature = "files")]
#[test]
fn after_a_crash_there_is_never_more_than_was_allowed() {
    for wait in [0, 200, 400, 600, 900] {
        let mut d = with_a_device(json!(["files-receive"]));
        call(&d, "settings", json!({ "name": "First" }));
        // Nobody waits for the answers: they may never come.
        let _asked = [
            d.ipc_ask("settings", json!({ "name": "Second" })),
            d.ipc_ask("deny", json!({ "id": ID, "features": ["files"] })),
        ];
        std::thread::sleep(Duration::from_millis(wait));
        d.crash();
        let choice = d.saved_choice(ID);
        assert!(
            choice == json!([]) || choice == json!(["files-receive"]),
            "{choice}"
        );
        let mut d = d.again(DaemonOptions::default());
        let name = call(&d, "settings", json!({}))["name"].clone();
        assert!(name == "First" || name == "Second", "{name}");
        d.stop();
    }
}

#[test]
fn a_pairing_that_cannot_be_deleted_ends_and_the_user_hears_of_it() {
    let d = with_a_device(json!(["files-receive"]));
    // Not a file, so the daemon cannot delete it.
    let file = d.trusted_path(ID);
    fs::remove_file(&file).expect("remove");
    fs::create_dir(&file).expect("a folder in its place");
    let answer = call(&d, "unpair", json!({ "id": ID }));
    assert_eq!(answer["warningWhy"], "not_saved");
    let text = answer["warning"].as_str().expect("a text");
    assert!(text.contains("may be back after a restart"), "{text}");
    let device = d.find_device(ID);
    assert!(device.is_none_or(|d| d["paired"] == false));
}

/// The disk stands still while the gate is closed.
fn at_a_gate(mut options: DaemonOptions, tmp: TempDir) -> (Gate, DaemonGuard) {
    let disk = Gate::new();
    let gate = disk.path().to_string_lossy().into_owned();
    options.env.push(("DESKWEAVE_TEST_SYNC_GATE", gate));
    (disk, DaemonGuard::start_in(tmp, options))
}

/// The same, and one device is paired already.
fn with_a_gate() -> (Gate, DaemonGuard) {
    let tmp = DaemonGuard::new_temp();
    write_trusted(&tmp.path().join("data"), ID, "laptop", Some(json!([])));
    at_a_gate(DaemonOptions::default(), tmp)
}

fn is_paused(d: &DaemonGuard) -> bool {
    call(d, "settings", json!({}))["paused"] == true
}

/// Also: what was asked before these has reached the daemon. Returns the longest time that one took.
fn others_are_answered(d: &DaemonGuard) -> Duration {
    let ask = |_| {
        let start = Instant::now();
        call(d, "status", json!({}));
        start.elapsed()
    };
    (0..5).map(ask).max().expect("five")
}

/// `quickest`: of several tries.
fn is_at_once(what: &str, quickest: Option<Duration>) {
    let quickest = quickest.expect("at least one try");
    println!("{what}: the longest answer took {quickest:?}");
    assert!(quickest < AT_ONCE, "{what}: {quickest:?}");
}

/// Whatever else waits for the disk: a pause counts at once, and stays.
#[test]
fn a_pause_during_another_change_stays() {
    let (disk, mut d) = with_a_gate();
    let pause = |on: bool| call(&d, "pause", json!({ "on": on }));
    std::thread::scope(|scope| {
        disk.close();
        let name = scope.spawn(|| call(&d, "settings", json!({ "name": "New" })));
        disk.wait();
        let paused = scope.spawn(|| pause(true));
        wait_until("the pause", || is_paused(&d));
        disk.open();
        name.join().expect("a new name");
        assert_eq!(paused.join().expect("paused")["paused"], true);
        assert!(is_paused(&d), "the other change took it back");

        // The end of it waits, and somebody pauses again.
        disk.close();
        let ended = scope.spawn(|| pause(false));
        disk.wait();
        let paused = scope.spawn(|| pause(true));
        others_are_answered(&d);
        disk.open();
        ended.join().expect("an answer");
        paused.join().expect("an answer");
        assert!(is_paused(&d), "the older one won");
    });
    assert_eq!(d.stop().code(), Some(0));
    let config = fs::read_to_string(d.config_dir.join("config.json")).expect("read");
    let config: Value = serde_json::from_str(&config).expect("JSON");
    assert_eq!(
        (&config["paused"], &config["deviceName"]),
        (&json!(true), &json!("New"))
    );
}

/// Nor with the next thing that is saved about this device.
#[cfg(feature = "files")]
#[test]
fn a_right_that_could_not_be_saved_does_not_come_later() {
    let d = with_a_device(json!([]));
    // A folder where the new record is written first.
    let mut in_the_way = d.trusted_path(ID).into_os_string();
    in_the_way.push(".tmp");
    fs::create_dir(&in_the_way).expect("mkdir");
    let answer = d.ipc_call("allow", json!({ "id": ID, "features": ["files"] }));
    assert!(answer.result.is_none(), "{:?}", answer.result);
    fs::remove_dir(&in_the_way).expect("remove");
    call(&d, "device", json!({ "id": ID, "label": "Mine" }));
    assert_eq!(saved(&d, ID)["label"], "Mine");
    assert_eq!(d.saved_choice(ID), json!([]));
}

/// The first goes back to what was before it, and the second not to the first.
#[test]
fn two_names_that_cannot_be_saved_leave_the_old_one() {
    let (disk, d) = with_a_gate();
    let label = |label: &str| {
        let answer = d.ipc_call("device", json!({ "id": ID, "label": label }));
        assert!(answer.result.is_none(), "{:?}", answer.result);
    };
    std::thread::scope(|scope| {
        disk.close();
        let name = scope.spawn(|| call(&d, "settings", json!({ "name": "New" })));
        disk.wait();
        break_trust(&d);
        let first = scope.spawn(|| label("First"));
        others_are_answered(&d);
        let second = scope.spawn(|| label("Second"));
        others_are_answered(&d);
        disk.open();
        name.join().expect("a new name");
        first.join().expect("no");
        second.join().expect("no");
    });
    let device = d.find_device(ID).expect("listed");
    assert_eq!(device["label"], Value::Null);
}
