// SPDX-License-Identifier: GPL-3.0-only

//! A made-up screen for tests: `MADE_UP=typing`, `scrolling`, `film`, `stops`, `mouse` or `still` chooses what moves on it. With
//! `asks` its desktop asks first, with `renews` it does so only for a moment, with `late` it takes long to begin, and with `stuck` the second picture never comes. With `hanging` the view stops at the first
//! picture. With `MADE_UP_VIEW=<file>` nothing is shown: each picture is compared with the one that was sent, and the file has a
//! line for each: its number, how old it was in ms, and with a film how many places were not exact. Whoever is seen writes a line
//! for each picture
//! that is taken. With `round` the view asks for the next screen as soon as one is there.

#[cfg(target_os = "macos")]
mod inside;

use std::fs::File;
use std::io::{self, Seek as _, SeekFrom, Write};
use std::sync::{LazyLock, mpsc};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use deskweave_core::screen_line::FromMedia;
use deskweave_media::capture::Shape;
use deskweave_media::look::{News, Say};
use deskweave_media::message::{FromView, Pointer};
use deskweave_media::show::{Begin, New, Ready, Source};
use deskweave_media::tiles::{Decoder, Frame, Picture, Rect};
use deskweave_media::{End, View, run};

/// `MADE_UP_SIZE=3840x2160` for another one, `640x400x60` for one with half the scale: 120 is once.
static SIZE: LazyLock<(usize, usize, u16)> = LazyLock::new(|| {
    let size = std::env::var("MADE_UP_SIZE").unwrap_or_else(|_| "1920x1080".to_owned());
    let mut all = (size.split('x')).map(|text| text.parse::<u16>().expect("a number"));
    let mut side = || all.next().expect("two numbers").into();
    (side(), side(), all.next().unwrap_or(120))
});
/// So many rows it scrolls each time, and after so many times it begins anew.
const STEP: usize = 24;
const TURN: usize = 30;
/// For so long the display of `dark` is off.
const DARK: Duration = Duration::from_secs(2);
/// When the test makes the file of the pictures taken so long, the film of `stops` ends.
const ENDED: u64 = 1024 * 1024;
/// For so long the desktop of `asks` asks.
const ASKS: Duration = Duration::from_millis(1500);
/// And that of `renews`, which knows the token.
const RENEWS: Duration = Duration::from_millis(200);
/// For so long `late` does not begin.
const LATE: Duration = Duration::from_secs(5);

/// On macOS opened before the fence is up.
static TO: LazyLock<Option<File>> = LazyLock::new(|| {
    std::env::var_os("MADE_UP_VIEW").map(|file| File::create(file).expect("a file"))
});

/// With `MADE_UP=inside ...` each end writes what it can do behind its fence.
#[cfg(target_os = "macos")]
fn numbers() -> Option<String> {
    let all = std::env::var("MADE_UP").ok()?;
    all.strip_prefix("inside ").map(str::to_owned)
}

#[cfg(target_os = "macos")]
fn try_all(numbers: &str) {
    let mut to = to().expect("a file");
    inside::tries(numbers, |what, worked| {
        writeln!(to, "{what}: {worked}").expect("room on the disk");
    });
    writeln!(to, "tried").expect("room on the disk");
}

fn to() -> Option<File> {
    TO.as_ref().map(|file| file.try_clone().expect("a file"))
}

pub fn main() {
    #[cfg(target_os = "macos")]
    LazyLock::force(&TO);
    let prepare = |_, _: Option<&str>| {
        if std::env::var("MADE_UP").as_deref() == Ok("late") {
            sleep(LATE);
        }
        Ready::later(open)
    };
    run(prepare, view);
}

fn open(begin: Begin) -> Result<Box<dyn Source>, End> {
    let moves = std::env::var("MADE_UP").unwrap_or_default();
    if ["asks", "renews"].contains(&&*moves) {
        (begin.says)(FromMedia::Desktop { asks: true });
        sleep(if moves == "asks" { ASKS } else { RENEWS });
        (begin.says)(FromMedia::Desktop { asks: false });
        if begin.always {
            let token = begin.token.unwrap_or_default() + "+";
            (begin.says)(FromMedia::Token { token });
        }
    }
    #[cfg(target_os = "macos")]
    if let Some(numbers) = numbers() {
        try_all(&numbers);
    }
    Ok(Box::new(MadeUp::new()))
}

#[derive(Clone, Copy, PartialEq)]
enum Moves {
    /// Ten times a second a letter.
    Typing,
    /// Thirty times a second everything.
    Scrolling,
    /// Thirty times a second a quarter of it, and nothing makes that smaller.
    Film,
    /// A film that stands still from [`ENDED`] on.
    Stops,
    /// Only the pointer, 125 times a second.
    Mouse,
    Still,
}

struct MadeUp {
    moves: Moves,
    number: u32,
    next: Instant,
    /// How often the pointer has moved.
    pointed: u16,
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
            Ok("mouse") => Moves::Mouse,
            Ok("still") => Moves::Still,
            _ => Moves::Typing,
        };
        let rows = SIZE.1
            + if moves == Moves::Scrolling {
                TURN * STEP
            } else {
                0
            };
        let dots = (0..SIZE.0 * rows).flat_map(|n| text(n % SIZE.0, n / SIZE.0).to_le_bytes());
        let page: Vec<u8> = dots.collect();
        Self {
            moves,
            number: 0,
            next: Instant::now(),
            pointed: 0,
            dark: match std::env::var("MADE_UP").as_deref() {
                Ok("dark") => vec![false, true],
                _ => Vec::new(),
            },
            pixels: page[..SIZE.0 * SIZE.1 * 4].to_vec(),
            page,
            changed: vec![rect(0, 0, SIZE.0, SIZE.1)],
            taken: to(),
        }
    }

    /// The first two tiles have one colour each: the number of the picture, and the time.
    fn stamp(&mut self) {
        for (tile, colour) in [(0, self.number), (1, clock())] {
            for y in 0..64 {
                for x in tile * 64..tile * 64 + 64 {
                    self.pixels[(y * SIZE.0 + x) * 4..][..4].copy_from_slice(&colour.to_le_bytes());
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
    (number * 10 % (SIZE.0 - 10), 128 + number / 191 * 20 % 800)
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
    let mix = (number.wrapping_mul(31) ^ (y * SIZE.0 + x) as u32).wrapping_mul(0x9e37_79b1);
    (mix ^ mix >> 15).wrapping_mul(0x85eb_ca6b) >> 8
}

/// In ms, as far as a colour has room.
fn clock() -> u32 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    (since.expect("after 1970").as_millis() & 0xff_ffff) as u32
}

impl MadeUp {
    /// Whether the test has ended the film.
    fn is_ended(&self) -> bool {
        // Not `metadata`: the fence of macOS refuses it, also for an open file.
        let long = |mut file: &File| -> io::Result<u64> {
            let at = file.stream_position()?;
            let long = file.seek(SeekFrom::End(0))?;
            file.seek(SeekFrom::Start(at))?;
            Ok(long)
        };
        let file = self.taken.as_ref();
        file.is_some_and(|file| long(file).is_ok_and(|long| long >= ENDED))
    }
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
            Moves::Stops if self.is_ended() => Duration::from_secs(1_000_000),
            Moves::Scrolling | Moves::Film | Moves::Stops => {
                Duration::from_nanos(1_000_000_000 / 30)
            }
            Moves::Mouse => Duration::from_millis(8),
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
        Ok(Some(match self.moves {
            Moves::Mouse if self.number > 0 => New::Pointer,
            _ => New::Picture,
        }))
    }

    fn grab(&mut self) -> Result<(Frame<'_>, &[Rect]), End> {
        self.number += 1;
        if self.number == 2 && std::env::var("MADE_UP").as_deref() == Ok("stuck") {
            loop {
                std::thread::park();
            }
        }
        if let Some(file) = &mut self.taken {
            writeln!(file, "{}", self.number).expect("room on the disk");
        }
        match self.moves {
            Moves::Scrolling => {
                let start = scrolled(self.number) * SIZE.0 * 4;
                let page = &self.page[start..][..self.pixels.len()];
                self.pixels.copy_from_slice(page);
                self.changed = vec![rect(0, 0, SIZE.0, SIZE.1)];
            }
            Moves::Film | Moves::Stops => {
                for y in SIZE.1 / 2..SIZE.1 {
                    for x in SIZE.0 / 2..SIZE.0 {
                        let colour = grain(self.number, x, y).to_le_bytes();
                        self.pixels[(y * SIZE.0 + x) * 4..][..4].copy_from_slice(&colour);
                    }
                }
                self.changed = vec![rect(SIZE.0 / 2, SIZE.1 / 2, SIZE.0, SIZE.1)];
            }
            _ => {
                let (x, y) = letter(self.number);
                let pixel = (y * SIZE.0 + x) * 4;
                self.pixels[pixel..pixel + 4].copy_from_slice(&0x00ff_0000_u32.to_le_bytes());
                self.changed = vec![rect(x, y, x + 1, y + 1)];
            }
        }
        self.stamp();
        let frame = Frame::new(
            SIZE.0 as u16,
            SIZE.1 as u16,
            SIZE.2,
            SIZE.0 * 4,
            &self.pixels,
        );
        Ok((frame.expect("it fits"), &self.changed))
    }

    fn pointer(&mut self) -> Result<Vec<Pointer>, End> {
        self.pointed = self.pointed.wrapping_add(1);
        let is_mouse = self.moves == Moves::Mouse;
        if self.pointed > 1 {
            let place = (40 + self.pointed % 1000, 90 + self.pointed % 700);
            let moved = is_mouse.then_some(Pointer::Place(Some(place)));
            return Ok(moved.into_iter().collect());
        }
        // As large as that of a desktop, or as small as a test can count.
        let shape = if is_mouse {
            Shape {
                width: 24,
                height: 24,
                hot_x: 4,
                hot_y: 4,
                pixels: vec![0xff31_4159; 24 * 24],
            }
        } else {
            Shape {
                width: 2,
                height: 1,
                hot_x: 1,
                hot_y: 0,
                pixels: vec![0xff00_0000, 0x8080_8080],
            }
        };
        Ok(vec![Pointer::Shape(shape), Pointer::Place(Some((3, 4)))])
    }
}

fn view(view: View) {
    // The real one: what it has loaded and opened until it draws may still be of use. The test says when, with a line there.
    #[cfg(target_os = "macos")]
    if let Some(numbers) = numbers() {
        std::thread::spawn(move || {
            let mut to = to().expect("a file");
            while to.seek(SeekFrom::End(0)).expect("a file") == 0 {
                sleep(Duration::from_millis(50));
            }
            let (menu, yellow) = menu();
            writeln!(to, "{menu}: true\nthe yellow button: {yellow}").expect("room on the disk");
            let (heard, left) = dock();
            writeln!(
                to,
                "the Dock has heard of it: {heard}\nit has left the Dock: {left}"
            )
            .expect("room on the disk");
            try_all(&numbers);
        });
        return deskweave_media::view(view);
    }
    match to() {
        Some(file) => see_nothing(view, file),
        None => deskweave_media::view(view),
    }
}

/// The words of the menu of this app, and whether it has a yellow button that does something.
#[cfg(target_os = "macos")]
fn menu() -> (String, bool) {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;
    // SAFETY: plain calls of AppKit. They only read, and nothing changes the menu.
    unsafe {
        let app: Retained<AnyObject> = msg_send![class!(NSApplication), sharedApplication];
        let bar: Retained<AnyObject> = msg_send![&*app, mainMenu];
        let first: Retained<AnyObject> = msg_send![&*bar, itemAtIndex: 0_isize];
        let menu: Retained<AnyObject> = msg_send![&*first, submenu];
        let count: isize = msg_send![&*menu, numberOfItems];
        let words = (0..count).map(|at| {
            let entry: Retained<AnyObject> = msg_send![&*menu, itemAtIndex: at];
            let words: Retained<NSString> = msg_send![&*entry, title];
            words.to_string()
        });
        let words = words.collect::<Vec<_>>().join(", ");
        let all: Retained<AnyObject> = msg_send![&*app, windows];
        let ours: Retained<AnyObject> = msg_send![&*all, objectAtIndex: 0_usize];
        (words, msg_send![&*ours, isMiniaturizable])
    }
}

/// Whether AppKit had a line to the Dock, and whether nothing of it is there but its number, held by us.
#[cfg(target_os = "macos")]
fn dock() -> (bool, bool) {
    unsafe extern "C" {
        static mach_task_self_: u32;
        fn mach_port_get_refs(task: u32, line: u32, kind: u32, many: *mut u32) -> i32;
    }
    let line = deskweave_media::LINE.load(std::sync::atomic::Ordering::Relaxed);
    let has = |kind| {
        let mut many = 0;
        // SAFETY: a plain call with numbers, and `many` lives until it returns.
        unsafe { mach_port_get_refs(mach_task_self_, line, kind, &raw mut many) == 0 && many > 0 }
    };
    // Sending, and receiving.
    (line != 0, !has(0) && has(1))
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
    let goes_round = std::env::var("MADE_UP").is_ok_and(|moves| moves == "round");
    let mut size = (0, 0);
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
                let is = (picture.width, picture.height);
                if goes_round && std::mem::replace(&mut size, is) != is {
                    writeln!(file, "size {is:?}").expect("room on the disk");
                }
                if std::mem::take(&mut is_first) {
                    view.mouth.say(&FromMedia::Drawing);
                }
                let _ = view
                    .says
                    .try_send(Say::Tell(FromView::Drawn(drawn.picture)));
            }
            News::Quiet(is) => writeln!(file, "quiet {is}").expect("room on the disk"),
            News::Note(note) => writeln!(file, "{note:?}").expect("room on the disk"),
            News::Pointer(newest) => {
                let (place, shape) = newest.take();
                let shape = shape.map(Pointer::Shape);
                for new in shape.into_iter().chain(place.map(Pointer::Place)) {
                    writeln!(file, "{new:?}").expect("room on the disk");
                }
            }
            News::Screens(is) => {
                writeln!(file, "screen {} of {}", is.shown, is.of).expect("room on the disk");
                if goes_round {
                    let next = FromView::Choose(is.shown % is.of + 1);
                    let _ = view.says.try_send(Say::Tell(next));
                }
            }
            News::Connected => {}
        }
    }
    // The thread of the network ends the program.
    sleep(Duration::MAX);
}

/// Some places of each picture, all over it. Gives how many are not exact with a film, as on a slow way.
fn check(picture: &Picture, number: u32) -> usize {
    let moves = std::env::var("MADE_UP");
    let is = |name| moves.as_deref() == Ok(name);
    // A real screen.
    if is("any") || is("round") {
        return 0;
    }
    assert_eq!(
        (picture.width, picture.height),
        (SIZE.0 as u16, SIZE.1 as u16)
    );
    let (is_scrolling, is_film) = (is("scrolling"), is("film") || is("stops"));
    let rows = if is_scrolling { scrolled(number) } else { 0 };
    if !is_scrolling && !is_film {
        let (x, y) = letter(number);
        assert_eq!(picture.pixels[y * SIZE.0 + x], 0xff_0000, "letter {number}");
    }
    let mut soft = 0;
    for place in (SIZE.0 * 64..SIZE.0 * SIZE.1).step_by(997) {
        let (x, y) = (place % SIZE.0, place / SIZE.0);
        let is = picture.pixels[place];
        let should = if is_film && x >= SIZE.0 / 2 && y >= SIZE.1 / 2 {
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
