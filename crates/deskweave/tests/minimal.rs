// SPDX-License-Identifier: GPL-3.0-only
//! The build without any optional feature (`--no-default-features`).

#![cfg(not(any(
    feature = "mdns",
    feature = "clipboard",
    feature = "files",
    feature = "kvm",
    feature = "notifications",
    feature = "icon",
)))]

mod common;

use std::fs;

use common::peer::write_trusted;
use common::{DaemonGuard, DaemonOptions};
use deskweave_core::ipc::{self, ErrorCode};
use serde_json::{Map, Value, json};

#[test]
fn missing_features_say_so_and_keep_their_settings() {
    let tmp = DaemonGuard::new_temp();
    let dirs = ["config", "data", "run"].map(|name| tmp.path().join(name));
    let [config_dir, data_dir, runtime_dir] = dirs;
    fs::create_dir_all(&config_dir).expect("create config dir");
    let config = json!({
        "deviceName": "Small",
        "mdns": true,
        "clipboard": { "sync": true, "images": true },
        "kvm": { "receive": true },
        "notifications": { "receive": true },
    });
    let id = "0123456789abcdef0123456789abcdef";
    write_trusted(&data_dir, id, "desktop", None);
    let config_file = config_dir.join("config.json");
    fs::write(&config_file, config.to_string()).expect("write config");

    let opts = DaemonOptions {
        mdns: true, // keeps the helper from writing its own config
        ..DaemonOptions::default()
    };
    let mut d = DaemonGuard::start_with_dirs(tmp, opts, config_dir, data_dir, runtime_dir);

    let status = d.ipc_call("status", Map::new()).result.expect("status");
    assert_eq!(status["mdns"], false);
    assert_eq!(status["clipboard"]["sync"], false);
    assert_eq!(status["clipboard"]["backend"], "none");

    for (cmd, setting, id) in [
        ("clipboard", "sync", "clipboard-receive"),
        ("files", "receive", "files-receive"),
        ("send", "paths", "files-send"),
        ("kvm", "receive", "kvm-receive"),
        ("notifications", "receive", "notifications-receive"),
    ] {
        for args in [json!({}), json!({ setting: false })] {
            let args = args.as_object().expect("object").clone();
            let err = d.ipc_call(cmd, args).error.expect("error");
            assert_eq!(err.code, ErrorCode::BadState);
            let expected = format!("feature '{id}' is not built into this program");
            assert_eq!(err.message, expected);
        }
    }

    let args = json!({ "id": id, "features": ["clipboard"] });
    let args = args.as_object().expect("object").clone();
    let err = d.ipc_call("allow", args).error.expect("error");
    let expected = "feature 'clipboard-receive' is not built into this program";
    assert_eq!(
        (err.code, err.message.as_str()),
        (ErrorCode::BadState, expected)
    );
    assert_eq!(d.find_device(id).expect("it")["offers"], json!([]));

    // The switches of an older version became the choice of the device that was paired then.
    let expected = [
        "clipboard-receive",
        "clipboard-send",
        "clipboard-images-receive",
        "clipboard-images-send",
        "kvm-receive",
        "notifications-receive",
    ];
    assert_eq!(d.saved_choice(id), json!(expected));
    d.choose("deny", id, &["be-controlled"]);
    let left: Vec<_> = expected
        .into_iter()
        .filter(|id| *id != "kvm-receive")
        .collect();
    assert_eq!(d.saved_choice(id), json!(left));
    assert_eq!(d.stop().code(), Some(0));
    let saved = fs::read_to_string(&config_file).expect("read config");
    let saved: Value = serde_json::from_str(&saved).expect("parse config");
    assert_eq!(
        (&saved["deviceName"], &saved["mdns"]),
        (&json!("Small"), &json!(true))
    );
    for (section, switch) in [
        ("clipboard", "sync"),
        ("clipboard", "images"),
        ("kvm", "receive"),
        ("notifications", "receive"),
    ] {
        assert_eq!(saved[section][switch], false, "{section} {switch}");
    }
}

/// The whole answer: the window and the command line show the code and the text.
#[test]
fn each_command_that_is_left_out_names_its_feature() {
    let d = DaemonGuard::start(DaemonOptions::default());
    for (cmd, id) in [
        ("send", "files-send"),
        ("files", "files-receive"),
        ("files-text", "files-receive"),
        ("clipboard", "clipboard-receive"),
        ("clipboard-picture", "clipboard-images-receive"),
        ("kvm", "kvm-receive"),
        ("notifications", "notifications-receive"),
    ] {
        let message = format!("feature '{id}' is not built into this program");
        let expected = ipc::err(1, ErrorCode::BadState, message);
        assert_eq!(d.ipc_call(cmd, Map::new()), expected, "{cmd}");
    }
}
