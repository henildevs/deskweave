// SPDX-License-Identifier: GPL-3.0-only

use std::ffi::c_void;
use std::time::{Duration, Instant};

use core_foundation::base::TCFType;
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::string::{CFString, CFStringRef};
use core_graphics::display::CGDisplay;
use core_graphics::event::{
    CGEvent, CGEventFlags, CGEventRef, CGEventTapLocation, CGEventType, CGMouseButton, EventField,
    ScrollEventUnit,
};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use core_graphics::geometry::CGPoint;
use core_graphics::sys;
use log::debug;
use objc2::encode::{Encode, Encoding, RefEncode};
use objc2::msg_send;
use objc2::runtime::{AnyClass, AnyObject};

use super::crossing::{at_outer_edge, landing_point};
use super::mac_events::{Hand, MediaKey, Mouse, Post, by_place};
use super::receiver::{Edge, InjectOp, ScreenRect};
use crate::features::Reason;

/// In the user data of each event that we post. Input without it comes from somebody here,
/// or from another program.
pub const MARK: i64 = 0x4457_4b56;

/// Input that a program posts does not keep the display on. The permission is looked at as often.
const AWAKE_EVERY: Duration = Duration::from_secs(1);

/// For so long after an event of ours the pointer is where that put it. macOS tells the place before
/// it for a moment, and the next event would take the motion back.
const PLACED: Duration = Duration::from_millis(100);

/// A Mac that stands still tells the place before it for longer, until it has counted our event. Not longer than this: an
/// event may get lost.
const LATE: Duration = Duration::from_secs(1);

/// Pressed, let go, moved and dragged, with each button. The numbers are those of `CGEventType`.
const OF_THE_MOUSE: [u32; 10] = [1, 2, 3, 4, 5, 6, 7, 25, 26, 27];

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    static kAXTrustedCheckOptionPrompt: CFStringRef;
    fn CGPreflightPostEventAccess() -> u8;
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> u8;
    fn CGEventSourceSetLocalEventsSuppressionInterval(source: *mut c_void, seconds: f64);
    fn CGEventSourceCounterForEventType(state: i32, kind: u32) -> u32;
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPMAssertionDeclareUserActivity(name: CFStringRef, user: u32, id: *mut u32) -> i32;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn LMGetKbdType() -> u8;
    fn KBGetLayoutType(kind: i16) -> u32;
}

/// `kind`: the type of the keyboard that an event names. If it names none, the last one used counts.
pub(super) fn is_iso(kind: i64) -> bool {
    // SAFETY: both take numbers at most, and only answer.
    unsafe {
        let kind = match kind {
            1..256 => kind as i16,
            _ => LMGetKbdType().into(),
        };
        KBGetLayoutType(kind) == u32::from_be_bytes(*b"ISO ")
    }
}

/// `key` by its place on an ANSI keyboard. The event names a keyboard, the one that macOS assumes, and
/// programs go by that one. So it also decides which key has this place.
pub(super) fn key_event(source: &CGEventSource, key: u16, down: bool) -> Result<CGEvent, ()> {
    let event = CGEvent::new_keyboard_event(source.clone(), key, down)?;
    let kind = EventField::KEYBOARD_EVENT_KEYBOARD_TYPE;
    match by_place(key, || is_iso(event.get_integer_value_field(kind))) {
        there if there == key => Ok(event),
        there => CGEvent::new_keyboard_event(source.clone(), there, down),
    }
}

// Only AppKit reads and makes the events of media keys. The clipboard links it, too.
#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}

/// `CGEvent` and `CGPoint`, as AppKit names them.
#[repr(C)]
struct Event([u8; 0]);
#[repr(C)]
struct Point(f64, f64);
// SAFETY: only ever behind a pointer that the system gave.
unsafe impl RefEncode for Event {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("__CGEvent", &[]));
}
// SAFETY: two numbers in this order.
unsafe impl Encode for Point {
    const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
}

/// The media key of a system-defined event, if it is one. Inside a pool of objects.
///
/// # Safety
/// `event` is valid and system-defined (type 14): AppKit ends the program if others are asked for the
/// numbers. It may be asked on any thread, but not for key events, whose text needs the main thread.
pub(super) unsafe fn media_key(event: sys::CGEventRef) -> Option<MediaKey> {
    let class = AnyClass::get(c"NSEvent")?;
    // SAFETY: the caller says so, and system-defined events have both numbers.
    unsafe {
        let event: Option<&AnyObject> = msg_send![class, eventWithCGEvent: event.cast::<Event>()];
        let event = event?;
        MediaKey::read(msg_send![event, subtype], msg_send![event, data1])
    }
}

/// From TwinDesk `Inject.swift`, `systemKey`.
pub(super) fn media_event(key: MediaKey, flags: u64) -> Option<CGEvent> {
    let class = AnyClass::get(c"NSEvent")?;
    // SAFETY: the types are those of the method. What it returns lives until the pool of this thread
    // ends, and `to_owned` takes a share of it. The cast is what the crate itself does.
    unsafe {
        let event: Option<&AnyObject> = msg_send![
            class,
            otherEventWithType: 14usize,
            location: Point(0.0, 0.0),
            modifierFlags: flags as usize,
            timestamp: 0.0f64,
            windowNumber: 0isize,
            context: None::<&AnyObject>,
            subtype: MediaKey::SUBTYPE,
            data1: key.data(),
            data2: -1isize,
        ];
        let event: *mut Event = msg_send![event?, CGEvent];
        Some(event.cast::<CGEventRef>().as_ref()?.to_owned())
    }
}

/// If macOS does not let this program control the computer yet, it asks the user, with a button
/// that opens the right settings. It comes back at once. Only for something that the user has just
/// turned on: macOS shows the question each time.
pub fn ask_for_permission() {
    // SAFETY: a constant of the framework, and a dictionary that lives longer than the call.
    unsafe {
        let ask = CFString::wrap_under_get_rule(kAXTrustedCheckOptionPrompt);
        let options = CFDictionary::from_CFType_pairs(&[(ask, CFBoolean::true_value())]);
        AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef());
    }
}

/// Whether the user lets this program control the computer. In the first test by hand
/// `AXIsProcessTrusted` still said no after the user had said yes, and the log of macOS showed a yes
/// for this question.
pub fn may_control() -> bool {
    // SAFETY: takes nothing and only answers.
    unsafe { CGPreflightPostEventAccess() != 0 }
}

pub(super) fn no_permission() -> Option<Reason> {
    let text = "macOS does not let this program control the computer: the Accessibility permission is missing";
    (!may_control()).then(|| Reason::new("no_permission", text))
}

/// The displays now, in points: the unit of the injected motion, too. Asked anew each time, so that
/// a display that was moved or unplugged needs no handling. Needs no permission.
pub(super) fn displays() -> Vec<ScreenRect> {
    let ids = CGDisplay::active_displays().unwrap_or_default();
    let displays = ids.into_iter().map(|id| {
        let bounds = CGDisplay::new(id).bounds();
        ScreenRect {
            x: bounds.origin.x.round() as i32,
            y: bounds.origin.y.round() as i32,
            width: bounds.size.width.round() as u32,
            height: bounds.size.height.round() as u32,
        }
    });
    displays.collect()
}

/// Where the pointer is, as macOS tells it.
pub(super) fn pointer(source: &CGEventSource) -> Option<(f64, f64)> {
    let event = CGEvent::new(source.clone()).ok()?;
    Some((event.location().x, event.location().y))
}

/// So many events of a mouse macOS has worked off, ours and those of the mouse here. To put the pointer somewhere, as a
/// program does it, is none. It is only read, so it does not wait for a Mac that stands still.
fn worked_off() -> u32 {
    // SAFETY: takes two numbers and only answers.
    let count = |&kind| unsafe { CGEventSourceCounterForEventType(1, kind) }; // 1: of the hardware, where ours go in, too
    OF_THE_MOUSE.iter().map(count).fold(0, u32::wrapping_add)
}

/// Our last event of the mouse.
struct Placed {
    at: (f64, f64),
    when: Instant,
    /// `worked_off` once macOS is done with it.
    count: u32,
}

impl Placed {
    /// macOS still tells the place before it.
    fn is_late(&self, worked_off: u32, now: Instant) -> bool {
        now.saturating_duration_since(self.when) < LATE
            && worked_off.wrapping_sub(self.count).cast_signed() < 0
    }
}

pub struct MacosBackend {
    source: CGEventSource,
    hand: Hand,
    placed: Option<Placed>,
    awake: Option<Instant>,
    awake_id: u32,
}

impl MacosBackend {
    pub fn open() -> Result<Self, Reason> {
        if let Some(reason) = no_permission() {
            return Err(reason);
        }
        let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState)
            .map_err(|()| Reason::new("not_possible", "macOS gives no event source"))?;
        // Else the mouse here stands still for a moment after each of our events.
        let raw = std::ptr::from_ref(&*source).cast_mut().cast();
        // SAFETY: a reference to a type of the system is its address. The source lives, and the call
        // keeps nothing.
        unsafe { CGEventSourceSetLocalEventsSuppressionInterval(raw, 0.0) };
        Ok(Self {
            source,
            hand: Hand::default(),
            placed: None,
            awake: None,
            awake_id: 0,
        })
    }

    fn pointer(&self) -> Option<(f64, f64)> {
        if let Some(placed) = &self.placed
            && (placed.when.elapsed() < PLACED || placed.is_late(worked_off(), Instant::now()))
        {
            return Some(placed.at);
        }
        pointer(&self.source)
    }

    /// See [`super::Backend::at_edge`].
    pub fn at_edge(&self, edge: Edge) -> Option<Option<f64>> {
        let (x, y) = self.pointer()?;
        Some(at_outer_edge(&displays(), edge, x, y))
    }

    pub fn clear_scroll(&mut self) {
        self.hand.clear_rests();
    }

    /// An error: the user has taken the permission away.
    pub fn apply(&mut self, op: InjectOp) -> Result<(), String> {
        self.once_a_second()?;
        let post = match op {
            InjectOp::Warp { edge, position } => {
                landing_point(&displays(), edge, position).map(|(x, y)| Post::Mouse {
                    what: Mouse::Moved,
                    at: (f64::from(x), f64::from(y)),
                    delta: (0, 0),
                    button: 0,
                    clicks: 0,
                })
            }
            InjectOp::Move { dx, dy } => self
                .pointer()
                .and_then(|from| self.hand.motion(&displays(), from, dx, dy)),
            InjectOp::Button { code, pressed } => self
                .pointer()
                .and_then(|at| self.hand.button(code, pressed, at, Instant::now())),
            InjectOp::Key { code, pressed } => self.hand.key(code, pressed),
            InjectOp::KeyRepeat { code } => self.hand.repeat(code),
            InjectOp::Scroll { axis, v120 } => self.hand.wheel(axis, v120),
            InjectOp::ScrollSmooth { axis, value } => self.hand.smooth(axis, value),
            // The letters carry it. That of this Mac itself stays as it is.
            InjectOp::CapsLock { on } => {
                self.hand.caps_lock = on;
                None
            }
        };
        // One event that macOS does not create is lost. The next one counts again: it may be a release.
        if let Some(post) = post {
            let before = worked_off();
            if self.post(&post).is_err() {
                debug!("kvm: macOS did not create an event");
            } else if let Post::Mouse { at, .. } = post {
                let when = Instant::now();
                let last = self.placed.as_ref().filter(|it| it.is_late(before, when));
                let count = last.map_or(before, |last| last.count).wrapping_add(1);
                self.placed = Some(Placed { at, when, count });
            }
        }
        Ok(())
    }

    fn post(&self, post: &Post) -> Result<(), ()> {
        let source = self.source.clone();
        let event = match *post {
            Post::Mouse {
                what,
                at,
                delta,
                button,
                clicks,
            } => {
                let (kind, cg_button) = kind_of(what, button);
                let event =
                    CGEvent::new_mouse_event(source, kind, CGPoint::new(at.0, at.1), cg_button)?;
                event.set_integer_value_field(EventField::MOUSE_EVENT_DELTA_X, delta.0);
                event.set_integer_value_field(EventField::MOUSE_EVENT_DELTA_Y, delta.1);
                if what != Mouse::Moved {
                    event.set_integer_value_field(EventField::MOUSE_EVENT_BUTTON_NUMBER, button);
                    event.set_integer_value_field(EventField::MOUSE_EVENT_CLICK_STATE, clicks);
                }
                event
            }
            Post::Key { key, down, repeat } => {
                let event = key_event(&source, key, down)?;
                let repeat = i64::from(repeat);
                event.set_integer_value_field(EventField::KEYBOARD_EVENT_AUTOREPEAT, repeat);
                event
            }
            Post::Media(key) => media_event(key, self.hand.flags(post)).ok_or(())?,
            Post::Flags { key, down } => {
                let event = CGEvent::new_keyboard_event(source, key, down)?;
                event.set_type(CGEventType::FlagsChanged);
                event
            }
            // macOS counts up and to the left.
            Post::Lines { down, right } => {
                CGEvent::new_scroll_event(source, ScrollEventUnit::LINE, 2, -down, -right, 0)?
            }
            Post::Pixels { down, right } => {
                CGEvent::new_scroll_event(source, ScrollEventUnit::PIXEL, 2, -down, -right, 0)?
            }
        };
        event.set_flags(CGEventFlags::from_bits_retain(self.hand.flags(post)));
        event.set_integer_value_field(EventField::EVENT_SOURCE_USER_DATA, MARK);
        event.post(CGEventTapLocation::HID);
        Ok(())
    }

    fn once_a_second(&mut self) -> Result<(), String> {
        let now = Instant::now();
        if self.awake.is_some_and(|at| now - at < AWAKE_EVERY) {
            return Ok(());
        }
        if !may_control() {
            return Err("the Accessibility permission was taken away".to_owned());
        }
        self.awake = Some(now);
        // The loop of the daemon does it before it sleeps, but input without a pause lets it never sleep.
        crate::autorelease::drain();
        let name = CFString::from_static_string(concat!(
            deskweave_core::name!(),
            ": input from another computer"
        ));
        // SAFETY: the name lives through the call, and the id is ours to write. 0: somebody is here.
        unsafe {
            IOPMAssertionDeclareUserActivity(name.as_concrete_TypeRef(), 0, &mut self.awake_id)
        };
        Ok(())
    }
}

fn kind_of(what: Mouse, button: i64) -> (CGEventType, CGMouseButton) {
    use CGEventType as T;
    let (down, up, dragged, cg_button) = match button {
        0 => (
            T::LeftMouseDown,
            T::LeftMouseUp,
            T::LeftMouseDragged,
            CGMouseButton::Left,
        ),
        1 => (
            T::RightMouseDown,
            T::RightMouseUp,
            T::RightMouseDragged,
            CGMouseButton::Right,
        ),
        _ => (
            T::OtherMouseDown,
            T::OtherMouseUp,
            T::OtherMouseDragged,
            CGMouseButton::Center,
        ),
    };
    let kind = match what {
        Mouse::Moved => T::MouseMoved,
        Mouse::Dragged => dragged,
        Mouse::Down => down,
        Mouse::Up => up,
    };
    (kind, cg_button)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_event_is_late_until_macos_has_counted_it() {
        let when = Instant::now();
        // The count starts again after the highest number.
        for count in [100, 0, 3] {
            let at = (0.0, 0.0);
            let placed = Placed { at, when, count };
            for (more, is_late) in [
                (-300, true),
                (-1, true),
                (0, false),
                (1, false),
                (300, false),
            ] {
                let worked_off = count.wrapping_add_signed(more);
                assert_eq!(placed.is_late(worked_off, when), is_late, "{count} {more}");
                assert!(!placed.is_late(worked_off, when + LATE), "it got lost");
            }
        }
    }

    /// Here macOS seems to stand still, as the last event of ours says that one more has to be counted.
    #[test]
    fn a_mac_that_is_late_changes_no_click_no_edge_and_no_release() {
        // Only the job that has the permission.
        if std::env::var("DESKWEAVE_TEST_KVM").as_deref() != Ok("macos") {
            return eprintln!("skipped (requires DESKWEAVE_TEST_KVM=macos)");
        }
        // As a program does it, that puts the pointer back after a drag. `more`: so many that never come.
        let puts = |mac: &MacosBackend, more: u32, x: f64| {
            let missing = |it: &Placed| it.count.wrapping_sub(worked_off().wrapping_add(more));
            let missing = || mac.placed.as_ref().map_or(0, missing);
            let end = Instant::now() + Duration::from_secs(10);
            while missing() != 0 {
                assert!(
                    Instant::now() < end,
                    "{} not counted",
                    missing().cast_signed()
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            CGDisplay::warp_mouse_cursor_position(CGPoint::new(x, 200.0)).expect("warp");
            std::thread::sleep(PLACED + Duration::from_millis(50));
            assert_eq!(missing(), 0, "each of ours is counted, and nothing else");
        };
        let mut mac = MacosBackend::open().map_err(|e| e.text).expect("open");
        let to = |dx| InjectOp::Move { dx, dy: 0.0 };
        let press = |code, pressed| InjectOp::Button { code, pressed };
        let button = |pressed| press(272, pressed);
        let at = |mac: &MacosBackend| mac.placed.as_ref().map(|placed| placed.at);

        puts(&mac, 0, 50.0);
        for code in [274, 273, 272] {
            for op in [press(code, true), to(80.0), press(code, false)] {
                mac.apply(op).expect("a drag");
            }
            puts(&mac, 0, 50.0);
        }
        mac.apply(button(true)).expect("pressed");
        assert_eq!(at(&mac), Some((50.0, 200.0)), "where the program put it");

        mac.apply(to(50.0)).expect("away from the edge");
        mac.placed.as_mut().expect("an event").count += 1;
        puts(&mac, 1, 0.0);
        assert_eq!(mac.at_edge(Edge::Left), Some(None));
        mac.clear_scroll();
        mac.apply(button(false)).expect("let go");
        assert_eq!(at(&mac), Some((100.0, 200.0)), "at the end of the control");
        // That one more still has to be counted, so it goes on from there.
        puts(&mac, 1, 0.0);
        mac.apply(to(-40.0)).expect("moved");
        assert_eq!(at(&mac), Some((60.0, 200.0)));
        mac.apply(to(-60.0)).expect("to the edge");
        assert_eq!(at(&mac), Some((0.0, 200.0)));
        puts(&mac, 1, 50.0);
        assert!(matches!(mac.at_edge(Edge::Left), Some(Some(_))));

        // An event that never comes does not hold it for ever.
        std::thread::sleep(LATE);
        assert_eq!(mac.pointer(), Some((50.0, 200.0)));
    }

    /// Needs no permission, so it runs on every Mac.
    #[test]
    fn there_is_a_display_with_a_size() {
        let displays = displays();
        assert!(displays.iter().any(|d| d.width > 0 && d.height > 0));
    }

    #[test]
    fn a_media_key_is_read_as_it_was_made() {
        for (what, down, repeat) in [(0, true, false), (16, true, true), (18, false, false)] {
            let key = MediaKey { what, down, repeat };
            let event = media_event(key, 0x2_0A02).expect("an event");
            assert_eq!(event.get_flags().bits() & 0x2_0002, 0x2_0002);
            let raw = std::ptr::from_ref(&*event).cast_mut().cast();
            // SAFETY: the event lives.
            assert_eq!(unsafe { media_key(raw) }, Some(key));
        }
    }
}
