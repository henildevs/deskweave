// SPDX-License-Identifier: GPL-3.0-only

use std::ffi::c_void;
use std::time::{Duration, Instant};

use core_foundation::base::TCFType;
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::string::{CFString, CFStringRef};
use core_graphics::display::CGDisplay;
use core_graphics::event::{
    CGEvent, CGEventFlags, CGEventTapLocation, CGEventType, CGMouseButton, EventField,
    ScrollEventUnit,
};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use core_graphics::geometry::CGPoint;
use log::debug;

use super::crossing::{at_outer_edge, landing_point};
use super::mac_events::{Hand, Mouse, Post};
use super::receiver::{Edge, InjectOp, ScreenRect};
use crate::features::Reason;

/// In the user data of each event that we post. Input without it comes from somebody here,
/// or from another program.
pub const MARK: i64 = 0x4457_4b56;

/// Input that a program posts does not keep the display on. The permission is looked at as often.
const AWAKE_EVERY: Duration = Duration::from_secs(1);

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    static kAXTrustedCheckOptionPrompt: CFStringRef;
    fn CGPreflightPostEventAccess() -> u8;
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> u8;
    fn CGEventSourceSetLocalEventsSuppressionInterval(source: *mut c_void, seconds: f64);
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPMAssertionDeclareUserActivity(name: CFStringRef, user: u32, id: *mut u32) -> i32;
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

/// The displays now, in points: the unit of the injected motion, too. Asked anew each time, so that
/// a display that was moved or unplugged needs no handling. Needs no permission.
fn displays() -> Vec<ScreenRect> {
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

pub struct MacosBackend {
    source: CGEventSource,
    hand: Hand,
    awake: Option<Instant>,
    awake_id: u32,
}

impl MacosBackend {
    pub fn open() -> Result<Self, Reason> {
        if !may_control() {
            let text = "macOS does not let this program control the computer: the Accessibility permission is missing";
            return Err(Reason::new("no_permission", text));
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
            awake: None,
            awake_id: 0,
        })
    }

    fn pointer(&self) -> Option<(f64, f64)> {
        let event = CGEvent::new(self.source.clone()).ok()?;
        Some((event.location().x, event.location().y))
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
        };
        // One event that macOS does not create is lost. The next one counts again: it may be a release.
        if post.is_some_and(|post| self.post(&post).is_err()) {
            debug!("kvm: macOS did not create an event");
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
                let event = CGEvent::new_keyboard_event(source, key, down)?;
                let repeat = i64::from(repeat);
                event.set_integer_value_field(EventField::KEYBOARD_EVENT_AUTOREPEAT, repeat);
                event
            }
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
        let name = CFString::from_static_string("Deskweave: input from another computer");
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

    /// Needs no permission, so it runs on every Mac.
    #[test]
    fn there_is_a_display_with_a_size() {
        let displays = displays();
        assert!(displays.iter().any(|d| d.width > 0 && d.height > 0));
    }

    #[repr(C)]
    #[derive(Default)]
    struct Heap {
        blocks: u32,
        bytes: [usize; 3],
    }

    unsafe extern "C" {
        fn malloc_zone_statistics(zone: *mut c_void, stats: *mut Heap);
    }

    /// The daemon grew while its Mac was driven. The events move nothing.
    #[test]
    #[cfg(target_pointer_width = "64")]
    fn events_leave_nothing_behind() {
        let mut mac = match MacosBackend::open() {
            Ok(mac) => mac,
            Err(e) if std::env::var_os("CI").is_none() => return eprintln!("skipped: {}", e.text),
            Err(e) => panic!("{}", e.text),
        };
        let blocks = || {
            let mut heap = Heap::default();
            // SAFETY: no zone means all of them, and the struct is that of `malloc/malloc.h`.
            unsafe { malloc_zone_statistics(std::ptr::null_mut(), &mut heap) };
            i64::from(heap.blocks)
        };
        let mut rt = tokio::runtime::Builder::new_current_thread();
        rt.on_thread_park(crate::autorelease::drain);
        let rt = rt.enable_time().build().expect("runtime");
        let mut round = || {
            let before = blocks();
            for _ in 0..500 {
                mac.apply(InjectOp::Move { dx: 0.0, dy: 0.0 })
                    .expect("permission");
                rt.block_on(tokio::time::sleep(Duration::from_millis(1)));
            }
            blocks() - before
        };
        // Other tests run beside it, so one quiet round is enough. Without the pool each has 1000.
        let rounds: Vec<_> = (0..5).map(|_| round()).collect();
        assert!(rounds.iter().any(|grown| *grown < 250), "{rounds:?}");
    }
}
