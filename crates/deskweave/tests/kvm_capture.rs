// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: linux-helper/dev/xt.c, linux-helper/dev/helper-test.js

//! Two daemons on two displays: A drives B, which is at A's right edge.

#![cfg(all(feature = "kvm", target_os = "linux"))]

mod common;

use std::io::{BufRead, BufReader, Read as _, Write as _};
use std::os::fd::AsRawFd as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::sleep;
use std::time::{Duration, Instant};

use common::peer::RawLinkPeer;
use common::{DaemonGuard, DaemonOptions, wait_until};
use deskweave::kvm::receiver::Edge;
use deskweave::kvm::wayland_held::{self, Home};
use deskweave::packet::{self, Packet};
use serde_json::{Map, Value, json};
use x11rb::connection::{Connection, RequestConnection as _};
use x11rb::protocol::shape::{ConnectionExt as _, SK, SO};
use x11rb::protocol::xinput::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    self, AtomEnum, BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, ConnectionExt as _, CreateWindowAux,
    EventMask, GrabMode, GrabStatus, InputFocus, KEY_PRESS_EVENT, KEY_RELEASE_EVENT,
    MOTION_NOTIFY_EVENT, PropMode, Window, WindowClass,
};
use x11rb::protocol::{Event, randr, xtest};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

const WIDTH: i32 = 800;
const HEIGHT: i32 = 600;

const FREE: (bool, bool) = (false, false);
const TAKEN: (bool, bool) = (true, true);

const KEY_ESC: u16 = 1;
const KEY_CTRL: u16 = 29;
const KEY_A: u16 = 30;
const KEY_SHIFT: u16 = 42;
const KEY_ALT: u16 = 56;
const KEY_CAPS_LOCK: u16 = 58;
const KEY_RIGHT_ALT: u16 = 100;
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
            // It ends with the test, however that ends.
            let mut server = Command::new("setpriv")
                .args(["--pdeathsig", "KILL", "Xvfb"])
                .args([&display, "-displayfd", "1", "-screen", "0", &size])
                .args(["-noreset", "-nolisten", "tcp"])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .expect("start Xvfb");
            let mut line = String::new();
            let stdout = server.stdout.take().expect("stdout");
            let _ = BufReader::new(stdout).read_line(&mut line);
            // Two that start at once in a new system can fail to make the folder, and then one has no socket in it.
            let socket = format!("/tmp/.X11-unix/X{number}");
            if line.trim() == number.to_string() && Path::new(&socket).exists() {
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

    /// Lets the X server stand still, or go on.
    fn signal(&self, signal: &str) {
        let server = self.server.id().to_string();
        let sent = Command::new("kill").args([signal, &server]).status();
        assert!(sent.expect("kill runs").success());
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

    fn caps_lock(&self) -> bool {
        self.pointer().mask.contains(xproto::KeyButMask::LOCK)
    }

    fn tap(&self, code: u16) {
        self.key(code, true);
        self.key(code, false);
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

    /// Weave lets go before it says that it is home, but the display may not have read that yet. Nobody here has a mouse
    /// meanwhile, so it must not take long.
    fn wait_free(&self) {
        common::wait_for("the mouse is free", ms(500), || self.grabbed() == FREE);
    }

    /// The size of letters, as desktops with X11 tell their scale: 96 is 100 %.
    fn letters(&self, dpi: u32) {
        let (name, kind) = (AtomEnum::RESOURCE_MANAGER, AtomEnum::STRING);
        let settings = format!("Xcursor.size:\t24\nXft.dpi:\t{dpi}\n");
        let set = self.conn.change_property8(
            PropMode::REPLACE,
            self.root,
            name,
            kind,
            settings.as_bytes(),
        );
        set.expect("set").check().expect("set");
    }

    fn layout(&self, layout: &[&str]) {
        let mut set = Command::new("setxkbmap");
        set.args(["-display", &self.display]).args(layout);
        assert!(set.status().expect("setxkbmap").success());
    }

    /// The keys that were pressed in the window since the last call, each with whether Shift or AltGr was held.
    fn typed(&self) -> Vec<(u16, bool)> {
        self.conn.sync().expect("sync");
        let mut typed = Vec::new();
        while let Some(event) = self.conn.poll_for_event().expect("connection") {
            if let Event::KeyPress(key) = event {
                let held = xproto::KeyButMask::SHIFT | xproto::KeyButMask::MOD5;
                let is_held = u16::from(key.state) & u16::from(held) != 0;
                typed.push((u16::from(key.detail) - 8, is_held));
            }
        }
        typed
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

/// Weave asks the display which device a key came from when it hears of the first one, and the whole service waits for
/// that. A display that is stopped just then is not what these tests are about. The mouse part answers this itself, and
/// each time it can be its turn to hear of the key first, on a slow computer, too.
fn has_asked_for_the_device(daemon: &DaemonGuard) {
    for _ in 0..50 {
        status(daemon);
    }
}

/// While the display stands still, from what is done here until longer than Weave waits for one, the service has time for
/// everybody else. If it does not, it misses about 5 seconds.
fn goes_on(daemon: &DaemonGuard, done: impl FnOnce()) {
    std::thread::scope(|scope| {
        let asks = scope.spawn(|| {
            let start = Instant::now();
            while start.elapsed() < ms(7_000) {
                let asked = Instant::now();
                let mut stream = daemon.ipc_ask("status", json!({}));
                stream.set_read_timeout(Some(ms(10_000))).expect("timeout");
                stream.read_exact(&mut [0]).expect("an answer");
                assert!(asked.elapsed() < ms(2_500), "{:?}", asked.elapsed());
                sleep(ms(20));
            }
        });
        done();
        asks.join().expect("it goes on");
    });
}

/// Connects them again after a change of what they may do.
fn connect_again(a: &DaemonGuard, b: &DaemonGuard) {
    let connected = |x: &DaemonGuard, y: &DaemonGuard| {
        let device = x.find_device(&y.device_id);
        device.is_some_and(|device| device["connected"] == true)
    };
    wait_until("the old link is gone", || {
        !connected(a, b) && !connected(b, a)
    });
    let address = format!("127.0.0.1:{}", b.tcp_port);
    common::until_some("a new link", || {
        a.run_cli(&["connect", &address]);
        sleep(ms(500)); // B takes one call in this time
        (connected(a, b) && connected(b, a)).then_some(())
    });
}

/// Starts two daemons and pairs them. B is on the right of A, and may be controlled by it.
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
    b.choose("allow", &a.device_id, &["be-controlled"]);
    a.choose("allow", &b.device_id, &["control"]);
    connect_again(&a, &b);
    kvm(
        &a,
        json!({"place": {"device": b.device_id, "edge": "right"}}),
    );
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
        Self::with(Vec::new())
    }

    /// The driven one reaches its display only through a way that can stand still.
    fn with_a_way() -> (Self, Way) {
        let (a, b) = (Screen::new(), Screen::new());
        let way = Way::to(&b);
        let on = |display: &str| DaemonOptions {
            x_display: Some(display.to_owned()),
            ..DaemonOptions::default()
        };
        let (driver, driven) = pair(on(&a.display), on(&way.display));
        let desk = Desk {
            a,
            b,
            driver,
            driven,
        };
        (desk, way)
    }

    /// With more variables for the driver.
    fn with(env: Vec<(&'static str, String)>) -> Self {
        let (a, b) = (Screen::new(), Screen::new());
        let on = |screen: &Screen, env| DaemonOptions {
            x_display: Some(screen.display.clone()),
            env,
            ..DaemonOptions::default()
        };
        let (driver, driven) = pair(on(&a, env), on(&b, Vec::new()));
        let received = status(&driven);
        assert_eq!(received["backend"], "x11", "{received}");
        let sent = status(&driver);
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
        // After a try, also one in vain, the next push counts only after 250 ms, and then it has to last for 150 ms.
        for _ in 0..40 {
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

    /// Crosses, and goes on to where small moves reach no edge.
    fn drive_far(&self) {
        self.drive();
        self.a.move_by(WIDTH / 2, 0);
        wait_until("B's pointer is far", || self.b.at().0 > WIDTH / 4);
    }

    /// So many that there is no room for them on the way to a display that stands still.
    fn move_a_lot(&self, moves: u32) {
        for i in 0..moves {
            self.a.move_by(if i % 2 == 0 { 3 } else { -3 }, 0);
            sleep(ms(1));
        }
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

/// Each side follows the other one, but not under somebody's hand: the pointer stays where it is, and what is held, too.
#[test]
fn a_place_that_follows_waits_until_the_pointer_is_home() {
    if !mode_is(
        "a_place_that_follows_waits_until_the_pointer_is_home",
        "x11",
    ) {
        return;
    }
    let desk = Desk::new();
    let (ida, idb) = (&desk.driver.device_id, &desk.driven.device_id);
    let places = |d: &DaemonGuard| status(d)["neighbours"].clone();
    wait_until("the opposite", || {
        places(&desk.driven) == json!({ "left": ida })
    });
    desk.drive();
    desk.a.key(KEY_A, true);
    wait_until("the key arrives", || desk.b.keys_held() == [KEY_A]);
    let told = || status(&desk.driver)["told"][idb].clone();
    assert_eq!(told(), "right");
    // Somebody at B chooses another place, at B's own mouse.
    kvm(
        &desk.driven,
        json!({ "place": { "device": ida, "edge": "top" } }),
    );
    // Null: it will follow.
    wait_until("it was told", || told().is_null());
    sleep(ms(300));
    assert_eq!(places(&desk.driver), json!({ "right": idb }));
    assert_eq!(
        (desk.state().as_str(), desk.b.keys_held()),
        ("driving", vec![KEY_A])
    );
    desk.a.key(KEY_A, false);
    wait_until("and its release", || desk.b.keys_held().is_empty());
    desk.push_back();
    wait_until("it follows", || {
        places(&desk.driver) == json!({ "bottom": idb })
    });
}

/// The same for the side that is controlled.
#[test]
fn a_guest_is_not_sent_home_by_a_place_that_follows() {
    if !mode_is("a_guest_is_not_sent_home_by_a_place_that_follows", "x11") {
        return;
    }
    let screen = Screen::new();
    let d = DaemonGuard::start(DaemonOptions {
        x_display: Some(screen.display.clone()),
        allow: &["control", "be-controlled"],
        ..DaemonOptions::default()
    });
    let peer = RawLinkPeer::connect_and_pair(&d, &"5".repeat(32), "Laptop");
    let send = |what: &str, body: Value| {
        let body = body.as_object().expect("an object").clone();
        peer.send(&Packet::new(format!("deskweave.kvm.{what}"), body));
    };
    let places = || status(&d)["neighbours"].clone();
    send("place", json!({ "edge": "left", "chosen": true }));
    wait_until("it follows", || places() == json!({ "left": peer.id }));
    send(
        "enter",
        json!({ "route": 1, "edge": "left", "position": 0.5, "lanePort": 0 }),
    );
    wait_until("it is driven", || status(&d)["state"] == "driven");
    let told = || status(&d)["told"][&peer.id].clone();
    assert_eq!(told(), "left");
    send("place", json!({ "edge": "right", "chosen": true }));
    // Null: it will follow.
    wait_until("it was told", || told().is_null());
    sleep(ms(300));
    assert_eq!(
        (&status(&d)["state"], places()),
        (&json!("driven"), json!({ "left": peer.id }))
    );
    send("leave", json!({ "route": 1 }));
    wait_until("it follows then", || {
        places() == json!({ "right": peer.id })
    });
}

#[test]
#[cfg(feature = "notifications")]
fn the_first_crossing_says_how_to_come_back() {
    if !mode_is("the_first_crossing_says_how_to_come_back", "x11") {
        return;
    }
    use common::desktop::{Desktop, GNOME};
    let desktop = Desktop::start(GNOME);
    let desk = Desk::with(vec![("DBUS_SESSION_BUS_ADDRESS", desktop.address())]);
    desk.drive();
    let shown = desktop.wait_for(1);
    let name = desk.driver.find_device(&desk.driven.device_id);
    let name = name.expect("device")["name"]
        .as_str()
        .expect("name")
        .to_owned();
    assert_eq!(shown.title, format!("The pointer is on {name}"));
    assert_eq!(shown.body, "Press Right Alt twice to come back.");
    assert!(shown.actions.is_empty() && shown.icon.is_none());
}

#[test]
#[cfg(feature = "icon")]
fn the_menu_of_the_icon_brings_the_pointer_back() {
    if !mode_is("the_menu_of_the_icon_brings_the_pointer_back", "x11") {
        return;
    }
    use common::{desktop::Desktop, panel::Panel};
    let desktop = Desktop::without_service();
    let desk = Desk::with(vec![("DBUS_SESSION_BUS_ADDRESS", desktop.address())]);
    // Off for the tests from the start.
    assert!(
        desk.driver
            .run_cli(&["feature", "on", "icon"])
            .status
            .success()
    );
    let panel = Panel::start(&desktop);
    desk.drive();
    let name = desk
        .driver
        .find_device(&desk.driven.device_id)
        .expect("device")["name"]
        .clone();
    let name = name.as_str().expect("name").replace('_', "__");
    panel.wait_for_item(&format!("The pointer is on {name}"));
    panel.click("Bring the pointer back");
    desk.wait_home(common::WAIT_TIMEOUT);
    panel.wait_for_item(&format!("Connected: {name}"));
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
    desk.a.wait_free();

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
        desk.driver.saved_choice(&desk.driven.device_id) == json!([])
    });
    let place = &status(&desk.driver)["neighbours"]["right"];
    assert_eq!(*place, desk.driven.device_id, "it is kept");
    let help = format!("deskweave allow {} control", desk.driven.device_id);
    wait_until("the log says how to go on", || {
        desk.driver.stderr_text().contains(&help)
    });
    // Else they would reach the program here.
    assert_eq!(desk.a.grabbed(), (false, true), "until the keys are let go");
    for code in chord {
        desk.a.key(code, false);
    }
    wait_until("A is free again", || desk.a.grabbed() == FREE);
}

#[test]
fn capture_5_a_frozen_computer_is_left() {
    if !mode_is("capture_5_a_frozen_computer_is_left", "x11") {
        return;
    }
    let desk = Desk::new();
    desk.drive();
    desk.driven.signal("-STOP");
    desk.wait_home(ms(2500));
    desk.a.wait_free();
    desk.driven.signal("-CONT");
}

#[test]
fn a_computer_that_stops_while_it_is_driven_is_lost() {
    if !mode_is("a_computer_that_stops_while_it_is_driven_is_lost", "x11") {
        return;
    }
    for is_killed in [false, true] {
        let mut desk = Desk::new();
        desk.drive();
        desk.a.key(KEY_A, true);
        wait_until("the key arrives", || desk.b.keys_held() == [KEY_A]);
        assert_eq!(status(&desk.driver)["lastEnd"], Value::Null);
        if is_killed {
            desk.driven.signal("-KILL");
        } else {
            assert!(desk.driven.stop().success());
            // Not after a kill: X11 keeps a key down whose program is gone.
            assert!(desk.b.keys_held().is_empty(), "it lets the key go");
        }
        wait_until("the pointer is home", || desk.state() == "home");
        let end = status(&desk.driver)["lastEnd"].clone();
        assert_eq!(end["why"], "lost", "killed: {is_killed}");
        assert_eq!(end["device"], desk.driven.device_id.as_str());
        wait_until("the grab ends", || desk.a.grabbed() == FREE);
        desk.a.key(KEY_A, false);
    }
}

#[test]
fn capture_6_a_computer_that_does_not_accept() {
    if !mode_is("capture_6_a_computer_that_does_not_accept", "x11") {
        return;
    }
    let desk = Desk::new();
    desk.driven.signal("-STOP");
    desk.cross();
    assert_eq!(desk.a.grabbed(), TAKEN);
    desk.wait_home(ms(1500));
    desk.a.wait_free();
}

/// There lies the button that closes a program.
#[test]
fn a_push_in_the_top_corner_takes_longer() {
    if !mode_is("a_push_in_the_top_corner", "x11") {
        return;
    }
    let desk = Desk::new();
    let took = |y| {
        desk.a.put_pointer(WIDTH - 10, y);
        // After coming home, and so that only the push is timed.
        sleep(ms(700));
        let start = Instant::now();
        while desk.state() == "home" {
            assert!(start.elapsed() < ms(10_000), "it is no wall");
            desk.a.move_by(12, 0);
            sleep(ms(8));
        }
        start.elapsed()
    };
    // A busy computer can make a push longer, but never shorter.
    let is_quick = (0..5).any(|_| {
        let took = took(HEIGHT / 2);
        wait_until("B is driven", || status(&desk.driven)["state"] == "driven");
        sleep(ms(550));
        desk.push_back();
        took < ms(400)
    });
    assert!(is_quick, "in the middle it takes as long");
    let took = took(10);
    assert!(took >= ms(400), "{took:?}");
}

/// Each push would hold the pointer for a second.
#[test]
fn the_edge_to_a_computer_that_may_not_be_controlled_stays_closed() {
    if !mode_is("the_edge_stays_closed", "x11") {
        return;
    }
    let desk = Desk::new();
    let (a, b) = (&desk.driver, &desk.driven);
    let push = || {
        desk.a.put_pointer(WIDTH - 20, HEIGHT / 4);
        for _ in 0..20 {
            desk.a.move_by(30, 0);
            sleep(ms(20));
            assert_eq!(desk.state(), "home");
        }
        assert_eq!(desk.a.grabbed(), FREE);
    };
    desk.drive();
    b.choose("deny", &a.device_id, &["be-controlled"]);
    desk.wait_home(ms(500));
    connect_again(a, b);
    push();
    b.choose("allow", &a.device_id, &["be-controlled"]);
    connect_again(a, b);
    desk.drive();
    // The same from the other end.
    a.choose("deny", &b.device_id, &["control"]);
    assert_eq!(desk.state(), "home");
    assert_eq!(status(a)["capture"], "none");
    connect_again(a, b);
    push();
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
    desk.a.wait_free();
}

/// A new window without a window manager: place and size. It is not shown yet.
fn new_window(conn: &RustConnection, class: WindowClass, place: [i32; 4]) -> Window {
    let (root, window) = (conn.setup().roots[0].root, conn.generate_id().expect("id"));
    let aux = CreateWindowAux::new().override_redirect(1);
    let [x, y, width, height] = place.map(|n| n as i16);
    let (width, height) = (width as u16, height as u16);
    conn.create_window(0, window, root, x, y, width, height, 0, class, 0, &aux)
        .expect("create window");
    conn.sync().expect("sync");
    window
}

/// Longer than Weave stays at home for a lock screen.
const MAKES_WAY: Duration = Duration::from_millis(2100);

/// Like the lock screens that show a window before they take the input.
#[test]
fn the_pointer_comes_home_when_the_screen_locks() {
    if !mode_is("the_pointer_comes_home_when_the_screen_locks", "x11") {
        return;
    }
    let desk = Desk::new();
    let (a, class) = (&desk.a, WindowClass::INPUT_OUTPUT);
    let conn = &a.conn;
    let is_home = |what: &str| {
        // It does not wait for a key that is held, as else for 3 s.
        let start = Instant::now();
        wait_until(what, || a.grabbed() == FREE);
        assert!(start.elapsed() < Duration::from_secs(1), "{what}");
        desk.wait_home(ms(500));
        sleep(MAKES_WAY);
    };
    // One leaves a pixel at each side.
    for edge in [0, 1] {
        desk.drive();
        a.key(KEY_A, true);
        wait_until("held there", || desk.b.keys_held() == [KEY_A]);
        let place = [edge, edge, WIDTH - 2 * edge, HEIGHT - 2 * edge];
        let window = new_window(conn, class, place);
        is_home("a new window");
        wait_until("let go there", || desk.b.keys_held().is_empty());
        a.key(KEY_A, false);
        a.conn.destroy_window(window).expect("destroy");
    }

    // Made long before, and small: it gets its size when it is shown.
    let window = new_window(conn, class, [0, 0, 10, 10]);
    desk.drive();
    let whole = xproto::ConfigureWindowAux::new();
    let whole = whole.width(WIDTH as u32).height(HEIGHT as u32);
    a.conn.configure_window(window, &whole).expect("resize");
    a.conn.map_window(window).expect("map");
    a.conn.sync().expect("sync");
    is_home("shown now");
    a.conn.destroy_window(window).expect("destroy");

    // Others take the focus from every window, and try again after that.
    desk.drive();
    conn.set_input_focus(InputFocus::NONE, x11rb::NONE, x11rb::CURRENT_TIME)
        .expect("focus");
    conn.sync().expect("sync");
    // A window that closes meanwhile does not give it back.
    sleep(ms(50));
    let other = new_window(conn, class, [0, 0, 10, 10]);
    conn.destroy_window(other).expect("destroy");
    conn.sync().expect("sync");
    is_home("no focus");

    // Some give it back at once.
    desk.drive();
    for on in [a.root, x11rb::NONE, a.root] {
        conn.set_input_focus(InputFocus::NONE, on, x11rb::CURRENT_TIME)
            .expect("focus");
    }
    conn.sync().expect("sync");
    is_home("no focus for a moment");

    // The pointer is at home already, but Weave has the input until the key is let go.
    desk.drive();
    a.key(KEY_A, true);
    wait_until("held there", || desk.b.keys_held() == [KEY_A]);
    desk.push_back();
    assert!(a.grabbed().1, "until it is let go");
    let window = new_window(conn, class, [0, 0, WIDTH, HEIGHT]);
    is_home("a key is held");
    a.key(KEY_A, false);
    conn.destroy_window(window).expect("destroy");

    // One of two screens is enough.
    for (x, name) in [(0, &b"left"[..]), (WIDTH / 2, b"right")] {
        let name = conn.intern_atom(false, name).expect("ask").reply();
        let half = randr::MonitorInfo {
            name: name.expect("atom").atom,
            x: x as i16,
            width: WIDTH as u16 / 2,
            height: HEIGHT as u16,
            ..Default::default()
        };
        randr::set_monitor(conn, a.root, half).expect("set monitor");
    }
    conn.sync().expect("sync");
    // Xvfb tells nobody. So the capture opens anew.
    let there = &desk.driven.device_id;
    kvm(&desk.driver, json!({"unplace": there}));
    let place = json!({"place": {"device": there, "edge": "right"}});
    kvm(&desk.driver, place);
    wait_until("open", || status(&desk.driver)["capture"] == "x11");
    desk.drive();
    new_window(conn, class, [WIDTH / 2, 0, WIDTH / 2, HEIGHT]);
    is_home("one screen");
}

#[test]
#[cfg(all(feature = "kvm-portal", feature = "notifications"))]
fn the_pointer_comes_home_before_kde_locks() {
    if !mode_is("the_pointer_comes_home_before_kde_locks", "x11") {
        return;
    }
    let desktop = common::desktop::Desktop::without_service();
    let desk = Desk::with(vec![("DBUS_SESSION_BUS_ADDRESS", desktop.address())]);
    let at_home = desktop.connections();
    for _ in 0..2 {
        desk.drive();
        wait_until("it listens", || desktop.connections() == at_home + 1);
        // KDE tries for about 50 ms to get the input.
        desktop.is_about_to_lock();
        wait_until("free", || desk.a.grabbed() == FREE);
        desk.wait_home(ms(500));
        let listens = || desktop.connections() != at_home;
        wait_until("nobody listens at home", || !listens());
        sleep(MAKES_WAY);
    }
    // It works without the bus, too.
    drop(desktop);
    desk.drive();
    desk.push_back();
}

#[test]
fn other_windows_do_not_bring_the_pointer_home() {
    if !mode_is("other_windows_do_not_bring_the_pointer_home", "x11") {
        return;
    }
    let desk = Desk::new();
    let (a, class) = (&desk.a, WindowClass::INPUT_OUTPUT);
    // The window manager says which window is its own.
    let (manager, _) = RustConnection::connect(Some(&a.display)).expect("connect");
    let own = new_window(&manager, WindowClass::INPUT_ONLY, [0, 0, 1, 1]);
    let name = manager.intern_atom(false, b"_NET_SUPPORTING_WM_CHECK");
    let name = name.expect("ask").reply().expect("atom").atom;
    let (kind, mode) = (xproto::AtomEnum::WINDOW, xproto::PropMode::REPLACE);
    manager
        .change_property32(mode, a.root, name, kind, &[own])
        .expect("set property");
    manager.sync().expect("sync");

    desk.drive();
    let show = |what: &str, window: Window| {
        a.conn.map_window(window).expect("map");
        a.conn.sync().expect("sync");
        // What moves now comes to Weave after the window.
        let before = desk.b.at();
        a.move_by(5, 0);
        wait_until("it still moves there", || desk.b.at() != before);
        assert_eq!(desk.state(), "driving", "{what}");
        a.conn.unmap_window(window).expect("unmap");
    };
    let (conn, whole) = (&a.conn, [0, 0, WIDTH, HEIGHT]);
    let menu = [2, 2, WIDTH - 4, HEIGHT - 4];
    show("a menu", new_window(conn, class, menu));
    show("a bar", new_window(conn, class, [0, 0, WIDTH, 30]));
    // Gone before Weave can ask for its size.
    let window = new_window(conn, class, menu);
    conn.map_window(window).expect("map");
    conn.destroy_window(window).expect("destroy");
    show("a frame", new_window(&manager, class, whole));

    // What a window manager with effects draws on. The server makes it. In x11rb this question is part of a feature that nothing
    // else needs, but its answer looks like that for an atom.
    let effects = manager.extension_information("Composite").expect("ask");
    let mut question = vec![effects.expect("Composite").major_opcode, 7, 2, 0];
    question.extend(a.root.to_ne_bytes());
    let question = [std::io::IoSlice::new(&question)];
    let answer = manager.send_request_with_reply::<xproto::InternAtomReply>(&question, vec![]);
    let overlay = answer.expect("ask").reply().expect("overlay").atom;
    show("effects", overlay);

    // A window that had the focus closes, and the window manager gives it to another one.
    let [window, other] = [menu, menu].map(|place| new_window(conn, class, place));
    let focus = |on: Window| {
        conn.set_input_focus(InputFocus::NONE, on, x11rb::CURRENT_TIME)
            .expect("focus");
        conn.sync().expect("sync");
    };
    for goes_first in [true, false] {
        conn.map_window(window).expect("map");
        conn.map_window(other).expect("map");
        focus(window);
        if goes_first {
            conn.unmap_window(window).expect("unmap");
        } else {
            focus(x11rb::NONE);
            sleep(ms(30));
            conn.unmap_window(window).expect("unmap");
        }
        focus(other);
        sleep(ms(400));
        assert_eq!(desk.state(), "driving", "{goes_first}");
    }

    // A window manager would do the rest for it.
    let film = conn.generate_id().expect("id");
    let (aux, width, height) = (CreateWindowAux::new(), WIDTH as u16, HEIGHT as u16);
    conn.create_window(0, film, a.root, 0, 0, width, height, 0, class, 0, &aux)
        .expect("create window");
    show("a film", film);
}

/// As that of Xfce does: between two of its windows nobody has the input.
#[test]
fn nobody_goes_over_from_a_lock_screen() {
    if !mode_is("nobody_goes_over_from_a_lock_screen", "x11") {
        return;
    }
    let desk = Desk::new();
    let (a, conn) = (&desk.a, &desk.a.conn);
    let events = || {
        let root = conn.get_window_attributes(a.root).expect("ask");
        root.reply().expect("root").all_event_masks
    };
    let at_home = events();
    let of_windows = EventMask::SUBSTRUCTURE_NOTIFY | EventMask::FOCUS_CHANGE;
    assert!((at_home & of_windows) == EventMask::NO_EVENT, "{at_home:?}");
    let push = |rounds: usize, state: &str| {
        a.put_pointer(WIDTH - 20, HEIGHT / 4);
        for _ in 0..rounds {
            a.move_by(30, 0);
            sleep(ms(10));
            assert_eq!(desk.state(), state);
        }
    };
    let focus = |on: Window| {
        conn.set_input_focus(InputFocus::NONE, on, x11rb::CURRENT_TIME)
            .expect("focus");
        conn.sync().expect("sync");
    };
    // One that is not shown does not matter.
    let whole = [0, 0, WIDTH, HEIGHT];
    new_window(conn, WindowClass::INPUT_OUTPUT, whole);
    // Nor does one that lets every click through, as those of programs that draw on the screen.
    let open = new_window(conn, WindowClass::INPUT_OUTPUT, whole);
    let order = xproto::ClipOrdering::UNSORTED;
    conn.shape_rectangles(SO::SET, SK::INPUT, order, open, 0, 0, &[])
        .expect("shape");
    conn.map_window(open).expect("map");
    conn.sync().expect("sync");
    // It takes the focus, and tries again for the input up to a second later.
    desk.drive();
    focus(x11rb::NONE);
    desk.wait_home(ms(1000));
    push(100, "home");
    let window = new_window(conn, WindowClass::INPUT_OUTPUT, whole);
    conn.map_window(window).expect("map");
    conn.sync().expect("sync");
    sleep(MAKES_WAY);
    push(200, "home");
    a.wait_free();
    assert_eq!(events(), at_home, "nothing is looked at");
    let is_told = || {
        let said = desk.driver.run_cli(&["status"]).stdout;
        let said = String::from_utf8_lossy(&said).contains("covers the whole screen");
        assert_eq!(status(&desk.driver)["lastEnd"]["why"] == "covered", said);
        said
    };
    assert!(is_told());

    // It has ended, and left the focus with no window in particular.
    conn.destroy_window(window).expect("destroy");
    focus(a.root);
    wait_until("the lock screen is forgotten", || !is_told());
    for _ in 0..2 {
        desk.drive();
        desk.push_back();
        sleep(ms(550));
    }
    assert_eq!(events(), at_home, "nothing is looked at");
}

/// The tests above only pretend. `scripts/x11-lockers.sh` starts this one with each of the real ones.
#[test]
fn a_real_lock_screen_gets_the_input() {
    let Ok(locker) = std::env::var("DESKWEAVE_TEST_LOCKER") else {
        println!("a_real_lock_screen_gets_the_input: skipped (requires DESKWEAVE_TEST_LOCKER)");
        return;
    };
    let bus = std::env::var("DBUS_SESSION_BUS_ADDRESS").expect("a bus of its own");
    let desk = Desk::with(vec![("DBUS_SESSION_BUS_ADDRESS", bus)]);
    let a = &desk.a;
    desk.drive();
    let mut locker_program = Command::new("sh")
        .args(["-c", &locker])
        .env("DISPLAY", &a.display)
        .spawn()
        .expect("sh");
    // Somebody moves the mouse all the time. Some need seconds to start, and try again only after a while.
    let start = Instant::now();
    while desk.state() != "home" {
        assert!(start.elapsed() < ms(30_000), "the pointer is still away");
        a.move_by(1, 0);
        sleep(ms(20));
    }
    println!("home {:?} after the start of {locker}", start.elapsed());
    wait_until("it has the mouse and the keyboard", || {
        a.grabbed() == (true, true)
    });
    a.put_pointer(WIDTH - 20, HEIGHT / 4);
    for _ in 0..200 {
        a.move_by(30, 0);
        sleep(ms(10));
        assert_eq!(desk.state(), "home");
    }
    assert_eq!(a.grabbed(), (true, true));
    // What it has started ends with its display.
    let _ = locker_program.kill();
    let _ = locker_program.wait();
}

/// The display of the computer that is controlled stands still, with a key down.
#[test]
fn a_display_that_stands_still_does_not_hold_up_the_rest() {
    if !mode_is("stands still", "x11") {
        return;
    }
    let desk = Desk::new();
    // It controls the other one, too, so it has a second connection to its display.
    let (driver, driven) = (&desk.driver, &desk.driven);
    driven.choose("allow", &driver.device_id, &["control"]);
    connect_again(driver, driven);
    let place = json!({"place": {"device": driver.device_id, "edge": "left"}});
    kvm(driven, place);
    let captures = || status(driven)["capture"] == "x11";
    wait_until("its own mouse is watched", captures);
    desk.drive_far();
    desk.a.key(KEY_A, true);
    wait_until("A is held", || desk.b.keys_held() == [KEY_A]);
    let ask = |limit: Duration| {
        let mut line = String::new();
        let stream = desk.driven.ipc_ask("kvm", json!({}));
        stream.set_read_timeout(Some(limit)).expect("timeout");
        let read = BufReader::new(stream).read_line(&mut line);
        assert!(read.is_ok(), "no answer within {limit:?}");
        let answer: Value = serde_json::from_str(&line).expect("json");
        answer["result"].clone()
    };

    has_asked_for_the_device(driven);
    desk.b.signal("-STOP");
    // The display gets this one only when it goes on, if at all.
    desk.a.key(KEY_SHIFT, true);
    goes_on(driven, || desk.move_a_lot(1_500));
    let limit = Instant::now() + ms(30_000);
    // One wait of 5 seconds, and not one for each connection.
    while ask(ms(7_500))["why"] != "hangs" {
        assert!(Instant::now() < limit, "it never gives up");
        // A slow computer makes one move out of many.
        desk.move_a_lot(200);
    }
    desk.wait_home(ms(5_000));
    desk.a.key(KEY_A, false);
    desk.a.key(KEY_SHIFT, false);
    for _ in 0..5 {
        assert_eq!(ask(ms(1_000))["backend"], "none");
    }

    desk.b.signal("-CONT");
    wait_until("it can be controlled again", || {
        status(&desk.driven)["backend"] == "x11"
    });
    wait_until("no key is down", || desk.b.keys_held().is_empty());
    wait_until("its own mouse is watched again", captures);
    desk.drive();
    assert_eq!(desk.b.keys_held(), [0; 0], "a key went down again");
}

/// The way to the display is full, and more comes after it.
#[test]
fn what_waits_for_a_display_keeps_its_order() {
    if !mode_is("it keeps its order", "x11") {
        return;
    }
    let desk = Desk::new();
    desk.drive_far();
    desk.b.typed();
    desk.b.signal("-STOP");
    // Without a sign of life for 2 s the pointer would go home.
    desk.move_a_lot(200);
    let word = [KEY_A, KEY_A + 1, KEY_A, KEY_A + 2, KEY_A + 3, KEY_A];
    desk.a.key(KEY_SHIFT, true);
    word.iter().for_each(|key| desk.a.tap(*key));
    desk.a.key(KEY_SHIFT, false);
    desk.a.tap(KEY_A);
    desk.b.signal("-CONT");
    let mut want = vec![(KEY_SHIFT, false)];
    want.extend(word.map(|key| (key, true)));
    want.push((KEY_A, false));
    let mut typed = Vec::new();
    wait_until("all is typed", || {
        typed.extend(desk.b.typed());
        typed.len() >= want.len()
    });
    assert_eq!(typed, want);
    wait_until("no key is down", || desk.b.keys_held().is_empty());
    assert_eq!(desk.state(), "driving");
}

/// The display takes no more in the middle of what is typed, and then it goes on. Once, the right is gone by then.
#[test]
fn what_waits_for_a_display_is_typed_only_with_the_right() {
    if !mode_is("not without the right", "x11") {
        return;
    }
    let screen = Screen::new();
    let daemon = DaemonGuard::start(DaemonOptions {
        x_display: Some(screen.display.clone()),
        allow: &["be-controlled"],
        ..DaemonOptions::default()
    });
    let peer = RawLinkPeer::connect_and_pair(&daemon, &"1".repeat(32), "Drives");
    wait_until("it can be driven", || status(&daemon)["backend"] == "x11");
    let enter = json!({"edge": "left", "position": 0.5});
    peer.send(&Packet::kvm(packet::TYPE_KVM_ENTER, 1, enter));
    wait_until("it is driven", || status(&daemon)["state"] == "driven");
    // One packet. The way to the display is full long before its end.
    let mut seq = 0;
    let mut types = |codes: &[u16]| {
        let events = codes.iter().flat_map(|code| [(code, true), (code, false)]);
        let events = events.map(|(code, pressed)| {
            seq += 1;
            let key = json!({"code": code, "pressed": pressed});
            json!({"seq": seq, "moveSeq": 0, "fence": [0.0, 0.0], "key": key})
        });
        let events: Vec<Value> = events.collect();
        screen.signal("-STOP");
        let events = json!({ "events": events });
        peer.send(&Packet::kvm(packet::TYPE_KVM_EVENTS, 1, events));
        sleep(ms(300));
    };
    let text: Vec<u16> = (0..128).map(|i| KEY_A + i % 5).collect();
    screen.typed();
    types(&text);
    screen.signal("-CONT");
    let mut typed = Vec::new();
    wait_until("all is typed", || {
        typed.extend(screen.typed());
        typed.len() >= text.len()
    });
    let typed: Vec<u16> = typed.into_iter().map(|(code, _)| code).collect();
    assert_eq!(typed, text);

    let (first, last) = (KEY_A, KEY_A + 1);
    types(&[&[first; 120][..], &[last; 8]].concat());
    std::thread::scope(|scope| {
        // Its answer waits for the display.
        scope.spawn(|| daemon.run_cli(&["deny", &peer.id, "be-controlled"]));
        wait_until("the right is gone", || {
            daemon.find_device(&peer.id).expect("device")["connected"] == false
        });
        screen.signal("-CONT");
    });
    wait_until("it is over", || status(&daemon)["backend"] == "none");
    let typed = screen.typed();
    assert!(typed.contains(&(first, false)), "nothing came");
    assert!(!typed.contains(&(last, false)), "{} keys", typed.len());
    assert!(screen.keys_held().is_empty());
}

/// How many events of the input fit on the way to this display, which stands still.
fn fit_on_the_way(screen: &Screen) -> usize {
    let number = screen.display.trim_start_matches(':');
    let number = number.split('.').next().expect("a number");
    let mut way = UnixStream::connect(format!("/tmp/.X11-unix/X{number}")).expect("a way");
    let has_room = |way: &UnixStream| {
        let mut way = libc::pollfd {
            fd: way.as_raw_fd(),
            events: libc::POLLOUT,
            revents: 0,
        };
        // SAFETY: it is one entry, and it lives until the call is over.
        unsafe { libc::poll(&raw mut way, 1, 0) == 1 }
    };
    let mut fit = 0;
    while has_room(&way) {
        // As long as `xtest::fake_input`.
        way.write_all(&[0; 36]).expect("room");
        fit += 1;
    }
    fit
}

/// Somebody who drives a display that stands still. What it does is on the way there, and then the right goes away.
struct Rightless {
    screen: Screen,
    daemon: DaemonGuard,
    peer: RawLinkPeer,
}

impl Rightless {
    fn new() -> Self {
        let screen = Screen::new();
        let display = screen.display.clone();
        Self::on(screen, &display)
    }

    fn on(screen: Screen, display: &str) -> Self {
        let daemon = DaemonGuard::start(DaemonOptions {
            x_display: Some(display.to_owned()),
            allow: &["be-controlled"],
            ..DaemonOptions::default()
        });
        let peer = RawLinkPeer::connect_and_pair(&daemon, &"1".repeat(32), "Drives");
        wait_until("it can be driven", || status(&daemon)["backend"] == "x11");
        screen.put_pointer(WIDTH / 2, HEIGHT / 2);
        screen.typed();
        Self {
            screen,
            daemon,
            peer,
        }
    }

    fn enters(&self) {
        let enter = json!({"edge": "left", "position": 0.5});
        self.peer
            .send(&Packet::kvm(packet::TYPE_KVM_ENTER, 1, enter));
    }

    /// Until Weave has nothing more to ask the display for it.
    fn drives(&self) {
        self.enters();
        wait_until("it is driven", || {
            let status = status(&self.daemon);
            status["state"] == "driven" && status["capture"] == "x11"
        });
        wait_until("it is there", || self.screen.at().0 < WIDTH / 4);
    }

    fn sends(&self, events: &[(f64, &str, u16, bool)]) {
        let events = events.iter().zip(1..);
        let events = events.map(|(&(x, what, code, pressed), seq)| {
            let moved = i32::from(x != 0.0);
            let mut event = json!({"seq": seq, "moveSeq": moved, "fence": [x, 0.0]});
            event[what] = json!({"code": code, "pressed": pressed});
            event
        });
        let events: Vec<Value> = events.collect();
        let events = json!({ "events": events });
        self.peer
            .send(&Packet::kvm(packet::TYPE_KVM_EVENTS, 1, events));
        sleep(ms(300));
    }

    /// The display goes on after the right is gone.
    fn loses(&self, how: &str) {
        let id = &self.peer.id;
        let command = match how {
            "pause" => vec!["pause", "on"],
            "unpair" => vec!["unpair", id],
            _ => vec!["deny", id, "be-controlled"],
        };
        std::thread::scope(|scope| {
            // Its answer waits for the display.
            scope.spawn(|| self.daemon.run_cli(&command));
            wait_until("the right is gone", || {
                let device = self.daemon.find_device(id).expect("the device");
                device["connected"] == false || device["paired"] == false
            });
            self.screen.signal("-CONT");
        });
        wait_until("it is over", || status(&self.daemon)["backend"] == "none");
    }
}

/// Only what is down is let go then: no key that waited is pressed, and the pointer does not move.
#[test]
fn what_waited_for_a_display_ends_with_the_right() {
    if !mode_is("ends with the right", "x11") {
        return;
    }
    for how in ["deny", "pause", "unpair"] {
        let it = Rightless::new();
        let start = it.screen.at();
        it.screen.signal("-STOP");
        it.enters();
        sleep(ms(300));
        it.loses(how);
        assert_eq!(it.screen.at(), start, "it comes: {how}");

        let it = Rightless::new();
        it.drives();
        let start = it.screen.at();
        it.screen.signal("-STOP");
        let fit = fit_on_the_way(&it.screen);
        // A button or two are held all the time, so that it is a key press that waits. It moves before they are let go.
        let buttons = &[272, 273][..2 - fit % 2];
        let mut events = Vec::new();
        events.extend(buttons.iter().map(|&code| (0.0, "button", code, true)));
        for _ in 0..60 {
            events.extend([(0.0, "key", KEY_A, true), (0.0, "key", KEY_A, false)]);
        }
        events.extend(buttons.iter().map(|&code| (200.0, "button", code, false)));
        assert!(events.len() > fit + 10, "{fit}");
        it.sends(&events);
        it.loses(how);
        let typed = it.screen.typed().len();
        assert_eq!(typed, (fit - buttons.len()) / 2, "{fit} fit: {how}");
        assert_eq!(it.screen.at(), start, "it moves: {how}");
        assert!(it.screen.keys_held().is_empty() && !it.screen.button_held());
    }
}

/// Shift is held while the display stands still for longer than Weave waits for a sign of life.
#[test]
fn a_key_that_is_held_stays_down_while_the_display_stands_still() {
    if !mode_is("stays down", "x11") {
        return;
    }
    let it = Rightless::new();
    it.drives();
    let mut seq = 0;
    let mut sends = |keys: &[(u16, bool)]| {
        let events = keys.iter().map(|&(code, pressed)| {
            seq += 1;
            let key = json!({"code": code, "pressed": pressed});
            json!({"seq": seq, "moveSeq": 0, "fence": [0.0, 0.0], "key": key})
        });
        let events = json!({ "events": events.collect::<Vec<_>>() });
        it.peer
            .send(&Packet::kvm(packet::TYPE_KVM_EVENTS, 1, events));
    };
    sends(&[(KEY_SHIFT, true)]);
    wait_until("Shift is held", || it.screen.keys_held() == [KEY_SHIFT]);
    has_asked_for_the_device(&it.daemon);
    it.screen.signal("-STOP");
    sends(&[(KEY_A, true), (KEY_A, false)].repeat(60));
    sleep(ms(3_500));
    it.screen.signal("-CONT");
    sleep(ms(300));
    sends(&[(KEY_A + 1, true), (KEY_A + 1, false)]);
    let mut typed = Vec::new();
    wait_until("all is typed", || {
        typed.extend(it.screen.typed());
        typed.contains(&(KEY_A + 1, true)) || typed.contains(&(KEY_A + 1, false))
    });
    assert_eq!(typed.last(), Some(&(KEY_A + 1, true)));
    // Now it is silent.
    wait_until("Shift is let go", || it.screen.keys_held().is_empty());
}

/// A display may drop what it has not read when the connection ends. Then a key would stay down.
#[test]
fn a_display_that_stands_still_for_long_reads_the_end() {
    if !mode_is("reads the end", "x11") {
        return;
    }
    let screen = Screen::new();
    let way = Way::to(&screen);
    let it = Rightless::on(screen, &way.display);
    // The input goes this way. The next one watches the mouse, and nothing gets lost there.
    let input = way.made();
    it.drives();
    it.screen.signal("-STOP");
    // There is room for everything, and for letting go of the last one.
    let keys = fit_on_the_way(&it.screen) / 2 - 2;
    let mut events = [(0.0, "key", KEY_A, true), (0.0, "key", KEY_A, false)].repeat(keys);
    events.push((0.0, "key", KEY_A + 1, true));
    it.sends(&events);
    goes_on(&it.daemon, || {
        it.daemon.run_cli(&["deny", &it.peer.id, "be-controlled"]);
    });
    // Weave can wait for one after the other.
    sleep(ms(4_500));
    assert!(!way.has_ended(input), "the connection has ended");
    it.screen.signal("-CONT");
    let mut typed = 0;
    wait_until("all is typed", || {
        typed += it.screen.typed().len();
        typed == keys + 1
    });
    wait_until("it is let go", || it.screen.keys_held().is_empty());
}

/// Then there is not even room for the question if the display goes on.
#[test]
fn a_way_that_is_just_full_holds_nobody() {
    if !mode_is("just full", "x11") {
        return;
    }
    let it = Rightless::new();
    it.drives();
    it.screen.signal("-STOP");
    let fit = fit_on_the_way(&it.screen);
    let events = (0..fit).map(|i| (0.0, "key", KEY_A, i % 2 == 0));
    it.sends(&events.collect::<Vec<_>>());
    goes_on(&it.daemon, || {
        it.daemon.run_cli(&["deny", &it.peer.id, "be-controlled"]);
    });
    it.screen.signal("-CONT");
}

/// Between two scales the pointer goes as far as at home, counted in what both show equally large.
#[test]
fn the_pointer_goes_as_far_at_another_scale() {
    if !mode_is("another scale", "x11") {
        return;
    }
    let desk = Desk::new();
    // One step of the hand after the other, so that the parts of pixels count.
    for (here, there, want) in [
        (96, 96, 100),
        (192, 96, 50),
        (96, 192, 200),
        (192, 192, 100),
        (144, 96, 67),
        (192, 144, 75),
    ] {
        desk.a.letters(here);
        desk.b.letters(there);
        desk.drive();
        desk.a.move_by(100, 0);
        sleep(ms(300));
        let start = desk.b.at();
        for _ in 0..100 {
            desk.a.move_by(1, 0);
        }
        let end = (start.0 + want, start.1);
        wait_until(
            &format!("{here} to {there}: {want} pixels from {start:?}"),
            || near(desk.b.at(), end),
        );
        sleep(ms(200));
        assert!(
            near(desk.b.at(), end),
            "{here} to {there}: {start:?} to {:?}",
            desk.b.at()
        );

        // The way home is 60 pixels of the hand and never more, at each scale. First to the edge, and a pause, so that nothing counts yet.
        while desk.b.at().0 > 0 {
            desk.a.move_by(-4, 0);
            sleep(ms(8));
        }
        sleep(ms(700));
        let push = |steps| {
            for _ in 0..steps {
                desk.a.move_by(-3, 0);
                sleep(ms(15));
            }
        };
        push(17);
        sleep(ms(100));
        assert_eq!(desk.state(), "driving", "{here} to {there}: home too early");
        push(3);
        sleep(ms(100));
        assert_eq!(
            desk.state(),
            "home",
            "{here} to {there}: the way home got longer"
        );
        sleep(ms(600));
    }
}

/// It counts real pixels, also right after a newer one, which does not.
#[test]
fn an_older_weave_moves_the_pointer_as_always() {
    if !mode_is("an older one", "x11") {
        return;
    }
    let screen = Screen::new();
    screen.letters(192);
    let daemon = DaemonGuard::start(DaemonOptions {
        x_display: Some(screen.display.clone()),
        allow: &["be-controlled"],
        ..DaemonOptions::default()
    });
    let mut old = common::capabilities();
    for list in [&mut old.incoming, &mut old.outgoing] {
        list.retain(|name| *name != packet::TYPE_KVM_SCALED);
    }
    for (id, lists, want) in [("1", common::capabilities(), 200), ("2", old, 100)] {
        let peer = RawLinkPeer::connect_and_pair_as(&daemon, &id.repeat(32), "Drives", lists);
        wait_until("it can be driven", || status(&daemon)["backend"] == "x11");
        let enter = json!({"edge": "left", "position": 0.5});
        peer.send(&Packet::kvm(packet::TYPE_KVM_ENTER, 1, enter));
        wait_until("it is driven", || status(&daemon)["state"] == "driven");
        let start = screen.at();
        let go = json!({"moveSeq": 1, "dx": 100.0, "dy": 0.0});
        peer.send(&Packet::kvm(packet::TYPE_KVM_MOVE, 1, go));
        let end = (start.0 + want, start.1);
        wait_until(&format!("{want} pixels"), || near(screen.at(), end));
        peer.send(&Packet::kvm(packet::TYPE_KVM_LEAVE, 1, json!({})));
        wait_until("it is home", || status(&daemon)["state"] == "home");
    }
}

/// A way to a display that can stand still for new programs, too.
struct Way {
    display: String,
    state: Arc<AtomicU32>,
    /// So many connections were made.
    made: Arc<AtomicU32>,
    /// The program ended these, counted from 1.
    ended: Arc<Mutex<Vec<u32>>>,
}

impl Way {
    const OPEN: u32 = 0;
    /// Only the first words on a new connection get through.
    const GREETS: u32 = 1;
    /// The display tells what happens, but hears nothing.
    const DEAF: u32 = 2;
    const CLOSED: u32 = 3;
    /// Nobody is let in, and only two can wait, as with GNOME. Only at the start.
    const FULL: u32 = 4;

    fn to(screen: &Screen) -> Self {
        Self::that_is(Self::OPEN, screen)
    }

    fn that_is(state: u32, screen: &Screen) -> Self {
        let socket = |display: &str| format!("/tmp/.X11-unix/X{}", &display[1..]);
        // No screen has this number, see there.
        static NEXT: AtomicU32 = AtomicU32::new(1000);
        let number = std::process::id() % 200 + NEXT.fetch_add(200, Ordering::Relaxed);
        let display = format!(":{number}");
        let _ = std::fs::remove_file(socket(&display));
        let listener = UnixListener::bind(socket(&display)).expect("bind");
        if state == Self::FULL {
            // SAFETY: only takes numbers, and the socket is ours.
            assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 1) }, 0);
        }
        let (to, state) = (socket(&screen.display), Arc::new(AtomicU32::new(state)));
        let made = Arc::new(AtomicU32::new(0));
        let (now, count) = (Arc::clone(&state), Arc::clone(&made));
        let ended = Arc::new(Mutex::new(Vec::new()));
        let ends_here = Arc::clone(&ended);
        std::thread::spawn(move || {
            while now.load(Ordering::SeqCst) == Self::FULL {
                sleep(ms(1));
            }
            for client in listener.incoming() {
                let client = client.expect("a program");
                let number = count.fetch_add(1, Ordering::SeqCst) + 1;
                let server = UnixStream::connect(&to).expect("the display");
                let ends = (
                    client.try_clone().expect("clone"),
                    server.try_clone().expect("clone"),
                );
                let program = Self::carry(client, server, Self::OPEN, Arc::clone(&now));
                Self::carry(ends.1, ends.0, Self::DEAF, Arc::clone(&now));
                let ended = Arc::clone(&ends_here);
                std::thread::spawn(move || {
                    let _ = program.join();
                    ended.lock().expect("the list").push(number);
                });
            }
        });
        Self {
            display,
            state,
            made,
            ended,
        }
    }

    /// `passes`: the state in which this direction is open, too.
    fn carry(
        mut from: UnixStream,
        mut to: UnixStream,
        passes: u32,
        state: Arc<AtomicU32>,
    ) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            let (mut part, mut greeting) = ([0; 65_536], None);
            while let Ok(n @ 1..) = from.read(&mut part) {
                // The display sometimes writes its greeting in two parts. Its length is in the first.
                let left = greeting.unwrap_or_else(|| match passes {
                    Self::DEAF => 8 + 4 * usize::from(u16::from_ne_bytes([part[6], part[7]])),
                    _ => n,
                });
                let open = [
                    Self::OPEN,
                    passes,
                    if left > 0 { Self::GREETS } else { passes },
                ];
                while !open.contains(&state.load(Ordering::SeqCst)) {
                    sleep(ms(1));
                }
                greeting = Some(left.saturating_sub(n));
                if to.write_all(&part[..n]).is_err() {
                    break;
                }
            }
            let _ = to.shutdown(std::net::Shutdown::Both);
        })
    }

    fn has_ended(&self, number: u32) -> bool {
        self.ended.lock().expect("the list").contains(&number)
    }

    fn made(&self) -> u32 {
        self.made.load(Ordering::SeqCst)
    }

    fn is(&self, state: u32) {
        self.state.store(state, Ordering::SeqCst);
    }
}

impl Drop for Way {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(format!("/tmp/.X11-unix/X{}", &self.display[1..]));
    }
}

/// Nothing is known of it yet when the pointer comes.
#[test]
fn a_pointer_that_comes_to_a_display_that_stands_still_holds_nobody() {
    if !mode_is("comes to one that stands still", "x11") {
        return;
    }
    let desk = Desk::new();
    desk.b.signal("-STOP");
    goes_on(&desk.driven, || {
        desk.a.put_pointer(WIDTH - 20, HEIGHT / 4);
        for _ in 0..60 {
            desk.a.move_by(30, 0);
            sleep(ms(20));
        }
    });
    // It came, was given up here, and is home.
    assert_eq!(status(&desk.driven)["why"], "hangs");
    desk.wait_home(ms(5_000));
    desk.b.signal("-CONT");
    common::wait_for("it can be controlled again", ms(20_000), || {
        status(&desk.driven)["backend"] == "x11"
    });
    desk.drive();
}

/// The display tells of each movement meanwhile, but answers nothing.
#[test]
fn the_way_home_while_the_mouse_moves_holds_nobody() {
    if !mode_is("home while it moves", "x11") {
        return;
    }
    let desk = Desk::new();
    desk.drive_far();
    desk.a.conn.grab_server().expect("hold");
    desk.a.conn.sync().expect("sync");
    goes_on(&desk.driver, || {
        std::thread::scope(|scope| {
            scope.spawn(|| desk.driver.run_cli(&["pause", "on"]));
            desk.move_a_lot(6_000);
        });
    });
    desk.a.conn.ungrab_server().expect("let go");
    desk.a.conn.sync().expect("sync");
    wait_until("free", || desk.a.grabbed() == FREE);
}

/// The other computer does not wait for the display here: it hears at once that the pointer is home.
#[test]
fn the_way_home_from_a_display_that_stands_still_holds_nobody() {
    if !mode_is("home from one that stands still", "x11") {
        return;
    }
    let desk = Desk::new();
    desk.drive_far();
    desk.a.key(KEY_A, true);
    wait_until("A is held", || desk.b.keys_held() == [KEY_A]);
    desk.a.signal("-STOP");
    goes_on(&desk.driver, || {
        std::thread::scope(|scope| {
            // It answers when the display has been given up.
            scope.spawn(|| desk.driver.run_cli(&["pause", "on"]));
            let start = Instant::now();
            wait_until("A is let go there", || desk.b.keys_held().is_empty());
            assert!(start.elapsed() < ms(2_500), "{:?}", start.elapsed());
        });
    });
    desk.a.signal("-CONT");
    desk.a.key(KEY_A, false);
    desk.driver.run_cli(&["pause", "off"]);
    connect_again(&desk.driver, &desk.driven);
    common::wait_for("it watches again", ms(20_000), || {
        status(&desk.driver)["capture"] == "x11"
    });
    desk.a.wait_free();
    desk.drive();
    assert!(desk.b.keys_held().is_empty());
}

/// Somebody takes the right away while a key is down, and turns off what watches the mouse, too.
#[test]
fn the_end_at_a_display_that_stands_still_holds_nobody() {
    if !mode_is("the end at one that stands still", "x11") {
        return;
    }
    let desk = Desk::new();
    let (driver, driven) = (&desk.driver, &desk.driven);
    desk.drive_far();
    desk.a.key(KEY_A, true);
    wait_until("A is held", || desk.b.keys_held() == [KEY_A]);
    has_asked_for_the_device(driven);
    desk.b.signal("-STOP");
    goes_on(driven, || {
        driven.run_cli(&["deny", &driver.device_id, "be-controlled"]);
    });
    desk.b.signal("-CONT");
    wait_until("A is let go", || desk.b.keys_held().is_empty());
    desk.a.key(KEY_A, false);

    // Here it only watches.
    desk.wait_home(ms(5_000));
    desk.a.signal("-STOP");
    goes_on(driver, || {
        driver.run_cli(&["deny", &driven.device_id, "control"]);
    });
    desk.a.signal("-CONT");
}

/// The display goes on, and stands still again before Weave could let go of the key.
#[test]
fn a_display_that_stands_still_twice_does_not_keep_a_key_down() {
    if !mode_is("stands still twice", "x11") {
        return;
    }
    let (desk, way) = Desk::with_a_way();
    desk.drive_far();
    desk.a.key(KEY_A, true);
    wait_until("A is held", || desk.b.keys_held() == [KEY_A]);
    let before = way.made();
    way.is(Way::CLOSED);
    let limit = Instant::now() + ms(30_000);
    while desk.state() != "home" {
        assert!(Instant::now() < limit, "it never gives up");
        desk.move_a_lot(200);
    }
    desk.a.key(KEY_A, false);

    way.is(Way::GREETS);
    common::wait_for("it tries again", ms(20_000), || way.made() > before);
    goes_on(&desk.driven, || ());
    assert_eq!(desk.b.keys_held(), [KEY_A]);
    way.is(Way::OPEN);
    common::wait_for("it can be controlled again", ms(20_000), || {
        status(&desk.driven)["backend"] == "x11"
    });
    wait_until("A is let go", || desk.b.keys_held().is_empty());
    desk.drive();
}

/// Weave asks from what a key comes, and gets no answer. That is not a hand on this computer.
#[test]
fn a_display_that_does_not_answer_is_not_a_hand_here() {
    if !mode_is("does not answer", "x11") {
        return;
    }
    let (desk, way) = Desk::with_a_way();
    desk.drive_far();
    way.is(Way::DEAF);
    // The first key that it hears of.
    desk.b.tap(KEY_A);
    let log = || desk.driven.stderr_text();
    let ended = || log().contains("input capture stopped working");
    common::wait_for("it gives up", ms(20_000), ended);
    assert_eq!(status(&desk.driven)["why"], "hangs");
    assert!(!log().contains("the pointer goes back"), "{}", log());
    desk.wait_home(ms(5_000));
    way.is(Way::OPEN);
    wait_until("it can be controlled again", || {
        status(&desk.driven)["backend"] == "x11"
    });
    desk.drive();
}

/// As some window managers do while a window is dragged.
#[test]
fn a_program_that_holds_the_driven_display_does_not_keep_the_button_down() {
    if !mode_is("holds the driven display", "x11") {
        return;
    }
    let desk = Desk::new();
    desk.drive_far();
    desk.a.button(true);
    wait_until("the button is held", || desk.b.button_held());
    desk.b.conn.grab_server().expect("hold");
    desk.b.conn.sync().expect("sync");
    desk.a.button(false);
    wait_until("the button is let go", || !desk.b.button_held());
    let start = desk.b.at();
    desk.move_a_lot(1_500);
    desk.a.move_by(50, 0);
    wait_until("the pointer moves", || desk.b.at().0 > start.0 + 20);
    assert_eq!(status(&desk.driven)["state"], "driven");
    desk.b.conn.ungrab_server().expect("let go");
    desk.b.conn.sync().expect("sync");
}

/// The same as at the first one for the clipboard.
#[cfg(feature = "clipboard")]
#[test]
fn the_clipboard_goes_on_after_the_display_stood_still() {
    if !mode_is("clipboard stands still", "x11") {
        return;
    }
    let screen = Screen::new();
    let way = Way::to(&screen);
    let daemon = DaemonGuard::start(DaemonOptions {
        x_display: Some(way.display.clone()),
        allow: &["clipboard"],
        ..DaemonOptions::default()
    });
    let peer = RawLinkPeer::connect_and_pair(&daemon, &"7".repeat(32), "Copies");
    let clipboard = screen.conn.intern_atom(false, b"CLIPBOARD").expect("ask");
    let clipboard = clipboard.reply().expect("an answer").atom;
    // Only Weave copies anything there, and each connection of it has another number.
    let owner = || {
        let owner = screen.conn.get_selection_owner(clipboard).expect("ask");
        owner.reply().expect("an answer").owner
    };
    peer.send(&Packet::clipboard("before"));
    wait_until("it is copied", || owner() != x11rb::NONE);
    let old = owner();

    way.is(Way::CLOSED);
    // Each is told to the display, and there is no room for so many.
    for i in 0..1_500 {
        peer.send(&Packet::clipboard(&format!("text {i}")));
    }
    let log = || daemon.stderr_text().contains("X11 connection lost");
    common::wait_for("it gives up", ms(20_000), log);
    wait_until("it connects again", || way.made() == 2);
    // Each one ends the wait, but not the connection.
    for i in 0..20 {
        peer.send(&Packet::clipboard(&format!("late {i}")));
        sleep(ms(10));
    }
    assert_eq!(way.made(), 2, "a new connection for each text");
    way.is(Way::OPEN);
    // What came while there was no clipboard is not in it. The next one is.
    let mut n = 0;
    common::until_some("it copies again", || {
        n += 1;
        peer.send(&Packet::clipboard(&format!("after {n}")));
        (![old, x11rb::NONE].contains(&owner())).then_some(())
    });
}

/// A login can take the display so long that Weave is there first.
#[cfg(feature = "clipboard")]
#[test]
fn the_clipboard_comes_when_the_display_answers_late() {
    if !mode_is("the display answers late", "x11") {
        return;
    }
    let screen = Screen::new();
    let way = Way::to(&screen);
    way.is(Way::CLOSED);
    let daemon = DaemonGuard::start(DaemonOptions {
        x_display: Some(way.display.clone()),
        allow: &["clipboard"],
        ..DaemonOptions::default()
    });
    let peer = RawLinkPeer::connect_and_pair(&daemon, &"7".repeat(32), "Copies");
    let status = || {
        daemon
            .ipc_call("clipboard", json!({}))
            .result
            .expect("status")
    };
    let waits = status();
    assert_eq!(waits["backend"], "none");
    assert_eq!(waits["reason"], "the X11 display has not answered yet");
    peer.send(&Packet::clipboard("late"));
    // Longer than a call that waits for the display may take.
    sleep(ms(7_000));
    assert_eq!(status()["backend"], "none");
    way.is(Way::OPEN);
    wait_until("it is there", || status()["backend"] == "x11");
    let clipboard = screen.conn.intern_atom(false, b"CLIPBOARD").expect("ask");
    let clipboard = clipboard.reply().expect("an answer").atom;
    wait_until("what came meanwhile is copied", || {
        let owner = screen.conn.get_selection_owner(clipboard).expect("ask");
        owner.reply().expect("an answer").owner != x11rb::NONE
    });
}

/// The right can be taken away while a copy waits. And an open app hears that the clipboard is there, with no copy, too.
#[cfg(feature = "clipboard")]
#[test]
fn a_copy_that_waits_for_the_display_goes_with_the_right() {
    if !mode_is("a copy waits for the display", "x11") {
        return;
    }
    let screen = Screen::new();
    let way = Way::to(&screen);
    way.is(Way::CLOSED);
    let daemon = DaemonGuard::start(DaemonOptions {
        x_display: Some(way.display.clone()),
        allow: &["clipboard"],
        ..DaemonOptions::default()
    });
    let asked = Instant::now();
    let [first, second] =
        ["7", "8"].map(|digit| RawLinkPeer::connect_and_pair(&daemon, &digit.repeat(32), "Copies"));
    // Weave does not stand still with the display.
    assert!(asked.elapsed() < ms(4_000), "{:?}", asked.elapsed());
    let status = || {
        let answer = daemon.ipc_call("clipboard", json!({}));
        answer.result.expect("status")
    };
    let clipboard = screen.conn.intern_atom(false, b"CLIPBOARD").expect("ask");
    let clipboard = clipboard.reply().expect("an answer").atom;
    let owner = || {
        let owner = screen.conn.get_selection_owner(clipboard).expect("ask");
        owner.reply().expect("an answer").owner
    };
    first.send(&Packet::clipboard("waits"));
    sleep(ms(300));
    daemon.choose("deny", &first.id, &["clipboard"]);
    let mut watcher = common::watcher::Watcher::start(&daemon, json!({})).expect("watch");
    watcher.lines();
    way.is(Way::OPEN);
    wait_until("it is there", || status()["backend"] == "x11");
    watcher.hears("clipboard");
    assert_eq!(owner(), x11rb::NONE, "the right is gone");
    second.send(&Packet::clipboard("from the other one"));
    wait_until("it is copied", || owner() != x11rb::NONE);
}

/// It came while the display stood still, and got lost. Its device sends it again.
#[cfg(feature = "clipboard")]
#[test]
fn a_picture_that_got_lost_can_be_sent_again() {
    if !mode_is("a picture is sent again", "x11") {
        return;
    }
    let screen = Screen::new();
    let way = Way::to(&screen);
    let port = common::free_ports(5);
    let daemon = DaemonGuard::start(DaemonOptions {
        x_display: Some(way.display.clone()),
        payload_port_min: Some(port),
        payload_port_max: Some(port + 4),
        allow: &["clipboard"],
        ..DaemonOptions::default()
    });
    let backend = || {
        let answer = daemon.ipc_call("clipboard", json!({}));
        answer.result.expect("status")["backend"].clone()
    };
    let peer = RawLinkPeer::connect_and_pair(&daemon, &"7".repeat(32), "Copies");
    wait_until("it is there", || backend() == "x11");
    let picture = || {
        let png = include_bytes!("fixtures/tiny.png").to_vec();
        let sent = peer.offer_payload("1.png", png, port);
        sent.join().expect("it was fetched");
    };
    way.is(Way::CLOSED);
    // Until there is no more room on the way to the display.
    let made = way.made();
    common::wait_for("it gives the display up", ms(30_000), || {
        (0..200).for_each(|i| peer.send(&Packet::clipboard(&format!("text {i}"))));
        way.made() > made
    });
    picture();
    sleep(ms(500));
    way.is(Way::OPEN);
    let clipboard = screen.conn.intern_atom(false, b"CLIPBOARD").expect("ask");
    let clipboard = clipboard.reply().expect("an answer").atom;
    let owner = || {
        let owner = screen.conn.get_selection_owner(clipboard).expect("ask");
        owner.reply().expect("an answer").owner
    };
    // What had been on the way ends with the old connection.
    sleep(ms(1_000));
    wait_until("the clipboard is empty", || owner() == x11rb::NONE);
    picture();
    wait_until("it is copied", || owner() != x11rb::NONE);
}

/// Other programs wait for the display, too, and with GNOME there is room for two. Weave takes one place at most.
#[cfg(feature = "clipboard")]
#[test]
fn the_clipboard_comes_when_no_more_can_wait_for_the_display() {
    if !mode_is("no more can wait for the display", "x11") {
        return;
    }
    let screen = Screen::new();
    for others in [2, 1, 0] {
        println!("{others} other programs wait");
        let way = Way::that_is(Way::FULL, &screen);
        let socket = format!("/tmp/.X11-unix/X{}", &way.display[1..]);
        let connect = || UnixStream::connect(&socket).expect("a place");
        let waiting: Vec<_> = (0..others).map(|_| connect()).collect();
        let daemon = DaemonGuard::start(DaemonOptions {
            x_display: Some(way.display.clone()),
            allow: &["clipboard", "be-controlled"],
            ..DaemonOptions::default()
        });
        // Now the pointer wants the display, too.
        let peer = RawLinkPeer::connect_and_pair(&daemon, &"7".repeat(32), "Drives");
        let ask = |what: &str, args| daemon.ipc_call(what, args).result.expect("an answer");
        // Each time the one before is given up.
        for _ in 0..2 {
            daemon.choose("deny", &peer.id, &["clipboard"]);
            assert_eq!(ask("clipboard", json!({}))["reason"], "sync off");
            daemon.choose("allow", &peer.id, &["clipboard"]);
        }
        let waits = ask("clipboard", json!({}));
        assert_eq!(waits["reason"], "the X11 display has not answered yet");
        if others == 0 {
            // It would wait if there was no room.
            let (tell, told) = std::sync::mpsc::channel();
            let another = socket.clone();
            std::thread::spawn(move || tell.send(UnixStream::connect(another)));
            let place = told.recv_timeout(ms(5_000)).expect("room for another one");
            place.expect("a place");
        }
        way.is(Way::OPEN);
        for what in ["clipboard", "kvm"] {
            wait_until(what, || ask(what, json!({}))["backend"] == "x11");
        }
        drop(waiting);
    }
}

#[test]
fn a_program_that_holds_the_x_server_stops_nothing() {
    if !mode_is("a_program_that_holds_the_x_server_stops_nothing", "x11") {
        return;
    }
    let desk = Desk::new();
    let (conn, class) = (&desk.a.conn, WindowClass::INPUT_OUTPUT);
    let answers = |state: &str, held: Duration| {
        let start = Instant::now();
        while start.elapsed() < held {
            let asked = Instant::now();
            assert_eq!(desk.state(), state);
            assert!(asked.elapsed() < ms(500), "{:?}", asked.elapsed());
            sleep(ms(50));
        }
    };
    // Weave has to ask for the size of this one.
    let menu = new_window(conn, class, [0, 0, 10, 10]);
    desk.drive();
    conn.grab_server().expect("hold");
    conn.map_window(menu).expect("map");
    conn.sync().expect("sync");
    // It has to know the mouse already.
    desk.a.move_by(5, 0);
    // Longer than the other computer waits for a sign of life.
    answers("driving", ms(5000));
    assert_eq!(status(&desk.driven)["state"], "driven");
    conn.ungrab_server().expect("let go");
    conn.sync().expect("sync");
    desk.a.move_by(5, 0);

    conn.grab_server().expect("hold");
    new_window(conn, class, [0, 0, WIDTH, HEIGHT]);
    desk.wait_home(ms(500));
    answers("home", ms(5000));
    conn.ungrab_server().expect("let go");
    conn.sync().expect("sync");
    wait_until("free", || desk.a.grabbed() == FREE);
}

/// `xtest::fake_input` for a motion of one device: x11rb sends only the first half of it.
fn move_device(conn: &RustConnection, first_event: u8, device: u8, dx: i32) {
    let xtest = conn.extension_information(xtest::X11_EXTENSION_NAME);
    let mut request = [0; 68];
    request[0] = xtest.expect("query").expect("XTest").major_opcode;
    request[1] = xtest::FAKE_INPUT_REQUEST;
    request[2..4].copy_from_slice(&17_u16.to_ne_bytes()); // its length, in units of 4 bytes
    request[4] = first_event + xinput::DEVICE_MOTION_NOTIFY_EVENT;
    request[5] = 1; // by so much, not to a place
    request[35] = device;
    // The values: two axes, from the first one on.
    request[36..38].copy_from_slice(&[first_event + xinput::DEVICE_VALUATOR_EVENT, device]);
    request[42] = 2;
    request[44..48].copy_from_slice(&dx.to_ne_bytes());
    let request = std::io::IoSlice::new(&request);
    let sent = conn.send_request_without_reply(&[request], Vec::new());
    sent.expect("move a device");
}

/// Also while the mouse of the other computer never rests.
#[test]
fn capture_a_hand_on_the_driven_computer_takes_it_back() {
    if !mode_is("capture_a_hand_on_the_driven_computer_takes_it_back", "x11") {
        return;
    }
    let desk = Desk::new();
    let conn = &desk.b.conn;
    let version = conn.xinput_xi_query_version(2, 3).expect("query xi");
    version.reply().expect("xi version");
    let devices = conn.xinput_xi_query_device(0u16).expect("query devices");
    let devices = devices.reply().expect("devices").infos;
    let device = |name: &[u8]| {
        let device = devices.iter().find(|d| d.name == name);
        device.expect("a device of Xvfb").deviceid as u8
    };
    let (mouse, keyboard) = (device(b"Xvfb mouse"), device(b"Xvfb keyboard"));
    let xi = conn.extension_information(xinput::X11_EXTENSION_NAME);
    let first = xi.expect("query").expect("XInput").first_event;
    let fake = |event, detail, device| {
        xtest::fake_input(conn, first + event, detail, 0, desk.b.root, 0, 0, device).expect("fake");
    };
    let keys = [KEY_CTRL, KEY_ALT, KEY_SUPER, KEY_ESC].map(|key| key as u8 + 8);
    let hands: [(&str, &dyn Fn()); 3] = [
        ("the emergency keys", &|| {
            for event in [
                xinput::DEVICE_KEY_PRESS_EVENT,
                xinput::DEVICE_KEY_RELEASE_EVENT,
            ] {
                keys.iter().for_each(|key| fake(event, *key, keyboard));
            }
        }),
        ("a move", &|| move_device(conn, first, mouse, -20)),
        ("a click", &|| {
            fake(xinput::DEVICE_BUTTON_PRESS_EVENT, 1, mouse);
            fake(xinput::DEVICE_BUTTON_RELEASE_EVENT, 1, mouse);
        }),
    ];
    for (hand, uses) in hands {
        println!("{hand}");
        desk.drive();
        desk.a.move_by(100, 0);
        for step in [3, -3].repeat(50) {
            desk.a.move_by(step, 0);
            sleep(ms(4));
        }
        assert_eq!(status(&desk.driven)["state"], "driven");
        uses();
        conn.sync().expect("sync");
        desk.a.move_by(3, 0);
        desk.wait_home(ms(500));
        assert_eq!(status(&desk.driven)["state"], "home");
        desk.a.wait_free();
        // It cannot come back at once, and after the second time not for 2 s.
        sleep(ms(2100));
    }
}

#[test]
fn capture_9_caps_lock_agrees() {
    if !mode_is("capture_9_caps_lock_agrees", "x11") {
        return;
    }
    let desk = Desk::new();
    let (a, b) = (&desk.a, &desk.b);
    let states = || (a.caps_lock(), b.caps_lock());
    for (home, there) in [(false, false), (true, false), (false, true), (true, true)] {
        for (screen, on) in [(a, home), (b, there)] {
            if screen.caps_lock() != on {
                screen.tap(KEY_CAPS_LOCK);
            }
        }
        assert_eq!(states(), (home, there));
        a.presses();
        b.presses();
        // Held at the crossing, it stays at home.
        a.key(KEY_SHIFT, true);
        desk.drive();
        assert_eq!(states(), (home, home), "after {there}");
        let taps = usize::from(home != there);
        assert_eq!(b.presses(), (0, taps), "{home} {there}");
        a.key(KEY_SHIFT, false);

        // The key itself still goes there, and counts here, too.
        a.tap(KEY_CAPS_LOCK);
        wait_until("it arrives", || states() == (!home, !home));
        desk.push_back();
        wait_until("B is home", || status(&desk.driven)["state"] == "home");
        assert_eq!(states(), (!home, !home), "coming home changes nothing");
        a.wait_free();
        assert_eq!(a.presses().1, 1, "only Shift");
        // The arrival guard.
        sleep(ms(600));
    }
}

/// Right Alt is AltGr in the first layout and Compose in the second.
#[test]
fn right_alt_does_there_what_the_layout_there_says() {
    if !mode_is("right_alt_does_there_what_the_layout_there_says", "x11") {
        return;
    }
    let desk = Desk::new();
    let (a, b) = (&desk.a, &desk.b);
    let (at_sign, quote) = (16, 40);
    let compose = ["us", "-option", "compose:ralt"];
    for (layout, alt_gr) in [(&["de"][..], true), (&compose[..], false)] {
        a.layout(layout);
        b.layout(layout);
        desk.drive();
        b.typed();
        a.key(KEY_RIGHT_ALT, true);
        a.tap(at_sign);
        a.key(KEY_RIGHT_ALT, false);
        sleep(ms(600));
        let sign = vec![(KEY_RIGHT_ALT, false), (at_sign, alt_gr)];
        assert_eq!(b.typed(), sign, "{layout:?}");

        // Alone, and the next key much later.
        a.tap(KEY_RIGHT_ALT);
        sleep(ms(600));
        assert_eq!(b.typed(), [(KEY_RIGHT_ALT, false)], "{layout:?}");
        // Alone, and the next key soon.
        a.tap(KEY_RIGHT_ALT);
        a.tap(quote);
        a.tap(KEY_A);
        sleep(ms(600));
        let accent = [(KEY_RIGHT_ALT, false), (quote, false), (KEY_A, false)];
        assert_eq!(b.typed(), accent, "{layout:?}");
        assert_eq!((b.keys_held(), desk.state()), (vec![], "driving".into()));

        // With Shift, which is let go last.
        a.key(KEY_SHIFT, true);
        a.tap(KEY_RIGHT_ALT);
        a.key(KEY_SHIFT, false);
        sleep(ms(600));
        assert_eq!(b.typed(), [(KEY_SHIFT, false), (KEY_RIGHT_ALT, true)]);

        a.tap(KEY_RIGHT_ALT);
        a.tap(KEY_RIGHT_ALT);
        desk.wait_home(ms(1000));
        sleep(ms(600));
        assert_eq!(b.typed(), [], "twice is for Weave");

        // Held from before the crossing. Compose has done its work at home then.
        a.key(KEY_RIGHT_ALT, true);
        desk.drive();
        assert_eq!(b.typed(), [], "nothing was typed yet");
        a.tap(at_sign);
        a.key(KEY_RIGHT_ALT, false);
        sleep(ms(600));
        let first = usize::from(!alt_gr);
        assert_eq!(b.typed(), sign[first..], "{layout:?}, held while crossing");
        assert_eq!((b.keys_held(), desk.state()), (vec![], "driving".into()));
        desk.push_back();
        sleep(ms(600));
    }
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
    // Whatever names one device is enough.
    assert!(run(&["kvm", "unplace", &id[..8]]).status.success());
    assert_eq!(neighbours(), json!({}));
    let again = run(&["kvm", "unplace", id]).status;
    assert!(!again.success(), "it is at no edge");
    assert_eq!(status(&desk.driver)["capture"], "none", "nothing to watch");
}

#[test]
fn capture_8_wayland_layer_shell() {
    if !mode_is("capture_8_wayland_layer_shell", "wayland") {
        return;
    }
    let (mut a, b) = pair(DaemonOptions::default(), DaemonOptions::default());
    let sent = status(&a);
    assert_eq!(sent["capture"], "wayland", "{sent}");
    wait_until("a strip at the edge", || {
        a.stderr_text().contains("a strip at the right edge")
    });
    let threads = || {
        let pid = a.pid().expect("pid");
        let tasks = std::fs::read_dir(format!("/proc/{pid}/task")).expect("tasks");
        tasks.count()
    };
    // Pairing is written to the disk by a thread of its own, which ends then.
    wait_until("one thread", || threads() == 1);
    assert!(a.ipc_call("status", Map::new()).ok);
    a.choose("deny", &b.device_id, &["control"]);
    assert_eq!(status(&a)["capture"], "none");
    assert!(a.stop().success());
}

/// The capture ends with the compositor, and the app goes on.
#[test]
fn capture_the_compositor_ends() {
    if !mode_is("capture_the_compositor_ends", "wayland") {
        return;
    }
    let tmp = DaemonGuard::new_temp();
    let sway = common::sway::Sway::start(tmp.path(), "");
    let on_sway = DaemonOptions {
        wayland_display: Some(sway.socket.clone()),
        ..DaemonOptions::default()
    };
    let (a, _b) = pair(on_sway, DaemonOptions::default());
    assert_eq!(status(&a)["capture"], "wayland");
    drop(sway);
    wait_until("the capture is closed", || status(&a)["capture"] == "none");
    assert_eq!(status(&a)["send"], true, "still wanted");
}

#[test]
fn scroll_lock() {
    if !mode_is("scroll_lock", "x11") {
        return;
    }
    let desk = Desk::new();
    let tap = || {
        desk.a.key(70, true);
        sleep(ms(1000));
        desk.a.key(70, false);
        sleep(ms(50));
    };
    tap();
    desk.a.put_pointer(WIDTH - 20, HEIGHT / 4);
    for _ in 0..20 {
        desk.a.move_by(30, 0);
        sleep(ms(20));
    }
    assert_eq!(desk.state(), "home");
    tap();
    desk.cross();
}

#[test]
fn every_button_and_the_wheel() {
    if !mode_is("every_button_and_the_wheel", "x11") {
        return;
    }
    let desk = Desk::new();
    desk.drive();
    desk.b.presses();
    for button in 1..=7 {
        desk.a.fake(BUTTON_PRESS_EVENT, button, 0, 0);
        desk.a.fake(BUTTON_RELEASE_EVENT, button, 0, 0);
    }
    sleep(ms(300));
    desk.b.conn.sync().expect("sync");
    let mut got = Vec::new();
    while let Some(event) = desk.b.conn.poll_for_event().expect("connection") {
        if let Event::ButtonPress(e) = event {
            got.push(e.detail);
        }
    }
    assert_eq!(got, [1, 2, 3, 4, 5, 6, 7]);
}

#[test]
fn a_key_that_stays_down_is_waited_for_3_s() {
    if !mode_is("a_key_that_stays_down_is_waited_for_3_s", "x11") {
        return;
    }
    let desk = Desk::new();
    desk.drive();
    desk.a.key(KEY_A, true);
    wait_until("held on B", || desk.b.keys_held() == [KEY_A]);
    desk.push_back();
    sleep(ms(3300));
    assert_eq!(desk.a.grabbed(), FREE);
}

#[test]
fn a_button_held_when_control_returns() {
    if !mode_is("a_button_held_when_control_returns", "x11") {
        return;
    }
    let desk = Desk::new();
    desk.drive();
    desk.a.button(true);
    wait_until("held on B", || desk.b.button_held());
    for _ in 0..2 {
        desk.a.key(100, true);
        desk.a.key(100, false);
    }
    desk.wait_home(ms(500));
    wait_until("released on B", || !desk.b.button_held());
    assert_eq!(desk.a.grabbed(), (true, false), "until it is let go");
    desk.a.button(false);
    wait_until("A is free again", || desk.a.grabbed() == FREE);
}

/// Its library comes with the clipboard.
#[cfg(feature = "clipboard")]
mod virtual_pointer {
    use wayland_client::protocol::{wl_registry, wl_seat::WlSeat};
    use wayland_client::{
        Connection, Dispatch, EventQueue, QueueHandle, delegate_noop,
        globals::{GlobalListContents, registry_queue_init},
    };
    use wayland_protocols_wlr::virtual_pointer::v1::client::{
        zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1 as Manager,
        zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1 as Pointer,
    };
    pub struct S;
    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for S {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }
    delegate_noop!(S: ignore WlSeat);
    delegate_noop!(S: ignore Manager);
    delegate_noop!(S: ignore Pointer);
    pub struct Mouse(EventQueue<S>, Pointer);
    impl Mouse {
        pub fn new() -> Self {
            let conn = Connection::connect_to_env().expect("wayland");
            let (globals, mut queue) = registry_queue_init::<S>(&conn).expect("registry");
            let qh = queue.handle();
            let manager: Manager = globals.bind(&qh, 1..=1, ()).expect("manager");
            let pointer = manager.create_virtual_pointer(None, &qh, ());
            queue.roundtrip(&mut S).expect("roundtrip");
            Self(queue, pointer)
        }
        pub fn move_by(&mut self, dx: f64) {
            self.1.motion(0, dx, 0.0);
            self.1.frame();
            self.0.roundtrip(&mut S).expect("roundtrip");
        }
    }
}

#[cfg(feature = "clipboard")]
#[test]
fn wayland_cross_and_come_home() {
    if !mode_is("wayland_cross_and_come_home", "wayland") {
        return;
    }
    let mut mouse = virtual_pointer::Mouse::new();
    let (a, b) = pair(DaemonOptions::default(), DaemonOptions::default());
    assert_eq!(status(&a)["capture"], "wayland");
    b.signal("-STOP");
    wait_until("a strip at the edge", || {
        a.stderr_text().contains("a strip at the right edge")
    });
    sleep(ms(300));
    for round in 0..2 {
        for _ in 0..40 {
            mouse.move_by(-30.0);
        }
        let mut crossed = false;
        for _ in 0..80 {
            mouse.move_by(30.0);
            sleep(ms(20));
            crossed = status(&a)["state"] == "driving";
            if crossed {
                break;
            }
        }
        assert!(crossed, "round {round}: {}", a.stderr_text());
        // B does not answer.
        wait_until("home", || status(&a)["state"] == "home");
        sleep(ms(600));
    }
}

#[test]
fn the_keyboard_is_taken() {
    if !mode_is("the_keyboard_is_taken", "x11") {
        return;
    }
    let desk = Desk::new();
    let (a, now, mode) = (&desk.a, x11rb::CURRENT_TIME, GrabMode::ASYNC);
    let grab = a.conn.grab_keyboard(false, a.root, now, mode, mode);
    grab.expect("grab").reply().expect("reply");
    a.put_pointer(WIDTH - 20, HEIGHT / 4);
    for _ in 0..20 {
        a.move_by(30, 0);
        sleep(ms(20));
        assert_eq!(desk.state(), "home");
    }
    a.conn.ungrab_keyboard(now).expect("ungrab");
    a.conn.sync().expect("sync");
    a.wait_free();
    desk.cross();
}

#[test]
fn a_smaller_screen() {
    if !mode_is("a_smaller_screen", "x11") {
        return;
    }
    let desk = Desk::new();
    let resize = "xrandr --newmode m 23.75 640 664 720 800 480 483 487 500 \
        && xrandr --addmode screen m && xrandr --output screen --mode m";
    let mut sh = Command::new("sh");
    sh.args(["-c", resize]).env("DISPLAY", &desk.a.display);
    assert!(sh.status().expect("xrandr").success());
    sleep(ms(300));
    let size = desk
        .a
        .conn
        .get_geometry(desk.a.root)
        .expect("geometry")
        .reply()
        .expect("reply");
    assert_eq!((size.width, size.height), (640, 480));
    desk.a.put_pointer(620, 100);
    for _ in 0..20 {
        desk.a.move_by(30, 0);
        sleep(ms(20));
        if desk.state() == "driving" {
            return;
        }
    }
    panic!("did not cross at the new edge, at {:?}", desk.a.at());
}

#[test]
fn a_window_that_closes_does_not_end_it() {
    if !mode_is("a_window_that_closes_does_not_end_it", "x11") {
        return;
    }
    let desk = Desk::new();
    let a = &desk.a;
    let window = || {
        let window = a.conn.generate_id().expect("id");
        let (class, aux) = (WindowClass::INPUT_OUTPUT, CreateWindowAux::new());
        let aux = aux.override_redirect(1);
        let created = a
            .conn
            .create_window(0, window, a.root, 0, 0, 9, 9, 0, class, 0, &aux);
        created.expect("create").check().expect("create");
        a.conn.map_window(window).expect("map");
        window
    };
    let focus = |window: Window| {
        let (revert_to, now) = (InputFocus::POINTER_ROOT, x11rb::CURRENT_TIME);
        let done = a.conn.set_input_focus(revert_to, window, now);
        done.expect("focus").check().expect("focus");
    };
    let (first, next) = (window(), window());
    focus(first);
    desk.drive();
    a.conn.destroy_window(first).expect("destroy");
    focus(next);
    sleep(ms(300));
    assert_eq!(desk.state(), "driving");
}

/// A busy computer may need long for an answer.
const PATIENCE: Duration = Duration::from_secs(20);

/// One of these tests at a time: there are only a few places for questions.
static ASKING: Mutex<()> = Mutex::new(());

fn alone() -> MutexGuard<'static, ()> {
    ASKING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Without a strip.
async fn is_held(display: &str, limit: Duration) -> Result<bool, String> {
    match wayland_held::held_at_home(Some(display), None, limit).await? {
        Home::Free => Ok(false),
        Home::Held | Home::Files => Ok(true),
        Home::Entered | Home::NotEntered(_) => panic!("a strip"),
        Home::List(_) => panic!("nobody asked for it"),
    }
}

fn held_at_home(display: &str, limit: Duration) -> Result<bool, String> {
    let mut rt = tokio::runtime::Builder::new_current_thread();
    let rt = rt.enable_all().build().expect("runtime");
    rt.block_on(is_held(display, limit))
}

/// What GNOME would say about a drag, played by the test.
#[test]
fn held_1_a_drag_at_home_is_seen() {
    if !mode_is("held_1_a_drag_at_home_is_seen", "x11") {
        return;
    }
    let _alone = alone();
    let screen = Screen::new();
    let conn = &screen.conn;
    // One for all: a question may go on after `held` has given up.
    let mut rt = tokio::runtime::Builder::new_current_thread();
    let rt = rt.enable_all().build().expect("runtime");
    let within = |limit| rt.block_on(is_held(&screen.display, limit));
    let held = || within(PATIENCE);
    let button = |kind| {
        xtest::fake_input(conn, kind, 1, 0, screen.root, 0, 0, 0).expect("button");
        conn.sync().expect("sync");
    };
    assert_eq!(held(), Ok(false));
    button(BUTTON_PRESS_EVENT);
    assert_eq!(held(), Ok(true));
    sleep(ms(2100));
    assert_eq!(held(), Ok(false), "an old answer");
    button(BUTTON_RELEASE_EVENT);
    assert_eq!(held(), Ok(false));

    let atom = |name: &str| {
        let cookie = conn.intern_atom(false, name.as_bytes()).expect("atom");
        cookie.reply().expect("atom").atom
    };
    let (dnd, check) = (atom("XdndSelection"), atom("_NET_SUPPORTING_WM_CHECK"));
    let gnome = conn.generate_id().expect("id");
    let (class, aux) = (WindowClass::INPUT_ONLY, CreateWindowAux::new());
    conn.create_window(0, gnome, screen.root, 0, 0, 1, 1, 0, class, 0, &aux)
        .expect("window");
    let now = x11rb::CURRENT_TIME;
    conn.set_selection_owner(gnome, dnd, now).expect("owner");
    conn.sync().expect("sync");
    assert_eq!(held(), Ok(false), "a program, not GNOME");

    let (replace, window) = (xproto::PropMode::REPLACE, xproto::AtomEnum::WINDOW);
    conn.change_property32(replace, screen.root, check, window, &[gnome])
        .expect("property");
    conn.sync().expect("sync");
    let version = atom("_MUTTER_VERSION");
    conn.change_property8(replace, gnome, version, xproto::AtomEnum::STRING, b"50.1")
        .expect("property");
    let with_strip = || {
        let held = wayland_held::held_at_home(Some(&screen.display), Some(Edge::Right), PATIENCE);
        rt.block_on(held).map(|home| match home {
            Home::Held | Home::Files => true,
            Home::NotEntered(_) => false,
            _ => panic!("no strip, or the pointer is in it"),
        })
    };
    for (answer, expected) in [
        (Some(true), Ok(true)),
        (Some(false), Ok(false)),
        (None, Err("no answer in time".to_owned())),
        (Some(false), Ok(false)),
    ] {
        let reply = |request: &xproto::SelectionRequestEvent, dragged| {
            let property = if dragged {
                request.property
            } else {
                x11rb::NONE
            };
            let event = xproto::SelectionNotifyEvent {
                response_type: xproto::SELECTION_NOTIFY_EVENT,
                sequence: 0,
                time: request.time,
                requestor: request.requestor,
                selection: request.selection,
                target: request.target,
                property,
            };
            conn.send_event(false, request.requestor, EventMask::NO_EVENT, event)
                .expect("answer");
            conn.sync().expect("sync");
        };
        let (was_held, request) = std::thread::scope(|scope| {
            let gnome = scope.spawn(|| {
                let request = loop {
                    if let Event::SelectionRequest(e) = conn.wait_for_event().expect("event") {
                        break e;
                    }
                };
                if let Some(dragged) = answer {
                    reply(&request, dragged);
                }
                request
            });
            let was_held = match answer {
                Some(_) => with_strip(),
                None => within(ms(2000)),
            };
            (was_held, gnome.join().expect("the desktop"))
        });
        assert_eq!(was_held, expected, "{answer:?}");
        let is_there = || {
            let asker = conn.get_window_attributes(request.requestor);
            asker.expect("window").reply().is_ok()
        };
        let wait = || rt.block_on(async { tokio::time::sleep(ms(200)).await });
        wait();
        if answer.is_none() {
            assert!(
                is_there(),
                "GNOME Shell crashes if it answers a window that is gone"
            );
            reply(&request, false);
            wait();
        }
        assert!(!is_there(), "{answer:?}");
    }
}

/// GNOME, that has files of a program to give, and gives long answers in parts.
#[cfg(feature = "drag")]
#[test]
fn held_5_the_list_of_dragged_files_is_read_to_its_end() {
    const PART: usize = 100_000;
    if !mode_is("held_5_the_list_of_dragged_files_is_read_to_its_end", "x11") {
        return;
    }
    let _alone = alone();
    let screen = Screen::new();
    let conn = &screen.conn;
    let mut rt = tokio::runtime::Builder::new_current_thread();
    let rt = rt.enable_all().build().expect("runtime");
    let atom = |name: &str| {
        let cookie = conn.intern_atom(false, name.as_bytes()).expect("atom");
        cookie.reply().expect("atom").atom
    };
    let (dnd, check) = (atom("XdndSelection"), atom("_NET_SUPPORTING_WM_CHECK"));
    let (uri_list, incr) = (atom("text/uri-list"), atom("INCR"));
    let (replace, any) = (xproto::PropMode::REPLACE, xproto::AtomEnum::STRING);
    let gnome = conn.generate_id().expect("id");
    let (class, aux) = (WindowClass::INPUT_ONLY, CreateWindowAux::new());
    conn.create_window(0, gnome, screen.root, 0, 0, 1, 1, 0, class, 0, &aux)
        .expect("window");
    conn.set_selection_owner(gnome, dnd, x11rb::CURRENT_TIME)
        .expect("owner");
    let window = xproto::AtomEnum::WINDOW;
    conn.change_property32(replace, screen.root, check, window, &[gnome])
        .expect("property");
    conn.sync().expect("sync");

    let request = || loop {
        if let Event::SelectionRequest(e) = conn.wait_for_event().expect("event") {
            break e;
        }
    };
    let notify = |to: &xproto::SelectionRequestEvent, property| {
        let event = xproto::SelectionNotifyEvent {
            response_type: xproto::SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: to.time,
            requestor: to.requestor,
            selection: to.selection,
            target: to.target,
            property,
        };
        conn.send_event(false, to.requestor, EventMask::NO_EVENT, event)
            .expect("answer");
        conn.sync().expect("sync");
    };
    let is_there = |window| {
        let asked = conn.get_window_attributes(window).expect("window");
        asked.reply().is_ok()
    };
    let goes = |window| {
        wait_until("its window goes", || {
            rt.block_on(async { tokio::time::sleep(ms(20)).await });
            !is_there(window)
        });
    };

    for (kinds, has_files) in [
        (&[uri_list, incr][..], true),
        (&[incr, uri_list], true),
        (&[incr], false),
    ] {
        let home = std::thread::scope(|scope| {
            scope.spawn(|| {
                let to = request();
                let kind = xproto::AtomEnum::ATOM;
                conn.change_property32(replace, to.requestor, to.property, kind, kinds)
                    .expect("property");
                notify(&to, to.property);
            });
            rt.block_on(wayland_held::held_at_home(
                Some(&screen.display),
                None,
                PATIENCE,
            ))
        });
        assert_eq!(matches!(home, Ok(Home::Files)), has_files);
        assert_eq!(matches!(home, Ok(Home::Held)), !has_files);
    }

    let read = |limit| rt.block_on(wayland_held::dragged_list(Some(&screen.display), limit));
    // Whether it is refused, written at once, or in parts up to so many bytes, and then the end or silence.
    let long = "file:///home/somebody/pictures/a%20picture.jpg\r\n".repeat(10_000);
    let max = wayland_held::MAX_LIST as usize;
    let too_long = "x".repeat(max + 3 * PART);
    for (list, ends) in [
        ("file:///a\r\n", true),
        (&long, true),
        (&too_long, true),
        (&long, false),
    ] {
        let write = |to: &xproto::SelectionRequestEvent, bytes: &[u8]| {
            conn.change_property8(replace, to.requestor, to.property, any, bytes)
                .expect("property");
            conn.sync().expect("sync");
        };
        let limit = if ends { PATIENCE } else { ms(1500) };
        let (answer, to) = std::thread::scope(|scope| {
            let owner = scope.spawn(|| {
                let to = request();
                assert_eq!(to.target, uri_list);
                if list.len() < PART {
                    write(&to, list.as_bytes());
                    notify(&to, to.property);
                    return to;
                }
                let aux = xproto::ChangeWindowAttributesAux::new();
                let aux = aux.event_mask(EventMask::PROPERTY_CHANGE);
                conn.change_window_attributes(to.requestor, &aux)
                    .expect("window");
                let size = [u32::try_from(list.len()).expect("size")];
                conn.change_property32(replace, to.requestor, to.property, incr, &size)
                    .expect("property");
                notify(&to, to.property);
                let parts = list
                    .as_bytes()
                    .chunks(PART)
                    .take(if ends { 999 } else { 2 });
                for part in parts.chain(ends.then_some(&[][..])) {
                    while !matches!(conn.wait_for_event().expect("event"),
                        Event::PropertyNotify(e) if e.atom == to.property
                            && e.state == xproto::Property::DELETE)
                    {}
                    write(&to, part);
                }
                to
            });
            (read(limit), owner.join().expect("the desktop"))
        });
        match ends {
            true => {
                let answer = answer.expect("a list");
                if list.len() > max {
                    assert!((max..max + PART).contains(&answer.len()));
                } else {
                    assert!(answer == list.as_bytes(), "{} bytes", answer.len());
                }
            }
            false => {
                assert_eq!(answer, Err("no answer in time".to_owned()));
                assert!(is_there(to.requestor), "GNOME may still write to it");
                write(&to, &[]);
            }
        }
        goes(to.requestor);
    }

    let (answer, to) = std::thread::scope(|scope| {
        let owner = scope.spawn(|| {
            let to = request();
            notify(&to, x11rb::NONE);
            to
        });
        (read(PATIENCE), owner.join().expect("the desktop"))
    });
    assert_eq!(answer, Err("no list".to_owned()));
    goes(to.requestor);

    // One byte after another, without an end.
    let begin = Instant::now();
    let (answer, (to, late)) = std::thread::scope(|scope| {
        let owner = scope.spawn(|| {
            let (to, mut late) = (request(), 0);
            let aux = xproto::ChangeWindowAttributesAux::new();
            let aux = aux.event_mask(EventMask::PROPERTY_CHANGE);
            conn.change_window_attributes(to.requestor, &aux)
                .expect("window");
            conn.change_property32(replace, to.requestor, to.property, incr, &[1])
                .expect("property");
            notify(&to, to.property);
            loop {
                while !matches!(conn.wait_for_event().expect("event"),
                    Event::PropertyNotify(e) if e.atom == to.property
                        && e.state == xproto::Property::DELETE)
                {}
                late += u32::from(begin.elapsed() > ms(500));
                let ends = begin.elapsed() > ms(1500);
                let part: &[u8] = if ends { &[] } else { b"x" };
                conn.change_property8(replace, to.requestor, to.property, any, part)
                    .expect("property");
                conn.sync().expect("sync");
                if ends {
                    return (to, late);
                }
            }
        });
        (read(ms(2500)), owner.join().expect("the desktop"))
    });
    assert!(answer.expect("its end").iter().all(|b| *b == b'x'));
    assert!((1..=11).contains(&late), "{late} parts in 1 s");
    goes(to.requestor);

    // The program ends while GNOME still owes the answer.
    let mut ends = tokio::runtime::Builder::new_current_thread();
    let ends = ends.enable_all().build().expect("runtime");
    let list = wayland_held::dragged_list(Some(&screen.display), ms(1500));
    let to = std::thread::scope(|scope| {
        let owner = scope.spawn(request);
        assert_eq!(ends.block_on(list), Err("no answer in time".to_owned()));
        owner.join().expect("the desktop")
    });
    drop(ends);
    // The end of the connection comes to the X server before what is asked on a new one.
    let (after, _) = x11rb::connect(Some(&screen.display)).expect("connect");
    after.sync().expect("sync");
    assert!(is_there(to.requestor), "GNOME Shell crashes");
}

#[test]
fn held_2_an_x_server_that_is_grabbed_is_not_waited_for() {
    if !mode_is(
        "held_2_an_x_server_that_is_grabbed_is_not_waited_for",
        "x11",
    ) {
        return;
    }
    let _alone = alone();
    let screen = Screen::new();
    screen.conn.grab_server().expect("grab");
    screen.conn.sync().expect("sync");
    let start = Instant::now();
    assert_eq!(
        held_at_home(&screen.display, wayland_held::LIMIT),
        Err("no answer in time".to_owned())
    );
    let took = start.elapsed();
    assert!(took < ms(3000), "{took:?}");
    // Whoever slides along the edge meanwhile leaves no more than a few questions behind.
    let mut rt = tokio::runtime::Builder::new_current_thread();
    let rt = rt.enable_all().build().expect("runtime");
    let held = |limit| rt.block_on(is_held(&screen.display, limit));
    for _ in 0..8 {
        assert_eq!(held(ms(5)), Err("no answer in time".to_owned()));
    }
    assert_eq!(held(PATIENCE), Err("no permits available".to_owned()));
    screen.conn.ungrab_server().expect("ungrab");
    screen.conn.sync().expect("sync");
    wait_until("there is a place again", || {
        rt.block_on(async { tokio::time::sleep(ms(20)).await });
        held(PATIENCE) == Ok(false)
    });
}

/// GNOME listens for its first X11 program, and starts XWayland for it.
#[test]
fn held_3_xwayland_is_not_started() {
    if !mode_is("held_3_xwayland_is_not_started", "x11") {
        return;
    }
    let _alone = alone();
    let number = 900 + std::process::id() % 100;
    let path = format!("/tmp/.X11-unix/X{number}");
    let _ = std::fs::remove_file(&path);
    let listener = std::os::unix::net::UnixListener::bind(&path).expect("listen");
    listener.set_nonblocking(true).expect("nonblocking");
    let held = held_at_home(&format!(":{number}"), PATIENCE);
    let came = listener.accept();
    let _ = std::fs::remove_file(&path);
    assert_eq!(held, Ok(false));
    assert!(came.is_err(), "nobody connected");
}

/// On a real X server, a window that is moved in a Wayland program cannot be played. So a button is
/// held here, and is old enough that the first question does not count it.
#[test]
fn held_4_the_pointer_gets_into_the_strip_only_without_a_button() {
    let name = "held_4_the_pointer_gets_into_the_strip_only_without_a_button";
    if !mode_is(name, "x11") {
        return;
    }
    let _alone = alone();
    let screen = Screen::new();
    let conn = &screen.conn;
    let mut rt = tokio::runtime::Builder::new_current_thread();
    let rt = rt.enable_all().build().expect("runtime");
    let ask = |edge| {
        let held = wayland_held::held_at_home(Some(&screen.display), Some(edge), PATIENCE);
        rt.block_on(held).expect("an answer")
    };
    let atom = |name: &str| {
        let cookie = conn.intern_atom(false, name.as_bytes()).expect("atom");
        cookie.reply().expect("atom").atom
    };
    let windows = || {
        let tree = conn.query_tree(screen.root).expect("tree");
        tree.reply().expect("tree").children.len()
    };
    let gone = |before| {
        wait_until("the strip is gone", || {
            rt.block_on(async { tokio::time::sleep(ms(5)).await });
            windows() == before
        });
    };
    let is_in = |entered: &mut wayland_held::Entered, limit| {
        // After the second one the server has sent out all that came before the first.
        for _ in 0..2 {
            conn.sync().expect("sync");
        }
        rt.block_on(async { tokio::time::timeout(limit, entered).await == Ok(true) })
    };

    // A desktop that is not known gets no strip.
    let window = xproto::AtomEnum::WINDOW;
    let desk = conn.get_input_focus().expect("focus").reply();
    let desk = desk.expect("focus").focus;
    let replace = xproto::PropMode::REPLACE;
    let check = atom("_NET_SUPPORTING_WM_CHECK");
    conn.change_property32(replace, screen.root, check, window, &[desk])
        .expect("property");
    let gnome = |version: &[u8]| {
        let (name, kind) = (atom("_MUTTER_VERSION"), atom("UTF8_STRING"));
        conn.change_property8(replace, desk, name, kind, version)
            .expect("property");
        conn.sync().expect("sync");
    };
    let before = windows();
    assert!(matches!(ask(Edge::Right), Home::Free));
    gnome(b"51.0");
    assert!(matches!(ask(Edge::Right), Home::Free));
    gnome(b"50.1");

    let (w, h) = (WIDTH - 1, HEIGHT - 1);
    // A window of an X11 program at the old place says nothing: a Wayland window may lie over it.
    screen.put_pointer(w, 0);
    assert_ne!(screen.pointer().child, x11rb::NONE);
    assert!(matches!(ask(Edge::Right), Home::NotEntered(_)));
    gone(before);
    conn.unmap_window(screen.pointer().child).expect("unmap");

    // Whoever takes a press keeps the pointer until the button is let go.
    let presses = xproto::ChangeWindowAttributesAux::new().event_mask(EventMask::BUTTON_PRESS);
    conn.change_window_attributes(screen.root, &presses)
        .expect("attributes");
    for (edge, x, y) in [
        (Edge::Left, 0, h),
        (Edge::Right, w, 0),
        (Edge::Top, w, 0),
        (Edge::Bottom, 0, h),
    ] {
        // XWayland believes that the pointer is there already. It is not told so.
        screen.put_pointer(x, y);
        let Home::NotEntered(mut entered) = ask(edge) else {
            panic!("{edge:?}: the old place of the pointer counted");
        };
        assert!(windows() > before);
        screen.button(true);
        screen.put_pointer(x, y);
        assert!(!is_in(&mut entered, ms(50)), "{edge:?}: with a button held");
        screen.button(false);
        assert!(is_in(&mut entered, PATIENCE), "{edge:?}: it was let go");
        gone(before);
        // Whoever gives up takes the strip away.
        screen.put_pointer(x, y);
        drop(ask(edge));
        gone(before);
    }

    // What is held in an X11 program, and rests at the edge, does not move.
    screen.put_pointer(w, 0);
    screen.button(true);
    sleep(ms(2100));
    let home = ask(Edge::Right);
    assert!(matches!(home, Home::NotEntered(_)), "the program has it");
    assert_eq!(screen.at(), (w, 0));
}
