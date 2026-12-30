// SPDX-License-Identifier: GPL-3.0-only

//! The mouse and the keyboard of a real Windows desktop go over the edge to another computer, through the whole daemon.
//! This program is the hand: it injects what somebody does. It is also the other computer.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::thread::sleep;

use windows_sys::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
    DisplayConfigGetDeviceInfo, DisplayConfigSetDeviceInfo, GetDisplayConfigBufferSizes,
    QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
};
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, RECT};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, GetThreadDescription, OpenProcess, OpenThread,
    PROCESS_QUERY_LIMITED_INFORMATION, ResumeThread, SuspendThread,
    THREAD_QUERY_LIMITED_INFORMATION, THREAD_SUSPEND_RESUME,
};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};

use super::*;

#[path = "windows_home.rs"]
mod home;

/// The clock of Windows moves in steps of 16 ms. A step of the mouse from the same moment as coming home is an old one.
const TICK: Duration = Duration::from_millis(20);

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

/// Somebody moves the mouse here.
fn step(dx: i32, dy: i32) {
    // SAFETY: only numbers go in.
    unsafe { mouse_event(MOUSEEVENTF_MOVE, dx, dy, 0, 0) };
}

/// So many steps at once, as a fast mouse has them.
fn steps(count: usize, dx: i32, dy: i32) {
    // SAFETY: zero is a valid value for each number in it.
    let mut one: INPUT = unsafe { zeroed() };
    one.r#type = INPUT_MOUSE;
    one.Anonymous.mi.dx = dx;
    one.Anonymous.mi.dy = dy;
    one.Anonymous.mi.dwFlags = MOUSEEVENTF_MOVE;
    let all = vec![one; count];
    // SAFETY: the list has the length and the size that are named.
    let sent = unsafe { SendInput(count as u32, all.as_ptr(), size_of::<INPUT>() as i32) };
    assert_eq!(sent as usize, count);
}

fn put_pointer(x: i32, y: i32) {
    // SAFETY: takes numbers.
    assert_ne!(unsafe { SetCursorPos(x, y) }, 0);
}

fn click_here(flags: u32, data: i32) {
    // SAFETY: only numbers go in.
    unsafe { mouse_event(flags, 0, 0, data, 0) };
}

fn tap(place: u16) {
    by_place(place, 0);
    by_place(place, KEYEVENTF_KEYUP);
}

/// A key as Weave itself injects it.
fn by_weave(place: u16, flags: u32) {
    // SAFETY: zero is a valid value for each number in it, and one event of the size that is named is sent.
    unsafe {
        let mut input: INPUT = zeroed();
        input.r#type = INPUT_KEYBOARD;
        input.Anonymous.ki.wScan = place;
        input.Anonymous.ki.dwFlags = flags | KEYEVENTF_SCANCODE;
        input.Anonymous.ki.dwExtraInfo = MARK;
        assert_eq!(SendInput(1, &input, size_of::<INPUT>() as i32), 1);
    }
}

/// Whether programs show a pointer.
fn is_shown() -> bool {
    // SAFETY: zero is a valid value for each part, and the size is named.
    unsafe {
        let mut info: CURSORINFO = zeroed();
        info.cbSize = size_of::<CURSORINFO>() as u32;
        assert_ne!(GetCursorInfo(&mut info), 0);
        info.flags & CURSOR_SHOWING != 0 && !info.hCursor.is_null()
    }
}

/// The other computer, right of this one. It takes everything and writes it down.
struct There {
    got: Arc<Mutex<Got>>,
    say: mpsc::Sender<Packet>,
    thread: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Got {
    route: u32,
    enters: Vec<(String, f64)>,
    /// Whether Caps Lock was on here at the last `enter`.
    caps_lock: Value,
    /// By how much it divides its steps.
    scale: Value,
    is_driven: bool,
    /// How far the pointer went since the last `enter`.
    way: (f64, f64),
    events: Vec<String>,
}

impl There {
    fn new(daemon: &DaemonGuard) -> Self {
        let id = "8123456789abcdef0123456789abcdef";
        let peer = PairedPeer::connect_and_pair(daemon, id);
        let place = json!({"place": {"device": id, "edge": "right"}});
        let Value::Object(place) = place else {
            unreachable!()
        };
        assert!(daemon.ipc_call("kvm", place).ok);
        let (say, said) = mpsc::channel();
        let got = Arc::new(Mutex::new(Got::default()));
        let writes = Arc::clone(&got);
        let thread = std::thread::spawn(move || Self::run(peer, &writes, &said));
        let there = Self {
            got,
            say,
            thread: Some(thread),
        };
        wait_until("the edge is open", || {
            let status = get_kvm_status(daemon);
            status["capture"] == "windows" && status["state"] == "home"
        });
        there
    }

    fn run(mut peer: PairedPeer, got: &Mutex<Got>, said: &mpsc::Receiver<Packet>) {
        let mut line = Vec::new();
        loop {
            match said.try_recv() {
                Ok(packet) => peer.send_packet(&packet),
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => return,
            }
            // What was read before the time is over stays in `line`.
            let read = peer.rt.block_on(async {
                tokio::time::timeout(ms(2), peer.reader.read_until(b'\n', &mut line)).await
            });
            match read {
                Err(_) => continue,
                Ok(Ok(count)) if count > 0 => {}
                // The daemon is gone.
                Ok(_) => return,
            }
            let packet = packet::decode(&line).expect("a packet");
            line.clear();
            let answer = got.lock().unwrap().takes(&packet);
            if let Some(answer) = answer {
                peer.send_packet(&answer);
            }
        }
    }

    fn got(&self) -> std::sync::MutexGuard<'_, Got> {
        self.got.lock().unwrap()
    }

    /// Just this comes.
    #[track_caller]
    fn gets(&self, want: &[&str]) {
        let since = Instant::now();
        while self.got().events.len() < want.len() && since.elapsed() < common::WAIT_TIMEOUT {
            sleep(ms(5));
        }
        assert_eq!(self.takes(), want);
    }

    /// How far the pointer is there, when no step is on its way any more.
    fn stands_at(&self) -> (f64, f64) {
        common::until_some("the pointer stands", || {
            let way = self.got().way;
            sleep(ms(50));
            (self.got().way == way).then_some(way)
        })
    }

    /// The pointer goes so far there, from where it was.
    #[track_caller]
    fn goes(&self, before: (f64, f64), way: (f64, f64)) {
        let went = || {
            let now = self.got().way;
            (now.0 - before.0, now.1 - before.1)
        };
        let since = Instant::now();
        while went() != way && since.elapsed() < common::WAIT_TIMEOUT {
            sleep(ms(5));
        }
        self.stands_at();
        assert_eq!(went(), way);
    }

    /// All that came until now.
    fn takes(&self) -> Vec<String> {
        // What was done here is there by then.
        sleep(ms(100));
        std::mem::take(&mut self.got().events)
    }

    fn gives_back(&self, position: f64) {
        let route = self.got().route;
        let body = json!({"position": position});
        let back = Packet::kvm(packet::TYPE_KVM_RETURN, route, body);
        self.say.send(back).expect("the thread runs");
        wait_until("the pointer is home", || !self.got().is_driven);
        // First the other computer is told, then the pointer goes.
        wait_until("the pointer is at the edge", || pointer().0 >= size().0 - 3);
        sleep(TICK);
    }

    /// Pushes the pointer over the right edge, a quarter down.
    #[track_caller]
    fn enter(&self) {
        let (width, height) = size();
        let before = self.got().enters.len();
        let deadline = Instant::now() + common::WAIT_TIMEOUT;
        for pushes in 1.. {
            if pushes % 20 == 1 {
                put_pointer(width - 10, height / 4);
            }
            step(30, 0);
            // It may cross just now. So a longer look comes first, else the next line above moves a pointer that is away.
            sleep(ms(if pushes % 20 == 0 { 300 } else { 20 }));
            if self.got().enters.len() > before {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the pointer does not cross, in front: {}",
                front()
            );
        }
        self.stands_at();
    }

    #[track_caller]
    fn stays_home(&self, why: &str) {
        let (width, height) = size();
        let before = self.got().enters.len();
        // After coming home nothing crosses for a moment anyway.
        sleep(ms(300));
        put_pointer(width - 10, height / 4);
        for _ in 0..20 {
            step(30, 0);
            sleep(ms(20));
        }
        assert_eq!(self.got().enters.len(), before, "{why}");
    }
}

impl Drop for There {
    fn drop(&mut self) {
        // Without the sender the thread ends, and the link with it.
        self.say = mpsc::channel().0;
        let _ = self.thread.take().map(JoinHandle::join);
    }
}

impl Got {
    /// The answer, if there has to be one.
    fn takes(&mut self, packet: &Packet) -> Option<Packet> {
        let body = &packet.body;
        let number = |name: &str| body[name].as_f64().expect("a number");
        match packet.packet_type.as_str() {
            packet::TYPE_KVM_ENTER => {
                self.route = number("route") as u32;
                self.is_driven = true;
                self.way = (0.0, 0.0);
                self.events.clear();
                self.caps_lock = body["capsLock"].clone();
                self.scale = body.get("scale").cloned().unwrap_or_default();
                let edge = body["edge"].as_str().expect("an edge").to_owned();
                self.enters.push((edge, number("position")));
                let mouse = json!({"mouse": true});
                Some(Packet::kvm(packet::TYPE_KVM_LANE, self.route, mouse))
            }
            packet::TYPE_KVM_PING => {
                Some(Packet::kvm(packet::TYPE_KVM_PONG, self.route, json!({})))
            }
            packet::TYPE_KVM_LEAVE => {
                self.is_driven = false;
                None
            }
            packet::TYPE_KVM_MOVE => {
                self.way = (number("dx"), number("dy"));
                None
            }
            packet::TYPE_KVM_EVENTS => {
                for event in body["events"].as_array().expect("events") {
                    self.events.push(name_of(event));
                }
                None
            }
            _ => None,
        }
    }
}

fn name_of(event: &Value) -> String {
    for kind in ["key", "button"] {
        if let Some(what) = event.get(kind) {
            let how = if what["pressed"] == true {
                "down"
            } else {
                "up"
            };
            return format!("{kind} {} {how}", what["code"]);
        }
    }
    let turn = &event["scroll"];
    format!("{} {}", turn["axis"].as_str().unwrap_or("?"), turn["v120"])
}

/// One step of the mouse is one pixel, as long as this lives.
struct Plain([i32; 3]);

impl Plain {
    fn new() -> Self {
        let (mut before, mut plain) = ([0; 3], [0; 3]);
        // SAFETY: each list has the three numbers that Windows asks for.
        unsafe {
            SystemParametersInfoW(SPI_GETMOUSE, 0, before.as_mut_ptr().cast(), 0);
            SystemParametersInfoW(SPI_SETMOUSE, 0, plain.as_mut_ptr().cast(), 0);
        }
        Self(before)
    }
}

impl Drop for Plain {
    fn drop(&mut self) {
        // SAFETY: as in `new`.
        unsafe { SystemParametersInfoW(SPI_SETMOUSE, 0, self.0.as_mut_ptr().cast(), 0) };
    }
}

fn start() -> DaemonGuard {
    DaemonGuard::start(DaemonOptions {
        allow: &["control", "be-controlled"],
        ..DaemonOptions::default()
    })
}

#[test]
fn everything_goes_over_the_edge_and_home_again() {
    let Some(_guard) = on_windows("windows_drives") else {
        return;
    };
    let mut daemon = start();
    let _plain = Plain::new();
    let screen = Screen::open();
    let there = There::new(&daemon);
    let (width, height) = size();
    assert!(is_shown());
    there.enter();
    {
        let got = there.got();
        let (edge, position) = got.enters.last().expect("it has entered");
        assert_eq!(edge, "left");
        assert!((position - 0.25).abs() < 0.01, "{position}");
        assert_eq!(got.caps_lock, false);
    }
    assert_eq!(get_kvm_status(&daemon)["state"], "driving");
    wait_until("nobody sees the pointer here", || !is_shown());
    let before = there.stands_at();
    let took = std::iter::repeat_with(|| {
        let since = Instant::now();
        step(7, -3);
        since.elapsed()
    });
    let mut took: Vec<_> = took.take(50).collect();
    took.sort();
    // All input of the computer waits for our answer, so nobody may rest there.
    assert!(took[25] < ms(5), "{took:?}");
    there.goes(before, (350.0, -150.0));
    tap(0x1E); // A
    tap(0xE04D); // right
    by_place(0x2A, 0);
    click_here(MOUSEEVENTF_LEFTDOWN, 0);
    click_here(MOUSEEVENTF_LEFTUP, 0);
    by_place(0x2A, KEYEVENTF_KEYUP);
    click_here(MOUSEEVENTF_RIGHTDOWN, 0);
    click_here(MOUSEEVENTF_RIGHTUP, 0);
    click_here(MOUSEEVENTF_WHEEL, -120);
    click_here(MOUSEEVENTF_HWHEEL, 40);
    let want = [
        "key 30 down",
        "key 30 up",
        "key 106 down",
        "key 106 up",
        "key 42 down",
        "button 272 down",
        "button 272 up",
        "key 42 up",
        "button 273 down",
        "button 273 up",
        "vertical 120",
        "horizontal 40",
    ];
    there.gets(&want);
    screen.gets(&[]);
    // What we inject is for the programs here, such as a release that Windows refused before.
    for flags in [0, KEYEVENTF_KEYUP] {
        by_weave(0x1E, flags);
    }
    screen.gets(&["down 41", "char 61", "up 41"]);
    assert_eq!(there.takes(), [""; 0]);

    there.gives_back(0.5);
    wait_until("the pointer is seen", is_shown);
    let at = pointer();
    assert!(
        at.0 >= width - 3 && (at.1 - height / 2).abs() <= 2,
        "{at:?}"
    );
    assert_eq!(get_kvm_status(&daemon)["state"], "home");
    // Everything belongs to the programs here again.
    step(-100, 0);
    wait_until("it moves", || pointer().0 == at.0 - 100);
    tap(0x1E);
    screen.gets(&[
        "down 41 without the mark",
        "char 61",
        "up 41 without the mark",
    ]);
    assert_eq!(there.takes(), [""; 0]);

    // The key goes there, too, and not to the programs here.
    let caps_lock = || {
        by_hand(VK_CAPITAL, 0);
        by_hand(VK_CAPITAL, KEYEVENTF_KEYUP);
    };
    caps_lock();
    there.enter();
    assert_eq!(there.got().caps_lock, true);
    there.gives_back(0.5);
    caps_lock();
    assert_eq!(daemon.stop().code(), Some(0));
}

/// Does `one` again and again on another thread while `other` runs, and also ends it if `other` fails.
fn meanwhile(one: impl Fn() + Sync, other: impl FnOnce()) {
    struct Over<'a>(&'a AtomicBool);
    impl Drop for Over<'_> {
        fn drop(&mut self) {
            self.0.store(true, SeqCst);
        }
    }
    let is_over = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !is_over.load(SeqCst) {
                one();
            }
        });
        let _over = Over(&is_over);
        other();
    });
}

/// Neither does a step from before the crossing go there, nor does one from before coming home move the pointer here.
#[test]
fn a_fast_mouse_does_not_jump_at_the_edge() {
    let Some(_guard) = on_windows("windows_drives_fast") else {
        return;
    };
    let mut daemon = start();
    let _plain = Plain::new();
    let there = There::new(&daemon);
    let (width, height) = size();
    for round in 0..20 {
        // A step counts from the edge, a quarter down, until the pointer is in the middle. So an old one would show in
        // the height.
        let before = there.got().enters.len();
        common::until_some("the pointer crosses", || {
            put_pointer(width - 100, height / 4);
            for _ in 0..10 {
                steps(50, 3, 0);
                sleep(ms(20));
            }
            (there.got().enters.len() > before).then_some(())
        });
        let way = there.stands_at();
        assert_eq!(way.1, 0.0, "{round}: {way:?}");
        assert!((0.0..=1500.0).contains(&way.0), "{round}: {way:?}");

        // The mouse moves on while the pointer comes home. It moves only up and down, so it stays at the edge.
        meanwhile(
            || {
                step(0, 1);
                step(0, -1);
            },
            || {
                there.gives_back(0.5);
                sleep(ms(100));
            },
        );
        let at = pointer();
        assert!(at.0 >= width - 3, "{round}: {at:?}");
    }
    assert_eq!(daemon.stop().code(), Some(0));
}

#[test]
fn what_is_held_hangs_on_no_side() {
    let Some(_guard) = on_windows("windows_drives_held") else {
        return;
    };
    let mut daemon = start();
    let _plain = Plain::new();
    let screen = Screen::open();
    let there = There::new(&daemon);
    // Held at home, let go over there. It is not typed there, and does not stay down here.
    by_place(0x1D, 0);
    by_place(0x1E, 0);
    there.enter();
    by_place(0x1E, 0);
    by_place(0x1E, KEYEVENTF_KEYUP);
    by_place(0x1D, KEYEVENTF_KEYUP);
    wait_until("nothing is held here", || all_down().is_empty());
    let got = there.takes();
    assert!(got.iter().all(|event| !event.ends_with("down")), "{got:?}");
    tap(0x30); // B
    there.gets(&["key 48 down", "key 48 up"]);

    // Held over there, let go at home. Its repeats type nothing here, and other keys work.
    screen.settle();
    by_place(0x2A, 0);
    click_here(MOUSEEVENTF_LEFTDOWN, 0);
    by_place(0x1E, 0);
    there.gets(&["key 42 down", "button 272 down", "key 30 down"]);
    there.gives_back(0.5);
    assert_eq!(all_down(), [0; 0]);
    by_place(0x1E, 0);
    tap(0x31); // N
    click_here(MOUSEEVENTF_LEFTUP, 0);
    for place in [0x2A, 0x1E] {
        by_place(place, KEYEVENTF_KEYUP);
    }
    tap(0x1E);
    screen.gets(&[
        "down 4E without the mark",
        "char 6E",
        "up 4E without the mark",
        "down 41 without the mark",
        "char 61",
        "up 41 without the mark",
    ]);
    assert_eq!(all_down(), [0; 0]);

    // A held button does not cross, and Scroll Lock keeps the pointer here.
    click_here(MOUSEEVENTF_MIDDLEDOWN, 0);
    there.stays_home("a button is held");
    click_here(MOUSEEVENTF_MIDDLEUP, 0);
    by_hand(VK_SCROLL, 0);
    by_hand(VK_SCROLL, KEYEVENTF_KEYUP);
    there.stays_home("Scroll Lock is on");
    assert_eq!(get_kvm_status(&daemon)["locked"], true);
    by_hand(VK_SCROLL, 0);
    by_hand(VK_SCROLL, KEYEVENTF_KEYUP);
    assert_eq!(get_kvm_status(&daemon)["locked"], false);

    // AltGr that is held at the crossing goes there with the next key.
    let alt_gr = 0xE038;
    by_place(alt_gr, 0);
    there.takes();
    there.enter();
    tap(0x10); // Q
    there.gets(&["key 100 down", "key 16 down", "key 100 up", "key 16 up"]);
    by_place(alt_gr, KEYEVENTF_KEYUP);
    wait_until("AltGr is up", || all_down().is_empty());

    // The emergency keys bring everything home, and none of them is left behind.
    for place in [0x1D, 0x38, 0xE05B, 0x01] {
        by_place(place, 0);
    }
    wait_until("the pointer is home", || !there.got().is_driven);
    for place in [0x01, 0xE05B, 0x38, 0x1D] {
        by_place(place, KEYEVENTF_KEYUP);
    }
    assert_eq!(all_down(), [0; 0]);
    assert_eq!(daemon.stop().code(), Some(0));
}

/// A place that the pointer cannot leave, until this is dropped.
struct Boxed;

impl Boxed {
    fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        let place = RECT {
            left,
            top,
            right,
            bottom,
        };
        // SAFETY: the place lives as long as the call.
        assert_ne!(unsafe { ClipCursor(&place) }, 0);
        Self
    }
}

impl Drop for Boxed {
    fn drop(&mut self) {
        // SAFETY: nothing means no box.
        unsafe { ClipCursor(null()) };
    }
}

/// Such as a game does it.
#[test]
fn a_box_around_the_pointer_does_not_shorten_its_steps() {
    let Some(_guard) = on_windows("windows_drives_box") else {
        return;
    };
    let mut daemon = start();
    let _plain = Plain::new();
    let there = There::new(&daemon);
    let (width, height) = size();
    let goes = |what: &str| {
        println!("{what}");
        let before = there.stands_at();
        for (x, y) in [(40, 0), (0, 30), (-90, -50)] {
            for _ in 0..20 {
                step(x, y);
            }
        }
        there.goes(before, (-1000.0, -400.0));
    };
    // The pointer is not in the middle then, but at the border of the box.
    let quarter = Boxed::new(width - 200, 0, width, height / 2);
    there.enter();
    goes("the box was there before");
    there.gives_back(0.25);
    drop(quarter);

    there.enter();
    let small = Boxed::new(10, 10, 50, 50);
    goes("the box came later");
    drop(small);

    println!("the border is near the middle");
    let near = Boxed::new(width / 2 + 30, 0, width, height);
    let before = there.stands_at();
    // Until the service has looked at least once where the pointer is.
    for _ in 0..350 {
        step(-25, 0);
        sleep(ms(2));
    }
    there.goes(before, (-8750.0, 0.0));
    drop(near);
    there.gives_back(0.5);
    assert_eq!(daemon.stop().code(), Some(0));
}

/// The mouse works: steps are quick and move the pointer.
#[track_caller]
fn is_free() {
    sleep(TICK);
    put_pointer(500, 300);
    let start = Instant::now();
    for _ in 0..10 {
        step(-5, 0);
    }
    let took = start.elapsed();
    wait_until("the pointer moves", || pointer() == (450, 300));
    assert!(took < ms(200), "{took:?}");
}

#[test]
fn a_service_that_ends_gives_the_mouse_back() {
    let Some(_guard) = on_windows("windows_drives_killed") else {
        return;
    };
    let mut daemon = start();
    let _plain = Plain::new();
    let _screen = Screen::open();
    let there = There::new(&daemon);
    there.enter();
    by_place(0x2A, 0);
    daemon.crash();
    is_free();
    by_place(0x2A, KEYEVENTF_KEYUP);
    assert_eq!(all_down(), [0; 0]);
    wait_until("the pointer is seen", is_shown);
    tap(0x1E);
    gets_up("41");
}

/// Threads of the daemon that stand still until this is dropped.
struct Frozen(Vec<HANDLE>);

impl Frozen {
    /// `input`: the thread with that name. Else all others.
    fn new(daemon: &DaemonGuard, input: bool) -> Self {
        let process = daemon.pid().expect("it runs");
        let mut threads = Vec::new();
        // SAFETY: the sizes are named, the handles are ours, and each name ends with a zero. The few bytes of the names
        // go with this program.
        unsafe {
            let all = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            let mut entry: THREADENTRY32 = zeroed();
            entry.dwSize = size_of::<THREADENTRY32>() as u32;
            let mut is_one = Thread32First(all, &mut entry);
            while is_one != 0 {
                if entry.th32OwnerProcessID == process {
                    let rights = THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION;
                    let thread = OpenThread(rights, 0, entry.th32ThreadID);
                    assert!(!thread.is_null());
                    let mut name = null_mut();
                    GetThreadDescription(thread, &mut name);
                    let len = (0..).take_while(|i| *name.add(*i) != 0).count();
                    let name = String::from_utf16_lossy(std::slice::from_raw_parts(name, len));
                    if (name == "input") == input {
                        threads.push(thread);
                    } else {
                        CloseHandle(thread);
                    }
                }
                is_one = Thread32Next(all, &mut entry);
            }
            CloseHandle(all);
            assert!(!threads.is_empty(), "no such thread");
            for thread in &threads {
                assert_ne!(SuspendThread(*thread), u32::MAX);
            }
        }
        Self(threads)
    }
}

impl Drop for Frozen {
    fn drop(&mut self) {
        for thread in &self.0 {
            // SAFETY: the handles are ours.
            unsafe {
                ResumeThread(*thread);
                CloseHandle(*thread);
            }
        }
    }
}

#[test]
fn a_thread_that_hangs_loses_the_mouse() {
    let Some(_guard) = on_windows("windows_drives_hangs") else {
        return;
    };
    let mut daemon = start();
    let _plain = Plain::new();
    let there = There::new(&daemon);
    there.enter();
    let hangs = Frozen::new(&daemon, true);
    let since = Instant::now();
    step(1, 0);
    let held = since.elapsed();
    println!("while the thread hangs, a step takes {held:?}");
    assert!(held > ms(100), "nobody had to wait for the thread");
    daemon.wait_for_log("its hooks were taken out");
    println!("the hooks were out after {:?}", since.elapsed());
    assert!(since.elapsed() < Duration::from_secs(4));
    wait_until("the other computer knows it", || !there.got().is_driven);
    wait_until("the pointer is back", || pointer().0 >= size().0 - 3);
    is_free();
    // The service lives, and says that nothing crosses any more.
    let status = get_kvm_status(&daemon);
    assert_eq!(status["state"], "home");
    assert_eq!(status["capture"], "none");
    assert_eq!(status["captureWhy"], "mouse_hung");
    // Other settings open it again, but not while the thread hangs: it would say that all is well, and nothing crosses.
    for edge in ["left", "right"] {
        let place = json!({"place": {"device": "8123456789abcdef0123456789abcdef", "edge": edge}});
        let answer = daemon.ipc_call("kvm", place.as_object().expect("a map").clone());
        assert!(answer.ok, "{answer:?}");
        wait_until("it says again that the mouse hung", || {
            let status = get_kvm_status(&daemon);
            assert_ne!(status["capture"], "windows");
            status["captureWhy"] == "mouse_hung"
        });
    }
    drop(hangs);
    is_free();
    // The thread is gone, and another one does it.
    wait_until("the edge is open", || {
        get_kvm_status(&daemon)["capture"] == "windows"
    });
    there.enter();
    there.gives_back(0.5);
    assert_eq!(daemon.stop().code(), Some(0));
}

#[test]
fn a_service_that_hangs_gives_the_mouse_back() {
    let Some(_guard) = on_windows("windows_drives_silent") else {
        return;
    };
    let mut daemon = start();
    let _plain = Plain::new();
    let there = There::new(&daemon);
    there.enter();
    let hangs = Frozen::new(&daemon, false);
    let since = Instant::now();
    wait_until("the pointer is back at the edge", || {
        step(1, 0);
        sleep(ms(20));
        pointer().0 >= size().0 - 3
    });
    println!("the mouse was back after {:?}", since.elapsed());
    assert!(since.elapsed() > ms(1400) && since.elapsed() < Duration::from_secs(3));
    is_free();
    wait_until("the pointer is seen", is_shown);
    drop(hangs);
    wait_until("the other computer knows it", || !there.got().is_driven);
    // It works as before.
    there.enter();
    there.gives_back(0.5);
    assert_eq!(daemon.stop().code(), Some(0));
}

#[test]
fn driving_and_being_driven_take_turns() {
    let Some(_guard) = on_windows("windows_drives_turns") else {
        return;
    };
    let mut daemon = start();
    let _plain = Plain::new();
    let there = There::new(&daemon);
    for route in 1..=10 {
        there.enter();
        // In one round Shift is held then. The thread that keeps its release must make room for the other one.
        let is_held = route == 5;
        if is_held {
            by_place(0x2A, 0);
        }
        there.gives_back(0.5);
        let body = json!({"edge": "right", "position": 0.5});
        let enter = Packet::kvm(packet::TYPE_KVM_ENTER, route, body);
        there.say.send(enter).expect("the thread runs");
        let is_driven = || get_kvm_status(&daemon)["state"] == "driven";
        wait_until("this one is driven", is_driven);
        if is_held {
            // It ends after 2 s if nobody listens for a hand here.
            sleep(ms(2500));
            assert!(is_driven(), "with a key held");
            by_place(0x2A, KEYEVENTF_KEYUP);
        }
        let leave = Packet::kvm(packet::TYPE_KVM_LEAVE, route, json!({}));
        there.say.send(leave).expect("the thread runs");
        wait_until("nobody is driven", || {
            get_kvm_status(&daemon)["state"] == "home"
        });
    }
    // The link is gone while the pointer is away.
    there.enter();
    drop(there);
    wait_until("the pointer is home", || pointer().0 >= size().0 - 3);
    is_free();
    assert_eq!(daemon.stop().code(), Some(0));
}

/// Of the thread that hears the mouse. A number, so that other threads can have it.
fn input_window() -> isize {
    let class = wide("deskweaved input");
    // SAFETY: the name ends with a zero.
    let find = || unsafe { FindWindowExW(HWND_MESSAGE, null_mut(), class.as_ptr(), null()) };
    common::until_some("the window of the thread", || {
        let window = find();
        (!window.is_null()).then_some(window as isize)
    })
}

/// `false`: it has all the messages that Windows keeps for a thread.
fn sends(window: isize, message: u32) -> bool {
    // SAFETY: only numbers go over.
    unsafe { PostMessageW(window as HWND, message, 0, 0) != 0 }
}

/// Then the pointer cannot be sent home with a message.
#[test]
fn a_thread_with_too_many_messages_gives_the_mouse_back() {
    let Some(_guard) = on_windows("windows_drives_full") else {
        return;
    };
    let mut daemon = start();
    let _plain = Plain::new();
    let there = There::new(&daemon);
    let window = input_window();

    // The daemon is silent, so the thread itself brings it home.
    there.enter();
    let hangs = Frozen::new(&daemon, false);
    while sends(window, WM_NULL) {}
    meanwhile(
        || {
            sends(window, WM_NULL);
        },
        || {
            wait_until("the pointer is back at the edge", || {
                step(1, 0);
                sleep(ms(20));
                pointer().0 >= size().0 - 3
            });
        },
    );
    is_free();
    drop(hangs);
    wait_until("the other computer knows it", || !there.got().is_driven);

    // The daemon wants it home, and the thread was busy for a moment.
    there.enter();
    let hangs = Frozen::new(&daemon, true);
    while sends(window, WM_NULL) {}
    let back = Packet::kvm(
        packet::TYPE_KVM_RETURN,
        there.got().route,
        json!({"position": 0.5}),
    );
    there.say.send(back).expect("the thread runs");
    wait_until("the other computer knows it", || !there.got().is_driven);
    drop(hangs);
    is_free();
    daemon.wait_for_log("its hooks were taken out");
    assert_eq!(daemon.stop().code(), Some(0));
}

#[test]
fn a_key_that_must_be_held_opens_the_edge() {
    let Some(_guard) = on_windows("windows_drives_modifier") else {
        return;
    };
    let _plain = Plain::new();
    for (name, place) in [("control", 0x1D), ("alt", 0x38), ("shift", 0x2A)] {
        println!("{name}");
        let folder = DaemonGuard::new_temp();
        let config = folder.path().join("config");
        fs::create_dir_all(&config).expect("a folder");
        let body = json!({"mdns": false, "icon": false, "kvm": {"crossModifier": name}});
        fs::write(config.join("config.json"), body.to_string()).expect("write");
        let options = DaemonOptions {
            allow: &["control"],
            ..DaemonOptions::default()
        };
        let mut daemon = DaemonGuard::start_in(folder, options);
        assert_eq!(get_kvm_status(&daemon)["crossModifier"], name);
        let there = There::new(&daemon);
        there.stays_home("the key is not held");
        by_place(place, 0);
        there.enter();
        by_place(place, KEYEVENTF_KEYUP);
        there.gives_back(0.5);
        assert_eq!(all_down(), [0; 0]);
        assert_eq!(daemon.stop().code(), Some(0));
    }
}

/// It can find the window of the thread, and send it what the daemon does.
#[test]
fn another_program_cannot_begin_for_the_daemon() {
    let Some(_guard) = on_windows("windows_drives_begin") else {
        return;
    };
    let mut daemon = start();
    let _plain = Plain::new();
    let there = There::new(&daemon);
    let begins = || {
        assert!(sends(input_window(), WM_APP + 1));
        sleep(ms(300));
    };
    there.enter();
    there.gives_back(0.5);
    put_pointer(500, 300);
    begins();
    assert_eq!(pointer(), (500, 300));
    there.enter();
    begins();
    tap(0x1E);
    there.gets(&["key 30 down", "key 30 up"]);
    there.gives_back(0.5);
    is_free();
    assert_eq!(daemon.stop().code(), Some(0));
}

/// 8000 steps a second at home, as the fastest mice have them, and then none.
#[test]
fn a_fast_mouse_costs_little() {
    let Some(_guard) = on_windows("windows_drives_cost") else {
        return;
    };
    let mut daemon = start();
    let _plain = Plain::new();
    let there = There::new(&daemon);
    let id = daemon.pid().expect("it runs");
    // SAFETY: the times are ours to write, and the process is one that this program has started.
    let busy = || unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
        let mut times: [FILETIME; 4] = zeroed();
        let [start, end, system, user] = &mut times;
        assert_ne!(GetProcessTimes(process, start, end, system, user), 0);
        CloseHandle(process);
        let units =
            |time: &FILETIME| u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
        Duration::from_nanos((units(system) + units(user)) * 100)
    };
    put_pointer(500, 300);
    let share = |what: &str, count: usize| {
        let (start, before) = (Instant::now(), busy());
        let (mut sent, mut dx) = (0, 1);
        while start.elapsed() < Duration::from_secs(4) {
            let due = (start.elapsed().as_secs_f64() * count as f64) as usize;
            if due > sent {
                steps(due - sent, dx, 0);
                (sent, dx) = (due, -dx);
            }
            sleep(ms(5));
        }
        let share = (busy() - before).as_secs_f64() / start.elapsed().as_secs_f64() * 100.0;
        println!("{what}: {sent} steps, {share:.1} % of a processor core");
        share
    };
    // Twice: right after the start the service still has something to do.
    let still = share("the mouse stands still", 0).min(share("still", 0));
    // Twice, because the machines of GitHub are now and then twice as slow. The limit only finds a mistake that
    // costs much: to wake the service at each step costs 1 to 3 % more, because Windows hands over many steps at once.
    let fast = share("a fast mouse", 8000).min(share("once more", 8000));
    assert!(still < 1.0 && fast < 5.0, "{still} {fast}");
    // Each step waits for our answer then, so it costs more. This program is not an optimised one, and other programs
    // use the machine, so the limit only finds a real mistake.
    there.enter();
    let still = share("the same while the pointer is away: it stands still", 0);
    let usual = share("an ordinary fast mouse", 1000);
    share("a very fast mouse", 8000);
    assert!(still < 2.0 && usual < 40.0, "{still} {usual}");
    drop(there);
    assert_eq!(daemon.stop().code(), Some(0));
}

/// The hooks of an ordinary program hear nothing there.
#[test]
fn what_we_cannot_hear_brings_the_pointer_home() {
    let Some(_guard) = on_windows("windows_drives_raised") else {
        return;
    };
    let folder = DaemonGuard::new_temp();
    let daemon = with_fewer_rights(common::DAEMON_BIN.as_ref(), folder.path());
    let mut daemon = DaemonGuard::start(DaemonOptions {
        allow: &["control"],
        program: Some(daemon),
        ..DaemonOptions::default()
    });
    let _plain = Plain::new();
    let there = There::new(&daemon);
    let mut ordinary = ordinary_in_front(folder.path());

    there.enter();
    let raised = Screen::open();
    wait_until("the pointer is home", || !there.got().is_driven);
    is_free();
    let why = || get_kvm_status(&daemon)["lastEnd"]["why"].clone();
    assert_eq!(why(), "raised_home");
    there.stays_home("a program with more rights is in front");
    assert_eq!(why(), "raised_home");
    drop(raised);
    let class = wide("WeaveTestDriven");
    let id = ordinary.id();
    let ordinary_comes_back = || {
        let mut since = Instant::now();
        wait_until("the ordinary program stays in front", || {
            if in_front() != id {
                since = Instant::now();
                // The start menu may be open, and comes back a moment later.
                by_hand(VK_ESCAPE, 0);
                by_hand(VK_ESCAPE, KEYEVENTF_KEYUP);
                // SAFETY: the name ends with a zero, and the rest are numbers.
                unsafe { SetForegroundWindow(FindWindowW(class.as_ptr(), null())) };
            }
            since.elapsed() > ms(500)
        });
    };
    ordinary_comes_back();

    there.enter();
    by_place(0x2A, 0);
    let away = Away::new();
    wait_until("the pointer is home", || !there.got().is_driven);
    assert_eq!(why(), "locked_home");
    drop(away);
    by_place(0x2A, KEYEVENTF_KEYUP);
    wait_until("the desktop is back", || {
        let mut at = POINT { x: 0, y: 0 };
        // SAFETY: the place is ours to write.
        unsafe { GetCursorPos(&mut at) != 0 }
    });
    ordinary_comes_back();
    is_free();
    there.enter();
    there.gives_back(0.5);
    drop(ordinary.stdin.take());
    ordinary.wait().expect("its end");
    assert_eq!(all_down(), [0; 0]);
    assert_eq!(daemon.stop().code(), Some(0));
}

/// The next larger scale for the screen, until this is gone. The settings of Windows do it with the same two calls,
/// whose numbers no page of Microsoft has. With them the runner's screen of 1024 x 768 gets 125 %.
struct Larger {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    was: i32,
    /// Else this program is told places as if the scale were 1.
    before: DPI_AWARENESS_CONTEXT,
}

/// The scales are numbered from the one that Windows recommends, which is 0.
#[repr(C)]
struct Scales {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    numbers: [i32; 3],
}

impl Larger {
    fn new() -> Self {
        let (mut paths, mut modes) = (0, 0);
        // SAFETY: zero is a valid value for each number in them, and the lists are as long as Windows asks for.
        let mut scales: Scales = unsafe {
            let only = QDC_ONLY_ACTIVE_PATHS;
            assert_eq!(GetDisplayConfigBufferSizes(only, &mut paths, &mut modes), 0);
            let mut path: Vec<DISPLAYCONFIG_PATH_INFO> = vec![zeroed(); paths as usize];
            let mut mode: Vec<DISPLAYCONFIG_MODE_INFO> = vec![zeroed(); modes as usize];
            let (to_paths, to_modes) = (path.as_mut_ptr(), mode.as_mut_ptr());
            let asked =
                QueryDisplayConfig(only, &mut paths, to_paths, &mut modes, to_modes, null_mut());
            assert_eq!(asked, 0);
            let mut scales: Scales = zeroed();
            scales.header.adapterId = path[0].sourceInfo.adapterId;
            scales.header.id = path[0].sourceInfo.id;
            scales
        };
        scales.header.r#type = -3;
        scales.header.size = size_of::<Scales>() as u32;
        // SAFETY: the size is named, and only this thread is told other places.
        let before = unsafe {
            assert_eq!(DisplayConfigGetDeviceInfo(&mut scales.header), 0);
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
        };
        let [_, was, most] = scales.numbers;
        assert!(was < most, "this screen has no larger scale");
        let larger = Self {
            header: scales.header,
            was,
            before,
        };
        larger.set(was + 1);
        larger
    }

    fn set(&self, number: i32) {
        #[repr(C)]
        struct Scale {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
            number: i32,
        }
        let mut header = self.header;
        header.r#type = -4;
        header.size = size_of::<Scale>() as u32;
        let scale = Scale { header, number };
        // SAFETY: the size is named.
        assert_eq!(unsafe { DisplayConfigSetDeviceInfo(&scale.header) }, 0);
        sleep(ms(1000));
    }
}

impl Drop for Larger {
    fn drop(&mut self) {
        self.set(self.was);
        // SAFETY: what it was.
        unsafe { SetThreadDpiAwarenessContext(self.before) };
    }
}

/// Windows moves its own mouse by more real pixels on such a screen.
#[test]
fn on_a_screen_with_another_scale_a_step_counts_scaled_pixels() {
    let Some(_guard) = on_windows("windows_scale") else {
        return;
    };
    let _plain = Plain::new();
    let _larger = Larger::new();
    let mut daemon = start();
    let by_hand = |count: usize| {
        put_pointer(100, 300);
        (0..count).for_each(|_| step(10, 0));
        sleep(ms(200));
        f64::from(pointer().0 - 100)
    };
    let scale = by_hand(20) / 200.0;
    assert!(
        scale > 1.2,
        "a hand here moves the pointer {scale} pixels for each step"
    );

    // What comes in, also in parts of a pixel.
    let mut driver = Driver::new(&daemon);
    driver.may_drive(&daemon);
    driver.enter("left", 0.5);
    let start = pointer().0;
    for (count, by, way) in [
        (1, 200.0, 200.0),
        (100, 0.25, 225.0),
        (100, -0.25, 200.0),
        (200, -0.75, 50.0),
    ] {
        (0..count).for_each(|_| driver.step(by, 0.0));
        driver.done();
        let (went, want) = (f64::from(pointer().0 - start), way * scale);
        assert!(
            (went - want).abs() <= 1.0,
            "{count} times {by}: {went}, not {want}"
        );
    }

    // The way home is 60 pixels of the hand over there and never more, whatever scale it has.
    for (theirs, comes_in) in [(None, 3.0), (Some(1.5), 2.0), (Some(2.0), 1.5)] {
        driver.route += 1;
        (driver.seq, driver.moves, driver.way) = (0, 0, (0.0, 0.0));
        let mut enter = json!({"edge": "left", "position": 0.5});
        if let Some(theirs) = theirs {
            enter["scale"] = json!(theirs);
        }
        driver.say(packet::TYPE_KVM_ENTER, enter);
        assert_eq!(driver.peer.read_packet().packet_type, packet::TYPE_KVM_LANE);
        // After the time in which an arrival cannot go back at once.
        sleep(ms(700));
        let mut hand = 0;
        let back = loop {
            driver.step(-comes_in, 0.0);
            hand += 3;
            sleep(ms(20));
            driver.say(packet::TYPE_KVM_PING, json!({}));
            let answer = driver.peer.read_packet().packet_type;
            if answer != packet::TYPE_KVM_PONG {
                break answer;
            }
            assert!(hand < 300, "{theirs:?}: it does not get home");
        };
        assert_eq!(back, packet::TYPE_KVM_RETURN);
        assert!((57..=60).contains(&hand), "{theirs:?}: {hand}");
        sleep(ms(700));
    }
    drop(driver);

    // What goes out.
    let there = There::new(&daemon);
    there.enter();
    let before = there.stands_at().0;
    (0..20).for_each(|_| step(10, 0));
    let went = there.stands_at().0 - before;
    assert!((went - 200.0).abs() <= 1.0, "{went}");
    let told = there.got().scale.as_f64().expect("a scale");
    assert!((told - scale).abs() < 0.01, "{told}, not {scale}");
    drop(there);
    assert_eq!(daemon.stop().code(), Some(0));
}
