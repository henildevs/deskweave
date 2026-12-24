// SPDX-License-Identifier: GPL-3.0-only

//! Who is at this computer comes first. While another one drives it, a thread hears the mouse and the keyboard here, and
//! when another program comes to the front or the desktop changes. It only listens, so it holds nothing up. While nobody
//! drives, nothing of this is there.

use std::cell::{Cell, RefCell};
use std::io::Error;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use deskweave_core::pipe;
use log::warn;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::time::{Instant, timeout_at};
use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, MOUSE_MOVE_ABSOLUTE, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
    RAWKEYBOARD, RAWMOUSE, RID_INPUT, RIDEV_INPUTSINK, RIM_TYPEKEYBOARD, RIM_TYPEMOUSE,
    RegisterRawInputDevices,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EVENT_SYSTEM_DESKTOPSWITCH,
    EVENT_SYSTEM_FOREGROUND, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId,
    HWND_MESSAGE, MSG, PM_NOREMOVE, PeekMessageW, PostMessageW, RI_KEY_BREAK, RI_KEY_E0,
    RegisterClassW, SM_REMOTESESSION, WINEVENT_OUTOFCONTEXT, WM_APP, WM_CLOSE, WM_INPUT, WNDCLASSW,
};
use windows_sys::core::w;

use super::capture::Captured;
use super::lane::EventKind;
use super::windows::{MARK, metric, pointer};
use super::windows_keys::scan_code;
use crate::features::Reason;

/// The daemon waits so long until the thread listens. Nobody is driven who cannot take the mouse back.
const START_WAIT: Duration = Duration::from_secs(2);
/// So long the thread rests when it has read all input, because Windows reports the moves of the other computer to it, too.
/// At 500 moves a second the daemon takes 5.2 % of a processor core with it, 8.0 % without, and 5.0 % if nobody listens (x64).
/// A hand here is noticed up to this much later.
const REST: Duration = Duration::from_millis(10);
/// Mouse and keyboard, as Windows numbers the kinds of devices.
const KINDS: [u16; 2] = [2, 6];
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

struct Shared {
    /// 0: it does not listen.
    window: AtomicIsize,
    is_off: AtomicBool,
}

/// The daemon's side. The thread ends when this is dropped.
pub struct Watch {
    shared: Arc<Shared>,
    news: UnboundedReceiver<Captured>,
    /// Until then it has to listen. `None`: it does.
    until: Option<Instant>,
}

impl Watch {
    /// Does not wait for the thread. If that cannot work, [`Self::next`] says so.
    pub fn open() -> Self {
        let (tell, news) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared {
            window: AtomicIsize::new(0),
            is_off: AtomicBool::new(false),
        });
        let theirs = Arc::clone(&shared);
        let run = move || run(&theirs, tell);
        if let Err(e) = thread::Builder::new().name("input".to_owned()).spawn(run) {
            warn!("kvm: no thread for the mouse here: {e}");
        }
        Self {
            shared,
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
                Err(_) if self.shared.window.load(SeqCst) == 0 => return is_lost(),
                Err(_) => self.until = None,
            }
        }
        self.news.recv().await.unwrap_or_else(is_lost)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.shared.is_off.store(true, SeqCst);
        let window = self.shared.window.load(SeqCst);
        if window != 0 {
            // SAFETY: only numbers go over. If the window is gone, Windows refuses it.
            unsafe { PostMessageW(window as HWND, WM_APP, 0, 0) };
        }
    }
}

/// What the thread knows.
struct Here {
    tell: UnboundedSender<Captured>,
    /// The last place that a mouse told, if it tells places.
    place: Cell<Option<(i32, i32)>>,
}

thread_local! {
    static HERE: RefCell<Option<Rc<Here>>> = const { RefCell::new(None) };
}

fn run(shared: &Shared, tell: UnboundedSender<Captured>) {
    // Raw input goes to one window of a program. So the next thread waits until the last one has given it back.
    static ONLY_ONE: Mutex<()> = Mutex::new(());
    let _only_one = ONLY_ONE.lock().unwrap_or_else(PoisonError::into_inner);
    if shared.is_off.load(SeqCst) {
        return;
    }
    let class = w!("deskweaved input");
    // SAFETY: the name ends with a zero. Window and hooks belong to this thread and are gone at the end of it, and the
    // functions that Windows calls have the types that it asks for.
    unsafe {
        let program = GetModuleHandleW(null());
        // The second time it is there already, and Windows refuses it.
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(on_message),
            hInstance: program,
            lpszClassName: class,
            ..WNDCLASSW::default()
        });
        let (parent, no_menu) = (HWND_MESSAGE, null_mut());
        let window = CreateWindowExW(
            0,
            class,
            null(),
            0,
            0,
            0,
            0,
            0,
            parent,
            no_menu,
            program,
            null(),
        );
        let place = Cell::new(None);
        HERE.set(Some(Rc::new(Here { tell, place })));
        let hooks = [EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_DESKTOPSWITCH].map(|event| {
            let how = WINEVENT_OUTOFCONTEXT;
            SetWinEventHook(event, event, null_mut(), Some(on_news), 0, 0, how)
        });
        let is_ready = !window.is_null() && hooks.iter().all(|hook| !hook.is_null());
        if is_ready && listen(window) {
            shared.window.store(window as isize, SeqCst);
            // Of what came before this, nobody told.
            look();
            let mut message = MSG::default();
            // It gives 0 for WM_QUIT, which any program can send. Only `is_off` ends this.
            while !shared.is_off.load(SeqCst)
                && GetMessageW(&raw mut message, null_mut(), 0, 0) != -1
            {
                DispatchMessageW(&raw const message);
                if message.message == WM_INPUT
                    && PeekMessageW(&raw mut message, null_mut(), 0, 0, PM_NOREMOVE) == 0
                {
                    thread::sleep(REST);
                }
            }
            shared.window.store(0, SeqCst);
        }
        for hook in hooks {
            UnhookWinEvent(hook);
        }
        // Raw input ends with its window.
        DestroyWindow(window);
    }
    // Not with the thread itself: this wakes the daemon, and its waker needs what the thread keeps for it.
    HERE.set(None);
}

/// From now on, also while another program is in front.
fn listen(window: HWND) -> bool {
    let devices = KINDS.map(|kind| RAWINPUTDEVICE {
        usUsagePage: 1,
        usUsage: kind,
        dwFlags: RIDEV_INPUTSINK,
        hwndTarget: window,
    });
    let size = size_of::<RAWINPUTDEVICE>() as u32;
    // SAFETY: the list has the length and the size that are named, and Windows copies it.
    unsafe { RegisterRawInputDevices(devices.as_ptr(), devices.len() as u32, size) != 0 }
}

unsafe extern "system" fn on_message(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_INPUT => {
            if let Some(input) = read(lparam as HRAWINPUT)
                && let Some(here) = HERE.with_borrow(Option::clone)
                && let Some(captured) = here.by_hand(&input)
            {
                here.tell(captured);
            }
        }
        // Any program can send this one, and Windows would take our window away.
        WM_CLOSE => return 0,
        _ => {}
    }
    // SAFETY: these are the arguments that Windows gave us. It also clears up after `WM_INPUT` there.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

/// Another program is in front, or another desktop is shown.
unsafe extern "system" fn on_news(
    _: HWINEVENTHOOK,
    _: u32,
    _: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    look();
}

fn look() {
    if let Some(here) = HERE.with_borrow(Option::clone)
        && let Some(reason) = hindrance()
    {
        here.tell(Captured::Hindered(reason));
    }
}

fn read(input: HRAWINPUT) -> Option<RAWINPUT> {
    let mut data = RAWINPUT::default();
    let mut size = size_of::<RAWINPUT>() as u32;
    let header = size_of::<RAWINPUTHEADER>() as u32;
    // SAFETY: `data` has the size that is named. What Windows cannot find or fit in there, it refuses.
    let got = unsafe {
        GetRawInputData(
            input,
            RID_INPUT,
            (&raw mut data).cast(),
            &raw mut size,
            header,
        )
    };
    (got != u32::MAX).then_some(data)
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
    use windows_sys::Win32::UI::Input::GetRegisteredRawInputDevices;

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
        assert_eq!(count(), 0);
        let mut watch = Watch::open();
        for _ in 0..50 {
            drop(watch);
            watch = Watch::open();
        }
        while watch.shared.window.load(SeqCst) == 0 {
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(count(), 2);
        drop(watch);
        wait_for(0);
    }

    /// A thread that never listens, or ends, does not leave the computer to the other one.
    #[tokio::test(start_paused = true)]
    async fn without_the_thread_nobody_is_driven() {
        for ends in [false, true] {
            let (tell, news) = mpsc::unbounded_channel();
            let mut watch = Watch {
                shared: Arc::new(Shared {
                    window: AtomicIsize::new(0),
                    is_off: AtomicBool::new(false),
                }),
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
