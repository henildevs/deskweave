// SPDX-License-Identifier: GPL-3.0-only

//! The icon in the panel, against a panel of the test's own on a private bus.

#![cfg(all(feature = "icon", target_os = "linux"))]

mod common;

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use common::desktop::{A_MOMENT, Desktop, During, PLASMA, ask_bus, connect, runtime};
use common::panel::{ITEM, ITEM_PATH, MENU, MENU_PATH, Panel, WATCHER, text};
use common::peer::*;
use common::put_program::put_program;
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
    assert!(about.contains_key("IconPixmap"));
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
    let begin = Instant::now();
    let unknown = panel.call(MENU_PATH, MENU, "EventGroup", &events);
    let unknown: Vec<i32> = unknown.expect("it").body().deserialize().expect("numbers");
    assert_eq!(unknown, [99]);
    wait_until("it stops", || !daemon.socket_path().exists());
    assert!(daemon.stop().success());
    // It does not wait for an icon that has not heard of the end.
    let took = begin.elapsed();
    assert!(took < Duration::from_secs(2), "{took:?}");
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

/// The portal of a desktop that says no each time it is asked whether the mouse may go.
#[cfg(feature = "kvm-portal")]
struct SaysNo(std::sync::Arc<std::sync::atomic::AtomicUsize>);

#[cfg(feature = "kvm-portal")]
#[zbus::interface(name = "org.freedesktop.portal.InputCapture")]
impl SaysNo {
    fn create_session(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] bus: &zbus::Connection,
        _parent: &str,
        _options: HashMap<String, OwnedValue>,
    ) -> ObjectPath<'static> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let request = "/org/freedesktop/portal/desktop/request/1/weave";
        let (bus, asks) = (bus.clone(), header.sender().expect("a name").to_owned());
        tokio::spawn(async move {
            tokio::time::sleep(A_MOMENT).await;
            let no = (1_u32, HashMap::<&str, Value>::new());
            let part = "org.freedesktop.portal.Request";
            bus.emit_signal(Some(asks), request, part, "Response", &no)
                .await
                .expect("a no");
        });
        ObjectPath::from_static_str_unchecked(request)
    }
}

/// One message for each start, and after it the line in the menu. Both ask again.
#[cfg(feature = "kvm-portal")]
#[test]
fn a_no_of_the_desktop_is_told_once_and_a_click_asks_again() {
    let desktop = Desktop::start(PLASMA);
    desktop.knows("org.freedesktop.portal.Desktop");
    let asked = std::sync::Arc::default();
    let portal = SaysNo(std::sync::Arc::clone(&asked));
    let asked = || asked.load(std::sync::atomic::Ordering::Relaxed);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("a runtime");
    let _portal = runtime.block_on(async {
        zbus::connection::Builder::address(desktop.address().as_str())
            .and_then(|b| b.serve_at("/org/freedesktop/portal/desktop", portal))
            .and_then(|b| b.name("org.freedesktop.portal.Desktop"))
            .expect("a portal")
            .build()
            .await
            .expect("the bus")
    });
    let mut options = options(&desktop);
    options.allow = &["control"];
    options.env.push(("XDG_CURRENT_DESKTOP", "KDE".to_owned()));
    options.wayland_display = Some("nowhere".to_owned());
    let daemon = DaemonGuard::start(options);
    let panel = Panel::start(&desktop);
    let peer = RawLinkPeer::connect_and_pair(&daemon, &"c".repeat(32), "Desk");
    let placed = daemon.run_cli(&["kvm", "place", &peer.id, "right"]);
    assert!(placed.status.success(), "{placed:?}");

    let line = "The mouse stays here. Ask again";
    let is_told = || {
        let shown = desktop.shown();
        shown.into_iter().find(|s| s.title.contains("mouse stays"))
    };
    wait_until("it is told", || is_told().is_some());
    panel.wait_for_item(line);
    let first = asked();
    desktop.press(is_told().expect("the message").id, "default");
    wait_until("the click asks again", || asked() == first + 1);
    let count = desktop.shown().len();
    let icon = |on: bool| call(&daemon, "settings", json!({ "icon": on }));
    icon(false);
    drop(panel);
    icon(true);
    let panel = Panel::start(&desktop);
    panel.wait_for_item(line);
    panel.click(line);
    wait_until("the line asks again", || asked() == first + 2);
    panel.wait_for_item(line);
    thread::sleep(A_MOMENT);
    assert_eq!(desktop.shown().len(), count, "it is told once");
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
    put_program(&program, fs::read(DAEMON_BIN).expect("read"));
    let window = tmp.path().join("deskweave-ui");
    let script =
        "#!/bin/sh\necho start >> \"$0.log\"\nwhile [ -e \"$0.stay\" ]; do sleep 0.1; done\n";
    put_program(&window, script);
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
    assert_eq!(panel.labels(), ["Nobody is here", OFF, "Open Weave", QUIT]);
    let stay = log.with_extension("stay");
    fs::write(&stay, "").expect("write");
    panel.click("Open Weave");
    let starts = || fs::read_to_string(&log).unwrap_or_default().lines().count();
    wait_until("the window", || starts() == 1);
    panel.click("Open Weave");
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
    panel.click("Open Weave");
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

#[test]
fn who_goes_and_is_back_has_one_pop_up_each_time() {
    let desktop = Desktop::start(PLASMA);
    let mut options = options(&desktop);
    options.env.push(("DESKWEAVE_AWAY_MS", "500".to_owned()));
    let daemon = DaemonGuard::start(options);
    let mut peer = pair_calmly(&desktop, &daemon, "a", "Studio");
    peer.hang_up();
    let gone = desktop.wait_for(1);
    assert_eq!(
        (&*gone.title, &*gone.body),
        ("“Studio” is not here any more", "")
    );
    assert!(gone.transient && gone.actions.is_empty() && gone.urgency == 1);
    // Meanwhile it says that it is a phone. What was told of it still counts.
    for name in ["Pixel", "Studio"] {
        peer.name = name.to_owned();
        peer.connect_again(&daemon);
        thread::sleep(Duration::from_millis(300));
    }
    let back = desktop.wait_for(2);
    assert_eq!((&*back.title, back.replaces), ("“Studio” is connected", 0));

    // A phone comes and goes all day.
    let mut phone = pair_calmly(&desktop, &daemon, "b", "Pixel");
    phone.hang_up();
    thread::sleep(Duration::from_secs(2));

    // Off, and nobody hears of what happened meanwhile.
    call(&daemon, "settings", json!({ "arrivals": false }));
    peer.hang_up();
    thread::sleep(Duration::from_secs(2));
    call(&daemon, "settings", json!({ "arrivals": true }));
    thread::sleep(Duration::from_secs(2));
    assert_eq!(titles(&desktop).len(), 2);
    peer.connect_again(&daemon);
    assert_eq!(desktop.wait_for(3).title, "“Studio” is connected");
    // The same while all is turned off for now.
    call(&daemon, "pause", json!({ "on": true }));
    peer.hang_up();
    thread::sleep(Duration::from_secs(2));
    assert_eq!(titles(&desktop).len(), 3);
}

fn titles(desktop: &Desktop) -> Vec<String> {
    desktop
        .shown()
        .into_iter()
        .map(|shown| shown.title)
        .collect()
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
    assert_eq!((&*shown.app, &*shown.title), ("Weave", title));
    let body = "Compare the code in Weave before you accept.";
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

/// The file manager of the test: the files that it is to show, and what lets it come to the front.
#[cfg(feature = "files")]
fn shown_files(desktop: &Desktop, press: impl FnOnce()) -> (Vec<String>, String) {
    let files = shown_files_in(desktop, Duration::from_secs(10), press);
    files.expect("nobody asked")
}

/// `None`: it was not asked for so long after `press`.
#[cfg(feature = "files")]
fn shown_files_in(
    desktop: &Desktop,
    limit: Duration,
    press: impl FnOnce(),
) -> Option<(Vec<String>, String)> {
    use zbus::export::futures_core::Stream;
    let runtime = runtime();
    let bus = runtime.block_on(connect(&desktop.address()));
    let bus = bus.expect("the bus");
    let mut calls = zbus::MessageStream::from(&bus);
    let name = bus.request_name("org.freedesktop.FileManager1");
    runtime.block_on(name).expect("the name");
    press();
    let call = async {
        loop {
            let next = std::future::poll_fn(|cx| std::pin::Pin::new(&mut calls).poll_next(cx));
            let message = next.await.expect("open");
            let message = message.expect("a message");
            if message.header().member().is_some_and(|m| m == "ShowItems") {
                return message.body().deserialize().expect("files and a token");
            }
        }
    };
    let call = async { tokio::time::timeout(limit, call).await };
    runtime.block_on(call).ok()
}

/// Empty files, which need no connection.
#[cfg(feature = "files")]
fn files_come(peer: &RawLinkPeer, names: &[&str]) {
    for name in names {
        let body = json!({ "filename": name, "numberOfFiles": names.len() });
        let body = body.as_object().cloned().expect("a map");
        peer.send(&Packet::new(packet::TYPE_SHARE, body));
    }
}

/// A device that is here from the start, without a pop-up. On a busy computer the question whether it may connect has one
/// before the test says yes. And it gets its rights only after that, which begins its link anew: the daemon takes one call in
/// half a second, and here a computer that is away for so long has gone. Without the icon nobody tells of any of it.
fn pair_calmly(desktop: &Desktop, daemon: &DaemonGuard, id: &str, name: &str) -> RawLinkPeer {
    let icon = |on: bool| call(daemon, "settings", json!({ "icon": on }));
    // It has looked who is here before it says whether there is a panel.
    let has_looked = || call(daemon, "settings", json!({}))["iconShown"].is_boolean();
    wait_until("the icon", has_looked);
    let with_it = desktop.connections();
    icon(false);
    wait_until("the icon has left", || desktop.connections() < with_it);
    let peer = RawLinkPeer::connect_and_pair(daemon, &id.repeat(32), name);
    icon(true);
    wait_until("the icon again", has_looked);
    peer
}

/// A computer that is here, and pop-ups that come one third of a second after each other at the earliest.
#[cfg(feature = "files")]
fn with_files(desktop: &Desktop) -> (DaemonGuard, RawLinkPeer) {
    with_files_and(desktop, &[])
}

#[cfg(feature = "files")]
fn with_files_and(desktop: &Desktop, env: &[(&'static str, &str)]) -> (DaemonGuard, RawLinkPeer) {
    let mut options = options(desktop);
    let env = env.iter().map(|(key, value)| (*key, (*value).to_owned()));
    options.env.extend(env);
    options.env.push(("DESKWEAVE_AWAY_MS", "500".to_owned()));
    let daemon = DaemonGuard::start(options);
    let peer = pair_calmly(desktop, &daemon, "a", "Desk");
    (daemon, peer)
}

#[test]
#[cfg(feature = "files")]
fn files_that_came_have_one_pop_up_that_shows_them() {
    let desktop = Desktop::start(PLASMA);
    let (daemon, peer) = with_files(&desktop);
    files_come(&peer, &["a b.txt", "2", "3"]);
    let first = desktop.wait_for(1);
    let say = (&*first.title, &*first.body);
    assert_eq!(say, ("3 files are in Downloads", "From Desk."));
    assert_eq!(first.actions, ["show", "Show in folder"]);
    assert!(
        !first.transient && first.urgency == 1,
        "it can be read later"
    );
    let press = |id: u32| {
        wait_until("the press counts", || {
            desktop.press(id, "show");
            desktop.closed().last() == Some(&id)
        });
    };
    let folder = daemon.tmp.path().join("Downloads");
    let (files, _) = shown_files(&desktop, || press(first.id));
    let at = |name: &str| format!("file://{}/{name}", folder.display());
    assert_eq!(files, ["a%20b.txt", "2", "3"].map(at));

    // Soon after each other, they share one. And the next one takes its place.
    thread::sleep(A_MOMENT);
    files_come(&peer, &["4"]);
    let second = desktop.wait_for(2);
    assert_eq!(second.title, "1 file is in Downloads");
    files_come(&peer, &["5"]);
    files_come(&peer, &["6", "7"]);
    let third = desktop.wait_for(3);
    assert_eq!(third.title, "3 files are in Downloads");
    wait_until("the one before goes", || {
        desktop.closed().contains(&second.id)
    });

    // The folder is gone by now.
    fs::remove_dir_all(&folder).expect("remove");
    press(third.id);
    assert_eq!(
        desktop.wait_for(4).title,
        "The folder is not there any more"
    );
}

/// A program sends fifty, each for itself. That is one word at the end.
#[test]
#[cfg(feature = "files")]
fn fifty_files_after_each_other_have_one_pop_up() {
    let desktop = Desktop::start(PLASMA);
    let mut options = options(&desktop);
    // One second of quiet, and five between two pop-ups.
    options.env.push(("DESKWEAVE_AWAY_MS", "7500".to_owned()));
    let daemon = DaemonGuard::start(options);
    let peer = pair_calmly(&desktop, &daemon, "a", "Desk");
    for n in 0..50 {
        files_come(&peer, &[&n.to_string()]);
        thread::sleep(Duration::from_millis(150));
    }
    let shown = desktop.wait_for(1);
    assert_eq!(shown.title, "50 files are in Downloads");
    thread::sleep(Duration::from_secs(2));
    assert_eq!(titles(&desktop).len(), 1);
}

#[test]
#[cfg(feature = "files")]
fn a_sender_that_stops_is_told_with_what_is_here() {
    let desktop = Desktop::start(PLASMA);
    let mut options = options(&desktop);
    options.env.push(("DESKWEAVE_AWAY_MS", "500".to_owned()));
    options
        .env
        .push(("DESKWEAVE_FILES_BATCH_GAP_MS", "300".to_owned()));
    let daemon = DaemonGuard::start(options);
    let peer = pair_calmly(&desktop, &daemon, "a", "Desk");
    for name in ["1", "2"] {
        let body = json!({ "filename": name, "numberOfFiles": 5 });
        let body = body.as_object().cloned().expect("a map");
        peer.send(&Packet::new(packet::TYPE_SHARE, body));
    }
    let shown = desktop.wait_for(1);
    let why = "From Desk. 3 have not come. The connection broke off, or it was stopped there.";
    assert_eq!((&*shown.title, &*shown.body), ("2 of 5 files arrived", why));
    assert_eq!(shown.actions, ["show", "Show in folder"]);
}

#[cfg(feature = "files")]
fn goes_while_it_gets_a_file(desktop: &Desktop) -> (DaemonGuard, RawLinkPeer) {
    // Longer than a computer has to be away here, as it is with the real times.
    let waits = [("DESKWEAVE_PAYLOAD_TIMEOUT_MS", "1000")];
    let (daemon, mut peer) = with_files_and(desktop, &waits);
    let file = daemon.tmp.path().join("a.txt");
    fs::write(&file, "text").expect("write");
    call(&daemon, "send", json!({ "id": peer.id, "paths": [file] }));
    wait_until("the offer", || {
        let packets = peer.packets.lock().expect("lock");
        packets.iter().any(|p| p.packet_type == packet::TYPE_SHARE)
    });
    peer.hang_up();
    (daemon, peer)
}

/// The computer goes while it still gets a file. That is noticed only later, and it says why something is missing.
#[test]
#[cfg(feature = "files")]
fn files_are_told_before_their_computer_has_gone() {
    let desktop = Desktop::start(PLASMA);
    let (daemon, mut peer) = goes_while_it_gets_a_file(&desktop);
    desktop.wait_for(2);
    let gone = "\u{201c}Desk\u{201d} is not here any more";
    assert_eq!(titles(&desktop), ["1 file waits for Desk", gone]);
    assert_eq!(desktop.shown()[0].body, "It goes on when Desk is back.");

    // It is back, breaks off once more, and takes the file then. One word for the whole job, and one that it is there.
    let waits = desktop.shown()[0].id;
    peer.connect_again(&daemon);
    let question = |peer: &RawLinkPeer, n: usize| {
        let asks = |p: &&Packet| p.body_bool("rest") == Some(true);
        common::until_some("a question", || {
            let packets = peer.packets.lock().expect("lock");
            packets.iter().filter(asks).nth(n).cloned()
        })
    };
    let fetch = |peer: &RawLinkPeer, question: &Packet| {
        let port = question.payload_port().expect("a port");
        let sock = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect");
        let ck = matching_ck(peer.cert_der.clone(), peer.key_der.clone_key());
        let name = "deskweave".try_into().expect("a name");
        let tls = rustls::ClientConnection::new(raw_client_cfg(ck), name).expect("tls");
        let mut stream = rustls::StreamOwned::new(tls, sock);
        std::io::Write::write_all(&mut stream, &[1]).expect("go on");
        stream
    };
    drop(fetch(&peer, &question(&peer, 0)));
    let mut stream = fetch(&peer, &question(&peer, 1));
    let mut content = String::new();
    std::io::Read::read_to_string(&mut stream, &mut content).expect("the file");
    stream.conn.send_close_notify();
    std::io::Write::flush(&mut stream).expect("saved");
    assert_eq!(content, "text");
    wait_until("the word", || {
        titles(&desktop).contains(&"1 file arrived".to_owned())
    });
    wait_until("the other one is closed", || {
        desktop.closed().contains(&waits)
    });
    let about_waiting = titles(&desktop).into_iter().filter(|t| t.contains("waits"));
    assert_eq!(about_waiting.count(), 1, "once for a job");
}

/// Somebody stops it, and then it does not wait any more.
#[test]
#[cfg(feature = "files")]
fn the_word_about_a_job_that_waits_goes_with_it() {
    let desktop = Desktop::start(PLASMA);
    let (daemon, _peer) = goes_while_it_gets_a_file(&desktop);
    let shown = desktop.wait_for(1);
    assert_eq!(shown.title, "1 file waits for Desk");
    let files = call(&daemon, "files", json!({}));
    call(
        &daemon,
        "files",
        json!({ "cancel": files["transfers"][0]["id"] }),
    );
    wait_until("it is closed", || desktop.closed().contains(&shown.id));
}

/// Whoever was away finds what is missing, also when other files came later from elsewhere.
#[test]
#[cfg(feature = "files")]
fn each_device_has_its_own_pop_up_and_one_about_missing_files_stays() {
    let desktop = Desktop::start(PLASMA);
    let mut options = options(&desktop);
    for (name, value) in [("AWAY", "500"), ("FILES_BATCH_GAP", "300")] {
        let name = format!("DESKWEAVE_{name}_MS");
        options.env.push((name.leak(), value.to_owned()));
    }
    let daemon = DaemonGuard::start(options);
    let [desk, studio] =
        [("a", "Desk"), ("b", "Studio")].map(|(id, name)| pair_calmly(&desktop, &daemon, id, name));
    let body = json!({ "filename": "1", "numberOfFiles": 3 });
    let body = body.as_object().cloned().expect("a map");
    desk.send(&Packet::new(packet::TYPE_SHARE, body));
    let missing = desktop.wait_for(1);
    assert_eq!(missing.title, "1 of 3 files arrived");
    // Both at once: two that came from one, and one from the other.
    files_come(&desk, &["2", "3"]);
    files_come(&studio, &["4"]);
    desktop.wait_for(3);
    let shown = desktop.shown();
    let mut says: Vec<_> = shown.iter().map(|p| (&*p.title, &*p.body)).collect();
    says.remove(0);
    says.sort_unstable();
    let one = ("1 file is in Downloads", "From Studio.");
    let two = ("2 files are in Downloads", "From Desk.");
    assert_eq!(says, [one, two]);
    wait_until("the first of the others goes", || {
        desktop.closed().len() == 1
    });
    assert!(!desktop.closed().contains(&missing.id));
    // They do not become more and more. Who sends many loses its own, not what is said of another one.
    let mut of_studio = Vec::new();
    for n in 0..4 {
        let body = json!({ "filename": format!("x{n}"), "numberOfFiles": 3 });
        let body = body.as_object().cloned().expect("a map");
        studio.send(&Packet::new(packet::TYPE_SHARE, body));
        of_studio.push(desktop.wait_for(4 + n).id);
    }
    wait_until("its oldest goes", || {
        desktop.closed().contains(&of_studio[0])
    });
    assert!(!desktop.closed().contains(&missing.id));
}

/// A slow sender goes on: that some are missing is not true any more then.
#[test]
#[cfg(feature = "files")]
fn what_was_missing_and_comes_after_all_is_told_anew() {
    let desktop = Desktop::start(PLASMA);
    let mut options = options(&desktop);
    for (name, value) in [("AWAY", "500"), ("FILES_BATCH_GAP", "300")] {
        let name = format!("DESKWEAVE_{name}_MS");
        options.env.push((name.leak(), value.to_owned()));
    }
    let daemon = DaemonGuard::start(options);
    let desk = pair_calmly(&desktop, &daemon, "a", "Desk");
    let send = |name: &str| {
        let body = json!({ "filename": name, "numberOfFiles": 3, "totalPayloadSize": 9 });
        let body = body.as_object().cloned().expect("a map");
        desk.send(&Packet::new(packet::TYPE_SHARE, body));
    };
    send("1");
    let missing = desktop.wait_for(1);
    assert_eq!(missing.title, "1 of 3 files arrived");
    send("2");
    send("3");
    assert_eq!(desktop.wait_for(2).title, "3 files are in Downloads");
    wait_until("the old one goes", || desktop.closed() == [missing.id]);
}

/// Of the others it counts, some are still missing.
#[test]
#[cfg(feature = "files")]
fn what_is_missing_of_two_jobs_stays_when_one_goes_on() {
    let desktop = Desktop::start(PLASMA);
    let mut options = options(&desktop);
    // It is told a little more than a second after the last one, so both jobs are in it.
    for (name, value) in [("AWAY", "9000"), ("FILES_BATCH_GAP", "300")] {
        let name = format!("DESKWEAVE_{name}_MS");
        options.env.push((name.leak(), value.to_owned()));
    }
    let daemon = DaemonGuard::start(options);
    let desk = pair_calmly(&desktop, &daemon, "a", "Desk");
    let send = |name: &str, bytes: u64| {
        let body = json!({ "filename": name, "numberOfFiles": 3, "totalPayloadSize": bytes });
        let body = body.as_object().cloned().expect("a map");
        desk.send(&Packet::new(packet::TYPE_SHARE, body));
    };
    send("1", 9);
    thread::sleep(Duration::from_millis(500));
    send("a", 8);
    let missing = desktop.wait_for(1);
    assert_eq!(missing.title, "2 of 6 files arrived");
    send("b", 8);
    send("c", 8);
    assert_eq!(desktop.wait_for(2).title, "3 files are in Downloads");
    thread::sleep(Duration::from_secs(1));
    assert_eq!(desktop.closed(), [0; 0]);
}

/// The other computer chooses for both, right after the number.
#[test]
#[cfg(feature = "files")]
fn what_the_other_computer_shares_is_told_and_change_opens_the_app() {
    let desktop = Desktop::start(PLASMA);
    let (daemon, log) = with_window(&desktop);
    let other = DaemonGuard::start(DaemonOptions {
        device_name: Some("Studio".to_owned()),
        ..DaemonOptions::default()
    });
    let address = format!("127.0.0.1:{}", daemon.tcp_port);
    let link = || {
        let device = other.find_device(&daemon.device_id);
        let is_linked = device.is_some_and(|d| d["connected"] == true);
        if !is_linked {
            other.run_cli(&["connect", &address]);
        }
        is_linked
    };
    wait_until("a link", link);
    common::pair_by_number(&other, &daemon);
    let setup = |what: &str, more: serde_json::Value| {
        let mut args = more;
        (args["id"], args["do"]) = (json!(daemon.device_id), json!(what));
        call(&other, "setup", args)
    };
    let shares = |things: serde_json::Value| {
        link();
        setup("choose", json!({ "things": things, "way": "both" }));
        wait_until("both have it", || {
            link();
            other.find_device(&daemon.device_id).expect("paired")["setup"]["on"] == things
        });
    };
    wait_until("it chooses", || {
        link();
        setup("take", json!({}))["setup"]["asks_here"] == true
    });
    shares(json!(["files"]));
    let shown = desktop.wait_for(1);
    let say = (&*shown.title, &*shown.body);
    assert_eq!(say, ("“Studio” is connected", "Both share: files."));
    assert_eq!(shown.actions, ["look", "Change"]);
    let starts = || fs::read_to_string(&log).unwrap_or_default().lines().count();
    wait_until("the app", || {
        desktop.press(shown.id, "look");
        starts() == 1
    });
    // It is in front and shows that itself.
    let _window = Watcher::start(&daemon, json!({ "window": true }));
    call(&daemon, "front", json!({ "on": true }));
    shares(json!([]));
    shares(json!(["files"]));
    thread::sleep(TURN);
    assert_eq!(titles(&desktop).len(), 1);
}

/// The app says it itself then.
#[test]
#[cfg(feature = "files")]
fn while_the_app_is_in_front_no_pop_up_tells_of_files() {
    let desktop = Desktop::start(PLASMA);
    let (daemon, peer) = with_files(&desktop);
    let window = Watcher::start(&daemon, json!({ "window": true }));
    call(&daemon, "front", json!({ "on": true }));
    files_come(&peer, &["1"]);
    thread::sleep(Duration::from_secs(1));
    assert_eq!(titles(&desktop).len(), 0);
    call(&daemon, "front", json!({ "on": false }));
    files_come(&peer, &["2", "3"]);
    assert_eq!(desktop.wait_for(1).title, "2 files are in Downloads");
    // It ended while it was in front.
    call(&daemon, "front", json!({ "on": true }));
    drop(window);
    thread::sleep(A_MOMENT);
    files_come(&peer, &["4"]);
    assert_eq!(desktop.wait_for(2).title, "1 file is in Downloads");
}

#[test]
#[cfg(feature = "files")]
fn files_that_did_not_get_there_are_told_once() {
    let desktop = Desktop::start(PLASMA);
    // So the link ends before the file is offered. Behind an offer the computer waits for the link to come back.
    let slow = [("DESKWEAVE_DISK_DELAY_MS", "100")];
    let (daemon, mut peer) = with_files_and(&desktop, &slow);
    let file = daemon.tmp.path().join("a.txt");
    fs::write(&file, "text").expect("write");
    // Nobody fetches it, and then the computer goes. That is told after it, without the files.
    call(&daemon, "send", json!({ "id": peer.id, "paths": [file] }));
    peer.hang_up();
    let gone = "To Desk. The connection broke off, or it was stopped there.";
    let first = desktop.wait_for(1);
    assert_eq!((&*first.title, &*first.body), ("1 file was not sent", gone));
    let second = desktop.wait_for(2);
    let say = (&*second.title, &*second.body);
    assert_eq!(say, ("“Desk” is not here any more", ""));

    // It cannot begin. The menu of the file manager does not hear that, but the terminal and the app do.
    let send = |wait: serde_json::Value| {
        let mut args = json!({ "id": peer.id, "paths": [file, daemon.tmp.path()] });
        if !wait.is_null() {
            args["wait"] = wait;
        }
        let args = args.as_object().cloned().expect("a map");
        assert!(daemon.ipc_call("send", args).error.is_some());
    };
    send(json!(true));
    send(json!(null));
    thread::sleep(Duration::from_secs(1));
    assert_eq!(titles(&desktop).len(), 2);
    send(json!(false));
    let third = desktop.wait_for(3);
    let say = (&*third.title, &*third.body);
    assert_eq!(
        say,
        (
            "The 2 files and folders were not sent",
            "To Desk. It is not connected."
        )
    );

    // The terminal waits, and says it.
    peer.connect_again(&daemon);
    assert_eq!(desktop.wait_for(4).title, "“Desk” is connected");
    let args = json!({ "id": peer.id, "paths": [file], "wait": true });
    call(&daemon, "send", args);
    peer.hang_up();
    let last = desktop.wait_for(5);
    let say = (&*last.title, &*last.body);
    assert_eq!(say, ("“Desk” is not here any more", ""));
}

/// Files that another computer drags over the edge. These tests need a screen that can be controlled, so
/// `scripts/desktop-tests.sh` runs them.
#[cfg(feature = "drag")]
mod dragged {
    use super::*;
    use common::desktop::Shown;

    const HOVER: &str = "Let go to put them into Downloads.";

    fn is_skipped() -> bool {
        let is = std::env::var("DESKWEAVE_TEST_KVM").as_deref() != Ok("x11");
        if is {
            println!("skipped (requires DESKWEAVE_TEST_KVM=x11)");
        }
        is
    }

    /// `pause`: the least time between two drags that are shown, in ms.
    fn start(desktop: &Desktop, allow: &'static [&'static str], pause: u32) -> DaemonGuard {
        let mut options = options(desktop);
        options.allow = allow;
        options.env[1].1 = pause.to_string();
        DaemonGuard::start(options)
    }

    fn pair(daemon: &DaemonGuard, id: &str) -> RawLinkPeer {
        let peer = RawLinkPeer::connect_and_pair(daemon, &id.repeat(32), "St<b>udio\u{202e}");
        wait_until("the screen can be controlled", || {
            call(daemon, "kvm", json!({}))["backend"] == "x11"
        });
        peer
    }

    fn say(peer: &RawLinkPeer, packet_type: &str, body: serde_json::Value) {
        let body = body.as_object().cloned().expect("a map");
        peer.send(&Packet::new(packet_type, body));
    }

    fn enter(peer: &RawLinkPeer, route: u32, files: u32) {
        let body = json!({ "route": route, "edge": "left", "files": files });
        say(peer, packet::TYPE_KVM_ENTER, body);
    }

    /// They were let go here. `0`: none will come.
    fn let_go(peer: &RawLinkPeer, route: u32, files: u32) {
        let body = json!({ "route": route, "files": files });
        say(peer, packet::TYPE_KVM_PING, body);
    }

    /// One of `files` empty files, which need no connection.
    fn file(peer: &RawLinkPeer, name: &str, files: u32) {
        let body = json!({ "filename": name, "numberOfFiles": files });
        say(peer, packet::TYPE_SHARE, body);
    }

    /// Without those that ask about pairing: on a slow computer the icon sees that, too.
    fn about_files(desktop: &Desktop) -> Vec<Shown> {
        let mut shown = desktop.shown();
        shown.retain(|s| !s.title.ends_with("wants to connect"));
        shown
    }

    fn closed(desktop: &Desktop) -> Vec<u32> {
        let shown = about_files(desktop);
        let mut closed = desktop.closed();
        closed.retain(|id| shown.iter().any(|s| s.id == *id));
        closed
    }

    /// Waits until this is the newest that is shown.
    fn wait_for(desktop: &Desktop, title: &str, body: &str) -> Shown {
        wait_until(&format!("{title}: {body}"), || {
            let shown = about_files(desktop);
            shown
                .last()
                .is_some_and(|s| s.title == title && s.body == body)
        });
        about_files(desktop).pop().expect("one")
    }

    /// Nothing more is said of it: the last word came twice.
    fn wait_until_calm(desktop: &Desktop) {
        wait_until("nothing more is said", || {
            let shown = about_files(desktop);
            let [.., a, b] = &shown[..] else { return false };
            (a.urgency, b.urgency, &a.body) == (1, 1, &b.body)
        });
    }

    /// It did not take the place of one that said something else.
    fn is_own(desktop: &Desktop, it: &Shown) -> bool {
        let shown = about_files(desktop);
        let first = shown.iter().find(|s| s.id == it.id).expect("it is there");
        (first.replaces, &first.title) == (0, &it.title)
    }

    #[test]
    fn dragged_files_have_one_pop_up_until_they_are_shown() {
        if is_skipped() {
            return;
        }
        let desktop = Desktop::start(PLASMA);
        let daemon = start(&desktop, &["files", "be-controlled"], 3000);
        let peer = pair(&daemon, "a");
        enter(&peer, 1, 3);
        let hover = wait_for(&desktop, "3 files from Stbudio", HOVER);
        assert!(hover.actions.is_empty());
        assert_eq!(hover.urgency, 2, "also over a film that fills the screen");
        let_go(&peer, 1, 3);
        // It says so by itself when they need long.
        wait_for(&desktop, "3 files from Stbudio", "On the way to Downloads.");
        for name in ["a b.txt", "2", "3"] {
            file(&peer, name, 3);
        }
        let end = wait_for(&desktop, "3 files are in Downloads", "From Stbudio.");
        assert_eq!(end.actions, ["show", "Show in folder"]);
        let shown = about_files(&desktop);
        assert!(shown.iter().all(|s| s.id == hover.id), "{shown:?}");
        // What is urgent stays until somebody closes it. For GNOME that ends with the second calm one.
        let urgency: Vec<_> = shown.iter().map(|s| (s.urgency, &*s.body)).collect();
        let way = (1, "On the way to Downloads.");
        assert_eq!(urgency, [(2, HOVER), way, way, (1, "From Stbudio.")]);
        // Going home changes nothing any more.
        say(&peer, packet::TYPE_KVM_LEAVE, json!({ "route": 1 }));

        let (files, token) = shown_files(&desktop, || {
            wait_until("the press counts", || {
                desktop.token(end.id, "front");
                desktop.press(end.id, "show");
                closed(&desktop) == [end.id]
            });
        });
        let folder = daemon.tmp.path().join("Downloads");
        let at = |name: &str| format!("file://{}/{name}", folder.display());
        assert_eq!(files, ["a%20b.txt", "2", "3"].map(at));
        assert_eq!(token, "front");
    }

    #[test]
    fn dragged_files_are_not_told_again_by_a_new_icon() {
        if is_skipped() {
            return;
        }
        let desktop = Desktop::start(PLASMA);
        let daemon = start(&desktop, &["files", "be-controlled"], 100);
        let peer = pair(&daemon, "a");
        enter(&peer, 1, 1);
        let_go(&peer, 1, 1);
        file(&peer, "a", 1);
        let end = wait_for(&desktop, "1 file is in Downloads", "From Stbudio.");
        let icon = |on: bool| call(&daemon, "settings", json!({ "icon": on }));
        icon(false);
        wait_until("it goes with the icon", || closed(&desktop) == [end.id]);
        wait_until("the icon has left", || desktop.connections() == 1);
        let before = about_files(&desktop).len();
        icon(true);
        wait_until("the icon is back", || desktop.connections() == 2);
        enter(&peer, 2, 2);
        wait_for(&desktop, "2 files from Stbudio", HOVER);
        assert_eq!(about_files(&desktop).len(), before + 1);
    }

    #[test]
    fn dragged_files_are_not_mixed_with_others() {
        if is_skipped() {
            return;
        }
        let desktop = Desktop::start(PLASMA);
        let daemon = start(&desktop, &["files", "be-controlled"], 100);
        let peer = pair(&daemon, "a");
        // The second one never comes.
        file(&peer, "old", 2);
        wait_until("the first one is here", || {
            call(&daemon, "files", json!({}))["transfers"][0]["filesDone"] == 1
        });
        thread::sleep(Duration::from_millis(1100));
        enter(&peer, 1, 1);
        let_go(&peer, 1, 1);
        file(&peer, "a", 1);
        wait_for(&desktop, "1 file is in Downloads", "From Stbudio.");

        // What comes together with "let go", but before it, is not the drop.
        enter(&peer, 2, 2);
        wait_for(&desktop, "2 files from Stbudio", HOVER);
        let packet = |packet_type: &str, body: serde_json::Value| {
            let body = body.as_object().cloned().expect("a map");
            Packet::new(packet_type, body)
        };
        let ordinary = json!({ "filename": "ordinary" });
        peer.send_together(&[
            packet(packet::TYPE_SHARE, ordinary),
            packet(packet::TYPE_KVM_PING, json!({ "route": 2, "files": 2 })),
        ]);
        for name in ["b", "c"] {
            file(&peer, name, 2);
        }
        wait_for(&desktop, "2 files are in Downloads", "From Stbudio.");
    }

    #[test]
    fn dragged_files_and_a_pop_up_that_is_gone() {
        if is_skipped() {
            return;
        }
        let mut desktop = Desktop::start(PLASMA);
        let daemon = start(&desktop, &["files", "be-controlled"], 100);
        let peer = pair(&daemon, "a");
        enter(&peer, 1, 2);
        wait_for(&desktop, "2 files from Stbudio", HOVER);
        // The icon has read the number.
        thread::sleep(A_MOMENT);
        desktop.stop_service();
        desktop.start_service(PLASMA, true);
        let_go(&peer, 1, 2);
        for name in ["a", "b"] {
            file(&peer, name, 2);
        }
        let end = wait_for(&desktop, "2 files are in Downloads", "From Stbudio.");
        assert!(is_own(&desktop, &end), "the old one is gone");

        let mut route = 2;
        let mut next = |between: &dyn Fn(u32)| {
            route += 1;
            enter(&peer, route, route);
            let hover = wait_for(&desktop, &format!("{route} files from Stbudio"), HOVER);
            between(hover.id);
            let_go(&peer, route, 1);
            file(&peer, "c", 1);
            let end = wait_for(&desktop, "1 file is in Downloads", "From Stbudio.");
            (hover, end)
        };
        // The user closes it. That counts as soon as the icon knows who shows it: later in each round.
        let mut pause = Duration::ZERO;
        wait_until("a new one", || {
            pause += Duration::from_millis(200);
            let (_, end) = next(&|id| {
                thread::sleep(pause);
                desktop.close(id, 2);
            });
            is_own(&desktop, &end)
        });
        wait_until_calm(&desktop);
        // The desktop does not show it after all.
        desktop.during(During::Refuse);
        assert!(is_own(&desktop, &next(&|_| {}).1));
        wait_until_calm(&desktop);
        // It does not know the one that the last news is to go into. So the same comes as a new one.
        enter(&peer, 1000, 2);
        let hover = wait_for(&desktop, "2 files from Stbudio", HOVER);
        let_go(&peer, 1000, 1);
        wait_for(&desktop, "2 files from Stbudio", "On the way to Downloads.");
        wait_until_calm(&desktop);
        desktop.during(During::Refuse);
        file(&peer, "c", 1);
        let there = "1 file is in Downloads";
        wait_until("it is told again", || {
            let shown = about_files(&desktop);
            let mut ends = shown.iter().rev().filter(|s| s.title == there);
            // Before that one, the one that was refused.
            ends.any(|s| s.replaces == 0) && ends.next().is_some_and(|s| s.replaces == hover.id)
        });
    }

    #[test]
    fn dragged_files_and_a_service_that_never_changes_a_pop_up() {
        if is_skipped() {
            return;
        }
        let desktop = Desktop::start(PLASMA);
        let daemon = start(&desktop, &["files", "be-controlled"], 100);
        let peer = pair(&daemon, "a");
        desktop.during(During::RefuseChanges);
        enter(&peer, 1, 1);
        let_go(&peer, 1, 1);
        file(&peer, "a", 1);
        let there = "1 file is in Downloads";
        wait_until("it is told in a new one", || {
            let shown = about_files(&desktop);
            shown.iter().any(|s| (&*s.title, s.replaces) == (there, 0))
        });
        thread::sleep(Duration::from_secs(1));
        let shown = about_files(&desktop);
        assert!(shown.len() <= 6, "{} for one file", shown.len());
        let loud = shown.iter().filter(|s| s.urgency == 2).count();
        assert_eq!(loud, 1, "{shown:?}");
        // Only the newest one stays. The others would say for ever that the files are still to come.
        let mut there: Vec<_> = shown.iter().filter(|s| s.replaces == 0).collect();
        let newest = there.pop().expect("one");
        assert!(!there.is_empty(), "{shown:?}");
        let closed = closed(&desktop);
        assert!(there.iter().all(|s| closed.contains(&s.id)), "{shown:?}");
        assert!(!closed.contains(&newest.id), "{shown:?}");
    }

    #[test]
    fn dragged_files_when_the_first_of_two_is_stopped() {
        if is_skipped() {
            return;
        }
        let desktop = Desktop::start(PLASMA);
        let daemon = start(&desktop, &["files", "be-controlled"], 100);
        let peer = pair(&daemon, "a");
        // Both are let go before the first file comes.
        for (route, files) in [(1, 2), (2, 1)] {
            enter(&peer, route, files);
            let_go(&peer, route, files);
        }
        file(&peer, "a", 2);
        wait_until("the first one is stopped", || {
            let list = call(&daemon, "files", json!({}));
            let args = json!({ "cancel": list["transfers"][0]["id"] });
            let args = args.as_object().cloned().expect("a map");
            daemon.ipc_call("files", args).ok
        });
        // The icon looks in between.
        thread::sleep(Duration::from_secs(1));
        file(&peer, "b", 1);
        wait_for(&desktop, "1 file is in Downloads", "From Stbudio.");
    }

    /// Its files are not told either: the program forgets it when enough others have come.
    #[test]
    fn dragged_files_that_were_stopped_are_never_told_again() {
        if is_skipped() {
            return;
        }
        let desktop = Desktop::start(PLASMA);
        let daemon = start(&desktop, &["files", "be-controlled"], 100);
        let peer = pair(&daemon, "a");
        enter(&peer, 1, 3);
        let shown = wait_for(&desktop, "3 files from Stbudio", HOVER);
        let_go(&peer, 1, 3);
        file(&peer, "a", 3);
        let mut stopped = json!(null);
        wait_until("it is stopped", || {
            stopped = call(&daemon, "files", json!({}))["transfers"][0]["id"].clone();
            let args = json!({ "cancel": stopped });
            let args = args.as_object().cloned().expect("a map");
            daemon.ipc_call("files", args).ok
        });
        wait_until("it goes", || closed(&desktop).contains(&shown.id));
        let told = about_files(&desktop).len();
        for _ in 0..21 {
            file(&peer, "b", 1);
        }
        wait_until("it is forgotten", || {
            let list = call(&daemon, "files", json!({}));
            let list = list["transfers"].as_array().expect("a list");
            list.iter()
                .all(|t| t["id"] != stopped && t["state"] == "done")
        });
        // Longer than a drop may need to begin.
        thread::sleep(Duration::from_secs(11));
        // Only the others are told, which nobody dragged.
        for shown in &about_files(&desktop)[told..] {
            assert!(shown.title.ends_with("in Downloads"), "{shown:?}");
        }
        enter(&peer, 2, 1);
        let_go(&peer, 2, 1);
        file(&peer, "c", 1);
        wait_for(&desktop, "1 file is in Downloads", "From Stbudio.");
    }

    /// Another program answers when the pop-up is changed, and says that its button was pressed.
    #[test]
    fn dragged_files_and_a_change_that_another_program_answers() {
        if is_skipped() {
            return;
        }
        let desktop = Desktop::start(PLASMA);
        let daemon = start(&desktop, &["files", "be-controlled"], 100);
        let peer = pair(&daemon, "a");
        enter(&peer, 1, 2);
        wait_for(&desktop, "2 files from Stbudio", HOVER);
        // The icon knows by now who shows it.
        thread::sleep(A_MOMENT);
        let asked = shown_files_in(&desktop, Duration::from_secs(1), || {
            desktop.during(During::Forge);
            let_go(&peer, 1, 1);
            file(&peer, "a", 1);
            wait_for(&desktop, "1 file is in Downloads", "From Stbudio.");
            wait_until_calm(&desktop);
        });
        assert!(asked.is_none(), "{asked:?}");
    }

    #[test]
    fn dragged_files_and_a_slow_disk_that_says_the_folder_late() {
        if is_skipped() {
            return;
        }
        let desktop = Desktop::start(PLASMA);
        let mut options = options(&desktop);
        options.allow = &["files", "be-controlled"];
        options
            .env
            .push(("DESKWEAVE_DISK_DELAY_MS", "3000".to_owned()));
        let daemon = DaemonGuard::start(options);
        let peer = pair(&daemon, "a");
        enter(&peer, 1, 2);
        thread::sleep(A_MOMENT);
        enter(&peer, 2, 3);
        wait_for(&desktop, "3 files from Stbudio", HOVER);
        assert_eq!(about_files(&desktop).len(), 1, "the first one was over");
    }

    #[test]
    fn dragged_files_that_do_not_arrive_say_why() {
        one_of_three_fails(false, false);
    }

    #[test]
    fn dragged_files_that_go_on_after_one_has_failed() {
        one_of_three_fails(true, false);
    }

    #[test]
    fn dragged_files_that_go_on_when_the_user_has_closed_it() {
        one_of_three_fails(true, true);
    }

    /// `is_late`: the third one is announced when the second one has failed, and that is said already. `is_closed`: and
    /// the user has read it.
    fn one_of_three_fails(is_late: bool, is_closed: bool) {
        if is_skipped() {
            return;
        }
        let desktop = Desktop::start(PLASMA);
        let daemon = start(&desktop, &["files", "be-controlled"], 100);
        let peer = pair(&daemon, "a");
        // The end comes before the desktop has said the number of the pop-up.
        desktop.during(During::Wait(Duration::from_secs(1)));
        enter(&peer, 1, 3);
        let hover = wait_for(&desktop, "3 files from Stbudio", HOVER);
        let_go(&peer, 1, 3);
        // With the size of all: without it nobody knows of a late one whether it belongs to them.
        let of_three =
            |name: &str| json!({ "filename": name, "numberOfFiles": 3, "totalPayloadSize": 5 });
        say(&peer, packet::TYPE_SHARE, of_three("a"));
        // The second one cannot be fetched: it has no port. The third one comes all the same.
        let mut packet = Packet::ping(None);
        packet.packet_type = packet::TYPE_SHARE.to_owned();
        packet.body = of_three("b").as_object().cloned().expect("a map");
        packet.payload_size = Some(5);
        peer.send(&packet);
        if is_late {
            let why = "From Stbudio. 2 did not. Something went wrong on the way.";
            wait_for(&desktop, "1 of 3 files arrived", why);
        }
        if is_closed {
            // Its number comes a second later.
            thread::sleep(Duration::from_secs(2));
            desktop.close(hover.id, 2);
            thread::sleep(A_MOMENT);
        }
        say(&peer, packet::TYPE_SHARE, of_three("c"));
        let why = "From Stbudio. 1 did not. Something went wrong on the way.";
        let end = wait_for(&desktop, "2 of 3 files arrived", why);
        if is_closed {
            // What was read is not true any more. So it comes once more, and only once.
            assert_eq!(end.replaces, 0);
            thread::sleep(Duration::from_secs(4));
            let shown = about_files(&desktop);
            assert!(shown.iter().all(|s| [hover.id, end.id].contains(&s.id)));
            return;
        }
        assert_eq!(end.id, hover.id);
        assert_eq!(
            end.actions,
            ["show", "Show in folder"],
            "the one that is here"
        );
        // The third one goes on as a transfer of its own, but it is told already: no second pop-up is about it.
        thread::sleep(Duration::from_secs(4));
        let shown = about_files(&desktop);
        assert!(shown.iter().all(|s| s.id == hover.id), "{shown:?}");
        // The next drag has its own: GNOME may have kept the first one back, and then shows no change of it.
        enter(&peer, 2, 1);
        let body = "Let go to put it into Downloads.";
        let next = wait_for(&desktop, "1 file from Stbudio", body);
        assert_eq!(next.replaces, 0);
        wait_until("the old one goes", || closed(&desktop) == [hover.id]);
    }

    #[test]
    fn dragged_files_three_times_quickly_are_told_three_times() {
        if is_skipped() {
            return;
        }
        let desktop = Desktop::start(PLASMA);
        let mut options = options(&desktop);
        options.allow = &["files", "be-controlled"];
        options.env.remove(1); // as people have it
        let daemon = DaemonGuard::start(options);
        let peer = pair(&daemon, "a");
        let begin = Instant::now();
        // Nobody waits for a pop-up, and the files come only after the last one.
        for route in 1..=3 {
            enter(&peer, route, route);
            let_go(&peer, route, route);
            say(&peer, packet::TYPE_KVM_LEAVE, json!({ "route": route }));
        }
        for (count, name) in [(1, "a"), (2, "b"), (2, "c"), (3, "d"), (3, "e"), (3, "f")] {
            file(&peer, name, count);
        }
        let is_told = |title: &str| {
            let shown = about_files(&desktop);
            let calm = shown.iter().filter(|s| s.title == title && s.urgency == 1);
            calm.count() == 2
        };
        for title in ["1 file is", "2 files are", "3 files are"] {
            let title = format!("{title} in Downloads");
            wait_until(&title, || is_told(&title));
        }
        assert!(
            begin.elapsed() < Duration::from_secs(9),
            "not one each 10 seconds"
        );
        let shown = about_files(&desktop);
        let new: Vec<_> = shown.iter().filter(|s| s.replaces == 0).collect();
        assert_eq!(new.len(), 3, "{shown:?}");
        assert!(new.iter().all(|s| s.urgency == 2), "{shown:?}");
        let old: Vec<_> = new[..2].iter().map(|s| s.id).collect();
        wait_until("only the last one stays", || closed(&desktop) == old);
    }

    /// The daemon fetches a file of 100 bytes. What is written into the answer comes there.
    fn large_file(
        peer: &RawLinkPeer,
    ) -> rustls::StreamOwned<rustls::ServerConnection, std::net::TcpStream> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("an address").port();
        let mut packet = Packet::ping(None);
        packet.packet_type = packet::TYPE_SHARE.to_owned();
        let body = json!({ "filename": "large", "numberOfFiles": 1, "totalPayloadSize": 100 });
        packet.body = body.as_object().cloned().expect("a map");
        packet.payload_size = Some(100);
        let info = json!({ "port": port });
        packet.payload_transfer_info = info.as_object().cloned();
        peer.send(&packet);
        let config = raw_server_cfg(peer.cert_der.clone(), peer.key_der.clone_key());
        let mut call = None;
        wait_until("it is fetched", || {
            call = listener.accept().ok();
            call.is_some()
        });
        let (call, _) = call.expect("a call");
        call.set_nonblocking(false).expect("blocking");
        let limit = Some(Duration::from_secs(8));
        call.set_read_timeout(limit).expect("a limit");
        let tls = rustls::ServerConnection::new(config).expect("tls");
        rustls::StreamOwned::new(tls, call)
    }

    /// This sender lists `deskweave.files.saved`. So it says goodbye and reads until the answer, as Weave does.
    /// What it does not read can become a reset, and that can take away the last bytes.
    fn is_saved(mut file: rustls::StreamOwned<rustls::ServerConnection, std::net::TcpStream>) {
        use std::io::{Read, Write};
        file.conn.send_close_notify();
        file.flush().expect("flush");
        file.read_to_end(&mut Vec::new()).expect("the answer");
    }

    #[test]
    fn dragged_files_that_take_long_say_how_far_they_are() {
        use std::io::Write;
        if is_skipped() {
            return;
        }
        let desktop = Desktop::start(PLASMA);
        let mut options = options(&desktop);
        options.allow = &["files", "be-controlled"];
        (options.payload_port_min, options.payload_port_max) = (Some(1), Some(u16::MAX));
        let daemon = DaemonGuard::start(options);
        let peer = pair(&daemon, "a");
        enter(&peer, 1, 1);
        wait_for(
            &desktop,
            "1 file from Stbudio",
            "Let go to put it into Downloads.",
        );
        let_go(&peer, 1, 1);
        let mut file = large_file(&peer);
        file.write_all(&[7; 40]).expect("write");
        let title = "1 file from Stbudio";
        let part = wait_for(&desktop, title, "On the way to Downloads: 40 %");
        assert_eq!(part.urgency, 1);
        // GNOME would show each change anew for as long as it takes. So after a while there is none.
        common::wait_for("the last word", Duration::from_secs(30), || {
            let shown = about_files(&desktop);
            shown
                .last()
                .is_some_and(|s| s.body == "On the way to Downloads.")
                && shown.len() > 5
        });
        let told = about_files(&desktop).len();
        assert!(told <= 14, "{told} for one file");
        thread::sleep(Duration::from_millis(1500));
        assert_eq!(about_files(&desktop).len(), told, "it goes on for ever");
        file.write_all(&[7; 60]).expect("write");
        is_saved(file);
        let end = wait_for(&desktop, "1 file is in Downloads", "From Stbudio.");
        assert_eq!(end.id, part.id);

        // What the user closes on the way stays closed until the end.
        enter(&peer, 2, 1);
        wait_for(&desktop, title, "Let go to put it into Downloads.");
        let_go(&peer, 2, 1);
        let mut file = large_file(&peer);
        file.write_all(&[7; 40]).expect("write");
        wait_for(&desktop, title, "On the way to Downloads: 40 %");
        // A change can cross the press, so it may need another one.
        let stays_closed = (0..3).any(|_| {
            // It has another number if the press came between the first two calm words.
            desktop.close(about_files(&desktop).pop().expect("one").id, 2);
            thread::sleep(A_MOMENT);
            let told = about_files(&desktop).len();
            thread::sleep(Duration::from_millis(2200));
            about_files(&desktop).len() == told
        });
        assert!(stays_closed, "it comes back");
        file.write_all(&[7; 60]).expect("write");
        is_saved(file);
        let end = wait_for(&desktop, "1 file is in Downloads", "From Stbudio.");
        assert!(is_own(&desktop, &end));
    }

    #[test]
    fn dragged_files_and_a_service_that_hangs_or_answers_late() {
        if is_skipped() {
            return;
        }
        let desktop = Desktop::start(PLASMA);
        let daemon = start(&desktop, &["files", "be-controlled"], 100);
        let peer = pair(&daemon, "a");
        // It never says the number of its pop-up. What comes next is a new one.
        desktop.during(During::Silence);
        enter(&peer, 1, 2);
        wait_for(&desktop, "2 files from Stbudio", HOVER);
        let_go(&peer, 1, 2);
        for name in ["a", "b"] {
            file(&peer, name, 2);
        }
        let end = wait_for(&desktop, "2 files are in Downloads", "From Stbudio.");
        assert!(is_own(&desktop, &end));
        wait_until_calm(&desktop);
        // Later than anybody waits: then it is closed, and the news is in another one.
        desktop.during(During::Wait(Duration::from_secs(5)));
        enter(&peer, 2, 1);
        let one = "Let go to put it into Downloads.";
        let late = wait_for(&desktop, "1 file from Stbudio", one);
        let_go(&peer, 2, 1);
        file(&peer, "c", 1);
        let end = wait_for(&desktop, "1 file is in Downloads", "From Stbudio.");
        assert_ne!(end.id, late.id);
        wait_until("the late one goes", || closed(&desktop).contains(&late.id));
        assert!(!closed(&desktop).contains(&end.id));
    }

    #[test]
    fn dragged_files_and_no_service() {
        if is_skipped() {
            return;
        }
        let mut desktop = Desktop::without_service();
        let mut daemon = start(&desktop, &["files", "be-controlled"], 100);
        let peer = pair(&daemon, "a");
        enter(&peer, 1, 1);
        let_go(&peer, 1, 1);
        file(&peer, "a", 1);
        // The files come all the same, and the next drag is told as soon as there is somebody to tell it.
        wait_until("the file is here", || {
            call(&daemon, "files", json!({}))["transfers"][0]["state"] == "done"
        });
        say(&peer, packet::TYPE_KVM_LEAVE, json!({ "route": 1 }));
        desktop.start_service(PLASMA, true);
        enter(&peer, 2, 2);
        wait_for(&desktop, "2 files from Stbudio", HOVER);
        // The user ends the program in the middle: nothing stays that nobody would ever change.
        thread::sleep(A_MOMENT);
        let id = about_files(&desktop).pop().expect("one").id;
        daemon.stop();
        wait_until("it goes, too", || closed(&desktop).contains(&id));
    }

    #[test]
    fn dragged_files_and_the_other_computer_goes_in_the_middle() {
        if is_skipped() {
            return;
        }
        let desktop = Desktop::start(PLASMA);
        let daemon = start(&desktop, &["files", "be-controlled"], 100);
        let mut peer = pair(&daemon, "a");
        enter(&peer, 1, 3);
        wait_for(&desktop, "3 files from Stbudio", HOVER);
        let_go(&peer, 1, 3);
        file(&peer, "a", 3);
        wait_for(&desktop, "3 files from Stbudio", "On the way to Downloads.");
        peer.hang_up();
        let begin = Instant::now();
        loop {
            let shown = about_files(&desktop);
            let end = shown.iter().position(|s| s.title == "1 of 3 files arrived");
            if let Some(end) = end {
                assert_eq!(shown[end].actions, ["show", "Show in folder"]);
                // First the files, and only then that the computer has gone.
                let is_gone = |s: &Shown| s.title.ends_with("is not here any more");
                assert!(!shown[..end].iter().any(is_gone), "{shown:?}");
                break;
            }
            assert!(begin.elapsed() < Duration::from_secs(40), "{shown:?}");
            thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn dragged_files_that_never_come_leave_no_pop_up() {
        if is_skipped() {
            return;
        }
        let desktop = Desktop::start(PLASMA);
        let daemon = start(&desktop, &["files", "be-controlled"], 100);
        let mut peer = pair(&daemon, "a");
        for (n, case) in (1..).zip(["escape", "leave", "late", "stopped", "silent", "link"]) {
            if case == "late" {
                // It is over before the desktop has said the number of the pop-up.
                desktop.during(During::Wait(Duration::from_secs(1)));
            }
            enter(&peer, n, n + 1);
            let shown = wait_for(&desktop, &format!("{} files from Stbudio", n + 1), HOVER);
            match case {
                "escape" => let_go(&peer, n, 0),
                "leave" | "late" => say(&peer, packet::TYPE_KVM_LEAVE, json!({ "route": n })),
                // The user stops the transfer.
                "stopped" => {
                    let_go(&peer, n, 4);
                    file(&peer, "a", 4);
                    wait_until("it is stopped", || {
                        let list = call(&daemon, "files", json!({}));
                        let id = list["transfers"][0]["id"].clone();
                        let args = json!({ "cancel": id });
                        let args = args.as_object().cloned().expect("a map");
                        daemon.ipc_call("files", args).ok
                    });
                }
                // The other computer said that they are let go, and then nothing. That is told.
                "silent" => {
                    let_go(&peer, n, 5);
                    let title = "The 6 files did not arrive";
                    common::wait_for(title, Duration::from_secs(30), || {
                        let last = about_files(&desktop).pop();
                        last.is_some_and(|s| (s.id, &*s.title) == (shown.id, title))
                    });
                    continue;
                }
                _ => peer.hang_up(),
            }
            let begin = Instant::now();
            while !closed(&desktop).contains(&shown.id) {
                assert!(begin.elapsed() < Duration::from_secs(30), "{case} stays");
                thread::sleep(Duration::from_millis(20));
            }
            let closed = desktop
                .closed()
                .iter()
                .filter(|id| **id == shown.id)
                .count();
            assert_eq!(closed, 1, "{case}");
        }
    }

    #[test]
    fn dragged_files_of_a_device_without_the_right_show_nothing() {
        if is_skipped() {
            return;
        }
        let desktop = Desktop::start(PLASMA);
        let daemon = start(&desktop, &["be-controlled"], 100);
        // It may control this computer, but not send files here.
        let no_files = pair(&daemon, "a");
        enter(&no_files, 1, 5);
        let_go(&no_files, 1, 5);
        // And this one the other way round.
        let mut no_mouse = pair(&daemon, "b");
        no_mouse.choose(&daemon, "deny", &["be-controlled"]);
        no_mouse.choose(&daemon, "allow", &["files"]);
        enter(&no_mouse, 1, 6);
        let_go(&no_mouse, 1, 6);
        file(&no_mouse, "a", 1);
        wait_until("the file is here", || {
            call(&daemon, "files", json!({}))["transfers"][0]["state"] == "done"
        });
        // It came like any other file.
        wait_for(&desktop, "1 file is in Downloads", "From Stbudio.");
        // With both rights the next one is shown, and nothing else was before it.
        no_mouse.choose(&daemon, "allow", &["be-controlled"]);
        enter(&no_mouse, 1, 7);
        wait_for(&desktop, "7 files from Stbudio", HOVER);
        let shown = about_files(&desktop);
        assert_eq!(shown.len(), 2, "{shown:?}");
    }

    #[test]
    fn dragged_files_cannot_fill_the_screen() {
        if is_skipped() {
            return;
        }
        let desktop = Desktop::start(PLASMA);
        let daemon = start(&desktop, &["files", "be-controlled"], 3000);
        let peer = pair(&daemon, "a");
        let begin = Instant::now();
        for route in 1..=100 {
            enter(&peer, route, 2);
            let_go(&peer, route, 1);
            file(&peer, "a", 1);
            say(&peer, packet::TYPE_KVM_LEAVE, json!({ "route": route }));
            thread::sleep(Duration::from_millis(10));
        }
        // Slowly enough that the icon sees each of them.
        for route in 101..=106 {
            enter(&peer, route, route);
            thread::sleep(Duration::from_millis(600));
        }
        enter(&peer, 107, 7);
        wait_for(&desktop, "7 files from Stbudio", HOVER);
        let drags = 1 + begin.elapsed().as_millis() / 3000;
        let shown = about_files(&desktop);
        let titles = shown.iter().filter(|s| s.body == HOVER).map(|s| &s.title);
        let titles: std::collections::HashSet<_> = titles.collect();
        assert!(shown.len() as u128 <= 4 * drags, "{shown:?}");
        assert!(titles.len() as u128 <= drags, "{titles:?} of {drags}");
        let ids: std::collections::HashSet<_> = shown.iter().map(|s| s.id).collect();
        // And each 10 s one about those of so many that no drag is known for any more.
        let others = 1 + begin.elapsed().as_millis() / 10_000;
        assert!(ids.len() as u128 <= drags + others, "one for each");
    }

    #[test]
    fn dragged_files_cannot_be_urgent_without_end() {
        if is_skipped() {
            return;
        }
        let desktop = Desktop::start(PLASMA);
        let mut options = options(&desktop);
        options.allow = &["files", "be-controlled"];
        options.env.remove(1); // as people have it
        let daemon = DaemonGuard::start(options);
        let peer = pair(&daemon, "a");
        let (begin, mut route) = (Instant::now(), 0);
        let new = loop {
            route += 1;
            enter(&peer, route, 2);
            thread::sleep(Duration::from_millis(1050));
            let mut shown = about_files(&desktop);
            shown.retain(|s| s.replaces == 0);
            if shown.len() >= 14 {
                break shown;
            }
            assert!(begin.elapsed() < Duration::from_secs(60), "{shown:?}");
        };
        // The first ones are, or nobody would see them over a film.
        assert!(new[..5].iter().all(|s| s.urgency == 2), "{new:?}");
        let loud = new.iter().filter(|s| s.urgency == 2).count() as u64;
        assert!(loud <= 11 + begin.elapsed().as_secs() / 10, "{loud}");
        assert!(loud < 14 || begin.elapsed() > Duration::from_secs(40));
    }
}

/// The icon says who looks and ends it, and while it is there the app may be closed.
#[cfg(feature = "screen")]
#[test]
fn the_menu_says_who_sees_this_screen_and_stops_it() {
    use common::looks::{self, answers, asks, hears, is_seen, status};

    let desktop = Desktop::without_service();
    let folder = DaemonGuard::new_temp();
    let mut options = options(&desktop);
    options.allow = &["screen-look"];
    options.env.push(looks::media(folder.path()));
    let daemon = DaemonGuard::start(options);
    let mut panel = Panel::start(&desktop);
    let id = "c".repeat(32);
    let peer = RawLinkPeer::connect_and_pair(&daemon, &id, "Desk");
    panel.wait_for_item("Connected: Desk");
    let app = || Watcher::start(&daemon, json!({ "window": true })).expect("watch");

    let mut window = app();
    asks(&peer, 1);
    answers(&daemon, &id, 1, "once");
    is_seen(&daemon, &peer, 1);
    panel.wait_for_item("Desk sees this screen");
    let since = status(&daemon)["now"]["since"].clone();
    // A container may have no time zone, and then there is no time.
    let next = since.as_str().map(|since| format!("Since {since}"));
    let next = next.unwrap_or_else(|| "Stop showing it".to_owned());
    assert_eq!(panel.labels()[1], next);
    assert_eq!(panel.hint(), "Another computer sees this screen");
    assert_eq!(status(&daemon)["now"]["leaveOpen"], false);

    // Turned off, or without a panel, the icon is no sign. The app is told, as it has to stay now.
    let leave_open = |window: &mut Watcher, yes: bool| {
        loop {
            window.hears("screen");
            if status(&daemon)["now"]["leaveOpen"] == yes {
                break;
            }
        }
        window.lines();
    };
    window.lines();
    call(&daemon, "feature", json!({ "id": "icon", "on": false }));
    leave_open(&mut window, true);
    let mut messages = panel.messages();
    call(&daemon, "feature", json!({ "id": "icon", "on": true }));
    panel.wait_for_icon(&mut messages);
    drop(messages);
    leave_open(&mut window, false);
    let released = panel.connection.release_name(WATCHER);
    panel.runtime.block_on(released).expect("release");
    leave_open(&mut window, true);
    panel.take_name();
    leave_open(&mut window, false);

    drop(window);
    let stop = panel.wait_for_item("Stop showing it");
    panel.event(stop, "clicked");
    hears(&peer, "end stopped");
    let is_gone = || {
        wait_until("it is gone", || {
            !panel.labels().contains(&"Desk sees this screen".to_owned())
        });
    };
    is_gone();

    // The menu stays open a moment longer than the session with "Always". It still means that device.
    let other = "d".repeat(32);
    let peer = RawLinkPeer::connect_and_pair(&daemon, &other, "Other");
    let _window = app();
    asks(&peer, 1);
    answers(&daemon, &other, 1, "always");
    is_seen(&daemon, &peer, 1);
    let stop = panel.wait_for_item("Stop showing it");
    peer.send(&looks::look(1, json!({ "do": "end", "why": "closed" })));
    is_gone();
    wait_until("the other one is gone, too", || {
        status(&daemon)["now"].is_null()
    });
    panel.event(stop, "clicked");
    asks(&peer, 2);
    hears(&peer, "no stopped");
}
