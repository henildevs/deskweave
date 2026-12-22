// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: linux-helper/dev/xt.c, linux-helper/dev/helper-test.js

//! Two daemons on two displays: A drives B, which is at A's right edge.

#![cfg(all(feature = "kvm", target_os = "linux"))]

mod common;

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use common::{DaemonGuard, DaemonOptions, wait_until};
use serde_json::{Map, Value, json};
use x11rb::connection::{Connection, RequestConnection as _};
use x11rb::protocol::xinput::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    self, BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, ConnectionExt as _, CreateWindowAux, EventMask,
    GrabMode, GrabStatus, InputFocus, KEY_PRESS_EVENT, KEY_RELEASE_EVENT, MOTION_NOTIFY_EVENT,
    Window, WindowClass,
};
use x11rb::protocol::{Event, xtest};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

const WIDTH: i32 = 800;
const HEIGHT: i32 = 600;

const FREE: (bool, bool) = (false, false);
const TAKEN: (bool, bool) = (true, true);

const KEY_ESC: u16 = 1;
const KEY_CTRL: u16 = 29;
const KEY_A: u16 = 30;
const KEY_ALT: u16 = 56;
const KEY_SUPER: u16 = 125;

fn mode_is(test: &str, mode: &str) -> bool {
    let is = std::env::var("DESKWEAVE_TEST_KVM").as_deref() == Ok(mode);
    if !is {
        println!("{test}: skipped (requires DESKWEAVE_TEST_KVM={mode})");
    }
    is
}

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

/// A private X server with one window over the whole screen, which has the focus.
struct Screen {
    server: Child,
    display: String,
    conn: RustConnection,
    root: Window,
}

impl Screen {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        for _ in 0..20 {
            // Far from the displays that people use.
            let number = 600 + std::process::id() % 200 + NEXT.fetch_add(1, Ordering::Relaxed);
            let display = format!(":{number}");
            let size = format!("{WIDTH}x{HEIGHT}x24");
            let mut server = Command::new("Xvfb")
                .args([&display, "-displayfd", "1", "-screen", "0", &size])
                .args(["-noreset", "-nolisten", "tcp"])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .expect("start Xvfb");
            let mut line = String::new();
            let stdout = server.stdout.take().expect("stdout");
            let _ = BufReader::new(stdout).read_line(&mut line);
            if line.trim() == number.to_string() {
                return Self::connect(server, display);
            }
            let _ = server.kill();
            let _ = server.wait();
        }
        panic!("no free X display");
    }

    fn connect(server: Child, display: String) -> Self {
        let (conn, _) = RustConnection::connect(Some(&display)).expect("connect to Xvfb");
        let root = conn.setup().roots[0].root;
        let window = conn.generate_id().expect("id");
        let events = EventMask::BUTTON_PRESS | EventMask::KEY_PRESS;
        let aux = CreateWindowAux::new().event_mask(events);
        let (width, height) = (WIDTH as u16, HEIGHT as u16);
        let class = WindowClass::INPUT_OUTPUT;
        conn.create_window(0, window, root, 0, 0, width, height, 0, class, 0, &aux)
            .expect("create window");
        conn.map_window(window).expect("map window");
        conn.set_input_focus(InputFocus::POINTER_ROOT, window, x11rb::CURRENT_TIME)
            .expect("focus");
        conn.sync().expect("sync");
        Self {
            server,
            display,
            conn,
            root,
        }
    }

    fn fake(&self, event: u8, detail: u8, x: i32, y: i32) {
        let (x, y) = (x as i16, y as i16);
        xtest::fake_input(&self.conn, event, detail, 0, self.root, x, y, 0).expect("fake input");
        self.conn.sync().expect("sync");
    }

    fn put_pointer(&self, x: i32, y: i32) {
        self.fake(MOTION_NOTIFY_EVENT, 0, x, y);
    }

    /// Like `xdotool mousemove_relative`.
    fn move_by(&self, dx: i32, dy: i32) {
        self.fake(MOTION_NOTIFY_EVENT, 1, dx, dy);
    }

    fn button(&self, pressed: bool) {
        let event = [BUTTON_RELEASE_EVENT, BUTTON_PRESS_EVENT][usize::from(pressed)];
        self.fake(event, 1, 0, 0);
    }

    fn key(&self, code: u16, pressed: bool) {
        let event = [KEY_RELEASE_EVENT, KEY_PRESS_EVENT][usize::from(pressed)];
        self.fake(event, code as u8 + 8, 0, 0);
    }

    fn pointer(&self) -> xproto::QueryPointerReply {
        let cookie = self.conn.query_pointer(self.root).expect("query pointer");
        cookie.reply().expect("pointer")
    }

    fn at(&self) -> (i32, i32) {
        let pointer = self.pointer();
        (i32::from(pointer.root_x), i32::from(pointer.root_y))
    }

    fn button_held(&self) -> bool {
        u16::from(self.pointer().mask) & 0x100 != 0
    }

    fn keys_held(&self) -> Vec<u16> {
        let keymap = self.conn.query_keymap().expect("query keymap");
        let keys = keymap.reply().expect("keymap").keys;
        let held = |code: &u16| keys[usize::from((code + 8) / 8)] & (1 << ((code + 8) % 8)) != 0;
        (0..240).filter(held).collect()
    }

    /// Whether another program has the pointer, and the keyboard.
    fn grabbed(&self) -> (bool, bool) {
        let (now, mode) = (x11rb::CURRENT_TIME, GrabMode::ASYNC);
        let none = EventMask::default();
        let pointer = self
            .conn
            .grab_pointer(false, self.root, none, mode, mode, 0u32, 0u32, now)
            .expect("grab pointer");
        let keyboard = self.conn.grab_keyboard(false, self.root, now, mode, mode);
        let keyboard = keyboard.expect("grab keyboard").reply().expect("reply");
        let pointer = pointer.reply().expect("reply");
        self.conn.ungrab_pointer(now).expect("ungrab");
        self.conn.ungrab_keyboard(now).expect("ungrab");
        self.conn.sync().expect("sync");
        let taken = GrabStatus::ALREADY_GRABBED;
        (pointer.status == taken, keyboard.status == taken)
    }

    /// Clicks and key presses that the window got since the last call.
    fn presses(&self) -> (usize, usize) {
        self.conn.sync().expect("sync");
        let (mut clicks, mut keys) = (0, 0);
        while let Some(event) = self.conn.poll_for_event().expect("connection") {
            match event {
                Event::ButtonPress(_) => clicks += 1,
                Event::KeyPress(_) => keys += 1,
                _ => {}
            }
        }
        (clicks, keys)
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

fn kvm(daemon: &DaemonGuard, args: Value) -> Value {
    let Value::Object(args) = args else {
        panic!("object")
    };
    let resp = daemon.ipc_call("kvm", args);
    assert!(resp.ok, "kvm failed: {:?}", resp.error);
    resp.result.expect("result")
}

fn status(daemon: &DaemonGuard) -> Value {
    kvm(daemon, json!({}))
}

/// Starts two daemons and pairs them.
fn pair(a: DaemonOptions, b: DaemonOptions) -> (DaemonGuard, DaemonGuard) {
    let (a, b) = (DaemonGuard::start(a), DaemonGuard::start(b));
    let run = |daemon: &DaemonGuard, args: &[&str]| {
        let out = daemon.run_cli(args);
        assert!(out.status.success(), "{args:?}: {out:?}");
    };
    run(&a, &["connect", &format!("127.0.0.1:{}", b.tcp_port)]);
    let sees = |x: &DaemonGuard, y: &DaemonGuard, field: &str| {
        let device = x.find_device(&y.device_id);
        device.is_some_and(|device| device[field] == true)
    };
    wait_until("connected", || {
        sees(&a, &b, "connected") && sees(&b, &a, "connected")
    });
    run(&a, &["pair", &b.device_id]);
    wait_until("asked", || {
        let device = b.find_device(&a.device_id).expect("device");
        device["pair_state"] == "requested_by_peer"
    });
    run(&b, &["accept", &a.device_id]);
    wait_until("paired", || {
        sees(&a, &b, "paired") && sees(&b, &a, "paired")
    });
    (a, b)
}

struct Desk {
    // Stopped before the screens.
    driver: DaemonGuard,
    driven: DaemonGuard,
    a: Screen,
    b: Screen,
}

impl Desk {
    fn new() -> Self {
        let (a, b) = (Screen::new(), Screen::new());
        let on = |screen: &Screen| DaemonOptions {
            x_display: Some(screen.display.clone()),
            ..DaemonOptions::default()
        };
        let (driver, driven) = pair(on(&a), on(&b));
        let received = kvm(&driven, json!({"receive": true}));
        assert_eq!(received["backend"], "x11", "{received}");
        let place = json!({"device": driven.device_id, "edge": "right"});
        kvm(&driver, json!({ "place": place }));
        let sent = kvm(&driver, json!({"send": true}));
        assert_eq!(sent["capture"], "x11", "{sent}");
        assert_eq!(sent["state"], "home", "{sent}");
        Self {
            a,
            b,
            driver,
            driven,
        }
    }

    fn state(&self) -> String {
        let status = status(&self.driver);
        status["state"].as_str().expect("state").to_owned()
    }

    /// Pushes A's pointer over the right edge, a quarter down.
    fn cross(&self) {
        self.a.put_pointer(WIDTH - 20, HEIGHT / 4);
        for _ in 0..20 {
            self.a.move_by(30, 0);
            sleep(ms(20));
            if self.state() == "driving" {
                return;
            }
        }
        panic!("did not cross: {}", self.driver.stderr_text());
    }

    /// Crosses, and waits until B follows and the edge back is open again.
    fn drive(&self) {
        self.cross();
        wait_until("B is driven", || status(&self.driven)["state"] == "driven");
        // The arrival guard.
        sleep(ms(550));
    }

    /// Moves left, to B's left edge and against it, until the pointer is back on A.
    fn push_back(&self) {
        for _ in 0..40 {
            self.a.move_by(-20, 0);
            sleep(ms(20));
            if self.state() == "home" {
                return;
            }
        }
        panic!("still away: {}", self.driven.stderr_text());
    }

    fn wait_home(&self, limit: Duration) {
        let start = Instant::now();
        while self.state() != "home" {
            assert!(start.elapsed() < limit, "still away after {limit:?}");
            sleep(ms(20));
        }
    }
}

fn near(got: (i32, i32), want: (i32, i32)) -> bool {
    (got.0 - want.0).abs() <= 1 && (got.1 - want.1).abs() <= 1
}

#[test]
fn capture_1_cross_and_drive() {
    if !mode_is("capture_1_cross_and_drive", "x11") {
        return;
    }
    let desk = Desk::new();
    let (a, b) = (&desk.a, &desk.b);
    assert_eq!(a.grabbed(), FREE);
    b.put_pointer(400, 500);
    desk.cross();
    wait_until("B's pointer at its left edge, a quarter down", || {
        near(b.at(), (1, HEIGHT / 4))
    });
    assert_eq!(a.grabbed(), TAKEN);
    let state = status(&desk.driven);
    assert_eq!(
        (&state["state"], &state["route"]),
        (&json!("driven"), &json!(1))
    );
    assert_eq!(state["device"], desk.driver.device_id.as_str());
    wait_until("the lane is up", || status(&desk.driver)["lane"] == "up");

    let (x, y) = b.at();
    for _ in 0..10 {
        a.move_by(12, 5);
        sleep(ms(5));
    }
    wait_until("B follows", || near(b.at(), (x + 120, y + 50)));

    a.presses();
    b.presses();
    a.button(true);
    wait_until("the click arrives", || b.button_held());
    a.button(false);
    wait_until("and its release", || !b.button_held());
    a.key(KEY_A, true);
    wait_until("the key arrives", || b.keys_held() == [KEY_A]);
    a.key(KEY_A, false);
    wait_until("and its release", || b.keys_held().is_empty());
    let (clicks, keys) = b.presses();
    assert_eq!((clicks, keys), (1, 1), "each once");
    assert_eq!(a.presses(), (0, 0), "nothing of it on A");
}

#[test]
fn capture_2_a_held_key_stays_down_and_repeats() {
    if !mode_is("capture_2_a_held_key_stays_down_and_repeats", "x11") {
        return;
    }
    let desk = Desk::new();
    desk.drive();
    desk.b.presses();
    desk.a.key(KEY_A, true);
    sleep(Duration::from_secs(4));
    assert_eq!(desk.b.keys_held(), [KEY_A], "still held");
    let (_, keys) = desk.b.presses();
    assert!(keys > 20, "only {keys} presses");
    desk.a.key(KEY_A, false);
    wait_until("released", || desk.b.keys_held().is_empty());
    assert_eq!(desk.state(), "driving");
}

#[test]
fn capture_3_return_through_the_edge() {
    if !mode_is("capture_3_return_through_the_edge", "x11") {
        return;
    }
    let desk = Desk::new();
    desk.drive();
    for _ in 0..5 {
        desk.a.move_by(20, 20);
        sleep(ms(20));
    }
    desk.push_back();
    wait_until("B is home", || status(&desk.driven)["state"] == "home");
    let at = desk.a.at();
    assert!(near(at, (WIDTH - 2, HEIGHT / 4 + 100)), "{at:?}");
    assert_eq!(desk.a.grabbed(), FREE);

    // And again, on the next route.
    sleep(ms(600));
    desk.drive();
    assert_eq!(status(&desk.driver)["route"], 2);
}

#[test]
fn capture_4_the_emergency_chord() {
    if !mode_is("capture_4_the_emergency_chord", "x11") {
        return;
    }
    let desk = Desk::new();
    desk.drive();
    let chord = [KEY_CTRL, KEY_ALT, KEY_SUPER, KEY_ESC];
    for code in &chord[..3] {
        desk.a.key(*code, true);
    }
    wait_until("the modifiers arrive", || desk.b.keys_held().len() == 3);
    desk.a.key(KEY_ESC, true);
    wait_until("sending is off", || {
        let status = status(&desk.driver);
        status["send"] == false && status["state"] == "home"
    });
    let start = Instant::now();
    wait_until("B releases everything", || desk.b.keys_held().is_empty());
    assert!(start.elapsed() < ms(1000), "told, not after 3 s of silence");
    wait_until("it is saved", || {
        let config = desk.driver.config_dir.join("config.json");
        let config = std::fs::read_to_string(config).expect("config");
        let config: Value = serde_json::from_str(&config).expect("json");
        config["kvm"]["send"] == false && config["kvm"]["neighbours"]["right"].is_string()
    });
    assert_eq!(desk.a.grabbed(), FREE);
    for code in chord {
        desk.a.key(code, false);
    }
}

#[test]
fn capture_5_a_frozen_computer_is_left() {
    if !mode_is("capture_5_a_frozen_computer_is_left", "x11") {
        return;
    }
    let desk = Desk::new();
    desk.drive();
    let pid = desk.driven.pid().expect("pid").to_string();
    let signal = |name| {
        let done = Command::new("kill").args([name, pid.as_str()]).status();
        assert!(done.expect("kill").success());
    };
    signal("-STOP");
    desk.wait_home(ms(2500));
    let grabbed = desk.a.grabbed();
    signal("-CONT");
    assert_eq!(grabbed, FREE);
}

#[test]
fn capture_6_a_computer_that_does_not_accept() {
    if !mode_is("capture_6_a_computer_that_does_not_accept", "x11") {
        return;
    }
    let desk = Desk::new();
    kvm(&desk.driven, json!({"receive": false}));
    desk.cross();
    assert_eq!(desk.a.grabbed(), TAKEN);
    desk.wait_home(ms(1500));
    assert_eq!(desk.a.grabbed(), FREE);
}

#[test]
fn capture_7_a_key_held_when_control_returns() {
    if !mode_is("capture_7_a_key_held_when_control_returns", "x11") {
        return;
    }
    let desk = Desk::new();
    desk.drive();
    desk.a.key(KEY_A, true);
    wait_until("held on B", || desk.b.keys_held() == [KEY_A]);
    desk.a.presses();
    desk.push_back();
    wait_until("released on B", || desk.b.keys_held().is_empty());
    sleep(Duration::from_secs(1));
    assert_eq!(desk.a.presses(), (0, 0), "it does not repeat on A");
    assert_eq!(desk.a.grabbed(), (false, true), "until it is let go");
    desk.a.key(KEY_A, false);
    wait_until("A is free again", || desk.a.grabbed() == FREE);
    desk.a.key(KEY_A, true);
    desk.a.key(KEY_A, false);
    assert_eq!(desk.a.presses(), (0, 1), "and types again");
}

#[test]
fn capture_a_lost_grab_goes_home() {
    if !mode_is("capture_a_lost_grab_goes_home", "x11") {
        return;
    }
    let desk = Desk::new();
    desk.drive();
    // The grab ends when its window goes away.
    let tree = desk.a.conn.query_tree(desk.a.root).expect("query tree");
    for window in tree.reply().expect("tree").children {
        let size = desk.a.conn.get_geometry(window).expect("geometry").reply();
        if size.is_ok_and(|size| (size.width, size.height) == (1, 1)) {
            desk.a.conn.unmap_window(window).expect("unmap");
        }
    }
    desk.a.conn.sync().expect("sync");
    desk.wait_home(ms(500));
    assert_eq!(desk.a.grabbed(), FREE);
}

#[test]
fn capture_a_click_on_the_driven_computer_takes_it_back() {
    if !mode_is(
        "capture_a_click_on_the_driven_computer_takes_it_back",
        "x11",
    ) {
        return;
    }
    let desk = Desk::new();
    desk.drive();
    desk.a.move_by(100, 0);
    sleep(ms(100));
    let conn = &desk.b.conn;
    let version = conn.xinput_xi_query_version(2, 3).expect("query xi");
    version.reply().expect("xi version");
    let devices = conn.xinput_xi_query_device(0u16).expect("query devices");
    let devices = devices.reply().expect("devices").infos;
    let mouse = devices.iter().find(|d| d.name == b"Xvfb mouse");
    let mouse = mouse.expect("Xvfb's own mouse").deviceid as u8;
    let xi = conn.extension_information(xinput::X11_EXTENSION_NAME);
    let first = xi.expect("query").expect("XInput").first_event;
    for event in [
        xinput::DEVICE_BUTTON_PRESS_EVENT,
        xinput::DEVICE_BUTTON_RELEASE_EVENT,
    ] {
        xtest::fake_input(conn, first + event, 1, 0, desk.b.root, 0, 0, mouse).expect("click");
    }
    conn.sync().expect("sync");
    desk.wait_home(ms(500));
    assert_eq!(status(&desk.driven)["state"], "home");
    assert_eq!(desk.a.grabbed(), FREE);
}

#[test]
fn capture_layout_commands() {
    if !mode_is("capture_layout_commands", "x11") {
        return;
    }
    let desk = Desk::new();
    let id = desk.driven.device_id.as_str();
    let neighbours = || status(&desk.driver)["neighbours"].clone();
    let run = |args: &[&str]| desk.driver.run_cli(args);
    assert_eq!(neighbours(), json!({"right": id}));
    assert!(run(&["kvm", "place", id, "top"]).status.success());
    assert_eq!(neighbours(), json!({"top": id}), "on one edge only");
    let shown = String::from_utf8(run(&["kvm"]).stdout).expect("utf8");
    assert!(shown.contains("send on, capture x11, home"), "{shown}");
    assert!(shown.contains(&format!("top: {id}")), "{shown}");
    for (device, edge) in [("nobody", "left"), (id, "middle")] {
        assert!(!run(&["kvm", "place", device, edge]).status.success());
    }
    assert!(run(&["kvm", "unplace", id]).status.success());
    assert_eq!(neighbours(), json!({}));
    assert_eq!(status(&desk.driver)["capture"], "none", "nothing to watch");
}

#[test]
fn capture_8_wayland_layer_shell() {
    if !mode_is("capture_8_wayland_layer_shell", "wayland") {
        return;
    }
    let (mut a, b) = pair(DaemonOptions::default(), DaemonOptions::default());
    let place = json!({"device": b.device_id, "edge": "right"});
    kvm(&a, json!({ "place": place }));
    let sent = kvm(&a, json!({"send": true}));
    assert_eq!(sent["capture"], "wayland", "{sent}");
    wait_until("a surface at the edge", || {
        a.stderr_text()
            .contains("adding capture for position right")
    });
    let threads = || {
        let pid = a.pid().expect("pid");
        let tasks = std::fs::read_dir(format!("/proc/{pid}/task")).expect("tasks");
        tasks.count()
    };
    // Looking for the portal, zbus lets tokio start one that ends after 10 s without work.
    let start = Instant::now();
    while threads() > 1 {
        assert!(start.elapsed() < ms(12_000), "{} threads", threads());
        sleep(ms(100));
    }
    assert!(a.ipc_call("status", Map::new()).ok);
    let off = kvm(&a, json!({"send": false}));
    assert_eq!(off["capture"], "none");
    assert!(a.stop().success());
}

/// `input-capture` reads the socket in a loop of its own, which must end with the compositor.
#[test]
fn capture_the_compositor_ends() {
    if !mode_is("capture_the_compositor_ends", "wayland") {
        return;
    }
    let tmp = DaemonGuard::new_temp();
    let config = tmp.path().join("sway.conf");
    std::fs::write(&config, "xwayland disable\n").expect("write config");
    let mut sway = Command::new("sway")
        .arg("--unsupported-gpu")
        .arg("-c")
        .arg(&config)
        .env("XDG_RUNTIME_DIR", tmp.path())
        .env("HOME", tmp.path())
        .env("WLR_BACKENDS", "headless")
        .env("WLR_LIBINPUT_NO_DEVICES", "1")
        .env("WLR_RENDERER", "pixman")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start sway");
    let socket = tmp.path().join("wayland-1");
    wait_until("sway is up", || socket.exists());

    let on_sway = DaemonOptions {
        wayland_display: Some(socket.to_string_lossy().into_owned()),
        ..DaemonOptions::default()
    };
    let (a, b) = pair(on_sway, DaemonOptions::default());
    let place = json!({"device": b.device_id, "edge": "right"});
    kvm(&a, json!({ "place": place }));
    assert_eq!(kvm(&a, json!({"send": true}))["capture"], "wayland");
    sway.kill().expect("kill sway");
    sway.wait().expect("wait for sway");
    wait_until("the capture is closed", || status(&a)["capture"] == "none");
    assert_eq!(status(&a)["send"], true, "still wanted");
}
