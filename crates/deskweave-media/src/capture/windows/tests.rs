// SPDX-License-Identifier: GPL-3.0-only

//! They draw on the real display and lock it, so they run only with `DESKWEAVE_TEST_SCREEN=windows`, one after the other.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::sync::mpsc::channel;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use windows::Win32::Foundation::{GENERIC_ALL, HWND, LRESULT, REGDB_E_CLASSNOTREG, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, CDS_TYPE, ChangeDisplaySettingsW, DEVMODEW,
    DIB_RGB_COLORS, DISP_CHANGE_SUCCESSFUL, DM_PELSHEIGHT, DM_PELSWIDTH, EndPaint, PAINTSTRUCT,
    RDW_INVALIDATE, RDW_UPDATENOW, RedrawWindow, SetDIBitsToDevice,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::{WTS_SESSIONSTATE_LOCK, WTSDisconnected};
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, CreateDesktopW, DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS, HDESK,
    OpenInputDesktop, SetThreadDesktop, SwitchDesktop,
};
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};
use windows::Win32::UI::Input::KeyboardAndMouse::{MOUSEEVENTF_MOVE, mouse_event};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, GetMessageW,
    GetWindowThreadProcessId, IDC_ARROW, LoadCursorW, MSG, PostMessageW, PostQuitMessage,
    PostThreadMessageW, RegisterClassW, SPI_SETMOUSEKEYS, SPIF_UPDATEINIFILE,
    SYSTEM_PARAMETERS_INFO_ACTION, SetCursor, SetCursorPos, SystemParametersInfoW, WM_CLOSE,
    WM_DESTROY, WM_PAINT, WM_QUIT, WM_SETCURSOR, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};
use windows::core::w;

use super::*;
use crate::show::{Begin, Ends, New};
use crate::tiles::{Coder, Decoder, Offer};

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

/// Nothing here asks the person, so nothing is said of it.
fn wish(ends: Ends) -> Begin {
    Begin {
        always: false,
        token: None,
        ends,
        gone: Box::pin(std::future::pending()),
        says: Box::new(|_| {}),
    }
}

#[test]
fn only_windows_makes_the_objects() {
    let windows = std::env::var("SystemRoot").expect("Windows");
    let ours = std::env::current_exe().expect("this program");
    let file = ours.with_file_name("Weave.Not.dll");
    std::fs::copy(windows + r"\System32\GraphicsCapture.dll", &file).expect("a copy");
    let answer = of_windows::<IUnknown>("Weave.Not.There").map(drop);
    // SAFETY: a name that ends with a 0.
    let is_loaded = unsafe { GetModuleHandleW(w!("Weave.Not.dll")) }.is_ok();
    let _ = std::fs::remove_file(&file);
    assert_eq!(answer.map_err(|e| e.code()), Err(REGDB_E_CLASSNOTREG));
    assert!(!is_loaded);
}

/// `None`: these tests are not wanted. Else only one of them runs at a time.
fn is_on(test: &str) -> Option<MutexGuard<'static, ()>> {
    static ONE: Mutex<()> = Mutex::new(());
    if std::env::var("DESKWEAVE_TEST_SCREEN").as_deref() != Ok("windows") {
        println!("{test}: skipped (requires DESKWEAVE_TEST_SCREEN=windows)");
        return None;
    }
    println!("## {test}");
    // SAFETY: a number for this program.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    Some(ONE.lock().unwrap_or_else(PoisonError::into_inner))
}

/// What is on the canvas.
struct Paint {
    width: i32,
    height: i32,
    pixels: Vec<u32>,
    /// Else it is hidden over the canvas.
    has_pointer: bool,
}

static PAINT: Mutex<Paint> = Mutex::new(Paint {
    width: 0,
    height: 0,
    pixels: Vec::new(),
    has_pointer: false,
});

fn paint() -> MutexGuard<'static, Paint> {
    PAINT.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A window in front of everything, over the whole main display.
struct Canvas {
    window: isize,
}

impl Canvas {
    fn new() -> Self {
        let area = Display::main().expect("a display").area;
        let (width, height) = (area.right - area.left, area.bottom - area.top);
        *paint() = Paint {
            width,
            height,
            pixels: vec![0x20_3040; (width * height) as usize],
            has_pointer: false,
        };
        let (tell, told) = channel();
        std::thread::spawn(move || {
            // SAFETY: the window lives in this thread, and its function as long as the program.
            unsafe {
                let ours = GetModuleHandleW(None).expect("ours").into();
                let name = w!("deskweave-canvas");
                RegisterClassW(&WNDCLASSW {
                    lpfnWndProc: Some(canvas),
                    hInstance: ours,
                    lpszClassName: name,
                    ..Default::default()
                });
                let window = CreateWindowExW(
                    WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    name,
                    None,
                    WS_POPUP | WS_VISIBLE,
                    0,
                    0,
                    width,
                    height,
                    None,
                    None,
                    Some(ours),
                    None,
                )
                .expect("a window");
                tell.send(window.0 as isize).expect("tell");
                let mut message = MSG::default();
                while GetMessageW(&raw mut message, None, 0, 0).0 > 0 {
                    DispatchMessageW(&raw const message);
                }
            }
        });
        let canvas = Self {
            window: told.recv().expect("a window"),
        };
        canvas.fill(0, 0, width, height, |_, _| 0x20_3040);
        // Only then Windows asks the window for a pointer.
        move_pointer(20, 20);
        flush();
        canvas
    }

    /// Draws now. It is on the display with the next picture of the desktop.
    fn fill(&self, x: i32, y: i32, width: i32, height: i32, colour: impl Fn(i32, i32) -> u32) {
        let area = {
            let mut paint = paint();
            let (right, bottom) = ((x + width).min(paint.width), (y + height).min(paint.height));
            for y in y..bottom {
                for x in x..right {
                    let at = (y * paint.width + x) as usize;
                    paint.pixels[at] = colour(x, y) & 0xff_ffff;
                }
            }
            RECT {
                left: x,
                top: y,
                right,
                bottom,
            }
        };
        let window = HWND(self.window as _);
        // SAFETY: the window is there as long as `self`.
        let _ = unsafe {
            RedrawWindow(
                Some(window),
                Some(&raw const area),
                None,
                RDW_INVALIDATE | RDW_UPDATENOW,
            )
        };
    }

    /// Lines of one pixel, in both directions and in all colours.
    fn lines(&self) {
        let (width, height) = {
            let paint = paint();
            (paint.width, paint.height)
        };
        self.fill(0, 0, width, height, |x, y| {
            let colour = (x as u32 * 7 + y as u32 * 131).wrapping_mul(0x01_0305);
            match (x % 2, y % 3) {
                (0, 0) => 0xff_ffff,
                (1, 1) => 0,
                _ => colour,
            }
        });
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: numbers only.
        let _ =
            unsafe { PostMessageW(Some(HWND(self.window as _)), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        sleep(ms(200));
    }
}

extern "system" fn canvas(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: Windows calls it with a window of ours, and the bytes that are drawn outlive the call.
    unsafe {
        match message {
            WM_PAINT => {
                let mut what = PAINTSTRUCT::default();
                let screen = BeginPaint(window, &raw mut what);
                let paint = paint();
                let form = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: paint.width,
                        biHeight: -paint.height,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let (width, height) = (paint.width as u32, paint.height as u32);
                let bytes = paint.pixels.as_ptr().cast();
                SetDIBitsToDevice(
                    screen,
                    0,
                    0,
                    width,
                    height,
                    0,
                    0,
                    0,
                    height,
                    bytes,
                    &raw const form,
                    DIB_RGB_COLORS,
                );
                let _ = EndPaint(window, &raw const what);
                LRESULT(0)
            }
            WM_SETCURSOR => {
                let arrow = paint().has_pointer.then(|| LoadCursorW(None, IDC_ARROW));
                SetCursor(arrow.map(|arrow| arrow.expect("an arrow")));
                LRESULT(1)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(window);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(window, message, w, l),
        }
    }
}

/// By the hand of a person, as far as Windows knows.
fn move_pointer(x: i32, y: i32) {
    // SAFETY: numbers only.
    unsafe {
        SetCursorPos(x - 1, y).expect("move");
        mouse_event(MOUSEEVENTF_MOVE, 1, 0, 0, 0);
    }
}

/// Until the desktop has been drawn with what is new.
fn flush() {
    // SAFETY: it only waits.
    let _ = unsafe { DwmFlush() };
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

    fn send(&mut self, screen: &mut Windows) -> Vec<Rect> {
        let (frame, changes) = screen.grab().expect("a picture");
        let changes = changes.to_vec();
        let mut offer = self.coder.offer(Instant::now(), frame, &changes);
        while let Offer::Later(then) = offer {
            sleep(then.saturating_duration_since(Instant::now()));
            let (frame, changes) = screen.grab().expect("a picture");
            offer = self.coder.offer(Instant::now(), frame, changes);
        }
        while let Some(part) = self.coder.part(0) {
            (self.decoder.take(Instant::now(), part.bytes)).expect("a good part");
        }
        changes
    }

    /// How many pixels are not as they were drawn, and the first of them: its place, what it is and what it should be.
    fn wrong(&self) -> Option<(usize, usize, usize, String)> {
        let picture = self.decoder.picture().expect("a picture");
        let paint = paint();
        assert_eq!(
            (i32::from(picture.width), i32::from(picture.height)),
            (paint.width, paint.height)
        );
        let both = picture.pixels.iter().zip(&paint.pixels).enumerate();
        let mut wrong = both.filter(|(_, (is, drawn))| is != drawn);
        let (at, (is, drawn)) = wrong.next()?;
        let (width, what) = (
            usize::from(picture.width),
            format!("{is:06x} for {drawn:06x}"),
        );
        Some((1 + wrong.count(), at % width, at / width, what))
    }

    /// Fetches what comes, until it is what was drawn. How many pictures that took, and how long.
    fn until_exact(&mut self, screen: &mut Windows, what: &str) -> (u32, Duration) {
        let (begin, mut pictures) = (Instant::now(), 0);
        loop {
            // First of all: a change that only this look brings has woken nobody.
            assert!(
                begin.elapsed() < ms(3000),
                "{what}: after {pictures} pictures {:?}",
                self.wrong()
            );
            let news = screen.news().expect("news");
            if news.picture {
                self.send(screen);
                pictures += 1;
                if self.wrong().is_none() {
                    return (pictures, begin.elapsed());
                }
            }
            // As the program does it: what is new has to wake it.
            screen.wait(news.again.or(Some(ms(3000))));
        }
    }
}

/// With `DESKWEAVE_TEST_BELL` as before Windows 11 24H2.
pub fn says_what_changed() -> Answer<()> {
    match std::env::var_os("DESKWEAVE_TEST_BELL") {
        Some(_) => Err(not_ours()),
        None => Ok(()),
    }
}

fn open() -> Result<Windows, NotOpen> {
    Windows::open(Box::new(|| {}), Box::new(|| {}))
}

/// There the same picture comes again and again, and wakes us.
fn is_older(screen: &Windows) -> bool {
    screen.film.session.DirtyRegionMode().is_err()
}

fn median(mut all: Vec<Duration>) -> (Duration, Duration) {
    all.sort_unstable();
    (all[all.len() / 2], all[all.len() - 1])
}

#[test]
fn every_change_arrives_exactly() {
    let Some(_one) = is_on("every change") else {
        return;
    };
    let canvas = Canvas::new();
    canvas.lines();
    let begin = Instant::now();
    let mut screen = open().expect("a capture");
    println!("open after {:?}", begin.elapsed());
    let mut both = Both::new();
    println!("lines: {:?}", both.until_exact(&mut screen, "lines"));
    let _beat = trust(&mut screen, &canvas);
    println!(
        "{} x {}, scale {}, says what changed {:?}",
        screen.film.width,
        screen.film.height,
        screen.scale,
        screen.film.session.DirtyRegionMode()
    );
    let (mut took, mut large) = (Vec::new(), 0);
    for turn in 0..60 {
        // Two far from each other, some with odd edges.
        canvas.fill(5 + turn, 7, 3, 9, |x, y| (x * y + turn) as u32 * 0x01_0903);
        canvas.fill(301, 400 + turn, 90, 51, |x, y| (x * 31 + y * turn) as u32);
        took.push(both.until_exact(&mut screen, "a change").1);
        let parts = screen.handed_out.iter();
        let part: u32 = parts
            .map(|r| u32::from(r.width) * u32::from(r.height))
            .sum();
        if part > u32::from(screen.film.width) * u32::from(screen.film.height) / 2 {
            println!("change {turn}: {part} pixels in {:?}", screen.handed_out);
            large += 1;
        }
    }
    println!(
        "from the change to the view, median and worst: {:?}",
        median(took)
    );
    let way = way(&screen);
    assert!(large < 30, "{large} of 60 times nearly everything: {way}");
    assert!(!screen.all, "it began anew without a reason");
    screen.start_again(None).expect("it begins anew");
    assert!(!screen.is_steady, "that is for this display only");
}

/// Older Windows sends a picture 50 times a second. Newer Windows does it here only because a spot is drawn again and again,
/// always the same.
struct Beat {
    ends: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Beat {
    fn new(canvas: &Canvas) -> Self {
        let ends = Arc::new(AtomicBool::new(false));
        let (window, over) = (canvas.window, ends.clone());
        let beats = move || {
            let spot = RECT {
                left: 0,
                top: 0,
                right: 2,
                bottom: 2,
            };
            while !over.load(SeqCst) {
                let how = RDW_INVALIDATE | RDW_UPDATENOW;
                // SAFETY: the window is there until this thread has ended.
                let _ = unsafe {
                    RedrawWindow(Some(HWND(window as _)), Some(&raw const spot), None, how)
                };
                sleep(ms(20));
            }
        };
        Self {
            ends,
            thread: Some(std::thread::spawn(beats)),
        }
    }
}

impl Drop for Beat {
    fn drop(&mut self) {
        self.ends.store(true, SeqCst);
        drop(self.thread.take().map(JoinHandle::join));
    }
}

/// Waits until the bell is trusted. With `DESKWEAVE_TEST_BELL` it says at once that it can be, and pictures come as if by
/// themselves.
fn trust(screen: &mut Windows, canvas: &Canvas) -> Option<Beat> {
    screen.film.bell.as_ref()?;
    let beat = (!is_older(screen)).then(|| Beat::new(canvas));
    let begin = Instant::now();
    while !screen.is_steady {
        assert!(begin.elapsed() < ms(8000), "{}", way(screen));
        if beat.is_some()
            && let Some(bell) = &mut screen.film.bell
        {
            bell.is_steady = true;
        }
        if screen.news().expect("news").picture {
            screen.grab().expect("a picture");
        }
        screen.wait(Some(ms(300)));
    }
    println!("the bell is trusted after {:?}", begin.elapsed());
    beat
}

/// For whoever reads why a test failed.
fn way(screen: &Windows) -> &'static str {
    match &screen.film.bell {
        None => "Windows itself says what changed",
        Some(bell) if !bell.is_there() && bell.large > 0 => "the bell stepped aside",
        Some(bell) if !bell.is_there() => "the bell is lost, or was never there",
        Some(_) if screen.is_steady => "the bell is trusted",
        Some(_) => "it is not known that pictures come by themselves",
    }
}

/// Drawn at any time, and then a rest: no other picture comes that would bring what was left out.
#[test]
fn the_last_change_before_a_rest_arrives() {
    let Some(_one) = is_on("before a rest") else {
        return;
    };
    let canvas = Canvas::new();
    let mut screen = open().expect("a capture");
    let mut both = Both::new();
    canvas.lines();
    both.until_exact(&mut screen, "lines");
    let _beat = trust(&mut screen, &canvas);
    let mut took = Vec::new();
    for turn in 0..120i32 {
        if turn == 60
            && let Film { bell, device, .. } = &mut screen.film
            && let Some(bell) = bell
        {
            println!("the bell is there: {}", bell.is_there());
            bell.breaks = true;
            let changes = bell.changes(device, screen.display.monitor, 0, (1, 1));
            assert!(changes.is_none() && !bell.is_there(), "it was lost");
        }
        for n in 0..=turn % 4 {
            let (x, y) = ((turn * 97 + n * 311) % 900, (turn * 53 + n * 131) % 700);
            canvas.fill(x, y, 11 + n, 23, |x, y| {
                ((x * 7 + y * turn + n) as u32).wrapping_mul(0x01_0305)
            });
            sleep(ms((turn * 7 % 23) as u64));
        }
        took.push(both.until_exact(&mut screen, "a change before a rest").1);
        sleep(ms((turn * 13 % 61) as u64));
    }
    println!("before a rest, median and worst: {:?}", median(took));
    if let Some(bell) = &screen.film.bell {
        assert!(bell.is_there(), "it did not come back: {}", way(&screen));
    }
}

/// The bell comes after the picture. Older Windows sends the next one by itself. Newer Windows is here for one that sends a
/// picture only for a change and does not tell in time: there the bell has to go, and not again and again.
#[test]
fn a_change_that_is_told_late_arrives_before_a_rest() {
    let Some(_one) = is_on("told late") else {
        return;
    };
    let canvas = Canvas::new();
    for late in [5, 50, 300] {
        let mut screen = open().expect("a capture");
        let (has_bell, is_older) = (screen.film.bell.is_some(), is_older(&screen));
        let mut both = Both::new();
        let mut took = Vec::new();
        // Many pictures, but a report for each.
        for n in 0..150 {
            canvas.fill(20, 300, 9, 9, |x, y| (x * y + n) as u32 * 0x01_0903);
            if screen.news().expect("news").picture {
                both.send(&mut screen);
            }
            sleep(ms(15));
        }
        for turn in 0..24i32 {
            canvas.fill(turn * 20, 90, 11, 23, |x, y| {
                ((x * 7 + y * (turn + late)) as u32).wrapping_mul(0x01_0305)
            });
            if let Some(bell) = &mut screen.film.bell {
                bell.late = Some(Instant::now() + ms(late as u64));
            }
            took.push(both.until_exact(&mut screen, "told late").1);
            // As the program does it.
            let (rest, begin) = (ms(turn as u64 * 131 % 700), Instant::now());
            while begin.elapsed() < rest {
                let news = screen.news().expect("news");
                if news.picture {
                    both.send(&mut screen);
                }
                let left = rest.saturating_sub(begin.elapsed());
                screen.wait(Some(news.again.map_or(left, |again| again.min(left))));
            }
            assert!(both.wrong().is_none(), "lost at rest");
        }
        let took = median(took);
        println!(
            "told {late} ms late, median and worst {took:?}: {}",
            way(&screen)
        );
        // Where pictures come by themselves it knows that soon. Where they do not, it never thinks so.
        assert_eq!(screen.is_steady, has_bell && is_older);
        // Then the picture after the report has it. Else nobody waits for a report.
        let late = if screen.is_steady { late as u64 } else { 0 };
        assert!(took.0 < ms(100 + late), "slow: {}", way(&screen));
    }
}

/// While much changes all the time it goes the way without a bell, and comes back later.
#[test]
fn a_rest_after_large_changes_brings_the_bell_back() {
    let Some(_one) = is_on("large changes") else {
        return;
    };
    let canvas = Canvas::new();
    let mut screen = open().expect("a capture");
    let mut both = Both::new();
    let has_bell = |screen: &Windows| screen.film.bell.as_ref().is_some_and(Bell::is_there);
    canvas.lines();
    both.until_exact(&mut screen, "lines");
    if screen.film.bell.is_none() {
        return println!("no bell here");
    }
    let beat = trust(&mut screen, &canvas);
    // It may go at the beginning, when much is drawn. But then it comes back, and small changes do not send it away.
    let mut turn = 0;
    let mut comes_and_stays = |screen: &mut Windows, both: &mut Both| {
        let (begin, mut n) = (Instant::now(), 0);
        while n < 20 {
            let way = way(screen);
            assert!(
                begin.elapsed() < ms(8000),
                "{n} small changes with it: {way}"
            );
            turn += 1;
            canvas.fill(5, 5, 9, 9, |x, y| (x * y + turn) as u32);
            both.until_exact(screen, "small");
            sleep(ms(30));
            n = if has_bell(screen) { n + 1 } else { 0 };
        }
        println!("it is there after {:?}", begin.elapsed());
    };
    comes_and_stays(&mut screen, &mut both);
    // Its small reports would come in between.
    drop(beat);
    let (begin, mut turn) = (Instant::now(), 0);
    while has_bell(&screen) {
        assert!(begin.elapsed() < ms(3000), "still there: {}", way(&screen));
        turn += 1;
        canvas.fill(0, 0, 900, 700, |x, y| (x * 7 + y * turn) as u32 * 0x305);
        if screen.news().expect("news").picture {
            both.send(&mut screen);
        }
        screen.wait(Some(ms(30)));
    }
    let _beat = trust(&mut screen, &canvas);
    println!("the bell went after {turn} large changes");
    comes_and_stays(&mut screen, &mut both);
}

/// Pictures wait, and one more change comes after them. Windows makes the one that has it only when somebody has fetched.
#[test]
fn a_change_behind_a_picture_that_nobody_fetches_is_not_lost() {
    let Some(_one) = is_on("behind a picture") else {
        return;
    };
    let canvas = Canvas::new();
    let mut screen = open().expect("a capture");
    let mut both = Both::new();
    canvas.lines();
    both.until_exact(&mut screen, "lines");
    let _beat = trust(&mut screen, &canvas);
    for turn in 0..40i32 {
        let begin = Instant::now();
        while begin.elapsed() < ms(100) {
            if screen.news().expect("news").picture {
                both.send(&mut screen);
            }
            screen.wait(Some(ms(20)));
        }
        let ink = |x: i32, y: i32| ((x * 7 + y * turn) as u32).wrapping_mul(0x01_0305);
        canvas.fill(5, 5, 9, 9, ink);
        sleep(ms((turn * 7 % 80) as u64));
        canvas.fill(100 + turn * 11 % 800, 300, 11, 23, |x, y| {
            ink(x, y) ^ 0x55_aa55
        });
        sleep(ms(200));
        both.until_exact(&mut screen, "a change behind a picture");
    }
}

/// While the parts of a picture go out nobody fetches. What was drawn meanwhile must be there afterwards.
#[test]
fn what_is_drawn_while_nobody_fetches_is_not_lost() {
    let Some(_one) = is_on("nobody fetches") else {
        return;
    };
    let canvas = Canvas::new();
    let mut screen = open().expect("a capture");
    let mut both = Both::new();
    both.until_exact(&mut screen, "the first one");
    let _beat = trust(&mut screen, &canvas);
    for round in 0..15 {
        for turn in 0..12 {
            let at = round * 41 + turn * 17;
            canvas.fill(at % 700, turn * 50, 60, 40, |x, y| {
                (x * y * (at + 1)) as u32
            });
            flush();
        }
        sleep(ms(200));
        let took = both.until_exact(&mut screen, "what was drawn before");
        println!("round {round}: {took:?}");
    }
}

/// Counts what comes without a reason. A rented machine draws a little by itself, under the canvas.
#[test]
fn at_rest_nothing_comes() {
    let Some(_one) = is_on("at rest") else {
        return;
    };
    let canvas = Canvas::new();
    let mut screen = open().expect("a capture");
    let mut both = Both::new();
    canvas.lines();
    both.until_exact(&mut screen, "lines");
    let _beat = is_older(&screen).then(|| trust(&mut screen, &canvas));
    sleep(ms(500));
    let (begin, mut wakes, mut fetched, mut pictures) = (Instant::now(), 0, 0, 0);
    while begin.elapsed() < ms(4000) {
        let news = screen.news().expect("news");
        if news.picture {
            fetched += 1;
            let (frame, changes) = screen.grab().expect("a picture");
            let offer = both.coder.offer(Instant::now(), frame, changes);
            pictures += u32::from(offer != Offer::Nothing);
        }
        let rest = ms(4000).saturating_sub(begin.elapsed());
        screen.wait(Some(news.again.map_or(rest, |again| again.min(rest))));
        wakes += 1;
    }
    println!("in 4 s of rest: {wakes} wakes, {fetched} fetched, {pictures} pictures");
    // The caret of a program below blinks, and wakes us twice a second.
    assert!(pictures == 0 && fetched <= 20);
    assert!(is_older(&screen) || wakes <= 40);
}

/// Without a mouse Windows shows no pointer, unless the keys move it.
fn show_pointer() {
    // Size of the structure (28), then what is on: MKF_MOUSEKEYSON and AVAILABLE; speed, time.
    let mut keys = [28u32, 0x43, 40, 10, 0, 0, 0];
    // SAFETY: Windows reads the 28 bytes.
    let _ = unsafe {
        SystemParametersInfoW(
            SPI_SETMOUSEKEYS,
            28,
            Some(keys.as_mut_ptr().cast()),
            Default::default(),
        )
    };
    sleep(ms(300));
}

#[test]
fn the_pointer_is_in_the_picture() {
    let Some(_one) = is_on("the pointer") else {
        return;
    };
    show_pointer();
    let _canvas = Canvas::new();
    paint().has_pointer = true;
    let mut screen = open().expect("a capture");
    let mut both = Both::new();
    while !screen.news().expect("news").picture {
        screen.wait(Some(ms(100)));
    }
    both.send(&mut screen);
    for (x, y) in [(400, 300), (700, 200), (90, 600)] {
        move_pointer(x, y);
        // One picture with it at the new place, and nothing at the old one. The first one can still be from before.
        let begin = Instant::now();
        loop {
            if screen.news().expect("news").picture {
                both.send(&mut screen);
            }
            let is = both.wrong();
            let is_there = is.as_ref().is_some_and(|&(many, at_x, at_y, _)| {
                many < 2000 && at_x.abs_diff(x as usize) < 64 && at_y.abs_diff(y as usize) < 64
            });
            if is_there {
                println!("at {x}, {y}: {is:?} after {:?}", begin.elapsed());
                break;
            }
            assert!(begin.elapsed() < ms(3000), "at {x}, {y}: {is:?}");
            screen.wait(Some(ms(100)));
        }
        assert_eq!(screen.pointer().expect("a pointer").place, None);
    }
    // A program can hide it.
    paint().has_pointer = false;
    move_pointer(500, 300);
    both.until_exact(&mut screen, "nothing but what was drawn");
}

/// Another size and another scale of the display.
#[test]
fn another_size_and_scale_are_shown() {
    let Some(_one) = is_on("another size") else {
        return;
    };
    let mut screen = open().expect("a capture");
    let mut scales = Vec::new();
    let old = (u32::from(screen.film.width), u32::from(screen.film.height));
    for size in [(1280, 720), (1920, 1080), old] {
        mode(size.0, size.1);
        let begin = Instant::now();
        while !screen.news().expect("news").picture || u32::from(screen.film.width) != size.0 {
            let now = Display::main().map(|d| (d.monitor, d.area, d.name == screen.display.name));
            assert!(
                begin.elapsed() < ms(8000),
                "it stays {} x {}: {:?}, now {now:?}",
                screen.film.width,
                screen.film.height,
                screen.display.area
            );
            screen.wait(Some(ms(200)));
        }
        println!("{size:?} after {:?}", begin.elapsed());
        sleep(ms(500));
        let canvas = Canvas::new();
        canvas.lines();
        let mut both = Both::new();
        both.until_exact(&mut screen, "lines in the new size");
        for step in [1, 2, 0] {
            // It has no name: the steps from what Windows finds best, 100, 125, 150 %.
            let what = SYSTEM_PARAMETERS_INFO_ACTION(0x9f);
            // SAFETY: a number only.
            let set = unsafe { SystemParametersInfoW(what, step, None, SPIF_UPDATEINIFILE) };
            sleep(ms(1500));
            canvas.lines();
            both.until_exact(&mut screen, "lines in another scale");
            println!("   step {step} {set:?}: scale {} of 120", screen.scale);
            assert_eq!(Some(screen.scale), screen.display.scale());
            scales.push(screen.scale);
        }
    }
    // 100 % is 120, and Windows goes in steps of 25 %.
    assert!(scales.iter().all(|scale| scale % 30 == 0), "{scales:?}");
    scales.sort_unstable();
    scales.dedup();
    assert!(
        scales.len() > 1,
        "only {scales:?}: no other scale was tried"
    );
}

fn mode(width: u32, height: u32) {
    let mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        dmPelsWidth: width,
        dmPelsHeight: height,
        dmFields: DM_PELSWIDTH | DM_PELSHEIGHT,
        ..Default::default()
    };
    // SAFETY: it only reads `mode`.
    let done = unsafe { ChangeDisplaySettingsW(Some(&raw const mode), CDS_TYPE(0)) };
    assert_eq!(done, DISP_CHANGE_SUCCESSFUL);
}

/// Windows would leave out such a copy without a word, and the old picture would stay.
#[test]
fn a_picture_of_another_kind_is_refused() {
    let Some(_one) = is_on("another kind") else {
        return;
    };
    let mut screen = open().expect("a capture");
    let film = &mut screen.film;
    let (width, height) = (film.width, film.height);
    let other = [
        (DXGI_FORMAT_R8G8B8A8_UNORM, width, height),
        (FORM, width - 1, height),
        (FORM, width, height - 1),
    ];
    let whole = Rect {
        x: 0,
        y: 0,
        width,
        height,
    };
    for (form, width, height) in other {
        let picture = memory(&film.device, form, width, height).expect("a picture");
        film.copy(&picture, &[whole]).expect_err("refused");
    }
    let picture = memory(&film.device, FORM, width, height).expect("a picture");
    film.copy(&picture, &[whole]).expect("ours");
}

/// The rows in the memory can lie further apart than they are long.
#[test]
fn rows_are_found_where_they_lie() {
    let Some(_one) = is_on("rows") else {
        return;
    };
    let canvas = Canvas::new();
    canvas.lines();
    let mut screen = open().expect("a capture");
    Both::new().until_exact(&mut screen, "lines");
    // As if the display were so narrow. The memory stays as wide as it was.
    screen.film.width = 333;
    screen.film.read().expect("a picture");
    let (stride, bytes) = screen.film.bytes();
    let width = paint().width as usize;
    assert!(stride >= width * 4);
    let frame = Frame::new(333, screen.film.height, 120, stride, bytes).expect("a picture");
    let mut both = Both::new();
    both.coder.offer(Instant::now(), frame, &[]);
    while let Some(part) = both.coder.part(0) {
        (both.decoder.take(Instant::now(), part.bytes)).expect("a good part");
    }
    let picture = both.decoder.picture().expect("a picture");
    let paint = paint();
    for (is, drawn) in picture.pixels.chunks(333).zip(paint.pixels.chunks(width)) {
        assert!(is == &drawn[..333]);
    }
}

/// What Windows says about changes is cut to the picture.
#[test]
fn a_change_lies_inside_of_the_picture() {
    let is = [
        (-5, 10),
        (-5, 5),
        (90, 20),
        (100, 1),
        (3, 0),
        (3, -7),
        (i32::MAX, i32::MAX),
    ]
    .map(|(start, length)| inside(start, length, 100));
    assert_eq!(
        is,
        [Some((0, 5)), None, Some((90, 10)), None, None, None, None]
    );
    assert_eq!(inside(i32::MIN, i32::MAX, 100), None);
}

/// What we do when the driver starts anew, without a driver that does.
#[test]
fn it_begins_anew_by_itself() {
    let Some(_one) = is_on("anew") else {
        return;
    };
    let canvas = Canvas::new();
    canvas.lines();
    let mut screen = open().expect("a capture");
    let mut both = Both::new();
    // As if the display had changed, and only the picture tells of it.
    screen.film.width = 640;
    both.until_exact(&mut screen, "lines");
    for turn in 0..3 {
        // From here on the old one gets no picture any more.
        screen.film.session.Close().expect("closed");
        screen.watch.signal().lost();
        canvas.fill(10, 10, 50, 50, |x, y| (x * y * turn) as u32);
        println!("{:?}", both.until_exact(&mut screen, "after a new start"));
    }
}

/// Whether the capture ends within 1 s after `what`, although nobody touches it. How long it took until everybody knew.
fn ends(what: impl FnOnce()) -> Duration {
    let (tell, told) = channel();
    let ended = Box::new(move || _ = tell.send(Instant::now()));
    let mut screen = Windows::open(ended, Box::new(|| {})).expect("a capture");
    while screen.news().expect("news").picture {
        screen.grab().expect("a picture");
        screen.wait(Some(ms(300)));
    }
    what();
    let begin = Instant::now();
    loop {
        // It must be woken.
        screen.wait(Some(ms(5000)));
        assert!(begin.elapsed() < ms(1000), "it goes on");
        match screen.news() {
            Err(End::Locked) => break,
            Err(e) => panic!("{e:?}"),
            Ok(_) => {}
        }
    }
    let took = begin.elapsed();
    assert!(matches!(screen.grab(), Err(End::Locked)));
    let told = told
        .recv_timeout(ms(1000))
        .expect("the other threads are told");
    took.max(told.saturating_duration_since(begin))
}

/// Only a thread without anything on its desktop can go to another one, and opening a capture leaves something there.
struct Moved(Windows);
// SAFETY: only one thread at a time uses it.
unsafe impl Send for Moved {}

/// As the question for administrator rights.
#[test]
fn another_desktop_in_front_ends_it() {
    let Some(_one) = is_on("another desktop") else {
        return;
    };
    // SAFETY: both desktops are closed in the end, and ours is in front again.
    unsafe {
        let all = GENERIC_ALL.0;
        let here = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_ACCESS_FLAGS(all))
            .expect("this desktop");
        let other = CreateDesktopW(
            w!("deskweave-other"),
            None,
            None,
            DESKTOP_CONTROL_FLAGS(0),
            all,
            None,
        )
        .expect("another desktop");
        // Without any message, only by the look before a picture leaves.
        let mut screen = open().expect("a capture");
        screen.grab().expect("a picture");
        let (moved, place) = (Moved(screen), other.0 as usize);
        let silent = std::thread::spawn(move || {
            let Moved(mut screen) = { moved };
            SetThreadDesktop(HDESK(place as _)).expect("this thread is elsewhere");
            let is_refused = matches!(screen.grab(), Err(End::Locked));
            (is_refused, screen.watch.signal().is_over())
        });
        assert_eq!(silent.join().expect("no panic"), (true, false));
        let took = ends(|| SwitchDesktop(other).expect("switch"));
        println!("ended after {took:?}");
        assert!(matches!(open(), Err(NotOpen::Locked)));
        SwitchDesktop(here).expect("back");
        let _ = (CloseDesktop(other), CloseDesktop(here));
    }
    sleep(ms(300));
    open().expect("it goes again");
}

/// Alone and as the last one, with `DESKWEAVE_TEST_LOCK=windows`: nothing unlocks the machine again.
#[test]
fn when_windows_locks_the_capture_ends() {
    if std::env::var("DESKWEAVE_TEST_LOCK").as_deref() != Ok("windows") {
        println!("the lock: skipped (requires DESKWEAVE_TEST_LOCK=windows)");
        return;
    }
    let (tell, told) = channel();
    let (say, said) = channel();
    std::thread::spawn(move || {
        let ends = Box::new(move |why| {
            let _ = tell.send((why, Instant::now()));
        });
        let mut source = crate::screen::open(wish(ends)).expect("a screen");
        let why = loop {
            let what = source.wait(None).and_then(|new| match new {
                Some(New::Picture) => source.grab().map(|_| ()),
                _ => Ok(()),
            });
            match what {
                Ok(()) => _ = say.send(None),
                Err(why) => break why,
            }
        };
        say.send(Some(why)).expect("somebody listens");
        // The look at the desktop may have come first. `ends` is called only while the source is there.
        std::thread::park();
    });
    let first = said.recv_timeout(ms(5000)).expect("a first picture");
    assert!(first.is_none(), "{first:?}");
    let begin = Instant::now();
    // SAFETY: it takes nothing.
    unsafe { LockWorkStation() }.expect("lock");
    let (why, at) = told.recv_timeout(ms(1000)).expect("the session is told");
    println!("ended after {:?}", at - begin);
    assert_eq!(why, crate::End::Locked);
    let last = std::iter::from_fn(|| said.recv_timeout(ms(1000)).ok()).find_map(|end| end);
    assert_eq!(last, Some(crate::End::Locked));
    assert!(matches!(open(), Err(NotOpen::Locked)));
    let begun = crate::screen::open(wish(Box::new(|_| {})));
    assert_eq!(begun.err(), Some(crate::End::Locked));
}

#[test]
fn what_the_question_costs() {
    let Some(_one) = is_on("the question") else {
        return;
    };
    let begin = Instant::now();
    for _ in 0..1000 {
        assert!(is_unlocked());
    }
    let unlocked = begin.elapsed() / 1000;
    for _ in 0..1000 {
        assert!(is_in_front());
    }
    println!(
        "unlocked {unlocked:?}, all of it {:?}",
        (begin.elapsed() / 1000) - unlocked
    );
}

/// How often somebody asked what is new.
pub static TURNS: AtomicU32 = AtomicU32::new(0);

/// As the program does it: it waits without a limit, so what is new has to wake it, and nothing else does.
#[test]
fn the_last_change_wakes_the_program() {
    let Some(_one) = is_on("the program") else {
        return;
    };
    let canvas = Canvas::new();
    let (tell, told) = channel();
    let waits = Arc::new(AtomicU32::new(0));
    let count = waits.clone();
    let is_known = Arc::new(AtomicBool::new(false));
    let says = is_known.clone();
    let is_older = is_older(&open().expect("a capture"));
    std::thread::spawn(move || {
        let mut wish = wish(Box::new(|_| {}));
        // On Windows it says nothing else.
        wish.says = Box::new(move |_| says.store(true, SeqCst));
        let mut source = crate::screen::open(wish).expect("a screen");
        let mut both = Both::new();
        loop {
            let new = source.wait(None).expect("it goes on");
            assert!(matches!(new, Some(New::Picture)));
            count.fetch_add(1, SeqCst);
            let (frame, changes) = source.grab().expect("a picture");
            both.coder.offer(Instant::now(), frame, changes);
            while let Some(part) = both.coder.part(0) {
                (both.decoder.take(Instant::now(), part.bytes)).expect("a good part");
            }
            if tell.send(both.wrong()).is_err() {
                return;
            }
        }
    });
    for turn in 0..30 {
        while told.try_recv().is_ok() {}
        canvas.fill(50 + turn, 60, 40, 30, |x, y| (x * y * (turn + 1)) as u32);
        let mut wrong = None;
        loop {
            match told.recv_timeout(ms(3000)) {
                Ok(None) => break,
                Ok(is) => wrong = is,
                Err(_) => panic!("change {turn}: nothing woke it, and it has {wrong:?}"),
            }
        }
    }
    // After a busy moment it becomes quiet, but older Windows first has to show that it sends pictures by itself.
    let begin = Instant::now();
    while is_older && !is_known.load(SeqCst) && begin.elapsed() < ms(3000) {
        sleep(ms(10));
    }
    println!("known after {:?} of rest", begin.elapsed());
    let before = (waits.load(SeqCst), TURNS.load(SeqCst));
    sleep(ms(2000));
    let pictures = waits.load(SeqCst) - before.0;
    let turns = TURNS.load(SeqCst) - before.1;
    println!("2 s of rest: {pictures} pictures, {turns} turns");
    assert!(pictures <= 10, "it is not at rest");
    // A picture is one, and to look once more before it sleeps another one.
    assert!(is_older || turns <= 2 * pictures + 10, "it does not sleep");
}

#[test]
fn a_picture_is_there_until_it_is_fetched() {
    let Some(_one) = is_on("until it is fetched") else {
        return;
    };
    let mut screen = open().expect("a capture");
    while !screen.news().expect("news").picture {
        screen.wait(Some(ms(1000)));
    }
    assert!((0..100).all(|_| screen.news().expect("news").picture));
}

#[test]
fn a_long_list_of_changes_loses_nothing() {
    let Some(_one) = is_on("a long list") else {
        return;
    };
    let canvas = Canvas::new();
    let mut screen = open().expect("a capture");
    let mut both = Both::new();
    both.until_exact(&mut screen, "the first one");
    let _beat = trust(&mut screen, &canvas);
    let spot = Rect {
        x: 0,
        y: 0,
        width: 1,
        height: 1,
    };
    // What is drawn can come as two pictures, and then the second one may hide it.
    for turn in 0..3 {
        screen.changes = vec![spot; MANY];
        canvas.fill(0, 0, i32::MAX, i32::MAX, |x, y| {
            (x * 7 + y * 131 + turn) as u32
        });
        both.until_exact(&mut screen, "more than it remembers");
    }
}

/// Somebody has said yes to this monitor, not to the next one on the same output.
#[test]
fn another_monitor_is_never_shown() {
    let Some(_one) = is_on("another monitor") else {
        return;
    };
    let mut screen = open().expect("a capture");
    screen.grab().expect("a picture");
    assert!(screen.display.again() == Some(screen.display));
    let here = screen.display.path.expect("a monitor with a path");
    println!("{}", String::from_utf16_lossy(&here).trim_end_matches('\0'));
    let mut other = here;
    other[20] ^= 1;
    let unknown = Display {
        path: None,
        ..screen.display
    };
    assert!(!unknown.is(&unknown), "two that Windows cannot name");
    for path in [Some(other), None] {
        screen.display.path = path;
        assert!(screen.display.again().is_none());
    }
    // Windows has not said a word about it yet.
    assert!(matches!(screen.grab(), Err(End::Gone)), "a picture");
    let begin = Instant::now();
    screen.watch.signal().lost();
    assert!(matches!(screen.news(), Err(End::Gone)));
    // It may only have been gone for a moment, so it has looked several times.
    assert!(begin.elapsed() > ms(3000), "{:?}", begin.elapsed());
}

fn made_up(n: u16, left: i32, top: i32) -> Display {
    Display {
        monitor: HMONITOR(std::ptr::without_provenance_mut(n.into())),
        name: [n; 32],
        path: Some([n; 128]),
        area: RECT {
            left,
            top,
            right: left + 1920,
            bottom: top + 1080,
        },
    }
}

#[test]
fn the_screens_to_choose_from() {
    let main = made_up(1, 0, 0);
    let (left, right) = (made_up(2, -1920, 0), made_up(3, 1920, 0));
    let above = made_up(4, 0, -1080);
    let unknown = Display {
        path: None,
        ..made_up(5, 3840, 0)
    };
    let numbers = |main: Display, all: &[Display]| -> Vec<u16> {
        let screens = main.choice(all.to_vec());
        screens.iter().map(|one| one.name[0]).collect()
    };
    let all = [main, unknown, right, above, left];
    assert_eq!(numbers(main, &all), [2, 4, 1, 3]);
    // Without a path nobody could go back to it. So it stays alone.
    assert_eq!(numbers(unknown, &all), [5]);
    assert_eq!(numbers(main, &[]), [1]);
    let many: Vec<_> = (1..=40)
        .map(|n| made_up(n, i32::from(n) * 1920, 0))
        .collect();
    assert_eq!(numbers(many[39], &many).last(), Some(&40));
    assert_eq!(numbers(many[39], &many).len(), crate::capture::MOST);
}

/// This machine has one display. The other ones are made up, so Windows does not find them.
#[test]
fn another_screen_is_shown() {
    let Some(_one) = is_on("another screen") else {
        return;
    };
    let canvas = Canvas::new();
    let mut screen = open().expect("a capture");
    let here = screen.display;
    assert!(screen.screens.iter().any(|one| one.is(&here)));
    let (one, two) = (made_up(1, -1920, 0), made_up(2, 1920, 0));
    screen.screens = vec![one, here, two];
    for turn in 0..10 {
        // As if another one had been shown until now.
        screen.display = one;
        assert_eq!(screen.screens(), (1, 3));
        for number in [0, 1, 4] {
            assert!(!screen.choose(number).expect("it stays"), "{number}");
        }
        // The third one is gone, and the one after it is the one that is shown.
        assert!(!screen.choose(3).expect("it stays"));
        // A picture of the old one waits, and its bell was trusted.
        canvas.fill(50, 60, 200, 100, |x, y| (x + y + turn) as u32);
        while !screen.news().expect("news").picture {
            screen.wait(Some(ms(1000)));
        }
        screen.is_steady = true;
        canvas.fill(50, 60, 200, 100, |x, y| (x * y * (turn + 1)) as u32);
        assert!(screen.choose(2).expect("another one"));
        assert_eq!(screen.screens(), (2, 3));
        assert!(!screen.came && screen.changes.is_empty(), "of the old one");
        assert!(screen.all && !screen.is_steady, "of the old one");
        // There is only one for each display.
        assert!(screen.film.bell.as_ref().is_none_or(Bell::is_there));
        Both::new().until_exact(&mut screen, "another screen");
    }
    // It cannot be shown. So the old one has to begin anew, and that one is gone: only the one that cannot be shown is there.
    screen.display = one;
    FAILS.store(true, SeqCst);
    let end = screen.choose(2);
    FAILS.store(false, SeqCst);
    assert!(matches!(end, Err(End::Broken(_))), "{end:?}");
    assert!(matches!(screen.start_again(None), Err(End::Gone)));
}

/// The next film does not begin.
pub static FAILS: AtomicBool = AtomicBool::new(false);

/// Two cards with a display each are tried by hand.
#[test]
fn a_display_on_no_card_is_filmed_by_the_first_one() {
    let Some(_one) = is_on("no card") else {
        return;
    };
    let (first, _) = device(None).expect("a device");
    assert!(other_card(&first, HMONITOR::default()).is_none());
    // SAFETY: it takes nothing.
    let card = unsafe { first.cast::<IDXGIDevice>().expect("its card").GetAdapter() };
    assert!(device(Some(&card.expect("a card"))).is_ok());
}

/// A wish of the other side does not wait for the next picture.
#[test]
fn a_wish_wakes_the_program() {
    let Some(_one) = is_on("a wish") else {
        return;
    };
    let alone = open().expect("a capture");
    let has_bell = crate::screen::Real::of(alone).bell().is_some();
    let mut screen = open().expect("a capture");
    assert_eq!(has_bell, screen.screens.len() > 1);
    screen.screens = vec![screen.display, made_up(1, 1920, 0)];
    let mut source = crate::screen::Real::of(screen);
    let mut bell = source.bell().expect("a bell");
    for _ in 0..5 {
        let begin = Instant::now();
        let ringer = std::thread::spawn(move || {
            sleep(ms(300));
            bell();
            bell
        });
        loop {
            match source.wait(Some(ms(5000))).expect("it goes on") {
                Some(New::Wish) => break,
                Some(New::Picture) => drop(source.grab().expect("a picture")),
                Some(_) => {}
                None => panic!("nothing woke it"),
            }
        }
        let after = begin.elapsed();
        assert!(after > ms(290) && after < ms(800), "{after:?}");
        bell = ringer.join().expect("the bell");
    }
}

/// Else the other side would go on seeing the last one.
#[test]
fn without_a_first_picture_it_ends() {
    let Some(_one) = is_on("no picture") else {
        return;
    };
    let mut screen = open().expect("a capture");
    screen.film.session.Close().expect("closed");
    // One can be on its way.
    screen.film.pool.Close().expect("closed");
    // A dark display does not end it, however long. The time begins when it is light.
    screen.watch.signal().dark(true);
    assert!(screen.news().expect("news").again.is_none());
    sleep(ms(1000));
    screen.watch.signal().dark(false);
    let begin = Instant::now();
    let end = loop {
        match screen.news() {
            Ok(news) if news.picture => panic!("a picture"),
            Ok(news) => screen.wait(Some(news.again.expect("it looks again").min(ms(100)))),
            Err(end) => break end,
        }
    };
    let after = begin.elapsed();
    println!("{end:?} after {after:?}");
    assert!(matches!(end, End::Broken(_)));
    assert!(after > FIRST_PICTURE && after < FIRST_PICTURE + ms(2000));
}

#[test]
fn a_new_start_leaves_nothing_behind() {
    let Some(_one) = is_on("nothing behind") else {
        return;
    };
    let mut screen = open().expect("a capture");
    let handles = || {
        let mut count = 0;
        // SAFETY: it only writes the number.
        unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count) }.expect("a number");
        count
    };
    let mut begin_anew = |times| {
        for _ in 0..times {
            screen.watch.signal().lost();
            screen.news().expect("news");
            screen.grab().expect("a picture");
        }
    };
    // The first ones load libraries and start threads.
    begin_anew(20);
    let before = handles();
    begin_anew(100);
    let after = handles();
    println!("handles before and after 100 new starts: {before}, {after}");
    assert!(after < before + 30, "{before} to {after}");
}

/// Any program of the same person can do both.
#[test]
fn who_closes_its_ear_ends_it() {
    let Some(_one) = is_on("the ear") else {
        return;
    };
    for closes in [true, false] {
        let took = ends(|| {
            // SAFETY: numbers only.
            unsafe {
                let ear = FindWindowW(w!("deskweave-screen"), None).expect("our own");
                if closes {
                    PostMessageW(Some(ear), WM_CLOSE, WPARAM(0), LPARAM(0)).expect("sent");
                } else {
                    let thread = GetWindowThreadProcessId(ear, None);
                    PostThreadMessageW(thread, WM_QUIT, WPARAM(0), LPARAM(0)).expect("sent");
                }
            }
        });
        println!("ended after {took:?}");
    }
    let (tell, told) = channel();
    let ended = Box::new(move || tell.send(()).expect("somebody"));
    drop(Windows::open(ended, Box::new(|| {})).expect("a capture"));
    assert!(told.recv().is_err(), "told, although we ended it ourselves");
}

#[test]
fn only_a_person_at_an_unlocked_session_is_here() {
    assert!(is_here(WTSActive, WTS_SESSIONSTATE_UNLOCK));
    assert!(!is_here(WTSActive, WTS_SESSIONSTATE_LOCK));
    assert!(!is_here(WTSDisconnected, WTS_SESSIONSTATE_UNLOCK));
}
