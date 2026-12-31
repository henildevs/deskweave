// SPDX-License-Identifier: GPL-3.0-only

//! What is really on the display of whoever looks. Each test has a display of its own, an Xvfb that nobody sees. They run
//! with `DESKWEAVE_TEST_SCREEN=x11`.

use std::io::{BufRead as _, BufReader};
use std::process::{Child, Command, Stdio};

use x11rb::CURRENT_TIME;
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::*;
use x11rb::protocol::xtest;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use super::*;

/// Smaller than the screen that is seen, which has 1920 x 1080.
const DISPLAY: (u16, u16) = (1600, 1000);
/// The view has at most nine tenths of it. The picture fits: 75 %, and the bar.
const VIEW: (u16, u16) = (1440, 858);
pub const BAR: i16 = 48;
/// Of `coral`, light: the bar.
pub const CORAL: u32 = 0xea_7f5f;
/// A light one and a dark one.
const CARDS: [u32; 2] = [0xfb_faf8, 0x1c_1e1f];
/// The same of a dark view.
const DARK_CORAL: u32 = 0x8a_3a25;
/// Around the picture.
pub const NOTHING: u32 = 0xe4_e3df;

pub const TAB: u32 = 0xff09;
pub const ENTER: u32 = 0xff0d;
const ESCAPE: u32 = 0xff1b;
const RIGHT: u32 = 0xff53;

fn is_on(test: &str) -> bool {
    has("x11", test)
}

pub fn has(desktop: &str, test: &str) -> bool {
    let is = std::env::var("DESKWEAVE_TEST_SCREEN").as_deref() == Ok(desktop);
    if !is {
        println!("{test}: skipped (requires DESKWEAVE_TEST_SCREEN={desktop})");
    }
    is
}

pub struct Desk {
    server: Child,
    size: (u16, u16),
    pub name: String,
    pub conn: RustConnection,
    pub root: Window,
}

impl Desk {
    /// As a logout does it: the X server is gone.
    pub fn log_out(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        self.log_out();
    }
}

/// What the view looks like now.
pub struct Look {
    pub width: u16,
    pub height: u16,
    pub dots: Vec<u8>,
}

impl Look {
    pub fn at(&self, x: i16, y: i16) -> u32 {
        let place = (y as usize * usize::from(self.width) + x as usize) * 4;
        u32::from_le_bytes(self.dots[place..][..4].try_into().expect("four")) & 0xff_ffff
    }

    /// The first tile of the picture has its number as its colour.
    fn number(&self) -> u32 {
        self.at(10, BAR + 10)
    }

    /// How wide that tile is here: 64 dots of the picture.
    fn tile(&self) -> usize {
        let (y, first) = (BAR + 10, self.number());
        let is_same = |x: &i16| self.at(*x, y) == first;
        (0..self.width as i16).take_while(is_same).count()
    }

    /// For whoever reads why a test failed.
    fn what(&self) -> String {
        let of_the = |word: &&&str| self.has_card(word);
        let card = WORDS.iter().find(of_the);
        let (width, height, first) = (self.width, self.height, self.number());
        format!("{width}x{height}, {first:06x}, a card with {card:?}")
    }

    fn middle(&self) -> i16 {
        BAR + (self.height as i16 - BAR) / 2
    }

    /// Above the sentence, but still on the card.
    fn card(&self) -> Option<u32> {
        let at = self.at(self.width as i16 / 2, self.middle() - 20);
        CARDS.contains(&at).then_some(at)
    }

    pub fn has_no_card(&self) -> bool {
        self.card().is_none()
    }

    /// Whether there is a card with this sentence, seen by its width.
    pub fn has_card(&self, word: &str) -> bool {
        let width = self.width as i16;
        let ink = self.at(width / 2, self.middle());
        let is = |x: &i16| self.at(*x, self.middle()) == ink;
        self.card().is_some() && (0..width).filter(is).count() == wide(word)
    }

    /// How many dots of its bar are letters, or a sign, in the row through their middle.
    fn letters(&self) -> usize {
        let ground = self.at(2, 2);
        let is = |x: &i16| self.at(*x, 24) != ground;
        (0..self.width as i16).filter(is).count()
    }
}

impl Desk {
    pub fn new() -> Self {
        Self::sized(DISPLAY)
    }

    fn sized(size: (u16, u16)) -> Self {
        let screen = format!("{}x{}x24", size.0, size.1);
        // It takes a free number, and ends with the test, however that ends.
        let mut server = Command::new("setpriv")
            .args(["--pdeathsig", "KILL", "Xvfb", "-displayfd", "1"])
            .args(["-screen", "0", &screen, "-noreset", "-nolisten", "tcp"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("start Xvfb");
        let mut number = String::new();
        let stdout = server.stdout.take().expect("stdout");
        let _ = BufReader::new(stdout).read_line(&mut number);
        let name = format!(":{}", number.trim());
        let (conn, _) = RustConnection::connect(Some(&name)).expect("connect");
        let root = conn.setup().roots[0].root;
        let desk = Self {
            server,
            size,
            name,
            conn,
            root,
        };
        // Neither over the view nor, in full screen, over its bar.
        desk.point(size.0 as i16 - 1, size.1 as i16 - 1);
        desk
    }

    /// A desktop, as far as the view needs one: it gives it the keys, and full screen.
    pub fn manage(&self) {
        let (conn, _) = RustConnection::connect(Some(&self.name)).expect("connect");
        let root = self.root;
        let events = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        let aux = ChangeWindowAttributesAux::new().event_mask(events);
        let asked = conn.change_window_attributes(root, &aux).expect("ask");
        asked.check().expect("no other desktop");
        let full = self.atom("_NET_WM_STATE_FULLSCREEN");
        let state = self.atom("_NET_WM_STATE");
        let size = self.size;
        thread::spawn(move || {
            let mut before = None;
            // Until the display is gone.
            while let Ok(event) = conn.wait_for_event() {
                let _ = match event {
                    Event::MapRequest(e) => {
                        let _ = conn.map_window(e.window);
                        conn.set_input_focus(InputFocus::POINTER_ROOT, e.window, CURRENT_TIME)
                    }
                    Event::ConfigureRequest(e) => conn.configure_window(
                        e.window,
                        &ConfigureWindowAux::from_configure_request(&e),
                    ),
                    Event::ClientMessage(e)
                        if e.type_ == state && e.data.as_data32()[1] == full =>
                    {
                        let is = e.data.as_data32()[0] == 1;
                        if is == before.is_some() {
                            continue;
                        }
                        let now = conn.get_geometry(e.window).expect("ask");
                        let now = now.reply().expect("its size");
                        let to = before.take().unwrap_or((0, 0, size.0, size.1));
                        if is {
                            before = Some((now.x, now.y, now.width, now.height));
                        }
                        let value = if is { &[full][..] } else { &[] };
                        let _ = conn.change_property32(
                            PropMode::REPLACE,
                            e.window,
                            state,
                            AtomEnum::ATOM,
                            value,
                        );
                        let aux = ConfigureWindowAux::new()
                            .x(i32::from(to.0))
                            .y(i32::from(to.1))
                            .width(u32::from(to.2))
                            .height(u32::from(to.3));
                        conn.configure_window(e.window, &aux)
                    }
                    _ => continue,
                };
                let _ = conn.flush();
            }
        });
    }

    fn atom(&self, name: &str) -> Atom {
        let atom = self.conn.intern_atom(false, name.as_bytes());
        atom.expect("ask").reply().expect("an atom").atom
    }

    /// As the settings of the desktop do it.
    pub fn set_scale(&self, percent: u32) {
        let text = format!("Xft.dpi:\t{}\n", 96 * percent / 100);
        let (name, kind) = (AtomEnum::RESOURCE_MANAGER, AtomEnum::STRING);
        self.conn
            .change_property8(PropMode::REPLACE, self.root, name, kind, text.as_bytes())
            .expect("change");
        // `winit` asks again only when a monitor changes or when it is told, so it is told.
        if let Some((view, _)) = self.view() {
            let event = PropertyNotifyEvent {
                response_type: PROPERTY_NOTIFY_EVENT,
                sequence: 0,
                window: self.root,
                atom: name.into(),
                time: CURRENT_TIME,
                state: Property::NEW_VALUE,
            };
            let sent = self
                .conn
                .send_event(false, view, EventMask::NO_EVENT, event);
            sent.expect("send");
        }
        self.conn.sync().expect("sync");
    }

    /// The desktop itself begins or ends full screen, as with a key of its own.
    fn full(&self, is: bool) {
        let (state, full) = (
            self.atom("_NET_WM_STATE"),
            self.atom("_NET_WM_STATE_FULLSCREEN"),
        );
        let event = ClientMessageEvent::new(
            32,
            self.view().expect("a view").0,
            state,
            [u32::from(is), full, 0, 0, 0],
        );
        let events = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        self.conn
            .send_event(false, self.root, events, event)
            .expect("send");
        self.conn.sync().expect("sync");
    }

    /// The view, if one is there.
    fn view(&self) -> Option<(Window, GetGeometryReply)> {
        let tree = self.conn.query_tree(self.root).ok()?.reply().ok()?;
        tree.children.into_iter().find_map(|one| {
            let name = self
                .conn
                .get_property(false, one, AtomEnum::WM_NAME, AtomEnum::ANY, 0, 100);
            let name = name.ok()?.reply().ok()?.value;
            let size = self.conn.get_geometry(one).ok()?.reply().ok()?;
            name.starts_with(b"Desk").then_some((one, size))
        })
    }

    /// In a taskbar and a title bar: by its name, and by its icon, which has round corners.
    fn belongs_to_weave(&self, view: Window) {
        let read = |what: Atom| {
            let all = self
                .conn
                .get_property(false, view, what, AtomEnum::ANY, 0, 1 << 16);
            all.expect("ask").reply().expect("it is there")
        };
        let class = read(AtomEnum::WM_CLASS.into()).value;
        assert_eq!(class, b"view\0deskweave\0");
        let icon = self.conn.intern_atom(false, b"_NET_WM_ICON").expect("ask");
        let icon = read(icon.reply().expect("a name").atom);
        let dots: Vec<u32> = icon.value32().expect("numbers").collect();
        assert_eq!((dots[0], dots[1], dots.len()), (48, 48, 2 + 48 * 48));
        let corner = dots[2] >> 24;
        let seen = dots[2..].iter().filter(|dot| **dot >> 24 == 255).count();
        assert!(corner == 0 && seen > 1000, "{corner}, {seen}");
        // One in the yellow band: red before green before blue.
        assert_eq!(dots[2 + 18 * 48 + 44], 0xffe1_bb68);
    }

    pub fn look(&self) -> Option<Look> {
        let (view, size) = self.view()?;
        let (width, height) = (size.width, size.height);
        let image = self
            .conn
            .get_image(ImageFormat::Z_PIXMAP, view, 0, 0, width, height, !0);
        let dots = image.ok()?.reply().ok()?.data;
        Some(Look {
            width,
            height,
            dots,
        })
    }

    pub async fn shows(&self, what: &str, limit: Duration, is: impl Fn(&Look) -> bool) -> Look {
        let end = Instant::now() + limit;
        loop {
            let look = self.look();
            if look.as_ref().is_some_and(&is) {
                return look.expect("it is there");
            }
            assert!(
                Instant::now() < end,
                "{what}: {:?}",
                look.map(|look| look.what())
            );
            tokio::time::sleep(SECOND / 20).await;
        }
    }

    /// Always newer pictures, and not only the two that may wait. Gives the number of the last one.
    async fn goes_on(&self) -> u32 {
        let first = self
            .shows("a picture", 10 * SECOND, |look| {
                (1..5000).contains(&look.number())
            })
            .await;
        let first = first.number();
        let is_later = |look: &Look| (first + 5..first + 500).contains(&look.number());
        self.shows("newer pictures", 5 * SECOND, is_later)
            .await
            .number()
    }

    pub fn point(&self, x: i16, y: i16) {
        self.input(MOTION_NOTIFY_EVENT, 0, x, y);
    }

    fn click(&self, x: i16, y: i16) {
        self.point(x, y);
        self.input(BUTTON_PRESS_EVENT, 1, 0, 0);
        self.input(BUTTON_RELEASE_EVENT, 1, 0, 0);
    }

    /// At this place of the view.
    pub fn click_on_it(&self, x: i16, y: i16) {
        let (_, at) = self.view().expect("a view");
        self.click(at.x + x, at.y + y);
    }

    pub fn key(&self, key: u32) {
        let setup = self.conn.setup();
        let (first, count) = (setup.min_keycode, setup.max_keycode - setup.min_keycode + 1);
        let all = self
            .conn
            .get_keyboard_mapping(first, count)
            .expect("ask")
            .reply()
            .expect("the keys");
        let place = all
            .keysyms
            .iter()
            .position(|k| *k == key)
            .expect("such a key");
        let code = first + (place / usize::from(all.keysyms_per_keycode)) as u8;
        self.input(KEY_PRESS_EVENT, code, 0, 0);
        self.input(KEY_RELEASE_EVENT, code, 0, 0);
    }

    fn input(&self, kind: u8, detail: u8, x: i16, y: i16) {
        xtest::fake_input(&self.conn, kind, detail, 0, self.root, x, y, 0).expect("input");
        self.conn.sync().expect("sync");
    }

    /// Something of another program lies over all of it.
    pub fn cover(&self) -> Window {
        let window = self.conn.generate_id().expect("id");
        let aux = CreateWindowAux::new()
            .background_pixel(0)
            .override_redirect(1);
        let ((width, height), class) = (self.size, WindowClass::INPUT_OUTPUT);
        self.conn
            .create_window(0, window, self.root, 0, 0, width, height, 0, class, 0, &aux)
            .expect("create");
        self.conn.map_window(window).expect("map");
        self.conn.sync().expect("sync");
        window
    }
}

/// A made-up screen, seen by the real view on this display.
/// How much processor time a process has taken, in thousandths of a second.
fn spent(process: String) -> f64 {
    let stat = std::fs::read_to_string(format!("/proc/{process}/stat")).expect("it runs");
    let after_name = stat.rsplit_once(')').expect("a name").1;
    let of = |n| after_name.split(' ').nth(n)?.parse::<f64>().ok();
    // Its own time and that of the system for it, in hundredths of a second.
    (of(12).expect("a number") + of(13).expect("a number")) * 10.0
}

async fn seen_on(desk: &Desk, moves: &str, net: impl Fn(u16, u16) -> Net) -> (End, End, Net) {
    desk.manage();
    let mut show = End::begin(Role::Show, moves, None, None, 1.0, json!({})).await;
    let view = End::begin(
        Role::View,
        moves,
        None,
        Some(&desk.name),
        1.0,
        json!(blocks()),
    );
    let mut view = view.await;
    let net = net(show.port, view.port);
    introduce(&mut show, &mut view, net.port).await;
    are_connected(&mut show, &mut view).await;
    (show, view, net)
}

fn straight(show: u16, view: u16) -> Net {
    Net::between(show, view, None)
}

#[tokio::test]
async fn new_pictures_come_also_after_a_break() {
    if !is_on("new_pictures_come_also_after_a_break") {
        return;
    }
    let desk = Desk::new();
    let (mut show, mut view, net) = seen_on(&desk, "typing", straight).await;
    let at = desk
        .shows("its size", 5 * SECOND, |look| {
            (look.width, look.height) == VIEW
        })
        .await;
    assert_eq!(at.at(2, 2), CORAL);
    desk.goes_on().await;

    // It gets old after 7 s at the latest, and has to come back also from there. Nobody looks meanwhile: that takes long on
    // a busy computer, and would make the break longer.
    net.is_cut.store(true, Ordering::Relaxed);
    tokio::time::sleep(7 * SECOND + SECOND * 3 / 4).await;
    net.is_cut.store(false, Ordering::Relaxed);
    desk.shows("no card", 5 * SECOND, Look::has_no_card).await;
    desk.goes_on().await;

    // Close: 8 from the edge, 32 high, 48 is the bar.
    let (_, place) = desk.view().expect("a view");
    desk.click(place.x + place.width as i16 - 20, place.y + 24);
    assert_eq!(view.ends().await, "closed");
    assert_eq!(show.ends().await, "closed");
    view.is_gone_within(SECOND).await;
}

#[tokio::test]
async fn an_old_picture_says_so() {
    if !is_on("an_old_picture_says_so") {
        return;
    }
    let desk = Desk::new();
    let (_show, mut view, net) = seen_on(&desk, "typing", straight).await;
    desk.goes_on().await;
    let looking = desk.look().expect("a view").letters();
    net.is_cut.store(true, Ordering::Relaxed);
    let old = desk
        .shows("that it is old", 10 * SECOND, |look| {
            look.has_card("silent")
        })
        .await;
    assert_eq!(old.letters() + wide("looking"), looking + wide("not_here"));
    // The ground of the letters was almost white.
    assert!(old.at(700, 400) & 0xff < 0xc0, "{:x}", old.at(700, 400));
    assert_eq!(view.ends().await, "silent");
}

#[tokio::test]
async fn full_screen_begins_and_ends_with_the_keys_or_by_the_desktop() {
    if !is_on("full_screen_begins_and_ends_with_the_keys_or_by_the_desktop") {
        return;
    }
    let desk = Desk::new();
    let _both = seen_on(&desk, "typing", straight).await;
    let is = |look: &Look, size, has_bar| {
        (look.width, look.height) == size && (look.at(2, 2) == CORAL) == has_bar
    };
    desk.shows("its size", 5 * SECOND, |look| is(look, VIEW, true))
        .await;
    // Our button may be pressed meanwhile, and still has to work afterwards.
    desk.full(true);
    desk.shows("all of it", 5 * SECOND, |look| is(look, DISPLAY, true))
        .await;
    desk.key(TAB);
    desk.key(TAB);
    desk.key(ENTER);
    tokio::time::sleep(SECOND / 2).await;
    desk.full(false);
    desk.shows("its size again", 5 * SECOND, |look| is(look, VIEW, true))
        .await;
    desk.key(ESCAPE);
    for by_the_desktop in [true, false, false] {
        // The first button is for the size.
        desk.key(TAB);
        desk.key(TAB);
        desk.key(ENTER);
        desk.shows("full screen", 5 * SECOND, |look| is(look, DISPLAY, true))
            .await;
        desk.shows("no bar", 5 * SECOND, |look| is(look, DISPLAY, false))
            .await;
        if by_the_desktop {
            desk.full(false);
        } else {
            desk.key(ESCAPE);
        }
        desk.shows("the bar again", 5 * SECOND, |look| is(look, VIEW, true))
            .await;
        // It does not go away here.
        tokio::time::sleep(4 * SECOND).await;
        assert!(is(&desk.look().expect("a view"), VIEW, true));
    }
}

#[tokio::test]
async fn nothing_comes_while_nobody_can_see_it() {
    if !is_on("nothing_comes_while_nobody_can_see_it") {
        return;
    }
    let desk = Desk::new();
    let (_show, view, _net) = seen_on(&desk, "typing", straight).await;
    let before = desk.goes_on().await;
    let start = Instant::now();
    let other = desk.cover();
    let covered = 3 * SECOND;
    tokio::time::sleep(SECOND).await;
    let one = spent(view.process.id().to_string());
    tokio::time::sleep(covered - SECOND).await;
    let waits = spent(view.process.id().to_string()) - one;
    assert!(waits < 200.0, "it waits, and takes {waits} ms of 2000");
    desk.conn.destroy_window(other).expect("destroy");
    desk.conn.sync().expect("sync");
    let after = desk.goes_on().await;
    // Ten letters in a second, but none while it was covered. Reading the display may take long.
    let letters = (start.elapsed() - covered).as_millis() as u32 / 100;
    assert!(
        after < before + letters + 10,
        "{before}, {after}, {letters}"
    );
}

#[tokio::test]
async fn a_large_picture_can_be_dragged_and_a_minimised_view_gets_none() {
    if !is_on("a_large_picture_can_be_dragged_and_a_minimised_view_gets_none") {
        return;
    }
    let desk = Desk::new();
    let _both = seen_on(&desk, "typing", straight).await;
    desk.goes_on().await;
    // Only dot for dot it is larger than the view.
    desk.key(TAB);
    desk.key(ENTER);
    desk.shows("each dot", 5 * SECOND, |look| look.tile() == 64)
        .await;
    let (view, place) = desk.view().expect("a view");
    let (x, y) = (place.x + 600, place.y + 400);
    let is_number = |look: &Look| (1..5000).contains(&look.number());
    desk.point(x, y);
    desk.input(BUTTON_PRESS_EVENT, 1, 0, 0);
    desk.point(x - 300, y);
    desk.shows("it moved", 5 * SECOND, |look| !is_number(look))
        .await;
    desk.point(x, y);
    desk.input(BUTTON_RELEASE_EVENT, 1, 0, 0);
    desk.shows("it is back", 5 * SECOND, is_number).await;

    // What a desktop says of something that it has minimised.
    let (state, hidden) = (
        desk.atom("_NET_WM_STATE"),
        desk.atom("_NET_WM_STATE_HIDDEN"),
    );
    desk.conn
        .change_property32(PropMode::REPLACE, view, state, AtomEnum::ATOM, &[hidden])
        .expect("minimise");
    desk.conn.sync().expect("sync");
    let end = Instant::now() + 10 * SECOND;
    loop {
        let before = desk.look().expect("a view").number();
        tokio::time::sleep(SECOND).await;
        if desk.look().expect("a view").number() == before {
            break;
        }
        assert!(Instant::now() < end, "it goes on");
    }
}

#[tokio::test]
async fn a_display_that_is_off_has_a_card_until_it_is_on() {
    if !is_on("a_display_that_is_off_has_a_card_until_it_is_on") {
        return;
    }
    let desk = Desk::new();
    let (_show, _view, net) = seen_on(&desk, "dark", straight).await;
    let off = |look: &Look| look.has_card("screen_off");
    let off = desk.shows("that it is off", 5 * SECOND, off).await;
    assert_eq!(off.at(2, 2), DARK_CORAL);
    // There was no picture yet, so none is old.
    net.is_cut.store(true, Ordering::Relaxed);
    let waits = |look: &Look| look.has_card("waiting");
    desk.shows("that it still waits", 9 * SECOND, waits).await;
    net.is_cut.store(false, Ordering::Relaxed);
    desk.shows("no card", 10 * SECOND, Look::has_no_card).await;
    desk.goes_on().await;
}

#[tokio::test]
async fn a_large_screen_is_all_there_or_dot_for_dot() {
    if !is_on("a_large_screen_is_all_there_or_dot_for_dot") {
        return;
    }
    let desk = Desk::new();
    let _both = seen_on(&desk, "typing", straight).await;
    // The dots at the edge of a tile are mixed with those beside it.
    let has = |look: &Look, wide: usize| (wide - 3..=wide).contains(&look.tile());
    let is_whole = |look: &Look| (look.width, look.height) == VIEW && has(look, 48);
    desk.shows("all of it", 5 * SECOND, is_whole).await;
    desk.goes_on().await;

    desk.key(TAB);
    desk.key(ENTER);
    let is_one = |look: &Look| (look.width, look.height) == VIEW && look.tile() == 64;
    desk.shows("each dot", 5 * SECOND, is_one).await;
    desk.goes_on().await;
    desk.key(RIGHT);
    // 60 further there are only four dots of the first tile.
    let is_moved = |look: &Look| {
        let [last, next] = [3, 4].map(|x| look.at(x, BAR + 10));
        (1..5000).contains(&last) && last != next
    };
    desk.shows("a part of it", 5 * SECOND, is_moved).await;
    desk.key(ENTER);
    desk.shows("all of it again", 5 * SECOND, is_whole).await;

    // While somebody looks, the view gets another size.
    let view = desk.view().expect("a view").0;
    for (width, height) in [(800, 498), (1600, 400), (1500, 1000)] {
        let aux = ConfigureWindowAux::new()
            .x(0)
            .y(0)
            .width(width)
            .height(height);
        desk.conn.configure_window(view, &aux).expect("ask");
        desk.conn.sync().expect("sync");
        let share = (f64::from(width) / 1920.0).min((f64::from(height) - 48.0) / 1080.0);
        let wide = (64.0 * share) as i16;
        let left = (f64::from(width) - 1920.0 * share) / 2.0;
        let top = (f64::from(height) - 48.0 - 1080.0 * share) / 2.0;
        let fits = |look: &Look| {
            if u32::from(look.width) != width {
                return false;
            }
            // The first tile begins where the picture does, and has its size.
            let (y, middle) = (BAR + top as i16 + 10, left as i16 + wide / 2);
            let number = look.at(middle, y);
            let is_same = |x: &i16| look.at(*x, y) == number;
            let count = (0..look.width as i16).filter(is_same).count() as i16;
            (1..5000).contains(&number) && (wide - 4..=wide + 2).contains(&count)
        };
        desk.shows("the new size", 5 * SECOND, fits).await;
    }
}

/// As on a fine screen that looks at an older one: 1.87 times as large.
#[tokio::test]
async fn a_small_screen_fills_a_large_one() {
    if !is_on("a_small_screen_fills_a_large_one") {
        return;
    }
    let desk = Desk::new();
    let _both = seen_on(&desk, "typing@856x535", straight).await;
    let is = |look: &Look, size, tile: usize| {
        // Up to 2 dots at each edge: made larger and sharp, the tile and the one beside it reach into each other.
        (look.width, look.height) == size && (tile - 4..=tile).contains(&look.tile())
    };
    let own = |look: &Look| is(look, (856, 535 + 48), 64);
    desk.shows("its own size", 5 * SECOND, own).await;
    desk.goes_on().await;
    // There is nothing to choose, so this is the button for full screen.
    desk.key(TAB);
    desk.key(ENTER);
    let fills = |look: &Look| is(look, DISPLAY, 120);
    desk.shows("full screen", 5 * SECOND, fills).await;
    let no_bar = |look: &Look| fills(look) && look.at(2, 2) == look.number();
    let look = desk.shows("no bar", 5 * SECOND, no_bar).await;
    let ground = |look: &Look, x, y| look.at(x, y) == NOTHING;
    assert!(!ground(&look, 1599, 999), "to the last corner");
    desk.goes_on().await;

    desk.key(TAB);
    desk.key(ENTER);
    // In the middle, and as large as it is.
    let is_one = |look: &Look| {
        let number = look.at(372, 232);
        let row = |x: &i16| look.at(*x, 232) == number;
        ground(look, 371, 232)
            && ground(look, 372, 231)
            && (1..5000).contains(&number)
            && (372..1228).take_while(row).count() == 64
            && ground(look, 1228, 232)
    };
    desk.shows("each dot", 5 * SECOND, is_one).await;
    desk.key(ENTER);
    desk.shows("full again", 5 * SECOND, fills).await;
    desk.key(ESCAPE);
    desk.shows("its own size again", 5 * SECOND, own).await;

    let view = desk.view().expect("a view").0;
    let larger = ConfigureWindowAux::new().x(0).y(0).width(1500).height(1000);
    desk.conn.configure_window(view, &larger).expect("ask");
    desk.conn.sync().expect("sync");
    let is_larger = |look: &Look| is(look, (1500, 1000), 112);
    desk.shows("a larger view", 5 * SECOND, is_larger).await;
    desk.goes_on().await;
}

/// The words were made for 100 %, and the view goes to a screen with another scale.
#[tokio::test]
async fn the_bar_has_the_scale_of_its_screen() {
    if !is_on("the_bar_has_the_scale_of_its_screen") {
        return;
    }
    let desk = Desk::new();
    desk.set_scale(150);
    let _both = seen_on(&desk, "typing", straight).await;
    let has = |look: &Look, bar: i16| look.at(2, bar - 1) == CORAL && look.at(2, bar) != CORAL;
    desk.shows("150 %", 5 * SECOND, |look| has(look, 72)).await;
    let view = desk.view().expect("a view").0;
    desk.belongs_to_weave(view);
    let corner = ConfigureWindowAux::new().x(0).y(0);
    for (percent, bar) in [(200, 96), (125, 60), (100, 48)] {
        desk.set_scale(percent);
        // From there on it can be seen whole, as it is never larger than the display.
        desk.conn.configure_window(view, &corner).expect("ask");
        desk.conn.sync().expect("sync");
        let what = format!("{percent} %");
        desk.shows(&what, 5 * SECOND, |look| has(look, bar)).await;
    }
    desk.goes_on().await;
}

/// The mouse of the other computer goes over the picture, and leaves nothing behind.
#[tokio::test]
async fn a_mouse_leaves_no_trace() {
    if !is_on("a_mouse_leaves_no_trace") {
        return;
    }
    // Its shape has 18 x 18 dots here, all in one colour that is nowhere else. On the smaller screen, which fills this one, it
    // has 30 x 30.
    for (moves, is_full, least, most) in [
        ("mouse", false, 200, 24 * 24),
        ("mouse@1060x800", true, 24 * 24 + 1, 30 * 30),
    ] {
        let desk = Desk::new();
        let _both = seen_on(&desk, moves, straight).await;
        let marks = |look: &Look| {
            let all =
                (0..look.height as i16).flat_map(|y| (0..look.width as i16).map(move |x| (x, y)));
            all.filter(|(x, y)| look.at(*x, *y) == 0x31_4159).count()
        };
        if is_full {
            desk.shows("the mouse at first", 5 * SECOND, |look| marks(look) > 0)
                .await;
            desk.key(TAB);
            desk.key(ENTER);
        }
        let one = |look: &Look| (least..=most).contains(&marks(look));
        desk.shows("the mouse", 5 * SECOND, one).await;
        for _ in 0..10 {
            tokio::time::sleep(SECOND / 5).await;
            let marks = marks(&desk.look().expect("a view"));
            assert!(marks <= most, "{marks}");
        }
    }
}

/// Not a test: it says how much processor time the view takes for one second. `MADE_UP=mouse,typing LASTS=10 DESK=1920x1080
/// FULL=1 MADE_UP_SIZE=3840x2160`, in a build with `--release` and `debug-assertions`.
#[tokio::test]
#[ignore = "takes as long as LASTS says"]
async fn what_the_view_costs() {
    let var = |name, other: &str| std::env::var(name).unwrap_or_else(|_| other.to_owned());
    let lasts: f64 = var("LASTS", "10").parse().expect("a number");
    let size = var("DESK", "2400x1400");
    let (width, height) = size.split_once('x').expect("a size");
    let size = [width, height].map(|side| side.parse().expect("a number"));
    for moves in var("MADE_UP", "mouse").split(',') {
        let desk = Desk::sized((size[0], size[1]));
        let (_show, view, _net) = seen_on(&desk, moves, straight).await;
        tokio::time::sleep(SECOND).await;
        // So many steps to the button of the full screen.
        if let Ok(steps) = std::env::var("FULL") {
            (0..steps.parse().expect("a number")).for_each(|_: u32| desk.key(TAB));
            desk.key(ENTER);
            // Until the bar is gone.
            tokio::time::sleep(4 * SECOND).await;
        }
        let look = desk.look().expect("a view");
        let own = view.process.id();
        // The first thread draws. Whatever else it takes is the network.
        let all = || {
            let first = format!("{own}/task/{own}");
            [own.to_string(), first, desk.server.id().to_string()].map(spent)
        };
        let before = all();
        tokio::time::sleep(Duration::from_secs_f64(lasts)).await;
        let after = all();
        let [own, first, display] = [0, 1, 2].map(|n| (after[n] - before[n]) / lasts);
        println!(
            "{moves} {}x{}: view {own:.1} ms/s ({first:.1} draw), display {display:.1} ms/s, {} KiB",
            look.width,
            look.height,
            own_memory(&view)
        );
    }
}
