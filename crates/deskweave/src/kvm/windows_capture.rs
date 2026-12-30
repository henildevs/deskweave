// SPDX-License-Identifier: GPL-3.0-only

//! The mouse and the keyboard of this computer, for another one. At home raw input tells how the mouse pushes against an
//! edge, and it cannot hold anything up. Only while the pointer is away, two hooks keep all input from the programs here.
//! What to do with each event is decided in `windows_core.rs`.
//!
//! Windows asks the hooks on the thread `input`, and all input of the computer waits for the answer. So the thread asks
//! only the core, and the daemon looks whether it still answers.

use std::cell::{Cell, RefCell};
use std::io::Error;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError, Weak};
use std::time::{Duration, Instant};

use log::{debug, error, warn};
use tokio::sync::{Notify, oneshot};
use tokio::time::timeout;
use windows_sys::Win32::Foundation::{
    ERROR_INVALID_HOOK_HANDLE, HWND, LPARAM, LRESULT, RECT, WPARAM,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, GetLastInputInfo, LASTINPUTINFO, VK_CAPITAL, VK_CONTROL, VK_LBUTTON, VK_LWIN,
    VK_MBUTTON, VK_MENU, VK_RBUTTON, VK_RMENU, VK_RWIN, VK_SCROLL, VK_SHIFT, VK_XBUTTON1,
    VK_XBUTTON2,
};
use windows_sys::Win32::UI::Input::{MOUSE_MOVE_ABSOLUTE, RAWINPUT, RIM_TYPEMOUSE};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DestroyWindow, GetClipCursor, HC_ACTION, HHOOK, HOOKPROC,
    HWND_TOPMOST, KBDLLHOOKSTRUCT, KillTimer, LWA_ALPHA, MSLLHOOKSTRUCT, PostMessageW, SM_CXSCREEN,
    SM_CYSCREEN, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOSIZE, SetCursorPos,
    SetLayeredWindowAttributes, SetTimer, SetWindowPos, SetWindowsHookExW, ShowWindow,
    UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_APP, WM_TIMER, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use super::capture::{Captured, Watch};
use super::crossing::{Held, landing_point};
use super::receiver::Edge;
use super::windows::{MARK, is_down, metric, pointer, screens};
use super::windows_core::{Core, Input, Key, MOVED, Mouse, is_finger, is_unheard};
use super::windows_input::{CLASS, Ear, Listener, here};
use super::windows_watch::hindrance;
use crate::features::Reason;
use crate::netwatch;
use crate::task::wait_deadline;

/// The daemon waits so long until the hooks are in.
const BEGIN_WAIT: Duration = Duration::from_secs(1);
/// So often the daemon asks the thread whether it still answers, while the hooks are in. If it hangs, Windows holds each
/// step of the mouse for 0.3 s. Questions are counted, and not the time, so a computer that slept is no alarm.
/// At each question the thread also looks whether the hooks are lost, see [`Here::renew`].
const ASK_EVERY: Duration = Duration::from_millis(500);
const QUESTIONS: u32 = 3;
/// So often the daemon tries to look into the core, each time after 1 ms. The thread needs it for microseconds.
const TRIES: u32 = 500;
/// Moves go out at most this often, see `drive.rs`. So a step wakes the daemon only if none has done it for so long. Each
/// time the daemon was woken it looks once more by itself, for the steps that did not. All else wakes it at once.
const WAKE_EVERY: Duration = Duration::from_millis(2);
/// How often the thread looks whether the hooks may go, in milliseconds. The first time it is also the time for a step
/// that was on its way when the pointer came home.
const LOOK_EVERY: u32 = 20;

/// The word for a thread that is not there when it is needed. The daemon tries it again.
const HUNG: &str = "mouse_hung";

/// The last thread that was given up. It is gone when nobody has this any more.
static GIVEN_UP: Mutex<Weak<Shared>> = Mutex::new(Weak::new());

/// Whether a thread that was given up still hangs. A new one would only wait for it.
pub fn is_hung() -> bool {
    let given_up = GIVEN_UP.lock().unwrap_or_else(PoisonError::into_inner);
    given_up.strong_count() > 0
}

/// What the daemon and the thread itself post to the thread. `BACK`: the pointer goes to this place.
const BEGIN: u32 = WM_APP + 1;
const BACK: u32 = WM_APP + 2;
const ASK: u32 = WM_APP + 3;

/// The mouse, then the keyboard.
const HOOKS: [(i32, HOOKPROC); 2] = [
    (WH_MOUSE_LL, Some(on_mouse)),
    (WH_KEYBOARD_LL, Some(on_key)),
];

struct Shared {
    core: Mutex<Core>,
    wake: Notify,
    /// Mouse and keyboard, 0: not in. Not a part of the core: if the thread hangs while it has the core, the daemon must
    /// get at them.
    hooks: [AtomicIsize; 2],
    /// The daemon has taken the hooks out, and no new ones may come.
    is_given_up: AtomicBool,
    /// Questions of the daemon without an answer.
    asked: AtomicU32,
    /// Who waits for the hooks.
    begins: Mutex<Option<oneshot::Sender<Result<(), Reason>>>>,
}

impl Shared {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            core: Mutex::default(),
            wake: Notify::new(),
            hooks: [AtomicIsize::new(0), AtomicIsize::new(0)],
            is_given_up: AtomicBool::new(false),
            asked: AtomicU32::new(0),
            begins: Mutex::default(),
        })
    }

    /// For the thread. Nobody holds it across a call into Windows.
    fn core(&self) -> MutexGuard<'_, Core> {
        self.core.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// For the daemon. `None`: the thread hangs and has it.
    fn try_core(&self) -> Option<MutexGuard<'_, Core>> {
        for _ in 0..TRIES {
            match self.core.try_lock() {
                Ok(core) => return Some(core),
                Err(TryLockError::Poisoned(e)) => return Some(e.into_inner()),
                Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(1)),
            }
        }
        None
    }

    fn begins(&self) -> MutexGuard<'_, Option<oneshot::Sender<Result<(), Reason>>>> {
        self.begins.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn has_hooks(&self) -> bool {
        self.hooks.iter().any(|hook| hook.load(SeqCst) != 0)
    }

    /// From any thread, also if the one that has put them in hangs (seen, plan 19, R23). An error: Windows keeps one.
    fn take_hooks_out(&self) -> Result<(), Error> {
        let mut result = Ok(());
        for hook in &self.hooks {
            let hook = hook.swap(0, SeqCst);
            // SAFETY: takes a number, and nobody else has it any more.
            if hook == 0 || unsafe { UnhookWindowsHookEx(hook as HHOOK) } != 0 {
                continue;
            }
            let e = Error::last_os_error();
            // Windows has thrown it out already.
            if e.raw_os_error() != Some(ERROR_INVALID_HOOK_HANDLE.cast_signed()) {
                result = Err(e);
            }
        }
        result
    }
}

/// `what`: `WH_...`. Null: Windows refuses it.
fn put_in(what: i32, function: HOOKPROC) -> HHOOK {
    // Windows would take it without the module, too, but protection programs look for hooks that name none.
    // SAFETY: the function has the type that Windows asks for, and is there as long as this program.
    unsafe { SetWindowsHookExW(what, function, GetModuleHandleW(null()), 0) }
}

/// The word for the app: it is about this computer, whose pointer has come home or stays there.
fn at_home(reason: Reason) -> Reason {
    let why = match reason.why {
        Some("raised") => "raised_home",
        Some("locked") => "locked_home",
        Some("remote") => "remote_home",
        _ => return reason,
    };
    Reason::new(why, reason.text)
}

/// Where the pointer comes in at `position` of `edge`. Without a screen it stays where it is.
fn landing((edge, position): (Edge, f64)) -> (i32, i32) {
    let at = landing_point(&screens(), edge, position);
    at.or_else(pointer).unwrap_or_default()
}

/// A place in a message.
fn pack((x, y): (i32, i32)) -> (WPARAM, LPARAM) {
    (x.cast_unsigned() as WPARAM, y as LPARAM)
}

fn unpack((x, y): (WPARAM, LPARAM)) -> (i32, i32) {
    ((x as u32).cast_signed(), y as i32)
}

fn put_pointer((x, y): (i32, i32)) {
    // SAFETY: takes numbers. While another desktop is shown Windows refuses it, and shows the pointer there.
    unsafe { SetCursorPos(x, y) };
}

/// The part of [`WindowsCapture`] that has a thread.
struct Taking {
    shared: Arc<Shared>,
    listener: Listener,
}

pub struct WindowsCapture {
    /// Only while the pointer may leave, or is away, or something is held since then.
    taking: Option<Taking>,
    /// Whether the pointer may leave.
    is_wanted: bool,
    ask_at: Instant,
    /// When to look for steps that did not wake.
    look_at: Option<Instant>,
    /// Where the pointer goes if the thread hangs.
    home: Option<(i32, i32)>,
    /// The thread hangs, and this was not told yet.
    broken: Option<Reason>,
}

impl WindowsCapture {
    pub fn open() -> Result<Self, Reason> {
        if !crate::windows_library::has_all(&["user32.dll"], &[]) {
            return Err(Reason::new(
                "not_possible",
                "a library of Windows is missing",
            ));
        }
        if is_hung() {
            return Err(Reason::new(HUNG, "the thread for the mouse still hangs"));
        }
        Ok(Self {
            taking: None,
            is_wanted: false,
            ask_at: Instant::now(),
            look_at: None,
            home: None,
            broken: None,
        })
    }

    pub fn watch(&mut self, watch: &Watch) {
        self.is_wanted = !watch.driven && !watch.open.is_empty();
        let Some(taking) = &self.taking else {
            if self.is_wanted {
                self.taking = Some(Taking::open(watch));
            }
            return;
        };
        let Some(mut core) = taking.shared.try_core() else {
            return self.rescue();
        };
        core.watch(watch);
        if watch.driven {
            // `windows_watch.rs` needs the thread at once. A key that is still held may repeat here.
            core.give_up();
        }
        let is_over = core.is_free() && !self.is_wanted;
        drop(core);
        if is_over {
            self.taking = None;
        }
    }

    /// Takes all input. The thread does it in one go, so that no event comes in between.
    pub async fn start(&mut self) -> Result<(), Reason> {
        if let Some(reason) = hindrance() {
            return Err(at_home(reason));
        }
        #[cfg(feature = "icon")]
        if crate::windows_thread::HAS_MENU.load(SeqCst) {
            return Err("the menu of the icon is open".into());
        }
        let taking = self.taking.as_ref().ok_or("nobody listens to the mouse")?;
        let (tell, told) = oneshot::channel();
        *taking.shared.begins() = Some(tell);
        taking.shared.asked.store(0, SeqCst);
        self.home = None;
        if !taking.listener.post(BEGIN, 0, 0) {
            return Err("the thread for the mouse is not ready".into());
        }
        let result = timeout(BEGIN_WAIT, told).await;
        self.ask_at = Instant::now() + ASK_EVERY;
        match result {
            Ok(Ok(result)) => result,
            _ => {
                self.rescue();
                Err("the thread for the mouse does not answer".into())
            }
        }
    }

    /// Gives all input back.
    pub fn stop(&mut self, edge: Edge, position: f64) {
        let at = landing((edge, position));
        let Some(taking) = &self.taking else {
            // The thread hung, and the pointer still stands in the middle.
            return put_pointer(at);
        };
        self.home = Some(at);
        match taking
            .shared
            .try_core()
            .map(|mut core| core.leave(Instant::now()))
        {
            None => self.rescue(),
            Some(true) => {
                let (x, y) = pack(at);
                if !taking.listener.post(BACK, x, y) {
                    self.rescue();
                }
            }
            // The thread has done it already.
            Some(false) => {}
        }
    }

    pub async fn next(&mut self) -> Captured {
        loop {
            if let Some(reason) = self.broken.take() {
                return Captured::Closed(reason);
            }
            let Some(taking) = &self.taking else {
                return std::future::pending().await;
            };
            let shared = Arc::clone(&taking.shared);
            let has_hooks = shared.has_hooks();
            let now = Instant::now();
            if has_hooks && now >= self.ask_at {
                let is_heard = taking.listener.post(ASK, 0, 0);
                if shared.asked.fetch_add(1, SeqCst) >= QUESTIONS || !is_heard {
                    self.rescue();
                    continue;
                }
                self.ask_at = now + ASK_EVERY;
            }
            let seen = shared.try_core();
            let Some((captured, is_free)) = seen.map(|mut core| (core.pop(), core.is_free()))
            else {
                self.rescue();
                continue;
            };
            if let Some(captured) = captured {
                return captured;
            }
            self.look_at = self.look_at.filter(|at| *at > now);
            if is_free && !self.is_wanted {
                self.taking = None;
                continue;
            }
            tokio::select! {
                () = shared.wake.notified() => self.look_at = Some(Instant::now() + WAKE_EVERY),
                // At home it is no news.
                () = netwatch::SLEEPING.notified() => {
                    if has_hooks {
                        let text = "this computer goes to sleep";
                        return Captured::Lost(Reason::new("asleep_home", text));
                    }
                }
                () = wait_deadline(self.look_at.or(has_hooks.then_some(self.ask_at))) => {}
            }
        }
    }

    /// The thread hangs or gets no message, and each step of the mouse waits for it: the hooks go without it. If Windows does not do that, this
    /// program ends, because then Windows takes them away. A mouse that is gone is worse than a file that has to be sent
    /// again.
    fn rescue(&mut self) {
        let Some(taking) = self.taking.take() else {
            return;
        };
        *GIVEN_UP.lock().unwrap_or_else(PoisonError::into_inner) = Arc::downgrade(&taking.shared);
        taking.shared.is_given_up.store(true, SeqCst);
        if let Err(e) = taking.shared.take_hooks_out() {
            error!(
                "kvm: the thread for the mouse hangs, and Windows keeps its hooks: {e}. This program ends"
            );
            // SAFETY: only this process. An ordinary end would wait for the thread.
            unsafe { TerminateProcess(GetCurrentProcess(), 1) };
        }
        warn!("kvm: the thread for the mouse hangs, so its hooks were taken out");
        if let Some(at) = self.home.take() {
            put_pointer(at);
        }
        self.broken = Some(Reason::new(
            HUNG,
            "the thread for the mouse does not answer",
        ));
    }
}

impl Drop for WindowsCapture {
    /// Gives everything back, but what is still held only when it is let go. The thread does that alone.
    fn drop(&mut self) {
        let Some(taking) = &self.taking else {
            return;
        };
        let left = taking.shared.try_core().map(|mut core| {
            core.watch(&Watch::default());
            core.left()
        });
        match left {
            Some((edge, position)) => self.stop(edge, position),
            None => self.rescue(),
        }
    }
}

impl Taking {
    fn open(watch: &Watch) -> Self {
        let shared = Shared::new();
        shared.core().watch(watch);
        let here = Here::new(&shared);
        // Only the mouse: what is typed at home concerns nobody.
        let listener = Listener::open(&[2], here);
        Self { shared, listener }
    }
}

/// What the thread knows.
struct Here {
    shared: Arc<Shared>,
    /// How far the mouse has moved at home since the core was told.
    step: Cell<(i64, i64)>,
    /// The last place that a mouse told, if it tells places.
    place: Cell<Option<(i32, i32)>>,
    /// The window that hides the pointer while it is away. 0: none.
    shade: Cell<isize>,
    /// When something came in last, as Windows said at the last question.
    came_at: Cell<u32>,
    /// Windows refused a new hook since the pointer left. The log says it once.
    is_refused: Cell<bool>,
}

thread_local! {
    /// What the hooks need, only while they are in.
    static TAKEN: RefCell<Option<(HWND, Arc<Shared>)>> = const { RefCell::new(None) };
    /// When the daemon was woken last.
    static WOKE_AT: Cell<Option<Instant>> = const { Cell::new(None) };
    /// When a hook was called last, as [`ticks`].
    static HEARD_AT: Cell<u32> = const { Cell::new(0) };
}

impl Ear for Here {
    fn input(&self, input: &RAWINPUT) {
        // SAFETY: the kind says that this one is filled in.
        let mouse = unsafe { input.data.mouse };
        let extra = mouse.ulExtraInformation as usize;
        if input.header.dwType != RIM_TYPEMOUSE || extra == MARK || is_finger(extra) {
            return;
        }
        let at = (mouse.lLastX, mouse.lLastY);
        if mouse.usFlags & MOUSE_MOVE_ABSOLUTE == 0 {
            let (x, y) = self.step.get();
            self.step.set((x + i64::from(at.0), y + i64::from(at.1)));
        } else if self.place.replace(Some(at)).is_some_and(|last| last != at) {
            // A mouse that tells places, such as that of a virtual machine, does not push. And away it would throw the
            // pointer far over there. The hook cannot tell it from others.
            let text = "a mouse that tells places was moved here";
            self.lose(Reason::new("places_home", text));
        }
    }

    /// Many steps become one, because each look at the screens takes time.
    fn may_rest(&self) -> bool {
        let step = self.step.take();
        if self.shared.has_hooks() {
            // They get the steps, and each of them waits for this thread.
            return false;
        }
        if step != (0, 0)
            && let Some(at) = pointer()
        {
            let (screens, held) = (screens(), held());
            let wakes = self
                .shared
                .core()
                .at_home(&screens, at, step, held, Instant::now());
            if wakes {
                self.shared.wake.notify_one();
            }
        }
        true
    }

    fn may_end(&self) -> bool {
        !self.shared.has_hooks() || self.shared.core().is_free()
    }

    fn look(&self, _: HWND) {
        if !self.shared.has_hooks() {
            return;
        }
        if let Some(reason) = hindrance() {
            self.lose(at_home(reason));
        }
    }

    fn posted(&self, window: HWND, message: u32, place: (WPARAM, LPARAM)) {
        match message {
            BEGIN => {
                // Any program can send this one, too, and the daemon may have given up.
                let waits = self.shared.begins().take();
                let Some(tell) = waits.filter(|tell| !tell.is_closed()) else {
                    return;
                };
                if tell.send(self.begin(window)).is_ok() {
                    return;
                }
                // It has given up just now.
                let left = {
                    let mut core = self.shared.core();
                    core.leave(Instant::now()).then(|| core.left())
                };
                if let Some(left) = left {
                    self.come_home(window, landing(left));
                }
            }
            // Any program can send this one.
            BACK if !self.shared.core().is_driving() => self.come_home(window, unpack(place)),
            ASK => {
                self.shared.asked.store(0, SeqCst);
                self.renew();
                // Windows does not always tell of a program with more rights, and then our hooks hear nothing.
                self.look(window);
            }
            WM_TIMER => self.look_whether_all_is_let_go(window),
            _ => {}
        }
    }
}

impl Here {
    fn new(shared: &Arc<Shared>) -> Self {
        Self {
            shared: Arc::clone(shared),
            step: Cell::new((0, 0)),
            place: Cell::new(None),
            shade: Cell::new(0),
            came_at: Cell::new(0),
            is_refused: Cell::new(false),
        }
    }

    fn begin(&self, window: HWND) -> Result<(), Reason> {
        let refused = |what| {
            Reason::from(format!(
                "Windows refuses {what}: {}",
                Error::last_os_error()
            ))
        };
        TAKEN.set(Some((window, Arc::clone(&self.shared))));
        self.is_refused.set(false);
        HEARD_AT.set(ticks());
        self.came_at.set(ticks());
        for (place, (what, function)) in self.shared.hooks.iter().zip(HOOKS) {
            let hook = put_in(what, function);
            if hook.is_null() {
                let e = refused("to pass on all input");
                self.end();
                return Err(e);
            }
            place.store(hook as isize, SeqCst);
        }
        // From here until the end of this function no event comes: they all wait for this thread.
        let held = (1..=254).filter(|number| is_down(*number));
        self.shared.core().prepare(held.map(u32::from));
        put_pointer(middle());
        self.hide_pointer();
        self.shared.core().begin(ticks());
        Ok(())
    }

    /// Windows cannot hide the pointer of all programs. So a small window that nobody sees stands under it, and shows none.
    /// If this program ends, the window goes, too. Without it the pointer only stays visible.
    fn hide_pointer(&self) {
        let (x, y) = pointer().unwrap_or_default();
        let how = WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
        // SAFETY: the class is that of `windows_input.rs`, and the window belongs to this thread.
        unsafe {
            let shade = CreateWindowExW(
                how,
                CLASS,
                null(),
                WS_POPUP,
                x - 1,
                y - 1,
                3,
                3,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            SetLayeredWindowAttributes(shade, 0, 1, LWA_ALPHA);
            ShowWindow(shade, SW_SHOWNOACTIVATE);
            self.shade.set(shade as isize);
        }
    }

    /// Windows throws out a hook that answered too late, and tells nobody. Then the mouse or the keyboard works here again
    /// while the pointer is away. The sign: at the last question something had come in, and no hook has told of it until now.
    /// What was only on its way, also through slow hooks of other programs, has come by then.
    ///
    /// Never without a sign: other programs put in new hooks, too, and when two do that, events get past both.
    fn renew(&self) {
        let last = last_input().unwrap_or(HEARD_AT.get());
        let before = self.came_at.replace(last);
        if !self.shared.has_hooks() {
            return;
        }
        if is_unheard(before, HEARD_AT.get()) {
            debug!("kvm: a hook is lost, so new ones go in");
            HEARD_AT.set(ticks());
            for (place, (what, function)) in self.shared.hooks.iter().zip(HOOKS) {
                let new = put_in(what, function);
                if new.is_null() {
                    if !self.is_refused.replace(true) {
                        let e = Error::last_os_error();
                        warn!("kvm: Windows refuses a new hook: {e}");
                    }
                    continue;
                }
                let old = place.swap(new as isize, SeqCst);
                // SAFETY: takes a number, and nobody else has it any more.
                unsafe { UnhookWindowsHookEx(old as HHOOK) };
            }
            // The daemon was a moment faster, and did not see the new ones. No test covers this, but it was tried: the thread
            // stood still for 4 s, and without this line 71 keys did not reach this computer.
            if self.shared.is_given_up.load(SeqCst) {
                let _ = self.shared.take_hooks_out();
            }
        }
        if self.shared.core().is_driving() {
            self.keep_in_the_middle();
        }
    }

    /// Without its hook the mouse has moved the pointer, or the screens are others now.
    fn keep_in_the_middle(&self) {
        let (was, to) = (pointer(), resting_place());
        if was != Some(to) {
            put_pointer(to);
            if let Some(was) = was {
                self.shared.core().moved(was, to, ticks());
            }
        }
        // Not where Windows says it is: for a moment that may still be the place before.
        let (x, y) = to;
        // SAFETY: the window belongs to this thread.
        unsafe {
            let how = SWP_NOSIZE | SWP_NOACTIVATE;
            SetWindowPos(
                self.shade.get() as HWND,
                HWND_TOPMOST,
                x - 1,
                y - 1,
                0,
                0,
                how,
            );
        }
    }

    /// Ends driving, and the daemon hears why.
    fn lose(&self, reason: Reason) {
        let Some((window, _)) = here() else { return };
        let now = Instant::now();
        let left = {
            let mut core = self.shared.core();
            let drove = core.leave(now);
            if drove {
                core.tell(Captured::Lost(reason), now);
            }
            drove.then(|| core.left())
        };
        if let Some(left) = left {
            self.come_home(window, landing(left));
            self.shared.wake.notify_one();
        }
    }

    fn come_home(&self, window: HWND, at: (i32, i32)) {
        put_pointer(at);
        self.shared.core().came_home(ticks());
        self.show_pointer();
        // SAFETY: the window belongs to this thread. Without a function Windows posts `WM_TIMER`.
        unsafe { SetTimer(window, 1, LOOK_EVERY, None) };
    }

    fn show_pointer(&self) {
        // SAFETY: the window belongs to this thread.
        unsafe { DestroyWindow(self.shade.take() as HWND) };
    }

    fn look_whether_all_is_let_go(&self, window: HWND) {
        let is_over = {
            let mut core = self.shared.core();
            core.has_left(Instant::now());
            core.is_free()
        };
        if is_over {
            // SAFETY: the window belongs to this thread.
            unsafe { KillTimer(window, 1) };
            self.end();
            // The daemon may not need this thread any more.
            self.shared.wake.notify_one();
        }
    }

    fn end(&self) {
        if let Err(e) = self.shared.take_hooks_out() {
            warn!("kvm: Windows keeps a hook until the thread for the mouse ends: {e}");
        }
        TAKEN.set(None);
        self.show_pointer();
    }
}

impl Drop for Here {
    /// On the thread, or on that of the daemon if there was none.
    fn drop(&mut self) {
        self.end();
        let mut core = self.shared.core();
        // Nobody reads it if the daemon has ended the thread.
        let why = "Windows does not tell of the mouse here".into();
        core.tell(Captured::Closed(why), Instant::now());
        drop(core);
        self.shared.wake.notify_one();
    }
}

/// Now, in milliseconds.
fn ticks() -> u32 {
    // SAFETY: takes nothing.
    unsafe { GetTickCount() }
}

/// When the last key, button or step came in, also if a hook has kept it.
fn last_input() -> Option<u32> {
    let mut last = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: the size is named, and the number is ours to write.
    (unsafe { GetLastInputInfo(&raw mut last) } != 0).then_some(last.dwTime)
}

/// The middle of the main screen, where the pointer stands while it is away.
fn middle() -> (i32, i32) {
    (metric(SM_CXSCREEN) / 2, metric(SM_CYSCREEN) / 2)
}

/// The middle, or what is nearest to it in the box that another program, such as a game, has put around the pointer.
fn resting_place() -> (i32, i32) {
    let ((x, y), mut of) = (middle(), RECT::default());
    // SAFETY: the place is ours to write.
    match unsafe { GetClipCursor(&raw mut of) } {
        0 => (x, y),
        _ => (
            x.min(of.right - 1).max(of.left),
            y.min(of.bottom - 1).max(of.top),
        ),
    }
}

/// Windows has made the steps so much larger: the pointer stands on that screen.
pub fn scale() -> f64 {
    match super::windows::knows_scales() {
        true => super::windows::scale_at(middle()),
        false => 1.0,
    }
}

fn is_on(key: u16) -> bool {
    // SAFETY: takes a number and only answers.
    unsafe { GetKeyState(key.into()) & 1 != 0 }
}

/// Then the pointer stays here.
pub fn is_scroll_lock_on() -> bool {
    is_on(VK_SCROLL)
}

/// What is held or switched on.
fn held() -> Held {
    let any = |keys: &[u16]| keys.iter().any(|key| is_down(*key));
    Held {
        button: any(&[VK_LBUTTON, VK_RBUTTON, VK_MBUTTON, VK_XBUTTON1, VK_XBUTTON2]),
        control: any(&[VK_CONTROL]),
        alt: any(&[VK_MENU]),
        right_alt: any(&[VK_RMENU]),
        shift: any(&[VK_SHIFT]),
        super_key: any(&[VK_LWIN, VK_RWIN]),
        scroll_lock: is_scroll_lock_on(),
        caps_lock: Some(is_on(VK_CAPITAL)),
    }
}

/// Whether the programs here get this event. All input of the computer waits for the answer.
fn passes(input: Input, extra: usize) -> bool {
    HEARD_AT.set(ticks());
    let Some((window, shared)) = TAKEN.with_borrow(Option::clone) else {
        return true;
    };
    let is_step = matches!(input, Input::Mouse(mouse) if mouse.message == MOVED);
    let answer = shared.core().event(input, extra, Instant::now());
    // It does not hang.
    shared.asked.store(0, SeqCst);
    // Not before the step waits there, else the daemon could look a moment too soon.
    let now = Instant::now();
    let is_early = |at| now.duration_since(at) < WAKE_EVERY;
    // Steps that wait become one, and `wake` is only about the first. The daemon may still sleep, so later ones count, too.
    let wakes = answer.wake || is_step && !answer.pass;
    if wakes && !(is_step && answer.home.is_none() && WOKE_AT.get().is_some_and(is_early)) {
        WOKE_AT.set(Some(now));
        shared.wake.notify_one();
    }
    if let Some(left) = answer.home {
        let (x, y) = pack(landing(left));
        // Later, because Windows waits for this answer.
        // SAFETY: only numbers go over.
        let is_posted = unsafe { PostMessageW(window, BACK, x, y) } != 0;
        // Too many messages wait there. Then it has to be now: until the pointer is home, no step gets through.
        if !is_posted && let Some((window, ear)) = here() {
            ear.posted(window, BACK, (x, y));
        }
    }
    answer.pass
}

unsafe extern "system" fn on_key(code: i32, message: WPARAM, event: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: with this code Windows gives the address of such an event, and it is there until the answer.
        let event = unsafe { &*(event as *const KBDLLHOOKSTRUCT) };
        let key = Key {
            number: event.vkCode,
            place: event.scanCode,
            flags: event.flags,
        };
        if !passes(Input::Key(key), event.dwExtraInfo) {
            return 1;
        }
    }
    // SAFETY: the arguments as they came.
    unsafe { CallNextHookEx(null_mut(), code, message, event) }
}

unsafe extern "system" fn on_mouse(code: i32, message: WPARAM, event: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: as in `on_key`.
        let event = unsafe { &*(event as *const MSLLHOOKSTRUCT) };
        let to = (i64::from(event.pt.x), i64::from(event.pt.y));
        let step = pointer().map(|(x, y)| (to.0 - i64::from(x), to.1 - i64::from(y)));
        let mouse = Mouse {
            message: message as u32,
            data: event.mouseData,
            step: step.unwrap_or_default(),
            to,
            time: event.time,
        };
        if !passes(Input::Mouse(mouse), event.dwExtraInfo) {
            return 1;
        }
    }
    // SAFETY: the arguments as they came.
    unsafe { CallNextHookEx(null_mut(), code, message, event) }
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::Foundation::GENERIC_ALL;
    use windows_sys::Win32::System::StationsAndDesktops::{
        CloseDesktop, CreateDesktopW, DESKTOP_SWITCHDESKTOP, OpenInputDesktop, SwitchDesktop,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP, MOUSEEVENTF_MOVE,
        MOUSEINPUT, SendInput, VK_F24,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{ClipCursor, GetWindowRect, PBT_APMSUSPEND};

    use super::*;

    fn step() -> Input {
        Input::Mouse(Mouse {
            message: MOVED,
            step: (1, 0),
            time: 1,
            ..Mouse::default()
        })
    }

    /// The daemon hears a step that did not wake it, too, whatever was there before.
    #[tokio::test]
    async fn no_step_is_left_behind() {
        let shared = Shared::new();
        shared.core().prepare([]);
        shared.core().begin(0);
        TAKEN.set(Some((null_mut(), Arc::clone(&shared))));
        let mut capture = WindowsCapture::open().expect("user32");
        capture.taking = Some(Taking {
            shared: Arc::clone(&shared),
            listener: Listener::without_a_thread(),
        });
        let key = |flags| {
            Input::Key(Key {
                number: 0x41,
                place: 0x1E,
                flags,
            })
        };
        let soon = Duration::from_millis(200);
        for round in 0..50 {
            for before in [step(), key(0), key(0x80)] {
                // Else the look after the step before would hide that this one brings none.
                capture.look_at = None;
                WOKE_AT.set(None);
                assert!(!passes(before, 0));
                assert!(timeout(soon, capture.next()).await.is_ok(), "{round}");
                // The daemon waits already, and this one comes too soon to wake it.
                let (next, passed) =
                    tokio::join!(timeout(soon, capture.next()), async { passes(step(), 0) });
                assert!(
                    !passed && matches!(next, Ok(Captured::Motion { .. })),
                    "{round}"
                );
            }
            // All else wakes at once, also right after a step.
            passes(step(), 0);
            for flags in [0, 0x80] {
                let _ = timeout(Duration::ZERO, shared.wake.notified()).await;
                assert!(!passes(key(flags), 0));
                let woken = timeout(Duration::ZERO, shared.wake.notified()).await;
                assert!(woken.is_ok(), "{round}");
            }
            while shared.core().pop().is_some() {}
            // The capture did not hear of these.
            WOKE_AT.set(None);
        }
        assert!(passes(key(0), MARK), "our own");
        TAKEN.set(None);
    }

    /// Steps that wait become one. That one must not keep the daemon asleep, or the pointer over there jerks.
    #[tokio::test]
    async fn steps_wake_again_while_one_waits() {
        let shared = Shared::new();
        shared.core().prepare([]);
        shared.core().begin(0);
        TAKEN.set(Some((null_mut(), Arc::clone(&shared))));
        WOKE_AT.set(None);
        for round in 0..5 {
            passes(step(), 0);
            let woken = timeout(Duration::ZERO, shared.wake.notified()).await;
            assert!(woken.is_ok(), "{round}");
            std::thread::sleep(WAKE_EVERY);
        }
        TAKEN.set(None);
    }

    /// Another program sends the message, or the daemon has given up before the thread came to it.
    #[test]
    fn it_begins_only_for_a_daemon_that_waits() {
        for has_waited in [false, true] {
            let shared = Shared::new();
            let (tell, told) = oneshot::channel();
            drop(told);
            *shared.begins() = has_waited.then_some(tell);
            let here = Here::new(&shared);
            here.posted(null_mut(), BEGIN, (0, 0));
            assert!(!shared.has_hooks() && shared.core().is_free());
        }
    }

    /// Hands on a mouse and a keyboard.
    fn send(input: INPUT) {
        // SAFETY: one event of the size that is named.
        assert_eq!(
            unsafe { SendInput(1, &raw const input, size_of::<INPUT>() as i32) },
            1
        );
    }

    fn move_by(dx: i32, dy: i32) {
        let mi = MOUSEINPUT {
            dx,
            dy,
            dwFlags: MOUSEEVENTF_MOVE,
            ..MOUSEINPUT::default()
        };
        send(INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 { mi },
        });
    }

    /// F24, which no program knows.
    fn tap() {
        for flags in [0, KEYEVENTF_KEYUP] {
            let ki = KEYBDINPUT {
                wVk: VK_F24,
                wScan: 0x76,
                dwFlags: flags,
                ..KEYBDINPUT::default()
            };
            send(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 { ki },
            });
        }
    }

    /// What `is_it` waits for comes in time, and `again` is done until then.
    async fn comes(
        capture: &mut WindowsCapture,
        what: &str,
        again: impl Fn(),
        is_it: impl Fn(&Captured) -> bool,
    ) -> Captured {
        let since = Instant::now();
        loop {
            assert!(since.elapsed() < Duration::from_secs(10), "{what}");
            again();
            let next = timeout(Duration::from_millis(50), capture.next()).await;
            if let Some(captured) = next.ok().filter(|captured| is_it(captured)) {
                println!("{what}: after {:?}", since.elapsed());
                return captured;
            }
        }
    }

    /// Reads all that is left from before.
    async fn rest(capture: &mut WindowsCapture) {
        while timeout(Duration::from_millis(20), capture.next())
            .await
            .is_ok()
        {}
    }

    /// These take the mouse and the keyboard of this computer, so they run only when asked: in CI, one after the other.
    fn is_asked() -> bool {
        let is = std::env::var("DESKWEAVE_TEST_KVM").as_deref() == Ok("windows");
        if !is {
            println!("skipped (requires DESKWEAVE_TEST_KVM=windows)");
        }
        is
    }

    /// A capture, and the pointer has pushed against the edge.
    async fn pushed() -> WindowsCapture {
        let mut capture = WindowsCapture::open().expect("user32");
        capture.watch(&Watch {
            open: vec![Edge::Right],
            ..Watch::default()
        });
        let height = metric(SM_CYSCREEN) / 2;
        let push = || {
            put_pointer((metric(SM_CXSCREEN) - 1, height));
            move_by(20, 0);
        };
        let is_push = |captured: &Captured| matches!(captured, Captured::Push { .. });
        comes(&mut capture, "a push", push, is_push).await;
        capture
    }

    #[test]
    fn each_reason_here_has_its_own_word() {
        for (why, home) in [
            ("raised", "raised_home"),
            ("locked", "locked_home"),
            ("remote", "remote_home"),
            ("other", "other"),
        ] {
            assert_eq!(at_home(Reason::new(why, "")).why, Some(home));
        }
    }

    #[tokio::test]
    async fn it_says_why_it_cannot_begin() {
        if !is_asked() {
            return;
        }
        let mut capture = pushed().await;
        // Another desktop is shown, as while the computer is locked.
        let name: Vec<u16> = "WeaveTestBegin\0".encode_utf16().collect();
        // SAFETY: the name ends with a zero, and both desktops are closed below.
        let (here, away) = unsafe {
            let here = OpenInputDesktop(0, 0, DESKTOP_SWITCHDESKTOP);
            let away = CreateDesktopW(name.as_ptr(), null(), null(), 0, GENERIC_ALL, null());
            assert_ne!(SwitchDesktop(away), 0);
            (here, away)
        };
        let refused = capture.start().await;
        // SAFETY: both are open, and not used any more.
        unsafe {
            SwitchDesktop(here);
            CloseDesktop(away);
            CloseDesktop(here);
        }
        assert_eq!(refused.expect_err("it is locked").why, Some("locked_home"));
    }

    /// As when the screens change while the pointer is away.
    #[tokio::test]
    async fn the_pointer_and_its_window_go_back_to_the_middle() {
        if !is_asked() {
            return;
        }
        // It knows the kind of window.
        let _capture = pushed().await;
        let shared = Shared::new();
        let here = Here::new(&shared);
        shared.core().prepare([]);
        shared.core().begin(0);
        put_pointer((20, 20));
        here.hide_pointer();
        let old = ticks();
        here.keep_in_the_middle();
        assert_eq!(pointer(), Some(middle()));
        let is_under_it = |(x, y): (i32, i32)| {
            let mut at = RECT::default();
            // SAFETY: the window is there, and the place is ours to write.
            let is_there = unsafe { GetWindowRect(here.shade.get() as HWND, &raw mut at) };
            assert_ne!(is_there, 0);
            (at.left..at.right).contains(&x) && (at.top..at.bottom).contains(&y)
        };
        assert!(is_under_it(middle()));
        // A step from before began at the old place.
        for (time, told) in [(old, (5.0, 3.0)), (old.wrapping_add(5000), (500.0, 300.0))] {
            let step = Mouse {
                message: MOVED,
                step: (500, 300),
                to: (25, 23),
                time,
                ..Mouse::default()
            };
            let mut core = shared.core();
            core.event(Input::Mouse(step), 0, Instant::now());
            let (dx, dy) = told;
            assert_eq!(core.pop(), Some(Captured::Motion { dx, dy }));
        }
        // Windows may say another place than the one we chose. The window goes to ours.
        let is_over = Arc::new(AtomicBool::new(false));
        let ends = Arc::clone(&is_over);
        let other = std::thread::spawn(move || {
            while !ends.load(SeqCst) {
                put_pointer((20, 20));
            }
        });
        let is_right = (0..200).all(|_| {
            here.keep_in_the_middle();
            is_under_it(middle())
        });
        is_over.store(true, SeqCst);
        other.join().expect("it only moves the pointer");
        assert!(is_right);
        // The nearest place in a box, on each side of the middle.
        let (x, y) = middle();
        for (left, top, right, bottom, place) in [
            (10, 10, 50, 60, (49, 59)),
            (x + 20, y + 30, x + 90, y + 90, (x + 20, y + 30)),
            (0, y + 30, 2 * x, y + 90, (x, y + 30)),
        ] {
            let of = RECT {
                left,
                top,
                right,
                bottom,
            };
            // SAFETY: the box lives as long as the call.
            unsafe { ClipCursor(&raw const of) };
            here.keep_in_the_middle();
            let is_there = is_under_it(place) && resting_place() == place;
            // SAFETY: nothing means no box.
            unsafe { ClipCursor(null()) };
            assert!(is_there, "{place:?}");
        }
    }

    /// Windows throws out a hook that was too slow, and tells nobody. Here the test does it.
    #[tokio::test]
    async fn a_hook_that_is_lost_comes_back() {
        if !is_asked() {
            return;
        }
        let mut capture = pushed().await;
        capture.start().await.expect("nothing hinders it");
        let shared = Arc::clone(&capture.taking.as_ref().expect("a thread").shared);
        let lose = |which: usize| {
            let hook = shared.hooks[which].load(SeqCst);
            // SAFETY: takes a number. Nobody else hears of it, as when Windows does it.
            assert_ne!(unsafe { UnhookWindowsHookEx(hook as HHOOK) }, 0);
        };
        // One may still be there from before the hook was lost, but then the pointer is not back yet.
        let is_step = |captured: &Captured| {
            matches!(captured, Captured::Motion { .. }) && pointer() == Some(middle())
        };
        let is_key = |captured: &Captured| matches!(captured, Captured::Event(_));
        for _ in 0..3 {
            lose(0);
            move_by(30, 30);
            // Else the mouse works here, and the test shows nothing.
            assert_ne!(pointer(), Some(middle()));
            comes(&mut capture, "a step", || move_by(2, 1), is_step).await;
            // The keyboard was there all the time, and is lost alone now.
            comes(&mut capture, "a key", tap, is_key).await;
            lose(1);
            rest(&mut capture).await;
            comes(&mut capture, "a key again", tap, is_key).await;
            lose(0);
            lose(1);
            move_by(30, 30);
            rest(&mut capture).await;
            comes(&mut capture, "a step after both", || move_by(2, 1), is_step).await;
            comes(&mut capture, "a key after both", tap, is_key).await;
        }
        // Nobody can send a computer of CI to sleep, so the test calls what Windows would.
        // SAFETY: it only looks at the number.
        let sleep = || unsafe { netwatch::power_changed(null(), PBT_APMSUSPEND, null()) };
        let is_lost = |captured: &Captured| matches!(captured, Captured::Lost(_));
        let next = async {
            loop {
                let captured = capture.next().await;
                if is_lost(&captured) {
                    return captured;
                }
            }
        };
        let sleeps = async {
            tokio::time::sleep(Duration::from_millis(1)).await;
            sleep();
        };
        let (lost, ()) = tokio::join!(timeout(Duration::from_secs(5), next), sleeps);
        let Ok(Captured::Lost(reason)) = lost else {
            panic!("no news of it")
        };
        assert_eq!(reason.why, Some("asleep_home"), "{}", reason.text);
        assert!(!netwatch::has_woken(), "to fall asleep is not to wake");
        capture.stop(Edge::Right, 0.5);
        let since = Instant::now();
        while shared.has_hooks() {
            assert!(since.elapsed() < Duration::from_secs(5));
            let _ = timeout(Duration::from_millis(20), capture.next()).await;
        }
    }
}
