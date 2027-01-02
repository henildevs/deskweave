// SPDX-License-Identifier: GPL-3.0-only

//! The whole view but the desktop, with pictures through the real coder and a made-up clock. After each of many random
//! steps every dot has to be the one that a view shows which draws all of it.

use std::collections::VecDeque;

use tokio::sync::Semaphore;

use super::face::tests::{Dice, face};
use super::*;
use crate::message::{FromView, Pointer, Screens};
use crate::tiles::{Coder, Frame, Offer, Rect as Tile};

/// From 800 x 400 on, a change of all of it is a large one in `fit.rs`, and in the last one also of a half.
const SIZES: [(u16, u16); 9] = [
    (1, 1),
    (1, 300),
    (900, 2),
    (333, 217),
    (801, 100),
    (3000, 7),
    (800, 400),
    (1000, 600),
    (1000, 600),
];
const VIEWS: [(u32, u32); 9] = [
    (1, 1),
    (40, 30),
    (200, 160),
    (333, 265),
    (333, 251),
    (640, 448),
    (900, 100),
    (100, 900),
    (0, 5),
];

/// The other computer.
struct Other {
    size: (u16, u16),
    bytes: Vec<u8>,
    coder: Coder,
    place: Option<(u16, u16)>,
}

impl Other {
    fn fill(&mut self, (x, y): (i32, i32), (width, height): (i32, i32), dice: &mut Dice) {
        let all = (i32::from(self.size.0), i32::from(self.size.1));
        let plain = (dice.below(3) == 0).then(|| dice.below(1 << 24));
        for y in y..(y + height).min(all.1) {
            for x in x..(x + width).min(all.0) {
                let dot = plain.unwrap_or_else(|| dice.below(1 << 24)).to_le_bytes();
                self.bytes[((y * all.0 + x) * 4) as usize..][..4].copy_from_slice(&dot);
            }
        }
    }

    fn changes(&mut self, kind: i32, dice: &mut Dice) {
        let all = (i32::from(self.size.0), i32::from(self.size.1));
        match kind {
            0 => {
                self.size = dice.one(&SIZES);
                let all = (self.size.0.into(), self.size.1.into());
                self.bytes = vec![7; (all.0 * all.1 * 4) as usize];
                self.fill((0, 0), all, dice);
            }
            1 | 8 | 9 => {
                let half = dice.one(&[(0, 2), (0, 1), (1, 1)]);
                let rows = (all.1 / 2).max(1);
                self.fill((0, half.0 * rows), (all.0, half.1 * rows), dice);
            }
            // It scrolls.
            2..=4 => {
                let rows = (1 + dice.below(40)).min(all.1);
                self.bytes.rotate_left((rows * all.0 * 4) as usize);
            }
            _ => {
                for _ in 0..1 + dice.below(4) {
                    let at = (dice.below(all.0), dice.below(all.1));
                    let side = 1 + dice.below(70);
                    self.fill(at, (side, side), dice);
                }
            }
        }
    }

    fn sends(&mut self, now: Instant, app: &mut App) {
        let (width, height) = self.size;
        let frame = Frame::new(width, height, 120, usize::from(width) * 4, &self.bytes);
        let all = Tile {
            x: 0,
            y: 0,
            width,
            height,
        };
        let is_new = self.coder.offer(now, frame.expect("a frame"), &[all]);
        while let Some(part) = (is_new == Offer::Begun)
            .then(|| self.coder.part(20_000))
            .flatten()
        {
            let room = Arc::new(Semaphore::new(1)).try_acquire_owned();
            app.hear(News::Part(part.bytes.to_vec(), room.expect("one")), now);
        }
    }
}

/// The screen of whoever looks: what stands there, and the last buffers, as Wayland gives them back.
#[derive(Default)]
struct Front {
    dots: Vec<u32>,
    /// The newest first, each with the drawing that made it.
    buffers: VecDeque<(Vec<u32>, usize)>,
    count: usize,
    size: (i32, i32),
    /// The next part gets lost on its way to the screen, as it can on X11 and Windows.
    loses: bool,
    #[cfg(target_os = "macos")]
    mac: Option<mac::Dots>,
}

impl Front {
    /// `App::draw` without a display.
    fn draw(&mut self, app: &mut App, now: Instant, dice: &mut Dice) {
        let all = app.scene.all();
        if all.is_empty() {
            return;
        }
        let Some((shown, show_all)) = app.step(&|| now) else {
            return;
        };
        let fresh = || vec![0xdead_beef; (all.width * all.height) as usize];
        if self.size != (all.width, all.height) {
            *self = Self {
                dots: fresh(),
                size: (all.width, all.height),
                #[cfg(target_os = "macos")]
                mac: self.mac.take(),
                ..Self::default()
            };
        }
        self.count += 1;
        let old = self.buffers.remove(dice.below(4) as usize);
        let (mut buffer, age) = old.map_or_else(|| (fresh(), 0), |(b, at)| (b, self.count - at));
        let picture = app.decoder.picture().map(|all| app.fit.shown(all));
        for area in missing(&app.changes, age, all) {
            app.face.draw(&app.scene, picture, &mut buffer, area);
        }
        // The layers of a Mac, beside those that are new and have all of it.
        #[cfg(target_os = "macos")]
        if let Some(mac) = &mut self.mac {
            let what = (picture, app.fit.needs_the_system());
            let new = (!show_all).then_some(&*shown);
            let mut anew = mac::Dots::alone();
            anew.draws(&app.face, &app.scene, what, None);
            mac.draws(&app.face, &app.scene, what, new);
            assert!(mac.is_like(&anew), "an old dot on the Mac");
            mac.is_read(&mut || dice.below(3) == 0);
            if dice.below(20) == 0 {
                mac.rests();
            }
        }
        let is_lost = std::mem::take(&mut self.loses) && !show_all;
        for area in shown.into_iter().filter(|_| !is_lost) {
            let area = area.and(all);
            for y in area.y..area.y + area.height {
                let row = (y * all.width + area.x) as usize..;
                let row = row.start..row.start + area.width as usize;
                self.dots[row.clone()].copy_from_slice(&buffer[row]);
            }
        }
        assert!(buffer == drawn_anew(app), "an old dot in the buffer");
        self.buffers.push_front((buffer, self.count));
        self.buffers.truncate(4);
        app.has_shown(show_all, now);
    }

    fn is_right(&self, app: &App) {
        let all = app.scene.all();
        if self.size == (all.width, all.height) {
            assert!(self.dots == drawn_anew(app), "an old dot on the screen");
        }
    }
}

fn drawn_anew(app: &App) -> Vec<u32> {
    let all = app.scene.all();
    let mut dots = vec![0x1234_5678; (all.width * all.height) as usize];
    let picture = app.decoder.picture().map(|all| app.fit.shown(all));
    app.face.draw(&app.scene, picture, &mut dots, all);
    dots
}

/// No old dot and no quick one is left in the picture of another size.
fn is_sharp(app: &App) {
    let Some(all) = app.decoder.picture() else {
        return;
    };
    let (room, now) = (app.face.room(&app.scene), Instant::now());
    let mut fresh = Fit::default();
    (fresh.is_one, fresh.is_stretched) = (app.fit.is_one, app.fit.is_stretched);
    fresh.prepare(all, (room.width, room.height), || now);
    // Made larger, it is quick at first.
    let later = now + Duration::from_secs(1);
    fresh.prepare(all, (room.width, room.height), || later);
    let (is, should) = (app.fit.shown(all), fresh.shown(all));
    assert!((is.width, &is.pixels) == (should.width, &should.pixels));
}

/// What whoever looks can do, and their system.
fn acts(app: &mut App, kind: i32, dice: &mut Dice) {
    match kind {
        0 | 1 => {
            let (mut width, mut height) = dice.one(&VIEWS);
            if app.can_stretch && !app.is_x11 && height > 5 {
                (width, height) = (width + 400, height + 400);
            }
            app.resize(PhysicalSize::new(width, height));
        }
        2 => app.scale_to(dice.one(&[0.5, 1.0, 1.25, 1.5, 2.0, 3.0])),
        3 => app.scene.is_full = !app.scene.is_full,
        4 | 5 => app.look_closer(!app.fit.is_one),
        6 => app.scene.is_dark = !app.scene.is_dark,
        7 => app.is_quiet = !app.is_quiet,
        8 => app.is_off = !app.is_off,
        9 => app.state = dice.one(&["looking", "slow", "weak"]),
        10 => {
            let key = dice.one(&[NamedKey::Tab, NamedKey::ArrowDown, NamedKey::ArrowRight]);
            app.key(&Key::Named(key), false);
        }
        13 => {
            let picture = (app.screens.picture + 2).wrapping_sub(dice.below(4) as u32);
            let (shown, of) = dice.one(&[(1, 2), (2, 2), (3, 3), (9, 9)]);
            let new = Screens { picture, shown, of };
            app.hear(News::Screens(new), Instant::now());
        }
        11 | 12 => app.move_by(dice.below(200) - 100, dice.below(200) - 100),
        _ => {
            // It was there before.
            app.hand.holds = dice.below(2) == 0 && app.hand.at != AWAY;
            let at = (f64::from(dice.below(700)), f64::from(dice.below(500)));
            app.pointer_at(at.into());
        }
    }
    app.redraw();
}

fn points(app: &mut App, other: &mut Other, newest: &Arc<Newest>, now: Instant, dice: &mut Dice) {
    let new = if dice.below(4) == 0 {
        let side = dice.one(&[1, 2, 24, 48, 200]);
        let dots = 0..u32::from(side) * u32::from(side / 2 + 1);
        Pointer::Shape(Shape {
            width: side,
            height: side / 2 + 1,
            hot_x: side / 3,
            hot_y: 0,
            pixels: dots
                .map(|n| 0x8000_0000 | (n * 0x01_0305) & 0x7f_7f7f)
                .collect(),
        })
    } else {
        let place = |all: u16, dice: &mut Dice| dice.below(all.into()) as u16;
        let place = (place(other.size.0, dice), place(other.size.1, dice));
        other.place = (dice.below(12) > 0).then_some(place);
        Pointer::Place(other.place)
    };
    if newest.put(new) {
        app.hear(News::Pointer(newest.clone()), now);
    }
}

pub fn app() -> (App, tokio::sync::mpsc::Receiver<Say>) {
    let (says, said) = crate::look::mailbox();
    let mouth = Mouth::to(tempfile::tempfile().expect("a file"));
    (App::new(face(), says, Box::leak(Box::new(mouth))), said)
}

fn runs(seed: u32, is_mac: bool) {
    let (mut app, mut said) = app();
    (app.is_x11, app.pointer.every) = (!is_mac, Duration::from_millis(8));
    // Then the system would make it larger, which nobody does here.
    app.can_stretch = is_mac || seed.is_multiple_of(4);
    let mut dice = Dice(seed);
    let (newest, mut front) = (Arc::new(Newest::default()), Front::default());
    #[cfg(target_os = "macos")]
    {
        front.mac = is_mac.then(mac::Dots::alone);
        app.face.over = if is_mac { face::OVER } else { 0 };
    }
    let mut other = Other {
        size: (333, 217),
        bytes: vec![9; 333 * 217 * 4],
        coder: Coder::new(),
        place: None,
    };
    app.resize(PhysicalSize::new(200, 160));
    let mut now = Instant::now();
    other.sends(now, &mut app);
    for _ in 0..250 {
        now += Duration::from_millis(dice.one(&[0, 3, 8, 16, 40, 40, 160, 1200]));
        match dice.below(3) {
            0 => {
                let kind = dice.below(12);
                now += Duration::from_millis(if kind == 0 { 600 } else { 0 });
                other.changes(kind, &mut dice);
                other.sends(now, &mut app);
                // More of them at once, and not each one is drawn before the next.
                for _ in 0..(dice.below(6) - 2).max(0) {
                    if dice.below(3) > 0 && app.answers.is_asked() {
                        front.draw(&mut app, now, &mut dice);
                    }
                    now += Duration::from_millis(40);
                    other.changes(dice.one(&[5, 8, 9]), &mut dice);
                    other.sends(now, &mut app);
                }
            }
            1 => acts(&mut app, dice.below(16), &mut dice),
            _ => points(&mut app, &mut other, &newest, now, &mut dice),
        }
        if app.next().is_some_and(|next| next <= now) {
            app.wake(now);
        }
        match dice.below(12) {
            // The system takes its time.
            0 | 1 => continue,
            // It has lost all of it, and asks for it.
            2 if !app.answers.is_asked() && !app.scene.all().is_empty() => {
                front.dots.fill(0);
                front.draw(&mut app, now, &mut dice);
            }
            // At rest it has to come by itself to what the other computer shows.
            3 | 4 => {
                front.loses = dice.below(2) == 0 && !is_mac;
                for _ in 0..12 {
                    // Nobody else asks for it.
                    if app.answers.is_asked() {
                        front.draw(&mut app, now, &mut dice);
                    }
                    let Some(next) = app.next() else { break };
                    now = now.max(next);
                    app.wake(now);
                }
                front.loses = false;
                if !app.scene.all().is_empty() {
                    assert!(app.new.is_none(), "a picture without an answer");
                    assert!(app.fit.sharp_at().is_none(), "it is not sharp at rest");
                    is_sharp(&app);
                }
                assert_eq!(app.pointer.place, other.place, "the last place");
            }
            _ if app.answers.is_asked() => front.draw(&mut app, now, &mut dice),
            _ => {}
        }
        if !app.answers.is_asked() {
            front.is_right(&app);
        }
        while said.try_recv().is_ok() {}
    }
    let picture = app.decoder.picture().expect("one");
    let theirs = other.bytes.chunks(4).map(|b| [b[0], b[1], b[2], 0]);
    assert!((picture.pixels.iter().copied()).eq(theirs.map(u32::from_le_bytes)));
}

#[test]
fn every_dot_is_the_one_of_a_view_that_draws_all_of_it() {
    let all: Vec<_> = (1..=8)
        .map(|seed| std::thread::spawn(move || runs(seed, false)))
        .collect();
    let bad = all.into_iter().filter_map(|one| one.join().err()).count();
    assert_eq!(bad, 0, "of 8 runs");
}

/// The same with what macOS gets: only what is new, in memories that it gives back at any time, and a picture that it makes
/// larger.
#[cfg(target_os = "macos")]
#[test]
fn every_dot_is_right_on_a_mac_too() {
    let all: Vec<_> = (1..=8)
        .map(|seed| std::thread::spawn(move || runs(seed, true)))
        .collect();
    let bad = all.into_iter().filter_map(|one| one.join().err()).count();
    assert_eq!(bad, 0, "of 8 runs");
}

#[test]
fn a_button_that_is_gone_has_no_keys() {
    let (mut app, _said) = app();
    let now = Instant::now();
    let mut other = Other {
        size: (333, 217),
        bytes: vec![9; 333 * 217 * 4],
        coder: Coder::new(),
        place: None,
    };
    other.sends(now, &mut app);
    app.resize(PhysicalSize::new(200, 160));
    app.step(&|| now);
    app.key(&Key::Named(NamedKey::Tab), false);
    assert_eq!(app.scene.focus, Some(Button::Size));
    // It is as large as the view now, so there is nothing to choose.
    app.resize(PhysicalSize::new(333, 217 + 48));
    app.step(&|| now);
    assert_eq!(app.scene.focus, None);
    app.key(&Key::Named(NamedKey::Enter), false);
    assert!(!app.fit.is_one);
}

/// Screens of different sizes one after the other, in a view that stays as it is.
#[test]
fn each_screen_fills_the_view() {
    let (mut app, _said) = app();
    let mut now = Instant::now();
    app.resize(PhysicalSize::new(1000, 648));
    let mut other = Other {
        size: (1, 1),
        bytes: Vec::new(),
        coder: Coder::new(),
        place: None,
    };
    for (size, shown, has_sizes, grows) in [
        ((500, 300), (1000, 600), true, true),
        ((1000, 600), (1000, 600), false, false),
        ((300, 500), (360, 600), true, true),
        ((2000, 1000), (1000, 500), true, false),
        ((534, 320), (1000, 600), true, true),
    ] {
        now += Duration::from_secs(1);
        other.size = size;
        other.bytes = vec![9; usize::from(size.0) * usize::from(size.1) * 4];
        other.sends(now, &mut app);
        app.step(&|| now);
        let fitted = app.fit.shown(app.decoder.picture().expect("one"));
        assert_eq!((fitted.width, fitted.height), shown, "{size:?}");
        assert_eq!((app.scene.has_sizes, app.scene.grows), (has_sizes, grows));
        // Dot for dot and back.
        app.look_closer(true);
        app.step(&|| now);
        let one = app.fit.shown(app.decoder.picture().expect("one"));
        assert_eq!((one.width, one.height), size);
        assert_eq!(app.scene.has_sizes, has_sizes, "the way back");
        app.look_closer(false);
        app.step(&|| now);
    }
}

/// Where the system makes the picture larger, it would do so with the sentence on a card, too.
#[test]
fn under_a_card_the_view_makes_it_larger_itself() {
    let (mut app, _said) = app();
    let now = Instant::now();
    app.can_stretch = true;
    app.resize(PhysicalSize::new(1000, 648));
    let mut other = Other {
        size: (500, 300),
        bytes: vec![9; 500 * 300 * 4],
        coder: Coder::new(),
        place: None,
    };
    other.sends(now, &mut app);
    for (is_quiet, width) in [(false, 500), (true, 1000), (false, 500)] {
        app.hear(News::Quiet(is_quiet), now);
        let (_, is_all) = app.step(&|| now).expect("it looks different");
        assert!(is_all);
        assert_eq!(app.fit.needs_the_system(), !is_quiet);
        let fitted = app.fit.shown(app.decoder.picture().expect("one"));
        assert_eq!(fitted.width, width);
        app.has_shown(is_all, now);
    }
}

/// On Wayland: the desktop does not answer, and then it does.
#[test]
fn a_view_without_an_answer_goes_on_alone_and_after_ten_minutes_nobody_sees_it() {
    let (mut app, mut said) = app();
    app.answers.count = true;
    app.resize(PhysicalSize::new(200, 160));
    let now = Instant::now();
    assert!(app.can_be_seen(now) && app.step(&|| now).is_some());
    app.has_shown(true, now);
    app.redraw();
    // It was asked before this moment.
    let later = Instant::now() + Duration::from_secs(3);
    assert!(app.next().is_some_and(|next| next <= later));
    app.wake(later);
    let mut news = || {
        let all = std::iter::from_fn(|| said.try_recv().ok());
        let seen = all.filter_map(|say| match say {
            Say::Tell(FromView::Seen(is)) => Some(is),
            _ => None,
        });
        seen.collect::<Vec<_>>()
    };
    // It draws a dot without being asked, and goes on.
    assert!(app.answers.is_alone() && app.can_be_seen(later));
    let drawn = app.step(&|| later);
    assert!(drawn.is_some_and(|(shown, _)| !shown.is_empty()));
    app.has_shown(false, later);
    assert_eq!((app.is_seen, news()), (true, vec![]));
    assert!(!app.answers.is_alone() && app.next().is_some_and(|next| next > later));
    let later = later + Duration::from_secs(600);
    app.wake(later);
    assert_eq!((app.is_seen, news()), (false, vec![false]));
    assert_eq!(app.next(), None, "nothing wakes it");
    assert!(app.can_be_seen(later));
    assert_eq!((app.is_seen, news()), (true, vec![true]));
}

/// The displays that the desktop names, as a made-up one: here there is no window, so none.
#[test]
fn a_view_on_no_display_says_that_nobody_sees_it() {
    let (mut app, mut said) = app();
    let mut news = || std::iter::from_fn(|| said.try_recv().ok()).count();
    app.answers.count = true;
    app.resize(PhysicalSize::new(200, 160));
    let now = Instant::now();
    // It has never named one, as before the first picture.
    app.wake(now);
    assert!(app.can_be_seen(now));
    news();
    app.answers.is_on_display(true, now);
    app.wake(now);
    assert_eq!((app.is_seen, news()), (false, 1));
    // An answer changes nothing, and we look again after a second.
    assert!(!app.can_be_seen(now));
    assert_eq!(
        (news(), app.next()),
        (0, Some(now + Duration::from_secs(1)))
    );
    // Where the system says it itself, on X11, Windows and macOS, this counts for nothing.
    app.answers.count = false;
    app.is_covered = false;
    app.wake(now);
    app.find_out();
    assert!(app.is_seen && app.next().is_none_or(|next| next > now));
}

#[test]
fn closer_is_where_the_other_pointer_is() {
    let (mut app, _said) = app();
    let now = Instant::now();
    let mut other = Other {
        size: (800, 400),
        bytes: vec![9; 800 * 400 * 4],
        coder: Coder::new(),
        place: None,
    };
    other.sends(now, &mut app);
    app.resize(PhysicalSize::new(200, 160));
    app.step(&|| now);
    for (place, from) in [
        (Some((600, 100)), (500, 44)),
        (Some((790, 390)), (600, 288)),
        (None, (300, 144)),
    ] {
        app.pointer.place = place;
        app.look_closer(true);
        assert_eq!(app.scene.from, from, "{place:?}");
    }
}

/// A minute at rest with a desktop that answers at once, and then it does not answer any more.
#[test]
fn at_rest_on_wayland_it_hardly_wakes() {
    let (mut app, mut said) = app();
    app.answers.count = true;
    app.resize(PhysicalSize::new(200, 160));
    let mut now = Instant::now();
    let end = now + Duration::from_secs(60);
    let (mut wakes, mut drawn) = (0, 0);
    // The answer comes 16 ms after a drawing.
    let mut free = now;
    let mut turns = 0;
    while now < end {
        turns += 1;
        assert!(turns < 2000, "it spins: {wakes} wakes, {drawn} drawn");
        if app.answers.is_asked() && now >= free {
            if app.can_be_seen(now)
                && let Some((shown, all)) = app.step(&|| now)
            {
                assert!(!shown.is_empty());
                app.has_shown(all, now);
                drawn += 1;
                free = now + Duration::from_millis(16);
            }
            continue;
        }
        let answer = app.answers.is_asked().then_some(free);
        let next = app
            .next()
            .into_iter()
            .chain(answer)
            .min()
            .expect("it wakes at rest");
        now = now.max(next);
        if app.next().is_some_and(|next| next <= now) {
            app.wake(now);
            wakes += 1;
        }
    }
    assert!(
        (5..=9).contains(&drawn) && wakes <= 16,
        "{wakes} wakes, {drawn} drawn"
    );
    assert!(app.is_seen);
    while said.try_recv().is_ok() {}
    // Nobody answers any more.
    // `redraw` asks by the real clock.
    let end = Instant::now() + Duration::from_secs(600);
    let mut turns = 0;
    let mut free = Some(());
    while let Some(next) = app.next() {
        turns += 1;
        assert!(turns < 200, "it spins without an answer");
        now = now.max(next);
        app.wake(now);
        let is_free = app.answers.is_alone() || free.take().is_some();
        if app.answers.is_asked() && is_free && app.can_be_seen(now) {
            // Alone, or the last answer was still under way.
            if let Some((_, all)) = app.step(&|| now) {
                app.has_shown(all, now);
            }
        }
    }
    assert!(!app.is_seen && now >= end);
}

/// The other end answers each wish before the view sends the next one, and the last press counts.
#[test]
fn each_press_goes_one_screen_on() {
    let (mut app, mut said) = app();
    let mut wishes = move || {
        let mut all = Vec::new();
        while let Ok(say) = said.try_recv() {
            if let Say::Tell(FromView::Choose(number)) = say {
                all.push(number);
            }
        }
        all
    };
    let now = Instant::now();
    let mut other = Other {
        size: (333, 217),
        bytes: vec![9; 333 * 217 * 4],
        coder: Coder::new(),
        place: None,
    };
    let is = |app: &mut App, picture, shown| {
        let of = 3;
        app.hear(News::Screens(Screens { picture, shown, of }), now);
    };
    let mark = |app: &mut App| {
        app.prepare(now, &|| now);
        app.scene.screens
    };
    // The button comes with the first picture.
    is(&mut app, 1, 1);
    assert_eq!(mark(&mut app), None);
    other.sends(now, &mut app);
    assert_eq!(mark(&mut app), Some((1, 3)));
    app.press(Button::Screens);
    assert_eq!(wishes(), [2]);
    // The mark goes on with the picture of that screen, not before.
    is(&mut app, 2, 2);
    assert_eq!(mark(&mut app), Some((1, 3)));
    // A press on it means the one after.
    app.press(Button::Screens);
    assert_eq!(wishes(), [3]);
    other.fill((0, 0), (90, 90), &mut Dice(1));
    other.sends(now, &mut app);
    assert_eq!(mark(&mut app), Some((2, 3)));
    // Quick presses: only the last one is sent, after the answer.
    for _ in 0..5 {
        app.press(Button::Screens);
    }
    assert!(wishes().is_empty());
    // It looks the same, or came late: at once.
    is(&mut app, 2, 3);
    assert_eq!((mark(&mut app), wishes()), (Some((3, 3)), vec![2]));
    // That one is gone, and the old one stays. The next press tries again.
    is(&mut app, 2, 3);
    assert_eq!((mark(&mut app), wishes()), (Some((3, 3)), Vec::new()));
    app.press(Button::Screens);
    assert_eq!(wishes(), [1]);
}

/// No picture comes with it, so only the news can have the mark drawn.
#[test]
fn the_mark_of_a_screen_that_looks_the_same_is_drawn() {
    let (mut app, _said) = app();
    app.resize(PhysicalSize::new(800, 600));
    let now = Instant::now();
    let mut other = Other {
        size: (333, 217),
        bytes: vec![9; 333 * 217 * 4],
        coder: Coder::new(),
        place: None,
    };
    let is = |app: &mut App, shown| {
        let (picture, of) = (1, 3);
        app.hear(News::Screens(Screens { picture, shown, of }), now);
    };
    is(&mut app, 1);
    other.sends(now, &mut app);
    while app.answers.is_asked()
        && let Some((_, all)) = app.step(&|| now)
    {
        app.has_shown(all, now);
    }
    assert!(!app.answers.is_asked());
    is(&mut app, 2);
    assert!(app.answers.is_asked(), "nobody draws the mark");
}
