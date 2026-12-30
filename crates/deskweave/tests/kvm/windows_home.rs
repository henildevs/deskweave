// SPDX-License-Identifier: GPL-3.0-only

//! What else brings the pointer home, or keeps it there, and what must not. The hand and the other computer are those of
//! `windows_drives.rs`.

use std::sync::atomic::AtomicU64;
use windows_sys::Win32::Graphics::Gdi::{
    ChangeDisplaySettingsW, DEVMODEW, DISP_CHANGE_SUCCESSFUL, EnumDisplaySettingsW,
};

use windows_sys::Win32::System::Threading::{
    GR_GDIOBJECTS, GR_USEROBJECTS, GetGuiResources, GetProcessHandleCount,
    PROCESS_QUERY_INFORMATION,
};

use super::*;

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

/// How long the other program needs for a key, in milliseconds.
static OTHER_IS_SLOW: AtomicU64 = AtomicU64::new(0);

unsafe extern "system" fn on_other_key(code: i32, what: WPARAM, event: LPARAM) -> LRESULT {
    sleep(ms(OTHER_IS_SLOW.load(SeqCst)));
    // SAFETY: the arguments as they came.
    unsafe { CallNextHookEx(null_mut(), code, what, event) }
}

unsafe extern "system" fn on_other_step(code: i32, what: WPARAM, event: LPARAM) -> LRESULT {
    // SAFETY: the arguments as they came.
    unsafe { CallNextHookEx(null_mut(), code, what, event) }
}

/// Another program that hears all input, such as one for shortcuts, and puts its hooks in anew so often.
struct OtherHooks(Arc<AtomicBool>, Option<JoinHandle<()>>);

impl OtherHooks {
    fn new(every: Duration) -> Self {
        let is_over = Arc::new(AtomicBool::new(false));
        let ends = Arc::clone(&is_over);
        let (tell, told) = mpsc::channel();
        // SAFETY: the functions have the types that Windows asks for, all hooks are taken out on this thread, and zero
        // is a valid value for each part of a message.
        let thread = std::thread::spawn(move || unsafe {
            let put_in = || {
                let program = GetModuleHandleW(null());
                [
                    SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_other_key), program, 0),
                    SetWindowsHookExW(WH_MOUSE_LL, Some(on_other_step), program, 0),
                ]
            };
            let mut hooks = put_in();
            tell.send(hooks.iter().all(|hook| !hook.is_null()))
                .expect("the test waits");
            let (mut since, mut message) = (Instant::now(), zeroed());
            while !ends.load(SeqCst) {
                // The hooks are called in here.
                while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {}
                if since.elapsed() > every {
                    let new = put_in();
                    // What is on its way to the old ones. So this program lets nothing past by itself.
                    let how = PM_NOREMOVE | PM_QS_SENDMESSAGE;
                    PeekMessageW(&mut message, null_mut(), 0, 0, how);
                    for old in std::mem::replace(&mut hooks, new) {
                        UnhookWindowsHookEx(old);
                    }
                    since = Instant::now();
                }
                MsgWaitForMultipleObjects(0, null(), 0, 1, QS_ALLINPUT);
            }
            for hook in hooks {
                UnhookWindowsHookEx(hook);
            }
        });
        assert_eq!(told.recv(), Ok(true), "the other program has hooks");
        Self(is_over, Some(thread))
    }
}

impl Drop for OtherHooks {
    fn drop(&mut self) {
        self.0.store(true, SeqCst);
        let _ = self.1.take().map(JoinHandle::join);
    }
}

/// If two programs put in new hooks, events get past both. So we do that only when ours are lost.
#[test]
fn another_program_with_new_hooks_all_the_time_loses_nothing() {
    let Some(_guard) = on_windows("windows_home_hooks") else {
        return;
    };
    let mut daemon = start();
    let _plain = Plain::new();
    let screen = Screen::open();
    let there = There::new(&daemon);
    for (slow, every) in [(3, 100), (0, 20), (3, 450), (3, 1000)] {
        const ROUNDS: usize = 500;
        OTHER_IS_SLOW.store(slow, SeqCst);
        let other = OtherHooks::new(ms(every));
        screen.settle();
        there.enter();
        let before = there.stands_at();
        for _ in 0..ROUNDS {
            step(2, -1);
            tap(0x1E);
            // With more keys than fit into its list, the daemon brings the pointer home.
            sleep(ms(2));
        }
        there.goes(before, (2.0 * ROUNDS as f64, -(ROUNDS as f64)));
        let got = there.takes();
        let is_right =
            |(at, event): (usize, &String)| *event == ["key 30 down", "key 30 up"][at % 2];
        println!("slow {slow}, each {every} ms: {} keys", got.len());
        assert!(got.len() == 2 * ROUNDS && got.iter().enumerate().all(is_right));
        screen.gets(&[]);
        assert_eq!(pointer(), (size().0 / 2, size().1 / 2));
        there.gives_back(0.5);
        is_free();
        drop(other);
    }
    let log = daemon.stderr_text();
    assert!(!log.contains("a hook is lost"), "none was lost");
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

/// The service puts it back within 500 ms. Here the pointer is moved between two steps, and then each step and each click
/// counts once. [`another_process_that_moves_the_pointer`] is harder.
#[test]
fn another_program_that_moves_the_pointer_costs_no_step() {
    let Some(_guard) = on_windows("windows_home_moved") else {
        return;
    };
    let mut daemon = start();
    let _plain = Plain::new();
    let there = There::new(&daemon);
    let middle = (size().0 / 2, size().1 / 2);
    there.enter();
    // Before, 9 of 10 rounds were wrong.
    for round in 0..15 {
        let before = there.stands_at();
        put_pointer(size().0 - 10, size().1 / 4);
        let (since, mut count) = (Instant::now(), 0);
        while since.elapsed() < ms(700) {
            steps(1, 1, 0);
            if count % 10 == 0 {
                click_here(MOUSEEVENTF_LEFTDOWN, 0);
                click_here(MOUSEEVENTF_LEFTUP, 0);
            }
            count += 1;
            sleep(ms(1));
        }
        there.goes(before, (f64::from(count), 0.0));
        let clicks = there.takes();
        let is_right =
            |(at, event): (usize, &String)| *event == ["button 272 down", "button 272 up"][at % 2];
        println!("{round}: {count} steps, {} clicks", clicks.len() / 2);
        assert_eq!(clicks.len(), 2 * (count as usize).div_ceil(10));
        assert!(clicks.iter().enumerate().all(is_right));
        assert_eq!(pointer(), middle, "it was put back");
    }
    there.gives_back(0.5);
    is_free();
    assert_eq!(daemon.stop().code(), Some(0));
}

/// Set for the program that moves the pointer.
const MOVES: &str = "DESKWEAVE_TEST_MOVES";

/// Where it puts the pointer.
fn far_place() -> (i32, i32) {
    (size().0 * 7 / 8, size().1 / 4)
}

/// Not a test: with [`MOVES`] this is the other program of the next one.
#[test]
fn moves_the_pointer() {
    while std::env::var_os(MOVES).is_some() {
        put_pointer(far_place().0, far_place().1);
        sleep(ms(900));
    }
}

/// Only another process shows it: Windows then counts the next step from the old place, and already tells the new one.
#[test]
fn another_process_that_moves_the_pointer() {
    let Some(_guard) = on_windows("windows_home_process") else {
        return;
    };
    let mut daemon = start();
    let _plain = Plain::new();
    let there = There::new(&daemon);
    there.enter();
    let before = there.stands_at();
    let mut other = Command::new(std::env::current_exe().expect("this program"))
        .args(["--exact", "by_windows::drives::home::moves_the_pointer"])
        .env(MOVES, "1")
        // Its lines would get between those of the tests, which CI counts.
        .stdout(std::process::Stdio::null())
        .spawn()
        .expect("start");
    let (since, mut count, mut moved) = (Instant::now(), 0, 0);
    let mut was_far = false;
    while since.elapsed() < ms(18_000) {
        steps(1, 1, 0);
        count += 1;
        let is_far = pointer() == far_place();
        moved += i32::from(is_far && !was_far);
        was_far = is_far;
        sleep(ms(1));
    }
    other.kill().expect("it runs");
    other.wait().expect("it ends");
    let now = there.stands_at();
    let wrong = (now.0 - before.0 - f64::from(count), now.1 - before.1);
    println!("moved {moved} times, {count} steps, wrong by {wrong:?}");
    assert!(moved >= 10, "moved {moved} times");
    // What stays: Windows may count from the new place and tell nobody of it yet. Then the pointer over there goes as far as
    // this one was moved. Seen in 0 to 11 of 100 moves, most when the computer is busy. Nothing else may be wrong.
    let far = (far_place().0 - size().0 / 2, far_place().1 - size().1 / 2);
    let times = (wrong.0 / f64::from(far.0)).round();
    assert_eq!(wrong, (times * f64::from(far.0), times * f64::from(far.1)));
    assert!(
        (0.0..=f64::from(moved) / 2.0).contains(&times),
        "{times} times"
    );
    sleep(ms(600));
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
        mouse_input(place, 20000, 12000, finger);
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
    assert_eq!(last_end(&daemon), "places_home");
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

/// Whether the window of the daemon that hides the pointer is at this place.
fn shade_has((x, y): (i32, i32)) -> bool {
    let class = wide("deskweaved input");
    let mut at = RECT::default();
    // SAFETY: the name ends with a zero, and the place is ours to write.
    let is_there = unsafe {
        let shade = FindWindowW(class.as_ptr(), null());
        !shade.is_null() && GetWindowRect(shade, &mut at) != 0
    };
    is_there && (at.left..at.right).contains(&x) && (at.top..at.bottom).contains(&y)
}

#[test]
fn another_resolution_while_the_pointer_is_away() {
    let Some(_guard) = on_windows("windows_home_size") else {
        return;
    };
    let mut daemon = start();
    let _plain = Plain::new();
    // Else a screen of Windows itself may lie over all, such as the start menu, and that shows the pointer.
    let _screen = Screen::open();
    let there = There::new(&daemon);
    let before = size();
    there.enter();
    let other = OtherSize::new();
    wait_until("the size is another one", || size() != before);
    wait_until("the pointer is in the new middle", || {
        pointer() == (size().0 / 2, size().1 / 2) && !is_shown()
    });
    wait_until("the small window is under it", || shade_has(pointer()));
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
