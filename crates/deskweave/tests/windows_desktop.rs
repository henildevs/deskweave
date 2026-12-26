// SPDX-License-Identifier: GPL-3.0-only

//! The icon beside the clock, the end of the session and the start at login, on a real desktop. The tests
//! say to our hidden window what the panel and Windows say to it.
#![cfg(all(windows, feature = "icon"))]

mod common;

use std::fs;
use std::net::UdpSocket;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::null;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use common::peer::RawLinkPeer;
use common::watcher::Watcher;
use common::{DAEMON_BIN, DaemonGuard, DaemonOptions, until_some, wait_until};
use deskweave::packet::{self, Packet};
use deskweave::windows_start::Program;
use deskweave_core::pipe::wide;
use serde_json::{Map, Value, json};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WPARAM};
use windows_sys::Win32::System::Threading::{
    GR_GDIOBJECTS, GR_USEROBJECTS, GetGuiResources, OpenThread, ResumeThread, SuspendThread,
    THREAD_SUSPEND_RESUME,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_ESCAPE, VK_RETURN};
use windows_sys::Win32::UI::Shell::{
    NIN_BALLOONUSERCLICK, NIN_SELECT, NINF_KEY, NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetMenuItemCount, GetMenuStringW, GetWindowTextW, GetWindowThreadProcessId,
    HMENU, IsWindowVisible, MF_BYPOSITION, MN_GETHMENU, PBT_APMRESUMEAUTOMATIC, PostMessageW,
    PostThreadMessageW, RegisterWindowMessageW, SMTO_NORMAL, SendMessageTimeoutW, WM_APP, WM_CLOSE,
    WM_CONTEXTMENU, WM_ENDSESSION, WM_KEYDOWN, WM_NULL, WM_POWERBROADCAST, WM_QUERYENDSESSION,
    WM_QUIT, WM_SETTINGCHANGE,
};

const OFF: &str = "Turn off for now";
const QUIT: &str = "Quit (this computer cannot be reached then)";
/// What the panel says about our icon comes in this message.
const ICON: u32 = WM_APP + 2;
/// In place of the two long times of the daemon, see `DESKWEAVE_ICON_WAIT_MS`.
const WAIT_MS: u32 = 2000;

/// There is one desktop: one menu at a time, and one test starts the panel anew.
static DESK: Mutex<()> = Mutex::new(());

fn desk() -> MutexGuard<'static, ()> {
    DESK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn options() -> DaemonOptions {
    DaemonOptions {
        icon: true,
        env: vec![("DESKWEAVE_ICON_WAIT_MS", WAIT_MS.to_string())],
        ..DaemonOptions::default()
    }
}

fn start() -> DaemonGuard {
    let daemon = DaemonGuard::start(options());
    wait_until("the icon", || is_shown(&daemon) == Some(true));
    daemon
}

fn settings(daemon: &DaemonGuard) -> Value {
    let answer = daemon.ipc_call("settings", Map::new());
    answer.result.expect("settings")
}

fn is_shown(daemon: &DaemonGuard) -> Option<bool> {
    settings(daemon)["iconShown"].as_bool()
}

/// The windows of this class that belong to the daemon.
fn windows_of(daemon: &DaemonGuard, class: &str) -> Vec<HWND> {
    let (class, mut window) = (wide(class), std::ptr::null_mut());
    let mut windows = Vec::new();
    loop {
        // SAFETY: The name of the class ends with a zero, and `owner` takes a number.
        unsafe {
            window = FindWindowExW(std::ptr::null_mut(), window, class.as_ptr(), null());
            let mut owner = 0;
            GetWindowThreadProcessId(window, &raw mut owner);
            if window.is_null() {
                return windows;
            }
            if Some(owner) == daemon.pid() {
                windows.push(window);
            }
        }
    }
}

fn window_of(daemon: &DaemonGuard, class: &str) -> Option<HWND> {
    windows_of(daemon, class).first().copied()
}

fn hidden(daemon: &DaemonGuard) -> HWND {
    let window = window_of(daemon, "deskweaved").expect("a hidden window");
    let mut title = [0; 20];
    // SAFETY: It only asks, and the length is that of `title`.
    let (is_visible, length) = unsafe {
        let is_visible = IsWindowVisible(window);
        (is_visible, GetWindowTextW(window, title.as_mut_ptr(), 20))
    };
    assert_eq!(is_visible, 0);
    // Windows shows this name if the end of the session has to wait for us.
    assert_eq!(String::from_utf16_lossy(&title[..length as usize]), "Weave");
    window
}

fn thread_of(window: HWND) -> u32 {
    // SAFETY: Without a place for the process, only the thread comes back.
    unsafe { GetWindowThreadProcessId(window, std::ptr::null_mut()) }
}

fn post(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) {
    // SAFETY: Only numbers go over.
    let is_sent = unsafe { PostMessageW(window, message, wparam, lparam) };
    assert_ne!(is_sent, 0);
}

/// Waits for the answer, for 10 s at most.
fn ask(window: HWND, message: u32, wparam: WPARAM) -> Option<usize> {
    let mut answer = 0;
    // SAFETY: Only numbers go over, and `answer` takes one.
    let is_answered = unsafe {
        SendMessageTimeoutW(
            window,
            message,
            wparam,
            0,
            SMTO_NORMAL,
            10_000,
            &raw mut answer,
        )
    };
    (is_answered != 0).then_some(answer)
}

/// Whether the panel itself knows our icon.
fn is_in_panel(window: HWND) -> bool {
    let id = NOTIFYICONIDENTIFIER {
        cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: window,
        uID: 1,
        ..NOTIFYICONIDENTIFIER::default()
    };
    // SAFETY: The size is right, and the place on the screen goes into a new `RECT`.
    unsafe { Shell_NotifyIconGetRect(&raw const id, &mut Default::default()) == 0 }
}

/// The menu on the screen.
struct Menu {
    owner: HWND,
    labels: Vec<String>,
}

impl Menu {
    fn open(daemon: &DaemonGuard) -> Self {
        Self::open_by(daemon, &[WM_CONTEXTMENU])
    }

    /// `says`: what the panel tells us.
    fn open_by(daemon: &DaemonGuard, says: &[u32]) -> Self {
        wait_until("no menu", || window_of(daemon, "#32768").is_none());
        let owner = hidden(daemon);
        let place = 300 | 300 << 16;
        for word in says {
            post(owner, ICON, place, *word as LPARAM);
        }
        let labels = until_some("a menu", || {
            let menu = window_of(daemon, "#32768")?;
            let menu = ask(menu, MN_GETHMENU, 0).filter(|menu| *menu != 0)? as HMENU;
            // SAFETY: Menus can be read by all programs of the desktop. If it is gone, there are -1.
            let count = unsafe { GetMenuItemCount(menu) };
            let label = |at| {
                let mut text = [0; 300];
                // SAFETY: The length is that of `text`.
                let length = unsafe {
                    GetMenuStringW(menu, at as u32, text.as_mut_ptr(), 300, MF_BYPOSITION)
                };
                String::from_utf16_lossy(&text[..length as usize])
            };
            (count > 0).then(|| (0..count).map(label).collect())
        });
        Self { owner, labels }
    }

    fn texts(&self) -> Vec<&str> {
        let texts = self.labels.iter().map(String::as_str);
        texts.filter(|text| !text.is_empty()).collect()
    }

    /// With the keyboard, which steps over the lines.
    fn choose(self, label: &str) {
        let texts = self.texts();
        let at = texts.iter().position(|text| *text == label);
        for _ in 0..=at.unwrap_or_else(|| panic!("{texts:?}")) {
            self.press(VK_DOWN);
        }
        self.press(VK_RETURN);
    }

    fn press(&self, key: u16) {
        post(self.owner, WM_KEYDOWN, key.into(), 0);
    }
}

#[test]
fn the_menu_says_how_things_are_and_turns_all_off_and_on() {
    let _desk = desk();
    let daemon = start();
    assert!(is_in_panel(hidden(&daemon)));
    let menu = Menu::open(&daemon);
    assert_eq!(menu.texts(), ["Nobody is here", OFF, QUIT]);
    menu.press(VK_ESCAPE);
    // For one Enter on the icon Windows says this twice. The keys come after both.
    let enter = NIN_SELECT | NINF_KEY;
    Menu::open_by(&daemon, &[enter, enter]).choose(OFF);
    let is_paused = || settings(&daemon)["paused"] == true;
    wait_until("the pause", is_paused);
    // It lasts over a restart, and the icon stays: its menu is the way back.
    let daemon = start_again(daemon);
    assert_eq!(settings(&daemon)["paused"], true);
    let menu = Menu::open(&daemon);
    let after = ["Turned off for now", "Turn on again", QUIT];
    assert_eq!(menu.texts(), after);
    menu.press(VK_ESCAPE);
    wait_until("no menu", || window_of(&daemon, "#32768").is_none());
    assert_eq!(settings(&daemon)["paused"], true);
    Menu::open(&daemon).choose("Turn on again");
    wait_until("the end of the pause", || {
        settings(&daemon)["paused"] == false
    });
}

/// The first two of three come, and then no more. While the app is in front, it says that itself.
#[test]
#[cfg(feature = "files")]
fn files_have_a_pop_up_unless_the_app_is_in_front() {
    let _desk = desk();
    let mut options = options();
    options.env.push(("DESKWEAVE_AWAY_MS", "500".to_owned()));
    let gap = ("DESKWEAVE_FILES_BATCH_GAP_MS", "300".to_owned());
    options.env.push(gap);
    options.allow = &["files-receive"];
    let daemon = DaemonGuard::start(options);
    // Nothing is told while it pairs, and its link begins anew.
    let icon = |on: bool| {
        let args = json!({ "icon": on }).as_object().cloned();
        let set = daemon.ipc_call("settings", args.expect("a map"));
        assert!(set.ok, "{:?}", set.error);
    };
    icon(false);
    let peer = RawLinkPeer::connect_and_pair(&daemon, &"a".repeat(32), "Desk");
    icon(true);
    wait_until("the icon", || is_shown(&daemon) == Some(true));
    let pop_ups = || daemon.stderr_text().matches("a pop-up: who came").count();
    let ended = || {
        let files = daemon.ipc_call("files", Map::new()).result;
        let files = files.expect("the files");
        let all = files["transfers"].as_array().expect("a list").clone();
        all.iter().filter(|t| t["state"] == "failed").count()
    };
    let come = || {
        for name in ["1", "2"] {
            let body = json!({ "filename": name, "numberOfFiles": 3 });
            let body = body.as_object().cloned().expect("a map");
            peer.send(&Packet::new(packet::TYPE_SHARE, body));
        }
    };
    let _window = Watcher::start(&daemon, json!({ "window": true }));
    assert!(
        daemon
            .ipc_call("front", json!({ "on": true }))
            .result
            .is_some()
    );
    come();
    wait_until("the end of the first", || ended() == 1);
    thread::sleep(Duration::from_secs(1));
    assert_eq!(pop_ups(), 0, "the app says it");
    assert!(
        daemon
            .ipc_call("front", json!({ "on": false }))
            .result
            .is_some()
    );
    come();
    wait_until("the pop-up", || pop_ups() == 1);
}

/// Comes back when the request has its pop-up.
fn asks_to_connect(daemon: &DaemonGuard) -> RawLinkPeer {
    let id = "a".repeat(32);
    let cert = common::peer::make_cert_with_cn(&id);
    let peer = RawLinkPeer::connect(daemon, &id, "Desk", common::capabilities(), cert);
    peer.send(&Packet::pair_request(packet::now_secs()));
    daemon.wait_for_log("a pop-up: somebody wants to connect");
    peer
}

/// Stops it, and starts it with the same folders.
fn start_again(mut daemon: DaemonGuard) -> DaemonGuard {
    let dirs = [&daemon.config_dir, &daemon.data_dir, &daemon.runtime_dir];
    let [config, data, runtime] = dirs.map(Clone::clone);
    let tmp = std::mem::replace(&mut daemon.tmp, DaemonGuard::new_temp());
    assert!(daemon.stop().success());
    let daemon = DaemonGuard::start_with_dirs(tmp, options(), config, data, runtime);
    wait_until("the icon", || is_shown(&daemon) == Some(true));
    daemon
}

/// How it ended, and how long that took.
fn end_of(mut daemon: DaemonGuard, begin: Instant) -> (Option<i32>, Duration) {
    let mut child = daemon.child.take().expect("it was started");
    let end = begin + Duration::from_secs(15);
    while child.try_wait().expect("look").is_none() && Instant::now() < end {
        thread::sleep(Duration::from_millis(10));
    }
    let took = begin.elapsed();
    let _ = child.kill(); // if it still runs
    let code = child.wait().expect("wait").code();
    assert!(daemon.stderr_text().contains("stopped"));
    (code, took)
}

/// Windows gives a program 5 s. The plan wants 2 s, and a computer of CI can be slow.
const AT_THE_END: Duration = Duration::from_secs(4);

#[test]
fn quit_in_the_menu_ends_it() {
    let _desk = desk();
    let daemon = start();
    Menu::open(&daemon).choose(QUIT);
    let (code, took) = end_of(daemon, Instant::now());
    assert_eq!(code, Some(0));
    assert!(took < AT_THE_END, "{took:?}");
}

#[test]
fn the_end_of_the_session_ends_it_in_time() {
    let _desk = desk();
    for has_menu in [false, true] {
        let daemon = start();
        let window = hidden(&daemon);
        let _peer = asks_to_connect(&daemon);
        if has_menu {
            Menu::open(&daemon);
        }
        assert_eq!(ask(window, WM_QUERYENDSESSION, 0), Some(1), "we agree");
        // Another program did not agree, so the session goes on.
        assert_eq!(ask(window, WM_ENDSESSION, 0), Some(0));
        assert_eq!(is_shown(&daemon), Some(true));
        let begin = Instant::now();
        // As soon as this is answered, Windows may end the program.
        let window = window as usize;
        let answer = thread::spawn(move || ask(window as HWND, WM_ENDSESSION, 1));
        while !answer.is_finished() {
            let windows = windows_of(&daemon, "deskweaved").len();
            assert!(windows <= 1, "another icon while it ends");
            thread::sleep(Duration::from_millis(2));
        }
        assert!(
            daemon.stderr_text().contains("stopped"),
            "answered too early"
        );
        let (code, took) = end_of(daemon, begin);
        assert_eq!(code, Some(0));
        assert!(took < AT_THE_END, "{took:?}");
    }
}

/// So an installer asks a program without a console to end. A menu can be open.
#[test]
fn who_asks_it_to_close_gets_a_clean_end() {
    let _desk = desk();
    for has_menu in [false, true] {
        let daemon = start();
        let window = hidden(&daemon);
        if has_menu {
            Menu::open(&daemon);
        }
        let begin = Instant::now();
        post(window, WM_CLOSE, 0, 0);
        let (code, took) = end_of(daemon, begin);
        assert_eq!(code, Some(0));
        assert!(took < AT_THE_END, "{took:?}");
    }
}

/// Nobody can send a computer of CI to sleep. So the test says what Windows says after it.
#[test]
fn after_sleep_the_connections_are_made_anew() {
    let _desk = desk();
    let nowhere = UdpSocket::bind(("127.0.0.1", 0)).expect("bind");
    let daemon = DaemonGuard::start(DaemonOptions {
        discovery_targets: nowhere.local_addr().expect("address").to_string(),
        hears_network: true,
        ..options()
    });
    wait_until("the icon", || is_shown(&daemon) == Some(true));
    let peer = RawLinkPeer::connect_and_pair(&daemon, &"b".repeat(32), "Desk");
    let calls = || daemon.stderr_text().matches("announce targets: [").count();
    let before = calls();
    let resume = PBT_APMRESUMEAUTOMATIC as WPARAM;
    post(hidden(&daemon), WM_POWERBROADCAST, resume, 0);
    wait_until("the old link is closed", || peer.is_closed());
    wait_until("the others are called", || calls() > before + 1);
}

/// The thread of a window that stands still until this goes.
struct Halt(HANDLE);

impl Halt {
    fn new(window: HWND) -> Self {
        // SAFETY: Only numbers go in. The handle is closed in `drop`.
        let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, thread_of(window)) };
        // It answers this while it waits for messages, and goes on waiting. So it does not stop in the middle of
        // something that the other thread needs, too, such as the lock for memory.
        ask(window, WM_NULL, 0);
        assert!(!thread.is_null());
        // SAFETY: The handle is open and has the right for this.
        assert_eq!(unsafe { SuspendThread(thread) }, 0);
        Self(thread)
    }
}

impl Drop for Halt {
    fn drop(&mut self) {
        // SAFETY: The handle is ours, and closed once. The thread may be gone.
        unsafe {
            ResumeThread(self.0);
            CloseHandle(self.0);
        }
    }
}

/// While the thread stands still, the daemon goes on, says so, can have another one, and can be stopped.
#[test]
fn a_thread_that_hangs_holds_nothing_up() {
    let _desk = desk();
    let daemon = start();
    let halt = Halt::new(hidden(&daemon));
    assert!(daemon.run_cli(&["pause", "on"]).status.success());
    daemon.wait_for_log("the icon does not answer");
    assert_eq!(is_shown(&daemon), Some(false));
    drop(halt);
    wait_until("the icon", || is_shown(&daemon) == Some(true));
    let old = hidden(&daemon);
    let halt = Halt::new(old);
    let switch = |on: &str| assert!(daemon.run_cli(&["feature", on, "icon"]).status.success());
    switch("off");
    daemon.wait_for_log("the icon goes");
    switch("on");
    wait_until("another one", || is_shown(&daemon) == Some(true));
    drop(halt);
    wait_until("the end of the old one", || {
        !windows_of(&daemon, "deskweaved").contains(&old)
    });
    let _halt = Halt::new(hidden(&daemon));
    let begin = Instant::now();
    assert!(daemon.run_cli(&["stop"]).status.success());
    let (code, took) = end_of(daemon, begin);
    assert_eq!(code, Some(0));
    assert!(took < AT_THE_END, "{took:?}");
}

#[test]
fn a_thread_that_ends_is_replaced() {
    let _desk = desk();
    let daemon = start();
    let before = hidden(&daemon);
    // SAFETY: Only numbers go over.
    assert_ne!(
        unsafe { PostThreadMessageW(thread_of(before), WM_QUIT, 0, 0) },
        0
    );
    daemon.wait_for_log("no icon in the panel: its thread has ended");
    wait_until("the icon", || {
        let window = window_of(&daemon, "deskweaved");
        window.is_some_and(|now| now != before && is_in_panel(now))
    });
}

#[test]
fn without_the_feature_there_is_no_window_and_no_icon() {
    let _desk = desk();
    let daemon = start();
    let switch = |on: &str| {
        let out = daemon.run_cli(&["feature", on, "icon"]);
        assert!(out.status.success(), "{out:?}");
    };
    // Also while its menu is open.
    Menu::open(&daemon);
    switch("off");
    wait_until("no window", || window_of(&daemon, "deskweaved").is_none());
    assert_eq!(is_shown(&daemon), None);
    // Off and on again, soon after it came: then the icon does not notice it.
    for _ in 0..3 {
        switch("on");
        wait_until("the icon", || is_shown(&daemon) == Some(true));
        switch("off");
    }
    switch("on");
    wait_until("the icon", || is_shown(&daemon) == Some(true));
    wait_until("one in the panel", || {
        window_of(&daemon, "deskweaved").is_some_and(is_in_panel)
    });
}

/// A value of an administrator for all daemons here, until the end of the test.
struct Policy;

impl Policy {
    const KEY: &str = r"HKLM\SOFTWARE\Policies\deskweave";

    fn turn_off(id: &str) -> Self {
        let words = [
            "add",
            Self::KEY,
            "/v",
            "Off",
            "/t",
            "REG_MULTI_SZ",
            "/d",
            id,
            "/f",
        ];
        assert!(
            common::output(Command::new("reg").args(words))
                .status
                .success()
        );
        Self
    }
}

impl Drop for Policy {
    fn drop(&mut self) {
        let _ = common::output(Command::new("reg").args(["delete", Self::KEY, "/f"]));
    }
}

/// How many pictures, menus and the like the daemon has.
fn things_of(daemon: &DaemonGuard) -> [u32; 2] {
    let process = daemon.child.as_ref().expect("it runs").as_raw_handle();
    // SAFETY: The handle is open.
    [GR_GDIOBJECTS, GR_USEROBJECTS].map(|kind| unsafe { GetGuiResources(process, kind) })
}

/// Windows gives a program 10000 of them.
#[test]
fn pictures_and_menus_are_given_back() {
    let _desk = desk();
    let daemon = start();
    let window = hidden(&daemon);
    Menu::open(&daemon).press(VK_ESCAPE);
    wait_until("no menu", || window_of(&daemon, "#32768").is_none());
    let before = things_of(&daemon);
    // Each makes a new picture, as a new state does.
    let name = wide("TaskbarCreated");
    // SAFETY: The name ends with a zero.
    let new_panel = unsafe { RegisterWindowMessageW(name.as_ptr()) };
    for _ in 0..200 {
        post(window, new_panel, 0, 0);
    }
    for _ in 0..20 {
        Menu::open(&daemon).press(VK_ESCAPE);
    }
    wait_until("no menu", || window_of(&daemon, "#32768").is_none());
    let after = things_of(&daemon);
    let is_same = before.iter().zip(after).all(|(b, a)| a < b + 15);
    assert!(before[1] > 0 && is_same, "{before:?} {after:?}");
}

const THEME: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";

/// Whether the panel is light, for the whole user. Goes back to what it was.
struct Theme(Option<bool>);

impl Theme {
    fn new() -> Self {
        let mut reg = Command::new("reg");
        reg.args(["query", THEME, "/v", "SystemUsesLightTheme"]);
        let out = String::from_utf8_lossy(&common::output(&mut reg).stdout).into_owned();
        Self(out.contains("REG_DWORD").then(|| out.contains("0x1")))
    }

    fn set(is_light: Option<bool>) -> bool {
        let mut reg = Command::new("reg");
        match is_light {
            Some(on) => reg
                .args(["add", THEME, "/t", "REG_DWORD", "/d"])
                .arg(u8::from(on).to_string()),
            None => reg.args(["delete", THEME]),
        };
        let reg = reg.args(["/v", "SystemUsesLightTheme", "/f"]);
        common::output(reg).status.success()
    }
}

impl Drop for Theme {
    fn drop(&mut self) {
        Self::set(self.0);
    }
}

#[test]
fn the_icon_has_the_colour_that_can_be_read_on_the_panel() {
    if !is_ci() {
        return;
    }
    let _desk = desk();
    let _theme = Theme::new();
    assert!(Theme::set(Some(false)));
    let daemon = start();
    daemon.wait_for_log("the colours of the icon: [fff3f3f3");
    assert!(Theme::set(Some(true)));
    // Windows says this to all windows when the user changes it in the settings.
    ask(hidden(&daemon), WM_SETTINGCHANGE, 0);
    daemon.wait_for_log("the colours of the icon: [ff1b1b1b");
    assert_eq!(is_shown(&daemon), Some(true));
}

/// Only CI may do what needs an administrator or changes the desktop.
fn is_ci() -> bool {
    let is_ci = std::env::var_os("DESKWEAVE_TEST_ADMIN").is_some();
    if !is_ci {
        eprintln!("no administrator, nothing tested");
    }
    is_ci
}

#[test]
fn an_administrator_can_lock_the_icon() {
    if !is_ci() {
        return;
    }
    let _desk = desk();
    let _policy = Policy::turn_off("icon");
    let daemon = DaemonGuard::start(options());
    // It would be there before the daemon answers the second question.
    let on = daemon.run_cli(&["feature", "on", "icon"]);
    let said = String::from_utf8_lossy(&on.stderr);
    assert!(said.contains("turned off by your administrator"), "{on:?}");
    assert_eq!(settings(&daemon)["icon"], Value::Null);
    assert!(window_of(&daemon, "deskweaved").is_none());
}

/// Without this Windows itself starts a panel that has crashed anew, at some moment.
struct NoNewPanel;

impl NoNewPanel {
    fn set(value: &str) {
        let key = r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon";
        let words = [
            "add",
            key,
            "/v",
            "AutoRestartShell",
            "/t",
            "REG_DWORD",
            "/d",
            value,
            "/f",
        ];
        let said = common::output(Command::new("reg").args(words));
        assert!(said.status.success() || thread::panicking(), "{said:?}");
    }

    fn start_panel() {
        // It gets nothing of ours: it stays, and who reads our output would wait for its end.
        let windows = std::env::var_os("SystemRoot").expect("Windows");
        Program::start(&Path::new(&windows).join("explorer.exe")).expect("explorer");
    }
}

impl Drop for NoNewPanel {
    fn drop(&mut self) {
        Self::set("1");
        if panel().is_none() && thread::panicking() {
            Self::start_panel(); // for the tests after this one
        }
    }
}

fn panel() -> Option<HWND> {
    let class = wide("Shell_TrayWnd");
    // SAFETY: The name of the class ends with a zero.
    let panel = unsafe {
        FindWindowExW(
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            class.as_ptr(),
            null(),
        )
    };
    (!panel.is_null()).then_some(panel)
}

/// Explorer crashes, or is not there yet when we start at login. Its message brings the icon.
#[test]
fn the_icon_comes_with_each_new_panel() {
    if !is_ci() {
        return;
    }
    let _desk = desk();
    let early = start();
    let window = hidden(&early);
    let _no_new_panel = NoNewPanel;
    NoNewPanel::set("0");
    let kill = common::output(Command::new("taskkill").args(["/f", "/im", "explorer.exe"]));
    assert!(kill.status.success(), "{kill:?}");
    wait_until("no panel", || panel().is_none());
    let late = DaemonGuard::start(options());
    wait_until("no icon", || is_shown(&late) == Some(false));
    assert!(!is_in_panel(hidden(&late)));
    NoNewPanel::start_panel();
    let end = Instant::now() + Duration::from_secs(60);
    while !(is_in_panel(window) && is_in_panel(hidden(&late))) && Instant::now() < end {
        thread::sleep(Duration::from_millis(100));
    }
    for daemon in [&early, &late] {
        assert!(is_in_panel(hidden(daemon)));
        wait_until("the icon", || is_shown(daemon) == Some(true));
    }
    assert_eq!(window, hidden(&early), "in the same window");
}

/// A daemon with a window beside it: a program that notes its start, and stays as long as a file does.
fn with_window() -> (DaemonGuard, PathBuf) {
    let tmp = DaemonGuard::new_temp();
    let program = tmp.path().join("deskweaved.exe");
    fs::copy(DAEMON_BIN, &program).expect("copy");
    let window = tmp.path().join("deskweave-ui.exe");
    let source = tmp.path().join("window.rs");
    let text = r#"fn main() {
        use std::io::Write;
        let me = std::env::current_exe().unwrap();
        let mut log = std::fs::OpenOptions::new();
        let log = log.create(true).append(true).open(me.with_extension("log"));
        writeln!(log.unwrap(), "start").unwrap();
        while me.with_extension("stay").exists() {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }"#;
    fs::write(&source, text).expect("write");
    let mut rustc = Command::new("rustc");
    let built = common::output(rustc.arg("-o").arg(&window).arg(&source));
    assert!(built.status.success(), "{built:?}");
    let log = window.with_extension("log");
    let options = DaemonOptions {
        program: Some(program),
        ..options()
    };
    let daemon = DaemonGuard::start_in(tmp, options);
    wait_until("the icon", || is_shown(&daemon) == Some(true));
    (daemon, log)
}

#[test]
fn a_click_opens_the_window_once() {
    let _desk = desk();
    let (daemon, log) = with_window();
    let starts = |path: &Path| fs::read_to_string(path).unwrap_or_default().lines().count();
    let stay = log.with_extension("stay");
    fs::write(&stay, "").expect("write");
    let icon = hidden(&daemon);
    assert_eq!(starts(&log), 0, "it does not open by itself");
    post(icon, ICON, 0, NIN_SELECT as LPARAM);
    wait_until("the window", || starts(&log) == 1);
    let menu = Menu::open(&daemon);
    assert_eq!(menu.texts(), ["Nobody is here", OFF, "Open Weave", QUIT]);
    menu.choose("Open Weave");
    post(icon, ICON, 0, NIN_SELECT as LPARAM);
    // The daemon reads one click after the other: after this one it has read those before.
    Menu::open(&daemon).choose(OFF);
    wait_until("the pause", || settings(&daemon)["paused"] == true);
    // One that is open is told to come to the front.
    let window = Watcher::start(&daemon, json!({ "window": true }));
    let mut window = window.expect("watch");
    post(icon, ICON, 0, NIN_SELECT as LPARAM);
    wait_until("it is called", || {
        window.line() == Some(json!({ "front": true }))
    });
    drop(window);
    // Closed, and the icon stays. Windows lets nobody write into a program that still runs.
    fs::remove_file(stay).expect("remove");
    let program = log.with_extension("exe");
    wait_until("no window", || {
        fs::OpenOptions::new().write(true).open(&program).is_ok()
    });
    assert_eq!(starts(&log), 1, "only one was opened");
    // The next click opens another one.
    wait_until("the second window", || {
        post(icon, ICON, 0, NIN_SELECT as LPARAM);
        starts(&log) >= 2
    });
    assert!(is_in_panel(icon));
}

/// What the pop-up says is in the tests of `windows_icon.rs`. A computer of CI does not tell whether Windows
/// has shown it.
#[test]
fn a_click_on_the_pop_up_opens_the_window() {
    let _desk = desk();
    let (daemon, log) = with_window();
    let _peer = asks_to_connect(&daemon);
    post(hidden(&daemon), ICON, 0, NIN_BALLOONUSERCLICK as LPARAM);
    wait_until("the window", || log.exists());
}

#[test]
fn starting_at_login_is_one_value_that_the_command_reads_back() {
    let root = r"Software\deskweave-daemon-test".to_owned();
    let clean =
        || common::output(Command::new("reg").args(["delete", &format!(r"HKCU\{root}"), "/f"]));
    clean(); // of a run that failed
    let daemon = DaemonGuard::start(DaemonOptions {
        env: vec![("DESKWEAVE_TEST_REGISTRY", root.clone())],
        ..DaemonOptions::default()
    });
    let login = |args: &[&str]| {
        let out = daemon.run_cli(&[&["login"], args].concat());
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).expect("utf8")
    };
    let key = format!(r"HKCU\{root}\Software\Microsoft\Windows\CurrentVersion\Run");
    let value = || {
        let out = common::output(Command::new("reg").args(["query", &key, "/v", "Weave"]));
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    assert_eq!(login(&[]), "start at login: off\n");
    assert_eq!(login(&["on"]), "start at login: on\n");
    let text = value();
    assert!(text.contains(&format!("\"{DAEMON_BIN}\"")), "{text}");
    assert_eq!(login(&["off"]), "start at login: off\n");
    assert_eq!(value(), "");
    clean();
}
