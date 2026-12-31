// SPDX-License-Identifier: GPL-3.0-only

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use super::*;

/// Counts what the thread of a test holds, and the most it ever held.
struct Counting;

thread_local! {
    static HELD: Cell<(isize, isize)> = const { Cell::new((0, 0)) };
}

fn count(by: isize) {
    let _ = HELD.try_with(|held| {
        let (now, most) = held.get();
        held.set((now + by, most.max(now + by)));
    });
}

// SAFETY: the system does all of it, and counting takes no memory.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size() as isize);
        // SAFETY: handed on as it came.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        count(-(layout.size() as isize));
        // SAFETY: handed on as it came.
        unsafe { System.dealloc(at, layout) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// The most that this thread held during `work`, beyond what it held before.
fn most_memory(work: impl FnOnce()) -> usize {
    let (before, _) = HELD.get();
    HELD.set((before, before));
    work();
    (HELD.get().1 - before) as usize
}

struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, end: usize) -> usize {
        (self.next() % end as u64) as usize
    }
}

/// A screen with a gap after each row, and nonsense wherever nothing means anything.
#[derive(Clone)]
struct Screen {
    width: usize,
    height: usize,
    bytes: Vec<u8>,
}

impl Screen {
    const GAP: usize = 12;

    fn new(width: usize, height: usize, colour: impl Fn(usize, usize) -> u32) -> Self {
        let mut dice = Dice(99);
        let mut bytes = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let [b, g, r, _] = colour(x, y).to_le_bytes();
                bytes.extend([b, g, r, dice.next() as u8]);
            }
            bytes.extend([dice.next() as u8; Self::GAP]);
        }
        Self {
            width,
            height,
            bytes,
        }
    }

    fn stride(&self) -> usize {
        self.width * 4 + Self::GAP
    }

    fn frame(&self) -> Frame<'_> {
        let (width, height) = (self.width as u16, self.height as u16);
        Frame::new(width, height, 120, self.stride(), &self.bytes).expect("a good frame")
    }

    fn whole(&self) -> [Rect; 1] {
        [self.frame().size.whole()]
    }

    fn pixels(&self) -> Vec<u32> {
        let rows = self.bytes.chunks(self.stride());
        rows.flat_map(|row| row[..self.width * 4].chunks(4))
            .map(|p| u32::from_le_bytes([p[0], p[1], p[2], 0]))
            .collect()
    }

    fn set(&mut self, x: usize, y: usize, colour: u32) {
        let start = y * self.stride() + x * 4;
        self.bytes[start..start + 3].copy_from_slice(&colour.to_le_bytes()[..3]);
    }

    /// The rows of an area move, and `colour` fills what becomes free.
    fn scroll(&mut self, area: Rect, by: isize, colour: impl Fn(usize, usize) -> u32) {
        let old = self.pixels();
        for y in area.rows() {
            for x in area.columns() {
                let from = y as isize + by;
                let inside = from >= area.y as isize && area.rows().contains(&(from as usize));
                let new = if inside {
                    old[from as usize * self.width + x]
                } else {
                    colour(x, y)
                };
                self.set(x, y, new);
            }
        }
    }
}

fn lines(x: usize, _: usize) -> u32 {
    if x % 2 == 0 { 0xff_ffff } else { 0 }
}

/// Letters made of dice, in lines with a gap between them.
fn text(x: usize, y: usize) -> u32 {
    let (letter, line) = (x / 8, y / 18);
    let dot = Dice((letter as u64 + 1) * 7919 + (line as u64 + 1) * 104_729).next();
    let dark = y % 18 < 14 && (dot >> ((x % 8 + (y % 18) * 8) % 64)) & 1 == 1;
    if dark { 0x20_3040 } else { 0xff_fff0 }
}

fn photo(x: usize, y: usize) -> u32 {
    let grain = Dice((x * 31 + y * 1009 + 1) as u64).next() as u32 & 0x07_0707;
    let (r, g, b) = (
        (x / 4) as u32 & 0xff,
        (y / 3) as u32 & 0xff,
        (x + y) as u32 & 0xff,
    );
    (r << 16 | g << 8 | b) ^ grain
}

fn noise(x: usize, y: usize) -> u32 {
    let mut dice = Dice((x * 8191 + y * 131_071 + 1) as u64);
    dice.next();
    dice.next() as u32 & 0xff_ffff
}

fn plain(_: usize, _: usize) -> u32 {
    0x33_6699
}

struct Both {
    coder: Coder,
    decoder: Decoder,
    now: Instant,
    dice: Dice,
}

impl Both {
    fn new() -> Self {
        Self {
            coder: Coder::new(),
            decoder: Decoder::new(),
            now: Instant::now(),
            dice: Dice(7),
        }
    }

    fn parts(&mut self, room: usize) -> Vec<Part> {
        std::iter::from_fn(|| self.coder.part(room)).collect()
    }

    /// Takes the parts in another order than they were made.
    fn arrive(&mut self, mut parts: Vec<Part>) -> Drawn {
        for i in (1..parts.len()).rev() {
            parts.swap(i, self.dice.below(i + 1));
        }
        let mut drawn = None;
        for part in parts {
            assert_eq!(part_numbers(&part.bytes), Some((part.number, part.picture)));
            assert_eq!(drawn, None, "all parts are needed");
            drawn = self.decoder.take(self.now, part.bytes).expect("good parts");
        }
        drawn.expect("a picture")
    }

    /// Sends the screen, compares it, and gives the number of bytes.
    fn show(&mut self, screen: &Screen, changed: &[Rect], room: usize) -> usize {
        let offer = self.coder.offer(self.now, screen.frame(), changed);
        assert_eq!(offer, Offer::Begun);
        let parts = self.parts(room);
        assert!(self.coder.is_free());
        for part in &parts {
            assert!(part.bytes.len() <= room.max(SMALLEST_ROOM));
        }
        let bytes = parts.iter().map(|part| part.bytes.len()).sum();
        self.arrive(parts);
        self.same(screen);
        bytes
    }

    fn same(&self, screen: &Screen) {
        let picture = self.decoder.picture().expect("a picture");
        assert_eq!(usize::from(picture.width), screen.width);
        assert_eq!(usize::from(picture.height), screen.height);
        assert!(picture.pixels == screen.pixels(), "another picture");
        // Both ends have to mean the same when something is copied.
        let kept = self.coder.there.as_chunks::<4>().0.iter();
        let kept: Vec<u32> = kept
            .map(|p| u32::from_le_bytes([p[0], p[1], p[2], 0]))
            .collect();
        assert!(kept == screen.pixels(), "the coder kept another picture");
    }
}

#[test]
fn every_picture_comes_back_exactly() {
    let sizes = [
        (1, 1),
        (3, 200),
        (64, 64),
        (65, 63),
        (129, 128),
        (8192, 3),
        (2, 8192),
        (640, 400),
        (1366, 768),
    ];
    for (width, height) in sizes {
        for colour in [lines, text, photo, noise, plain] {
            for room in [0, 50_000, usize::MAX] {
                if width == 1366 && room != 50_000 {
                    continue; // these take long, and find nothing that the others do not
                }
                let mut both = Both::new();
                let screen = Screen::new(width, height, colour);
                both.show(&screen, &[], room);
                // A second one over it, and only a corner of a third.
                let next = Screen::new(width, height, |x, y| photo(x + 5, y + 9));
                both.show(&next, &next.whole(), room);
                let mut last = next.clone();
                last.set(width - 1, height - 1, 0x12_3456);
                let (x, y) = (width as u16 - 1, height as u16 - 1);
                let corner = Rect {
                    x,
                    y,
                    width: 1,
                    height: 1,
                };
                assert!(both.show(&last, &[corner], room) < SMALLEST_ROOM);
            }
        }
    }
}

#[test]
fn only_what_changed_is_drawn_again() {
    let mut both = Both::new();
    let mut screen = Screen::new(300, 200, text);
    both.show(&screen, &[], 0);
    for (x, y) in [(0, 0), (70, 70), (130, 70), (299, 70)] {
        screen.set(x, y, 0xff);
    }
    assert_eq!(
        both.coder.offer(both.now, screen.frame(), &screen.whole()),
        Offer::Begun
    );
    let parts = both.parts(0);
    let drawn = both.arrive(parts);
    let rect = |x, y, width| Rect {
        x,
        y,
        width,
        height: 64,
    };
    // Side by side is one, but the end of a row and the start of the next one are two.
    let changed = vec![rect(0, 0, 64), rect(64, 64, 128), rect(256, 64, 44)];
    let resized = false;
    assert_eq!(
        drawn,
        Drawn {
            picture: 2,
            resized,
            changed
        }
    );
}

#[test]
fn what_scrolled_is_copied() {
    let mut both = Both::new();
    let mut screen = Screen::new(1280, 800, text);
    let first = both.show(&screen, &[], 0);
    let left = Rect {
        x: 10,
        y: 70,
        width: 600,
        height: 700,
    };
    let right = Rect {
        x: 640,
        y: 0,
        width: 640,
        height: 800,
    };
    for step in 1..6 {
        // Both at once: one down, one up.
        screen.scroll(left, 37, |x, y| text(x, y + 1000 * step));
        screen.scroll(right, -90, |x, y| text(x, y + 2000 * step));
        let bytes = both.show(&screen, &[left, right], 0);
        assert!(bytes * 2 < first, "{bytes} of {first} bytes");
    }
}

/// What scrolled: an area, and how far down lies what is there now.
type Scroll = (Rect, isize);

fn area(x: u16, y: u16, width: u16, height: u16) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

/// Every tile that is now what stood `by` rows further down, and was something else before. Dot for dot, without any search.
fn could_be_copied(before: &Screen, now: &Screen, by: isize) -> Vec<usize> {
    let (old, new, size) = (before.pixels(), now.pixels(), now.frame().size);
    let is = |tile: Rect, by: isize| {
        tile.rows().all(|y| {
            let from = y as isize + by;
            (0..now.height as isize).contains(&from)
                && tile
                    .columns()
                    .all(|x| new[y * now.width + x] == old[from as usize * now.width + x])
        })
    };
    let tiles = (0..size.tiles()).map(|index| (index, size.tile(index)));
    let tiles = tiles.filter(|(_, tile)| !is(*tile, 0) && is(*tile, by));
    tiles.map(|(index, _)| index).collect()
}

#[test]
fn all_that_scrolled_is_found_and_nothing_else_is_copied() {
    // Not a whole number of tiles.
    let (width, height) = (1001, 777);
    let (w, h) = (width as u16, height as u16);
    let whole = area(0, 0, w, h);
    let (left, right) = (area(0, 0, w / 2, h), area(w / 2, 0, w - w / 2, h));
    let part = area(203, 71, w - 400, h - 150);
    let mut scrolls: Vec<Vec<Scroll>> = [1, 37, 64, 101]
        .iter()
        .flat_map(|by| [*by, -by])
        .flat_map(|by| [vec![(whole, by)], vec![(part, by)]])
        .collect();
    scrolls.extend([
        vec![(whole, h as isize / 2)],
        vec![(whole, h as isize / -2)],
        vec![(left, 48), (right, -91)],
        vec![(left, -5), (right, 6)],
        // Only one column of the eight that are searched went another way.
        vec![(area(0, 0, w - 130, h), 33), (area(w - 130, 0, 130, h), 77)],
        vec![(area(0, 0, 130, h), 33), (area(130, 0, w - 130, h), 77)],
    ]);
    for scrolls in scrolls {
        let mut both = Both::new();
        let mut screen = Screen::new(width, height, text);
        both.show(&screen, &[], 0);
        // Twice, as the second time what was copied is what has to be found.
        for time in 1..3 {
            let before = screen.clone();
            for (area, by) in &scrolls {
                screen.scroll(*area, *by, |x, y| text(x, y + 1000 * time));
            }
            let changed: Vec<Rect> = scrolls.iter().map(|(area, _)| *area).collect();
            let offer = both.coder.offer(both.now, screen.frame(), &changed);
            assert_eq!(offer, Offer::Begun);
            let copied: Vec<usize> = (both.coder.tiles.iter())
                .filter(|(_, what)| matches!(what, What::Copy(_)))
                .map(|(index, _)| *index)
                .collect();
            for (_, by) in &scrolls {
                let could = could_be_copied(&before, &screen, *by);
                assert!(could.len() > 9, "{scrolls:?} shows nothing");
                for index in could {
                    assert!(copied.contains(&index), "{index} of {scrolls:?} went whole");
                }
            }
            let parts = both.parts(0);
            both.arrive(parts);
            both.same(&screen);
        }
    }
}

#[test]
fn nothing_is_copied_from_beyond_the_screen() {
    let mut both = Both::new();
    // The text ends in the lowest tiles. When it has gone up, they are as empty as the last row was.
    let mut screen = Screen::new(
        640,
        832,
        |x, y| if y < 800 { text(x, y) } else { plain(x, y) },
    );
    both.show(&screen, &[], 0);
    let whole = screen.whole();
    screen.scroll(whole[0], 37, plain);
    both.show(&screen, &whole, 0);
    // And down, with nothing but the first row again above it.
    let first = screen.pixels();
    screen.scroll(whole[0], -37, |x, _| first[x]);
    both.show(&screen, &whole, 0);
}

#[test]
fn what_cannot_be_copied_goes_whole_and_exactly() {
    type Look = fn(usize, usize, usize) -> u32;
    let looks: [(&str, Look); 5] = [
        ("to the left", |x, y, t| text(x + 21 * t, y)),
        ("to the right", |x, y, t| text(x + 9000 - 21 * t, y)),
        ("rows that repeat", |x, y, t| noise(x, (y + 3 * t) % 8)),
        ("one colour", |_, _, t| 0x10_1010 * (t as u32 + 1)),
        ("a film", |x, y, t| noise(x + 31 * t, y * 3 + t)),
    ];
    for (name, look) in looks {
        let mut both = Both::new();
        for t in 0..4 {
            let screen = Screen::new(650, 700, |x, y| look(x, y, t));
            let offer = both.coder.offer(both.now, screen.frame(), &screen.whole());
            assert_eq!(offer, Offer::Begun);
            let mut whats = both.coder.tiles.iter().map(|(_, what)| what);
            assert!(whats.all(|what| matches!(what, What::Pixels)), "{name}");
            let parts = both.parts(0);
            both.arrive(parts);
            both.same(&screen);
        }
    }
}

thread_local! {
    /// How many columns were searched. The search is the dear part, and nothing else shows it.
    pub static SEARCHES: Cell<usize> = const { Cell::new(0) };
}

#[test]
fn only_what_no_move_explains_is_searched() {
    type Look = fn(usize, usize, usize) -> u32;
    // No two rows are the same, so the search cannot fail.
    let looks: [(&str, Look, usize); 6] = [
        ("all of it", |x, y, t| noise(x, y + 48 * t), 1),
        (
            "two parts",
            |x, y, t| {
                noise(
                    x,
                    if x < 640 {
                        y + 48 * t
                    } else {
                        y + 9000 - 37 * t
                    },
                )
            },
            2,
        ),
        // Too much is left for one look: seven columns of the twenty are tried.
        ("a third of a page", |x, y, t| noise(x, y + 260 * t), 7),
        // Most of it is new, and that may have come from somewhere else.
        ("most of a page", |x, y, t| noise(x, y + 560 * t), 7),
        ("a film", |x, y, t| noise(x + 31 * t, y * 3 + t), 7),
        (
            "a letter",
            |x, y, t| if x < 20 * t && y < 18 { 0 } else { text(x, y) },
            0,
        ),
    ];
    for (name, look, most) in looks {
        let mut both = Both::new();
        for t in 0..3 {
            let screen = Screen::new(1280, 800, |x, y| look(x, y, t));
            SEARCHES.set(0);
            both.show(&screen, &screen.whole(), 0);
            let most = if t == 0 { 0 } else { most };
            assert_eq!(SEARCHES.get(), most, "{name}");
        }
    }
}

#[test]
fn every_dot_of_a_row_counts_for_its_sum_and_nothing_else() {
    for dots in 1..=64 {
        let row: Vec<u8> = (0..dots * 4).map(|i| i as u8).collect();
        for at in 0..row.len() {
            let mut other = row.clone();
            other[at] ^= 1;
            let means_something = at % 4 != 3;
            assert_eq!(sum(&row) != sum(&other), means_something, "{at} of {dots}");
        }
    }
}

impl Both {
    /// As [`Both::show`], on a slow way. It may look different.
    fn show_soft(&mut self, screen: &Screen, changed: &[Rect]) -> usize {
        self.coder.soften(true);
        let offer = self.coder.offer(self.now, screen.frame(), changed);
        assert_eq!(offer, Offer::Begun);
        let parts = self.parts(0);
        let bytes = parts.iter().map(|part| part.bytes.len()).sum();
        self.arrive(parts);
        bytes
    }

    /// The next picture that only makes something sharp.
    fn sharpen(&mut self) -> Option<Vec<Rect>> {
        let part = self.coder.sharpen(self.now, 0)?;
        assert!(part.last && part.bytes.len() <= SMALLEST_ROOM && self.coder.is_free());
        Some(self.arrive(vec![part]).changed)
    }
}

#[test]
fn on_a_slow_way_all_is_sharp_in_the_end() {
    for (width, height) in [(1, 1), (3, 200), (65, 63), (127, 129), (640, 400)] {
        for colour in [photo, noise] {
            let screen = Screen::new(width, height, colour);
            let mut both = Both::new();
            let exact = both.show(&screen, &[], 0);
            let mut both = Both::new();
            let soft = both.show_soft(&screen, &[]);
            if width == 640 {
                assert!(soft * 5 < exact * 2, "{soft} of {exact} bytes");
                assert!(
                    both.coder.expects() == 0 && both.sharpen().is_none(),
                    "too early"
                );
                assert!(both.decoder.picture().expect("one").pixels != screen.pixels());
            }
            both.now += QUIET;
            for _ in 0..200 {
                both.sharpen();
            }
            assert_eq!(both.coder.sharpens_at(), None);
            both.same(&screen);
        }
    }
}

#[test]
fn what_is_cheap_stays_sharp_on_a_slow_way() {
    let mut both = Both::new();
    let screen = Screen::new(
        640,
        400,
        |x, y| if y % 20 < 9 { lines(x / 3, y) } else { 0xff },
    );
    both.show_soft(&screen, &[]);
    both.same(&screen);
    assert_eq!(both.coder.sharpens_at(), None);
}

#[test]
fn what_is_copied_is_as_soft_as_before_and_gets_sharp() {
    let mut both = Both::new();
    // Below the middle it is dear. So some tiles are copied from a sharp one and a soft one.
    let mut screen = Screen::new(
        640,
        832,
        |x, y| if y < 384 { lines(x, y) } else { photo(x, y) },
    );
    both.show_soft(&screen, &[]);
    let whole = screen.whole();
    screen.scroll(whole[0], 37, |x, y| photo(x, y + 1000));
    both.now += QUIET;
    let bytes = both.show_soft(&screen, &whole);
    assert!(bytes < 60_000, "{bytes}: it was not copied");
    both.now += QUIET;
    while both.sharpen().is_some() {}
    both.same(&screen);
}

#[test]
fn what_waited_longest_gets_sharp_first() {
    let mut both = Both::new();
    let mut screen = Screen::new(640, 448, photo);
    both.show_soft(&screen, &[]);
    // The two uppermost rows change once more. So they are the last ones.
    let above = Rect {
        x: 0,
        y: 0,
        width: 640,
        height: 128,
    };
    screen.scroll(above, 128, noise);
    both.now += QUIET / 2;
    both.show_soft(&screen, &[above]);
    both.now += QUIET;
    let mut order = Vec::new();
    while let Some(changed) = both.sharpen() {
        order.push(changed.iter().any(|rect| rect.y < 128));
    }
    assert!(order.len() > 4 && order.is_sorted(), "{order:?}");
    both.same(&screen);
}

#[test]
fn half_a_tile_and_back_looks_alike() {
    for (width, height) in [(64, 64), (63, 17), (1, 2)] {
        let tile = Rect {
            x: 0,
            y: 0,
            width,
            height,
        };
        let colour = |n: usize| (n % usize::from(width) * 2 + n / usize::from(width)) as u8;
        let raw: Vec<u8> = (0..tile.pixels())
            .flat_map(|n| [colour(n), 9, 255])
            .collect();
        let (mut small, mut again) = (Vec::new(), vec![0; raw.len()]);
        halve(&raw, tile, &mut small);
        enlarge(&small, tile, &mut again);
        assert!(
            raw.iter().zip(&again).all(|(a, b)| a.abs_diff(*b) <= 2),
            "{width}"
        );
    }
}

#[test]
fn a_scrolled_page_without_edges_costs_nearly_nothing() {
    let mut both = Both::new();
    let mut screen = Screen::new(640, 1280, text);
    let first = both.show(&screen, &[], 0);
    let whole = screen.whole();
    screen.scroll(whole[0], 64, |x, y| text(x, y + 5000));
    let bytes = both.show(&screen, &whole, 0);
    assert!(bytes * 10 < first, "{bytes} of {first} bytes");
}

#[test]
fn nothing_is_sent_when_nothing_changed() {
    let mut both = Both::new();
    let mut screen = Screen::new(500, 300, photo);
    both.show(&screen, &[], 0);
    for byte in screen.bytes.iter_mut().skip(3).step_by(4) {
        *byte ^= 0x55;
    }
    // The gap has 12 bytes, so the fourth of each pixel stays the fourth.
    let whole = screen.whole();
    for changed in [&whole[..], &[]] {
        assert_eq!(
            both.coder.offer(both.now, screen.frame(), changed),
            Offer::Nothing
        );
        assert!(both.coder.part(0).is_none());
    }
    // No number was used up.
    screen.set(0, 0, 1);
    both.show(&screen, &whole, 0);
    assert_eq!(both.coder.picture, 2);
}

#[test]
fn a_new_state_takes_the_place_of_one_that_is_not_out() {
    let mut both = Both::new();
    let mut screen = Screen::new(640, 640, text);
    let whole = screen.whole();
    both.show(&screen, &[], 0);
    let begun = |both: &mut Both, screen: &Screen, changed: &[Rect]| {
        assert_eq!(
            both.coder.offer(both.now, screen.frame(), changed),
            Offer::Begun
        );
    };
    // The first one never goes out, so nothing may be copied from it.
    for _ in 0..2 {
        screen.scroll(whole[0], 40, noise);
        begun(&mut both, &screen, &whole);
    }
    let parts = both.parts(0);
    assert_eq!(both.arrive(parts).picture, 2);
    both.same(&screen);
    // This one would be copied from the picture before, and nobody gets it.
    screen.scroll(whole[0], 40, noise);
    begun(&mut both, &screen, &whole);
    screen.scroll(whole[0], 40, noise);
    begun(&mut both, &screen, &whole);
    // Only a corner is said to be new now, and the rest still has to go out.
    screen.set(3, 3, 0xff);
    let corner = Rect {
        x: 0,
        y: 0,
        width: 5,
        height: 5,
    };
    begun(&mut both, &screen, &[corner]);
    let parts = both.parts(0);
    assert_eq!(both.arrive(parts).picture, 3);
    both.same(&screen);

    // Half of this one is out: the next has to wait, and nothing of it is forgotten.
    screen.scroll(whole[0], 40, |x, y| noise(x, y + 9000));
    begun(&mut both, &screen, &whole);
    let mut parts = vec![both.coder.part(0).expect("a part")];
    assert!(!parts[0].last);
    let half = screen.clone();
    screen.set(600, 600, 0xff);
    let changed = [Rect {
        x: 600,
        y: 600,
        width: 1,
        height: 1,
    }];
    let later = both.coder.offer(both.now, screen.frame(), &changed);
    assert_eq!(later, Offer::Later(both.now));
    parts.extend(both.parts(0));
    both.arrive(parts);
    both.same(&half);
    both.show(&screen, &[], 0);
}

#[test]
fn two_pictures_can_arrive_mixed() {
    let mut both = Both::new();
    let mut screen = Screen::new(400, 400, noise);
    let mut parts = Vec::new();
    for _ in 0..2 {
        let whole = screen.whole();
        screen.scroll(whole[0], 30, photo);
        assert_eq!(
            both.coder.offer(both.now, screen.frame(), &whole),
            Offer::Begun
        );
        parts.extend(both.parts(0));
    }
    // The first part of the first picture is the very last to come.
    let first = parts.remove(0);
    for part in parts.into_iter().rev() {
        assert_eq!(both.decoder.take(both.now, part.bytes), Ok(None));
    }
    assert!(both.decoder.picture().is_none(), "nothing half is shown");
    let drawn = both.decoder.take(both.now, first.bytes);
    let drawn = drawn.expect("good").expect("both");
    assert_eq!((drawn.picture, drawn.resized), (2, true));
    // All of the first one, and the rows of tiles of the second one. In the lowest it is the same as before.
    assert_eq!(drawn.changed.len(), 1 + 6);
    both.same(&screen);
}

#[test]
fn a_changed_size_waits_its_turn_and_arrives() {
    let mut both = Both::new();
    let large = Screen::new(500, 300, text);
    let mut small = Screen::new(200, 100, text);
    both.show(&large, &[], 0);
    let next = both.now + RESIZE_PAUSE;
    assert_eq!(
        both.coder.offer(both.now, small.frame(), &[]),
        Offer::Later(next)
    );
    // It is large again before that time, with something new that nobody mentions any more.
    let mut large = large;
    large.set(9, 9, 0xff);
    both.show(&large, &[], 0);
    // As often as the coder allows it, the decoder takes it, also if pictures come closer together on the way.
    for turn in 0..12 {
        both.now += RESIZE_PAUSE;
        small.set(turn, 0, 0xff_0000);
        let screen = if turn % 2 == 0 { &small } else { &large };
        both.show(screen, &[], 0);
    }
    // Another scale is another picture, too.
    both.now += RESIZE_PAUSE;
    let frame = Frame::new(500, 300, 180, large.stride(), &large.bytes).expect("frame");
    assert_eq!(both.coder.offer(both.now, frame, &[]), Offer::Begun);
    let parts = both.parts(0);
    assert!(both.arrive(parts).resized);
    assert_eq!(both.decoder.picture().map(|p| p.scale), Some(180));
}

#[test]
fn a_frame_that_does_not_fit_is_none() {
    let bytes = vec![0; 100 * 100 * 4];
    let good =
        |width, height, scale, stride| Frame::new(width, height, scale, stride, &bytes).is_some();
    assert!(good(100, 100, 120, 400));
    assert!(good(90, 100, 120, 400));
    assert!(!good(0, 1, 120, 400) && !good(1, 0, 120, 400));
    assert!(!good(100, 100, 0, 400) && !good(100, 100, 1201, 400));
    assert!(!good(100, 100, 120, 399) && !good(100, 100, 120, 401));
    assert!(!good(8193, 1, 120, 40_000) && !good(1, 8193, 120, 4));
    assert!(!good(1, 3, 120, usize::MAX));
}

/// A part by hand: number, picture, count, width, height, scale, and its tiles.
fn part(head: (u32, u32, u16), size: (u16, u16, u16), tiles: &[&[u8]]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend(head.0.to_be_bytes());
    bytes.extend(head.1.to_be_bytes());
    for number in [head.2, size.0, size.1, size.2] {
        bytes.extend(number.to_be_bytes());
    }
    bytes.extend(tiles.concat());
    bytes
}

const NONE: (u16, u16, u16) = (0, 0, 0);
const SMALL: (u16, u16, u16) = (100, 64, 120);

fn same(index: u16) -> [u8; 5] {
    let [a, b] = (SAME << 14 | index).to_be_bytes();
    [a, b, 1, 2, 3]
}

fn copy(index: u16, by: i16) -> [u8; 4] {
    let ([a, b], [c, d]) = (index.to_be_bytes(), by.to_be_bytes());
    [a, b, c, d]
}

fn lz4(index: u16, raw: &[u8]) -> Vec<u8> {
    let block = lz4_flex::block::compress(raw);
    let mut bytes = (LZ4 << 14 | index).to_be_bytes().to_vec();
    bytes.extend((block.len() as u16).to_be_bytes());
    bytes.extend(block);
    bytes
}

fn half(index: u16, raw: &[u8]) -> Vec<u8> {
    let mut tile = lz4(index, raw);
    tile[0] |= 0xc0;
    tile
}

/// The first picture, 100 x 64, is there.
fn begun() -> (Decoder, Instant) {
    let (mut decoder, now) = (Decoder::new(), Instant::now());
    let first = part((1, 1, 1), SMALL, &[&same(0), &same(1)]);
    let drawn = decoder.take(now, first).expect("good").expect("drawn");
    assert!(drawn.resized);
    assert_eq!(decoder.picture().expect("there").pixels[0], 0x03_0201);
    (decoder, now)
}

/// Each limit has a mistake here that only this limit catches. And the same without the mistake is good.
#[test]
fn every_limit_holds() {
    let good = |parts: &[Vec<u8>]| {
        let (mut decoder, now) = begun();
        let mut last = Ok(None);
        for part in parts {
            last = decoder.take(now, part.clone());
        }
        assert!(matches!(last, Ok(Some(_))), "{last:?}");
    };
    let bad = |why: &'static str, parts: &[Vec<u8>]| {
        let (mut decoder, now) = begun();
        let (last, before) = parts.split_last().expect("parts");
        for part in before {
            assert_eq!(decoder.take(now, part.clone()), Ok(None), "{why}");
        }
        assert_eq!(decoder.take(now, last.clone()), Err(Bad(why)));
        // From then on nothing is taken.
        let next = part((2, 2, 1), SMALL, &[&same(0)]);
        assert_eq!(decoder.take(now, next), Err(Bad(why)));
        assert!(decoder.picture().is_none(), "{why}: half a picture");
    };
    let one = |size, tiles: &[&[u8]]| [part((2, 2, 1), size, tiles)];

    good(&one(SMALL, &[&same(0)]));
    good(&one(SMALL, &[&copy(0, 0)]));
    good(&one(SMALL, &[&lz4(0, &[7; RAW])]));
    good(&one(SMALL, &[&lz4(1, &[7; 36 * 64 * 3])]));
    bad("cut off", &[vec![0; HEADER - 1]]);
    bad("cut off", &[vec![]]);
    bad("part without a tile", &one(SMALL, &[]));
    bad("cut off", &one(SMALL, &[&same(0)[..4]]));
    bad("cut off", &one(SMALL, &[&copy(0, 0)[..3]]));
    let packed = lz4(0, &[7; RAW]);
    bad("cut off", &one(SMALL, &[&packed[..packed.len() - 1]]));
    bad("cut off", &one(SMALL, &[&packed, &[0]]));

    // The size.
    for size in [
        (0, 64, 120),
        (100, 0, 120),
        (100, 64, 0),
        (8193, 64, 120),
        (100, 8193, 120),
        (5000, 8001, 120),
        (100, 64, 1201),
    ] {
        bad("size", &one(size, &[&same(0)]));
    }
    bad(
        "a new size without all tiles",
        &one((100, 65, 120), &[&same(0), &same(1), &same(2)]),
    );
    good(&one(
        (100, 65, 120),
        &[&same(0), &same(1), &same(2), &same(3)],
    ));
    bad(
        "copy from nothing",
        &one((100, 60, 120), &[&copy(0, 0), &same(1)]),
    );

    // The tiles.
    bad("tile outside", &one(SMALL, &[&same(2)]));
    bad("tile outside", &one(SMALL, &[&same(0x3fff)]));
    bad("tile came twice", &one(SMALL, &[&same(1), &same(1)]));
    bad(
        "tile came twice",
        &one(SMALL, &[&copy(1, 0), &packed, &same(1)]),
    );
    for by in [1, -1, i16::MAX, i16::MIN] {
        bad("copy from outside", &one(SMALL, &[&copy(0, by)]));
    }
    for length in [0, 1, RAW - 1, RAW + 1, 60_000] {
        bad("LZ4", &one(SMALL, &[&lz4(0, &vec![7; length])]));
    }
    bad("LZ4", &one(SMALL, &[&lz4(1, &[7; RAW])]));
    good(&one(SMALL, &[&half(0, &[7; RAW / 4])]));
    good(&one(SMALL, &[&half(1, &[7; 18 * 32 * 3])]));
    bad("LZ4", &one(SMALL, &[&half(1, &[7; RAW / 4])]));
    bad("LZ4", &one(SMALL, &[&half(0, &[7; RAW])]));
    bad("LZ4", &one(SMALL, &[&half(0, &[7; 9])]));
    bad("tile outside", &one(SMALL, &[&half(99, &[7; RAW / 4])]));
    bad("LZ4", &one(SMALL, &[&[0x80, 0, 0, 3, 0xff, 0xff, 0xff]]));

    // The numbers.
    let two = [
        part((2, 2, 0), SMALL, &[&same(0)]),
        part((3, 2, 2), NONE, &[&same(1)]),
    ];
    good(&two);
    good(&[two[1].clone(), two[0].clone()]);
    bad(
        "picture out of turn",
        &[part((2, 1, 1), SMALL, &[&same(0)])],
    );
    bad(
        "picture out of turn",
        &[part((2, 0, 1), SMALL, &[&same(0)])],
    );
    bad(
        "picture out of turn",
        &[part((2, 4, 1), SMALL, &[&same(0)])],
    );
    bad(
        "part came twice",
        &[two[1].clone(), part((3, 2, 0), SMALL, &[&same(0)])],
    );
    bad(
        "two first parts",
        &[two[0].clone(), part((3, 2, 0), SMALL, &[&same(0)])],
    );
    bad(
        "two last parts",
        &[two[1].clone(), part((4, 2, 1), NONE, &[&same(0)])],
    );
    bad("numbers", &[part((3, 2, 1), SMALL, &[&same(0)])]);
    bad("numbers", &[part((1, 2, 1), SMALL, &[&same(0)])]);
    bad(
        "numbers",
        &[two[0].clone(), part((4, 2, 2), NONE, &[&same(1)])],
    );
    bad(
        "numbers",
        &[
            part((3, 2, 0), NONE, &[&same(0)]),
            part((2, 2, 1), SMALL, &[&same(1)]),
        ],
    );
    let three = [
        part((2, 2, 0), SMALL, &[&same(0)]),
        part((9, 2, 0), NONE, &[&same(1)]),
        part((4, 2, 3), NONE, &[&same(1)]),
    ];
    bad("numbers", &three);

    // The length of a part, and of all parts of a picture together.
    let long = |length: usize| {
        let mut long = part((2, 2, 0), (5000, 8000, 120), &[]);
        long.resize(length, 0);
        long
    };
    bad("part too long", &[long(LARGEST_PART + 1)]);
    let (mut decoder, now) = begun();
    assert_eq!(decoder.take(now, long(LARGEST_PART)), Ok(None));
}

#[test]
fn the_size_changes_only_so_often() {
    let (mut decoder, start) = begun();
    let mut number = 2;
    let mut resize = |decoder: &mut Decoder, at: u64| {
        let size = (100, 60 + number as u16 % 2, 120);
        let next = part((number, number, 1), size, &[&same(0), &same(1)]);
        number += 1;
        decoder.take(start + Duration::from_millis(at), next)
    };
    // Four in one second, again and again.
    for at in [0, 10, 20, 30, 1000, 1010, 1020, 1030, 2000] {
        assert!(
            matches!(resize(&mut decoder, at), Ok(Some(_))),
            "at {at} ms"
        );
    }
    for at in [2010, 2020] {
        assert!(resize(&mut decoder, at).is_ok());
    }
    assert!(resize(&mut decoder, 2030).is_ok());
    assert_eq!(
        resize(&mut decoder, 2999),
        Err(Bad("size changes too often"))
    );
}

/// What scrolled is taken aside: the pixels of its tiles, and not more.
#[test]
fn a_copy_of_everything_takes_one_more_picture() {
    let size = (1920, 1080, 120);
    let tiles = 30 * 17;
    let mut decoder = Decoder::new();
    let now = Instant::now();
    let whole = |number, tiles: Vec<Vec<u8>>| {
        let tiles: Vec<&[u8]> = tiles.iter().map(Vec::as_slice).collect();
        part((number, number, 1), size, &tiles)
    };
    let first = whole(1, (0..tiles).map(|index| same(index).to_vec()).collect());
    assert!(matches!(decoder.take(now, first), Ok(Some(_))));
    let second = whole(2, (0..tiles).map(|index| copy(index, 0).to_vec()).collect());
    let most = most_memory(|| assert!(matches!(decoder.take(now, second), Ok(Some(_)))));
    let picture = 1920 * 1080 * 4;
    println!("{most} bytes for a picture of {picture}");
    assert!((picture..picture + picture / 50).contains(&most), "{most}");
}

/// Parts of pictures that never become complete cannot fill the memory.
#[test]
fn waiting_parts_have_a_limit() {
    let fill = |size: (u16, u16, u16), length: usize| {
        let (mut decoder, now) = begun();
        for number in 0..1_000_000 {
            let picture = 2 + number % 2;
            let size = if number < 2 { size } else { NONE };
            let mut next = part((number, picture, 0), size, &[]);
            next.resize(length, 1);
            match decoder.take(now, next) {
                Ok(done) => assert_eq!(done, None),
                Err(bad) => {
                    assert_eq!(bad, Bad("more than the picture"));
                    return;
                }
            }
        }
        panic!("no limit");
    };
    let mib = 1024 * 1024;
    for length in [HEADER + 2, 1000, LARGEST_PART] {
        // Two pictures of 1920 x 1080, and two of which nobody knows the size.
        let known = most_memory(|| fill((1920, 1080, 120), length));
        let unknown = most_memory(|| fill(NONE, length));
        println!(
            "parts of {length}: {} and {} KiB",
            known / 1024,
            unknown / 1024
        );
        assert!(
            known < 2 * 1920 * 1080 * 4 && unknown < 80 * mib,
            "{length}"
        );
    }
}

/// Broken, cut and mixed parts in great numbers: no panic, and never more memory than the pictures may have.
#[test]
fn nonsense_does_no_harm() {
    // Parts of several honest pictures, so that the changes reach every corner of the decoder.
    let mut both = Both::new();
    let mut screen = Screen::new(200, 330, text);
    let whole = screen.whole();
    let mut honest: Vec<Vec<Vec<u8>>> = Vec::new();
    for turn in 0..4 {
        both.coder.soften(turn % 2 == 1);
        assert_eq!(
            both.coder.offer(both.now, screen.frame(), &whole),
            Offer::Begun
        );
        honest.push(both.parts(0).into_iter().map(|part| part.bytes).collect());
        screen.scroll(whole[0], 40, |x, y| photo(x, y + turn));
    }
    // What the decoder may hold for 8192 x 8192 is tried above. Here a side that is too large by chance only takes time.
    let mut dice = Dice(20_261_227);
    let (mut refused, mut drawn) = (0, 0);
    let rounds =
        std::env::var("DESKWEAVE_TEST_ROUNDS").map_or(3000, |n| n.parse().expect("a number"));
    let most = most_memory(|| {
        for _ in 0..rounds {
            let mut decoder = Decoder::new();
            let broken = dice.below(4);
            'session: for (turn, parts) in honest.iter().enumerate() {
                for bytes in parts {
                    let mut bytes = bytes.clone();
                    if turn == broken {
                        spoil(&mut bytes, &mut dice);
                    }
                    match decoder.take(both.now, bytes) {
                        Ok(done) => drawn += usize::from(done.is_some()),
                        Err(_) => {
                            refused += 1;
                            break 'session;
                        }
                    }
                }
            }
        }
        for _ in 0..rounds * 10 {
            let mut decoder = Decoder::new();
            let bytes = (0..dice.below(200)).map(|_| dice.next() as u8).collect();
            assert!(!matches!(decoder.take(both.now, bytes), Ok(Some(_))));
        }
    });
    println!("{refused} refused, {drawn} drawn, at most {most} bytes");
    assert!(refused > rounds / 2 && drawn > rounds / 2);
    let picture = 200 * 330 * 4;
    assert!(most < 4 * picture + 100_000, "{most} bytes");
}

/// One small mistake, as a broken or an evil computer would make it. The size stays a small one.
fn spoil(bytes: &mut Vec<u8>, dice: &mut Dice) {
    for _ in 0..=dice.below(3) {
        if bytes.is_empty() {
            return;
        }
        let end = bytes.len();
        let at = match dice.below(3) {
            0 => dice.below(end.min(40)),
            _ => dice.below(end),
        };
        match dice.below(6) {
            0 => bytes[at] ^= 1 << dice.below(8),
            1 => bytes[at] = [0, 1, 0x7f, 0x80, 0xff][dice.below(5)],
            2 => bytes.truncate(at),
            3 => {
                bytes.remove(at);
            }
            4 => bytes.insert(at, dice.next() as u8),
            _ => {
                let more = bytes[at..].to_vec();
                bytes.extend(more);
            }
        }
    }
    if let Some(size) = bytes.get_mut(10..14)
        && (size[0] > 1 || size[2] > 1)
    {
        size.copy_from_slice(&[0, 200, 1, 74]);
    }
}

/// A copy takes the soft mark of all it was made from, above and below.
#[test]
fn what_was_copied_from_something_soft_gets_sharp() {
    for by in [37, -37, -64] {
        let mut both = Both::new();
        // Text in the middle, so it can be seen where things went.
        let mut screen = Screen::new(640, 832, |x, y| {
            if (256..512).contains(&y) {
                lines(x, y)
            } else {
                photo(x, y)
            }
        });
        both.show_soft(&screen, &[]);
        let whole = screen.whole();
        screen.scroll(whole[0], by, |x, y| photo(x, y + 1000));
        assert!(both.show_soft(&screen, &whole) < 60_000, "not copied");
        both.now += QUIET;
        while both.sharpen().is_some() {}
        both.same(&screen);
    }
}

#[test]
fn a_plain_tile_in_the_place_of_a_soft_one_is_exact() {
    let mut both = Both::new();
    both.show_soft(&Screen::new(64, 64, photo), &[]);
    let screen = Screen::new(64, 64, plain);
    both.show_soft(&screen, &screen.whole());
    assert_eq!(both.coder.sharpens_at(), None);
}
