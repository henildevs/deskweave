// SPDX-License-Identifier: GPL-3.0-only

//! What the view looks like: the picture, the bar over it, and a card when there is no picture or an old one. All of it is
//! calculated here, dot for dot, without the desktop, so that tests can look at it. Each dot is `0x00RRGGBB`.

use std::collections::BTreeMap;

use deskweave_core::screen_line::{WORDS, Words};

use crate::capture::Shape;
use crate::end::End;
use crate::line::from_base64;
use crate::tiles::Picture;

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
const IN_CARD: f64 = 24.0;
const ROUND: f64 = 8.0;
const RING: f64 = 2.0;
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
const GROUND: [u32; 2] = [0xe4_e3df, 0x14_1617];
const CARD: [u32; 2] = [0xfb_faf8, 0x1c_1e1f];
const INK: [u32; 2] = [0x1c_1e1f, 0xf4_f4f2];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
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

    fn within(self, by: i32) -> Self {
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

/// What is always the same in one session.
pub struct Face {
    scale: f64,
    tone: [u32; 4],
    words: BTreeMap<String, Letters>,
}

/// What changes.
#[derive(Default)]
pub struct Scene {
    pub width: i32,
    pub height: i32,
    pub is_dark: bool,
    pub is_full: bool,
    /// In full screen the bar comes and goes. Otherwise it is always there.
    pub has_bar: bool,
    pub focus: Option<Button>,
    pub hover: Option<Button>,
    /// Which dot of a picture that is too large stands first.
    pub from: (i32, i32),
    /// Where the pointer of the other screen is, and what it looks like.
    pub pointer: Option<(u16, u16)>,
    pub shape: Option<Shape>,
    /// The word behind the name.
    pub says: &'static str,
    /// The word on the card.
    pub card: Option<&'static str>,
}

impl Face {
    pub fn new(colour: &str, scale: f64, words: &Words) -> Result<Self, End> {
        if !SCALES.contains(&scale) || !deskweave_core::screen_line::are_whole(words) {
            return Err(End::Broken);
        }
        let tone = TONES.iter().find(|(name, _)| *name == colour);
        let mut letters = BTreeMap::new();
        for name in WORDS {
            let word = &words[name];
            let bytes = from_base64(&word.dots).ok_or(End::Broken)?;
            let row = word.width.div_ceil(2) as usize;
            if bytes.len() != row * word.height as usize {
                return Err(End::Broken);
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
        Ok(Self {
            scale,
            tone: tone.map_or(OTHER, |(_, tone)| *tone),
            words: letters,
        })
    }

    fn dots(&self, length: f64) -> i32 {
        (length * self.scale).round() as i32
    }

    pub fn bar(&self) -> i32 {
        self.dots(BAR)
    }

    /// Where the picture may stand.
    fn room(&self, scene: &Scene) -> Area {
        let bar = if scene.is_full { 0 } else { self.bar() };
        Area {
            x: 0,
            y: bar,
            width: scene.width,
            height: (scene.height - bar).max(0),
        }
    }

    pub fn button(&self, scene: &Scene, button: Button) -> Area {
        let around = 2 * self.dots(IN_BUTTON);
        let (gap, height) = (self.dots(GAP), self.dots(BUTTON));
        let close = self.words["close"].width + around;
        let (width, right) = match button {
            Button::Close => (close, gap),
            Button::FullScreen => (self.dots(SIGN) + around, close + gap + self.dots(BETWEEN)),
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
        let mut both = [Button::FullScreen, Button::Close].into_iter();
        both.find(|button| scene.has_bar && self.button(scene, *button).has(place))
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

    /// `dots` has `width` times `height`. All of them are written.
    pub fn draw(&self, scene: &Scene, picture: Option<&Picture>, dots: &mut [u32]) {
        let mode = usize::from(scene.is_dark);
        let mut sheet = Sheet {
            width: scene.width,
            height: scene.height,
            dots,
        };
        let room = self.room(scene);
        match picture {
            None => sheet.dots.fill(GROUND[mode]),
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
        if scene.has_bar {
            self.draw_bar(
                scene,
                &mut sheet,
                self.tone[mode * 2],
                self.tone[mode * 2 + 1],
            );
        }
    }

    fn draw_bar(&self, scene: &Scene, sheet: &mut Sheet<'_>, ground: u32, ink: u32) {
        let bar = Area {
            x: 0,
            y: 0,
            width: scene.width,
            height: self.bar(),
        };
        sheet.fill(bar, 0, ground, 255);
        // The words end where the buttons begin.
        let mut room = Area {
            width: self.button(scene, Button::FullScreen).x - self.dots(GAP),
            ..bar
        };
        room.width = room.width.max(0);
        let mut x = self.dots(BEFORE);
        for name in ["name", scene.says] {
            let Some(word) = self.words.get(name) else {
                continue;
            };
            sheet.word(x, room, word, ink);
            x += word.width + self.dots(BETWEEN);
        }
        for button in [Button::FullScreen, Button::Close] {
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
                Button::FullScreen => {
                    let size = self.dots(SIGN);
                    let sign = Area {
                        x: area.x + (area.width - size) / 2,
                        y: area.y + (area.height - size) / 2,
                        width: size,
                        height: size,
                    };
                    sheet.corners(sign, scene.is_full, ink);
                }
            }
        }
    }
}

/// `share` of 255 comes from `new`.
fn mix(old: u32, new: u32, share: u32) -> u32 {
    let one = |shift: u32| {
        let (old, new) = (old >> shift & 0xff, new >> shift & 0xff);
        ((old * (255 - share) + new * share + 127) / 255) << shift
    };
    one(16) | one(8) | one(0)
}

struct Sheet<'a> {
    width: i32,
    height: i32,
    dots: &'a mut [u32],
}

impl Sheet<'_> {
    /// The dots of one row, as far as they are on the sheet. With the first `x` of them.
    fn row(&mut self, y: i32, from: i32, to: i32) -> (i32, &mut [u32]) {
        let (from, to) = (from.clamp(0, self.width), to.clamp(0, self.width));
        if !(0..self.height).contains(&y) || to <= from {
            return (from, &mut []);
        }
        let start = y as usize * self.width as usize;
        (
            from,
            &mut self.dots[start + from as usize..start + to as usize],
        )
    }

    fn picture(&mut self, area: Area, from: (i32, i32), picture: &Picture, ground: u32) {
        for y in 0..self.height {
            let (_, row) = self.row(y, 0, i32::MAX);
            if !(area.y..area.y + area.height).contains(&y) {
                row.fill(ground);
                continue;
            }
            let (left, right) = (area.x as usize, (area.x + area.width) as usize);
            let start = (y - area.y + from.1) as usize * usize::from(picture.width);
            let start = start + from.0 as usize;
            row[..left].fill(ground);
            row[left..right].copy_from_slice(&picture.pixels[start..start + right - left]);
            row[right..].fill(ground);
        }
    }

    /// Only as far as it lies on the picture.
    fn pointer(&mut self, (left, top): (i32, i32), picture: Area, shape: &Shape) {
        let end = (left + i32::from(shape.width)).min(picture.x + picture.width);
        let start = left.max(picture.x);
        // On a picture that is moved it can be beside the part that is seen.
        if start >= end {
            return;
        }
        for (y, dots) in (top..).zip(shape.pixels.chunks_exact(shape.width.into())) {
            if !(picture.y..picture.y + picture.height).contains(&y) {
                continue;
            }
            let (first, row) = self.row(y, start, end);
            for (dot, new) in row.iter_mut().zip(&dots[(first - left).max(0) as usize..]) {
                // The colours have their share already.
                let under = mix(*dot, 0, new >> 24);
                let one = |shift: u32| {
                    ((under >> shift & 0xff) + (new >> shift & 0xff)).min(0xff) << shift
                };
                *dot = one(16) | one(8) | one(0);
            }
        }
    }

    /// The sign for full screen: four corners, or with `inwards` those for the way back. Drawn in a square of 24, as the app
    /// draws its signs, with round ends.
    fn corners(&mut self, area: Area, inwards: bool, ink: u32) {
        let one = area.width as f32 / 24.0;
        // They meet at 8 from the middle, and are 5 long. Inwards at 3.
        let meet = if inwards { 3.0 } else { 8.0 };
        let line = |across: f32, along: f32| {
            let beside = (3.0 - along).max(along - 8.0).max(0.0);
            (across - meet).hypot(beside)
        };
        for y in area.y..area.y + area.height {
            let (first, row) = self.row(y, area.x, area.x + area.width);
            for (x, dot) in (first..).zip(row) {
                let from_middle =
                    |at: i32, start: i32| (((at - start) as f32 + 0.5) / one - 12.0).abs();
                let (x, y) = (from_middle(x, area.x), from_middle(y, area.y));
                let far = line(x, y).min(line(y, x));
                let share = ((0.85 - far) * one + 0.5).clamp(0.0, 1.0);
                *dot = mix(*dot, ink, (share * 255.0) as u32);
            }
        }
    }

    fn darken(&mut self, area: Area) {
        for y in area.y..area.y + area.height {
            for dot in self.row(y, area.x, area.x + area.width).1 {
                *dot = mix(0, *dot, OLD);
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
        for y in area.y..area.y + area.height {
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
mod tests;
