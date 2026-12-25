// SPDX-License-Identifier: GPL-3.0-only

//! What else brings the pointer home, or keeps it there, and what must not. The hand and the other computer are those of
//! `windows_drives.rs`.

use windows_sys::Win32::Graphics::Gdi::{
    ChangeDisplaySettingsW, DEVMODEW, DISP_CHANGE_SUCCESSFUL, EnumDisplaySettingsW,
};
use windows_sys::Win32::System::Threading::{
    GR_GDIOBJECTS, GR_USEROBJECTS, GetGuiResources, GetProcessHandleCount,
    PROCESS_QUERY_INFORMATION,
};

use super::*;

/// The daemon asks its thread for a sign of life with this, and then the thread puts in new hooks.
const ASK: u32 = WM_APP + 3;
/// What the panel sends when somebody uses our icon.
const ICON: u32 = WM_APP + 2;

/// Mouse input as Windows gives it, `dx` and `dy` steps or a place.
fn mouse_input(flags: u32, dx: i32, dy: i32, extra: usize) {
    // SAFETY: zero is a valid value for each number in it, and one event of the size that is named is sent.
    unsafe {
        let mut input: INPUT = zeroed();
        input.r#type = INPUT_MOUSE;
        let mouse = &mut input.Anonymous.mi;
        (mouse.dx, mouse.dy, mouse.dwFlags, mouse.dwExtraInfo) = (dx, dy, flags, extra);
        assert_eq!(SendInput(1, &input, size_of::<INPUT>() as i32), 1);
    }
}

fn last_end(daemon: &DaemonGuard) -> Value {
    get_kvm_status(daemon)["lastEnd"]["why"].clone()
}

/// New hooks take the place of the old ones all the time, and that is where something could get past them.
#[test]
fn new_hooks_let_nothing_past() {
    let Some(_guard) = on_windows("windows_home_hooks") else {
        return;
    };
    let mut daemon = start();
    let _plain = Plain::new();
    let screen = Screen::open();
    let there = There::new(&daemon);
    screen.settle();
    there.enter();
    let before = there.stands_at();
    let window = input_window();
    const ROUNDS: usize = 1500;
    let asks = std::sync::atomic::AtomicUsize::new(0);
    meanwhile(
        || {
            assert!(sends(window, ASK));
            asks.fetch_add(1, SeqCst);
            // Else the questions of the daemon would find no room.
            sleep(Duration::from_micros(200));
        },
        || {
            for _ in 0..ROUNDS {
                step(2, -1);
                tap(0x1E);
                // With more keys than fit into its list, the daemon brings the pointer home.
                sleep(ms(1));
            }
        },
    );
    println!("{} times new hooks", asks.load(SeqCst));
    there.goes(before, (2.0 * ROUNDS as f64, -(ROUNDS as f64)));
    let got = there.takes();
    let is_right = |(at, event): (usize, &String)| *event == ["key 30 down", "key 30 up"][at % 2];
    assert!(got.len() == 2 * ROUNDS && got.iter().enumerate().all(is_right));
    screen.gets(&[]);
    assert_eq!(pointer(), (size().0 / 2, size().1 / 2));
    there.gives_back(0.5);
    is_free();
    assert_eq!(daemon.stop().code(), Some(0));
}

#[test]
fn a_very_fast_mouse_loses_no_step() {
    let Some(_guard) = on_windows("windows_home_fast") else {
        return;
    };
    let mut daemon = start();
    let _plain = Plain::new();
    let there = There::new(&daemon);
    there.enter();
    for (each, rounds) in [(1, 1000), (8, 1000), (1000, 5)] {
        let before = there.stands_at();
        for _ in 0..rounds {
            steps(each, 1, 0);
            sleep(ms(1));
        }
        there.goes(before, ((each * rounds) as f64, 0.0));
    }
    there.gives_back(0.5);
    is_free();
    assert_eq!(daemon.stop().code(), Some(0));
}

/// They tell places here, which mean nothing over there.
#[test]
fn fingers_and_mice_that_tell_places() {
    let Some(_guard) = on_windows("windows_home_places") else {
        return;
    };
    let mut daemon = start();
    let _plain = Plain::new();
    let there = There::new(&daemon);
    let place = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE;
    there.enter();
    let before = there.stands_at();
    for finger in [0xFF51_5700, 0xFF51_5783] {
        mouse_input(place, 9000, 9000, finger);
        mouse_input(MOUSEEVENTF_LEFTDOWN, 0, 0, finger);
        mouse_input(MOUSEEVENTF_LEFTUP, 0, 0, finger);
    }
    // The next one is a hand at the mouse.
    step(5, 5);
    there.goes(before, (5.0, 5.0));
    assert_eq!(there.takes(), [""; 0]);
    assert!(there.got().is_driven);

    mouse_input(place, 9000, 9000, 0);
    mouse_input(place, 12000, 9000, 0);
    wait_until("the pointer is home", || !there.got().is_driven);
    assert_eq!(last_end(&daemon), "lost");
    wait_until("the pointer is at the edge", || pointer().0 >= size().0 - 3);
    is_free();
    there.enter();
    there.gives_back(0.5);
    assert_eq!(daemon.stop().code(), Some(0));
}

#[test]
fn nothing_crosses_while_our_own_menu_is_open() {
    let Some(_guard) = on_windows("windows_home_menu") else {
        return;
    };
    let mut daemon = DaemonGuard::start(DaemonOptions {
        allow: &["control"],
        icon: true,
        ..DaemonOptions::default()
    });
    let _plain = Plain::new();
    let _screen = Screen::open();
    let there = There::new(&daemon);
    let class = wide("deskweaved");
    // SAFETY: the name ends with a zero.
    let hidden = unsafe { FindWindowW(class.as_ptr(), null()) } as isize;
    assert_ne!(hidden, 0);
    let says = |message, what, place| {
        // SAFETY: only numbers go over.
        let is_sent = unsafe { PostMessageW(hidden as HWND, message, what, place) };
        assert_ne!(is_sent, 0);
    };
    let is_open = || {
        let class = wide("#32768");
        let mut owner = 0;
        // SAFETY: the name ends with a zero, and the number is ours to write.
        unsafe {
            let menu = FindWindowW(class.as_ptr(), null());
            GetWindowThreadProcessId(menu, &mut owner);
        }
        Some(owner) == daemon.pid()
    };
    for _ in 0..3 {
        // The place is on the screen.
        says(ICON, 300 | 300 << 16, WM_CONTEXTMENU as isize);
        wait_until("the menu is open", is_open);
        there.stays_home("the menu is open");
        says(WM_KEYDOWN, VK_ESCAPE.into(), 0);
        wait_until("the menu is closed", || !is_open());
        // Nobody has to click first, whichever program is in front now.
        there.enter();
        tap(0x1E);
        assert_eq!(there.takes(), ["key 30 down", "key 30 up"]);
        there.gives_back(0.5);
    }
    assert_eq!(daemon.stop().code(), Some(0));
}

/// The screen has another resolution until this is dropped.
struct OtherSize;

impl OtherSize {
    fn new() -> Self {
        let now = size();
        // SAFETY: zero is a valid value for each number in it, and its size is named.
        unsafe {
            let mut mode: DEVMODEW = zeroed();
            mode.dmSize = size_of::<DEVMODEW>() as u16;
            let mut number = 0;
            while EnumDisplaySettingsW(null(), number, &mut mode) != 0 {
                if (mode.dmPelsWidth as i32, mode.dmPelsHeight as i32) != now
                    && ChangeDisplaySettingsW(&mode, 0) == DISP_CHANGE_SUCCESSFUL
                {
                    println!("{now:?} becomes {:?}", size());
                    return Self;
                }
                number += 1;
            }
        }
        panic!("this screen has only one resolution");
    }
}

impl Drop for OtherSize {
    fn drop(&mut self) {
        // SAFETY: nothing means the one from before.
        unsafe { ChangeDisplaySettingsW(null(), 0) };
    }
}

#[test]
fn another_resolution_while_the_pointer_is_away() {
    let Some(_guard) = on_windows("windows_home_size") else {
        return;
    };
    let mut daemon = start();
    let _plain = Plain::new();
    let there = There::new(&daemon);
    let before = size();
    there.enter();
    let other = OtherSize::new();
    wait_until("the size is another one", || size() != before);
    wait_until("the pointer is in the new middle", || {
        pointer() == (size().0 / 2, size().1 / 2) && !is_shown()
    });
    let way = there.stands_at();
    for _ in 0..20 {
        step(10, 0);
    }
    there.goes(way, (200.0, 0.0));
    there.gives_back(0.5);
    is_free();
    there.enter();
    drop(other);
    wait_until("the size is that from before", || size() == before);
    there.gives_back(0.5);
    is_free();
    assert_eq!(daemon.stop().code(), Some(0));
}

/// Handles, pictures and windows of the daemon.
fn things_of(daemon: &DaemonGuard) -> [u32; 3] {
    let id = daemon.pid().expect("it runs");
    // SAFETY: the process is one that this program has started, and the number is ours to write.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_INFORMATION, 0, id);
        assert!(!process.is_null());
        let mut handles = 0;
        assert_ne!(GetProcessHandleCount(process, &mut handles), 0);
        let [pictures, windows] =
            [GR_GDIOBJECTS, GR_USEROBJECTS].map(|kind| GetGuiResources(process, kind));
        CloseHandle(process);
        [handles, pictures, windows]
    }
}

/// 50 times in CI, and 1000 times when it was built: `DESKWEAVE_TEST_CROSSINGS`.
#[test]
fn many_crossings_leave_nothing_behind() {
    let Some(_guard) = on_windows("windows_home_many") else {
        return;
    };
    let rounds = std::env::var("DESKWEAVE_TEST_CROSSINGS").ok();
    let rounds = rounds.map_or(50, |rounds| rounds.parse().expect("a number"));
    let mut daemon = start();
    let _plain = Plain::new();
    let there = There::new(&daemon);
    let crosses = |count: u32| {
        for _ in 0..count {
            there.enter();
            // As after each half second.
            assert!(sends(input_window(), ASK));
            there.gives_back(0.5);
        }
        things_of(&daemon)
    };
    // The first ones load libraries.
    let before = crosses(10);
    let after = crosses(rounds);
    println!("{before:?} and after {rounds} crossings {after:?}");
    let is_same = before.iter().zip(after).all(|(b, a)| a < b + 20);
    assert!(before[2] > 0 && is_same, "{before:?} {after:?}");
    assert_eq!(daemon.stop().code(), Some(0));
}
