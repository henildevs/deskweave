// SPDX-License-Identifier: GPL-3.0-only
//! The buttons of Windows 11 itself, in our line on top. Windows draws them into its frame, which reaches below our
//! picture there. A small black window of ours in that corner keeps the picture away: black is see-through on a frame.
//!
//! They stand in the corner only if the frame has its usual width at the left, the right and below, where nobody sees it.
//! winit knows nothing of that and takes the picture for all of the window, so each size that it asks for grows here.
use deskweave_ui::{App, Look, Page, Shape, frame};
use slint::{Color, ComponentHandle};
use std::cell::Cell;
use std::mem::{size_of, transmute};
use std::ptr::null_mut;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CAPTION_BUTTON_BOUNDS, DWMWA_CAPTION_COLOR, DWMWA_COLOR_DEFAULT,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWINDOWATTRIBUTE, DwmDefWindowProc,
    DwmExtendFrameIntoClientArea, DwmGetWindowAttribute, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{BLACK_BRUSH, ClientToScreen, GetStockObject, ScreenToClient};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DestroyWindow, GWLP_WNDPROC, GetClientRect, GetWindowRect,
    HTCLOSE, HTMAXBUTTON, HTMINBUTTON, IsIconic, IsWindowVisible, IsZoomed, MINMAXINFO, MoveWindow,
    NCCALCSIZE_PARAMS, SM_CXPADDEDBORDER, SM_CXSIZEFRAME, SPI_GETHIGHCONTRAST, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos,
    SystemParametersInfoW, WINDOWPOS, WM_CTLCOLORSTATIC, WM_DPICHANGED, WM_GETMINMAXINFO,
    WM_NCCALCSIZE, WM_NCDESTROY, WM_NCHITTEST, WM_SETTINGCHANGE, WM_WINDOWPOSCHANGED,
    WM_WINDOWPOSCHANGING, WNDPROC, WS_CHILD, WS_DISABLED, WS_VISIBLE,
};
use windows::core::w;

thread_local! {
    /// Of winit. Ours hears each message before it.
    static BEFORE: Cell<WNDPROC> = const { Cell::new(None) };
    static HOLE: Cell<HWND> = const { Cell::new(HWND(null_mut())) };
    /// How wide and high the buttons are, in pixels.
    static SIZE: Cell<(i32, i32)> = const { Cell::new((0, 0)) };
    /// What is asked for now is the size of the picture.
    static OF_PICTURE: Cell<bool> = const { Cell::new(false) };
    /// The colour behind them, and whether the page is dark. For their signs Windows takes black or white by the colour
    /// alone. The other one is for the thin line around the app.
    static LOOK: Cell<(u32, bool)> = const { Cell::new((DWMWA_COLOR_DEFAULT, false)) };
}

/// Call it before the app is shown. `None` if Windows refuses a part of it. Then it has no buttons there.
pub fn take(window: HWND, scale: f32) -> Option<Shape> {
    if HOLE.get().is_invalid() {
        let frame = MARGINS {
            cyTopHeight: 160, // More than the buttons need at 500 percent. Our picture covers the rest.
            ..MARGINS::default()
        };
        // Until Windows tells it: it does so only of a window that is seen.
        SIZE.set(((146.0 * scale).ceil() as i32, (31.0 * scale).ceil() as i32));
        // SAFETY: The window is one of this thread. `hears` stays as long as the program, and what was there before is a
        // function of this kind.
        unsafe {
            // Disabled, it is not there for the pointer, and the menu of Windows opens only over the app itself.
            let (style, class) = (WS_CHILD | WS_VISIBLE | WS_DISABLED, w!("STATIC"));
            let at = Some(window);
            let none = Default::default();
            let hole =
                CreateWindowExW(none, class, None, style, 0, 0, 0, 0, at, None, None, None).ok()?;
            let before = match DwmExtendFrameIntoClientArea(window, &raw const frame) {
                Ok(()) => SetWindowLongPtrW(window, GWLP_WNDPROC, hears as *const () as isize),
                Err(_) => 0,
            };
            if before == 0 {
                let _ = DestroyWindow(hole);
                return None;
            }
            BEFORE.set(transmute::<isize, WNDPROC>(before));
            HOLE.set(hole);
            // The picture stays where it is, and as large.
            let (mut all, edge) = (RECT::default(), edge(window));
            if GetWindowRect(window, &raw mut all).is_ok() {
                let (x, wide) = (all.left - edge, all.right - all.left + 2 * edge);
                let high = all.bottom - all.top + edge;
                let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED;
                let _ = SetWindowPos(window, None, x, all.top, wide, high, flags);
            }
        }
        lay(window);
    }
    paint(window);
    Some(frame::WINDOWS_ITSELF)
}

/// How wide the frame is that nobody sees. Windows takes the pointer there for pulling at the edge.
pub fn edge(window: HWND) -> i32 {
    if HOLE.get().is_invalid() {
        return 0;
    }
    // SAFETY: They only ask.
    unsafe {
        let dpi = GetDpiForWindow(window);
        GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    }
}

/// For everything that lets winit choose a size.
pub fn of_picture<T>(sets: impl FnOnce() -> T) -> T {
    let before = OF_PICTURE.replace(true);
    let done = sets();
    OF_PICTURE.set(before);
    done
}

/// Another page, look or question: the buttons stand on the same ground as what is beside them.
pub fn tint(app: &App, window: HWND) {
    let look = app.global::<Look>();
    let page = app.get_page();
    let mut ground = match page {
        Page::Pair => Color::from_rgb_u8(0x1c, 0x21, 0x26), // `Dark.ground`
        Page::Side => look.invoke_ink(app.get_right().tone).surface,
        Page::Map => look.get_plain().surface,
    };
    if !app.get_question().is_empty() {
        ground = under(look.get_behind(), ground);
    }
    let [red, green, blue] = [ground.red(), ground.green(), ground.blue()].map(u32::from);
    let now = (
        blue << 16 | green << 8 | red,
        page == Page::Pair || look.get_dark(),
    );
    if LOOK.replace(now) != now {
        paint(window);
    }
}

fn under(shade: Color, ground: Color) -> Color {
    let part = u32::from(shade.alpha());
    let mix = |over: u8, below: u8| {
        ((u32::from(over) * part + u32::from(below) * (255 - part)) / 255) as u8
    };
    Color::from_rgb_u8(
        mix(shade.red(), ground.red()),
        mix(shade.green(), ground.green()),
        mix(shade.blue(), ground.blue()),
    )
}

/// Who needs a strong contrast has chosen the colours of all bars.
fn paint(window: HWND) {
    if HOLE.get().is_invalid() {
        return;
    }
    let (mut ground, is_dark) = LOOK.get();
    let mut contrast = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..HIGHCONTRASTW::default()
    };
    let set = |what: DWMWINDOWATTRIBUTE, to: u32| {
        // SAFETY: The window is ours and lives, and both are four bytes long.
        let _ = unsafe { DwmSetWindowAttribute(window, what, (&raw const to).cast(), 4) };
    };
    // SAFETY: `contrast` says how large it is.
    let asked = unsafe {
        let to = Some((&raw mut contrast).cast());
        SystemParametersInfoW(SPI_GETHIGHCONTRAST, contrast.cbSize, to, Default::default())
    };
    if asked.is_ok() && contrast.dwFlags.contains(HCF_HIGHCONTRASTON) {
        ground = DWMWA_COLOR_DEFAULT;
    } else {
        set(DWMWA_USE_IMMERSIVE_DARK_MODE, is_dark.into());
    }
    set(DWMWA_CAPTION_COLOR, ground);
}

/// Where the buttons are now.
fn lay(window: HWND) {
    let (mut all, mut own, mut outer, mut from) = <(RECT, RECT, RECT, POINT)>::default();
    // SAFETY: The window is ours and lives. All of them only write to what they are given, and that is as large as they
    // are told.
    unsafe {
        if GetClientRect(window, &raw mut all).is_err() {
            return;
        }
        let (what, size) = (DWMWA_CAPTION_BUTTON_BOUNDS, size_of::<RECT>() as u32);
        // Of a window that is not seen it says anything.
        if IsWindowVisible(window).as_bool()
            && !IsIconic(window).as_bool()
            && DwmGetWindowAttribute(window, what, (&raw mut own).cast(), size).is_ok()
            && GetWindowRect(window, &raw mut outer).is_ok()
            && ClientToScreen(window, &raw mut from).as_bool()
        {
            let wide = all.right - (outer.left - from.x + own.left);
            // Maximized, the frame begins above the screen, but the buttons do not.
            let high = own.bottom - own.top + 1;
            if own.right > own.left && (1..all.right).contains(&wide) && high > 1 {
                SIZE.set((wide, high));
            }
        }
        let (wide, high) = SIZE.get();
        let _ = MoveWindow(HOLE.get(), all.right - wide, 0, wide, high, true);
    }
}

/// While the app is maximized, Windows draws its buttons, but does not find them.
fn button(window: HWND, l: LPARAM) -> Option<u32> {
    // On a screen to the left of the first one they are below 0.
    let mut at = POINT {
        x: i32::from(l.0 as i16),
        y: i32::from((l.0 >> 16) as i16),
    };
    let mut all = RECT::default();
    // SAFETY: The window is ours and lives. Both only write to what they are given.
    unsafe {
        ScreenToClient(window, &raw mut at).ok().ok()?;
        GetClientRect(window, &raw mut all).ok()?;
    }
    let (wide, high) = SIZE.get();
    let from_right = all.right - 1 - at.x;
    ((0..high).contains(&at.y) && (0..wide).contains(&from_right)).then(|| {
        match from_right * 3 / wide.max(1) {
            0 => HTCLOSE,
            1 => HTMAXBUTTON,
            _ => HTMINBUTTON,
        }
    })
}

/// winit asks for this size, or for the one that the picture has: then it wants to know whether that is still allowed.
///
/// # Safety
/// `l` has to come with `WM_WINDOWPOSCHANGING`.
unsafe fn grow(window: HWND, l: LPARAM) {
    let mut all = RECT::default();
    // SAFETY: Windows lets this message change what it brings.
    unsafe {
        let to = &mut *(l.0 as *mut WINDOWPOS);
        let is_size = !to.flags.contains(SWP_NOSIZE) && !IsZoomed(window).as_bool();
        let mut is_same = || {
            to.flags.contains(SWP_NOMOVE)
                && GetClientRect(window, &raw mut all).is_ok()
                && (to.cx, to.cy) == (all.right, all.bottom)
        };
        if is_size && (OF_PICTURE.get() || is_same()) {
            let edge = edge(window);
            to.cx += 2 * edge;
            to.cy += edge;
        }
    }
}

/// It may come in the middle of any call to Windows, also while Slint has its state. So nothing of Slint is in here.
unsafe extern "system" fn hears(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let mut answer = LRESULT(0);
    // SAFETY: Each value came from Windows for this window, and goes on as it was.
    unsafe {
        if DwmDefWindowProc(window, message, w, l, &raw mut answer).as_bool() {
            return answer;
        }
        if message == WM_NCHITTEST
            && let Some(button) = button(window, l)
        {
            return LRESULT(button as isize);
        }
        if message == WM_CTLCOLORSTATIC {
            return LRESULT(GetStockObject(BLACK_BRUSH).0 as isize);
        }
        if message == WM_WINDOWPOSCHANGING {
            grow(window, l);
        }
        let goes_on = || CallWindowProcW(BEFORE.get(), window, message, w, l);
        answer = if message == WM_DPICHANGED {
            of_picture(goes_on)
        } else {
            goes_on()
        };
        if message == WM_NCCALCSIZE
            && w.0 != 0
            && !IsZoomed(window).as_bool()
            && !IsIconic(window).as_bool()
        {
            let picture = &mut (*(l.0 as *mut NCCALCSIZE_PARAMS)).rgrc[0];
            let edge = edge(window);
            picture.left += edge;
            picture.right -= edge;
            picture.bottom -= edge;
        }
        if message == WM_GETMINMAXINFO {
            let least = &mut (*(l.0 as *mut MINMAXINFO)).ptMinTrackSize;
            let edge = edge(window);
            least.x += 2 * edge;
            least.y += edge;
        }
    }
    match message {
        WM_WINDOWPOSCHANGED => lay(window),
        // winit has set its own look again.
        WM_SETTINGCHANGE => paint(window),
        WM_NCDESTROY => HOLE.set(HWND(null_mut())),
        _ => {}
    }
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_a_window_there_are_none() {
        assert!(take(HWND(null_mut()), 1.0).is_none());
    }

    #[test]
    fn a_question_makes_the_ground_darker() {
        let [shade, light] = [
            Color::from_argb_encoded(0x661e_2022),
            Color::from_rgb_u8(0xf4, 0xf4, 0xf2),
        ];
        assert_eq!(under(shade, light), Color::from_rgb_u8(0x9e, 0x9f, 0x9e));
        assert_eq!(under(Color::from_argb_u8(0, 9, 9, 9), light), light);
    }
}
