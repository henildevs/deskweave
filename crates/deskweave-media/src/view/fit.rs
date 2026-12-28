// SPDX-License-Identifier: GPL-3.0-only

//! Makes a picture smaller, so that all of it is seen, and only the part of it that is new. The way was chosen by looking at
//! text at 80, 67 and 50 %: with these weights (the cubic ones of Catmull and Rom) all strokes stay equally strong. The mean
//! of the dots below makes some of them weak, and straight lines between the dots make all of them soft.

use std::ops::Range;
use std::time::{Duration, Instant};

use super::face::Area;
use crate::tiles::{Drawn, Picture};

/// All weights of a dot together.
const ONE: i32 = 1 << 14;
/// Between the two steps a sum keeps so many bits more than a colour.
const FINER: i32 = 4;
/// With more pieces than this all of it is drawn anew.
const PIECES: usize = 256;
/// If large parts come faster one after another than this, they move, and nobody sees how fine they are. After such a
/// time without any, all of it becomes sharp.
const RESTS: Duration = Duration::from_millis(150);
/// Large is more dots than these: a video in a small part of a large screen, but not a line of text across it. So many take
/// some milliseconds.
const LARGE: i64 = 260_000;

/// How large a picture is shown if it has no room as it is. It is never made larger.
pub fn size(picture: (i32, i32), room: (i32, i32)) -> Option<(i32, i32)> {
    let room = (room.0.max(1), room.1.max(1));
    if picture.0 <= room.0 && picture.1 <= room.1 {
        return None;
    }
    let share = |room: i32, size: i32| f64::from(room) / f64::from(size);
    let share = share(room.0, picture.0).min(share(room.1, picture.1));
    let one = |size: i32, room: i32| {
        let size = (f64::from(size) * share).round() as i32;
        // The view was made for this picture, but whole dots are not exact. No line of the ground stays at its side.
        if room - size <= 1 { room } else { size.max(1) }
    };
    Some((one(picture.0, room.0), one(picture.1, room.1)))
}

/// For each dot of one side: where the old dots begin that it comes from, and how much each of them counts.
struct Side {
    count: usize,
    first: Vec<i32>,
    weights: Vec<i32>,
    /// The old dot at its middle, and the next one.
    near: Vec<[usize; 2]>,
}

impl Side {
    fn new(from: i32, to: i32) -> Self {
        let step = f64::from(from) / f64::from(to);
        let wide = step.max(1.0);
        let count = ((4.0 * wide).ceil() as i32 + 1).min(from);
        let (mut first, mut weights, mut near) = (Vec::new(), Vec::new(), Vec::new());
        for n in 0..to {
            let middle = (f64::from(n) + 0.5) * step - 0.5;
            let start = ((middle - 2.0 * wide).ceil() as i32).clamp(0, from - count);
            let all: Vec<f64> = (start..start + count)
                .map(|at| cubic((f64::from(at) - middle) / wide))
                .collect();
            let sum: f64 = all.iter().sum();
            let begin = weights.len();
            weights.extend(
                all.iter()
                    .map(|w| (w / sum * f64::from(ONE)).round() as i32),
            );
            // A ground of one colour keeps it exactly.
            let new = &mut weights[begin..];
            let rest = ONE - new.iter().sum::<i32>();
            if let Some(most) = new.iter_mut().max() {
                *most += rest;
            }
            first.push(start);
            let at = (middle.max(0.0) as usize).min(from as usize - 1);
            near.push([at, (at + 1).min(from as usize - 1)]);
        }
        Self {
            count: count as usize,
            first,
            weights,
            near,
        }
    }

    fn weights(&self, n: usize) -> &[i32] {
        &self.weights[n * self.count..][..self.count]
    }

    /// Which new dots have something of these old ones.
    fn of(&self, from: i32, length: i32) -> Range<usize> {
        let count = self.count as i32;
        self.first.partition_point(|first| first + count <= from)
            ..self.first.partition_point(|first| *first < from + length)
    }
}

/// `|x|` is the distance, in dots of the coarser side.
fn cubic(x: f64) -> f64 {
    let x = x.abs();
    if x < 1.0 {
        (1.5 * x - 2.5) * x * x + 1.0
    } else if x < 2.0 {
        ((-0.5 * x + 2.5) * x - 4.0) * x + 2.0
    } else {
        0.0
    }
}

/// A picture in another size. The four bytes of a dot are calculated one like the other.
struct Resized {
    from: (i32, i32),
    picture: Picture,
    across: Side,
    down: Side,
    line: Vec<Two>,
}

impl Resized {
    fn new(from: (i32, i32), to: (i32, i32), scale: u16) -> Self {
        Self {
            from,
            picture: Picture {
                width: to.0 as u16,
                height: to.1 as u16,
                scale,
                pixels: vec![0; to.0 as usize * to.1 as usize],
            },
            across: Side::new(from.0, to.0),
            down: Side::new(from.1, to.1),
            line: Vec::new(),
        }
    }

    /// As `redraw`, but only with the mean of four dots. It takes a tenth of the time.
    fn redraw_quickly(&mut self, old: &[u32], what: Area) -> Area {
        let columns = self.across.of(what.x, what.width);
        let rows = self.down.of(what.y, what.height);
        let (old_width, width) = (self.from.0 as usize, usize::from(self.picture.width));
        for y in rows.clone() {
            let [above, below] = self.down.near[y].map(|y| &old[y * old_width..][..old_width]);
            let new = &mut self.picture.pixels[y * width..][columns.clone()];
            for ([left, right], new) in self.across.near[columns.clone()].iter().zip(new) {
                *new = between(
                    between(above[*left], above[*right]),
                    between(below[*left], below[*right]),
                );
            }
        }
        area(&columns, &rows)
    }

    /// Calculates what has something of this area of the old one, and says where that is.
    fn redraw(&mut self, old: &[u32], what: Area) -> Area {
        let columns = self.across.of(what.x, what.width);
        let rows = self.down.of(what.y, what.height);
        if columns.is_empty() || rows.is_empty() {
            return Area::default();
        }
        let left = self.across.first[columns.start] as usize;
        let right = self.across.first[columns.end - 1] as usize + self.across.count;
        let (old_width, width) = (self.from.0 as usize, usize::from(self.picture.width));
        self.line.resize(right - left, [0; 2]);
        for y in rows.clone() {
            // First up and down, for whole rows at once. That leaves far fewer rows for the slower step.
            self.line.fill([0; 2]);
            let top = self.down.first[y] as usize;
            for (row, weight) in (top..).zip(self.down.weights(y)) {
                if *weight == 0 {
                    continue;
                }
                let row = &old[row * old_width + left..row * old_width + right];
                add(&mut self.line, row, *weight);
            }
            for two in self.line.as_flattened_mut() {
                let less = |sum: i32| (sum + (ONE >> (FINER + 1))) >> (14 - FINER);
                let (low, high) = apart(*two);
                *two = pair(less(low), less(high));
            }
            let new = &mut self.picture.pixels[y * width + columns.start..y * width + columns.end];
            for (x, new) in columns.clone().zip(new) {
                let first = self.across.first[x] as usize - left;
                *new = mean(&self.line[first..], self.across.weights(x));
            }
        }
        area(&columns, &rows)
    }
}

fn area(columns: &Range<usize>, rows: &Range<usize>) -> Area {
    Area {
        x: columns.start as i32,
        y: rows.start as i32,
        width: columns.len() as i32,
        height: rows.len() as i32,
    }
}

/// The mean of two dots, all four bytes at once.
fn between(a: u32, b: u32) -> u32 {
    (a & b) + (((a ^ b) & 0xfefe_fefe) >> 1)
}

/// The four sums of a dot, two in each number. That is as exact as four, and half of the work.
type Two = [i64; 2];

fn pair(low: i32, high: i32) -> i64 {
    i64::from(low).wrapping_add(i64::from(high) << 32)
}

fn apart(two: i64) -> (i32, i32) {
    let low = two as i32;
    (low, (two.wrapping_sub(i64::from(low)) >> 32) as i32)
}

fn add(line: &mut [Two], row: &[u32], weight: i32) {
    let weight = i64::from(weight);
    for (sum, dot) in line.iter_mut().zip(row) {
        let dot = i64::from(*dot);
        sum[0] = sum[0].wrapping_add((dot & 0xff | (dot & 0xff00) << 24).wrapping_mul(weight));
        let dot = dot >> 16;
        sum[1] = sum[1].wrapping_add((dot & 0xff | (dot & 0xff00) << 24).wrapping_mul(weight));
    }
}

fn mean(line: &[Two], weights: &[i32]) -> u32 {
    let mut sums: Two = [pair(ONE << (FINER - 1), ONE << (FINER - 1)); 2];
    for (dot, weight) in line.iter().zip(weights) {
        let weight = i64::from(*weight);
        sums[0] = sums[0].wrapping_add(dot[0].wrapping_mul(weight));
        sums[1] = sums[1].wrapping_add(dot[1].wrapping_mul(weight));
    }
    let [(a, b), (c, d)] = sums.map(apart);
    u32::from_le_bytes([a, b, c, d].map(|sum| (sum >> (14 + FINER)).clamp(0, 255) as u8))
}

/// All of a small picture in another size, such as a word or a pointer.
pub fn resized(old: &[u32], from: (i32, i32), to: (i32, i32)) -> Vec<u32> {
    let mut new = Resized::new(from, to, 0);
    let (width, height) = from;
    new.redraw(
        old,
        Area {
            width,
            height,
            ..Area::default()
        },
    );
    new.picture.pixels
}

/// What the view shows of the picture: all of it, smaller if it has to be, or a part of it dot for dot.
#[derive(Default)]
pub struct Fit {
    /// Whoever looks wants it dot for dot.
    pub is_one: bool,
    smaller: Option<Resized>,
    /// What of the picture came since it was drawn.
    news: Vec<Area>,
    is_new: bool,
    /// When something large came the last time.
    large: Option<Instant>,
    /// This part of the picture was only made quickly.
    rough: Option<Area>,
}

impl Fit {
    pub fn hear(&mut self, drawn: &Drawn) {
        self.is_new |= drawn.resized || self.news.len() + drawn.changed.len() > PIECES;
        if self.is_new {
            return self.news.clear();
        }
        self.news.extend(drawn.changed.iter().map(|new| Area {
            x: new.x.into(),
            y: new.y.into(),
            width: new.width.into(),
            height: new.height.into(),
        }));
    }

    /// Before it is drawn. Says which areas of what is shown are new. `None`: all of it. `clock` says what time it is.
    pub fn prepare(
        &mut self,
        picture: &Picture,
        room: (i32, i32),
        clock: impl Fn() -> Instant,
    ) -> Option<Vec<Area>> {
        let now = clock();
        let from = (picture.width.into(), picture.height.into());
        let wanted = size(from, room).filter(|_| !self.is_one);
        let has = self.smaller.as_ref();
        let has = has.map(|s| (s.from, (s.picture.width.into(), s.picture.height.into())));
        if has != wanted.map(|to| (from, to)) {
            // The old one goes first, so that there are never two.
            self.smaller = None;
            self.smaller = wanted.map(|to| Resized::new(from, to, picture.scale));
            self.is_new = true;
            self.rough = None;
        }
        let mut news = std::mem::take(&mut self.news);
        let is_new = std::mem::take(&mut self.is_new);
        if is_new {
            news = vec![Area {
                x: 0,
                y: 0,
                width: from.0,
                height: from.1,
            }];
        }
        if let Some(smaller) = &mut self.smaller {
            let dots = |area: &Area| i64::from(area.width) * i64::from(area.height);
            let is_large = news.iter().map(dots).sum::<i64>() > LARGE;
            let is_soon = self.large.is_some_and(|then| now < then + RESTS);
            if !is_large && !is_soon {
                news.extend(self.rough.take());
            }
            for area in &mut news {
                *area = if is_large && is_soon {
                    self.rough = Some(self.rough.map_or(*area, |rough| rough.around(*area)));
                    smaller.redraw_quickly(&picture.pixels, *area)
                } else {
                    smaller.redraw(&picture.pixels, *area)
                };
            }
            if is_large {
                // After the work: on a slow computer that alone may take longer than `RESTS`, for each picture.
                self.large = Some(clock());
            }
        }
        (!is_new).then_some(news)
    }

    /// Then it should be drawn again, to become sharp.
    pub fn sharp_at(&self) -> Option<Instant> {
        self.rough.and(self.large).map(|then| then + RESTS)
    }

    /// What was prepared.
    pub fn shown<'a>(&'a self, picture: &'a Picture) -> &'a Picture {
        self.smaller.as_ref().map_or(picture, |s| &s.picture)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(width: u16, height: u16, seed: u32) -> Picture {
        let dot = |n: u32| (n ^ seed).wrapping_mul(0x9e37_79b1) >> 8;
        Picture {
            width,
            height,
            scale: 120,
            pixels: (0..u32::from(width) * u32::from(height)).map(dot).collect(),
        }
    }

    #[test]
    fn it_is_whole_and_never_larger() {
        assert_eq!(size((800, 600), (800, 600)), None);
        assert_eq!(size((10, 10), (800, 600)), None);
        assert_eq!(size((3840, 2160), (1920, 1080)), Some((1920, 1080)));
        assert_eq!(size((3840, 2160), (1920, 1032)), Some((1835, 1032)));
        assert_eq!(size((8192, 1), (420, 192)), Some((420, 1)));
        for room in [(0, 0), (-5, 3), (1, 1)] {
            let (width, height) = size((1920, 1080), room).expect("it is too large");
            assert!(width >= 1 && height >= 1);
        }
        // A view that was made for it has no line of the ground.
        for width in 300..1300 {
            let room = (width, (f64::from(width) * 1050.0 / 1680.0).round() as i32);
            assert_eq!(size((1680, 1050), room), Some(room));
        }
    }

    #[test]
    fn one_colour_stays_exactly_what_it_is() {
        for colour in [0xff_ffff, 0x01_0203, 0xf4_f4f2, 0] {
            for (from, to) in [
                ((97, 61), (50, 33)),
                ((97, 61), (13, 1)),
                ((9, 7), (31, 20)),
            ] {
                let old = vec![colour; from.0 as usize * from.1 as usize];
                let new = resized(&old, from, to);
                assert!(new.iter().all(|dot| *dot == colour), "{from:?} {to:?}");
            }
        }
    }

    /// The strokes of letters: each of them, wherever it stands, takes away the same amount of light. With the nearest dot
    /// alone some are gone.
    #[test]
    fn no_stroke_gets_lost_or_weak() {
        let (width, room) = (400, 40);
        for share in [80, 67, 50] {
            let to = width * share / 100;
            for at in (20..380).step_by(7) {
                let row: Vec<u32> = (0..width)
                    .map(|x| if x == at { 0 } else { 0xff_ffff })
                    .collect();
                let old = row.repeat(room as usize);
                let new = resized(&old, (width, room), (to, room * share / 100));
                let middle = (room * share / 200 * to) as usize;
                let row = &new[middle..middle + to as usize];
                let dark: i32 = row.iter().map(|dot| 255 - (dot & 0xff) as i32).sum();
                let should = 255 * share / 100;
                assert!(
                    (dark - should).abs() <= should / 5,
                    "{share} %, {at}: {dark}"
                );
            }
        }
    }

    /// Before any of it is drawn.
    #[test]
    fn a_small_change_does_not_hide_a_large_one() {
        let one = crate::tiles::Rect {
            x: 0,
            y: 0,
            width: 8,
            height: 8,
        };
        // Another picture, or more pieces than are kept.
        for (resized, count) in [(true, 0), (false, PIECES + 1)] {
            for room in [(200, 100), (800, 400)] {
                let (old, new) = (picture(800, 400, 1), picture(800, 400, 2));
                let mut fit = Fit::default();
                fit.prepare(&old, room, Instant::now);
                for (resized, count) in [(resized, count), (false, 1)] {
                    fit.hear(&Drawn {
                        picture: 1,
                        resized,
                        changed: vec![one; count],
                    });
                }
                // Not while the first one still moves.
                let later = Instant::now() + 2 * RESTS;
                assert_eq!(fit.prepare(&new, room, || later), None);
                let mut fresh = Fit::default();
                fresh.prepare(&new, room, Instant::now);
                assert!(fit.shown(&new).pixels == fresh.shown(&new).pixels);
            }
        }
    }

    /// Only what is new is calculated, and it is as if all of it were.
    #[test]
    fn a_part_is_the_same_as_all_of_it() {
        for room in [(161, 130), (799, 400)] {
            let mut now = picture(800, 450, 1);
            let mut fit = Fit::default();
            assert_eq!(fit.prepare(&now, room, Instant::now), None);
            for (n, (x, y, width, height)) in [
                (0, 0, 64, 64),
                (768, 448, 32, 2),
                (64, 128, 320, 64),
                (799, 0, 1, 450),
            ]
            .into_iter()
            .enumerate()
            {
                let new = picture(800, 450, 2 + n as u32);
                for y in y..y + height {
                    let row = y * 800 + x..y * 800 + x + width;
                    now.pixels[row.clone()].copy_from_slice(&new.pixels[row]);
                }
                let rect = |v: usize| v as u16;
                fit.hear(&Drawn {
                    picture: 1,
                    resized: false,
                    changed: vec![crate::tiles::Rect {
                        x: rect(x),
                        y: rect(y),
                        width: rect(width),
                        height: rect(height),
                    }],
                });
                let before = fit.shown(&now).pixels.clone();
                let areas = fit.prepare(&now, room, Instant::now).expect("only a part");
                let mut fresh = Fit::default();
                fresh.prepare(&now, room, Instant::now);
                let (is, should) = (fit.shown(&now), fresh.shown(&now));
                assert!(is.pixels == should.pixels, "{room:?}, {n}");
                // And nothing outside of what it says.
                let has = |x, y| areas.iter().any(|area| area.has((x, y)));
                for (place, (old, new)) in before.iter().zip(&is.pixels).enumerate() {
                    let (x, y) = (place % rect_width(is), place / rect_width(is));
                    assert!(old == new || has(x as i32, y as i32), "{room:?}, {x}, {y}");
                }
            }
        }
    }

    fn rect_width(picture: &Picture) -> usize {
        picture.width.into()
    }

    #[test]
    fn dot_for_dot_nothing_is_calculated() {
        let now = picture(800, 450, 1);
        let mut fit = Fit::default();
        fit.prepare(&now, (300, 200), Instant::now);
        assert_eq!(fit.shown(&now).width, 300);
        fit.is_one = true;
        assert_eq!(
            fit.prepare(&now, (300, 200), Instant::now),
            None,
            "all of it is new"
        );
        assert!(std::ptr::eq(fit.shown(&now), &raw const now));
        assert_eq!(
            fit.prepare(&now, (300, 200), Instant::now),
            Some(Vec::new())
        );
    }

    #[test]
    fn what_moves_is_made_quickly_and_is_sharp_when_it_rests() {
        let (room, start) = ((400, 225), Instant::now());
        let at = |ms| start + Duration::from_millis(ms);
        let news = |height| Drawn {
            picture: 1,
            resized: false,
            changed: vec![crate::tiles::Rect {
                x: 0,
                y: 0,
                width: 800,
                height,
            }],
        };
        let sharp = |now: &Picture| {
            let mut fresh = Fit::default();
            fresh.prepare(now, room, || start);
            fresh.shown(now).pixels.clone()
        };
        let mut fit = Fit::default();
        fit.prepare(&picture(800, 450, 1), room, || start);
        assert_eq!(fit.sharp_at(), None);
        for n in 1..5 {
            let now = picture(800, 450, 1 + n);
            fit.hear(&news(450));
            fit.prepare(&now, room, || at(40 * u64::from(n)))
                .expect("not all");
            assert!(fit.shown(&now).pixels != sharp(&now));
            // It is the mean of the four dots there.
            let blue = |x: usize, y: usize| now.pixels[y * 800 + x] & 0xff;
            let mean = (blue(100, 60) + blue(101, 60) + blue(100, 61) + blue(101, 61)) / 4;
            assert!(mean.abs_diff(fit.shown(&now).pixels[30 * 400 + 50] & 0xff) <= 1);
        }
        assert_eq!(fit.sharp_at(), Some(at(160 + 150)));
        // Something small in between does not make all of it sharp.
        let now = picture(800, 450, 5);
        fit.hear(&news(4));
        let areas = fit.prepare(&now, room, || at(200)).expect("a part");
        assert!(areas.iter().all(|area| area.height < 10));
        assert!(fit.shown(&now).pixels != sharp(&now));
        let areas = fit.prepare(&now, room, || at(310)).expect("not all");
        assert_eq!(areas.len(), 1);
        assert!(fit.shown(&now).pixels == sharp(&now));
        assert_eq!(fit.sharp_at(), None);
        // Now and then something large, as with a page that is turned: it is sharp at once.
        fit.hear(&news(450));
        fit.prepare(&now, room, || at(1000));
        assert_eq!(fit.sharp_at(), None);
    }

    /// Otherwise a slow computer would take the slow way for each picture.
    #[test]
    fn the_work_itself_is_no_rest() {
        let (room, start) = ((400, 225), Instant::now());
        // The first one takes 400 ms, and the next one is there at once.
        let times = std::cell::RefCell::new([0, 400, 410, 413].into_iter());
        let clock = || start + Duration::from_millis(times.borrow_mut().next().expect("a time"));
        let mut fit = Fit::default();
        fit.prepare(&picture(800, 450, 1), room, clock);
        fit.hear(&Drawn {
            picture: 2,
            resized: false,
            changed: vec![crate::tiles::Rect {
                x: 0,
                y: 0,
                width: 800,
                height: 450,
            }],
        });
        fit.prepare(&picture(800, 450, 2), room, clock);
        assert_eq!(
            fit.sharp_at(),
            Some(start + Duration::from_millis(413) + RESTS)
        );
    }

    /// What is typed is sharp at once, also when a line of text goes along. A video is not made the slow way each time.
    #[test]
    fn a_line_of_text_is_not_large_and_a_small_video_is() {
        let start = Instant::now();
        for (screen, room, (width, height), is_large) in [
            ((3840, 2160), (1920, 1080), (3840, 64), false),
            ((1920, 1080), (1440, 810), (1920, 128), false),
            ((3840, 2160), (1920, 1080), (1280, 704), true),
        ] {
            let now = picture(screen.0, screen.1, 1);
            let mut fit = Fit::default();
            fit.prepare(&now, room, || start);
            for _ in 0..2 {
                fit.hear(&Drawn {
                    picture: 1,
                    resized: false,
                    changed: vec![crate::tiles::Rect {
                        x: 0,
                        y: 64,
                        width,
                        height,
                    }],
                });
                fit.prepare(&now, room, || start);
            }
            assert_eq!(fit.sharp_at().is_some(), is_large, "{width}x{height}");
        }
    }
}
