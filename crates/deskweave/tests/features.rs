// SPDX-License-Identifier: GPL-3.0-only

//! The switches and the administrator's policy, without a desktop.

mod common;

#[cfg(any(unix, feature = "icon"))]
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use common::{DaemonGuard, DaemonOptions};
use deskweave_core::ipc::ErrorCode;
use serde_json::{Map, Value, json};

#[cfg(any(
    feature = "clipboard",
    all(feature = "kvm", target_os = "linux"),
    feature = "icon"
))]
const ID: &str = "0123456789abcdef0123456789abcdef";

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
        let old = args(json!({ "sendConcealed": true, "sync": true }));
        let err = d.ipc_call("clipboard", old).error.expect("error");
        assert_eq!(err.code, ErrorCode::BadArgs);
        let status = d.ipc_call("clipboard", Map::new()).result.expect("status");
        assert_eq!(status["sendConcealed"], false);
    }
    let (ok, text) = cli(&d, "feature on nope");
    let there = "clipboard, files, drag, control, be-controlled, swap-control, notifications";
    let says = format!("error: unknown feature 'nope'; there are: {there}");
    assert!(!ok && text.starts_with(&says), "{text}");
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

    assert!(cli(&d, "pause on").0);
    assert!(!running(), "a pause stops everything");
    assert_eq!(state(&d, "mdns"), "paused");
    assert!(cli(&d, "pause off").0);
    assert!(running());
}

/// Coming from an older version, a switch that is on from the start must not be taken for an old one.
#[test]
#[cfg(feature = "icon")]
fn the_icon_stays_on_and_is_no_right_of_a_device() {
    let tmp = DaemonGuard::new_temp();
    let [config, data, run] = ["config", "data", "run"].map(|d| tmp.path().join(d));
    common::peer::write_trusted(&data, ID, "desktop", None);
    fs::create_dir(&config).expect("mkdir");
    let old = json!({ "mdns": true, "clipboard": { "sync": true } });
    fs::write(config.join("config.json"), old.to_string()).expect("write config");
    let start = |tmp| {
        let opts = DaemonOptions {
            mdns: true, // keeps the helper from writing its own config
            mdns_port: Some(common::free_udp_port()),
            ..DaemonOptions::default()
        };
        DaemonGuard::start_with_dirs(tmp, opts, config.clone(), data.clone(), run.clone())
    };
    let mut d = start(tmp);
    let own = std::mem::replace(&mut d.tmp, DaemonGuard::new_temp());
    d.stop();
    let d = start(DaemonGuard::new_temp());
    assert_eq!(state(&d, "icon"), "on");
    assert_eq!(
        d.saved_choice(ID),
        json!(["clipboard-receive", "clipboard-send"])
    );
    assert_eq!(
        d.find_device(ID).expect("it")["features"]["icon"],
        json!(null)
    );
    let (ok, text) = cli(&d, &format!("allow {ID} icon"));
    assert_eq!(
        (ok, text.as_str()),
        (false, "error: 'icon' is not for one device")
    );

    assert_eq!(cli(&d, "feature off icon"), (true, "icon off".to_owned()));
    let saved = fs::read_to_string(config.join("config.json")).expect("read");
    let saved: Value = serde_json::from_str(&saved).expect("json");
    assert_eq!(
        (&saved["icon"], &saved["mdns"]),
        (&json!(false), &json!(true))
    );
    assert_eq!(cli(&d, "feature on icon"), (true, "icon on".to_owned()));
    drop((d, own));
}

/// A daemon that knows one paired computer, which is away.
#[cfg(feature = "clipboard")]
fn with_a_device(allow: Value) -> DaemonGuard {
    let tmp = DaemonGuard::new_temp();
    common::peer::write_trusted(&tmp.path().join("data"), ID, "desktop", Some(allow));
    DaemonGuard::start_in(tmp, DaemonOptions::default())
}

#[test]
#[cfg(feature = "clipboard")]
fn a_feature_brings_what_it_needs() {
    // So it is saved if the old switches were like this.
    let d = with_a_device(json!(["clipboard-images"]));
    let (_, list) = cli(&d, "features");
    assert!(list.starts_with("clipboard     (off)\n"), "{list}");
    let (_, list) = cli(&d, "devices");
    assert!(list.ends_with("\n  may: nothing yet"), "{list}");

    let (ok, text) = cli(&d, &format!("allow {ID} clipboard-images"));
    let may = "Peer may now:\n  clipboard     share copied text and images, both ways";
    assert_eq!((ok, text.as_str()), (true, may));
    let states = || {
        [
            "clipboard-receive",
            "clipboard-send",
            "clipboard-images-receive",
            "clipboard-images-send",
        ]
        .map(|id| state(&d, id))
    };
    assert_eq!(states(), ["on"; 4]);
    let status = d.ipc_call("clipboard", Map::new()).result.expect("status");
    let why = (status["backend"] == "none").then_some("not_possible");
    assert_eq!(status["why"], json!(why), "{status}");
    let (ok, text) = cli(&d, &format!("deny {ID} clipboard-images"));
    let left = "clipboard (without clipboard-images)";
    let says = format!("Peer may no longer:\n  clipboard-images\nIt may still use: {left}");
    assert_eq!((ok, text), (true, says));
    let (_, list) = cli(&d, "devices");
    assert!(list.ends_with(&format!("\n  may: {left}")), "{list}");
    let (_, list) = cli(&d, "features");
    let line = "clipboard     Peer (without clipboard-images)\n";
    assert!(list.starts_with(line), "{list}");
    assert_eq!(states(), ["on", "on", "off", "off"]);

    // Only one way, with what it needs.
    assert!(cli(&d, &format!("deny {ID} clipboard")).0);
    let (ok, text) = cli(&d, &format!("allow {ID} clipboard-images-send"));
    let one_way = "(without clipboard-receive, clipboard-images-receive)";
    assert!(ok && text.ends_with(one_way), "{text}");
    assert_eq!(states(), ["off", "on", "off", "on"]);

    // The word stands for all of it.
    let (ok, text) = cli(&d, &format!("allow {ID} clipboard"));
    assert_eq!((ok, text.as_str()), (true, may));
    let (ok, text) = cli(&d, &format!("deny {ID} clipboard"));
    let says = "Peer may no longer:\n  clipboard     share copied text and images, both ways\n\
                It may do nothing now.";
    assert_eq!((ok, text.as_str()), (true, says));
    assert_eq!(states(), ["off"; 4]);
    assert_eq!(d.saved_choice(ID), json!([]));
}

#[test]
#[cfg(feature = "clipboard")]
fn taking_away_works_even_if_it_cannot_be_saved() {
    let d = with_a_device(json!(["clipboard", "clipboard-images"]));
    common::break_trust(&d);
    let warning = "warning: it will be on again after a restart";
    let (ok, text) = cli(&d, &format!("deny {ID} clipboard-images"));
    assert!(ok && text.contains(warning), "{text}");
    let (ok, text) = cli(&d, "feature off clipboard");
    assert!(ok && text.contains(warning), "{text}");
    assert_eq!(state(&d, "clipboard-send"), "off");
    // Allowing is not worth a promise that is not kept.
    assert!(!cli(&d, &format!("allow {ID} clipboard")).0);
    assert_eq!(state(&d, "clipboard-send"), "off");

    // The same for a window, and for a setting.
    common::break_config(&d);
    let choice = json!({ "id": ID, "features": ["clipboard"] });
    let concealed = |on: bool| json!({ "sendConcealed": on });
    for (cmd, off) in [("deny", choice.clone()), ("clipboard", concealed(false))] {
        let answer = d.ipc_call(cmd, args(off)).result.expect("taken away");
        assert_eq!(answer["warningWhy"], "not_saved", "{cmd}: {answer}");
    }
    #[cfg(feature = "icon")]
    {
        let answer = d.ipc_call("settings", args(json!({ "icon": false })));
        assert_eq!(answer.result.expect("off")["warningWhy"], "not_saved");
    }
    for (cmd, on) in [("allow", choice), ("clipboard", concealed(true))] {
        let error = d.ipc_call(cmd, args(on)).error.expect("refused");
        assert_eq!(error.why.as_deref(), Some("not_saved"), "{cmd}");
    }
}

/// It may have been given when the right was gone already, and Weave ended before it knew.
#[test]
#[cfg(all(target_os = "linux", feature = "kvm-portal"))]
fn a_start_without_the_right_forgets_the_permissions_of_the_desktop() {
    let (was, no) = (Some("saved"), Some(""));
    // Without a file for the control the one of 0.1 would count. For the capture an empty one is a "no".
    for (is_paused, is_locked, before, after) in [
        (false, false, was, [no, no]),
        (false, true, was, [no, no]),
        (true, false, was, [was, was]),
        (true, true, was, [was, was]),
        (false, false, None, [None, no]),
        (true, false, None, [None, None]),
    ] {
        let tmp = DaemonGuard::new_temp();
        let [config, data, run] = ["config", "data", "run"].map(|d| tmp.path().join(d));
        for dir in [&config, &data] {
            fs::create_dir(dir).expect("mkdir");
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).expect("chmod");
        }
        let saved = json!({ "paused": is_paused });
        fs::write(config.join("config.json"), saved.to_string()).expect("write config");
        let files = ["capture.token", "kvm-restore-token"].map(|name| data.join(name));
        for (file, saved) in files.iter().zip(before.iter().cycle()) {
            fs::write(file, saved).expect("write");
        }
        let policy = tmp.path().join("policy.json");
        let off = json!({ "off": ["kvm-receive", "kvm-send"] });
        fs::write(&policy, off.to_string()).expect("write policy");
        fs::set_permissions(&policy, fs::Permissions::from_mode(0o644)).expect("chmod");
        let opts = DaemonOptions {
            mdns: true, // keeps the helper from writing its own config
            mdns_port: Some(common::free_udp_port()),
            policy: is_locked.then_some(policy),
            ..DaemonOptions::default()
        };
        let mut d = DaemonGuard::start_with_dirs(tmp, opts, config, data, run);
        // It answers when it has begun, and ends when all is on the disk.
        let answer = d.ipc_call("kvm", Map::new());
        assert_eq!(answer.error.is_some(), is_locked);
        assert_eq!(d.stop().code(), Some(0));
        let left = files.map(|file| fs::read_to_string(file).ok());
        let left = left.each_ref().map(Option::as_deref);
        assert_eq!(left, after, "paused: {is_paused}, locked: {is_locked}");
    }
}

#[test]
// Windows keeps the policy in the registry, see `windows_policy.rs`.
#[cfg(all(unix, feature = "clipboard", feature = "kvm"))]
fn a_policy_locks_features_off() {
    let tmp = DaemonGuard::new_temp();
    let [config, data, run, policy] =
        ["config", "data", "run", "policy"].map(|d| tmp.path().join(d));
    for dir in [&config, &policy] {
        fs::create_dir(dir).expect("mkdir");
        fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    // Of an older version. A lock that is lifted later must not have cost the choice.
    let saved = json!({ "mdns": true, "clipboard": { "sync": true }, "kvm": { "receive": true } });
    common::peer::write_trusted(&data, ID, "desktop", None);
    fs::write(config.join("config.json"), saved.to_string()).expect("write config");
    let policy = policy.join("policy.json");
    let off = [
        "mdns",
        "icon",
        "arrivals",
        "clipboard",
        "files-receive",
        "files-send",
        "kvm-receive",
        "kvm-send",
        "screen-look",
        "screen-show",
        "from-the-future",
    ];
    let off = json!({ "off": off });
    fs::write(&policy, off.to_string()).expect("write policy");
    fs::set_permissions(&policy, fs::Permissions::from_mode(0o644)).expect("chmod");
    let start = |tmp, policy| {
        let opts = DaemonOptions {
            mdns: true, // keeps the helper from writing its own config
            mdns_port: Some(common::free_udp_port()),
            policy,
            ..DaemonOptions::default()
        };
        DaemonGuard::start_with_dirs(tmp, opts, config.clone(), data.clone(), run.clone())
    };
    let mut d = start(tmp, Some(policy));

    let locked = "is turned off by your administrator";
    for line in [
        "feature on clipboard",
        &format!("allow {ID} clipboard"),
        &format!("allow {ID} clipboard-images"),
    ] {
        let expected = format!("error: feature 'clipboard-receive' {locked}");
        assert_eq!(cli(&d, line), (false, expected), "{line}");
    }
    for line in [
        "feature on kvm-receive",
        &format!("allow {ID} be-controlled"),
        "kvm",
    ] {
        let expected = format!("error: feature 'kvm-receive' {locked}");
        assert_eq!(cli(&d, line), (false, expected), "{line}");
    }
    for line in [
        &format!("allow {ID} files"),
        "files",
        "files text",
        "files folder /tmp",
    ] {
        let expected = format!("error: feature 'files-receive' {locked}");
        assert_eq!(cli(&d, line), (false, expected), "{line}");
    }
    let (_, list) = cli(&d, "features");
    assert!(list.starts_with("clipboard     (locked off)\n"), "{list}");
    // No switch for what cannot be turned on.
    let settings = d.ipc_call("settings", Map::new()).result.expect("settings");
    assert_eq!(settings["icon"], Value::Null, "{settings}");
    let refusal = d.ipc_call("files", Map::new()).error.expect("an error");
    assert_eq!(refusal.why.as_deref(), Some("policy_locked"));
    let (_, list) = cli(&d, &format!("allow {ID}"));
    assert!(
        list.ends_with("Nothing can be allowed here: deskweave features"),
        "{list}"
    );
    let status = d.ipc_call("status", Map::new()).result.expect("status");
    assert_eq!(status["clipboard"]["sync"], false);
    assert_eq!(status["mdns"], false);
    if cfg!(feature = "icon") {
        let expected = format!("error: feature 'icon' {locked}");
        assert_eq!(cli(&d, "feature on icon"), (false, expected));
    }
    d.wait_for_log("unknown feature: \"from-the-future\"");

    // What is locked can be taken away.
    let (ok, text) = cli(&d, &format!("deny {ID} be-controlled"));
    assert!(ok, "{text}");
    assert_eq!(
        d.saved_choice(ID),
        json!(["clipboard-receive", "clipboard-send"])
    );
    // Changing something else in the same section does not save the lock.
    let concealed = args(json!({ "sendConcealed": true }));
    assert!(d.ipc_call("clipboard", concealed).ok);
    let status = d.ipc_call("status", Map::new()).result.expect("status");
    assert_eq!(status["clipboard"]["sync"], false, "and does not start it");
    let own = std::mem::replace(&mut d.tmp, DaemonGuard::new_temp());
    assert_eq!(d.stop().code(), Some(0));

    let d = start(DaemonGuard::new_temp(), None);
    assert_eq!(state(&d, "clipboard-send"), "on", "the lock is gone");
    assert_eq!(state(&d, "kvm-receive"), "off");
    let status = d.ipc_call("status", Map::new()).result.expect("status");
    assert_eq!(status["mdns"], cfg!(feature = "mdns"));
    drop((d, own));
}

/// Driving others and being driven are locked one by one.
#[test]
#[cfg(all(feature = "kvm", target_os = "linux"))]
fn a_policy_locks_one_half_of_kvm_and_files() {
    for (locked, other, word, other_word) in [
        ("receive", "send", "be-controlled", "control"),
        ("send", "receive", "control", "be-controlled"),
    ] {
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
        common::peer::write_trusted(&tmp.path().join("data"), ID, "desktop", Some(json!([])));
        let d = DaemonGuard::start_in(tmp, opts);
        let (ok, text) = cli(&d, &format!("allow {ID} {word}"));
        assert!(
            !ok && text.contains("turned off by your administrator"),
            "{text}"
        );
        assert!(cli(&d, &format!("allow {ID} {other_word}")).0);
        // What is locked is in no list.
        let offers = d.find_device(ID).expect("it")["offers"].clone();
        let offers = offers.as_array().expect("offers");
        assert!(offers.contains(&json!(other_word)) && !offers.contains(&json!(word)));
        let (ok, text) = cli(&d, "kvm");
        assert!(ok && text.contains(&format!("{other} on")), "{text}");
        assert!(text.contains(&format!("{locked} off")), "{text}");
        let places = |places: Value| d.ipc_call("kvm", args(json!({ "places": places })));
        let placed = places(json!({ "left": ID }));
        if locked == "send" {
            assert_eq!(
                placed.error.expect("locked").why.as_deref(),
                Some("policy_locked")
            );
        } else {
            let status = placed.result.expect("placed");
            let why = (status["capture"] == "none").then_some("not_possible");
            assert_eq!(status["captureWhy"], json!(why), "{status}");
        }
        assert!(places(json!({})).ok, "taking away is always possible");
        if cfg!(feature = "files") {
            let (ok, text) = cli(&d, &format!("allow {ID} files-{locked}"));
            assert!(!ok && text.contains("by your administrator"), "{text}");
            // The word gives what there is.
            let (ok, text) = cli(&d, &format!("allow {ID} files"));
            assert!(ok, "{text}");
            assert_eq!(state(&d, &format!("files-{other}")), "on");
            assert_eq!(state(&d, &format!("files-{locked}")), "locked");
            let (ok, text) = cli(&d, "files");
            assert!(ok && text.contains(&format!("{locked}: ")), "{text}");
        }
    }
}

#[test]
#[cfg(unix)] // the policy of Windows is no file: windows_policy.rs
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
        let state = entry["state"].as_str().expect("state");
        assert!(["locked", "not-built"].contains(&state));
        let why = (state == "locked").then_some("policy_unreadable");
        assert_eq!(entry["why"], json!(why));
    }
    d.wait_for_log("every feature is off: the policy");
}

/// Only a file changes: nothing is started or ended.
#[test]
#[cfg(unix)]
fn starting_at_login_is_one_file_that_the_command_reads_back() {
    let daemon = DaemonGuard::start(DaemonOptions::default());
    let login = |args: &[&str]| {
        let out = daemon.run_cli(&[&["login"], args].concat());
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).expect("utf8")
    };
    let file = if cfg!(target_os = "macos") {
        "Library/LaunchAgents/io.github.withweave.weave.plist"
    } else {
        ".config/autostart/deskweave.desktop"
    };
    let file = daemon.tmp.path().join(file);
    let asked = || {
        let status = daemon.ipc_call("status", Map::new());
        status.result.expect("status")["login_asked"].clone()
    };
    assert_eq!(login(&[]), "start at login: off\n");
    assert_eq!(asked(), false, "showing it is no answer");
    assert!(!file.exists());
    assert_eq!(login(&["on"]), "start at login: on\n");
    let text = fs::read_to_string(&file).expect("read");
    assert!(text.contains(common::DAEMON_BIN), "{text}");
    fs::write(&file, text.replace("deskweaved", "another")).expect("write");
    assert_eq!(login(&[]), "start at login: off\n");
    assert_eq!(login(&["off"]), "start at login: off\n");
    assert!(!file.exists());

    // The same for the window, and the icon.
    let set = |name: &str, value: serde_json::Value| {
        daemon.ipc_call("settings", Map::from_iter([(name.to_owned(), value)]))
    };
    let answer = set("startAtLogin", json!(true)).result.expect("settings");
    assert_eq!(answer["startAtLogin"], true);
    // Whoever switched it is not asked any more.
    assert_eq!(asked(), true);
    let config = fs::read_to_string(daemon.config_dir.join("config.json"));
    assert!(config.expect("read").contains("\"loginAsked\": true"));
    // A switch only where there is an icon; the test's daemon has it off.
    let has_icon = cfg!(feature = "icon");
    assert_eq!(
        answer["icon"],
        if has_icon { json!(false) } else { Value::Null }
    );
    assert!(file.exists());
    let icon = set("icon", json!(true));
    if cfg!(feature = "icon") {
        assert_eq!(icon.result.expect("settings")["icon"], true);
        let config = fs::read_to_string(daemon.config_dir.join("config.json"));
        assert!(config.expect("read").contains("\"icon\": true"));
    } else {
        assert!(!icon.ok, "it is not built in");
    }
    for name in ["startAtLogin", "icon", "loginAsked"] {
        assert!(!set(name, json!("yes")).ok, "{name}");
    }

    // A file lies where the folder goes.
    let folder = file.parent().expect("a folder");
    fs::remove_dir_all(folder).expect("remove");
    fs::write(folder, "").expect("write");
    let refused = set("startAtLogin", json!(true)).error.expect("an error");
    assert_eq!(refused.why.as_deref(), Some("not_saved"));
    assert_eq!(login(&[]), "start at login: off\n");
}

#[test]
#[cfg(target_os = "linux")]
fn the_entry_for_the_login_goes_to_the_users_own_config_folder() {
    let tmp = DaemonGuard::new_temp();
    let own = tmp.path().join("own");
    let daemon = DaemonGuard::start(DaemonOptions {
        env: vec![("XDG_CONFIG_HOME", own.display().to_string())],
        ..DaemonOptions::default()
    });
    assert!(daemon.run_cli(&["login", "on"]).status.success());
    assert!(own.join("autostart/deskweave.desktop").exists());
    assert!(!daemon.tmp.path().join(".config").exists());
}
