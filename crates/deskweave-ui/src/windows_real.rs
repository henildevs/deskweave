// SPDX-License-Identifier: GPL-3.0-only
//! A real window on Windows, with the daemon that it starts, and a second computer that has only a daemon.
//! It needs a desktop, and the programs that were built before: `DESKWEAVED=C:\path\to\deskweaved.exe`.
use super::*;
use crate::by_hand::*;
use std::fs;
use std::process::{Child, Command};
use std::thread::sleep;
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CDS_TYPE, ChangeDisplaySettingsW, DEVMODEW, DISP_CHANGE_SUCCESSFUL, DM_PELSHEIGHT, DM_PELSWIDTH,
};
use windows::Win32::System::LibraryLoader::LoadLibraryW;
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SUSPEND_RESUME};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, mouse_event,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, GetWindowRect, GetWindowTextW, IDOK, MINMAXINFO, PostMessageW,
    SPI_GETWORKAREA, SPIF_UPDATEINIFILE, SYSTEM_PARAMETERS_INFO_ACTION, SendMessageW, SetCursorPos,
    SetDlgItemTextW, SystemParametersInfoW, WM_CLOSE, WM_COMMAND, WM_GETMINMAXINFO,
};
use windows::core::{HSTRING, w as wide};

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtSuspendProcess(process: HANDLE) -> i32;
    fn NtResumeProcess(process: HANDLE) -> i32;
}

/// As a double click starts them: each window is a process of its own.
fn window(home: &Path, role: &str) -> Child {
    let mut window = Command::new(home.join("window.exe"));
    window.args(["--exact", role, "--ignored", "--nocapture"]);
    window.spawn().expect("a window")
}

/// Waits, but not longer than 60 s.
fn ends_well(mut window: Child, what: &str) {
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        match window.try_wait().expect("a child") {
            Some(how) => return assert!(how.success(), "{what}: {how}"),
            None if Instant::now() < end => sleep(Duration::from_millis(50)),
            None => {
                let _ = window.kill();
                panic!("{what}: it stays");
            }
        }
    }
}

/// Tries until it is there, but not longer than 30 s.
fn at_last<T>(what: &str, look: impl Fn() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        match look() {
            Some(found) => return found,
            None if Instant::now() < end => sleep(Duration::from_millis(50)),
            None => panic!("never seen: {what}"),
        }
    }
}

fn runs(d: &Desk) -> bool {
    d.away.is_none() && d.all["status"].is_object()
}

fn bar_text(d: &Desk) -> String {
    d.known().bar.unwrap_or_default().text.into()
}

/// What stands on the page of a device, or of this computer.
fn page_text(d: &Desk) -> String {
    view(&d.known(), &d.shown()).right.said.text.into()
}

/// The other computer. Its folder is not that of this one.
fn there(args: &[&str]) -> String {
    let home = PathBuf::from(std::env::var_os("OTHER").expect("set"));
    let program = std::env::var_os("DESKWEAVED").expect("set");
    let mut cli = Command::new(Path::new(&program).with_file_name("deskweave.exe"));
    let run = cli
        .args(args)
        .env("DESKWEAVE_RUNTIME_DIR", home.join("run"));
    let said = run.output().expect("the command runs");
    String::from_utf8_lossy(&said.stdout).into_owned()
}

#[test]
#[ignore = "started by a_window_on_windows"]
fn first() {
    window_that(|| {
        until("the daemon runs, and the window started it", runs);
        // It is there, but only those of Windows count.
        let name = windows::core::w!("beside.dll");
        // SAFETY: The name ends with a zero, and the library is one of Windows.
        assert!(unsafe { LoadLibraryW(name) }.is_err());

        the_hand();
        the_dialog();
        explorer();

        // Another computer.
        until("found", |d| matches!(step(&d.open), Step::Found(_)));
        press(Act::Connect, "");
        let code = code().replace(' ', "");
        assert!(there(&["devices"]).contains(&code), "the same code there");
        press(Act::Same, "");
        until("our yes is there", |d| {
            matches!(step(&d.open), Step::Waiting(..))
        });
        there(&["accept", &code]);
        until("what should work", |d| {
            matches!(step(&d.open), Step::What(_))
        });
        press(Act::All, "");
        until("where it stands", |d| {
            matches!(step(&d.open), Step::Where(_)) && d.pending == 0
        });
        press(Act::Place, "1");
        until("the other one has to allow it too", |d| {
            matches!(step(&d.open), Step::There(_)) && d.pending == 0
        });
        let me = look(|d| d.all["status"]["device_id"].as_str().map(str::to_owned));
        there(&["allow", &me.expect("an ID"), "files"]);
        until("connected, and it says what is missing", |d| {
            matches!(d.open, Open::Device(_)) && page_text(d) == w::JUST_CONNECTED
        });
        let id = look(|d| opened(&d.open));

        // A file that is dropped there.
        until("files can be sent", |d| {
            d.known().device(&opened(&d.open)).is_some_and(|d| d.gets())
        });
        let file = std::env::current_exe().expect("a path");
        let size = file.metadata().expect("it is there").len();
        in_window(move |d| d.give(id, vec![(file, Some(size))], 0));
        let home = PathBuf::from(std::env::var_os("OTHER").expect("set"));
        let arrived = home.join("Downloads").join("window.exe");
        at_last("the file is there", || {
            arrived.metadata().ok().filter(|file| file.len() == size)
        });

        press(Act::Settings, "");
        press(Act::Name, "Another name");
        until("the settings are changed", |d| {
            let lines = view(&d.known(), &d.shown()).right.lines;
            let offers = |name| lines.iter().any(|line| line.name == name);
            d.all["settings"]["newName"] == "Another name"
                && [w::BY_ITSELF, w::ICON, w::SWAP_CONTROL]
                    .into_iter()
                    .all(offers)
        });

        // Somebody ends the daemon.
        let kill = format!("/F /PID {}", daemon_pid());
        let killed = Command::new("taskkill").args(kill.split(' ')).output();
        assert!(killed.expect("it runs").status.success());
        until("it is gone", |d| {
            d.known().bar.is_some_and(|bar| bar.text == w::NOT_RUNNING)
        });
        press(Act::Resume, "start");
        until("it runs again", runs);

        // A second start brings this window to the front, and ends.
        let home = std::env::current_exe().expect("a path");
        let home = home.parent().expect("a folder");
        ends_well(window(home, "windows_real::second"), "the second window");

        // A daemon that hangs.
        // SAFETY: The handle stays open until this process ends.
        let daemon = unsafe { OpenProcess(PROCESS_SUSPEND_RESUME, false, daemon_pid() as u32) };
        let daemon = daemon.expect("it runs");
        // SAFETY: See above.
        assert_eq!(unsafe { NtSuspendProcess(daemon) }, 0);
        let silent = window(home, "windows_real::silent");
        ends_well(silent, "a window without an answer");
        // SAFETY: See above.
        assert_eq!(unsafe { NtResumeProcess(daemon) }, 0);
        until("it answers again", runs);
    });
    // Closed, but this program still lives, as with a last command. The next window is not sent away.
    let home = std::env::current_exe().expect("a path");
    let home = home.parent().expect("a folder");
    ends_well(window(home, "windows_real::once_more"), "once more");
}

fn handle() -> isize {
    look(|d| {
        let window = d.app.upgrade().expect("a window");
        let handle = window.window().with_winit_window(windows_shell::handle);
        handle.flatten().expect("a handle").0 as isize
    })
}

/// Where the pointer is while something is dragged. The middle button does nothing in this window.
fn the_hand() {
    let hand = |d: &Desk| {
        let window = d.app.upgrade().expect("a window");
        let hand = window.window().with_winit_window(drag::hand);
        match hand.flatten().expect("an answer") {
            drag::Hand::Holds(x, y) => Some((x as i32, y as i32)),
            drag::Hand::Up => None,
        }
    };
    let at = look(|d| d.app.upgrade().expect("a window").window().position());
    // SAFETY: Only numbers go in.
    unsafe {
        SetCursorPos(at.x + 200, at.y + 100).expect("it moves");
        assert_eq!(look(hand), None);
        mouse_event(MOUSEEVENTF_MIDDLEDOWN, 0, 0, 0, 0);
    }
    let held = at_last("a button is held", || look(hand));
    // SAFETY: See above.
    unsafe { mouse_event(MOUSEEVENTF_MIDDLEUP, 0, 0, 0, 0) };
    let scale = look(|d| d.app.upgrade().expect("a window").window().scale_factor());
    let expected = [200.0, 100.0].map(|n: f32| (n / scale) as i32);
    assert_eq!(held, expected.into());
    at_last("it is let go", || look(hand).is_none().then_some(()));
}

/// Somebody types the name of a file into the dialog of Windows. Then closes the one for a folder.
fn the_dialog() {
    const ITS_FIELD: i32 = 1148;
    let file = std::env::current_exe().expect("a path");
    for (title, folder) in [(w::SEND, false), (w::RECEIVED, true)] {
        let (tell, hear) = channel();
        in_window(move |_| {
            chooser::choose(title, folder, move |chosen| {
                let _ = tell.send(chosen);
            });
        });
        let name = HSTRING::from(file.as_os_str());
        // It takes a moment until the dialog listens, so we say it again.
        let chosen = at_last(title, || {
            // SAFETY: The texts live until each call is done.
            unsafe {
                if let Ok(dialog) = FindWindowW(wide!("#32770"), &HSTRING::from(title)) {
                    let (what, with) = match folder {
                        true => (WM_CLOSE, WPARAM(0)),
                        false => (WM_COMMAND, WPARAM(IDOK.0 as usize)),
                    };
                    let _ = SetDlgItemTextW(dialog, ITS_FIELD, &name);
                    let _ = PostMessageW(Some(dialog), what, with, LPARAM(0));
                }
            }
            hear.recv_timeout(Duration::from_millis(500)).ok()
        });
        // One of them can be the short name, as in `RUNNER~1`.
        let whole = |file: &PathBuf| fs::canonicalize(file).expect("a file");
        let chosen: Vec<_> = chosen.expect("no error").iter().map(whole).collect();
        let expected = if folder { vec![] } else { vec![whole(&file)] };
        assert_eq!(chosen, expected);
    }
}

/// Shows a file in the Explorer.
fn explorer() {
    let me = std::env::current_exe().expect("a path");
    let (tell, hear) = channel();
    let gone = me.with_file_name("not there");
    chooser::reveal(gone, move |is_there| tell.send(is_there).expect("we wait"));
    assert_eq!(hear.recv_timeout(Duration::from_secs(30)), Ok(false));

    chooser::reveal(me.clone(), |_| panic!("the Explorer did not come"));
    let folder = me.parent().and_then(Path::file_name).expect("a name");
    let folder = folder.to_string_lossy().into_owned();
    let window = at_last("the folder in the Explorer", || {
        let mut window = HWND::default();
        loop {
            let mut title = [0; 300];
            // SAFETY: Windows writes at most as much as `title` can take.
            let length = unsafe {
                window = FindWindowExW(None, Some(window), wide!("CabinetWClass"), None).ok()?;
                GetWindowTextW(window, &mut title)
            };
            if String::from_utf16_lossy(&title[..length as usize]).contains(&folder) {
                return Some(window);
            }
        }
    });
    // SAFETY: Only numbers go in.
    unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) }.expect("it closes");
}

#[test]
#[ignore = "started by first"]
fn second() {
    let app = open().expect("a window");
    slint::run_event_loop_until_quit().expect("the loop runs");
    assert!(!app.window().is_visible(), "it was never shown");
}

#[test]
#[ignore = "started by first"]
fn silent() {
    window_that(|| {
        until("a window without an answer", |d| {
            let shown = d.app.upgrade().is_some_and(|app| app.window().is_visible());
            shown && bar_text(d).starts_with(w::SILENT)
        });
    });
}

#[test]
#[ignore = "started by a_window_on_windows"]
fn refused() {
    window_that(|| {
        until("why it did not start", |d| {
            d.away
                .as_ref()
                .is_some_and(|away| matches!(away, Away::NotStarted(why) if why.contains("a file")))
        });
    });
}

/// The daemon already runs: also then it is not used with the rights of an administrator.
#[test]
#[ignore = "started by a_window_on_windows"]
fn raised() {
    window_that(|| {
        until("it says why not", |d| bar_text(d) == w::NOT_RAISED);
        let path = deskweave_core::paths::socket_path().expect("a path");
        assert!(deskweave_core::pipe::Pipe::connect(path).is_ok(), "it runs");
    });
}

/// The window was closed a moment ago. This one is not taken for a second one.
#[test]
#[ignore = "started by first"]
fn once_more() {
    window_that(|| until("the daemon still runs", runs));
}

/// The screens in `SCREENS`: the window opens on the first, and is open while each of the others comes.
#[test]
#[ignore = "started by a_window_on_windows"]
fn placed() {
    // As the window does it, but the first screen comes before it.
    // SAFETY: Nothing has asked Windows for a size yet.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let screens = std::env::var("SCREENS").expect("set");
    let mut screens = screens.split(' ').map(|screen| {
        let mut numbers = screen
            .split(['x', '+'])
            .map(|n| n.parse().expect("a number"));
        [(); 3].map(|()| numbers.next().expect("three of them"))
    });
    let [width, height, step] = screens.next().expect("one");
    let free = set_screen(width, height, step);
    let screens: Vec<_> = screens.collect();
    let is_double = std::env::var_os("SLINT_SCALE_FACTOR").is_some();
    window_that(move || {
        until("the daemon runs", runs);
        let at = rect();
        assert!(is_inside(&at, &free), "{at:?} {free:?}");
        // Whoever pulls at its edge cannot make it larger than the screen by that.
        at_last("it may be as low as the screen", || {
            (least_height() <= free.bottom).then_some(())
        });
        if !is_double {
            // As large as it wants to be, and not larger than the room.
            let wants = |size: i32, room: i32| (size * (4 + step) / 4).min(room);
            let size = (at.right - at.left, at.bottom - at.top);
            let expected = (wants(1060, free.right), wants(672, free.bottom));
            assert_eq!(size, expected, "{step}");
        }
        for [width, height, step] in screens {
            let free = set_screen(width, height, step);
            let scale = (4 + step) as f32 / 4.0;
            until("it draws in the new size", move |d| {
                d.app.upgrade().expect("a window").window().scale_factor() == scale
            });
            at_last("all of it is on the screen", || {
                is_inside(&rect(), &free).then_some(())
            });
        }
    });
}

/// What is seen of the window, with all that belongs to it.
fn rect() -> RECT {
    let mut rect = RECT::default();
    // SAFETY: The window lives, and Windows writes one `RECT`.
    unsafe { GetWindowRect(HWND(handle() as _), &raw mut rect) }.expect("an answer");
    rect
}

/// How low somebody can make the window by hand.
fn least_height() -> i32 {
    let mut sizes = MINMAXINFO::default();
    let to = LPARAM(&raw mut sizes as isize);
    // SAFETY: The window is one of this process, and `sizes` lives until it has answered.
    unsafe { SendMessageW(HWND(handle() as _), WM_GETMINMAXINFO, None, Some(to)) };
    sizes.ptMinTrackSize.y
}

fn is_inside(a: &RECT, b: &RECT) -> bool {
    a.left >= b.left && a.top >= b.top && a.right <= b.right && a.bottom <= b.bottom
}

/// `step`: each is a quarter more than 100 percent. Says how much of the screen the taskbar leaves.
fn set_screen(width: i32, height: i32, step: i32) -> RECT {
    /// Without a name in the documents of Windows. Its settings use it for the scale.
    const SET_SCALE: SYSTEM_PARAMETERS_INFO_ACTION = SYSTEM_PARAMETERS_INFO_ACTION(0x9f);
    let mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        dmFields: DM_PELSWIDTH | DM_PELSHEIGHT,
        dmPelsWidth: width as u32,
        dmPelsHeight: height as u32,
        ..DEVMODEW::default()
    };
    // SAFETY: `mode` says how large it is, and the scale is only a number.
    unsafe {
        let set = ChangeDisplaySettingsW(Some(&raw const mode), CDS_TYPE(0));
        assert_eq!(set, DISP_CHANGE_SUCCESSFUL);
        SystemParametersInfoW(SET_SCALE, step as u32, None, SPIF_UPDATEINIFILE).expect("a scale");
    }
    let expected = RECT {
        right: width,
        bottom: height - 12 * (4 + step), // the taskbar is 48 high
        ..RECT::default()
    };
    at_last("the taskbar has its new size", || {
        let mut free = RECT::default();
        // SAFETY: Windows writes one `RECT`.
        let asked = unsafe {
            let free = Some((&raw mut free).cast());
            SystemParametersInfoW(SPI_GETWORKAREA, 0, free, Default::default())
        };
        asked.expect("an answer");
        (free == expected).then_some(free)
    })
}

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The daemon that the windows start. If it lived on after a test that failed, it would hold the output of
/// the test open, and CI would wait for that.
struct Stop(Command);
impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.0.output();
    }
}

#[test]
fn a_window_on_windows() {
    let Some(program) = std::env::var_os("DESKWEAVED") else {
        assert!(std::env::var_os("CI").is_none(), "DESKWEAVED is not set");
        return println!("skipped: DESKWEAVED is not set");
    };
    let folder = std::env::temp_dir().join(format!("deskweave-ui-{}", std::process::id()));
    let (home, other) = (folder.join("a window"), folder.join("other"));
    fs::create_dir_all(&home).expect("a folder");
    let me = std::env::current_exe().expect("a path");
    fs::copy(&program, home.join("deskweaved.exe")).expect("copied");
    fs::copy(me, home.join("window.exe")).expect("copied");
    let system = PathBuf::from(std::env::var_os("SystemRoot").expect("set")).join("System32");
    fs::copy(system.join("version.dll"), home.join("beside.dll")).expect("copied");
    let for_one = |command: &mut Command, home: &Path, port: &str, theirs: &str| {
        for (name, value) in [
            ("RUNTIME_DIR", "run"),
            ("CONFIG_DIR", "config"),
            ("DATA_DIR", "data"),
        ] {
            command.env(format!("DESKWEAVE_{name}"), home.join(value));
        }
        command
            .env("HOME", home) // there is its Downloads
            .env("DESKWEAVE_TEST_MODE", "1")
            .env("DESKWEAVE_TCP_PORT", "0");
        command
            .env("DESKWEAVE_MDNS_PORT", "0")
            .env("DESKWEAVE_UDP_PORT", port);
        let theirs = format!("127.0.0.1:{theirs}");
        command.env("DESKWEAVE_DISCOVERY_TARGETS", theirs);
        command.env("OTHER", &other).env("DESKWEAVED", &program);
    };
    let mut daemon = Command::new(&program);
    for_one(&mut daemon, &other, "17162", "17161");
    let _other = Daemon(daemon.spawn().expect("a daemon"));

    let start = |role: &str, data: Option<&Path>| {
        let mut window = Command::new(home.join("window.exe"));
        window.args(["--exact", role, "--ignored", "--nocapture"]);
        for_one(&mut window, &home, "17161", "17162");
        if let Some(data) = data {
            window.env("DESKWEAVE_DATA_DIR", data);
        }
        window.spawn().expect("a window")
    };
    let mut stop = Stop(Command::new(
        Path::new(&program).with_file_name("deskweave.exe"),
    ));
    for_one(stop.0.arg("stop"), &home, "0", "0");
    let mut first = start("windows_real::first", None);
    let first = first.wait().expect("a child");

    let mut window = Command::new(home.join("window.exe"));
    for_one(&mut window, &home, "17161", "17162");
    window.args([
        "--exact",
        "windows_real::raised",
        "--ignored",
        "--nocapture",
    ]);
    window.env("DESKWEAVE_TEST_RAISED", "1");
    ends_well(window.spawn().expect("a window"), "raised");

    // Not on the desk of somebody who works there. The last one is the screen of CI.
    if std::env::var_os("CI").is_some() {
        const EACH: &str = "1920x1080+0 1920x1080+1 1920x1080+2 1920x1080+3 1920x1080+0";
        let alone = EACH.split(' ').chain(["1366x768+0", EACH]);
        let double = [
            ("1920x1080+0", "2"),
            ("1920x1080+0", "2.25"),
            ("1024x768+0", "1"),
        ];
        for (screens, scale) in alone.map(|screens| (screens, "")).chain(double) {
            let mut window = Command::new(home.join("window.exe"));
            for_one(&mut window, &home, "17161", "17162");
            window.args([
                "--exact",
                "windows_real::placed",
                "--ignored",
                "--nocapture",
            ]);
            window.env("SCREENS", screens);
            if !scale.is_empty() {
                window.env("SLINT_SCALE_FACTOR", scale);
            }
            ends_well(window.spawn().expect("a window"), screens);
        }
    }

    // Its daemon lives on, and has written its log.
    let stopped = stop.0.output().expect("it runs");
    assert!(first.success() && stopped.status.success(), "{stopped:?}");
    let log = fs::read_to_string(home.join("data/deskweaved.log")).expect("a log");
    assert!(log.contains("ready socket="), "{log}");

    // A daemon that cannot start says why.
    let no_folder = folder.join("a file");
    fs::write(&no_folder, "").expect("written");
    ends_well(start("windows_real::refused", Some(&no_folder)), "refused");
    let _ = fs::remove_dir_all(&folder); // not while an Explorer looks at it
}
