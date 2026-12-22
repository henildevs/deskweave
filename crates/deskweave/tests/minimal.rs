// SPDX-License-Identifier: GPL-3.0-only
//! The build without any optional feature (`--no-default-features`).

#![cfg(not(any(feature = "mdns", feature = "clipboard", feature = "kvm")))]

mod common;

use std::fs;

use common::{DaemonGuard, DaemonOptions};
use deskweave_core::ipc::ErrorCode;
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
        ("clipboard", "sync", "clipboard"),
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

    assert_eq!(d.stop().code(), Some(0));
    let saved = fs::read_to_string(&config_file).expect("read config");
    let saved: Value = serde_json::from_str(&saved).expect("parse config");
    assert_eq!(saved, config);
}
