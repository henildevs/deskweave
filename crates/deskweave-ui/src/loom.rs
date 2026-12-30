// SPDX-License-Identifier: GPL-3.0-only
//! Moves the ribbons of connecting: where each end is now, where it goes, and which pieces of the picture change.
//! Between two movements nothing runs.
use crate::{App, Loom, Piece, Rope, Scene, Tie, Tile, Tone};
use deskweave_cloth::{self as cloth, Cloth, Dye};
use slint::{
    ComponentHandle, Image, Model, ModelRc, Rgb8Pixel, Rgba8Pixel, SharedPixelBuffer, VecModel,
};
use std::{cell::RefCell, rc::Rc};

/// The picture is cut into so many, and only those that change are made anew.
const PIECES: usize = 20;
/// Closer, or apart. To weave, and to open for the number, takes longer.
const TIME: f32 = 900.0;
const LONG: f32 = 1500.0;
/// So much of that time both go to the middle before they open.
const MEET: f32 = 0.3;

/// How wide the name of a thing is, and how far its strands reach in while it is off. In the units of the page.
const NAME: f32 = 232.0;
/// How far each strip stands back: the end from the left, the one from the right, and one way only as a tip that
/// points and as the notch before it.
const FROM_LEFT: [f32; 5] = [0.0, 28.0, 8.0, 37.0, 20.0];
const FROM_RIGHT: [f32; 5] = [20.0, 0.0, 34.0, 8.0, 28.0];
const TIP: [f32; 5] = [36.0, 18.0, 0.0, 18.0, 36.0];
const NOTCH: [f32; 5] = [0.0, 18.0, 36.0, 18.0, 0.0];
/// How much is seen of the ribbons beside a number, from the left and from the right: this share of the picture, and never
/// less than so many units of the app.
const BESIDE: [f32; 2] = [0.2004, 0.1731];
const LEAST: f32 = 80.0;
/// Outside of the picture.
const OUT: f32 = -60.0;

const fn dye(five: [u32; 5]) -> Dye {
    let mut all = [[0.0; 3]; 5];
    let mut i = 0;
    while i < 5 {
        let [_, r, g, b] = five[i].to_be_bytes();
        all[i] = [r as f32, g as f32, b as f32];
        i += 1;
    }
    all
}

/// The five strips, and the ground of the computer in this colour.
fn dyes(tone: Tone) -> (Dye, [u32; 2]) {
    let (five, ground) = match tone {
        Tone::Slate => (
            [0x92a3ac, 0x62737f, 0x46535e, 0x5e6e7b, 0x3a4249],
            [0x3b4d5f, 0x1d262f],
        ),
        Tone::Coral => (
            [0xfac1a2, 0xe89070, 0xcb694e, 0xdc896a, 0xa8503c],
            [0x9c4029, 0x5f2316],
        ),
        Tone::Sky => (
            [0xc2d7df, 0x85abbe, 0x56819a, 0x7ea2b5, 0x3f5e73],
            [0x2c5a78, 0x1b3b51],
        ),
        Tone::Leaf => (
            [0xd1d9a7, 0x9fb077, 0x748655, 0x97a771, 0x5b6b42],
            [0x566c3b, 0x2f3d20],
        ),
        Tone::Sand => (
            [0xf3dda6, 0xe1bb68, 0xc8983c, 0xd8ae58, 0xa27422],
            [0x7d5b1c, 0x4c380f],
        ),
        Tone::Plum => (
            [0xd8bdd5, 0xad84aa, 0x865a84, 0x9f749c, 0x653f63],
            [0x5d3a5b, 0x3a2338],
        ),
        Tone::None => (
            [0xa9aeb3, 0x7f858b, 0x62686e, 0x787e84, 0x4b5055],
            [0x43484c, 0x2b2f32],
        ),
    };
    (dye(five), ground)
}

/// The light along the wave belongs to the side, but how strong it is belongs to the colour: slate is made for the left,
/// all others for the right.
fn lit(rope: &Rope) -> Dye {
    let share = match (rope.tone, rope.right) {
        (Tone::Slate, true) => 1.09,
        (Tone::Slate, false) | (_, true) => 1.0,
        (_, false) => 0.92,
    };
    dyes(rope.tone).0.map(|strip| strip.map(|c| c * share))
}

/// Slow, fast, slow.
fn soft(t: f32) -> f32 {
    if t < 0.5 {
        4.0 * t.powi(3)
    } else {
        1.0 - (2.0 - 2.0 * t).powi(3) / 2.0
    }
}

/// Fast, then slow.
fn quick(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(4)
}

/// A ribbon: how far it has come in percent, how far it is moved down, and its colour.
#[derive(Clone, Copy, PartialEq)]
struct Place {
    reach: f32,
    down: f32,
    /// 1: on the pages of the number.
    beside: f32,
    dye: Dye,
}

impl Place {
    fn of(rope: &Rope) -> Self {
        Self {
            beside: f32::from(u8::from(rope.beside)),
            reach: rope.reach,
            down: rope.down,
            dye: lit(rope),
        }
    }
    fn outside(self) -> Self {
        Self {
            reach: -9.0,
            beside: 0.0,
            ..self
        }
    }
    fn between(&self, to: &Self, share: f32) -> Self {
        let mix = |a: f32, b: f32| a + (b - a) * share;
        let strip = |i: usize| std::array::from_fn(|k| mix(self.dye[i][k], to.dye[i][k]));
        Self {
            reach: mix(self.reach, to.reach),
            down: mix(self.down, to.down),
            beside: mix(self.beside, to.beside),
            dye: std::array::from_fn(strip),
        }
    }
}

struct Ribbon {
    right: bool,
    from: Place,
    now: Place,
    to: Place,
}

/// The strands of one thing, in the units of the page. Its name and they push each other: a strand that comes stops at
/// the name, and the name waits until those in its way are gone. So nothing ever lies on a name.
struct Row {
    /// Where each strip of the left one ends, and how fast it moves. Then the same of the right one.
    ends: [[f32; 5]; 2],
    speed: [[f32; 5]; 2],
    /// Where its name begins.
    x: f32,
    run: f32,
    /// It begins later than the one above.
    wait: f32,
    /// How far it comes to meet a pointer.
    near: f32,
    on: bool,
}

/// It comes to rest without swinging.
fn spring(at: f32, speed: f32, to: f32, dt: f32, pace: f32) -> [f32; 2] {
    let speed = speed + (pace * pace * (to - at) - 2.0 * pace * speed) * dt;
    [at + speed * dt, speed]
}

impl Row {
    fn new(page: &Page, wait: f32) -> Self {
        Self {
            ends: [[OUT; 5], [page.wide - OUT; 5]],
            speed: [[0.0; 5]; 2],
            x: (page.wide - NAME) / 2.0,
            run: 0.0,
            wait,
            near: 0.0,
            on: false,
        }
    }

    /// Where its strands and its name belong.
    fn goal(&self, page: &Page, tied: bool, on: bool) -> ([[f32; 5]; 2], f32) {
        let side = (page.wide - NAME) / 2.0;
        // One way only: the name stands close to the other computer.
        let far = page.wide - NAME - page.stub - 12.0;
        let way = page.arrow;
        let (mut left, mut right, mut x) = (page.stub, page.stub, side);
        if on {
            (left, right, x) = match way {
                2 => (far, page.stub, far),
                0 => (page.stub, far, page.wide - NAME - far),
                _ => (side, side, side),
            };
        } else if self.near > 0.0 {
            left = if way == 0 { left } else { side * self.near };
            right = if way == 2 { right } else { side * self.near };
        }
        if !tied {
            (left, right, x) = (OUT, OUT, self.x);
        }
        let shapes = match way {
            2 => [TIP, NOTCH],
            0 => [NOTCH, TIP],
            _ => [FROM_LEFT, FROM_RIGHT],
        };
        let part = if page.narrow { 0.5 } else { 1.0 };
        let left = shapes[0].map(|back| left - back * part);
        let right = shapes[1].map(|back| page.wide - right + back * part);
        ([left, right], x)
    }

    /// Goes on for `dt` seconds. False: it has arrived.
    fn step(&mut self, page: &Page, tied: bool, dt: f32) -> bool {
        let (goal, x) = self.goal(page, tied, self.on);
        for _ in 0..4 {
            let dt = dt / 4.0;
            for strip in 0..5 {
                // Almost as one piece: the end keeps its shape on the way.
                let pace = 13.0 - [0.0, 3.0, 1.0, 4.0, 2.0][strip] * 0.3;
                for side in 0..2 {
                    let sign = [1.0, -1.0][side];
                    let (was, to) = (self.ends[side][strip], goal[side][strip]);
                    let away = (to - was) * sign < 0.0;
                    let pace = if away { pace * 1.35 } else { pace };
                    let [mut now, mut speed] = spring(was, self.speed[side][strip], to, dt, pace);
                    let edge = self.x + [0.0, NAME][side];
                    if (now - edge) * sign > 0.0 && (now - was) * sign > 0.0 {
                        now = if (was - edge) * sign > 0.0 { was } else { edge };
                        speed = 0.0;
                    }
                    (self.ends[side][strip], self.speed[side][strip]) = (now, speed);
                }
            }
            let [now, run] = spring(self.x, self.run, x, dt, 13.0);
            let low = self.ends[0].iter().copied().fold(f32::MIN, f32::max);
            let high = self.ends[1].iter().copied().fold(f32::MAX, f32::min) - NAME;
            self.x = now.min(high).max(low);
            self.run = if self.x == now { run } else { 0.0 };
        }
        let left = |side: usize| {
            let pairs = self.ends[side].iter().zip(goal[side]);
            pairs.map(|(a, b)| (a - b).abs()).sum::<f32>()
        };
        let goes_on = (self.x - x).abs() + left(0) + left(1) > 1.0;
        if !goes_on {
            self.stand(page, tied);
        }
        goes_on
    }

    fn stand(&mut self, page: &Page, tied: bool) {
        (self.ends, self.x) = self.goal(page, tied, self.on);
        (self.speed, self.run, self.wait) = ([[0.0; 5]; 2], 0.0, 0.0);
    }
}

/// How large it is drawn.
#[derive(Clone, Copy, Default, PartialEq)]
struct Page {
    /// In pixels of the screen.
    pixels: [usize; 2],
    /// How many of them one step of the ribbons has, and one unit of the strands.
    scale: f32,
    unit: f32,
    /// And one unit of the app.
    dot: f32,
    /// In units.
    wide: f32,
    stub: f32,
    narrow: bool,
    /// Which way was chosen, as in the scene.
    arrow: i32,
}

impl Page {
    fn piece(&self) -> usize {
        self.pixels[0].div_ceil(PIECES)
    }
    /// How far a ribbon comes, in steps of its drawing. Where less of it is to be seen, all ends move to the middle.
    /// On the pages of the number it is counted from its side, so that it only slides when the app becomes wider or narrower.
    fn end(&self, cloth: &Cloth, right: bool, place: &Place) -> f32 {
        let reach = place.reach;
        let seen = (self.pixels[0] as f32 / self.scale / cloth::WIDE).min(1.0);
        let slope = 1.0 - (1.0 - seen) * 0.6;
        let is_in = reach > 0.0 && reach < 100.0;
        let reach = if is_in {
            50.0 + (reach - 50.0) * slope
        } else {
            reach
        };
        let end = reach / 100.0 * cloth::WIDE;
        if place.beside == 0.0 {
            return end;
        }
        let seen = self.pixels[0] as f32 * BESIDE[usize::from(right)];
        let beside = cloth.end(!right, seen.max(LEAST * self.dot));
        end + (beside - end) * place.beside
    }
}

#[derive(Default)]
struct State {
    page: Page,
    cloth: Option<Cloth>,
    ribbons: Vec<Ribbon>,
    rows: Vec<Row>,
    /// The colours of the strands.
    sides: [Tone; 2],
    tied: bool,
    /// Another way was chosen, so the cloth of all strands lies in another way.
    is_other: bool,
    /// When this movement began, and how long it takes. `None`: the ribbons stand.
    began: Option<f32>,
    time: f32,
    /// First they meet in the middle.
    opens: bool,
    /// What is new below the picture, and the side that was chosen: since when they come. `None`: they are there.
    page_name: String,
    come: Option<f32>,
    side: String,
    put: Option<f32>,
    /// The map of the sides, and since when it fades.
    tiles: Vec<Tile>,
    fade: Option<f32>,
    /// The last time on the clock.
    last: Option<f32>,
    pieces: Rc<VecModel<Piece>>,
    names: Rc<VecModel<f32>>,
}

/// Lets the ribbons of this app move.
pub fn set_up(app: &App) {
    let loom = Rc::new(RefCell::new(State::default()));
    let global = app.global::<Loom>();
    global.set_pieces(ModelRc::from(loom.borrow().pieces.clone()));
    global.set_names(ModelRc::from(loom.borrow().names.clone()));
    let with = |change: fn(&mut State, &App)| {
        let (loom, app) = (loom.clone(), app.as_weak());
        move || {
            if let Some(app) = app.upgrade() {
                change(&mut loom.borrow_mut(), &app);
            }
        }
    };
    global.on_turn(with(|state, app| state.turn(app)));
    global.on_gone(with(|state, app| state.clear(app)));
    let (all, weak) = (loom.clone(), app.as_weak());
    global.on_sized(move |wide, high, scale, unit, narrow| {
        let Some(app) = weak.upgrade() else { return };
        all.borrow_mut()
            .size(&app, [wide, high], [scale, unit], narrow);
    });
    let (all, weak) = (loom.clone(), app.as_weak());
    global.on_frame(move |tick| {
        let Some(app) = weak.upgrade() else { return };
        all.borrow_mut().frame(&app, tick as f32);
    });
    let weak = app.as_weak();
    global.on_near(move |row, near| {
        let Some(app) = weak.upgrade() else { return };
        let mut state = loom.borrow_mut();
        if let Some(row) = state.rows.get_mut(row as usize) {
            row.near = near;
            state.go(&app);
        }
    });
    global.on_tile(|tone, wide, high, corner| {
        let (wide, high) = (wide.max(1) as u32, high.max(1) as u32);
        let mut picture = SharedPixelBuffer::<Rgba8Pixel>::new(wide, high);
        let (dye, ground) = dyes(tone);
        let ground = ground.map(|c| self::dye([c; 5])[0]);
        let shades = cloth::shades(&dye);
        let out = picture.make_mut_bytes();
        cloth::tile(out, wide as usize, corner, &shades, ground);
        Image::from_rgba8(picture)
    });
}

/// Only the rows on which cloth lies are kept: most of the picture is bare ground.
fn cut(all: &[u8], row: usize) -> Piece {
    let has_cloth = |row: &[u8]| row.as_chunks().0.iter().any(|p| *p != cloth::GROUND);
    let Some(top) = all.chunks_exact(row).position(has_cloth) else {
        return Piece::default();
    };
    let below = all.chunks_exact(row).rev().position(has_cloth);
    let kept = &all[top * row..all.len() - below.unwrap_or(0) * row];
    let (wide, high) = (row / 3, kept.len() / row);
    let picture = SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(kept, wide as u32, high as u32);
    Piece {
        picture: Image::from_rgb8(picture),
        top: top as i32,
    }
}

impl State {
    /// Another page, or something else was chosen on it.
    fn turn(&mut self, app: &App) {
        let scene = app.get_scene();
        let is_new = self.ribbons.is_empty();
        let ropes: Vec<_> = scene.ropes.iter().collect();
        self.write(app, &scene, is_new);
        self.tie(&scene, &ropes, is_new);
        for (i, rope) in ropes.iter().enumerate() {
            let to = Place::of(rope);
            match self.ribbons.get_mut(i).filter(|r| r.right == rope.right) {
                Some(ribbon) if ribbon.to != to => {
                    // One that is outside takes its colour at once.
                    if ribbon.now.reach < 0.0 {
                        (ribbon.now.dye, ribbon.now.down) = (to.dye, to.down);
                    }
                    ribbon.to = to;
                    self.began = None;
                    self.time = TIME;
                }
                Some(_) => {}
                None => {
                    self.ribbons.truncate(i);
                    let from = match is_new {
                        true => to,
                        false => to.outside(),
                    };
                    self.time = TIME;
                    let right = rope.right;
                    self.ribbons.push(Ribbon {
                        right,
                        from,
                        now: from,
                        to,
                    });
                }
            }
        }
        // One that nobody needs any more goes out the way it came.
        for ribbon in self.ribbons.iter_mut().skip(ropes.len()) {
            if ribbon.to.reach > 0.0 {
                (ribbon.to, self.began, self.time) = (ribbon.to.outside(), None, TIME);
            }
        }
        let far = |place: fn(&Ribbon) -> Place| {
            let all = self.ribbons.iter().map(|r| place(r).reach);
            all.fold(f32::MIN, f32::max)
        };
        if self.time > 0.0 && self.began.is_none() {
            let (was, to) = (far(|r| r.now), far(|r| r.to));
            self.opens = scene.places || !scene.number.is_empty() && !scene.is_address;
            self.opens &= was > 20.0;
            if self.opens {
                // The number is not to be seen before the ribbons have met.
                let loom = app.global::<Loom>();
                loom.set_ends(loom.get_begins());
            }
            if self.opens || (to > 100.0 && was < 100.0) {
                self.time = LONG;
            }
            for ribbon in &mut self.ribbons {
                ribbon.from = ribbon.now;
            }
        }
        self.go(app);
    }

    /// New words come softly, and so does the picture of a side.
    fn write(&mut self, app: &App, scene: &Scene, is_new: bool) {
        let loom = app.global::<Loom>();
        let side = scene
            .tiles
            .iter()
            .find(|t| t.chosen)
            .map(|t| t.word.to_string());
        let side = side.unwrap_or_default();
        if !is_new && self.page_name != *scene.title {
            self.come = Some(0.0);
            loom.set_come(0.0);
        }
        if !is_new && !side.is_empty() && self.side != side {
            self.put = Some(0.0);
            loom.set_put(0.0);
        }
        let tiles: Vec<_> = scene.tiles.iter().collect();
        if tiles.is_empty() && !self.tiles.is_empty() {
            self.fade = Some(0.0);
            loom.set_fade(0.0);
            loom.set_tiles(ModelRc::new(VecModel::from(std::mem::take(
                &mut self.tiles,
            ))));
        } else {
            self.tiles = tiles;
        }
        (self.page_name, self.side) = (scene.title.to_string(), side);
    }

    fn tie(&mut self, scene: &Scene, ropes: &[Rope], is_new: bool) {
        let ties: Vec<Tie> = scene.ties.iter().collect();
        self.is_other |= self.tied && self.page.arrow != scene.arrow;
        self.page.arrow = scene.arrow;
        let comes = !self.tied && !ties.is_empty();
        self.tied = !ties.is_empty();
        if !self.tied {
            return;
        }
        if comes || self.rows.len() != ties.len() {
            let row = |i| Row::new(&self.page, 330.0 + 90.0 * i as f32);
            self.rows = (0..ties.len()).map(row).collect();
            self.sides = [ropes[0].tone, ropes[1].tone];
        }
        // All with one press: one after the other.
        let all = !comes && ties.iter().all(|t| t.on) && self.rows.iter().all(|r| !r.on);
        for (i, (row, tie)) in self.rows.iter_mut().zip(ties).enumerate() {
            row.on = tie.on;
            if all {
                row.wait = 130.0 * i as f32;
            }
            if is_new {
                row.stand(&self.page, true);
            }
        }
    }

    fn size(&mut self, app: &App, [wide, high]: [i32; 2], [scale, unit]: [f32; 2], narrow: bool) {
        let pixels = [wide, high].map(|n| n.max(1) as usize);
        let page = Page {
            pixels,
            scale,
            unit,
            dot: app.window().scale_factor(),
            wide: wide as f32 / unit,
            stub: if narrow { 28.0 } else { 64.0 },
            narrow,
            arrow: self.page.arrow,
        };
        if page == self.page && self.cloth.is_some() {
            return;
        }
        self.page = page;
        self.cloth = Some(Cloth::new(pixels[0], pixels[1], scale));
        for row in &mut self.rows {
            row.stand(&page, self.tied);
        }
        self.paint(app, None);
    }

    /// Something has to move, or to be there at once.
    fn go(&mut self, app: &App) {
        let loom = app.global::<Loom>();
        if self.cloth.is_none() || loom.get_calm() {
            for ribbon in &mut self.ribbons {
                ribbon.now = ribbon.to;
            }
            for row in &mut self.rows {
                row.stand(&self.page, self.tied);
            }
            (self.began, self.time, self.opens) = (None, 0.0, false);
            (self.come, self.put, self.fade) = (None, None, None);
            loom.set_come(1.0);
            loom.set_put(1.0);
            loom.set_fade(1.0);
            return self.paint(app, None);
        }
        loom.set_moves(true);
    }

    fn clear(&mut self, app: &App) {
        *self = Self {
            pieces: self.pieces.clone(),
            names: self.names.clone(),
            ..Self::default()
        };
        self.pieces.set_vec(vec![]);
        let loom = app.global::<Loom>();
        loom.set_moves(false);
        loom.set_come(1.0);
        loom.set_put(1.0);
        loom.set_fade(1.0);
    }

    /// The next picture. `tick`: the clock, in milliseconds.
    fn frame(&mut self, app: &App, tick: f32) {
        let Some(cloth) = &self.cloth else { return };
        let past = (tick - self.last.unwrap_or(tick)).min(50.0);
        self.last = Some(tick);
        let mut changed = Vec::new();
        let mut moves = self.time > 0.0;
        if moves {
            let t = ((tick - *self.began.get_or_insert(tick)) / self.time).min(1.0);
            for ribbon in &mut self.ribbons {
                let (was, page) = (ribbon.now, &self.page);
                ribbon.now = ribbon.from.between(&ribbon.to, soft(t));
                if self.opens && ribbon.to.reach > 0.0 {
                    let meet = 1.0 - (1.0 - (t / MEET).min(1.0)).powi(3);
                    let apart = 1.0 - (1.0 - ((t - MEET) / (1.0 - MEET)).max(0.0)).powi(4);
                    let near = ribbon.from.reach + (51.0 - ribbon.from.reach) * meet;
                    ribbon.now.reach = near + (ribbon.to.reach - 51.0) * apart;
                }
                let ends = [was, ribbon.now].map(|place| page.end(cloth, ribbon.right, &place));
                if ribbon.now.dye != was.dye || ribbon.now.down != was.down {
                    changed.push(cloth.changed(!ribbon.right, OUT, ends[0].max(ends[1])));
                } else if ends[0] != ends[1] {
                    changed.push(cloth.changed(!ribbon.right, ends[0], ends[1]));
                }
            }
            if t >= 1.0 {
                (self.began, self.time, self.opens) = (None, 0.0, false);
                moves = false;
            }
        }
        let loom = app.global::<Loom>();
        type Set = fn(&Loom, f32);
        let softly: [(_, _, Set); 3] = [
            (&mut self.come, 280.0, |loom, t| loom.set_come(quick(t))),
            (&mut self.put, 400.0, |loom, t| loom.set_put(quick(t))),
            (&mut self.fade, 200.0, |loom, t| loom.set_fade(t)),
        ];
        for (time, all, set) in softly {
            let Some(gone) = time else { continue };
            *gone += past;
            set(&loom, (*gone / all).min(1.0));
            if *gone >= all {
                *time = None;
            } else {
                moves = true;
            }
        }
        for row in &mut self.rows {
            if row.wait > past {
                row.wait -= past;
                moves = true;
                continue;
            }
            row.wait = 0.0;
            let was = row.ends;
            moves |= row.step(&self.page, self.tied, past / 1000.0);
            for side in 0..2 {
                let both = || was[side].iter().chain(&row.ends[side]).copied();
                let (low, high) = (
                    both().fold(f32::MAX, f32::min),
                    both().fold(f32::MIN, f32::max),
                );
                if was[side] != row.ends[side] {
                    changed.push([(low - 1.0) * self.page.unit, (high + 1.0) * self.page.unit]);
                }
            }
        }
        if std::mem::take(&mut self.is_other) {
            changed.push([0.0, self.page.pixels[0] as f32]);
        }
        if !moves {
            self.last = None;
            if !self.tied {
                self.rows.clear();
            }
        }
        self.paint(app, Some(&changed));
        app.global::<Loom>().set_moves(moves);
    }

    /// Makes those pieces anew in which something has changed. `None`: all of them.
    fn paint(&self, app: &App, changed: Option<&[[f32; 2]]>) {
        let Some(cloth) = &self.cloth else { return };
        let page = &self.page;
        let [wide, high] = page.pixels;
        let shades: Vec<_> = self
            .ribbons
            .iter()
            .map(|r| cloth::shades(&r.now.dye))
            .collect();
        let ropes: Vec<_> = (self.ribbons.iter().zip(&shades))
            .map(|(ribbon, shades)| cloth::Rope {
                shades,
                left: !ribbon.right,
                end: page.end(cloth, ribbon.right, &ribbon.now),
                down: ribbon.now.down,
            })
            .collect();
        let sides = self.sides.map(|tone| cloth::shades(&dyes(tone).0));
        let ties: Vec<_> = (0..self.rows.len())
            .map(|i| {
                let [top, tall] = self.row_at(i);
                cloth::Tie {
                    shades: [&sides[0], &sides[1]],
                    top,
                    high: tall,
                    ends: self.rows[i].ends.map(|side| side.map(|x| x * page.unit)),
                    from: (self.rows[i].goal(page, true, true).0)
                        .map(|side| side.map(|x| x * page.unit)),
                    scale: page.unit,
                }
            })
            .collect();
        // Between them the ground is bare, and nothing has to be worked out.
        let covered = ropes.iter().map(|r| cloth.changed(r.left, OUT, r.end));
        let covered: Vec<_> = covered.collect();
        let piece = page.piece();
        let mut all = vec![0; piece * high * 3];
        for (i, from) in (0..wide).step_by(piece).enumerate() {
            let to = (from + piece).min(wide);
            let is_hit = |[low, high]: &[f32; 2]| *low < to as f32 && *high > from as f32;
            if changed.is_some_and(|c| !c.iter().any(is_hit)) && i < self.pieces.row_count() {
                continue;
            }
            let picture = if ties.is_empty() && !covered.iter().any(is_hit) {
                Piece::default()
            } else {
                let row = (to - from) * 3;
                let all = &mut all[..row * high];
                cloth.paint(all, from, to, &ropes, &ties);
                cut(all, row)
            };
            if i < self.pieces.row_count() {
                self.pieces.set_row_data(i, picture);
            } else {
                self.pieces.push(picture);
            }
        }
        while self.pieces.row_count() > wide.div_ceil(piece) {
            self.pieces.remove(self.pieces.row_count() - 1);
        }
        for (i, row) in self.rows.iter().enumerate() {
            let x = row.x * page.unit;
            if i >= self.names.row_count() {
                self.names.push(x);
            } else if self.names.row_data(i) != Some(x) {
                self.names.set_row_data(i, x);
            }
        }
        self.uncover(app, cloth);
    }

    /// The number is seen between the longest strips, with a straight edge.
    fn uncover(&self, app: &App, cloth: &Cloth) {
        let ends = self.ribbons.iter().take(2);
        let ends = ends.map(|r| cloth.tip(!r.right, self.page.end(cloth, r.right, &r.now)));
        let ends: Vec<_> = ends.collect();
        let loom = app.global::<Loom>();
        let is_shut = self.opens
            && self.began.is_some_and(|began| {
                self.last
                    .is_some_and(|last| last - began < self.time * MEET)
            });
        let [from, to] = match ends[..] {
            [from, to] if !is_shut => [from, to.max(from)],
            _ => [0.0, 0.0],
        };
        loom.set_begins(from);
        loom.set_ends(to);
    }

    /// Where the strands of a thing lie, in pixels.
    fn row_at(&self, i: usize) -> [f32; 2] {
        let [tall, gap, down] = if self.page.narrow {
            [36.0, 11.0, 0.0]
        } else {
            [42.0, 14.0, 3.0]
        };
        let all = self.rows.len() as f32 * (tall + gap) - gap;
        let top = (self.page.pixels[1] as f32 / self.page.unit - all) / 2.0 + down;
        [(top + i as f32 * (tall + gap)).round(), tall].map(|v| v * self.page.unit)
    }
}
