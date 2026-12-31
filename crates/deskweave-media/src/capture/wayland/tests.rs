// SPDX-License-Identifier: GPL-3.0-only

//! Each test has a desktop of its own that nobody sees. They run with `DESKWEAVE_TEST_SCREEN=wayland` and need `sway` and
//! `wlr-randr`. For labwc a script with the name `sway` starts it, as `scripts/desktop-tests.sh` does it.

use std::collections::HashMap;
use std::fs::{self, File};
use std::os::unix::fs::FileExt as _;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_pointer;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::{
    Layer, ZwlrLayerShellV1,
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{
    self, Anchor, ZwlrLayerSurfaceV1,
};
use wayland_protocols_wlr::output_power_management::v1::client::zwlr_output_power_manager_v1::ZwlrOutputPowerManagerV1;
use wayland_protocols_wlr::output_power_management::v1::client::zwlr_output_power_v1::{
    Mode, ZwlrOutputPowerV1,
};
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1;
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1;

use super::*;
use crate::capture::Screen;
use crate::screen::Real;
use crate::show::{New, Source};
use crate::tiles::{Coder, Decoder, Offer};

const WIDTH: usize = 640;
const HEIGHT: usize = 480;
const RED: u32 = 0xff_0000;
const BLUE: u32 = 0xff;

fn is_on(test: &str) -> bool {
    let is = std::env::var("DESKWEAVE_TEST_SCREEN").as_deref() == Ok("wayland");
    if !is {
        println!("{test}: skipped (requires DESKWEAVE_TEST_SCREEN=wayland)");
    }
    is
}

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

/// A program that covers the displays, and draws on them.
#[derive(Default)]
struct Drawer {
    compositor: Option<WlCompositor>,
    shm: Option<WlShm>,
    seat: Option<WlSeat>,
    layers: Option<ZwlrLayerShellV1>,
    mice: Option<ZwlrVirtualPointerManagerV1>,
    power: Option<ZwlrOutputPowerManagerV1>,
    mode: Option<Mode>,
    outputs: Vec<WlOutput>,
    names: HashMap<usize, String>,
    /// The size of each surface.
    sizes: HashMap<usize, (usize, usize)>,
    cursor: Option<WlSurface>,
    entered: bool,
}

/// It ends with the test.
struct Program(Child);

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Desk {
    desktop: Program,
    dir: PathBuf,
    socket: PathBuf,
    queue: EventQueue<Drawer>,
    drawer: Drawer,
    surfaces: Vec<WlSurface>,
    pixels: Vec<u32>,
    size: (usize, usize),
    mouse: Option<ZwlrVirtualPointerV1>,
}

impl Drop for Desk {
    fn drop(&mut self) {
        let _ = self.desktop.0.kill();
        let _ = self.desktop.0.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Desk {
    fn new(displays: usize) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("dw-screen-{}-{number}", std::process::id()));
        fs::create_dir(&dir).expect("a folder");
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o700);
        fs::set_permissions(&dir, mode).expect("only ours");
        let config = dir.join("sway.conf");
        let size = format!("output * resolution {WIDTH}x{HEIGHT}\n");
        fs::write(&config, format!("xwayland disable\n{size}")).expect("write");
        // It ends with the test, however that ends.
        let desktop = Command::new("setpriv")
            .args(["--pdeathsig", "KILL", "sway", "--unsupported-gpu", "-c"])
            .arg(&config)
            .env("XDG_RUNTIME_DIR", &dir)
            .env("HOME", &dir)
            .env("WLR_BACKENDS", "headless")
            .env("WLR_RENDERER", "pixman")
            .env("WLR_LIBINPUT_NO_DEVICES", "1")
            .env("WLR_HEADLESS_OUTPUTS", displays.to_string())
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DISPLAY")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(Program)
            .expect("start sway");
        let end = Instant::now() + ms(20_000);
        let socket = loop {
            let found = fs::read_dir(&dir).expect("read").flatten().find(|file| {
                let name = file.file_name().to_string_lossy().into_owned();
                name.starts_with("wayland-") && !name.ends_with(".lock")
            });
            if let Some(found) = found
                && UnixStream::connect(found.path()).is_ok()
            {
                break found.path();
            }
            assert!(Instant::now() < end, "no desktop");
            sleep(ms(20));
        };
        let conn = connect(&socket);
        let queue = conn.new_event_queue();
        conn.display().get_registry(&queue.handle(), ());
        let mut new = Self {
            desktop,
            dir,
            socket,
            queue,
            drawer: Drawer::default(),
            surfaces: Vec::new(),
            pixels: Vec::new(),
            size: (WIDTH, HEIGHT),
            mouse: None,
        };
        new.until("the displays", |drawer| {
            drawer.outputs.len() == displays && drawer.names.len() == displays
        });
        // labwc begins with another size.
        let names: Vec<String> = new.drawer.names.values().cloned().collect();
        for name in names {
            new.display(&name, &["--custom-mode", &format!("{WIDTH}x{HEIGHT}")]);
        }
        let mice = new.drawer.mice.as_ref().expect("virtual pointers");
        new.mouse = Some(mice.create_virtual_pointer(None, &new.queue.handle(), ()));
        let seat = new.drawer.seat.as_ref().expect("a seat");
        seat.get_pointer(&new.queue.handle(), ());
        new
    }

    fn until(&mut self, what: &str, done: impl Fn(&Drawer) -> bool) {
        let end = Instant::now() + ms(10_000);
        loop {
            self.queue.roundtrip(&mut self.drawer).expect("a desktop");
            if done(&self.drawer) {
                return;
            }
            assert!(Instant::now() < end, "never came: {what}");
            sleep(ms(10));
        }
    }

    /// Sets up a display with `wlr-randr`.
    fn display(&self, name: &str, words: &[&str]) {
        let done = Command::new("wlr-randr")
            .args(["--output", name])
            .args(words)
            .env("WAYLAND_DISPLAY", &self.socket)
            .output()
            .expect("wlr-randr runs");
        assert!(done.status.success(), "{words:?}: {done:?}");
    }

    fn name(&self, display: usize) -> String {
        self.drawer.names[&display].clone()
    }

    /// Covers a display with a surface, which has nothing on it yet.
    fn cover(&mut self, display: usize) -> usize {
        let qh = self.queue.handle();
        let drawer = &self.drawer;
        let number = self.surfaces.len();
        let surface = drawer.compositor.as_ref().expect("wl_compositor");
        let surface = surface.create_surface(&qh, ());
        let layers = drawer.layers.as_ref().expect("the layers");
        let output = Some(&drawer.outputs[display]);
        let name = "test".to_owned();
        let layer = layers.get_layer_surface(&surface, output, Layer::Top, name, &qh, number);
        layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
        layer.set_exclusive_zone(-1);
        surface.commit();
        self.surfaces.push(surface);
        self.until("the surface", |drawer| drawer.sizes.contains_key(&number));
        number
    }

    fn buffer(&self, (width, height): (usize, usize), pixels: &[u32]) -> WlBuffer {
        let (file, _) = Anonymous::new(pixels.len() * 4).expect("memory");
        let bytes: Vec<u8> = pixels.iter().flat_map(|p| p.to_le_bytes()).collect();
        let file = File::from(file);
        file.write_all_at(&bytes, 0).expect("write");
        let qh = self.queue.handle();
        let shm = self.drawer.shm.as_ref().expect("wl_shm");
        let pool = shm.create_pool(file.as_fd(), bytes.len() as i32, &qh, ());
        let (width, height) = (width as i32, height as i32);
        pool.create_buffer(0, width, height, width * 4, Format::Argb8888, &qh, ())
    }

    /// Always with new memory: the desktop may still read the old one.
    fn put(&mut self, surface: usize, size: (usize, usize), pixels: &[u32], part: [i32; 4]) {
        let is_first = !self.drawer.entered;
        let opaque: Vec<u32> = pixels.iter().map(|p| p | 0xff00_0000).collect();
        let buffer = self.buffer(size, &opaque);
        let on = &self.surfaces[surface];
        on.attach(Some(&buffer), 0, 0);
        on.damage_buffer(part[0], part[1], part[2], part[3]);
        on.commit();
        self.queue.roundtrip(&mut self.drawer).expect("a desktop");
        // The desktop puts a pointer of its own into the picture. Over a surface it has the one of the surface: none.
        if is_first {
            self.put_pointer(100, 100);
            self.until("the pointer on it", |drawer| drawer.entered);
            // The arrow goes only with the next thing that is drawn.
            self.put(surface, size, pixels, part);
        }
    }

    fn fill(&mut self, surface: usize, colour: u32) {
        let size = self.drawer.sizes[&surface];
        self.put(
            surface,
            size,
            &vec![colour; size.0 * size.1],
            [0, 0, i32::MAX, i32::MAX],
        );
    }

    /// Draws all of the first surface.
    fn draw(&mut self, colour: impl Fn(usize, usize) -> u32) {
        self.size = self.drawer.sizes[&0];
        let (width, height) = self.size;
        let all = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
        self.pixels = all.map(|(x, y)| colour(x, y)).collect();
        let pixels = std::mem::take(&mut self.pixels);
        self.put(0, self.size, &pixels, [0, 0, i32::MAX, i32::MAX]);
        self.pixels = pixels;
    }

    fn draw_part(&mut self, x: usize, y: usize, width: usize, height: usize, colour: u32) {
        for y in y..y + height {
            self.pixels[y * self.size.0 + x..][..width].fill(colour);
        }
        let part = [x as i32, y as i32, width as i32, height as i32];
        let pixels = std::mem::take(&mut self.pixels);
        self.put(0, self.size, &pixels, part);
        self.pixels = pixels;
    }

    /// Over the surfaces it is 16 x 16 and all blue, held at 3, 5. Without this there is none.
    fn show_pointer(&mut self) {
        let own = self.drawer.compositor.as_ref().expect("there");
        let own = own.create_surface(&self.queue.handle(), ());
        let buffer = self.buffer((16, 16), &[0xff00_00ff; 256]);
        own.attach(Some(&buffer), 0, 0);
        own.commit();
        self.drawer.cursor = Some(own);
    }

    fn put_pointer(&mut self, x: u32, y: u32) {
        let (width, height) = (self.size.0 as u32, self.size.1 as u32);
        let mouse = self.mouse.as_ref().expect("made in the beginning");
        mouse.motion_absolute(0, x, y, width, height);
        mouse.frame();
        self.queue.roundtrip(&mut self.drawer).expect("a desktop");
    }

    /// Switches the first display on or off, as a program that saves power does it.
    fn switch(&mut self, mode: Mode) {
        self.switch_one(0, mode);
    }

    fn switch_one(&mut self, display: usize, mode: Mode) {
        self.drawer.mode = None;
        let power = self.drawer.power.as_ref().expect("power");
        let output = &self.drawer.outputs[display];
        let power = power.get_output_power(output, &self.queue.handle(), ());
        power.set_mode(mode);
        // A new sway does it only a moment later.
        self.until("the switch", |drawer| drawer.mode == Some(mode));
        power.destroy();
        self.queue.roundtrip(&mut self.drawer).expect("a desktop");
    }

    fn look(&self) -> Wayland {
        Wayland::with(connect(&self.socket)).expect("a capture")
    }
}

fn connect(socket: &PathBuf) -> Connection {
    let socket = UnixStream::connect(socket).expect("connect");
    Connection::from_socket(socket).expect("a desktop")
}

fn is_readable(wayland: &Wayland, within: Duration) -> bool {
    crate::capture::wait(wayland.as_fd(), None, Some(within))
}

/// What the other computer sees.
struct View {
    coder: Coder,
    decoder: Decoder,
}

impl View {
    fn new() -> Self {
        let (coder, decoder) = (Coder::new(), Decoder::new());
        Self { coder, decoder }
    }

    /// The number of pixels that were said to be new.
    fn step(&mut self, wayland: &mut Wayland) -> usize {
        let (frame, changes) = wayland.grab().expect("a picture");
        let pixels = changes
            .iter()
            .map(|c| usize::from(c.width) * usize::from(c.height))
            .sum();
        let mut offer = self.coder.offer(Instant::now(), frame, changes);
        while let Offer::Later(then) = offer {
            sleep(then.saturating_duration_since(Instant::now()));
            // The same one once more: nobody has asked for another.
            let (frame, changes) = wayland.grab().expect("a picture");
            offer = self.coder.offer(Instant::now(), frame, changes);
        }
        while let Some(part) = self.coder.part(0) {
            let done = self.decoder.take(Instant::now(), part.bytes);
            done.expect("a good part");
        }
        pixels
    }

    /// Waits as the program will, for the descriptor, until the view shows what it should. Gives the most pixels that one
    /// picture said to be new.
    fn until(
        &mut self,
        wayland: &mut Wayland,
        what: &str,
        good: impl Fn(&crate::tiles::Picture) -> bool,
    ) -> usize {
        let end = Instant::now() + ms(10_000);
        let mut most = 0;
        loop {
            wayland.want_picture();
            let news = wayland.news().expect("news");
            if news.picture {
                most = most.max(self.step(wayland));
                continue;
            }
            if self.decoder.picture().is_some_and(&good) {
                return most;
            }
            let left = end.saturating_duration_since(Instant::now());
            let seen = self.decoder.picture().map(|p| {
                let other = p.pixels.iter().filter(|dot| **dot != p.pixels[0]).count();
                (p.width, p.height, p.scale, p.pixels[0], other)
            });
            assert!(!left.is_zero(), "never seen: {what}, but {seen:x?}");
            is_readable(wayland, left.min(news.again.unwrap_or(left)));
        }
    }

    fn shows(&mut self, desk: &Desk, wayland: &mut Wayland, what: &str) -> usize {
        let size = (desk.size.0 as u16, desk.size.1 as u16);
        self.until(wayland, what, |picture| {
            (picture.width, picture.height) == size && picture.pixels == desk.pixels
        })
    }
}

fn version() -> String {
    let mut sway = Command::new("sway");
    let version = sway.arg("--version").output().expect("sway");
    String::from_utf8_lossy(&version.stdout).into_owned()
}

/// Only there the pointer comes beside the picture.
fn is_new_sway() -> bool {
    let version = version();
    let number = version.strip_prefix("sway version 1.");
    number.is_some_and(|rest| {
        let digits = rest.split(|c: char| !c.is_ascii_digit()).next();
        digits.and_then(|n| n.parse().ok()).unwrap_or(0) >= 11
    })
}

/// Does all that a caller does, for so long. Gives how often there was something to do.
fn wakes(wayland: &mut Wayland, view: &mut View, long: Duration) -> (usize, News) {
    let (end, mut wakes) = (Instant::now() + long, 0);
    loop {
        wayland.want_picture();
        let news = wayland.news().expect("it goes on");
        if news.picture {
            view.step(wayland);
        }
        if news.pointer {
            wayland.pointer().expect("pointer");
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return (wakes, news);
        }
        if news.picture || news.pointer {
            continue;
        }
        let wait = left.min(news.again.unwrap_or(left));
        wakes += usize::from(is_readable(wayland, wait) || wait < left);
    }
}

fn lines(x: usize, _: usize) -> u32 {
    if x.is_multiple_of(2) { 0xff_ffff } else { 0 }
}

#[test]
fn every_change_arrives_exactly() {
    if !is_on("every change") {
        return;
    }
    let mut desk = Desk::new(1);
    desk.cover(0);
    desk.draw(lines);
    let mut wayland = desk.look();
    println!(
        "with {}",
        if matches!(wayland.way, Some(Way::Ext(_))) {
            "ext-image-copy-capture"
        } else {
            "wlr-screencopy"
        }
    );
    let mut view = View::new();
    assert_eq!(view.step(&mut wayland), WIDTH * HEIGHT, "all of it is new");
    view.shows(&desk, &mut wayland, "lines");
    for turn in 0..30 {
        desk.draw_part(5 + turn, 7, 3, 9, RED + turn as u32);
        let new = view.shows(&desk, &mut wayland, "a small change");
        // Without this protocol an older labwc always says that all of it is new. The coder compares it anyway.
        let is_exact = matches!(wayland.way, Some(Way::Ext(_)));
        assert!(
            !is_exact || new < WIDTH * HEIGHT / 4,
            "{new} pixels are said to be new"
        );
        desk.draw_part(300, 400, 90, 50, turn as u32);
        view.shows(&desk, &mut wayland, "a larger change");
    }
    desk.draw(|x, y| (x * 7919 + y * 104_729) as u32 & 0xff_ffff);
    view.shows(&desk, &mut wayland, "all of it");
    // Each request is given back, or their numbers would grow for ever.
    let number = number_of_the_next(&wayland);
    assert!(number < 40, "{number}");
}

fn number_of_the_next(wayland: &Wayland) -> u32 {
    match wayland.state.screen.asked.as_ref().expect("the next one") {
        Asked::Ext(frame) => frame.id().protocol_id(),
        Asked::Wlr(frame, _) => frame.id().protocol_id(),
    }
}

/// With a limit: else it would only never end.
#[test]
fn news_comes_back_at_once() {
    if !is_on("nothing new") {
        return;
    }
    let desk = Desk::new(1);
    let conn = connect(&desk.socket);
    let (done, is_done) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut wayland = Wayland::with(conn).expect("a display");
        for _ in 0..100 {
            let _ = wayland.news();
        }
        let _ = done.send(());
    });
    assert!(is_done.recv_timeout(ms(5000)).is_ok(), "it never ends");
}

#[test]
fn at_rest_nothing_comes() {
    if !is_on("at rest") {
        return;
    }
    let mut desk = Desk::new(1);
    desk.cover(0);
    desk.draw(lines);
    let mut wayland = desk.look();
    let mut view = View::new();
    view.shows(&desk, &mut wayland, "lines");
    // What was on its way.
    loop {
        wayland.want_picture();
        let news = wayland.news().expect("news");
        if news.picture {
            view.step(&mut wayland);
        }
        if news.pointer {
            wayland.pointer().expect("pointer");
        }
        if !news.picture && !news.pointer && !is_readable(&wayland, ms(300)) {
            break;
        }
    }
    assert!(!is_readable(&wayland, ms(1500)), "it wakes up for nothing");
    assert_eq!(wayland.news().expect("news"), News::default());

    // Nobody can send a picture now, so nobody asks for one. The next one has everything since then.
    desk.draw_part(1, 1, 5, 5, RED);
    view.shows(&desk, &mut wayland, "a change");
    while wayland.state.screen.asked.is_some() || wayland.state.screen.is_ready {
        desk.draw_part(1, 1, 5, 5, RED + 1);
        assert!(is_readable(&wayland, ms(5000)));
        if wayland.news().expect("news").picture {
            view.step(&mut wayland);
        }
    }
    // The desktop still says that the last request is over.
    wayland.news().expect("news");
    while is_readable(&wayland, ms(200)) {
        assert!(!wayland.news().expect("news").picture);
    }
    for turn in 0..5 {
        desk.draw_part(20 * turn, 100, 5, 5, RED);
        assert!(!wayland.news().expect("news").picture);
        assert!(!is_readable(&wayland, ms(100)), "nobody asked");
    }
    // The same picture once more, without waiting.
    let (_, changes) = wayland.grab().expect("the old one");
    assert_eq!(changes, []);
    view.shows(&desk, &mut wayland, "all changes");
    // While one is asked for, the desktop may write into the memory: then it waits for that one.
    while wayland.news().expect("news").picture {
        view.step(&mut wayland);
        wayland.want_picture();
    }
    assert!(wayland.state.screen.asked.is_some());
    std::thread::scope(|threads| {
        threads.spawn(|| {
            sleep(ms(300));
            desk.draw_part(200, 200, 5, 5, BLUE);
        });
        let start = Instant::now();
        assert!(view.step(&mut wayland) > 0);
        assert!(start.elapsed() > ms(200), "it did not wait");
    });
}

#[test]
fn the_pointer_is_beside_the_picture_or_in_it() {
    if !is_on("the pointer") {
        return;
    }
    let mut desk = Desk::new(1);
    desk.show_pointer();
    desk.cover(0);
    desk.draw(|_, _| 0);
    let mut wayland = desk.look();
    let mut view = View::new();
    desk.put_pointer(150, 90);
    let blue = |picture: &crate::tiles::Picture| {
        let blue = picture
            .pixels
            .iter()
            .enumerate()
            .filter(|(_, p)| **p == BLUE);
        let first = blue.clone().next().map(|(at, _)| (at % WIDTH, at / WIDTH));
        (blue.count(), first)
    };
    let is_beside = matches!(wayland.way, Some(Way::Ext(_))) && wayland.is_beside;
    assert_eq!(is_beside, is_new_sway());
    if !is_beside {
        view.until(&mut wayland, "the pointer", |p| {
            blue(p) == (256, Some((147, 85)))
        });
        desk.put_pointer(30, 40);
        view.until(&mut wayland, "it moves", |p| {
            blue(p) == (256, Some((27, 35)))
        });
        let none = wayland.pointer().expect("pointer");
        assert_eq!((none.place, none.shape), (None, None));
        return;
    }
    let (mut place, mut shape) = (None, None);
    let wait =
        |wayland: &mut Wayland, place: &mut Option<(u16, u16)>, shape: &mut Option<Shape>, want| {
            let end = Instant::now() + ms(10_000);
            while (*place, shape.as_ref().map(|s| (s.width, s.hot_x, s.hot_y))) != want {
                if wayland.news().expect("news").pointer {
                    let new = wayland.pointer().expect("pointer");
                    *place = new.place;
                    if new.shape.is_some() {
                        *shape = new.shape;
                    }
                    continue;
                }
                let left = end.saturating_duration_since(Instant::now());
                assert!(
                    is_readable(wayland, left),
                    "{place:?} {shape:?} and not {want:?}"
                );
            }
        };
    let ours = Some((16, 3, 5));
    wait(
        &mut wayland,
        &mut place,
        &mut shape,
        (Some((150, 90)), ours),
    );
    assert!(
        shape
            .as_ref()
            .is_some_and(|s| s.pixels == [0xff00_00ff; 256])
    );
    // It looks the same, so the picture of it does not come again.
    shape = None;
    for x in [30, 31, 600] {
        desk.put_pointer(x, 40);
        let place_only = (Some((x as u16, 40)), None);
        wait(&mut wayland, &mut place, &mut shape, place_only);
    }
    view.until(&mut wayland, "a picture without it", |p| {
        p.pixels == desk.pixels
    });
}

#[test]
fn only_the_first_display_is_shown() {
    if !is_on("the first display") {
        return;
    }
    for (main, other) in [(0, 1), (1, 0)] {
        let mut desk = Desk::new(2);
        let (first, second) = (desk.name(main), desk.name(other));
        desk.display(&second, &["--pos", "3000,0"]);
        desk.display(&first, &["--pos", "0,0"]);
        desk.display(&second, &["--pos", "640,0"]);
        for (display, colour) in [(main, RED), (other, BLUE)] {
            let surface = desk.cover(display);
            desk.fill(surface, colour);
        }
        let mut wayland = desk.look();
        let mut view = View::new();
        view.until(&mut wayland, "the main display", |p| {
            p.pixels == vec![RED; WIDTH * HEIGHT]
        });
        // The other one goes, and that is nothing to us.
        desk.display(&second, &["--off"]);
        sleep(ms(200));
        for _ in 0..2 {
            wayland.want_picture();
            wayland.news().expect("still there");
        }
    }
}

/// All of it in one colour, and as large as this. There may be a pointer on it, and with another scale the desktop mixes
/// something into its edges.
fn is_all(size: (u16, u16, u16), colour: u32) -> impl Fn(&crate::tiles::Picture) -> bool {
    move |p| {
        let mut rows = p.pixels.chunks(p.width.into()).skip(2);
        let rows = rows.by_ref().take(usize::from(p.height).saturating_sub(4));
        let inside = rows.flat_map(|row| &row[2..row.len() - 2]);
        let other = inside.filter(|dot| **dot != colour).count();
        (p.width, p.height, p.scale) == size && other < 1000
    }
}

#[test]
fn each_display_can_be_chosen_and_those_that_cannot_be_shown_are_passed_over() {
    const GREEN: u32 = 0xff00;
    const PLAIN: (u16, u16, u16) = (640, 480, 120);
    const LARGE: (u16, u16, u16) = (800, 600, 150);
    if !is_on("a chosen display") {
        return;
    }
    let mut desk = Desk::new(4);
    let names = [0, 1, 2, 3].map(|n| desk.name(n));
    // The first one of the desktop is in the middle, larger and with another scale. The third is higher, but further to the
    // right. The last one is turned.
    for (n, words) in [
        (0, "--pos 9000,0"),
        (1, "--pos 0,0"),
        (0, "--pos 640,480 --custom-mode 800x600 --scale 1.25"),
        (3, "--pos 700,0"),
        (2, "--pos 2000,0 --transform 90"),
    ] {
        desk.display(&names[n], &words.split(' ').collect::<Vec<_>>());
    }
    desk.show_pointer();
    for (display, colour) in [(1, RED), (0, BLUE), (3, GREEN), (2, 0)] {
        let surface = desk.cover(display);
        desk.fill(surface, colour);
    }
    let (mut wayland, mut view) = (desk.look(), View::new());
    view.until(&mut wayland, "the first", is_all(PLAIN, RED));
    assert_eq!(wayland.screens(), (1, 3), "the turned one is not offered");

    assert_eq!(wayland.choose(2), Ok(true));
    view.until(&mut wayland, "the second", is_all(LARGE, BLUE));
    assert_eq!(wayland.screens(), (2, 3));
    desk.fill(1, BLUE + 1);
    view.until(&mut wayland, "what is new there", is_all(LARGE, BLUE + 1));
    for nothing in [0, 2, 4, u8::MAX] {
        assert_eq!(wayland.choose(nothing), Ok(false));
        assert_eq!(wayland.screens(), (2, 3));
    }
    assert_eq!(wayland.choose(3), Ok(true));
    view.until(&mut wayland, "the third", is_all(PLAIN, GREEN));
    // All displays together are 2480 x 960.
    desk.put_pointer(255, 120);
    for (chosen, there) in [(1, None), (3, Some((288, 240)))] {
        assert_eq!(wayland.choose(chosen), Ok(true));
        assert!(wayland.news().expect("news").pointer);
        wakes(&mut wayland, &mut view, ms(500));
        let there = there.filter(|_| is_new_sway());
        assert_eq!(wayland.pointer().expect("pointer").place, there);
    }
    // At rest it is as before.
    let (count, news) = wakes(&mut wayland, &mut view, ms(1000));
    assert_eq!((count, news), (0, News::default()));
    // Whatever belonged to the one before is given back, or the numbers would grow for ever.
    for _ in 0..10 {
        for (chosen, size, colour) in [(1, PLAIN, RED), (2, LARGE, BLUE + 1), (3, PLAIN, GREEN)] {
            assert_eq!(wayland.choose(chosen), Ok(true));
            view.until(&mut wayland, "each one", is_all(size, colour));
        }
    }
    let number = number_of_the_next(&wayland);
    assert!(number < 60, "{number}");

    // One is gone, and then the other is turned and gone.
    desk.display(&names[0], &["--off"]);
    assert_eq!(wayland.choose(1), Ok(true));
    view.until(&mut wayland, "the first", is_all(PLAIN, RED));
    assert_eq!(wayland.choose(2), Ok(true));
    assert_eq!(wayland.screens(), (3, 3), "as many as at the beginning");
    view.until(&mut wayland, "the next one", is_all(PLAIN, GREEN));
    // Hyprland tells nobody when a display is turned.
    let turned: &[_] = if version().starts_with("Hyprland") {
        &["--off"]
    } else {
        &["--transform", "90"]
    };
    for words in [turned, &["--off"]] {
        desk.display(&names[1], words);
        assert_eq!(wayland.choose(1), Ok(true), "the old one begins anew");
        assert_eq!(wayland.screens(), (3, 3));
        view.step(&mut wayland);
    }
    desk.fill(2, GREEN + 1);
    view.until(&mut wayland, "it goes on", is_all(PLAIN, GREEN + 1));
    desk.display(&names[3], &["--off"]);
    let end = Instant::now() + ms(10_000);
    let over = loop {
        match wayland.news() {
            Err(over) => break over,
            Ok(_) => assert!(Instant::now() < end, "it goes on"),
        }
    };
    assert_eq!(over, End::Gone);
}

#[test]
fn two_displays_at_the_same_place_are_one() {
    if !is_on("two at one place") {
        return;
    }
    let desk = Desk::new(2);
    for display in [0, 1] {
        desk.display(&desk.name(display), &["--pos", "0,0"]);
    }
    assert_eq!(desk.look().screens(), (1, 1));
    desk.display(&desk.name(1), &["--pos", "640,0"]);
    assert_eq!(desk.look().screens(), (1, 2));
}

/// A wish, or the picture before it that is drawn now: nothing moves here that could tell of it.
#[test]
fn a_ring_wakes_a_desktop_that_stands_still() {
    if !is_on("a ring") {
        return;
    }
    let mut desk = Desk::new(2);
    desk.display(&desk.name(1), &["--pos", "3000,0"]);
    desk.display(&desk.name(0), &["--pos", "0,0"]);
    desk.cover(0);
    desk.fill(0, RED);
    let mut source = Real::of(Screen::Wayland(desk.look()));
    let end = Instant::now() + ms(10_000);
    while let Some(new) = source.wait(Some(ms(500))).expect("it goes on") {
        match new {
            New::Picture => drop(source.grab().expect("a picture")),
            _ => drop(source.pointer().expect("pointer")),
        }
        assert!(Instant::now() < end, "it never stands still");
    }
    let bell = source.bell().expect("there is a choice");
    std::thread::scope(|threads| {
        threads.spawn(move || {
            sleep(ms(300));
            bell();
        });
        let (begin, new) = (Instant::now(), source.wait(Some(ms(10_000))));
        assert!(matches!(new, Ok(Some(New::Wish))));
        let took = begin.elapsed();
        assert!(took > ms(200) && took < ms(2000), "{took:?}");
    });
    // It has rung only once.
    assert!(matches!(source.wait(Some(ms(300))), Ok(None)));
}

/// As the program does it, with what it tells the view.
#[test]
fn from_a_dark_display_to_another_dark_one_and_back() {
    if !is_on("from dark to dark") {
        return;
    }
    // Whether another program has the switches, so that nobody tells us.
    for is_taken in [false, true] {
        let mut desk = Desk::new(3);
        for (display, place) in [
            (1, "3000,0"),
            (2, "4000,0"),
            (0, "0,0"),
            (1, "640,0"),
            (2, "1280,0"),
        ] {
            desk.display(&desk.name(display), &["--pos", place]);
        }
        for (display, colour) in [(0, RED), (1, BLUE), (2, BLUE)] {
            let surface = desk.cover(display);
            desk.fill(surface, colour);
        }
        if is_taken {
            // Somebody has looked at them before, so the desktop knows their size.
            let (mut early, mut view) = (desk.look(), View::new());
            for display in [2, 3] {
                assert_eq!(early.choose(display), Ok(true));
                view.until(&mut early, "the light one", is_all((640, 480, 120), BLUE));
            }
        }
        desk.switch_one(1, Mode::Off);
        desk.switch_one(2, Mode::Off);
        let taken = is_taken.then(|| {
            let power = desk.drawer.power.as_ref().expect("power");
            [1, 2]
                .map(|n| power.get_output_power(&desk.drawer.outputs[n], &desk.queue.handle(), ()))
        });
        desk.queue.roundtrip(&mut desk.drawer).expect("a desktop");
        let mut source = Real::of(Screen::Wayland(desk.look()));
        // `None`: a picture. Meanwhile somebody draws, or looks at the clock.
        let next = |source: &mut dyn Source, draws: &mut dyn FnMut()| loop {
            match source.wait(Some(ms(300))).expect("it goes on") {
                Some(New::ScreenOff(is)) => break Some(is),
                Some(New::Picture) => {
                    source.grab().expect("a picture");
                    break None;
                }
                Some(New::Pointer) => drop(source.pointer().expect("pointer")),
                Some(New::Wish) | None => draws(),
            }
        };
        let end = Instant::now() + ms(20_000);
        let mut nobody = || assert!(Instant::now() < end, "nothing comes");
        assert_eq!(next(&mut *source, &mut nobody), None);
        for (chosen, is_dark) in [(2, true), (3, true), (2, true), (1, false)] {
            assert_eq!(source.choose(chosen), Ok(true));
            assert_eq!(source.screens(), (chosen, 3));
            assert_eq!(next(&mut *source, &mut nobody), Some(is_dark), "{chosen}");
        }
        assert_eq!(next(&mut *source, &mut nobody), None);
        assert_eq!(source.choose(3), Ok(true));
        assert_eq!(next(&mut *source, &mut nobody), Some(true));
        for power in taken.into_iter().flatten() {
            power.destroy();
        }
        desk.switch_one(2, Mode::On);
        // Asked again after a while, a sway without a screen gives a picture only when something is drawn after that.
        let mut turn = 0;
        let mut draws = || {
            assert!(turn < 60, "nothing comes");
            turn += 1;
            desk.fill(2, turn);
        };
        assert_eq!(next(&mut *source, &mut draws), Some(false));
        assert_eq!(next(&mut *source, &mut draws), None);
    }
}

#[test]
fn a_pointer_on_another_display_is_none_and_costs_nothing() {
    if !is_on("a pointer on another display") {
        return;
    }
    let mut desk = Desk::new(2);
    desk.display(&desk.name(1), &["--pos", "3000,0"]);
    desk.display(&desk.name(0), &["--pos", "0,0"]);
    desk.display(&desk.name(1), &["--pos", "640,0"]);
    desk.show_pointer();
    // On the other display there is only the desktop, with a pointer that looks different.
    desk.cover(0);
    desk.fill(0, RED);
    let mut wayland = desk.look();
    let mut view = View::new();
    // Both displays are as wide as 640 here, so it is on the first, on the second, and on the first again.
    for (x, there) in [(100, Some((200, 90))), (400, None), (110, Some((220, 90)))] {
        desk.put_pointer(x, 90);
        wakes(&mut wayland, &mut view, ms(500));
        let there = there.filter(|_| is_new_sway());
        assert_eq!(wayland.pointer().expect("pointer").place, there);
        let (count, _) = wakes(&mut wayland, &mut view, ms(1000));
        assert!(count <= 3, "{count} wakes with the pointer at {x}");
        // Nobody asks for its look while it is not there.
        let refusals = wayland.state.pointer.refusals;
        assert!(refusals <= 1, "{refusals} refusals with the pointer at {x}");
    }
}

#[test]
fn another_size_and_scale_are_shown_and_no_display_is_the_end() {
    if !is_on("another size") {
        return;
    }
    let mut desk = Desk::new(1);
    let name = desk.name(0);
    desk.cover(0);
    desk.draw(lines);
    let mut wayland = desk.look();
    let mut view = View::new();
    view.shows(&desk, &mut wayland, "lines");
    for (width, height) in [(320, 200), (801, 603), (64, 480)] {
        desk.display(&name, &["--custom-mode", &format!("{width}x{height}")]);
        desk.until("the new size", |drawer| drawer.sizes[&0] == (width, height));
        desk.draw(|x, y| lines(x, y) ^ width as u32);
        view.shows(&desk, &mut wayland, "the new size");
        assert_eq!(view.decoder.picture().map(|p| p.scale), Some(120));
    }
    desk.display(&name, &["--custom-mode", "600x300", "--scale", "1.5"]);
    view.until(&mut wayland, "the new scale", |p| {
        (p.width, p.height, p.scale) == (600, 300, 180)
    });

    let end = |wayland: &mut Wayland| {
        let end = Instant::now() + ms(10_000);
        loop {
            wayland.want_picture();
            match wayland.news() {
                Err(over) => return over,
                Ok(news) if news.picture => drop(wayland.grab().expect("a picture")),
                Ok(_) => {
                    let left = end.saturating_duration_since(Instant::now());
                    assert!(is_readable(wayland, left), "it goes on");
                }
            }
        }
    };
    let mut large = desk.look();
    desk.display(&name, &["--custom-mode", "8200x16", "--scale", "1"]);
    let over = end(&mut large);
    assert!(
        matches!(&over, End::Broken(why) if why.contains("a display of 8200 x 16")),
        "{over:?}"
    );
    desk.display(&name, &["--custom-mode", "600x300"]);
    let mut other = desk.look();
    desk.display(&name, &["--transform", "90"]);
    let over = end(&mut other);
    assert!(
        matches!(&over, End::Broken(why) if why.contains("turned")),
        "{over:?}"
    );
    let refused = Wayland::with(connect(&desk.socket)).err();
    assert_eq!(refused.as_deref(), Some("a display that is turned"));
    desk.display(&name, &["--transform", "normal"]);
    let mut wayland = desk.look();
    desk.display(&name, &["--off"]);
    let over = end(&mut wayland);
    assert!(matches!(over, End::Gone), "{over:?}");
}

#[test]
fn a_display_that_sleeps_costs_nothing_and_comes_back() {
    if !is_on("a display that sleeps") {
        return;
    }
    let mut desk = Desk::new(1);
    desk.cover(0);
    desk.draw(lines);
    let mut wayland = desk.look();
    let mut view = View::new();
    view.shows(&desk, &mut wayland, "lines");
    // It works although somebody looks: the desktop lets only one program at a time do this.
    desk.switch(Mode::Off);
    // The older protocol refuses, with the newer one nothing comes at all.
    let is_old = matches!(wayland.way, Some(Way::Wlr(_)));
    let (_, news) = wakes(&mut wayland, &mut view, ms(500));
    assert_eq!((news.is_dark, news.again.is_some()), (is_old, is_old));
    desk.draw_part(10, 10, 50, 50, RED);
    let (count, _) = wakes(&mut wayland, &mut view, ms(4000));
    println!("{count} wakes in 4 s");
    assert!(count <= if is_old { 12 } else { 0 });
    // Somebody who comes now is told, and does not have to wait until it wakes up.
    let (mut late, mut other) = (desk.look(), View::new());
    let (_, news) = wakes(&mut late, &mut other, ms(500));
    assert!(news.is_dark && !news.picture);

    desk.switch(Mode::On);
    // Also before somebody draws.
    let (_, news) = wakes(&mut wayland, &mut view, ms(2500));
    assert!(!news.is_dark);
    let (_, news) = wakes(&mut late, &mut other, ms(500));
    assert!(!news.is_dark);
    desk.put_pointer(200, 200);
    desk.draw_part(100, 10, 50, 50, BLUE);
    view.shows(&desk, &mut wayland, "all that is new since then");
    other.shows(&desk, &mut late, "the same for the one who came later");
}

/// Nobody has looked before: then the newer protocol knows no size. Also if another program has the switch, so that nobody
/// tells us.
#[test]
fn a_display_that_is_dark_from_the_beginning_is_shown_later() {
    if !is_on("dark from the beginning") {
        return;
    }
    for is_taken in [false, true] {
        let mut desk = Desk::new(1);
        desk.cover(0);
        desk.draw(lines);
        desk.switch(Mode::Off);
        let taken = is_taken.then(|| {
            let power = desk.drawer.power.as_ref().expect("power");
            power.get_output_power(&desk.drawer.outputs[0], &desk.queue.handle(), ())
        });
        desk.queue.roundtrip(&mut desk.drawer).expect("a desktop");
        let (mut wayland, mut view) = (desk.look(), View::new());
        let (_, news) = wakes(&mut wayland, &mut view, ms(500));
        assert!(news.is_dark && !news.picture);
        if let Some(power) = taken {
            power.destroy();
        }
        desk.switch(Mode::On);
        let (_, news) = wakes(&mut wayland, &mut view, ms(2500));
        assert!(!news.is_dark);
        desk.draw_part(10, 10, 50, 50, RED);
        view.shows(&desk, &mut wayland, "all of it");
    }
}

#[test]
fn only_many_refusals_in_a_row_mean_dark() {
    let mut stream = Stream::default();
    for _ in 0..3 {
        for _ in 1..REFUSALS {
            stream.refused();
        }
        assert!(!stream.is_dark && stream.may_ask());
        stream.got();
    }
    for _ in 0..REFUSALS {
        stream.refused();
    }
    assert!(stream.is_dark && !stream.may_ask());
    stream.got();
    assert!(!stream.is_dark && stream.may_ask());
}

#[test]
fn a_desktop_that_ends_is_an_answer() {
    if !is_on("the desktop ends") {
        return;
    }
    let mut desk = Desk::new(1);
    let mut wayland = desk.look();
    desk.desktop.0.kill().expect("kill");
    let _ = desk.desktop.0.wait();
    let end = Instant::now() + ms(5000);
    let over = loop {
        wayland.want_picture();
        match wayland.news() {
            Err(over) => break over,
            Ok(_) => assert!(Instant::now() < end),
        }
    };
    assert_eq!(over, End::Gone);
    assert_eq!(Screen::Wayland(wayland).heed(), Err(End::Gone));
}

/// The desktop itself covers everything, also when the lock screen dies. With `DESKWEAVE_TEST_LOCKER` another one is tried,
/// but not that: an old one only lies on top of everything, and without it all is open for everybody.
#[test]
fn nothing_behind_a_lock_screen_is_seen() {
    const SECRET: u32 = 0x12_ab_ef;
    if !is_on("the lock screen") {
        return;
    }
    let named = std::env::var("DESKWEAVE_TEST_LOCKER").ok();
    let phases = if named.is_some() { 1 } else { 2 };
    let locker = named.unwrap_or("exec swaylock -c 202020".into());
    let mut desk = Desk::new(1);
    desk.cover(0);
    desk.draw(|_, _| SECRET);
    let mut wayland = desk.look();
    let mut view = View::new();
    let secret = |view: &View| {
        let picture = view.decoder.picture().expect("a picture");
        picture.pixels.iter().filter(|p| **p == SECRET).count()
    };
    view.until(&mut wayland, "the secret", |p| p.pixels.contains(&SECRET));
    let mut program = Command::new("sh")
        .args(["-c", &locker])
        .env("WAYLAND_DISPLAY", &desk.socket)
        .env("XDG_RUNTIME_DIR", &desk.dir)
        .env("GDK_BACKEND", "wayland")
        .env("GSK_RENDERER", "cairo")
        .spawn()
        .map(Program)
        .expect("sh");
    let start = Instant::now();
    view.until(&mut wayland, "the lock screen", |p| {
        !p.pixels.contains(&SECRET)
    });
    println!("locked {:?} after the start of {locker}", start.elapsed());
    let (mut looked, mut turn) = (0, 0);
    for died in [false, true].into_iter().take(phases) {
        if died {
            let ended = program.0.try_wait().expect("asked");
            assert!(ended.is_none(), "it was not there any more: {ended:?}");
            program.0.kill().expect("kill");
            let _ = program.0.wait();
        }
        let end = Instant::now() + ms(2500);
        while Instant::now() < end {
            // What is behind it goes on drawing, and the pointer moves.
            turn += 1;
            desk.draw_part(turn % 600, 100, 20, 20, SECRET);
            desk.put_pointer(100 + turn as u32 % 50, 100);
            wayland.want_picture();
            if wayland.news().expect("news").picture {
                view.step(&mut wayland);
                looked += 1;
            }
            assert_eq!(secret(&view), 0, "what is behind it was seen, died: {died}");
            sleep(ms(20));
        }
        // All of it once more, for somebody who comes now.
        let mut other = desk.look();
        let mut view = View::new();
        view.step(&mut other);
        assert_eq!(secret(&view), 0, "what is behind it was seen, died: {died}");
    }
    let ended = program.0.try_wait().expect("asked");
    println!("{looked} new pictures, and nothing behind it. {locker} ended: {ended:?}");
}

#[test]
fn the_scale_is_what_programs_see() {
    assert_eq!(scale(1920, 1920, 1), 120);
    assert_eq!(scale(1920, 1280, 2), 180);
    assert_eq!(scale(1366, 1093, 2), 150);
    assert_eq!(scale(3840, 0, 2), 240);
    assert_eq!((scale(8192, 1, 1), scale(1, i32::MAX, 0)), (1200, 1));
}

#[test]
fn rows_that_cannot_be_are_refused() {
    let kind = |width, stride| {
        let stream = Stream {
            size: (width, 10),
            stride,
            format: Some(Format::Xbgr8888),
            ..Default::default()
        };
        stream.kind().is_some()
    };
    assert!(kind(100, 400) && kind(100, 512) && kind(8192, 32768));
    assert!(!kind(100, 399) && !kind(100, 0) && !kind(100, 32769) && !kind(u32::MAX, u32::MAX));
}

#[test]
fn colours_the_other_way_round_come_right() {
    let from: Vec<u8> = (0..4 * 3 * 4).collect();
    let mut to = vec![0; from.len()];
    let part = Rect {
        x: 1,
        y: 1,
        width: 1,
        height: 2,
    };
    swap(part, 12, &from, &mut to);
    let mut good = vec![0; from.len()];
    good[16..20].copy_from_slice(&[18, 17, 16, 19]);
    good[28..32].copy_from_slice(&[30, 29, 28, 31]);
    assert_eq!(to, good);
}

impl Dispatch<WlRegistry, ()> for Drawer {
    fn event(
        drawer: &mut Self,
        registry: &WlRegistry,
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
            "wl_compositor" => drawer.compositor = Some(registry.bind(name, 4, qh, ())),
            "wl_shm" => drawer.shm = Some(registry.bind(name, 1, qh, ())),
            "wl_seat" => drawer.seat = Some(registry.bind(name, 1, qh, ())),
            "zwlr_layer_shell_v1" => drawer.layers = Some(registry.bind(name, 1, qh, ())),
            "zwlr_output_power_manager_v1" => {
                drawer.power = Some(registry.bind(name, 1, qh, ()));
            }
            "zwlr_virtual_pointer_manager_v1" => {
                drawer.mice = Some(registry.bind(name, 1, qh, ()));
            }
            "wl_output" => {
                let number = drawer.outputs.len();
                let output = registry.bind(name, version.min(4), qh, number);
                drawer.outputs.push(output);
            }
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, usize> for Drawer {
    fn event(
        drawer: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        number: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event {
            drawer.names.insert(*number, name);
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, usize> for Drawer {
    fn event(
        drawer: &mut Self,
        layer: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        number: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_layer_surface_v1::Event::Configure {
            serial,
            width,
            height,
        } = event
        {
            layer.ack_configure(serial);
            drawer
                .sizes
                .insert(*number, (width as usize, height as usize));
        }
    }
}

impl Dispatch<ZwlrOutputPowerV1, ()> for Drawer {
    fn event(
        drawer: &mut Self,
        _: &ZwlrOutputPowerV1,
        event: zwlr_output_power_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_output_power_v1::Event::Mode { mode } = event {
            drawer.mode = mode.into_result().ok();
        }
    }
}

impl Dispatch<WlPointer, ()> for Drawer {
    fn event(
        drawer: &mut Self,
        pointer: &WlPointer,
        event: wl_pointer::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_pointer::Event::Enter { serial, .. } = event {
            pointer.set_cursor(serial, drawer.cursor.as_ref(), 3, 5);
            drawer.entered = true;
        }
    }
}

delegate_noop!(Drawer: ignore WlShm);
delegate_noop!(Drawer: ignore WlSeat);
delegate_noop!(Drawer: ignore WlBuffer);
delegate_noop!(Drawer: ignore WlSurface);
delegate_noop!(Drawer: WlShmPool);
delegate_noop!(Drawer: WlCompositor);
delegate_noop!(Drawer: ZwlrLayerShellV1);
delegate_noop!(Drawer: ZwlrVirtualPointerManagerV1);
delegate_noop!(Drawer: ZwlrVirtualPointerV1);
delegate_noop!(Drawer: ZwlrOutputPowerManagerV1);
