// SPDX-License-Identifier: GPL-3.0-only

//! Input from another computer, on Windows: `SendInput` on the thread of the daemon. When it returns, the step is
//! done: the pointer is there and the key is down (measured, plan 19, R12).

use std::cell::RefCell;
use std::mem::size_of;
use std::ptr::null_mut;
use std::rc::Rc;
use std::time::{Duration, Instant};

use log::warn;
use tokio::task::JoinHandle;
use windows_sys::Win32::Foundation::{LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MAPVK_VSC_TO_VK_EX,
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN,
    MOUSEEVENTF_XUP, MOUSEINPUT, MapVirtualKeyExW, SendInput, VK_CANCEL, VK_CONTROL, VK_LBUTTON,
    VK_MBUTTON, VK_PAUSE, VK_RBUTTON, VK_XBUTTON1, VK_XBUTTON2,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetForegroundWindow, GetSystemMetrics, GetWindowThreadProcessId,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_SWAPBUTTON, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    XBUTTON1, XBUTTON2,
};
use windows_sys::core::BOOL;

use super::crossing::{at_outer_edge, landing_point, walk};
use super::lane::ScrollAxis;
use super::receiver::{Edge, InjectOp, ScreenRect};
use super::windows_keys::{KEY_PAUSE, scan_code};
use crate::features::Reason;

/// In the extra information of each event that we send. Input without it comes from somebody here, or from
/// another program.
pub const MARK: usize = 0x4457_4b56;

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

/// The number that Windows has now for the key at this place: it goes by the layout of the program in front.
/// On the number pad it is that of the arrows, also with Num Lock.
fn number_of(scan: u16) -> u16 {
    // SAFETY: they take numbers and only answer. Without a window or a thread it is the layout of our own.
    unsafe {
        let front = GetWindowThreadProcessId(GetForegroundWindow(), null_mut());
        MapVirtualKeyExW(scan.into(), MAPVK_VSC_TO_VK_EX, GetKeyboardLayout(front)) as u16
    }
}

/// While Windows shows another desktop, nothing is down: it lets go of everything itself (R12).
fn is_down(number: u16) -> bool {
    // SAFETY: takes a number and only answers.
    unsafe { GetAsyncKeyState(number.into()) < 0 }
}

/// `number` along a screen, as `SendInput` wants places: 0 to 65535 for the whole desktop. The middle of the pixel,
/// because Windows rounds down (R12: all pixels are hit, at 13 sizes of the screen).
fn share(number: i32, start: i32, len: i32) -> i32 {
    let from_start = i64::from(number) - i64::from(start);
    ((2 * from_start + 1) * 32768 / i64::from(len.max(1))) as i32
}

fn metric(index: i32) -> i32 {
    // SAFETY: takes a number and only answers.
    unsafe { GetSystemMetrics(index) }
}

/// `None` while Windows shows another desktop: it is locked, or asks for permission.
fn pointer() -> Option<(i32, i32)> {
    let mut at = POINT { x: 0, y: 0 };
    // SAFETY: the place is ours to write.
    let known = unsafe { GetCursorPos(&raw mut at) } != 0;
    known.then_some((at.x, at.y))
}

/// The screens now, in real pixels: the programs say in their manifest that they know the scale of each. Asked anew
/// each time, so that a screen that was moved or unplugged needs no handling.
fn screens() -> Vec<ScreenRect> {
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

#[derive(Default)]
pub struct WindowsBackend {
    /// Where the pointer is inside of its pixel.
    part: (f64, f64),
    /// Parts of the wheel's units that are not sent yet: down, right.
    units: [f64; 2],
    /// What stayed down although we let it go: its number, and the release. The task goes on with them, also if this
    /// backend is closed.
    held: Rc<RefCell<Vec<(u16, Event)>>>,
    letting_go: Option<JoinHandle<()>>,
    refused: u32,
    told: Option<Instant>,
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
        };
        if !done {
            self.count_refused();
        }
    }

    /// Windows would apply its acceleration to steps, and the other computer has done that already. So each step
    /// goes in as a place.
    fn motion(&mut self, dx: f64, dy: f64) -> bool {
        let Some((x, y)) = pointer() else {
            return false;
        };
        let from = (f64::from(x) + self.part.0, f64::from(y) + self.part.1);
        let to = walk(&screens(), from, (from.0 + dx, from.1 + dy));
        let pixel = (to.0.floor(), to.1.floor());
        self.part = (to.0 - pixel.0, to.1 - pixel.1);
        let pixel = (pixel.0 as i32, pixel.1 as i32);
        pixel == (x, y) || self.put(pixel)
    }

    fn put(&self, (x, y): (i32, i32)) -> bool {
        let across = |number, start, len| share(number, metric(start), metric(len));
        Event::Mouse {
            flags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            at: (
                across(x, SM_XVIRTUALSCREEN, SM_CXVIRTUALSCREEN),
                across(y, SM_YVIRTUALSCREEN, SM_CYVIRTUALSCREEN),
            ),
            data: 0,
        }
        .send()
    }

    fn press_button(&mut self, code: u16, pressed: bool) -> bool {
        let Some((number, down, up)) = button(code, metric(SM_SWAPBUTTON) != 0) else {
            return true;
        };
        if pressed {
            return self.press(number, down);
        }
        let sent = up.send();
        // If the user has changed the setting since the press, Windows may take the first release for the other button.
        // The next one is right (R12).
        if is_down(number) {
            up.send();
        }
        self.look_after(number, up) && sent
    }

    fn press_key(&mut self, code: u16, pressed: bool) -> bool {
        if code == KEY_PAUSE {
            return !pressed || self.pause();
        }
        let Some(scan) = scan_code(code) else {
            return true;
        };
        let later = if scan > 0xFF {
            KEYEVENTF_EXTENDEDKEY
        } else {
            0
        };
        let key = |up| Event::Key {
            number: 0,
            scan: scan & 0xFF,
            flags: KEYEVENTF_SCANCODE | later | up,
        };
        let number = number_of(scan);
        if pressed {
            self.press(number, key(0))
        } else {
            self.release(number, key(KEYEVENTF_KEYUP))
        }
    }

    /// Its place is a chain of codes that `SendInput` has no form for, so it goes in by its number. The real key
    /// says that it is up at once, and with Ctrl it is another one: Break.
    fn pause(&mut self) -> bool {
        let (number, scan, later) = if is_down(VK_CONTROL) {
            (VK_CANCEL, 0x46, KEYEVENTF_EXTENDEDKEY)
        } else {
            (VK_PAUSE, 0x45, 0)
        };
        let key = |up| Event::Key {
            number,
            scan,
            flags: later | up,
        };
        self.press(number, key(0)) && self.release(number, key(KEYEVENTF_KEYUP))
    }

    fn press(&mut self, number: u16, down: Event) -> bool {
        self.held.borrow_mut().retain(|held| held.0 != number);
        down.send()
    }

    fn release(&mut self, number: u16, up: Event) -> bool {
        let sent = up.send();
        self.look_after(number, up) && sent
    }

    /// Whether the release had an effect. If not, it is tried again until it has.
    fn look_after(&mut self, number: u16, up: Event) -> bool {
        if !is_down(number) {
            return true;
        }
        self.held.borrow_mut().push((number, up));
        if self.letting_go.as_ref().is_none_or(JoinHandle::is_finished) {
            let held = Rc::clone(&self.held);
            self.letting_go = Some(tokio::task::spawn_local(let_go(held)));
        }
        false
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

    fn count_refused(&mut self) {
        self.refused += 1;
        if self.told.is_none_or(|at| at.elapsed() >= TELL_EVERY) {
            let steps = std::mem::take(&mut self.refused);
            warn!("kvm: Windows did not take {steps} steps of input");
            self.told = Some(Instant::now());
        }
    }

    /// Waits until everything is let go. The caller has a limit; after it the task goes on alone.
    pub async fn shutdown(self) {
        if let Some(task) = self.letting_go {
            let _ = task.await;
        }
    }
}

/// Tries once a second until nothing stays down that the other computer has let go. Input that a program blocks is
/// free again at the latest when that program ends, and a locked computer has let go of everything itself.
async fn let_go(held: Rc<RefCell<Vec<(u16, Event)>>>) {
    while !held.borrow().is_empty() {
        tokio::time::sleep(AGAIN).await;
        // What is up already may be pressed by somebody here a moment later: it is left alone.
        held.borrow_mut()
            .retain(|(number, up)| is_down(*number) && !(up.send() && !is_down(*number)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As Windows does it (R12). GitHub's machines have one screen, so several are made up here.
    #[test]
    fn each_pixel_of_a_large_desktop_is_hit() {
        // One screen; one left of the main one and one above it; three with 4K.
        for (start, len) in [(0, 1024), (-1920, 4480), (-1440, 2520), (-3840, 11520)] {
            for number in start..start + len {
                let pixel = i64::from(share(number, start, len)) * i64::from(len) / 65536;
                assert_eq!(pixel as i32 + start, number, "{start} {len}");
            }
        }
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
        assert_eq!(backend.refused, 0);
    }
}
