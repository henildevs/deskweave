// SPDX-License-Identifier: GPL-3.0-only

//! Makes a picture smaller or larger, so that all of it is seen and fills the view, and only the part of it that is new. The
//! way was chosen by looking at text at 187, 80, 67 and 50 %: with these weights (the cubic ones of Catmull and Rom) all
//! strokes stay equally strong. The mean of the dots below makes some of them weak, and straight lines between the dots make
//! all of them soft. Where the system makes it larger with such lines, it gets a picture that is a little sharper.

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
/// some milliseconds. Of new dots it is twice as many.
const LARGE: f64 = 260_000.0;
/// A picture that would only grow by so many dots stays as it is. A view that was made for it can be larger by a dot or two,
/// and all of its letters would become soft.
const NEAR: f64 = 4.0;

/// How large a picture is shown so that it fills the room and keeps its shape. `None`: as it is.
pub fn size(picture: (i32, i32), room: (i32, i32)) -> Option<(i32, i32)> {
    let room = (room.0.max(1), room.1.max(1));
    let share = |room: i32, size: i32| f64::from(room) / f64::from(size);
    let share = share(room.0, picture.0).min(share(room.1, picture.1));
    if (0.0..=NEAR).contains(&((share - 1.0) * f64::from(picture.0.max(picture.1)))) {
        return None;
    }
    let one = |size: i32, room: i32| {
        let size = (f64::from(size) * share).round() as i32;
        // The view was made for this picture, but whole dots are not exact. No line of the ground stays at its side.
        if room - size <= 1 { room } else { size.max(1) }
    };
    Some((one(picture.0, room.0), one(picture.1, room.1)))
}

/// `to` comes from `size`.
pub fn grows(picture: (i32, i32), to: (i32, i32)) -> bool {
    to.0 > picture.0 || to.1 > picture.1
}

/// For each dot of one side: where the old dots begin that it comes from, and how much each of them counts.
struct Side {
    count: usize,
    first: Vec<i32>,
    weights: Vec<i32>,
    /// The old dot at its middle, and the next one. Made larger it can also be the same one twice.
    near: Vec<[usize; 2]>,
}

impl Side {
    fn new(from: i32, to: i32, weight: fn(f64) -> f64) -> Self {
        let step = f64::from(from) / f64::from(to);
        let wide = step.max(1.0);
        let count = ((4.0 * wide).ceil() as i32 + 1).min(from);
        let (mut first, mut weights, mut near) = (Vec::new(), Vec::new(), Vec::new());
        for n in 0..to {
            let middle = (f64::from(n) + 0.5) * step - 0.5;
            let start = ((middle - 2.0 * wide).ceil() as i32).clamp(0, from - count);
            let all: Vec<f64> = (start..start + count)
                .map(|at| weight((f64::from(at) - middle) / wide))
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
            let last = from as usize - 1;
            near.push(if step > 1.0 {
                let at = (middle as usize).min(last);
                [at, (at + 1).min(last)]
            } else {
                // The nearest half: on one of the old dots, or between two.
                let halves = ((middle * 2.0).round() as usize).min(2 * last);
                [halves / 2, halves.div_ceil(2)]
            });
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
        Self::with(from, to, scale, cubic)
    }

    fn with(from: (i32, i32), to: (i32, i32), scale: u16, weight: fn(f64) -> f64) -> Self {
        Self {
            from,
            picture: Picture {
                width: to.0 as u16,
                height: to.1 as u16,
                scale,
                pixels: vec![0; to.0 as usize * to.1 as usize],
            },
            across: Side::new(from.0, to.0, weight),
            down: Side::new(from.1, to.1, weight),
            line: Vec::new(),
        }
    }

    fn is_smaller(&self) -> bool {
        self.from.0 > self.picture.width.into() || self.from.1 > self.picture.height.into()
    }

    /// As `redraw`, but only with the mean of four dots. It takes a tenth of the time.
    fn redraw_quickly(&mut self, old: &[u32], what: Area) -> Area {
        let columns = self.across.of(what.x, what.width);
        let rows = self.down.of(what.y, what.height);
        let (old_width, width) = (self.from.0 as usize, usize::from(self.picture.width));
        // Each old row once: made larger, several new ones lie between the same two.
        let (mut above, mut below) = (vec![0; columns.len()], vec![0; columns.len()]);
        let near = &self.across.near[columns.clone()];
        let across = |row: usize, to: &mut [u32]| {
            let row = &old[row * old_width..][..old_width];
            for ([left, right], to) in near.iter().zip(to) {
                *to = between(row[*left], row[*right]);
            }
        };
        let mut has = [usize::MAX; 2];
        for y in rows.clone() {
            let [upper, lower] = self.down.near[y];
            if has[0] != upper {
                if has[1] == upper {
                    std::mem::swap(&mut above, &mut below);
                    has.swap(0, 1);
                } else {
                    across(upper, &mut above);
                    has[0] = upper;
                }
            }
            let new = &mut self.picture.pixels[y * width..][columns.clone()];
            if upper == lower {
                new.copy_from_slice(&above);
                continue;
            }
            if has[1] != lower {
                across(lower, &mut below);
                has[1] = lower;
            }
            for ((new, a), b) in new.iter_mut().zip(&above).zip(&below) {
                *new = between(*a, *b);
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

    /// Of a picture that keeps its size: each neighbour, across and down, counts a sixteenth against a dot. All four bytes of
    /// it are calculated at once, in an eighth of the time that `redraw` needs.
    #[cfg(any(test, target_os = "macos"))]
    fn sharpen(&mut self, old: &[u32], what: Area) -> Area {
        /// One in each quarter.
        const ONES: u64 = 0x0001_0001_0001_0001;
        /// So much more is each quarter at first, so that none is ever below zero.
        const MORE: u64 = 72;
        let (width, height) = self.from;
        let area = what.within(-1).and(Area {
            x: 0,
            y: 0,
            width,
            height,
        });
        if what.is_empty() || area.is_empty() {
            return Area::default();
        }
        // Three rows, with one more dot at each end. Beyond the edge it goes on as at the edge.
        let mut rows = [(); 3].map(|()| vec![0; area.width as usize + 2]);
        let fill = |to: &mut [u64], y: i32| {
            let row = &old[(y.clamp(0, height - 1) * width) as usize..][..width as usize];
            for (x, to) in (area.x - 1..).zip(to) {
                let dot = u64::from(row[x.clamp(0, width - 1) as usize]);
                let dot = (dot | dot << 16) & 0x0000_ffff_0000_ffff;
                *to = (dot | dot << 8) & (0xff * ONES);
            }
        };
        fill(&mut rows[1], area.y - 1);
        fill(&mut rows[2], area.y);
        for y in area.y..area.y + area.height {
            rows.rotate_left(1);
            fill(&mut rows[2], y + 1);
            let [above, row, below] = rows.each_ref().map(|row| row.windows(3));
            let new = &mut self.picture.pixels[(y * width + area.x) as usize..];
            for (new, ((above, row), below)) in new.iter_mut().zip(above.zip(row).zip(below)) {
                let beside = above[1] + row[0] + row[2] + below[1];
                let corners = above[0] + above[2] + below[0] + below[2];
                // 18 * 18, -18 and 1 of 256. What the dot has once is added at the end, so that a quarter has room for all.
                let sum = 68 * row[1] + corners + (MORE * 256 + 128) * ONES - 18 * beside;
                let sum = ((sum >> 8) & (0xff * ONES)) + row[1];
                // The highest bit says that it is not below zero, and the ninth that it is more than a byte.
                let sum = sum + (0x8000 - MORE) * ONES;
                let sum = sum & (((sum >> 15) & ONES) * 0x7fff);
                let sum = (sum | (((sum >> 8) & ONES) * 0xff)) & (0xff * ONES);
                let sum = (sum | sum >> 8) & 0x0000_ffff_0000_ffff;
                *new = (sum | sum >> 16) as u32;
            }
        }
        area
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

/// What the view shows of the picture: all of it in the size of the view, or a part of it dot for dot.
#[derive(Default)]
pub struct Fit {
    /// Whoever looks wants it dot for dot.
    pub is_one: bool,
    /// The system makes it larger, so here it keeps its size and only becomes sharper.
    pub is_stretched: bool,
    fitted: Option<Resized>,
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
        let mut wanted = size(from, room).filter(|_| !self.is_one);
        // Not one that becomes a dot smaller on its other side: a part of it would be beside the view.
        if self.is_stretched && wanted.is_some_and(|to| to.0 >= from.0 && to.1 >= from.1) {
            wanted = Some(from);
        }
        let has = self.fitted.as_ref();
        let has = has.map(|s| (s.from, (s.picture.width.into(), s.picture.height.into())));
        if has != wanted.map(|to| (from, to)) {
            // The old one goes first, so that there are never two.
            self.fitted = None;
            self.fitted = wanted.map(|to| Resized::new(from, to, picture.scale));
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
        if let Some(fitted) = &mut self.fitted {
            let dots = |area: &Area| i64::from(area.width) * i64::from(area.height);
            // The dots that are read, and those that are made: from a few many can become.
            let part = news.iter().map(dots).sum::<i64>() as f64;
            let grows = f64::from(fitted.picture.width) * f64::from(fitted.picture.height)
                / (f64::from(from.0) * f64::from(from.1));
            let is_large = part.max(part * grows / 2.0) > LARGE;
            let is_soon = self.large.is_some_and(|then| now < then + RESTS);
            if !is_large && !is_soon {
                news.extend(self.rough.take());
            }
            // Making it larger takes long, up to half a second on a slow computer. So it is seen at once, and is sharp later.
            let is_quick = is_large && (is_soon || !fitted.is_smaller());
            for area in &mut news {
                *area = if is_quick {
                    self.rough = Some(self.rough.map_or(*area, |rough| rough.around(*area)));
                    fitted.redraw_quickly(&picture.pixels, *area)
                } else {
                    // One that keeps its size is here only for the system.
                    #[cfg(any(test, target_os = "macos"))]
                    if wanted == Some(from) {
                        *area = fitted.sharpen(&picture.pixels, *area);
                        continue;
                    }
                    fitted.redraw(&picture.pixels, *area)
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

    /// What was prepared is for the system to make larger.
    #[cfg(any(test, target_os = "macos"))]
    pub fn needs_the_system(&self) -> bool {
        let size = |p: &Picture| (i32::from(p.width), i32::from(p.height));
        (self.fitted.as_ref()).is_some_and(|fitted| fitted.from == size(&fitted.picture))
    }

    /// What was prepared.
    pub fn shown<'a>(&'a self, picture: &'a Picture) -> &'a Picture {
        self.fitted.as_ref().map_or(picture, |s| &s.picture)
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
    fn it_is_whole_and_fills_the_room() {
        assert_eq!(size((800, 600), (800, 600)), None);
        assert_eq!(size((800, 600), (900, 600)), None);
        assert_eq!(size((10, 10), (800, 600)), Some((600, 600)));
        assert_eq!(size((1920, 1080), (3584, 2240)), Some((3584, 2016)));
        assert_eq!(size((1920, 1080), (2880, 1800)), Some((2880, 1620)));
        assert_eq!(size((1, 8192), (1920, 1080)), Some((1, 1080)));
        // A few dots are only how a desktop rounds, and no reason to make all letters soft.
        assert_eq!(size((1920, 1080), (1922, 1082)), None);
        assert_eq!(size((1920, 1080), (1923, 1090)), None);
        assert_eq!(size((1920, 1080), (1925, 1090)), Some((1925, 1083)));
        assert_eq!(size((1920, 1080), (1919, 1080)), Some((1919, 1080)));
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
        for share in [187, 80, 67, 50] {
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
            for room in [(200, 100), (800, 400), (1494, 747)] {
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

    /// Until it is sharp.
    fn rests(fit: &mut Fit, now: &Picture, room: (i32, i32)) {
        fit.prepare(now, room, Instant::now);
        let later = Instant::now() + 2 * RESTS;
        fit.prepare(now, room, || later);
        assert_eq!(fit.sharp_at(), None);
    }

    /// Only what is new is calculated, and it is as if all of it were.
    #[test]
    fn a_part_is_the_same_as_all_of_it() {
        for (room, is_stretched) in [
            ((161, 130), false),
            ((799, 400), false),
            ((1494, 840), false),
            ((1494, 840), true),
        ] {
            let mut now = picture(800, 450, 1);
            let fresh = || Fit {
                is_stretched,
                ..Fit::default()
            };
            let mut fit = fresh();
            assert_eq!(fit.prepare(&now, room, Instant::now), None);
            assert_eq!(fit.needs_the_system(), is_stretched);
            rests(&mut fit, &now, room);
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
                let mut fresh = fresh();
                rests(&mut fresh, &now, room);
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

    /// Between two dots there are only straight lines, as when a graphics card makes a picture larger.
    fn with_lines(old: &Picture, to: (i32, i32)) -> Vec<u32> {
        let from = (old.width.into(), old.height.into());
        let line = |x: f64| (1.0 - x.abs()).max(0.0);
        let mut new = Resized::with(from, to, 120, line);
        let (width, height) = from;
        let all = Area {
            width,
            height,
            ..Area::default()
        };
        new.redraw(&old.pixels, all);
        new.picture.pixels
    }

    /// The quick sums are those of the weights, also at each edge and for each colour.
    #[test]
    fn sharper_is_a_sixteenth_of_each_neighbour() {
        let (width, height) = (70, 40);
        let mut old = picture(70, 40, 5).pixels;
        for (n, dot) in old.iter_mut().enumerate() {
            // Also the darkest beside the brightest.
            let at = [0, 0xffff_ffff, *dot, 0x00ff_00ff];
            *dot = at[(n / 3 + n / 70) % 4];
        }
        let mut new = Resized::new((width, height), (width, height), 120);
        let what = Area {
            x: 0,
            y: 0,
            width,
            height,
        };
        assert_eq!(new.sharpen(&old, what), what);
        for (n, is) in new.picture.pixels.iter().enumerate() {
            let (x, y) = (n as i32 % width, n as i32 / width);
            let should = [0, 8, 16, 24].map(|byte| {
                let near = (-1..=1).flat_map(|down| (-1..=1).map(move |across| (across, down)));
                let sum = near.map(|(across, down)| {
                    let (x, y) = (x + across, y + down);
                    let place = y.clamp(0, height - 1) * width + x.clamp(0, width - 1);
                    let weight = |far: i32| if far == 0 { 18 } else { -1 };
                    weight(across) * weight(down) * (old[place as usize] >> byte & 0xff) as i32
                });
                ((sum.sum::<i32>() + 128) >> 8).clamp(0, 255) as u8
            });
            assert_eq!(is.to_le_bytes(), should, "{x}, {y}");
        }
    }

    /// A word or a pointer that keeps its size keeps its dots, too.
    #[test]
    fn what_keeps_its_size_is_not_sharper() {
        let old = picture(70, 40, 5).pixels;
        assert!(resized(&old, (70, 40), (70, 40)) == old);
    }

    /// Where the system makes it larger, a little sharper before that comes near to our own weights.
    #[test]
    fn what_the_system_makes_larger_looks_like_ours() {
        let mut page = picture(300, 200, 1);
        for (n, dot) in page.pixels.iter_mut().enumerate() {
            // Strokes of a dot or two, as letters have.
            let is_ink = (n % 300 / 2) % 3 == 0 && n / 300 % 7 > 1;
            *dot = if is_ink { 0x20_2224 } else { 0xf4_f4f2 };
        }
        let (from, to) = ((300, 200), (560, 373));
        let ours = resized(&page.pixels, from, to);
        let far = |other: &[u32]| -> u64 {
            let one = |(a, b): (&u32, &u32)| u64::from((a & 0xff).abs_diff(b & 0xff));
            ours.iter().zip(other).map(one).sum()
        };
        let mut fit = Fit {
            is_stretched: true,
            ..Fit::default()
        };
        fit.prepare(&page, to, Instant::now);
        let (plain, sharp) = (with_lines(&page, to), with_lines(fit.shown(&page), to));
        assert!(
            far(&sharp) * 2 < far(&plain),
            "{} {}",
            far(&sharp),
            far(&plain)
        );
        // Smaller it does that itself.
        fit.prepare(&page, (150, 100), Instant::now);
        assert!(!fit.needs_the_system());
        assert_eq!(fit.shown(&page).width, 150);
    }

    /// A film on a finer screen: each dot is one of the old ones or in the middle of some, and none is out of its place.
    #[test]
    fn what_moves_is_made_larger_quickly() {
        let (room, start) = ((1494, 840), Instant::now());
        let at = |ms| start + Duration::from_millis(ms);
        for is_stretched in [false, true] {
            let mut fit = Fit {
                is_stretched,
                ..Fit::default()
            };
            fit.prepare(&picture(800, 450, 1), room, || start);
            let mut now = picture(800, 450, 2);
            for (n, dot) in now.pixels.iter_mut().enumerate() {
                *dot = (n as u32 % 800 * 4).min(255);
            }
            for ms in [40, 80] {
                fit.hear(&Drawn {
                    picture: 1,
                    resized: false,
                    changed: vec![crate::tiles::Rect {
                        x: 0,
                        y: 0,
                        width: 800,
                        height: 450,
                    }],
                });
                fit.prepare(&now, room, || at(ms)).expect("not all");
            }
            assert_eq!(fit.sharp_at(), Some(at(80) + RESTS));
            let quick = fit.shown(&now);
            if is_stretched {
                assert!(quick.pixels == now.pixels);
            } else {
                for (x, dot) in quick.pixels[1494 * 400..][1..100].iter().enumerate() {
                    let should = ((x as f64 + 1.5) / 1494.0 * 800.0 - 0.5) * 4.0;
                    assert!((f64::from(*dot) - should).abs() <= 1.0, "{x}: {dot}");
                }
            }
            fit.prepare(&now, room, || at(230)).expect("not all");
            assert_eq!(fit.sharp_at(), None);
            let mut fresh = Fit {
                is_stretched,
                ..Fit::default()
            };
            rests(&mut fresh, &now, room);
            assert!(fit.shown(&now).pixels == fresh.shown(&now).pixels);
        }
    }

    /// A film in a part of the screen: only that part is made anew, and it stands where it should.
    #[test]
    fn a_part_that_moves_is_as_if_all_of_it_did() {
        let (room, start) = ((1494, 840), Instant::now());
        let (mut now, new) = (picture(800, 450, 1), picture(800, 450, 2));
        let (mut fit, mut fresh) = (Fit::default(), Fit::default());
        fit.prepare(&now, room, || start);
        for (old, new) in now.pixels.chunks_mut(800).zip(new.pixels.chunks(800)) {
            old[100..].copy_from_slice(&new[100..]);
        }
        fit.hear(&Drawn {
            picture: 1,
            resized: false,
            changed: vec![crate::tiles::Rect {
                x: 100,
                y: 0,
                width: 700,
                height: 450,
            }],
        });
        fit.prepare(&now, room, || start).expect("only a part");
        fresh.prepare(&now, room, || start);
        assert_eq!(fit.sharp_at(), fresh.sharp_at(), "both are quick");
        assert!(fit.shown(&now).pixels == fresh.shown(&now).pixels);
    }

    /// A page is turned after a long rest: nobody waits until all of it is made larger the slow way.
    #[test]
    fn a_new_page_is_seen_before_it_is_sharp() {
        let start = Instant::now();
        for (room, is_smaller) in [((1494, 840), false), ((400, 225), true)] {
            let mut fit = Fit::default();
            fit.prepare(&picture(800, 450, 1), room, || start);
            let sharp = (!is_smaller).then_some(start + RESTS);
            assert_eq!(fit.sharp_at(), sharp, "{room:?}");
        }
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
            // A few dots, and many are made of them.
            ((640, 400), (3584, 2240), (640, 400), true),
            ((640, 400), (3584, 2240), (640, 16), false),
            ((1920, 1080), (2560, 1440), (1920, 128), false),
        ] {
            let now = picture(screen.0, screen.1, 1);
            let mut fit = Fit::default();
            fit.prepare(&now, room, || start);
            let start = start + 2 * RESTS;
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
