// SPDX-License-Identifier: GPL-3.0-only

//! The real screen of one display, seen by the real view on another one. With `DESKWEAVE_TEST_SCREEN=x11` that is an Xvfb,
//! with `wayland` a sway without a screen. The view is on an Xvfb both times. In one test sway has a view, too.

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use x11rb::connection::Connection as _;
use x11rb::protocol::randr::{ConnectionExt as _, MonitorInfo, Rotation};
use x11rb::protocol::xproto::*;
use x11rb::wrapper::ConnectionExt as _;

use super::on_x11::{BAR, CORAL, Desk, ENTER, Look, TAB, has};
use super::*;

const GROUND: u32 = 0x33_6699;
const BLUE: u32 = 0xff;
/// What is beside the picture in a light view.
const NOTHING: u32 = 0xe4_e3df;
const RIGHT: u32 = 0xff53;
/// So far the picture moves with an arrow key.
const STEP: i16 = 60;

async fn seen_from(shown: &str, desk: &Desk) -> (End, End) {
    let (mut show, mut view) = begun(shown, desk).await;
    are_connected(&mut show, &mut view).await;
    (show, view)
}

async fn begun(shown: &str, desk: &Desk) -> (End, End) {
    desk.manage();
    let mut show = End::begin(Role::Show, "", None, Some(shown), 1.0, json!({})).await;
    let view = End::begin(Role::View, "", None, Some(&desk.name), 1.0, json!(blocks()));
    let mut view = view.await;
    let port = view.port;
    introduce(&mut show, &mut view, port).await;
    (show, view)
}

/// One colour, and a blue square as the pointer that hangs at its middle.
fn furnish(shown: &Desk) {
    let conn = &shown.conn;
    let id = || conn.generate_id().expect("id");
    let (shape, pen, cursor) = (id(), id(), id());
    conn.create_pixmap(1, shape, shown.root, 16, 16)
        .expect("shape");
    let aux = CreateGCAux::new().foreground(1);
    conn.create_gc(pen, shape, &aux).expect("pen");
    let all = Rectangle {
        x: 0,
        y: 0,
        width: 16,
        height: 16,
    };
    conn.poly_fill_rectangle(shape, pen, &[all]).expect("draw");
    conn.create_cursor(cursor, shape, shape, 0, 0, u16::MAX, 0, 0, 0, 8, 8)
        .expect("cursor");
    let aux = ChangeWindowAttributesAux::new()
        .background_pixel(GROUND)
        .cursor(cursor);
    conn.change_window_attributes(shown.root, &aux)
        .expect("set");
    conn.clear_area(false, shown.root, 0, 0, 0, 0)
        .expect("clear");
    conn.sync().expect("sync");
}

/// As when somebody pulls the cable of it.
fn unplug(shown: &Desk) {
    let conn = &shown.conn;
    let all = conn.randr_get_screen_resources(shown.root).expect("ask");
    let crtc = all.reply().expect("displays").crtcs[0];
    let none = Rotation::ROTATE0;
    conn.randr_set_crtc_config(
        crtc,
        x11rb::CURRENT_TIME,
        x11rb::CURRENT_TIME,
        0,
        0,
        0,
        none,
        &[],
    )
    .expect("ask")
    .reply()
    .expect("no mode");
}

#[tokio::test]
async fn the_pointer_is_where_it_is_and_the_end_of_a_display_is_one() {
    if !has(
        "x11",
        "the_pointer_is_where_it_is_and_the_end_of_a_display_is_one",
    ) {
        return;
    }
    let (shown, desk) = (Desk::new(), Desk::new());
    furnish(&shown);
    shown.point(100, 100);
    let (mut show, mut view) = seen_from(&shown.name, &desk).await;
    let limit = 10 * SECOND;
    // Its four corners, and what is beside them.
    let is_at = |look: &Look, x: i16, y: i16| {
        [(-8, -9), (-8, 8), (7, -9), (7, 8)].iter().all(|(dx, dy)| {
            let inside = dy.clamp(&-8, &7);
            look.at(x + dx, BAR + y + inside) == BLUE && look.at(x + dx, BAR + y + dy) == GROUND
        })
    };
    // The display is larger than nine tenths of its like: at first all of it is there, smaller. The pointer is not smaller.
    let is_whole = |look: &Look| look.width == 1363 && is_at(look, 85, 85);
    desk.shows("the pointer", limit, is_whole).await;
    desk.key(TAB);
    desk.key(ENTER);
    desk.shows("each dot", limit, |look| is_at(look, 100, 100))
        .await;
    shown.point(300, 200);
    let there = desk
        .shows("the pointer there", limit, |look| is_at(look, 300, 200))
        .await;
    assert_eq!(there.at(100, BAR + 100), GROUND);

    // The picture is larger than the view.
    desk.key(RIGHT);
    desk.shows("a moved picture", limit, |look| {
        is_at(look, 300 - STEP, 200)
    })
    .await;
    // Beside the part that is seen.
    shown.point(20, 200);
    let is_away = |look: &Look| look.at(300 - STEP, BAR + 200) == GROUND;
    desk.shows("no pointer", limit, is_away).await;
    shown.point(400, 300);
    desk.shows("the pointer again", limit, |look| {
        is_at(look, 400 - STEP, 300)
    })
    .await;

    unplug(&shown);
    assert_eq!(show.ends().await, "display_gone");
    assert_eq!(view.ends().await, "display_gone");
}

#[tokio::test]
async fn after_a_logout_both_know_why_it_is_over() {
    if !has("x11", "after_a_logout_both_know_why_it_is_over") {
        return;
    }
    for shown_goes in [true, false] {
        let (mut shown, mut desk) = (Desk::new(), Desk::new());
        furnish(&shown);
        let (mut show, mut view) = seen_from(&shown.name, &desk).await;
        desk.shows("a picture", 10 * SECOND, |look| look.has_no_card())
            .await;
        let gone = if shown_goes { &mut shown } else { &mut desk };
        gone.log_out();
        let begin = Instant::now();
        assert_eq!(view.ends().await, "display_gone");
        let to_show = if shown_goes { "display_gone" } else { "closed" };
        assert_eq!(show.ends().await, to_show);
        assert!(begin.elapsed() < SECOND, "{:?}", begin.elapsed());
        view.is_gone_within(3 * SECOND).await;
    }
}

/// While nobody can see the view, no picture is fetched, but the desktop is still heard. Otherwise an X server would keep all
/// that it tells, and this would end with `hidden` after half a minute.
#[tokio::test]
async fn a_logout_is_heard_while_the_view_is_covered() {
    if !has("x11", "a_logout_is_heard_while_the_view_is_covered") {
        return;
    }
    let (mut shown, desk) = (Desk::new(), Desk::new());
    furnish(&shown);
    let (mut show, mut view) = seen_from(&shown.name, &desk).await;
    desk.shows("a picture", 10 * SECOND, |look| look.has_no_card())
        .await;
    desk.cover();
    // As something is new, the program waits for the view, and not for the desktop.
    for place in [50, 60] {
        shown.point(place, place);
        tokio::time::sleep(SECOND).await;
    }
    shown.log_out();
    let begin = Instant::now();
    assert_eq!(show.ends().await, "display_gone");
    assert_eq!(view.ends().await, "display_gone");
    assert!(begin.elapsed() < 10 * SECOND, "{:?}", begin.elapsed());
}

/// One more display of the same desktop, all in one colour. Or it goes away.
fn display(shown: &Desk, name: &str, place: Option<(i16, u16, u16, u32)>) {
    let conn = &shown.conn;
    let atom = conn.intern_atom(false, name.as_bytes()).expect("ask");
    let name = atom.reply().expect("a name").atom;
    let Some((x, width, height, colour)) = place else {
        let gone = conn.randr_delete_monitor(shown.root, name).expect("ask");
        return gone.check().expect("it was there");
    };
    let window = conn.generate_id().expect("id");
    let aux = CreateWindowAux::new()
        .background_pixel(colour)
        .override_redirect(1);
    let class = WindowClass::INPUT_OUTPUT;
    conn.create_window(
        0, window, shown.root, x, 0, width, height, 0, class, 0, &aux,
    )
    .expect("a window");
    conn.map_window(window).expect("map");
    let all = conn.randr_get_screen_resources(shown.root).expect("ask");
    // With an output of its own the display is not there twice.
    let outputs = all.reply().expect("displays").outputs;
    let monitor = MonitorInfo {
        name,
        primary: x == 0,
        automatic: false,
        x,
        y: 0,
        width,
        height,
        width_in_millimeters: 100,
        height_in_millimeters: 100,
        outputs: outputs.into_iter().take(usize::from(x == 0)).collect(),
    };
    let set = conn.randr_set_monitor(shown.root, monitor).expect("ask");
    set.check().expect("a display");
}

#[tokio::test]
async fn who_looks_goes_from_one_screen_to_the_next() {
    if !has("x11", "who_looks_goes_from_one_screen_to_the_next") {
        return;
    }
    let (shown, desk) = (Desk::new(), Desk::new());
    let colours = [0x12_3456, 0x65_4321, 0x34_1256];
    // As they do not stand in this order, and one has another size.
    display(&shown, "third", Some((1000, 600, 500, colours[2])));
    display(&shown, "first", Some((0, 500, 400, colours[0])));
    display(&shown, "second", Some((500, 500, 400, colours[1])));
    let (mut show, mut view) = begun(&shown.name, &desk).await;
    let said = [
        FromMedia::Connected,
        FromMedia::Screens { of: 3 },
        FromMedia::Drawing,
    ];
    for word in said {
        assert_eq!(
            show.hear().await,
            word,
            "the service knows it before a picture leaves"
        );
    }
    let limit = 10 * SECOND;
    let is =
        |n: usize| move |look: &Look| look.has_no_card() && look.at(200, BAR + 200) == colours[n];
    desk.shows("the main one", limit, is(0)).await;
    desk.key(TAB);
    for n in [1, 2, 0, 1] {
        // Nothing moves there, so only the wish can bring it.
        desk.key(ENTER);
        desk.shows("the next one", 3 * SECOND, is(n)).await;
        tokio::time::sleep(SECOND / 2).await;
    }
    // One that is gone is passed over.
    display(&shown, "third", None);
    desk.key(ENTER);
    desk.shows("the one after it", 3 * SECOND, is(0)).await;
    // The one that is seen goes: no other one takes its place.
    display(&shown, "first", None);
    assert_eq!(show.ends().await, "display_gone");
    assert_eq!(view.ends().await, "display_gone");
}

/// Which marks of the bar are full, counted from 0, where so many screens are to choose from.
fn full_marks(look: &Look, of: i16, scale: i16) -> Vec<i16> {
    // From the right: "Close", the one for full screen, and the one with the marks.
    let right = 8 + super::wide("close") as i16 + 28 + 12 + 46 + 12;
    let left = look.width as i16 - (right + 44 + 18 * (of - 1)) * scale;
    let ground = look.at(left + 8 * scale, 14 * scale);
    let is = |n: &i16| look.at(left + (22 + 18 * n) * scale, 24 * scale - 2) != ground;
    (0..of).filter(is).collect()
}

/// With the most screens there can be, tall and flat ones among them, and also where all is twice as large.
#[tokio::test]
async fn nine_screens_are_chosen_with_the_mouse() {
    if !has("x11", "nine_screens_are_chosen_with_the_mouse") {
        return;
    }
    for scale in [1, 2] {
        let (shown, desk) = (Desk::new(), Desk::new());
        for n in 0..9_u16 {
            let (width, height) = [(900, 700), (170, 900), (1000, 120)][usize::from(n % 3)];
            let place = (n as i16 * 60, width, height, 0x20_4010 + u32::from(n));
            display(&shown, &format!("m{n}"), Some(place));
        }
        desk.manage();
        desk.set_scale(100 * scale as u32);
        let mut show = End::begin(Role::Show, "", None, Some(&shown.name), 1.0, json!({})).await;
        let words = json!(blocks());
        let mut view = End::begin(Role::View, "", None, Some(&desk.name), 1.0, words).await;
        let port = view.port;
        introduce(&mut show, &mut view, port).await;
        // From the right, as in `full_marks`.
        let full = 8 + super::wide("close") as i16 + 28 + 12 + 23;
        let marks = full + 23 + 12 + 94;
        let at = |look: &Look, from_right: i16| look.width as i16 - from_right * scale;
        let mark = |look: &Look| full_marks(look, 9, scale);
        let limit = 10 * SECOND;
        let first = desk.shows("the first one", limit, |look| {
            look.has_no_card() && mark(look) == [0]
        });
        let first = first.await;
        for n in 1..=10 {
            desk.click_on_it(at(&first, marks), 24 * scale);
            let next = desk
                .shows("the next one", limit, |look| mark(look) == [n % 9])
                .await;
            assert_eq!((next.width, next.height), (first.width, first.height));
        }
        desk.click_on_it(at(&first, full), 24 * scale);
        let large = desk
            .shows("full screen", limit, |look| look.width == 1600)
            .await;
        // There the bar comes when the mouse is at the edge.
        desk.point(700, 0);
        desk.shows("the bar", limit, |look| mark(look) == [1]).await;
        desk.click_on_it(at(&large, marks), 24 * scale);
        desk.shows("the next one", limit, |look| mark(look) == [2])
            .await;
    }
}

struct Sway {
    process: Child,
    folder: tempfile::TempDir,
}

impl Drop for Sway {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

impl Sway {
    async fn new() -> Self {
        Self::with(1).await
    }

    async fn with(displays: usize) -> Self {
        let folder = tempfile::tempdir().expect("a folder");
        let only_ours = fs::Permissions::from_mode(0o700);
        fs::set_permissions(folder.path(), only_ours).expect("only ours");
        let config = folder.path().join("sway.conf");
        fs::write(
            &config,
            "xwayland disable\ndefault_border none\noutput * resolution 640x480\n",
        )
        .expect("write");
        let process = Command::new("setpriv")
            .args(["--pdeathsig", "KILL", "sway", "--unsupported-gpu", "-c"])
            .arg(&config)
            .env("XDG_RUNTIME_DIR", folder.path())
            .env("HOME", folder.path())
            .env("WLR_BACKENDS", "headless")
            .env("WLR_RENDERER", "pixman")
            .env("WLR_LIBINPUT_NO_DEVICES", "1")
            .env("WLR_HEADLESS_OUTPUTS", displays.to_string())
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DISPLAY")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start sway");
        let sway = Self { process, folder };
        let end = Instant::now() + 20 * SECOND;
        while sway.socket("wayland-").is_none() || !sway.says(&["-t", "get_version"]) {
            assert!(Instant::now() < end, "no desktop");
            tokio::time::sleep(SECOND / 20).await;
        }
        sway
    }

    fn socket(&self, name: &str) -> Option<PathBuf> {
        let files = fs::read_dir(self.folder.path()).expect("read").flatten();
        let mut paths = files.map(|file| file.path());
        paths.find(|path| {
            let file = path.file_name().expect("a name").to_string_lossy();
            file.starts_with(name) && !file.ends_with(".lock")
        })
    }

    fn says(&self, words: &[&str]) -> bool {
        let Some(socket) = self.socket("sway-ipc.") else {
            return false;
        };
        let mut swaymsg = Command::new("swaymsg");
        let said = swaymsg.arg("-s").arg(socket).args(words).output();
        said.expect("swaymsg runs").status.success()
    }
}

/// That it goes off while somebody looks is not always told by a sway 1.9.
#[tokio::test]
async fn a_display_of_sway_that_is_off_has_a_card_until_it_is_on() {
    if !has(
        "wayland",
        "a_display_of_sway_that_is_off_has_a_card_until_it_is_on",
    ) {
        return;
    }
    let (sway, desk) = (Sway::new().await, Desk::new());
    assert!(sway.says(&["output", "*", "power", "off"]));
    let shown = sway.socket("wayland-").expect("it is there");
    let (_show, mut view) = seen_from(shown.to_str().expect("a plain name"), &desk).await;
    let is_off = |look: &Look| look.has_card("screen_off");
    desk.shows("that it is off", 10 * SECOND, is_off).await;
    assert!(sway.says(&["output", "*", "power", "on"]));
    // A sway without a screen gives a picture only when something is drawn after somebody asked for one.
    let draws = async || {
        loop {
            assert!(sway.says(&["exec", "swaynag -m on"]));
            tokio::time::sleep(SECOND).await;
        }
    };
    let is_on = |look: &Look| look.has_no_card() && (look.width, look.height) == (640, 528);
    let first = tokio::select! {
        first = desk.shows("its picture", 10 * SECOND, is_on) => first,
        () = draws() => unreachable!(),
    };
    // And it is not the only one.
    let is_new = |look: &Look| is_on(look) && look.dots != first.dots;
    tokio::select! {
        _ = desk.shows("the next one", 10 * SECOND, is_new) => {}
        () = draws() => {}
    }
    view.tell(&ToMedia::Stop).await;
    view.is_gone_within(SECOND).await;
}

/// The second and the third are dark: then there is no picture that could say which one it is.
#[tokio::test]
async fn who_looks_goes_from_one_display_of_sway_to_the_next() {
    if !has(
        "wayland",
        "who_looks_goes_from_one_display_of_sway_to_the_next",
    ) {
        return;
    }
    let (sway, desk) = (Sway::with(3).await, Desk::new());
    // A new sway puts them in another order.
    for (name, x) in [
        ("HEADLESS-2", "4000"),
        ("HEADLESS-3", "8000"),
        ("HEADLESS-1", "0"),
    ] {
        assert!(sway.says(&["output", name, "pos", x, "0"]));
    }
    for name in ["HEADLESS-2", "HEADLESS-3"] {
        assert!(sway.says(&["output", name, "power", "off"]));
    }
    let shown = sway.socket("wayland-").expect("it is there");
    let shown = shown.to_str().expect("a plain name");
    let (mut show, _view) = begun(shown, &desk).await;
    assert_eq!(show.hear().await, FromMedia::Connected);
    assert_eq!(show.hear().await, FromMedia::Screens { of: 3 });
    let limit = 10 * SECOND;
    let is_light = |look: &Look| look.has_no_card() && full_marks(look, 3, 1) == [0];
    desk.shows("the first", limit, is_light).await;
    desk.key(TAB);
    for round in 0..2 {
        for n in [1, 2] {
            desk.key(ENTER);
            let is_dark =
                |look: &Look| look.has_card("screen_off") && full_marks(look, 3, 1) == [n];
            desk.shows(&format!("dark, {round} {n}"), limit, is_dark)
                .await;
        }
        desk.key(ENTER);
        desk.shows("the first again", limit, is_light).await;
    }
}

/// The view itself on Wayland: on sway stands one of a made-up screen, and the other one shows what is on sway.
#[tokio::test]
async fn a_view_on_sway_draws_only_what_changed_and_nothing_is_wrong() {
    if !has(
        "wayland",
        "a_view_on_sway_draws_only_what_changed_and_nothing_is_wrong",
    ) {
        return;
    }
    let (sway, desk) = (Sway::new().await, Desk::new());
    let shown = sway.socket("wayland-").expect("it is there");
    let shown = shown.to_str().expect("a plain name");
    let mut far = End::begin(Role::Show, "typing", None, None, 1.0, json!({})).await;
    let words = json!(blocks());
    let mut view = End::begin(Role::View, "typing", None, Some(shown), 1.0, words).await;
    let net = Net::between(far.port, view.port, None);
    introduce(&mut far, &mut view, net.port).await;
    are_connected(&mut far, &mut view).await;
    let _seen = seen_from(shown, &desk).await;

    // 1920 x 1080 in the 640 x 432 below its bar: a third of it, and in the middle.
    let top = 2 * BAR + (432 - 360) / 2;
    let number = |look: &Look| look.at(10, top + 10);
    let is_right = |look: &Look| {
        (look.width, look.height) == (640, 528)
            && look.at(2, BAR + 2) == CORAL
            && look.at(2, 2 * BAR - 1) == CORAL
            && look.at(2, top - 1) == NOTHING
            && (1..5000).contains(&number(look))
            && look.at(300, top + 359) != NOTHING
            && look.at(300, top + 360) == NOTHING
    };
    let first = desk.shows("its picture", 10 * SECOND, is_right).await;
    let is_later = |look: &Look| is_right(look) && number(look) > number(&first) + 5;
    desk.shows("newer ones", 5 * SECOND, is_later).await;

    net.is_cut.store(true, Ordering::Relaxed);
    tokio::time::sleep(SECOND).await;
    let parts = desk.look().expect("a view");
    assert!(is_right(&parts), "it is not old yet");
    // Another size and back: then all of it is drawn anew.
    assert!(sway.says(&["output", "*", "scale", "2"]));
    let is_other = |look: &Look| look.at(2, 2 * BAR + 2) == CORAL;
    desk.shows("another scale", 2 * SECOND, is_other).await;
    assert!(sway.says(&["output", "*", "scale", "1"]));
    let is_same = |look: &Look| look.dots == parts.dots;
    desk.shows("the same", 2 * SECOND, is_same).await;
}

#[tokio::test]
async fn after_a_logout_from_sway_both_know_why_it_is_over() {
    if !has(
        "wayland",
        "after_a_logout_from_sway_both_know_why_it_is_over",
    ) {
        return;
    }
    let (mut sway, desk) = (Sway::new().await, Desk::new());
    let shown = sway.socket("wayland-").expect("it is there");
    let (mut show, mut view) = seen_from(shown.to_str().expect("a plain name"), &desk).await;
    let _ = sway.process.kill();
    assert_eq!(show.ends().await, "display_gone");
    assert_eq!(view.ends().await, "display_gone");
}
