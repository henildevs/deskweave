// SPDX-License-Identifier: GPL-3.0-only

//! Hears what Windows tells about the session and the displays, in a thread of its own: it needs a window
//! (which nobody sees) and a loop for its messages.

use std::cell::OnceCell;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::channel;
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{POWERBROADCAST_SETTING, RegisterPowerSettingNotification};
use windows::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification,
};
use windows::Win32::System::SystemServices::GUID_SESSION_DISPLAY_STATUS;
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentThreadId, INFINITE, SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DEVICE_NOTIFY_WINDOW_HANDLE, DefWindowProcW, DispatchMessageW,
    EVENT_SYSTEM_DESKTOPSWITCH, GetMessageW, MSG, PBT_APMSUSPEND, PBT_POWERSETTINGCHANGE,
    PostThreadMessageW, RegisterClassW, WINDOW_EX_STYLE, WINEVENT_OUTOFCONTEXT, WM_DESTROY,
    WM_DISPLAYCHANGE, WM_DWMCOMPOSITIONCHANGED, WM_ENDSESSION, WM_POWERBROADCAST, WM_QUIT,
    WM_WTSSESSION_CHANGE, WNDCLASSW, WS_POPUP, WTS_SESSION_UNLOCK,
};
use windows::core::{Error, Result as Answer, w};

/// What came, for the thread that takes the pictures.
pub struct Signal {
    event: OwnedHandle,
    is_over: AtomicBool,
    /// Told at once, whatever the thread that takes the pictures is doing then.
    ended: Box<dyn Fn() + Send + Sync>,
    was_lost: AtomicBool,
    is_new_layout: AtomicBool,
    is_dark: AtomicBool,
    was_dark: AtomicBool,
    was_rung: AtomicBool,
}

impl Signal {
    fn new(ended: Box<dyn Fn() + Send + Sync>) -> Answer<Self> {
        // SAFETY: the new event belongs to nobody else.
        let event = unsafe {
            let event = CreateEventW(None, false, false, None)?;
            OwnedHandle::from_raw_handle(event.0)
        };
        Ok(Self {
            event,
            is_over: AtomicBool::new(false),
            ended,
            was_lost: AtomicBool::new(false),
            is_new_layout: AtomicBool::new(false),
            is_dark: AtomicBool::new(false),
            was_dark: AtomicBool::new(false),
            was_rung: AtomicBool::new(false),
        })
    }

    /// Set by everything that is new. Good as long as `self`.
    pub fn event(&self) -> HANDLE {
        HANDLE(self.event.as_raw_handle())
    }

    pub fn wake(&self) {
        // SAFETY: the event is there as long as `self`.
        let _ = unsafe { SetEvent(self.event()) };
    }

    pub fn wait(&self, limit: Option<Duration>) {
        let limit = limit.map_or(INFINITE, |limit| {
            limit
                .as_millis()
                .saturating_add(1)
                .min((INFINITE - 1).into()) as u32
        });
        // SAFETY: as in `wake`.
        unsafe { WaitForSingleObject(self.event(), limit) };
    }

    /// The session was locked, changed or ended. That stays.
    pub fn is_over(&self) -> bool {
        self.is_over.load(SeqCst)
    }

    fn end(&self) {
        if !self.is_over.swap(true, SeqCst) {
            (self.ended)();
        }
        self.wake();
    }

    /// This capture gets no picture any more: its display is gone, or what draws the desktop began anew.
    pub fn lost(&self) {
        self.set(&self.was_lost);
    }

    pub fn was_lost(&self) -> bool {
        self.was_lost.swap(false, SeqCst)
    }

    pub fn is_new_layout(&self) -> bool {
        self.is_new_layout.swap(false, SeqCst)
    }

    pub fn is_dark(&self) -> bool {
        self.is_dark.load(SeqCst)
    }

    /// Now, or at some time since the last question.
    pub fn was_dark(&self) -> bool {
        self.was_dark.swap(self.is_dark(), SeqCst)
    }

    /// Somebody wants something from the thread that takes the pictures.
    pub fn ring(&self) {
        self.set(&self.was_rung);
    }

    pub fn was_rung(&self) -> bool {
        self.was_rung.swap(false, SeqCst)
    }

    pub(super) fn dark(&self, is_dark: bool) {
        self.is_dark.store(is_dark, SeqCst);
        self.was_dark.fetch_or(is_dark, SeqCst);
    }

    fn set(&self, what: &AtomicBool) {
        what.store(true, SeqCst);
        self.wake();
    }
}

thread_local! {
    /// Windows calls the two functions below in the thread that listens, and nowhere else.
    static SIGNAL: OnceCell<Arc<Signal>> = const { OnceCell::new() };
}

pub struct Watch {
    signal: Arc<Signal>,
    number: u32,
    thread: Option<JoinHandle<()>>,
}

impl Watch {
    /// When this is back, it listens. `ended` is called in another thread when the session is locked, changed or ended.
    pub fn new(ended: Box<dyn Fn() + Send + Sync>) -> Answer<Self> {
        let signal = Arc::new(Signal::new(ended)?);
        let ours = signal.clone();
        let (tell, told) = channel::<Answer<u32>>();
        let thread = std::thread::spawn(move || {
            SIGNAL.with(|signal| signal.set(ours)).ok();
            // SAFETY: the window belongs to this thread, and goes with it.
            unsafe {
                let window = match listen() {
                    Ok(window) => window,
                    Err(e) => return drop(tell.send(Err(e))),
                };
                let _ = tell.send(Ok(GetCurrentThreadId()));
                let mut message = MSG::default();
                // 0 is the end, below it is an error.
                while GetMessageW(&raw mut message, None, 0, 0).0 > 0 {
                    DispatchMessageW(&raw const message);
                }
                let _ = WTSUnRegisterSessionNotification(window);
                // Nobody listens any more. If it was not us who ended it, a lock would not be heard.
                self::tell(Signal::end);
            }
        });
        let number = told.recv().unwrap_or_else(|_| Err(Error::empty()))?;
        Ok(Self {
            signal,
            number,
            thread: Some(thread),
        })
    }

    pub fn signal(&self) -> &Arc<Signal> {
        &self.signal
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // From here on there is nobody to be told.
        self.signal.is_over.store(true, SeqCst);
        // SAFETY: the thread has a queue, as it has a window.
        let _ = unsafe { PostThreadMessageW(self.number, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// # Safety
/// Only in a thread that then fetches its messages.
unsafe fn listen() -> Answer<HWND> {
    // SAFETY: the class and the window have the function below, which is there as long as the program.
    unsafe {
        let ours = GetModuleHandleW(None)?.into();
        let name = w!("deskweave-screen");
        // The second time the class is there already.
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(hear),
            hInstance: ours,
            lpszClassName: name,
            ..Default::default()
        });
        // One that only gets messages (`HWND_MESSAGE`) would not hear of the displays and of sleep.
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            name,
            None,
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(ours),
            None,
        )?;
        WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION)?;
        let place = HANDLE(window.0);
        // Of this session: with Remote Desktop the display of the computer itself can be dark. It answers at once how it is now.
        // Not knowing it changes nothing but a sentence.
        let screen = &GUID_SESSION_DISPLAY_STATUS;
        let _ = RegisterPowerSettingNotification(place, screen, DEVICE_NOTIFY_WINDOW_HANDLE);
        let what = EVENT_SYSTEM_DESKTOPSWITCH;
        let hook = SetWinEventHook(
            what,
            what,
            None,
            Some(switched),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        );
        if hook.is_invalid() {
            return Err(Error::from_thread());
        }
        Ok(window)
    }
}

fn tell(what: impl Fn(&Signal)) {
    SIGNAL.with(|signal| signal.get().map(|signal| what(signal)));
}

extern "system" fn hear(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let word = w.0 as u32;
    match message {
        // Locked, another person, Remote Desktop, logged out. After each of them somebody else can sit there.
        WM_WTSSESSION_CHANGE if word != WTS_SESSION_UNLOCK => tell(Signal::end),
        WM_ENDSESSION if word != 0 => tell(Signal::end),
        // Any program of this person can close our window, and then we hear nothing any more.
        WM_DESTROY => tell(Signal::end),
        WM_POWERBROADCAST if word == PBT_APMSUSPEND => tell(Signal::end),
        WM_POWERBROADCAST if word == PBT_POWERSETTINGCHANGE => {
            // SAFETY: Windows puts it there for this message.
            let new = unsafe { &*(l.0 as *const POWERBROADCAST_SETTING) };
            if new.PowerSetting == GUID_SESSION_DISPLAY_STATUS {
                // 0 is off, 1 on and 2 less bright.
                tell(|s| {
                    s.dark(new.Data[0] == 0);
                    s.wake();
                });
            }
        }
        WM_DISPLAYCHANGE => tell(|s| s.set(&s.is_new_layout)),
        // The program of Windows that draws the desktop began anew. The old capture says nothing, and gets no picture any more.
        WM_DWMCOMPOSITIONCHANGED => tell(Signal::lost),
        _ => {}
    }
    // SAFETY: what came goes on as it is.
    unsafe { DefWindowProcW(window, message, w, l) }
}

/// Another desktop came in front. When it began ours was, so now it is not.
extern "system" fn switched(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    tell(Signal::end);
}

#[cfg(test)]
mod tests {
    use windows::Win32::UI::WindowsAndMessaging::{
        WTS_CONSOLE_DISCONNECT, WTS_REMOTE_CONNECT, WTS_REMOTE_DISCONNECT, WTS_SESSION_LOCK,
        WTS_SESSION_LOGOFF,
    };

    use super::*;

    /// Each kind of message by itself: a real lock sends several at once.
    #[test]
    fn each_way_to_leave_ends_it() {
        for (message, word, ends) in [
            (WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK, true),
            (WM_WTSSESSION_CHANGE, WTS_SESSION_LOGOFF, true),
            (WM_WTSSESSION_CHANGE, WTS_CONSOLE_DISCONNECT, true),
            (WM_WTSSESSION_CHANGE, WTS_REMOTE_CONNECT, true),
            (WM_WTSSESSION_CHANGE, WTS_REMOTE_DISCONNECT, true),
            (WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK, false),
            (WM_POWERBROADCAST, PBT_APMSUSPEND, true),
            (WM_ENDSESSION, 1, true),
            (WM_ENDSESSION, 0, false),
            (WM_DESTROY, 0, true),
            (WM_DISPLAYCHANGE, 32, false),
            (WM_DWMCOMPOSITIONCHANGED, 0, false),
        ] {
            let (tell, told) = channel();
            let ended = move || tell.send(()).expect("somebody listens");
            let signal = Arc::new(Signal::new(Box::new(ended)).expect("an event"));
            let ours = signal.clone();
            let thread = std::thread::spawn(move || {
                SIGNAL.with(|signal| signal.set(ours)).ok();
                let word = WPARAM(word as usize);
                hear(HWND::default(), message, word, LPARAM(0));
                hear(HWND::default(), message, word, LPARAM(0));
            });
            thread.join().expect("heard");
            let is = (signal.is_over(), told.try_iter().count());
            assert_eq!(is, (ends, usize::from(ends)), "{message} {word}");
            if ends {
                let begin = std::time::Instant::now();
                signal.wait(Some(Duration::from_secs(20)));
                assert!(begin.elapsed() < Duration::from_secs(10), "nobody woke");
            }
            assert_eq!(signal.is_new_layout(), message == WM_DISPLAYCHANGE);
            assert_eq!(signal.was_lost(), message == WM_DWMCOMPOSITIONCHANGED);
        }
    }

    #[test]
    fn a_ring_wakes_it_and_is_told_once() {
        let signal = Signal::new(Box::new(|| {})).expect("an event");
        signal.ring();
        let begin = std::time::Instant::now();
        signal.wait(Some(Duration::from_secs(20)));
        assert!(begin.elapsed() < Duration::from_secs(10), "nobody woke");
        assert_eq!((signal.was_rung(), signal.was_rung()), (true, false));
    }

    #[test]
    fn it_knows_whether_the_display_is_dark() {
        let signal = Arc::new(Signal::new(Box::new(|| {})).expect("an event"));
        SIGNAL.with(|ours| ours.set(signal.clone())).ok();
        // Dark, light, and less bright.
        for (new, dark, was_dark) in [(0, true, true), (1, false, true), (2, false, false)] {
            let setting = POWERBROADCAST_SETTING {
                PowerSetting: GUID_SESSION_DISPLAY_STATUS,
                DataLength: 4,
                Data: [new],
            };
            let (word, place) = (WPARAM(PBT_POWERSETTINGCHANGE as usize), &raw const setting);
            hear(
                HWND::default(),
                WM_POWERBROADCAST,
                word,
                LPARAM(place as isize),
            );
            assert_eq!(signal.is_dark(), dark, "{new}");
            assert_eq!(signal.was_dark(), was_dark, "{new}");
            assert_eq!(signal.was_dark(), dark, "{new}, the second question");
        }
    }
}
