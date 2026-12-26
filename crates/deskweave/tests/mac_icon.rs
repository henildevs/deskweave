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

/// Not only that macOS has no place for it.
fn is_broken(daemon: &DaemonGuard) -> bool {
    let settings = settings(daemon, json!({}));
    settings["iconShown"] == false && settings["iconBroken"] == true
}

/// The real menu bar only in CI.
fn may_use_the_bar() -> bool {
    let thread = std::thread::current();
    let test = thread.name().unwrap_or_default();
    assert!(test.contains("menu_bar"), "CI starts them by this name");
    let may = std::env::var("DESKWEAVE_TEST_ICON").is_ok_and(|on| on == "macos");
    if !may {
        println!("{test}: skipped (requires DESKWEAVE_TEST_ICON=macos)");
    }
    may
}

#[test]
fn a_program_that_breaks_is_not_started_for_ever() {
    breaks_each_time("");
    breaks_each_time("echo '{\"shown\":true}'\n");
}

/// `works`: what it does before that.
fn breaks_each_time(works: &str) {
    let tmp = DaemonGuard::new_temp();
    let [program, starts] = ["icon", "starts"].map(|name| tmp.path().join(name));
    let script = format!("#!/bin/sh\necho \"$1\" >> '{}'\n{works}", starts.display());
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
    wait_until("the second start", || count() >= 2);
    sleep(5 * wait);
    // Read before the log, which tells of a change first.
    let before = count();
    let most = 2 + daemon.network_changes();
    assert!(
        before <= most,
        "nothing else has changed: {before} of {most}"
    );
    wait_until("it says so", || is_broken(&daemon));
    settings(&daemon, json!({ "name": "Attic" }));
    wait_until("one more", || count() > before);
    sleep(5 * wait);
    let after = count();
    let most = 3 + daemon.network_changes();
    assert!(after <= most, "only one for each change: {after} of {most}");
    let versions = fs::read_to_string(&starts).expect("read");
    assert_eq!(versions.lines().next(), Some(env!("CARGO_PKG_VERSION")));
}

#[test]
fn without_its_program_the_app_can_say_so() {
    let daemon = start(Vec::new());
    wait_until("it says so", || is_broken(&daemon));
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

/// The icon as it is on the screen now.
fn picture() -> Vec<u8> {
    let place = ask("get {position, size}").expect("the icon");
    let tmp = DaemonGuard::new_temp();
    let file = tmp.path().join("icon.bmp");
    let mut shot = Command::new("screencapture");
    shot.args(["-x", "-t", "bmp", "-R", &place.replace(' ', "")]);
    assert!(output(shot.arg(&file)).status.success());
    let all = fs::read(&file).expect("a picture");
    // Where the colours begin, four bytes for each pixel.
    let begin = u32::from_le_bytes(all[10..14].try_into().expect("four bytes"));
    all[usize::try_from(begin).expect("small")..].to_vec()
}

/// Whether more is different than what shines through the bar.
fn looks_new<'a>(before: &[u8], now: impl IntoIterator<Item = &'a u8>) -> bool {
    let both = before.iter().zip(now);
    both.filter(|(a, b)| a.abs_diff(**b) > 80).count() > 100
}

/// There macOS would end a program that shows something, and report a crash.
#[test]
fn the_menu_bar_of_another_user_gets_no_icon() {
    if !may_use_the_bar() {
        return;
    }
    let mut icon = Command::new("sudo");
    icon.args(["-n", "-u", "nobody", PROGRAM, env!("CARGO_PKG_VERSION")]);
    let icon = icon.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut icon = icon.stderr(Stdio::piped()).spawn().expect("sudo");
    // Open until the end, else it would end because of that.
    let line = icon.stdin.take();
    wait_until("it ends", || icon.try_wait().expect("asked").is_some());
    drop(line);
    let out = icon.wait_with_output().expect("its end");
    assert!(out.status.success() && out.stdout.is_empty(), "{out:?}");
}

/// No Dock icon, and it does not take the keyboard.
fn is_only_in_the_bar() {
    let front =
        "tell application \"System Events\" to get name of first process whose frontmost is true";
    let front = output(Command::new("osascript").args(["-e", front]));
    assert!(front.status.success(), "{front:?}");
    let front = String::from_utf8_lossy(&front.stdout).into_owned();
    assert_ne!(front.trim(), "deskweave-icon");
    let mut kind = Command::new("lsappinfo");
    kind.args(["info", "-only", "ApplicationType", "-app", "deskweave-icon"]);
    let kind = String::from_utf8_lossy(&output(&mut kind).stdout).into_owned();
    assert!(kind.contains("UIElement"), "{kind}");
}

#[test]
fn the_icon_is_in_the_menu_bar_and_says_how_things_are() {
    if !may_use_the_bar() {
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
    assert!(settings(&daemon, json!({}))["iconBroken"].is_null());
    is_only_in_the_bar();
    let alone = picture();
    let empty = &alone[..4]; // a pixel in a corner
    assert!(looks_new(&alone, empty.iter().cycle()), "the W");

    let press = |entry: &str| {
        let done = ask(&format!("click menu item \"{entry}\" of menu 1"));
        assert!(done.is_some(), "{entry}: {}", entries());
    };
    press(OFF);
    wait_until("all is off", || {
        settings(&daemon, json!({}))["paused"] == true
    });
    wait_until("it says so", || hint() == "Weave: Turned off for now");
    // Not only while macOS shows that something was chosen.
    sleep(Duration::from_secs(1));
    assert!(looks_new(&alone, &picture()), "the sign below the W");
    press(ON);
    wait_until("all is on", || {
        settings(&daemon, json!({}))["paused"] == false
    });
    wait_until("it says that, too", || entries().contains(OFF));
    wait_until("the W alone again", || !looks_new(&alone, &picture()));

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
    if !may_use_the_bar() {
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
