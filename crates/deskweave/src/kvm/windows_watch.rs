// SPDX-License-Identifier: GPL-3.0-only

//! Who is at this computer comes first. While another one drives it, a thread hears the mouse and the keyboard here, and
//! when another program comes to the front or the desktop changes. It only listens, so it holds nothing up. While nobody
//! drives, nothing of this is there.

use std::cell::Cell;
use std::io::Error;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::time::Duration;

use deskweave_core::pipe;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::time::{Instant, timeout_at};
use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, HWND};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Input::{
    MOUSE_MOVE_ABSOLUTE, RAWINPUT, RAWKEYBOARD, RAWMOUSE, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, RI_KEY_BREAK, RI_KEY_E0, SM_REMOTESESSION,
};

use super::capture::Captured;
use super::lane::EventKind;
use super::windows::{MARK, metric, pointer};
use super::windows_input::{Ear, Listener};
use super::windows_keys::scan_code;
use crate::features::Reason;

/// The daemon waits so long until the thread listens. Nobody is driven who cannot take the mouse back.
const START_WAIT: Duration = Duration::from_secs(2);
/// Escape and what is held with it: only these keys mean something while another computer drives, see
/// [`super::keys`]. No other key gets further than this file.
const OURS: [u16; 9] = [1, 29, 97, 56, 100, 125, 126, 42, 54];
/// Some mice tell places, 0 to 65535 for the whole screen, such as those of virtual machines. So many are about a pixel.
const PER_PIXEL: f64 = 32.0;

/// Why nobody can drive this computer at the moment.
pub fn hindrance() -> Option<Reason> {
    let (why, text) = if metric(SM_REMOTESESSION) != 0 {
        ("remote", "somebody uses it from far away")
    } else if pointer().is_none() {
        ("locked", "it is locked, or asks for permission")
    } else if is_raised() {
        ("raised", "a program with more rights is in front")
    } else {
        return None;
    };
    Some(Reason::new(why, text))
}

/// Whether the program in front has more rights than this one. Then nothing that we send has an effect, wherever the
/// pointer is, and Windows does not say so (plan 19, R12).
pub fn is_raised() -> bool {
    let mut id = 0;
    // SAFETY: the number is ours to write. A process that is opened belongs to nobody else, and closes itself.
    let process = unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), &raw mut id);
        // There is none for a moment when one program follows another.
        if id == 0 {
            return false;
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
        if process.is_null() {
            return is_denied(&Error::last_os_error());
        }
        OwnedHandle::from_raw_handle(process)
    };
    // SAFETY: takes nothing.
    let own = pipe::level(unsafe { GetCurrentProcess() });
    match (pipe::level(process.as_raw_handle()), own) {
        (Ok(theirs), Ok(own)) => theirs > own,
        (Err(e), _) => is_denied(&e),
        _ => false,
    }
}

/// So it is for a program that another user, an administrator, was asked for. One that has just ended gives another error.
fn is_denied(e: &Error) -> bool {
    e.raw_os_error() == Some(ERROR_ACCESS_DENIED.cast_signed())
}

/// The daemon's side. The thread ends when this is dropped.
pub struct Watch {
    listener: Listener,
    news: UnboundedReceiver<Captured>,
    /// Until then it has to listen. `None`: it does.
    until: Option<Instant>,
}

impl Watch {
    /// Does not wait for the thread. If that cannot work, [`Self::next`] says so.
    pub fn open() -> Self {
        let (tell, news) = mpsc::unbounded_channel();
        let here = Here {
            tell,
            place: Cell::new(None),
        };
        // Mouse and keyboard.
        Self {
            listener: Listener::open(&[2, 6], here),
            news,
            until: Some(Instant::now() + START_WAIT),
        }
    }

    /// What somebody here does, or why this computer cannot be driven any more. Dropping the future loses nothing.
    pub async fn next(&mut self) -> Captured {
        let is_lost = || Captured::Hindered("Windows does not tell of the mouse here".into());
        if let Some(until) = self.until {
            match timeout_at(until, self.news.recv()).await {
                Ok(news) => return news.unwrap_or_else(is_lost),
                Err(_) if !self.listener.listens() => return is_lost(),
                Err(_) => self.until = None,
            }
        }
        self.news.recv().await.unwrap_or_else(is_lost)
    }
}

/// What the thread knows.
struct Here {
    tell: UnboundedSender<Captured>,
    /// The last place that a mouse told, if it tells places.
    place: Cell<Option<(i32, i32)>>,
}

impl Ear for Here {
    fn input(&self, input: &RAWINPUT) {
        if let Some(captured) = self.by_hand(input) {
            self.tell(captured);
        }
    }

    fn look(&self, _: HWND) {
        if let Some(reason) = hindrance() {
            self.tell(Captured::Hindered(reason));
        }
    }
}

impl Here {
    fn tell(&self, captured: Captured) {
        // Without the daemon this thread ends soon, too.
        let _ = self.tell.send(captured);
    }

    /// `None`: it is our own, or it says nothing.
    fn by_hand(&self, input: &RAWINPUT) -> Option<Captured> {
        // SAFETY: the kind says which of them is filled in.
        unsafe {
            match input.header.dwType {
                RIM_TYPEMOUSE => self.mouse(&input.data.mouse),
                RIM_TYPEKEYBOARD => key(&input.data.keyboard),
                _ => None,
            }
        }
    }

    fn mouse(&self, mouse: &RAWMOUSE) -> Option<Captured> {
        if mouse.ulExtraInformation as usize == MARK {
            return None;
        }
        // SAFETY: both forms of it are plain numbers.
        if unsafe { mouse.Anonymous.Anonymous.usButtonFlags } != 0 {
            // A button or the wheel: which one does not matter.
            let (code, pressed) = (272, true);
            return Some(Captured::Event(EventKind::Button { code, pressed }));
        }
        let at = (mouse.lLastX, mouse.lLastY);
        let (dx, dy) = if mouse.usFlags & MOUSE_MOVE_ABSOLUTE == 0 {
            (f64::from(at.0), f64::from(at.1))
        } else {
            let last = self.place.replace(Some(at)).unwrap_or(at);
            let pixels = |to: i32, from: i32| (f64::from(to) - f64::from(from)) / PER_PIXEL;
            (pixels(at.0, last.0), pixels(at.1, last.1))
        };
        ((dx, dy) != (0.0, 0.0)).then_some(Captured::Motion { dx, dy })
    }
}

fn key(key: &RAWKEYBOARD) -> Option<Captured> {
    if key.ExtraInformation as usize == MARK {
        return None;
    }
    let has = |flag| u32::from(key.Flags) & flag != 0;
    let place = key.MakeCode | if has(RI_KEY_E0) { 0xE000 } else { 0 };
    let code = OURS
        .into_iter()
        .find(|code| scan_code(*code) == Some(place))?;
    let pressed = !has(RI_KEY_BREAK);
    Some(Captured::Event(EventKind::Key { code, pressed }))
}

#[cfg(test)]
mod tests {
    use std::ptr::null_mut;
    use std::thread;

    use windows_sys::Win32::UI::Input::{GetRegisteredRawInputDevices, RAWINPUTDEVICE};

    use super::super::capture;
    use super::super::receiver::Edge;
    use super::super::windows_capture::WindowsCapture;
    use super::*;

    fn here() -> Here {
        Here {
            tell: mpsc::unbounded_channel().0,
            place: Cell::new(None),
        }
    }

    #[test]
    fn only_a_hand_counts_and_not_what_we_send() {
        let here = here();
        let mouse = |flags, x, y, extra| RAWMOUSE {
            usFlags: flags,
            lLastX: x,
            lLastY: y,
            ulExtraInformation: extra,
            ..RAWMOUSE::default()
        };
        let ours = MARK as u32;
        let motion = |dx, dy| Some(Captured::Motion { dx, dy });
        assert_eq!(here.mouse(&mouse(0, 3, -4, 0)), motion(3.0, -4.0));
        assert_eq!(here.mouse(&mouse(0, 3, -4, ours)), None);
        assert_eq!(here.mouse(&mouse(0, 0, 0, 0)), None);
        // Places: the first says nothing, and ours do not count as the last one.
        let absolute = MOUSE_MOVE_ABSOLUTE;
        assert_eq!(here.mouse(&mouse(absolute, 30_000, 500, 0)), None);
        assert_eq!(here.mouse(&mouse(absolute, 0, 0, ours)), None);
        assert_eq!(
            here.mouse(&mouse(absolute, 30_064, 436, 0)),
            motion(2.0, -2.0)
        );
        assert_eq!(here.mouse(&mouse(absolute, 30_064, 436, 0)), None);
        let mut click = mouse(0, 0, 0, 0);
        click.Anonymous.Anonymous.usButtonFlags = 1;
        let button = EventKind::Button {
            code: 272,
            pressed: true,
        };
        assert_eq!(here.mouse(&click), Some(Captured::Event(button)));
        click.ulExtraInformation = ours;
        assert_eq!(here.mouse(&click), None);
    }

    #[test]
    fn only_the_emergency_keys_leave_the_thread() {
        let typed = |place, flags: u32, extra| {
            key(&RAWKEYBOARD {
                MakeCode: place,
                Flags: flags as u16,
                ExtraInformation: extra,
                ..RAWKEYBOARD::default()
            })
        };
        let event = |code, pressed| Some(Captured::Event(EventKind::Key { code, pressed }));
        assert_eq!(typed(0x1D, 0, 0), event(29, true));
        assert_eq!(typed(0x1D, RI_KEY_E0 | RI_KEY_BREAK, 0), event(97, false));
        assert_eq!(typed(0x5B, RI_KEY_E0, 0), event(125, true));
        assert_eq!(typed(1, 0, 0), event(1, true));
        assert_eq!(typed(1, 0, MARK as u32), None);
        assert_eq!(typed(0x1E, 0, 0), None, "a letter");
        assert_eq!(typed(0x5B, 0, 0), None, "F16 of an old keyboard");
    }

    /// Raw input goes to one window of the program, so a thread that ends must not take it from the next one.
    #[test]
    fn it_listens_only_while_somebody_drives() {
        let count = || {
            let (mut count, size) = (0, size_of::<RAWINPUTDEVICE>() as u32);
            // SAFETY: without a list it only counts.
            unsafe { GetRegisteredRawInputDevices(null_mut(), &raw mut count, size) };
            count
        };
        let wait_for = |want| {
            let since = std::time::Instant::now();
            while count() != want {
                assert!(since.elapsed() < START_WAIT, "{} and not {want}", count());
                thread::sleep(Duration::from_millis(1));
            }
        };
        assert!(crate::windows_library::has_all(&["user32.dll"], &[]));
        // The thread of the test before may still be ending.
        wait_for(0);
        let mut watch = Watch::open();
        for _ in 0..50 {
            drop(watch);
            watch = Watch::open();
        }
        while !watch.listener.listens() {
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(count(), 2);
        drop(watch);
        wait_for(0);
        // Who may drive hears the mouse here, and no key.
        let mut capture = WindowsCapture::open().expect("user32");
        capture.watch(&capture::Watch {
            open: vec![Edge::Right],
            ..capture::Watch::default()
        });
        wait_for(1);
        thread::sleep(Duration::from_millis(50));
        assert_eq!(count(), 1);
        drop(capture);
        wait_for(0);
    }

    /// A thread that never listens, or ends, does not leave the computer to the other one.
    #[tokio::test(start_paused = true)]
    async fn without_the_thread_nobody_is_driven() {
        for ends in [false, true] {
            let (tell, news) = mpsc::unbounded_channel();
            let mut watch = Watch {
                listener: Listener::without_a_thread(),
                news,
                until: Some(Instant::now() + START_WAIT),
            };
            let _tell = (!ends).then_some(tell);
            let (start, next) = (Instant::now(), watch.next().await);
            assert!(matches!(next, Captured::Hindered(reason) if reason.why.is_none()));
            assert_eq!(start.elapsed() < START_WAIT, ends);
        }
    }
}
