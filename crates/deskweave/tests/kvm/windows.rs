// SPDX-License-Identifier: GPL-3.0-only

//! Another computer moves, clicks and types on a real Windows desktop, through the whole daemon. A window of our own
//! says what programs get. It moves the real pointer, so it runs only when asked: in CI, alone.

use std::collections::VecDeque;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, mpsc};
use std::thread::JoinHandle;

use deskweave::kvm::windows::MARK;
use windows_sys::Win32::Foundation::{GENERIC_ALL, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, CreateDesktopW, DESKTOP_SWITCHDESKTOP, HDESK, OpenInputDesktop, SwitchDesktop,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::*;

#[path = "windows_drives.rs"]
mod drives;

const LEFT: u16 = 272;
const RIGHT: u16 = 273;
const SHIFT: u16 = 42;
const ALT_GR: u16 = 100;
const A: u16 = 30;
const CAPS_LOCK: u16 = 58;
const PAD_4: u16 = 75;

/// What the window got: key and character with their numbers, buttons, and turns of the wheel.
static GOT: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
const SET_LAYOUT: u32 = WM_APP;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

unsafe extern "system" fn on_message(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let units = (wparam >> 16) as i16;
    let key = |what| format!("{what} {wparam:02X}");
    let seen = match message {
        // Windows joins presses of a key that nobody has read yet, and says how many they were.
        WM_KEYDOWN | WM_SYSKEYDOWN if lparam & 0xFFFF > 1 => key("several at once"),
        WM_KEYDOWN | WM_SYSKEYDOWN if lparam & (1 << 30) != 0 => key("again"),
        WM_KEYDOWN | WM_SYSKEYDOWN => key("down"),
        WM_KEYUP | WM_SYSKEYUP => key("up"),
        WM_CHAR => key("char"),
        WM_LBUTTONDOWN => "main down".to_owned(),
        WM_LBUTTONUP => "main up".to_owned(),
        WM_RBUTTONDOWN => "menu down".to_owned(),
        WM_RBUTTONUP => "menu up".to_owned(),
        WM_MBUTTONDOWN => "middle down".to_owned(),
        WM_XBUTTONDOWN => format!("side {units}"),
        WM_MOUSEWHEEL => format!("wheel {units}"),
        WM_MOUSEHWHEEL => format!("sideways {units}"),
        // SAFETY: the number of a layout that the test has loaded, on the thread of the window.
        SET_LAYOUT => return unsafe { ActivateKeyboardLayout(wparam as HKL, 0) } as LRESULT,
        // SAFETY: the message as it came.
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    };
    // SAFETY: takes nothing. Windows makes characters itself, and the Ctrl of AltGr: those carry no mark.
    let ours = message == WM_CHAR || unsafe { GetMessageExtraInfo() } as usize == MARK;
    let note = if ours { "" } else { " without the mark" };
    GOT.lock().unwrap().push_back(seen + note);
    0
}

/// A window in front, with a thread of its own. It goes when this is dropped.
struct Screen {
    window: isize,
    thread: Option<JoinHandle<()>>,
}

impl Screen {
    fn open() -> Self {
        let (tell, told) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            // SAFETY: the texts and the class live as long as the calls, and everything belongs to this thread.
            unsafe {
                let name = wide("WeaveTestDriven");
                let class = WNDCLASSW {
                    lpfnWndProc: Some(on_message),
                    hInstance: GetModuleHandleW(null()),
                    lpszClassName: name.as_ptr(),
                    ..zeroed()
                };
                RegisterClassW(&class);
                let window = CreateWindowExW(
                    WS_EX_TOPMOST,
                    name.as_ptr(),
                    name.as_ptr(),
                    WS_POPUP | WS_VISIBLE,
                    100,
                    100,
                    400,
                    400,
                    null_mut(),
                    null_mut(),
                    class.hInstance,
                    null(),
                );
                SetForegroundWindow(window);
                tell.send(window as isize).expect("the test waits");
                let mut message = zeroed();
                while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                    if IsWindow(window) == 0 {
                        break;
                    }
                }
            }
        });
        let window = told.recv().expect("a window");
        let screen = Self {
            window,
            thread: Some(thread),
        };
        // Windows often does not let a program come to the front by itself, but by a click. The start menu may lie over
        // all: Esc closes it.
        let deadline = Instant::now() + common::WAIT_TIMEOUT;
        // SAFETY: it only asks.
        while unsafe { GetForegroundWindow() } as isize != window {
            assert!(Instant::now() < deadline, "in front is {}", front());
            // SAFETY: only numbers go over.
            unsafe {
                // Again each time: a click does not help if the window lies behind another one.
                SetForegroundWindow(window as HWND);
                by_hand(VK_ESCAPE, 0);
                by_hand(VK_ESCAPE, KEYEVENTF_KEYUP);
                if WindowFromPoint(POINT { x: 300, y: 300 }) as isize == window {
                    SetCursorPos(300, 300);
                    mouse_event(MOUSEEVENTF_LEFTDOWN, 0, 0, 0, 0);
                    mouse_event(MOUSEEVENTF_LEFTUP, 0, 0, 0, 0);
                }
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        screen.settle();
        screen
    }

    /// Forgets what came so far. When this key has come, all that was before it has come, too.
    fn settle(&self) {
        by_hand(VK_F24, 0);
        by_hand(VK_F24, KEYEVENTF_KEYUP);
        gets_up("87");
        GOT.lock().unwrap().clear();
    }

    fn set_layout(&self, name: &str) {
        let name = wide(name);
        // SAFETY: the name ends with a zero. The window takes the message on its thread, within 5 s.
        let done = unsafe {
            let layout = LoadKeyboardLayoutW(name.as_ptr(), 0);
            assert!(!layout.is_null(), "no such layout");
            let (window, wait) = (self.window as HWND, SMTO_ABORTIFHUNG);
            let mut before = 0;
            SendMessageTimeoutW(
                window,
                SET_LAYOUT,
                layout as usize,
                0,
                wait,
                5000,
                &mut before,
            );
            before
        };
        assert_ne!(done, 0, "the layout is not set");
        // Coming from a layout with AltGr, Windows lets go of the Ctrl that belongs to it.
        self.settle();
    }

    /// All that is in `want` has come, in this order, and nothing else.
    #[track_caller]
    fn gets(&self, want: &[&str]) {
        let deadline = Instant::now() + common::WAIT_TIMEOUT;
        while GOT.lock().unwrap().len() < want.len() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let got: Vec<String> = GOT.lock().unwrap().drain(..).collect();
        assert_eq!(got, want, "in front: {}", front());
    }
}

/// The window of the test hears that this key was let go.
#[track_caller]
fn gets_up(number: &str) {
    let text = format!("up {number}");
    let deadline = Instant::now() + common::WAIT_TIMEOUT;
    while !GOT.lock().unwrap().iter().any(|got| got.starts_with(&text)) {
        assert!(
            Instant::now() < deadline,
            "{text} is missing, in front: {}",
            front()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Which window has the keyboard, for the words of a test that fails.
fn front() -> String {
    let mut name = [0; 100];
    // SAFETY: the list has the length that is named.
    let len = unsafe { GetClassNameW(GetForegroundWindow(), name.as_mut_ptr(), 100) };
    let name = String::from_utf16_lossy(&name[..len as usize]);
    format!(
        "{name:?} of program {}, this is {}",
        in_front(),
        std::process::id()
    )
}

impl Drop for Screen {
    fn drop(&mut self) {
        // SAFETY: only a number goes over; `WM_CLOSE` ends the window on its own thread.
        unsafe { PostMessageW(self.window as HWND, WM_CLOSE, 0, 0) };
        let _ = self.thread.take().map(JoinHandle::join);
    }
}

fn is_down(key: u16) -> bool {
    // SAFETY: only asks.
    unsafe { GetAsyncKeyState(key.into()) < 0 }
}

/// Every key and button that is down. 0 to 6 are the buttons, and 7 is nothing.
fn all_down() -> Vec<u16> {
    (1..=254).filter(|key| is_down(*key)).collect()
}

fn is_on(lock: u16) -> bool {
    // SAFETY: only asks.
    unsafe { GetKeyState(lock.into()) & 1 != 0 }
}

fn num_lock(on: bool) {
    if is_on(VK_NUMLOCK) != on {
        by_hand(VK_NUMLOCK, KEYEVENTF_EXTENDEDKEY);
        by_hand(VK_NUMLOCK, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP);
    }
}

fn pointer() -> (i32, i32) {
    let mut at = POINT { x: 0, y: 0 };
    // SAFETY: the place is ours to write.
    assert_ne!(unsafe { GetCursorPos(&mut at) }, 0);
    (at.x, at.y)
}

fn size() -> (i32, i32) {
    // SAFETY: only asks. GitHub's machines have one screen.
    unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
}

/// Somebody at this computer presses a key, or lets it go: input without the mark.
fn by_hand(key: u16, flags: u32) {
    // SAFETY: zero is a valid value for each number in it, and one event of the size that is named is sent.
    unsafe {
        let mut input: INPUT = zeroed();
        input.r#type = INPUT_KEYBOARD;
        input.Anonymous.ki.wVk = key;
        input.Anonymous.ki.dwFlags = flags;
        assert_eq!(SendInput(1, &input, size_of::<INPUT>() as i32), 1);
    }
}

/// The same by the place of the key, as a real keyboard does it: 0xE0.. for the later ones.
fn by_place(place: u16, flags: u32) {
    let later = u32::from(place > 0xFF) * KEYEVENTF_EXTENDEDKEY;
    // SAFETY: as in `by_hand`.
    unsafe {
        let mut input: INPUT = zeroed();
        input.r#type = INPUT_KEYBOARD;
        input.Anonymous.ki.wScan = place & 0xFF;
        input.Anonymous.ki.dwFlags = flags | later | KEYEVENTF_SCANCODE;
        assert_eq!(SendInput(1, &input, size_of::<INPUT>() as i32), 1);
    }
}

/// The other computer.
struct Driver {
    peer: PairedPeer,
    route: u32,
    seq: u32,
    moves: u32,
    way: (f64, f64),
}

impl Driver {
    fn new(daemon: &DaemonGuard) -> Self {
        let peer = PairedPeer::connect_and_pair(daemon, "7123456789abcdef0123456789abcdef");
        let driver = Self {
            peer,
            route: 0,
            seq: 0,
            moves: 0,
            way: (0.0, 0.0),
        };
        driver.may_drive(daemon);
        driver
    }

    fn may_drive(&self, daemon: &DaemonGuard) {
        wait_until("the backend is open", || {
            get_kvm_status(daemon)["backend"] == "windows"
        });
    }

    /// Over a new link, where the numbers of the routes start again.
    fn connect_again(&mut self, daemon: &DaemonGuard) {
        self.peer.connect_again(daemon);
        self.route = 0;
        self.may_drive(daemon);
    }

    fn enter(&mut self, edge: &str, position: f64) {
        self.route += 1;
        (self.seq, self.moves, self.way) = (0, 0, (0.0, 0.0));
        self.peer
            .enter_and_get_lane_port(self.route, edge, position);
        self.done();
    }

    fn enter_with_caps_lock(&mut self, on: impl Into<Value>) {
        self.route += 1;
        (self.seq, self.moves, self.way) = (0, 0, (0.0, 0.0));
        enter_with_caps_lock(&mut self.peer, self.route, &on.into());
    }

    fn say(&mut self, packet_type: &str, mut body: Value) {
        body["route"] = json!(self.route);
        let Value::Object(body) = body else {
            unreachable!()
        };
        self.peer.send_packet(&Packet::new(packet_type, body));
    }

    /// The other computer gives the pointer back, by itself.
    #[track_caller]
    fn is_given_back(&mut self, why: Option<&str>) {
        let back = self.peer.read_packet();
        assert_eq!(back.packet_type, packet::TYPE_KVM_RETURN);
        assert_eq!(back.body["route"], self.route);
        assert_eq!(back.body.get("why").and_then(Value::as_str), why);
    }

    #[track_caller]
    fn is_refused(&mut self, why: Option<&str>) {
        self.route += 1;
        self.say(
            packet::TYPE_KVM_ENTER,
            json!({"edge": "left", "position": 0.5}),
        );
        self.is_given_back(why);
    }

    /// The answer comes when everything before it was injected.
    fn done(&mut self) {
        self.say(packet::TYPE_KVM_PING, json!({}));
        assert_eq!(self.peer.read_packet().packet_type, packet::TYPE_KVM_PONG);
    }

    fn step(&mut self, dx: f64, dy: f64) {
        self.moves += 1;
        self.way = (self.way.0 + dx, self.way.1 + dy);
        let body = json!({"moveSeq": self.moves, "dx": self.way.0, "dy": self.way.1});
        self.say(packet::TYPE_KVM_MOVE, body);
    }

    fn event(&mut self, name: &str, what: Value) {
        self.seq += 1;
        let mut event =
            json!({"seq": self.seq, "moveSeq": self.moves, "fence": [self.way.0, self.way.1]});
        event[name] = what;
        self.say(packet::TYPE_KVM_EVENTS, json!({"events": [event]}));
    }

    fn key(&mut self, code: u16, pressed: bool) {
        self.event("key", json!({"code": code, "pressed": pressed}));
    }

    fn button(&mut self, code: u16, pressed: bool) {
        self.event("button", json!({"code": code, "pressed": pressed}));
    }

    fn click(&mut self, code: u16) {
        self.button(code, true);
        self.button(code, false);
    }

    /// Presses all, and lets go in the other order.
    fn chord(&mut self, codes: &[u16]) {
        codes.iter().for_each(|code| self.key(*code, true));
        codes.iter().rev().for_each(|code| self.key(*code, false));
    }

    /// From the middle of the left edge into the window.
    fn enter_window(&mut self) {
        self.enter("left", 0.5);
        self.goes_to_the_window();
    }

    /// The same after more than 2 s of silence: first the visit before is ended, and only then it is let in.
    fn enter_window_after_silence(&mut self) {
        let before = self.route;
        self.route += 1;
        (self.seq, self.moves, self.way) = (0, 0, (0.0, 0.0));
        self.peer.asks_to_enter(self.route, "left", 0.5);
        let ended = self.peer.read_packet();
        assert_eq!(ended.packet_type, packet::TYPE_KVM_RETURN);
        assert_eq!(ended.body["route"], before);
        self.peer.is_let_in();
        self.done();
        self.goes_to_the_window();
    }

    fn goes_to_the_window(&mut self) {
        self.step(299.0, f64::from(300 - pointer().1));
        self.done();
        assert_eq!(pointer(), (300, 300));
    }

    fn holds(&mut self, held: &[u16]) {
        self.key(SHIFT, true);
        self.key(A, true);
        self.button(LEFT, true);
        self.done();
        assert!(held.iter().all(|key| is_down(*key)), "not all is pressed");
    }
}

const HELD: [u16; 3] = [VK_LSHIFT, VK_A, VK_LBUTTON];

/// `None`: not asked for.
fn on_windows(test: &str) -> Option<std::sync::MutexGuard<'static, ()>> {
    let asked = require_specific(test, "windows");
    asked.then(|| KVM_LOCK.lock().unwrap_or_else(PoisonError::into_inner))
}

#[test]
fn the_pointer_gets_to_each_pixel_and_back_home() {
    let Some(_guard) = on_windows("windows_pixels") else {
        return;
    };
    let mut daemon = start_daemon();
    let mut driver = Driver::new(&daemon);
    let (width, height) = size();
    driver.enter("top", 0.25);
    assert_eq!(pointer(), (((width - 1) as f64 * 0.25).round() as i32, 1));
    driver.step(f64::from(-pointer().0), -1.0);
    driver.done();
    let mut wrong = Vec::new();
    for i in 1..width.max(height) {
        // It walks to the last pixel, and stays there.
        driver.step(1.0, 1.0);
        driver.done();
        let want = (i.min(width - 1), i.min(height - 1));
        if pointer() != want {
            wrong.push((pointer(), want));
        }
    }
    assert_eq!(wrong, []);

    // Parts of a pixel are not lost, in both directions, and there is no acceleration.
    driver.enter("left", 0.5);
    let start = pointer();
    for (count, by, want) in [
        (6, 0.25, 1),
        (6, 0.25, 3),
        (8, -0.25, 1),
        (1, 88.0, 89),
        (1, 10.0, 99),
    ] {
        for _ in 0..count {
            driver.step(by, 0.0);
        }
        driver.done();
        assert_eq!(pointer().0 - start.0, want, "{count} times {by}");
    }
    // Back out where it came in.
    for (edge, at, step) in [
        ("left", 0.25, (-9.0, 0.0)),
        ("right", 0.75, (9.0, 0.0)),
        ("bottom", 0.4, (0.0, 9.0)),
    ] {
        driver.enter(edge, at);
        let back = common::until_some("the pointer comes home", || {
            driver.step(step.0, step.1);
            driver.say(packet::TYPE_KVM_PING, json!({}));
            Some(driver.peer.read_packet()).filter(|p| p.packet_type == packet::TYPE_KVM_RETURN)
        });
        assert_eq!(back.body["route"], driver.route);
        let position = back.body["position"].as_f64().expect("a position");
        assert!((position - at).abs() < 0.01, "{edge}: {position}");
    }
    assert_eq!(daemon.stop().code(), Some(0));
}

#[test]
fn programs_get_the_buttons_and_the_wheel() {
    let Some(_guard) = on_windows("windows_buttons") else {
        return;
    };
    let mut daemon = start_daemon();
    let mut driver = Driver::new(&daemon);
    let screen = Screen::open();
    driver.enter_window();
    // SAFETY: takes a number. Put back below, and by `Drop` if the test fails.
    let swap = |on: i32| unsafe { SwapMouseButton(on) };
    struct Back;
    impl Drop for Back {
        fn drop(&mut self) {
            // SAFETY: takes a number.
            unsafe { SwapMouseButton(0) };
        }
    }
    let _back = Back;
    let both = ["main down", "main up", "menu down", "menu up"];
    for swapped in [0, 1] {
        swap(swapped);
        driver.click(LEFT);
        driver.click(RIGHT);
        screen.gets(&both);
    }
    swap(0);
    driver.click(274);
    driver.click(275);
    driver.click(276);
    screen.gets(&["middle down", "side 1", "side 2"]);
    let turn = |axis: &str, v120: i32| json!({"axis": axis, "v120": v120});
    // One after the other: what a busy program has not read yet, Windows joins into one.
    for (axis, v120, want) in [
        ("vertical", 120, "wheel -120"),
        ("vertical", -7, "wheel 7"),
        ("horizontal", 40, "sideways 40"),
    ] {
        driver.event("scroll", turn(axis, v120));
        screen.gets(&[want]);
    }
    // Fine steps of a touchpad: 40 of them are one notch, and a part of a unit waits.
    for (values, want) in [(&[10.0][..], "wheel -30"), (&[0.1; 4], "wheel -1")] {
        for value in values {
            driver.event("scrollSmooth", json!({"axis": "vertical", "value": value}));
        }
        screen.gets(&[want]);
    }
    driver.done();

    // What is left of a turn does not go over to the next session: 0.2 units from above, and 0.6 each time here.
    let part = json!({"axis": "vertical", "value": 0.2});
    driver.event("scrollSmooth", part.clone());
    driver.say(packet::TYPE_KVM_LEAVE, json!({}));
    driver.enter_window();
    driver.event("scrollSmooth", part);
    driver.event("scroll", turn("horizontal", 5));
    driver.done();
    screen.gets(&["sideways 5"]);

    // The setting changes while a button is down: nothing stays down.
    for (code, before) in [(LEFT, 0), (LEFT, 1), (RIGHT, 0), (RIGHT, 1)] {
        swap(before);
        driver.button(code, true);
        driver.done();
        assert!(is_down(VK_LBUTTON) || is_down(VK_RBUTTON));
        swap(1 - before);
        driver.button(code, false);
        driver.done();
        let held = is_down(VK_LBUTTON) || is_down(VK_RBUTTON);
        assert!(!held, "{code}, swapped {before} before");
    }
    assert_eq!(daemon.stop().code(), Some(0));
}

#[test]
fn programs_get_the_keys_of_the_layout_here() {
    let Some(_guard) = on_windows("windows_keys") else {
        return;
    };
    let mut daemon = start_daemon();
    let mut driver = Driver::new(&daemon);
    let screen = Screen::open();
    driver.enter_window();
    screen.set_layout("00000409");
    // Held: each repeat of the other keyboard counts. One after the other: what a busy program has not read yet, Windows
    // joins into one press that counts twice.
    driver.key(A, true);
    screen.gets(&["down 41", "char 61"]);
    driver.key(A, true);
    screen.gets(&["again 41", "char 61"]);
    driver.key(A, false);
    screen.gets(&["up 41"]);
    // Num Lock twice, Pause, Break (Ctrl+Pause), an arrow and the same place on the number pad with Shift.
    driver.chord(&[69]);
    driver.chord(&[69]);
    driver.chord(&[119]);
    screen.gets(&["down 90", "up 90", "down 90", "up 90", "down 13", "up 13"]);
    driver.key(119, true);
    driver.key(119, true);
    driver.key(119, false);
    screen.gets(&["down 13", "up 13"]);
    driver.chord(&[29, 119]);
    screen.gets(&["down 11", "down 03", "char 03", "up 03", "up 11"]);
    driver.chord(&[105]);
    driver.chord(&[183]);
    screen.gets(&["down 25", "up 25", "down 7C", "up 7C"]);

    // A layout, keys, and the characters that come of them.
    let typed: [(&str, &[&[u16]], &str); 5] = [
        ("00000407", &[&[21], &[SHIFT, 21], &[12], &[86]], "zZß<"),
        (
            "00000407",
            &[&[ALT_GR, 16], &[ALT_GR, 18], &[41], &[A]],
            "@€â",
        ),
        (
            "0000040C",
            &[&[16], &[2], &[SHIFT, 2], &[ALT_GR, 11], &[26], &[18]],
            "a&1@ê",
        ),
        // Letters outside of the first 65,536 characters.
        ("00140C00", &[&[A], &[16]], "\u{1E922}\u{1E93B}"),
        ("00000419", &[&[A], &[16]], "фй"),
    ];
    for (layout, keys, want) in typed {
        screen.set_layout(layout);
        keys.iter().for_each(|chord| driver.chord(chord));
        driver.done();
        let want: Vec<u16> = want.encode_utf16().collect();
        let mut got = Vec::new();
        wait_until("all characters", || {
            for text in GOT.lock().unwrap().drain(..) {
                let hex = text
                    .strip_prefix("char ")
                    .map(|hex| u16::from_str_radix(hex, 16));
                got.extend(hex.map(|unit| unit.expect("a number")));
            }
            got.len() >= want.len()
        });
        assert_eq!(got, want, "{layout}");
        // Windows adds a Ctrl to AltGr.
        assert!(!is_down(VK_CONTROL) && !is_down(VK_MENU), "{layout}");
    }
    // Nothing of what was typed is in the log.
    let log = daemon.stderr_text();
    assert!(!log.contains("\"key\"") && !log.contains("code"), "{log}");
    assert_eq!(daemon.stop().code(), Some(0));
}

#[test]
fn caps_lock_becomes_as_at_the_other_computer() {
    let Some(_guard) = on_windows("windows_caps_lock") else {
        return;
    };
    let by_hand = |flags| by_hand(VK_CAPITAL, flags);
    let set = |on| {
        if is_on(VK_CAPITAL) != on {
            by_hand(0);
            by_hand(KEYEVENTF_KEYUP);
        }
        assert_eq!(is_on(VK_CAPITAL), on);
    };
    const TAP: [&str; 2] = ["down 14", "up 14"];
    let mut daemon = start_daemon();
    let mut driver = Driver::new(&daemon);
    let screen = Screen::open();
    for layout in ["00000409", "00000407"] {
        screen.set_layout(layout);
        for (there, here) in [(false, false), (true, false), (false, true), (true, true)] {
            // From the second time on, while the other computer drives this one.
            set(here);
            screen.settle();
            driver.enter_with_caps_lock(there);
            driver.chord(&[A]);
            driver.done();
            let taps = if there == here { &[][..] } else { &TAP };
            let letter = if there { "char 41" } else { "char 61" };
            screen.gets(&[taps, &["down 41", letter, "up 41"]].concat());
            assert_eq!(is_on(VK_CAPITAL), there, "{layout}: {there} {here}");
        }
    }
    for unknown in [Value::Null, json!(0), json!("false")] {
        driver.enter_with_caps_lock(unknown);
        assert!(is_on(VK_CAPITAL));
    }

    // The key was held when the other computer came anew: let go first, and only then it counts.
    driver.chord(&[CAPS_LOCK]);
    driver.key(CAPS_LOCK, true);
    driver.enter_with_caps_lock(false);
    screen.gets(&[TAP, TAP, TAP].concat());
    assert!(!is_on(VK_CAPITAL) && all_down().is_empty());

    // Somebody here holds it: that is up to them.
    by_hand(0);
    screen.settle();
    driver.enter_with_caps_lock(false);
    assert!(is_on(VK_CAPITAL) && is_down(VK_CAPITAL));
    screen.gets(&[]);
    by_hand(KEYEVENTF_KEYUP);
    set(false);

    // A tap without an effect is the last one, but the key itself still works, and then this does, too.
    let blocked = Blocked::new();
    driver.enter_with_caps_lock(true);
    drop(blocked);
    screen.settle();
    driver.enter_with_caps_lock(true);
    assert!(!is_on(VK_CAPITAL));
    driver.chord(&[CAPS_LOCK]);
    driver.done();
    screen.gets(&TAP);
    assert!(is_on(VK_CAPITAL));
    for on in [false, true, false] {
        driver.enter_with_caps_lock(on);
        assert_eq!(is_on(VK_CAPITAL), on);
    }
    assert_eq!(daemon.stop().code(), Some(0));
}

/// Windows gives a place another number while its key is held: with Num Lock and Shift, or by another layout.
#[test]
fn no_key_stays_down_if_windows_calls_it_something_else_meanwhile() {
    let Some(_guard) = on_windows("windows_numbers") else {
        return;
    };
    let mut daemon = start_daemon();
    let mut driver = Driver::new(&daemon);
    let screen = Screen::open();
    screen.set_layout("00000409");
    num_lock(true);
    assert_eq!(all_down(), [0; 0]);
    let mut wrong = Vec::new();
    // `None`: the pointer leaves with all that is still held.
    let ways: [&[Option<(u16, bool)>]; 6] = [
        &[
            Some((SHIFT, true)),
            Some((PAD_4, true)),
            Some((SHIFT, false)),
            Some((PAD_4, false)),
        ],
        &[
            Some((SHIFT, true)),
            Some((PAD_4, true)),
            Some((PAD_4, false)),
            Some((SHIFT, false)),
        ],
        &[
            Some((PAD_4, true)),
            Some((SHIFT, true)),
            Some((PAD_4, false)),
            Some((SHIFT, false)),
        ],
        &[
            Some((PAD_4, true)),
            Some((69, true)),
            Some((69, false)),
            Some((PAD_4, false)),
        ],
        &[Some((SHIFT, true)), Some((PAD_4, true)), None],
        &[Some((PAD_4, true)), Some((SHIFT, true)), None],
    ];
    for way in ways {
        num_lock(true);
        driver.enter_window();
        for step in way {
            match step {
                Some((code, pressed)) => driver.key(*code, *pressed),
                None => driver.say(packet::TYPE_KVM_LEAVE, json!({})),
            }
        }
        // Over the same link, so it is answered after all of them.
        driver.enter_window();
        if !all_down().is_empty() {
            wrong.push(format!("{way:?}: {:02X?}", all_down()));
        }
    }

    // With Num Lock an arrow is not the digit at the same place.
    for (code, number) in [
        (97, VK_RCONTROL),
        (103, VK_UP),
        (105, VK_LEFT),
        (106, VK_RIGHT),
        (108, VK_DOWN),
        (114, VK_VOLUME_DOWN),
        (115, VK_VOLUME_UP),
        (PAD_4, VK_NUMPAD4),
    ] {
        num_lock(true);
        driver.key(code, true);
        driver.done();
        let was_down = is_down(number);
        driver.key(code, false);
        driver.done();
        if !was_down || !all_down().is_empty() {
            wrong.push(format!("{code}: {was_down} {:02X?}", all_down()));
        }
    }
    // What somebody holds here is not let go with a key that is like it.
    num_lock(true);
    for (here, flag, code) in [
        (VK_LEFT, KEYEVENTF_EXTENDEDKEY, PAD_4),
        (VK_LSHIFT, 0, 54),
        (VK_RCONTROL, KEYEVENTF_EXTENDEDKEY, 29),
    ] {
        by_hand(here, flag);
        wait_until("a key is held here", || is_down(here));
        driver.chord(&[code]);
        driver.done();
        if !is_down(here) {
            wrong.push(format!("{code} let go of {here:02X}"));
        }
        by_hand(here, flag | KEYEVENTF_KEYUP);
        wait_until("nothing is held", || all_down().is_empty());
    }
    num_lock(false);

    for (code, before, after) in [
        (A, "00000409", "0000040C"),
        (21, "00000409", "00000407"),
        (ALT_GR, "00000407", "00000409"),
        (ALT_GR, "00000409", "00000407"),
    ] {
        for leaves in [false, true] {
            screen.set_layout(before);
            driver.enter_window();
            driver.key(code, true);
            driver.done();
            assert!(!all_down().is_empty());
            screen.set_layout(after);
            if leaves {
                driver.say(packet::TYPE_KVM_LEAVE, json!({}));
            } else {
                driver.key(code, false);
            }
            driver.enter_window();
            if !all_down().is_empty() {
                wrong.push(format!(
                    "{code} {before} {after} {leaves}: {:02X?}",
                    all_down()
                ));
            }
        }
    }
    assert_eq!(wrong, [""; 0]);
    let log = daemon.stderr_text();
    assert!(!log.contains("did not take"), "it had to try again");
    assert_eq!(daemon.stop().code(), Some(0));
}

/// The fast way. On Windows a datagram that is too large is an error, and so is an answer that nobody takes.
#[test]
fn bad_datagrams_do_not_stop_the_lane() {
    let Some(_guard) = on_windows("windows_lane") else {
        return;
    };
    let mut daemon = start_daemon();
    let mut driver = Driver::new(&daemon);
    driver.route = 1;
    let port = driver.peer.enter_and_get_lane_port(1, "left", 0.5);
    let start = pointer().0;
    let mut moves = 0;
    let mut goes_on = |driver: &mut Driver, after: &str| {
        moves += 1;
        let dx = f64::from(moves) * 10.0;
        let step = LaneBody::Move {
            route: 1,
            move_seq: moves,
            event_seq: 0,
            dx,
            dy: 0.0,
        };
        driver.peer.send_lane(port, &step);
        // Nothing goes over TLS meanwhile: that would wake the daemon. After 3 s of silence it wakes by itself.
        let since = Instant::now();
        wait_until(after, || pointer().0 == start + moves.cast_signed() * 10);
        assert!(since.elapsed() < Duration::from_secs(2), "{after} waited");
    };
    goes_on(&mut driver, "a move");
    let stranger = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind");
    let send = |len: usize| {
        let sent = stranger.send_to(&vec![7; len], ("127.0.0.1", port));
        assert_eq!(sent.expect("send"), len);
    };
    send(300);
    goes_on(&mut driver, "a move after a stranger");
    (0..20).for_each(|_| send(2000));
    goes_on(&mut driver, "a move after what is too large");
    // It asks, and is gone when the answer comes.
    let gone = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind");
    let kept = std::mem::replace(&mut driver.peer.udp, gone);
    driver.peer.send_lane(port, &LaneBody::Ping { t_us: 1 });
    driver.peer.udp = kept;
    goes_on(&mut driver, "a move after an answer to nobody");
    goes_on(&mut driver, "one more");
    assert_eq!(daemon.stop().code(), Some(0));
}

/// However it ends, all that the other computer held here is let go, and nothing else.
#[test]
fn everything_pressed_from_there_is_let_go() {
    let Some(_guard) = on_windows("windows_releases") else {
        return;
    };
    // Its hidden window hears of sleep.
    let mut daemon = DaemonGuard::start(DaemonOptions {
        allow: &["be-controlled"],
        icon: true,
        hears_network: true,
        ..DaemonOptions::default()
    });
    let mut driver = Driver::new(&daemon);
    let _screen = Screen::open();
    // Somebody here holds the other Shift all the time. It goes up also if the test fails.
    struct Held;
    impl Drop for Held {
        fn drop(&mut self) {
            by_hand(VK_RSHIFT, KEYEVENTF_KEYUP);
        }
    }
    by_hand(VK_RSHIFT, 0);
    let _held = Held;
    let is_free = || HELD.iter().all(|key| !is_down(*key));

    driver.enter_window();
    driver.holds(&HELD);
    driver.say(packet::TYPE_KVM_LEAVE, json!({}));
    wait_until("released by leaving", is_free);

    // The other computer hangs: its link stays, but no word comes.
    driver.enter_window();
    driver.holds(&HELD);
    let since = Instant::now();
    wait_until("released by silence", is_free);
    assert!(since.elapsed() > Duration::from_secs(2), "too soon");

    // Its link is gone. A new one starts at route 1.
    driver.enter_window_after_silence();
    driver.holds(&HELD);
    driver.connect_again(&daemon);
    wait_until("released by the end of the link", is_free);

    // The user takes the right back.
    driver.enter_window();
    driver.holds(&HELD);
    let id = driver.peer.id.clone();
    daemon.choose("deny", &id, daemon.allow);
    wait_until("released by the setting", is_free);
    daemon.choose("allow", &id, daemon.allow);
    driver.connect_again(&daemon);

    // This computer wakes up from sleep, which ends every link. Nobody drives it again by itself.
    driver.enter_window();
    driver.holds(&HELD);
    let class = wide("deskweaved");
    // SAFETY: the name ends with a zero, and the rest are numbers.
    unsafe {
        let hidden = FindWindowW(class.as_ptr(), null());
        let resumed = PBT_APMRESUMEAUTOMATIC as usize;
        assert_ne!(PostMessageW(hidden, WM_POWERBROADCAST, resumed, 0), 0);
    }
    wait_until("released by waking up", is_free);
    driver.connect_again(&daemon);
    assert_eq!(get_kvm_status(&daemon)["state"], "home");

    driver.enter_window();
    driver.holds(&HELD);
    assert_eq!(daemon.stop().code(), Some(0));
    assert!(is_free(), "released by stopping");

    assert!(is_down(VK_RSHIFT), "the key of the person here");
}

/// A program that listens to every step of the mouse, as some do, and takes this many ms for each. Windows waits up to
/// 300 ms, and throws a program out that often takes longer.
static TAKES: AtomicU64 = AtomicU64::new(0);

/// Turns of the wheel that came to [`on_mouse`]. For a window Windows may put several together.
static TURNED: AtomicUsize = AtomicUsize::new(0);

unsafe extern "system" fn on_mouse(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if wparam == WM_MOUSEWHEEL as WPARAM {
        TURNED.fetch_add(1, Relaxed);
    }
    std::thread::sleep(Duration::from_millis(TAKES.load(Relaxed)));
    // SAFETY: hands on what came.
    unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) }
}

struct Listener(u32, Option<JoinHandle<()>>);

impl Listener {
    fn new() -> Self {
        let (tell, told) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            // SAFETY: the hook belongs to this thread and ends with it, and the message is ours to write.
            unsafe {
                let program = GetModuleHandleW(null());
                let hook = SetWindowsHookExW(WH_MOUSE_LL, Some(on_mouse), program, 0);
                assert!(!hook.is_null(), "no hook");
                tell.send(GetCurrentThreadId()).expect("the test waits");
                let mut message = zeroed();
                while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {}
                UnhookWindowsHookEx(hook);
            }
        });
        Self(told.recv().expect("it listens"), Some(thread))
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        TAKES.store(0, Relaxed);
        // SAFETY: only numbers go over.
        unsafe { PostThreadMessageW(self.0, WM_QUIT, 0, 0) };
        let _ = self.1.take().map(JoinHandle::join);
    }
}

/// A short moment costs nothing. After a long one the pointer goes home, nothing stays pressed, and what else came from
/// that computer does not wait any longer.
#[test]
fn a_slow_program_does_not_hold_the_rest_up() {
    const TURNS: usize = 2000;
    let Some(_guard) = on_windows("windows_slow") else {
        return;
    };
    let daemon = start_daemon();
    let mut driver = Driver::new(&daemon);
    let screen = Screen::open();
    let listener = Listener::new();
    let turn = |driver: &mut Driver| driver.event("scroll", json!({"axis": "vertical", "v120": 1}));

    // Two fingers on a touchpad for 2 s. The program is slow in the first one.
    driver.enter_window();
    screen.settle();
    let since = Instant::now();
    TAKES.store(250, Relaxed);
    for n in 0..TURNS {
        while since.elapsed() < Duration::from_millis(n as u64) {
            std::thread::sleep(Duration::from_millis(1));
        }
        if since.elapsed() > Duration::from_secs(1) {
            TAKES.store(0, Relaxed);
        }
        turn(&mut driver);
    }
    wait_until("each turn", || TURNED.load(Relaxed) == TURNS);
    driver.done();

    driver.holds(&HELD);
    screen.settle();
    TAKES.store(250, Relaxed);
    let since = Instant::now();
    (0..TURNS).for_each(|_| turn(&mut driver));
    driver.peer.send_packet(&Packet::ping(None));
    let id = driver.peer.id.clone();
    common::wait_for(
        "the packet behind the input",
        3 * common::WAIT_TIMEOUT,
        || {
            daemon
                .find_device(&id)
                .is_some_and(|device| device["pings_received"] == 1)
        },
    );
    let after = since.elapsed();
    assert!(after > Duration::from_secs(5), "too soon: {after:?}");
    assert!(after < Duration::from_secs(8), "{after:?}");
    driver.is_given_back(Some("hangs"));
    wait_until("nothing is pressed", || {
        HELD.iter().all(|key| !is_down(*key))
    });
    drop(listener);
    screen.settle();
    // Nothing of it comes later, and there is a way in again.
    driver.enter_window();
    turn(&mut driver);
    driver.done();
    screen.gets(&["wheel -1"]);
}

/// Another desktop is shown, as while the computer is locked. It goes back when this is dropped.
struct Away(HDESK, HDESK);

impl Away {
    fn new() -> Self {
        let name = wide("WeaveTestAway");
        // SAFETY: the name ends with a zero, and both desktops are closed by `Drop`.
        unsafe {
            let here = OpenInputDesktop(0, 0, DESKTOP_SWITCHDESKTOP);
            let away = CreateDesktopW(name.as_ptr(), null(), null(), 0, GENERIC_ALL, null());
            assert!(!here.is_null() && !away.is_null());
            let away = Self(here, away);
            assert_ne!(SwitchDesktop(away.1), 0);
            away
        }
    }
}

impl Drop for Away {
    fn drop(&mut self) {
        // SAFETY: both are open, and not used any more.
        unsafe {
            SwitchDesktop(self.0);
            CloseDesktop(self.1);
            CloseDesktop(self.0);
        }
    }
}

const REFUSED: &str = "Windows did not take 1 steps of input";

#[test]
fn a_locked_computer_gives_the_pointer_back_and_holds_no_key() {
    let Some(_guard) = on_windows("windows_locked") else {
        return;
    };
    let mut daemon = start_daemon();
    let mut driver = Driver::new(&daemon);
    let _screen = Screen::open();
    driver.enter_window();
    driver.holds(&HELD);
    let away = Away::new();
    // Nobody asked: the news brings it, at once.
    driver.is_given_back(Some("locked"));
    driver.is_refused(Some("locked"));
    drop(away);
    wait_until("the desktop is back", || {
        let mut at = POINT { x: 0, y: 0 };
        // SAFETY: the place is ours to write.
        unsafe { GetCursorPos(&mut at) != 0 }
    });
    wait_until("nothing is held", || HELD.iter().all(|key| !is_down(*key)));
    daemon.wait_for_log(REFUSED);
    assert_eq!(get_kvm_status(&daemon)["lastEnd"]["why"], "locked_here");
    // It goes on without a hand here.
    driver.enter_window();
    assert_eq!(get_kvm_status(&daemon)["lastEnd"], Value::Null);
    assert_eq!(daemon.stop().code(), Some(0));
}

/// The mouse at once, the keyboard only with the emergency keys: what is typed goes to the program here.
#[test]
fn a_hand_here_takes_over() {
    let Some(_guard) = on_windows("windows_hand") else {
        return;
    };
    let mut daemon = start_daemon();
    let mut driver = Driver::new(&daemon);
    let _screen = Screen::open();
    // Ctrl, Alt, Windows, Esc.
    let chord = [0x1D, 0x38, 0xE05B, 0x01];
    // SAFETY: only numbers go in.
    let mouse = |how, dx| unsafe { mouse_event(how, dx, 0, 0, 0) };
    let hands: [(&str, &dyn Fn()); 3] = [
        ("the emergency keys", &|| {
            chord.iter().for_each(|key| by_place(*key, 0));
            chord
                .iter()
                .rev()
                .for_each(|key| by_place(*key, KEYEVENTF_KEYUP));
        }),
        ("a move", &|| mouse(MOUSEEVENTF_MOVE, 20)),
        ("the wheel", &|| mouse(MOUSEEVENTF_WHEEL, 0)),
    ];
    for (hand, uses) in hands {
        driver.enter_window();
        driver.holds(&HELD);
        // Right after the crossing a hand does not count, and a bump and typing never do.
        std::thread::sleep(Duration::from_millis(350));
        mouse(MOUSEEVENTF_MOVE, 1);
        by_place(0x64, 0);
        by_place(0x64, KEYEVENTF_KEYUP);
        // Also while the mouse of the other computer never rests.
        for step in [3.0, -3.0].repeat(50) {
            driver.step(step, 0.0);
        }
        driver.done();
        println!("{hand}");
        uses();
        driver.is_given_back(None);
        wait_until("all is let go", || HELD.iter().all(|key| !is_down(*key)));
        // It cannot come back at once, and after the second time not for 2 s.
        driver.is_refused(None);
        std::thread::sleep(Duration::from_secs(2));
    }
    assert_eq!(get_kvm_status(&daemon)["lastEnd"], Value::Null);
    assert_eq!(daemon.stop().code(), Some(0));
}

/// A copy with fewer rights than the tests have: those of an ordinary program.
fn with_fewer_rights(program: &std::path::Path, folder: &std::path::Path) -> std::path::PathBuf {
    let copy = folder.join(program.file_name().expect("a name"));
    fs::copy(program, &copy).expect("copy");
    let mut label = Command::new("icacls");
    label.arg(&copy).args(["/setintegritylevel", "M"]);
    assert!(label.output().expect("icacls").status.success());
    copy
}

/// Not a test of its own: with this variable it is the program of somebody else, a window until its input ends. The
/// variable names a file that it writes when it is in front and asks for it no more.
const PROGRAM: &str = "DESKWEAVE_TEST_PROGRAM";

#[test]
fn a_program_with_fewer_rights() {
    if let Some(ready) = std::env::var_os(PROGRAM) {
        let _screen = Screen::open();
        fs::write(ready, "").expect("write");
        let _ = std::io::stdin().read_line(&mut String::new());
    }
}

/// The program whose window has the keyboard.
fn in_front() -> u32 {
    let mut id = 0;
    // SAFETY: they only ask.
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut id) };
    id
}

/// It ends when it is dropped, because its input ends then.
fn ordinary_in_front(folder: &std::path::Path) -> std::process::Child {
    // It closes the start menu, which has more rights, too.
    let screen = Screen::open();
    // Now a window may come to the front without a click, which would be a hand here. Windows allows this only to who is
    // in front or got the last input, so it is done before the ordinary program is there.
    // SAFETY: takes numbers.
    let done = unsafe { SystemParametersInfoW(SPI_SETFOREGROUNDLOCKTIMEOUT, 0, null_mut(), 0) };
    assert_ne!(done, 0, "in front is {}", front());
    drop(screen);
    let tests = std::env::current_exe().expect("this program");
    let ready = folder.join("in-front");
    let ordinary = Command::new(with_fewer_rights(&tests, folder))
        .args(["--exact", "by_windows::a_program_with_fewer_rights"])
        .env(PROGRAM, &ready)
        .stdin(std::process::Stdio::piped())
        // Its lines would get between those of the tests, which CI counts.
        .stdout(std::process::Stdio::null())
        .spawn()
        .expect("start");
    // Not only until it is in front: it may not have seen that yet, and would take the front from the next window.
    wait_until("the ordinary program is in front", || ready.exists());
    assert_eq!(in_front(), ordinary.id(), "in front is {}", front());
    ordinary
}

#[test]
fn a_program_with_more_rights_gives_the_pointer_back() {
    let Some(_guard) = on_windows("windows_raised") else {
        return;
    };
    let folder = DaemonGuard::new_temp();
    let daemon = with_fewer_rights(common::DAEMON_BIN.as_ref(), folder.path());
    let mut daemon = DaemonGuard::start(DaemonOptions {
        allow: &["be-controlled"],
        program: Some(daemon),
        ..DaemonOptions::default()
    });
    let mut driver = Driver::new(&daemon);
    let mut ordinary = ordinary_in_front(folder.path());
    driver.enter("left", 0.5);
    driver.key(SHIFT, true);
    driver.done();
    assert!(is_down(VK_LSHIFT));

    let raised = Screen::open();
    // Windows does not always tell of it, so the other computer asks, as it does 4 times a second.
    common::until_some("it is given back", || {
        driver.say(packet::TYPE_KVM_PING, json!({}));
        let answer = driver.peer.read_packet();
        let is_back = answer.packet_type == packet::TYPE_KVM_RETURN;
        is_back.then(|| assert_eq!(answer.body["why"], "raised"))
    });
    driver.is_refused(Some("raised"));
    assert_eq!(get_kvm_status(&daemon)["lastEnd"]["why"], "raised_here");
    // Longer than until it is tried again: Windows says that Shift is up now, and must not be believed.
    std::thread::sleep(Duration::from_millis(1500));
    assert!(is_down(VK_LSHIFT), "it could not be let go");

    // The other window is there again, and what was held is let go, without a hand here.
    drop(raised);
    let class = wide("WeaveTestDriven");
    wait_until("the ordinary program is in front again", || {
        // SAFETY: the name ends with a zero, and the rest are numbers.
        unsafe { SetForegroundWindow(FindWindowW(class.as_ptr(), null())) };
        in_front() == ordinary.id()
    });
    wait_until("Shift is let go", || !is_down(VK_LSHIFT));
    driver.enter("left", 0.5);
    drop(ordinary.stdin.take());
    ordinary.wait().expect("its end");
    assert_eq!(daemon.stop().code(), Some(0));
}

/// All input is blocked until this is dropped, on the same thread.
struct Blocked;

impl Blocked {
    fn new() -> Self {
        // SAFETY: takes a number.
        assert_ne!(unsafe { BlockInput(1) }, 0, "an administrator may do that");
        Self
    }
}

impl Drop for Blocked {
    fn drop(&mut self) {
        // SAFETY: takes a number.
        unsafe { BlockInput(0) };
    }
}

#[test]
fn a_refused_release_is_made_up_for() {
    let Some(_guard) = on_windows("windows_refused") else {
        return;
    };
    let mut daemon = start_daemon();
    let mut driver = Driver::new(&daemon);
    let screen = Screen::open();
    let is_free = || HELD.iter().all(|key| !is_down(*key));
    driver.enter_window();
    driver.holds(&HELD);
    let blocked = Blocked::new();
    driver.say(packet::TYPE_KVM_LEAVE, json!({}));
    daemon.wait_for_log(REFUSED);
    assert!(HELD.iter().any(|key| is_down(*key)), "it was not refused");
    drop(blocked);
    // Who has pressed Shift again meanwhile keeps it.
    driver.enter_window();
    driver.key(SHIFT, true);
    driver.done();
    wait_until("let go after the block", || {
        !is_down(VK_A) && !is_down(VK_LBUTTON)
    });
    assert!(is_down(VK_LSHIFT), "a new press was let go");
    driver.key(SHIFT, false);
    driver.done();
    assert!(is_free());

    // With AltGr, Windows presses a Ctrl, too.
    screen.set_layout("00000407");
    driver.key(ALT_GR, true);
    driver.done();
    assert!(is_down(VK_RMENU) && is_down(VK_LCONTROL));
    let blocked = Blocked::new();
    driver.key(ALT_GR, false);
    driver.done();
    assert!(is_down(VK_RMENU) && is_down(VK_LCONTROL));
    drop(blocked);
    wait_until("AltGr is let go", || all_down().is_empty());

    // Pressed again while its release waits, it is still ours, also if it has another number at the end.
    num_lock(true);
    driver.key(PAD_4, true);
    driver.done();
    let blocked = Blocked::new();
    driver.key(PAD_4, false);
    driver.key(PAD_4, true);
    driver.done();
    assert!(is_down(VK_NUMPAD4), "it was not blocked");
    drop(blocked);
    num_lock(false);
    driver.key(PAD_4, false);
    driver.done();
    wait_until("the digit is let go", || all_down().is_empty());

    // The same if being driven is turned off meanwhile, and on again.
    let id = driver.peer.id.clone();
    for is_on_again in [false, true] {
        driver.enter_window();
        driver.holds(&HELD);
        let blocked = Blocked::new();
        daemon.choose("deny", &id, daemon.allow);
        assert_eq!(get_kvm_status(&daemon)["backend"], "none");
        assert!(!is_free(), "it was not blocked");
        if !is_on_again {
            drop(blocked);
            wait_until("let go although it is off", is_free);
            daemon.choose("allow", &id, daemon.allow);
            driver.connect_again(&daemon);
            continue;
        }
        daemon.choose("allow", &id, daemon.allow);
        driver.connect_again(&daemon);
        driver.enter("left", 0.5);
        drop(blocked);
        driver.key(SHIFT, true);
        driver.done();
        wait_until("let go of the rest", || {
            !is_down(VK_A) && !is_down(VK_LBUTTON)
        });
        assert!(is_down(VK_LSHIFT), "an old release undid a new press");
        driver.key(SHIFT, false);
        driver.done();
    }
    assert_eq!(daemon.stop().code(), Some(0));

    // The daemon ends while it is blocked: it waits, but not for ever.
    for in_time in [true, false] {
        // A new one, because it says only once a minute that something was refused.
        let mut daemon = start_daemon();
        let mut driver = Driver::new(&daemon);
        driver.enter_window();
        driver.key(SHIFT, true);
        driver.done();
        let mut blocked = Some(Blocked::new());
        let since = Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(|| daemon.run_cli(&["stop"]));
            daemon.wait_for_log(REFUSED);
            assert!(is_down(VK_LSHIFT), "it was not blocked");
            blocked.take_if(|_| in_time);
        });
        assert_eq!(daemon.stop().code(), Some(0));
        assert!(since.elapsed() < Duration::from_secs(4), "too long");
        assert_ne!(is_down(VK_LSHIFT), in_time, "it did not wait");
        drop(blocked);
        by_hand(VK_LSHIFT, KEYEVENTF_KEYUP);
    }
}
