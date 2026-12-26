// SPDX-License-Identifier: GPL-3.0-only

//! A disk that needs long for each file. The daemon has one thread, so nothing on it may wait for that.

mod common;

use std::fs;
use std::time::{Duration, Instant};

use common::peer::{RawLinkPeer, write_trusted};
use common::{DaemonGuard, DaemonOptions, Gate, break_trust, wait_until};
use deskweave::colour::{COLOURS, Colour};
use serde_json::{Value, json};

const ID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
/// Of one sync. A save has two, but only one on Windows.
const SLOW: Duration = Duration::from_millis(500);
/// Far below one sync. Without a load it is a few ms.
const AT_ONCE: Duration = Duration::from_millis(250);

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

/// The daemon starts anew in the same folders.
#[cfg(feature = "files")]
fn restart(d: &mut DaemonGuard) -> DaemonGuard {
    let tmp = std::mem::replace(&mut d.tmp, DaemonGuard::new_temp());
    DaemonGuard::start_in(tmp, DaemonOptions::default())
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

#[test]
fn others_get_their_answer_while_the_disk_is_slow() {
    let mut d = DaemonGuard::start(slow());
    let peer = RawLinkPeer::connect_and_pair(&d, ID, "Peer");
    std::thread::scope(|scope| {
        // One change after the other, each with a disk that is busy.
        let changes = scope.spawn(|| {
            colours(&peer);
            let start = Instant::now();
            call(&d, "settings", json!({ "name": "Slow" }));
            assert!(start.elapsed() >= SLOW, "answered before it was saved");
            call(&d, "device", json!({ "id": ID, "label": "Mine" }));
        });
        let mut longest = Duration::ZERO;
        while !changes.is_finished() {
            let start = Instant::now();
            call(&d, "status", json!({}));
            longest = longest.max(start.elapsed());
        }
        println!("the longest answer took {longest:?}");
        assert!(longest < AT_ONCE, "{longest:?}");
    });
    // Nobody waits for a colour. It is there all the same, also if this is the end.
    let (name, picked) = (COLOURS[2], true);
    peer.send(&Colour { name, picked }.packet());
    wait_until("the last colour", || {
        d.find_device(ID).expect("listed")["colour"] == name
    });
    assert_eq!(d.stop().code(), Some(0));
    let saved = saved(&d, ID);
    assert_eq!(saved["ownColour"]["colour"], name);
    assert_eq!(saved["label"], "Mine");
}

#[cfg(feature = "files")]
#[test]
fn a_right_comes_when_it_is_saved_and_goes_at_once() {
    let d = with_a_device(json!([]));
    let may = || {
        let device = d.find_device(ID).expect("listed");
        device["features"]["files-receive"] == "on"
    };
    let choose = |verb| call(&d, verb, json!({ "id": ID, "features": ["files"] }));
    std::thread::scope(|scope| {
        let start = Instant::now();
        let given = scope.spawn(|| choose("allow"));
        std::thread::sleep(SLOW / 5);
        assert!(!may(), "it is not saved yet");
        given.join().expect("allowed");
        assert!(start.elapsed() >= SLOW && may());

        let start = Instant::now();
        let taken = scope.spawn(|| choose("deny"));
        while may() {}
        assert!(start.elapsed() < AT_ONCE, "{:?}", start.elapsed());
        taken.join().expect("taken away");
        assert!(start.elapsed() >= SLOW, "answered before it was saved");
    });
    assert_eq!(d.saved_choice(ID), json!([]));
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
        let mut d = restart(&mut d);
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

/// The disk stands still while the gate is closed, and one device is paired already.
fn with_a_gate() -> (Gate, DaemonGuard) {
    let (disk, tmp) = (Gate::new(), DaemonGuard::new_temp());
    write_trusted(&tmp.path().join("data"), ID, "laptop", Some(json!([])));
    let gate = disk.path().to_string_lossy().into_owned();
    let options = DaemonOptions {
        env: vec![("DESKWEAVE_TEST_SYNC_GATE", gate)],
        ..DaemonOptions::default()
    };
    (disk, DaemonGuard::start_in(tmp, options))
}

fn is_paused(d: &DaemonGuard) -> bool {
    call(d, "settings", json!({}))["paused"] == true
}

/// What was asked before these has reached the daemon.
fn is_taken(d: &DaemonGuard) {
    (0..5).for_each(|_| drop(call(d, "status", json!({}))));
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
        is_taken(&d);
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
        is_taken(&d);
        let second = scope.spawn(|| label("Second"));
        is_taken(&d);
        disk.open();
        name.join().expect("a new name");
        first.join().expect("no");
        second.join().expect("no");
    });
    let device = d.find_device(ID).expect("listed");
    assert_eq!(device["label"], Value::Null);
}
