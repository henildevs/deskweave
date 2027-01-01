// SPDX-License-Identifier: GPL-3.0-only

//! What the view looks like: the picture, the bar over it, and a card when there is no picture or an old one. All of it is
//! calculated here, dot for dot, without the desktop, so that tests can look at it. Each dot is `0x00RRGGBB`.

use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;

use deskweave_core::screen_line::{WORDS, Words};

use crate::capture::Shape;
use crate::end::End;
use crate::line::from_base64;
use crate::tiles::Picture;
use crate::view::fit::resized;

/// The measures of the bar, for a screen at 100 %.
const BAR: f64 = 48.0;
const BUTTON: f64 = 32.0;
/// From a button to the edge.
const GAP: f64 = 8.0;
/// Before the name, and between name and sentence or two buttons.
const BEFORE: f64 = 18.0;
const BETWEEN: f64 = 12.0;
/// Around the sign or the word of a button, and around the sentence on the card.
const IN_BUTTON: f64 = 14.0;
const SIGN: f64 = 18.0;
/// One small screen of the button for them, and the air to the next one.
const SMALL: f64 = 16.0;
const AIR: f64 = 2.0;
const IN_CARD: f64 = 24.0;
const ROUND: f64 = 8.0;
const RING: f64 = 2.0;
/// Fewer letters of a sentence than have room here say nothing.
const LEAST: f64 = 32.0;
/// How much of the colour of the letters a button has, of 255.
const REST: u32 = 28;
const HOVER: u32 = 56;
/// How much stays of an old picture, of 255.
const OLD: u32 = 183;
/// A scale beyond this is nonsense.
const SCALES: std::ops::RangeInclusive<f64> = 0.5..=8.0;

/// The colours of the computers, as the app has them (`tokens.slint`): the bar and its letters, light and dark.
const TONES: [(&str, [u32; 4]); 6] = [
    ("slate", [0x20_262f, 0xdf_e9f2, 0x2c_3541, 0xe6_eef6]),
    ("coral", [0xea_7f5f, 0x2b_0c04, 0x8a_3a25, 0xff_e6dd]),
    ("leaf", [0xc3_d19f, 0x23_2c0f, 0x4a_5829, 0xed_f4d9]),
    ("sand", [0xe6_c067, 0x2e_2202, 0x67_4e10, 0xfb_eecb]),
    ("sky", [0xa5_c4da, 0x0f_2838, 0x2c_5470, 0xde_f0fb]),
    ("plum", [0xc9_a7c7, 0x2c_1130, 0x63_405f, 0xf8_e6f6]),
];
const OTHER: [u32; 4] = [0xd5_d9de, 0x2a_3038, 0x2a_3036, 0xd3_dae1];
/// Around the picture, the card, and the letters on it. Light and dark.
pub const GROUND: [u32; 2] = [0xe4_e3df, 0x14_1617];
const CARD: [u32; 2] = [0xfb_faf8, 0x1c_1e1f];
const INK: [u32; 2] = [0x1c_1e1f, 0xf4_f4f2];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    /// All of the picture, or dot for dot. Only while there is something to choose.
    Size,
    /// The next one of several screens. It stands here so that it stays where it is when `Size` comes and goes.
    Screens,
    FullScreen,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Area {
    pub fn has(self, (x, y): (i32, i32)) -> bool {
        (self.x..self.x + self.width).contains(&x) && (self.y..self.y + self.height).contains(&y)
    }

    /// What both have.
    pub fn and(self, other: Self) -> Self {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        let right = (self.x + self.width).min(other.x + other.width);
        let bottom = (self.y + self.height).min(other.y + other.height);
        Self {
            x,
            y,
            width: (right - x).max(0),
            height: (bottom - y).max(0),
        }
    }

    /// The smallest one that has both.
    pub fn around(self, other: Self) -> Self {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Self {
            x,
            y,
            width: (self.x + self.width).max(other.x + other.width) - x,
            height: (self.y + self.height).max(other.y + other.height) - y,
        }
    }

    pub fn is_empty(self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    pub fn within(self, by: i32) -> Self {
        Self {
            x: self.x + by,
            y: self.y + by,
            width: self.width - 2 * by,
            height: self.height - 2 * by,
        }
    }
}

/// A sentence: how much of its colour each dot has, 0 to 255.
struct Letters {
    width: i32,
    height: i32,
    dots: Vec<u8>,
}

impl Letters {
    /// The same on a screen with another scale. A little soft, as the app made them for its own.
    fn at(&self, share: f64) -> Self {
        let one = |side: i32| ((f64::from(side) * share).round() as i32).max(1);
        let (width, height) = (one(self.width), one(self.height));
        let old: Vec<u32> = self.dots.iter().map(|dot| u32::from(*dot)).collect();
        let new = resized(&old, (self.width, self.height), (width, height));
        Self {
            width,
            height,
            dots: new.into_iter().map(|dot| dot as u8).collect(),
        }
    }

    /// Where it can end if only this much has room: after a letter, never within one.
    fn end(&self, room: i32) -> Option<i32> {
        let row = self.width as usize;
        let is_empty = |x: i32| {
            self.dots
                .iter()
                .skip(x as usize)
                .step_by(row)
                .all(|dot| *dot == 0)
        };
        (1..=room.min(self.width - 1))
            .rev()
            .find(|x| is_empty(*x) && !is_empty(x - 1))
    }
}

/// What changes only with the scale.
pub struct Face {
    scale: f64,
    /// The fourth byte of each dot that is drawn. 0, but on a Mac it says that the dot is seen.
    pub over: u32,
    tone: [u32; 4],
    words: BTreeMap<String, Letters>,
    /// The words as the app made them, and for which scale.
    made: (f64, BTreeMap<String, Letters>),
}

/// What changes.
#[derive(Clone, Default)]
pub struct Scene {
    pub width: i32,
    pub height: i32,
    pub is_dark: bool,
    pub is_full: bool,
    /// In full screen the bar comes and goes. Otherwise it is always there.
    pub has_bar: bool,
    /// It is shown in another size than its own, or would be if it were not `is_one`.
    pub has_sizes: bool,
    /// That other size is the larger one.
    pub grows: bool,
    /// It is shown dot for dot all the same.
    pub is_one: bool,
    /// Which of several screens is shown, and how many there are, both from 1.
    pub screens: Option<(u8, u8)>,
    pub focus: Option<Button>,
    pub hover: Option<Button>,
    /// Which dot of a picture that is too large stands first.
    pub from: (i32, i32),
    /// Where the pointer of the other screen is, and what it looks like.
    pub pointer: Option<(u16, u16)>,
    pub shape: Option<Rc<Shape>>,
    /// The word behind the name.
    pub says: &'static str,
    /// The word on the card.
    pub card: Option<&'static str>,
}

impl Scene {
    pub fn all(&self) -> Area {
        Area {
            x: 0,
            y: 0,
            width: self.width,
            height: self.height,
        }
    }
}

impl Face {
    pub fn new(colour: &str, scale: f64, words: &Words) -> Result<Self, End> {
        if !SCALES.contains(&scale) || !deskweave_core::screen_line::are_whole(words) {
            return Err(End::NoView);
        }
        let tone = TONES.iter().find(|(name, _)| *name == colour);
        let mut letters = BTreeMap::new();
        for name in WORDS {
            let word = &words[name];
            let bytes = from_base64(&word.dots).ok_or(End::NoView)?;
            let row = word.width.div_ceil(2) as usize;
            if bytes.len() != row * word.height as usize {
                return Err(End::NoView);
            }
            let dot = |place: usize| {
                let (x, y) = (place % word.width as usize, place / word.width as usize);
                let two = bytes[y * row + x / 2];
                (if x % 2 == 0 { two >> 4 } else { two & 15 }) * 17
            };
            letters.insert(
                name.to_owned(),
                Letters {
                    width: word.width as i32,
                    height: word.height as i32,
                    dots: (0..(word.width * word.height) as usize).map(dot).collect(),
                },
            );
        }
        let mut face = Self {
            scale: 0.0,
            over: 0,
            tone: tone.map_or(OTHER, |(_, tone)| *tone),
            words: BTreeMap::new(),
            made: (scale, letters),
        };
        face.set_scale(scale);
        Ok(face)
    }

    /// Of the screen where the view is now.
    pub fn set_scale(&mut self, scale: f64) {
        let scale = scale.clamp(*SCALES.start(), *SCALES.end());
        if (scale - self.scale).abs() < f64::EPSILON {
            return;
        }
        self.scale = scale;
        let share = scale / self.made.0;
        // Not with `collect`: that sorts them, which costs 5 KB.
        for (name, word) in &self.made.1 {
            self.words.insert(name.clone(), word.at(share));
        }
    }

    pub fn scale(&self) -> f64 {
        self.scale
    }

    fn dots(&self, length: f64) -> i32 {
        (length * self.scale).round() as i32
    }

    pub fn bar(&self) -> i32 {
        self.dots(BAR)
    }

    /// Where the picture may stand.
    pub fn room(&self, scene: &Scene) -> Area {
        let bar = if scene.is_full { 0 } else { self.bar() };
        Area {
            x: 0,
            y: bar,
            width: scene.width,
            height: (scene.height - bar).max(0),
        }
    }

    /// From left to right.
    pub fn buttons(scene: &Scene) -> &'static [Button] {
        use Button::{Close, FullScreen, Screens, Size};
        let all = &[Size, Screens, FullScreen, Close];
        match (scene.has_sizes, scene.screens.is_some()) {
            (true, true) => all,
            (false, true) => &all[1..],
            (true, false) => &[Size, FullScreen, Close],
            (false, false) => &all[2..],
        }
    }

    pub fn button(&self, scene: &Scene, button: Button) -> Area {
        let around = 2 * self.dots(IN_BUTTON);
        let (gap, height) = (self.dots(GAP), self.dots(BUTTON));
        let between = self.dots(BETWEEN);
        let (close, sign) = (self.words["close"].width + around, self.dots(SIGN) + around);
        let screens = scene.screens.map_or(0, |(_, of)| {
            i32::from(of) * (self.dots(SMALL) + self.dots(AIR)) - self.dots(AIR) + around
        });
        let beside = close + gap + between + sign + between;
        let (width, right) = match button {
            Button::Close => (close, gap),
            Button::FullScreen => (sign, close + gap + between),
            Button::Screens => (screens, beside),
            Button::Size if screens > 0 => (sign, beside + screens + between),
            Button::Size => (sign, beside),
        };
        Area {
            x: scene.width - right - width,
            y: (self.bar() - height) / 2,
            width,
            height,
        }
    }

    /// The button at this place.
    pub fn hit(&self, scene: &Scene, place: (i32, i32)) -> Option<Button> {
        let mut all = Self::buttons(scene).iter().copied();
        all.find(|button| scene.has_bar && self.button(scene, *button).has(place))
    }

    /// Where a picture of this size begins: in the middle, or as far as it is moved if it is too large.
    fn place(&self, scene: &Scene, picture: &Picture) -> (Area, (i32, i32)) {
        let room = self.room(scene);
        let one = |room: i32, size: i32, from: i32| {
            if size <= room {
                ((room - size) / 2, 0, size)
            } else {
                (0, from.clamp(0, size - room), room)
            }
        };
        let (x, from_x, width) = one(room.width, picture.width.into(), scene.from.0);
        let (y, from_y, height) = one(room.height, picture.height.into(), scene.from.1);
        let area = Area {
            x,
            y: room.y + y,
            width,
            height,
        };
        (area, (from_x, from_y))
    }

    /// Moves a picture that is too large, and stops at its edges.
    pub fn move_by(&self, scene: &mut Scene, picture: &Picture, by: (i32, i32)) {
        let (_, from) = self.place(scene, picture);
        scene.from = (from.0 + by.0, from.1 + by.1);
        scene.from = self.place(scene, picture).1;
    }

    /// Where this part of the picture is on the view.
    pub fn on_view(&self, scene: &Scene, picture: &Picture, part: Area) -> Area {
        let (area, from) = self.place(scene, picture);
        let part = Area {
            x: area.x + part.x - from.0,
            y: area.y + part.y - from.1,
            ..part
        };
        part.and(area)
    }

    fn pointer(&self, scene: &Scene, picture: &Picture) -> Area {
        let (Some((x, y)), Some(shape)) = (scene.pointer, &scene.shape) else {
            return Area::default();
        };
        let part = Area {
            x: i32::from(x) - i32::from(shape.hot_x),
            y: i32::from(y) - i32::from(shape.hot_y),
            width: shape.width.into(),
            height: shape.height.into(),
        };
        self.on_view(scene, picture, part)
    }

    /// What looks different now, but for what is new in the picture itself. `None`: all of it. It was drawn with the first
    /// scene and picture size.
    pub fn changed(
        &self,
        (old, size): (&Scene, Option<(u16, u16)>),
        new: &Scene,
        picture: Option<&Picture>,
    ) -> Option<Vec<Area>> {
        let all = |s: &Scene| {
            let place = (s.width, s.height, s.from);
            (place, s.is_dark, s.is_full, s.card)
        };
        if all(old) != all(new) || size != picture.map(|p| (p.width, p.height)) {
            return None;
        }
        let mut areas = Vec::new();
        let bar = |s: &Scene| {
            let looks = (s.has_bar, s.has_sizes, s.grows, s.is_one, s.screens);
            (looks, s.focus, s.hover, s.says)
        };
        if bar(old) != bar(new) {
            areas.push(self.bar_area(new));
        }
        let shape = |s: &Scene| s.shape.as_ref().map(Rc::as_ptr);
        if let Some(picture) = picture
            && (old.pointer != new.pointer || shape(old) != shape(new))
        {
            areas.extend([old, new].map(|scene| self.pointer(scene, picture)));
        }
        Some(areas)
    }

    pub fn bar_area(&self, scene: &Scene) -> Area {
        Area {
            x: 0,
            y: 0,
            width: scene.width,
            height: self.bar().min(scene.height),
        }
    }

    /// `dots` has `height` rows, each at least `width` long. All of them in this area are written, and no other one.
    pub fn draw(&self, scene: &Scene, picture: Option<&Picture>, dots: &mut [u32], only: Area) {
        let mode = usize::from(scene.is_dark);
        let all = Area {
            x: 0,
            y: 0,
            width: scene.width,
            height: scene.height,
        };
        let mut sheet = Sheet {
            row: dots.len() / scene.height.max(1) as usize,
            over: self.over,
            only: only.and(all),
            dots,
        };
        let room = self.room(scene);
        match picture {
            None => sheet.fill(all, 0, GROUND[mode], 255),
            Some(picture) => {
                let (area, from) = self.place(scene, picture);
                sheet.picture(area, from, picture, GROUND[mode]);
                if let (Some(at), Some(shape)) = (scene.pointer, &scene.shape) {
                    let one = |start, at: u16, hot: u16, from| {
                        start + i32::from(at) - i32::from(hot) - from
                    };
                    let left = one(area.x, at.0, shape.hot_x, from.0);
                    let top = one(area.y, at.1, shape.hot_y, from.1);
                    sheet.pointer((left, top), area, shape);
                }
            }
        }
        if let Some(says) = scene.card {
            if picture.is_some() {
                sheet.darken(room);
            }
            let word = &self.words[says];
            let around = self.dots(IN_CARD);
            let (width, height) = (word.width + 2 * around, word.height + 2 * around);
            let card = Area {
                x: room.x + (room.width - width) / 2,
                y: room.y + (room.height - height) / 2,
                width,
                height,
            };
            sheet.fill(card, self.dots(ROUND + 4.0), CARD[mode], 255);
            sheet.word(card.x + around, card, word, INK[mode]);
        }
        if scene.has_bar && !sheet.only.and(self.bar_area(scene)).is_empty() {
            let [ground, ink] = [self.tone[mode * 2], self.tone[mode * 2 + 1]];
            self.draw_bar(scene, &mut sheet, ground, ink);
        }
    }

    /// The name and what is going on. Whatever has no room ends with "…" after a letter, or is left out. The name gives way
    /// first, but keeps half of the room.
    fn draw_words(&self, scene: &Scene, sheet: &mut Sheet<'_>, ink: u32) {
        let bar = self.bar_area(scene);
        let start = self.dots(BEFORE);
        let end = self.button(scene, Self::buttons(scene)[0]).x - self.dots(GAP);
        let between = self.dots(BETWEEN);
        let says = self.words.get(scene.says);
        let beside = says.map_or(0, |word| word.width + between);
        let of_name = (end - start - beside).max((end - start) / 2);
        let more = &self.words["more"];
        let mut one = |x: i32, room: i32, word: &Letters| {
            if word.width <= room {
                sheet.word(x, bar, word, ink);
                return word.width;
            }
            let air = self.dots(1.0).max(1);
            let cut = word.end(room - more.width - air);
            let Some(cut) = cut.filter(|cut| *cut >= self.dots(LEAST)) else {
                return -between;
            };
            sheet.word(
                x,
                Area {
                    width: x + cut,
                    ..bar
                },
                word,
                ink,
            );
            sheet.word(x + cut + air, bar, more, ink);
            cut + air + more.width
        };
        let x = start + one(start, of_name, &self.words["name"]) + between;
        if let Some(says) = says {
            one(x, end - x, says);
        }
    }

    fn draw_bar(&self, scene: &Scene, sheet: &mut Sheet<'_>, ground: u32, ink: u32) {
        sheet.fill(self.bar_area(scene), 0, ground, 255);
        self.draw_words(scene, sheet, ink);
        for &button in Self::buttons(scene) {
            let area = self.button(scene, button);
            let mut inside = area;
            if scene.focus == Some(button) {
                let ring = self.dots(RING).max(1);
                sheet.fill(area.within(-ring), self.dots(ROUND) + ring, ink, 255);
                sheet.fill(area, self.dots(ROUND), ground, 255);
                inside = area.within(ring);
            }
            let share = if scene.hover == Some(button) {
                HOVER
            } else {
                REST
            };
            sheet.fill(inside, self.dots(ROUND), ink, share);
            match button {
                Button::Close => {
                    let word = &self.words["close"];
                    sheet.word(area.x + self.dots(IN_BUTTON), area, word, ink);
                }
                Button::Screens => {
                    let (shown, of) = scene.screens.unwrap_or_default();
                    let size = self.dots(SMALL);
                    let mut one = Area {
                        x: area.x + self.dots(IN_BUTTON),
                        y: area.y + (area.height - size) / 2,
                        width: size,
                        height: size,
                    };
                    for number in 1..=of {
                        sheet.screen(one, number == shown, ink);
                        one.x += size + self.dots(AIR);
                    }
                }
                Button::FullScreen | Button::Size => {
                    let size = self.dots(SIGN);
                    let sign = Area {
                        x: area.x + (area.width - size) / 2,
                        y: area.y + (area.height - size) / 2,
                        width: size,
                        height: size,
                    };
                    if button == Button::Size {
                        sheet.glass(sign, scene.is_one == scene.grows, ink);
                    } else {
                        sheet.corners(sign, scene.is_full, ink);
                    }
                }
            }
        }
    }
}

/// A dot that hides what is below it, on a Mac.
pub const OVER: u32 = 0xff00_0000;

/// `share` of 255 comes from `new`, and the fourth byte from `old`.
fn mix(old: u32, new: u32, share: u32) -> u32 {
    let one = |shift: u32| {
        let (old, new) = (old >> shift & 0xff, new >> shift & 0xff);
        ((old * (255 - share) + new * share + 127) / 255) << shift
    };
    old & OVER | one(16) | one(8) | one(0)
}

struct Sheet<'a> {
    /// How long a row is.
    row: usize,
    /// Nothing outside of it is touched. It is on the sheet.
    only: Area,
    /// As in `Face`. Each dot has it from the moment it is written, as the system may look at any time.
    over: u32,
    dots: &'a mut [u32],
}

impl Sheet<'_> {
    /// The dots of one row, as far as they may be drawn. With the first `x` of them.
    fn row(&mut self, y: i32, from: i32, to: i32) -> (i32, &mut [u32]) {
        let (left, right) = (self.only.x, self.only.x + self.only.width);
        let (from, to) = (from.clamp(left, right), to.clamp(left, right));
        if !(self.only.y..self.only.y + self.only.height).contains(&y) || to <= from {
            return (from, &mut []);
        }
        let start = y as usize * self.row;
        (
            from,
            &mut self.dots[start + from as usize..start + to as usize],
        )
    }

    /// The rows of it that may be drawn.
    fn rows(&self, area: Area) -> Range<i32> {
        let area = area.and(self.only);
        area.y..area.y + area.height
    }

    fn picture(&mut self, area: Area, from: (i32, i32), picture: &Picture, ground: u32) {
        let (over, ground) = (self.over, ground | self.over);
        for y in self.rows(self.only) {
            let (first, row) = self.row(y, 0, i32::MAX);
            if !(area.y..area.y + area.height).contains(&y) {
                row.fill(ground);
                continue;
            }
            let end = row.len() as i32;
            let [left, right] =
                [area.x, area.x + area.width].map(|x| (x - first).clamp(0, end) as usize);
            row[..left].fill(ground);
            row[right..].fill(ground);
            if left < right {
                let x = first + left as i32 - area.x + from.0;
                let start = (y - area.y + from.1) as usize * usize::from(picture.width);
                let start = start + x as usize;
                let (row, dots) = (&mut row[left..right], &picture.pixels[start..]);
                if over == 0 {
                    row.copy_from_slice(&dots[..right - left]);
                } else {
                    for (to, dot) in row.iter_mut().zip(dots) {
                        *to = dot | over;
                    }
                }
            }
        }
    }

    /// Only as far as it lies on the picture.
    fn pointer(&mut self, (left, top): (i32, i32), picture: Area, shape: &Shape) {
        let end = (left + i32::from(shape.width)).min(picture.x + picture.width);
        let start = left.max(picture.x);
        for (y, dots) in (top..).zip(shape.pixels.chunks_exact(shape.width.into())) {
            if !(picture.y..picture.y + picture.height).contains(&y) {
                continue;
            }
            let (first, row) = self.row(y, start, end);
            // On a picture that is moved it can be beside the part that is seen.
            if row.is_empty() {
                continue;
            }
            for (dot, new) in row.iter_mut().zip(&dots[(first - left) as usize..]) {
                // The colours have their share already.
                let under = mix(*dot, 0, new >> 24);
                let one = |shift: u32| {
                    ((under >> shift & 0xff) + (new >> shift & 0xff)).min(0xff) << shift
                };
                *dot = under & OVER | one(16) | one(8) | one(0);
            }
        }
    }

    /// The sign for full screen: four corners, or with `inwards` those for the way back. Drawn in a square of 24, as the app
    /// draws its signs, with round ends.
    fn corners(&mut self, area: Area, inwards: bool, ink: u32) {
        // They meet at 8 from the middle, and are 5 long. Inwards at 3.
        let meet = if inwards { 3.0 } else { 8.0 };
        let line = |across: f32, along: f32| {
            let beside = (3.0 - along).max(along - 8.0).max(0.0);
            (across - meet).hypot(beside)
        };
        self.stroke(area, ink, |x, y| {
            let (x, y) = ((x - 12.0).abs(), (y - 12.0).abs());
            line(x, y).min(line(y, x))
        });
    }

    /// A magnifying glass: with a plus where a press makes the picture larger, with a minus where it makes it smaller.
    fn glass(&mut self, area: Area, is_plus: bool, ink: u32) {
        // How far a place is from a line between two others.
        let line = |(x, y): (f32, f32), from: (f32, f32), to: (f32, f32)| {
            let (wide, high) = (to.0 - from.0, to.1 - from.1);
            let along = ((x - from.0) * wide + (y - from.1) * high) / (wide * wide + high * high);
            let along = along.clamp(0.0, 1.0);
            (x - from.0 - along * wide).hypot(y - from.1 - along * high)
        };
        self.stroke(area, ink, |x, y| {
            let at = (x, y);
            let ring = ((x - 10.5).hypot(y - 10.5) - 6.5).abs();
            let far = ring.min(line(at, (15.25, 15.25), (20.0, 20.0)));
            let far = far.min(line(at, (8.0, 10.5), (13.0, 10.5)));
            if is_plus {
                far.min(line(at, (10.5, 8.0), (10.5, 13.0)))
            } else {
                far
            }
        });
    }

    /// A screen on its foot. The one that is shown is filled.
    fn screen(&mut self, area: Area, is_shown: bool, ink: u32) {
        self.stroke(area, ink, |x, y| {
            let foot = ((x - 12.0).abs() - 3.5).max(0.0).hypot(y - 21.0);
            // From a frame of 20 x 14 with round corners. Within it that is less than 0.
            let (side, down) = ((x - 12.0).abs() - 8.0, (y - 10.0).abs() - 5.0);
            let frame = side.max(0.0).hypot(down.max(0.0)) + side.max(down).min(0.0) - 2.0;
            let frame = if is_shown { frame } else { frame.abs() };
            frame.min(foot)
        });
    }

    /// A sign out of lines, in a square of 24 as the app draws its signs. `far` says how far a place in it is from the
    /// nearest line.
    fn stroke(&mut self, area: Area, ink: u32, far: impl Fn(f32, f32) -> f32) {
        let one = area.width as f32 / 24.0;
        for y in self.rows(area) {
            let (first, row) = self.row(y, area.x, area.x + area.width);
            for (x, dot) in (first..).zip(row) {
                let place = |at: i32, start: i32| ((at - start) as f32 + 0.5) / one;
                let far = far(place(x, area.x), place(y, area.y));
                let share = ((0.85 - far) * one + 0.5).clamp(0.0, 1.0);
                *dot = mix(*dot, ink, (share * 255.0) as u32);
            }
        }
    }

    fn darken(&mut self, area: Area) {
        for y in self.rows(area) {
            for dot in self.row(y, area.x, area.x + area.width).1 {
                *dot = mix(*dot & OVER, *dot, OLD);
            }
        }
    }

    /// With round corners.
    fn fill(&mut self, area: Area, round: i32, colour: u32, share: u32) {
        // How far a dot is into the corner, sideways or up and down. Counted in halves, so that its middle counts.
        let depth = |at: i32, from: i32, length: i32| {
            let (from_start, from_end) = (2 * (at - from) + 1, 2 * (from + length - at) - 1);
            (2 * round - from_start.min(from_end)).max(0) as f32 / 2.0
        };
        let colour = colour | self.over;
        for y in self.rows(area) {
            let down = depth(y, area.y, area.height);
            let (first, row) = self.row(y, area.x, area.x + area.width);
            // No corner in this row, and nothing shines through.
            if down <= 0.0 && share == 255 {
                row.fill(colour);
                continue;
            }
            for (x, dot) in (first..).zip(row) {
                let side = depth(x, area.x, area.width);
                let mut share = share;
                if down > 0.0 && side > 0.0 {
                    let inside = round as f32 + 0.5 - side.hypot(down);
                    share = (share as f32 * inside.clamp(0.0, 1.0)) as u32;
                }
                *dot = mix(*dot, colour, share);
            }
        }
    }

    /// In the middle of the height of `room`, and never outside of it.
    fn word(&mut self, x: i32, room: Area, word: &Letters, colour: u32) {
        let top = room.y + (room.height - word.height) / 2;
        let end = (x + word.width).min(room.x + room.width);
        for y in 0..word.height {
            if !(room.y..room.y + room.height).contains(&(top + y)) {
                continue;
            }
            let (first, row) = self.row(top + y, x, end);
            for (at, dot) in (first..).zip(row) {
                let share = word.dots[(y * word.width + at - x) as usize];
                *dot = mix(*dot, colour, share.into());
            }
        }
    }
}

#[cfg(test)]
pub mod tests;
