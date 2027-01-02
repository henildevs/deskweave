// SPDX-License-Identifier: GPL-3.0-only
//! What the window asks of Windows: its dialog for files, its Explorer, and where things are on the screen.
use crate::chooser::{Chosen, is_there};
use crate::drag::Hand;
use crate::windows_bar;
use deskweave_ui::{App, Shape, frame::WINDOWS};
use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::winit_030::{WinitWindowAccessor, winit::window::Window};
use slint::{ComponentHandle, PhysicalPosition, PhysicalSize, Timer, TimerMode};
use std::path::PathBuf;
use std::ptr::null_mut;
use std::time::Duration;
use windows::Win32::Foundation::{
    E_INVALIDARG, ERROR_CANCELLED, HWND, LPARAM, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CAPTION_COLOR, DWMWA_COLOR_DEFAULT, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, ScreenToClient,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetActiveWindow, GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON,
};
use windows::Win32::UI::Shell::{
    FOS_ALLOWMULTISELECT, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_PICKFOLDERS, FileOpenDialog,
    IFileOpenDialog, SHOpenFolderAndSelectItems, SHParseDisplayName, SIGDN_FILESYSPATH,
    ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, IsIconic, PostMessageW, SC_RESTORE, SW_SHOWNORMAL, WM_SYSCOMMAND,
};
use windows::core::{Error, HSTRING, Result, w};

/// In a thread of its own: `does` may wait for the user, or for an Explorer that hangs.
fn with_shell<T>(does: impl FnOnce() -> Result<T>) -> Result<T> {
    // SAFETY: Each success gets its `CoUninitialize`, in the same thread, when `does` has let go of all.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
    let done = does();
    // SAFETY: See above.
    unsafe { CoUninitialize() };
    done
}

pub fn choose(title: &'static str, folder: bool, then: impl FnOnce(Chosen) + Send + 'static) {
    // SAFETY: It only asks. The dialog stays in front of this window, which takes no press meanwhile.
    let owner = unsafe { GetActiveWindow() }.0 as isize;
    std::thread::spawn(move || {
        let chosen = with_shell(|| ask(title, folder, HWND(owner as *mut _)));
        then(chosen.map_err(|e| e.to_string()));
    });
}

fn ask(title: &str, folder: bool, owner: HWND) -> Result<Vec<PathBuf>> {
    let kind = if folder {
        FOS_PICKFOLDERS
    } else {
        FOS_ALLOWMULTISELECT
    };
    // SAFETY: `with_shell` has prepared this thread. Each text lives until its call is done, and each
    // name of a file is freed once.
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        // Else it holds on to the folder that was looked at last, such as one on a USB stick.
        let kind = kind | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR;
        dialog.SetOptions(dialog.GetOptions()? | kind)?;
        dialog.SetTitle(&HSTRING::from(title))?;
        match dialog.Show(Some(owner)) {
            Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => return Ok(Vec::new()),
            shown => shown?,
        }
        let chosen = dialog.GetResults()?;
        let path = |i| {
            let name = chosen.GetItemAt(i)?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = name.to_hstring().to_os_string().into();
            CoTaskMemFree(Some(name.0.cast()));
            Ok(path)
        };
        (0..chosen.GetCount()?).map(path).collect()
    }
}

/// `then` hears if it did not work, and whether the file is there.
pub fn reveal(path: PathBuf, inside: bool, then: impl FnOnce(bool) + Send + 'static) {
    std::thread::spawn(move || {
        if !is_there(&path, inside) {
            return then(false);
        }
        let shown = with_shell(|| {
            if inside {
                let name = HSTRING::from(path.as_os_str());
                // SAFETY: The names live until the call is done. "explore" opens a folder, and starts no program.
                let done =
                    unsafe { ShellExecuteW(None, w!("explore"), &name, None, None, SW_SHOWNORMAL) };
                // By its documentation.
                return if done.0 as usize > 32 {
                    Ok(())
                } else {
                    Err(Error::from_thread())
                };
            }
            let mut item = null_mut();
            // SAFETY: The name lives until the call is done; `item` takes what is freed below, once.
            unsafe {
                let name = HSTRING::from(path.as_os_str());
                SHParseDisplayName(&name, None, &raw mut item, 0, None)?;
                let shown = SHOpenFolderAndSelectItems(item, None, 0);
                CoTaskMemFree(Some(item.cast()));
                shown
            }
        });
        if shown.is_err() {
            then(is_there(&path, inside));
        }
    });
}

pub fn handle(window: &Window) -> Option<HWND> {
    let RawWindowHandle::Win32(handle) = window.window_handle().ok()?.as_raw() else {
        return None;
    };
    Some(HWND(handle.hwnd.get() as *mut _))
}

/// Windows says it at any time, also during a drag.
pub fn hand(window: &Window) -> Option<Hand> {
    // SAFETY: It only asks.
    let is_down = |button: i32| unsafe { GetAsyncKeyState(button) } < 0;
    if ![VK_LBUTTON, VK_RBUTTON, VK_MBUTTON]
        .map(|b| is_down(i32::from(b.0)))
        .contains(&true)
    {
        return Some(Hand::Up);
    }
    let mut at = POINT::default();
    // SAFETY: The window is ours and lives, and both only write to `at`.
    unsafe {
        GetCursorPos(&raw mut at).ok()?;
        ScreenToClient(handle(window)?, &raw mut at).ok().ok()?;
    }
    let scale = window.scale_factor() as f32;
    Some(Hand::Holds(at.x as f32 / scale, at.y as f32 / scale))
}

/// Call it before the window is shown: Windows also opens it partly outside, or larger than the screen.
pub fn place(app: &App) {
    let screen = |window: &Window| {
        let mut screen = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..MONITORINFO::default()
        };
        // SAFETY: The window is ours and lives, and `screen` says how large it is.
        unsafe {
            let monitor = MonitorFromWindow(handle(window)?, MONITOR_DEFAULTTONEAREST);
            GetMonitorInfoW(monitor, &raw mut screen).ok().ok()?;
        }
        let at = window.outer_position().ok()?;
        let edge = windows_bar::edge(handle(window)?);
        Some((screen.rcWork, at.x + edge, at.y, edge)) // without the taskbar
    };
    let window = app.window();
    if let Some((free, x, y, edge)) = window.with_winit_window(screen).flatten() {
        // Slint makes the smallest height a whole number, and a larger one would end below the screen.
        app.set_room(((free.bottom - free.top) as f32 / window.scale_factor()).floor());
        let (x, y, width, height) = inside(&free, x, y, window.size());
        windows_bar::of_picture(|| window.set_size(PhysicalSize::new(width, height)));
        window.set_position(PhysicalPosition::new(x - edge, y));
    }
}

/// Windows 11 draws its own buttons. On Windows 10, or where it refuses that, there are ours.
pub fn shape(app: &App) -> Option<Shape> {
    let is_10 = |window: &Window| {
        let colour = DWMWA_COLOR_DEFAULT; // what it has anyway
        // SAFETY: The window is ours and lives, and `colour` is as large as it says.
        let set = unsafe {
            DwmSetWindowAttribute(
                handle(window)?,
                DWMWA_CAPTION_COLOR,
                (&raw const colour).cast(),
                size_of_val(&colour) as u32,
            )
        };
        // Only Windows 11 knows this one.
        Some(set.is_err_and(|e| e.code() == E_INVALIDARG))
    };
    let is_10 = app.window().with_winit_window(is_10).flatten()?;
    let window = app.window().with_winit_window(handle).flatten()?;
    let of_windows = || windows_bar::take(window, app.window().scale_factor());
    let its_own = (!is_10).then(of_windows).flatten();
    Some(its_own.unwrap_or(WINDOWS))
}

/// What lies beside the buttons of Windows may have another colour now.
pub fn tint(app: &App) {
    if let Some(window) = app.window().with_winit_window(handle).flatten() {
        windows_bar::tint(app, window);
    }
}

/// Whether it was put away. Windows brings it back a moment later, as from the taskbar: in the middle of an event winit
/// would hear of another scale and of the sizes in the wrong order. Then it comes `forward`.
pub fn comes_back(app: &App, forward: fn()) -> bool {
    thread_local!(static BACK: Timer = Timer::default());
    // Asked twice, one that was as large as the screen would become small.
    if BACK.with(Timer::running) {
        return true;
    }
    let ask = |window: &Window| {
        let window = handle(window)?;
        let back = WPARAM(SC_RESTORE as usize);
        // SAFETY: The window is ours and lives, and the message has only a number.
        unsafe {
            IsIconic(window)
                .as_bool()
                .then(|| PostMessageW(Some(window), WM_SYSCOMMAND, back, LPARAM(0)).is_ok())
        }
    };
    if app.window().with_winit_window(ask).flatten() != Some(true) {
        return false;
    }
    let (app, mut left) = (app.as_weak(), 20);
    let look = move || {
        let is_away = |app: App| app.window().with_winit_window(Window::is_minimized)?;
        let is_back = app.upgrade().and_then(is_away) == Some(false);
        left -= 1;
        // Not before: to come forward asks for it once more. At the end it does: while a dialog is open, Windows lets
        // nobody bring the app back with such a message.
        if is_back || left == 0 {
            BACK.with(Timer::stop);
            forward();
        }
    };
    BACK.with(|t| t.start(TimerMode::Repeated, Duration::from_millis(50), look));
    true
}

/// The scale has changed: Windows makes the window as much larger, also past the end of the screen. The
/// taskbar grows a moment later, and who just moves the window to another screen still holds it.
pub fn place_again(app: slint::Weak<App>) {
    thread_local!(static SETTLES: Timer = Timer::default());
    let mut left = 10;
    let look = move || {
        let Some(app) = app.upgrade() else { return };
        let is_free = |window: &Window| {
            let as_usual = window.is_minimized() != Some(true) && !window.is_maximized();
            as_usual.then(|| matches!(hand(window), Some(Hand::Up)))
        };
        match app.window().with_winit_window(is_free).flatten() {
            Some(false) => return,
            Some(true) => place(&app),
            None => left = 1,
        }
        left -= 1;
        if left == 0 {
            SETTLES.with(Timer::stop);
        }
    };
    SETTLES.with(|t| t.start(TimerMode::Repeated, Duration::from_millis(100), look));
}

fn inside(free: &RECT, x: i32, y: i32, size: PhysicalSize) -> (i32, i32, u32, u32) {
    let fit = |at: i32, size: u32, from: i32, to: i32| {
        let size = size.min((to - from).unsigned_abs());
        (at.min(to - size as i32).max(from), size)
    };
    let (x, width) = fit(x, size.width, free.left, free.right);
    let (y, height) = fit(y, size.height, free.top, free.bottom);
    (x, y, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_opens_inside_the_screen() {
        // One to the left of the main one, with the taskbar below.
        let free = RECT {
            left: -1280,
            top: 0,
            right: 0,
            bottom: 680,
        };
        let size = PhysicalSize::new(1060, 672);
        for (x, y, expected) in [
            (-1270, 4, (-1270, 4, 1060, 672)),
            (-200, 300, (-1060, 8, 1060, 672)),
            (-2000, -50, (-1280, 0, 1060, 672)),
        ] {
            assert_eq!(inside(&free, x, y, size), expected);
        }
        let twice = PhysicalSize::new(2120, 1344);
        assert_eq!(inside(&free, -200, 300, twice), (-1280, 0, 1280, 680));
    }
}
