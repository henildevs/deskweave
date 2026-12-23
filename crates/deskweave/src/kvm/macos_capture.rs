// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: mac-helper/Sources/macshare-helper/Capture.swift

//! Input capture on a Mac: a tap that sees the events before the programs do. What to do with each
//! of them is decided in `mac_core.rs`.
//!
//! The thread of a tap only runs its loop. Making and ending taps, holding the pointer and giving it
//! back happen on the thread of the daemon. One exception: when the daemon hangs, the tap gives the
//! mouse back itself.

use std::ffi::{CStr, c_void};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use core_foundation::base::{CFType, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::mach_port::{CFMachPort, CFMachPortInvalidate, CFMachPortRef};
use core_foundation::runloop::{
    CFRunLoop, CFRunLoopSource, CFRunLoopWakeUp, kCFRunLoopDefaultMode,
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
use super::mac_core::{self, Core, Input, MOVED, Tap};
use super::macos::{MARK, displays, may_control, pointer};
use super::receiver::Edge;
use super::service::wait_deadline;
use crate::autorelease;
use crate::features::Reason;

/// While driving: how often to look for what no event tells, such as the locked screen.
const LOOK_EVERY: Duration = Duration::from_secs(2);
/// While driving and in motion: how often to look whether the pointer still stands where it was put.
const PLACE_EVERY: Duration = Duration::from_millis(100);

const AT_HID: u32 = 0;
const FIRST: u32 = 0;
const ONLY_LOOK: u32 = 1;
const HID_STATE: i32 = 1;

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
    fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
    fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
    fn CGSetLocalEventsSuppressionInterval(seconds: f64) -> i32;
    fn CGSessionCopyCurrentDictionary() -> CFDictionaryRef;
}

/// What the daemon and the thread of the tap both use.
struct Shared {
    core: Mutex<Core>,
    wake: Notify,
    /// The system counts hiding and showing. Who clears this shows the pointer, so it is shown once.
    is_hidden: AtomicBool,
}

impl Shared {
    /// Nobody holds it across a call into the system.
    fn core(&self) -> MutexGuard<'_, Core> {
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
        if self.is_hidden.swap(false, Ordering::AcqRel) {
            let _ = CGDisplay::main().show_cursor();
        }
    }
}

/// A tap and its thread. Both end with it.
struct EventTap {
    kind: Tap,
    port: CFMachPort,
    run_loop: Arc<OnceLock<CFRunLoop>>,
}

/// The source of a loop may be made on one thread and added on another.
struct Source(CFRunLoopSource);
// SAFETY: Core Foundation counts and locks its own objects, and the daemon does not use this one.
unsafe impl Send for Source {}

impl EventTap {
    fn open(kind: Tap, shared: &Arc<Shared>) -> Result<Self, Reason> {
        let (options, events) = match kind {
            Tap::Moves => (ONLY_LOOK, 1 << MOVED),
            // Without gestures and media keys: nobody asks for them.
            Tap::Look => (ONLY_LOOK, 0x0E40_1CFE),
            Tap::Keep => (0, u64::MAX),
        };
        let user = Arc::as_ptr(shared).cast_mut().cast();
        // SAFETY: the callback has the right signature. `shared` lives as long as the thread, and
        // only the loop of that thread calls it.
        let port = unsafe { CGEventTapCreate(AT_HID, FIRST, options, events, on_event, user) };
        if port.is_null() {
            return Err(why_not().map_or_else(
                || Reason::new("not_possible", "macOS gives no event tap"),
                |(why, text)| Reason::new(why, text),
            ));
        }
        // SAFETY: it is not null, and ours.
        let port = unsafe { CFMachPort::wrap_under_create_rule(port) };
        let tap = Self {
            kind,
            port,
            run_loop: Arc::default(),
        };
        let source = tap.port.create_runloop_source(0);
        let source = source.map_err(|()| Reason::new("not_possible", "no source for the tap"))?;
        let (source, run_loop) = (Source(source), Arc::clone(&tap.run_loop));
        let shared = Arc::clone(shared);
        let thread = std::thread::Builder::new()
            .name("kvm-tap".to_owned())
            .stack_size(256 * 1024);
        thread
            .spawn(move || {
                let (source, _shared) = (source, shared);
                let here = CFRunLoop::get_current();
                // First this: whoever ends the tap from now on wakes the loop. Whoever did it before
                // has made the source invalid, and a loop without a source ends at once.
                let _ = run_loop.set(here.clone());
                // SAFETY: a constant of the framework.
                here.add_source(&source.0, unsafe { kCFRunLoopDefaultMode });
                CFRunLoop::run_current();
            })
            .map_err(|e| Reason::from(e.to_string()))?;
        Ok(tap)
    }

    fn is_on(&self) -> bool {
        // SAFETY: the port lives as long as `self`.
        unsafe { CGEventTapIsEnabled(self.port.as_concrete_TypeRef()) }
    }
}

impl Drop for EventTap {
    fn drop(&mut self) {
        // SAFETY: the port and the loop are alive, and these may be called from any thread.
        unsafe {
            CGEventTapEnable(self.port.as_concrete_TypeRef(), false);
            CFMachPortInvalidate(self.port.as_concrete_TypeRef());
            // Its last source is gone, but it would notice that only when it wakes.
            if let Some(run_loop) = self.run_loop.get() {
                CFRunLoopWakeUp(run_loop.as_concrete_TypeRef());
            }
        }
    }
}

/// The system calls it for each event, on the thread of the tap.
unsafe extern "C" fn on_event(
    _proxy: *mut c_void,
    kind: u32,
    event: CGEventRef,
    user: *mut c_void,
) -> CGEventRef {
    // SAFETY: `EventTap::open` gave this address, and its thread keeps the data alive.
    let shared = unsafe { &*user.cast_const().cast::<Shared>() };
    let pass = autorelease::within(|| {
        let now = Instant::now();
        // SAFETY: an event of the system, valid until this returns.
        let input = unsafe { read(kind, event) };
        let wants_displays = shared.core().wants_displays(&input, now);
        if wants_displays {
            let displays = displays();
            shared.core().set_displays(displays, now);
        }
        let answer = shared.core().event(&input, now);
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
            ours: whole(42) == MARK,
            at: (at.x, at.y),
            delta: (whole(4), whole(5)),
            flags: CGEventGetFlags(event),
            key: whole(9) as u16,
            repeat: whole(8) != 0,
            button: whole(3),
            scroll,
            smooth,
            runs_out: whole(123) != 0,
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
fn why_not() -> Option<(&'static str, &'static str)> {
    if !may_control() {
        return Some((
            "no_permission",
            "the Accessibility permission of macOS is missing",
        ));
    }
    // SAFETY: takes nothing, and what it returns is ours.
    let session = unsafe { CGSessionCopyCurrentDictionary() };
    if session.is_null() {
        return Some(("not_possible", "nobody is logged in at the screen"));
    }
    // SAFETY: it is not null, and ours.
    let session: CFDictionary<CFString, CFType> =
        unsafe { CFDictionary::wrap_under_create_rule(session) };
    let is = |key: &'static str| {
        let value = session.find(CFString::from_static_string(key));
        let value = value.and_then(|value| value.downcast::<CFBoolean>());
        value.map(bool::from)
    };
    if is("kCGSSessionOnConsoleKey") == Some(false) {
        return Some(("not_possible", "another user is at the screen"));
    }
    if is("CGSSessionScreenIsLocked") == Some(true) {
        return Some(("not_possible", "the screen is locked"));
    }
    // It is there when something of this program has loaded the parts for windows, as the clipboard does.
    let is_secure = function(c"IsSecureEventInputEnabled").is_some_and(|f| {
        // SAFETY: `Boolean IsSecureEventInputEnabled(void)`.
        unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> u8>(f)() != 0 }
    });
    is_secure.then_some((
        "password_field",
        "somebody types a password on this Mac, and macOS keeps the keys for that program",
    ))
}

pub struct MacCapture {
    shared: Arc<Shared>,
    tap: Option<EventTap>,
    source: CGEventSource,
    /// Where the pointer is held while driving.
    middle: (f64, f64),
    look_at: Instant,
    place_at: Instant,
}

impl MacCapture {
    pub fn open() -> Result<Self, Reason> {
        if !may_control() {
            let text = "the Accessibility permission of macOS is missing";
            return Err(Reason::new("no_permission", text));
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
                is_hidden: AtomicBool::new(false),
            }),
            tap: None,
            source,
            middle: (0.0, 0.0),
            look_at: now,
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
        self.fix_tap()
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
            if let Some(kind) = wanted {
                self.tap = Some(EventTap::open(kind, &self.shared)?);
            }
        }
        Ok(())
    }

    pub fn start(&mut self) -> Result<(), Reason> {
        if let Some((why, text)) = why_not() {
            return Err(Reason::new(why, text));
        }
        self.shared.core().prepare();
        if let Err(e) = self.fix_tap() {
            self.shared.core().give_up();
            // The one that waits for a push.
            self.fix_tap()?;
            return Err(e);
        }
        // SAFETY: both take numbers and only answer.
        let is_key_down = |key: &u16| unsafe { CGEventSourceKeyState(HID_STATE, *key) };
        let is_button_down = |n: &u32| unsafe { CGEventSourceButtonState(HID_STATE, *n) };
        let keys = (0..0x80).filter(is_key_down).map(mac_core::key);
        let buttons = (0..5).filter(is_button_down);
        let down: Vec<_> = keys
            .chain(buttons.map(|n| mac_core::button(n.into())))
            .collect();
        self.shared.core().begin(down);
        let screen = CGDisplay::main().bounds();
        self.middle = (
            (screen.origin.x + screen.size.width / 2.0).floor(),
            (screen.origin.y + screen.size.height / 2.0).floor(),
        );
        self.hold();
        let now = Instant::now();
        (self.look_at, self.place_at) = (now + LOOK_EVERY, now + PLACE_EVERY);
        Ok(())
    }

    /// The mouse does not move the pointer any more, and nobody sees it.
    fn hold(&self) {
        let _ = CGDisplay::associate_mouse_and_mouse_cursor_position(false);
        if !self.shared.is_hidden.swap(true, Ordering::AcqRel) {
            let _ = CGDisplay::main().hide_cursor();
        }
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
            let (captured, is_driving, is_dead, has_left, leaves_at) = {
                let mut core = self.shared.core();
                (
                    core.pop(),
                    core.is_driving(),
                    core.is_dead,
                    core.has_left(now),
                    core.leaves_at(),
                )
            };
            if let Some(captured) = captured {
                if is_driving && now >= self.place_at && matches!(captured, Captured::Motion { .. })
                {
                    self.place_at = now + PLACE_EVERY;
                    if !self.is_in_the_middle() {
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
            if is_driving && now >= self.look_at {
                self.look_at = now + LOOK_EVERY;
                if let Some((_, text)) = why_not() {
                    return Captured::Lost(text);
                }
                if !self.tap.as_ref().is_some_and(EventTap::is_on) {
                    return Captured::Lost("macOS turned the capture off");
                }
            }
            let deadline = if is_driving {
                Some(self.look_at)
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
        if self.shared.core().leaves_at().is_none() {
            return;
        }
        tokio::task::spawn_local(async move {
            loop {
                let (has_left, leaves_at) = {
                    let mut core = self.shared.core();
                    (core.has_left(Instant::now()), core.leaves_at())
                };
                if has_left {
                    // The tap ends here.
                    drop(self.tap.take());
                    return;
                }
                tokio::select! {
                    () = self.shared.wake.notified() => {}
                    () = wait_deadline(leaves_at) => {}
                }
            }
        });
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

    use super::*;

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
            assert!(!capture.shared.is_hidden.load(Ordering::Relaxed));
        }
        is_over.store(true, Ordering::Relaxed);
        mover.join().expect("mover");
        assert!(moves > 140, "{moves}");
        // Each thread keeps a share until its loop has ended.
        capture.tap = None;
        let end = Instant::now() + Duration::from_secs(5);
        while Arc::strong_count(&capture.shared) > 1 {
            assert!(Instant::now() < end, "a thread of a tap goes on");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn a_daemon_that_hangs_gives_the_mouse_back() {
        let Some((mut capture, rt)) = open() else {
            return;
        };
        capture.start().map_err(|e| e.text).expect("start");
        let begin = Instant::now();
        // Nobody calls `next`.
        while capture.shared.is_hidden.load(Ordering::Relaxed) {
            assert!(begin.elapsed() < Duration::from_secs(5), "still taken");
            move_a_bit(300.0);
        }
        assert!(begin.elapsed() >= STUCK_AT_LEAST, "{:?}", begin.elapsed());
        move_a_bit(321.0);
        std::thread::sleep(Duration::from_millis(50));
        let at = pointer(&capture.source).expect("pointer");
        assert!((at.0 - 321.0).abs() < 2.0, "{at:?}");
        let next = rt.block_on(capture.next());
        assert!(matches!(next, Captured::Lost(_)), "{next:?}");
    }

    const STUCK_AT_LEAST: Duration = Duration::from_millis(1500);
}
