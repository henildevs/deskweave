// SPDX-License-Identifier: GPL-3.0-only

//! Each test has a display of its own, an Xvfb that nobody sees. They run with `DESKWEAVE_TEST_SCREEN=x11`.

use std::io::{BufRead as _, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use x11rb::protocol::randr::{ModeFlag, ModeInfo, Rotation};
use x11rb::protocol::xproto::{
    AtomEnum, CreateGCAux, CreateWindowAux, GrabMode, GrabStatus, MOTION_NOTIFY_EVENT, WindowClass,
};
use x11rb::protocol::xtest;
use x11rb::wrapper::ConnectionExt as _;

use super::*;
use crate::capture::Screen;
use crate::tiles::{Coder, Decoder, Offer};

const WIDTH: u16 = 640;
const HEIGHT: u16 = 480;
const RED: u32 = 0xff_0000;
const NOTHING: News = News {
    picture: false,
    pointer: false,
    is_dark: false,
    again: None,
};

fn is_on(test: &str) -> bool {
    let is = std::env::var("DESKWEAVE_TEST_SCREEN").as_deref() == Ok("x11");
    if !is {
        println!("{test}: skipped (requires DESKWEAVE_TEST_SCREEN=x11)");
    }
    is
}

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

/// A display, and a program on it that draws.
struct Desk {
    server: Child,
    display: String,
    conn: RustConnection,
    root: Window,
    pen: u32,
}

impl Drop for Desk {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

impl Desk {
    fn new(more: &[&str]) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        for _ in 0..20 {
            // Far from the displays that people use.
            let number = 400 + std::process::id() % 100 + NEXT.fetch_add(1, Ordering::Relaxed);
            let display = format!(":{number}");
            let size = format!("{WIDTH}x{HEIGHT}x24");
            // It ends with the test, however that ends.
            let mut server = Command::new("setpriv")
                .args(["--pdeathsig", "KILL", "Xvfb", &display])
                .args(["-displayfd", "1", "-screen", "0", &size, "-noreset"])
                .args(more)
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .expect("start Xvfb");
            let mut line = String::new();
            let stdout = server.stdout.take().expect("stdout");
            let _ = BufReader::new(stdout).read_line(&mut line);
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
        let (conn, _) = RustConnection::connect(Some(&display)).expect("connect");
        let root = conn.setup().roots[0].root;
        let pen = conn.generate_id().expect("id");
        conn.create_gc(pen, root, &CreateGCAux::new()).expect("pen");
        Self {
            server,
            display,
            conn,
            root,
            pen,
        }
    }

    fn look(&self) -> X11 {
        look(&self.display).expect("a capture")
    }

    fn fill(&self, on: Window, colour: u32, x: i16, y: i16, width: u16, height: u16) {
        let aux = x11rb::protocol::xproto::ChangeGCAux::new().foreground(colour);
        self.conn.change_gc(self.pen, &aux).expect("colour");
        let area = Rectangle {
            x,
            y,
            width,
            height,
        };
        self.conn
            .poly_fill_rectangle(on, self.pen, &[area])
            .expect("draw");
        self.conn.sync().expect("sync");
    }

    /// Every second column is white.
    fn draw_lines(&self) {
        for x in (0..WIDTH as i16).step_by(2) {
            self.fill(self.root, 0xff_ffff, x, 0, 1, HEIGHT);
        }
    }

    fn window(&self, colour: u32, x: i16, y: i16, width: u16, height: u16) -> Window {
        let window = self.conn.generate_id().expect("id");
        let aux = CreateWindowAux::new()
            .background_pixel(colour)
            .override_redirect(1);
        let class = WindowClass::INPUT_OUTPUT;
        self.conn
            .create_window(0, window, self.root, x, y, width, height, 0, class, 0, &aux)
            .expect("window");
        self.conn.map_window(window).expect("map");
        self.conn.sync().expect("sync");
        window
    }

    /// A pointer of 16 x 16, all blue.
    fn cursor(&self, hot_x: u16, hot_y: u16) -> u32 {
        let id = || self.conn.generate_id().expect("id");
        let (shape, cursor, pen) = (id(), id(), id());
        let (conn, blue) = (&self.conn, u16::MAX);
        conn.create_pixmap(1, shape, self.root, 16, 16)
            .expect("shape");
        let aux = CreateGCAux::new().foreground(1);
        conn.create_gc(pen, shape, &aux).expect("pen");
        let (x, y, width, height) = (0, 0, 16, 16);
        let all = Rectangle {
            x,
            y,
            width,
            height,
        };
        conn.poly_fill_rectangle(shape, pen, &[all]).expect("draw");
        conn.create_cursor(cursor, shape, shape, 0, 0, blue, 0, 0, 0, hot_x, hot_y)
            .expect("cursor");
        cursor
    }

    fn set_cursor(&self, window: Window, cursor: u32) {
        let aux = ChangeWindowAttributesAux::new().cursor(cursor);
        self.conn
            .change_window_attributes(window, &aux)
            .expect("set");
        self.conn.sync().expect("sync");
    }

    fn put_pointer(&self, x: i16, y: i16) {
        xtest::fake_input(&self.conn, MOTION_NOTIFY_EVENT, 0, 0, self.root, x, y, 0).expect("move");
        self.conn.sync().expect("sync");
    }

    /// What another program sees, asked for in the simplest way.
    fn truth(&self, area: Rectangle) -> Vec<u8> {
        let (format, all) = (ImageFormat::Z_PIXMAP, EVERY_PLANE);
        self.conn
            .get_image(
                format,
                self.root,
                area.x,
                area.y,
                area.width,
                area.height,
                all,
            )
            .expect("ask")
            .reply()
            .expect("picture")
            .data
    }

    fn monitor(&self, name: &str, primary: bool, area: Rectangle, outputs: Vec<u32>) {
        let atom = self.conn.intern_atom(false, name.as_bytes());
        let name = atom.expect("ask").reply().expect("atom").atom;
        // It is not there the first time.
        let old = randr::delete_monitor(&self.conn, self.root, name);
        let _ = old.expect("ask").check();
        let monitor = randr::MonitorInfo {
            name,
            primary,
            automatic: false,
            x: area.x,
            y: area.y,
            width: area.width,
            height: area.height,
            width_in_millimeters: 100,
            height_in_millimeters: 100,
            outputs,
        };
        randr::set_monitor(&self.conn, self.root, monitor)
            .expect("ask")
            .check()
            .expect("monitor");
    }

    fn no_monitor(&self, name: &str) {
        let atom = self.conn.intern_atom(false, name.as_bytes());
        let name = atom.expect("ask").reply().expect("atom").atom;
        let gone = randr::delete_monitor(&self.conn, self.root, name);
        gone.expect("ask").check().expect("it was there");
    }

    /// Another mode for the only display, or none.
    fn set_mode(&self, size: Option<(u16, u16)>) {
        let conn = &self.conn;
        let now = conn.randr_get_screen_resources(self.root).expect("ask");
        let now = now.reply().expect("displays");
        let (crtc, output) = (now.crtcs[0], now.outputs[0]);
        let time = x11rb::CURRENT_TIME;
        let set = |mode, outputs: &[u32]| {
            conn.randr_set_crtc_config(crtc, time, time, 0, 0, mode, Rotation::ROTATE0, outputs)
                .expect("ask")
                .reply()
                .expect("mode");
        };
        // As the program xrandr does it: nobody sees what is in between.
        conn.grab_server().expect("alone");
        set(0, &[]);
        if let Some((width, height)) = size {
            let name = format!("{width}x{height}");
            let mode = ModeInfo {
                id: 0,
                width,
                height,
                dot_clock: 1000,
                hsync_start: 0,
                hsync_end: 0,
                htotal: width,
                hskew: 0,
                vsync_start: 0,
                vsync_end: 0,
                vtotal: height,
                name_len: name.len() as u16,
                mode_flags: ModeFlag::default(),
            };
            let mode = conn.randr_create_mode(self.root, mode, name.as_bytes());
            let mode = mode.expect("ask").reply().expect("new mode").mode;
            conn.randr_add_output_mode(output, mode)
                .expect("ask")
                .check()
                .expect("mode of the display");
            conn.randr_set_screen_size(self.root, width, height, 100, 100)
                .expect("ask")
                .check()
                .expect("size");
            set(mode, &[output]);
        }
        conn.ungrab_server().expect("not alone");
        conn.sync().expect("sync");
    }
}

fn look(display: &str) -> Result<X11, String> {
    let (conn, screen) = RustConnection::connect(Some(display)).map_err(|e| e.to_string())?;
    X11::with(conn, screen)
}

fn is_readable(x11: &X11, within: Duration) -> bool {
    crate::capture::wait(x11.as_fd(), None, Some(within))
}

/// Waits as the program will: for the descriptor, and never by asking again and again.
fn wait(x11: &mut X11, what: &str, enough: impl Fn(News) -> bool) {
    let end = Instant::now() + ms(5000);
    while !enough(x11.news().expect("news")) {
        let left = end.saturating_duration_since(Instant::now());
        assert!(is_readable(x11, left), "nothing came: {what}");
    }
}

fn colours(bytes: &[u8]) -> Vec<u32> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| u32::from_le_bytes([p[0], p[1], p[2], 0]))
        .collect()
}

/// Fetches, sends it through the tiles, and compares it with what another program sees.
struct Both {
    coder: Coder,
    decoder: Decoder,
}

impl Both {
    fn new() -> Self {
        let (coder, decoder) = (Coder::new(), Decoder::new());
        Self { coder, decoder }
    }

    fn send(&mut self, x11: &mut X11) -> Vec<Rect> {
        let (frame, changes) = x11.grab().expect("a picture");
        let changes = changes.to_vec();
        let mut offer = self.coder.offer(Instant::now(), frame, &changes);
        while let Offer::Later(then) = offer {
            sleep(then.saturating_duration_since(Instant::now()));
            let (frame, changes) = x11.grab().expect("a picture");
            offer = self.coder.offer(Instant::now(), frame, changes);
        }
        while let Some(part) = self.coder.part(0) {
            self.decoder
                .take(Instant::now(), part.bytes)
                .expect("a good part");
        }
        changes
    }

    fn step(&mut self, desk: &Desk, x11: &mut X11) -> Vec<Rect> {
        let changes = self.send(x11);
        let picture = self.decoder.picture().expect("a picture");
        let area = x11.area;
        assert_eq!((picture.width, picture.height), (area.width, area.height));
        let truth = colours(&desk.truth(area));
        assert!(picture.pixels == truth, "another picture");
        changes
    }
}

#[test]
fn every_change_arrives_exactly_with_and_without_shared_memory() {
    if !is_on("every change") {
        return;
    }
    let ways: [(&[&str], bool); 3] = [
        (&["-nolisten", "tcp"], true),
        (&["-nolisten", "tcp", "-extension", "MIT-SHM"], false),
        (&["-listen", "tcp"], false),
    ];
    for (more, shares) in ways {
        let desk = Desk::new(more);
        // The last one goes over TCP, where no descriptor can be handed over.
        let far = more == ["-listen", "tcp"];
        let display = if far {
            format!("127.0.0.1{}", desk.display)
        } else {
            desk.display.clone()
        };
        let mut x11 = look(&display).expect("a capture");
        assert_eq!(matches!(x11.memory, Memory::Shared(_)), shares, "{more:?}");
        let mut both = Both::new();
        assert_eq!(
            x11.news().expect("news"),
            News {
                picture: true,
                pointer: true,
                ..NOTHING
            }
        );
        let (x, y, width, height) = (0, 0, WIDTH, HEIGHT);
        assert_eq!(
            both.step(&desk, &mut x11),
            [Rect {
                x,
                y,
                width,
                height
            }]
        );
        desk.draw_lines();
        wait(&mut x11, "lines", |news| news.picture);
        both.step(&desk, &mut x11);
        for turn in 0..30 {
            // Two far from each other, so that two bands are fetched.
            desk.fill(desk.root, RED + turn, 5 + turn as i16, 7, 3, 9);
            let window = desk.window(0xff00 + turn, 300, 400, 90, 50);
            wait(&mut x11, "a window", |news| news.picture);
            let changes = both.step(&desk, &mut x11);
            let pixels: usize = changes
                .iter()
                .map(|c| usize::from(c.width) * usize::from(c.height))
                .sum();
            assert!(pixels <= 27 + 90 * 50, "{changes:?}");
            desk.conn.destroy_window(window).expect("close");
            desk.conn.sync().expect("sync");
        }
        // What an answer brought along is not forgotten.
        desk.fill(desk.root, RED, 0, 0, 1, 1);
        x11.pointer().expect("pointer");
        assert!(x11.news().expect("news").picture);
    }
}

/// Somebody draws, scrolls, opens windows and moves the pointer all the time, also while a picture is fetched. When that
/// ends, the view has the last state of everything.
#[test]
fn nothing_is_lost_while_somebody_draws() {
    if !is_on("while somebody draws") {
        return;
    }
    for more in [&[][..], &["-extension", "MIT-SHM"]] {
        let desk = Desk::new(more);
        let mut x11 = desk.look();
        let mut both = Both::new();
        let (mut place, mut fetched) = (None, 0);
        let cursors = [desk.cursor(3, 5), desk.cursor(6, 7)];
        let version = desk.conn.xfixes_query_version(5, 0).expect("ask");
        version.reply().expect("XFixes");
        for round in 0..30 {
            std::thread::scope(|threads| {
                let drawer = threads.spawn(|| {
                    let start = Instant::now();
                    let mut turn: u32 = round * 7919;
                    while start.elapsed() < ms(25) {
                        turn += 1;
                        let (x, y) = ((turn * 37 % 600) as i16, (turn * 53 % 440) as i16);
                        let (root, pen) = (desk.root, desk.pen);
                        let colour = turn.wrapping_mul(0x01_0305) & 0xff_ffff;
                        desk.fill(root, colour, x, y, 30, 20);
                        desk.conn
                            .copy_area(root, root, pen, 0, 9, 0, 0, WIDTH, HEIGHT - 9)
                            .expect("scroll");
                        let window = desk.window(turn & 0xffff, y, x % 400, 60, 40);
                        if turn.is_multiple_of(2) {
                            desk.conn.destroy_window(window).expect("close");
                        }
                        desk.set_cursor(root, cursors[turn as usize / 2 % 2]);
                        desk.put_pointer(x, y);
                    }
                });
                while !drawer.is_finished() {
                    let news = x11.news().expect("news");
                    if news.pointer {
                        place = x11.pointer().expect("pointer").place;
                    }
                    if news.picture {
                        both.send(&mut x11);
                        fetched += 1;
                    }
                }
            });
            // Now all news of it are here.
            x11.conn.sync().expect("sync");
            while x11.news().expect("news") != NOTHING {
                place = x11.pointer().expect("pointer").place;
                both.send(&mut x11);
            }
            let picture = both.decoder.picture().expect("a picture");
            assert!(
                picture.pixels == colours(&desk.truth(x11.area)),
                "round {round}"
            );
            let real = desk.conn.query_pointer(desk.root).expect("ask");
            let real = real.reply().expect("pointer");
            assert_eq!(place, Some((real.root_x as u16, real.root_y as u16)));
            let real = desk.conn.xfixes_get_cursor_image().expect("ask");
            let real = real.reply().expect("pointer");
            assert_eq!(x11.shape, Some(real.cursor_serial), "round {round}");
        }
        println!("{fetched} pictures while somebody drew");
    }
}

#[test]
fn at_rest_nothing_comes() {
    if !is_on("at rest") {
        return;
    }
    let desk = Desk::new(&[]);
    let mut x11 = desk.look();
    desk.draw_lines();
    wait(&mut x11, "lines", |news| news.picture);
    x11.grab().expect("a picture");
    x11.pointer().expect("pointer");
    // What was on its way while we fetched.
    while x11.news().expect("news") != NOTHING {
        x11.grab().expect("a picture");
        x11.pointer().expect("pointer");
    }
    assert!(!is_readable(&x11, ms(1500)), "it wakes up for nothing");
    // Only the first change is told. The rest waits in the display until somebody fetches it.
    desk.fill(desk.root, RED, 1, 1, 5, 5);
    wait(&mut x11, "a change", |news| news.picture);
    desk.draw_lines();
    assert!(!is_readable(&x11, ms(300)), "it is told again and again");
}

#[test]
fn the_pointer_comes_beside_the_picture() {
    if !is_on("the pointer") {
        return;
    }
    let desk = Desk::new(&[]);
    desk.put_pointer(100, 100);
    let mut x11 = desk.look();
    let first = x11.pointer().expect("pointer");
    assert_eq!(first.place, Some((100, 100)));
    let shape = first.shape.expect("a shape");
    let pixels = usize::from(shape.width) * usize::from(shape.height);
    assert_eq!(shape.pixels.len(), pixels);
    x11.grab().expect("a picture");

    desk.put_pointer(150, 90);
    wait(&mut x11, "the pointer", |news| news.pointer);
    let moved = x11.pointer().expect("pointer");
    assert_eq!((moved.place, moved.shape), (Some((150, 90)), None));

    // A window with a pointer of its own: 16 x 16, all blue, held at 3, 5.
    let window = desk.window(0, 200, 200, 50, 50);
    desk.set_cursor(window, desk.cursor(3, 5));
    desk.put_pointer(220, 220);
    let end = Instant::now() + ms(5000);
    let new = loop {
        wait(&mut x11, "another shape", |news| news.pointer);
        let new = x11.pointer().expect("pointer");
        if let Some(shape) = new.shape {
            break shape;
        }
        assert!(Instant::now() < end, "no other shape");
    };
    let blue = Shape {
        width: 16,
        height: 16,
        hot_x: 3,
        hot_y: 5,
        pixels: vec![0xff00_00ff; 256],
    };
    assert_eq!(new, blue);
    // Nor is a move forgotten that is told while a picture is fetched.
    desk.put_pointer(230, 230);
    x11.grab().expect("a picture");
    assert!(x11.news().expect("news").pointer);
    x11.pointer().expect("pointer");
    // The same one is not told twice.
    x11.new_shape = true;
    assert_eq!(x11.pointer().expect("pointer").shape, None);
    // It is not in the picture.
    let (frame, changes) = x11.grab().expect("a picture");
    let mut coder = Coder::new();
    assert_eq!(coder.offer(Instant::now(), frame, changes), Offer::Begun);
    let mut decoder = Decoder::new();
    while let Some(part) = coder.part(usize::MAX) {
        decoder
            .take(Instant::now(), part.bytes)
            .expect("a good part");
    }
    assert!(!decoder.picture().expect("there").pixels.contains(&0xff));
}

/// It moves and changes just while we ask for it.
#[test]
fn the_last_place_and_look_of_the_pointer_arrive() {
    if !is_on("the last place") {
        return;
    }
    let desk = Desk::new(&[]);
    let cursors = [desk.cursor(3, 5), desk.cursor(6, 7)];
    let version = desk.conn.xfixes_query_version(5, 0).expect("ask");
    version.reply().expect("XFixes");
    let mut x11 = desk.look();
    let mut place = None;
    for round in 0..1000 {
        std::thread::scope(|threads| {
            let mover = threads.spawn(|| {
                for turn in 0..3 {
                    desk.set_cursor(desk.root, cursors[(round + turn) % 2]);
                    desk.put_pointer((round % 600) as i16, turn as i16 * 9);
                }
            });
            while !mover.is_finished() {
                if x11.news().expect("news").pointer {
                    place = x11.pointer().expect("pointer").place;
                }
            }
        });
        x11.conn.sync().expect("sync");
        while x11.news().expect("news").pointer {
            place = x11.pointer().expect("pointer").place;
        }
        assert_eq!(place, Some((round as u16 % 600, 18)), "round {round}");
        let real = desk.conn.xfixes_get_cursor_image().expect("ask");
        let real = real.reply().expect("pointer");
        assert_eq!(x11.shape, Some(real.cursor_serial), "round {round}");
    }
}

#[test]
fn a_pointer_that_is_too_large_becomes_smaller() {
    let pixels: Vec<u32> = (0..1000 * 500).collect();
    let shape = small((1000, 500), (999, 499), &pixels);
    assert_eq!((shape.width, shape.height), (334, 167));
    assert_eq!((shape.hot_x, shape.hot_y), (333, 166));
    assert_eq!(shape.pixels.len(), 334 * 167);
    assert_eq!(shape.pixels[..2], [0, 3]);
    assert_eq!(shape.pixels[334], 3000);
    let shape = small((1000, 500), (500, 250), &pixels);
    assert_eq!((shape.hot_x, shape.hot_y), (166, 83));
    let same = small((2, 2), (9, 1), &[1, 2, 3, 4]);
    assert_eq!(
        (same.hot_x, same.hot_y, same.pixels),
        (1, 1, vec![1, 2, 3, 4])
    );
    for (size, pixels) in [((0, 5), &[][..]), ((5, 0), &[]), ((2, 2), &[1, 2, 3])] {
        assert_eq!(small(size, (9, 9), pixels).pixels, [0]);
    }
}

#[test]
fn only_the_main_display_is_shown() {
    if !is_on("the main display") {
        return;
    }
    let desk = Desk::new(&[]);
    let outputs = desk
        .conn
        .randr_get_screen_resources(desk.root)
        .expect("ask");
    let output = outputs.reply().expect("displays").outputs[0];
    let left = Rectangle {
        x: 0,
        y: 0,
        width: 300,
        height: 480,
    };
    let right = Rectangle {
        x: 300,
        y: 50,
        width: 340,
        height: 400,
    };
    desk.monitor("left", false, left, vec![output]);
    desk.monitor("right", true, right, vec![]);
    let mut x11 = desk.look();
    assert_eq!((x11.area.x, x11.area.width), (300, 340));
    let mut both = Both::new();
    both.step(&desk, &mut x11);
    desk.put_pointer(310, 60);
    assert_eq!(x11.pointer().expect("pointer").place, Some((10, 10)));
    desk.put_pointer(299, 60);
    assert_eq!(x11.pointer().expect("pointer").place, None);
    // Half of this lies on the other display.
    desk.fill(desk.root, RED, 290, 100, 20, 10);
    wait(&mut x11, "a change", |news| news.picture);
    let part = Rect {
        x: 0,
        y: 50,
        width: 10,
        height: 10,
    };
    assert_eq!(both.step(&desk, &mut x11), [part]);
    desk.fill(desk.root, RED, 10, 100, 20, 10);
    wait(&mut x11, "a change", |news| news.picture);
    assert_eq!(both.step(&desk, &mut x11), []);

    // The other one becomes the main one, and the shown one moves: it stays the one that is shown.
    let left = Rectangle {
        x: 340,
        y: 0,
        width: 300,
        height: 480,
    };
    let right = Rectangle {
        x: 0,
        y: 50,
        width: 340,
        height: 400,
    };
    x11.pointer().expect("pointer");
    desk.no_monitor("left");
    desk.monitor("right", false, right, vec![]);
    desk.monitor("left", true, left, vec![output]);
    wait(&mut x11, "the new place", |news| news.picture);
    assert!(x11.news().expect("news").pointer);
    assert_eq!((x11.area.x, x11.area.width), (0, 340));
    both.step(&desk, &mut x11);

    // It is away for a moment, as while the desktop sets up its displays.
    std::thread::scope(|threads| {
        desk.no_monitor("right");
        threads.spawn(|| {
            sleep(ms(50));
            desk.monitor("right", false, right, vec![]);
        });
        x11.layout = true;
        x11.news().expect("it is there again");
    });
}

fn area(x: i16, y: i16, width: u16, height: u16) -> Rectangle {
    Rectangle {
        x,
        y,
        width,
        height,
    }
}

#[test]
fn screens_have_an_order_and_the_same_one_counts_once() {
    let monitor = |(name, at): (Atom, Rectangle)| randr::MonitorInfo {
        name,
        x: at.x,
        y: at.y,
        width: at.width,
        height: at.height,
        ..randr::MonitorInfo::default()
    };
    let order = |main: Atom, all: &[(Atom, Rectangle)]| {
        let all: Vec<_> = all.iter().copied().map(monitor).collect();
        in_order(&all, main, area(0, 0, 20_000, 1000))
    };
    let one = [
        (1, area(300, 50, 340, 400)),
        (2, area(0, 200, 300, 480)),
        (3, area(0, 0, 300, 200)),
        (4, area(0, 950, 50, 50)),
    ];
    assert_eq!(order(1, &one), [3, 2, 4, 1]);
    // Two of them show the same, and the main one stays. Another size is another picture.
    let same = [
        (7, area(0, 0, 640, 480)),
        (5, area(0, 0, 640, 480)),
        (6, area(0, 0, 640, 400)),
        (8, area(640, 0, 9000, 480)),
    ];
    assert_eq!(order(5, &same), [6, 5], "what is too large is not offered");
    assert_eq!(order(7, &same), [6, 7]);
    let beside = [
        (1, area(-1, 0, 300, 200)),
        (2, area(0, -1, 300, 200)),
        (3, area(19_701, 0, 300, 200)),
        (4, area(19_700, 800, 300, 200)),
        (5, area(0, 801, 300, 200)),
        (6, area(-300, 0, 300, 200)),
    ];
    assert_eq!(order(4, &beside), [4], "not wholly on the desk");
    let many: Vec<_> = (1..=12).map(|n| (n, area(n as i16, 0, 10, 10))).collect();
    assert_eq!(order(3, &many), [1, 2, 3, 4, 5, 6, 7, 8, 9]);
    assert_eq!(order(12, &many), [1, 2, 3, 4, 5, 6, 7, 8, 12]);
}

#[test]
fn another_screen_is_shown_until_it_is_gone() {
    if !is_on("another screen") {
        return;
    }
    let desk = Desk::new(&[]);
    let outputs = desk
        .conn
        .randr_get_screen_resources(desk.root)
        .expect("ask");
    let output = outputs.reply().expect("displays").outputs[0];
    desk.monitor("right", false, area(400, 0, 240, 300), vec![]);
    desk.monitor("left", true, area(0, 0, 200, 480), vec![output]);
    desk.monitor("middle", false, area(200, 0, 200, 480), vec![]);
    desk.fill(desk.root, RED, 210, 10, 5, 5);
    let mut x11 = desk.look();
    assert_eq!(x11.screens(), (1, 3));
    let mut both = Both::new();
    both.step(&desk, &mut x11);
    desk.put_pointer(210, 20);
    assert_eq!(x11.pointer().expect("pointer").place, None);
    let choose = |x11: &mut X11, number| x11.choose(number).expect("the display is there");
    for (number, shown, start) in [(2, 2, 200), (3, 3, 400), (1, 1, 0), (2, 2, 200)] {
        assert!(choose(&mut x11, number));
        assert_eq!((x11.screens(), x11.area.x), ((shown, 3), start));
        // A picture and the pointer are there to be fetched, and nobody has to wait for them.
        let news = x11.news().expect("news");
        assert!(news.picture && news.pointer);
        both.step(&desk, &mut x11);
        let place = (number == 2).then_some((10, 20));
        assert_eq!(x11.pointer().expect("pointer").place, place);
    }
    for number in [2, 0, 4, 255] {
        assert!(!choose(&mut x11, number), "{number}");
    }
    assert_eq!(x11.news().expect("news"), NOTHING);
    desk.no_monitor("right");
    assert!(choose(&mut x11, 3), "the one after it");
    assert_eq!(x11.screens(), (1, 3), "how many stays as it is");
    desk.no_monitor("middle");
    assert!(!choose(&mut x11, 2), "there is no other one");
    both.step(&desk, &mut x11);
    // It is back, and too large for a picture.
    desk.monitor("middle", false, area(200, 0, 9000, 480), vec![]);
    assert!(!choose(&mut x11, 2));
    desk.no_monitor("middle");
    // Or it is partly beside the desk, also only since that is smaller.
    desk.monitor("middle", false, area(500, 0, 200, 480), vec![]);
    assert!(!choose(&mut x11, 2));
    desk.no_monitor("middle");
    desk.monitor("middle", false, area(500, 0, 140, 480), vec![]);
    desk.set_mode(Some((600, 480)));
    assert!(!choose(&mut x11, 2));
    both.step(&desk, &mut x11);
    // The news of the chosen one are read, and not those of the main one.
    desk.monitor("right", false, area(400, 0, 200, 300), vec![]);
    assert!(choose(&mut x11, 3));
    desk.no_monitor("right");
    desk.fill(desk.root, RED, 0, 0, 5, 5);
    let end = Instant::now() + ms(5000);
    let over = loop {
        match x11.news() {
            Err(over) => break over,
            Ok(_) => assert!(Instant::now() < end && is_readable(&x11, ms(5000))),
        }
    };
    assert_eq!(over, End::Gone);
}

#[test]
fn rows_near_each_other_are_fetched_together() {
    let rect = |y, height| Rect {
        x: 0,
        y,
        width: 1,
        height,
    };
    // One inside another, one near, one far away.
    let changes = [rect(200, 1), rect(0, 100), rect(10, 5), rect(110, 10)];
    assert_eq!(bands(&changes), [(0, 120), (200, 201)]);
}

#[test]
fn another_size_is_shown_and_no_display_is_the_end() {
    if !is_on("another size") {
        return;
    }
    for more in [&[][..], &["-extension", "MIT-SHM"]] {
        let desk = Desk::new(more);
        // It begins small, so that a larger one needs more memory.
        desk.set_mode(Some((200, 100)));
        let mut x11 = desk.look();
        let mut both = Both::new();
        both.step(&desk, &mut x11);
        let first = match &x11.memory {
            Memory::Shared(shared) => Some(shared.segment),
            Memory::Own(_) => None,
        };
        for (width, height) in [(320, 200), (639, 477), (64, 480)] {
            desk.set_mode(Some((width, height)));
            desk.fill(desk.root, RED, 3, 3, 30, 30);
            wait(&mut x11, "another size", |news| news.picture);
            // Also if the news of it have not been read yet.
            both.step(&desk, &mut x11);
            while (x11.area.width, x11.area.height) != (width, height) {
                wait(&mut x11, "the new size", |news| news.picture);
                both.step(&desk, &mut x11);
            }
        }
        if let Some(first) = first {
            let again = x11.conn.shm_detach(first).expect("ask").check();
            assert!(again.is_err(), "the display still has the old memory");
        }
        // Smaller, and nobody reads the news first.
        desk.set_mode(Some((100, 100)));
        desk.fill(desk.root, RED, 0, 0, 50, 50);
        both.step(&desk, &mut x11);
        assert_eq!((x11.area.width, x11.area.height), (100, 100));

        desk.set_mode(None);
        let end = Instant::now() + ms(5000);
        let over = loop {
            match x11.news() {
                Err(over) => break over,
                Ok(_) => assert!(Instant::now() < end && is_readable(&x11, ms(5000))),
            }
        };
        assert!(matches!(over, End::Gone), "{over:?}");
    }
}

#[test]
fn a_display_that_ends_is_an_answer() {
    if !is_on("the display ends") {
        return;
    }
    let mut desk = Desk::new(&[]);
    let mut x11 = desk.look();
    x11.grab().expect("a picture");
    desk.server.kill().expect("kill");
    let _ = desk.server.wait();
    assert!(is_readable(&x11, ms(5000)));
    assert_eq!(x11.grab().map(drop), Err(End::Gone));
    assert_eq!(x11.news().map(drop), Err(End::Gone));
    assert_eq!(Screen::X11(x11).heed(), Err(End::Gone));
    assert!(look(&desk.display).is_err());
}

/// What a display cannot do is said at once, and nobody gets a wrong picture.
#[test]
fn a_display_that_does_not_fit_is_refused() {
    if !is_on("refused") {
        return;
    }
    for (more, why) in [
        (&["-screen", "0", "640x480x16"][..], "a screen with 16 bits"),
        (&["-screen", "0", "640x480x30"], "a screen with 30 bits"),
        (&["-extension", "DAMAGE"], "DAMAGE"),
        (&["-extension", "XFIXES"], "XFIXES"),
    ] {
        let desk = Desk::new(more);
        let said = look(&desk.display).err().expect("refused");
        println!("{more:?}: {said}");
        assert!(more[0] == "-extension" || said == why, "{said}");
    }
    // The displays of an old Xwayland have such names. With the real one it is tried by hand.
    for (name, (width, height), why) in [
        ("XWAYLAND0", (WIDTH, HEIGHT), "this is Xwayland"),
        ("large", (8000, 5001), "a display of 8000 x 5001"),
        ("long", (8193, 1), "a display of 8193 x 1"),
    ] {
        let desk = Desk::new(&[]);
        let (x, y) = (0, 0);
        let area = Rectangle {
            x,
            y,
            width,
            height,
        };
        desk.monitor(name, true, area, vec![]);
        let said = look(&desk.display).err();
        assert_eq!(said.as_deref(), Some(why));
    }
}

/// `scripts/x11-lockers.sh` starts this one with each of the real lock screens.
#[test]
fn nothing_behind_a_lock_screen_is_seen() {
    const SECRET: u32 = 0x12_ab_ef;
    let Ok(locker) = std::env::var("DESKWEAVE_TEST_LOCKER") else {
        println!("nothing_behind_a_lock_screen_is_seen: skipped (requires DESKWEAVE_TEST_LOCKER)");
        return;
    };
    let desk = Desk::new(&[]);
    let secret = desk.window(SECRET, 0, 0, WIDTH, HEIGHT);
    let title = (AtomEnum::WM_NAME, AtomEnum::STRING);
    desk.conn
        .change_property8(
            x11rb::protocol::xproto::PropMode::REPLACE,
            secret,
            title.0,
            title.1,
            b"secret",
        )
        .expect("name");
    let mut x11 = desk.look();
    let sees = |x11: &mut X11| {
        x11.news().expect("news");
        // All of it, so that nothing old is left in the memory.
        x11.all = true;
        x11.grab().expect("a picture");
        let bytes = match &x11.memory {
            Memory::Shared(shared) => shared.bytes(),
            Memory::Own(bytes) => bytes,
        };
        colours(bytes).iter().filter(|c| **c == SECRET).count()
    };
    assert_eq!(sees(&mut x11), usize::from(WIDTH) * usize::from(HEIGHT));
    let mut program = Command::new("sh")
        .args(["-c", &locker])
        .env("DISPLAY", &desk.display)
        .spawn()
        .expect("sh");
    let is_locked = || {
        let (now, mode) = (x11rb::CURRENT_TIME, GrabMode::ASYNC);
        let grab = desk.conn.grab_keyboard(false, desk.root, now, mode, mode);
        let status = grab.expect("ask").reply().expect("answer").status;
        desk.conn.ungrab_keyboard(now).expect("ask");
        desk.conn.sync().expect("sync");
        status == GrabStatus::ALREADY_GRABBED
    };
    // As people do it: the pointer moves, and some lock screens draw only then.
    let start = Instant::now();
    let mut turn = 0;
    while !is_locked() || sees(&mut x11) > 0 {
        assert!(start.elapsed() < ms(40_000), "it does not lock");
        turn += 1;
        desk.put_pointer(100 + turn % 50, 100);
        sleep(ms(50));
    }
    println!("locked {:?} after the start of {locker}", start.elapsed());
    // What is behind it goes on drawing. A window that comes to the front meanwhile would be seen for a moment with some of
    // them, but then by everybody at that computer, too.
    let end = Instant::now() + ms(4000);
    let (mut looked, mut seen, mut most) = (0, 0, 0);
    while Instant::now() < end {
        turn += 1;
        desk.fill(secret, SECRET, 0, 0, WIDTH, HEIGHT);
        desk.put_pointer(100 + turn % 50, 100);
        let now = sees(&mut x11);
        looked += 1;
        seen += usize::from(now > 0);
        most = most.max(now);
        sleep(ms(20));
    }
    println!("behind it: {seen} of {looked} times, at most {most} pixels");
    let still = is_locked();
    let _ = program.kill();
    let _ = program.wait();
    assert!(still, "it is still locked");
    assert_eq!(seen, 0, "what is behind it was seen");
}

/// Two show the same since the look began. The other one has a picture all the same, else nobody would hear which one it is.
#[test]
fn a_screen_that_became_a_mirror_can_be_chosen() {
    if !is_on("a mirror") {
        return;
    }
    let desk = Desk::new(&[]);
    let outputs = desk
        .conn
        .randr_get_screen_resources(desk.root)
        .expect("ask");
    let output = outputs.reply().expect("displays").outputs[0];
    desk.monitor("left", true, area(0, 0, 200, 480), vec![output]);
    desk.monitor("right", false, area(200, 0, 200, 480), vec![]);
    let (mut x11, mut both) = (desk.look(), Both::new());
    both.step(&desk, &mut x11);
    desk.monitor("right", false, area(0, 0, 200, 480), vec![]);
    while x11.news().expect("news").picture {
        both.step(&desk, &mut x11);
    }
    assert!(x11.choose(2).expect("the display is there"));
    assert_eq!(x11.screens(), (2, 2));
    assert!(x11.news().expect("news").picture, "nobody hears of it");
    both.step(&desk, &mut x11);
}
