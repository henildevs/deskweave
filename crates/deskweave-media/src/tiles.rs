// SPDX-License-Identifier: GPL-3.0-only

//! Pictures as changed tiles, in the end without loss. [`Coder`] makes parts of a picture, and [`Decoder`] puts them together
//! again. Neither calls the system: the time is passed in.
//!
//! A part, all numbers in network order:
//!
//! | Bytes | |
//! |---|---|
//! | 4 | number of the part, from 1 |
//! | 4 | number of the picture, from 1 |
//! | 2 | in the last part of a picture how many parts it has, else 0 |
//! | 2, 2, 2 | in the first part of a picture width, height and scale (120 is 100 %), else 0 |
//! | rest | at least one tile |
//!
//! A tile is 64 x 64, less at the right and lower edge. It starts with 2 bytes: the kind in the two highest bits, and which
//! tile it is, row by row. Then:
//!
//! | Kind | Content |
//! |---|---|
//! | 0, copy | 2 bytes: how many rows further down (or up, below 0) its content was in the picture before |
//! | 1, same colour | blue, green, red |
//! | 2, LZ4 | 2 bytes length, then a block of LZ4 with blue, green, red for each pixel |
//! | 3, half size | as LZ4, but one pixel for each 2 x 2. The view enlarges it. Only on a slow way, and it comes again as LZ4 |

use std::collections::BTreeMap;
use std::ops::Range;
use std::time::{Duration, Instant};

use lz4_flex::block::{
    CompressTable, compress_into_with_table, decompress_into, get_maximum_output_size,
};

/// The longest side of a picture.
pub const LARGEST: u16 = 8192;
/// The most pixels of a picture, as for a picture in the clipboard. 8K has 33 million.
const MOST_PIXELS: u32 = 40_000_000;
/// A part may always have this much. One tile fits, whatever is in it.
pub const SMALLEST_ROOM: usize = 16 * 1024;
/// No part is longer, so a longer one need not be read at all.
pub const LARGEST_PART: usize = 1024 * 1024;

const TILE: usize = 64;
/// Blue, green and red of a whole tile.
const RAW: usize = TILE * TILE * 3;
const HEADER: usize = 16;
/// The scale of a screen, in 120ths as Wayland counts it. No desktop goes beyond ten times.
const LARGEST_SCALE: u16 = 1200;

const COPY: u16 = 0;
const SAME: u16 = 1;
const LZ4: u16 = 2;
const HALF: u16 = 3;

/// On a slow way a tile that needs more bytes than this goes at half size. Text needs less, so it stays sharp. A third of a
/// whole one, so at half size it is always smaller.
const DEAR: usize = 4096;
/// What was at half size and has not changed for so long comes again as it is. A film changes sooner.
const QUIET: Duration = Duration::from_millis(200);

/// The coder changes the size of the picture only so often.
const RESIZE_PAUSE: Duration = Duration::from_millis(500);
/// The decoder takes four changes of size in this time. That is twice what the coder sends, because on the way pictures can
/// come closer together. More than two are never under way.
const RESIZES_WITHIN: Duration = Duration::from_secs(1);

/// Fewer changed tiles are not worth the search for what scrolled.
const WORTH_A_SEARCH: usize = 8;
/// How many columns of tiles are searched, and how many rows of pixels have to agree.
const SEARCHED_COLUMNS: usize = 8;
const ROWS_AGREE: u16 = 8;
/// A column is not searched if at most one of so many of its tiles is left without a place to copy it from.
const LEFT: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

impl Rect {
    fn columns(self) -> Range<usize> {
        self.x.into()..usize::from(self.x) + usize::from(self.width)
    }

    fn rows(self) -> Range<usize> {
        self.y.into()..usize::from(self.y) + usize::from(self.height)
    }

    fn pixels(self) -> usize {
        usize::from(self.width) * usize::from(self.height)
    }
}

/// Whether a picture can have this size.
pub fn fits(width: u32, height: u32) -> bool {
    let sides = 1..=u32::from(LARGEST);
    sides.contains(&width) && sides.contains(&height) && width * height <= MOST_PIXELS
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Size {
    width: u16,
    height: u16,
    scale: u16,
}

impl Size {
    fn new(width: u16, height: u16, scale: u16) -> Option<Self> {
        let good = fits(width.into(), height.into()) && (1..=LARGEST_SCALE).contains(&scale);
        good.then_some(Self {
            width,
            height,
            scale,
        })
    }

    fn whole(self) -> Rect {
        let (width, height) = (self.width, self.height);
        Rect {
            x: 0,
            y: 0,
            width,
            height,
        }
    }

    fn pixels(self) -> usize {
        self.whole().pixels()
    }

    /// Tiles from left to right.
    fn across(self) -> usize {
        usize::from(self.width).div_ceil(TILE)
    }

    fn tiles(self) -> usize {
        self.across() * usize::from(self.height).div_ceil(TILE)
    }

    fn tile(self, index: usize) -> Rect {
        let (x, y) = (index % self.across() * TILE, index / self.across() * TILE);
        // At most 8192 / 64 tiles in each direction, so all of it fits.
        Rect {
            x: x as u16,
            y: y as u16,
            width: (usize::from(self.width) - x).min(TILE) as u16,
            height: (usize::from(self.height) - y).min(TILE) as u16,
        }
    }
}

/// A picture as a system gives it: 4 bytes for each pixel, blue, green, red, and one that means nothing.
#[derive(Clone, Copy)]
pub struct Frame<'a> {
    size: Size,
    stride: usize,
    bytes: &'a [u8],
}

impl<'a> Frame<'a> {
    /// `stride` is the number of bytes from one row to the next. `None` if the numbers do not fit together, or if the
    /// size is not one that [`fits`].
    pub fn new(
        width: u16,
        height: u16,
        scale: u16,
        stride: usize,
        bytes: &'a [u8],
    ) -> Option<Self> {
        let size = Size::new(width, height, scale)?;
        let row = usize::from(width) * 4;
        let needed = stride
            .checked_mul(usize::from(height) - 1)?
            .checked_add(row)?;
        (stride >= row && bytes.len() >= needed).then_some(Self {
            size,
            stride,
            bytes,
        })
    }

    fn row(&self, columns: Range<usize>, y: usize) -> &'a [u8] {
        let start = y * self.stride;
        &self.bytes[start + columns.start * 4..start + columns.end * 4]
    }
}

/// Whether two rows look the same. The fourth byte of a pixel means nothing.
fn alike(a: &[u8], b: &[u8]) -> bool {
    if a == b {
        return true;
    }
    let (a, b) = (a.as_chunks::<4>().0, b.as_chunks::<4>().0);
    a.iter().zip(b).all(|(a, b)| a[..3] == b[..3])
}

/// One part of a picture, ready to go out.
pub struct Part {
    pub number: u32,
    pub picture: u32,
    /// The last one of its picture.
    pub last: bool,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    /// It looks like the picture before.
    Nothing,
    /// The next parts are those of this picture.
    Begun,
    /// Not now. Offer the picture of that moment; nothing is lost.
    Later(Instant),
}

#[derive(Clone, Copy)]
enum What {
    Copy(i16),
    Pixels,
}

/// Knows what the view has, and makes parts of what is different.
pub struct Coder {
    size: Option<Size>,
    /// What the view has when all parts are there. Rows without a gap.
    there: Vec<u8>,
    /// The tiles of this picture, and how many of them are out.
    tiles: Vec<(usize, What)>,
    out: usize,
    /// Parts of this picture that are out.
    parts: u16,
    part: u32,
    picture: u32,
    resized: Option<Instant>,
    /// A picture was not taken, so what changed in it is not known.
    missed: bool,
    /// Dear tiles go at half size.
    softens: bool,
    /// For each tile that the view has at half size, since when.
    soft: Vec<Option<Instant>>,
    /// How many bytes each tile needed the last time.
    costs: Vec<u16>,
    /// When this picture was taken.
    taken: Option<Instant>,
    table: CompressTable,
    raw: Vec<u8>,
    half: Vec<u8>,
}

impl Default for Coder {
    fn default() -> Self {
        Self::new()
    }
}

impl Coder {
    pub fn new() -> Self {
        Self {
            size: None,
            there: Vec::new(),
            tiles: Vec::new(),
            out: 0,
            parts: 0,
            part: 0,
            picture: 0,
            resized: None,
            missed: false,
            softens: false,
            soft: Vec::new(),
            costs: Vec::new(),
            taken: None,
            table: CompressTable::small(),
            raw: Vec::with_capacity(RAW),
            half: Vec::new(),
        }
    }

    /// Whether the way is slow, for all parts from now on.
    pub fn soften(&mut self, is: bool) {
        self.softens = is;
    }

    /// So many bytes the picture that begins now would need without loss, as far as that is known.
    pub fn expects(&self) -> usize {
        let pixels = self
            .tiles
            .iter()
            .filter(|(_, what)| matches!(what, What::Pixels));
        pixels
            .map(|(index, _)| usize::from(self.costs[*index]))
            .sum()
    }

    /// When the next tile that is at half size may come again as it is. `None` if the view has everything without loss.
    pub fn sharpens_at(&self) -> Option<Instant> {
        self.soft.iter().flatten().min().map(|since| *since + QUIET)
    }

    /// One part that makes sharp what waited longest, and is a picture of its own. The rest waits, so that anything new has
    /// its turn in between.
    pub fn sharpen(&mut self, now: Instant, room: usize) -> Option<Part> {
        if !self.tiles.is_empty() {
            return None;
        }
        let soft = self.soft.iter().enumerate();
        let mut soft: Vec<_> = soft
            .filter_map(|(index, since)| Some(((*since)?, index)))
            .filter(|(since, _)| *since + QUIET <= now)
            .collect();
        if soft.is_empty() {
            return None;
        }
        soft.sort_unstable();
        self.tiles
            .extend(soft.iter().map(|(_, index)| (*index, What::Pixels)));
        self.picture = self.picture.wrapping_add(1);
        let softens = std::mem::take(&mut self.softens);
        let part = self.part(room);
        self.softens = softens;
        part.map(|mut part| {
            part.last = true;
            part.bytes[8..10].copy_from_slice(&1u16.to_be_bytes());
            (self.out, self.parts) = (0, 0);
            self.tiles.clear();
            part
        })
    }

    /// No picture is half way out, so a new one can be offered.
    pub fn is_free(&self) -> bool {
        self.parts == 0
    }

    /// Takes the state of the screen. `changed` is where it may be different from the one offered before. If nothing of
    /// that one has gone out, the new one takes its place.
    ///
    /// What goes out comes from our own copy. Only a tile that scrolled is read twice, to compare and to keep it: if somebody
    /// writes into the frame in between, the view has it wrong until it changes again, and so has what is copied from it.
    /// Nothing worse.
    pub fn offer(&mut self, now: Instant, frame: Frame<'_>, changed: &[Rect]) -> Offer {
        if !self.is_free() {
            self.missed = true;
            return Offer::Later(now);
        }
        let new_size = self.size != Some(frame.size);
        if new_size {
            if let Some(next) = self.resized.map(|last| last + RESIZE_PAUSE)
                && now < next
            {
                self.missed = true;
                return Offer::Later(next);
            }
            self.resized = Some(now);
            self.size = Some(frame.size);
            // The old one goes first, so that there are never two.
            self.there = Vec::new();
            self.there = vec![0; frame.size.pixels() * 4];
            self.soft = vec![None; frame.size.tiles()];
            self.costs = vec![0; frame.size.tiles()];
        }
        let size = frame.size;
        let waits = !self.tiles.is_empty();
        let mut marked = vec![new_size; size.tiles()];
        for (index, _) in self.tiles.drain(..) {
            if let Some(mark) = marked.get_mut(index) {
                *mark = true;
            }
        }
        let forced = marked.clone();
        let everywhere = [size.whole()];
        let changed = if std::mem::take(&mut self.missed) {
            &everywhere
        } else {
            changed
        };
        for rect in changed {
            let (columns, rows) = (rect.columns(), rect.rows());
            let end = columns.end.min(size.width.into());
            for y in rows.start / TILE..rows.end.min(size.height.into()).div_ceil(TILE) {
                for x in columns.start / TILE..end.div_ceil(TILE) {
                    marked[y * size.across() + x] = true;
                }
            }
        }
        let looked: Vec<_> = (0..size.tiles())
            .filter(|index| marked[*index] && !forced[*index])
            .collect();
        for (index, same) in looked.iter().zip(self.like(&frame, &looked, 0)) {
            marked[*index] = !same;
        }
        let different: Vec<_> = (0..size.tiles()).filter(|index| marked[*index]).collect();
        if different.is_empty() {
            return Offer::Nothing;
        }
        // What waited is not at the view, so nothing can be copied from it.
        let moved = if new_size || waits || different.len() < WORTH_A_SEARCH {
            vec![None; size.tiles()]
        } else {
            self.moved(&frame, &different)
        };
        self.taken = Some(now);
        let soft = if moved.iter().all(Option::is_none) {
            Vec::new()
        } else {
            self.soft.clone()
        };
        for index in different {
            let by = moved[index];
            if let Some(by) = by {
                // What is copied is as sharp as what it is copied from: one tile, or parts of two.
                let tile = size.tile(index);
                let top = (i32::from(tile.y) + i32::from(by)) as usize;
                let rows = [top, top + usize::from(tile.height) - 1];
                let from = rows.map(|y| soft[y / TILE * size.across() + index % size.across()]);
                self.soft[index] = from.into_iter().flatten().min();
            }
            let what = by.map_or(What::Pixels, What::Copy);
            self.tiles.push((index, what));
        }
        let width = usize::from(size.width);
        let beside = |a: &(usize, What), b: &(usize, What)| {
            b.0 == a.0 + 1 && !b.0.is_multiple_of(size.across())
        };
        for tiles in self.tiles.chunk_by(beside) {
            let (first, last) = (size.tile(tiles[0].0), size.tile(tiles[tiles.len() - 1].0));
            let columns = first.columns().start..last.columns().end;
            for y in first.rows() {
                let start = (y * width + columns.start) * 4;
                let row = frame.row(columns.clone(), y);
                self.there[start..start + row.len()].copy_from_slice(row);
            }
        }
        if !waits {
            self.picture = self.picture.wrapping_add(1);
        }
        Offer::Begun
    }

    /// The dots that the view has.
    fn there(&self, columns: Range<usize>, y: usize) -> &[u8] {
        let start = y * self.size.map_or(0, |size| size.width.into());
        &self.there[(start + columns.start) * 4..(start + columns.end) * 4]
    }

    /// Which of the tiles look like what the view has `by` rows further down. They come in the order of their numbers.
    fn like(&self, frame: &Frame<'_>, tiles: &[usize], by: i16) -> Vec<bool> {
        let (size, height) = (frame.size, usize::from(frame.size.height));
        let mut like = vec![true; tiles.len()];
        let mut rest = &mut like[..];
        for tiles in tiles.chunk_by(|a, b| a / size.across() == b / size.across()) {
            let (like, others) = rest.split_at_mut(tiles.len());
            rest = others;
            // Row by row through tiles that are side by side, as they lie in the memory: much faster than tile by tile.
            for y in size.tile(tiles[0]).rows() {
                let old = y.checked_add_signed(by.into()).filter(|old| *old < height);
                for (tile, like) in tiles.iter().zip(&mut *like).filter(|(_, like)| **like) {
                    let columns = size.tile(*tile).columns();
                    *like = old.is_some_and(|old| {
                        alike(frame.row(columns.clone(), y), self.there(columns, old))
                    });
                }
            }
        }
        like
    }

    /// For each tile how far down lies what it can be copied from. For some columns of tiles, it is the distance that most rows
    /// of pixels agree on. That is only a guess, so each tile is compared before it is copied.
    fn moved(&self, frame: &Frame<'_>, different: &[usize]) -> Vec<Option<i16>> {
        let size = frame.size;
        let across = size.across();
        let mut columns: Vec<Option<(usize, usize)>> = vec![None; across];
        for index in different {
            let (x, y) = (index % across, index / across);
            let (first, _) = columns[x].unwrap_or((y, y));
            columns[x] = Some((first, y));
        }
        let columns: Vec<_> = columns
            .iter()
            .enumerate()
            .filter_map(|(x, rows)| rows.map(|(first, last)| (x, first, last)))
            .filter(|(_, first, last)| last > first)
            .collect();
        let mut moved = vec![None; size.tiles()];
        let mut left = different.to_vec();
        for (x, first, last) in columns
            .iter()
            .step_by(columns.len().div_ceil(SEARCHED_COLUMNS).max(1))
        {
            // Most of what scrolls is wider than one column, and the search is the dear part.
            let here = |tiles: &[usize]| tiles.iter().filter(|index| *index % across == *x).count();
            if here(&left) * LEFT <= here(different) {
                continue;
            }
            let start = x * TILE;
            let columns = start..(start + TILE).min(size.width.into());
            let rows = first * TILE..((last + 1) * TILE).min(size.height.into());
            if let Some(by) = self.guess(frame, columns, rows) {
                for (index, like) in left.iter().zip(self.like(frame, &left, by)) {
                    moved[*index] = like.then_some(by);
                }
                left.retain(|index| moved[*index].is_none());
            }
        }
        moved
    }

    fn guess(&self, frame: &Frame<'_>, columns: Range<usize>, rows: Range<usize>) -> Option<i16> {
        /// Several rows look like this one, so it says nothing.
        const SEVERAL: usize = usize::MAX;
        #[cfg(test)]
        tests::SEARCHES.set(tests::SEARCHES.get() + 1);
        let places = (rows.len() * 4).next_power_of_two();
        let mut old_rows: Vec<Option<(u64, usize)>> = vec![None; places];
        for y in rows.clone() {
            let sum = sum(self.there(columns.clone(), y));
            let place = &mut old_rows[sum as usize % places];
            *place = match *place {
                Some((other, _)) if other == sum => Some((sum, SEVERAL)),
                _ => Some((sum, y)),
            };
        }
        // From one height upwards to one height downwards.
        let mut votes = vec![0u16; rows.len() * 2];
        for y in rows.clone() {
            let sum = sum(frame.row(columns.clone(), y));
            if let Some((other, old)) = old_rows[sum as usize % places]
                && other == sum
                && old != SEVERAL
                && old != y
            {
                votes[old + rows.len() - y] += 1;
            }
        }
        let (place, most) = votes.iter().enumerate().max_by_key(|(_, votes)| **votes)?;
        // At most 8192 rows each way.
        (*most >= ROWS_AGREE).then(|| (place as i32 - rows.len() as i32) as i16)
    }

    /// The next part of the picture, with at most `room` bytes, but never less than [`SMALLEST_ROOM`]. `None` if all of it
    /// is out.
    pub fn part(&mut self, room: usize) -> Option<Part> {
        let size = self.size?;
        if self.tiles.is_empty() {
            return None;
        }
        let room = room.clamp(SMALLEST_ROOM, LARGEST_PART);
        self.part = self.part.wrapping_add(1);
        let (number, picture) = (self.part, self.picture);
        let mut bytes = Vec::with_capacity(SMALLEST_ROOM);
        bytes.extend(number.to_be_bytes());
        bytes.extend(picture.to_be_bytes());
        bytes.extend([0; 2]);
        let first = [size.width, size.height, size.scale];
        for number in if self.is_free() { first } else { [0; 3] } {
            bytes.extend(number.to_be_bytes());
        }
        while let Some((index, what)) = self.tiles.get(self.out).copied() {
            let before = (bytes.len(), self.soft[index]);
            self.write(&mut bytes, size, index, what);
            if bytes.len() > room {
                bytes.truncate(before.0);
                self.soft[index] = before.1;
                break;
            }
            self.out += 1;
        }
        // Each part has a tile, and there are at most 16384 of them.
        self.parts += 1;
        let last = self.out == self.tiles.len();
        if last {
            bytes[8..10].copy_from_slice(&self.parts.to_be_bytes());
            self.tiles.clear();
            self.out = 0;
            self.parts = 0;
        }
        Some(Part {
            number,
            picture,
            last,
            bytes,
        })
    }

    fn write(&mut self, bytes: &mut Vec<u8>, size: Size, index: usize, what: What) {
        let mut start = |kind: u16| bytes.extend((kind << 14 | index as u16).to_be_bytes());
        if let What::Copy(by) = what {
            start(COPY);
            bytes.extend(by.to_be_bytes());
            return;
        }
        let tile = size.tile(index);
        let width = usize::from(size.width);
        let row = |y: usize| {
            let start = (y * width + usize::from(tile.x)) * 4;
            &self.there[start..start + usize::from(tile.width) * 4]
        };
        let first = &row(tile.y.into())[..3];
        if tile.rows().all(|y| {
            row(y)
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel[..3] == *first)
        }) {
            start(SAME);
            bytes.extend(first);
            (self.costs[index], self.soft[index]) = (0, None);
            return;
        }
        start(LZ4);
        self.raw.clear();
        for y in tile.rows() {
            for pixel in row(y).as_chunks::<4>().0 {
                self.raw.extend_from_slice(&pixel[..3]);
            }
        }
        let head = bytes.len();
        let written = compress(&self.raw, bytes, &mut self.table);
        // At most 13 KB.
        self.costs[index] = written as u16;
        self.soft[index] = self.taken.filter(|_| self.softens && written > DEAR);
        if self.soft[index].is_some() {
            bytes.truncate(head - 2);
            bytes.extend((HALF << 14 | index as u16).to_be_bytes());
            halve(&self.raw, tile, &mut self.half);
            compress(&self.half, bytes, &mut self.table);
        }
    }
}

/// Its length, and then the block. Gives the length.
fn compress(raw: &[u8], bytes: &mut Vec<u8>, table: &mut CompressTable) -> usize {
    let start = bytes.len() + 2;
    bytes.resize(start + get_maximum_output_size(raw.len()), 0);
    let written = compress_into_with_table(raw, &mut bytes[start..], table)
        .expect("there is room for the worst case");
    bytes.truncate(start + written);
    bytes[start - 2..start].copy_from_slice(&(written as u16).to_be_bytes());
    written
}

/// The sides of a tile at half size.
fn half(tile: Rect) -> (usize, usize) {
    let (width, height) = (usize::from(tile.width), usize::from(tile.height));
    (width.div_ceil(2), height.div_ceil(2))
}

/// The middle of each 2 x 2 pixels. At an odd edge the last ones count twice.
fn halve(raw: &[u8], tile: Rect, to: &mut Vec<u8>) {
    let (width, height) = (usize::from(tile.width), usize::from(tile.height));
    let (across, down) = half(tile);
    to.clear();
    for y in 0..down {
        let rows = [y * 2, (y * 2 + 1).min(height - 1)];
        for x in 0..across {
            let columns = [x * 2, (x * 2 + 1).min(width - 1)];
            for colour in 0..3 {
                let of = |y: usize, x: usize| u32::from(raw[(y * width + x) * 3 + colour]);
                let sum = rows.map(|y| columns.map(|x| of(y, x)).iter().sum::<u32>());
                to.push(((sum[0] + sum[1] + 2) / 4) as u8);
            }
        }
    }
}

/// Back to its size, without steps: each pixel is a mix of the four that are nearest.
fn enlarge(small: &[u8], tile: Rect, raw: &mut [u8]) {
    let (across, down) = half(tile);
    let two = |at: usize, end: usize| {
        let near = at / 2;
        let far = if at % 2 == 0 {
            near.saturating_sub(1)
        } else {
            (near + 1).min(end - 1)
        };
        (near, far)
    };
    for (y, row) in raw
        .chunks_exact_mut(usize::from(tile.width) * 3)
        .enumerate()
    {
        let (near, far) = two(y, down);
        for (x, pixel) in row.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            let (left, right) = two(x, across);
            for (colour, to) in pixel.iter_mut().enumerate() {
                let of = |y: usize, x: usize| u32::from(small[(y * across + x) * 3 + colour]);
                let sum =
                    9 * of(near, left) + 3 * (of(near, right) + of(far, left)) + of(far, right);
                *to = ((sum + 8) / 16) as u8;
            }
        }
    }
}

/// A number that is the same for rows that look the same, and else nearly always another one.
fn sum(row: &[u8]) -> u64 {
    let mut sum = 0u64;
    let mut add = |pixels: u64| {
        sum = (sum ^ (pixels & 0x00ff_ffff_00ff_ffff)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        sum ^= sum >> 32;
    };
    // Eight bytes at once: a copy of an unknown length for each would take longer than the sum.
    let (pairs, last) = row.as_chunks::<8>();
    for pair in pairs {
        add(u64::from_le_bytes(*pair));
    }
    if let Some(pixel) = last.first_chunk::<4>() {
        add(u32::from_le_bytes(*pixel).into());
    }
    sum
}

/// What came breaks a rule, and the session has to end. The word is for the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bad(pub &'static str);

/// What the view shows. Each pixel is `0x00RRGGBB`.
pub struct Picture {
    pub width: u16,
    pub height: u16,
    /// In 120ths: 120 is 100 %.
    pub scale: u16,
    pub pixels: Vec<u32>,
}

/// One picture or two are complete.
#[derive(Debug, PartialEq, Eq)]
pub struct Drawn {
    /// The newest one. Those before it are done, too.
    pub picture: u32,
    pub resized: bool,
    pub changed: Vec<Rect>,
}

/// The parts of a picture that is not complete.
#[derive(Default)]
struct Waiting {
    parts: BTreeMap<u32, Vec<u8>>,
    bytes: usize,
    /// From the first part.
    size: Option<Size>,
    /// How many there are, from the last part.
    count: Option<u16>,
}

impl Waiting {
    /// Without the first part nobody knows how large the picture will be. The way holds back at 1 MB, so far less than this
    /// can overtake it.
    const BEFORE_THE_FIRST: usize = 32 * 1024 * 1024;
    /// What the list needs for a part, beside its bytes.
    const LIST: usize = 64;

    fn most(&self) -> usize {
        let Some(size) = self.size else {
            return Self::BEFORE_THE_FIRST;
        };
        // Nobody needs more parts than tiles.
        let tile = 4 + get_maximum_output_size(RAW);
        size.tiles() * (HEADER + tile + Self::LIST)
    }

    fn is_complete(&self) -> bool {
        self.size.is_some()
            && self
                .count
                .is_some_and(|count| self.parts.len() >= count.into())
    }
}

enum Tile<'a> {
    Copy(i16),
    Same([u8; 3]),
    Lz4(&'a [u8]),
    Half(&'a [u8]),
}

/// The next `N` bytes.
fn read<const N: usize>(from: &mut &[u8]) -> Result<[u8; N], Bad> {
    let (start, rest) = from.split_first_chunk().ok_or(Bad("cut off"))?;
    *from = rest;
    Ok(*start)
}

fn read_tile<'a>(from: &mut &'a [u8]) -> Result<(usize, Tile<'a>), Bad> {
    let head = u16::from_be_bytes(read(from)?);
    let tile = match head >> 14 {
        COPY => Tile::Copy(i16::from_be_bytes(read(from)?)),
        SAME => Tile::Same(read(from)?),
        kind => {
            let length = u16::from_be_bytes(read(from)?);
            let (block, rest) = from.split_at_checked(length.into()).ok_or(Bad("cut off"))?;
            *from = rest;
            if kind == HALF {
                Tile::Half(block)
            } else {
                Tile::Lz4(block)
            }
        }
    };
    Ok((usize::from(head & 0x3fff), tile))
}

/// The number of a part, for the answer that it is there, and that of its picture.
pub fn part_numbers(part: &[u8]) -> Option<(u32, u32)> {
    let mut rest = part;
    let mut number = || read(&mut rest).ok().map(u32::from_be_bytes);
    Some((number()?, number()?))
}

/// Puts the parts together. It trusts nothing in them: whatever comes, it neither panics nor takes more memory than the
/// picture itself, the parts of two pictures, and while it draws once more what is copied.
pub struct Decoder {
    shown: Option<Picture>,
    /// The numbers of the next picture, and of its first part.
    picture: u32,
    part: u32,
    /// The parts of that picture, and of the one after it. More are never under way.
    waiting: [Waiting; 2],
    /// The last four changes of size, the oldest one first.
    resizes: [Option<Instant>; 4],
    bad: Option<Bad>,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    pub fn new() -> Self {
        Self {
            shown: None,
            picture: 1,
            part: 1,
            waiting: Default::default(),
            resizes: [None; 4],
            bad: None,
        }
    }

    /// The last complete picture. After an error there is none: it can be half drawn.
    pub fn picture(&self) -> Option<&Picture> {
        self.shown.as_ref()
    }

    /// Takes a part, in any order. Says so if a picture is complete with it. After an error it takes nothing more.
    pub fn take(&mut self, now: Instant, part: Vec<u8>) -> Result<Option<Drawn>, Bad> {
        if let Some(bad) = self.bad {
            return Err(bad);
        }
        let done = self.try_take(now, part);
        if let Err(bad) = done {
            self.bad = Some(bad);
            self.waiting = Default::default();
            self.shown = None;
        }
        done
    }

    fn try_take(&mut self, now: Instant, part: Vec<u8>) -> Result<Option<Drawn>, Bad> {
        if part.len() > LARGEST_PART {
            return Err(Bad("part too long"));
        }
        let mut rest = &part[..];
        let number = u32::from_be_bytes(read(&mut rest)?);
        let picture = u32::from_be_bytes(read(&mut rest)?);
        let count = u16::from_be_bytes(read(&mut rest)?);
        let width = u16::from_be_bytes(read(&mut rest)?);
        let height = u16::from_be_bytes(read(&mut rest)?);
        let scale = u16::from_be_bytes(read(&mut rest)?);
        if rest.is_empty() {
            return Err(Bad("part without a tile"));
        }
        let ahead = picture.wrapping_sub(self.picture) as usize;
        let waiting = self
            .waiting
            .get_mut(ahead)
            .ok_or(Bad("picture out of turn"))?;
        if (width, height, scale) != (0, 0, 0) {
            let size = Size::new(width, height, scale).ok_or(Bad("size"))?;
            if waiting.size.replace(size).is_some() {
                return Err(Bad("two first parts"));
            }
        }
        if count != 0 && waiting.count.replace(count).is_some() {
            return Err(Bad("two last parts"));
        }
        waiting.bytes += part.len() + Waiting::LIST;
        if waiting.bytes > waiting.most() {
            return Err(Bad("more than the picture"));
        }
        if waiting.parts.insert(number, part).is_some() {
            return Err(Bad("part came twice"));
        }
        let mut drawn: Option<Drawn> = None;
        while self.waiting[0].is_complete() {
            let complete = std::mem::take(&mut self.waiting[0]);
            self.waiting.swap(0, 1);
            let new = self.draw(now, complete)?;
            drawn = Some(match drawn {
                Some(mut before) if !new.resized => {
                    before.picture = new.picture;
                    before.changed.extend(new.changed);
                    before
                }
                _ => new,
            });
        }
        Ok(drawn)
    }

    fn draw(&mut self, now: Instant, complete: Waiting) -> Result<Drawn, Bad> {
        let (Some(size), Some(count)) = (complete.size, complete.count) else {
            return Err(Bad("not complete"));
        };
        // There are as many as there should be, and none came twice. So if each is one of these, none is missing.
        let end = self.part.checked_add(count.into()).ok_or(Bad("numbers"))?;
        let numbers = self.part..end;
        if complete.parts.keys().any(|n| !numbers.contains(n)) {
            return Err(Bad("numbers"));
        }
        let before = self
            .shown
            .as_ref()
            .filter(|p| (p.width, p.height, p.scale) == (size.width, size.height, size.scale));
        let resized = before.is_none();
        let width = usize::from(size.width);

        // Everything is looked at before anything is drawn. Copies are taken aside, as another tile may go there.
        let mut has = vec![false; size.tiles()];
        let mut copies = Vec::new();
        for part in complete.parts.values() {
            let mut rest = &part[HEADER..];
            while !rest.is_empty() {
                let (index, tile) = read_tile(&mut rest)?;
                let has = has.get_mut(index).ok_or(Bad("tile outside"))?;
                if std::mem::replace(has, true) {
                    return Err(Bad("tile came twice"));
                }
                if let Tile::Copy(by) = tile {
                    let picture = before.ok_or(Bad("copy from nothing"))?;
                    let tile = size.tile(index);
                    let top = i32::from(tile.y) + i32::from(by);
                    if top < 0 || top + i32::from(tile.height) > i32::from(size.height) {
                        return Err(Bad("copy from outside"));
                    }
                    copies.push((picture, top as usize, tile));
                }
            }
        }
        // All of it at once: a list that grows takes more than it needs.
        let mut copied = Vec::with_capacity(copies.iter().map(|(.., tile)| tile.pixels()).sum());
        for (picture, top, tile) in copies {
            for y in top..top + usize::from(tile.height) {
                let start = y * width + usize::from(tile.x);
                let row = &picture.pixels[start..start + usize::from(tile.width)];
                copied.extend_from_slice(row);
            }
        }
        if resized {
            if has.contains(&false) {
                return Err(Bad("a new size without all tiles"));
            }
            if self.shown.is_some() {
                if self.resizes[0].is_some_and(|then| now < then + RESIZES_WITHIN) {
                    return Err(Bad("size changes too often"));
                }
                self.resizes.rotate_left(1);
                self.resizes[3] = Some(now);
            }
            // The old one goes first, so that there are never two.
            self.shown = None;
        }
        let picture = self.shown.get_or_insert_with(|| Picture {
            width: size.width,
            height: size.height,
            scale: size.scale,
            pixels: vec![0; size.pixels()],
        });

        let mut copied = &copied[..];
        let (mut raw, mut small) = ([0; RAW], [0; RAW / 4]);
        for part in complete.parts.values() {
            let mut rest = &part[HEADER..];
            while !rest.is_empty() {
                let (index, what) = read_tile(&mut rest)?;
                let tile = size.tile(index);
                let mut raw_rows = match what {
                    Tile::Lz4(block) => {
                        let raw = &mut raw[..tile.pixels() * 3];
                        match decompress_into(block, raw) {
                            Ok(length) if length == raw.len() => {}
                            _ => return Err(Bad("LZ4")),
                        }
                        raw.chunks_exact(usize::from(tile.width) * 3)
                    }
                    Tile::Half(block) => {
                        let (across, down) = half(tile);
                        let small = &mut small[..across * down * 3];
                        match decompress_into(block, small) {
                            Ok(length) if length == small.len() => {}
                            _ => return Err(Bad("LZ4")),
                        }
                        let raw = &mut raw[..tile.pixels() * 3];
                        enlarge(small, tile, raw);
                        raw.chunks_exact(usize::from(tile.width) * 3)
                    }
                    _ => [].chunks_exact(1),
                };
                for y in tile.rows() {
                    let start = y * width + usize::from(tile.x);
                    let row = &mut picture.pixels[start..start + usize::from(tile.width)];
                    match what {
                        Tile::Copy(_) => {
                            let (from, rest) = copied.split_at(row.len());
                            row.copy_from_slice(from);
                            copied = rest;
                        }
                        Tile::Same([b, g, r]) => row.fill(u32::from_be_bytes([0, r, g, b])),
                        Tile::Lz4(_) | Tile::Half(_) => {
                            let from = raw_rows.next().unwrap_or_default();
                            for (pixel, from) in row.iter_mut().zip(from.as_chunks::<3>().0) {
                                *pixel = u32::from_be_bytes([0, from[2], from[1], from[0]]);
                            }
                        }
                    }
                }
            }
        }
        let number = self.picture;
        self.picture = self.picture.wrapping_add(1);
        self.part = end;
        let changed = if resized {
            vec![size.whole()]
        } else {
            changed(size, &has)
        };
        Ok(Drawn {
            picture: number,
            resized,
            changed,
        })
    }
}

/// Tiles side by side are one rectangle.
fn changed(size: Size, has: &[bool]) -> Vec<Rect> {
    let mut changed: Vec<Rect> = Vec::new();
    for (index, _) in has.iter().enumerate().filter(|(_, has)| **has) {
        let tile = size.tile(index);
        match changed.last_mut() {
            Some(last) if last.y == tile.y && last.x + last.width == tile.x => {
                last.width += tile.width;
            }
            _ => changed.push(tile),
        }
    }
    changed
}

#[cfg(test)]
mod tests;
