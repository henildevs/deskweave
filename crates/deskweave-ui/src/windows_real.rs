// SPDX-License-Identifier: GPL-3.0-only
//! A real window on Windows, with the daemon that it starts, and a second computer that has only a daemon.
//! It needs a desktop, and the programs that were built before: `DESKWEAVED=C:\path\to\deskweaved.exe`.
use super::*;
use crate::by_hand::*;
use crate::one_real::*;
use std::fs;
use std::process::{Child, Command};
use std::thread::sleep;
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CDS_TYPE, ChangeDisplaySettingsW, ClientToScreen, DEVMODEW, DISP_CHANGE_SUCCESSFUL,
    DM_PELSHEIGHT, DM_PELSWIDTH,
};
use windows::Win32::System::LibraryLoader::LoadLibraryW;
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SUSPEND_RESUME};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, mouse_event,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, GetClientRect, GetForegroundWindow, GetShellWindow, GetWindowRect,
    GetWindowTextW, HTCLOSE, HTMAXBUTTON, HTMINBUTTON, IDOK, IsIconic, IsZoomed, MINMAXINFO,
    PostMessageW, SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE, SPI_GETWORKAREA, SPIF_UPDATEINIFILE,
    SW_MINIMIZE, SW_RESTORE, SYSTEM_PARAMETERS_INFO_ACTION, SendMessageW, SetCursorPos,
    SetDlgItemTextW, SetForegroundWindow, ShowWindowAsync, SystemParametersInfoW, WM_CLOSE,
    WM_COMMAND, WM_GETMINMAXINFO, WM_NCHITTEST, WM_SYSCOMMAND, WindowFromPoint,
};
use windows::core::{HSTRING, w as wide};

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtSuspendProcess(process: HANDLE) -> i32;
    fn NtResumeProcess(process: HANDLE) -> i32;
}

/// As a double click starts them: each window is a process of its own.
fn window(home: &Path, role: &str) -> Child {
    let mut window = window_for(&home.join("window.exe"), role);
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

fn bar_text(d: &Desk) -> String {
    d.known().bar.unwrap_or_default().text.into()
}

#[test]
#[ignore = "started by a_window_on_windows"]
fn first() {
    window_that(|| {
        begins();
        // It is there, but only those of Windows count.
        let name = windows::core::w!("beside.dll");
        // SAFETY: The name ends with a zero, and the library is one of Windows.
        assert!(unsafe { LoadLibraryW(name) }.is_err());

        the_hand();
        the_buttons_of_the_app();
        the_dialog();
        explorer();

        connects(|_| {});
        a_file_goes();

        press(Act::Settings, "");
        press(Act::Name, "Another name");
        until("the settings are changed", |d| {
            let lines = view(&d.known(), &d.open).right.lines;
            let offers = |name| lines.iter().any(|line| line.name == name);
            d.all["settings"]["newName"] == "Another name"
                && [w::BY_ITSELF, w::ICON, w::ARRIVALS].into_iter().all(offers)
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
        ends_well(window(home, "by_hand::second"), "the second window");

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
    let at = rect();
    // SAFETY: Only numbers go in.
    unsafe {
        SetCursorPos(at.left + 200, at.top + 100).expect("it moves");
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

/// Or a server of its age. Its taskbar is lower, too.
fn is_10() -> bool {
    let version = Command::new("cmd").args(["/c", "ver"]).output();
    let version = String::from_utf8(version.expect("it runs").stdout).expect("letters");
    let build = version
        .split('.')
        .nth(2)
        .and_then(|n| n.parse::<u32>().ok());
    build.expect(&version) < 22_000
}

/// Ours on Windows 10, and on Windows 11 those that Windows draws. Both do the same in the same places.
fn the_buttons_of_the_app() {
    let shape = look(|d| {
        let app = d.app.upgrade().expect("a window");
        app.global::<deskweave_ui::Frame>().get_shape()
    });
    let expected = if is_10() {
        frame::WINDOWS
    } else {
        frame::WINDOWS_ITSELF
    };
    assert_eq!(shape, expected);

    let scale = look(|d| d.app.upgrade().expect("a window").window().scale_factor());
    // From the right end of the line, or from its left one.
    let go = |r: RECT, x: f32, y: f32| {
        let from = if x < 0.0 { r.right } else { r.left };
        let at = (from + (x * scale) as i32, r.top + (y * scale) as i32);
        // SAFETY: Only numbers go in.
        unsafe { SetCursorPos(at.0, at.1) }.expect("it moves");
        sleep(Duration::from_millis(100));
    };
    let point = |x: f32, y: f32| go(rect(), x, y);
    let finger = |what| {
        // SAFETY: Only numbers go in.
        unsafe { mouse_event(what, 0, 0, 0, 0) };
        sleep(Duration::from_millis(40));
    };
    let click = || {
        // Another page may have come, and then all buttons rest for a moment.
        at_last("a page that can be pressed", || {
            let rests = |d: &Desk| {
                let app = d.app.upgrade().expect("a window");
                app.global::<deskweave_ui::Do>().invoke_waits(true)
            };
            (!look(rests)).then_some(())
        });
        finger(MOUSEEVENTF_LEFTDOWN);
        finger(MOUSEEVENTF_LEFTUP);
    };
    let [minimize, maximize, close] = [-115.0, -69.0, -23.0];
    // SAFETY: The window lives, and it only asks.
    let is_large = || unsafe { IsZoomed(HWND(handle() as _)) }.as_bool();
    // SAFETY: See above.
    let is_away = || unsafe { IsIconic(HWND(handle() as _)) }.as_bool();
    let becomes = |what: &str, is: &dyn Fn() -> bool, so: bool| {
        at_last(what, || (is() == so).then_some(()));
        // What a system draws while it changes the size takes a moment.
        sleep(Duration::from_millis(700));
    };
    let small = rect();
    for _ in 0..2 {
        the_corner_is_free();
        point(maximize, 15.0);
        click();
        becomes("as large as the screen", &is_large, true);
        let drawn = |d: &Desk| {
            let app = d.app.upgrade().expect("a window");
            app.global::<deskweave_ui::Frame>().get_maximized()
        };
        until("the button leads back", drawn);
        the_corner_is_free();
        // At the very edge of the screen. Nothing pulls at the app there while it is so large.
        point(maximize, 0.0);
        click();
        becomes("as before", &is_large, false);
        assert_eq!(rect(), small);

        point(300.0, 24.0);
        click();
        click();
        becomes("large by a double click", &is_large, true);
        point(300.0, 24.0);
        click();
        click();
        becomes("small by a double click", &is_large, false);
        assert_eq!(rect(), small);

        // A second start brings it back.
        point(minimize, 15.0);
        click();
        becomes("put away", &is_away, true);
        let home = std::env::current_exe().expect("a path");
        let home = home.parent().expect("a folder");
        ends_well(window(home, "by_hand::second"), "the second window");
        becomes("it is back", &is_away, false);
        assert_eq!(rect(), small);
        until("it draws again", |d| {
            !d.app.upgrade().expect("a window").window().is_minimized()
        });
    }
    // The taskbar brings it back, too. A question may be there by then that nobody has read.
    point(minimize, 15.0);
    click();
    becomes("put away", &is_away, true);
    // SAFETY: The window lives, and it is only asked to come.
    let _ = unsafe { ShowWindowAsync(HWND(handle() as _), SW_RESTORE) };
    at_last("it rests", || {
        let rests = |d: &Desk| {
            let app = d.app.upgrade().expect("a window");
            app.global::<deskweave_ui::Do>().invoke_waits(false)
        };
        look(rests).then_some(())
    });
    becomes("it is back", &is_away, false);
    at_last("it is in front, as after a click on the taskbar", || {
        // SAFETY: It is only asked to come.
        let _ = unsafe { SetForegroundWindow(HWND(handle() as _)) };
        let has_it = |d: &Desk| {
            let app = d.app.upgrade().expect("a window");
            app.window().with_winit_window(Window::has_focus)
        };
        (look(has_it) == Some(true)).then_some(())
    });
    // Let go somewhere else.
    point(close, 15.0);
    finger(MOUSEEVENTF_LEFTDOWN);
    go(small, minimize, 15.0); // While Windows holds a button of its own, the app does not answer.
    finger(MOUSEEVENTF_LEFTUP);
    sleep(Duration::from_millis(500));
    assert!(!is_away() && !is_large());
    if !is_10() {
        the_ground_of_the_buttons(scale);
    }
}

/// On Windows 11 our small window keeps the picture away from the buttons, and each of them is found where it is seen.
fn the_corner_is_free() {
    if is_10() {
        return;
    }
    let (window, seen, mut hole) = (HWND(handle() as _), rect(), RECT::default());
    let scale = look(|d| {
        let app = d.app.upgrade().expect("a window");
        app.window()
            .with_winit_window(|w: &Window| w.scale_factor() as f32)
    });
    let scale = scale.expect("one of winit");
    // SAFETY: The window lives, and Windows writes one `RECT`.
    unsafe {
        let child = FindWindowExW(Some(window), None, wide!("STATIC"), None).expect("it is there");
        GetWindowRect(child, &raw mut hole).expect("an answer");
    }
    assert_eq!((hole.right, hole.top), (seen.right, seen.top));
    let size = [hole.right - hole.left, hole.bottom - hole.top].map(|n| n as f32 / scale);
    assert!(
        (size[0] - 146.0).abs() < 4.0 && (size[1] - 30.5).abs() < 2.0,
        "{size:?}"
    );
    for (x, what) in [
        (-23.0, HTCLOSE),
        (-69.0, HTMAXBUTTON),
        (-115.0, HTMINBUTTON),
    ] {
        let at = POINT {
            x: seen.right + (x * scale) as i32,
            y: seen.top + (15.0 * scale) as i32,
        };
        let point = LPARAM((at.y as isize) << 16 | at.x as isize & 0xffff);
        // SAFETY: Only numbers go in.
        unsafe {
            assert_eq!(
                WindowFromPoint(at),
                window,
                "{x}: no other window is in front"
            );
            assert_eq!(
                SendMessageW(window, WM_NCHITTEST, None, Some(point)).0,
                what as isize,
                "{x}"
            );
        }
    }
}

/// The buttons of Windows stand on the same colour as what is beside them, on each page and in both looks.
fn the_ground_of_the_buttons(scale: f32) {
    use deskweave_ui::{Page, Theme, Tone};
    use windows::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
    let r = rect();
    // Away from them: the one below it has another colour.
    // SAFETY: Only numbers go in.
    unsafe { SetCursorPos(r.left + 300, r.bottom - 20) }.expect("it moves");
    let pixel = |from_right: f32, y: f32| {
        let at = (
            r.right - (from_right * scale) as i32,
            r.top + (y * scale) as i32,
        );
        // SAFETY: It is the screen, and it goes back once.
        unsafe {
            let screen = GetDC(None);
            let color = GetPixel(screen, at.0, at.1).0;
            ReleaseDC(None, screen);
            color
        }
    };
    for (theme, is_front) in [
        (Theme::Light, true),
        (Theme::Dark, true),
        (Theme::Light, false),
    ] {
        if !is_front {
            // SAFETY: It is the desktop itself.
            let _ = unsafe { SetForegroundWindow(GetShellWindow()) };
        }
        // Slate is dark in the light look, too.
        for (page, tone, asks) in [
            (Page::Pair, Tone::Leaf, false),
            (Page::Map, Tone::Leaf, false),
            (Page::Map, Tone::Leaf, true),
            (Page::Side, Tone::Leaf, false),
            (Page::Side, Tone::Leaf, true),
            (Page::Side, Tone::Slate, false),
            (Page::Side, Tone::Slate, true),
        ] {
            // The page of this test draws itself again now and then.
            for _ in 0..5 {
                // Past `in_window`, which would draw the page of this test again.
                let _ = slint::invoke_from_event_loop(move || {
                    let app = DESK.with_borrow(|desk| desk.as_ref()?.app.upgrade());
                    let app = app.expect("a window");
                    app.global::<Look>().set_theme(theme);
                    app.set_page(page);
                    let mut right = app.get_right();
                    right.tone = tone;
                    app.set_right(right);
                    app.set_question(if asks { "Really?".into() } else { "".into() });
                    windows_shell::tint(&app);
                });
                sleep(Duration::from_millis(200));
            }
            let (ours, its_own) = (pixel(152.0, 6.0), pixel(143.0, 6.0));
            println!("{theme:?} {page:?} {tone:?} {asks}: {ours:06x} {its_own:06x}");
            // What lies there on the page of connecting is a picture.
            if page != Page::Pair {
                // Slint mixes the shade of a question a little differently. Nobody sees one step of 255.
                let is_near =
                    [0, 8, 16].map(|n| (ours >> n & 0xff).abs_diff(its_own >> n & 0xff) < 2);
                assert_eq!(is_near, [true; 3], "{theme:?} {page:?} {tone:?} {asks}");
            }
            // Its sign for closing can be seen on it.
            let signs = (12..36).flat_map(|x| (8..22).map(move |y| (x as f32, y as f32)));
            let light = |c: u32| [0, 8, 16].map(|n| c >> n & 0xff).iter().sum::<u32>() as i32;
            let most = signs
                .map(|(x, y)| (light(pixel(x, y)) - light(its_own)).abs())
                .max();
            // Windows makes them paler behind another program.
            let least = if is_front { 200 } else { 100 };
            assert!(
                most > Some(least),
                "{theme:?} {page:?} {tone:?} {asks}: {most:?}"
            );
        }
    }
    // The app draws its own page again, and the ground follows without the test.
    in_window(|_| {});
    at_last("the ground of its own page", || {
        (pixel(152.0, 6.0) == pixel(143.0, 6.0)).then_some(())
    });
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
    // The last one is there, but no folder.
    for (path, inside) in [(&gone, false), (&gone, true), (&me, true)] {
        let tell = tell.clone();
        let then = move |is_there| tell.send(is_there).expect("we wait");
        chooser::reveal(path.clone(), inside, then);
        assert_eq!(hear.recv_timeout(Duration::from_secs(30)), Ok(false));
    }

    let folder = me.parent().and_then(Path::file_name).expect("a name");
    comes(me.clone(), false, &folder.to_string_lossy());
    let own = me.with_file_name("files that came");
    std::fs::create_dir_all(&own).expect("a folder");
    comes(own, true, "files that came");
}

/// The Explorer shows this folder.
fn comes(path: PathBuf, inside: bool, folder: &str) {
    chooser::reveal(path, inside, |_| panic!("the Explorer did not come"));
    let window = at_last("the folder in the Explorer", || {
        let mut window = HWND::default();
        loop {
            let mut title = [0; 300];
            // SAFETY: Windows writes at most as much as `title` can take.
            let length = unsafe {
                window = FindWindowExW(None, Some(window), wide!("CabinetWClass"), None).ok()?;
                GetWindowTextW(window, &mut title)
            };
            if String::from_utf16_lossy(&title[..length as usize]).contains(folder) {
                return Some(window);
            }
        }
    });
    // SAFETY: Only numbers go in.
    unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) }.expect("it closes");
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
        if !is_double {
            // Not lower than the page needs, if there is that much room.
            let least = (480 * (4 + step) / 4).min(free.bottom);
            assert!(least_height() >= least - 1, "{} {least}", least_height());
        }
        the_corner_is_free();
        let mut size =
            [at.right - at.left, at.bottom - at.top].map(|n| (n * 4 / (4 + step)) as f32);
        for [width, height, step] in screens {
            let free = set_screen(width, height, step);
            let scale = (4 + step) as f32 / 4.0;
            until("it draws in the new size", move |d| {
                d.app.upgrade().expect("a window").window().scale_factor() == scale
            });
            at_last("all of it is on the screen", || {
                is_inside(&rect(), &free).then_some(())
            });
            // As large as before, if there is room.
            sleep(Duration::from_millis(1200));
            let now = rect();
            let now = [now.right - now.left, now.bottom - now.top].map(|n| n as f32 / scale);
            let room = [free.right, free.bottom].map(|n| n as f32 / scale);
            for n in 0..2 {
                assert!(
                    now[n] > size[n].min(room[n]) - 4.0,
                    "{step}: {size:?} {now:?}"
                );
            }
            size = now;
            the_corner_is_free();
        }
    });
}

/// The scale changes while the app is as large as the screen, and while it is put away. Then winit tells no size, or one
/// of the small thing that Windows keeps of it.
#[test]
#[ignore = "started by a_window_on_windows"]
fn scaled() {
    // SAFETY: Nothing has asked Windows for a size yet.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    set_screen(1920, 1080, 0);
    window_that(|| {
        until("the daemon runs", runs);
        let window = HWND(handle() as _);
        let does = |what: u32| {
            // SAFETY: The window lives, and the message has only a number.
            unsafe {
                PostMessageW(
                    Some(window),
                    WM_SYSCOMMAND,
                    WPARAM(what as usize),
                    LPARAM(0),
                )
            }
            .expect("asked");
        };
        // As the taskbar does it, and as a second start of the app does.
        let home = std::env::current_exe().expect("a path");
        let home = home.parent().expect("a folder");
        let starts = || ends_well(self::window(home, "by_hand::second"), "a second start");
        let ways: [(&str, &dyn Fn()); 2] = [("back", &|| does(SC_RESTORE)), ("started", &starts)];

        // SAFETY: The window lives.
        let is_away = || unsafe { IsIconic(window) }.as_bool().then_some(());
        let put_away = || {
            does(SC_MINIMIZE);
            at_last("put away", is_away);
        };

        let rested = || {
            look(|d| {
                d.app
                    .upgrade()
                    .expect("a window")
                    .global::<Do>()
                    .get_moved()
            })
        };
        let button = || press(Act::Minimize, "");
        let away: [&dyn Fn(); 2] = [&put_away, &button];
        for (goes, (way, comes_back)) in away
            .into_iter()
            .flat_map(|goes| ways.map(|way| (goes, way)))
        {
            goes();
            at_last("put away", is_away);
            let before = rested();
            comes_back();
            at_last(way, || (rested() > before).then_some(()));
            if way == "started" {
                // SAFETY: It only asks.
                let is_front = || unsafe { GetForegroundWindow() == window };
                at_last("in front", || is_front().then_some(()));
            }
            sleep(Duration::from_millis(500)); // a second start takes a moment longer
        }

        // A dialog of the app is open, and then everything is put away.
        // SAFETY: The window lives.
        unsafe {
            let _ = EnableWindow(window, false);
            let _ = ShowWindowAsync(window, SW_MINIMIZE);
        }
        at_last("put away with a dialog", is_away);
        starts();
        at_last("back with a dialog", || is_away().is_none().then_some(()));
        // SAFETY: See above.
        let _ = unsafe { EnableWindow(window, true) };

        for (way, comes_back) in ways {
            for step in [1, 0] {
                put_away();
                set_screen(1920, 1080, step);
                comes_back();
                is_whole(way, step, [1060, 672].map(|n| n * (4 + step) / 4));
            }
        }
        does(SC_MAXIMIZE);
        for step in [1, 0] {
            let free = set_screen(1920, 1080, step);
            is_whole("large", step, [free.right, free.bottom]);
        }
        // Its picture is 8 MB now. Put away it has none, even if something asks for it.
        let large = own_memory();
        put_away();
        look(|d| d.app.upgrade().expect("a window").window().request_redraw());
        sleep(Duration::from_millis(500));
        let small = own_memory();
        assert!(small + 6_000_000 < large, "{small} of {large}");
        let before = rested();
        does(SC_RESTORE);
        at_last("large and back", || (rested() > before).then_some(()));
        put_away();
        in_window(|desk| {
            desk.hear(News::Front);
            desk.hear(News::Front);
            sleep(Duration::from_millis(200)); // as on a slow computer
        });
        let free = set_screen(1920, 1080, 0);
        is_whole("started twice", 0, [free.right, free.bottom]);

        for (step, (way, comes_back)) in [1, 0].into_iter().zip(ways) {
            put_away();
            let free = set_screen(1920, 1080, step);
            comes_back();
            is_whole(way, step, [free.right, free.bottom]);
        }
        // Not how large it is after that: Windows keeps that size, and can miss a change of the scale while it is busy.

        // Even if nothing tells Slint the new size, it must not draw more than there is room for.
        look(|d| {
            let app = d.app.upgrade().expect("a window");
            let scale_factor = 2.0;
            let scale = slint::platform::WindowEvent::ScaleFactorChanged { scale_factor };
            app.window().dispatch_event(scale);
            app.window().request_redraw();
        });
        sleep(Duration::from_millis(500)); // until it is drawn again
        assert!(look(is_filled));
    });
}

/// Of this process, in bytes.
fn own_memory() -> usize {
    let ask = format!(
        "(Get-Process -Id {}).PrivateMemorySize64",
        std::process::id()
    );
    let said = Command::new("powershell")
        .args(["-NoProfile", "-Command", &ask])
        .output();
    let said = String::from_utf8(said.expect("powershell").stdout).expect("a number");
    said.trim().parse().expect("a number")
}

/// It gets this size in pixels, and keeps it, and its picture fills it.
fn is_whole(way: &str, step: i32, size: [i32; 2]) {
    let what = format!("{way}, {step}: {size:?}");
    let is_so = move || {
        look(move |d| {
            let app = d.app.upgrade().expect("a window");
            let window = app.window();
            let (now, scale) = (window.size(), window.scale_factor());
            scale == (4 + step) as f32 / 4.0
                && [now.width, now.height].map(|n| n as i32) == size
                && is_filled(d)
        })
    };
    let says = || {
        format!(
            "{what}, not {:?}, {:?}",
            rect(),
            look(|d| {
                let app = d.app.upgrade().expect("a window");
                (app.window().size(), app.window().scale_factor())
            })
        )
    };
    let end = Instant::now() + Duration::from_secs(10);
    while !is_so() {
        assert!(Instant::now() < end, "{}", says());
        sleep(Duration::from_millis(50));
    }
    // Older sizes can still come.
    sleep(Duration::from_millis(500));
    assert!(is_so(), "{}", says());
}

/// What Slint does not draw stays clear. And it takes no picture that is larger than the app.
fn is_filled(d: &Desk) -> bool {
    let app = d.app.upgrade().expect("a window");
    let picture = app.window().take_snapshot().expect("a picture");
    picture.as_slice().last().is_some_and(|dot| dot.a == 255)
}

/// What is seen of the window.
fn rect() -> RECT {
    let (window, mut rect, mut at) = (HWND(handle() as _), RECT::default(), POINT::default());
    // SAFETY: The window lives, and Windows writes one of each.
    unsafe {
        GetClientRect(window, &raw mut rect).expect("an answer");
        assert!(ClientToScreen(window, &raw mut at).as_bool());
    }
    RECT {
        left: at.x,
        top: at.y,
        right: at.x + rect.right,
        bottom: at.y + rect.bottom,
    }
}

/// How low somebody can make the window by hand.
fn least_height() -> i32 {
    let mut sizes = MINMAXINFO::default();
    let to = LPARAM(&raw mut sizes as isize);
    // SAFETY: The window is one of this process, and `sizes` lives until it has answered.
    unsafe { SendMessageW(HWND(handle() as _), WM_GETMINMAXINFO, None, Some(to)) };
    let (mut all, seen) = (RECT::default(), rect());
    // SAFETY: See above.
    unsafe { GetWindowRect(HWND(handle() as _), &raw mut all) }.expect("an answer");
    sizes.ptMinTrackSize.y - (all.bottom - all.top) + (seen.bottom - seen.top)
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
    let taskbar = if is_10() { 40 } else { 48 };
    let expected = RECT {
        right: width,
        bottom: height - taskbar * (4 + step) / 4,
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

#[test]
fn a_window_on_windows() {
    let Some(both) = Both::new("deskweave-ui") else {
        return;
    };
    let (folder, home) = (&both.folder, &both.home);
    let system = PathBuf::from(std::env::var_os("SystemRoot").expect("set")).join("System32");
    fs::copy(system.join("version.dll"), home.join("beside.dll")).expect("copied");
    let mut daemon = Command::new(&both.program);
    let _other = Program(both.of(&both.other, &mut daemon).spawn().expect("a daemon"));

    let start = |role: &str, data: Option<&Path>| {
        let mut window = window_for(&both.app(), role);
        both.of(home, &mut window);
        if let Some(data) = data {
            window.env("DESKWEAVE_DATA_DIR", data);
        }
        window.spawn().expect("a window")
    };
    let mut stop = both.stop(&both.home);
    let mut first = start("windows_real::first", None);
    let first = first.wait().expect("a child");

    let mut window = window_for(&home.join("window.exe"), "windows_real::raised");
    both.of(home, &mut window);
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
            let mut window = window_for(&home.join("window.exe"), "windows_real::placed");
            both.of(home, &mut window);
            window.env("SCREENS", screens);
            if !scale.is_empty() {
                window.env("SLINT_SCALE_FACTOR", scale);
            }
            ends_well(window.spawn().expect("a window"), screens);
        }
    }

    if std::env::var_os("CI").is_some() {
        let mut window = window_for(&home.join("window.exe"), "windows_real::scaled");
        both.of(home, &mut window);
        ends_well(window.spawn().expect("a window"), "scaled");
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
    let _ = fs::remove_dir_all(folder); // not while an Explorer looks at it
}
