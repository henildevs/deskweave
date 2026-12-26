// SPDX-License-Identifier: GPL-3.0-only

//! A disk that needs long for each file. The daemon has one thread, so nothing on it may wait for that.

mod common;

use std::fs;
use std::time::{Duration, Instant};

use common::peer::{RawLinkPeer, write_trusted};
use common::{DaemonGuard, DaemonOptions, wait_until};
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
    // Nobody waited for the colours. They are there all the same.
    colours(&peer);
    wait_until("the last colour", || {
        d.find_device(ID).expect("listed")["colour"] == COLOURS[5]
    });
    assert_eq!(d.stop().code(), Some(0));
    let saved = saved(&d, ID);
    assert_eq!(saved["ownColour"]["colour"], COLOURS[5]);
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
