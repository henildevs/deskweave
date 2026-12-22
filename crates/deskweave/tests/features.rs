// SPDX-License-Identifier: GPL-3.0-only

//! The switches and the administrator's policy, without a desktop.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;

use common::{DaemonGuard, DaemonOptions};
use deskweave_core::ipc::ErrorCode;
use serde_json::{Map, Value, json};

fn state(d: &DaemonGuard, id: &str) -> String {
    let list = d.ipc_call("features", Map::new()).result.expect("features");
    let all = list["features"].as_array().expect("list");
    let entry = all.iter().find(|e| e["id"] == id).expect("entry");
    entry["state"].as_str().expect("state").to_owned()
}

fn args(value: Value) -> Map<String, Value> {
    value.as_object().expect("object").clone()
}

fn cli(d: &DaemonGuard, line: &str) -> (bool, String) {
    let out = d.run_cli(&line.split(' ').collect::<Vec<_>>());
    let text = [out.stdout, out.stderr].concat();
    let text = String::from_utf8_lossy(&text).trim().to_owned();
    (out.status.success(), text)
}

#[test]
fn bad_requests_change_nothing() {
    let d = DaemonGuard::start(DaemonOptions::default());
    let before = state(&d, "mdns");
    for (bad, code) in [
        (json!({ "on": true }), ErrorCode::BadArgs),
        (json!({ "id": "mdns" }), ErrorCode::BadArgs),
        (json!({ "id": "mdns", "on": "yes" }), ErrorCode::BadArgs),
        (json!({ "id": "nope", "on": true }), ErrorCode::NotFound),
    ] {
        let err = d.ipc_call("feature", args(bad)).error.expect("error");
        assert_eq!(err.code, code);
    }
    assert_eq!(state(&d, "mdns"), before);
    if cfg!(feature = "clipboard") {
        let mixed = args(json!({ "sync": false, "images": true }));
        let err = d.ipc_call("clipboard", mixed).error.expect("error");
        assert_eq!(err.code, ErrorCode::BadArgs);
    }
    let (ok, text) = cli(&d, "feature on nope");
    assert_eq!(
        (ok, text.as_str()),
        (false, "error: unknown feature 'nope'")
    );
}

#[test]
#[cfg(feature = "mdns")]
fn mdns_turns_off_and_on_while_running() {
    let port = common::free_udp_port();
    let d = DaemonGuard::start(DaemonOptions {
        mdns: true,
        mdns_port: Some(port),
        ..DaemonOptions::default()
    });
    let running = || d.ipc_call("status", Map::new()).result.expect("status")["mdns"] == true;
    assert!(running());
    assert_eq!(cli(&d, "feature off mdns"), (true, "mdns off".to_owned()));
    assert!(!running());
    common::wait_until("the mDNS socket is closed", || {
        std::net::UdpSocket::bind(("0.0.0.0", port)).is_ok()
    });
    assert_eq!(state(&d, "mdns"), "off");
    assert_eq!(cli(&d, "feature on mdns"), (true, "mdns on".to_owned()));
    assert!(running());
}

#[test]
#[cfg(feature = "clipboard")]
fn a_feature_brings_what_it_needs() {
    let d = DaemonGuard::start(DaemonOptions::default());
    let (ok, text) = cli(&d, "clipboard images on");
    assert!(ok, "{text}");
    assert_eq!(
        state(&d, "clipboard"),
        "off",
        "the old command changes one switch"
    );
    let (_, list) = cli(&d, "features");
    assert!(
        list.contains("clipboard-images   off (needs clipboard)"),
        "{list}"
    );

    let (ok, text) = cli(&d, "feature on clipboard-images");
    assert!(ok);
    let expected = "clipboard on, because clipboard-images needs it\nclipboard-images on";
    assert_eq!(text, expected);
    assert_eq!(state(&d, "clipboard"), "on");

    // The images come back with the clipboard.
    assert!(cli(&d, "feature off clipboard").0);
    assert_eq!(state(&d, "clipboard-images"), "needs");
    assert!(cli(&d, "feature on clipboard").0);
    assert_eq!(state(&d, "clipboard-images"), "on");
}

#[test]
#[cfg(feature = "clipboard")]
fn turning_off_works_even_if_it_cannot_be_saved() {
    let d = DaemonGuard::start(DaemonOptions::default());
    assert!(cli(&d, "feature on clipboard").0);
    common::break_config(&d);
    let (ok, text) = cli(&d, "feature off clipboard");
    assert!(ok, "{text}");
    assert!(
        text.contains("warning: it will be on again after a restart"),
        "{text}"
    );
    assert_eq!(state(&d, "clipboard"), "off");
    let (ok, text) = cli(&d, "clipboard images off");
    assert!(ok && text.contains("warning: "), "the old command: {text}");
    // Turning on is not worth a promise that is not kept.
    assert!(!cli(&d, "feature on clipboard").0);
    assert_eq!(state(&d, "clipboard"), "off");
}

#[test]
#[cfg(all(feature = "clipboard", feature = "kvm"))]
fn a_policy_locks_features_off() {
    let tmp = DaemonGuard::new_temp();
    let [config, data, run, policy] =
        ["config", "data", "run", "policy"].map(|d| tmp.path().join(d));
    for dir in [&config, &policy] {
        fs::create_dir(dir).expect("mkdir");
        fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    let saved = json!({ "mdns": true, "clipboard": { "sync": true }, "kvm": { "receive": true } });
    fs::write(config.join("config.json"), saved.to_string()).expect("write config");
    let policy = policy.join("policy.json");
    let off = [
        "mdns",
        "clipboard",
        "files-receive",
        "files-send",
        "kvm-receive",
        "kvm-send",
        "from-the-future",
    ];
    let off = json!({ "off": off });
    fs::write(&policy, off.to_string()).expect("write policy");
    fs::set_permissions(&policy, fs::Permissions::from_mode(0o644)).expect("chmod");
    let opts = DaemonOptions {
        mdns: true, // keeps the helper from writing its own config
        policy: Some(policy),
        ..DaemonOptions::default()
    };
    let mut d = DaemonGuard::start_with_dirs(tmp, opts, config.clone(), data, run);

    let locked = "is turned off by your administrator";
    for line in [
        "feature on clipboard",
        "clipboard on",
        "feature on clipboard-images",
    ] {
        let expected = format!("error: feature 'clipboard' {locked}");
        assert_eq!(cli(&d, line), (false, expected), "{line}");
    }
    for line in [
        "feature on kvm-receive",
        "kvm receive on",
        "kvm receive off",
        "kvm",
    ] {
        let expected = format!("error: feature 'kvm-receive' {locked}");
        assert_eq!(cli(&d, line), (false, expected), "{line}");
    }
    for line in [
        "feature on files-receive",
        "files",
        "files text",
        "files folder /tmp",
    ] {
        let expected = format!("error: feature 'files-receive' {locked}");
        assert_eq!(cli(&d, line), (false, expected), "{line}");
    }
    let (_, list) = cli(&d, "features");
    assert!(list.contains("clipboard          locked off"), "{list}");
    let status = d.ipc_call("status", Map::new()).result.expect("status");
    assert_eq!(status["clipboard"]["sync"], false);
    assert_eq!(status["mdns"], false);
    assert!(
        d.stderr_text()
            .contains("unknown feature: \"from-the-future\"")
    );

    // Changing something else in the same section does not save the lock.
    assert!(cli(&d, "clipboard images off").0);
    let status = d.ipc_call("status", Map::new()).result.expect("status");
    assert_eq!(status["clipboard"]["sync"], false, "and does not start it");
    assert_eq!(d.stop().code(), Some(0));
    let text = fs::read_to_string(config.join("config.json")).expect("read config");
    let after: Value = serde_json::from_str(&text).expect("parse config");
    assert_eq!(after["clipboard"]["sync"], true);
    assert_eq!(after["kvm"]["receive"], true);
}

/// Driving others and being driven are locked one by one.
#[test]
#[cfg(all(feature = "kvm", target_os = "linux"))]
fn a_policy_locks_one_half_of_kvm_and_files() {
    for (locked, other) in [("receive", "send"), ("send", "receive")] {
        let tmp = DaemonGuard::new_temp();
        let folder = tmp.path().join("policy");
        fs::create_dir(&folder).expect("mkdir");
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).expect("chmod");
        let policy = folder.join("policy.json");
        let off = json!({ "off": [format!("kvm-{locked}"), format!("files-{locked}")] });
        fs::write(&policy, off.to_string()).expect("write policy");
        fs::set_permissions(&policy, fs::Permissions::from_mode(0o644)).expect("chmod");
        let opts = DaemonOptions {
            policy: Some(policy),
            ..DaemonOptions::default()
        };
        let d = DaemonGuard::start_in(tmp, opts);
        let (ok, text) = cli(&d, &format!("kvm {locked} on"));
        assert!(
            !ok && text.contains("turned off by your administrator"),
            "{text}"
        );
        let (ok, text) = cli(&d, &format!("kvm {other} on"));
        assert!(ok && text.contains(&format!("{other} on")), "{text}");
        assert!(text.contains(&format!("{locked} off")), "{text}");
        if cfg!(feature = "files") {
            let (ok, text) = cli(&d, &format!("feature on files-{locked}"));
            assert!(!ok && text.contains("by your administrator"), "{text}");
            let (ok, text) = cli(&d, &format!("feature on files-{other}"));
            assert!(ok, "{text}");
            let (ok, text) = cli(&d, "files");
            assert!(ok && text.contains(&format!("{locked}: ")), "{text}");
        }
    }
}

#[test]
fn a_policy_that_cannot_be_trusted_locks_everything() {
    let tmp = DaemonGuard::new_temp();
    let folder = tmp.path().join("policy");
    fs::create_dir(&folder).expect("mkdir");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o777)).expect("chmod");
    let opts = DaemonOptions {
        policy: Some(folder.join("policy.json")),
        ..DaemonOptions::default()
    };
    let d = DaemonGuard::start_in(tmp, opts);
    let list = d.ipc_call("features", Map::new()).result.expect("features");
    for entry in list["features"].as_array().expect("list") {
        assert!(["locked", "not-built"].contains(&entry["state"].as_str().expect("state")));
    }
    assert!(d.stderr_text().contains("every feature is off: the policy"));
}
