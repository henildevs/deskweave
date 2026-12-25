// SPDX-License-Identifier: GPL-3.0-only

//! The thread that hears the mouse and the keyboard here. `windows_watch.rs` needs it while another computer drives this
//! one, `windows_capture.rs` while this one may drive another. All input of the computer can wait for it, so it does
//! nothing else.

use std::cell::RefCell;
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, PoisonError, TryLockError};
use std::thread;
use std::time::Duration;

use log::warn;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT,
    RIDEV_INPUTSINK, RegisterRawInputDevices,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EVENT_SYSTEM_DESKTOPSWITCH,
    EVENT_SYSTEM_FOREGROUND, GetMessageW, HWND_MESSAGE, MSG, PM_NOREMOVE, PeekMessageW,
    PostMessageW, RegisterClassW, SetCursor, WINEVENT_OUTOFCONTEXT, WM_APP, WM_CLOSE, WM_INPUT,
    WM_SETCURSOR, WM_TIMER, WNDCLASSW,
};
use windows_sys::core::{PCWSTR, w};

/// So long the thread rests when it has read all input, because Windows reports the moves of the other computer to it, too.
/// At 500 moves a second the daemon takes 5.2 % of a processor core with it, 8.0 % without, and 5.0 % if nobody listens (x64).
/// A hand here is noticed up to this much later.
const REST: Duration = Duration::from_millis(10);
/// Of all windows of the thread.
pub const CLASS: PCWSTR = w!("deskweaved input");

/// What the thread is there for. All of it is called on the thread, and dropped there.
pub trait Ear {
    fn input(&self, input: &RAWINPUT);
    /// All that waited was read. Whether the thread may rest now.
    fn may_rest(&self) -> bool {
        true
    }
    /// Another program is in front, or another desktop is shown. Also once at the start.
    fn look(&self, window: HWND);
    /// What [`Listener::post`] has sent, or a timer. Any program can send such a message.
    fn posted(&self, _window: HWND, _message: u32, _what: (WPARAM, LPARAM)) {}
    /// Whether the thread may end, if the daemon does not need it any more.
    fn may_end(&self) -> bool {
        true
    }
}

struct Shared {
    /// 0: it does not listen.
    window: AtomicIsize,
    is_off: AtomicBool,
}

/// The daemon's side. The thread ends when this is dropped.
pub struct Listener(Arc<Shared>);

/// Raw input goes to one window of a program. So the next thread waits until the last one has given it back.
static ONLY_ONE: Mutex<()> = Mutex::new(());

/// Whether no thread is there, also none that hangs.
pub fn is_nobody_here() -> bool {
    !matches!(ONLY_ONE.try_lock(), Err(TryLockError::WouldBlock))
}

impl Listener {
    /// `kinds` of devices, as Windows numbers them: 2 is the mouse, 6 the keyboard. Does not wait for the thread. If that
    /// cannot work, `ear` is dropped.
    pub fn open(kinds: &'static [u16], ear: impl Ear + Send + 'static) -> Self {
        let shared = Arc::new(Shared {
            window: AtomicIsize::new(0),
            is_off: AtomicBool::new(false),
        });
        let theirs = Arc::clone(&shared);
        let run = move || run(&theirs, kinds, Rc::new(ear));
        if let Err(e) = thread::Builder::new().name("input".to_owned()).spawn(run) {
            warn!("kvm: no thread for the mouse here: {e}");
        }
        Self(shared)
    }

    #[cfg(test)]
    pub fn without_a_thread() -> Self {
        Self(Arc::new(Shared {
            window: AtomicIsize::new(0),
            is_off: AtomicBool::new(false),
        }))
    }

    pub fn listens(&self) -> bool {
        self.0.window.load(SeqCst) != 0
    }

    /// `false`: nobody will get it.
    pub fn post(&self, message: u32, first: WPARAM, second: LPARAM) -> bool {
        let window = self.0.window.load(SeqCst);
        // SAFETY: only numbers go over. If the window is gone, Windows refuses it.
        window != 0 && unsafe { PostMessageW(window as HWND, message, first, second) } != 0
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.0.is_off.store(true, SeqCst);
        // It only wakes.
        self.post(WM_APP, 0, 0);
    }
}

thread_local! {
    static HERE: RefCell<Option<(HWND, Rc<dyn Ear>)>> = const { RefCell::new(None) };
}

/// On the thread.
pub fn here() -> Option<(HWND, Rc<dyn Ear>)> {
    HERE.with_borrow(Option::clone)
}

fn run(shared: &Shared, kinds: &[u16], ear: Rc<dyn Ear>) {
    let _only_one = ONLY_ONE.lock().unwrap_or_else(PoisonError::into_inner);
    if shared.is_off.load(SeqCst) {
        return;
    }
    // SAFETY: the name ends with a zero. Window and hooks belong to this thread and are gone at the end of it, and the
    // functions that Windows calls have the types that it asks for.
    unsafe {
        let program = GetModuleHandleW(null());
        // The second time it is there already, and Windows refuses it.
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(on_message),
            hInstance: program,
            lpszClassName: CLASS,
            ..WNDCLASSW::default()
        });
        let (parent, no_menu) = (HWND_MESSAGE, null_mut());
        let window = CreateWindowExW(
            0,
            CLASS,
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
        HERE.set(Some((window, Rc::clone(&ear))));
        let hooks = [EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_DESKTOPSWITCH].map(|event| {
            let how = WINEVENT_OUTOFCONTEXT;
            SetWinEventHook(event, event, null_mut(), Some(on_news), 0, 0, how)
        });
        let is_ready = !window.is_null() && hooks.iter().all(|hook| !hook.is_null());
        if is_ready && listen(window, kinds) {
            shared.window.store(window as isize, SeqCst);
            // Of what came before this, nobody told.
            ear.look(window);
            let mut message = MSG::default();
            // It gives 0 for WM_QUIT, which any program can send. Only `is_off` ends this.
            while !(shared.is_off.load(SeqCst) && ear.may_end())
                && GetMessageW(&raw mut message, null_mut(), 0, 0) != -1
            {
                DispatchMessageW(&raw const message);
                if PeekMessageW(&raw mut message, null_mut(), 0, 0, PM_NOREMOVE) == 0
                    && ear.may_rest()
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
    // `ear` goes now, too, and not with the thread itself: it wakes the daemon, and its waker needs what the thread keeps
    // for it.
    HERE.set(None);
}

/// From now on, also while another program is in front.
fn listen(window: HWND, kinds: &[u16]) -> bool {
    let device = |kind: &u16| RAWINPUTDEVICE {
        usUsagePage: 1,
        usUsage: *kind,
        dwFlags: RIDEV_INPUTSINK,
        hwndTarget: window,
    };
    let devices: Vec<_> = kinds.iter().map(device).collect();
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
                && let Some((_, ear)) = here()
            {
                ear.input(&input);
            }
        }
        // Any program can send this one, and Windows would take our window away.
        WM_CLOSE => return 0,
        // Over our own window that hides the pointer there is none.
        WM_SETCURSOR => {
            // SAFETY: without a pointer it only takes the one that is shown away.
            unsafe { SetCursor(null_mut()) };
            return 1;
        }
        WM_TIMER | WM_APP.. => {
            if let Some((window, ear)) = here() {
                ear.posted(window, message, (wparam, lparam));
            }
        }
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
    if let Some((window, ear)) = here() {
        ear.look(window);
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
