// SPDX-License-Identifier: GPL-3.0-only

mod common;

use std::fs;
use std::thread;
use std::time::Duration;

use common::{DaemonGuard, DaemonOptions, read_mode, wait_until};
use deskweave_core::ipc::ErrorCode;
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
    assert!(trust_a.exists());
    assert!(trust_b.exists());
    assert_eq!(read_mode(&trust_a), 0o600);
    assert_eq!(read_mode(&trust_b), 0o600);
    assert_eq!(b.saved_choice(&a.device_id), serde_json::json!([]));
    assert_eq!(read_mode(&a.data_dir.join("trusted")), 0o700);
    assert_eq!(read_mode(&b.data_dir.join("trusted")), 0o700);
    assert!(a.stderr_text().contains("paired with"));
    assert!(b.stderr_text().contains("paired with"));
}

#[test]
fn pair_reject_leaves_both_unpaired_without_trust_files() {
    let (a, b) = start_pair();
    connect_and_wait(&a, &b);

    assert!(a.run_cli(&["pair", &b.device_id]).status.success());
    wait_until("B sees request", || {
        b.find_device(&a.device_id)
            .is_some_and(|d| d["pair_state"] == "requested_by_peer")
    });

    let out = b.run_cli(&["reject", &a.device_id]);
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "rejected");

    wait_until("both back to not_paired", || {
        a.find_device(&b.device_id)
            .is_some_and(|d| d["pair_state"] == "not_paired")
            && b.find_device(&a.device_id)
                .is_some_and(|d| d["pair_state"] == "not_paired")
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
        a.find_device(&b.device_id)
            .is_some_and(|d| d["pair_state"] == "requested")
            && b.find_device(&a.device_id)
                .is_some_and(|d| d["pair_state"] == "requested_by_peer")
    });

    wait_until("both timed out to not_paired", || {
        a.find_device(&b.device_id)
            .is_some_and(|d| d["pair_state"] == "not_paired")
            && b.find_device(&a.device_id)
                .is_some_and(|d| d["pair_state"] == "not_paired")
    });
}

#[test]
fn peer_initiated_pair_accepted_with_pair_command() {
    let (a, b) = start_pair();
    connect_and_wait(&a, &b);

    assert!(b.run_cli(&["pair", &a.device_id]).status.success());
    wait_until("A sees requested_by_peer", || {
        a.find_device(&b.device_id)
            .is_some_and(|d| d["pair_state"] == "requested_by_peer")
    });

    let out = a.run_cli(&["pair", &b.device_id]);
    assert!(out.status.success());
    says_paired(&String::from_utf8_lossy(&out.stdout), "Beta");

    wait_until("both paired", || {
        a.find_device(&b.device_id)
            .is_some_and(|d| d["pair_state"] == "paired")
            && b.find_device(&a.device_id)
                .is_some_and(|d| d["pair_state"] == "paired")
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

    assert!(a.run_cli(&["pair", &b.device_id]).status.success());
    wait_until("B sees request", || {
        b.find_device(&a.device_id)
            .is_some_and(|d| d["pair_state"] == "requested_by_peer")
    });
    assert!(b.run_cli(&["accept", &a.device_id]).status.success());
    wait_until("both paired", || {
        a.find_device(&b.device_id)
            .is_some_and(|d| d["pair_state"] == "paired")
    });

    let out = a.run_cli(&["ping", &b.device_id]);
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "ping sent");

    wait_until("B received ping", || {
        b.find_device(&a.device_id)
            .is_some_and(|d| d["pings_received"] == 1)
    });
    assert!(b.stderr_text().contains("ping from"));
}

#[test]
fn restart_keeps_pairing_with_pinned_cert() {
    let (mut a, b) = start_pair();
    connect_and_wait(&a, &b);

    assert!(a.run_cli(&["pair", &b.device_id]).status.success());
    wait_until("B sees request", || {
        b.find_device(&a.device_id)
            .is_some_and(|d| d["pair_state"] == "requested_by_peer")
    });
    assert!(b.run_cli(&["accept", &a.device_id]).status.success());
    wait_until("both paired", || {
        a.find_device(&b.device_id)
            .is_some_and(|d| d["pair_state"] == "paired")
            && b.find_device(&a.device_id)
                .is_some_and(|d| d["pair_state"] == "paired")
    });

    let trust_file = a.trusted_path(&b.device_id);
    let record = || -> Value {
        serde_json::from_slice(&fs::read(&trust_file).expect("read")).expect("parse")
    };
    let mut old = record();
    assert_eq!(old["lastAddress"], "127.0.0.1");

    let a_cfg = a.config_dir.clone();
    let a_data = a.data_dir.clone();
    let a_rt = a.runtime_dir.clone();
    let a_id = a.device_id.clone();
    let _ = a.stop();

    thread::sleep(Duration::from_millis(600));
    // As an older version has saved it.
    old.as_object_mut().expect("object").remove("lastAddress");
    fs::write(&trust_file, old.to_string()).expect("write");

    let a2 = DaemonGuard::start_with_dirs(
        DaemonGuard::new_temp(),
        DaemonOptions::default(),
        a_cfg,
        a_data,
        a_rt,
    );
    assert_eq!(a2.device_id, a_id);
    connect_and_wait(&a2, &b);

    assert_eq!(
        a2.find_device(&b.device_id).expect("B")["pair_state"],
        "paired"
    );
    assert_eq!(
        b.find_device(&a2.device_id).expect("A")["pair_state"],
        "paired"
    );
    assert_eq!(
        record()["lastAddress"],
        "127.0.0.1",
        "saved at the connection"
    );
}

#[test]
fn unpair_connected_removes_trust_on_both_sides() {
    let (a, b) = start_pair();
    connect_and_wait(&a, &b);

    assert!(a.run_cli(&["pair", &b.device_id]).status.success());
    wait_until("B sees request", || {
        b.find_device(&a.device_id)
            .is_some_and(|d| d["pair_state"] == "requested_by_peer")
    });
    assert!(b.run_cli(&["accept", &a.device_id]).status.success());
    wait_until("both paired", || {
        a.find_device(&b.device_id)
            .is_some_and(|d| d["pair_state"] == "paired")
    });

    let out = a.run_cli(&["unpair", &b.device_id]);
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "unpaired");

    wait_until("both unpaired", || {
        a.find_device(&b.device_id)
            .is_some_and(|d| d["pair_state"] == "not_paired" && d["paired"] == false)
            && b.find_device(&a.device_id)
                .is_some_and(|d| d["pair_state"] == "not_paired" && d["paired"] == false)
    });
    assert!(!a.trusted_path(&b.device_id).exists());
    assert!(!b.trusted_path(&a.device_id).exists());
}

#[test]
fn unpair_offline_removes_trust_file_and_succeeds() {
    let (a, mut b) = start_pair();
    connect_and_wait(&a, &b);

    assert!(a.run_cli(&["pair", &b.device_id]).status.success());
    wait_until("B sees request", || {
        b.find_device(&a.device_id)
            .is_some_and(|d| d["pair_state"] == "requested_by_peer")
    });
    assert!(b.run_cli(&["accept", &a.device_id]).status.success());
    wait_until("both paired", || {
        a.find_device(&b.device_id)
            .is_some_and(|d| d["pair_state"] == "paired")
    });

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

    // Connect, pair, stop B -> ping offline -> not_connected
    connect_and_wait(&a, &b);
    let mut args = Map::new();
    args.insert("id".to_owned(), json!(b.device_id));
    assert_eq!(
        a.ipc_call("accept", args.clone()).error.expect("err").code,
        ErrorCode::BadState
    );

    assert!(a.run_cli(&["pair", &b.device_id]).status.success());
    wait_until("B sees request", || {
        b.find_device(&a.device_id)
            .is_some_and(|d| d["pair_state"] == "requested_by_peer")
    });
    assert!(b.run_cli(&["accept", &a.device_id]).status.success());
    wait_until("both paired", || {
        a.find_device(&b.device_id)
            .is_some_and(|d| d["pair_state"] == "paired")
    });

    let b_id = b.device_id.clone();
    let _ = b.stop();
    drop(b);

    wait_until("A sees B offline", || {
        a.find_device(&b_id)
            .is_some_and(|d| d["connected"] == false)
    });
    assert_eq!(
        a.ipc_call("ping", args).error.expect("err").code,
        ErrorCode::NotConnected
    );
}

#[test]
fn status_json_reports_ipc_version_device_id_and_tcp_port() {
    let a = DaemonGuard::start(DaemonOptions::default());
    let out = a.run_cli(&["status", "--json"]);
    assert!(out.status.success());
    let val: Value =
        serde_json::from_str(String::from_utf8_lossy(&out.stdout).trim()).expect("valid json");
    assert_eq!(val["ipc"], 3);
    assert_eq!(val["device_id"], a.device_id);
    assert_eq!(val["tcp_port"], a.tcp_port);
    assert_eq!(val["udp_port"], a.udp_port);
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
