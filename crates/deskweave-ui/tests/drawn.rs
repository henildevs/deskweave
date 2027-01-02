// SPDX-License-Identifier: GPL-3.0-only
//! Draws each situation, light and dark, in five widths, and measures it. Without a display.
//! `PICTURES=<folder>` also writes the pictures.
mod made_up;
mod measure;

use deskweave_core::screen_line;
use deskweave_ui::state::{COLOURS, Known, Open, Theme, Undo, view};
use deskweave_ui::{
    Act, App, Do, Drag, Look, Loom, Page, Place, Press, Problem, Switch, show, words,
};
use i_slint_backend_testing::{ElementHandle, mock_elapsed_time};
use measure::{Case, Rect, SIZES, contrast, near, open, open_this, words_in};
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, Model, PhysicalSize};
use std::{cell::RefCell, collections::HashSet, rc::Rc, time::Duration};

/// A line of text is higher than its letters, so one pixel does not count.
fn meet(a: &Rect, b: &Rect) -> bool {
    a.x + 1.0 < b.right && b.x + 1.0 < a.right && a.y + 1.0 < b.bottom && b.y + 1.0 < a.bottom
}

fn control() -> slint::SharedString {
    Key::Control.into()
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
    /// Parts of one kind. A search that finds nothing would let every check pass.
    fn some(&self, kind: &str) -> Vec<ElementHandle> {
        let found = self.any(kind);
        assert!(!found.is_empty(), "{}: there is no {kind}", self.what);
        found
    }
    /// Every text that is not empty.
    fn texts(&self) -> Vec<(String, ElementHandle)> {
        let label = |e: ElementHandle| {
            Some((e.accessible_label()?.to_string(), e)).filter(|t| !t.0.is_empty())
        };
        let mut texts: Vec<_> = self.on_top("Words").into_iter().filter_map(label).collect();
        // The search gives some elements twice.
        let mut seen = std::collections::HashSet::new();
        texts.retain(|(text, e)| {
            seen.insert(format!("{text} {:?} {:?}", e.id(), e.absolute_position()))
        });
        // A page of connecting may be one sentence.
        let least = if self.app.get_page() == Page::Pair {
            1
        } else {
            2
        };
        assert!(texts.len() >= least, "{}: hardly any text", self.what);
        texts
    }
    /// Each of them, what is to be seen of it, and where that ends: in the settings what scrolls ends
    /// above the row of buttons. What lies wholly behind that row is not found at all.
    fn seen(&self, texts: Vec<(String, ElementHandle)>) -> Vec<(String, ElementHandle, Rect, f32)> {
        let bar = self.by_id("Side::bar");
        let bar = bar.first().map_or(self.h, |bar| Rect::of(bar).y);
        let cut = |(text, e)| {
            let mut r = Rect::of(&e);
            // The buttons of the row begin lower, so what begins on its edge lies behind it.
            let end = if r.y <= bar { bar } else { self.h };
            r.bottom = r.bottom.min(end.max(r.y));
            (text, e, r, end)
        };
        texts.into_iter().map(cut).collect()
    }
    fn nothing_leaves(&self) {
        let c = self;
        if let [line] = &c.by_id("Map::line")[..] {
            for name in c.by_id("Standing::name") {
                let low = Rect::of(&name).bottom - Rect::of(line).y;
                assert!(low <= 0.0, "{}: a name is {low} px in the shelf", c.what);
            }
        }
        // Two lines below a name need more room than one.
        let mores = c.by_id("Standing::more").into_iter();
        for more in mores.filter(|m| m.accessible_label().is_some_and(|text| !text.is_empty())) {
            let r = Rect::of(&more);
            let line = c.by_id("Map::line").first().map_or(c.h, |l| Rect::of(l).y);
            assert!(
                r.bottom <= line,
                "{}: a second line is in the shelf",
                c.what
            );
            let mut screens = c.any("Glass").into_iter().map(|g| Rect::of(&g));
            assert!(
                !screens.any(|g| meet(&r, &g)),
                "{}: a second line lies behind a screen",
                c.what
            );
        }
        // A button on a screen needs all of itself there.
        if c.name.starts_with("map-") {
            let screens: Vec<_> = c.any("Glass").iter().map(Rect::of).collect();
            for (text, b) in c.buttons() {
                let screen = screens.iter().find(|g| meet(g, &b));
                let has_room = screen.is_none_or(|g| {
                    b.x >= g.x + 3.0
                        && b.right <= g.right - 3.0
                        && b.y >= g.y + (g.bottom - g.y) / 3.0
                });
                assert!(has_room, "{}: no room for “{text}”", c.what);
            }
        }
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
        let texts = c.seen(c.texts());
        for (i, (text, e, r, _)) in texts.iter().enumerate() {
            let about = e
                .accessible_description()
                .expect("every text says how it is");
            assert!(
                !about.contains("cut") || may_be_cut(text),
                "{}: “{text}” is cut",
                c.what
            );
            for (other, _, o, _) in &texts[i + 1..] {
                assert!(!meet(r, o), "{}: “{text}” lies on “{other}”", c.what);
            }
        }
        // The pictures of what is shared are no texts.
        let signs: Vec<_> = c.any("Meaning").iter().map(Rect::of).collect();
        let presses: Vec<_> = c.any("Pressable").iter().map(Rect::of).collect();
        for (i, r) in signs.iter().enumerate() {
            let others = signs[i + 1..].iter().chain(&presses);
            for o in others.chain(texts.iter().map(|text| &text.2)) {
                assert!(!meet(r, o), "{}: {r:?} lies on {o:?}", c.what);
            }
        }
    }
    /// What the app says from now on.
    fn heard(&self) -> Rc<RefCell<Vec<String>>> {
        self.heard.take();
        self.heard.clone()
    }
    /// What stands in the only field.
    fn field(&self) -> String {
        let value = self.some("TextInput")[0].accessible_value();
        value.expect("a field has a value").into()
    }
    /// The buttons with their words, each once.
    fn buttons(&self) -> Vec<(String, Rect)> {
        let mut seen = std::collections::HashSet::new();
        self.any("Button")
            .iter()
            .filter_map(|b| Some((words_in(b)?, Rect::of(b))))
            .filter(|(text, _)| seen.insert(text.clone()))
            .collect()
    }
    fn button(&self, text: &str) -> Rect {
        let is_it = |b: &(String, Rect)| b.0 == text;
        self.buttons().into_iter().find(is_it).expect(text).1
    }
    /// Draws another situation in the same window.
    fn turn(&self, name: &str) {
        let (known, open) = made_up::situation(name).unwrap();
        show(&self.app, view(&known, &open));
    }
    /// Files hang over the window there.
    fn drag(&self, at: LogicalPosition) {
        let drag = self.app.global::<Drag>();
        drag.set_x(at.x);
        drag.set_y(at.y);
        mock_elapsed_time(Duration::from_millis(20));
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

/// A screen of 1920x1080 at 225 percent, without the taskbar.
#[test]
fn on_a_low_screen_the_map_scrolls() {
    let mut scrolled = 0;
    for name in made_up::NAMES {
        // What of the map, or of connecting, is whole in the window. The side scrolls itself.
        let seen = |c: &Case| {
            let of = |text: String, e: &ElementHandle| (text, Rect::of(e));
            let label = |e: &ElementHandle| of(format!("{:?}", e.accessible_label()), e);
            let all = c.any("Pressable").into_iter().chain(c.any("Glass"));
            let all = all.map(|e| label(&e));
            let texts = c.texts().into_iter().map(|(text, e)| of(text, &e));
            all.chain(texts)
                .filter(|(_, r)| c.app.get_page() != Page::Side || r.x < c.side())
                .filter(|(_, r)| r.y >= 0.0 && r.bottom <= c.h + 0.1)
                .map(|(text, _)| text)
                .collect::<HashSet<_>>()
        };
        let higher = open(name, Theme::Light, (853, 480));
        let expected = seen(&higher);
        let is_cut = |e: &ElementHandle| {
            e.accessible_description()
                .is_some_and(|e| e.contains("cut"))
        };
        let texts = higher.texts().into_iter();
        let cut: Vec<_> = texts
            .filter(|(_, e)| is_cut(e))
            .map(|(text, _)| text)
            .collect();
        let c = open(name, Theme::Light, (853, 432));
        c.texts_are_whole(|text| cut.iter().any(|cut| cut == text));
        let mut found = seen(&c);
        scrolled += expected.difference(&found).count();
        // It can be undone only for a moment.
        if !c.app.get_said().is_empty() {
            for toast in c.by_id("Map::toast") {
                assert!(Rect::of(&toast).bottom <= c.h, "{}", c.what);
            }
        }
        for delta_y in [500.0, -500.0] {
            c.send(WindowEvent::PointerScrolled {
                position: slint::LogicalPosition::new(200.0, 300.0),
                delta_x: 0.0,
                delta_y,
            });
            mock_elapsed_time(Duration::from_millis(600));
            found.extend(seen(&c));
        }
        let never: Vec<_> = expected.difference(&found).collect();
        assert!(never.is_empty(), "{}: {never:?}", c.what);
    }
    assert!(scrolled > 0, "there was nothing to scroll");
}

#[test]
fn no_row_is_stretched() {
    let rows = std::cell::Cell::new(0);
    each(&[Theme::Light], |c| {
        // When it last looked goes on with the row above, and is lower. Only these pages have that line, and once.
        let has_line = [
            "screen-last",
            "screen-last-asks",
            "screen-last-old",
            "screen-leaves",
            "screen-seen",
            "screen-sign",
        ];
        let mut lower = usize::from(has_line.contains(&c.name));
        for row in c.any("LineView") {
            rows.set(rows.get() + 1);
            // A text of another device needs as many lines as it needs.
            let most = match c.name {
                "copied" | "messages" => 200.0,
                "picture" | "picture-tall" | "picture-tiny" => 240.0,
                _ => 100.0,
            };
            let least = match lower {
                1 if row.size().height < 52.0 => 20.0,
                _ => 52.0,
            };
            lower -= usize::from(least < 52.0);
            assert!(
                (least..most).contains(&row.size().height),
                "{}: a row of {}",
                c.what,
                row.size().height
            );
        }
    });
    assert!(rows.get() > 300);
}

const COUNTED: &str = "today from 14:02 to 14:03, and 2 more times since 28 December";
/// So often in 31 days, if it begins again as soon as it may.
const LONGEST_COUNT: &str = "from 30 September 2026 at 11:38 PM to 1 October 2026 at 12:22 AM, and 133920 more times since 28 September 2026";

/// The longest words need more than one line, and all of them can be read.
#[test]
fn the_longest_last_look_is_whole() {
    for (situation, when) in [
        ("screen-last", "today from 10:38 to 10:52"),
        ("screen-last-away", "today from 10:38 to 10:52"),
        ("screen-last-asks", "on Wednesday from 10:38 AM to 12:52 PM"),
        (
            "screen-last",
            "from yesterday at 11:38 PM to today at 12:22 AM",
        ),
        ("screen-last-away", "on Wednesday from 10:38 AM to 12:52 PM"),
        (
            "screen-last-away",
            "from 30 September 2026 at 11:38 PM to 1 October 2026 at 12:22 AM",
        ),
        (
            "screen-last",
            "from 30 September 2026 at 11:38 PM to 1 October 2026 at 12:22 AM",
        ),
        (
            "screen-last-old",
            "today from 14:02 to 14:03, and 1 more time today",
        ),
        ("screen-last", COUNTED),
        ("screen-last", LONGEST_COUNT),
        ("screen-last-away", COUNTED),
        ("screen-last-away", LONGEST_COUNT),
    ] {
        // As `day_of` and `more_looks` give it.
        let glued = [" AM", " PM", "to ", "1 O", "30 S", "28 S", "28 D"];
        let when = glued.iter().fold(when.to_owned(), |when, part| {
            when.replace(part, &part.replace(' ', "\u{a0}"))
        });
        let (mut known, open) = made_up::situation(situation).unwrap();
        for device in &mut known.devices {
            if !device.last_look.is_empty() {
                device.last_look = when.as_str().into();
            }
        }
        for theme in [Theme::Light, Theme::Dark] {
            for size in SIZES.into_iter().chain([(420, 1100), (1060, 1100)]) {
                let mut c = open_this(situation, &known, &open, theme, size);
                c.what += &format!(" with {when:?}");
                c.nothing_leaves();
                c.texts_are_whole(|_| false);
                if let Some(folder) = std::env::var_os("PICTURES")
                    && (size.1 == 1100 || size == (380, 480))
                {
                    let file = format!(
                        "{situation}-{}-{theme:?}-{}.png",
                        when.chars().count(),
                        size.0
                    );
                    let file = std::path::Path::new(&folder).join(file);
                    made_up::picture(&c.app, file.to_str().unwrap()).unwrap();
                }
            }
        }
    }
}

/// Who ended the pair and when it had looked: all of it can be read, and "OK" is there. Only the smallest app has no room for
/// the longest one.
#[test]
fn the_longest_note_is_whole() {
    let longest =
        "from 30\u{a0}September 2026 at 11:38\u{a0}PM to\u{a0}1\u{a0}October 2026 at 12:22\u{a0}AM";
    let name = "W".repeat(32);
    let (short, today) = ("MacBook", "today from 10:38 to\u{a0}10:52");
    // On Your desk, and where the app opens when nobody is paired any more.
    for (page, it, when) in [
        ("forgot-us", short, today),
        ("forgot-us", short, COUNTED),
        ("forgot-us", &name, longest),
        ("forgot-us", &name, LONGEST_COUNT),
        ("forgot-us-last", short, today),
        ("forgot-us-last", short, COUNTED),
        ("forgot-us-last", &name, longest),
        ("forgot-us-last", &name, LONGEST_COUNT),
    ] {
        let (mut known, open) = made_up::situation(page).unwrap();
        let says = words::forgot_us_after(it, when);
        known.gone.as_mut().unwrap().text = (&*says).into();
        for theme in [Theme::Light, Theme::Dark] {
            for size in SIZES.into_iter().chain([(420, 640), (1060, 640)]) {
                let mut c = open_this(page, &known, &open, theme, size);
                c.what += &format!(" of {it}");
                c.nothing_leaves();
                c.texts_are_whole(|_| false);
                let texts = c.texts();
                let how = |says: &str| {
                    let is_it =
                        |text: &str| text.replace('\u{a0}', " ") == says.replace('\u{a0}', " ");
                    let (_, e) = texts.iter().find(|(text, _)| is_it(text)).expect(says);
                    e.accessible_description().unwrap()
                };
                let has_room = size != (380, 480)
                    || ![longest, LONGEST_COUNT].contains(&when)
                    || page != "forgot-us";
                assert_eq!(how(&says).contains("low"), !has_room, "{}", c.what);
                how("OK");
                if let Some(folder) = std::env::var_os("PICTURES")
                    && (size.1 == 640 || size == (380, 480))
                {
                    let file = format!(
                        "{page}-{}-{}-{theme:?}-{}.png",
                        it.len(),
                        when.len(),
                        size.0
                    );
                    let file = std::path::Path::new(&folder).join(file);
                    made_up::picture(&c.app, file.to_str().unwrap()).unwrap();
                }
            }
        }
    }
}

/// Drawn as if the line ended there by hand, it is the same picture.
#[test]
fn a_time_is_never_torn_apart() {
    let (mut known, open) = made_up::situation("screen-last-asks").unwrap();
    let mut drawn = |end: &str| {
        for device in &mut known.devices {
            if !device.last_look.is_empty() {
                let when = format!("on Wednesday from 10:38\u{a0}AM{end}to\u{a0}12:52\u{a0}PM");
                device.last_look = when;
            }
        }
        let c = open_this("asks", &known, &open, Theme::Light, (420, 1100));
        c.app.window().take_snapshot().unwrap().as_bytes().to_vec()
    };
    assert!(drawn(" ") == drawn("\n"));
}

/// It is about the row above it: no line between them, below the words there, and no higher than it needs.
#[test]
fn when_it_last_looked_goes_on_with_the_row_above() {
    for (name, said) in [
        (
            "screen-last",
            "Last looked today from 10:38 to\u{a0}10:52, and 2 more times since 12\u{a0}December",
        ),
        (
            "screen-last-asks",
            "Last looked yesterday from 10:38 to\u{a0}10:52, and 1 more time on Monday",
        ),
        ("screen-seen", "Looks at it now"),
    ] {
        let c = open(name, Theme::Light, (1060, 1100));
        let parts = |row: &ElementHandle, kind| {
            let parts = row.query_descendants().match_inherits(kind).find_all();
            parts.iter().map(Rect::of).collect::<Vec<_>>()
        };
        let mut rows = c.any("LineView");
        rows.sort_by(|a, b| Rect::of(a).y.total_cmp(&Rect::of(b).y));
        let is_it = |row: &ElementHandle| {
            let words = row.query_descendants().match_inherits("Words").find_all();
            words
                .iter()
                .any(|e| e.accessible_label().is_some_and(|text| text == said))
        };
        let at = rows.iter().position(is_it).expect("the line");
        let [above, row, below] = [at - 1, at, at + 1].map(|at| Rect::of(&rows[at]));
        assert!(near(above.bottom, row.y), "{}", c.what);
        // The name of that row is its first text. This one has no name, which is a text of no height.
        let [name, line] = [
            parts(&rows[at - 1], "Words")[0],
            parts(&rows[at], "Words")[1],
        ];
        assert!(near(name.x, line.x), "{}: not in line", c.what);
        let mut inside = parts(&rows[at], "Button");
        inside.push(line);
        let top = inside.iter().map(|r| r.y).fold(row.bottom, f32::min);
        let bottom = inside.iter().map(|r| r.bottom).fold(row.y, f32::max);
        assert!(near(top, row.y), "{}: room above it", c.what);
        assert!(near(bottom + 8.0, row.bottom), "{}: too high", c.what);
        let shot = c.app.window().take_snapshot().unwrap();
        let has_line = |row: &Rect| {
            let dots = [-2.0, 0.0].map(|down| {
                let (x, y) = (row.x + 20.0, row.y + down);
                shot.as_slice()[y as usize * shot.width() as usize + x as usize]
            });
            dots[0] != dots[1]
        };
        assert_eq!(
            (has_line(&row), has_line(&below)),
            (false, true),
            "{}",
            c.what
        );
    }
}

/// Each of its pixels is one of the screen, it stands above its words, and the room for it is really there.
#[test]
fn a_copied_picture_is_whole() {
    let mut fields = Vec::new();
    for name in ["picture", "picture-tall", "picture-tiny", "picture-unseen"] {
        for (width, _) in SIZES {
            // High enough that nothing has to be scrolled.
            let c = open(name, Theme::Light, (width, 1100));
            // Below it is the folder for files.
            let row = c.any("LineView").iter().rev().nth(1).map(Rect::of);
            let row = row.expect("the row of it");
            let room = c.app.get_picture_width();
            assert!(near(row.right - row.x - 28.0, room), "{}: {room}", c.what);
            let [seen] = &c.by_id("PictureView::seen")[..] else {
                assert_eq!(name, "picture-unseen");
                continue;
            };
            let groups = c.app.get_right().groups;
            let mut groups = slint::Model::iter(&groups);
            let small = groups.find_map(|it| Some(it.picture.size()).filter(|s| s.width > 0));
            let small = small.expect("a picture");
            assert_eq!(seen.size().width, small.width as f32, "{}", c.what);
            assert_eq!(seen.size().height, small.height as f32, "{}", c.what);
            let field = Rect::of(&c.by_id("PictureView::field")[0]);
            let seen = Rect::of(seen);
            assert!(near(field.x, row.x + 14.0), "{}: {field:?}", c.what);
            assert!(field.right <= row.x + 14.0 + room, "{}: {field:?}", c.what);
            assert!(field.x <= seen.x && seen.right <= field.right, "{}", c.what);
            assert!(
                field.y <= seen.y && seen.bottom <= field.bottom,
                "{}",
                c.what
            );
            let words = Rect::of(
                c.by_id("LineView::name")
                    .iter()
                    .rev()
                    .nth(1)
                    .expect("its name"),
            );
            assert!(
                field.bottom <= words.y && near(field.x, words.x),
                "{}",
                c.what
            );
            fields.push(field.right - field.x);
        }
    }
    assert_eq!(fields.len(), 18);
    assert!(
        fields.contains(&56.0) && fields.contains(&266.0),
        "{fields:?}"
    );
}

/// The one that is there is as wide as the side was. It says when another one is needed.
#[test]
fn a_copied_picture_stays_in_its_row_when_the_side_changes() {
    let (mut known, open) = made_up::situation("picture").expect("it is in the list");
    let small = deskweave_ui::picture::small(&made_up::a_picture(1200, 400)[..], (347, 165));
    known.picture = slint::Image::from_rgb8(small.expect("it is whole"));
    let c = open_this("picture", &known, &open, Theme::Light, (413, 1100));
    let resized = Rc::new(RefCell::new(0));
    let count = resized.clone();
    c.app.on_resized(move || *count.borrow_mut() += 1);
    let seen = || Rect::of(&c.by_id("PictureView::seen")[0]);
    let width = || seen().right - seen().x;
    let window = c.app.window();
    assert_eq!((width(), *resized.borrow()), (347.0, 0));
    window.set_size(PhysicalSize::new(1060, 1100));
    mock_elapsed_time(Duration::from_millis(600));
    assert_eq!((width(), *resized.borrow()), (294.0, 1));
    // One of its pixels is one of the screen.
    let scale_factor = 2.0;
    window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
    window.set_size(PhysicalSize::new(2120, 2200));
    mock_elapsed_time(Duration::from_millis(600));
    assert_eq!((width(), *resized.borrow()), (173.5, 2));
}

#[test]
fn everything_stands_on_the_margin() {
    each(&[Theme::Light], |c| {
        if c.app.get_page() == Page::Pair {
            let side = if c.w <= 740.0 { 24.0 } else { 32.0 };
            let first = c
                .by_id("Walk::row")
                .iter()
                .chain(&c.by_id("Walk::title"))
                .map(|e| Rect::of(e).x)
                .collect::<Vec<_>>();
            // There the buttons come a moment later.
            let waits = [
                "back-waits",
                "allow-waits",
                "linux-waits-light",
                "linux-waits-here",
            ];
            let waits = waits.iter().any(|it| c.what.starts_with(it));
            let least = if waits { 1 } else { 2 };
            assert!(
                first.len() >= least && first.iter().all(|x| near(*x, side)),
                "{}: {first:?}",
                c.what
            );
            return;
        }
        let last = c
            .some("IconButton")
            .iter()
            .map(|e| Rect::of(e).right)
            .fold(0.0, f32::max);
        let end = if c.what.starts_with("bar-windows") {
            c.w
        } else if c.what.starts_with("bar-its-own") {
            c.w - 155.0 // ours end before those that the system draws
        } else if c.what.starts_with("bar-gnome") && !c.what.starts_with("bar-gnome-left") {
            c.w - 11.0
        } else {
            c.w - c.m + 9.0
        };
        assert!(
            near(last, end),
            "{}: the last button ends at {last}",
            c.what
        );
        // Where an area begins and ends.
        let areas = match c.app.get_page() {
            Page::Map | Page::Pair => vec![],
            Page::Side => vec![(c.side(), c.w)],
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
fn all_screens_have_one_size_and_stand_in_lines() {
    each(&[Theme::Light], |c| {
        let shown = c.app.get_page() == Page::Map || c.app.get_page() == Page::Side && c.w > 740.0;
        let screens: Vec<Rect> = c.by_id("Standing::glass").iter().map(Rect::of).collect();
        assert_eq!(!screens.is_empty(), shown, "{}", c.what);
        let Some(one) = screens.first() else { return };
        let (w, h) = (one.right - one.x, one.bottom - one.y);
        // The note needs three lines in the smallest app.
        let least = if c.name == "forgot-us" { 48.0 } else { 55.0 };
        assert!(
            (w / h - 1.6).abs() < 0.02 && w > least,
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
fn who_is_alone_finds_the_way_to_another_device() {
    for size in SIZES {
        let c = open("map-1", Theme::Light, size);
        let button = &c.buttons()[0];
        assert_eq!(button.0, words::ADD_FIRST);
        let (at, name) = (button.1.middle(), Rect::of(&c.by_id("Standing::name")[0]));
        assert!(near(at.x, name.middle().x) && button.1.y > name.bottom);
        assert_eq!(c.press(at), ["Add "]);
        let c = open("map-2", Theme::Light, size);
        assert!(c.buttons().is_empty(), "{}: there is one already", c.what);
        // Only a phone is there, or Deskweave does not run.
        let mut phone = made_up::situation("map-2").unwrap().0;
        phone.devices.retain(|d| d.id == "phone");
        let mut away = made_up::situation("map-1").unwrap().0;
        away.away = true;
        for known in [phone, away] {
            let c = open_this("map-1", &known, &Open::Map, Theme::Light, size);
            assert!(c.buttons().is_empty(), "{}: it leads nowhere new", c.what);
        }
    }
}

/// Also when they were pulled there: the free places need the whole map only as long as one is held.
#[test]
fn two_computers_stand_in_the_middle() {
    for size in SIZES {
        for place in [Place::Left, Place::Right, Place::Above, Place::Below] {
            let (mut known, on) = made_up::situation("map-2").unwrap();
            known.devices[0].place = place;
            let c = open_this("map-2", &known, &on, Theme::Light, size);
            let both = || {
                let two = c.by_id("Standing::glass");
                assert_eq!(two.len(), 2);
                [Rect::of(&two[0]), Rect::of(&two[1])]
            };
            let ([a, b], line) = (both(), Rect::of(&c.by_id("Map::line")[0]).y);
            let across = (a.x.min(b.x) + a.right.max(b.right)) / 2.0;
            assert!(near(across, c.w / 2.0), "{} {place:?}: {across}", c.what);
            // The name below the lower one belongs to it.
            let (top, bottom) = (a.y.min(b.y) - 56.0, line - a.bottom.max(b.bottom) - 52.0);
            assert!(
                (top - bottom).abs() < 9.0,
                "{} {place:?}: {top} above, {bottom} below",
                c.what
            );
            // It stays in the hand while the map makes room, and gets the place that is shown.
            let LogicalPosition { x, y, .. } = b.middle();
            c.down(b.middle());
            for i in 1..=3u8 {
                c.point(LogicalPosition::new(x + 8.0 * f32::from(i), y));
            }
            let screens = c.by_id("Standing::glass");
            let held = |e: &ElementHandle| near(Rect::of(e).middle().x, x + 24.0);
            assert!(
                screens.iter().any(held),
                "{} {place:?}: not in the hand",
                c.what
            );
            let spots = ["Left", "Right", "Above", "Below"];
            let spots = spots.map(|name| c.texts().into_iter().find(|t| t.0 == name));
            let spots = spots.map(|spot| Rect::of(&spot.expect("each place has its name").1));
            // Its name stands in the middle of a place, which is as large as a screen.
            let (w, h) = ((b.right - b.x) / 2.0, (b.bottom - b.y) / 2.0);
            for spot in &spots {
                let LogicalPosition { x, y, .. } = spot.middle();
                assert!(
                    x - w >= -1.0 && x + w <= c.w + 1.0 && y - h >= 55.0 && y + h <= line,
                    "{} {place:?}: a place at {x}, {y} is not on the map",
                    c.what
                );
            }
            for (spot, name) in spots.iter().zip(["Left", "Right", "Above", "Below"]) {
                if name != format!("{place:?}") {
                    c.point(spot.middle());
                    c.up(spot.middle());
                    assert_eq!(c.heard.take(), [format!("mac {name}")], "{}", c.what);
                    break;
                }
            }
        }
    }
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
        if c.w <= 740.0 && c.h >= 600.0 && ["map-3", "map-5"].contains(&c.name) {
            assert!(
                near(left, c.m) && near(right, to - c.m),
                "{}: {left} to {right}",
                c.what
            );
        }
        let Some(line) = c.by_id("Map::line").first().map(|e| Rect::of(e).y) else {
            assert!(c.view.shelf.is_empty(), "{}: there is no line", c.what);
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

/// Whatever is wrong with a device: the map says it in the narrowest window, with five computers and in thick letters.
#[test]
fn every_problem_has_room_on_the_map() {
    let words = "portal_asks portal_refused no_permission not_possible after_lock portal_gone stopped_here control_stopped \
        desktop_ended mouse_hung policy_locked policy_unreadable image_failed disk_full folder_missing cannot_write password_field \
        covered no_keyboard too_many is_folder cannot_read peer_refused drag_keys drag_cross_key drag_no_file drag_no_end drag_slow \
        drag_needs_control drag_off raised locked remote not_now raised_here remote_here raised_home locked_home remote_home \
        asleep_home places_home";
    let titles = words
        .split_whitespace()
        .map(|word| words::why(word).expect(word).0);
    let ours = [
        words::DID_NOT_WORK,
        words::LOCKED,
        words::NO_MOUSE,
        words::CAME_BACK,
        words::EMERGENCY,
        words::BOTH_DIFFER,
    ];
    // The smallest window, and the lowest ones on both sides of each width where the map changes.
    let low = [380, 659, 660, 740, 741, 860, 861].map(|w| (w, 480));
    let higher = [490, 510, 560].map(|h| (741, h));
    let sizes: Vec<_> = low.into_iter().chain(higher).collect();
    for title in titles.chain(ours) {
        let (mut known, on) = made_up::situation("notes").unwrap();
        for (at, device) in known.devices.iter_mut().enumerate() {
            let problem = device.problem.get_or_insert_default();
            problem.title = title.into();
            problem.press.act = Act::Choice;
            // One stands below this computer, the others below their own.
            problem.ours = at == 0;
        }
        for size in &sizes {
            let c = open_this("notes", &known, &on, Theme::Light, *size);
            c.texts_are_whole(|_| false);
            let says = |t: &(String, _)| t.0 == words::short(title);
            assert!(c.texts().iter().filter(|t| says(t)).count() >= 4, "{title}");
        }
    }
    // How many files are on their way, and the time.
    for (files, seconds) in [((100_000, 0), 45), ((12, 12), 8000), ((3, 0), 700)] {
        let (mut known, on) = made_up::situation("map-sending").unwrap();
        let how = words::left(Some(files), seconds);
        known.sending.as_mut().unwrap().how.clone_from(&how);
        for size in &sizes {
            let c = open_this("map-sending", &known, &on, Theme::Light, *size);
            c.texts_are_whole(|_| false);
            assert!(c.texts().iter().any(|t| t.0 == how), "{how}");
        }
    }
    // Who is here, the way back, and everybody away.
    for name in ["driven", "pointer-there", "no-network"] {
        for size in &sizes {
            open(name, Theme::Light, *size).texts_are_whole(|_| false);
        }
    }
    // Beside an open page the map has the least room.
    for size in [(741, 480), (741, 640), (860, 480), (861, 480)] {
        open("driven-settings", Theme::Light, size).texts_are_whole(|_| false);
    }
}

#[test]
fn every_text_can_be_read_in_light() {
    every_text_can_be_read(Theme::Light);
}
#[test]
fn every_text_can_be_read_in_dark() {
    every_text_can_be_read(Theme::Dark);
}
fn every_text_can_be_read(theme: Theme) {
    let pictures = std::env::var_os("PICTURES");
    let read = |c: &Case| {
        let shot = c.app.window().take_snapshot().unwrap();
        if let Some(folder) = &pictures {
            let file = std::path::Path::new(folder).join(format!("{}.png", c.what));
            made_up::write(&shot, file.to_str().unwrap()).unwrap();
        }
        let pixel = |x: usize, y: usize| shot.as_slice()[y * shot.width() as usize + x];
        for (text, e, r, end) in c.seen(c.texts()) {
            let about = e.accessible_description().unwrap();
            let ink: Vec<u8> = about
                .split(' ')
                .take(3)
                .map(|n| n.parse().unwrap())
                .collect();
            let mut far = u8::MAX;
            let mut behind = std::collections::HashMap::new();
            for y in r.y.max(0.0) as usize..r.bottom as usize {
                for x in r.x as usize..(r.right.min(c.w)) as usize {
                    let p = pixel(x, y);
                    let off =
                        [(p.r, ink[0]), (p.g, ink[1]), (p.b, ink[2])].map(|(a, b)| a.abs_diff(b));
                    far = far.min(off[0].max(off[1]).max(off[2]));
                    if [p.r, p.g, p.b] != ink[..] {
                        *behind.entry([p.r, p.g, p.b]).or_insert(0) += 1;
                    }
                }
            }
            // What scrolls can end inside a line. With less than half of it nobody reads it, and what is drawn there
            // are only the tips of letters, if anything. How high that is depends on the fonts of the system.
            let line = (Rect::of(&e).bottom - r.y).min(18.0);
            if end - r.y < line / 2.0 {
                continue;
            }
            // What lies below the visible part of the side.
            let Some((back, _)) = behind.into_iter().max_by_key(|b| b.1) else {
                continue;
            };
            assert!(
                far <= 24 || Rect::of(&e).bottom > end,
                "{}: “{text}” is not to be seen",
                c.what
            );
            let contrast = contrast([ink[0], ink[1], ink[2]], back);
            assert!(
                contrast >= 4.5,
                "{}: “{text}” has {contrast:.2}, {ink:?} on {back:?}",
                c.what
            );
        }
    };
    each(&[theme], read);
    // The side has the colour of the device, and any can be chosen.
    for tone in COLOURS {
        for name in ["device", "edit"] {
            let (mut known, on) = made_up::situation(name).unwrap();
            known.devices[0].tone = tone;
            let mut c = open_this(name, &known, &on, theme, (1060, 640));
            c.what += &format!("-{tone:?}");
            read(&c);
        }
    }
}

#[test]
fn dragging_a_computer_places_it() {
    let c = open("map-5", Theme::Light, (1060, 640));
    let screens = c.by_id("Standing::glass");
    let middle = |i: usize| Rect::of(&screens[i]).middle();
    let pull = |from: LogicalPosition, to: LogicalPosition| {
        c.down(from);
        for i in 1..=8u8 {
            let part = f32::from(i) / 8.0;
            let (x, y) = (
                from.x + (to.x - from.x) * part,
                from.y + (to.y - from.y) * part,
            );
            c.point(LogicalPosition::new(x, y));
        }
        c.up(to);
        c.heard.take()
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

/// Files that another program holds over the window: who gets them, and how that is seen.
#[test]
fn files_go_to_whom_they_are_held_over() {
    let c = open("drag", Theme::Light, (1060, 640));
    let drag = c.app.global::<Drag>();
    let hints = || {
        let all = c.texts().into_iter().filter(|t| t.0 == words::LET_GO);
        all.map(|t| Rect::of(&t.1)).collect::<Vec<_>>()
    };
    let over = |e: &ElementHandle| {
        c.drag(Rect::of(e).middle());
        (drag.get_on().to_string(), drag.get_to().to_string())
    };
    let to = |on: &str, to: &str| (on.to_owned(), to.to_owned());
    let screens = c.by_id("Standing::glass");
    // This computer gets nothing: it goes to the one that gets what is let go beside all of them.
    assert_eq!(over(&screens[0]), to("", "mac"));
    assert_eq!(over(&screens[2]), to("imac", "imac"));
    let there = Rect::of(&screens[2]);
    let hint = hints();
    assert!(hint.len() == 1 && hint[0].x < there.right && hint[0].right > there.x);
    assert_eq!(over(&screens[1]), to("mac", "mac"));
    // One that is not here. Nothing invites to let go, but it is told who it was.
    let kitchen = &screens[4];
    assert_eq!(over(kitchen), to("kitchen", "kitchen"));
    assert!(hints().is_empty());
    let phones = c.any("Glass").into_iter();
    let below = |e: &ElementHandle| Rect::of(e).x < c.m + 40.0 && Rect::of(e).y > 500.0;
    let phone = phones
        .into_iter()
        .find(below)
        .expect("a phone in the shelf");
    assert_eq!(over(&phone), to("phone", "phone"));
    // They are gone, and with them all of it.
    c.turn("map-5");
    mock_elapsed_time(Duration::from_millis(20));
    assert_eq!(drag.get_to(), "");
    assert!(hints().is_empty());
}

/// The page can turn during a drag, and a device can go away. Then nobody is under the pointer any more,
/// and the next drag must not go there.
#[test]
fn who_was_under_a_drag_is_forgotten() {
    let c = open("drag", Theme::Light, (1060, 640));
    let drag = c.app.global::<Drag>();
    let imac = Rect::of(&c.by_id("Standing::glass")[2]);
    let hold = || {
        c.turn("drag");
        c.texts(); // it is laid out again
        c.drag(imac.middle());
        assert_eq!(drag.get_on(), "imac");
    };
    let then = |change: &dyn Fn(&mut Known, &mut Open)| {
        let (mut known, mut on) = made_up::situation("drag-side").unwrap();
        change(&mut known, &mut on);
        show(&c.app, view(&known, &on));
        mock_elapsed_time(Duration::from_millis(20));
        let (on, to) = (drag.get_on(), drag.get_to());
        // The next drag, over nobody.
        drag.set_x(-1.0);
        c.turn("drag-side");
        mock_elapsed_time(Duration::from_millis(20));
        assert_eq!((&*drag.get_on(), &*drag.get_to()), ("", "mac"));
        (on.to_string(), to.to_string())
    };
    // Something else is drawn anew, and the pointer has not moved.
    hold();
    c.turn("drag");
    mock_elapsed_time(Duration::from_millis(20));
    assert_eq!(drag.get_on(), "imac");
    let none = (String::new(), "mac".to_owned());
    let nobody = (String::new(), String::new());
    hold();
    assert_eq!(then(&|known, _| known.drag = None), nobody);
    hold();
    assert_eq!(
        then(&|_, on| *on = made_up::situation("open-1").unwrap().1),
        nobody
    );
    hold();
    assert_eq!(
        then(&|known, _| known.devices.retain(|d| d.id != "imac")),
        none
    );
    // The side takes the place of the map.
    hold();
    c.app
        .window()
        .set_size(slint::LogicalSize::new(380.0, 680.0));
    assert_eq!(then(&|_, _| ()), none);
}

/// Who aims at something must find it where it was.
#[test]
fn nothing_moves_when_files_come() {
    let c = open("device", Theme::Light, (1060, 640));
    let places = |c: &Case| {
        let all = c.any("Glass").into_iter().chain(c.by_id("Grab::touch"));
        all.map(|e| Rect::of(&e)).collect::<Vec<_>>()
    };
    let before = places(&c);
    c.turn("drag-side");
    for r in &before {
        c.drag(r.middle());
        assert_eq!(places(&c), before, "over {r:?}");
    }
}

/// One ring on the map and one invitation there, at the device that gets the files. Its open side says it, too. None where
/// nothing can go.
#[test]
fn only_who_gets_the_files_invites() {
    // The situation, if Deskweave is paused, over which screen of the map; then the rings on the map, the
    // ring of the side, and how often it says "Let go to send".
    for (name, paused, over, expected) in [
        ("drag", false, None, (1, 0, 1)),
        ("drag", false, Some(2), (1, 0, 1)),
        ("drag", true, None, (0, 0, 0)),
        ("drag", true, Some(2), (0, 0, 0)),
        ("drag-side", false, None, (1, 1, 2)),
        ("drag-side", false, Some(1), (1, 0, 1)),
        ("drag-side", false, Some(2), (1, 0, 1)),
        ("drag-side", false, Some(4), (0, 0, 0)),
        ("drag-side", true, None, (0, 0, 0)),
        ("nothing-on", false, None, (0, 0, 0)),
        ("nothing-on", false, Some(2), (1, 0, 1)),
    ] {
        let (mut known, on) = made_up::situation(name).unwrap();
        known.drag = Some("mac".into());
        known.paused = paused;
        let c = open_this(name, &known, &on, Theme::Light, (1060, 640));
        let at = over.map(|n: usize| Rect::of(&c.by_id("Standing::glass")[n]).middle());
        c.drag(at.unwrap_or(LogicalPosition::new(-1.0, -1.0)));
        let says = c.texts().iter().filter(|t| t.0 == words::LET_GO).count();
        let rings = |id| c.by_id(id).len();
        assert_eq!(
            (rings("Standing::ring"), rings("Side::taker"), says),
            expected,
            "{name}, paused: {paused}, over {over:?}"
        );
    }
}

/// Whatever page of a device is open: what falls beside all devices goes to it, and exactly one ring says so, for a
/// phone in the row below. The keyboard has none meanwhile.
#[test]
fn where_files_go_there_is_one_ring() {
    for theme in [Theme::Light, Theme::Dark] {
        for (name, to) in [
            ("drag", "mac"),
            ("drag", "phone"),
            ("device", "mac"),
            ("edit", "mac"),
            ("forget", "mac"),
            ("message", "phone"),
            ("phone", "phone"),
        ] {
            let (mut known, on) = made_up::situation(name).unwrap();
            known.drag = Some(to.into());
            let c = open_this(name, &known, &on, theme, (1060, 640));
            let drag = c.app.global::<Drag>();
            c.drag(LogicalPosition::new(-1.0, -1.0));
            let main = c.app.global::<Look>().get_plain().main;
            let main = [main.red(), main.green(), main.blue()];
            // The ring of a screen, and which one of the row has one, with its colour.
            let rings = || {
                let shot = c.app.window().take_snapshot().unwrap();
                let at = |r: &Rect| {
                    let (x, y) = (r.x + 1.0, r.middle().y);
                    let p = shot.as_slice()[y as usize * shot.width() as usize + x as usize];
                    [p.r, p.g, p.b]
                };
                let map = c.by_id("Standing::ring");
                let row = c.by_id("Map::lying");
                let map: Vec<_> = map.iter().map(|e| at(&Rect::of(e))).collect();
                let surface = c.app.global::<Look>().get_plain().surface;
                let surface = [surface.red(), surface.green(), surface.blue()];
                let row = row.iter().map(|e| at(&Rect::of(e)));
                (
                    map,
                    row.map(|p| Some(p).filter(|p| *p != surface))
                        .collect::<Vec<_>>(),
                )
            };
            let expected = match to {
                "mac" => (vec![main], vec![None, None]),
                _ => (vec![], vec![Some(main), None]),
            };
            assert_eq!(rings(), expected, "{} to {to}", c.what);
            // The keyboard is at another device: in the row if the files go to the map, and the other way round.
            drag.set_over(false);
            let is_at_another = (0..20).any(|_| {
                c.key(Key::Tab);
                let (map, row) = rings();
                match to {
                    "mac" => row.iter().any(Option::is_some),
                    _ => !map.is_empty(),
                }
            });
            assert!(is_at_another, "{}", c.what);
            drag.set_over(true);
            assert_eq!(rings(), expected, "{} to {to}, with the keyboard", c.what);
        }
    }
}

/// In a narrow window the page covers the map. So the frame of the page says it, whatever page it is.
#[test]
fn the_page_that_covers_the_map_says_who_gets_the_files() {
    for theme in [Theme::Light, Theme::Dark] {
        for size in [(380, 480), (380, 560), (1060, 640)] {
            for (name, to) in [
                ("device", "mac"),
                ("edit", "mac"),
                ("forget", "mac"),
                ("message", "phone"),
                ("phone", "phone"),
            ] {
                for gets in [true, false] {
                    let (mut known, on) = made_up::situation(name).unwrap();
                    known.drag = Some(to.into());
                    let device = known.devices.iter_mut().find(|d| d.id == to);
                    let files = device.unwrap().choices.iter_mut().find(|c| c.0 == "files");
                    files.unwrap().1 = if gets { Switch::On } else { Switch::Off };
                    let c = open_this(name, &known, &on, theme, size);
                    c.drag(LogicalPosition::new(-1.0, -1.0));
                    assert_eq!(
                        c.by_id("Side::taker").len(),
                        usize::from(gets),
                        "{}",
                        c.what
                    );
                    let shot = c.app.window().take_snapshot().unwrap();
                    let at = |x: f32| {
                        let row = shot.height() as usize / 2;
                        let p = shot.as_slice()[row * shot.width() as usize + x as usize];
                        [p.r, p.g, p.b]
                    };
                    let far = contrast(at(c.side() + 1.5), at(c.side() + 8.0));
                    assert_eq!(far > 3.0, gets, "{}: {far}", c.what);
                }
            }
        }
    }
}

/// A row of the shelf that is scrolled away takes nothing that is meant for the map.
#[test]
fn what_is_scrolled_away_gets_nothing() {
    let (mut known, on) = made_up::situation("drag").unwrap();
    for n in 0..40 {
        let mut phone = known.device("phone").unwrap().clone();
        phone.id = format!("phone{n}");
        known.devices.push(phone);
    }
    let c = open_this("drag", &known, &on, Theme::Light, (1060, 640));
    let drag = c.app.global::<Drag>();
    let pile = Rect::of(&c.by_id("Map::pile")[0]);
    let grabs = c.any("Grab").into_iter().map(|grab| Rect::of(&grab));
    let row = grabs
        .into_iter()
        .find(|r| r.y < pile.bottom && r.bottom > pile.bottom);
    let row = row.expect("one is cut by the edge");
    for (y, is_in) in [(pile.bottom - 2.0, true), (pile.bottom + 2.0, false)] {
        c.drag(LogicalPosition::new(row.middle().x, y));
        assert_eq!(drag.get_on() != "", is_in, "{y}");
    }
}

#[test]
fn both_ways_to_send_are_buttons_of_one_width() {
    for size in SIZES {
        let c = open("device", Theme::Light, size);
        let (files, folder) = (c.button(words::SEND), c.button(words::SEND_FOLDER));
        let wide = |r: &Rect| r.right - r.x;
        assert!(
            near(wide(&files), wide(&folder)) && files.y == folder.y,
            "{}",
            c.what
        );
        assert!(near(folder.x - files.right, 8.0), "{}", c.what);
        // Whoever takes no folders has only the one, and says it.
        let c = open("phone", Theme::Light, size);
        assert!(c.buttons().iter().all(|b| b.0 != words::SEND_FOLDER));
        let says = |t: &(String, _)| t.0 == "Send and receive, no folders";
        assert!(c.texts().iter().any(says), "{}", c.what);
    }
}

#[test]
fn the_keyboard_reaches_everything() {
    let c = open("device", Theme::Light, (1060, 640));
    let heard = c.heard();
    for i in 0..12 + 13 + 13 + 7 {
        c.key(Key::Tab);
        // "Send" goes away when it is pressed, so the Tab key begins again after it. So does the one for a folder.
        if !(12..24).contains(&i) && !(25..38).contains(&i) {
            c.key(Key::Return);
        }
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
        "Send ",
        "SendFolder ",
        "Choice control off",
        "Choice clipboard off",
        "Choice files off",
        "Choice drag on",
        "Choice be-controlled on",
    ];
    assert_eq!(heard.take()[..expected.len()], expected);
    heard.take();
    c.send(WindowEvent::KeyPressed { text: control() });
    c.key("q");
    c.send(WindowEvent::KeyReleased { text: control() });
    c.key("q");
    assert_eq!(heard.take(), ["Close "]);
    c.key(Key::Escape);
    assert_eq!(heard.take(), ["Map "]);
}

/// "Done" and "Change" come a moment later. They take the room that was kept for them.
#[test]
fn nothing_moves_when_done_appears() {
    for size in SIZES {
        let c = open("back-waits", Theme::Light, size);
        let places = |c: &Case| {
            let all = ["Walk::picture", "Walk::title", "Walk::text"].map(|id| c.by_id(id));
            all.map(|e| Rect::of(&e[0]))
        };
        let (before, heard) = (places(&c), c.heard());
        for _ in 0..4 {
            c.key(Key::Tab);
            c.key(Key::Return);
        }
        assert!(heard.take().iter().all(|it| it == "Close "), "{size:?}");
        c.turn("back-1");
        assert_eq!(places(&c), before, "{size:?}");
        let done = c.button("Done").middle();
        c.turn("back-waits");
        c.click(done);
        assert!(heard.take().is_empty(), "{size:?}");
        c.turn("back-1");
        mock_elapsed_time(Duration::from_secs(1));
        c.click(done);
        assert_eq!(heard.take(), ["Walk done"], "{size:?}");
    }
}

/// One press answers one question, also if the next one stands there before the hand is away.
#[test]
fn a_press_answers_only_what_was_asked() {
    let ms = |ms| mock_elapsed_time(Duration::from_millis(ms));
    for size in SIZES {
        for (from, to, button, first, next) in [
            ("first-windows", "open-1", "Go on", "Walk start", "Close "),
            (
                "open-2",
                "none-linux",
                "It is open there",
                "Walk nothing",
                "Walk address",
            ),
            (
                "code-types",
                "code-shows",
                "Show it here",
                "Walk show",
                "Walk aside",
            ),
            (
                "allow",
                "stands-1",
                "Open System Settings",
                "Walk system",
                "Walk side 2",
            ),
            ("back-1", "map-5", "Done", "Walk done", "Add "),
            (
                "stands-2",
                "linux-gnome",
                "Go on",
                "Walk side",
                "Walk system",
            ),
            (
                "many",
                "code-types",
                "Studio PC",
                "Walk one studio",
                "Walk show",
            ),
            (
                "not-here",
                "forget",
                "Forget this device",
                "Forget kitchen",
                "",
            ),
            ("forget", "map-5", "Forget", "ForgetNow mac", "Add "),
            ("settings", "keys", "Keys and help", "Keys ", ""),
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
            let at = c.button(button).middle();
            let (down, up) = (|| c.down(at), || c.up(at));
            let key = |key: Key| c.send(WindowEvent::KeyPressed { text: key.into() });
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

            // Here the keys would open a list on the way.
            if from == "settings" {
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
                    c.send(WindowEvent::KeyPressRepeated { text: held.into() });
                    ms(40);
                }
                assert_eq!(heard.take(), [first], "{what}: {held:?} held");
                key(held);
                assert_eq!(heard.take(), [""; 0], "{what}: no button has the keyboard");
                key(Key::Tab);
                key(held);
                let reached = heard.take();
                if !next.is_empty() {
                    assert_eq!(reached, [next], "{what}: Tab begins again");
                }
                turn(&c.app, from);
                turn(&c.app, to);
                key(Key::Escape);
                let away = match to {
                    "map-5" => vec![],
                    "forget" => vec!["Map "],
                    _ => vec!["Cancel "],
                };
                assert_eq!(heard.take(), away, "{what}: Escape leads away");
            }
        }
    }
}

// Side by side, because each of them takes long.
#[test]
fn names_that_hurt() {
    with_names_that_hurt(&[(1060, 640)]);
}
#[test]
fn names_that_hurt_in_a_small_window() {
    with_names_that_hurt(&[(760, 620)]);
}
#[test]
fn names_that_hurt_in_the_smallest_window() {
    with_names_that_hurt(&[(380, 480)]);
}
fn with_names_that_hurt(sizes: &[(u32, u32)]) {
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
            let (mut known, mut open) = made_up::situation_with(situation, name).unwrap();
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
            let walk = &mut known.walk;
            let left = walk.left.iter_mut();
            for it in walk.many.iter_mut().chain(left).chain([&mut walk.other]) {
                it.name.clone_from(name);
            }
            let files = known.devices.iter_mut();
            for file in files.flat_map(|d| d.received.iter_mut().chain(&mut d.arrived)) {
                file.name = words::shown(name).into();
            }
            let messages = known.devices.iter_mut().filter_map(|d| d.message.as_mut());
            for message in messages.chain(match &mut open {
                Open::Message(message) => Some(message),
                _ => None,
            }) {
                message.app = words::clean(name);
                message.title = words::shown(name);
                message.text = words::clean(name);
                message.buttons = vec![words::clean(name); 3];
            }
            for &size in sizes {
                let mut c = open_this(situation, &known, &open, Theme::Light, size);
                c.what += &format!(" with {name:?}");
                if let Some(folder) = std::env::var_os("PICTURES")
                    && [
                        "share-2",
                        "stands-2",
                        "go-1",
                        "back-1",
                        "forget",
                        "screen-sign",
                        "map-not-finished",
                        "map-files-wait",
                    ]
                    .contains(situation)
                {
                    let n = names.iter().position(|n| n == name).unwrap();
                    let file = format!("name-{n}-{situation}-{}x{}.png", size.0, size.1);
                    let file = std::path::Path::new(&folder).join(file);
                    made_up::picture(&c.app, file.to_str().unwrap()).unwrap();
                }
                c.nothing_leaves();
                // Only where a name stands on its own in one line, on the map or a button, it may end in dots.
                c.texts_are_whole(|text| {
                    let used_by = words::used_by(name);
                    let again = words::walk::again(name);
                    let all = [words::shown(name), words::stranger(name), used_by, again];
                    all.contains(&text.to_owned())
                });
            }
        }
    }
}

#[test]
fn a_field_hands_over_its_text_before_the_press() {
    for size in SIZES {
        let press_on = |c: &Case, r: &Rect| c.click(r.middle());
        let typed = |page, thing: fn(&Case) -> Rect| {
            let c = open(page, Theme::Light, size);
            let heard = c.heard();
            let field = Rect::of(&c.some("Field")[0]);
            press_on(&c, &field);
            c.key("x");
            c.key("y");
            assert!(heard.borrow().is_empty(), "{}: still typing", c.what);
            press_on(&c, &thing(&c));
            let first = heard.borrow()[0].clone();
            assert!(
                first.starts_with("Name ") && first.contains("xy"),
                "{first}"
            );
            let shown = c.some("TextInput")[0].accessible_value();
            assert!(
                shown.is_none_or(|t| !t.contains("xy")),
                "a name that is not taken goes"
            );
            c.key(Key::Escape);
            heard.take()[1..].to_vec()
        };
        let close = |c: &Case| Rect::of(c.some("IconButton").last().unwrap());
        assert_eq!(typed("edit", close), ["Close ", "Map "]);
        let c = open("address-1", Theme::Light, size);
        let heard = c.heard();
        press_on(&c, &Rect::of(&c.some("TextInput")[0]));
        c.key("x");
        c.key(Key::Return);
        assert_eq!(heard.take(), ["Walk call x"]);
        // Another window gets the keyboard: half a name is not taken, and half an address not called.
        let half = |page| {
            let c = open(page, Theme::Light, size);
            press_on(&c, &Rect::of(&c.some("TextInput")[0]));
            c.key("x");
            c.key("y");
            c
        };
        let elsewhere = |c: &Case| {
            let heard = c.heard();
            for active in [false, true] {
                let event = WindowEvent::WindowActiveChanged(active);
                c.send(event);
                mock_elapsed_time(Duration::from_millis(50));
            }
            assert_eq!(heard.take(), [""; 0], "{}", c.what);
            heard
        };
        for key in [Key::Tab, Key::Backtab, Key::Escape, Key::Return] {
            let c = half("edit");
            let heard = elsewhere(&c);
            c.key(key);
            assert!(heard.borrow()[0].contains("xy"), "{}: {key:?}", c.what);
        }
        // Ctrl+Q closes the window, and the name is not lost.
        let c = half("edit");
        let heard = c.heard();
        c.send(WindowEvent::KeyPressed { text: control() });
        c.key("q");
        c.send(WindowEvent::KeyReleased { text: control() });
        assert!(heard.borrow()[0].contains("xy"), "{}", c.what);
        assert_eq!(heard.take()[1..], ["Close "]);
        // The desktop closes it, for example with Alt+F4.
        let c = half("edit");
        let heard = c.heard();
        deskweave_ui::end_typing(&c.app);
        assert!(heard.take()[0].contains("xy"), "{}", c.what);
        let c = half("address-1");
        let heard = elsewhere(&c);
        press_on(&c, &c.button("Connect"));
        assert_eq!(heard.take(), ["Walk call xy"]);
        let c = half("address-1");
        let heard = c.heard();
        c.key(Key::Escape);
        assert_eq!(heard.take(), ["Cancel "]);
        // Each sign of an answer is kept, and only Return and its button send it.
        let (known, mut on) = made_up::situation("message").unwrap();
        let c = open_this("message", &known, &on, Theme::Light, size);
        let heard = c.heard();
        let row = Rect::of(&c.some("LineView")[0]);
        // Where its name stands.
        c.click(LogicalPosition::new(row.x + 20.0, row.y + 12.0));
        let mut text = c.field();
        // To its end. The key "End" does not do that on a Mac.
        for _ in text.chars() {
            c.key(Key::RightArrow);
        }
        for sign in ["x", "y", "z"] {
            c.key(sign);
            text.push_str(sign);
            assert_eq!(heard.take(), [format!("Name {text}")]);
            let Open::Message(message) = &mut on else {
                unreachable!("it is a message");
            };
            message.typed.clone_from(&text);
            show(&c.app, view(&known, &on));
        }
        let mute = c.buttons().into_iter().find(|b| b.0.contains("Mute"));
        let back_in = || press_on(&c, &Rect::of(&c.some("Field")[0]));
        for (step, says) in [
            (&(|| c.key(Key::Tab)) as &dyn Fn(), None),
            (&|| c.key(Key::Backtab), None),
            (
                &|| press_on(&c, &mute.as_ref().unwrap().1),
                Some("Answer 9f3c2a7b1d5e6f80 2"),
            ),
            (&|| drop(elsewhere(&c)), None),
        ] {
            back_in();
            let heard = c.heard();
            step();
            // `elsewhere` looks at this itself.
            assert_eq!(heard.take(), says.as_slice(), "{}", c.what);
            assert_eq!(c.field(), text, "{}", c.what);
        }
        back_in();
        let heard = c.heard();
        c.key(Key::Return);
        assert_eq!(heard.take(), ["Answer 9f3c2a7b1d5e6f80 reply"]);
        let colour = |c: &Case| {
            let round = |e: &ElementHandle| e.size().width == 28.0 && e.size().height == 28.0;
            Rect::of(c.some("Pressable").iter().find(|e| round(e)).unwrap())
        };
        assert_eq!(typed("edit", colour), ["Colour 0", "Map "]);
        if size.1 > 600 {
            assert_eq!(typed("edit", |c| c.button("Done")), ["Open mac", "Map "]);
        }
        if size.0 > 740 {
            let device = |c: &Case| Rect::of(&c.by_id("Standing::glass")[1]);
            assert_eq!(typed("edit", device), ["Open mac", "Map "]);
        }
    }
}

#[test]
fn who_goes_away_is_let_go() {
    // The one that is pulled goes, or one before it, or one after it. Who stays never moves by itself.
    for gone in 0..4 {
        let c = open("map-5", Theme::Light, (1060, 640));
        let heard = c.heard();
        let at = |i: usize| Rect::of(&c.by_id("Standing::glass")[i]).middle();
        let (from, to) = (at(1), at(3));
        c.down(from);
        let half = LogicalPosition::new((from.x + to.x) / 2.0, (from.y + to.y) / 2.0);
        c.point(half);
        assert_eq!(c.app.global::<Do>().get_held(), "mac");
        let (mut known, open) = made_up::situation("map-5").unwrap();
        known.devices.remove(gone);
        show(&c.app, view(&known, &open));
        c.point(to);
        c.up(to);
        assert_eq!(heard.take(), [""; 0], "{gone} went");
        assert_eq!(c.app.global::<Do>().get_held(), "");
    }
}

#[test]
fn arrows_choose_nothing_before_enter() {
    let c = open("device", Theme::Light, (1060, 1000));
    let heard = c.heard();
    let choice = Rect::of(&c.some("Choice")[0]);
    let at = choice.middle();
    for (keys, chosen) in [
        (
            vec![Key::DownArrow, Key::DownArrow, Key::Return],
            vec!["Place 3"],
        ),
        (
            vec![Key::UpArrow, Key::UpArrow, Key::UpArrow, Key::Return],
            vec!["Place 0"],
        ),
        (vec![Key::DownArrow, Key::Escape], vec![]),
    ] {
        c.click(at);
        keys.into_iter().for_each(|k| c.key(k));
        assert_eq!(heard.take(), chosen);
    }
    c.click(at);
    // The third word of the list.
    c.click(LogicalPosition::new(
        at.x,
        choice.bottom + 4.0 + 5.0 + 2.5 * 32.0,
    ));
    assert_eq!(heard.take(), ["Place 2"]);
    c.key(Key::Escape);
    assert_eq!(heard.take(), ["Map "], "the list is closed");
}

#[test]
fn many_phones_leave_room_for_the_map() {
    for size in SIZES {
        let (mut known, open) = made_up::situation("map-5").unwrap();
        for i in 0..30 {
            let mut phone = known.device("phone").unwrap().clone();
            phone.id = format!("phone{i}");
            known.devices.push(phone);
        }
        let c = open_this("map-5", &known, &open, Theme::Light, size);
        let line = Rect::of(&c.by_id("Map::line")[0]).y;
        assert!(line > c.h * 0.6, "{}: the phones begin at {line}", c.what);
        for screen in c.by_id("Standing::name") {
            assert!(Rect::of(&screen).bottom < line, "{}", c.what);
        }
        // The Tab key brings the last one into sight.
        for _ in 0..2 + 5 + 32 {
            c.key(Key::Tab);
        }
        let heard = c.heard();
        c.key(Key::Return);
        assert_eq!(heard.take(), ["Open old"]);
        let last = c
            .by_id("Map::lying")
            .iter()
            .map(|e| Rect::of(e).bottom)
            .fold(0.0, f32::max);
        assert!(last <= c.h, "{}: the last one ends at {last}", c.what);
    }
}

#[test]
fn undo_is_the_first_for_the_keyboard() {
    for size in SIZES {
        for name in ["moved", "forgotten"] {
            let c = open(name, Theme::Light, size);
            let heard = c.heard();
            for _ in 0..4 {
                c.key(Key::Tab);
                c.key(Key::Return);
            }
            assert!(heard.take().contains(&"Undo ".into()), "{}", c.what);
        }
        // Without the map in sight it is told on top.
        for (name, open, what) in [
            ("moved", Open::Edit("mac".into()), "changed places"),
            ("forgotten", Open::Edit("imac".into()), "is forgotten"),
        ] {
            let (known, _) = made_up::situation(name).unwrap();
            let c = open_this("edit", &known, &open, Theme::Light, size);
            let said = c.texts().into_iter().filter(|t| t.0.contains(what));
            assert_eq!(said.count(), 1, "{}", c.what);
            c.nothing_leaves();
            c.texts_are_whole(|_| false);
        }
    }
}

/// On a screen at 125 % the picture must reach below its frame.
#[test]
fn no_light_comes_through_beside_a_picture() {
    for scale_factor in [1.0, 1.25, 1.5, 1.75, 2.0] {
        let c = open("map-5", Theme::Light, (1400, 860));
        let window = c.app.window();
        window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
        // The window of the tests does not know the scale.
        let size = slint::LogicalSize::new(1400.0, 860.0);
        window.set_size(size.to_physical(scale_factor));
        window.dispatch_event(WindowEvent::Resized { size });
        let shot = c.app.window().take_snapshot().unwrap();
        for glass in &c.by_id("Standing::glass")[1..4] {
            let r = Rect::of(glass);
            let px = |v: f32| (v * scale_factor) as usize;
            let (x, y) = (px(r.middle().x), px(r.middle().y));
            let across = (px(r.x + 1.0)..px(r.right - 1.0)).map(|x| (x, y));
            let down = (px(r.y + 1.0)..px(r.bottom - 1.0)).map(|y| (x, y));
            for (x, y) in across.chain(down) {
                let p = shot.as_slice()[y * shot.width() as usize + x];
                let light = p.r.min(p.g).min(p.b);
                assert!(light < 200, "{scale_factor}: {light} at {x} {y}");
            }
        }
    }
}

#[test]
fn a_switch_belongs_to_the_device_it_was_pressed_for() {
    let c = open("device", Theme::Light, (1060, 640));
    let heard = c.heard();
    let toggle = Rect::of(&c.some("Toggle")[0]).middle();
    let mut known = made_up::known();
    let mut other = known.devices[0].clone();
    other.id = "other".into();
    known.devices.push(other);
    let turn = |id: &str| {
        show(&c.app, view(&known, &Open::Device(id.into())));
        mock_elapsed_time(Duration::from_millis(600));
    };
    c.down(toggle);
    turn("other");
    c.up(toggle);
    assert_eq!(heard.take(), [""; 0]);
    c.click(toggle);
    assert_eq!(heard.take(), ["Choice control off"]);

    // A window that has just been opened turns its first page.
    let (known, open) = made_up::situation("code-shows").unwrap();
    show(&c.app, view(&known, &open));
    mock_elapsed_time(Duration::from_millis(600));
    c.app.set_turn("".into());
    show(&c.app, view(&known, &open));
    let yes = c.button("Not this one").middle();
    let click = || c.click(yes);
    click();
    assert_eq!(heard.take(), [""; 0]);
    mock_elapsed_time(Duration::from_millis(600));
    click();
    assert_eq!(heard.take().len(), 1);
}

#[test]
fn a_double_click_does_not_reach_what_moves_up() {
    for size in SIZES {
        let (mut known, on) = made_up::situation("problem").unwrap();
        let c = open_this("problem", &known, &on, Theme::Light, size);
        let heard = c.heard();
        let at = c.button("Turn on").middle();
        c.click(at);
        known.devices[0].emergency = false;
        known.devices[0].choices[0].1 = Switch::On;
        show(&c.app, view(&known, &on));
        c.click(at);
        assert_eq!(heard.take().len(), 1, "{}", c.what);
    }
}

#[test]
fn the_longest_notification_has_room() {
    let title = "W".repeat(200);
    let text = "Wide words\n\n".repeat(83);
    for situation in ["messages", "message"] {
        let (mut known, mut open) = made_up::situation(situation).unwrap();
        let of_it = known.devices.iter_mut().filter_map(|d| d.message.as_mut());
        for message in of_it.chain(match &mut open {
            Open::Message(message) => Some(message),
            _ => None,
        }) {
            (message.title, message.text) = (title.clone(), text.clone());
            message.buttons = vec!["W".repeat(40); 3];
        }
        for size in SIZES {
            let c = open_this(situation, &known, &open, Theme::Light, size);
            c.nothing_leaves();
            for (words, e) in c.texts() {
                let is_low = e.accessible_description().unwrap().contains("low");
                // The page has all of the text. In a row its first lines are enough.
                let may_be = words == title || situation == "messages" && words != text;
                assert!(!is_low || may_be, "{}: “{words}” is cut", c.what);
                assert!(situation != "messages" || e.size().height < 60.0);
            }
            if situation == "message" {
                let back = |c: &Case| c.buttons().into_iter().find(|b| b.0 == "Back");
                assert!(back(&c).is_none(), "{}: it is far below", c.what);
                c.send(WindowEvent::PointerScrolled {
                    position: LogicalPosition::new(c.w - 100.0, c.h / 2.0),
                    delta_x: 0.0,
                    delta_y: -5000.0,
                });
                let back = back(&c).expect("the side scrolls").1;
                assert!(back.bottom <= c.h, "{}", c.what);
            }
        }
    }
}

#[test]
fn a_long_message_stays_in_the_shelf() {
    let (mut known, on) = made_up::situation("moved").unwrap();
    let name = "W".repeat(32);
    known.undo = Some(Undo::Moved(words::swapped(&name, &name), vec![]));
    let c = open_this("moved", &known, &on, Theme::Light, (1060, 640));
    let line = Rect::of(&c.by_id("Map::line")[0]).y;
    let toast = Rect::of(&c.by_id("Map::toast")[0]);
    let (above, below) = (toast.y - line, c.h - toast.bottom);
    assert!(
        above >= 7.0 && below >= 7.0,
        "{above} above it, {below} below"
    );
}

/// Who answers never reads a question without a name. Most computers have no font for one of these.
#[test]
fn who_looks_has_a_name_also_without_a_font_for_it() {
    open("screen-question", Theme::Light, SIZES[0]); // starts what draws
    let nobody = words::shown("");
    let whys =
        "no no_answer stopped permission locked busy off no_sign nothing_to_show silent closed";
    for name in ["\u{fdfd}".repeat(32), "\u{10fffd}".into()] {
        let is_lost = deskweave_ui::letters::readable(&name).is_empty();
        // Elsewhere the system may have a box for it.
        assert!(is_lost || name.len() > 4 || !cfg!(target_os = "linux"));
        let mut all = vec![
            words::wants_to_see(&name),
            words::sees(&name, 1),
            words::leave_open(&name),
            words::waits_for(&name),
            words::looks_at(&name),
        ];
        let ended = |why| {
            words::ended(why, &name, false, false, Some(60))
                .expect("it is told")
                .0
        };
        all.extend(whys.split(' ').map(ended));
        all.extend(words::screen_on_there("screen-look", &name));
        for said in &all {
            assert_eq!(said.contains(&nobody), is_lost, "{said}");
        }
        // The question and the sign use them.
        for (situation, said) in [("screen-question", &all[0]), ("screen-seen-map", &all[1])] {
            let (mut known, open) = made_up::situation(situation).unwrap();
            known.devices[0].name.clone_from(&name);
            let c = open_this(situation, &known, &open, Theme::Light, SIZES[0]);
            let titles = [c.view.question.title.as_str(), c.view.sight.title.as_str()];
            assert!(titles.contains(&said.as_str()), "{situation}: {titles:?}");
        }
    }
}

/// The rows of a word: 0 is nothing, 15 the full colour.
fn rows(word: &screen_line::Word) -> Vec<Vec<u32>> {
    let all = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let six = |c: u8| all.iter().position(|d| *d == c).unwrap_or(0) as u32;
    let threes = word.dots.as_bytes().chunks(4);
    let bits = threes.map(|four| four.iter().fold(0, |bits, c| bits << 6 | six(*c)));
    let dots: Vec<u32> = bits
        .flat_map(|bits| (0..6).rev().map(move |n| bits >> (4 * n) & 15))
        .collect();
    let rows = dots.chunks(word.width.div_ceil(2) as usize * 2);
    rows.take(word.height as usize)
        .map(<[u32]>::to_vec)
        .collect()
}

/// Which columns have something of a letter, between the first and the last one.
fn columns(rows: &[Vec<u32>]) -> Vec<bool> {
    let has = |x: usize| rows.iter().any(|row| row[x] > 2);
    let mut has: Vec<bool> = (0..rows[0].len()).map(has).collect();
    let last = has.iter().rposition(|has| *has).expect("a letter");
    has.truncate(last + 1);
    let first = has.iter().position(|has| *has).expect("a letter");
    has.split_off(first)
}

/// As the sketch has it: a card is always as wide, its large line breaks into two of about the same length, and the
/// line below is softer.
#[test]
fn a_card_of_the_view_looks_as_in_the_sketch() {
    made_up::without_a_display();
    for scale in [1.0, 1.25, 1.5, 2.0, 3.0] {
        let words = deskweave_ui::letters::drawn("MacBook", scale).unwrap();
        // The gap between two words of the bar, as our font has it. It is not lost at a scale between two.
        let here = columns(&rows(&words["not_here"]));
        let gap = here.split(|has| *has).map(<[bool]>::len).max();
        let gap = gap.unwrap_or(0) as f32 / scale;
        assert!(
            (3.5..5.5).contains(&gap),
            "{gap} between the words at {scale}"
        );
        for (card, high) in [
            ("silent", 105.0),
            ("desktop_asks", 85.0),
            ("waiting", 30.0),
            ("screen_off", 85.0),
        ] {
            let word = &words[card];
            // Above 200 % it is as large as a picture may be, and still whole.
            let shown = word.height as f32 / high;
            let is_whole = (shown - scale).abs() < 0.05;
            assert!(
                is_whole || scale > 2.0 && shown > 1.9,
                "{card} at {scale}: {shown}"
            );
            let wide = word.width as f32 / shown;
            assert!((345.0..360.0).contains(&wide), "{card} at {scale}: {wide}");
            if card == "waiting" {
                continue;
            }
            let rows = rows(word);
            let (title, line) = rows.split_at((65.0 * shown) as usize);
            // From the foot of the large letters to the top of the small ones, as in the sketch. In the others a
            // letter reaches below the line.
            if card == "silent" {
                let has = |row: &Vec<u32>| row.iter().any(|dot| *dot > 4);
                let foot = title.iter().rposition(has).expect("large letters");
                let top = line.iter().position(has).expect("small letters");
                let gap = (title.len() - foot - 1 + top) as f32 / shown;
                assert!(
                    (12.5..15.5).contains(&gap),
                    "{gap} below the headline at {scale}"
                );
            }
            let strong = |rows: &[Vec<u32>]| rows.iter().flatten().max().copied();
            assert_eq!(strong(title), Some(15), "{card} at {scale}");
            assert_eq!(strong(line), Some(10), "{card} at {scale}: the line below");
        }
        if scale <= 2.0 {
            let first = rows(&words["silent"])[..(28.0 * scale) as usize].to_vec();
            let wide = columns(&first).len() as f32 / scale;
            assert!(
                (150.0..230.0).contains(&wide),
                "“MacBook does” at {scale}: {wide}"
            );
        }
    }
}

/// What reaches below the last large line is as whole as below the first one.
#[test]
fn no_letter_of_a_card_is_cut_at_its_foot() {
    made_up::without_a_display();
    let word = "gypq,gypq,gypq,";
    let sentences = |_: &str| [("silent", format!("{word} {word}"), "a".to_owned())];
    for scale in [1.0, 1.25, 1.5, 2.0] {
        let words = deskweave_ui::letters::drawn_of(sentences, "", scale).unwrap();
        let rows = rows(&words["silent"]);
        let has = |row: &Vec<u32>| row.iter().any(|dot| *dot > 0);
        let lines: Vec<usize> = (rows.split(|row| !has(row)).map(<[_]>::len))
            .filter(|high| *high > 0)
            .collect();
        assert_eq!(lines.len(), 3, "{scale}: {lines:?}");
        assert!(lines[0] == lines[1], "{scale}: {lines:?}");
    }
}

/// Windows gives names of up to 15 signs, such as the first two. They stand whole on each card, and on one line of it.
#[test]
fn an_ordinary_name_stays_whole_in_the_view() {
    made_up::without_a_display();
    // How wide each word of the large lines would be at 100 % and in the usual size, in which a line is 30 high.
    let words_of = |word: &screen_line::Word, scale: f32, below: f32| {
        let title = word.height as f32 - below * scale;
        // The widest names stand alone on the second line of three.
        let sizes = [2, 3].map(|lines| [1.0, 0.93, 0.86].map(|size| (lines, size)));
        let off =
            |(lines, size): &(usize, f32)| (title / scale - 30.0 * size * *lines as f32).abs();
        let nearest = (sizes.iter().flatten()).min_by(|a, b| off(a).total_cmp(&off(b)));
        let (lines, size) = *nearest.expect("a size");
        let scale = scale * size;
        let rows = rows(word);
        let high = (title / lines as f32).round() as usize;
        let mut all = Vec::new();
        for line in rows.chunks(high).take(lines) {
            let mut start = None;
            let mut end = 0;
            for (x, has) in columns(line).into_iter().enumerate() {
                if !has {
                    continue;
                }
                if start.is_some() && (x - end) as f32 > 3.0 * scale {
                    all.extend(start.take().map(|from| (end - from) as f32 / scale));
                }
                start.get_or_insert(x);
                end = x + 1;
            }
            all.extend(start.map(|from| (end - from) as f32 / scale));
        }
        all
    };
    for (name, is_one) in [
        ("DESKTOP-4F7K2QX", true),
        ("LAPTOP-9QF3M2TB", true),
        ("WIN-MM0GWODB8NW", true),
        ("my_work_station_number_12", true),
        ("Living room computer", false),
        ("Anna's ThinkPad X1", false),
        ("", false),
    ] {
        for scale in [1.0, 1.5, 2.0] {
            let asked = std::cell::RefCell::new(Vec::new());
            let sentences = |it: &str| {
                asked.borrow_mut().push(it.to_owned());
                words::of_the_view(it)
            };
            let words = deskweave_ui::letters::drawn_of(sentences, name, scale).unwrap();
            let is_short = asked.borrow().iter().any(|it| it.contains('…'));
            assert!(!is_short, "{name} at {scale} is shortened");
            if !is_one {
                // They have room without smaller letters.
                for (card, below) in [
                    ("silent", 45.0),
                    ("desktop_asks", 25.0),
                    ("screen_off", 25.0),
                ] {
                    let high = words[card].height as f32 / scale - below;
                    assert!((high - 60.0).abs() < 2.0, "{name}, {card}, {scale}: {high}");
                }
                continue;
            }
            if name.starts_with("DESKTOP") {
                // Never smaller than it has to be.
                let high = words["screen_off"].height as f32 / scale - 25.0;
                assert!((high - 60.0 * 0.93).abs() < 1.5, "{high} at {scale}");
            }
            let alone = |_: &str| [("silent", format!("{name} {name}"), "a".to_owned())];
            let alone = deskweave_ui::letters::drawn_of(alone, "", scale).unwrap();
            let alone = words_of(&alone["silent"], scale, 25.0)[0];
            for (card, below) in [
                ("silent", 45.0),
                ("desktop_asks", 25.0),
                ("screen_off", 25.0),
            ] {
                let has = words_of(&words[card], scale, below);
                // The narrowest letter takes 8.
                let is = |wide: &f32| (wide - alone).abs() < 4.0;
                assert!(
                    has.iter().any(is),
                    "{name}, {card}, {scale}: {alone} in {has:?}"
                );
            }
        }
    }
    // The longest one still gives way to the sentence.
    let asked = std::cell::Cell::new(false);
    let sentences = |it: &str| {
        asked.set(asked.get() || it.ends_with("W…"));
        words::of_the_view(it)
    };
    deskweave_ui::letters::drawn_of(sentences, &"W".repeat(32), 1.0).unwrap();
    assert!(asked.get());
}

/// The words of another language are longer. They stay whole and within what the line takes.
#[test]
fn longer_sentences_of_the_view_have_room() {
    made_up::without_a_display();
    let longer = |it: &str| {
        words::of_the_view(it).map(|(name, title, line)| {
            let more = |text: String| {
                if text.is_empty() {
                    text
                } else {
                    format!("{text} {text}")
                }
            };
            (name, more(title), more(line))
        })
    };
    for name in ["MacBook", &"W".repeat(32)] {
        for scale in [1.0, 1.25, 1.5, 2.0, 3.0] {
            let words = deskweave_ui::letters::drawn_of(longer, name, scale).unwrap();
            assert!(screen_line::are_whole(&words), "{name} at {scale}");
            let size: usize = words.values().map(|word| word.dots.len()).sum();
            assert!(size < screen_line::MAX_LINE * 3 / 4, "{name}: {size}");
        }
    }
}

/// The view of another screen has no letters of its own.
#[test]
fn the_sentences_of_the_view_are_whole_pictures() {
    made_up::without_a_display();
    // Hardly any font has the last one.
    for name in [
        "MacBook",
        &"W".repeat(32),
        &"\u{fdfd}".repeat(32),
        "",
        "\u{10fffd}",
    ] {
        for scale in [1.0, 1.25, 1.5, 2.0, 3.0] {
            let words = deskweave_ui::letters::drawn(name, scale).unwrap();
            let what = format!("{name} at {scale}");
            assert!(screen_line::are_whole(&words), "{what}");
            let size: usize = words.values().map(|word| word.dots.len()).sum();
            // The service takes a little less than the line has.
            assert!(size < screen_line::MAX_LINE * 3 / 4, "{what}: {size}");
            for (word, picture) in &words {
                // "A" is the dark one.
                assert!(
                    picture.dots.contains(|c| c != 'A' && c != '='),
                    "{what}: {word} is empty"
                );
            }
            if scale <= 2.0 {
                let lines = (words["silent"].height as f32 / scale).round();
                assert!(lines <= 108.0, "{what}: a card of {lines}");
            }
            let high = words["looking"].height as f32 / scale;
            assert!((14.0..24.0).contains(&high), "{what}: {high}");
            if let Some(folder) = std::env::var_os("PICTURES") {
                let name: String = name.chars().take(3).filter(char::is_ascii).collect();
                let file = std::path::Path::new(&folder).join(format!("words-{name}-{scale}.json"));
                std::fs::write(file, serde_json::to_string(&words).unwrap()).unwrap();
            }
        }
    }
}

/// Three things stand as far from each other as four, and in the middle.
#[test]
fn without_the_screen_three_rows_stand_in_the_middle() {
    for size in [(1060, 640), (380, 680), (380, 480)] {
        let rows = |cannot: &[&'static str]| {
            let (mut known, open) = made_up::situation("share-1").expect("a page");
            known.walk.cannot = cannot.to_vec();
            let c = open_this("share-1", &known, &open, Theme::Light, size);
            let rows: Vec<_> = c.any("Named").iter().map(Rect::of).collect();
            assert_eq!(rows.len(), 4 - cannot.len());
            let middle = (rows[0].y + rows[rows.len() - 1].bottom) / 2.0;
            assert!(
                rows.windows(3)
                    .all(|r| near(r[1].y - r[0].y, r[2].y - r[1].y))
            );
            (rows[1].y - rows[0].y, middle)
        };
        let (four, three) = (rows(&[]), rows(&["screen"]));
        assert!(
            near(four.0, three.0) && near(four.1, three.1),
            "{size:?}: {four:?} {three:?}"
        );
    }
}

/// `words.txt` has the pages as they were approved, and what was agreed since: the heading, the text, the buttons with a star at the main one, and
/// the names in the picture.
#[test]
fn every_page_of_connecting_has_the_words_of_the_design() {
    let mut others = Vec::new();
    for line in include_str!("made_up/words.txt").lines() {
        let name = line.split(" | ").next().expect("a name");
        let page = name.strip_suffix("-long").unwrap_or(name);
        let it = match page == name {
            true => "MacBook",
            false => "The computer below the stairs",
        };
        let Some((known, Open::Pair(step))) = made_up::walk::page(page, it) else {
            panic!("no page {name}");
        };
        let scene = view(&known, &Open::Pair(step)).scene;
        // Where it is off, nothing else is asked.
        assert!(!known.paused || scene.arrow < 0 && scene.field.is_none());
        let star = |press: &Press| if press.main { "*" } else { "" };
        // Those that only have their room are not seen yet.
        let marks = scene.marks.iter().map(|it| &**it);
        let buttons = scene.presses.iter().zip(marks.chain(std::iter::repeat("")));
        let buttons = buttons.filter(|_| !scene.waits);
        let buttons = buttons.map(|(it, mark)| format!("[{}{mark}{}]", it.text, star(it)));
        let mut names: Vec<_> = scene.ties.iter().map(|it| it.text.to_string()).collect();
        let tiles = scene.tiles.iter().filter(|it| it.place != Place::Middle);
        names.extend(tiles.map(|it| it.name.to_string()));
        if scene.places {
            names.extend(scene.number.chars().map(String::from));
        }
        let buttons = buttons.collect::<Vec<_>>().join(" ");
        let signs = scene.signs.iter().map(|it| format!(" ({})", it.text));
        let text = format!(
            "{} {}{}",
            scene.text,
            scene.shared,
            String::from_iter(signs)
        );
        let says = [name, &scene.title, text.trim(), &buttons, &names.join(", ")].join(" | ");
        let says = says
            .replace(['\u{2068}', '\u{2069}'], "")
            .replace('\u{a0}', " ")
            .replace('\n', " / ");
        if says.trim_end() != line {
            others.push(format!("{}\n{line}", says.trim_end()));
        }
    }
    assert!(others.is_empty(), "\n{}", others.join("\n\n"));
}

/// In the smallest app the last line of a title and of a sentence has more than one word: there is a gap in its ink that is
/// wider than one between two letters.
#[test]
fn no_word_stands_alone_in_the_last_line() {
    let mut counted = 0;
    for name in made_up::NAMES {
        let c = open(name, Theme::Light, (380, 680));
        // The path of a file is one long word.
        if c.view.page != Page::Pair || name.contains("-unread") {
            continue;
        }
        let picture = c.app.window().take_snapshot().unwrap();
        let (wide, all) = (picture.width() as usize, picture.as_slice());
        for (id, line) in [("Walk::text", 26.0), ("Walk::title", 34.0)] {
            let r = Rect::of(&c.by_id(id)[0]);
            if ((r.bottom - r.y) / line).round() < 2.0 {
                continue;
            }
            counted += 1;
            let rows = (r.bottom - line) as usize + 2..r.bottom as usize;
            let ground = all[rows.start * wide + 3];
            let has_ink = |x: &usize| rows.clone().any(|y| all[y * wide + x] != ground);
            let ink: Vec<_> = (r.x as usize..r.right as usize).filter(has_ink).collect();
            let gap = ink.windows(2).map(|two| two[1] - two[0] - 1).max();
            assert!(gap >= Some(3), "{name} {id}: {gap:?}");
            // And it stays in its box.
            let beside = (2..r.x as usize - 4).chain(r.right as usize + 4..wide - 2);
            assert_eq!(beside.filter(has_ink).count(), 0, "{name} {id}");
        }
    }
    assert!(counted > 20, "{counted}");
}

/// The hint of a small picture stands between the line and the arrows, also in the smallest app.
#[test]
fn a_hint_does_not_touch_the_arrows() {
    for (page, size) in [
        ("share-2-here", (380, 680)),
        ("share-3-here", (380, 680)),
        ("share-3-here", (380, 480)),
    ] {
        let c = open(page, Theme::Light, size);
        let ways = Rect::of(&c.any("Ways")[0]);
        for picture in c.any("Meaning") {
            c.point(Rect::of(&picture).middle());
            mock_elapsed_time(Duration::from_secs(3));
            let words = c.any("Hint")[0].query_descendants().match_inherits("Words");
            // Its ground is 4 px larger than its words.
            let bottom = Rect::of(&words.find_first().expect("a hint")).bottom + 4.0;
            assert!(ways.y - bottom >= 4.0, "{page} {size:?}: {bottom} {ways:?}");
        }
    }
}

/// On a narrow page the arrows come below the line as soon as something is chosen.
#[test]
fn the_line_stays_when_the_arrows_come() {
    for size in [(1060, 640), (380, 680)] {
        let line = |name| {
            let c = open(name, Theme::Light, size);
            (
                Rect::of(&c.any("Meaning")[0]),
                c.any("Ways").first().map(Rect::of),
            )
        };
        let (before, none) = line("share-1-here");
        let (after, ways) = line("share-2-here");
        assert!(none.is_none() && near(before.y, after.y), "{size:?}");
        let ways = ways.expect("the arrows");
        assert!(ways.y - after.bottom >= 20.0, "{size:?}: {ways:?}");
    }
}

/// It may come while the hand is on one of the sides. Before it does, its room is no gap: the line is right below the title.
#[test]
fn the_sentence_about_the_sides_moves_nothing() {
    for size in [(1060, 640), (380, 680), (380, 480)] {
        for (it, side) in [
            ("MacBook", Place::Nowhere),
            ("The computer below the stairs", Place::Left),
        ] {
            let (mut known, open) = made_up::situation_with("stands-more-1-here", it).unwrap();
            known.walk.side = side;
            let mut places = |taken: &[Place]| {
                known.walk.taken = taken.to_vec();
                let c = open_this("stands", &known, &open, Theme::Light, size);
                let [title, text, art] = ["title", "text", "picture"]
                    .map(|id| Rect::of(&c.by_id(&format!("Walk::{id}"))[0]));
                let line = Rect::of(&c.by_id("Walk::shared")[0]);
                assert!(near(line.y, title.bottom + 7.0), "{size:?}: {line:?}");
                assert!(near(text.y, line.bottom + 7.0), "{size:?}: {text:?}");
                // What comes next begins below it.
                let below = Rect::of(&c.by_id("Walk::below")[0]);
                assert!(near(below.y, text.bottom), "{size:?}: {below:?}");
                let stay = ["Meaning", "Stand", "Button"].map(|kind| {
                    let all = c.any(kind);
                    all.iter().map(|e| format!("{:?}", Rect::of(e))).collect()
                });
                let stay: Vec<Vec<String>> = stay.into();
                (
                    text.bottom - text.y,
                    format!("{title:?} {line:?} {art:?} {stay:?}"),
                )
            };
            let (room, before) = places(&[]);
            let (sentence, after) = places(&[Place::Above]);
            assert!(near(room, 26.0) && sentence > 20.0);
            assert_eq!(before, after, "{size:?} {it}");
        }
        // With no side at all another one stands there, which belongs to the title.
        let c = open("stands-none-here", Theme::Light, size);
        let [text, line] =
            ["text", "shared"].map(|id| Rect::of(&c.by_id(&format!("Walk::{id}"))[0]));
        assert!(near(line.y, text.bottom + 7.0), "{size:?}: {line:?}");
    }
}

/// It stands on lines of its own, and the button where it always is. One that is too long ends before it.
#[test]
fn a_long_path_does_not_reach_the_button() {
    for size in [(1060, 640), (380, 680), (380, 480)] {
        let places = |name| {
            let c = open(name, Theme::Light, size);
            let text = &c.by_id("Walk::text")[0];
            let says = text.accessible_label().unwrap();
            let is_cut = text.accessible_description().unwrap().contains("low");
            let button = c.any("Button").iter().map(Rect::of).next().unwrap();
            assert!(says.contains("start\u{a0}again:\n/home/ann/"), "{says}");
            let r = Rect::of(text);
            assert!(
                r.bottom + 14.0 <= button.y + 0.1 && r.right <= f64::from(size.0) as f32 - 23.0
            );
            assert!(near((r.bottom - r.y) % 26.0, 0.0), "whole lines: {r:?}");
            let picture = Rect::of(&c.by_id("Walk::picture")[0]);
            assert!(picture.bottom - picture.y >= 35.9);
            (format!("{button:?}"), is_cut)
        };
        let (at, is_cut) = places("open-unread");
        assert!(!is_cut);
        assert_eq!(places("open-unread-long"), (at.clone(), false), "{size:?}");
        assert_eq!(places("open-unread-wide"), (at, size.1 == 480), "{size:?}");
    }
    // One of Windows breaks between its folders, too: else it had a line more.
    let c = open("open-unread-windows", Theme::Light, (380, 480));
    let r = Rect::of(&c.by_id("Walk::text")[0]);
    assert!(near(r.bottom - r.y, 4.0 * 26.0), "{r:?}");
}

/// In the bar the end of the path stays: it says which file it is.
#[test]
fn the_bar_names_the_file_that_cannot_be_read() {
    let files = [
        "/home/ann/.config/deskweave/config.json".to_owned(),
        r"C:\Users\Ann Example\AppData\Roaming\deskweave\config.json".to_owned(),
        format!("/home/ann/{}deskweave/config.json", "a folder/".repeat(30)),
        format!("/home/ann/{}/deskweave/config.json", "W".repeat(180)),
    ];
    for theme in [Theme::Light, Theme::Dark] {
        for size in [(380, 480), (420, 640), (1060, 640)] {
            for file in &files {
                for after in ["", words::FILES_FIRST] {
                    let (mut known, _) = made_up::situation("map-5").unwrap();
                    known.bar = Some(Problem {
                        text: format!("{} {file} {after}", words::SETTINGS_UNREAD)
                            .trim_end()
                            .into(),
                        press: Press {
                            text: if after.is_empty() {
                                words::START_AGAIN
                            } else {
                                ""
                            }
                            .into(),
                            ..Press::default()
                        },
                        ..Problem::default()
                    });
                    let c = open_this("unread", &known, &Open::Map, theme, size);
                    let texts = c.texts();
                    let (text, bar) = texts
                        .iter()
                        .find(|(text, _)| text.starts_with(words::SETTINGS_UNREAD))
                        .unwrap();
                    let is_low = bar.accessible_description().unwrap().contains("low");
                    println!("{size:?} {} {text}", Rect::of(bar).bottom - Rect::of(bar).y);
                    let end = format!("config.json {after}");
                    assert!(
                        text.ends_with(end.trim_end()) && !is_low,
                        "{size:?}: {text}"
                    );
                    c.texts_are_whole(|_| false);
                    // In the smallest app the map scrolls below so long a line.
                    if size.1 > 480 {
                        c.nothing_leaves();
                    }
                }
            }
        }
    }
}

/// The keys of a Mac are the longest. Drawn as if the line ended there by hand, it is the same picture.
#[test]
fn a_line_ends_between_two_keys() {
    for theme in [Theme::Light, Theme::Dark] {
        for size in [(420, 640), (1060, 640)] {
            let c = open("problem", theme, size);
            let drawn = |text: &str| {
                let mut right = c.app.get_right();
                right.problem.text = text.into();
                c.app.set_right(right);
                c.app.window().take_snapshot().unwrap().as_bytes().to_vec()
            };
            let long = drawn(&words::keys("You pressed Control+Option+Command+Esc."));
            assert!(
                long == drawn("You pressed Control+Option+\nCommand+Esc."),
                "{size:?}"
            );
        }
    }
}

/// Several computers with one name: what tells them apart is never cut, however long the name is, and the way on is there.
#[test]
fn equal_names_are_told_apart_in_the_smallest_app() {
    let widest = "W".repeat(32);
    for name in ["MacBook", "The computer below the stairs", &widest] {
        let (known, open) = made_up::walk::page("many-same", name).expect("a page");
        let c = open_this("many-same", &known, &open, Theme::Light, (380, 480));
        let (buttons, marks) = (c.any("Button"), c.by_id("Walk::mark"));
        assert_eq!(buttons.len(), 6, "{name}");
        for (i, button) in buttons.iter().enumerate() {
            let r = Rect::of(button);
            let is_in = r.x >= 23.0 && r.right <= 357.0 && r.bottom <= 457.0;
            assert!(is_in, "{name} {i}: {r:?}");
            let words = button.query_descendants().match_inherits("Words");
            let words = Rect::of(&words.find_first().expect("a name"));
            assert!(near(words.x, r.x + 20.0), "{name} {i}: {words:?}");
            if !(1..5).contains(&i) {
                assert!(near(words.right, r.right - 20.0), "{name} {i}: {words:?}");
                continue;
            }
            let says = format!("({})", i + 1);
            let is_it = |e: &&ElementHandle| e.accessible_label().is_some_and(|it| it == says);
            let mark = Rect::of(marks.iter().find(is_it).expect("its mark"));
            // Beside the name, in the same button, and as wide as it has to be.
            assert!(near(mark.right, r.right - 20.0) && mark.right - mark.x > 20.0);
            assert!(
                mark.x - words.right >= 4.0 && near(mark.middle().y, r.middle().y),
                "{name} {i}: {mark:?}"
            );
        }
        assert_eq!(words_in(&buttons[5]).as_deref(), Some("Show it here"));
    }
}

#[test]
fn what_is_typed_is_drawn() {
    for size in SIZES {
        let c = open("code-types", Theme::Light, size);
        let digits = |c: &Case| {
            let texts = c.texts().into_iter().map(|t| t.0);
            texts.filter(|t| t.len() == 1).collect::<String>()
        };
        assert_eq!(digits(&c), "", "{}", c.what);
        c.turn("code-types-2");
        assert_eq!(digits(&c), "48", "{}", c.what);
    }
}

/// How much of the ribbons is seen, from the left and from the right, up to the last pixel that is not bare ground.
fn seen(app: &App) -> [f32; 2] {
    let wide = app.window().size().width as usize;
    let mut ends = [0, wide];
    for (i, piece) in app.global::<Loom>().get_pieces().iter().enumerate() {
        let Some(picture) = piece.picture.to_rgb8() else {
            continue;
        };
        let across = picture.width() as usize;
        for (at, pixel) in picture.as_slice().iter().enumerate() {
            if [pixel.r, pixel.g, pixel.b] == [28, 33, 38] {
                continue;
            }
            let x = i * wide.div_ceil(20) + at % across;
            match x < wide / 2 {
                true => ends[0] = ends[0].max(x + 1),
                false => ends[1] = ends[1].min(x),
            }
        }
    }
    [ends[0] as f32, (wide - ends[1]) as f32]
}

/// Both ribbons are seen beside every number, never less than in the smallest app, and none touches it. While the app is
/// made wider they slide and never jump.
#[test]
fn both_ribbons_stand_beside_the_number_at_every_width() {
    let pages = [
        "code-shows",
        "code-types",
        "code-types-2",
        "code-wrong",
        "code-wrong-3-shows",
        "code-wrong-3-types",
    ];
    for page in pages {
        for (long, high) in [(false, 480), (false, 680), (true, 680), (false, 1000)] {
            let it = if long {
                "The computer below the stairs"
            } else {
                "MacBook"
            };
            let (known, open) = made_up::walk::page(page, it).expect("a page");
            let c = open_this(page, &known, &open, Theme::Light, (380, high));
            let shows = match &c.view.scene {
                scene if scene.places => Some("Places"),
                scene if scene.number.is_empty() => None,
                _ => Some("Number"),
            };
            let mut before: Option<[f32; 2]> = None;
            for wide in (380..=1060).step_by(5) {
                c.app
                    .window()
                    .set_size(slint::PhysicalSize::new(wide, high));
                (0..3).for_each(|_| mock_elapsed_time(Duration::from_millis(16)));
                let what = format!("{page} {long} {wide}x{high}");
                let now = seen(&c.app);
                assert!(now.iter().all(|it| *it >= 77.0), "{what}: {now:?}");
                // In the smallest app they do not come further in than drawn.
                assert!(
                    wide > 380 || now.iter().all(|it| *it <= 83.0),
                    "{what}: {now:?}"
                );
                if let Some(number) = shows {
                    let at = Rect::of(&c.any(number)[0]);
                    let gaps = [at.x - now[0], wide as f32 - now[1] - at.right];
                    assert!(gaps.iter().all(|gap| *gap > 4.0), "{what}: {gaps:?}");
                    // Nothing of it is cut off.
                    let room = c.app.global::<Loom>();
                    let is_whole = room.get_begins() < at.x && room.get_ends() > at.right;
                    assert!(is_whole, "{what}");
                }
                if let Some(before) = before {
                    // One pixel, because they are counted in whole ones.
                    let is_soft = |side: usize| (now[side] - before[side]).abs() <= 5.0 + 1.0;
                    assert!(is_soft(0) && is_soft(1), "{what}: {before:?} {now:?}");
                }
                before = Some(now);
            }
        }
    }
}

/// On a screen with more pixels the same is seen, only finer.
#[test]
fn the_ribbons_are_as_wide_on_every_screen() {
    for scale_factor in [1.25, 1.5, 2.0, 3.0] {
        let c = open("code-shows", Theme::Light, (380, 680));
        let window = c.app.window();
        window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
        let size = [380.0, 680.0].map(|it| (it * scale_factor) as u32);
        window.set_size(PhysicalSize::new(size[0], size[1]));
        // Without a display the app does not hear by itself how large that is in its own units.
        let size = slint::LogicalSize::new(380.0, 680.0);
        window.dispatch_event(WindowEvent::Resized { size });
        (0..3).for_each(|_| mock_elapsed_time(Duration::from_millis(16)));
        let now = seen(&c.app).map(|it| it / scale_factor);
        assert!(
            now.iter().all(|it| (76.5..=83.5).contains(it)),
            "{scale_factor}: {now:?}"
        );
    }
}

/// While they stand nothing is drawn, so they take no time of the processor.
#[test]
fn the_ribbons_come_to_rest() {
    let c = open("share-1", Theme::Light, SIZES[0]);
    let moves = || c.app.global::<Loom>().get_moves();
    for page in ["share-2", "code-types", "stands-1", "stands-2", "back-1"] {
        c.turn(page);
        assert!(moves(), "{page}");
        (0..250).for_each(|_| mock_elapsed_time(Duration::from_millis(16)));
        assert!(!moves(), "{page}");
    }
}

/// A name and a side answer at once, also twice, but only on the page where the finger came down.
#[test]
fn a_press_on_a_name_belongs_to_its_page() {
    for (page, next, name) in [
        ("share-1", "share-waits", "Clipboard"),
        ("stands-1", "back-1", "Right"),
    ] {
        let c = open(page, Theme::Light, SIZES[0]);
        let heard = c.heard();
        let at = c.texts().into_iter().find(|t| t.0 == name).expect(name).1;
        let at = Rect::of(&at).middle();
        c.click(at);
        c.click(at);
        assert_eq!(heard.take().len(), 2, "{name}");
        c.down(at);
        c.turn(next);
        c.turn(page);
        c.up(at);
        assert_eq!(heard.take(), [""; 0], "{name}: the page has changed");
    }
}
