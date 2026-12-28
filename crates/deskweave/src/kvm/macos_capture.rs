// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: mac-helper/Sources/macshare-helper/Capture.swift

//! Input capture on a Mac: a tap that sees the events before the programs do. What to do with each
//! of them is decided in `mac_core.rs`.
//!
//! The thread of a tap only runs its loop. Making and ending taps, holding the pointer and giving it
//! back happen on the thread of the daemon. One exception: when the daemon hangs, the tap gives the
//! mouse back itself.

use std::ffi::{CStr, c_void};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use core_foundation::base::TCFType;
use core_foundation::boolean::CFBoolean;
use core_foundation::mach_port::{
    CFMachPort, CFMachPortInvalidate, CFMachPortIsValid, CFMachPortRef,
};
use core_foundation::runloop::{
    CFRunLoop, CFRunLoopSource, CFRunLoopSourceContext, CFRunLoopSourceCreate,
    CFRunLoopSourceSignal, CFRunLoopWakeUp, kCFRunLoopDefaultMode,
};
use core_foundation::string::{CFString, CFStringRef};
use core_graphics::display::CGDisplay;
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use core_graphics::geometry::CGPoint;
use core_graphics::sys::CGEventRef;
use log::debug;
use tokio::sync::Notify;

use super::capture::{Captured, Watch};
use super::crossing::landing_point;
use super::hold_core::RELEASE_WAIT;
use super::mac_core::{Core, Input, MEDIA, Tap};
use super::mac_events::by_place;
use super::macos::{MARK, displays, is_iso, media_key, no_permission, pointer};
use super::receiver::Edge;
#[cfg(feature = "drag")]
use super::{carry, mac_core::LEFT_DOWN, mac_drag};
use crate::autorelease;
use crate::features::Reason;
use crate::mac_session::Session;
use crate::task::wait_deadline;

/// While driving: how often to look for what no event tells, such as the locked screen.
const LOOK_EVERY: Duration = Duration::from_secs(2);
/// The same before input is passed on: after a pause at once, and no wake-up is needed for it.
const LOOK_WITH_INPUT: Duration = Duration::from_millis(250);
/// While driving and in motion: how often to look whether the pointer still stands where it was put.
const PLACE_EVERY: Duration = Duration::from_millis(100);

/// For so long a tap that kept events still answers after its end. The system may be sending it an event just then, and
/// one without an answer is lost: somebody types here and the letter does not come, or a key stays down. The latest one
/// came 88 ms after the end.
const LAST_EVENTS: Duration = Duration::from_secs(1);
/// The thread of a tap that kept events turns it off in less than a millisecond. If it hangs, nobody can type here, and
/// macOS itself turns the tap off only after a second.
const TURN_OFF_WAIT: Duration = Duration::from_millis(200);

const AT_HID: u32 = 0;
const FIRST: u32 = 0;
const ONLY_LOOK: u32 = 1;

type Callback = unsafe extern "C" fn(*mut c_void, u32, CGEventRef, *mut c_void) -> CGEventRef;

// The taps of the crate `core-graphics` free what the callback uses while it may still run, and do
// not know gestures and media keys.
#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn CGEventTapCreate(
        location: u32,
        place: u32,
        options: u32,
        events: u64,
        callback: Callback,
        user: *mut c_void,
    ) -> CFMachPortRef;
    fn CGEventTapEnable(tap: CFMachPortRef, enable: bool);
    fn CGEventTapIsEnabled(tap: CFMachPortRef) -> bool;
    fn CGEventGetFlags(event: CGEventRef) -> u64;
    fn CGEventGetLocation(event: CGEventRef) -> CGPoint;
    fn CGEventGetIntegerValueField(event: CGEventRef, field: u32) -> i64;
    fn CGEventGetDoubleValueField(event: CGEventRef, field: u32) -> f64;
    fn CGSetLocalEventsSuppressionInterval(seconds: f64) -> i32;
    fn CGCursorIsVisible() -> u32;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

fn is_visible() -> bool {
    // SAFETY: takes nothing and only answers.
    unsafe { CGCursorIsVisible() != 0 }
}

/// What the daemon and the thread of the tap both use.
pub(super) struct Shared {
    core: Mutex<Core>,
    wake: Notify,
    /// The system counts hiding and showing. Held while the pointer is hidden or shown.
    is_hidden: Mutex<bool>,
}

impl Shared {
    /// Nobody holds it across a call into the system.
    pub(super) fn core(&self) -> MutexGuard<'_, Core> {
        self.core.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The mouse moves the pointer again, which comes in at `position` of `edge`. Each step is taken
    /// also if the one before failed, and connecting comes first: without it nobody can do anything.
    fn give_back(&self, (edge, position): (Edge, f64)) {
        let _ = CGDisplay::associate_mouse_and_mouse_cursor_position(true);
        // Always: while events are kept the motion adds up, and the pointer would jump by it.
        if let Some((x, y)) = landing_point(&displays(), edge, position) {
            let _ = CGDisplay::warp_mouse_cursor_position(CGPoint::new(x.into(), y.into()));
        }
        let mut is_hidden = self.is_hidden();
        if std::mem::take(&mut *is_hidden) {
            let _ = CGDisplay::main().show_cursor();
        }
    }

    fn is_hidden(&self) -> MutexGuard<'_, bool> {
        self.is_hidden
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// What the callback of one tap gets.
struct Listener {
    shared: Arc<Shared>,
    /// The system says that a tap is turned off also when we end it, and that may come so late that the
    /// next one drives already.
    is_over: AtomicBool,
    /// Held to end the port, and to turn the tap off from another thread: macOS crashes when both happen at once.
    port: Mutex<()>,
}

/// A tap and its thread. Both end with it.
struct EventTap {
    kind: Tap,
    listener: Arc<Listener>,
    port: CFMachPort,
    /// A signal for the thread.
    end: CFRunLoopSource,
    run_loop: Arc<OnceLock<CFRunLoop>>,
}

/// All may be made on one thread and used on another.
struct Parts(CFMachPort, CFRunLoopSource, CFRunLoopSource);
// SAFETY: Core Foundation counts and locks its own objects.
unsafe impl Send for Parts {}

struct Port(CFMachPort);
// SAFETY: the same.
unsafe impl Send for Port {}

impl EventTap {
    fn open(kind: Tap, shared: &Arc<Shared>) -> Result<Self, Reason> {
        let options = if kind == Tap::Keep { 0 } else { ONLY_LOOK };
        let listener = Arc::new(Listener {
            shared: Arc::clone(shared),
            is_over: AtomicBool::new(false),
            port: Mutex::new(()),
        });
        let user = Arc::as_ptr(&listener).cast_mut().cast();
        // SAFETY: the callback has the right signature. `listener` lives as long as the thread, and
        // only the loop of that thread calls it.
        let port =
            unsafe { CGEventTapCreate(AT_HID, FIRST, options, kind.events(), on_event, user) };
        if port.is_null() {
            let unknown = || Reason::new("not_possible", "macOS gives no event tap");
            return Err(why_not().unwrap_or_else(unknown));
        }
        // SAFETY: it is not null, and ours.
        let port = unsafe { CFMachPort::wrap_under_create_rule(port) };
        // Else the system goes on waiting for an answer of the tap.
        // SAFETY: the port is alive, and no loop has it.
        let give_up =
            |port: &CFMachPort| unsafe { CFMachPortInvalidate(port.as_concrete_TypeRef()) };
        let source = port.create_runloop_source(0).map_err(|()| {
            give_up(&port);
            Reason::new("not_possible", "no source for the tap")
        })?;
        let mut stop = CFRunLoopSourceContext {
            version: 0,
            info: null_mut(),
            retain: None,
            release: None,
            copyDescription: None,
            equal: None,
            hash: None,
            schedule: None,
            cancel: None,
            perform: stop_here,
        };
        // SAFETY: `stop` is copied. Without memory for it the program ends.
        let end = unsafe {
            CFRunLoopSource::wrap_under_create_rule(CFRunLoopSourceCreate(null(), 0, &mut stop))
        };
        let tap = Self {
            kind,
            listener: Arc::clone(&listener),
            port,
            end,
            run_loop: Arc::default(),
        };
        let parts = Parts(tap.port.clone(), source, tap.end.clone());
        let run_loop = Arc::clone(&tap.run_loop);
        let thread = std::thread::Builder::new()
            .name("kvm-tap".to_owned())
            .stack_size(256 * 1024);
        thread
            .spawn(move || {
                let (Parts(port, source, end), listener) = ({ parts }, listener);
                let here = CFRunLoop::get_current();
                // SAFETY: a constant of the framework.
                let mode = unsafe { kCFRunLoopDefaultMode };
                here.add_source(&source, mode);
                here.add_source(&end, mode);
                // A signal from before this is not forgotten: the loop then ends at once.
                let _ = run_loop.set(here);
                CFRunLoop::run_current();
                // From here on every event passes (`is_over`). The tap is turned off here and not by another thread, and
                // its source has to stay: else macOS loses the event that is on its way to us.
                // SAFETY: the port is alive.
                unsafe { CGEventTapEnable(port.as_concrete_TypeRef(), false) };
                // If macOS says that the permission is gone, the tap goes at once. It may go on saying that we have it, so
                // this is not certain. What counts is that the tap is off by now.
                if kind == Tap::Keep && no_permission().is_none() {
                    CFRunLoop::run_in_mode(mode, LAST_EVENTS, false);
                }
                // Here, where no callback can run any more: what the system does with the tap after
                // a callback is not documented.
                listener.end(&port);
            })
            .map_err(|e| {
                give_up(&tap.port);
                Reason::from(e.to_string())
            })?;
        Ok(tap)
    }

    fn is_on(&self) -> bool {
        // SAFETY: the port lives as long as `self`.
        unsafe { CGEventTapIsEnabled(self.port.as_concrete_TypeRef()) }
    }

    /// The daemon does not wait for it, and it needs no runtime: a tap also ends when the daemon does.
    fn turn_off_if_it_hangs(&self) {
        let (port, listener) = (Port(self.port.clone()), Arc::clone(&self.listener));
        let wait = move || {
            let port = { port }.0;
            std::thread::sleep(TURN_OFF_WAIT);
            // Most of the time it is off already, and this changes nothing. Else an event on its way may be lost now. That is
            // better than no key at all.
            listener.turn_off(&port);
        };
        let thread = std::thread::Builder::new()
            .name("kvm-tap-off".to_owned())
            .stack_size(256 * 1024);
        if thread.spawn(wait).is_err() {
            self.listener.turn_off(&self.port);
        }
    }
}

impl Listener {
    /// The thread of the tap, when no callback can run any more.
    fn end(&self, port: &CFMachPort) {
        let _alone = self.port.lock();
        // SAFETY: the port is alive.
        unsafe { CFMachPortInvalidate(port.as_concrete_TypeRef()) };
    }

    /// From another thread than that of the tap, which may have ended it: then the number of the port may belong to
    /// another one.
    fn turn_off(&self, port: &CFMachPort) {
        let _alone = self.port.lock();
        // SAFETY: the port is alive, and nobody ends it meanwhile.
        unsafe {
            if CFMachPortIsValid(port.as_concrete_TypeRef()) != 0 {
                CGEventTapEnable(port.as_concrete_TypeRef(), false);
            }
        }
    }
}

impl Drop for EventTap {
    fn drop(&mut self) {
        self.listener.is_over.store(true, Ordering::Relaxed);
        // Its thread turns it off and ends it.
        // SAFETY: both are alive, and these may be called from any thread.
        unsafe {
            CFRunLoopSourceSignal(self.end.as_concrete_TypeRef());
            // If it is not there yet, the thread sees the signal when it begins.
            if let Some(run_loop) = self.run_loop.get() {
                CFRunLoopWakeUp(run_loop.as_concrete_TypeRef());
            }
        }
        // One that only looks holds nothing up.
        if self.kind == Tap::Keep {
            self.turn_off_if_it_hangs();
        }
    }
}

extern "C" fn stop_here(_: *const c_void) {
    CFRunLoop::get_current().stop();
}

/// The system calls it for each event, on the thread of the tap.
unsafe extern "C" fn on_event(
    _proxy: *mut c_void,
    kind: u32,
    event: CGEventRef,
    user: *mut c_void,
) -> CGEventRef {
    // What we posted for another computer is no input.
    // SAFETY: an event of the system, valid until this returns. 42 is what its sender wrote on it.
    if !event.is_null() && unsafe { CGEventGetIntegerValueField(event, 42) } == MARK {
        return event;
    }
    // SAFETY: `EventTap::open` gave this address, and its thread keeps the data alive.
    let listener = unsafe { &*user.cast_const().cast::<Listener>() };
    let shared = &listener.shared;
    let pass = autorelease::within(|| {
        let now = Instant::now();
        // SAFETY: an event of the system, valid until this returns.
        #[cfg_attr(not(feature = "drag"), allow(unused_mut))]
        let mut input = unsafe { read(kind, event) };
        // Not later: the count can change right after the first motion.
        #[cfg(feature = "drag")]
        if kind == LEFT_DOWN && shared.core().tap() == Some(Tap::Drags) {
            input.count = mac_drag::count_at_press();
        }
        let wants_displays = shared.core().wants_displays(&input, now);
        if wants_displays {
            let displays = displays();
            shared.core().set_displays(displays, now);
        }
        let answer = {
            let mut core = shared.core();
            // Asked under the lock: `begin` takes it after the tap before has ended.
            if listener.is_over.load(Ordering::Relaxed) {
                return true;
            }
            core.event(&input, now)
        };
        if let Some(place) = answer.home {
            shared.give_back(place);
        }
        if answer.wake {
            shared.wake.notify_one();
        }
        answer.pass
    });
    if pass { event } else { null_mut() }
}

/// # Safety
/// `event` is valid, or null.
unsafe fn read(kind: u32, event: CGEventRef) -> Input {
    if event.is_null() {
        return Input {
            kind,
            ..Input::default()
        };
    }
    // SAFETY: the event is valid. A field that its kind does not have is 0. The numbers are those of
    // `CGEventField`.
    unsafe {
        let whole = |field| CGEventGetIntegerValueField(event, field);
        let real = |field| CGEventGetDoubleValueField(event, field);
        let at = CGEventGetLocation(event);
        let smooth = whole(88) != 0;
        // macOS counts up and to the left.
        let scroll = match smooth {
            true => (-real(96), -real(97)),
            false => (-(whole(11) as f64), -(whole(12) as f64)),
        };
        Input {
            kind,
            at: (at.x, at.y),
            delta: (whole(4), whole(5)),
            flags: CGEventGetFlags(event),
            // Of the keyboard that it came from.
            key: by_place(whole(9) as u16, || is_iso(whole(10))),
            repeat: whole(8) != 0,
            media: (kind == MEDIA).then(|| media_key(event)).flatten(),
            button: whole(3),
            scroll,
            smooth,
            runs_out: whole(123) != 0,
            count: None,
        }
    }
}

/// A function that is not in every system, or not public.
fn function(name: &CStr) -> Option<*mut c_void> {
    // SAFETY: a name that ends with 0. It only looks among what is loaded.
    let found = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
    (!found.is_null()).then_some(found)
}

/// Without this a program without a window cannot hide the pointer. TwinDesk, Synergy and Barrier use
/// the same. If a later macOS does not have it, the pointer stays visible in the middle.
fn may_hide_in_background() {
    type Connection = unsafe extern "C" fn() -> i32;
    type Set = unsafe extern "C" fn(i32, i32, CFStringRef, *const c_void) -> i32;
    let (Some(connection), Some(set)) = (
        function(c"_CGSDefaultConnection"),
        function(c"CGSSetConnectionProperty"),
    ) else {
        return debug!("kvm: this macOS does not let the pointer be hidden");
    };
    let name = CFString::from_static_string("SetsCursorInBackground");
    // SAFETY: the signatures are those that TwinDesk calls. All arguments outlive the call.
    unsafe {
        let connection = std::mem::transmute::<*mut c_void, Connection>(connection)();
        let set = std::mem::transmute::<*mut c_void, Set>(set);
        let yes = CFBoolean::true_value();
        set(
            connection,
            connection,
            name.as_concrete_TypeRef(),
            yes.as_CFTypeRef(),
        );
    }
}

/// Why the input of this Mac cannot be taken now.
pub fn why_not() -> Option<Reason> {
    if let Some(reason) = no_permission() {
        return Some(reason);
    }
    let not_possible = |text| Some(Reason::new("not_possible", text));
    let Some(session) = Session::current() else {
        return not_possible("nobody is logged in at the screen");
    };
    if session.is("kCGSSessionOnConsoleKey") == Some(false) {
        return not_possible("another user is at the screen");
    }
    if session.is("CGSSessionScreenIsLocked") == Some(true) {
        return not_possible("the screen is locked");
    }
    // SAFETY: takes nothing and only answers.
    let is_secure = unsafe { IsSecureEventInputEnabled() != 0 };
    let text = "somebody types a password on this Mac, and macOS keeps the keys for that program";
    is_secure.then(|| Reason::new("password_field", text))
}

pub struct MacCapture {
    shared: Arc<Shared>,
    tap: Option<EventTap>,
    source: CGEventSource,
    /// Where the pointer is held while driving.
    middle: (f64, f64),
    looked_at: Instant,
    place_at: Instant,
}

impl MacCapture {
    pub fn open() -> Result<Self, Reason> {
        if let Some(reason) = no_permission() {
            return Err(reason);
        }
        let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState)
            .map_err(|()| Reason::new("not_possible", "macOS gives no event source"))?;
        // Else the mouse stands still for a moment after the pointer was put somewhere.
        // SAFETY: takes a number and keeps nothing.
        unsafe { CGSetLocalEventsSuppressionInterval(0.0) };
        may_hide_in_background();
        let now = Instant::now();
        Ok(Self {
            shared: Arc::new(Shared {
                core: Mutex::default(),
                wake: Notify::new(),
                is_hidden: Mutex::default(),
            }),
            tap: None,
            source,
            middle: (0.0, 0.0),
            looked_at: now,
            place_at: now,
        })
    }

    pub fn watch(&mut self, watch: &Watch) -> Result<(), Reason> {
        self.shared.core().watch(watch);
        self.fix_tap()
    }

    /// The system does not always tell that it has turned the tap off.
    pub fn look(&mut self) -> Result<(), Reason> {
        // While driving, `next` looks.
        if self.shared.core().is_driving() {
            return Ok(());
        }
        // Without it a tap that only looks may go on, and no push would lead anywhere.
        no_permission().map_or_else(|| self.fix_tap(), Err)
    }

    /// Makes the tap that is needed now, if it is not there or does not work any more.
    fn fix_tap(&mut self) -> Result<(), Reason> {
        let wanted = {
            let mut core = self.shared.core();
            core.is_dead = false;
            core.tap()
        };
        let has = self.tap.as_ref().filter(|tap| tap.is_on());
        if has.map(|tap| tap.kind) != wanted {
            self.tap = None;
            // Between two taps nobody looks.
            self.shared.core().count = None;
            if let Some(kind) = wanted {
                self.tap = Some(EventTap::open(kind, &self.shared)?);
            }
        }
        Ok(())
    }

    pub fn start(&mut self) -> Result<(), Reason> {
        if let Some(reason) = why_not() {
            return Err(reason);
        }
        self.shared.core().prepare();
        if let Err(e) = self.fix_tap() {
            self.shared.core().give_up();
            // The one that waits for a push.
            self.fix_tap()?;
            return Err(e);
        }
        self.shared.core().begin();
        let screen = CGDisplay::main().bounds();
        self.middle = (
            (screen.origin.x + screen.size.width / 2.0).floor(),
            (screen.origin.y + screen.size.height / 2.0).floor(),
        );
        self.hold();
        let now = Instant::now();
        (self.looked_at, self.place_at) = (now, now + PLACE_EVERY);
        Ok(())
    }

    #[cfg(feature = "drag")]
    pub fn drags(&self) -> Arc<dyn carry::System> {
        Arc::clone(&self.shared) as _
    }

    /// The mouse does not move the pointer any more, and nobody sees it.
    fn hold(&self) {
        let _ = CGDisplay::associate_mouse_and_mouse_cursor_position(false);
        let mut is_hidden = self.shared.is_hidden();
        if !std::mem::replace(&mut *is_hidden, true) {
            let _ = CGDisplay::main().hide_cursor();
        } else if is_visible() {
            // A program that comes to the front shows it again. First one `show`: hiding is counted, and coming home shows
            // it only once.
            let _ = CGDisplay::main().show_cursor();
            let _ = CGDisplay::main().hide_cursor();
        }
        drop(is_hidden);
        let middle = CGPoint::new(self.middle.0, self.middle.1);
        let _ = CGDisplay::warp_mouse_cursor_position(middle);
        // This may have been so slow that the tap has given the mouse back meanwhile.
        let left = {
            let core = self.shared.core();
            (!core.is_driving()).then(|| core.left())
        };
        if let Some(place) = left {
            self.shared.give_back(place);
        }
    }

    pub fn stop(&mut self, edge: Edge, position: f64) {
        let drove = self.shared.core().leave(Instant::now());
        if drove {
            self.shared.give_back((edge, position));
        }
        // `next` or `close` ends the tap when nothing is held any more.
        self.shared.wake.notify_one();
    }

    pub async fn next(&mut self) -> Captured {
        loop {
            let now = Instant::now();
            let (is_driving, is_dead, has_left, leaves_at, captured) = {
                let mut core = self.shared.core();
                let captured = core.pop();
                (
                    core.is_driving(),
                    core.is_dead,
                    // It says so once.
                    captured.is_none() && core.has_left(now),
                    core.leaves_at(),
                    captured,
                )
            };
            if let Some(captured) = captured {
                if is_driving && now >= self.looked_at + LOOK_WITH_INPUT {
                    self.looked_at = now;
                    if let Some(reason) = why_not() {
                        return Captured::Lost(reason);
                    }
                }
                if is_driving && now >= self.place_at && matches!(captured, Captured::Motion { .. })
                {
                    self.place_at = now + PLACE_EVERY;
                    if !self.is_in_the_middle() || is_visible() {
                        self.hold();
                    }
                }
                return captured;
            }
            if (has_left || is_dead)
                && let Err(e) = self.fix_tap()
            {
                return Captured::Closed(e);
            }
            if is_driving && now >= self.looked_at + LOOK_EVERY {
                self.looked_at = now;
                if let Some(reason) = why_not() {
                    return Captured::Lost(reason);
                }
                if !self.tap.as_ref().is_some_and(EventTap::is_on) {
                    return Captured::Lost("macOS turned the capture off".into());
                }
            }
            let deadline = if is_driving {
                Some(self.looked_at + LOOK_EVERY)
            } else {
                leaves_at
            };
            tokio::select! {
                () = self.shared.wake.notified() => {}
                () = wait_deadline(deadline) => {}
            }
        }
    }

    fn is_in_the_middle(&self) -> bool {
        pointer(&self.source).is_none_or(|(x, y)| {
            (x - self.middle.0).abs() <= 1.0 && (y - self.middle.1).abs() <= 1.0
        })
    }

    /// Gives everything back, but what is still held only when it is let go.
    pub fn close(mut self) {
        let (edge, position) = self.shared.core().left();
        self.stop(edge, position);
        self.shared.core().watch(&Watch::default());
        if self.shared.core().leaves_at().is_some() {
            // `next` ends the tap when nothing is held any more.
            let wait = async move {
                loop {
                    self.next().await;
                }
            };
            crate::task::spawn(tokio::time::timeout(RELEASE_WAIT, wait));
        }
    }
}

impl Drop for MacCapture {
    /// Only if nobody has called [`Self::close`].
    fn drop(&mut self) {
        let (edge, position) = self.shared.core().left();
        self.stop(edge, position);
    }
}

// They take the real mouse of the Mac, so they run only when asked: in CI.
#[cfg(test)]
mod tests {
    use core_graphics::event::{
        CGEvent, CGEventTapLocation, CGEventType, CGMouseButton, EventField,
    };

    use super::super::lane::EventKind;
    use super::super::mac_events::MediaKey;
    use super::super::macos::{key_event, media_event};
    use super::*;

    /// Whether the programs here know that this key is held.
    fn is_down(key: u16) -> bool {
        unsafe extern "C" {
            fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
        }
        // SAFETY: takes numbers and only answers. 0 is the state of the session.
        unsafe { CGEventSourceKeyState(0, key) }
    }

    fn press(key: u16, pressed: bool) {
        let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState).expect("source");
        let event = CGEvent::new_keyboard_event(source, key, pressed).expect("event");
        event.post(CGEventTapLocation::HID);
        std::thread::sleep(Duration::from_millis(50));
    }

    fn open() -> Option<(MacCapture, tokio::runtime::Runtime)> {
        if std::env::var("DESKWEAVE_TEST_KVM").as_deref() != Ok("macos") {
            eprintln!("skipped (requires DESKWEAVE_TEST_KVM=macos)");
            return None;
        }
        let mut capture = MacCapture::open().map_err(|e| e.text).expect("open");
        let open = vec![Edge::Right];
        let watch = Watch {
            open,
            ..Watch::default()
        };
        capture.watch(&watch).map_err(|e| e.text).expect("watch");
        let mut rt = tokio::runtime::Builder::new_current_thread();
        Some((capture, rt.enable_time().build().expect("runtime")))
    }

    fn move_a_bit(at: f64) {
        let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState).expect("source");
        let (kind, at) = (CGEventType::MouseMoved, CGPoint::new(at, 200.0));
        let event = CGEvent::new_mouse_event(source, kind, at, CGMouseButton::Left);
        let event = event.expect("event");
        event.set_integer_value_field(EventField::MOUSE_EVENT_DELTA_X, 1);
        event.post(CGEventTapLocation::HID);
        std::thread::sleep(Duration::from_millis(2));
    }

    #[test]
    fn a_tap_that_has_ended_says_nothing_about_the_next_one() {
        for is_over in [true, false] {
            let listener = Listener {
                shared: Arc::new(Shared {
                    core: Mutex::default(),
                    wake: Notify::new(),
                    is_hidden: Mutex::new(false),
                }),
                is_over: AtomicBool::new(is_over),
                port: Mutex::new(()),
            };
            let user = (&raw const listener).cast_mut().cast();
            // 0xFFFF_FFFF: turned off, which comes without an event. Not while driving: it would move the
            // pointer of whoever runs this.
            // SAFETY: `listener` lives until the end of the block.
            unsafe { on_event(null_mut(), u32::MAX, null_mut(), user) };
            assert_eq!(listener.shared.core().is_dead, !is_over);

            listener.shared.core().begin();
            let source = CGEventSource::new(CGEventSourceStateID::Private).expect("source");
            let key = CGEvent::new_keyboard_event(source, 0, true).expect("event");
            let event = std::ptr::from_ref(&*key).cast_mut().cast();
            // SAFETY: the same, and `key` lives as long. 10 is a pressed key; nobody posts it.
            let passed = unsafe { on_event(null_mut(), 10, event, user) };
            assert_eq!(passed.is_null(), !is_over);
        }
    }

    #[test]
    fn taps_come_and_go_while_the_mouse_moves() {
        let Some((mut capture, rt)) = open() else {
            return;
        };
        let is_over = Arc::new(AtomicBool::new(false));
        let ends = Arc::clone(&is_over);
        let mover = std::thread::spawn(move || {
            while !ends.load(Ordering::Relaxed) {
                move_a_bit(300.0);
            }
        });
        let mut moves = 0;
        for _ in 0..150 {
            capture.start().map_err(|e| e.text).expect("start");
            assert!(!is_visible(), "driving");
            let (captured, _) = rt.block_on(async {
                let wait = Duration::from_millis(500);
                let captured = tokio::time::timeout(wait, capture.next()).await;
                capture.stop(Edge::Right, 0.5);
                // It ends the tap, and says nothing: the pointer is not at the edge.
                let wait = Duration::from_millis(5);
                (captured, tokio::time::timeout(wait, capture.next()).await)
            });
            moves += usize::from(matches!(captured, Ok(Captured::Motion { .. })));
            assert_eq!(capture.tap.as_ref().map(|tap| tap.kind), Some(Tap::Moves));
            assert!(is_visible(), "at home");
        }
        is_over.store(true, Ordering::Relaxed);
        mover.join().expect("mover");
        assert!(moves > 140, "{moves}");
        let listener = Arc::clone(&capture.tap.as_ref().expect("tap").listener);
        // Each thread keeps a share until its loop has ended.
        capture.tap = None;
        assert!(listener.is_over.load(Ordering::Relaxed));
        drop(listener);
        let end = Instant::now() + Duration::from_secs(5);
        while Arc::strong_count(&capture.shared) > 1 {
            assert!(Instant::now() < end, "a thread of a tap goes on");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Waits until the programs here know of it. A busy Mac needs longer.
    fn becomes(key: u16, pressed: bool) -> bool {
        let since = Instant::now();
        while is_down(key) != pressed && since.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(1));
        }
        is_down(key) == pressed
    }

    /// The pointer comes home, and the key that somebody presses or lets go waits in the tap that ends then.
    #[test]
    fn a_key_at_the_end_of_a_tap_is_not_lost() {
        let Some((mut capture, _rt)) = open() else {
            return;
        };
        for pressed in [true, false] {
            capture.start().map_err(|e| e.text).expect("start");
            capture.stop(Edge::Right, 0.5);
            let shared = Arc::clone(&capture.shared);
            // The tap cannot answer to the motion, so the key waits behind it.
            let core = shared.core();
            move_a_bit(300.0);
            press(0x00, pressed);
            // What `next` does when nothing is held any more.
            capture.tap = None;
            drop(core);
            let is_there = becomes(0x00, pressed);
            if !is_there {
                press(0x00, false);
            }
            assert!(is_there, "pressed: {pressed}");
        }
    }

    /// The thread of the tap hangs in its callback just when the pointer comes home.
    #[test]
    fn a_tap_that_hangs_does_not_keep_the_keys() {
        /// macOS itself needs a second.
        const SOON: Duration = Duration::from_millis(700);
        let Some((mut capture, _rt)) = open() else {
            return;
        };
        let mut took = Vec::new();
        for _ in 0..10 {
            capture.start().map_err(|e| e.text).expect("start");
            capture.stop(Edge::Right, 0.5);
            let shared = Arc::clone(&capture.shared);
            let core = shared.core();
            move_a_bit(300.0);
            let home = Instant::now();
            capture.tap = None;
            // One that is pressed before the tap is off may be lost, so somebody types on.
            while !is_down(0x00) && home.elapsed() < Duration::from_secs(5) {
                press(0x00, true);
            }
            let after = home.elapsed();
            drop(core);
            // What still waits in the tap passes first.
            std::thread::sleep(Duration::from_millis(200));
            press(0x00, false);
            assert!(becomes(0x00, false), "it stays down");
            // Sooner nobody turns it off: then its thread did not hang, as the motion had passed.
            if after >= TURN_OFF_WAIT {
                took.push(after);
            }
            // GitHub's Macs stand still for longer than this at times.
            if took.len() == 3 || took.last().is_some_and(|took| *took < SOON) {
                break;
            }
        }
        let last = took.last();
        assert!(last.is_some_and(|last| *last < SOON), "no key for {took:?}");
    }

    /// The same as with the key that waits, wherever it is on its way through macOS.
    #[test]
    fn a_key_right_after_coming_home_is_not_lost() {
        const ROUNDS: u32 = 200;
        let Some((mut capture, rt)) = open() else {
            return;
        };
        let post = |pressed| {
            let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState).expect("source");
            let event = CGEvent::new_keyboard_event(source, 0x00, pressed).expect("event");
            event.post(CGEventTapLocation::HID);
        };
        let mut lost = Vec::new();
        for round in 0..ROUNDS {
            capture.start().map_err(|e| e.text).expect("start");
            capture.stop(Edge::Right, 0.5);
            let after = Duration::from_millis(3) * round / ROUNDS;
            let home = Instant::now();
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    while home.elapsed() < after {
                        std::hint::spin_loop();
                    }
                    post(true);
                });
                // It ends the tap.
                let wait = Duration::from_millis(5);
                let _ = rt.block_on(async { tokio::time::timeout(wait, capture.next()).await });
            });
            if !becomes(0x00, true) {
                lost.push(after);
            }
            post(false);
            assert!(becomes(0x00, false), "the tap at home only looks");
        }
        assert!(lost.is_empty(), "{} of {ROUNDS}: {lost:?}", lost.len());
    }

    /// Without the lock macOS ends the program.
    #[test]
    fn a_tap_is_not_turned_off_while_it_ends() {
        let Some((capture, _rt)) = open() else {
            return;
        };
        let listener = Listener {
            shared: Arc::clone(&capture.shared),
            is_over: AtomicBool::new(true),
            port: Mutex::new(()),
        };
        let user = (&raw const listener).cast_mut().cast();
        for round in 0..1000 {
            let events = Tap::Moves.events();
            // SAFETY: `listener` lives longer, and no loop has the port, so nobody calls `on_event`.
            let port = unsafe {
                let port = CGEventTapCreate(AT_HID, FIRST, ONLY_LOOK, events, on_event, user);
                assert!(!port.is_null());
                CFMachPort::wrap_under_create_rule(port)
            };
            let (other, listener, go) = (Port(port.clone()), &listener, &AtomicBool::new(false));
            std::thread::scope(|scope| {
                scope.spawn(move || {
                    let other = { other }.0;
                    while !go.load(Ordering::Acquire) {}
                    listener.turn_off(&other);
                });
                std::thread::sleep(Duration::from_micros(100));
                go.store(true, Ordering::Release);
                let begin = Instant::now();
                while begin.elapsed() < Duration::from_nanos(100) * (round % 40) {}
                listener.end(&port);
            });
        }
    }

    #[test]
    fn a_daemon_that_hangs_gives_the_mouse_back() {
        let Some((mut capture, rt)) = open() else {
            return;
        };
        // An event that comes while it starts waits, too, and a start can take long.
        let begin = Instant::now();
        capture.start().map_err(|e| e.text).expect("start");
        press(0x00, true);
        assert!(!is_down(0x00), "it is for the other computer");
        press(0x00, false);
        // Nobody calls `next`.
        // Not `is_visible`: a program that comes to the front shows the pointer, too.
        while *capture.shared.is_hidden() {
            assert!(begin.elapsed() < Duration::from_secs(5), "still taken");
            move_a_bit(300.0);
        }
        let took = begin.elapsed();
        assert!(
            took >= STUCK_AT_LEAST,
            "{took:?}: {:?}",
            capture.shared.core().pop()
        );
        move_a_bit(321.0);
        std::thread::sleep(Duration::from_millis(50));
        assert!(is_visible(), "at home");
        let at = pointer(&capture.source).expect("pointer");
        assert!((at.0 - 321.0).abs() < 2.0, "{at:?}");
        press(0x00, true);
        // A busy Mac may know it later.
        let since = Instant::now();
        while !is_down(0x00) && since.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let works = is_down(0x00);
        press(0x00, false);
        assert!(works, "the keys are back");
        let next = rt.block_on(capture.next());
        assert!(matches!(next, Captured::Lost(_)), "{next:?}");
    }

    /// As when an app comes to the front. The mouse does not move the pointer out of the middle.
    #[test]
    fn a_pointer_that_is_shown_while_driving_is_hidden_again() {
        let Some((mut capture, rt)) = open() else {
            return;
        };
        capture.start().map_err(|e| e.text).expect("start");
        let _ = CGDisplay::main().show_cursor();
        let begin = Instant::now();
        while !is_visible() {
            assert!(begin.elapsed() < Duration::from_secs(5), "never shown");
            std::thread::sleep(Duration::from_millis(1));
        }
        let begin = Instant::now();
        while is_visible() {
            assert!(begin.elapsed() < Duration::from_secs(5), "it stays");
            let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState).expect("source");
            let at = CGPoint::new(capture.middle.0, capture.middle.1);
            let event =
                CGEvent::new_mouse_event(source, CGEventType::MouseMoved, at, CGMouseButton::Left);
            let event = event.expect("event");
            event.set_integer_value_field(EventField::MOUSE_EVENT_DELTA_X, 1);
            event.post(CGEventTapLocation::HID);
            let wait = Duration::from_millis(20);
            let _ = rt.block_on(async { tokio::time::timeout(wait, capture.next()).await });
        }
        capture.stop(Edge::Right, 0.5);
        std::thread::sleep(Duration::from_millis(50));
        assert!(is_visible(), "at home");
    }

    /// The left button, which is let go also when a test fails.
    #[cfg(feature = "drag")]
    struct Hand;

    #[cfg(feature = "drag")]
    impl Hand {
        fn post(kind: CGEventType, (x, y): (f64, f64)) {
            let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState).expect("source");
            let at = CGPoint::new(x, y);
            let event = CGEvent::new_mouse_event(source, kind, at, CGMouseButton::Left);
            let event = event.expect("event");
            event.set_integer_value_field(EventField::MOUSE_EVENT_DELTA_X, 5);
            event.post(CGEventTapLocation::HID);
        }
    }

    #[cfg(feature = "drag")]
    impl Drop for Hand {
        fn drop(&mut self) {
            Self::post(CGEventType::LeftMouseUp, (300.0, 200.0));
        }
    }

    /// A program that drags files writes them to the pasteboard after the press, and so does this test.
    #[cfg(feature = "drag")]
    #[test]
    fn what_a_drag_at_the_edge_tells() {
        use objc2_app_kit::{
            NSPasteboard, NSPasteboardNameDrag, NSPasteboardTypeFileURL, NSPasteboardTypeString,
        };
        use objc2_foundation::NSString;

        let Some((mut capture, rt)) = open() else {
            return;
        };
        let watch = Watch {
            open: vec![Edge::Right],
            drags: vec![Edge::Right],
            ..Watch::default()
        };
        capture.watch(&watch).map_err(|e| e.text).expect("watch");
        let system = capture.drags();
        let shared = Arc::clone(&capture.shared);
        // GitHub's Macs stand still for more than a second at times.
        let wait = |what: &str, is_done: &dyn Fn() -> bool| {
            let end = Instant::now() + Duration::from_secs(10);
            while !is_done() {
                assert!(Instant::now() < end, "{what}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let write = |kind: &NSString, text: &str| {
            // SAFETY: a constant `NSString` of AppKit.
            let board = NSPasteboard::pasteboardWithName(unsafe { NSPasteboardNameDrag });
            board.clearContents();
            assert!(board.setString_forType(&NSString::from_str(text), kind));
        };
        let middle = (300.0, 200.0);
        let hand = Hand;
        let mut tries = 0;
        let clicks = loop {
            let (_, clicks) = system.button();
            Hand::post(CGEventType::LeftMouseDown, middle);
            // The tap has seen it, and the system has counted it.
            wait("a press", &|| system.button() == (true, clicks + 2));
            // If the Mac stood still just then, the count is not known, and no file may cross.
            if system.counts().is_some() {
                break clicks;
            }
            tries += 1;
            assert!(tries < 5, "the count at the press is never known");
            Hand::post(CGEventType::LeftMouseUp, middle);
            wait("a release", &|| system.button() == (false, clicks + 4));
        };
        let changed = || {
            system
                .counts()
                .is_some_and(|(at_press, now)| at_press != now)
        };
        assert!(!changed(), "nothing is dragged yet");

        let file = tempfile::NamedTempFile::new().expect("a file");
        let path = file.path().to_str().expect("a path");
        // SAFETY: constants of AppKit.
        let (file_url, string) = unsafe { (NSPasteboardTypeFileURL, NSPasteboardTypeString) };
        write(file_url, &format!("file://{path}"));
        assert!(changed());
        assert_eq!(system.files(), [path]);

        let edge = CGDisplay::main().bounds().size.width - 1.0;
        let push = async {
            loop {
                Hand::post(CGEventType::LeftMouseDragged, (edge, 200.0));
                let a_moment = Duration::from_millis(20);
                if let Ok(captured) = tokio::time::timeout(a_moment, capture.next()).await {
                    return captured;
                }
            }
        };
        let push = rt.block_on(async { tokio::time::timeout(Duration::from_secs(10), push).await });
        let Ok(Captured::Push {
            edge,
            position,
            corner: false,
            held,
            ..
        }) = push
        else {
            panic!("{push:?}");
        };
        assert!(edge == Edge::Right && position.is_some() && held.button);

        write(string, "a text");
        assert!(system.files().is_empty());
        drop(hand);
        wait("the release", &|| system.button() == (false, clicks + 4));
        assert!(shared.core().count.is_none());
    }

    /// Needs no permission, so it runs on every Mac.
    #[test]
    fn a_key_is_read_by_its_place_on_the_keyboard() {
        unsafe extern "C" {
            fn CGEventSourceSetKeyboardType(source: *mut c_void, kind: u32);
        }
        let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState).expect("source");
        // `gestaltThirdPartyANSIKbd` and `gestaltThirdPartyISOKbd`.
        for (kind, left_of_1) in [(40, 0x32), (41, 0x0A)] {
            // SAFETY: the source lives, and the call keeps nothing.
            unsafe {
                CGEventSourceSetKeyboardType(std::ptr::from_ref(&*source).cast_mut().cast(), kind)
            };
            let event = key_event(&source, 0x32, true).expect("event");
            let field = |field| event.get_integer_value_field(field);
            assert_eq!(
                (
                    field(EventField::KEYBOARD_EVENT_KEYBOARD_TYPE),
                    field(EventField::KEYBOARD_EVENT_KEYCODE)
                ),
                (kind.into(), left_of_1)
            );
            // SAFETY: the event lives.
            let input = unsafe { read(10, std::ptr::from_ref(&*event).cast_mut().cast()) };
            assert_eq!(input.key, 0x32);
        }
    }

    #[test]
    fn a_media_key_goes_to_the_other_computer() {
        let Some((mut capture, rt)) = open() else {
            return;
        };
        capture.start().map_err(|e| e.text).expect("start");
        for down in [true, false] {
            let volume_up = MediaKey {
                what: 0,
                down,
                repeat: false,
            };
            let event = media_event(volume_up, 0).expect("event");
            event.post(CGEventTapLocation::HID);
            let wait = Duration::from_secs(1);
            let next = rt.block_on(async { tokio::time::timeout(wait, capture.next()).await });
            let (code, pressed) = (115, down);
            let key = Captured::Event(EventKind::Key { code, pressed });
            assert_eq!(next.expect("in time"), key);
        }
    }

    #[test]
    fn a_tap_that_ends_while_driving_is_noticed() {
        let Some((mut capture, rt)) = open() else {
            return;
        };
        capture.start().map_err(|e| e.text).expect("start");
        let tap = capture.tap.as_ref().expect("tap");
        // SAFETY: the port is alive.
        unsafe { CGEventTapEnable(tap.port.as_concrete_TypeRef(), false) };
        let wait = Duration::from_secs(3);
        let next = rt.block_on(async { tokio::time::timeout(wait, capture.next()).await });
        assert!(matches!(next, Ok(Captured::Lost(_))), "{next:?}");
    }

    #[test]
    fn what_is_held_when_the_capture_closes_is_let_go_unseen() {
        let Some((mut capture, rt)) = open() else {
            return;
        };
        capture.start().map_err(|e| e.text).expect("start");
        press(0x00, true);
        let shared = Arc::clone(&capture.shared);
        let local = tokio::task::LocalSet::new();
        local.block_on(&rt, async {
            capture.close();
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(is_visible() && shared.core().leaves_at().is_some());
            press(0x00, false);
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(shared.core().tap().is_none(), "nothing is held any more");
        });
        assert!(!is_down(0x00));
    }

    const STUCK_AT_LEAST: Duration = Duration::from_millis(1500);
}
