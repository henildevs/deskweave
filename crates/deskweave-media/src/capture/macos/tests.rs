// SPDX-License-Identifier: GPL-3.0-only

//! They draw on the real display and change it, so they run only with `DESKWEAVE_TEST_SCREEN=macos`, one after the other.
//! macOS shows a purple dot in the upper right corner while somebody films, so that corner is left out.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::OnceLock;
use std::thread::sleep;
use std::time::Instant;

use objc2_core_graphics::CGDisplayBounds;

use super::*;
use crate::tiles::{Coder, Decoder, Offer};

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

/// `None`: these tests are not wanted. Else only one of them runs at a time.
fn is_on(test: &str) -> Option<MutexGuard<'static, ()>> {
    static ONE: Mutex<()> = Mutex::new(());
    if std::env::var("DESKWEAVE_TEST_SCREEN").as_deref() != Ok("macos") {
        println!("{test}: skipped (requires DESKWEAVE_TEST_SCREEN=macos)");
        return None;
    }
    println!("## {test}");
    Some(ONE.lock().unwrap_or_else(PoisonError::into_inner))
}

/// `canvas.m`: what draws, and what makes displays.
struct Canvas {
    program: Child,
    orders: ChildStdin,
    answers: BufReader<ChildStdout>,
    /// macOS's number of the display under it.
    number: CGDirectDisplayID,
    width: usize,
    pixels: Vec<u32>,
}

impl Canvas {
    fn new() -> Self {
        static BUILT: OnceLock<tempfile::TempDir> = OnceLock::new();
        let folder = BUILT.get_or_init(|| {
            let folder = tempfile::tempdir().expect("a folder");
            let source = concat!(env!("CARGO_MANIFEST_DIR"), "/src/capture/macos/canvas.m");
            let built = Command::new("clang")
                .args([
                    "-fobjc-arc",
                    "-framework",
                    "AppKit",
                    "-framework",
                    "QuartzCore",
                    source,
                    "-o",
                ])
                .arg(folder.path().join("canvas"))
                .status();
            assert!(built.expect("clang").success());
            folder
        });
        let mut program = Command::new(folder.path().join("canvas"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("the canvas");
        Self {
            orders: program.stdin.take().expect("a line"),
            answers: BufReader::new(program.stdout.take().expect("a line")),
            program,
            number: 0,
            width: 0,
            pixels: Vec::new(),
        }
    }

    /// Waits until it is done, but not until macOS shows it.
    fn order(&mut self, order: &str) {
        writeln!(self.orders, "{order}").expect("an order");
        let mut answer = String::new();
        self.answers.read_line(&mut answer).expect("an answer");
        let mut words = answer.split_whitespace();
        assert_eq!(words.next(), order.split_whitespace().next(), "{answer}");
        let mut next = || words.next().and_then(|n| n.parse().ok()).expect("a number");
        let (width, height): (usize, usize) = (next(), next());
        self.number = next() as CGDirectDisplayID;
        self.width = width;
        self.pixels.resize(width * height, 0);
    }

    /// Lies over the whole display that it made, else over the main one.
    fn lay(&mut self, kind: u32) {
        self.order(&format!("canvas {kind}"));
        self.note(0, 0, usize::MAX, usize::MAX, kind);
    }

    /// In the corner of the main display that `wrong` leaves out, as the pointer is in the picture.
    fn hide_pointer(&mut self) {
        self.order("away");
    }

    fn fill(&mut self, x: usize, y: usize, width: usize, height: usize, kind: u32) {
        self.order(&format!("fill {x} {y} {width} {height} {kind}"));
        self.note(x, y, width, height, kind);
    }

    fn note(&mut self, x: usize, y: usize, width: usize, height: usize, kind: u32) {
        let rows = self.pixels.chunks_mut(self.width).enumerate().skip(y);
        for (y, row) in rows.take(height) {
            for (x, pixel) in row.iter_mut().enumerate().skip(x).take(width) {
                *pixel = drawn(x as u32, y as u32, kind);
            }
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        let _ = self.program.kill();
        let _ = self.program.wait();
        // The display that was not there goes with it.
        sleep(ms(1500));
    }
}

/// The same as `colour` in the canvas: 0 are lines of one pixel, in both directions and in all colours.
fn drawn(x: u32, y: u32, kind: u32) -> u32 {
    let is = match (kind, x % 2, y % 3) {
        (0, 0, 0) => 0xff_ffff,
        (0, 1, 1) => 0,
        (0, ..) => (x * 7 + y * 131).wrapping_mul(0x01_0305),
        _ => (x * 31 + y * (kind * 7 + 1)).wrapping_add(kind * 0x01_0903),
    };
    is & 0xff_ffff
}

/// Fetches, sends it through the tiles, and compares it with what was drawn.
struct Both {
    coder: Coder,
    decoder: Decoder,
}

impl Both {
    fn new() -> Self {
        let (coder, decoder) = (Coder::new(), Decoder::new());
        Self { coder, decoder }
    }

    fn send(&mut self, screen: &mut Mac) {
        let (frame, changes) = screen.grab().expect("a picture");
        let mut offer = self.coder.offer(Instant::now(), frame, changes);
        while let Offer::Later(then) = offer {
            sleep(then.saturating_duration_since(Instant::now()));
            let (frame, changes) = screen.grab().expect("a picture");
            offer = self.coder.offer(Instant::now(), frame, changes);
        }
        while let Some(part) = self.coder.part(0) {
            (self.decoder.take(Instant::now(), part.bytes)).expect("a good part");
        }
    }

    /// A made-up display has the profile sRGB on the rented Intel Macs, and another one on those with Apple silicon. There the
    /// way to that profile and back costs a step or two of 256.
    fn is_same(is: u32, drawn: u32) -> bool {
        let far = if cfg!(target_arch = "aarch64") { 3 } else { 0 };
        let both = is.to_be_bytes().into_iter().zip(drawn.to_be_bytes());
        both.into_iter()
            .all(|(is, drawn)| is.abs_diff(drawn) <= far)
    }

    /// How many pixels are not as they were drawn, and the first of them: its place, what it is and what it should be.
    fn wrong(&self, canvas: &Canvas) -> Option<(usize, usize, usize, String)> {
        let picture = self.decoder.picture().expect("a picture");
        let width = usize::from(picture.width);
        assert_eq!(
            (width, picture.pixels.len()),
            (canvas.width, canvas.pixels.len())
        );
        let both = picture.pixels.iter().zip(&canvas.pixels).enumerate();
        let mut wrong = both.filter(|(at, (is, drawn))| {
            !Self::is_same(**is, **drawn) && !(at / width < 60 && width - at % width < 60)
        });
        let (at, (is, drawn)) = wrong.next()?;
        let what = format!("{is:06x} for {drawn:06x}");
        Some((1 + wrong.count(), at % width, at / width, what))
    }

    /// Fetches what comes, until it is what was drawn. How many pictures that took, and how long. The limit is long, as a rented
    /// Intel Mac without a graphics card needs up to 5 s until it shows a change on a display with so many dots. The picture was
    /// here 2 to 4 ms after that.
    fn until_exact(&mut self, screen: &mut Mac, canvas: &Canvas, what: &str) -> (u32, Duration) {
        let (begin, mut pictures) = (Instant::now(), 0);
        loop {
            if screen.news().expect("news").picture {
                self.send(screen);
                pictures += 1;
                if self.wrong(canvas).is_none() {
                    return (pictures, begin.elapsed());
                }
            }
            assert!(
                begin.elapsed() < ms(15_000),
                "{what}: after {pictures} pictures {:?}",
                self.decoder.picture().map(|_| self.wrong(canvas))
            );
            screen.wait(Some(ms(100)));
        }
    }
}

fn open() -> Result<Mac, NotOpen> {
    let tell = Box::new(|_| {});
    let screen = Mac::open(Ask {
        always: true,
        token: None,
        tell,
    })?;
    {
        // Unless it is there already.
        let state = screen.shared.lock();
        assert_eq!(state.awaited.is_some(), state.came == (0, 0));
    }
    Ok(screen)
}

/// Waits for the first picture as `show` does it.
fn first(screen: &mut Mac) -> Duration {
    let begin = Instant::now();
    loop {
        let news = screen.news().expect("news");
        if news.picture {
            screen.grab().expect("a picture");
            return begin.elapsed();
        }
        assert!(begin.elapsed() < ms(15_000), "no first picture");
        screen.wait(news.again);
    }
}

fn median(mut all: Vec<Duration>) -> (Duration, Duration) {
    all.sort_unstable();
    (all[all.len() / 2], all[all.len() - 1])
}

/// On an ordinary display and on one with two dots for a point ("Retina").
#[test]
fn every_change_arrives_exactly() {
    let Some(_one) = is_on("every change") else {
        return;
    };
    // The machines of GitHub have no graphics card and need long for so many dots.
    for (dots, turns) in [(1, 25), (2, 5)] {
        let mut canvas = Canvas::new();
        canvas.order(&format!("display 1280 800 {dots} 7 1"));
        // A new display does not always take it at once.
        canvas.order(&format!("mode 1280 {}", 1280 * dots));
        // On the other display.
        canvas.order("pointer 1500 300");
        canvas.lay(0);
        let begin = Instant::now();
        let mut screen = open().expect("a capture");
        println!("open after {:?}", begin.elapsed());
        let mut both = Both::new();
        println!(
            "lines: {:?}",
            both.until_exact(&mut screen, &canvas, "lines")
        );
        let shown = &screen.shown.as_ref().expect("a picture").0;
        let is = (u32::from(shown.width), u32::from(shown.height), shown.scale);
        assert_eq!(is, (1280 * dots, 800 * dots, 120 * dots as u16));
        let (mut took, mut small) = (Vec::new(), 0);
        // What macOS changes when a window comes is over then.
        sleep(ms(1000));
        both.send(&mut screen);
        for turn in 0..turns {
            // Two far from each other, some with odd edges.
            canvas.fill(5 + turn, 7, 3, 9, 1 + turn as u32);
            canvas.fill(301, 400 + turn, 90, 51, 80 + turn as u32);
            took.push(both.until_exact(&mut screen, &canvas, "a change").1);
            let parts = screen.handed_out.iter();
            let part: u32 = parts
                .map(|r| u32::from(r.width) * u32::from(r.height))
                .sum();
            small += u32::from(part < 10_000);
        }
        println!("in {small} of {turns} turns only little was compared");
        // Now and then something else changes at the same moment. On a made-up display with two dots for a point macOS often says
        // that all has changed.
        assert!(dots == 2 || small as usize * 2 > turns);
        println!(
            "from the change to the view, median and worst: {:?}",
            median(took)
        );
    }
}

/// While the parts of a picture go out nobody fetches. What was drawn meanwhile must be there afterwards.
#[test]
fn what_is_drawn_while_nobody_fetches_is_not_lost() {
    let Some(_one) = is_on("nobody fetches") else {
        return;
    };
    let mut canvas = Canvas::new();
    canvas.order("display 1280 800 1 7 1");
    canvas.order("pointer 1500 300");
    canvas.lay(1);
    let mut screen = open().expect("a capture");
    let mut both = Both::new();
    both.until_exact(&mut screen, &canvas, "the first one");
    for round in 0..6 {
        // Each one in a picture of its own.
        for turn in 0..5 {
            let at = round * 41 + turn * 17;
            canvas.fill(at % 700, 100 + turn * 100, 60, 40, 2 + at as u32);
            sleep(ms(250));
        }
        let took = both.until_exact(&mut screen, &canvas, "what was drawn before");
        println!("round {round}: {took:?}");
    }
}

fn used() -> Duration {
    clock(libc::CLOCK_PROCESS_CPUTIME_ID)
}

/// A screen that stands still for a minute, and then one change. macOS says nothing at all after 10 to 20 s.
fn rests(screen: &mut Mac, canvas: &mut Canvas, is_made: bool) {
    canvas.lay(0);
    canvas.hide_pointer();
    let mut both = Both::new();
    both.until_exact(screen, canvas, "lines");
    // The purple dot comes a little later.
    sleep(ms(3000));
    both.send(screen);
    let _ = screen.news();
    let (begin, before) = (Instant::now(), used());
    let (mut wakes, mut pictures) = (0, 0);
    while begin.elapsed() < ms(60_000) {
        let again = screen.news().expect("news").again;
        screen.wait(again);
        wakes += 1;
        if screen.news().expect("news").picture {
            let (frame, changes) = screen.grab().expect("a picture");
            let offer = both.coder.offer(Instant::now(), frame, changes);
            pictures += u32::from(offer != Offer::Nothing);
        }
    }
    let part = (used() - before).as_secs_f64() / 60.0 * 100.0;
    println!("in 60 s of rest: {wakes} wakes, {pictures} pictures, {part:.2} % of a core");
    assert!(pictures == 0 && wakes <= 140);
    if !is_made {
        // On the display of a rented Mac itself macOS sometimes reports only every second change. Not on one that is made up.
        let begin = Instant::now();
        for kind in 2.. {
            canvas.fill(300, 300, 200, 100, kind);
            sleep(ms(500));
            if screen.news().expect("news").picture {
                break;
            }
            assert!(begin.elapsed() < ms(5000), "no change comes any more");
        }
        return;
    }
    // In a build for tests up to 2 s on a rented Mac. A release needs 40 to 70 ms, nearly as without a rest.
    canvas.fill(300, 300, 200, 100, 2);
    let (_, took) = both.until_exact(screen, canvas, "a change after the rest");
    canvas.fill(300, 300, 200, 100, 3);
    let (_, next) = both.until_exact(screen, canvas, "the next change");
    println!("the change is there after {took:?}, the next one after {next:?}");
}

#[test]
fn at_rest_nothing_comes_and_it_goes_on() {
    let Some(_one) = is_on("at rest") else {
        return;
    };
    let mut canvas = Canvas::new();
    canvas.order("display 1280 800 1 7 1");
    rests(&mut open().expect("a capture"), &mut canvas, true);
}

#[test]
fn the_pointer_is_in_the_picture() {
    let Some(_one) = is_on("the pointer") else {
        return;
    };
    let mut canvas = Canvas::new();
    canvas.order("display 1280 800 1 7 1");
    canvas.lay(1);
    let mut screen = open().expect("a capture");
    let mut both = Both::new();
    for (x, y) in [(400, 300), (700, 200), (90, 600)] {
        canvas.order(&format!("pointer {x} {y}"));
        // One picture with it at the new place, and nothing at the old one.
        sleep(ms(500));
        while screen.news().expect("news").picture {
            both.send(&mut screen);
        }
        let (many, at_x, at_y, _) = both.wrong(&canvas).expect("a pointer");
        println!("at {x}, {y}: {many} pixels, the first at {at_x}, {at_y}");
        assert!(many < 2000, "more than one pointer");
        assert!(at_x.abs_diff(x) < 64 && at_y.abs_diff(y) < 64);
        assert_eq!(screen.pointer().expect("a pointer").place, None);
    }
    canvas.order("pointer 1500 300");
    both.until_exact(&mut screen, &canvas, "nothing but what was drawn");
}

/// Another size, and the same size with another number of dots.
#[test]
fn another_size_and_scale_are_shown() {
    let Some(_one) = is_on("another size") else {
        return;
    };
    let mut canvas = Canvas::new();
    canvas.order("display 1280 800 2 7 1");
    canvas.order("pointer 2700 300");
    canvas.lay(0);
    let mut screen = open().expect("a capture");
    let mut both = Both::new();
    both.until_exact(&mut screen, &canvas, "lines");
    for (points, dots) in [(1280, 1280), (2560, 2560), (1280, 2560)] {
        canvas.order(&format!("mode {points} {dots}"));
        let begin = Instant::now();
        canvas.lay(0);
        while screen
            .shown
            .as_ref()
            .is_none_or(|shown| usize::from(shown.0.width) != dots)
        {
            assert!(begin.elapsed() < ms(5000), "it stays as it was");
            screen.wait(Some(ms(100)));
            if screen.news().expect("news").picture {
                screen.grab().expect("a picture");
            }
        }
        println!("{points} of {dots} after {:?}", begin.elapsed());
        both = Both::new();
        both.send(&mut screen);
        canvas.fill(20, 20, 100, 100, 3);
        both.until_exact(&mut screen, &canvas, "lines in the new size");
        let scale = screen.shown.as_ref().expect("a picture").0.scale;
        assert_eq!(usize::from(scale), dots * 120 / points);
    }
}

/// How the capture ends after `what`, although nobody touches it, and how long it took until everybody knew.
fn ends(limit: Duration, what: impl FnOnce()) -> (End, Duration) {
    let (tell, told) = channel();
    let tell = Box::new(move |told| {
        let _ = tell.send((told, Instant::now()));
    });
    let mut screen = Mac::open(Ask {
        always: true,
        token: None,
        tell,
    })
    .expect("a capture");
    first(&mut screen);
    // The purple dot comes slowly, and its pictures would wake it, too.
    sleep(ms(2000));
    screen.grab().expect("a picture");
    let begin = Instant::now();
    what();
    let mut again = Some(Duration::ZERO);
    let end = loop {
        assert!(begin.elapsed() < limit, "it goes on");
        screen.wait(again);
        match screen.news() {
            Err(end) => break end,
            Ok(news) => {
                // Within so short a time it must be woken.
                again = if limit < ms(10_000) {
                    Some(limit)
                } else {
                    news.again
                };
                if news.picture {
                    let _ = screen.grab();
                }
            }
        }
    };
    let took = begin.elapsed();
    assert!(took < limit, "nobody woke it for {took:?}");
    assert_eq!(screen.grab().map(|_| ()).expect_err("it is over"), end);
    let (told, at) = told.recv_timeout(ms(1000)).expect("the others are told");
    assert_eq!(told, Told::Ended(end.clone()));
    (end, took.max(at.saturating_duration_since(begin)))
}

/// Never another display by itself, also if one comes at once in the same place.
#[test]
fn when_the_display_goes_it_ends() {
    let Some(_one) = is_on("the display goes") else {
        return;
    };
    let mut canvas = Canvas::new();
    canvas.order("display 1280 800 1 7 1");
    println!("gone: {:?}", ends(ms(4000), || canvas.order("gone")));
    canvas.order("display 1280 800 1 7 1");
    let ended = ends(ms(6000), || canvas.order("display 1280 800 1 8 1"));
    println!("another one instead: {ended:?}");
    assert_eq!(ended.0, End::Gone);
}

/// The one that is seen stays the one that is seen.
#[test]
fn another_display_changes_nothing() {
    let Some(_one) = is_on("another display") else {
        return;
    };
    let mut other = Canvas::new();
    let mut canvas = Canvas::new();
    canvas.order("display 1280 800 1 7 1");
    canvas.lay(0);
    canvas.order("pointer 1500 300");
    let mut screen = open().expect("a capture");
    let mut both = Both::new();
    both.until_exact(&mut screen, &canvas, "lines");
    other.order("display 1024 768 1 9 1");
    canvas.hide_pointer();
    canvas.lay(0);
    canvas.fill(10, 10, 50, 50, 4);
    both.until_exact(&mut screen, &canvas, "beside another main one");
    other.order("gone");
    sleep(ms(1500));
    canvas.lay(0);
    canvas.fill(10, 10, 50, 50, 5);
    both.until_exact(&mut screen, &canvas, "after it went");
}

/// Four of them: the one of the machine, whose colours are its own, and three that are made up.
#[test]
fn each_display_can_be_chosen() {
    let Some(_one) = is_on("each display") else {
        return;
    };
    let mut made = [Canvas::new(), Canvas::new(), Canvas::new()];
    made[2].order("display 1440 900 1 9 0");
    made[1].order("display 1024 768 1 8 0");
    // The last one that comes, or macOS makes another one the main one again.
    made[0].order("display 1280 800 1 7 1");
    made[0].hide_pointer();
    for (at, canvas) in made.iter_mut().enumerate() {
        canvas.lay(at as u32);
    }
    let mut screen = open().expect("a capture");
    let all: Vec<_> = screen.screens.iter().map(|one| size(one.number)).collect();
    println!("{all:?}, the main one is {}", screen.at + 1);
    assert_eq!(screen.screens[screen.at].number, CGMainDisplayID());
    assert_eq!(screen.screens(), (screen.at as u8 + 1, 4));
    let left = |one: &Display| CGDisplayBounds(one.number).origin.x;
    assert!(screen.screens.is_sorted_by_key(|one| left(one) as i32));
    let numbers = [0, 1, 2].map(|at: usize| number(&screen, &made[at]));
    let mut both = Both::new();
    // With so many a Mac with Apple silicon keeps its own one as the main one.
    if screen.screens().0 != numbers[0] {
        assert_eq!(screen.choose(numbers[0]), Ok(true));
    }
    both.until_exact(&mut screen, &made[0], "the first one");
    assert_eq!(screen.screens().0, numbers[0]);
    // The one that is shown, and one that is not there.
    for wrong in [numbers[0], 0, 5] {
        assert_eq!(screen.choose(wrong), Ok(false));
    }
    let mut took = Vec::new();
    for turn in 0..9 {
        let (before, at) = (turn % 3, (turn + 1) % 3);
        // A picture of the one before that nobody has fetched must not come as one of the next.
        made[before].fill(9, 9, 300, 300, 40 + turn as u32);
        let begin = Instant::now();
        while screen.shared.lock().newest.is_none() {
            assert!(begin.elapsed() < ms(5000), "nothing comes");
            sleep(ms(5));
        }
        let (old, begin) = (screen.stream.clone(), Instant::now());
        assert_eq!(screen.choose(numbers[at]), Ok(true));
        {
            let state = screen.shared.lock();
            assert_eq!(state.awaited.is_some(), state.came == (0, 0));
        }
        assert_eq!(screen.screens().0, numbers[at]);
        // What changes on the one before is not seen.
        made[before].fill(9, 9, 300, 300, 50 + turn as u32);
        both.until_exact(&mut screen, &made[at], "another one");
        took.push(begin.elapsed());
        made[at].fill(40, 40, 30, 30, 90 + turn as u32);
        both.until_exact(&mut screen, &made[at], "a change on it");
        assert!(!is_stopped(&old), "two at a time");
        if turn < 3 {
            // As after the dark.
            screen.shared.lock().again = true;
            made[at].fill(80, 40, 30, 30, 70);
            both.until_exact(&mut screen, &made[at], "begun again");
        }
    }
    println!(
        "from the wish to the last dot, median and worst: {:?}",
        median(took)
    );
    // One that has gone is passed over.
    made[1].order("gone");
    sleep(ms(1500));
    let next = numbers[1] % 4 + 1;
    let is_new = next != numbers[0];
    assert_eq!(screen.choose(numbers[1]), Ok(is_new));
    assert_eq!(screen.screens(), (next, 4));
    assert_eq!(screen.choose(numbers[0]), Ok(is_new));
    // In the dark it stays.
    {
        let (mut state, since) = (screen.shared.lock(), Instant::now());
        let was_dark = true;
        (state.hidden, state.looked) = (Some(Hidden { was_dark, since }), Some(since));
    }
    assert_eq!(screen.choose(numbers[2]), Ok(false));
    screen.shared.lock().hidden = None;
    // None can be filmed: the one before begins anew, and its picture comes again.
    let number = screen.screens[screen.at].number;
    for at in (0..4).filter(|at| *at != screen.at) {
        // SAFETY: a plain call. macOS films with the filter of one that is gone, but not with an empty one.
        screen.screens[at] = Display::new(number, unsafe { SCContentFilter::new() });
    }
    both.until_exact(&mut screen, &made[0], "the main one");
    made[0].fill(120, 40, 30, 30, 71);
    assert_eq!(screen.choose(numbers[2]), Ok(true));
    assert_eq!(screen.screens().0, numbers[0]);
    both.until_exact(&mut screen, &made[0], "it goes on");
    // What the one before says does not count, but for a Stop in the sign of macOS: that was meant for all.
    let old = screen.stream.clone();
    assert_eq!(screen.choose(numbers[2]), Ok(true));
    says(&screen, &old, SCStreamErrorCode::NoCaptureSource);
    both.until_exact(&mut screen, &made[0], "the main one again");
    says(&screen, &old, SCStreamErrorCode::UserStopped);
    assert_eq!(screen.news(), Err(End::Stopped));
    let mut screen = open().expect("a capture");
    first(&mut screen);
    // One that was not wished for and has gone is the end.
    let at = screen.at;
    // No display has it. 0 is the main one.
    screen.screens[at].number = 7777;
    {
        let mut state = screen.shared.lock();
        (state.stream, state.newest, state.came) = (None, None, (0, 0));
        state.awaits(Instant::now() - NO_FIRST);
    }
    assert_eq!(screen.news(), Err(End::Gone));
    // macOS ends each before its first picture: the next one has its turn, and the lost one not before the next wish.
    let mut screen = open().expect("a capture");
    first(&mut screen);
    let (go, wait) = channel::<()>();
    screen.queue.exec_async(move || {
        let _ = wait.recv();
    });
    let (shown, all) = screen.screens();
    let wish = shown % all + 1;
    assert_eq!(screen.choose(wish), Ok(true));
    let now = screen.stream.clone();
    says(&screen, &now, SCStreamErrorCode(1000));
    screen.news().expect("another one");
    assert_ne!(screen.screens().0, wish);
    assert_eq!(screen.choose(wish), Ok(true));
    assert_eq!(screen.screens().0, wish);
    // Each has it once, and then it is over.
    let mut turns = vec![screen.screens().0];
    let end = loop {
        let now = screen.stream.clone();
        says(&screen, &now, SCStreamErrorCode(1000));
        match screen.news() {
            Ok(_) => turns.push(screen.screens().0),
            Err(end) => break end,
        }
        assert!(turns.len() < 9, "no end: {turns:?}");
    };
    drop(go);
    assert!(matches!(end, End::Broken(_)), "{end:?}");
    turns.sort_unstable();
    assert_eq!(turns, (1..=all).collect::<Vec<_>>());
}

/// As somebody can choose it.
fn number(screen: &Mac, canvas: &Canvas) -> u8 {
    let mut all = screen.screens.iter();
    let at = all.position(|one| one.number == canvas.number);
    at.expect("it is there") as u8 + 1
}

/// Somebody pulls the cable at about the moment of the wish. On an Intel Mac the capture begins then without an error, and
/// nothing ever comes of it.
#[test]
fn one_that_goes_at_the_wish_is_passed_over() {
    let Some(_one) = is_on("one that goes") else {
        return;
    };
    let (mut next, mut main) = (Canvas::new(), Canvas::new());
    for after in [-120, -60, -20, 0, 20, 60, 120, 200_i64] {
        next.order("display 1024 768 1 8 0");
        main.order("canvas 1");
        next.order("canvas 2");
        main.hide_pointer();
        let mut screen = open().expect("a capture");
        first(&mut screen);
        let (shown, wish) = (screen.screens().0, number(&screen, &next));
        let (ready, begin) = (channel(), Instant::now() + ms(200));
        let goes = begin.checked_add(ms(after.unsigned_abs())).expect("a time");
        let (wished, goes) = if after < 0 {
            (goes, begin)
        } else {
            (begin, goes)
        };
        let puller = std::thread::spawn(move || {
            sleep(goes.saturating_duration_since(Instant::now()));
            next.order("gone");
            let _ = ready.0.send(());
            next
        });
        sleep(wished.saturating_duration_since(Instant::now()));
        let answer = screen.choose(wish).expect("it goes on");
        let (mut seen, asked) = (Vec::new(), Instant::now());
        // It is told that the other one is shown, and then that it goes, or it never was.
        let end = loop {
            match screen.news() {
                Ok(news) if news.picture => {
                    screen.grab().expect("a picture");
                    seen.push(screen.screens().0);
                }
                Ok(_) => {}
                Err(end) => break Some(end),
            }
            if screen.screens().0 == shown && (!answer || seen.last() == Some(&shown)) {
                break None;
            }
            assert!(
                asked.elapsed() < ms(9000),
                "{after} ms: {answer}, {seen:?}, at {:?}",
                screen.screens()
            );
            screen.wait(Some(ms(100)));
        };
        println!(
            "{after} ms: {answer}, {seen:?}, {end:?} after {:?}",
            asked.elapsed()
        );
        match end {
            None => assert_eq!(screen.choose(wish), Ok(false), "it is gone"),
            // Only if it was seen.
            Some(end) => assert_eq!((end, seen.last()), (End::Gone, Some(&wish))),
        }
        let _ = ready.1.recv();
        next = puller.join().expect("it goes");
        sleep(ms(1000));
    }
}

/// From another thread, also while nothing moves.
#[test]
fn a_wish_wakes() {
    let Some(_one) = is_on("a wish") else {
        return;
    };
    let mut screen = open().expect("a capture");
    first(&mut screen);
    sleep(ms(2000));
    let bell = screen.bell();
    let begin = Instant::now();
    std::thread::spawn(move || {
        sleep(ms(300));
        bell();
    });
    while !screen.was_rung() {
        assert!(begin.elapsed() < ms(2000), "it sleeps on");
        screen.news().expect("news");
        screen.wait(None);
    }
    println!("awake after {:?}", begin.elapsed());
    assert!(!screen.was_rung(), "once");
    // A new picture would have ended the `wait` above as well.
    screen.news().expect("news");
    screen.bell()();
    assert!(screen.shared.lock().woken);
}

/// While nobody fetches no change is forgotten. macOS often says at last that all has changed, so the test above cannot see it.
#[test]
fn changes_wait_until_somebody_fetches() {
    let part = |x| Rect {
        x,
        y: 1,
        width: 2,
        height: 3,
    };
    let whole = |width, height| Rect {
        x: 0,
        y: 0,
        width,
        height,
    };
    let mut state = State::default();
    let mut is = |size, changes| {
        state.note(size, changes);
        state.changes.clone()
    };
    assert_eq!(is((9, 9), Some(vec![part(1)])), [whole(9, 9)]);
    let two = Some(vec![part(1), part(4)]);
    assert_eq!(is((9, 9), two), [whole(9, 9), part(1), part(4)]);
    assert_eq!(is((9, 9), Some(vec![part(6)])).len(), 4);
    assert_eq!(is((9, 9), None), [whole(9, 9)]);
    assert_eq!(is((9, 7), Some(vec![part(1)])), [whole(9, 7)]);
    for _ in 0..MANY - 1 {
        is((9, 7), Some(vec![part(1)]));
    }
    assert_eq!(is((9, 7), Some(Vec::new())).len(), MANY);
    assert_eq!(is((9, 7), Some(vec![part(1)])), [whole(9, 7)]);
}

/// One start in some thousand gives no picture. A desktop that rests is no reason to begin again.
#[test]
fn only_without_a_first_picture_it_begins_again() {
    let (mut state, begin) = (State::default(), Instant::now());
    let late = begin + NO_FIRST;
    let needs = |state: &State, now| state.needs(now, || true);
    // A good one took up to 2.9 s, and after 15 s the service gives up.
    assert!(NO_FIRST > ms(3000) && NO_FIRST < ms(7000));
    assert_eq!(needs(&state, late), Need::Nothing);
    state.awaits(begin);
    assert_eq!(needs(&state, late - ms(1)), Need::Nothing);
    assert_eq!(needs(&state, late), Need::Again);
    // Once, and then it is over.
    state.stream = Some(1);
    state.starts_over();
    assert_eq!(state.stream, None);
    state.awaits(begin);
    assert_eq!(needs(&state, late - ms(1)), Need::Nothing);
    assert!(matches!(needs(&state, late), Need::Over(End::Broken(_))));
    // With a picture it only rests, until the display has another size.
    state.note((100, 100), None);
    state.awaits(begin);
    assert_eq!(needs(&state, late), Need::Nothing);
    assert!(state.is_resized((100, 200), begin));
    assert_eq!(needs(&state, late), Need::Again);
    assert!(!state.is_resized((100, 200), late));
    assert_eq!(needs(&state, late), Need::Again);
    // It was hidden before the picture came: that is no try.
    state.again = true;
    assert_eq!(state.needs(begin, || false), Need::Again);
    state.starts_over();
    assert_eq!(needs(&state, late), Need::Nothing);
    state.awaits(begin);
    assert_eq!(needs(&state, late), Need::Again);
    // The display has gone. macOS may need long to have one again after the dark.
    assert_eq!(state.needs(late - ms(1), || false), Need::Nothing);
    assert_eq!(state.needs(late, || false), Need::Over(End::Gone));
    // Another display has a first picture of its own, and a try of its own. Whether it has gone is asked soon.
    state.changes_to((300, 200));
    assert!(state.changes.is_empty() && state.asked == (300, 200));
    assert_eq!(needs(&state, late), Need::Nothing);
    state.awaits(begin);
    assert_eq!(needs(&state, late), Need::Again);
    assert_eq!(state.needs(begin + SOON - ms(1), || false), Need::Nothing);
    assert_eq!(state.needs(begin + SOON, || false), Need::Over(End::Gone));
    state.lost = Some(End::Gone);
    assert_eq!(needs(&state, begin), Need::Over(End::Gone));
    // That was of the one before.
    state.changes_to((300, 200));
    assert_eq!(needs(&state, begin), Need::Nothing);
    // With its first picture it is the one that is shown.
    state.note((300, 200), None);
    assert!(!state.is_wished);
}

/// Whether it ran until now.
fn is_stopped(stream: &SCStream) -> bool {
    let (tell, told) = channel();
    let done = RcBlock::new(move |error: *mut NSError| {
        let _ = tell.send(error.is_null());
    });
    // SAFETY: a plain call, and macOS copies the block.
    unsafe { stream.stopCaptureWithCompletionHandler(Some(&done)) };
    told.recv_timeout(ANSWER).expect("an answer")
}

/// As if macOS had forgotten the first picture.
#[test]
fn without_a_first_picture_it_begins_again() {
    let Some(_one) = is_on("no first picture") else {
        return;
    };
    let mut screen = open().expect("a capture");
    {
        let mut state = screen.shared.lock();
        (state.stream, state.newest, state.came) = (None, None, (0, 0));
        state.awaits(Instant::now());
    }
    let old = screen.stream.clone();
    let took = first(&mut screen);
    println!("the picture is there after {took:?}");
    assert!(took >= NO_FIRST && took < NO_FIRST + ms(4000));
    assert!(screen.shared.is_ours(&screen.stream) && !screen.shared.is_ours(&old));
    // The old one has ended: macOS cannot stop it a second time.
    assert!(!is_stopped(&old));
    // After it was hidden the first picture is awaited, too. It is often there at once, so here none arrives before `go`.
    let (go, wait) = channel::<()>();
    screen.queue.exec_async(move || {
        let _ = wait.recv();
    });
    screen.shared.lock().again = true;
    screen.news().expect("news");
    assert!(screen.shared.lock().awaited.is_some());
    drop(go);
    first(&mut screen);
}

/// What macOS says about changes is cut to the picture.
#[test]
fn a_change_lies_inside_of_the_picture() {
    let is = [
        (-5.0, 10.0),
        (-5.0, 5.0),
        (90.0, 20.0),
        (100.0, 1.0),
        (3.0, 0.0),
        (3.0, -7.0),
        (2.6, 1.2),
        (f64::INFINITY, 0.0),
        (f64::NAN, 5.0),
        (0.0, f64::INFINITY),
    ]
    .map(|(start, length)| inside(start, length, 100));
    let whole = Some((0, 100));
    let end = Some((90, 10));
    assert_eq!(
        is,
        [
            Some((0, 5)),
            None,
            end,
            None,
            None,
            None,
            Some((2, 2)),
            None,
            None,
            whole
        ]
    );
}

/// What macOS says when a display goes dark, as measured, and what a real lock looks like.
#[test]
fn nothing_leaves_until_it_is_certain() {
    use Front::*;
    let begin = Instant::now();
    let after = |all: &[(u64, Front)]| {
        let mut is = None;
        for (at, front) in all {
            is = Hidden::next(is, *front, begin + ms(*at))?;
        }
        Ok(is.is_some())
    };
    for (all, end) in [
        (&[(0, Here)][..], Ok(false)),
        (&[(0, Away)], Err(End::Locked)),
        // The word comes before the dark, and stays a little after it.
        (&[(0, Locked), (40, Dark)], Ok(true)),
        (&[(0, Locked), (40, Dark), (400_000, Dark)], Ok(true)),
        (&[(0, Dark), (9000, Dark), (9100, Locked)], Ok(true)),
        (
            &[(0, Dark), (9000, Dark), (9100, Locked), (9150, Here)],
            Ok(false),
        ),
        // It is locked.
        (&[(0, Locked), (299, Locked)], Ok(true)),
        (&[(0, Locked), (301, Locked)], Err(End::Locked)),
        (
            &[(0, Dark), (9000, Locked), (11_001, Locked)],
            Err(End::Locked),
        ),
        (&[(0, Dark), (9000, Away)], Err(End::Locked)),
        // Not forgotten when it goes dark once more, and each lock is a new one.
        (
            &[(0, Dark), (10, Locked), (1900, Dark), (3000, Locked)],
            Ok(true),
        ),
        (
            &[(0, Locked), (200, Here), (400, Locked), (600, Locked)],
            Ok(true),
        ),
    ] {
        assert_eq!(after(all), end, "{all:?}");
    }
}

/// Alone, with `DESKWEAVE_TEST_DARK=macos`, on Apple silicon: the display of the rented Intel Macs never goes dark. At the
/// end this machine is locked, and nothing unlocks it again.
#[test]
fn a_dark_display_hides_all_until_it_is_lit() {
    if std::env::var("DESKWEAVE_TEST_DARK").as_deref() != Ok("macos") {
        println!("a dark display: skipped (requires DESKWEAVE_TEST_DARK=macos)");
        return;
    }
    let run = |program: &str, words: &[&str]| {
        let done = Command::new(program).args(words).status();
        assert!(done.expect(program).success());
    };
    let (dark, light) = (
        || run("pmset", &["displaysleepnow"]),
        || run("caffeinate", &["-u", "-t", "1"]),
    );
    let mut canvas = Canvas::new();
    canvas.lay(0);
    canvas.hide_pointer();
    let mut screen = open().expect("a capture");
    let mut both = Both::new();
    both.until_exact(&mut screen, &canvas, "lines");
    // Until it says that it is dark, or is not dark any more. Before the dark one can still be on its way.
    fn until(screen: &mut Mac, is_dark: bool, limit: Duration) -> Duration {
        let begin = Instant::now();
        loop {
            let news = screen.news().expect("it goes on");
            if news.is_dark == is_dark {
                return begin.elapsed();
            }
            assert!(begin.elapsed() < limit, "{news:?}");
            assert!(is_dark || !news.picture, "a picture in the dark");
            screen.wait(news.again);
        }
    }
    for round in 0..4 {
        dark();
        // What was on its way before the dark is fetched as always.
        let begin = Instant::now();
        while !screen.news().expect("it goes on").is_dark {
            assert!(begin.elapsed() < ms(3000), "it does not go dark");
            both.send(&mut screen);
            screen.wait(Some(ms(50)));
        }
        println!("dark after {:?}", begin.elapsed());
        canvas.fill(300, 300, 200, 100, 1 + round);
        assert!(matches!(open(), Err(NotOpen::Locked)));
        let begin = Instant::now();
        while begin.elapsed() < ms([300, 3000, 20_000, 0][round as usize]) {
            let news = screen.news().expect("it goes on");
            assert!(news.is_dark && !news.picture && screen.is_hidden() == Ok(true));
            screen.wait(news.again);
        }
        light();
        let took = until(&mut screen, false, ms(5000));
        let (_, exact) = both.until_exact(&mut screen, &canvas, "after the dark");
        println!("lit, and a picture {took:?} later, exact after {exact:?}");
    }
    dark();
    until(&mut screen, true, ms(3000));
    lock();
    sleep(ms(1000));
    assert_eq!(
        screen.news().map(|news| (news.is_dark, news.picture)),
        Ok((true, false))
    );
    light();
    let begin = Instant::now();
    let end = loop {
        match screen.news() {
            Err(end) => break end,
            Ok(news) => {
                assert!(!news.picture && begin.elapsed() < ms(6000), "{news:?}");
                screen.wait(news.again);
            }
        }
    };
    println!("{end:?} {:?} after it was lit", begin.elapsed());
    assert_eq!(end, End::Locked);
}

fn lock() {
    let login = "/System/Library/PrivateFrameworks/login.framework/Versions/Current/login";
    let lock = format!("import ctypes; ctypes.CDLL('{login}').SACLockScreenImmediate()");
    let asked = Command::new("python3").args(["-c", &lock]).status();
    assert!(asked.expect("python3").success());
}

/// The program lives only for one viewer, but a person may end and begin.
#[test]
fn beginning_again_leaves_nothing() {
    let Some(_one) = is_on("beginning again") else {
        return;
    };
    let memory = || {
        // SAFETY: numbers only, and exactly this structure is written.
        unsafe {
            let mut is: libc::rusage_info_v4 = std::mem::zeroed();
            let place = (&raw mut is).cast();
            let failed = libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V4, place);
            assert_eq!(failed, 0);
            is.ri_phys_footprint / 1000
        }
    };
    let mut all = Vec::new();
    for _ in 0..3 {
        for _ in 0..12 {
            first(&mut open().expect("a capture"));
        }
        all.push(memory());
    }
    println!("KB after each 12 times: {all:?}");
    assert!(all[2] < all[0] + 3000);
}

#[test]
fn what_the_look_costs() {
    let Some(_one) = is_on("the look") else {
        return;
    };
    let (begin, before) = (Instant::now(), used());
    for _ in 0..1000 {
        assert_eq!(front(), Front::Here);
    }
    let (took, used) = (begin.elapsed() / 1000, (used() - before) / 1000);
    println!("a look takes {took:?}, {used:?} of it of our own processor time");
}

/// Alone, with `DESKWEAVE_TEST_PERMISSION=macos`: afterwards no program of this machine may film.
#[test]
fn when_the_permission_is_taken_away_it_ends() {
    if std::env::var("DESKWEAVE_TEST_PERMISSION").as_deref() != Ok("macos") {
        println!("the permission: skipped (requires DESKWEAVE_TEST_PERMISSION=macos)");
        return;
    }
    let ended = ends(ms(2000), || {
        let reset = Command::new("tccutil")
            .args(["reset", "ScreenCapture"])
            .status();
        assert!(reset.expect("tccutil").success());
    });
    println!("{ended:?}");
    assert_eq!(ended.0, End::Forbidden);
    assert!(matches!(open(), Err(NotOpen::SaidNo)));
}

/// With `DESKWEAVE_TEST_CHOOSER=macos`: a click on "Share Entire Screen", and one on "Cancel". On rented Intel Macs the chooser
/// never appears.
#[test]
fn only_what_a_person_chooses_is_shown() {
    if std::env::var("DESKWEAVE_TEST_CHOOSER").as_deref() != Ok("macos") {
        println!("the chooser: skipped (requires DESKWEAVE_TEST_CHOOSER=macos)");
        return;
    }
    println!("permission: {}", CGPreflightScreenCaptureAccess());
    let choose = |from_right: u32| {
        let person = std::thread::spawn(move || {
            let mut canvas = Canvas::new();
            sleep(ms(5000));
            canvas.order(&format!("click {from_right} 30"));
        });
        let (tell, told) = channel();
        let tell = Box::new(move |what| tell.send(what).expect("the test"));
        let begin = Instant::now();
        let screen = Mac::open(Ask {
            always: false,
            token: None,
            tell,
        });
        println!(
            "{:?} after {:?}",
            screen.as_ref().map(|_| ()),
            begin.elapsed()
        );
        assert!(begin.elapsed() > ms(4500));
        person.join().expect("a click");
        assert_eq!(told.recv(), Ok(Told::Asks(true)));
        assert_eq!(told.recv(), Ok(Told::Asks(false)));
        screen
    };
    assert!(matches!(choose(234), Err(NotOpen::SaidNo)));
    let mut screen = choose(95).expect("a capture");
    rests(&mut screen, &mut Canvas::new(), false);
    screen.grab().expect("a picture");
    let main = CGDisplayCopyDisplayMode(CGMainDisplayID()).expect("a display");
    let shown = &screen.shown.as_ref().expect("a picture").0;
    let is = (shown.width.into(), shown.height.into());
    let main = Some(&*main);
    assert_eq!(
        is,
        (
            CGDisplayMode::pixel_width(main),
            CGDisplayMode::pixel_height(main)
        )
    );
    drop(screen);
    // The next one is asked again.
    assert!(matches!(choose(234), Err(NotOpen::SaidNo)));
}

/// As macOS says that a capture has ended.
fn says(screen: &Mac, of: &SCStream, why: SCStreamErrorCode) {
    let to = ProtocolObject::<dyn SCStreamDelegate>::from_ref(&*screen.hears);
    // SAFETY: a name that is there since macOS 12.3, and then the call that macOS makes.
    unsafe {
        let domain = objc2_screen_capture_kit::SCStreamErrorDomain;
        to.stream_didStopWithError(of, &NSError::new(why.0, domain));
    }
}

/// With the message that macOS sends when somebody presses Stop in its sign. The sign itself has a Stop only for a program
/// that lies in an app.
#[test]
fn a_stop_is_final() {
    let Some(_one) = is_on("a stop") else {
        return;
    };
    let mut screen = open().expect("a capture");
    first(&mut screen);
    says(&screen, &screen.stream, SCStreamErrorCode::UserStopped);
    says(
        &screen,
        &screen.stream,
        SCStreamErrorCode::SystemStoppedStream,
    );
    for _ in 0..3 {
        sleep(ms(700));
        assert_eq!(screen.news(), Err(End::Stopped));
        assert_eq!(screen.grab().map(|_| ()), Err(End::Stopped));
    }
}

#[test]
fn only_a_clear_no_is_not_locked() {
    let (yes, no) = (CFBoolean::new(true), CFBoolean::new(false));
    let word = CFString::from_static_str("no");
    assert!(!is_locked(None) && !is_locked(Some(no)));
    assert!(is_locked(Some(yes)) && is_locked(Some(&word)));
}
