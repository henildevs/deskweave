// SPDX-License-Identifier: GPL-3.0-only

//! The icon of a Mac: the daemon with made-up programs, and in CI with the real one in the real menu bar.
//! What the daemon says and hears is tested in `mac_icon.rs`.

#![cfg(all(feature = "icon", target_os = "macos"))]

mod common;

use std::fs;
use std::process::{Command, Stdio};
use std::sync::{Mutex, PoisonError};
use std::thread::sleep;
use std::time::{Duration, Instant};

use common::mac_bar::{PROGRAM, ask, programs, runs, shown_there};
use common::put_program::put_program;
use common::{DaemonGuard, DaemonOptions, output, wait_until};
use serde_json::{Value, json};

const OFF: &str = "Turn off for now";
const ON: &str = "Turn on again";

/// There is only one menu bar.
static BAR: Mutex<()> = Mutex::new(());

fn start(env: Vec<(&'static str, String)>) -> DaemonGuard {
    DaemonGuard::start(DaemonOptions {
        icon: true,
        env,
        ..DaemonOptions::default()
    })
}

fn settings(daemon: &DaemonGuard, change: Value) -> Value {
    let answer = daemon.ipc_call("settings", change.as_object().cloned().expect("a map"));
    answer.result.expect("settings")
}

fn shown(daemon: &DaemonGuard) -> Option<bool> {
    settings(daemon, json!({}))["iconShown"].as_bool()
}

/// The real menu bar only in CI.
fn may_use_the_bar(test: &str) -> bool {
    let may = std::env::var("DESKWEAVE_TEST_ICON").is_ok_and(|on| on == "macos");
    if !may {
        println!("{test}: skipped (requires DESKWEAVE_TEST_ICON=macos)");
    }
    may
}

#[test]
fn a_program_that_breaks_at_once_is_not_started_for_ever() {
    let tmp = DaemonGuard::new_temp();
    let [program, starts] = ["icon", "starts"].map(|name| tmp.path().join(name));
    let script = format!("#!/bin/sh\necho \"$1\" >> '{}'\n", starts.display());
    put_program(&program, script);
    let wait = Duration::from_millis(400);
    let daemon = start(vec![
        ("DESKWEAVE_ICON_PROGRAM", program.display().to_string()),
        ("DESKWEAVE_ICON_WAIT_MS", wait.as_millis().to_string()),
    ]);
    let count = || {
        fs::read_to_string(&starts)
            .unwrap_or_default()
            .lines()
            .count()
    };
    wait_until("the second start", || count() == 2);
    assert_eq!(shown(&daemon), Some(false));
    sleep(5 * wait);
    assert_eq!(count(), 2, "nothing has changed");
    settings(&daemon, json!({ "name": "Attic" }));
    wait_until("the third one", || count() == 3);
    sleep(5 * wait);
    assert_eq!(count(), 3, "only one for each change");
    let versions = fs::read_to_string(&starts).expect("read");
    assert_eq!(versions.lines().next(), Some(env!("CARGO_PKG_VERSION")));
}

#[test]
fn without_its_program_the_app_can_say_so() {
    let daemon = start(Vec::new());
    wait_until("it is not shown", || shown(&daemon) == Some(false));
    assert!(programs(&daemon).is_empty());
}

/// Its line hears nothing, and the end of the daemon does not wait for it.
#[test]
fn a_program_that_hangs_goes_with_the_daemon_and_with_the_switch() {
    let tmp = DaemonGuard::new_temp();
    let program = tmp.path().join("icon");
    put_program(
        &program,
        "#!/bin/sh\necho '{\"shown\":true}'\nexec sleep 60\n",
    );
    let mut daemon = start(vec![(
        "DESKWEAVE_ICON_PROGRAM",
        program.display().to_string(),
    )]);
    let one = |daemon: &DaemonGuard| {
        wait_until("it shows it", || shown(daemon) == Some(true));
        programs(daemon).pop().expect("a program")
    };
    let hung = one(&daemon);
    settings(&daemon, json!({ "icon": false }));
    let begin = Instant::now();
    wait_until("it is off", || !runs(&hung));
    assert!(begin.elapsed() < Duration::from_secs(3));
    settings(&daemon, json!({ "icon": true }));
    let hung = one(&daemon);
    assert_eq!(daemon.stop().code(), Some(0));
    assert!(!runs(&hung));
}

#[test]
fn an_icon_of_another_version_ends_without_a_word() {
    for version in [&["0.0.1"][..], &[]] {
        let mut icon = Command::new(PROGRAM);
        icon.args(version)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let mut icon = icon.stderr(Stdio::null()).spawn().expect("the program");
        wait_until("it ends", || icon.try_wait().expect("asked").is_some());
        let out = icon.wait_with_output().expect("its end");
        assert!(out.status.success() && out.stdout.is_empty(), "{out:?}");
    }
}

#[test]
fn the_icon_is_in_the_menu_bar_and_says_how_things_are() {
    if !may_use_the_bar("the_icon_is_in_the_menu_bar") {
        return;
    }
    let _bar = BAR.lock().unwrap_or_else(PoisonError::into_inner);
    let daemon = start(shown_there());
    wait_until("it is seen", || shown(&daemon) == Some(true));
    let hint = || ask("get help").unwrap_or_default();
    let entries = || ask("get name of menu items of menu 1").unwrap_or_default();
    assert_eq!(hint(), "Weave: Nobody is here");
    assert_eq!(
        ask("get description").as_deref(),
        Some("Weave: Nobody is here")
    );
    assert!(entries().contains(OFF), "{}", entries());

    let press = |entry: &str| {
        let done = ask(&format!("click menu item \"{entry}\" of menu 1"));
        assert!(done.is_some(), "{entry}: {}", entries());
    };
    press(OFF);
    wait_until("all is off", || {
        settings(&daemon, json!({}))["paused"] == true
    });
    wait_until("it says so", || hint() == "Weave: Turned off for now");
    press(ON);
    wait_until("all is on", || {
        settings(&daemon, json!({}))["paused"] == false
    });
    wait_until("it says that, too", || entries().contains(OFF));

    let first = programs(&daemon);
    assert_eq!(first.len(), 1);
    let off = settings(&daemon, json!({ "icon": false }));
    assert!(off["iconShown"].is_null(), "{off}");
    wait_until("it is off", || !runs(&first[0]));
    settings(&daemon, json!({ "icon": true }));
    wait_until("it is there again", || shown(&daemon) == Some(true));
    let second = programs(&daemon);
    daemon.signal("-KILL");
    wait_until("it goes with the daemon", || !runs(&second[0]));
}

/// Ends the setting of the test, also when it fails.
struct Hides;

impl Hides {
    fn set(hides: bool) {
        let script = format!(
            "tell application \"System Events\" to tell dock preferences to set autohide menu bar to {hides}"
        );
        let out = output(Command::new("osascript").args(["-e", &script]));
        assert!(out.status.success(), "{out:?}");
    }
}

impl Drop for Hides {
    fn drop(&mut self) {
        Self::set(false);
    }
}

#[test]
fn a_menu_bar_that_hides_itself_is_no_trouble() {
    if !may_use_the_bar("a_menu_bar_that_hides_itself") {
        return;
    }
    let _bar = BAR.lock().unwrap_or_else(PoisonError::into_inner);
    let hides = Hides;
    Hides::set(true);
    sleep(Duration::from_secs(3));
    let daemon = start(shown_there());
    // It must say something, and "no" would stand in the settings for ever.
    wait_until("it says something", || shown(&daemon).is_some());
    let stays = |what: &str| {
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end {
            assert_eq!(shown(&daemon), Some(true), "{what}");
            sleep(Duration::from_millis(100));
        }
    };
    stays("hidden from the start");
    Hides::set(false);
    stays("the bar is back");
    Hides::set(true);
    stays("hidden again");
    drop(hides);
}
