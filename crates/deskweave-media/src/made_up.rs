// SPDX-License-Identifier: GPL-3.0-only

//! A made-up screen for tests: `MADE_UP=typing`, `scrolling`, `film`, `stops` or `still` chooses what moves on it. With `hanging` the
//! view stops at the first picture. With `MADE_UP_VIEW=<file>` nothing is shown: each picture is compared with the one that was
//! sent, and the file has a line for each: its number, how old it was in ms, and with a film how many places were not exact. Whoever is seen writes a line for each picture
//! that is taken.

use std::fs::File;
use std::io::Write;
use std::sync::mpsc;
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use deskweave_core::screen_line::FromMedia;
use deskweave_media::capture::Shape;
use deskweave_media::look::{News, Say};
use deskweave_media::message::{FromView, Pointer};
use deskweave_media::show::{New, Source};
use deskweave_media::tiles::{Decoder, Frame, Picture, Rect};
use deskweave_media::{End, View, run};

const WIDTH: usize = 1920;
const HEIGHT: usize = 1080;
/// So many rows it scrolls each time, and after so many times it begins anew.
const STEP: usize = 24;
const TURN: usize = 30;
/// For so long the display of `dark` is off.
const DARK: Duration = Duration::from_secs(2);
const FILM: Duration = Duration::from_secs(4);

pub fn main() {
    run(|_| Ok(Box::new(MadeUp::new())), view);
}

#[derive(Clone, Copy, PartialEq)]
enum Moves {
    /// Ten times a second a letter.
    Typing,
    /// Thirty times a second everything.
    Scrolling,
    /// Thirty times a second a quarter of it, and nothing makes that smaller.
    Film,
    /// A film that stands still after [`FILM`].
    Stops,
    Still,
}

struct MadeUp {
    moves: Moves,
    number: u32,
    begun: Instant,
    next: Instant,
    has_pointed: bool,
    /// Whether the display is off, the next one last.
    dark: Vec<bool>,
    /// All that comes along while it scrolls.
    page: Vec<u8>,
    pixels: Vec<u8>,
    changed: Vec<Rect>,
    taken: Option<File>,
}

impl MadeUp {
    fn new() -> Self {
        let moves = match std::env::var("MADE_UP").as_deref() {
            Ok("scrolling") => Moves::Scrolling,
            Ok("film") => Moves::Film,
            Ok("stops") => Moves::Stops,
            Ok("still") => Moves::Still,
            _ => Moves::Typing,
        };
        let rows = HEIGHT
            + if moves == Moves::Scrolling {
                TURN * STEP
            } else {
                0
            };
        let dots = (0..WIDTH * rows).flat_map(|n| text(n % WIDTH, n / WIDTH).to_le_bytes());
        let page: Vec<u8> = dots.collect();
        Self {
            moves,
            number: 0,
            begun: Instant::now(),
            next: Instant::now(),
            has_pointed: false,
            dark: match std::env::var("MADE_UP").as_deref() {
                Ok("dark") => vec![false, true],
                _ => Vec::new(),
            },
            pixels: page[..WIDTH * HEIGHT * 4].to_vec(),
            page,
            changed: vec![rect(0, 0, WIDTH, HEIGHT)],
            taken: std::env::var_os("MADE_UP_VIEW").map(|file| File::create(file).expect("a file")),
        }
    }

    /// The first two tiles have one colour each: the number of the picture, and the time.
    fn stamp(&mut self) {
        for (tile, colour) in [(0, self.number), (1, clock())] {
            for y in 0..64 {
                for x in tile * 64..tile * 64 + 64 {
                    self.pixels[(y * WIDTH + x) * 4..][..4].copy_from_slice(&colour.to_le_bytes());
                }
            }
        }
        self.changed.push(rect(0, 0, 128, 64));
    }
}

/// How many rows of the page are above this picture.
fn scrolled(number: u32) -> usize {
    number as usize % TURN * STEP
}

/// Where in the picture the letter of this picture stands.
fn letter(number: u32) -> (usize, usize) {
    let number = number as usize;
    (number * 10 % (WIDTH - 10), 128 + number / 191 * 20 % 800)
}

fn rect(left: usize, top: usize, right: usize, bottom: usize) -> Rect {
    Rect {
        x: left as u16,
        y: top as u16,
        width: (right - left) as u16,
        height: (bottom - top) as u16,
    }
}

/// Looks like lines of text to a coder: a few colours, and nothing that repeats.
fn text(x: usize, y: usize) -> u32 {
    let (line, column) = (y / 20, x / 10);
    let letter = (line * 7919 + column * 104_729) ^ (line * column);
    let is_ink = y % 20 > 5 && x % 10 > 1 && (letter >> (x % 5 + y % 7)) & 1 == 1;
    if is_ink && letter % 6 > 0 {
        0x20_2224
    } else {
        0xf4_f4f2
    }
}

/// Another colour for each dot of each picture.
fn grain(number: u32, x: usize, y: usize) -> u32 {
    let mix = (number.wrapping_mul(31) ^ (y * WIDTH + x) as u32).wrapping_mul(0x9e37_79b1);
    (mix ^ mix >> 15).wrapping_mul(0x85eb_ca6b) >> 8
}

/// In ms, as far as a colour has room.
fn clock() -> u32 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    (since.expect("after 1970").as_millis() & 0xff_ffff) as u32
}

impl Source for MadeUp {
    fn wait(&mut self, limit: Option<Duration>) -> Result<Option<New>, End> {
        if let Some(is_off) = self.dark.pop() {
            sleep(if is_off { Duration::ZERO } else { DARK });
            return Ok(Some(New::ScreenOff(is_off)));
        }
        let every = match self.moves {
            _ if self.number == 0 => Duration::ZERO,
            Moves::Typing => Duration::from_millis(100),
            Moves::Stops if self.begun.elapsed() > FILM => Duration::from_secs(1_000_000),
            Moves::Scrolling | Moves::Film | Moves::Stops => {
                Duration::from_nanos(1_000_000_000 / 30)
            }
            Moves::Still => Duration::from_secs(1_000_000),
        };
        let left = (self.next + every).saturating_duration_since(Instant::now());
        if let Some(limit) = limit
            && limit < left
        {
            sleep(limit);
            return Ok(None);
        }
        sleep(left);
        self.next = Instant::now();
        Ok(Some(New::Picture))
    }

    fn grab(&mut self) -> Result<(Frame<'_>, &[Rect]), End> {
        self.number += 1;
        if let Some(file) = &mut self.taken {
            writeln!(file, "{}", self.number).expect("room on the disk");
        }
        match self.moves {
            Moves::Scrolling => {
                let start = scrolled(self.number) * WIDTH * 4;
                let page = &self.page[start..][..self.pixels.len()];
                self.pixels.copy_from_slice(page);
                self.changed = vec![rect(0, 0, WIDTH, HEIGHT)];
            }
            Moves::Film | Moves::Stops => {
                for y in HEIGHT / 2..HEIGHT {
                    for x in WIDTH / 2..WIDTH {
                        let colour = grain(self.number, x, y).to_le_bytes();
                        self.pixels[(y * WIDTH + x) * 4..][..4].copy_from_slice(&colour);
                    }
                }
                self.changed = vec![rect(WIDTH / 2, HEIGHT / 2, WIDTH, HEIGHT)];
            }
            _ => {
                let (x, y) = letter(self.number);
                let pixel = (y * WIDTH + x) * 4;
                self.pixels[pixel..pixel + 4].copy_from_slice(&0x00ff_0000_u32.to_le_bytes());
                self.changed = vec![rect(x, y, x + 1, y + 1)];
            }
        }
        self.stamp();
        let frame = Frame::new(WIDTH as u16, HEIGHT as u16, 120, WIDTH * 4, &self.pixels);
        Ok((frame.expect("it fits"), &self.changed))
    }

    fn pointer(&mut self) -> Result<Vec<Pointer>, End> {
        if std::mem::replace(&mut self.has_pointed, true) {
            return Ok(Vec::new());
        }
        let shape = Shape {
            width: 2,
            height: 1,
            hot_x: 1,
            hot_y: 0,
            pixels: vec![0xff00_0000, 0x8080_8080],
        };
        Ok(vec![Pointer::Shape(shape), Pointer::Place(Some((3, 4)))])
    }
}

fn view(view: View) {
    match std::env::var_os("MADE_UP_VIEW") {
        Some(file) => see_nothing(view, File::create(file).expect("a file")),
        None => deskweave_media::view(view),
    }
}

fn see_nothing(mut view: View, mut file: File) {
    let (tell, news) = mpsc::channel();
    let hangs = std::env::var("MADE_UP").is_ok_and(|moves| moves == "hanging");
    view.begin(move |new| {
        if hangs && matches!(new, News::Part(..)) {
            sleep(Duration::MAX);
        }
        let _ = tell.send(new);
    });
    let mut decoder = Decoder::new();
    let mut is_first = true;
    for new in news {
        match new {
            News::Part(bytes, _room) => {
                let Some(drawn) = decoder.take(Instant::now(), bytes).expect("a good part") else {
                    continue;
                };
                let picture = decoder.picture().expect("it is there");
                let number = picture.pixels[0];
                let age = clock().wrapping_sub(picture.pixels[64]) & 0xff_ffff;
                let soft = check(picture, number);
                writeln!(file, "{number} {age} {soft}").expect("room on the disk");
                if std::mem::take(&mut is_first) {
                    view.mouth.say(&FromMedia::Drawing);
                }
                let _ = view
                    .says
                    .try_send(Say::Tell(FromView::Drawn(drawn.picture)));
            }
            News::Quiet(is) => writeln!(file, "quiet {is}").expect("room on the disk"),
            News::Note(note) => writeln!(file, "{note:?}").expect("room on the disk"),
            News::Pointer(new, _room) => {
                writeln!(file, "{new:?}").expect("room on the disk");
            }
            News::Connected => {}
        }
    }
    // The thread of the network ends the program.
    sleep(Duration::MAX);
}

/// Some places of each picture, all over it. Gives how many are not exact with a film, as on a slow way.
fn check(picture: &Picture, number: u32) -> usize {
    assert_eq!(
        (picture.width, picture.height),
        (WIDTH as u16, HEIGHT as u16)
    );
    let moves = std::env::var("MADE_UP");
    let is = |name| moves.as_deref() == Ok(name);
    let (is_scrolling, is_film) = (is("scrolling"), is("film") || is("stops"));
    let rows = if is_scrolling { scrolled(number) } else { 0 };
    if !is_scrolling && !is_film {
        let (x, y) = letter(number);
        assert_eq!(picture.pixels[y * WIDTH + x], 0xff_0000, "letter {number}");
    }
    let mut soft = 0;
    for place in (WIDTH * 64..WIDTH * HEIGHT).step_by(997) {
        let (x, y) = (place % WIDTH, place / WIDTH);
        let is = picture.pixels[place];
        let should = if is_film && x >= WIDTH / 2 && y >= HEIGHT / 2 {
            grain(number, x, y)
        } else {
            text(x, y + rows)
        };
        if is_film {
            soft += usize::from(is != should);
            continue;
        }
        assert!(
            is == should || (!is_scrolling && is == 0xff_0000),
            "{number}: {x}, {y}"
        );
    }
    soft
}
