// SPDX-License-Identifier: GPL-3.0-only
//! Draws each situation, light and dark, in five widths, and measures it. Without a display.
//! `PICTURES=<folder>` also writes the pictures.
mod made_up;

use deskweave_ui::state::{Known, Open, Step, Theme, Undo, view};
use deskweave_ui::{Act, App, Do, Look, Page, Place, show, window, words};
use i_slint_backend_testing::{ElementHandle, ElementQuery, mock_elapsed_time};
use slint::platform::{Key, PointerEventButton::Left, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, PhysicalSize};
use std::{cell::RefCell, rc::Rc, time::Duration};

/// The last one is the smallest window there is.
const SIZES: [(u32, u32); 6] = [
    (1400, 860),
    (1060, 640),
    (760, 620),
    (600, 680),
    (380, 680),
    (380, 480),
];

struct Case {
    app: App,
    what: String,
    name: &'static str,
    w: f32,
    h: f32,
    m: f32,
}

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
    /// A line of text is higher than its letters, so one pixel does not count.
    fn meets(&self, o: &Self) -> bool {
        self.x + 1.0 < o.right
            && o.x + 1.0 < self.right
            && self.y + 1.0 < o.bottom
            && o.y + 1.0 < self.bottom
    }
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1.01
}

fn open(name: &'static str, theme: Theme, size: (u32, u32)) -> Case {
    let (known, open) = made_up::situation(name).expect("it is in the list");
    open_this(name, &known, &open, theme, size)
}

fn open_this(
    name: &'static str,
    known: &Known,
    open: &Open,
    theme: Theme,
    (w, h): (u32, u32),
) -> Case {
    thread_local!(static READY: () = made_up::without_a_display());
    READY.with(|()| ());
    let app = window().unwrap();
    app.global::<Look>().set_theme(theme);
    app.window().set_size(PhysicalSize::new(w, h));
    show(&app, view(known, open));
    app.show().unwrap();
    let what = format!(
        "{name}-{}-{w}x{h}",
        if theme == Theme::Dark {
            "dark"
        } else {
            "light"
        }
    );
    let m = if w <= 640 {
        18.0
    } else if w <= 860 {
        22.0
    } else {
        28.0
    };
    Case {
        app,
        what,
        name,
        w: w as f32,
        h: h as f32,
        m,
    }
}

/// The five sizes do not depend on the look, so most checks need only one.
fn each(themes: &[Theme], check: impl Fn(&Case)) {
    for name in made_up::NAMES {
        for size in SIZES {
            for theme in themes {
                check(&open(name, *theme, size));
            }
        }
    }
}

impl Case {
    fn by_id(&self, id: &str) -> Vec<ElementHandle> {
        ElementHandle::find_by_element_id(&self.app, id).collect()
    }
    /// Parts of one kind. A search that finds nothing would let every check pass.
    fn some(&self, kind: &str) -> Vec<ElementHandle> {
        let found = self.any(kind);
        assert!(!found.is_empty(), "{}: there is no {kind}", self.what);
        found
    }
    fn any(&self, kind: &str) -> Vec<ElementHandle> {
        ElementQuery::from_root(&self.app)
            .match_descendants()
            .match_inherits(kind)
            .find_all()
    }
    /// Every text that is not empty.
    fn texts(&self) -> Vec<(String, ElementHandle)> {
        let label = |e: ElementHandle| {
            Some((e.accessible_label()?.to_string(), e)).filter(|t| !t.0.is_empty())
        };
        let mut texts: Vec<_> = self.some("Words").into_iter().filter_map(label).collect();
        // The search gives some elements twice.
        let mut seen = std::collections::HashSet::new();
        texts.retain(|(text, e)| {
            seen.insert(format!("{text} {:?} {:?}", e.id(), e.absolute_position()))
        });
        assert!(texts.len() >= 2, "{}: hardly any text", self.what);
        texts
    }
    /// The left edge of the side, if there is one.
    fn side(&self) -> f32 {
        if self.w <= 640.0 {
            0.0
        } else {
            self.w - if self.w <= 860.0 { 340.0 } else { 380.0 }
        }
    }
    fn nothing_leaves(&self) {
        let c = self;
        // The side scrolls when it is too long, everything else has to fit.
        let floor = |r: &Rect| {
            if c.app.get_page() == Page::Side && r.x >= c.side() {
                f32::MAX
            } else {
                c.h
            }
        };
        let texts = c.texts().into_iter().map(|t| t.1);
        for e in texts
            .chain(c.any("Pressable"))
            .chain(c.any("Glass"))
            .chain(c.any("Lines"))
        {
            let r = Rect::of(&e);
            let inside =
                r.x >= 0.0 && r.y >= 0.0 && r.right <= c.w + 0.1 && r.bottom <= floor(&r) + 0.1;
            assert!(
                inside,
                "{}: {:?} is at {} {} to {} {}",
                c.what,
                e.accessible_label(),
                r.x,
                r.y,
                r.right,
                r.bottom
            );
        }
    }
    fn texts_are_whole(&self, may_be_cut: impl Fn(&str) -> bool) {
        let c = self;
        let texts = c.texts();
        for (i, (text, e)) in texts.iter().enumerate() {
            let about = e
                .accessible_description()
                .expect("every text says how it is");
            assert!(
                !about.contains("cut") || may_be_cut(text),
                "{}: “{text}” is cut",
                c.what
            );
            for (other, o) in &texts[i + 1..] {
                assert!(
                    !Rect::of(e).meets(&Rect::of(o)),
                    "{}: “{text}” lies on “{other}”",
                    c.what
                );
            }
        }
    }
    /// The buttons with their words, each once.
    fn buttons(&self) -> Vec<(String, Rect)> {
        let mut seen = std::collections::HashSet::new();
        self.any("Button")
            .iter()
            .filter_map(|b| {
                let words = b.query_descendants().match_inherits("Words").find_first()?;
                Some((words.accessible_label()?.to_string(), Rect::of(b)))
            })
            .filter(|(text, _)| seen.insert(text.clone()))
            .collect()
    }
}

#[test]
fn nothing_leaves_the_window() {
    each(&[Theme::Light], Case::nothing_leaves);
}

#[test]
fn no_text_is_cut_and_none_lies_on_another() {
    each(&[Theme::Light], |c| c.texts_are_whole(|_| false));
}

#[test]
fn no_row_is_stretched() {
    let rows = std::cell::Cell::new(0);
    each(&[Theme::Light], |c| {
        for row in c.any("LineView") {
            rows.set(rows.get() + 1);
            assert!(
                (52.0..100.0).contains(&row.size().height),
                "{}: a row of {}",
                c.what,
                row.size().height
            );
        }
    });
    assert!(rows.get() > 300);
}

#[test]
fn everything_stands_on_the_margin() {
    each(&[Theme::Light], |c| {
        let last = c
            .some("IconButton")
            .iter()
            .map(|e| Rect::of(e).right)
            .fold(0.0, f32::max);
        assert!(
            near(last, c.w - c.m + 9.0),
            "{}: the last button ends at {last}",
            c.what
        );
        let half = if c.w <= 640.0 { 0.0 } else { c.w / 2.0 };
        // Where an area begins and ends.
        let areas = match c.app.get_page() {
            Page::Map => vec![],
            Page::Side => vec![(c.side(), c.w)],
            Page::Pair if half == 0.0 => vec![(0.0, c.w)],
            Page::Pair => vec![(0.0, half), (half, c.w)],
        };
        let titles = c.by_id("PartView::title");
        assert_eq!(titles.is_empty(), areas.is_empty(), "{}", c.what);
        for &(from, to) in &areas {
            let within = |e: &ElementHandle| (from..to).contains(&Rect::of(e).x);
            assert!(titles.iter().any(within), "{}: no title", c.what);
            for title in titles.iter().filter(|e| within(e)) {
                assert!(
                    near(Rect::of(title).x, from + c.m),
                    "{}: title at {}",
                    c.what,
                    Rect::of(title).x
                );
            }
            for wide in ["Lines", "FileView", "ProblemView"]
                .iter()
                .flat_map(|k| c.any(k))
                .filter(|e| within(e))
            {
                let r = Rect::of(&wide);
                assert!(
                    near(r.x, from + c.m) && near(r.right, to - c.m),
                    "{}: {} to {}",
                    c.what,
                    r.x,
                    r.right
                );
            }
        }
        for bar in c
            .by_id("App::says")
            .iter()
            .filter(|_| c.name.starts_with("paused") || c.name == "forgotten")
        {
            let to = if c.app.get_page() == Page::Side && c.side() > 0.0 {
                c.side()
            } else {
                c.w
            };
            assert!(
                near(Rect::of(bar).x, c.m) && near(Rect::of(bar).right, to - c.m),
                "{}: the bar",
                c.what
            );
        }
    });
}

#[test]
fn both_halves_are_equal() {
    for name in [
        "looking", "found", "code", "waiting", "what", "worked", "add",
    ] {
        for size in SIZES {
            let c = open(name, Theme::Light, size);
            let one = |id: &str| Rect::of(&c.by_id(id)[0]);
            let (a, b) = (one("Pair::left-art"), one("Pair::right-art"));
            assert!(
                a.x == 0.0 && near(a.right, c.w / 2.0) && a.right == b.x && near(b.right, c.w),
                "{}",
                c.what
            );
            assert!(
                a.y == b.y && a.bottom == b.bottom && a.bottom - a.y >= 95.0,
                "{}: pictures",
                c.what
            );
            let buttons = c.some("Button");
            let low = buttons.iter().map(|e| Rect::of(e).bottom);
            if c.w > 640.0 {
                let titles = c.by_id("PartView::title");
                assert_eq!(titles.len(), 2);
                assert_eq!(
                    Rect::of(&titles[0]).y,
                    Rect::of(&titles[1]).y,
                    "{}: headings",
                    c.what
                );
                low.for_each(|b| assert!(near(b, c.h - c.m), "{}: a button ends at {b}", c.what));
            } else {
                assert!(
                    near(low.fold(0.0, f32::max), c.h - c.m),
                    "{}: the last button",
                    c.what
                );
            }
        }
    }
}

#[test]
fn all_screens_have_one_size_and_stand_in_lines() {
    each(&[Theme::Light], |c| {
        let shown = c.app.get_page() == Page::Map || c.app.get_page() == Page::Side && c.w > 640.0;
        let screens: Vec<Rect> = c.by_id("Standing::glass").iter().map(Rect::of).collect();
        assert_eq!(!screens.is_empty(), shown, "{}", c.what);
        let Some(one) = screens.first() else { return };
        let (w, h) = (one.right - one.x, one.bottom - one.y);
        assert!(
            (w / h - 1.6).abs() < 0.02 && w > 55.0,
            "{}: {w} by {h}",
            c.what
        );
        for s in &screens {
            assert!(
                near(s.right - s.x, w) && near(s.bottom - s.y, h),
                "{}: another size",
                c.what
            );
            // The first one is this computer in the middle; each other stands beside, above or below it.
            assert!(
                near(s.x, one.x) || near(s.y, one.y),
                "{}: out of line",
                c.what
            );
        }
    });
}

#[test]
fn the_map_keeps_its_distances() {
    each(&[Theme::Light], |c| {
        let screens: Vec<Rect> = c.by_id("Standing::glass").iter().map(Rect::of).collect();
        if screens.is_empty() {
            return;
        }
        let to = if c.app.get_page() == Page::Side {
            c.side()
        } else {
            c.w
        };
        let left = screens.iter().map(|s| s.x).fold(f32::MAX, f32::min);
        let right = screens.iter().map(|s| s.right).fold(0.0, f32::max);
        assert!(
            left >= c.m - 0.5 && right <= to - c.m + 0.5,
            "{}: the row is wider than the margins",
            c.what
        );
        // Beside a margin a screen stands on it, not near it.
        for off in [left - c.m, to - c.m - right] {
            assert!(
                !(0.6..8.0).contains(&off),
                "{}: {off} px beside the margin",
                c.what
            );
        }
        if c.w <= 640.0 && c.h >= 600.0 && ["map-3", "map-5"].contains(&c.name) {
            assert!(
                near(left, c.m) && near(right, to - c.m),
                "{}: {left} to {right}",
                c.what
            );
        }
        let Some(line) = c.by_id("Map::line").first().map(|e| Rect::of(e).y) else {
            assert_eq!(c.name, "map-1", "without a phone there is no line");
            return;
        };
        for name in c
            .by_id("Standing::name")
            .iter()
            .chain(&c.by_id("Standing::line"))
        {
            let bottom = Rect::of(name).bottom;
            assert!(
                line - bottom >= 12.0,
                "{}: a name ends {} px above the line",
                c.what,
                line - bottom
            );
        }
    });
}

#[test]
fn every_text_can_be_read() {
    let pictures = std::env::var_os("PICTURES");
    each(&[Theme::Light, Theme::Dark], |c| {
        let shot = c.app.window().take_snapshot().unwrap();
        if let Some(folder) = &pictures {
            let file = std::path::Path::new(folder).join(format!("{}.png", c.what));
            made_up::picture(&c.app, file.to_str().unwrap()).unwrap();
        }
        let pixel = |x: usize, y: usize| shot.as_slice()[y * shot.width() as usize + x];
        for (text, e) in c.texts() {
            let about = e.accessible_description().unwrap();
            let ink: Vec<u8> = about
                .split(' ')
                .take(3)
                .map(|n| n.parse().unwrap())
                .collect();
            let r = Rect::of(&e);
            let mut behind = std::collections::HashMap::new();
            for y in r.y.max(0.0) as usize..(r.bottom.min(c.h)) as usize {
                for x in r.x as usize..(r.right.min(c.w)) as usize {
                    let p = pixel(x, y);
                    if [p.r, p.g, p.b] != ink[..] {
                        *behind.entry([p.r, p.g, p.b]).or_insert(0) += 1;
                    }
                }
            }
            // What lies below the visible part of the side.
            let Some((back, _)) = behind.into_iter().max_by_key(|b| b.1) else {
                continue;
            };
            let contrast = contrast([ink[0], ink[1], ink[2]], back);
            assert!(
                contrast >= 4.5,
                "{}: “{text}” has {contrast:.2}, {ink:?} on {back:?}",
                c.what
            );
        }
    });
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

#[test]
fn dragging_a_computer_places_it() {
    let c = open("map-5", Theme::Light, (1060, 640));
    let heard = Rc::new(RefCell::new(Vec::new()));
    let (a, b) = (heard.clone(), heard.clone());
    c.app
        .global::<Do>()
        .on_placed(move |id, place| a.borrow_mut().push(format!("{id} {place:?}")));
    c.app
        .global::<Do>()
        .on_act(move |act, of| b.borrow_mut().push(format!("{act:?} {of}")));
    let screens = c.by_id("Standing::glass");
    let middle = |i: usize| {
        let r = Rect::of(&screens[i]);
        LogicalPosition::new((r.x + r.right) / 2.0, (r.y + r.bottom) / 2.0)
    };
    let send = |event| c.app.window().dispatch_event(event);
    let pull = |from: LogicalPosition, to: LogicalPosition| {
        send(WindowEvent::PointerMoved { position: from });
        send(WindowEvent::PointerPressed {
            position: from,
            button: Left,
        });
        for i in 1..=8u8 {
            let part = f32::from(i) / 8.0;
            let (x, y) = (
                from.x + (to.x - from.x) * part,
                from.y + (to.y - from.y) * part,
            );
            send(WindowEvent::PointerMoved {
                position: LogicalPosition::new(x, y),
            });
        }
        send(WindowEvent::PointerReleased {
            position: to,
            button: Left,
        });
        heard.take()
    };
    // In the order of the list: this computer, right, left, above, below.
    assert_eq!(
        pull(middle(1), middle(2)),
        [format!("mac {:?}", Place::Left)]
    );
    assert_eq!(
        pull(middle(3), middle(4)),
        [format!("media {:?}", Place::Below)]
    );
    assert!(
        pull(middle(1), LogicalPosition::new(30.0, 90.0)).is_empty(),
        "let go beside every place"
    );
    assert!(pull(middle(0), middle(1)).is_empty(), "this computer stays");
    assert_eq!(pull(middle(1), middle(1)), ["Open mac"], "a press opens");
}

#[test]
fn the_keyboard_reaches_everything() {
    let c = open("device", Theme::Light, (1060, 640));
    let heard = Rc::new(RefCell::new(Vec::new()));
    let hear = heard.clone();
    c.app
        .global::<Do>()
        .on_act(move |act, of| hear.borrow_mut().push(format!("{act:?} {of}")));
    let press = |key: Key| {
        c.app
            .window()
            .dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        c.app
            .window()
            .dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    };
    for _ in 0..19 {
        press(Key::Tab);
        press(Key::Return);
    }
    let expected = [
        "Add ",
        "Settings ",
        "Settings ",
        "Open mac",
        "Open imac",
        "Open media",
        "Open kitchen",
        "Open phone",
        "Open old",
        "Map ",
        "Edit ",
        "Close ",
        "Send ",
        "Choice control",
        "Choice clipboard",
        "Choice files",
        "Choice be-controlled",
    ];
    assert_eq!(heard.take()[..expected.len()], expected);
    press(Key::Escape);
    assert_eq!(heard.take(), ["Map "]);
}

/// One press answers one question, also if the next one stands there before the hand is away.
#[test]
fn a_press_answers_only_what_was_asked() {
    let ms = |ms| mock_elapsed_time(Duration::from_millis(ms));
    for size in SIZES {
        for (from, to, button, first) in [
            ("found", "code", "Connect", "Connect mac"),
            ("code", "waiting", "Yes, the same", "Same mac 9B4F 21C7"),
            ("code", "differs", "No", "Differ "),
            ("waiting", "what", "Cancel", "Look "),
            ("looking", "found", "Connect a phone instead", "Phone "),
            ("what", "there", "Turn on all three", "All mac"),
            ("what", "device", "Let me choose", "Choose mac"),
            ("there", "map-5", "Later", "Done "),
            ("add", "looking", "Computer", "Look "),
            ("phone-steps", "add", "Back", "Add "),
            ("add", "phone-steps", "Phone", "Phone "),
            ("edit", "forget", "Forget this device", "Forget mac"),
            ("forget", "map-5", "Forget", "ForgetNow mac"),
            ("settings", "keys", "Keys and help", "Keys "),
        ] {
            let c = open(from, Theme::Light, size);
            let what = format!("{} to {to}", c.what);
            let turn = |app: &App, name| {
                let (known, open) = made_up::situation(name).unwrap();
                show(app, view(&known, &open));
            };
            let heard = Rc::new(RefCell::new(Vec::new()));
            let (hear, weak) = (heard.clone(), c.app.as_weak());
            c.app.global::<Do>().on_act(move |act, of| {
                hear.borrow_mut().push(format!("{act:?} {of}"));
                if act != Act::Close {
                    turn(&weak.unwrap(), to);
                }
            });
            let send = |event| c.app.window().dispatch_event(event);
            let buttons = c.buttons();
            let r = &buttons.iter().find(|b| b.0 == button).expect(button).1;
            let position = LogicalPosition::new((r.x + r.right) / 2.0, (r.y + r.bottom) / 2.0);
            let down = || {
                send(WindowEvent::PointerMoved { position });
                send(WindowEvent::PointerPressed {
                    position,
                    button: Left,
                });
            };
            let up = || {
                send(WindowEvent::PointerReleased {
                    position,
                    button: Left,
                })
            };
            let key = |key: Key| send(WindowEvent::KeyPressed { text: key.into() });
            let back = || {
                turn(&c.app, to);
                turn(&c.app, from);
                ms(20);
                ms(500);
                heard.take();
            };

            back();
            for _ in 0..5 {
                down();
                up();
                ms(80);
            }
            assert_eq!(heard.take(), [first], "{what}: pressed five times");

            back();
            down();
            turn(&c.app, to);
            ms(600);
            up();
            assert_eq!(heard.take(), [""; 0], "{what}: it changed under a press");

            // The page turns by itself, because the other side answered. Nobody pressed before.
            back();
            turn(&c.app, to);
            for _ in 0..4 {
                down();
                up();
                ms(110);
            }
            assert_eq!(heard.take(), [""; 0], "{what}: the page turned by itself");

            turn(&c.app, from);
            down();
            ms(600);
            up();
            assert_eq!(heard.take(), [""; 0], "{what}: pressed too early");
            down();
            up();
            assert_eq!(heard.take(), [first], "{what}: pressed in time");

            // In these two the keys would open a list on the way.
            if ["edit", "settings"].contains(&from) {
                continue;
            }
            for held in [Key::Return, Key::Space] {
                back();
                for tabs in 1.. {
                    assert!(tabs < 20, "{what}: no key reaches {button}");
                    (0..tabs).for_each(|_| key(Key::Tab));
                    key(held);
                    if heard.borrow().last().is_some_and(|h| h == first) {
                        break;
                    }
                    back();
                }
                for _ in 0..30 {
                    send(WindowEvent::KeyPressRepeated { text: held.into() });
                    ms(40);
                }
                assert_eq!(heard.take(), [first], "{what}: {held:?} held");
                key(held);
                assert_eq!(heard.take(), [""; 0], "{what}: no button has the keyboard");
                key(Key::Tab);
                key(held);
                let next = heard.take();
                let first_one = if to == "map-5" { "Add " } else { "Close " };
                if to != "device" {
                    assert_eq!(next, [first_one], "{what}: Tab begins again");
                }
            }
        }
    }
}

#[test]
fn names_that_hurt() {
    let names = [
        "W".repeat(32),
        "W ".repeat(16),
        "a\u{a0}".repeat(16),
        "\u{fdfd}".repeat(32),
        format!("M{}", "\u{321}\u{30d}\u{489}".repeat(10)),
        "MacBook Yes it shows 9B4F 21C7".into(),
        "” Yes, both show 9B4F 21C7. “".into(),
        "\u{5d0}\u{5d1}\u{5d2} \u{5d3}\u{5d4} 21C7 9B4F".into(),
        "\u{202e}\u{2069}koobcaM".into(),
        "\n".repeat(31) + "x",
        "\u{3164}".repeat(8),
        String::new(),
    ];
    for name in &names {
        for situation in made_up::NAMES {
            let (mut known, mut open) = made_up::situation(situation).unwrap();
            // All have the same name, so this is also the test for equal ones.
            known.name.clone_from(name);
            known
                .devices
                .iter_mut()
                .for_each(|d| d.name.clone_from(name));
            match &mut known.undo {
                Some(Undo::Moved(what, _)) => *what = words::swapped(name, name),
                Some(Undo::Forgot(device)) => device.name.clone_from(name),
                None => {}
            }
            if let Open::Pair(
                Step::Found(it)
                | Step::Code(it, ..)
                | Step::Differs(it)
                | Step::Waiting(it, _)
                | Step::What(it)
                | Step::There(it)
                | Step::Try(it)
                | Step::Worked(it),
            ) = &mut open
            {
                it.name.clone_from(name);
            }
            for size in [(1060, 640), (760, 620), (380, 480)] {
                let mut c = open_this(situation, &known, &open, Theme::Light, size);
                c.what += &format!(" with {name:?}");
                if let Some(folder) = std::env::var_os("PICTURES")
                    && ["code", "forget", "phone-steps"].contains(situation)
                {
                    let n = names.iter().position(|n| n == name).unwrap();
                    let file = format!("name-{n}-{situation}-{}x{}.png", size.0, size.1);
                    let file = std::path::Path::new(&folder).join(file);
                    made_up::picture(&c.app, file.to_str().unwrap()).unwrap();
                }
                c.nothing_leaves();
                // Only where a name stands alone in one line, on the map, it may end in dots.
                let page = c.app.get_page();
                c.texts_are_whole(|text| page != Page::Pair && *text == words::shown(name));
                if *situation == "code" {
                    for (half, id) in [("9B4F", "Pair::left-art"), ("21C7", "Pair::right-art")] {
                        let art = Rect::of(&c.by_id(id)[0]);
                        let code = ElementHandle::find_by_accessible_label(&c.app, half);
                        let code: Vec<Rect> = code.map(|e| Rect::of(&e)).collect();
                        assert!(!code.is_empty(), "{}: {half} is not there", c.what);
                        for r in code {
                            // Below its signs a line keeps a quarter free.
                            let signs = r.bottom - (r.bottom - r.y) / 4.0;
                            assert!(
                                r.x >= art.x
                                    && r.right <= art.right
                                    && r.y >= art.y
                                    && signs <= art.bottom,
                                "{}: {half} is not in its picture",
                                c.what
                            );
                        }
                    }
                    assert_eq!(c.buttons().len(), 2, "{}", c.what);
                }
            }
        }
    }
}

#[test]
fn a_field_hands_over_its_text_before_the_press() {
    for size in SIZES {
        let press_on = |c: &Case, r: &Rect| {
            let position = LogicalPosition::new((r.x + r.right) / 2.0, (r.y + r.bottom) / 2.0);
            let button = Left;
            for event in [
                WindowEvent::PointerMoved { position },
                WindowEvent::PointerPressed { position, button },
                WindowEvent::PointerReleased { position, button },
            ] {
                c.app.window().dispatch_event(event);
            }
        };
        let typed = |page, thing: fn(&Case) -> Rect| {
            let c = open(page, Theme::Light, size);
            let heard = Rc::new(RefCell::new(Vec::new()));
            let hear = heard.clone();
            c.app
                .global::<Do>()
                .on_act(move |act, of| hear.borrow_mut().push(format!("{act:?} {of}")));
            let field = Rect::of(&c.some("Field")[0]);
            press_on(&c, &field);
            for text in ["x", "y"] {
                let text = slint::SharedString::from(text);
                c.app
                    .window()
                    .dispatch_event(WindowEvent::KeyPressed { text });
            }
            assert!(heard.borrow().is_empty(), "{}: still typing", c.what);
            press_on(&c, &thing(&c));
            let first = heard.borrow()[0].clone();
            assert!(
                first.starts_with("Name ") && first.contains("xy"),
                "{first}"
            );
            let key = Key::Escape.into();
            c.app
                .window()
                .dispatch_event(WindowEvent::KeyPressed { text: key });
            heard.take()[1..].to_vec()
        };
        let close = |c: &Case| Rect::of(c.some("IconButton").last().unwrap());
        assert_eq!(typed("edit", close), ["Close ", "Map "]);
        let colour = |c: &Case| {
            let round = |e: &ElementHandle| e.size().width == 28.0 && e.size().height == 28.0;
            Rect::of(c.some("Pressable").iter().find(|e| round(e)).unwrap())
        };
        assert_eq!(typed("edit", colour), ["Colour 0", "Map "]);
        if size.1 > 600 {
            let done = |c: &Case| {
                c.buttons()
                    .remove(c.buttons().iter().position(|b| b.0 == "Done").unwrap())
                    .1
            };
            assert_eq!(typed("edit", done), ["Open mac", "Map "]);
        }
        if size.0 > 640 {
            let device = |c: &Case| Rect::of(&c.by_id("Standing::glass")[1]);
            assert_eq!(typed("edit", device), ["Open mac", "Map "]);
        }
    }
}
