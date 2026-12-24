// SPDX-License-Identifier: GPL-3.0-only
//! What a press, a key and a hand do in each situation, and that everything the state says is really
//! there. The other drawn tests search for parts by name; here a part that is not found is a failure.
#[allow(dead_code)] // the example and `drawn.rs` use the rest of it
mod made_up;

use deskweave_ui::state::{COLOURS, Known, Open, Other, Step, View, view};
use deskweave_ui::words::{ICON, JUST_CONNECTED, NO_PANEL};
use deskweave_ui::{App, Do, LineKind, Look, Page, Place, Switch, Theme, Tone, show, window};
use i_slint_backend_testing::{ElementHandle, ElementQuery, mock_elapsed_time};
use slint::platform::{Key, PointerEventButton::Left, WindowEvent};
use slint::{Color, ComponentHandle, LogicalPosition, PhysicalSize, Rgba8Pixel, SharedPixelBuffer};
use std::{cell::RefCell, collections::HashSet, rc::Rc, time::Duration};

const SIZES: [(u32, u32); 6] = [
    (1400, 860),
    (1060, 640),
    (760, 620),
    (600, 680),
    (380, 680),
    (380, 480),
];
/// High enough that no side has to scroll.
const HIGH: (u32, u32) = (1060, 860);

#[derive(Clone, Copy, Debug)]
struct Rect {
    x: f32,
    y: f32,
    right: f32,
    bottom: f32,
}

impl Rect {
    fn of(e: &ElementHandle) -> Self {
        let (at, size) = (e.absolute_position(), e.size());
        Self {
            x: at.x,
            y: at.y,
            right: at.x + size.width,
            bottom: at.y + size.height,
        }
    }
    fn middle(&self) -> LogicalPosition {
        LogicalPosition::new((self.x + self.right) / 2.0, (self.y + self.bottom) / 2.0)
    }
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1.01
}

struct Case {
    app: App,
    view: View,
    what: String,
    w: f32,
    h: f32,
    heard: Rc<RefCell<Vec<String>>>,
}

fn open(name: &str, theme: Theme, size: (u32, u32)) -> Case {
    let (known, open) = made_up::situation(name).expect("it is in the list");
    open_this(name, &known, &open, theme, size)
}

fn open_this(name: &str, known: &Known, open: &Open, theme: Theme, (w, h): (u32, u32)) -> Case {
    thread_local!(static READY: () = made_up::without_a_display());
    READY.with(|()| ());
    let app = window().unwrap();
    app.global::<Look>().set_theme(theme);
    app.window().set_size(PhysicalSize::new(w, h));
    show(&app, view(known, open));
    app.show().unwrap();
    mock_elapsed_time(Duration::from_millis(600)); // so long nothing is accepted
    let heard = Rc::new(RefCell::new(Vec::new()));
    let (acts, places) = (heard.clone(), heard.clone());
    app.global::<Do>()
        .on_act(move |act, of| acts.borrow_mut().push(format!("{act:?} {of}")));
    app.global::<Do>()
        .on_placed(move |id, to| places.borrow_mut().push(format!("{id} {to:?}")));
    Case {
        app,
        view: view(known, open),
        what: format!("{name}-{theme:?}-{w}x{h}"),
        w: w as f32,
        h: h as f32,
        heard,
    }
}

fn each(sizes: &[(u32, u32)], check: impl Fn(&Case)) {
    for name in made_up::NAMES {
        for size in sizes {
            check(&open(name, Theme::Light, *size));
        }
    }
}

impl Case {
    /// The search gives some elements twice.
    fn once(&self, found: impl Iterator<Item = ElementHandle>) -> Vec<ElementHandle> {
        let mut seen = HashSet::new();
        found
            .filter(|e| {
                seen.insert(format!(
                    "{:?} {:?} {:?}",
                    e.id(),
                    e.absolute_position(),
                    e.size()
                ))
            })
            .collect()
    }
    fn any(&self, kind: &str) -> Vec<ElementHandle> {
        let all = ElementQuery::from_root(&self.app).match_descendants();
        self.once(all.match_inherits(kind).find_all().into_iter())
    }
    fn by_id(&self, id: &str) -> Vec<ElementHandle> {
        self.once(ElementHandle::find_by_element_id(&self.app, id))
    }
    /// What can be pressed and has words on it.
    fn buttons(&self) -> Vec<(String, Rect)> {
        let lists: Vec<_> = self
            .any("Choice")
            .iter()
            .map(|e| e.absolute_position())
            .collect();
        self.any("Pressable")
            .iter()
            .filter(|e| !lists.contains(&e.absolute_position()))
            .filter_map(|e| Some((words_in(e)?, Rect::of(e))))
            .collect()
    }
    fn send(&self, event: WindowEvent) {
        self.app.window().dispatch_event(event);
    }
    fn key(&self, key: Key) {
        self.send(WindowEvent::KeyPressed { text: key.into() });
        self.send(WindowEvent::KeyReleased { text: key.into() });
    }
    fn point(&self, position: LogicalPosition) {
        self.send(WindowEvent::PointerMoved { position });
    }
    fn press(&self, position: LogicalPosition) -> Vec<String> {
        let button = Left;
        self.point(position);
        self.send(WindowEvent::PointerPressed { position, button });
        self.send(WindowEvent::PointerReleased { position, button });
        self.heard.take()
    }
    fn draw(&self) -> Picture {
        Picture(self.app.window().take_snapshot().unwrap())
    }
    /// What lies below such a window is not found.
    fn scrolls(&self) -> bool {
        self.h < 860.0 && self.view.page == Page::Side
    }
    fn left_of_side(&self) -> f32 {
        match self.w {
            ..=640.0 => 0.0,
            ..=860.0 => self.w - 340.0,
            _ => self.w - 380.0,
        }
    }
    fn margin(&self) -> f32 {
        match self.w {
            ..=640.0 => 18.0,
            ..=860.0 => 22.0,
            _ => 28.0,
        }
    }
}

fn words_in(e: &ElementHandle) -> Option<String> {
    let words = e.query_descendants().match_inherits("Words").find_first()?;
    Some(words.accessible_label()?.to_string()).filter(|w| !w.is_empty())
}

struct Picture(SharedPixelBuffer<Rgba8Pixel>);

impl Picture {
    fn at(&self, x: f32, y: f32) -> [u8; 3] {
        let p = self.0.as_slice()[y as usize * self.0.width() as usize + x as usize];
        [p.r, p.g, p.b]
    }
    /// How many pixels are to be told from those in the other picture.
    fn differs(&self, o: &Self) -> usize {
        let all = self.0.as_slice().iter().zip(o.0.as_slice());
        all.filter(|(a, b)| a != b && contrast([a.r, a.g, a.b], [b.r, b.g, b.b]) > 1.5)
            .count()
    }
}

fn rgb(c: Color) -> [u8; 3] {
    [c.red(), c.green(), c.blue()]
}

fn contrast(a: [u8; 3], b: [u8; 3]) -> f32 {
    let light = |c: [u8; 3]| {
        let [r, g, b] = c.map(|v| {
            let v = f32::from(v) / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
    };
    let (a, b) = (light(a), light(b));
    a.max(b) / a.min(b)
}

/// Every button with words, and what it says when it is pressed. Written out, because whoever mixes up
/// two of them in `state.rs` would else change the test with it: "No" must never accept a stranger.
const BUTTONS: &[(&str, &[(&str, &str)])] = &[
    (
        "code",
        &[
            BACK,
            ("Yes, the same", "Same mac 9B4F 21C7"),
            ("No", "Differ "),
        ],
    ),
    (
        "found",
        &[BACK, ("Connect", "Connect mac"), ("Look again", "Look ")],
    ),
    ("looking", &[BACK, ("Connect a phone instead", "Phone ")]),
    ("waiting", &[BACK, ("Cancel", "Cancel ")]),
    (
        "what",
        &[
            BACK,
            ("Turn on all three", "All mac"),
            ("Let me choose", "Choose mac"),
        ],
    ),
    ("there", &[BACK, ("Later", "Done ")]),
    ("try", &[BACK, ("Skip", "Done ")]),
    ("worked", &[BACK, ("Done", "Done ")]),
    ("back", &[BACK, ("Done", "Done ")]),
    ("not-found", &[BACK, ("Try again", "Look "), A_PHONE]),
    ("port-taken", &[BACK, ("Try again", "Look "), A_PHONE]),
    ("typed", &[BACK, ("Try again", "Look "), A_PHONE]),
    ("no-answer", &[BACK, ("Try again", "Look ")]),
    ("clocks", &[BACK, ("Try again", "Look ")]),
    (
        "refused",
        &[BACK, ("Try again", "Look "), ("Back", "Cancel ")],
    ),
    (
        "asked-typing",
        &[BACK, ("Look", "Look "), ("Try again", "Look "), A_PHONE],
    ),
    (
        "another-there",
        &[BACK, ("Look", "Look "), ("Try again", "Look "), A_PHONE],
    ),
    (
        "another-clock",
        &[BACK, ("Look", "Look "), ("Try again", "Look "), A_PHONE],
    ),
    ("old-version", &[("Start again", "Resume ")]),
    ("differs", &[BACK, ("Try again", "Look ")]),
    (
        "add",
        &[
            BACK,
            ("Computer", "Look "),
            ("Phone", "Phone "),
            ("Back", "Cancel "),
        ],
    ),
    ("phone-steps", &[BACK, ("Back", "Add ")]),
    ("map-1", &[("Add a device", "Add ")]),
    ("map-2", &[]),
    ("map-3", &[]),
    ("map-5", &[]),
    ("moved", &[("Undo", "Undo ")]),
    ("forgotten", &[("Undo", "Undo ")]),
    ("pointer-there", &[]),
    ("nobody", &[]),
    ("paused", &[("Turn on again", "Resume ")]),
    ("device", &[ALL, SEND, FOLDER]),
    ("device-left", &[ALL, SEND, FOLDER]),
    ("phone", &[ALL, SEND]),
    (
        "messages",
        &[ALL, SEND, ("Open", "Message 9f3c2a7b1d5e6f80")],
    ),
    (
        "message",
        &[
            ALL,
            ("Send", "Answer 9f3c2a7b1d5e6f80 reply"),
            (
                "“\u{2068}Mark as read\u{2069}”",
                "Answer 9f3c2a7b1d5e6f80 1",
            ),
            ("“\u{2068}Mute\u{2069}”", "Answer 9f3c2a7b1d5e6f80 2"),
            ("Remove", "Answer 9f3c2a7b1d5e6f80 dismiss"),
            ("Back", "Open phone"),
        ],
    ),
    (
        "message-away",
        &[
            ALL,
            ("Remove", "Answer 9f3c2a7b1d5e6f80 dismiss"),
            ("Back", "Open phone"),
        ],
    ),
    ("working", &[ALL, SEND, FOLDER]),
    ("half", &[ALL, SEND, FOLDER]),
    ("over-there", &[ALL, SEND, FOLDER]),
    ("sending", &[ALL, ("Stop", "Stop ")]),
    ("counting", &[ALL, ("Stop", "Stop ")]),
    ("saving", &[ALL, ("Stop", "Stop ")]),
    ("empty-files", &[ALL, ("Stop", "Stop ")]),
    ("left-out", &[ALL, SEND, FOLDER]),
    (
        "folder-not-sent",
        &[ALL, ("Send the rest", "Rest "), SEND, FOLDER],
    ),
    ("drag", &[]),
    ("drag-to-nobody", &[]),
    ("drag-side", &[ALL, SEND, FOLDER]),
    ("no-folders", &[ALL, SEND]),
    ("coming", &[ALL, ("Stop", "Stop ")]),
    ("not-sent", &[ALL, ("Send the rest", "Rest "), SEND, FOLDER]),
    (
        "received",
        &[
            ALL,
            SEND,
            FOLDER,
            ("Show", "Reveal Invoice March.pdf"),
            ("Show", "Reveal site.old"),
            ("Show", "Reveal IMG_2041.jpg"),
        ],
    ),
    ("copied", &[ALL, SEND, FOLDER, ("Hide", "Copied ")]),
    ("picture", &[ALL, SEND, FOLDER]),
    ("picture-tall", &[ALL, SEND, FOLDER]),
    ("picture-tiny", &[ALL, SEND, FOLDER]),
    ("picture-unseen", &[ALL, SEND, FOLDER]),
    (
        "problem",
        &[ALL, ("Turn on", "Choice control on"), SEND, FOLDER],
    ),
    ("nothing-on", &[ALL]),
    ("not-here", &[ALL, ("Forget this device", "Forget kitchen")]),
    (
        "gone",
        &[ALL, ("OK", "None "), ("Forget this device", "Forget mac")],
    ),
    ("phone-gone", &[ALL, ("Forget this device", "Forget phone")]),
    ("no-network", &[]),
    (
        "no-network-device",
        &[ALL, ("Forget this device", "Forget mac")],
    ),
    ("paused-device", &[ALL, ("Turn on again", "Resume ")]),
    (
        "settings",
        &[
            ALL,
            ("Change", "Folder "),
            ("Turn off", "Pause "),
            ("Quit", "Quit "),
            ("Done", "Map "),
            ("Keys and help", "Keys "),
        ],
    ),
    (
        "no-panel",
        &[
            ALL,
            ("Change", "Folder "),
            ("Turn off", "Pause "),
            ("Quit", "Quit "),
            ("Done", "Map "),
            ("Keys and help", "Keys "),
        ],
    ),
    (
        "asked",
        &[
            ALL,
            ("Look", "Look "),
            ("Change", "Folder "),
            ("Turn off", "Pause "),
            ("Quit", "Quit "),
            ("Done", "Map "),
            ("Keys and help", "Keys "),
        ],
    ),
    ("keys", &[ALL, ("Back", "Settings ")]),
    (
        "edit",
        &[
            ALL,
            ("Done", "Open mac"),
            ("Forget this device", "Forget mac"),
        ],
    ),
    (
        "forget",
        &[ALL, ("Forget", "ForgetNow mac"), ("Keep it", "Open mac")],
    ),
];
const A_PHONE: (&str, &str) = ("Connect a phone instead", "Phone ");
const SEND: (&str, &str) = ("Send files", "Send ");
const FOLDER: (&str, &str) = ("Send a folder", "SendFolder ");
const ALL: (&str, &str) = ("All devices", "Map ");
const BACK: (&str, &str) = ("All devices", "Cancel ");

#[test]
fn every_button_says_what_it_does() {
    let listed: HashSet<_> = BUTTONS.iter().map(|b| b.0).collect();
    assert_eq!(
        listed,
        made_up::NAMES.iter().copied().collect(),
        "each situation"
    );
    for (name, expected) in BUTTONS {
        for size in SIZES {
            let c = open(name, Theme::Light, size);
            let mut found = c.buttons();
            found.sort_by(|a, b| a.0.cmp(&b.0));
            let mut expected: Vec<_> = expected.iter().collect();
            expected.sort_by_key(|b| b.0);
            if c.scrolls() {
                let mut left: Vec<_> = found.iter().map(|f| &*f.0).collect();
                let mut is_there = |word| {
                    left.iter()
                        .position(|w| *w == word)
                        .map(|at| left.remove(at))
                };
                expected.retain(|b| is_there(b.0).is_some());
            }
            assert_eq!(
                found.iter().map(|b| &*b.0).collect::<Vec<_>>(),
                expected.iter().map(|b| b.0).collect::<Vec<_>>(),
                "{}",
                c.what
            );
            for ((text, r), (_, says)) in found.into_iter().zip(expected) {
                if r.bottom <= c.h {
                    assert_eq!(c.press(r.middle()), [*says], "{}: {text}", c.what);
                } else {
                    assert!(
                        size.1 < 860 && c.app.get_page() == Page::Side,
                        "{}: {text} is not in sight",
                        c.what
                    );
                }
            }
        }
    }
}

#[test]
fn every_switch_and_icon_says_what_it_does() {
    each(&[HIGH, (600, 860)], |c| {
        let press_all = |kind: &str| -> Vec<String> {
            let mut all: Vec<_> = c.any(kind).iter().map(Rect::of).collect();
            all.sort_by(|a, b| (a.y, a.x).partial_cmp(&(b.y, b.x)).unwrap());
            all.iter().flat_map(|r| c.press(r.middle())).collect()
        };
        let name = c.what.split("-Light").next().unwrap();
        let lines = c.view.right.lines.iter();
        let states: Vec<_> = lines
            .filter(|l| l.kind == LineKind::Switch)
            .map(|l| l.state)
            .collect();
        let words = match name {
            "phone" | "messages" | "no-folders" => &["notifications", "clipboard", "files"][..],
            "what" => &["drag"],
            _ => &["control", "clipboard", "files", "drag", "be-controlled"],
        };
        let to = |state: &Switch| if *state == Switch::Off { "on" } else { "off" };
        let switches = match name {
            "settings" | "no-panel" | "asked" => ["AtLogin ", "Icon ", "SwapControl "]
                .into_iter()
                .map(String::from)
                .collect(),
            _ if states.is_empty() => vec![],
            _ => {
                assert_eq!(states.len(), words.len(), "{}", c.what);
                let both = words.iter().zip(&states);
                both.map(|(word, state)| format!("Choice {word} {}", to(state)))
                    .collect()
            }
        };
        assert_eq!(press_all("Toggle"), switches, "{}", c.what);
        let edit = c.view.can_edit.then_some("Edit ");
        let icons: Vec<&str> = match c.view.page {
            Page::Pair => vec!["Close "],
            Page::Map => vec!["Add ", "Settings ", "Close "],
            Page::Side if c.w > 640.0 => ["Add ", "Settings "]
                .into_iter()
                .chain(edit)
                .chain(["Close "])
                .collect(),
            Page::Side => edit.into_iter().chain(["Close "]).collect(),
        };
        assert_eq!(press_all("IconButton"), icons, "{}", c.what);
    });
}

#[test]
fn escape_goes_back() {
    each(&[(1060, 640), (380, 480)], |c| {
        c.key(Key::Escape);
        let back = match c.view.page {
            Page::Map => vec![],
            Page::Side => vec!["Map "],
            Page::Pair => vec!["Cancel "], // counts as "the codes differ", never as a yes
        };
        assert_eq!(c.heard.take(), back, "{}", c.what);
    });
}

/// Goes round with Tab, until it is where it began, and gives a picture of each step.
fn round(c: &Case) -> Vec<Picture> {
    let mut seen: Vec<Picture> = vec![];
    loop {
        c.key(Key::Tab);
        let now = c.draw();
        let again = |first: &Picture| first.0.as_slice() == now.0.as_slice();
        if seen.first().is_some_and(again) {
            return seen;
        }
        seen.push(now);
        assert!(seen.len() < 40, "{}: Tab finds no end", c.what);
    }
}

/// One situation for each kind of thing that can be reached.
fn the_keyboard_reaches_and_shows(theme: Theme) {
    let names = [
        "add",
        "code",
        "map-5",
        "moved",
        "forgotten",
        "sending",
        "problem",
        "not-here",
        "settings",
        "edit",
    ];
    let mut hidden = vec![];
    for name in names {
        let c = open(name, theme, HIGH);
        let count = c.any("Pressable").len() + c.any("Grab").len() + c.any("Field").len();
        let without = c.draw();
        let round = round(&c);
        assert_eq!(round.len(), count, "{}", c.what);
        for (step, picture) in round.iter().enumerate() {
            let marked = picture.differs(&without);
            if marked < 100 {
                hidden.push(format!("{}: step {} ({marked})", c.what, step + 1));
            }
        }
    }
    assert!(hidden.is_empty(), "not to be seen: {hidden:#?}");
}
#[test]
fn the_keyboard_reaches_and_shows_everything_in_light() {
    the_keyboard_reaches_and_shows(Theme::Light);
}
#[test]
fn the_keyboard_reaches_and_shows_everything_in_dark() {
    the_keyboard_reaches_and_shows(Theme::Dark);
}

#[test]
fn a_list_is_chosen_from() {
    let words = [
        (Place::Left, "on the left"),
        (Place::Right, "on the right"),
        (Place::Above, "above"),
        (Place::Below, "below"),
        (Place::Nowhere, "nowhere"),
    ];
    let looks = [
        (Theme::System, "Like the system"),
        (Theme::Light, "Light"),
        (Theme::Dark, "Dark"),
    ];
    let check = |c: &Case, act: &str, at: usize, count: usize, word: &str| {
        let list = &c.any("Choice")[0];
        assert_eq!(words_in(list).unwrap(), word, "{}", c.what);
        let r = Rect::of(list);
        for i in 0..count {
            assert_eq!(c.press(r.middle()), [""; 0], "it only opens the list");
            let row = r.bottom + 4.0 + 5.0 + 32.0 * i as f32 + 16.0;
            let heard = c.press(LogicalPosition::new(r.x + 40.0, row));
            assert_eq!(heard, [format!("{act} {i}")], "{}", c.what);
        }
        // An arrow opens it, the next one moves in it, and Enter chooses.
        let opened = (0..30).any(|_| {
            c.key(Key::Tab);
            let before = c.draw().0;
            c.key(Key::DownArrow);
            let now = c.draw().0;
            let pixels = before.as_slice().iter().zip(now.as_slice());
            pixels.filter(|(a, b)| a != b).count() > 5000 // more than a cursor in a field
        });
        assert!(opened, "{}: no arrow opens the list", c.what);
        c.key(Key::DownArrow);
        c.key(Key::Return);
        let next = (at + 1).min(count - 1);
        assert_eq!(c.heard.take(), [format!("{act} {next}")], "{}", c.what);
    };
    for (at, (place, word)) in words.into_iter().enumerate() {
        let (mut known, open) = made_up::situation("edit").unwrap();
        known.devices[0].place = place;
        check(
            &open_this("edit", &known, &open, Theme::Light, HIGH),
            "Place",
            at,
            5,
            word,
        );
    }
    for (at, (theme, word)) in looks.into_iter().enumerate() {
        let (mut known, open) = made_up::situation("settings").unwrap();
        known.theme = theme;
        check(
            &open_this("settings", &known, &open, Theme::Light, HIGH),
            "Theme",
            at,
            3,
            word,
        );
    }
}

#[test]
fn the_colour_that_is_pressed_is_the_one_that_is_meant() {
    for (chosen, tone) in COLOURS.into_iter().enumerate() {
        let (mut known, open) = made_up::situation("edit").unwrap();
        known.devices[0].tone = tone;
        let c = open_this("edit", &known, &open, Theme::Light, HIGH);
        let mut dots: Vec<_> = c.any("Pressable").iter().map(Rect::of).collect();
        dots.retain(|r| near(r.right - r.x, 28.0) && near(r.bottom - r.y, 28.0));
        dots.sort_by(|a, b| a.x.total_cmp(&b.x));
        assert_eq!(dots.len(), COLOURS.len());
        let picture = c.draw();
        for (i, (r, tone)) in dots.iter().zip(COLOURS).enumerate() {
            assert_eq!(c.press(r.middle()), [format!("Colour {i}")]);
            let drawn = picture.at(r.middle().x, r.middle().y);
            assert_eq!(
                drawn,
                rgb(c.app.global::<Look>().invoke_shades(tone).dark),
                "{tone:?}"
            );
            let around = [
                picture.at(r.middle().x, r.y - 2.5),
                picture.at(r.middle().x, r.y - 6.0),
            ];
            assert_eq!(
                contrast(around[0], around[1]) > 3.0,
                i == chosen,
                "the ring around {tone:?}"
            );
        }
    }
}

#[test]
fn everything_stands_where_it_says() {
    let stands = |me: &Rect, r: &Rect| match () {
        () if r.right < me.x => Place::Left,
        () if r.x > me.right => Place::Right,
        () if r.bottom < me.y => Place::Above,
        () if r.y > me.bottom => Place::Below,
        () => Place::Middle,
    };
    each(&SIZES, |c| {
        let screens: Vec<_> = c.by_id("Standing::glass").iter().map(Rect::of).collect();
        for (s, device) in screens.iter().zip(&c.view.devices) {
            assert_eq!(
                stands(&screens[0], s),
                device.place,
                "{}: {}",
                c.what,
                device.name
            );
        }
        for (name, device) in c.by_id("Standing::name").iter().zip(&c.view.devices) {
            assert_eq!(name.accessible_label().unwrap(), device.name, "{}", c.what);
        }
    });
    // While one is held, the free places have names.
    let c = open("map-2", Theme::Light, (1060, 640));
    let screens: Vec<_> = c.by_id("Standing::glass").iter().map(Rect::of).collect();
    c.point(screens[1].middle());
    let (position, button) = (screens[1].middle(), Left);
    c.send(WindowEvent::PointerPressed { position, button });
    for step in 1..5u8 {
        c.point(LogicalPosition::new(
            position.x - f32::from(step) * 10.0,
            position.y + 40.0,
        ));
    }
    for (place, word) in [
        (Place::Left, "Left"),
        (Place::Right, "Right"),
        (Place::Above, "Above"),
        (Place::Below, "Below"),
    ] {
        let spot = c
            .any("Words")
            .into_iter()
            .find(|e| e.accessible_label().is_some_and(|l| l == word));
        assert_eq!(stands(&screens[0], &Rect::of(&spot.expect(word))), place);
    }
}

/// A Mac cannot control others yet, and without Deskweave nothing can be saved.
#[test]
fn where_no_place_can_be_given_nothing_is_pulled_and_there_is_no_plus() {
    let (known, open) = made_up::situation("map-2").unwrap();
    let icons = [true, false].map(|can| {
        let c = open_this("map-2", &known, &open, Theme::Light, (1060, 640));
        let mut view = view(&known, &open);
        (view.can_place, view.can_add) = (can, can);
        show(&c.app, view);
        let screens: Vec<_> = c.by_id("Standing::glass").iter().map(Rect::of).collect();
        let (me, other) = (screens[0].middle(), screens[1].middle());
        // To the other side of this computer, which goes back to the middle of the window meanwhile.
        let to = LogicalPosition::new(me.x - (other.x - me.x) / 2.0, me.y);
        let button = Left;
        c.point(other);
        c.send(WindowEvent::PointerPressed {
            position: other,
            button,
        });
        for step in 1..=10u8 {
            let part = f32::from(step) / 10.0;
            let (x, y) = (to.x - other.x, to.y - other.y);
            c.point(LogicalPosition::new(other.x + x * part, other.y + y * part));
        }
        c.send(WindowEvent::PointerReleased {
            position: to,
            button,
        });
        let sides = ["Left", "Right", "Above", "Below"];
        let is_place = |heard: &String| sides.iter().any(|side| heard.ends_with(side));
        assert_eq!(c.heard.take().iter().any(is_place), can);
        c.any("IconButton").len()
    });
    assert_eq!(icons[0], icons[1] + 1);
}

#[test]
fn a_dot_says_who_is_here() {
    for theme in [Theme::Light, Theme::Dark] {
        for name in ["map-5", "nobody", "problem"] {
            let c = open(name, theme, (1060, 640));
            let picture = c.draw();
            let look = c.app.global::<Look>();
            let dots = c.any("Dot");
            assert_eq!(
                dots.len(),
                c.view.devices.len() - 1,
                "{}: all but this computer",
                c.what
            );
            for (dot, device) in dots.iter().zip(&c.view.devices[1..]) {
                let r = Rect::of(dot);
                let middle = picture.at(r.middle().x, r.middle().y);
                let plain = look.get_plain();
                let should = match (device.needs_you, device.here) {
                    (true, _) => plain.main,
                    (_, true) => look.get_here(),
                    _ => plain.surface, // a ring
                };
                assert_eq!(middle, rgb(should), "{}: {}", c.what, device.name);
                let edge = picture.at(r.x + 0.5, r.middle().y);
                assert!(
                    contrast(edge, rgb(plain.surface)) > 1.8,
                    "{}: {}",
                    c.what,
                    device.name
                );
            }
        }
    }
}

/// The line of the sign goes through the middle of the screen.
#[test]
fn a_sign_says_who_is_gone() {
    for theme in [Theme::Light, Theme::Dark] {
        for (name, size, gone) in [
            ("gone", (1060, 640), 3),
            ("no-network", (1060, 640), 6),
            ("no-network", (380, 480), 6),
            ("paused", (1060, 640), 0),
        ] {
            let c = open(name, theme, size);
            let picture = c.draw();
            let dark = rgb(c.app.global::<Look>().get_glass_off());
            let glasses = c.any("Glass");
            let devices: Vec<_> = c.view.devices.iter().chain(&c.view.shelf).collect();
            assert_eq!(glasses.len(), devices.len(), "{}", c.what);
            assert_eq!(devices.iter().filter(|d| d.gone).count(), gone, "{name}");
            for (glass, device) in glasses.iter().zip(devices).filter(|(_, d)| !d.here) {
                let middle = Rect::of(glass).middle();
                let far = contrast(picture.at(middle.x, middle.y), dark);
                let is_drawn = if device.gone { far > 1.8 } else { far == 1.0 };
                assert!(is_drawn, "{}: {}: {far}", c.what, device.name);
                // In the middle, with room around it, and large enough to be seen.
                let inside = Rect::of(glass);
                let signs = c.any("Icon").into_iter().map(|e| Rect::of(&e));
                let sign =
                    signs.filter(|s| near(s.middle().x, middle.x) && near(s.middle().y, middle.y));
                let sizes: Vec<_> = sign.map(|s| s.right - s.x).collect();
                assert_eq!(sizes.len(), usize::from(device.gone), "{}", c.what);
                let room = (inside.right - inside.x).min(inside.bottom - inside.y);
                assert!(
                    sizes
                        .iter()
                        .all(|s| (15.0..=30.0).contains(s) && *s < 0.8 * room),
                    "{sizes:?} in {room}"
                );
            }
        }
    }
}

/// No icon without a hint.
#[test]
fn an_icon_has_a_hint() {
    for name in ["device", "map-1", "code"] {
        let c = open(name, Theme::Light, (1060, 640));
        let icons = c.any("IconButton");
        assert!(!icons.is_empty());
        for icon in &icons {
            c.point(LogicalPosition::new(300.0, 28.0));
            mock_elapsed_time(Duration::from_secs(3));
            c.point(Rect::of(icon).middle());
            let before = c.draw();
            mock_elapsed_time(Duration::from_secs(3));
            let marked = c.draw().differs(&before);
            assert!(
                marked > 400,
                "{}: no hint at {:?} ({marked})",
                c.what,
                Rect::of(icon)
            );
        }
    }
}

#[test]
fn the_first_and_the_smallest_window() {
    let c = open("settings", Theme::Light, (1060, 672));
    let below = |b: &ElementHandle| Rect::of(b).bottom > 672.0 - 28.0;
    assert!(!c.any("Button").iter().any(below), "nothing to scroll");
    let app = window().unwrap();
    show(&app, View::default());
    app.show().unwrap();
    assert_eq!(app.window().size(), PhysicalSize::new(1060, 672));
    let inner = i_slint_core::window::WindowInner::from_pub(app.window()).component();
    let least = |way| {
        let tree = i_slint_core::item_tree::ItemTreeRc::borrow_pin(&inner);
        tree.as_ref().layout_info(way).min
    };
    use i_slint_core::items::Orientation::{Horizontal, Vertical};
    assert_eq!((least(Horizontal), least(Vertical)), (380.0, 480.0));
    for (room, expected) in [(432.0, 432.0), (1032.0, 480.0)] {
        app.set_room(room);
        assert_eq!(least(Vertical), expected);
    }
}

/// The curves have their true size and place. Slint fits a path into its size minus the stroke, so a
/// change of the rule in `Band` moves them by up to half their width.
#[test]
fn the_ribbon_runs_where_it_should() {
    let (known, _) = made_up::situation("found").unwrap();
    let other = Other {
        tone: Tone::Slate,
        ..made_up::other()
    };
    for size in SIZES {
        let c = open_this(
            "found",
            &known,
            &Open::Pair(Step::Found(other.clone())),
            Theme::Light,
            size,
        );
        let art = Rect::of(&c.by_id("Pair::right-art")[0]);
        let (picture, lightest) = (
            c.draw(),
            rgb(c.app.global::<Look>().invoke_shades(Tone::Slate).lightest),
        );
        let (w, h) = (art.right - art.x, art.bottom - art.y);
        let scale = (w / 265.0).max(h / 116.0);
        // The second half of the narrow light curve: "…520 320S800 300 1100 320", 34 wide.
        let along = |t: f32, [a, b, c, d]: [f32; 4]| {
            let u = 1.0 - t;
            u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d
        };
        let mut seen = 0;
        for i in 0..100u8 {
            let t = f32::from(i) / 100.0;
            let (x, y) = (
                along(t, [520.0, 740.0, 800.0, 1100.0]),
                along(t, [320.0, 310.0, 300.0, 320.0]),
            );
            let (px, py) = (
                art.x + (x - 610.0) * scale,
                art.y + h / 2.0 + (y - 304.0) * scale,
            );
            // Left of 700 another light curve crosses it.
            if x < 700.0 || px > art.right - 2.0 {
                continue;
            }
            let light = |y: f32| y >= art.y && y < art.bottom && picture.at(px, y) == lightest;
            assert!(light(py), "{}: nothing at {x}", c.what);
            let up = (1..200i32).find(|d| !light(py - *d as f32)).unwrap();
            let down = (1..200i32).find(|d| !light(py + *d as f32)).unwrap();
            assert!(
                (up - down).abs() <= 2,
                "{}: at {x} it is {up} up and {down} down",
                c.what
            );
            assert!(
                ((up + down) as f32 - 34.0 * scale).abs() < 3.5,
                "{}: at {x} {} wide",
                c.what,
                up + down
            );
            seen += 1;
        }
        assert!(seen > 5, "{}: only {seen} places", c.what);
    }
}

#[test]
fn only_a_switch_that_works_moves_by_itself() {
    let moves = |l: &deskweave_ui::Line| matches!(l.state, Switch::Working | Switch::Stopping);
    let check = |c: &Case| {
        c.draw();
        let working = c.view.right.lines.iter().any(moves);
        assert_eq!(
            c.app.window().has_active_animations(),
            working,
            "{}",
            c.what
        );
    };
    each(&[(1060, 640)], check);
    let (mut known, open) = made_up::situation("working").unwrap();
    known.devices[0].choices[0].1 = Switch::Stopping;
    let c = open_this("stopping", &known, &open, Theme::Light, (1060, 640));
    check(&c);
    assert_eq!(c.view.right.lines[0].text, "Turning off");
}

/// Without this, a part that got another name would let every check of it pass.
#[test]
fn every_part_is_found() {
    let high = [(760, 1000), (600, 1000), (380, 1000)];
    each(&[&SIZES[..], &high].concat(), |c| {
        let v = &c.view;
        let count = |kind: &str| c.any(kind).len();
        let both = |has: fn(&deskweave_ui::state::Part) -> usize| has(&v.left) + has(&v.right);
        let groups = |p: &deskweave_ui::state::Part| {
            [&p.lines, &p.received, &p.copied, &p.messages].map(Vec::len)
        };
        let lines = groups(&v.left).into_iter().chain(groups(&v.right));
        if c.scrolls() {
            assert!(count("LineView") <= lines.sum(), "{}", c.what);
        } else {
            assert_eq!(
                count("LineView"),
                lines.clone().sum::<usize>(),
                "{}",
                c.what
            );
            let all = lines.filter(|n| *n > 0).count();
            assert_eq!(count("Lines"), all, "{}", c.what);
        }
        assert_eq!(count("FileView"), both(|p| p.files.len()), "{}", c.what);
        let problem = both(|p| usize::from(!p.said.problem.title.is_empty()));
        assert_eq!(count("ProblemView"), problem, "{}", c.what);
        let map = v.page == Page::Map || v.page == Page::Side && c.w > 640.0;
        let screens = if map { v.devices.len() } else { 0 };
        assert_eq!(c.by_id("Standing::glass").len(), screens, "{}", c.what);
        assert_eq!(c.by_id("Standing::name").len(), screens, "{}", c.what);
        // In the lowest window the message takes the place of the phones.
        let shelf = map && !(c.h <= 480.0 && !v.said.is_empty());
        let shelf = if shelf { v.shelf.len() } else { 0 };
        assert_eq!(count("Glass"), screens + shelf, "{}", c.what);
        let bar = usize::from(!v.bar.text.is_empty() || !v.bar.title.is_empty());
        assert_eq!(c.by_id("App::says").len(), bar, "{}", c.what);
        let is_copied = |text: &str| {
            let (copied, messages) = (&v.right.copied, &v.right.messages);
            copied.iter().chain(messages).any(|l| l.text == text)
        };
        // Everything that is said is drawn, whole.
        let texts: HashSet<String> = c
            .any("Words")
            .iter()
            .filter_map(|e| {
                let text = e.accessible_label()?.to_string();
                let about = e.accessible_description()?;
                assert!(
                    // Of a copied text and of a message the first lines are enough.
                    text.is_empty() || !about.contains("low") || is_copied(&text),
                    "{}: “{text}” has no room for its lines",
                    c.what
                );
                Some(text)
            })
            .collect();
        // What lies below the visible part of the side is not in the search.
        if v.page == Page::Side && c.h < 860.0 {
            return;
        }
        let alone = v.page == Page::Pair && c.w <= 640.0 && v.left.said.only_name;
        for part in [&v.left, &v.right] {
            let s = &part.said;
            let title = if alone && std::ptr::eq(part, &v.left) {
                ""
            } else {
                s.title.as_str()
            };
            let lines = part
                .lines
                .iter()
                .flat_map(|l| [l.name.as_str(), l.text.as_str()]);
            let left = if part.files.is_empty() {
                ""
            } else if !s.running.is_empty() {
                s.running.as_str()
            } else {
                &v.remains
            };
            let own = [
                title,
                &s.from,
                &s.text,
                &s.code,
                left,
                &s.problem.title,
                &s.problem.text,
            ];
            for text in own.into_iter().chain(lines).filter(|t| !t.is_empty()) {
                assert!(texts.contains(text), "{}: “{text}” is not there", c.what);
            }
        }
    });
}

#[test]
fn buttons_stand_on_the_margin_too() {
    each(&SIZES, |c| {
        let (m, v) = (c.margin(), &c.view);
        let half = if c.w <= 640.0 { 0.0 } else { c.w / 2.0 };
        let areas = match v.page {
            Page::Map => vec![],
            Page::Side => vec![(&v.right, c.left_of_side(), c.w)],
            Page::Pair if half == 0.0 => vec![(&v.left, 0.0, c.w), (&v.right, 0.0, c.w)],
            Page::Pair => vec![(&v.left, 0.0, half), (&v.right, half, c.w)],
        };
        let buttons = c.buttons();
        for (part, from, to) in areas {
            let of = |text: &str| {
                buttons
                    .iter()
                    .find(|b| b.0 == text && b.1.x >= from)
                    .map(|b| b.1)
            };
            if !part.said.send.text.is_empty() {
                let r = of(&part.said.send.text).unwrap();
                let last = of(&part.said.send_folder.text).unwrap_or(r);
                assert!(
                    near(r.x, from + m) && near(last.right, to - m),
                    "{}: {r:?}",
                    c.what
                );
            }
            if !part.files.is_empty() {
                assert!(
                    near(of(&part.said.stop.text).unwrap().right, to - m),
                    "{}: Stop",
                    c.what
                );
            }
            let row: Vec<_> = part.presses.iter().filter_map(|p| of(&p.text)).collect();
            assert!(row.len() == part.presses.len() || c.scrolls(), "{}", c.what);
            for (i, r) in row.iter().enumerate() {
                let first = i == 0 || row[i - 1].y < r.y;
                let last = i + 1 == row.len() || row[i + 1].y > r.y;
                assert!(
                    !first || near(r.x, from + m),
                    "{}: a button begins at {}",
                    c.what,
                    r.x
                );
                let to_the_end = last && v.page == Page::Side;
                assert!(
                    !to_the_end || near(r.right, to - m),
                    "{}: a button ends at {}",
                    c.what,
                    r.right
                );
            }
        }
    });
}

/// In every step, not only where both halves have buttons.
#[test]
fn headings_and_buttons_of_both_halves_stand_in_line() {
    for size in SIZES.into_iter().filter(|s| s.0 > 640) {
        for name in made_up::NAMES {
            let c = open(name, Theme::Light, size);
            if c.view.page != Page::Pair {
                continue;
            }
            let above = [BACK.0, &c.view.bar.press.text];
            let not_at_the_top = |b: &(String, Rect)| !above.contains(&&*b.0);
            let titles = c.by_id("PartView::title");
            assert_eq!(titles.len(), 2, "{}", c.what);
            assert_eq!(
                Rect::of(&titles[0]).y,
                Rect::of(&titles[1]).y,
                "{}: headings",
                c.what
            );
            for (text, r) in c.buttons().into_iter().filter(not_at_the_top) {
                assert!(
                    near(r.bottom, c.h - c.margin()),
                    "{}: {text} ends at {}",
                    c.what,
                    r.bottom
                );
            }
        }
    }
}

#[test]
fn the_settings_say_if_nothing_shows_the_icon() {
    for (name, text) in [
        ("settings", "Shows where your pointer is"),
        ("no-panel", NO_PANEL),
    ] {
        let (known, open) = made_up::situation(name).unwrap();
        let lines = view(&known, &open).right.lines;
        let icon = lines.iter().find(|l| l.name == ICON);
        assert_eq!(icon.unwrap().text, text);
    }
}

/// The sentence at the top, and what stands at a switch that does not simply say on or off.
#[test]
fn how_things_are_is_said() {
    for (name, text, first_switch) in [
        (
            "device",
            "Move past the right edge of this screen to get there.",
            "Go past the right edge",
        ),
        (
            "device-left",
            "Move past the left edge of this screen to get there.",
            "Go past the left edge",
        ),
        (
            "over-there",
            "You control it now. Move past the left edge to go back, or press Right Alt twice.",
            "Go past the right edge",
        ),
        ("working", JUST_CONNECTED, "Turning on"),
        (
            "half",
            JUST_CONNECTED,
            "Waits until the \u{2068}MacBook\u{2069} allows it, too",
        ),
        (
            "nothing-on",
            "Connected. Turn on what you want to use.",
            "Use yours on it",
        ),
        ("sending", "Gets your files.", "Go past the right edge"),
        ("problem", JUST_CONNECTED, "Use yours on it"),
    ] {
        let (known, open) = made_up::situation(name).unwrap();
        let right = view(&known, &open).right;
        assert_eq!(
            (right.said.text.as_str(), right.lines[0].text.as_str()),
            (text, first_switch),
            "{name}"
        );
    }
}

#[test]
fn how_much_is_sent_is_drawn() {
    let (known, open) = made_up::situation("sending").unwrap();
    let c = open_this("sending", &known, &open, Theme::Light, HIGH);
    let screen = Rect::of(&c.by_id("Standing::glass")[1]);
    let sent = |part: f32| {
        let mut known = known.clone();
        known.sending = Some(made_up::sending(part));
        show(&c.app, view(&known, &open));
        c.draw()
    };
    let white = |p: &Picture| {
        let across = |y| (screen.x as u16..screen.right as u16).map(move |x| (f32::from(x), y));
        let all = (screen.y as u16..screen.bottom as u16).flat_map(|y| across(f32::from(y)));
        all.filter(|&(x, y)| p.at(x, y) == [255; 3]).count() as f32
    };
    let [none, some, more] = [0.0, 0.25, 0.75].map(sent);
    let (some_white, more_white) = (white(&some) - white(&none), white(&more) - white(&none));
    assert!(some_white > 40.0, "on the map: {some_white}");
    let times = more_white / some_white;
    assert!((2.5..3.5).contains(&times), "on the map: {times}");
    let file = Rect::of(&c.any("FileView")[0]);
    let y = file.y + 4.0; // above its name
    let filled = (file.x as u16..file.right as u16)
        .filter(|&x| some.at(f32::from(x), y) != none.at(f32::from(x), y))
        .count() as f32;
    // The first is 48 MB of 53.8.
    let should = 0.25 * 53.8 / 48.0 * (file.right - file.x);
    assert!((filled - should).abs() < 6.0, "{filled} of {should}");
}
