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
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{Duration, Instant};

use log::{error, warn};
use tokio::sync::{Notify, oneshot};
use tokio::time::timeout;
use windows_sys::Win32::Foundation::{ERROR_INVALID_HOOK_HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_CAPITAL, VK_CONTROL, VK_LBUTTON, VK_LWIN, VK_MBUTTON, VK_MENU, VK_RBUTTON,
    VK_RWIN, VK_SCROLL, VK_SHIFT, VK_XBUTTON1, VK_XBUTTON2,
};
use windows_sys::Win32::UI::Input::{MOUSE_MOVE_ABSOLUTE, RAWINPUT, RIM_TYPEMOUSE};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DestroyWindow, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, KillTimer,
    LWA_ALPHA, MSLLHOOKSTRUCT, PostMessageW, SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNOACTIVATE,
    SetCursorPos, SetLayeredWindowAttributes, SetTimer, SetWindowsHookExW, ShowWindow,
    UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_APP, WM_TIMER, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use super::capture::{Captured, Watch};
use super::crossing::{Held, landing_point};
use super::receiver::Edge;
use super::service::wait_deadline;
use super::windows::{MARK, is_down, metric, pointer, screens};
use super::windows_core::{Core, Input, Key, MOVED, Mouse};
use super::windows_input::{CLASS, Ear, Listener, here};
use super::windows_watch::hindrance;
use crate::features::Reason;

/// The daemon waits so long until the hooks are in.
const BEGIN_WAIT: Duration = Duration::from_secs(1);
/// So often the daemon asks the thread whether it still answers, while the hooks are in. If it hangs, Windows holds each
/// step of the mouse for 0.3 s. Questions are counted, and not the time, so a computer that slept is no alarm.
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

/// What the daemon and the thread itself post to the thread. `BACK`: the pointer goes to this place.
const BEGIN: u32 = WM_APP + 1;
const BACK: u32 = WM_APP + 2;
const ASK: u32 = WM_APP + 3;

struct Shared {
    core: Mutex<Core>,
    wake: Notify,
    /// Mouse and keyboard, 0: not in. Not a part of the core: if the thread hangs while it has the core, the daemon must
    /// get at them.
    hooks: [AtomicIsize; 2],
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

    /// From any thread, also if the one that has put them in hangs (seen, plan 19, R18). An error: Windows keeps one.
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
            // Its short word would say that it is about being controlled.
            return Err(reason.text.into());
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
        self.broken = Some("the thread for the mouse does not answer".into());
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
    /// The window that hides the pointer while it is away. 0: none.
    shade: Cell<isize>,
}

thread_local! {
    /// What the hooks need, only while they are in.
    static TAKEN: RefCell<Option<(HWND, Arc<Shared>)>> = const { RefCell::new(None) };
    /// When the daemon was woken last.
    static WOKE_AT: Cell<Option<Instant>> = const { Cell::new(None) };
}

impl Ear for Here {
    fn input(&self, input: &RAWINPUT) {
        // SAFETY: the kind says that this one is filled in.
        let mouse = unsafe { input.data.mouse };
        // A mouse that tells places, such as that of a virtual machine, does not push.
        if input.header.dwType == RIM_TYPEMOUSE
            && mouse.ulExtraInformation as usize != MARK
            && mouse.usFlags & MOUSE_MOVE_ABSOLUTE == 0
        {
            let (x, y) = self.step.get();
            self.step
                .set((x + i64::from(mouse.lLastX), y + i64::from(mouse.lLastY)));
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

    fn look(&self, window: HWND) {
        if !self.shared.has_hooks() {
            return;
        }
        let Some(reason) = hindrance() else {
            return;
        };
        let now = Instant::now();
        let left = {
            let mut core = self.shared.core();
            let drove = core.leave(now);
            if drove {
                core.tell(Captured::Lost(reason.text.into()), now);
            }
            drove.then(|| core.left())
        };
        if let Some(left) = left {
            self.come_home(window, landing(left));
            self.shared.wake.notify_one();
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
            shade: Cell::new(0),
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
        let hooks = [(WH_MOUSE_LL, on_mouse as _), (WH_KEYBOARD_LL, on_key as _)];
        for (place, (kind, function)) in self.shared.hooks.iter().zip(hooks) {
            // SAFETY: the function has the type that Windows asks for, and is there as long as this program.
            let hook =
                unsafe { SetWindowsHookExW(kind, Some(function), GetModuleHandleW(null()), 0) };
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
        put_pointer((metric(SM_CXSCREEN) / 2, metric(SM_CYSCREEN) / 2));
        self.hide_pointer();
        // SAFETY: takes nothing.
        self.shared.core().begin(unsafe { GetTickCount() });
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

    fn come_home(&self, window: HWND, at: (i32, i32)) {
        put_pointer(at);
        // SAFETY: takes nothing.
        self.shared.core().came_home(unsafe { GetTickCount() });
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
        let why = "Windows does not tell of the mouse here";
        core.tell(Captured::Closed(why.into()), Instant::now());
        drop(core);
        self.shared.wake.notify_one();
    }
}

/// What is held or switched on.
fn held() -> Held {
    let any = |keys: &[u16]| keys.iter().any(|key| is_down(*key));
    // SAFETY: takes a number and only answers.
    let is_on = |key: u16| unsafe { GetKeyState(key.into()) } & 1 != 0;
    Held {
        button: any(&[VK_LBUTTON, VK_RBUTTON, VK_MBUTTON, VK_XBUTTON1, VK_XBUTTON2]),
        control: any(&[VK_CONTROL]),
        alt: any(&[VK_MENU]),
        shift: any(&[VK_SHIFT]),
        super_key: any(&[VK_LWIN, VK_RWIN]),
        scroll_lock: is_on(VK_SCROLL),
        caps_lock: Some(is_on(VK_CAPITAL)),
    }
}

/// Whether the programs here get this event. All input of the computer waits for the answer.
fn passes(input: Input, extra: usize) -> bool {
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
}
