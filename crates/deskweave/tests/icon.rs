// SPDX-License-Identifier: GPL-3.0-only

//! The icon in the panel, against a panel of the test's own on a private bus.

#![cfg(all(feature = "icon", target_os = "linux"))]

mod common;

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use common::desktop::{A_MOMENT, Desktop, During, PLASMA, ask_bus, connect, runtime};
use common::panel::{ITEM, ITEM_PATH, MENU, MENU_PATH, Panel, WATCHER, text};
use common::peer::*;
use common::watcher::Watcher;
use common::{DAEMON_BIN, DaemonGuard, DaemonOptions, wait_until};
use deskweave::packet::{self, Packet};
use serde_json::json;
use zbus::zvariant::{ObjectPath, OwnedValue, Value};

const OFF: &str = "Turn off for now";
const QUIT: &str = "Quit (this computer cannot be reached then)";
const FILES: &[&str] = &["files"];

fn options(desktop: &Desktop) -> DaemonOptions {
    DaemonOptions {
        icon: true,
        allow: FILES,
        env: vec![
            ("DBUS_SESSION_BUS_ADDRESS", desktop.address()),
            ("DESKWEAVE_ICON_WAIT_MS", "3000".to_owned()),
        ],
        ..DaemonOptions::default()
    }
}

fn call(daemon: &DaemonGuard, cmd: &str, args: serde_json::Value) -> serde_json::Value {
    let answer = daemon.ipc_call(cmd, args.as_object().cloned().expect("a map"));
    answer
        .result
        .unwrap_or_else(|| panic!("{:?}", answer.error))
}

#[test]
fn the_icon_comes_with_each_panel_and_shows_how_things_are() {
    let desktop = Desktop::without_service();
    let daemon = DaemonGuard::start(options(&desktop));
    // It comes after the daemon.
    let mut panel = Panel::start(&desktop);
    let first = panel.icon.clone();
    assert_eq!(panel.labels(), ["Nobody is here", OFF, QUIT]);
    assert_eq!(panel.hint(), "Nobody is here");

    let about = panel.properties(ITEM_PATH, ITEM);
    assert_eq!(text(&about, "Id"), "deskweave");
    assert_eq!(text(&about, "Status"), "Active");
    let menu = about["Menu"].downcast_ref::<ObjectPath>();
    assert_eq!(menu.expect("a path").as_str(), MENU_PATH);
    let pictures = |panel: &Panel| {
        let pictures = panel.property("IconPixmap");
        Vec::<(i32, i32, Vec<u8>)>::try_from(pictures).expect("pictures")
    };
    let before = pictures(&panel);
    let sizes: Vec<_> = before.iter().map(|p| (p.0, p.1, p.2.len())).collect();
    assert_eq!(sizes, [(22, 22, 1936), (44, 44, 7744)]);
    assert_eq!(panel.properties(MENU_PATH, MENU).len(), 3);

    let rule = "type='signal'";
    let signals = panel
        .runtime
        .block_on(ask_bus(&panel.connection, "AddMatch", &rule));
    signals.expect("an answer");
    let mut messages = panel.messages();
    let peer = RawLinkPeer::connect_and_pair(&daemon, &"c".repeat(32), "my_<b>desk");
    // The panel is told that there is something new.
    let mut told = Vec::new();
    while !["NewIcon", "NewToolTip", "LayoutUpdated"]
        .iter()
        .all(|n| told.contains(n))
    {
        let member = panel
            .next(&mut messages)
            .header()
            .member()
            .map(ToString::to_string);
        told.extend(
            ["NewIcon", "NewToolTip", "LayoutUpdated"]
                .iter()
                .filter(|n| Some(**n) == member.as_deref()),
        );
    }
    drop(messages);
    panel.wait_for_item("Connected: my__bdesk");
    assert_eq!(panel.hint(), "Connected", "no name in it");
    assert_ne!(pictures(&panel), before);
    let label = json!({ "id": peer.id, "label": "Studio" });
    assert!(call(&daemon, "device", label)["connected"] == true);
    panel.wait_for_item("Connected: Studio");
    drop(peer);
    panel.wait_for_item("Nobody is here");

    // Another panel takes over.
    let released = panel.connection.release_name(WATCHER);
    panel.runtime.block_on(released).expect("release");
    panel.take_name();
    assert_eq!(panel.icon, first, "the same connection");

    call(&daemon, "feature", json!({ "id": "icon", "on": false }));
    wait_until("the icon is gone", || {
        panel.call(ITEM_PATH, ITEM, "Activate", &(0, 0)).is_err()
    });
    let mut messages = panel.messages();
    call(&daemon, "feature", json!({ "id": "icon", "on": true }));
    panel.wait_for_icon(&mut messages);
    drop(messages);
    assert_ne!(panel.icon, first);
    assert_eq!(panel.labels(), ["Nobody is here", OFF, QUIT]);
}

/// Whatever a program on the bus sends, only an entry that is there and can be clicked does something.
#[test]
fn only_a_click_on_what_is_offered_counts() {
    let desktop = Desktop::without_service();
    let mut daemon = DaemonGuard::start(options(&desktop));
    let panel = Panel::start(&desktop);
    let quit = panel.wait_for_item(QUIT);
    for event in ["hovered", "opened", "closed", ""] {
        panel.event(quit, event);
    }
    for id in [i32::MIN, -1, 0, 1, 2, 4, 6, 7, 99, 100, 101, i32::MAX] {
        panel.event(id, "clicked");
    }
    let wrong: [(&str, &str, &str); 7] = [
        (MENU_PATH, MENU, "Event"),
        (MENU_PATH, MENU, "GetLayout"),
        (MENU_PATH, MENU, "Quit"),
        (MENU_PATH, ITEM, "Activate"),
        (ITEM_PATH, MENU, "GetLayout"),
        ("/", ITEM, "Activate"),
        (ITEM_PATH, "org.freedesktop.DBus.Properties", "Set"),
    ];
    for (path, interface, method) in wrong {
        let answer = panel.call(path, interface, method, &"x");
        assert!(answer.is_err(), "{path} {interface} {method}");
    }
    // Nor without a body, or with one that is too large to look at.
    let nothing = panel.call(MENU_PATH, MENU, "Event", &());
    assert!(nothing.is_err());
    let click = |_| (quit, "clicked", Value::from(0), 0u32);
    let clicks: Vec<_> = (0..1000).map(click).collect();
    assert!(panel.call(MENU_PATH, MENU, "EventGroup", &clicks).is_err());
    assert_eq!(panel.labels(), ["Nobody is here", OFF, QUIT]);

    let soon = panel.call(MENU_PATH, MENU, "AboutToShowGroup", &vec![0]);
    let soon: (Vec<i32>, Vec<i32>) = soon.expect("it").body().deserialize().expect("numbers");
    assert_eq!(soon, (Vec::new(), Vec::new()));

    let events = vec![
        (99, "clicked", Value::from(0), 0u32),
        (quit, "clicked", Value::from(0), 0u32),
    ];
    let unknown = panel.call(MENU_PATH, MENU, "EventGroup", &events);
    let unknown: Vec<i32> = unknown.expect("it").body().deserialize().expect("numbers");
    assert_eq!(unknown, [99]);
    wait_until("it stops", || !daemon.socket_path().exists());
    assert!(daemon.stop().success());
}

#[test]
#[cfg(feature = "files")]
fn a_transfer_can_be_stopped_in_the_menu() {
    let desktop = Desktop::without_service();
    let daemon = DaemonGuard::start(options(&desktop));
    let panel = Panel::start(&desktop);
    let peer = RawLinkPeer::connect_and_pair(&daemon, &"c".repeat(32), "Desk");
    let file = daemon.tmp.path().join("a.txt");
    fs::write(&file, "text").expect("write");
    panel.wait_for_item("Connected: Desk");
    let new_icons = common::panel::NewIcons::start(&desktop);
    // Nobody fetches it.
    call(&daemon, "send", json!({ "id": peer.id, "paths": [file] }));
    panel.wait_for_item("Stop sending to Desk");
    assert_eq!(panel.hint(), "Something is on its way");
    let label = json!({ "id": peer.id, "label": "Studio" });
    call(&daemon, "device", label);
    panel.wait_for_item("Stop sending to Studio");
    panel.click("Stop sending to Studio");
    wait_until("it is stopped", || {
        panel.labels() == ["Connected: Studio", OFF, QUIT]
    });
    let list = call(&daemon, "files", json!({}));
    assert_eq!(list["transfers"][0]["state"], "cancelled");
    assert_eq!(
        new_icons.count(),
        2,
        "one for each new state, none for another name"
    );
}

/// It says that two come. The second one never does, and nothing else happens.
#[test]
#[cfg(feature = "files")]
fn a_batch_that_stays_away_is_no_longer_on_its_way() {
    let desktop = Desktop::without_service();
    let mut options = options(&desktop);
    let gap = ("DESKWEAVE_FILES_BATCH_GAP_MS", "2000".to_owned());
    options.env.push(gap);
    let daemon = DaemonGuard::start(options);
    let panel = Panel::start(&desktop);
    let peer = RawLinkPeer::connect_and_pair(&daemon, &"c".repeat(32), "Desk");
    let mut packet = Packet::ping(None);
    packet.packet_type = packet::TYPE_SHARE.to_owned();
    let body = json!({ "filename": "a.txt", "numberOfFiles": 2 });
    packet.body = body.as_object().cloned().expect("a map");
    peer.send(&packet);
    panel.wait_for_item("Stop receiving from Desk");
    wait_until("it is over", || {
        panel.labels() == ["Connected: Desk", OFF, QUIT]
    });
}

/// The icon stays during a pause: it is the way back.
#[test]
fn the_menu_turns_everything_off_and_on_again() {
    let desktop = Desktop::without_service();
    let daemon = DaemonGuard::start(options(&desktop));
    let panel = Panel::start(&desktop);
    let _peer = RawLinkPeer::connect_and_pair(&daemon, &"c".repeat(32), "Desk");
    panel.wait_for_item("Connected: Desk");
    let paused = || call(&daemon, "settings", json!({}))["paused"] == true;
    let off = panel.wait_for_item(OFF);
    panel.event(off, "clicked");
    let on = panel.wait_for_item("Turn on again");
    assert!(paused());
    // In a menu that was open before.
    panel.event(off, "clicked");
    thread::sleep(A_MOMENT);
    assert!(paused());
    assert_eq!(panel.labels()[0], "Turned off for now");
    assert_eq!(panel.hint(), "Turned off for now");
    panel.event(on, "clicked");
    panel.wait_for_item(OFF);
    assert!(!paused());
}

/// The library of GNOME and others asks for the menu itself too, which is number 0.
#[test]
fn each_part_of_the_menu_can_be_asked_for() {
    let desktop = Desktop::without_service();
    let _daemon = DaemonGuard::start(options(&desktop));
    let panel = Panel::start(&desktop);
    let quit = panel.wait_for_item(QUIT);
    let group = |ids: &[i32]| {
        let answer = panel.call(
            MENU_PATH,
            MENU,
            "GetGroupProperties",
            &(ids, Vec::<&str>::new()),
        );
        let answer = answer.expect("an answer").body().deserialize();
        let items: Vec<(i32, HashMap<String, OwnedValue>)> = answer.expect("items");
        items
    };
    let all = group(&[]).into_iter().map(|item| text(&item.1, "label"));
    let all: Vec<_> = all.filter(|label| !label.is_empty()).collect();
    assert_eq!(all, panel.labels(), "as in the whole menu");
    let soon = panel.call(MENU_PATH, MENU, "AboutToShow", &0);
    let is_new: bool = soon.expect("it").body().deserialize().expect("yes or no");
    assert!(!is_new);
    let some = group(&[0, quit, 77]);
    assert_eq!((some.len(), some[0].0, some[1].0), (2, 0, quit));
    assert_eq!(text(&some[0].1, "children-display"), "submenu");
    assert_eq!(text(&some[1].1, "label"), QUIT);
    assert_eq!(group(&[]).len(), panel.items().len() + 1);
    let one = |id: i32, name: &str| {
        let answer = panel.call(MENU_PATH, MENU, "GetProperty", &(id, name))?;
        answer.body().deserialize::<OwnedValue>()
    };
    let shown = String::try_from(one(0, "children-display").expect("it"));
    assert_eq!(shown.expect("a text"), "submenu");
    let label = String::try_from(one(quit, "label").expect("it"));
    assert_eq!(label.expect("a text"), QUIT);
    one(77, "label").expect_err("there is none");
}

/// A copy of the daemon with a window next to it, that notes each start, and stays while there is a
/// file `deskweave-ui.stay`.
fn with_window(desktop: &Desktop) -> (DaemonGuard, PathBuf) {
    let tmp = DaemonGuard::new_temp();
    let program = tmp.path().join("deskweaved");
    fs::copy(DAEMON_BIN, &program).expect("copy");
    let window = tmp.path().join("deskweave-ui");
    let script =
        "#!/bin/sh\necho start >> \"$0.log\"\nwhile [ -e \"$0.stay\" ]; do sleep 0.1; done\n";
    fs::write(&window, script).expect("write");
    fs::set_permissions(&window, fs::Permissions::from_mode(0o755)).expect("chmod");
    let options = DaemonOptions {
        program: Some(program),
        ..options(desktop)
    };
    let log = tmp.path().join("deskweave-ui.log");
    (DaemonGuard::start_in(tmp, options), log)
}

#[test]
fn the_window_is_opened_and_its_end_noticed() {
    let desktop = Desktop::without_service();
    let (daemon, log) = with_window(&desktop);
    let panel = Panel::start(&desktop);
    assert_eq!(
        panel.labels(),
        ["Nobody is here", OFF, "Open Deskweave", QUIT]
    );
    let stay = log.with_extension("stay");
    fs::write(&stay, "").expect("write");
    panel.click("Open Deskweave");
    let starts = || fs::read_to_string(&log).unwrap_or_default().lines().count();
    wait_until("the window", || starts() == 1);
    panel.click("Open Deskweave");
    thread::sleep(A_MOMENT);
    assert_eq!(starts(), 1, "it is still starting");
    let pid = daemon.pid().expect("it runs");
    let children = format!("/proc/{pid}/task/{pid}/children");
    let has_no_child = || fs::read_to_string(&children).expect("children").is_empty();
    fs::remove_file(stay).expect("remove");
    wait_until("no dead child is left", has_no_child);
    // A click on the icon itself.
    let answer = panel.call(ITEM_PATH, ITEM, "Activate", &(0, 0));
    answer.expect("an answer");
    wait_until("the second window", || starts() == 2);
    // One that is open comes to the front.
    let window = Watcher::start(&daemon, json!({ "window": true }));
    let mut window = window.expect("watch");
    panel.click("Open Deskweave");
    let front = json!({ "front": true });
    wait_until("it is called", || window.line().as_ref() == Some(&front));
    assert_eq!(starts(), 2);
    wait_until("no dead child is left", has_no_child);
}

#[test]
fn without_a_bus_it_is_silent() {
    let daemon = DaemonGuard::start(DaemonOptions {
        icon: true,
        ..DaemonOptions::default()
    });
    let count = || daemon.stderr_text().matches("no icon in the panel").count();
    wait_until("it says so", || count() == 1);
    let _peer = RawLinkPeer::connect_and_pair(&daemon, &"c".repeat(32), "Desk");
    thread::sleep(Duration::from_millis(600));
    assert_eq!(count(), 1);
}

#[test]
fn the_icon_comes_back_with_the_bus() {
    let mut desktop = Desktop::without_service();
    desktop.stop_bus();
    let start = Instant::now();
    let daemon = DaemonGuard::start(options(&desktop));
    let count = || daemon.stderr_text().matches("no icon in the panel").count();
    wait_until("it says so", || count() == 1);
    // The desktop starts after the daemon. A change is no reason to hurry.
    desktop.start_bus();
    let change = |on| call(&daemon, "settings", json!({ "startAtLogin": on }));
    change(false);
    thread::sleep(A_MOMENT);
    assert!(desktop.connections() == 0 || start.elapsed() > Duration::from_secs(3));
    drop(Panel::start(&desktop));

    // Each loss is told once, and the icon comes back by itself.
    desktop.stop_bus();
    wait_until("it says so again", || count() == 2);
    desktop.start_bus();
    drop(Panel::start(&desktop));

    // After one try in vain it waits for a change.
    desktop.stop_bus();
    wait_until("and again", || count() == 3);
    thread::sleep(TURN);
    desktop.start_bus();
    thread::sleep(TURN);
    assert_eq!(desktop.connections(), 0, "nothing has changed");
    change(false);
    Panel::start(&desktop);
    assert_eq!(count(), 3);
}

/// The window says so then. The icon stays on, and comes with the panel.
#[test]
fn the_window_hears_whether_there_is_a_panel() {
    let mut desktop = Desktop::without_service();
    let daemon = DaemonGuard::start(options(&desktop));
    let mut watcher = Watcher::start(&daemon, json!({})).expect("watch");
    let shown = || call(&daemon, "settings", json!({}))["iconShown"].as_bool();
    wait_until("nobody shows it", || shown() == Some(false));
    // The first look may have been before the answer of the bus.
    watcher.lines();
    let panel = Panel::start(&desktop);
    watcher.hears("settings");
    assert_eq!(shown(), Some(true));
    let released = panel.connection.release_name(WATCHER);
    panel.runtime.block_on(released).expect("release");
    watcher.hears("settings");
    assert_eq!(shown(), Some(false));
    drop(panel);

    // One that is there before the icon.
    let icon = |on: bool| call(&daemon, "settings", json!({ "icon": on }))["iconShown"].clone();
    assert!(icon(false).is_null(), "it is off");
    wait_until("the icon has left", || desktop.connections() == 0);
    let runtime = runtime();
    let panel = runtime.block_on(connect(&desktop.address()));
    let panel = panel.expect("the bus");
    let name = panel.request_name(WATCHER);
    runtime.block_on(name).expect("the name");
    assert!(icon(true).is_null(), "what it knew before does not count");
    wait_until("it is there", || shown() == Some(true));
    desktop.stop_bus();
    wait_until("the bus is gone", || shown() == Some(false));
}

/// A device that wants to connect. The daemon takes one call in 500 ms.
fn ask(daemon: &DaemonGuard, id: &str, name: &str) -> RawLinkPeer {
    thread::sleep(Duration::from_millis(600));
    let id = id.repeat(32);
    let cert = make_cert_with_cn(&id);
    let peer = RawLinkPeer::connect(daemon, &id, name, common::capabilities(), cert);
    peer.send(&Packet::pair_request(packet::now_secs()));
    peer
}

/// A little longer than the time between two pop-ups, see `options`.
const TURN: Duration = Duration::from_millis(3500);

#[test]
fn who_wants_to_connect_is_shown_once_and_look_opens_the_window() {
    let desktop = Desktop::start(PLASMA);
    let (daemon, log) = with_window(&desktop);
    let peer = ask(&daemon, "a", "De<b>sk\u{202e}");
    let shown = desktop.wait_for(1);
    let title = "A computer that calls itself \u{201c}Debsk\u{201d} wants to connect";
    assert_eq!((&*shown.app, &*shown.title), ("Deskweave", title));
    let body = "Compare the code in Deskweave before you accept.";
    assert_eq!(shown.body, body);
    assert_eq!(shown.actions, ["look", "Look"], "and no yes");
    assert!(shown.resident);

    // Only a press of this button on this pop-up, told by the service itself, counts.
    let starts = || fs::read_to_string(&log).unwrap_or_default().lines().count();
    thread::sleep(Duration::from_millis(300));
    desktop.press(shown.id + 1, "look");
    desktop.press(shown.id, "default");
    desktop.press_from_another_program(shown.id, "look");
    thread::sleep(Duration::from_millis(300));
    assert_eq!(starts(), 0);
    wait_until("the window", || {
        desktop.press(shown.id, "look");
        starts() == 1
    });
    wait_until("it is closed", || desktop.closed() == [shown.id]);
    thread::sleep(TURN);
    assert_eq!(desktop.shown().len(), 1, "the same request again");
    drop(peer);
}

#[test]
fn requests_cannot_fill_the_screen() {
    let desktop = Desktop::start(PLASMA);
    let daemon = DaemonGuard::start(options(&desktop));
    let first = ask(&daemon, "a", "One");
    let shown = desktop.wait_for(1);
    assert!(shown.actions.is_empty(), "there is no window to open");
    assert_eq!(shown.body, "To see the code, type:  deskweave devices");
    let _others = ["b", "c"].map(|id| ask(&daemon, id, "Pixel"));
    thread::sleep(TURN);
    assert_eq!(desktop.shown().len(), 1, "one at a time");
    let panel = Panel::start(&desktop);
    assert_eq!(panel.labels()[0], "Nobody is here", "they only ask");
    // The request is over, and so is its pop-up.
    drop(first);
    let second = desktop.wait_for(2);
    assert_eq!(desktop.closed(), [shown.id]);
    let title = "A phone that calls itself \u{201c}Pixel\u{201d} wants to connect";
    assert_eq!(second.title, title);
    // The user closes it.
    desktop.close(second.id, 2);
    thread::sleep(A_MOMENT);
    assert_eq!(desktop.shown().len(), 2, "too soon");
    wait_until("the third", || {
        desktop.close(second.id, 2);
        desktop.shown().len() == 3
    });
}

/// The request is over before the service has said the number of its pop-up.
#[test]
fn a_pop_up_that_comes_too_late_is_closed() {
    let desktop = Desktop::start(PLASMA);
    let daemon = DaemonGuard::start(options(&desktop));
    desktop.during(During::Wait(Duration::from_millis(1500)));
    let peer = ask(&daemon, "a", "Desk");
    let shown = desktop.wait_for(1);
    drop(peer);
    wait_until("it is closed", || desktop.closed() == [shown.id]);
}

/// Its "Look" would do nothing.
#[test]
fn the_pop_up_goes_with_the_icon_and_with_the_daemon() {
    let desktop = Desktop::start(PLASMA);
    let mut daemon = DaemonGuard::start(options(&desktop));
    let _peer = ask(&daemon, "a", "Desk");
    let first = desktop.wait_for(1);
    call(&daemon, "settings", json!({ "icon": false }));
    wait_until("it is closed", || desktop.closed() == [first.id]);
    // This time the daemon stops before it knows the number.
    desktop.during(During::Wait(Duration::from_millis(200)));
    call(&daemon, "settings", json!({ "icon": true }));
    let second = desktop.wait_for(2);
    assert!(daemon.stop().success());
    wait_until("it is closed", || desktop.closed() == [first.id, second.id]);
}

#[test]
fn a_service_that_starts_again_shows_the_next_one() {
    let mut desktop = Desktop::start(PLASMA);
    let daemon = DaemonGuard::start(options(&desktop));
    let _first = ask(&daemon, "a", "One");
    desktop.wait_for(1);
    thread::sleep(A_MOMENT);
    desktop.stop_service();
    desktop.start_service(PLASMA, true);
    let _second = ask(&daemon, "b", "Two");
    thread::sleep(TURN);
    assert!(desktop.wait_for(2).title.contains("Two"));
}

/// Another program answers in place of the notification service, and says that "Look" was pressed.
#[test]
fn an_answer_that_is_not_from_the_service_opens_nothing() {
    let desktop = Desktop::start(PLASMA);
    let (daemon, log) = with_window(&desktop);
    desktop.during(During::Forge);
    let _peer = ask(&daemon, "a", "Desk");
    let shown = desktop.wait_for(1);
    thread::sleep(Duration::from_millis(500));
    desktop.press(shown.id, "look");
    thread::sleep(Duration::from_millis(300));
    assert!(!log.exists());
}
