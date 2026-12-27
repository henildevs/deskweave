// SPDX-License-Identifier: GPL-3.0-only

mod common;

use std::fs;
use std::thread;
use std::time::Duration;

use common::peer::{RawLinkPeer, make_cert_with_cn, write_trusted};
use common::{DaemonGuard, DaemonOptions, break_config, read_mode, until_some, wait_until};
use deskweave::colour::COLOURS;
use deskweave::packet::{self, Packet};
use deskweave_core::ipc::ErrorCode;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use serde_json::{Map, Value, json};

fn cli(d: &DaemonGuard, args: &[&str]) -> (bool, String) {
    let out = d.run_cli(args);
    let text = [out.stdout, out.stderr].concat();
    (out.status.success(), String::from_utf8(text).expect("text"))
}

fn start_pair() -> (DaemonGuard, DaemonGuard) {
    let a = DaemonGuard::start(DaemonOptions {
        device_name: Some("Alpha".to_owned()),
        ..DaemonOptions::default()
    });
    let b = DaemonGuard::start(DaemonOptions {
        device_name: Some("Beta".to_owned()),
        ..DaemonOptions::default()
    });
    (a, b)
}

fn connect_and_wait(a: &DaemonGuard, b: &DaemonGuard) {
    let addr = format!("127.0.0.1:{}", b.tcp_port);
    let out = a.run_cli(&["connect", &addr]);
    assert!(
        out.status.success(),
        "connect failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    wait_until("both connected", || {
        a.find_device(&b.device_id)
            .is_some_and(|d| d["connected"] == true)
            && b.find_device(&a.device_id)
                .is_some_and(|d| d["connected"] == true)
    });
}

fn state(d: &DaemonGuard, id: &str) -> Value {
    let device = d.find_device(id);
    device.map_or(json!("gone"), |d| d["pair_state"].clone())
}

fn pair(a: &DaemonGuard, b: &DaemonGuard) {
    assert!(a.run_cli(&["pair", &b.device_id]).status.success());
    wait_until("B sees request", || {
        state(b, &a.device_id) == "requested_by_peer"
    });
    assert!(b.run_cli(&["accept", &a.device_id]).status.success());
    wait_until("both paired", || {
        state(a, &b.device_id) == "paired" && state(b, &a.device_id) == "paired"
    });
    // `accept` answers when it is saved, but here nobody waits for that.
    wait_until("the pairing is saved", || {
        a.trusted_path(&b.device_id).exists()
    });
}

/// What a computer is offered. In a small build there is less, or nothing.
fn says_paired(says: &str, name: &str) {
    let start = format!("{name} is paired. It may do nothing yet. ");
    let rest = says
        .strip_prefix(&start)
        .unwrap_or_else(|| panic!("{says}"));
    assert!(!rest.contains("notifications"), "{says}");
    if cfg!(all(feature = "clipboard", feature = "files")) {
        let line = format!(
            "Choose:\n  deskweave allow {name} clipboard     share copied text and images, both ways\n"
        );
        let last = format!("\nSeveral at once: deskweave allow {name} clipboard files\n");
        assert!(rest.starts_with(&line) && rest.ends_with(&last), "{says}");
    }
}

#[test]
fn connect_lists_both_devices_with_names() {
    let (a, b) = start_pair();
    connect_and_wait(&a, &b);

    let dev_b = a.find_device(&b.device_id).expect("B in A");
    assert_eq!(dev_b["name"], "Beta");
    assert_eq!(dev_b["paired"], false);
    assert_eq!(dev_b["pair_state"], "not_paired");
    assert_eq!(dev_b["connected"], true);

    let dev_a = b.find_device(&a.device_id).expect("A in B");
    assert_eq!(dev_a["name"], "Alpha");
    assert_eq!(dev_a["paired"], false);
    assert_eq!(dev_a["pair_state"], "not_paired");
    assert_eq!(dev_a["connected"], true);
}

#[test]
fn pair_accept_saves_private_trust_files_and_logs() {
    let (a, b) = start_pair();
    connect_and_wait(&a, &b);

    let (_, list) = cli(&a, &["devices"]);
    let start = &b.device_id[..8];
    assert!(
        list.contains(&format!("type:  deskweave pair {start}\n")),
        "{list}"
    );
    let (ok, asked) = cli(&a, &["pair", start]);
    assert!(ok, "{asked}");

    wait_until("verification codes visible", || {
        a.find_device(&b.device_id)
            .is_some_and(|d| d["pair_state"] == "requested" && d["verification"].is_string())
            && b.find_device(&a.device_id).is_some_and(|d| {
                d["pair_state"] == "requested_by_peer" && d["verification"].is_string()
            })
    });

    let code_a = a.find_device(&b.device_id).expect("B")["verification"]
        .as_str()
        .expect("code A")
        .to_owned();
    let code_b = b.find_device(&a.device_id).expect("A")["verification"]
        .as_str()
        .expect("code B")
        .to_owned();
    assert_eq!(code_a.len(), 8);
    assert_eq!(code_a, code_b);

    // The short ways never accept a request without its code.
    let accept = format!("deskweave accept {code_a}");
    assert!(asked.contains(&accept), "{asked}");
    assert!(asked.contains(&format!("({})", b.device_id)), "{asked}");
    // Another device can take the name until this one is paired.
    let later = format!("choose what it may do:  deskweave allow {}\n", b.device_id);
    assert!(asked.contains(&later), "{asked}");
    // This side does not offer the finished command: the code has to be read on the other one.
    let (_, list) = cli(&b, &["devices"]);
    assert!(list.contains(&code_a) && !list.contains(&accept), "{list}");
    let (ok, answer) = cli(&b, &["pair", &a.device_id[..8]]);
    assert!(!ok && answer.contains(&code_a), "{answer}");
    assert!(
        answer.contains("already asks") && !answer.contains(&accept),
        "{answer}"
    );
    // The request changed after the look at it.
    for (cmd, seen) in [("pair", Value::Null), ("accept", json!("00000000"))] {
        let args = json!({ "id": a.device_id, "code": seen });
        let answer = b.ipc_call(cmd, args.as_object().expect("args").clone());
        assert_eq!(answer.error.expect("error").code, ErrorCode::BadState);
    }
    assert!(!cli(&b, &["accept", "00000000"]).0);
    assert!(!cli(&b, &["accept", &a.device_id[..8]]).0);
    let state = b.find_device(&a.device_id).expect("A")["pair_state"].clone();
    assert_eq!(state, "requested_by_peer");
    let (ok, says) = cli(&b, &["accept", &code_a]);
    assert!(ok);
    says_paired(&says, "Alpha");

    wait_until("both paired", || {
        a.find_device(&b.device_id)
            .is_some_and(|d| d["pair_state"] == "paired" && d["paired"] == true)
            && b.find_device(&a.device_id)
                .is_some_and(|d| d["pair_state"] == "paired" && d["paired"] == true)
    });

    let trust_a = a.trusted_path(&b.device_id);
    let trust_b = b.trusted_path(&a.device_id);
    assert!(trust_b.exists(), "before the answer");
    wait_until("it is saved where nobody waits", || trust_a.exists());
    assert_eq!(read_mode(&trust_a), 0o600);
    assert_eq!(read_mode(&trust_b), 0o600);
    assert_eq!(b.saved_choice(&a.device_id), serde_json::json!([]));
    assert_eq!(read_mode(&a.data_dir.join("trusted")), 0o700);
    assert_eq!(read_mode(&b.data_dir.join("trusted")), 0o700);
    a.wait_for_log("paired with");
    b.wait_for_log("paired with");
}

#[test]
fn pair_reject_leaves_both_unpaired_without_trust_files() {
    let (a, b) = start_pair();
    connect_and_wait(&a, &b);

    assert!(a.run_cli(&["pair", &b.device_id]).status.success());
    wait_until("B sees request", || {
        state(&b, &a.device_id) == "requested_by_peer"
    });

    let out = b.run_cli(&["reject", &a.device_id]);
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "rejected");

    wait_until("both back to not_paired", || {
        state(&a, &b.device_id) == "not_paired" && state(&b, &a.device_id) == "not_paired"
    });
    assert!(!a.trusted_path(&b.device_id).exists());
    assert!(!b.trusted_path(&a.device_id).exists());
}

#[test]
fn pair_timeout_resets_both_sides() {
    let a = DaemonGuard::start(DaemonOptions {
        device_name: Some("Alpha".to_owned()),
        pair_timeout_ms: Some(2000), // long enough to be seen on a slow Mac
        ..DaemonOptions::default()
    });
    let b = DaemonGuard::start(DaemonOptions {
        device_name: Some("Beta".to_owned()),
        pair_timeout_ms: Some(2000),
        ..DaemonOptions::default()
    });
    connect_and_wait(&a, &b);

    assert!(a.run_cli(&["pair", &b.device_id]).status.success());
    wait_until("both in pairing state", || {
        state(&a, &b.device_id) == "requested" && state(&b, &a.device_id) == "requested_by_peer"
    });

    wait_until("both timed out to not_paired", || {
        state(&a, &b.device_id) == "not_paired" && state(&b, &a.device_id) == "not_paired"
    });
}

#[test]
fn peer_initiated_pair_accepted_with_pair_command() {
    let (a, b) = start_pair();
    connect_and_wait(&a, &b);

    assert!(b.run_cli(&["pair", &a.device_id]).status.success());
    wait_until("A sees requested_by_peer", || {
        state(&a, &b.device_id) == "requested_by_peer"
    });

    let out = a.run_cli(&["pair", &b.device_id]);
    assert!(out.status.success());
    says_paired(&String::from_utf8_lossy(&out.stdout), "Beta");

    wait_until("both paired", || {
        state(&a, &b.device_id) == "paired" && state(&b, &a.device_id) == "paired"
    });
}

#[test]
fn ping_requires_pairing_and_increments_counter() {
    let (a, b) = start_pair();
    connect_and_wait(&a, &b);

    let mut args = Map::new();
    args.insert("id".to_owned(), json!(b.device_id));
    let resp = a.ipc_call("ping", args);
    assert!(!resp.ok);
    assert_eq!(resp.error.expect("error").code, ErrorCode::BadState);

    pair(&a, &b);

    let out = a.run_cli(&["ping", &b.device_id]);
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "ping sent");

    wait_until("B received ping", || {
        b.find_device(&a.device_id)
            .is_some_and(|d| d["pings_received"] == 1)
    });
    b.wait_for_log("ping from");
}

#[test]
fn restart_keeps_pairing_with_pinned_cert() {
    let (mut a, b) = start_pair();
    connect_and_wait(&a, &b);

    pair(&a, &b);

    let trust_file = a.trusted_path(&b.device_id);
    let record = || -> Value {
        serde_json::from_slice(&fs::read(&trust_file).expect("read")).expect("parse")
    };
    let mut old = record();
    assert_eq!(old["lastAddress"], "127.0.0.1");

    let _ = a.stop();

    thread::sleep(Duration::from_millis(600));
    // As an older version has saved it.
    old.as_object_mut().expect("object").remove("lastAddress");
    fs::write(&trust_file, old.to_string()).expect("write");

    let a2 = a.again(DaemonOptions::default());
    assert_eq!(a2.device_id, a.device_id);
    connect_and_wait(&a2, &b);

    assert_eq!(
        a2.find_device(&b.device_id).expect("B")["pair_state"],
        "paired"
    );
    assert_eq!(
        b.find_device(&a2.device_id).expect("A")["pair_state"],
        "paired"
    );
    wait_until("the address is saved at the connection", || {
        record()["lastAddress"] == "127.0.0.1"
    });
}

#[test]
fn unpair_connected_removes_trust_on_both_sides() {
    let (a, b) = start_pair();
    connect_and_wait(&a, &b);

    pair(&a, &b);

    let out = a.run_cli(&["unpair", &b.device_id]);
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "unpaired");

    wait_until("both unpaired", || {
        a.find_device(&b.device_id)
            .is_some_and(|d| d["pair_state"] == "not_paired" && d["paired"] == false)
            && b.find_device(&a.device_id)
                .is_some_and(|d| d["pair_state"] == "not_paired" && d["paired"] == false)
    });
    assert!(!a.trusted_path(&b.device_id).exists(), "before the answer");
    wait_until("the end of its file", || {
        !b.trusted_path(&a.device_id).exists()
    });
}

#[test]
fn unpair_offline_removes_trust_file_and_succeeds() {
    let (a, mut b) = start_pair();
    connect_and_wait(&a, &b);

    pair(&a, &b);

    let b_id = b.device_id.clone();
    let _ = b.stop();
    drop(b);

    wait_until("A sees B offline", || {
        a.find_device(&b_id)
            .is_some_and(|d| d["connected"] == false && d["paired"] == true)
    });

    let out = a.run_cli(&["unpair", &b_id]);
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "unpaired");
    assert!(!a.trusted_path(&b_id).exists());
    assert!(a.find_device(&b_id).is_none());
}

#[test]
fn error_codes_and_order() {
    let (a, mut b) = start_pair();
    let unknown_id = "99999999999999999999999999999999";

    // pair unknown -> not_found
    let mut args = Map::new();
    args.insert("id".to_owned(), json!(unknown_id));
    assert_eq!(
        a.ipc_call("pair", args).error.expect("err").code,
        ErrorCode::NotFound
    );

    // pair without id -> bad_args
    assert_eq!(
        a.ipc_call("pair", Map::new()).error.expect("err").code,
        ErrorCode::BadArgs
    );

    // connect invalid address -> bad_args
    let mut args = Map::new();
    args.insert("address".to_owned(), json!("not-an-address"));
    assert_eq!(
        a.ipc_call("connect", args).error.expect("err").code,
        ErrorCode::BadArgs
    );

    // Connect, pair, stop B -> ping, accept and pair offline -> not_connected
    connect_and_wait(&a, &b);
    let mut args = Map::new();
    args.insert("id".to_owned(), json!(b.device_id));
    assert_eq!(
        a.ipc_call("accept", args.clone()).error.expect("err").code,
        ErrorCode::BadState
    );

    pair(&a, &b);

    let b_id = b.device_id.clone();
    let _ = b.stop();
    drop(b);

    wait_until("A sees B offline", || {
        a.find_device(&b_id)
            .is_some_and(|d| d["connected"] == false)
    });
    for cmd in ["ping", "accept", "pair"] {
        let error = a.ipc_call(cmd, args.clone()).error.expect("err");
        assert_eq!(error.code, ErrorCode::NotConnected, "{cmd}");
    }
}

#[test]
fn status_json_reports_ipc_version_device_id_and_tcp_port() {
    let a = DaemonGuard::start(DaemonOptions::default());
    let out = a.run_cli(&["status", "--json"]);
    assert!(out.status.success());
    let val: Value =
        serde_json::from_str(String::from_utf8_lossy(&out.stdout).trim()).expect("valid json");
    assert_eq!(val["ipc"], 4);
    assert_eq!(val["device_id"], a.device_id);
    assert_eq!(val["tcp_port"], a.tcp_port);
    assert_eq!(val["udp_port"], a.udp_port);
    assert_eq!(val["udp_blocked"], false, "port 0 was asked for");
}

// Review fix, PR #6: `connect` to an address we already have a link with is refused, so no
// duplicate link is ever made (the peer would replace its working link with it).
#[test]
fn connect_to_already_linked_address_is_refused() {
    let (a, b) = start_pair();
    connect_and_wait(&a, &b);
    thread::sleep(Duration::from_millis(600));

    let addr = format!("127.0.0.1:{}", b.tcp_port);
    let out = a.run_cli(&["connect", &addr]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("already connected to \"Beta\""),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    thread::sleep(Duration::from_millis(500));
    assert_eq!(a.stderr_text().matches("disconnected").count(), 0);
    assert_eq!(b.stderr_text().matches("disconnected").count(), 0);
    assert!(
        a.find_device(&b.device_id)
            .is_some_and(|d| d["connected"] == true)
    );
    assert!(
        b.find_device(&a.device_id)
            .is_some_and(|d| d["connected"] == true)
    );
}

#[test]
fn nothing_is_sent_if_two_devices_have_the_name() {
    let start = |name: &str| {
        DaemonGuard::start(DaemonOptions {
            device_name: Some(name.to_owned()),
            ..DaemonOptions::default()
        })
    };
    let (a, b, c) = (start("Alpha"), start("Living Room"), start("Living Room"));
    connect_and_wait(&a, &b);
    connect_and_wait(&c, &a);
    // The advice after `pair` works while the request is still open.
    assert!(cli(&a, &["pair", &b.device_id[..8]]).0);
    assert!(cli(&a, &["unpair", &b.device_id[..8]]).0);
    let (ok, answer) = cli(&a, &["pair", "living", "room"]);
    assert!(!ok);
    for other in [&b, &c] {
        assert!(answer.contains(&other.device_id), "{answer}");
        let state = a.find_device(&other.device_id).expect("device")["pair_state"].clone();
        assert_eq!(state, "not_paired");
    }
}

// We asked, and the pairing needs our yes too.

fn call(d: &DaemonGuard, cmd: &str, args: Value) -> Result<Value, ErrorCode> {
    let answer = d.ipc_call(cmd, args.as_object().expect("an object").clone());
    let error = answer.error.map(|e| e.code);
    answer.result.ok_or_else(|| error.expect("an error"))
}

fn stranger(d: &DaemonGuard) -> RawLinkPeer {
    let id = "c".repeat(32);
    let cert = make_cert_with_cn(&id);
    let peer = RawLinkPeer::connect(d, &id, "Phone", common::capabilities(), cert);
    d.wait_for_link(&id);
    peer
}

/// The word `pair` of each pairing packet that came since the peer has linked.
fn heard(peer: &RawLinkPeer) -> Vec<bool> {
    let packets = peer.packets.lock().expect("lock");
    let words = packets.iter().filter_map(|p| {
        let is_pair = p.packet_type == packet::TYPE_PAIR;
        is_pair.then(|| p.body_bool("pair").expect("a word"))
    });
    words.collect()
}

fn not_paired(d: &DaemonGuard, id: &str) {
    wait_until("the pairing has ended", || {
        let state = state(d, id);
        state == "not_paired" || state == "gone"
    });
    wait_until("the end of its file", || !d.trusted_path(id).exists());
}

/// A asks, and still has to say yes itself. Returns the code.
#[cfg(any(unix, feature = "clipboard"))]
fn b_says_yes(a: &DaemonGuard, b: &DaemonGuard) -> Value {
    let ask = json!({ "id": b.device_id, "confirm": true });
    let code = call(a, "pair", ask).expect("asked")["verification"].clone();
    wait_until("B hears it", || {
        state(b, &a.device_id) == "requested_by_peer"
    });
    let yes = json!({ "id": a.device_id, "code": code });
    call(b, "accept", yes).expect("yes");
    wait_until("A hears it", || {
        state(a, &b.device_id) == "accepted_by_peer"
    });
    code
}

/// We ask, and the peer says yes at once. Returns the code.
fn accepted(d: &DaemonGuard, peer: &RawLinkPeer) -> Value {
    let asked = call(d, "pair", json!({ "id": peer.id, "confirm": true })).expect("asked");
    assert_eq!(asked["pair_state"], "requested");
    // Asking again without `confirm` does not take our yes out of it.
    let again = call(d, "pair", json!({ "id": peer.id }));
    assert_eq!(again, Err(ErrorCode::BadState));
    let left = d.find_device(&peer.id).expect("listed")["expiresIn"].as_u64();
    assert!(left.is_some_and(|left| left <= 30), "{left:?}");
    wait_until("our request", || heard(peer).last() == Some(&true));
    peer.send(&Packet::pair_accept());
    wait_until("their yes", || state(d, &peer.id) == "accepted_by_peer");
    asked["verification"].clone()
}

#[test]
fn a_pairing_that_we_asked_for_needs_our_yes() {
    let d = DaemonGuard::start(DaemonOptions::default());
    let peer = stranger(&d);
    let device = || d.find_device(&peer.id).expect("the device");
    let wrong = json!({ "id": peer.id, "confirm": "yes" });
    assert_eq!(call(&d, "pair", wrong), Err(ErrorCode::BadArgs));
    let code = accepted(&d, &peer);

    // Neither a second yes nor a new request changes the code or the time.
    wait_until("two seconds are over", || {
        device()["expiresIn"]
            .as_u64()
            .is_some_and(|left| left <= 118)
    });
    peer.send(&Packet::pair_accept());
    peer.send(&Packet::pair_request(packet::now_secs() - 60));
    // What a phone sends at once is dropped, and does not end the pairing.
    peer.send(&Packet::ping(None));
    wait_until("the ping is there", || {
        d.stderr_text().contains("dropping packet kdeconnect.ping")
    });
    let now = device();
    assert_eq!(now["pair_state"], "accepted_by_peer");
    assert_eq!(
        (&now["paired"], &now["verification"]),
        (&json!(false), &code)
    );
    assert_eq!(now["pings_received"], 0);
    let left = now["expiresIn"].as_u64().expect("a time");
    assert!((60..=118).contains(&left), "{left}");
    assert!(!d.trusted_path(&peer.id).exists(), "nothing is saved");
    assert!(
        cli(&d, &["devices"])
            .1
            .contains("If the code was the same there, type:")
    );

    let id = &peer.id;
    assert_eq!(
        call(&d, "ping", json!({ "id": id })),
        Err(ErrorCode::BadState)
    );
    let again = json!({ "id": id, "confirm": true });
    assert_eq!(call(&d, "pair", again), Err(ErrorCode::BadState));
    let other = json!({ "id": id, "code": "00000000" });
    assert_eq!(call(&d, "accept", other), Err(ErrorCode::BadState));
    let answer = call(&d, "accept", json!({ "id": id, "code": code }));
    assert_eq!(answer.expect("paired")["pair_state"], "paired");
    assert!(d.trusted_path(id).exists());
    assert_eq!(device()["expiresIn"], Value::Null);
    peer.send(&Packet::ping(None));
    wait_until("a ping counts now", || device()["pings_received"] == 1);
    // KDE Connect takes a second yes as the end of the pairing.
    assert_eq!(heard(&peer), [true]);
}

/// Our window is gone, or the user says no: they must not go on believing that we are paired.
#[test]
fn without_our_yes_nothing_is_paired_and_they_hear_it() {
    for end in ["time", "reject", "unpair", "no", "stop"] {
        let mut d = DaemonGuard::start(DaemonOptions {
            pair_timeout_ms: (end == "time").then_some(1500),
            ..DaemonOptions::default()
        });
        let peer = stranger(&d);
        let code = accepted(&d, &peer);
        let by_code = json!({ "id": peer.id, "code": code });
        match end {
            "time" => {}
            "no" => peer.send(&Packet::pair_reject()),
            "stop" => assert!(d.stop().success()),
            _ => {
                let answer = call(&d, end, by_code.clone()).expect("ended");
                assert_eq!(answer["pair_state"], "not_paired");
            }
        }
        if end == "stop" {
            assert!(!d.trusted_path(&peer.id).exists());
        } else {
            not_paired(&d, &peer.id);
            assert_eq!(call(&d, "accept", by_code), Err(ErrorCode::BadState));
        }
        if end != "no" {
            wait_until(end, || heard(&peer) == [true, false]);
        }
        if end == "reject" {
            // Without `confirm` their yes is enough, as before.
            call(&d, "pair", json!({ "id": peer.id, "confirm": false })).expect("asked");
            wait_until("our request", || heard(&peer).last() == Some(&true));
            peer.send(&Packet::pair_accept());
            wait_until("paired", || state(&d, &peer.id) == "paired");
        }
    }
}

/// The user says yes there, turns a switch there, and comes back to this computer.
#[test]
fn their_yes_outlives_the_link() {
    let d = DaemonGuard::start(DaemonOptions::default());
    let mut peer = stranger(&d);
    let id = peer.id.clone();
    let is_connected = |on: bool| {
        wait_until("the link has changed", || {
            d.find_device(&id).expect("listed")["connected"] == on
        });
    };
    let code = accepted(&d, &peer);
    peer.hang_up();
    is_connected(false);
    peer.connect_again(&d);
    let now = d.find_device(&id).expect("the device");
    assert_eq!(now["pair_state"], "accepted_by_peer");
    assert_eq!(now["verification"], code);
    peer.send(&Packet::ping(None));
    wait_until("the ping is there", || {
        d.stderr_text().contains("dropping packet kdeconnect.ping")
    });

    // Our no without a link: they hear it when they link again, once.
    peer.hang_up();
    is_connected(false);
    let args = json!({ "id": id, "code": code });
    call(&d, "reject", args).expect("rejected");
    assert_eq!(state(&d, &id), "gone");
    peer.connect_again(&d);
    wait_until("our no", || heard(&peer) == [false]);
    not_paired(&d, &id);

    // Our yes without a link pairs at once.
    let code = accepted(&d, &peer);
    peer.hang_up();
    is_connected(false);
    let answer = call(&d, "accept", json!({ "id": id, "code": code }));
    assert_eq!(answer.expect("paired")["pair_state"], "paired");
    let saved = fs::read_to_string(d.trusted_path(&id)).expect("saved");
    assert!(saved.contains(r#""lastAddress": "127.0.0.1""#), "{saved}");
    peer.connect_again(&d);
    peer.send(&Packet::ping(None));
    wait_until("a ping counts now", || {
        d.find_device(&id).expect("the device")["pings_received"] == 1
    });
    assert_eq!(heard(&peer), [false; 0]);
}

/// Nobody is paired alone for long: here because they took the yes back before ours came.
#[cfg(feature = "clipboard")]
#[test]
fn who_was_unpaired_while_away_hears_it_at_the_next_link() {
    let (a, b) = start_pair();
    connect_and_wait(&a, &b);
    let code = b_says_yes(&a, &b);
    // Ends the link. Without announcements nobody makes a new one here.
    b.choose("allow", &a.device_id, &["clipboard"]);
    wait_until("the link is gone", || {
        a.find_device(&b.device_id).expect("listed")["connected"] == false
    });
    let taken_back = call(&b, "unpair", json!({ "id": a.device_id }));
    assert_eq!(taken_back.expect("unpaired")["pair_state"], "not_paired");
    let yes = json!({ "id": b.device_id, "code": code });
    let answer = call(&a, "accept", yes).expect("yes");
    assert_eq!(answer["pair_state"], "paired", "A cannot know it yet");
    connect_again(&a, &b);
    not_paired(&a, &b.device_id);
}

#[cfg(any(unix, feature = "clipboard"))]
fn connect_again(a: &DaemonGuard, b: &DaemonGuard) {
    let addr = format!("127.0.0.1:{}", b.tcp_port);
    wait_until("the next link", || {
        a.run_cli(&["connect", &addr]); // not at once: B takes one call in 500 ms
        b.find_device(&a.device_id)
            .is_some_and(|d| d["connected"] == true)
    });
}

#[test]
fn the_time_for_our_yes_runs_without_a_link() {
    let d = DaemonGuard::start(DaemonOptions {
        pair_timeout_ms: Some(1500),
        ..DaemonOptions::default()
    });
    let mut peer = stranger(&d);
    accepted(&d, &peer);
    peer.hang_up();
    not_paired(&d, &peer.id);
    peer.connect_again(&d);
    wait_until("our no", || heard(&peer) == [false]);
}

#[test]
fn another_certificate_ends_the_pairing_that_waits() {
    let d = DaemonGuard::start(DaemonOptions::default());
    let mut peer = stranger(&d);
    let code = accepted(&d, &peer);
    until_some("the refusal", || {
        let (id, cert) = (&peer.id, make_cert_with_cn(&peer.id));
        let other = RawLinkPeer::try_connect(&d, id, "Phone", common::capabilities(), cert);
        drop(other);
        let log = d.stderr_text();
        log.contains("refusing replacement link").then_some(())
    });
    assert_eq!(state(&d, &peer.id), "accepted_by_peer");
    peer.hang_up();
    wait_until("the link is gone", || {
        d.find_device(&peer.id).expect("listed")["connected"] == false
    });
    let other = until_some("a link", || {
        let (id, cert) = (&peer.id, make_cert_with_cn(&peer.id));
        RawLinkPeer::try_connect(&d, id, "Phone", common::capabilities(), cert)
    });
    d.wait_for_link(&peer.id);
    not_paired(&d, &peer.id);
    let args = json!({ "id": peer.id, "code": code });
    assert_eq!(call(&d, "accept", args), Err(ErrorCode::BadState));

    // Our no is for the real device. A stranger with its ID cannot take it away.
    call(&d, "pair", json!({ "id": peer.id })).expect("asked");
    wait_until("our request", || !heard(&other).is_empty());
    assert_eq!(heard(&other), [true]);
    drop(other);
    wait_until("it is gone", || state(&d, &peer.id) == "gone");
    peer.connect_again(&d);
    wait_until("our no", || heard(&peer) == [false]);
}

/// The daemon was killed while it waited for our yes, or they were unpaired while they were away.
#[test]
fn who_wrongly_believes_to_be_paired_is_told_once() {
    let mut d = DaemonGuard::start(DaemonOptions::default());
    let peer = stranger(&d);
    peer.send(&Packet::ping(None));
    peer.send(&Packet::ping(None));
    wait_until("our no", || heard(&peer) == [false]);
    call(&d, "pair", json!({ "id": peer.id, "confirm": true })).expect("asked");
    wait_until("our request", || heard(&peer).last() == Some(&true));
    assert_eq!(heard(&peer), [false, true]);
    d.stop();
}

#[test]
fn both_ask_and_nobody_is_paired_before_both_have_looked() {
    let (a, b) = start_pair();
    connect_and_wait(&a, &b);
    let ask = |d: &DaemonGuard, id: &str| {
        call(d, "pair", json!({ "id": id, "confirm": true })).expect("asked")
    };
    let code = ask(&a, &b.device_id)["verification"].clone();
    wait_until("B hears it", || {
        state(&b, &a.device_id) == "requested_by_peer"
    });
    let answer = ask(&b, &a.device_id);
    assert_eq!(answer["pair_state"], "requested_by_peer");
    assert_eq!(answer["verification"], code);
    assert_eq!(state(&a, &b.device_id), "requested");
}

/// One person at two computers: yes on B, the switches there at once, then yes on A.
#[cfg(feature = "clipboard")]
#[test]
fn a_switch_turned_there_before_our_yes_counts() {
    // A firewall at A stops what B announces, so A has to call again.
    let nowhere = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind");
    let port = common::free_udp_port();
    let b = DaemonGuard::start(DaemonOptions {
        udp_port: port.to_string(),
        discovery_targets: nowhere.local_addr().expect("address").to_string(),
        ..DaemonOptions::default()
    });
    let a = DaemonGuard::start(DaemonOptions {
        discovery_targets: format!("127.0.0.1:{port}"),
        ..DaemonOptions::default()
    });
    a.wait_for_link(&b.device_id);
    b.wait_for_link(&a.device_id);
    let ask = json!({ "id": b.device_id, "confirm": true });
    let code = call(&a, "pair", ask).expect("asked")["verification"].clone();
    wait_until("B hears it", || {
        state(&b, &a.device_id) == "requested_by_peer"
    });
    let yes = |d: &DaemonGuard, id: &str| {
        let answer = call(d, "accept", json!({ "id": id, "code": code })).expect("yes");
        assert_eq!(answer["pair_state"], "paired");
    };
    let there = |d: &DaemonGuard, id: &str| d.find_device(id).expect("listed")["theyAllow"].clone();
    yes(&b, &a.device_id);
    wait_until("A hears it", || {
        state(&a, &b.device_id) == "accepted_by_peer"
    });
    b.choose("allow", &a.device_id, &["clipboard"]);
    wait_until("the link is new", || {
        there(&a, &b.device_id) == json!(["clipboard", "clipboard-images"])
    });
    assert_eq!(state(&a, &b.device_id), "accepted_by_peer");
    yes(&a, &b.device_id);
    a.choose("allow", &b.device_id, &["clipboard"]);
    wait_until("the lists are right", || {
        there(&a, &b.device_id) == json!(["clipboard", "clipboard-images"])
            && there(&b, &a.device_id) == json!(["clipboard", "clipboard-images"])
    });
    assert_eq!(state(&a, &b.device_id), "paired");
    assert_eq!(state(&b, &a.device_id), "paired");
}

/// Also if it takes each request back by hanging up.
#[test]
fn who_asks_again_and_again_is_ignored() {
    let d = DaemonGuard::start(DaemonOptions::default());
    let mut peer = stranger(&d);
    for _ in 0..5 {
        peer.send(&Packet::pair_request(packet::now_secs()));
        wait_until("the request", || state(&d, &peer.id) == "requested_by_peer");
        peer.hang_up();
        wait_until("it is gone", || state(&d, &peer.id) == "gone");
        peer.connect_again(&d);
    }
    peer.send(&Packet::pair_request(packet::now_secs()));
    wait_until("the sixth is ignored", || {
        let log = d.stderr_text();
        log.contains("ignoring pair request from locked out address")
    });
    assert_eq!(state(&d, &peer.id), "not_paired");
}

/// The link is dead, but nobody has noticed it yet: our no never arrives. The other side sends
/// nothing by itself, so we say it again at the next link.
#[cfg(unix)] // Windows cannot stop a program for a while
#[test]
fn a_no_that_is_lost_with_the_link_is_said_again() {
    for no in ["unpair", "reject"] {
        let (a, mut b) = start_pair();
        connect_and_wait(&a, &b);
        b_says_yes(&a, &b);
        let args = json!({ "id": b.device_id });
        if no == "unpair" {
            call(&a, "accept", args.clone()).expect("yes");
        }
        // It does not read any more, and then it is gone.
        b.signal("-STOP");
        call(&a, no, args).expect("no");
        b.signal("-KILL");
        wait_until("the link is gone", || {
            let device = a.find_device(&b.device_id);
            device.is_none_or(|d| d["connected"] == false)
        });
        let b2 = b.again(DaemonOptions::default());
        assert_eq!(state(&b2, &a.device_id), "paired", "it believes so");
        connect_again(&a, &b2);
        not_paired(&b2, &a.device_id);
        b.stop();
    }
}

/// Our request ends with its link while the yes is on its way.
#[test]
fn who_may_have_said_yes_on_a_lost_link_hears_our_no() {
    let d = DaemonGuard::start(DaemonOptions::default());
    let mut peer = stranger(&d);
    call(&d, "pair", json!({ "id": peer.id })).expect("asked");
    wait_until("our request", || heard(&peer) == [true]);
    peer.hang_up();
    wait_until("it is gone", || state(&d, &peer.id) == "gone");
    peer.connect_again(&d);
    wait_until("our no", || heard(&peer) == [false]);

    // But a new request is not ended by an old no.
    call(&d, "pair", json!({ "id": peer.id })).expect("asked");
    call(&d, "reject", json!({ "id": peer.id })).expect("rejected");
    accepted(&d, &peer);
    call(&d, "accept", json!({ "id": peer.id })).expect("yes");
    peer.connect_again(&d);
    peer.send(&Packet::ping(None));
    wait_until("a ping counts", || {
        d.find_device(&peer.id).expect("listed")["pings_received"] == 1
    });
    assert_eq!(heard(&peer), [false; 0]);
}

/// Each question to the daemon wakes it, so nobody asks here.
#[test]
fn a_request_runs_out_while_nobody_looks() {
    let d = DaemonGuard::start(DaemonOptions {
        pair_timeout_ms: Some(1500),
        ..DaemonOptions::default()
    });
    let peer = stranger(&d);
    peer.send(&Packet::pair_request(packet::now_secs()));
    wait_until("our no", || heard(&peer) == [false]);
}

/// Each new link replaces the last one while a pairing waits. The time that is left goes on, or a
/// stranger could make its request last for ever.
#[test]
fn a_pairing_that_waits_ends_in_time_however_often_the_device_links_again() {
    let d = DaemonGuard::start(DaemonOptions {
        pair_timeout_ms: Some(1500),
        ..DaemonOptions::default()
    });
    let mut peer = stranger(&d);
    let id = peer.id.clone();
    for waits in ["requested_by_peer", "accepted_by_peer"] {
        if waits == "accepted_by_peer" {
            accepted(&d, &peer);
        } else {
            peer.send(&Packet::pair_request(packet::now_secs()));
            wait_until("the request", || state(&d, &id) == waits);
        }
        let mut links = 0;
        wait_until("the end in time", || {
            let cert = (peer.cert_der.clone(), peer.key_der.clone_key());
            let lists = common::capabilities();
            // Before the old one ends. The daemon takes one call in 500 ms.
            if let Some(next) = RawLinkPeer::try_connect(&d, &id, "Phone", lists, cert) {
                peer = next;
                links += 1;
            }
            state(&d, &id) == "not_paired"
        });
        assert!(links > 0, "{waits}");
        assert!(!d.trusted_path(&id).exists());
    }
}

#[cfg(not(target_os = "macos"))]
fn pair_with(a: &DaemonGuard, b: &DaemonGuard, address: &str) {
    let address = format!("{address}:{}", b.tcp_port);
    wait_until("a link", || {
        a.run_cli(&["connect", &address]).status.success()
    });
    b.wait_for_link(&a.device_id);
    // Our yes comes after theirs, so B tells its colour before A is paired, and A drops it.
    call(a, "pair", json!({ "id": b.device_id, "confirm": true })).expect("asked");
    wait_until("the request", || {
        state(b, &a.device_id) == "requested_by_peer"
    });
    for (one, other) in [(b, a), (a, b)] {
        wait_until("the yes", || {
            one.run_cli(&["accept", &other.device_id]).status.success()
        });
    }
    wait_until("paired", || {
        [(a, b), (b, a)].map(|(x, y)| state(x, &y.device_id)) == ["paired", "paired"]
    });
}

fn own_colour(d: &DaemonGuard) -> String {
    let settings = call(d, "settings", json!({})).expect("settings");
    settings["colour"].as_str().expect("a colour").to_owned()
}

fn pick_colour(d: &DaemonGuard, colour: &str) -> Value {
    call(d, "settings", json!({ "colour": colour })).expect("saved")
}

/// Not on a Mac: it has only one address of its own, and Weave links to an address once.
#[test]
#[cfg(not(target_os = "macos"))]
fn a_computer_has_the_same_colour_everywhere_and_no_other_has_it() {
    let three = [(); 3].map(|()| DaemonGuard::start(DaemonOptions::default()));
    let [a, b, c] = &three;
    for (one, other, address) in [
        (a, b, "127.0.0.2"),
        (a, c, "127.0.0.3"),
        (b, c, "127.0.0.3"),
    ] {
        pair_with(one, other, address);
    }
    let agree = || {
        let own = three.each_ref().map(own_colour);
        let differ = own[0] != own[1] && own[0] != own[2] && own[1] != own[2];
        let is_shown = |d: &DaemonGuard| {
            (three.iter().zip(&own))
                .filter(|(other, _)| other.device_id != d.device_id)
                .all(|(other, own)| {
                    let shown = d.find_device(&other.device_id).expect("paired");
                    shown["colour"] == *own && shown["ownColour"] == true
                })
        };
        differ && three.iter().all(is_shown)
    };
    wait_until("three colours, the same everywhere", agree);

    // All of them pick the same. The smallest ID keeps it, and nobody had to connect again.
    let links = || {
        let of = |d: &DaemonGuard| d.devices_json().into_iter().map(|d| d["address"].clone());
        three.iter().flat_map(of).collect::<Vec<_>>()
    };
    let before = links();
    thread::scope(|scope| {
        for d in &three {
            scope.spawn(|| pick_colour(d, "plum"));
        }
    });
    let first = three.iter().min_by_key(|d| &d.device_id).expect("three");
    wait_until("one has it", || own_colour(first) == "plum" && agree());
    assert_eq!(links(), before);

    // Who is away keeps its colour in the other apps, and what it picked holds after a new start.
    let last = three.iter().max_by_key(|d| &d.device_id).expect("three");
    let taken = three.each_ref().map(own_colour);
    let is_free = |c: &&str| !taken.iter().any(|t| t == c);
    let free = COLOURS.into_iter().find(is_free);
    let free = free.expect("three are free");
    pick_colour(last, free);
    wait_until("it is told", agree);
    let at = three.iter().position(|d| d.device_id == last.device_id);
    let mut three: Vec<_> = three.into();
    let mut last = three.remove(at.expect("one of them"));
    assert_eq!(last.stop().code(), Some(0));
    for d in &three {
        let there = || d.find_device(&last.device_id).expect("paired");
        wait_until("it is away", || there()["connected"] == false);
        assert_eq!(there()["colour"], free);
    }
    // What changed meanwhile is told when it is back.
    let mut left = COLOURS.into_iter().filter(|c| is_free(c) && *c != free);
    let left = left.next().expect("three were free");
    let before = own_colour(&three[0]);
    pick_colour(&three[0], left);
    let tmp = std::mem::replace(&mut last.tmp, DaemonGuard::new_temp());
    let again = DaemonGuard::start_in(tmp, DaemonOptions::default());
    assert_eq!(own_colour(&again), free);
    let shown = || again.find_device(&three[0].device_id).expect("paired")["colour"].clone();
    assert_eq!(shown(), before);
    let config = fs::read(again.config_dir.join("config.json")).expect("read");
    let config: Value = serde_json::from_slice(&config).expect("JSON");
    assert_eq!(config["colour"], json!({ "colour": free, "picked": true }));
    wait_until("a link", || {
        let address = format!("127.0.0.1:{}", three[0].tcp_port);
        again.run_cli(&["connect", &address]).status.success()
    });
    wait_until("the new one", || shown() == left);
}

fn colour_packet(name: &str) -> Packet {
    let body = json!({ "colour": name, "picked": true });
    Packet::new(packet::TYPE_COLOUR, body.as_object().unwrap().clone())
}

/// Others in the network do not learn what system a computer has.
#[test]
fn a_paired_computer_hears_whether_this_is_a_mac() {
    let d = DaemonGuard::start(DaemonOptions::default());
    let id = "0".repeat(32);
    let cert = make_cert_with_cn(&id);
    let peer = RawLinkPeer::connect(&d, &id, "First", common::capabilities(), cert);
    let says = |peer: &RawLinkPeer| {
        let packets = peer.packets.lock().expect("lock");
        let mut told = packets.iter().filter(|p| p.body.contains_key("mac"));
        told.next()
            .map(|p| (p.packet_type.clone(), p.body["mac"].clone()))
    };
    peer.send(&Packet::ping(None));
    thread::sleep(Duration::from_millis(500));
    assert_eq!(says(&peer), None, "not paired");
    let peer = RawLinkPeer::connect_and_pair(&d, &"1".repeat(32), "Second");
    let is_mac = json!(cfg!(target_os = "macos"));
    let told = Some((packet::TYPE_COLOUR.to_owned(), is_mac.clone()));
    wait_until("its word", || says(&peer) == told);
    // Each time, or the other one forgets it with the next colour.
    let ours = own_colour(&d);
    let other = COLOURS.into_iter().find(|c| *c != ours);
    let other = other.expect("another one");
    pick_colour(&d, other);
    wait_until("the other colour", || {
        let packets = peer.packets.lock().expect("lock");
        let mut colours = packets
            .iter()
            .map(|p| (p.body.get("colour"), p.body.get("mac")));
        colours.any(|told| told == (Some(&json!(other)), Some(&is_mac)))
    });

    // What it tells counts for what is offered. An older version tells nothing.
    let entry = || d.find_device(&peer.id).expect("listed");
    let offers = || {
        let entry = entry();
        let mut offers = entry["offers"].as_array().expect("a list").iter();
        offers.any(|word| word == "swap-control")
    };
    let built = cfg!(feature = "kvm");
    assert_eq!((entry()["mac"].clone(), offers()), (Value::Null, built));
    let mut packet = colour_packet("sky");
    packet.body.insert("mac".to_owned(), is_mac.clone());
    peer.send(&packet);
    wait_until("the same system", || entry()["mac"] == is_mac && !offers());
    let other = json!(is_mac == false);
    packet.body.insert("mac".to_owned(), other.clone());
    peer.send(&packet);
    wait_until("another system", || {
        entry()["mac"] == other && offers() == built
    });
}

#[test]
fn a_stronger_one_keeps_its_colour_also_if_nothing_can_be_saved() {
    let d = DaemonGuard::start(DaemonOptions::default());
    let peer = RawLinkPeer::connect_and_pair(&d, &"0".repeat(32), "First");
    let shown = || d.find_device(&peer.id).expect("listed")["colour"].clone();
    peer.send(&colour_packet("sky"));
    wait_until("its colour", || shown() == "sky");
    // It says nothing after our pick, so we have to look on our own.
    pick_colour(&d, "sky");
    wait_until("another one", || own_colour(&d) != "sky");

    // What cannot be saved is not picked.
    let ours = own_colour(&d);
    let config = d.config_dir.join("config.json");
    wait_until("it is saved", || {
        fs::read_to_string(&config).is_ok_and(|text| text.contains(&ours))
    });
    break_config(&d);
    let free = COLOURS.into_iter().find(|c| *c != ours && *c != "sky");
    let refused = call(&d, "settings", json!({ "colour": free }));
    assert_eq!(refused, Err(ErrorCode::BadState));
    assert_eq!(own_colour(&d), ours);
    // But who gives way does it until the next start, and the log says so.
    peer.send(&colour_packet(&ours));
    wait_until("another one again", || own_colour(&d) != ours);
    let says = "after a restart it is as before";
    wait_until("the log", || d.stderr_text().contains(says));
    assert!(!d.stderr_text().contains("on again"));
}

#[test]
fn what_was_told_or_saved_here_counts_from_the_start() {
    // The first is a computer that is away, the second a phone.
    let ids = ["0".repeat(32), "f".repeat(32)];
    let told = json!({ "colour": "slate", "picked": true });
    for (id, field, value) in [
        (&ids[0], "ownColour", told),
        (&ids[1], "colour", json!("slate")),
    ] {
        let tmp = DaemonGuard::new_temp();
        write_trusted(&tmp.path().join("data"), id, "phone", None);
        let path = tmp.path().join(format!("data/trusted/{id}.json"));
        let record = fs::read(&path).expect("read");
        let mut record: Value = serde_json::from_slice(&record).expect("JSON");
        record[field] = value;
        fs::write(&path, record.to_string()).expect("write");
        fs::create_dir_all(tmp.path().join("config")).expect("mkdir");
        let ours = json!({ "colour": { "colour": "slate", "picked": false } });
        fs::write(tmp.path().join("config/config.json"), ours.to_string()).expect("write");
        let d = DaemonGuard::start_in(tmp, DaemonOptions::default());
        wait_until("another one", || own_colour(&d) == "coral");
    }
}

#[test]
fn nobody_takes_the_colour_that_is_saved_for_a_phone() {
    let d = DaemonGuard::start(DaemonOptions::default());
    let mut lists = common::capabilities();
    lists.incoming.retain(|t| *t != packet::TYPE_COLOUR);
    let phone = "f".repeat(32);
    let phone = RawLinkPeer::connect(&d, &phone, "Phone", lists, make_cert_with_cn(&phone));
    d.wait_for_link(&phone.id);
    phone.pair(&d);
    let paint = |id: &str, name: &str| {
        let args = json!({ "id": id, "colour": name });
        call(&d, "device", args).expect("saved");
    };

    // It cannot take another one, so we do.
    let first = own_colour(&d);
    paint(&phone.id, &first);
    wait_until("another one", || own_colour(&d) != first);
    // Nor do we take it when a computer wants ours.
    let ours = own_colour(&d);
    let mut free = COLOURS.into_iter().filter(|c| *c != ours);
    paint(&phone.id, free.next().expect("five"));
    let mut peer = RawLinkPeer::connect_and_pair(&d, &"0".repeat(32), "First");
    peer.send(&colour_packet(&ours));
    wait_until("a third one", || own_colour(&d) != ours);
    let ours = own_colour(&d);
    assert_eq!(Some(ours.as_str()), free.next());
    // That computer goes back to a version without colours: now what is picked here for it counts.
    paint(&peer.id, &ours);
    assert_eq!(own_colour(&d), ours);
    peer.lists.incoming.retain(|t| *t != packet::TYPE_COLOUR);
    peer.connect_again(&d);
    wait_until("a fourth one", || own_colour(&d) != ours);
}

#[test]
fn a_flood_of_colours_does_little_and_honest_ones_all_arrive() {
    let d = DaemonGuard::start(DaemonOptions::default());
    pick_colour(&d, "slate");
    let new = |name: &'static str| deskweave::colour::Colour { name, picked: true }.packet();
    // Each new colour that counts is answered with ours.
    let answers = |peer: &RawLinkPeer| {
        let packets = peer.packets.lock().expect("lock");
        let ours = packets
            .iter()
            .filter(|p| p.packet_type == packet::TYPE_COLOUR);
        ours.count()
    };
    // A ping goes there and one comes back, so all before them has come, too.
    let ping = |peer: &RawLinkPeer| {
        let pings = || d.find_device(&peer.id).expect("listed")["pings_received"].as_u64();
        let before = pings().expect("a number");
        peer.send(&Packet::ping(None));
        wait_until("the ping", || pings() == Some(before + 1));
        let came = || {
            let packets = peer.packets.lock().expect("lock");
            let pings = packets
                .iter()
                .filter(|p| p.packet_type == packet::TYPE_PING);
            pings.count()
        };
        let before = came();
        assert!(d.run_cli(&["ping", &peer.id]).status.success());
        wait_until("our ping", || came() > before);
    };
    let shown = |peer: &RawLinkPeer| d.find_device(&peer.id).expect("listed")["colour"].clone();

    // Whoever tries all of them, twice and without a pause, ends with the last one.
    let honest = RawLinkPeer::connect_and_pair(&d, &"a".repeat(32), "Honest");
    let tried = [&COLOURS[1..], &COLOURS[1..]].concat();
    honest.send_together(&tried.iter().map(|name| new(name)).collect::<Vec<_>>());
    ping(&honest);
    assert_eq!(answers(&honest), 1 + tried.len());
    assert_eq!(shown(&honest), COLOURS[5]);

    let mut flood = RawLinkPeer::connect_and_pair(&d, &"b".repeat(32), "Flood");
    let two = [new("sky"), new("leaf")];
    flood.send_together(&two.iter().cycle().take(5000).cloned().collect::<Vec<_>>());
    ping(&flood);
    assert_eq!(answers(&flood), 1 + 30);
    // A new link does not count from the start again. It is told ours once.
    flood.connect_again(&d);
    flood.send_together(&two);
    ping(&flood);
    assert_eq!(answers(&flood), 1);
    // The others are not slowed down by it.
    honest.send(&new("coral"));
    wait_until("the honest one", || shown(&honest) == "coral");
}

#[test]
fn the_colour_is_only_for_paired_devices_that_know_it() {
    let d = DaemonGuard::start(DaemonOptions {
        log_filter: Some("debug".to_owned()),
        ..DaemonOptions::default()
    });
    let colour = |name: Value, picked: bool| {
        let body = json!({ "colour": name, "picked": picked });
        Packet::new(packet::TYPE_COLOUR, body.as_object().unwrap().clone())
    };
    let heard = |peer: &RawLinkPeer| {
        let packets = peer.packets.lock().expect("lock");
        let ours = packets
            .iter()
            .filter(|p| p.packet_type == packet::TYPE_COLOUR);
        ours.map(|p| p.body.clone()).collect::<Vec<_>>()
    };
    let shown = |peer: &RawLinkPeer| {
        let device = d.find_device(&peer.id).expect("listed");
        (device["colour"].clone(), device["ownColour"] == true)
    };
    let own = own_colour(&d);
    let mut others = COLOURS.into_iter().filter(|c| *c != own && *c != "leaf");
    let theirs = json!(others.next());
    let is_mac = cfg!(target_os = "macos");
    let own = json!({ "colour": others.next(), "picked": true, "mac": is_mac });

    // Who is not paired is told nothing, and is not believed.
    let mut peer = stranger(&d);
    peer.send(&colour(json!("plum"), true));
    wait_until("it was told that we are not paired", || {
        !peer.packets.lock().expect("lock").is_empty()
    });
    // Nor of a change: the first that it hears comes after the pairing.
    pick_colour(&d, own["colour"].as_str().expect("a colour"));
    peer.pair(&d);
    wait_until("our colour", || !heard(&peer).is_empty());
    assert_eq!(json!(heard(&peer)), json!([own]));
    assert_eq!(shown(&peer), (json!(null), false));

    // Words of another version, and worse. Each is dropped, and the link lives.
    for odd in [json!("Secret pink"), json!(null), json!(5), json!(["plum"])] {
        peer.send(&colour(odd, true));
    }
    peer.send(&colour(theirs.clone(), true));
    wait_until("its colour", || shown(&peer) == (theirs.clone(), true));
    assert!(!d.stderr_text().contains("Secret"));
    // What is new gets an answer, for a computer that dropped ours. The same once more does not.
    let picked = pick_colour(&d, "leaf")["colour"].clone();
    peer.send(&colour(theirs.clone(), true));
    peer.send(&Packet::ping(None));
    wait_until("the ping", || {
        d.find_device(&peer.id).expect("listed")["pings_received"] == 1
    });
    let leaf = json!({ "colour": picked, "picked": true, "mac": is_mac });
    wait_until("the new one", || heard(&peer).len() >= 3);
    assert_eq!(json!(heard(&peer)), json!([own, own, leaf]));
    assert!(!peer.is_closed());

    // What is picked here for this device does not count beside its own one.
    let args = json!({ "id": peer.id, "colour": own["colour"] });
    assert_eq!(call(&d, "device", args).expect("saved")["colour"], theirs);
    // It picked ours as well, and its ID is larger or smaller: only one of us gives way.
    peer.send(&colour(json!("leaf"), true));
    wait_until("it is new", || shown(&peer).0 == "leaf");
    let gives_way = peer.id < d.device_id;
    wait_until("the end", || {
        (own_colour(&d) != "leaf") == gives_way && heard(&peer).len() == 4 + usize::from(gives_way)
    });

    // An older version, KDE Connect or a phone: the type is not in its list.
    peer.lists.incoming.retain(|t| *t != packet::TYPE_COLOUR);
    peer.connect_again(&d);
    // What it told once holds no more, and what is picked here counts again.
    assert_eq!(shown(&peer), (own["colour"].clone(), false));
    let path = d.trusted_path(&peer.id);
    wait_until("it is saved", || {
        !fs::read_to_string(&path).expect("read").contains("leaf")
    });
    let args = json!({ "id": peer.id, "colour": "sand" });
    assert_eq!(call(&d, "device", args).expect("saved")["colour"], "sand");
    pick_colour(&d, "slate");
    peer.send(&Packet::ping(None));
    d.run_cli(&["ping", &peer.id]);
    wait_until("a ping", || {
        let packets = peer.packets.lock().expect("lock");
        packets.iter().any(|p| p.packet_type == packet::TYPE_PING)
    });
    assert_eq!(heard(&peer), []);
    for wrong in [json!("pink"), json!(null), json!(3)] {
        let refused = call(&d, "settings", json!({ "colour": wrong }));
        assert_eq!(refused, Err(ErrorCode::BadArgs));
    }
}

/// Many phones have such a key. Ours is another one.
#[test]
fn a_device_with_an_rsa_key_can_be_paired() {
    const RSA: &str = include_str!("fixtures/rsa.pem");
    let daemon = DaemonGuard::start(DaemonOptions::default());
    let id = "55555555555555555555555555555555";
    let cert = deskweave::identity::parse_cert_pem(RSA).expect("a certificate");
    let key = deskweave::identity::parse_key_pem(RSA).expect("a key");
    let lists = common::capabilities();
    let mut phone = RawLinkPeer::connect(&daemon, id, "Phone", lists, (cert, key));
    phone.pair(&daemon);
    phone.connect_again(&daemon);
    daemon.wait_for_link(id);
}

/// Else the other computer believes in a pairing that this one does not know after a restart.
#[test]
fn a_pairing_that_cannot_be_saved_ends_on_both_sides() {
    let d = DaemonGuard::start(DaemonOptions::default());
    common::break_trust(&d);
    let peer = stranger(&d);
    let ended = || {
        let device = d.find_device(&peer.id).expect("listed");
        device["paired"] == false && device["why"] == "not_saved"
    };
    peer.send(&Packet::pair_request(packet::now_secs()));
    wait_until("the question", || {
        state(&d, &peer.id) == "requested_by_peer"
    });
    let args = json!({ "id": peer.id });
    let args = args.as_object().expect("args").clone();
    let error = d.ipc_call("accept", args).error.expect("refused");
    assert_eq!(error.why.as_deref(), Some("not_saved"));
    assert!(ended());
    wait_until("our no", || heard(&peer) == [false]);

    // Now we ask, and it says yes.
    assert!(d.run_cli(&["pair", &peer.id]).status.success());
    assert!(!ended(), "a new try");
    peer.send(&Packet::pair_accept());
    wait_until("the end", ended);
    wait_until("our no again", || heard(&peer) == [false, true, false]);
}

/// It was paired before the start, and had no link since then.
fn paired_before() -> (
    DaemonGuard,
    String,
    (CertificateDer<'static>, PrivateKeyDer<'static>),
) {
    let (tmp, id) = (DaemonGuard::new_temp(), "d".repeat(32));
    let cert = write_trusted(&tmp.path().join("data"), &id, "laptop", Some(json!([])));
    let d = DaemonGuard::start_in(tmp, DaemonOptions::default());
    (d, id, cert)
}

#[test]
fn a_paired_device_is_paired_before_its_first_link() {
    let (d, id, _) = paired_before();
    let device = d.find_device(&id).expect("listed");
    let says = ["name", "type", "paired", "pair_state", "connected"].map(|key| &device[key]);
    assert_eq!(
        json!(says),
        json!(["Peer", "laptop", true, "paired", false])
    );
    // Only a paired device may get a right.
    #[cfg(feature = "clipboard")]
    d.choose("allow", &id, &["clipboard"]);
}

/// Our no is for its certificate, so that has to be known without a link.
#[test]
fn who_is_unpaired_before_its_first_link_hears_it_then() {
    let (d, id, cert) = paired_before();
    call(&d, "unpair", json!({ "id": id })).expect("unpaired");
    let peer = RawLinkPeer::connect(&d, &id, "Peer", common::capabilities(), cert);
    wait_until("our no", || heard(&peer) == [false]);
}
