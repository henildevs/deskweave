// SPDX-License-Identifier: GPL-3.0-only

//! What a program on sway sees when this computer is controlled, and when a hand here controls another one. Each test
//! has a sway of its own.

use std::io::Write as _;
use std::os::fd::AsFd as _;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_registry,
    wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::ext::session_lock::v1::client::{
    ext_session_lock_manager_v1::ExtSessionLockManagerV1,
    ext_session_lock_surface_v1,
    ext_session_lock_v1::{self, ExtSessionLockV1},
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1;
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::{
    Layer, ZwlrLayerShellV1,
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{
    self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1,
};
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1;
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1;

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
const CONTROL: u16 = 29;
const LEFT: u16 = 272;
const RIGHT: u32 = 273;

type Log = Arc<Mutex<Vec<String>>>;

/// A program that fills the screen and writes down what it gets.
#[derive(Default)]
struct Program {
    log: Log,
    has_keyboard: Arc<AtomicBool>,
    seat: Option<wl_seat::WlSeat>,
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    shell: Option<xdg_wm_base::XdgWmBase>,
    keyboards: Option<ZwpVirtualKeyboardManagerV1>,
    pointers: Option<ZwlrVirtualPointerManagerV1>,
    output: Option<wl_output::WlOutput>,
    locks: Option<ExtSessionLockManagerV1>,
    layers: Option<ZwlrLayerShellV1>,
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
            name,
            interface,
            version,
        } = event
        else {
            return;
        };
        match interface.as_str() {
            "wl_seat" => p.seat = Some(registry.bind(name, version.min(8), qh, ())),
            "wl_compositor" => p.compositor = Some(registry.bind(name, 4, qh, ())),
            "wl_shm" => p.shm = Some(registry.bind(name, 1, qh, ())),
            "wl_output" => p.output = Some(registry.bind(name, 1, qh, ())),
            "ext_session_lock_manager_v1" => p.locks = Some(registry.bind(name, 1, qh, ())),
            "zwlr_layer_shell_v1" => p.layers = Some(registry.bind(name, 1, qh, ())),
            "xdg_wm_base" => p.shell = Some(registry.bind(name, 1, qh, ())),
            "zwp_virtual_keyboard_manager_v1" => {
                p.keyboards = Some(registry.bind(name, 1, qh, ()));
            }
            "zwlr_virtual_pointer_manager_v1" => {
                p.pointers = Some(registry.bind(name, 1, qh, ()));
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
        // The pixel under the pointer. At the right edge that is 1279, and newer desktops say 1279.996.
        p.say(format!("at {} {}", x.floor(), y.floor()));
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
            E::Enter { .. } => p.has_keyboard.store(true, Ordering::Relaxed),
            E::Leave { .. } => {
                p.has_keyboard.store(false, Ordering::Relaxed);
                p.say("no keyboard".to_owned());
            }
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
        let surface = p.surface.clone().expect("a surface");
        p.show(&surface, p.size, qh);
        p.say(format!("shown {}x{}", p.size.0, p.size.1));
        // This is only the first picture, before sway tells the size. If the pointer comes before the next one, it does not
        // enter until it moves again.
        if p.size != (1, 1) {
            conn.display().sync(qh, ());
        }
    }
}

impl Dispatch<ext_session_lock_surface_v1::ExtSessionLockSurfaceV1, wl_surface::WlSurface>
    for Program
{
    fn event(
        p: &mut Self,
        shown: &ext_session_lock_surface_v1::ExtSessionLockSurfaceV1,
        event: ext_session_lock_surface_v1::Event,
        surface: &wl_surface::WlSurface,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let ext_session_lock_surface_v1::Event::Configure {
            serial,
            width,
            height,
        } = event
        else {
            return;
        };
        shown.ack_configure(serial);
        p.show(surface, (width.cast_signed(), height.cast_signed()), qh);
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, wl_surface::WlSurface> for Program {
    fn event(
        p: &mut Self,
        shown: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        surface: &wl_surface::WlSurface,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let zwlr_layer_surface_v1::Event::Configure { serial, .. } = event {
            shown.ack_configure(serial);
            p.show(surface, (300, 200), qh);
            p.say("the menu is shown".to_owned());
        }
    }
}

impl Program {
    fn show(&self, surface: &wl_surface::WlSurface, (w, h): (i32, i32), qh: &QueueHandle<Self>) {
        let file = tempfile::tempfile().expect("a file");
        file.set_len(w as u64 * h as u64 * 4).expect("room");
        let pool = self.shm.as_ref().expect("wl_shm");
        let pool = pool.create_pool(file.as_fd(), w * h * 4, qh, ());
        let picture = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Xrgb8888, qh, ());
        surface.attach(Some(&picture), 0, 0);
        surface.damage(0, 0, w, h);
        surface.commit();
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
delegate_noop!(Program: ignore ZwlrVirtualPointerManagerV1);
delegate_noop!(Program: ignore ZwlrVirtualPointerV1);
delegate_noop!(Program: ignore wl_output::WlOutput);
delegate_noop!(Program: ignore ExtSessionLockManagerV1);

impl Dispatch<ExtSessionLockV1, ()> for Program {
    fn event(
        p: &mut Self,
        _: &ExtSessionLockV1,
        event: ext_session_lock_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, ext_session_lock_v1::Event::Locked) {
            p.say("locked".to_owned());
        }
    }
}

delegate_noop!(Program: ignore ZwlrLayerShellV1);

/// Sway with a program on it, and a computer that controls it.
struct Desk {
    moves: u32,
    peer: PairedPeer,
    daemon: DaemonGuard,
    log: Log,
    has_keyboard: Arc<AtomicBool>,
    conn: Connection,
    /// Another keyboard, at this computer.
    other: ZwpVirtualKeyboardV1,
    /// The mouse of this computer.
    mouse: ZwlrVirtualPointerV1,
    /// Locks the screen.
    /// Whether it shows a picture.
    lock: Box<dyn Fn(bool) -> ExtSessionLockV1>,
    /// Shows a panel or a notification at this edge, or in the middle a menu, which takes the keyboard.
    over: Box<dyn Fn(Layer, Option<Anchor>) -> ZwlrLayerSurfaceV1>,
    /// To which side the hand pushes.
    outward: (f64, f64),
    /// The size of all screens together.
    size: (u32, u32),
    seq: u32,
    route: u32,
    held: String,
    sway: Sway,
    _tmp: TempDir,
}

/// Weave and the desktop go on again, also when a test fails while they stand still.
struct GoOn<'a>(&'a Desk);

impl Drop for GoOn<'_> {
    fn drop(&mut self) {
        self.0.sway.signal("CONT");
        self.0.daemon.signal("-CONT");
    }
}

impl Desk {
    /// The program is on the output that has the focus.
    fn new(config: &str) -> Self {
        Self::with(config, json!({}))
    }

    /// With these settings for the control.
    fn with(config: &str, kvm: Value) -> Self {
        let tmp = DaemonGuard::new_temp();
        let sway = Sway::start(tmp.path(), config);
        let options = DaemonOptions {
            allow: &["be-controlled", "control"],
            wayland_display: Some(sway.socket.clone()),
            ..DaemonOptions::default()
        };
        let own = DaemonGuard::new_temp();
        let settings = json!({"mdns": false, "icon": false, "kvm": kvm});
        std::fs::create_dir(own.path().join("config")).expect("a folder");
        let file = own.path().join("config/config.json");
        std::fs::write(file, settings.to_string()).expect("the settings");
        let daemon = DaemonGuard::start_in(own, options);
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
        // Else a sway that stands still would hold the test for ever.
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let done = queue.roundtrip(&mut program);
            let _ = tell.send((queue, program, done));
        });
        let (mut queue, mut program, done) = told
            .recv_timeout(Duration::from_secs(20))
            .expect("sway stands still");
        done.expect("what there is");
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
        let pointers = program.pointers.as_ref().expect("virtual pointers");
        let mouse = pointers.create_virtual_pointer(Some(seat), &qh, ());
        let log = Log::clone(&program.log);
        let has_keyboard = Arc::clone(&program.has_keyboard);
        let over = {
            let layers = program.layers.clone().expect("a layer shell");
            let (compositor, qh) = (compositor.clone(), qh.clone());
            Box::new(move |layer: Layer, edge: Option<Anchor>| {
                let surface = compositor.create_surface(&qh, ());
                let name = "menu".to_owned();
                let menu =
                    layers.get_layer_surface(&surface, None, layer, name, &qh, surface.clone());
                menu.set_size(300, 200);
                if let Some(edge) = edge {
                    menu.set_anchor(edge);
                    menu.set_exclusive_zone(200);
                } else {
                    menu.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
                }
                surface.commit();
                menu
            })
        };
        let lock = {
            let (locks, output) = (program.locks.clone(), program.output.clone());
            let (compositor, qh) = (compositor.clone(), qh.clone());
            Box::new(move |has_picture: bool| {
                let lock = locks.as_ref().expect("session lock").lock(&qh, ());
                if !has_picture {
                    return lock;
                }
                let surface = compositor.create_surface(&qh, ());
                let output = output.as_ref().expect("wl_output");
                lock.get_lock_surface(&surface, output, &qh, surface.clone());
                lock
            })
        };
        std::thread::spawn(move || while queue.blocking_dispatch(&mut program).is_ok() {});
        let mut desk = Self {
            peer,
            daemon,
            log,
            has_keyboard,
            conn,
            other,
            mouse,
            lock,
            over,
            outward: (12.0, 0.0),
            size: (1280, 720),
            seq: 0,
            moves: 0,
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

    /// The other computer moves its mouse to the right and back, or only there. What the state is then.
    fn tremble(&mut self, back: i32) -> Value {
        self.moves += 1;
        let dx = if self.moves.is_multiple_of(2) {
            3
        } else {
            back
        };
        let body = json!({"route": self.route, "moveSeq": self.moves, "dx": dx, "dy": 0.0});
        self.send(packet::TYPE_KVM_MOVE, body);
        std::thread::sleep(Duration::from_millis(8));
        self.status()["state"].clone()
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

    /// Where the pointer is in the program.
    fn until_some_place(&self) -> String {
        common::until_some("the pointer is home", || {
            let mut log = self.log.lock().expect("log");
            let at = log.iter().position(|l| l.starts_with("at "))?;
            log.drain(..=at).next_back()
        })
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

    /// Now a hand here controls the computer beyond this edge.
    fn place(&mut self, edge: &str) {
        self.send(packet::TYPE_KVM_LEAVE, json!({"route": self.route}));
        self.other_layout(&layout("us"));
        let place = json!({"place": {"device": self.peer.id, "edge": edge}});
        let place = place.as_object().expect("an object").clone();
        let placed = self.daemon.ipc_call("kvm", place);
        assert!(placed.ok, "{:?}", placed.error);
        self.strips(&format!("a strip at the {edge} edge"), 1);
        assert_eq!(self.status()["capture"], "wayland");
    }

    /// Waits until the service has said this so many times.
    fn strips(&self, what: &str, times: usize) {
        wait_until(what, || {
            self.daemon.stderr_text().matches(what).count() >= times
        });
    }

    fn sent(&self) {
        self.conn.flush().expect("sway");
        std::thread::sleep(Duration::from_millis(2));
    }

    /// Until a push there is over, and the strips are closed.
    fn leave_the_edge(&self) {
        self.move_to(900, 300);
        std::thread::sleep(Duration::from_millis(1200));
    }

    fn move_to(&self, x: u32, y: u32) {
        self.mouse
            .motion_absolute(0, x, y, self.size.0, self.size.1);
        self.mouse.frame();
        self.sent();
    }

    fn move_by(&self, dx: f64, dy: f64) {
        self.mouse.motion(0, dx, dy);
        self.mouse.frame();
        self.sent();
    }

    fn click(&self, pressed: bool) {
        let state = match pressed {
            true => wl_pointer::ButtonState::Pressed,
            false => wl_pointer::ButtonState::Released,
        };
        self.mouse.button(0, LEFT.into(), state);
        self.mouse.frame();
        self.sent();
    }

    fn type_key(&self, code: u16, pressed: bool) {
        self.other.key(0, code.into(), pressed.into());
        if code == CONTROL {
            self.other.modifiers(if pressed { 4 } else { 0 }, 0, 0, 0);
        }
        self.sent();
    }

    /// Pushes to the right until the other computer is asked. What it was asked.
    fn push(&mut self) -> Packet {
        // Soon after coming home it takes a little longer.
        wait_until("it crosses", || {
            self.move_by(self.outward.0, self.outward.1);
            self.status()["state"] == "driving"
        });
        let enter = self.peer.next_kvm();
        assert_eq!(enter.packet_type, packet::TYPE_KVM_ENTER, "{enter:?}");
        enter
    }

    /// Something has happened that may bring it home. The keyboard and the pointer must be at the same place.
    fn is_all_here_or_away(&mut self, route: u64) {
        self.log.lock().expect("log").clear();
        self.move_by(-2.0, 0.0);
        self.type_key(S, true);
        self.type_key(S, false);
        let here = |desk: &Self| {
            let log = desk.log.lock().expect("log");
            log.iter().any(|l| l == "key 31 Released")
        };
        let mut is_home = false;
        // By the second answer the service has read what the desktop told it before the first.
        self.status();
        wait_until("S is somewhere", || {
            is_home = here(self);
            is_home || self.status()["state"] == "driving"
        });
        if is_home {
            self.is_home();
        } else {
            assert_eq!(self.peer.events(2).0, [key(S, true), key(S, false)]);
            let log = self.log.lock().expect("log").clone();
            let came = |l: &String| l.starts_with("at") || l.starts_with("key");
            assert!(!log.iter().any(came), "{log:?}");
            self.come_home(route, 0.5);
        }
        self.works_here();
    }

    /// At the right edge at this height.
    fn cross(&mut self, y: u32) -> (u64, f64) {
        self.move_to(self.size.0 - 40, y);
        self.cross_from_here()
    }

    /// The other computer takes it. The number of the crossing, and the height.
    fn cross_from_here(&mut self) -> (u64, f64) {
        let ours = "the input is ours";
        let before = self.daemon.stderr_text().matches(ours).count();
        let enter = self.push();
        let route = enter.body["route"].as_u64().expect("route");
        // No lane, so everything comes over TLS.
        self.peer
            .say(packet::TYPE_KVM_LANE, json!({ "route": route }));
        self.strips(ours, before + 1);
        let position = enter.body["position"].as_f64().expect("position");
        (route, position)
    }

    /// From the middle, and forgets what the program heard on the way.
    fn to_the_edge(&self, (dx, dy): (f64, f64)) {
        self.move_to(1000, 200);
        self.sent();
        for _ in 0..30 {
            self.move_by(10.0 * dx, 10.0 * dy);
        }
        self.log.lock().expect("log").clear();
    }

    /// Drags for 72 pixels from the edge where the pointer is. The button has to go down and up at the right places.
    fn drag_from(&self, edge: &str, (dx, dy): (f64, f64), what: &str) {
        let (down, up) = (DOWN, UP);
        // The pointer goes from `place(0)` to `place(12)`. What it passes on a busy computer before Weave
        // hears of the button, the program never knows.
        let place = |moves: i32| match edge {
            "right" => format!("at {} 200", 1279 - 6 * moves),
            _ => format!("at 1000 {}", 6 * moves),
        };
        let go = |moves| {
            for _ in 0..moves {
                self.move_by(-6.0 * dx, -6.0 * dy);
            }
        };
        let is_at = |moves| {
            let log = self.log.lock().expect("log");
            log.iter().rfind(|l| l.starts_with("at ")) == Some(&place(moves))
        };
        if what == "drag" {
            self.click(true);
            go(12);
        } else if what == "drag, and the desktop hears Weave late" {
            self.daemon.signal("-STOP");
            self.click(true);
            std::thread::sleep(Duration::from_millis(50));
            // The mouse comes first, and then what Weave does about the button.
            self.sway.signal("STOP");
            go(3);
            self.daemon.signal("-CONT");
            std::thread::sleep(Duration::from_millis(200));
            self.sway.signal("CONT");
            go(9);
        } else {
            self.daemon.signal("-STOP");
            self.click(true);
            go(3);
            self.daemon.signal("-CONT");
            if !gives_late() {
                wait_until("the drag has begun", || {
                    is_at(3) && self.log.lock().expect("log").iter().any(|l| l == down)
                });
            }
            go(9);
        }
        if !gives_late() {
            wait_until("the program knows where the pointer is", || is_at(12));
        }
        // Longer than the strip is open.
        std::thread::sleep(Duration::from_millis(700));
        self.click(false);
        wait_until("the drag has ended", || {
            self.log.lock().expect("log").iter().any(|l| l == up)
        });
        let log = self.log.lock().expect("log").clone();
        let at = |button| log.iter().position(|l| l == button).expect("used");
        assert_eq!(log[..at(down)].last(), Some(&place(0)), "{log:?}");
        let last = log[..at(up)].iter().rfind(|l| l.starts_with("at "));
        // Hyprland rounds another way. There the first thing the program hears is where the pointer is now.
        let end = if gives_late() {
            let numbers = |at: &str| {
                let numbers = at.split(' ').filter_map(|n| n.parse::<i32>().ok());
                numbers.collect::<Vec<_>>()
            };
            let (is, wanted) = (numbers(&log[0]), numbers(&place(12)));
            let is_near = is.iter().zip(&wanted).all(|(a, b)| a.abs_diff(*b) <= 1);
            assert!(is.len() == 2 && is_near, "{log:?}");
            log[0].clone()
        } else {
            place(12)
        };
        assert_eq!(last, Some(&end), "{log:?}");
    }

    /// What came of the mouse, but not where it was: waits for this, and gives all that has come then.
    fn used(&mut self, want: &[&str]) -> Vec<String> {
        let words = ["button", "by ", "clicks", "VerticalScroll"];
        let is_used = |l: &String| words.iter().any(|word| l.starts_with(word));
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end {
            let log = self.log.lock().expect("log");
            if log.iter().filter(|l| is_used(l)).count() >= want.len() {
                break;
            }
            drop(log);
            std::thread::sleep(Duration::from_millis(10));
        }
        // More would come before the key.
        self.status();
        self.status();
        self.type_key(D, true);
        self.type_key(D, false);
        let mut got = self.until("key 32 Released");
        got.retain(is_used);
        got
    }

    /// These buttons are pressed in the program, before anybody lets them go.
    fn are_there(&self, buttons: &[u32], what: &str) {
        if gives_late() {
            return;
        }
        let log = self.log.lock().expect("log");
        for button in buttons {
            let button = format!("button {button} ");
            let last = log.iter().rfind(|l| l.starts_with(&button));
            let is_pressed = last.is_some_and(|l| l.ends_with("Pressed"));
            assert!(is_pressed, "{what}: {log:?}");
        }
    }

    /// Both buttons were pressed once in the program, and let go.
    fn are_both_clicked(&mut self, what: &str) {
        let got = self.used(&["both", "are", "pressed", "and let go"]);
        for button in ["button 272", "button 273"] {
            let its: Vec<_> = got.iter().filter(|l| l.starts_with(button)).collect();
            let pressed = its.iter().filter(|l| l.ends_with("Pressed")).count();
            assert_eq!(pressed, 1, "{what}: {got:?}");
            // Some versions say that it is let go before it is pressed, too.
            assert!(
                its.last().is_some_and(|l| l.ends_with("Released")),
                "{what}: {got:?}"
            );
        }
    }

    fn is_home(&mut self) {
        let mut next = self.peer.next_kvm();
        while next.packet_type != packet::TYPE_KVM_LEAVE {
            next = self.peer.next_kvm();
        }
        wait_until("home", || self.status()["state"] == "home");
    }

    /// The program here gets the keys and the pointer.
    fn works_here(&self) {
        // Wayland promises no order between two programs: a key from here can be there before what Weave asked for earlier.
        wait_until("the program has the keyboard", || {
            self.has_keyboard.load(Ordering::Relaxed)
        });
        // What was typed before does not count.
        self.log.lock().expect("log").clear();
        self.type_key(D, true);
        self.type_key(D, false);
        self.until("key 32 Released");
        self.log.lock().expect("log").clear();
        // It may lie at one of them already. No menu or panel is there.
        for x in [300, 400] {
            self.move_to(x, 600);
        }
        self.until("at 400 600");
    }

    /// The other computer sends the pointer back.
    fn come_home(&mut self, route: u64, position: f64) {
        let back = json!({ "route": route, "position": position });
        self.peer.say(packet::TYPE_KVM_RETURN, back);
        self.is_home();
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

const DOWN: &str = "button 272 Pressed";
const UP: &str = "button 272 Released";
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

/// How often the pointer goes over and comes back. By hand on the desktops that CI does not have.
fn rounds() -> usize {
    let rounds = std::env::var("ROUNDS").ok();
    rounds.map_or(3, |n| n.parse().expect("a number"))
}

/// On Hyprland the program under a strip hears of the mouse only when its last button is up. See `Desk::is_sticky`.
fn gives_late() -> bool {
    version().contains("Hyprland")
}

fn version() -> String {
    let said = std::process::Command::new("sway").arg("--version").output();
    String::from_utf8(said.expect("sway").stdout).expect("text")
}

#[test]
fn sway_a_hand_drives_the_computer_beyond_the_edge() {
    let Some(_guard) = alone("sway_a_hand") else {
        return;
    };
    // Sway has a use for this key of its own, which counts only here.
    let mut desk = Desk::new(&format!("{ONE}bindsym s nop\n"));
    desk.place("right");
    // Only sway 1.9 and older ones give a strip no lock.
    let version = version();
    let is_old = version.contains("version 1.") && !version.contains("version 1.1");
    for round in 0..rounds() {
        let y = 20 + (round as u32 * 37) % 680;
        let (route, position) = desk.cross(y);
        assert!(
            (position - f64::from(y) / 719.0).abs() < 0.002,
            "round {round}: {position} for {y}"
        );
        desk.until("no keyboard");
        desk.log.lock().expect("log").clear();
        desk.type_key(S, true);
        desk.type_key(S, false);
        let (events, before) = desk.peer.events(2);
        assert_eq!(events, [key(S, true), key(S, false)], "round {round}");
        for _ in 0..10 {
            desk.move_by(-20.0, 5.0);
        }
        desk.click(true);
        desk.click(false);
        let (events, after) = desk.peer.events(2);
        assert_eq!(events, [button(true), button(false)], "round {round}");
        desk.mouse.axis_source(wl_pointer::AxisSource::Wheel);
        let axis = wl_pointer::Axis::VerticalScroll;
        desk.mouse.axis_discrete(0, axis, 15.0, 1);
        desk.mouse.frame();
        desk.mouse.axis_source(wl_pointer::AxisSource::Finger);
        let axis = wl_pointer::Axis::HorizontalScroll;
        desk.mouse.axis(0, axis, 7.5);
        desk.mouse.frame();
        desk.sent();
        let smooth = json!({"scrollSmooth": {"axis": "horizontal", "value": 7.5}});
        assert_eq!(desk.peer.events(2).0, [wheel("vertical", 120), smooth]);
        let way = (after.0 - before.0, after.1 - before.1);
        assert_eq!(way, (-200.0, 50.0), "round {round}");
        let log = desk.log.lock().expect("log").clone();
        assert!(
            // The answer to a question of ours can come late.
            log.iter()
                .all(|l| l.starts_with("shown") || l == "the compositor knows it"),
            "{round}: {log:?}"
        );

        desk.come_home(route, 0.25);
        // At once, as a hand does it.
        desk.type_key(D, true);
        desk.type_key(D, false);
        desk.until("key 32 Pressed");
        desk.move_by(-9.0, 0.0);
        let at = desk.until_some_place();
        // Where it left. Without a lock it has gone on, unseen.
        let (x, y) = if is_old { (1079, y + 50) } else { (1279, y) };
        let place = format!("at {} {}", x - 9, y.min(719));
        assert_eq!(at, place, "round {round}");
        std::thread::sleep(Duration::from_millis(600));
    }
    let grown = desk.daemon.stderr_text().matches("the strip grows").count();
    assert_eq!(grown, if is_old { rounds() } else { 0 }, "{version}");
}

/// Also where a panel lies, and a notification that comes under the pointer while it is away takes nothing by halves.
#[test]
fn sway_every_edge_leads_away_also_under_a_panel() {
    let Some(_guard) = alone("sway_every_edge") else {
        return;
    };
    let edges = [
        ("left", Anchor::Left, (-12.0, 0.0), (240, 360)),
        ("right", Anchor::Right, (12.0, 0.0), (1040, 360)),
        ("top", Anchor::Top, (0.0, -12.0), (640, 240)),
        ("bottom", Anchor::Bottom, (0.0, 12.0), (640, 480)),
    ];
    for (edge, anchor, outward, from) in edges {
        let mut desk = Desk::new(ONE);
        desk.place(edge);
        desk.outward = outward;
        for has_panel in [false, true] {
            let panel = has_panel.then(|| (desk.over)(Layer::Top, Some(anchor)));
            if has_panel {
                desk.sent();
                desk.until("the menu is shown");
            }
            desk.move_to(from.0, from.1);
            let (route, position) = desk.cross_from_here();
            assert!((position - 0.5).abs() < 0.002, "{edge}: {position}");
            desk.come_home(route, 0.5);
            panel.inspect(ZwlrLayerSurfaceV1::destroy);
            desk.sent();
            desk.works_here();
            std::thread::sleep(Duration::from_millis(600));
        }
        desk.move_to(from.0, from.1);
        let (route, _) = desk.cross_from_here();
        (desk.over)(Layer::Overlay, Some(anchor));
        desk.sent();
        desk.until("the menu is shown");
        desk.is_all_here_or_away(route);
    }
}

/// Only while Control is held, so the strip has to know it. Neither it nor another key that was pressed here goes over.
#[test]
fn sway_a_key_that_is_held_to_cross_stays_here() {
    let Some(_guard) = alone("sway_a_key_that_is_held") else {
        return;
    };
    let mut desk = Desk::new(ONE);
    desk.place("right");
    // Without `crossModifier` the keyboard stays here at the touch.
    desk.log.lock().expect("log").clear();
    desk.move_to(1279, 300);
    for _ in 0..4 {
        desk.move_by(1.0, 0.0);
        std::thread::sleep(Duration::from_millis(30));
    }
    let log = desk.log.lock().expect("log").clone();
    assert!(!log.iter().any(|l| l == "no keyboard"), "{log:?}");
    // They were pressed for the program here.
    desk.type_key(CONTROL, true);
    desk.type_key(A, true);
    desk.until("key 30 Pressed");
    let (route, _) = desk.cross(300);
    desk.type_key(A, false);
    desk.type_key(CONTROL, false);
    desk.type_key(S, true);
    desk.type_key(S, false);
    assert_eq!(desk.peer.events(2).0, [key(S, true), key(S, false)]);
    desk.come_home(route, 0.5);

    drop(desk);

    let mut desk = Desk::with(ONE, json!({"crossModifier": "control"}));
    desk.place("right");
    for _ in 0..rounds() {
        desk.move_to(1240, 200);
        std::thread::sleep(Duration::from_millis(600));
        desk.log.lock().expect("log").clear();
        for _ in 0..40 {
            desk.move_by(12.0, 0.0);
            desk.type_key(D, true);
            desk.type_key(D, false);
            std::thread::sleep(Duration::from_millis(14));
        }
        assert_eq!(desk.status()["state"], "home", "without the key");
        desk.move_to(1240, 200);
        std::thread::sleep(Duration::from_millis(600));
        desk.type_key(A, true);
        let got = desk.until("key 30 Pressed");
        let came = got.iter().filter(|l| *l == "key 32 Pressed").count();
        // The first push takes the keyboard for a moment, as only then it is known whether the key is held.
        assert!(came >= 30, "{came} of 40");
        desk.type_key(A, false);
        desk.until("key 30 Released");
        desk.log.lock().expect("log").clear();
        desk.type_key(CONTROL, true);
        desk.until("held 4 on 0");
        let (route, _) = desk.cross(400);
        desk.type_key(CONTROL, false);
        desk.type_key(S, true);
        desk.type_key(S, false);
        assert_eq!(desk.peer.events(2).0, [key(S, true), key(S, false)]);
        desk.come_home(route, 0.5);
        desk.log.lock().expect("log").clear();
        desk.type_key(D, true);
        desk.type_key(D, false);
        let got = desk.until("key 32 Released");
        assert!(!got.iter().any(|l| l.starts_with("key 31")), "{got:?}");
    }
}

/// The pointer leaves only where the desktop ends, and a screen that goes takes nothing with it.
#[test]
fn sway_two_screens_have_one_edge() {
    let Some(_guard) = alone("sway_two_screens") else {
        return;
    };
    // On the right a smaller one with a scaling of 1.5, so it is 800x480 there, and it lies lower.
    // The keyboard stays where it is: if it went with the pointer, that alone would bring it home.
    let mut desk = Desk::new("focus_follows_mouse no\noutput * resolution 1280x720 position 0 0\n");
    desk.sway.msg("create_output");
    desk.sway
        .msg("output HEADLESS-2 resolution 1200x720 scale 1.5 position 1280 200");
    desk.size = (2080, 720);
    desk.place("right");
    // Between the screens nothing of ours lies.
    desk.move_to(1200, 400);
    desk.move_to(1279, 400);
    desk.until("at 1279 400");
    // Also for longer than a push takes.
    desk.move_to(1200, 400);
    for _ in 0..40 {
        desk.move_by(12.0, 0.0);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(desk.status()["state"], "home");
    let (route, position) = desk.cross(400);
    assert!((position - 400.0 / 719.0).abs() < 0.003, "{position}");
    desk.come_home(route, 0.5);
    // Beside the smaller one the bigger one is the last. A full screen program changes nothing.
    desk.sway.msg("fullscreen enable");
    for y in [100, 700] {
        desk.move_to(1240, y);
        let (route, position) = desk.cross_from_here();
        assert!(
            (position - f64::from(y) / 719.0).abs() < 0.003,
            "{position} for {y}"
        );
        desk.come_home(route, 0.5);
        desk.works_here();
        std::thread::sleep(Duration::from_millis(600));
    }

    std::thread::sleep(Duration::from_millis(600));
    // Where the strip has grown (sway 1.9) it covers one screen, and on the other one the pointer is home.
    let (route, _) = desk.cross(400);
    for _ in 0..10 {
        desk.move_by(-100.0, 0.0);
    }
    desk.is_all_here_or_away(route);

    std::thread::sleep(Duration::from_millis(600));
    desk.cross(400);
    desk.sway.msg("output HEADLESS-2 disable");
    desk.is_home();
    desk.size = (1280, 720);
    desk.works_here();
    std::thread::sleep(Duration::from_millis(600));
    let (route, position) = desk.cross(400);
    assert!((position - 400.0 / 719.0).abs() < 0.003, "{position}");
    desk.come_home(route, 0.5);
    // It comes back, so the desktop ends there again.
    desk.sway.msg("output HEADLESS-2 enable");
    desk.size = (2080, 720);
    desk.cross(400);
}

/// Both show the strip. That one of them goes does not hide it.
#[test]
fn sway_two_screens_at_the_same_place_have_one_edge() {
    let Some(_guard) = alone("sway_two_screens_at_the_same_place") else {
        return;
    };
    let mut desk = Desk::new("output * resolution 1280x720 position 0 0\n");
    desk.sway.msg("create_output");
    desk.place("right");
    let (route, _) = desk.cross(400);
    desk.come_home(route, 0.5);
    desk.sway.msg("output HEADLESS-2 disable");
    std::thread::sleep(Duration::from_millis(600));
    desk.cross(400);
}

/// A strip lies where the pointer came in, and only while it is here.
#[test]
fn sway_the_edge_where_the_pointer_came_in_can_be_clicked_again() {
    let Some(_guard) = alone("sway_the_edge_where") else {
        return;
    };
    let mut desk = Desk::new(ONE);
    desk.place("right");
    desk.enter("left", 0.5);
    desk.strips("a strip at the left edge", 1);
    desk.send(packet::TYPE_KVM_LEAVE, json!({"route": desk.route}));
    wait_until("nobody is here", || desk.status()["sessions"] == json!([]));
    wait_until("the edge is free", || {
        desk.move_to(300, 300);
        desk.move_to(0, 300);
        desk.click(true);
        desk.click(false);
        let log = desk.log.lock().expect("log");
        log.iter().any(|l| l == "button 272 Released")
    });
    desk.cross(200);
}

/// Whoever takes the keyboard or the pointer gets it, and the other computer is told.
#[test]
fn sway_a_lock_screen_takes_all_of_it_back() {
    let Some(_guard) = alone("sway_a_lock_screen") else {
        return;
    };
    let mut desk = Desk::new(ONE);
    desk.place("right");
    for _ in 0..rounds() {
        desk.cross(200);
        desk.until("no keyboard");
        let lock = (desk.lock)(true);
        desk.sent();
        desk.is_home();
        // The lock screen has the keyboard only with its first picture.
        desk.until("held 0 on 0");
        // Only the keyboard: labwc 0.7.1 never lets a lock screen have the pointer, also without us.
        desk.type_key(D, true);
        desk.type_key(D, false);
        desk.until("key 32 Released");
        lock.unlock_and_destroy();
        if version().contains("Hyprland") {
            // It looks what is under the pointer then. Is that a strip or a panel, the keyboard is nobody's until the mouse moves.
            desk.move_to(300, 600);
        }
        desk.sent();
        desk.works_here();
        std::thread::sleep(Duration::from_millis(600));
    }
}

/// Another program, which locks the screen and has its picture there. It ends when this is dropped, without unlocking.
struct Locker {
    queue: EventQueue<Program>,
    program: Program,
    lock: ExtSessionLockV1,
}

impl Locker {
    fn new(desk: &Desk) -> Self {
        let stream = UnixStream::connect(&desk.sway.socket).expect("sway");
        let conn = Connection::from_socket(stream).expect("sway");
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        conn.display().get_registry(&qh, ());
        let mut program = Program::default();
        queue.roundtrip(&mut program).expect("what there is");
        let lock = program.locks.as_ref().expect("session lock").lock(&qh, ());
        let compositor = program.compositor.as_ref().expect("wl_compositor");
        let surface = compositor.create_surface(&qh, ());
        let output = program.output.as_ref().expect("wl_output");
        lock.get_lock_surface(&surface, output, &qh, surface.clone());
        let mut new = Self {
            queue,
            program,
            lock,
        };
        new.hears("locked");
        new
    }

    fn hears(&mut self, line: &str) {
        wait_until(line, || {
            self.queue.roundtrip(&mut self.program).expect("sway");
            let log = self.program.log.lock().expect("log");
            log.iter().any(|l| l == line)
        });
    }

    fn unlock(mut self) {
        self.lock.unlock_and_destroy();
        self.queue.roundtrip(&mut self.program).expect("sway");
    }
}

/// The pointer lies on the strip, and nobody moves it. The edge works at once, too.
#[test]
fn sway_after_a_lock_what_is_typed_arrives() {
    let Some(_guard) = alone("sway_after_a_lock") else {
        return;
    };
    let mut desk = Desk::new(ONE);
    desk.place("right");
    let rest = || std::thread::sleep(Duration::from_millis(800));
    for (is_away, clicks) in [(false, false), (true, false), (false, true), (true, false)] {
        if is_away {
            desk.cross(200);
        } else {
            desk.move_to(1279, 200);
            rest();
        }
        // On Hyprland 0.56 an edge that was clicked leads on only once the mouse has moved away, also without a lock.
        if clicks && !version().contains("Hyprland 0.56") {
            // Then the edge lets the pointer through for half a second, and the unlock comes before that is over.
            desk.click(true);
            desk.click(false);
        }
        let mut locker = Locker::new(&desk);
        common::until_some("the lock screen has the keyboard", || {
            desk.type_key(D, true);
            desk.type_key(D, false);
            locker.queue.roundtrip(&mut locker.program).expect("sway");
            let log = locker.program.log.lock().expect("log");
            log.iter().any(|l| l == "key 32 Released").then_some(())
        });
        if is_away {
            // The other computer is told, so nothing stays pressed there.
            desk.is_home();
        }
        desk.log.lock().expect("log").clear();
        locker.unlock();
        common::until_some("what is typed arrives", || {
            desk.type_key(D, true);
            desk.type_key(D, false);
            let log = desk.log.lock().expect("log");
            log.iter().any(|l| l == "key 32 Released").then_some(())
        });
        let (route, _) = desk.cross_from_here();
        desk.come_home(route, 0.5);
        desk.works_here();
        rest();
    }
}

/// It may end before it shows anything.
#[test]
fn sway_a_lock_without_a_picture_counts() {
    let Some(_guard) = alone("sway_a_lock_without") else {
        return;
    };
    if version().contains("labwc 0.2") {
        println!("does not count here: labwc 0.20 says nothing before there is a picture");
        return;
    }
    let mut desk = Desk::new(ONE);
    desk.place("right");
    for _ in 0..rounds() {
        for is_away in [true, false] {
            if is_away {
                desk.cross(200);
            } else {
                // It only rests at the edge, so on the strip.
                desk.move_to(1279, 200);
                std::thread::sleep(Duration::from_millis(800));
            }
            let lock = (desk.lock)(false);
            desk.sent();
            if is_away {
                desk.is_home();
            }
            desk.until("locked");
            // Longer than a push takes that crosses, also soon after coming home.
            let locked = Instant::now();
            while locked.elapsed() < Duration::from_millis(1200) {
                desk.move_by(12.0, 0.0);
                assert_eq!(desk.status()["state"], "home", "while it is locked");
            }
            lock.unlock_and_destroy();
            desk.sent();
            desk.works_here();
            std::thread::sleep(Duration::from_millis(600));
        }
    }
}

/// Another program has the keyboard for itself. A desktop gives it to us or not; both must end well.
#[test]
fn sway_with_a_menu_open_the_hand_crosses_or_is_told() {
    let Some(_guard) = alone("sway_a_menu") else {
        return;
    };
    let mut desk = Desk::new(ONE);
    desk.place("right");
    let menu = (desk.over)(Layer::Overlay, None);
    desk.sent();
    desk.until("the menu is shown");
    let count = |desk: &Desk, what: &str| desk.daemon.stderr_text().matches(what).count();
    let (ours, no) = (
        "the input is ours",
        "the desktop does not give the keyboard",
    );
    for round in 1..=3 {
        desk.move_to(1240, 200);
        let route = desk.push().body["route"].as_u64().expect("route");
        desk.peer
            .say(packet::TYPE_KVM_LANE, json!({ "route": route }));
        wait_until("an answer", || {
            count(&desk, ours) + count(&desk, no) == round
        });
        if count(&desk, no) == 0 {
            desk.come_home(route, 0.5);
        } else {
            desk.is_home();
            assert_eq!(desk.status()["lastEnd"]["why"], "no_keyboard");
        }
        // The menu has the keyboard again.
        desk.type_key(D, true);
        desk.type_key(D, false);
        desk.until("key 32 Released");
        std::thread::sleep(Duration::from_millis(600));
    }
    menu.destroy();
    desk.sent();
    // One that opens while the pointer is away takes only the keyboard, if it gets it.
    let (route, _) = desk.cross(200);
    (desk.over)(Layer::Overlay, None);
    desk.sent();
    desk.until("the menu is shown");
    desk.is_all_here_or_away(route);
}

/// The hand pushes while the other computer types: nothing of that may get lost.
#[test]
fn sway_what_the_other_computer_types_gets_here_while_a_hand_pushes() {
    let Some(_guard) = alone("sway_what_the_other") else {
        return;
    };
    let mut desk = Desk::with(ONE, json!({"crossModifier": "control"}));
    desk.place("right");
    desk.enter("left", 0.5);
    for _ in 0..10 {
        desk.move_to(1240, 200);
        std::thread::sleep(Duration::from_millis(300));
        for _ in 0..4 {
            desk.move_by(20.0, 0.0);
        }
        desk.log.lock().expect("log").clear();
        desk.events(&[key(S, true), key(S, false), key(D, true), key(D, false)]);
        let got = desk.until("key 32 Released");
        let got: Vec<_> = got.iter().filter(|l| l.starts_with("key")).collect();
        let want = [
            "key 31 Pressed",
            "key 31 Released",
            "key 32 Pressed",
            "key 32 Released",
        ];
        assert_eq!(got, want);
    }
}

/// A quick mouse says more before the desktop has given us the keyboard, so before we know that the key is held.
#[test]
fn sway_a_quick_mouse_crosses_with_the_key() {
    let Some(_guard) = alone("sway_a_quick_mouse") else {
        return;
    };
    let mut desk = Desk::with(ONE, json!({"crossModifier": "control"}));
    desk.place("right");
    desk.move_to(1240, 200);
    std::thread::sleep(Duration::from_millis(600));
    desk.type_key(CONTROL, true);
    let since = Instant::now();
    while desk.status()["state"] != "driving" {
        assert!(since.elapsed() < Duration::from_secs(5), "it stays here");
        // All at once, as if they had come while the desktop was busy.
        for _ in 0..16 {
            desk.mouse.motion(0, 4.0, 0.0);
            desk.mouse.frame();
        }
        desk.sent();
    }
    desk.type_key(CONTROL, false);
}

/// The other computer moves the pointer all the time: it trembles at the edge, or pushes there itself, or holds a key, too.
#[test]
fn sway_a_hand_takes_this_computer_back_from_a_mouse_that_never_rests() {
    let Some(_guard) = alone("sway_a_hand_takes") else {
        return;
    };
    let mut desk = Desk::new(ONE);
    desk.place("right");
    let mut worst = Duration::ZERO;
    for round in 0..rounds() {
        let (back, holds_key) = (if round % 3 == 1 { 0 } else { -3 }, round % 3 == 2);
        desk.enter("left", 0.5);
        wait_until("it is here", || desk.status()["state"] == "driven");
        if holds_key {
            desk.events(&[key(A, true)]);
            desk.until("key 30 Pressed");
        }
        desk.move_to(1279, 300);
        // A shorter visit would make the next one wait.
        let alone = Instant::now();
        while alone.elapsed() < Duration::from_millis(2100) {
            let (state, at) = (desk.tremble(back), alone.elapsed());
            assert_eq!(state, "driven", "round {round}: no hand, {at:?}");
        }
        let hand = Instant::now();
        while desk.tremble(back) == "driven" {
            desk.move_by(6.0, 0.0);
            assert!(hand.elapsed() < Duration::from_secs(5), "round {round}");
        }
        worst = worst.max(hand.elapsed());
        assert_eq!(desk.peer.next_kvm().packet_type, packet::TYPE_KVM_RETURN);
        if holds_key {
            desk.until("key 30 Released");
        }
        // The same push may go over.
        std::thread::sleep(Duration::from_millis(300));
        if desk.status()["state"] == "driving" {
            let next = desk.peer.next_kvm();
            assert_eq!(next.packet_type, packet::TYPE_KVM_ENTER);
            let route = next.body["route"].as_u64().expect("route");
            desk.come_home(route, 0.5);
        }
        std::thread::sleep(Duration::from_millis(1200)); // The other one has to stay out so long.
    }
    println!("at most {worst:?}");
}

#[test]
fn sway_a_held_button_stays_here() {
    let Some(_guard) = alone("sway_a_held_button") else {
        return;
    };
    let mut desk = Desk::new(ONE);
    desk.place("right");
    desk.move_to(1200, 200);
    desk.click(true);
    for _ in 0..40 {
        desk.move_by(12.0, 0.0);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(desk.status()["state"], "home");
    desk.click(false);
    desk.until("button 272 Released");
    // On Hyprland the pointer stays in the strip while a button that was pressed there is held.
    for round in 0..if gives_late() { rounds() } else { 0 } {
        std::thread::sleep(Duration::from_millis(1200));
        desk.log.lock().expect("log").clear();
        desk.click(true);
        for _ in 0..40 {
            desk.move_by(12.0, 0.0);
            std::thread::sleep(Duration::from_millis(10));
        }
        desk.click(false);
        let want = ["button 272 Pressed", "button 272 Released"];
        assert_eq!(desk.used(&want), want, "round {round}");
        assert_eq!(desk.status()["state"], "home", "round {round}");
    }
    desk.cross(200);
}

/// Such as a scroll bar or a close button there. Each thing comes once, and nothing goes to the other computer.
/// There lies the button that closes a program.
#[test]
fn sway_in_the_top_corner_a_push_takes_longer() {
    let Some(_guard) = alone("sway_in_the_top_corner") else {
        return;
    };
    let mut desk = Desk::new(ONE);
    desk.place("right");
    let ms = Duration::from_millis;
    let took = |desk: &mut Desk, y| {
        desk.move_to(desk.size.0 - 10, y);
        // After coming home, and so that only the push is timed.
        std::thread::sleep(ms(700));
        let start = Instant::now();
        while desk.status()["state"] == "home" {
            assert!(start.elapsed() < ms(10_000), "it is no wall");
            desk.move_by(12.0, 0.0);
            std::thread::sleep(ms(6));
        }
        start.elapsed()
    };
    // A busy computer can make a push longer, but never shorter.
    let is_quick = (0..5).any(|_| {
        let took = took(&mut desk, 300);
        let enter = desk.peer.next_kvm();
        let route = enter.body["route"].as_u64().expect("route");
        let lane = json!({ "route": route });
        desk.peer.say(packet::TYPE_KVM_LANE, lane);
        desk.come_home(route, 0.4);
        took < ms(400)
    });
    assert!(is_quick, "in the middle it takes as long");
    let took = took(&mut desk, 10);
    assert!(took >= ms(400), "{took:?}");
}

#[test]
fn sway_an_edge_that_leads_somewhere_can_be_used() {
    let Some(_guard) = alone("sway_an_edge_that_leads") else {
        return;
    };
    let mut desk = Desk::new(ONE);
    let (down, up) = (DOWN, UP);
    let tick = ["by Wheel", "clicks 120", "VerticalScroll 15"];
    let edges = [("right", (1.0, 0.0)), ("top", (0.0, -1.0))];
    for (edge, (dx, dy)) in edges {
        desk.place(edge);
        for round in 0..rounds() {
            for what in [
                "click",
                "at once",
                "twice",
                "twice, and Weave hears it late",
                "late",
                "held",
                "drag",
                "drag, and Weave hears it late",
                "drag, and the desktop hears Weave late",
                "wheel",
            ] {
                desk.to_the_edge((dx, dy));
                if what == "late" {
                    std::thread::sleep(Duration::from_millis(800));
                    desk.log.lock().expect("log").clear();
                }
                match what {
                    "wheel" => {
                        for _ in 0..3 {
                            let axis = wl_pointer::Axis::VerticalScroll;
                            desk.mouse.axis_source(wl_pointer::AxisSource::Wheel);
                            desk.mouse.axis_discrete(0, axis, 15.0, 1);
                            desk.mouse.frame();
                            desk.sent();
                        }
                    }
                    "held" => {
                        desk.click(true);
                        // Longer than the strip is open.
                        std::thread::sleep(Duration::from_millis(700));
                        desk.click(false);
                    }
                    "drag"
                    | "drag, and Weave hears it late"
                    | "drag, and the desktop hears Weave late" => {
                        desk.drag_from(edge, (dx, dy), what)
                    }
                    // The button is up again before Weave hears of it.
                    "at once" => {
                        for state in [
                            wl_pointer::ButtonState::Pressed,
                            wl_pointer::ButtonState::Released,
                        ] {
                            desk.mouse.button(0, LEFT.into(), state);
                            desk.mouse.frame();
                        }
                        desk.sent();
                    }
                    _ => {
                        let is_late = what == "twice, and Weave hears it late";
                        if is_late {
                            desk.daemon.signal("-STOP");
                        }
                        for _ in 0..if what.starts_with("twice") { 2 } else { 1 } {
                            desk.click(true);
                            desk.click(false);
                        }
                        if is_late {
                            desk.daemon.signal("-CONT");
                        }
                    }
                }
                let want = match what {
                    "wheel" => tick.repeat(3),
                    _ if what.starts_with("twice") => vec![down, up, down, up],
                    _ => vec![down, up],
                };
                let mut got = desk.used(&want);
                if gives_late() && what == "wheel" {
                    // The same in another order, which means nothing within one turn.
                    got.chunks_mut(3).for_each(|turn| turn.rotate_left(1));
                }
                if what == "twice"
                    && let Some(at) = got.windows(2).position(|two| two == [up, up])
                {
                    // The second one may be let go in the program itself while Weave still gives the first one on. Nobody can
                    // know that in time, so the program hears one release more.
                    got.remove(at);
                }
                assert_eq!(got, want, "{edge}, {what}, round {round}");
                assert_eq!(desk.status()["state"], "home", "{edge}, {what}");
                std::thread::sleep(Duration::from_millis(600));
            }
        }
    }
    desk.outward = (0.0, -12.0);
    desk.move_to(600, 40);
    desk.cross_from_here();
}

/// Before the first click it is not known how the desktop treats what is given on.
#[test]
fn sway_the_first_thing_at_an_edge_is_a_drag() {
    let Some(_guard) = alone("sway_the_first_thing") else {
        return;
    };
    let (right, top) = (("right", (1.0, 0.0)), ("top", (0.0, -1.0)));
    for ((edge, outward), what) in [
        (right, "drag"),
        (top, "drag, and Weave hears it late"),
        (right, "drag, and the desktop hears Weave late"),
    ] {
        // Where the only screen lies makes no difference.
        let mut desk = Desk::new("output * resolution 1280x720 position 100 50\n");
        desk.place(edge);
        desk.to_the_edge(outward);
        desk.drag_from(edge, outward, what);
    }
}

/// With `map_to_output` a pointer names places on that screen, and not on both together. Without a name all is as it was.
#[test]
fn sway_two_screens_and_the_mouse_is_tied_to_one() {
    let Some(_guard) = alone("sway_two_screens_and_the_mouse") else {
        return;
    };
    let mut desk = Desk::new("output * resolution 1280x720 position 0 0\n");
    desk.sway.msg("create_output");
    desk.sway
        .msg("output HEADLESS-2 resolution 1280x720 position 1280 0");
    desk.size = (2560, 720);
    desk.place("top");
    desk.move_to(1000, 200);
    desk.until("at 1000 200");
    desk.sway.msg("input * map_to_output HEADLESS-1");
    for _ in 0..30 {
        desk.move_by(0.0, -10.0);
    }
    desk.log.lock().expect("log").clear();
    desk.drag_from("top", (0.0, -1.0), "drag, and Weave hears it late");
}

/// Two edges lead somewhere. In their corner is the button that closes a program, and one strip lies over the other.
#[test]
fn sway_two_edges_can_be_clicked_and_lead_somewhere_afterwards() {
    let Some(_guard) = alone("sway_two_edges") else {
        return;
    };
    let want = ["button 272 Pressed", "button 272 Released"];
    let mut desk = Desk::new(ONE);
    let other = PairedPeer::connect_and_pair(&desk.daemon, "5123456789abcdef0123456789abcdef");
    desk.place("right");
    let place = json!({"place": {"device": other.id, "edge": "top"}});
    let place = place.as_object().expect("an object").clone();
    let placed = desk.daemon.ipc_call("kvm", place);
    assert!(placed.ok, "{:?}", placed.error);
    desk.strips("a strip at the top edge", 1);
    for round in 0..rounds() {
        for (what, places) in [
            ("corner", &[(1279, 0)][..]),
            ("one after the other", &[(1279, 300), (600, 0)]),
        ] {
            desk.leave_the_edge();
            for (x, y) in places {
                desk.move_to(*x, *y);
                desk.log.lock().expect("log").clear();
                desk.click(true);
                desk.click(false);
                assert_eq!(desk.used(&want), want, "{what}, {x} {y}, round {round}");
            }
        }
        let (route, _) = desk.cross(400);
        desk.come_home(route, 0.5);
    }
}

/// The second is pressed before we have read of the first. Both are let go by then, or held for longer than the strip is open.
#[test]
fn sway_two_buttons_at_an_edge_are_both_let_go() {
    let Some(_guard) = alone("sway_two_buttons") else {
        return;
    };
    let mut desk = Desk::new(ONE);
    desk.place("right");
    let mut time = 0;
    for round in 0..rounds() {
        // How many ms apart the mouse says they are, and how many µs the second is sent later: some get in between when we
        // read the first and when the desktop hears of it.
        for (apart, later, held) in [
            (0, 0, 0),
            (0, 0, 700),
            (1, 0, 700),
            (1, 150, 50),
            (1, 300, 50),
        ] {
            desk.leave_the_edge();
            desk.move_to(1279, 300);
            desk.log.lock().expect("log").clear();
            time += 10_000;
            for (i, button) in (0..).zip([LEFT.into(), RIGHT]) {
                let pressed = wl_pointer::ButtonState::Pressed;
                desk.mouse.button(time + i * apart, button, pressed);
                desk.mouse.frame();
                if later > 0 {
                    desk.conn.flush().expect("sway");
                    std::thread::sleep(Duration::from_micros(later));
                }
            }
            if held > 0 {
                desk.sent();
                std::thread::sleep(Duration::from_millis(held));
                // There the first lets the pointer go alone, and one that comes right after it is let go at once.
                let is_alone = later > 0 && version().contains("labwc");
                let there = if is_alone { 1 } else { 2 };
                desk.are_there(
                    &[LEFT.into(), RIGHT][..there],
                    &format!("{apart} ms, {later} µs, held {held}, round {round}"),
                );
            }
            let mut buttons = [LEFT.into(), RIGHT];
            buttons.rotate_left(round % 2);
            for button in buttons {
                let released = wl_pointer::ButtonState::Released;
                desk.mouse.button(time + 5000, button, released);
                desk.mouse.frame();
            }
            desk.sent();
            desk.are_both_clicked(&format!(
                "{apart} ms, {later} µs, held {held}, round {round}"
            ));
        }
    }
}

/// Weave and the desktop stand still by turns, so it does not depend on how quick they are: the desktop has all the clicks before
/// it hears of ours, and the second button is up again before Weave hears that the pointer has gone.
#[test]
fn sway_a_button_that_is_up_again_does_not_stay_pressed() {
    let Some(_guard) = alone("sway_a_button_that_is_up_again") else {
        return;
    };
    let mut desk = Desk::new(ONE);
    desk.place("right");
    let left = u32::from(LEFT);
    let pressed = |button| (button, wl_pointer::ButtonState::Pressed);
    let released = |button| (button, wl_pointer::ButtonState::Released);
    let mut time = 0;
    for round in 0..rounds() {
        // What comes while the desktop stands still, what before Weave goes on, and what at the end.
        for (what, meanwhile, late, after) in [
            (
                "both held",
                vec![pressed(RIGHT)],
                vec![],
                vec![released(left), released(RIGHT)],
            ),
            (
                "the second is up again",
                vec![pressed(RIGHT)],
                vec![released(RIGHT)],
                vec![released(left)],
            ),
            (
                "a click, then the other",
                vec![released(left), pressed(RIGHT)],
                vec![released(RIGHT)],
                vec![],
            ),
        ] {
            let what = format!("{what}, round {round}");
            desk.leave_the_edge();
            desk.move_to(1279, 300);
            desk.status();
            desk.log.lock().expect("log").clear();
            let mut send = |clicks: Vec<(u32, wl_pointer::ButtonState)>| {
                for (button, state) in clicks {
                    time += 1;
                    desk.mouse.button(time, button, state);
                    desk.mouse.frame();
                }
                desk.conn.flush().expect("sway");
                std::thread::sleep(Duration::from_millis(30));
            };
            let go_on = GoOn(&desk);
            desk.daemon.signal("-STOP");
            send(vec![pressed(left)]);
            desk.sway.signal("STOP");
            send(meanwhile);
            desk.daemon.signal("-CONT");
            std::thread::sleep(Duration::from_millis(30));
            desk.daemon.signal("-STOP");
            desk.sway.signal("CONT");
            std::thread::sleep(Duration::from_millis(30));
            send(late);
            drop(go_on);
            std::thread::sleep(Duration::from_millis(100));
            let there = desk.log.lock().expect("log").clone();
            for button in [left, RIGHT] {
                let pressed = format!("button {button} Pressed");
                assert!(
                    gives_late() || there.contains(&pressed),
                    "{what}: {there:?}"
                );
            }
            send(after);
            desk.are_both_clicked(&what);
        }
    }
}

/// While it is held, the keyboard is on the strip from the touch on. The click ends that.
#[test]
fn sway_a_click_with_the_key_that_is_needed_to_cross_arrives() {
    let Some(_guard) = alone("sway_a_click_with_the_key") else {
        return;
    };
    let mut desk = Desk::with(ONE, json!({"crossModifier": "control"}));
    desk.place("right");
    let want = ["button 272 Pressed", "button 272 Released"];
    for round in 0..rounds() {
        // How many ms after the touch, and how many µs later the second button, if any.
        for (after, second) in [
            (0, None),
            (30, None),
            (30, Some(0)),
            (30, Some(150)),
            (30, Some(300)),
        ] {
            let what = format!("{after} ms after the touch, {second:?}, round {round}");
            desk.move_to(1200, 300);
            std::thread::sleep(Duration::from_millis(1200));
            desk.type_key(CONTROL, true);
            desk.log.lock().expect("log").clear();
            desk.move_to(1279, 300);
            std::thread::sleep(Duration::from_millis(after));
            let send = |button: u32, state| {
                desk.mouse.button(0, button, state);
                desk.mouse.frame();
                desk.conn.flush().expect("sway");
            };
            let pressed = wl_pointer::ButtonState::Pressed;
            send(LEFT.into(), pressed);
            if let Some(later) = second {
                std::thread::sleep(Duration::from_micros(later));
                send(RIGHT, pressed);
            }
            std::thread::sleep(Duration::from_millis(50));
            let released = wl_pointer::ButtonState::Released;
            send(LEFT.into(), released);
            if second.is_some() {
                send(RIGHT, released);
            }
            desk.type_key(CONTROL, false);
            if second.is_some() {
                desk.are_both_clicked(&what);
            } else {
                assert_eq!(desk.used(&want), want, "{what}");
            }
        }
    }
}

/// The other computer uses the program at an edge where a hand here goes over.
#[test]
fn sway_the_other_computer_can_click_at_an_edge_too() {
    let Some(_guard) = alone("sway_the_other_computer_can") else {
        return;
    };
    let mut desk = Desk::new(ONE);
    desk.place("right");
    for round in 0..rounds() {
        desk.enter("left", 0.5);
        wait_until("it is here", || desk.status()["state"] == "driven");
        let body = json!({"route": desk.route, "moveSeq": 1, "dx": 3000.0, "dy": 0.0});
        desk.send(packet::TYPE_KVM_MOVE, body);
        // The strip has seen it, or not yet.
        desk.status();
        desk.log.lock().expect("log").clear();
        desk.events(&[button(true), button(false)]);
        let want = ["button 272 Pressed", "button 272 Released"];
        assert_eq!(desk.used(&want), want, "round {round}");
        assert_eq!(desk.status()["state"], "driven", "round {round}: a hand");
        // Two at once, and longer than the strip is open. It is closed again by now, and the pointer gets into it.
        std::thread::sleep(Duration::from_millis(600));
        let body = json!({"route": desk.route, "moveSeq": 2, "dx": -40.0, "dy": 0.0});
        desk.send(packet::TYPE_KVM_MOVE, body);
        let body = json!({"route": desk.route, "moveSeq": 3, "dx": 3000.0, "dy": 0.0});
        desk.send(packet::TYPE_KVM_MOVE, body);
        desk.status();
        let both = |pressed: bool| {
            [u32::from(LEFT), RIGHT]
                .map(|code| json!({"button": {"code": code, "pressed": pressed}}))
        };
        desk.events(&both(true));
        std::thread::sleep(Duration::from_millis(700));
        desk.are_there(&[LEFT.into(), RIGHT], &format!("both, round {round}"));
        desk.events(&both(false));
        desk.are_both_clicked(&format!("both, round {round}"));
        desk.send(packet::TYPE_KVM_LEAVE, json!({"route": desk.route}));
        std::thread::sleep(Duration::from_millis(1200));
    }
}

/// The strip is under a lock screen, too, and gives nothing on there.
#[test]
fn sway_a_click_at_the_edge_of_a_lock_screen_counts_once() {
    let Some(_guard) = alone("sway_a_click_at_the_edge") else {
        return;
    };
    let mut desk = Desk::new(ONE);
    desk.place("right");
    desk.move_to(1200, 200);
    for _ in 0..30 {
        desk.move_by(10.0, 0.0);
    }
    let lock = (desk.lock)(true);
    desk.sent();
    desk.until("locked");
    common::until_some("the lock screen has the keyboard", || {
        desk.type_key(D, true);
        desk.type_key(D, false);
        let log = desk.log.lock().expect("log");
        log.iter().any(|l| l == "key 32 Released").then_some(())
    });
    desk.used(&[]);
    desk.move_by(-1.0, 0.0);
    desk.move_by(10.0, 0.0);
    desk.click(true);
    desk.click(false);
    let want = ["button 272 Pressed", "button 272 Released"];
    let got = desk.used(&want);
    // labwc 0.7.1 never lets a lock screen have the pointer.
    assert!(got == want || got.is_empty(), "{got:?}");
    lock.unlock_and_destroy();
    // After a click on a lock screen sway 1.12 gives the keyboard to nobody until the mouse moves, also without Weave.
    desk.move_to(300, 600);
    desk.works_here();
}

/// The desktop takes all of it away from a program that ends, in whatever way.
#[test]
fn sway_when_weave_is_killed_the_hand_is_home() {
    let Some(_guard) = alone("sway_when_weave_is_killed") else {
        return;
    };
    let mut desk = Desk::new(ONE);
    desk.place("right");
    desk.cross(200);
    desk.log.lock().expect("log").clear();
    let pid = desk.daemon.pid().expect("runs").to_string();
    let killed = std::process::Command::new("kill")
        .args(["-9", &pid])
        .status();
    assert!(killed.expect("kill").success());
    wait_until("it is gone", || {
        desk.type_key(D, true);
        desk.type_key(D, false);
        let log = desk.log.lock().expect("log");
        log.iter().any(|l| l == "key 32 Released")
    });
    desk.works_here();
}

/// Half a minute after it began to hang, the system ends it.
#[test]
fn sway_when_weave_hangs_the_hand_is_home() {
    let Some(_guard) = alone("sway_when_weave_hangs") else {
        return;
    };
    // In one the pointer has come home, in the other one it is away. Both stand still at the same time.
    let [mut home, mut away] = [Desk::new(ONE), Desk::new(ONE)];
    home.place("right");
    away.place("right");
    let (route, _) = home.cross(200);
    home.come_home(route, 0.5);
    away.cross(200);
    away.log.lock().expect("log").clear();
    let pids = [&home, &away].map(|desk| desk.daemon.pid().expect("runs").to_string());
    let kill = |name: &str| {
        let mut kill = std::process::Command::new("kill");
        let done = kill.args(["-s", name]).args(&pids).status();
        assert!(done.expect("kill").success());
    };
    kill("STOP");
    std::thread::sleep(Duration::from_secs(31));
    // One that is stopped ends only when it goes on.
    kill("CONT");
    wait_until("the system has ended it", || {
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", pids[1]));
        stat.map_or(true, |stat| stat.contains(") Z "))
    });
    away.works_here();
    home.cross(200);
}

/// The pointer comes home while sway stands still, and once more when it is there again.
#[test]
fn sway_that_hangs_gives_all_of_it_back_later() {
    let Some(_guard) = alone("sway_that_hangs") else {
        return;
    };
    let mut desk = Desk::new(ONE);
    desk.place("right");
    let strip = "a strip at the right edge";
    for hangs in [500, 2500] {
        let (route, _) = desk.cross(200);
        let strips = desk.daemon.stderr_text().matches(strip).count();
        desk.sway.signal("STOP");
        desk.come_home(route, 0.5);
        std::thread::sleep(Duration::from_millis(hangs));
        desk.sway.signal("CONT");
        desk.works_here();
        // After more than a second it is a new connection.
        desk.strips(strip, strips + usize::from(hangs > 1000));
        assert_eq!(desk.status()["capture"], "wayland");
        std::thread::sleep(Duration::from_millis(600));
    }
    desk.cross(200);
    desk.sway.signal("KILL");
    desk.is_home();
    wait_until("the capture has ended", || {
        desk.status()["capture"] == "none"
    });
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

/// So it is with KDE 5.27: its portal knows nothing of this. Where the portal is only gone, KDE may have said no before, and
/// nothing else is tried. Phosh names itself after GNOME, but there is no GNOME that could answer.
#[cfg(feature = "kvm-portal")]
#[test]
fn sway_as_a_kde_or_a_gnome_whose_portal_has_no_such_part_gets_strips() {
    let Some(_guard) = alone("sway_as_a_kde") else {
        return;
    };
    let tmp = DaemonGuard::new_temp();
    let sway = Sway::start(tmp.path(), ONE);
    for (name, is_there, wanted) in [
        ("KDE", true, "wayland"),
        ("KDE", false, "none"),
        ("Phosh:GNOME", false, "wayland"),
    ] {
        let desktop = common::desktop::Desktop::without_service();
        desktop.knows("org.freedesktop.portal.Desktop");
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let (ready, is_ready) = std::sync::mpsc::channel();
        let address = desktop.address();
        let portal = std::thread::spawn(move || {
            common::desktop::runtime().block_on(async {
                let portal = zbus::connection::Builder::address(address.as_str())
                    .and_then(|b| b.name("org.freedesktop.portal.Desktop"))
                    .and_then(|b| {
                        b.serve_at("/org/freedesktop/portal/desktop", zbus::fdo::ObjectManager)
                    });
                let portal = match is_there {
                    true => Some(portal.expect("a portal").build().await.expect("the bus")),
                    false => None,
                };
                ready.send(()).expect("the test waits");
                let _ = stopped.await;
                drop(portal);
            });
        });
        is_ready.recv().expect("the portal");
        let options = DaemonOptions {
            allow: &["control"],
            wayland_display: Some(sway.socket.clone()),
            env: vec![
                ("XDG_CURRENT_DESKTOP", name.to_owned()),
                ("DBUS_SESSION_BUS_ADDRESS", desktop.address()),
            ],
            ..DaemonOptions::default()
        };
        let daemon = DaemonGuard::start(options);
        let peer = PairedPeer::connect_and_pair(&daemon, "3123456789abcdef0123456789abcdef");
        let placed = daemon.run_cli(&["kvm", "place", &peer.id, "right"]);
        assert!(placed.status.success(), "{placed:?}");
        wait_until(&format!("{name} has chosen {wanted}"), || {
            let status = get_kvm_status(&daemon);
            status["capture"] == wanted
                && (wanted == "wayland" || status["captureWhy"] == "not_possible")
        });
        drop(daemon);
        let _ = stop.send(());
        portal.join().expect("the portal");
    }
}

/// Weave goes back to where the first was pressed while sway still leaves the pointer in the strip, for the second. After a
/// push that was too short, that must not be the rest of it.
#[test]
fn sway_the_way_back_to_a_press_is_no_push() {
    let Some(_guard) = alone("sway_the_way_back") else {
        return;
    };
    let mut desk = Desk::new(ONE);
    desk.place("right");
    let press = |time, button| {
        let pressed = wl_pointer::ButtonState::Pressed;
        desk.mouse.button(time, button, pressed);
        desk.mouse.frame();
        desk.sent();
    };
    desk.leave_the_edge();
    desk.move_to(1279, 300);
    for _ in 0..14 {
        desk.move_by(3.0, 0.0);
        std::thread::sleep(Duration::from_millis(13));
    }
    desk.status();
    let go_on = GoOn(&desk);
    desk.daemon.signal("-STOP");
    press(1000, LEFT.into());
    desk.move_by(-80.0, 0.0);
    desk.sway.signal("STOP");
    press(1010, RIGHT);
    desk.daemon.signal("-CONT");
    std::thread::sleep(Duration::from_millis(50));
    drop(go_on);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(desk.status()["state"], "home");
}
