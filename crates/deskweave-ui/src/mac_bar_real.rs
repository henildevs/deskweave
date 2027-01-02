// SPDX-License-Identifier: GPL-3.0-only
//! The line on top of a real app on a Mac, with the pointer of this computer. See `mac_real`.
use super::*;
use crate::by_hand::*;
use crate::one_real::at_last;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{available, class, msg_send};
use objc2_app_kit::{NSView, NSWindow, NSWindowButton};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use std::ffi::c_void;
use std::process::Command;
use std::ptr::null;
use std::sync::atomic::Ordering;
use std::thread::sleep;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn CGEventCreateMouseEvent(
        from: *const c_void,
        kind: u32,
        at: NSPoint,
        button: u32,
    ) -> *mut c_void;
    fn CGEventSetIntegerValueField(event: *mut c_void, field: u32, value: i64);
    fn CGEventPost(where_to: u32, event: *const c_void);
    fn CFRelease(what: *const c_void);
}
const DOWN: u32 = 1;
const UP: u32 = 2;
const MOVED: u32 = 5;
const PULLED: u32 = 6;
const CLICKS: u32 = 1;

// From the left, and as macOS counts them.
const RED: usize = 0;
const YELLOW: usize = 1;
const GREEN: usize = 2;
const FREE: (f64, f64) = (300.0, 26.0);

fn of_macos(app: &App) -> Retained<NSWindow> {
    let window = app.window().with_winit_window(|window| {
        use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let RawWindowHandle::AppKit(handle) = window.window_handle().expect("one").as_raw() else {
            panic!("not a Mac");
        };
        // SAFETY: winit gives its view, and this is the main thread.
        let view: &NSView = unsafe { handle.ns_view.cast().as_ref() };
        view.window().expect("it is in one")
    });
    window.expect("a window")
}

fn mac<T: Send + 'static>(does: impl FnOnce(&NSWindow) -> T + Send + 'static) -> T {
    look(|d| does(&of_macos(&d.app.upgrade().expect("a window"))))
}

/// Each round button, from the top left corner of the app.
fn lights(window: &NSWindow) -> [NSRect; 3] {
    [RED, YELLOW, GREEN].map(|which| {
        let it = window.standardWindowButton(NSWindowButton(which));
        let it = it.expect("a button");
        let mut at = it.convertRect_toView(it.bounds(), None);
        at.origin.y = window.frame().size.height - at.origin.y - at.size.height;
        at
    })
}

/// Which of its two greys macOS takes for them.
fn are_on_dark() -> bool {
    mac(|window| {
        let red = window
            .standardWindowButton(NSWindowButton(RED))
            .expect("a button");
        // SAFETY: This is the main thread, and each view has a look with a name.
        let look = unsafe {
            let look: Retained<AnyObject> = msg_send![&*red, effectiveAppearance];
            let name: Retained<NSString> = msg_send![&*look, name];
            name.to_string()
        };
        look.contains("Dark")
    })
}

/// In the middle of our line, the first one 19 from the left, and the others right of it.
fn stand_right(lights: [NSRect; 3]) -> bool {
    let middle = |r: NSRect| r.origin.y + r.size.height / 2.0;
    let [a, b, c] = lights.map(|r| r.origin.x);
    a == 19.0
        && a < b
        && b < c
        && c < 70.0
        && lights.iter().all(|r| (middle(*r) - 26.0).abs() < 1.0)
}

fn stands(what: &str) {
    let there = mac(lights);
    println!("{what}: {there:?}");
    assert!(stand_right(there), "{what}");
    sleep(Duration::from_millis(600));
}

fn place() -> NSRect {
    mac(NSWindow::frame)
}

/// `at`: from the top left corner of the app.
fn finger(kind: u32, at: (f64, f64), clicks: i64) {
    event(kind, on_screen(at), clicks);
}

fn on_screen(at: (f64, f64)) -> NSPoint {
    let corner = mac(|window| {
        let all = window.screen().expect("a screen").frame();
        let it = window.frame();
        (it.origin.x, all.size.height - it.origin.y - it.size.height)
    });
    NSPoint::new(corner.0 + at.0, corner.1 + at.1)
}

fn event(kind: u32, at: NSPoint, clicks: i64) {
    // SAFETY: Only numbers go in, and what is made goes back once.
    unsafe {
        let event = CGEventCreateMouseEvent(null(), kind, at, 0);
        CGEventSetIntegerValueField(event, CLICKS, clicks);
        CGEventPost(0, event);
        CFRelease(event);
    }
    sleep(Duration::from_millis(60));
}

fn click(at: (f64, f64), times: i64) {
    at_last("a page that can be pressed", || {
        let rests = |d: &Desk| {
            let app = d.app.upgrade().expect("a window");
            app.global::<Do>().invoke_waits(false)
        };
        (!look(rests)).then_some(())
    });
    finger(MOVED, at, 0);
    sleep(Duration::from_millis(300));
    // While somebody holds a round button, macOS keeps the app busy. So it is asked before.
    let at = on_screen(at);
    for n in 1..=times {
        event(DOWN, at, n);
        event(UP, at, n);
    }
}

/// Holds it, goes 60 to the right and 40 down, and lets go.
fn pull(from: (f64, f64)) -> (f64, f64) {
    let was = place();
    let to = |n: f64| NSPoint::new(from.0 + 6.0 * n, from.1 + 4.0 * n);
    finger(MOVED, from, 0);
    finger(DOWN, from, 1);
    // The app itself moves below the pointer, so each step is told from where it was.
    for n in 1..=10 {
        let now = place();
        let moved = (now.origin.x - was.origin.x, was.origin.y - now.origin.y);
        let at = to(f64::from(n));
        finger(PULLED, (at.x - moved.0, at.y - moved.1), 1);
    }
    let now = place();
    let moved = (now.origin.x - was.origin.x, was.origin.y - now.origin.y);
    finger(UP, (from.0 + 60.0 - moved.0, from.1 + 40.0 - moved.1), 1);
    sleep(Duration::from_millis(500));
    let now = place();
    (now.origin.x - was.origin.x, was.origin.y - now.origin.y)
}

/// A pointer that rests on green brings up the menu of macOS for placing an app.
fn go_away() {
    finger(MOVED, (500.0, 500.0), 0);
    sleep(Duration::from_millis(500));
}

fn double_click_does(what: &str) {
    let mut set = Command::new("defaults");
    set.args(["write", "-g", "AppleActionOnDoubleClick", what]);
    assert!(set.status().expect("it runs").success());
    sleep(Duration::from_millis(500));
}

/// On the map.
pub fn the_line() {
    let is_large = || mac(|window| window.isZoomed());
    let is_away = || mac(|window| window.isMiniaturized());
    let fills = || {
        mac(|window| {
            window
                .styleMask()
                .contains(objc2_app_kit::NSWindowStyleMask::FullScreen)
        })
    };
    let becomes = |what: &str, is: &dyn Fn() -> bool, so: bool| {
        at_last(what, || (is() == so).then_some(()));
        sleep(Duration::from_millis(1500));
    };
    let light = |which: usize| {
        let at = mac(lights)[which];
        (at.origin.x + 7.0, 26.0)
    };
    stands("at the start");
    // A narrow screen takes some of the width.
    assert_eq!(place().size.height, 672.0);

    // Nobody sees them elsewhere: they are back in the same call.
    for (width, height) in [(420.0, 560.0), (760.0, 600.0), (900.0, 640.0)] {
        let there = mac(move |window| {
            let was = window.frame();
            let top = was.origin.y + was.size.height;
            let to = NSPoint::new(was.origin.x, top - height);
            window.setFrame_display(NSRect::new(to, NSSize::new(width, height)), true);
            lights(window)
        });
        assert!(stand_right(there), "{width}: {there:?}");
        stands("in another size");
    }
    for name in ["NSAppearanceNameDarkAqua", "NSAppearanceNameAqua"] {
        mac(move |_| {
            let name = NSString::from_str(name);
            // SAFETY: This is the main thread, and there is a look with each of these names.
            unsafe {
                let look: *mut AnyObject = msg_send![class!(NSAppearance), appearanceNamed: &*name];
                let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
                let _: () = msg_send![app, setAppearance: look];
            }
        });
        let is_dark = name.contains("Dark");
        until("the app follows", move |d| {
            let app = d.app.upgrade().expect("a window");
            app.global::<Look>().get_dark() == is_dark
        });
        stands("in other colours");
        go_away();
    }
    for (chosen, is_dark) in [("dark", true), ("system", false)] {
        in_window(move |d| d.all["settings"]["look"] = chosen.into());
        sleep(Duration::from_millis(300));
        assert_eq!(are_on_dark(), is_dark, "{chosen}");
        stands("with a look of its own");
    }
    // Slate is dark in the light look, too, but it reaches them only in a narrow app.
    for (what, open, width, is_dark) in [
        ("slate", Open::Settings, 900.0, false),
        ("slate, just wide", Open::Settings, 741.0, false),
        ("slate, just narrow", Open::Settings, 740.0, true),
        ("slate, wide again", Open::Settings, 900.0, false),
        ("connecting", Open::Pair(Step::First), 900.0, true),
        ("the map, narrow", Open::Map, 700.0, false),
        ("the map", Open::Map, 900.0, false),
    ] {
        in_window(move |d| {
            d.all["settings"]["colour"] = "slate".into();
            d.open = open;
        });
        // Past `in_window`, which would draw the page again: the new width has to be enough.
        let _ = slint::invoke_from_event_loop(move || {
            let app = DESK.with_borrow(|desk| desk.as_ref()?.app.upgrade());
            let window = of_macos(&app.expect("a window"));
            let mut frame = window.frame();
            frame.size.width = width;
            window.setFrame_display(frame, true);
        });
        sleep(Duration::from_millis(500));
        let is_dark = is_dark && available!(macos = 26.0);
        assert_eq!(are_on_dark(), is_dark, "the ground of {what}");
        // app.slint has the same width: from there on the page is as wide as the app.
        let (is_page, wide) = look(|d| {
            let app = d.app.upgrade().expect("a window");
            (app.get_page() == Page::Side, app.get_picture_width())
        });
        assert_eq!(wide > 400.0, is_page && width <= 740.0, "{what}: {wide}");
        stands(what);
    }

    // At the edge of the screen macOS holds it back a little.
    mac(|window| window.setFrameOrigin(NSPoint::new(60.0, 90.0)));
    let settings = (place().size.width - 35.0, 26.0);
    assert_eq!(pull(settings), (0.0, 0.0), "a button of ours moves the app");
    let moved = pull(FREE);
    assert!(
        moved.0 > 40.0 && moved.1 > 20.0,
        "our line moves it: {moved:?}"
    );
    assert!(look(|d| d.open == Open::Map));

    let small = place();
    double_click_does("None");
    click(FREE, 2);
    sleep(Duration::from_secs(1));
    assert!(!is_large() && !is_away() && place() == small);
    double_click_does("Maximize");
    click(FREE, 2);
    becomes("large by a double click", &is_large, true);
    stands("as large as the screen");
    click(FREE, 2);
    becomes("small by a double click", &is_large, false);
    assert_eq!(place(), small);
    let back = || {
        sleep(Duration::from_secs(1));
        // On GitHub's Intel machine with macOS 26 no program is told that it went to the Dock or came back, so the test leaves
        // that step out there.
        let is_told = (0..50).any(|_| {
            sleep(Duration::from_millis(100));
            mac(|window| {
                let state = window.occlusionState();
                !state.contains(objc2_app_kit::NSWindowOcclusionState::Visible)
            })
        });
        assert!(
            is_told || cfg!(target_arch = "x86_64"),
            "it is in the Dock, and macOS says it can be seen"
        );
        mac(|window| window.deminiaturize(None));
        if is_told {
            // A question may be there by then that nobody has read.
            at_last("it rests", || {
                let rests = |d: &Desk| {
                    let app = d.app.upgrade().expect("a window");
                    app.global::<Do>().invoke_waits(false)
                };
                look(rests).then_some(())
            });
        } else {
            println!("LEFT OUT: here no program is told that it went to the Dock or came back");
        }
        becomes("it is back", &is_away, false);
        stands("back from the Dock");
    };
    double_click_does("Minimize");
    click(FREE, 2);
    becomes("put away by a double click", &is_away, true);
    back();
    click(light(YELLOW), 1);
    becomes("put away", &is_away, true);
    back();

    // Whoever closes it twice has not read what the first time asks.
    let red = on_screen(light(RED));
    event(MOVED, red, 0);
    // Past `in_window`, which would draw the page again, without the question.
    let _ = slint::invoke_from_event_loop(|| {
        let app = DESK.with_borrow(|desk| desk.as_ref()?.app.upgrade());
        let app = app.expect("a window");
        app.set_question("Really?".into());
        app.invoke_turned();
    });
    sleep(Duration::from_millis(50));
    event(DOWN, red, 1);
    event(UP, red, 1);
    sleep(Duration::from_secs(1));
    assert!(
        look(|d| d.app.upgrade().expect("a window").window().is_visible()),
        "it closed over a question"
    );

    // On GitHub's Intel computers with macOS 26 no program gets there, not even a plain one of its own kind.
    let version = Command::new("sw_vers").arg("-productVersion").output();
    let version = version.expect("sw_vers").stdout;
    if cfg!(target_arch = "x86_64") && version.starts_with(b"26.") {
        println!("FULL SCREEN NOT TRIED on an Intel Mac with macOS 26");
        return;
    }
    click(light(GREEN), 1);
    go_away();
    becomes("full screen", &fills, true);
    let app_knows = |d: &Desk| d.app.upgrade().expect("a window").window().is_fullscreen();
    until("the app knows it", app_knows);
    sleep(Duration::from_secs(3));
    // There it does nothing, and nothing later.
    double_click_does("Maximize");
    click(FREE, 2);
    sleep(Duration::from_secs(1));
    // While macOS still goes in, it does not hear that it should go out.
    let is_back = (0..5).any(|_| {
        mac(|window| window.toggleFullScreen(None));
        sleep(Duration::from_secs(3));
        !fills()
    });
    assert!(is_back, "it stays in full screen");
    until("the app knows that, too", move |d| !app_knows(d));
    stands("after full screen");
    assert_eq!(place(), small);
}

/// From any page, and the last thing: it ends the app.
pub fn red_closes() {
    // What macOS asked before may lie over it.
    mac(|window| {
        window.setFrameOrigin(NSPoint::new(60.0, 90.0));
        window.orderFrontRegardless();
    });
    sleep(Duration::from_millis(500));
    click((26.0, 26.0), 1);
    at_last("red closes it", || {
        CLOSED.load(Ordering::Relaxed).then_some(())
    });
}
