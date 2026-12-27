// SPDX-License-Identifier: GPL-3.0-only

//! Input from another computer, on Windows: `SendInput` on the thread of the daemon. When it returns, the step is
//! done: the pointer is there and the key is down (measured, plan 19, R12).

use std::cell::RefCell;
use std::mem::size_of;
use std::ptr::null_mut;
use std::time::{Duration, Instant};

use log::warn;
use tokio::task::JoinHandle;
use windows_sys::Win32::Foundation::{LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MonitorFromPoint,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, GetKeyboardLayout, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
    KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MAPVK_VSC_TO_VK_EX,
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN,
    MOUSEEVENTF_XUP, MOUSEINPUT, MapVirtualKeyExW, SendInput, VK_CANCEL, VK_CAPITAL, VK_CONTROL,
    VK_DECIMAL, VK_LBUTTON, VK_MBUTTON, VK_NUMPAD0, VK_NUMPAD1, VK_NUMPAD2, VK_NUMPAD3, VK_NUMPAD4,
    VK_NUMPAD5, VK_NUMPAD6, VK_NUMPAD7, VK_NUMPAD8, VK_NUMPAD9, VK_PAUSE, VK_RBUTTON, VK_XBUTTON1,
    VK_XBUTTON2,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetForegroundWindow, GetSystemMetrics, GetWindowThreadProcessId,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_MOUSEPRESENT, SM_SWAPBUTTON, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, XBUTTON1, XBUTTON2,
};
use windows_sys::core::BOOL;

use super::crossing::{at_outer_edge, landing_point, walk};
use super::lane::ScrollAxis;
use super::receiver::{Edge, InjectOp, ScreenRect};
pub use super::windows_keys::MARK;
use super::windows_keys::{KEY_PAUSE, scan_code};
use super::windows_watch::{Watch, is_raised};
use crate::features::Reason;

/// How long until a release that had no effect is tried again.
const AGAIN: Duration = Duration::from_secs(1);
const TELL_EVERY: Duration = Duration::from_secs(60);
/// One notch of a wheel is 120 units, or this many smooth ones.
const SMOOTH_PER_NOTCH: f64 = 40.0;

/// One event for `SendInput`.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Event {
    Mouse {
        flags: u32,
        at: (i32, i32),
        data: i32,
    },
    /// By its place, or by its number in Windows if that is not 0.
    Key { number: u16, scan: u16, flags: u32 },
}

impl Event {
    fn mouse(flags: u32, data: i32) -> Self {
        let at = (0, 0);
        Self::Mouse { flags, at, data }
    }

    /// `false`: Windows did not take it. `true` does not say that it had an effect: while another program blocks all
    /// input, or one with more rights is in front, Windows takes it and does nothing (R12).
    fn send(self) -> bool {
        let (kind, input) = match self {
            Self::Mouse { flags, at, data } => {
                let mi = MOUSEINPUT {
                    dx: at.0,
                    dy: at.1,
                    mouseData: data.cast_unsigned(),
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: MARK,
                };
                (INPUT_MOUSE, INPUT_0 { mi })
            }
            Self::Key {
                number,
                scan,
                flags,
            } => {
                let ki = KEYBDINPUT {
                    wVk: number,
                    wScan: scan,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: MARK,
                };
                (INPUT_KEYBOARD, INPUT_0 { ki })
            }
        };
        let input = INPUT {
            r#type: kind,
            Anonymous: input,
        };
        // SAFETY: one event of the size that is named, with the part of the union filled in that its type says.
        // Windows copies it.
        unsafe { SendInput(1, &raw const input, size_of::<INPUT>() as i32) == 1 }
    }
}

/// A mouse button: its number in Windows, and how it goes down and up. `None`: Windows has no such button.
fn button(code: u16, swapped: bool) -> Option<(u16, Event, Event)> {
    // Windows swaps injected buttons, too, if the user set the mouse for the left hand (R12). The main button of the
    // one who holds the mouse is the main button here, so it is swapped back.
    let code = match (code, swapped) {
        (272, true) => 273,
        (273, true) => 272,
        _ => code,
    };
    let (number, down, up, data) = match code {
        272 => (VK_LBUTTON, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, 0),
        273 => (VK_RBUTTON, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, 0),
        274 => (VK_MBUTTON, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, 0),
        275 => (VK_XBUTTON1, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, XBUTTON1),
        276 => (VK_XBUTTON2, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, XBUTTON2),
        _ => return None,
    };
    let event = |flags| Event::mouse(flags, data.into());
    Some((number, event(down), event(up)))
}

/// Digits and the point of the number pad, 0x47 to 0x53. Without Num Lock, and with Shift, their places are arrows.
const PAD: [u16; 13] = [
    VK_NUMPAD7, VK_NUMPAD8, VK_NUMPAD9, 0, VK_NUMPAD4, VK_NUMPAD5, VK_NUMPAD6, 0, VK_NUMPAD1,
    VK_NUMPAD2, VK_NUMPAD3, VK_NUMPAD0, VK_DECIMAL,
];

/// The numbers that the key at this place can go down with: that of the layout of the program in front, and on the
/// number pad the digit, too. 0: none.
fn can_press(scan: u16) -> [u16; 2] {
    // SAFETY: they take numbers and only answer. Without a window or a thread it is the layout of our own.
    let number = unsafe {
        let front = GetWindowThreadProcessId(GetForegroundWindow(), null_mut());
        MapVirtualKeyExW(scan.into(), MAPVK_VSC_TO_VK_EX, GetKeyboardLayout(front)) as u16
    };
    let digit = scan.checked_sub(0x47).and_then(|n| PAD.get(usize::from(n)));
    [number, digit.copied().unwrap_or(0)]
}

/// A key goes up or down by its place, or by its number in Windows if that is not 0.
fn key(number: u16, scan: u16, flags: u32) -> Event {
    let place = if number == 0 { KEYEVENTF_SCANCODE } else { 0 };
    let later = if scan > 0xFF {
        KEYEVENTF_EXTENDEDKEY
    } else {
        0
    };
    Event::Key {
        number,
        scan: scan & 0xFF,
        flags: place | later | flags,
    }
}

/// While Windows shows another desktop, nothing is down: it lets go of everything itself (R12). While a program with
/// more rights is in front, it always says no (R13).
pub(super) fn is_down(number: u16) -> bool {
    // SAFETY: takes a number and only answers.
    unsafe { GetAsyncKeyState(number.into()) < 0 }
}

/// `number` along a screen, as `SendInput` wants places: 0 to 65535 for the whole desktop. The middle of the pixel,
/// because Windows rounds down (R12: all pixels are hit, at 13 sizes of the screen).
fn share(number: i32, start: i32, len: i32) -> i32 {
    let from_start = i64::from(number) - i64::from(start);
    ((2 * from_start + 1) * 32768 / i64::from(len.max(1))) as i32
}

/// `at` on a desktop of several screens, as `SendInput` wants it. It starts at `(x, y)`, which is negative if a screen is
/// left of the main one or above it.
fn place((x, y): (i32, i32), desktop: ScreenRect) -> (i32, i32) {
    (
        share(x, desktop.x, desktop.width.cast_signed()),
        share(y, desktop.y, desktop.height.cast_signed()),
    )
}

pub(super) fn metric(index: i32) -> i32 {
    // SAFETY: takes a number and only answers.
    unsafe { GetSystemMetrics(index) }
}

/// Without one Windows may show no pointer, also while we move it.
pub(super) fn has_mouse() -> bool {
    metric(SM_MOUSEPRESENT) != 0
}

/// `None` while Windows shows another desktop: it is locked, or asks for permission.
pub(super) fn pointer() -> Option<(i32, i32)> {
    let mut at = POINT { x: 0, y: 0 };
    // SAFETY: the place is ours to write.
    let known = unsafe { GetCursorPos(&raw mut at) } != 0;
    known.then_some((at.x, at.y))
}

/// Whether Windows can tell the scale of a screen. Asked when a pointer goes over: the library costs memory.
pub(super) fn knows_scales() -> bool {
    crate::windows_library::has_all(&["shcore.dll"], &[])
}

/// The scale of the screen at this place, see [`knows_scales`]. Windows moves its own pointer by so much more there.
pub(super) fn scale_at((x, y): (i32, i32)) -> f64 {
    let (mut dpi, mut same) = (0, 0);
    // SAFETY: only numbers go over, and the two that are ours to write.
    let result = unsafe {
        let screen = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        GetDpiForMonitor(screen, MDT_EFFECTIVE_DPI, &raw mut dpi, &raw mut same)
    };
    if result == 0 && dpi > 0 {
        f64::from(dpi) / 96.0
    } else {
        1.0
    }
}

/// The screens now, in real pixels: the programs say in their manifest that they know the scale of each. Asked anew
/// each time, so that a screen that was moved or unplugged needs no handling.
pub(super) fn screens() -> Vec<ScreenRect> {
    unsafe extern "system" fn add(_: HMONITOR, _: HDC, at: *mut RECT, list: LPARAM) -> BOOL {
        // SAFETY: Windows calls this only inside of `EnumDisplayMonitors` below, with the list that is given there
        // and that nobody else uses meanwhile, and with a rectangle that lives as long as this call.
        let (at, list) = unsafe { (&*at, &mut *(list as *mut Vec<ScreenRect>)) };
        list.push(ScreenRect {
            x: at.left,
            y: at.top,
            width: at.right.abs_diff(at.left),
            height: at.bottom.abs_diff(at.top),
        });
        1
    }
    let mut list: Vec<ScreenRect> = Vec::new();
    // SAFETY: `add` has the type that is asked for, and the list outlives the call, which ends when all are told.
    unsafe {
        EnumDisplayMonitors(null_mut(), null_mut(), Some(add), (&raw mut list) as LPARAM);
    }
    list.retain(|screen| screen.width > 0 && screen.height > 0);
    list
}

thread_local! {
    /// What stayed down although we let it go: its number, and the release. [`let_go`] goes on with them, also if being
    /// driven is turned off. One list for the program: turned on again, a new press has to count there, too.
    static HELD: RefCell<Vec<(u16, Event)>> = const { RefCell::new(Vec::new()) };
    /// The task that does it. It has also ended if its runtime is gone.
    static LOOKS: RefCell<Option<JoinHandle<()>>> = const { RefCell::new(None) };
}

#[derive(Default)]
pub struct WindowsBackend {
    /// Where the pointer is inside of its pixel.
    part: (f64, f64),
    /// Parts of the wheel's units that are not sent yet: down, right.
    units: [f64; 2],
    /// What went down with each key that is pressed from there: its evdev code, and the number then. When it is
    /// let go, Windows may have another number for this place: Shift with Num Lock, or another layout.
    down: Vec<(u16, u16)>,
    refused: Refused,
    /// A tap of Caps Lock did not switch it, and it was so then: another program makes something else of the key, or
    /// input was blocked. There is no second try before it has changed.
    caps_failed: Option<bool>,
    /// Only while another computer drives this one.
    pub watch: Option<Watch>,
    /// What comes in counts scaled pixels.
    pub is_scaled: bool,
}

/// Steps that Windows did not take.
#[derive(Default)]
struct Refused {
    steps: u32,
    told: Option<Instant>,
}

impl Refused {
    /// How many to tell of now: at the first one, then once a minute at most.
    fn count(&mut self, now: Instant) -> Option<u32> {
        self.steps += 1;
        if self.told.is_some_and(|at| now - at < TELL_EVERY) {
            return None;
        }
        self.told = Some(now);
        Some(std::mem::take(&mut self.steps))
    }
}

impl WindowsBackend {
    pub fn open() -> Result<Self, Reason> {
        if !crate::windows_library::has_all(&["user32.dll"], &[]) {
            return Err(Reason::new(
                "not_possible",
                "a library of Windows is missing",
            ));
        }
        Ok(Self::default())
    }

    /// See [`super::Backend::at_edge`].
    pub fn at_edge(&self, edge: Edge) -> Option<Option<f64>> {
        let (x, y) = pointer()?;
        Some(at_outer_edge(&screens(), edge, x.into(), y.into()))
    }

    pub fn clear_rests(&mut self) {
        self.part = (0.0, 0.0);
        self.units = [0.0; 2];
    }

    /// Reports no error: one step that Windows does not take is no reason to end the session.
    pub fn apply(&mut self, op: InjectOp) {
        let done = match op {
            InjectOp::Warp { edge, position } => {
                self.part = (0.0, 0.0);
                landing_point(&screens(), edge, position).is_none_or(|at| self.put(at))
            }
            InjectOp::Move { dx, dy } => self.motion(dx, dy),
            InjectOp::Button { code, pressed } => self.press_button(code, pressed),
            InjectOp::Key { code, pressed } => self.press_key(code, pressed),
            // As a real keyboard does it: Windows itself repeats only that one.
            InjectOp::KeyRepeat { code } => code == KEY_PAUSE || self.press_key(code, true),
            InjectOp::Scroll { axis, v120 } => self.wheel(axis, v120.into()),
            InjectOp::ScrollSmooth { axis, value } => {
                self.wheel(axis, value * 120.0 / SMOOTH_PER_NOTCH)
            }
            InjectOp::CapsLock { on } => self.caps_lock(on),
        };
        if !done && let Some(steps) = self.refused.count(Instant::now()) {
            warn!("kvm: Windows did not take {steps} steps of input");
        }
    }

    /// Windows would apply its acceleration to steps, and the other computer has done that already. So each step
    /// goes in as a place.
    fn motion(&mut self, dx: f64, dy: f64) -> bool {
        let Some((x, y)) = pointer() else {
            return false;
        };
        let scale = if self.is_scaled {
            scale_at((x, y))
        } else {
            1.0
        };
        let from = (f64::from(x) + self.part.0, f64::from(y) + self.part.1);
        let to = (from.0 + dx * scale, from.1 + dy * scale);
        let to = walk(&screens(), from, to);
        let pixel = (to.0.floor(), to.1.floor());
        self.part = (to.0 - pixel.0, to.1 - pixel.1);
        let pixel = (pixel.0 as i32, pixel.1 as i32);
        pixel == (x, y) || self.put(pixel)
    }

    fn put(&self, at: (i32, i32)) -> bool {
        let desktop = ScreenRect {
            x: metric(SM_XVIRTUALSCREEN),
            y: metric(SM_YVIRTUALSCREEN),
            width: metric(SM_CXVIRTUALSCREEN).unsigned_abs(),
            height: metric(SM_CYVIRTUALSCREEN).unsigned_abs(),
        };
        Event::Mouse {
            flags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            at: place(at, desktop),
            data: 0,
        }
        .send()
    }

    fn press_button(&mut self, code: u16, pressed: bool) -> bool {
        let Some((number, down, up)) = button(code, metric(SM_SWAPBUTTON) != 0) else {
            return true;
        };
        if pressed {
            forget(number);
            return down.send();
        }
        let sent = up.send();
        // If the user has changed the setting since the press, Windows may take the first release for the other button.
        // The next one is right (R12).
        if is_down(number) {
            up.send();
        }
        look_after(number, up) && sent
    }

    fn press_key(&mut self, code: u16, pressed: bool) -> bool {
        if code == KEY_PAUSE {
            return !pressed || self.pause();
        }
        let Some(scan) = scan_code(code) else {
            return true;
        };
        if pressed {
            let can = can_press(scan);
            // Somebody here may hold it, too. What only waits for its release is ours.
            let ours = can.map(|number| forget(number) || !is_down(number));
            let sent = key(0, scan, 0).send();
            for (number, ours) in can.into_iter().zip(ours) {
                if ours && is_down(number) {
                    self.down.push((code, number));
                }
            }
            return sent;
        }
        let mut done = key(0, scan, KEYEVENTF_KEYUP).send();
        for (_, number) in self.down.extract_if(.., |down| down.0 == code) {
            let up = key(number, scan, KEYEVENTF_KEYUP);
            if is_down(number) {
                up.send();
            }
            done &= look_after(number, up);
        }
        done
    }

    /// Its place is a chain of codes that `SendInput` has no form for, so it goes in by its number. The real key
    /// says that it is up at once, and with Ctrl it is another one: Break.
    fn pause(&mut self) -> bool {
        let (number, scan) = match is_down(VK_CONTROL) {
            true => (VK_CANCEL, 0xE046),
            false => (VK_PAUSE, 0x45),
        };
        tap(number, scan)
    }

    /// Taps Caps Lock if it is not `on` as it should be, but not while somebody here holds it.
    fn caps_lock(&mut self, on: bool) -> bool {
        // SAFETY: takes a number and only answers. Right at once, also after an event of our own (R12).
        let is_on = || unsafe { GetKeyState(VK_CAPITAL.into()) } & 1 != 0;
        let was = is_on();
        self.caps_failed = self.caps_failed.filter(|at| *at == was);
        if was == on || self.caps_failed.is_some() || is_down(VK_CAPITAL) {
            return true;
        }
        // By its number: at its place some layouts have another key.
        let done = tap(VK_CAPITAL, 0x3A);
        self.caps_failed = (done && is_on() == was).then_some(was);
        done
    }

    fn wheel(&mut self, axis: ScrollAxis, units: f64) -> bool {
        let rest = &mut self.units[usize::from(axis.to_wire())];
        *rest += units;
        let whole = rest.trunc();
        *rest -= whole;
        let whole = whole as i32;
        // Windows counts up and to the right.
        let (flags, units) = match axis {
            ScrollAxis::Vertical => (MOUSEEVENTF_WHEEL, -whole),
            ScrollAxis::Horizontal => (MOUSEEVENTF_HWHEEL, whole),
        };
        units == 0 || Event::mouse(flags, units).send()
    }

    /// Waits until everything is let go. The caller has a limit; after it the task goes on alone.
    pub async fn shutdown(self) {
        let_go(try_again).await;
    }
}

/// This number is pressed anew, so an old release of it counts no more. Whether there was one.
fn forget(number: u16) -> bool {
    HELD.with_borrow_mut(|held| held.extract_if(.., |held| held.0 == number).count() > 0)
}

fn tap(number: u16, scan: u16) -> bool {
    forget(number);
    let up = key(number, scan, KEYEVENTF_KEYUP);
    let sent = key(number, scan, 0).send() && up.send();
    look_after(number, up) && sent
}

/// Whether the release had an effect. If not, it is tried again until it has.
fn look_after(number: u16, up: Event) -> bool {
    if !is_down(number) && !is_raised() {
        return true;
    }
    HELD.with_borrow_mut(|held| held.push((number, up)));
    keep_looking(try_again);
    false
}

/// One task at most, also if a key is tapped while its release waits.
fn keep_looking(look: impl FnMut() + 'static) {
    LOOKS.with_borrow_mut(|task| {
        if task.as_ref().is_none_or(JoinHandle::is_finished) {
            *task = Some(crate::task::spawn(let_go(look)));
        }
    });
}

/// Looks once a second until nothing stays down that the other computer has let go. Input that a program blocks is
/// free again at the latest when that program ends, and a locked computer has let go of everything itself.
async fn let_go(mut look: impl FnMut()) {
    while !HELD.with_borrow(Vec::is_empty) {
        tokio::time::sleep(AGAIN).await;
        look();
    }
}

fn try_again() {
    if is_raised() {
        return;
    }
    // What is up already may be pressed by somebody here a moment later: it is left alone.
    HELD.with_borrow_mut(|held| {
        held.retain(|(number, up)| is_down(*number) && !(up.send() && !is_down(*number)));
    });
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;

    use super::*;

    /// As Windows does it (R12). GitHub's machines have one screen, so several are made up here.
    #[test]
    fn each_pixel_of_several_screens_is_hit() {
        let desktop = |x, y, width, height| ScreenRect {
            x,
            y,
            width,
            height,
        };
        let hit =
            |to: i32, start: i32, len: u32| (i64::from(to) * i64::from(len) / 65536) as i32 + start;
        for desktop in [
            desktop(0, 0, 1024, 768),
            // A screen left of the main one and one above it, a tall one, and three with 4K.
            desktop(-1920, -1080, 4480, 2520),
            desktop(-1440, -700, 2520, 2560),
            desktop(-3840, 0, 11520, 2160),
        ] {
            let ScreenRect {
                x,
                y,
                width,
                height,
            } = desktop;
            for step in 0..width.max(height).cast_signed() {
                let at = (
                    x + step % width.cast_signed(),
                    y + step % height.cast_signed(),
                );
                let to = place(at, desktop);
                assert_eq!(
                    (hit(to.0, x, width), hit(to.1, y, height)),
                    at,
                    "{desktop:?}"
                );
            }
        }
    }

    /// Each key of the table, on a US keyboard, against the numbers that Windows has for these places.
    #[test]
    fn each_place_has_the_key_that_is_meant() {
        // SAFETY: the name ends with a zero. The layout is only loaded, no program changes to it.
        let layout = unsafe { LoadKeyboardLayoutW(windows_sys::w!("00000409"), KLF_NOTELLSHELL) };
        let number = |code| {
            let scan = scan_code(code).expect("a place");
            // SAFETY: takes numbers and only answers.
            unsafe { MapVirtualKeyExW(scan.into(), MAPVK_VSC_TO_VK_EX, layout) as u16 }
        };
        let row = |from: u16, keys: &[u16]| {
            for (code, want) in (from..).zip(keys) {
                assert_eq!(number(code), *want, "evdev {code}");
            }
        };
        let text = |from, text: &str| row(from, &text.bytes().map(u16::from).collect::<Vec<_>>());
        row(1, &[VK_ESCAPE]);
        text(2, "1234567890");
        row(12, &[VK_OEM_MINUS, VK_OEM_PLUS, VK_BACK, VK_TAB]);
        text(16, "QWERTYUIOP");
        row(26, &[VK_OEM_4, VK_OEM_6, VK_RETURN, VK_LCONTROL]);
        text(30, "ASDFGHJKL");
        row(39, &[VK_OEM_1, VK_OEM_7, VK_OEM_3, VK_LSHIFT, VK_OEM_5]);
        text(44, "ZXCVBNM");
        row(
            51,
            &[
                VK_OEM_COMMA,
                VK_OEM_PERIOD,
                VK_OEM_2,
                VK_RSHIFT,
                VK_MULTIPLY,
                VK_LMENU,
                VK_SPACE,
                VK_CAPITAL,
            ],
        );
        row(59, &(VK_F1..=VK_F10).collect::<Vec<_>>());
        row(
            71,
            &[
                VK_HOME,
                VK_UP,
                VK_PRIOR,
                VK_SUBTRACT,
                VK_LEFT,
                VK_CLEAR,
                VK_RIGHT,
                VK_ADD,
                VK_END,
                VK_DOWN,
                VK_NEXT,
                VK_INSERT,
                VK_DELETE,
            ],
        );
        row(69, &[VK_NUMLOCK, VK_SCROLL]);
        row(86, &[VK_OEM_102, VK_F11, VK_F12]);
        row(
            96,
            &[VK_RETURN, VK_RCONTROL, VK_DIVIDE, VK_SNAPSHOT, VK_RMENU],
        );
        row(
            102,
            &[
                VK_HOME, VK_UP, VK_PRIOR, VK_LEFT, VK_RIGHT, VK_END, VK_DOWN, VK_NEXT, VK_INSERT,
                VK_DELETE,
            ],
        );
        row(113, &[VK_VOLUME_MUTE, VK_VOLUME_DOWN, VK_VOLUME_UP]);
        row(125, &[VK_LWIN, VK_RWIN, VK_APPS, VK_BROWSER_STOP]);
        row(140, &[VK_LAUNCH_APP2]);
        row(
            155,
            &[
                VK_LAUNCH_MAIL,
                VK_BROWSER_FAVORITES,
                VK_LAUNCH_APP1,
                VK_BROWSER_BACK,
                VK_BROWSER_FORWARD,
            ],
        );
        row(
            163,
            &[
                VK_MEDIA_NEXT_TRACK,
                VK_MEDIA_PLAY_PAUSE,
                VK_MEDIA_PREV_TRACK,
                VK_MEDIA_STOP,
            ],
        );
        row(
            171,
            &[VK_LAUNCH_MEDIA_SELECT, VK_BROWSER_HOME, VK_BROWSER_REFRESH],
        );
        row(183, &(VK_F13..=VK_F24).collect::<Vec<_>>());
        row(217, &[VK_BROWSER_SEARCH]);
    }

    #[test]
    fn refused_steps_are_told_once_a_minute() {
        let start = Instant::now();
        let mut refused = Refused::default();
        let mut at = |seconds| refused.count(start + Duration::from_secs(seconds));
        assert_eq!(
            [at(0), at(1), at(59), at(60), at(61), at(200)],
            [Some(1), None, None, Some(3), None, Some(2)]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn it_looks_once_a_second_until_nothing_is_held() {
        let start = tokio::time::Instant::now();
        let mut looks = Vec::new();
        HELD.with_borrow_mut(|held| held.push((VK_F24, key(VK_F24, 0x76, KEYEVENTF_KEYUP))));
        let look = || {
            looks.push(start.elapsed().as_secs());
            if looks.len() == 3 {
                assert!(forget(VK_F24) && !forget(VK_F24));
            }
        };
        let_go(look).await;
        assert_eq!(looks, [1, 2, 3]);
    }

    #[test]
    fn one_task_looks_however_often_a_key_is_tapped() {
        const NOBODY: u16 = 0xFF;
        let looks = std::rc::Rc::new(std::cell::Cell::new(0));
        let tap = || {
            let looks = looks.clone();
            forget(NOBODY);
            HELD.with_borrow_mut(|held| held.push((NOBODY, key(NOBODY, 0, KEYEVENTF_KEYUP))));
            keep_looking(move || looks.set(looks.get() + 1));
        };
        // The first runtime goes while its task sleeps. The second one needs a task of its own.
        for _ in 0..2 {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .start_paused(true)
                .build()
                .expect("a runtime");
            looks.set(0);
            tokio::task::LocalSet::new().block_on(&runtime, async {
                for _ in 0..150 {
                    tap();
                    tokio::time::sleep(AGAIN / 100).await;
                }
                assert_eq!(looks.get(), 1);
                // It ends when nothing waits any more, and the next tap starts one again.
                forget(NOBODY);
                tokio::time::sleep(AGAIN * 3).await;
                assert_eq!(looks.get(), 2);
                tap();
                tokio::time::sleep(AGAIN * 3 / 2).await;
                assert_eq!(looks.get(), 3);
            });
        }
        forget(NOBODY);
    }

    #[test]
    fn there_is_a_screen_and_the_main_one_starts_at_zero() {
        let screens = screens();
        assert!(screens.iter().any(|s| (s.x, s.y) == (0, 0) && s.width > 0));
    }

    #[test]
    fn unknown_buttons_and_keys_do_nothing() {
        assert!(button(271, false).is_none() && button(277, true).is_none());
        let mut backend = WindowsBackend::default();
        backend.apply(InjectOp::Key {
            code: 0x2ff,
            pressed: true,
        });
        assert_eq!(backend.refused.steps, 0);
    }
}
