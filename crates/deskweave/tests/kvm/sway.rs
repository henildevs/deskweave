// SPDX-License-Identifier: GPL-3.0-only

//! What a program on sway sees when this computer is controlled. Each test has a sway of its own.

use std::io::Write as _;
use std::os::fd::AsFd as _;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_pointer, wl_registry, wl_seat, wl_shm,
    wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1;
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1;

use super::common::{self, sway::Sway};
use super::{
    DaemonGuard, DaemonOptions, KVM_LOCK, Packet, PairedPeer, PoisonError, get_kvm_status, packet,
    require_specific, wait_until,
};

const SHIFT: u16 = 42;
const ALT_GR: u16 = 100;
const A: u16 = 30;
const S: u16 = 31;
const CAPS_LOCK: u16 = 58;
const D: u16 = 32;
const LEFT: u16 = 272;

type Log = Arc<Mutex<Vec<String>>>;

/// A program that fills the screen and writes down what it gets.
#[derive(Default)]
struct Program {
    log: Log,
    seat: Option<wl_seat::WlSeat>,
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    shell: Option<xdg_wm_base::XdgWmBase>,
    keyboards: Option<ZwpVirtualKeyboardManagerV1>,
    surface: Option<wl_surface::WlSurface>,
    size: (i32, i32),
}

impl Program {
    fn say(&self, text: String) {
        self.log.lock().expect("log").push(text);
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for Program {
    fn event(
        p: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name, interface, ..
        } = event
        else {
            return;
        };
        match interface.as_str() {
            "wl_seat" => p.seat = Some(registry.bind(name, 8, qh, ())),
            "wl_compositor" => p.compositor = Some(registry.bind(name, 4, qh, ())),
            "wl_shm" => p.shm = Some(registry.bind(name, 1, qh, ())),
            "xdg_wm_base" => p.shell = Some(registry.bind(name, 1, qh, ())),
            "zwp_virtual_keyboard_manager_v1" => {
                p.keyboards = Some(registry.bind(name, 1, qh, ()));
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for Program {
    fn event(
        _: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(has),
        } = event
        {
            if has.contains(wl_seat::Capability::Pointer) {
                seat.get_pointer(qh, ());
            }
            if has.contains(wl_seat::Capability::Keyboard) {
                seat.get_keyboard(qh, ());
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for Program {
    fn event(
        p: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wl_pointer::Event as E;
        let (x, y) = match event {
            E::Enter {
                surface_x,
                surface_y,
                ..
            } => (surface_x, surface_y),
            E::Motion {
                surface_x,
                surface_y,
                ..
            } => (surface_x, surface_y),
            E::Button {
                button,
                state: WEnum::Value(state),
                ..
            } => return p.say(format!("button {button} {state:?}")),
            E::Axis {
                axis: WEnum::Value(axis),
                value,
                ..
            } => return p.say(format!("{axis:?} {value}")),
            E::AxisSource {
                axis_source: WEnum::Value(source),
            } => return p.say(format!("by {source:?}")),
            E::AxisValue120 { value120, .. } => return p.say(format!("clicks {value120}")),
            _ => return,
        };
        p.say(format!("at {} {}", x.round(), y.round()));
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Program {
    fn event(
        p: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wl_keyboard::Event as E;
        match event {
            E::Key {
                key,
                state: WEnum::Value(state),
                ..
            } => p.say(format!("key {key} {state:?}")),
            E::Modifiers {
                mods_depressed,
                mods_locked,
                group,
                ..
            } => {
                p.say(format!("held {mods_depressed} on {mods_locked}"));
                if group > 0 {
                    p.say(format!("layout number {group}"));
                }
            }
            E::Keymap { fd, size, .. } => {
                use std::os::unix::fs::FileExt as _;
                let mut text = vec![0; size as usize];
                let file = std::fs::File::from(fd);
                file.read_exact_at(&mut text, 0).expect("a keymap");
                let text = String::from_utf8_lossy(&text).into_owned();
                let of = |name| text.contains(name);
                let what = match (of("German"), of("English")) {
                    (true, _) => "German",
                    (_, true) => "English",
                    _ => "other",
                };
                p.say(format!("layout {what}"));
            }
            _ => {}
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Program {
    fn event(
        _: &mut Self,
        shell: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            shell.pong(serial);
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for Program {
    fn event(
        p: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Configure { width, height, .. } = event {
            p.size = (width.max(1), height.max(1));
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for Program {
    fn event(
        p: &mut Self,
        shown: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        (): &(),
        conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let xdg_surface::Event::Configure { serial } = event else {
            return;
        };
        shown.ack_configure(serial);
        let (w, h) = p.size;
        let file = tempfile::tempfile().expect("a file");
        file.set_len(w as u64 * h as u64 * 4).expect("room");
        let pool = p.shm.as_ref().expect("wl_shm");
        let pool = pool.create_pool(file.as_fd(), w * h * 4, qh, ());
        let picture = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Xrgb8888, qh, ());
        let surface = p.surface.as_ref().expect("a surface");
        surface.attach(Some(&picture), 0, 0);
        surface.damage(0, 0, w, h);
        surface.commit();
        p.say(format!("shown {w}x{h}"));
        conn.display().sync(qh, ());
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for Program {
    fn event(
        p: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        p.say("the compositor knows it".to_owned());
    }
}

delegate_noop!(Program: ignore wl_compositor::WlCompositor);
delegate_noop!(Program: ignore wl_shm::WlShm);
delegate_noop!(Program: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Program: ignore wl_buffer::WlBuffer);
delegate_noop!(Program: ignore wl_surface::WlSurface);
delegate_noop!(Program: ignore ZwpVirtualKeyboardManagerV1);
delegate_noop!(Program: ignore ZwpVirtualKeyboardV1);

/// Sway with a program on it, and a computer that controls it.
struct Desk {
    peer: PairedPeer,
    daemon: DaemonGuard,
    log: Log,
    conn: Connection,
    /// Another keyboard, at this computer.
    other: ZwpVirtualKeyboardV1,
    seq: u32,
    route: u32,
    held: String,
    sway: Sway,
    _tmp: TempDir,
}

impl Desk {
    /// The program is on the output that has the focus.
    fn new(config: &str) -> Self {
        let tmp = DaemonGuard::new_temp();
        let sway = Sway::start(tmp.path(), config);
        let daemon = DaemonGuard::start(DaemonOptions {
            allow: &["be-controlled"],
            wayland_display: Some(sway.socket.clone()),
            ..DaemonOptions::default()
        });
        let peer = PairedPeer::connect_and_pair(&daemon, "3123456789abcdef0123456789abcdef");
        wait_until("it can be controlled", || {
            get_kvm_status(&daemon)["backend"] == "wlroots"
        });
        let threads = super::read_thread_count(daemon.pid().expect("pid"));
        assert_eq!(threads, 1);
        let stream = UnixStream::connect(&sway.socket).expect("sway");
        let conn = Connection::from_socket(stream).expect("sway");
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        conn.display().get_registry(&qh, ());
        let mut program = Program::default();
        queue.roundtrip(&mut program).expect("what there is");
        let compositor = program.compositor.as_ref().expect("wl_compositor");
        let surface = compositor.create_surface(&qh, ());
        let shell = program.shell.as_ref().expect("xdg_wm_base");
        let shown = shell.get_xdg_surface(&surface, &qh, ());
        shown.get_toplevel(&qh, ()).set_fullscreen(None);
        surface.commit();
        program.surface = Some(surface);
        let seat = program.seat.as_ref().expect("wl_seat");
        let keyboards = program.keyboards.as_ref().expect("virtual keyboards");
        let other = keyboards.create_virtual_keyboard(seat, &qh, ());
        let log = Log::clone(&program.log);
        std::thread::spawn(move || while queue.blocking_dispatch(&mut program).is_ok() {});
        let mut desk = Self {
            peer,
            daemon,
            log,
            conn,
            other,
            seq: 0,
            route: 0,
            held: "held 0 on 0".to_owned(),
            sway,
            _tmp: tmp,
        };
        // On a busy computer the program is there later than the pointer, which then never enters it.
        wait_until("the program is shown", || {
            let log = desk.log.lock().expect("log");
            log.iter().any(|l| l == "the compositor knows it")
        });
        desk.enter("left", 0.5);
        wait_until("the pointer is in the program", || {
            let log = desk.log.lock().expect("log");
            log.iter().any(|l| l.starts_with("at "))
        });
        // labwc tells the layout only with the first key.
        desk.events(&[key(A, true), key(A, false)]);
        desk.until("key 30 Released");
        desk.log.lock().expect("log").clear();
        desk
    }

    fn enter(&mut self, edge: &str, position: f64) {
        self.route += 1;
        let port = self
            .peer
            .enter_and_get_lane_port(self.route, edge, position);
        assert!(port > 0);
        self.seq = 0;
    }

    fn send(&mut self, name: &str, body: Value) {
        let body = body.as_object().expect("an object").clone();
        self.peer.send_packet(&Packet::new(name, body));
    }

    fn enter_with_caps_lock(&mut self, on: Value) {
        (self.route, self.seq) = (self.route + 1, 0);
        let body = json!({"route": self.route, "edge": "left", "position": 0.5, "capsLock": on});
        self.send(packet::TYPE_KVM_ENTER, body);
    }

    /// Taps a key until it comes with this layout: Weave hears of it when the program does. What came with the last one.
    fn taps_with(&mut self, layout: &str) -> Vec<String> {
        common::until_some(layout, || {
            self.events(&[key(A, true), key(A, false)]);
            let got = self.until("key 30 Released");
            got.iter().any(|l| l == layout).then_some(got)
        })
    }

    /// Which modifiers count for a key that is pressed now.
    fn modifiers(&mut self) -> &str {
        self.events(&[key(D, true), key(D, false)]);
        let got = self.until("key 32 Released");
        // Told only when they change.
        if let Some(held) = got.into_iter().rfind(|l| l.starts_with("held")) {
            self.held = held;
        }
        &self.held
    }

    /// More moves than its socket holds, for a sway that stands still. Then one more key.
    fn too_much(&mut self, pressed: usize) {
        self.sway.signal("STOP");
        for i in 1..=12_000 {
            let body = json!({"route": self.route, "moveSeq": i, "dx": i % 2 * 3, "dy": 0.0});
            self.send(packet::TYPE_KVM_MOVE, body);
        }
        self.events(&[key(D, true)]);
        wait_until("it waits", || {
            self.status()["sessions"][0]["pressed"] == pressed
        });
    }

    fn events(&mut self, what: &[Value]) {
        let events: Vec<Value> = what
            .iter()
            .map(|what| {
                self.seq += 1;
                let mut event = json!({"seq": self.seq, "moveSeq": 0, "fence": [0, 0]});
                let event_body = event.as_object_mut().expect("an object");
                event_body.extend(what.as_object().expect("an object").clone());
                event
            })
            .collect();
        let body = json!({"route": self.route, "events": events});
        self.send(packet::TYPE_KVM_EVENTS, body);
    }

    /// Everything up to this line, which must come.
    fn until(&self, line: &str) -> Vec<String> {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let mut log = self.log.lock().expect("log");
            if let Some(at) = log.iter().position(|l| l == line) {
                return log.drain(..=at).collect();
            }
            assert!(Instant::now() < end, "no {line:?} in {log:?}");
            drop(log);
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn other_layout(&self, text: &str) {
        let mut file = tempfile::tempfile().expect("a file");
        write!(file, "{text}\0").expect("write");
        self.other.keymap(1, file.as_fd(), text.len() as u32 + 1);
        // The seat takes over the keyboard that was used last.
        self.other.key(0, 57, 1);
        self.other.key(0, 57, 0);
        self.conn.flush().expect("sway");
        self.until("key 57 Released");
    }

    fn status(&self) -> Value {
        get_kvm_status(&self.daemon)
    }
}

fn key(code: u16, pressed: bool) -> Value {
    json!({"key": {"code": code, "pressed": pressed}})
}

fn button(pressed: bool) -> Value {
    json!({"button": {"code": LEFT, "pressed": pressed}})
}

fn wheel(axis: &str, v120: i32) -> Value {
    json!({"scroll": {"axis": axis, "v120": v120}})
}

fn alone(name: &str) -> Option<std::sync::MutexGuard<'static, ()>> {
    let other = super::kvm_mode().is_some_and(|mode| mode != "wayland");
    let run = !other && require_specific(name, "wayland");
    run.then(|| KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner))
}

const ONE: &str = "output * resolution 1280x720\n";

fn layout(name: &str) -> String {
    format!(
        "xkb_keymap {{ xkb_keycodes {{ include \"evdev+aliases(qwerty)\" }}; \
         xkb_types {{ include \"complete\" }}; xkb_compat {{ include \"complete\" }}; \
         xkb_symbols {{ include \"pc+{name}+inet(evdev)\" }}; }};"
    )
}

#[test]
fn sway_a_program_gets_what_the_other_computer_sends() {
    let Some(_guard) = alone("sway_a_program") else {
        return;
    };
    // It has no keyboard and no mouse of its own.
    let mut desk = Desk::new(ONE);
    desk.enter("right", 0.25);
    desk.until("at 1278 180");
    let body = json!({"route": desk.route, "moveSeq": 1, "dx": -78.0, "dy": 20.0});
    desk.send(packet::TYPE_KVM_MOVE, body);
    desk.until("at 1200 200");

    desk.events(&[
        key(SHIFT, true),
        key(A, true),
        key(A, false),
        key(SHIFT, false),
    ]);
    assert_eq!(
        desk.until("key 42 Released"),
        [
            "key 42 Pressed",
            "held 1 on 0",
            "key 30 Pressed",
            "key 30 Released",
            "key 42 Released",
        ]
    );
    desk.until("held 0 on 0");
    desk.events(&[button(true), button(false)]);
    let got = desk.until("button 272 Released");
    assert_eq!(got, ["button 272 Pressed", "button 272 Released"]);

    desk.events(&[wheel("vertical", -240), wheel("horizontal", 120)]);
    assert_eq!(
        desk.until("HorizontalScroll 15"),
        [
            "by Wheel",
            "clicks -240",
            "VerticalScroll -30",
            "by Wheel",
            "clicks 120",
            "HorizontalScroll 15"
        ]
    );
    // A fine wheel: nothing is lost, and it is no whole click.
    desk.events(&[wheel("vertical", 40)]);
    desk.until("by Continuous");
    desk.until("VerticalScroll 5");

    // Caps Lock is on at the other computer.
    desk.enter_with_caps_lock(json!(true));
    desk.until("held 0 on 2");
    desk.events(&[key(A, true), key(A, false)]);
    desk.until("key 30 Released");
}

#[test]
fn sway_the_pointer_comes_in_on_the_right_screen() {
    let Some(_guard) = alone("sway_the_pointer") else {
        return;
    };
    // On the right a smaller one with a scaling of 1.5, so it is 800x480 there, and it lies lower.
    let mut desk = Desk::new("output * resolution 1280x720 position 0 0\n");
    desk.sway.msg("create_output");
    desk.sway
        .msg("output HEADLESS-2 resolution 1200x720 scale 1.5 position 1280 200");
    desk.enter("left", 0.0);
    desk.until("at 1 0");
    desk.sway.msg("[title=.*] focus");
    desk.sway.msg("move container to output HEADLESS-2");
    desk.sway.msg("[title=.*] fullscreen enable");
    wait_until("it is on the other screen", || {
        let log = desk.log.lock().expect("log");
        log.iter().any(|l| l == "shown 800x480")
    });
    desk.enter("right", 0.5);
    // Half way down both together is 360, and this one begins at 200.
    desk.until("at 798 160");
    desk.sway.msg("output HEADLESS-2 disable");
    desk.until("shown 1280x720");
    desk.enter("right", 0.75);
    desk.until("at 1278 539");
}

#[test]
fn sway_the_layout_of_this_computer_counts() {
    let Some(_guard) = alone("sway_the_layout") else {
        return;
    };
    let mut desk = Desk::new(ONE);
    // As `wtype x` does it: a keyboard with one key.
    desk.other_layout(
        "xkb_keymap { xkb_keycodes { minimum = 8; maximum = 255; <K1> = 65; }; \
         xkb_types { include \"complete\" }; xkb_compat { include \"complete\" }; \
         xkb_symbols { key <K1> { [ x ] }; }; };",
    );
    desk.events(&[key(SHIFT, true), key(SHIFT, false)]);
    let got = desk.until("key 42 Pressed");
    assert!(got.iter().any(|l| l == "layout English"), "{got:?}");
    desk.until("held 1 on 0");
    desk.until("held 0 on 0");
    // The user changes to German, while the other computer holds Shift.
    desk.events(&[key(SHIFT, true)]);
    desk.until("held 1 on 0");
    desk.other_layout(&layout("de"));
    let got = desk.taps_with("layout German");
    let held = got.iter().rfind(|l| l.starts_with("held"));
    assert_eq!(held.expect("modifiers"), "held 1 on 0", "{got:?}");
    // Right Alt is the third level there.
    desk.events(&[key(ALT_GR, true), key(ALT_GR, false), key(SHIFT, false)]);
    desk.until("held 129 on 0");
    desk.until("held 1 on 0");
    desk.until("held 0 on 0");
    // Without the key there is no Caps Lock, whatever the other computer says.
    desk.other_layout(&layout("us+ctrl(nocaps)"));
    desk.taps_with("layout English");
    desk.enter_with_caps_lock(json!(true));
    desk.events(&[key(A, true), key(A, false)]);
    let got = desk.until("key 30 Released");
    assert!(!got.iter().any(|l| l.ends_with("on 2")), "{got:?}");
}

#[test]
fn sway_caps_lock_is_that_of_the_computer_where_one_types() {
    let Some(_guard) = alone("sway_caps_lock") else {
        return;
    };
    let mut desk = Desk::new(ONE);
    let tap = [key(CAPS_LOCK, true), key(CAPS_LOCK, false)];
    for want in ["held 0 on 2", "held 0 on 0", "held 0 on 2"] {
        desk.events(&tap);
        assert_eq!(desk.modifiers(), want);
    }
    for (told, want) in [
        (json!(null), "held 0 on 0"),
        (json!(true), "held 0 on 2"),
        (json!(false), "held 0 on 0"),
        (json!(true), "held 0 on 2"),
        (json!(null), "held 0 on 0"),
    ] {
        desk.enter_with_caps_lock(told);
        assert_eq!(desk.modifiers(), want);
    }
    // As one more Control it is only held.
    desk.other_layout(&layout("us+capslock(ctrl_modifier)"));
    desk.taps_with("layout English");
    desk.events(&tap);
    let got = desk.until("held 4 on 0");
    assert_eq!(desk.modifiers(), "held 0 on 0", "{got:?}");
}

/// A limit: the protocols do not tell which layout of several is on, so the first one counts.
#[test]
fn sway_of_several_layouts_the_first_one_counts() {
    let Some(_guard) = alone("sway_of_several_layouts") else {
        return;
    };
    let mut desk = Desk::new(ONE);
    desk.other_layout(&layout("us+de:2"));
    desk.other.modifiers(0, 0, 0, 1);
    desk.conn.flush().expect("sway");
    desk.until("layout number 1");
    desk.events(&[key(A, true), key(A, false)]);
    let got = desk.until("key 30 Released");
    assert!(got.iter().any(|l| l == "held 0 on 0"), "{got:?}");
    assert!(!got.iter().any(|l| l == "layout number 1"), "{got:?}");
}

#[test]
fn sway_that_stands_still_gets_all_of_it_later() {
    let Some(_guard) = alone("sway_that_stands_still") else {
        return;
    };
    let mut desk = Desk::new(ONE);
    let moves = |desk: &mut Desk, from: u32| {
        for i in from + 1..=from + 2000 {
            let body =
                json!({"route": desk.route, "moveSeq": i, "dx": f64::from(i) / 10.0, "dy": 0.0});
            desk.send(packet::TYPE_KVM_MOVE, body);
        }
    };
    desk.sway.signal("STOP");
    let since = Instant::now();
    moves(&mut desk, 0);
    desk.events(&[key(S, true), key(S, false), button(true), button(false)]);
    desk.events(&[key(D, true), key(D, false)]);
    desk.status();
    assert!(
        since.elapsed() < Duration::from_secs(4),
        "it waited for sway"
    );
    desk.sway.signal("CONT");
    let got = desk.until("key 32 Released");
    let got: Vec<_> = got.iter().filter(|l| !l.starts_with("at ")).collect();
    assert_eq!(
        got,
        [
            "key 31 Pressed",
            "key 31 Released",
            "button 272 Pressed",
            "button 272 Released",
            "key 32 Pressed",
            "key 32 Released",
        ]
    );

    // For too long, with something held.
    desk.events(&[key(S, true), button(true)]);
    desk.until("button 272 Pressed");
    desk.sway.signal("STOP");
    moves(&mut desk, 2000);
    desk.events(&[key(D, true)]);
    let since = Instant::now();
    while desk
        .peer
        .read_packet_within(Duration::from_secs(8))
        .packet_type
        != packet::TYPE_KVM_RETURN
    {}
    assert!(since.elapsed() > Duration::from_secs(4));
    desk.sway.signal("CONT");
    let got = desk.until("button 272 Released");
    assert!(got.iter().any(|l| l == "key 31 Released"), "{got:?}");
    assert!(!got.iter().any(|l| l.starts_with("key 32")), "{got:?}");
    // And again, without a switch.
    desk.enter("left", 0.5);
    desk.events(&[key(A, true), key(A, false)]);
    desk.until("key 30 Released");
}

/// Also not what was waiting for it.
#[test]
fn sway_nothing_is_typed_once_the_right_is_gone() {
    let Some(_guard) = alone("sway_nothing_is_typed") else {
        return;
    };
    let mut desk = Desk::new(ONE);
    desk.events(&[key(SHIFT, true)]);
    desk.until("key 42 Pressed");
    desk.too_much(2);
    std::thread::scope(|scope| {
        let sway = &desk.sway;
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(700));
            sway.signal("CONT");
        });
        desk.daemon
            .choose("deny", &desk.peer.id, &["be-controlled"]);
    });
    let got = desk.until("key 42 Released");
    assert!(!got.iter().any(|l| l.starts_with("key 32")), "{got:?}");
}

#[test]
fn sway_nothing_stays_pressed_at_the_end() {
    let Some(_guard) = alone("sway_nothing_stays_pressed") else {
        return;
    };
    let mut desk = Desk::new(ONE);
    for end in ["leave", "deny", "stop"] {
        if end != "leave" {
            desk.daemon
                .choose("allow", &desk.peer.id, &["be-controlled"]);
            desk.peer.connect_again(&desk.daemon);
            desk.enter("left", 0.5);
        }
        desk.events(&[key(SHIFT, true), key(A, true), button(true)]);
        desk.until("button 272 Pressed");
        match end {
            "leave" => desk.send(packet::TYPE_KVM_LEAVE, json!({"route": desk.route})),
            "deny" => desk
                .daemon
                .choose("deny", &desk.peer.id, &["be-controlled"]),
            // libwayland forgets what a program wrote last, if that hangs up before it was read.
            _ => std::thread::scope(|scope| {
                desk.too_much(4);
                let sway = &desk.sway;
                scope.spawn(|| {
                    std::thread::sleep(Duration::from_millis(500));
                    sway.signal("CONT");
                });
                assert_eq!(desk.daemon.stop().code(), Some(0));
            }),
        }
        for line in ["key 42 Released", "key 30 Released", "button 272 Released"] {
            wait_until(&format!("{end}: {line}"), || {
                desk.log.lock().expect("log").iter().any(|l| l == line)
            });
        }
        desk.log.lock().expect("log").clear();
    }
}

#[test]
fn sway_that_ends_is_noticed_at_once() {
    let Some(_guard) = alone("sway_that_ends") else {
        return;
    };
    let mut desk = Desk::new(ONE);
    desk.events(&[key(A, true)]);
    desk.until("key 30 Pressed");
    desk.sway.signal("KILL");
    wait_until("it is noticed", || desk.status()["backend"] == "none");
    assert_eq!(desk.status()["why"], "desktop_ended");
    assert_eq!(desk.status()["sessions"], json!([]));
}
