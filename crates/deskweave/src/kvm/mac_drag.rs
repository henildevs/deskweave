// SPDX-License-Identifier: GPL-3.0-only

//! What a Mac tells about a drag, and the Escape that ends it. When to ask is in `carry.rs`. Measured
//! on macOS 26, see `docs/plan/07c-drag.md`.

use std::time::{Duration, Instant};

use core_foundation::base::{CFType, TCFType};
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::string::CFString;
use core_graphics::event::{CGEvent, CGEventFlags, EventField};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use core_graphics::window::{
    copy_window_info, kCGNullWindowID, kCGWindowLayer, kCGWindowListOptionOnScreenOnly,
    kCGWindowOwnerPID,
};
use log::debug;
use objc2::rc::Retained;
use objc2_app_kit::{NSPasteboard, NSPasteboardNameDrag, NSPasteboardTypeFileURL};
use objc2_foundation::{NSString, NSURL};

use super::carry::{MAX_FILES, Picture, System};
use super::mac_core::{LEFT_DOWN, LEFT_UP};
use super::macos::MARK;
use super::macos_capture::{Shared, why_not};
use crate::autorelease;
use crate::features::Reason;

/// `kCGEventSourceStateHIDSystemState`: what the hardware says, whatever a tap keeps.
const HARDWARE: i32 = 1;
const LEFT: u32 = 0;
/// `kCGDraggingWindowLevelKey`
const DRAGGING: i32 = 12;
const ESCAPE: u16 = 53;
/// Reading the count takes less than 1 ms. If it takes longer, the events after the press wait in the
/// meantime, and their number and order are not those of the hand.
const COUNT_WAIT: Duration = Duration::from_millis(50);

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
    fn CGEventSourceCounterForEventType(state: i32, kind: u32) -> u32;
    fn CGEventSourceFlagsState(state: i32) -> u64;
    fn CGWindowLevelForKey(key: i32) -> i32;
}

fn pasteboard() -> Retained<NSPasteboard> {
    // SAFETY: a constant `NSString` of AppKit.
    NSPasteboard::pasteboardWithName(unsafe { NSPasteboardNameDrag })
}

/// On the thread of the tap, which has a pool of its own.
pub(super) fn count_at_press() -> Option<i64> {
    let begin = Instant::now();
    let count = pasteboard().changeCount() as i64;
    (begin.elapsed() < COUNT_WAIT).then_some(count)
}

/// Finder names files by number (`file:///.file/id=`), and the system knows the path.
fn path(address: &NSString) -> Option<String> {
    let url = NSURL::URLWithString(address).filter(|url| url.isFileURL())?;
    Some(url.filePathURL()?.path()?.to_string())
}

/// The programs with a window at the level of a picture that is dragged. `None`: not known.
fn programs_that_drag() -> Option<Vec<i32>> {
    let windows = copy_window_info(kCGWindowListOptionOnScreenOnly, kCGNullWindowID)?;
    // SAFETY: takes a number and only answers.
    let level = unsafe { CGWindowLevelForKey(DRAGGING) };
    // SAFETY: both are constants of the framework.
    let keys =
        unsafe { [kCGWindowLayer, kCGWindowOwnerPID].map(|k| CFString::wrap_under_get_rule(k)) };
    let mut programs = Vec::new();
    for window in &windows {
        // SAFETY: the list has a dictionary for each window, and lives longer than this.
        let window: CFDictionary<CFString, CFType> =
            unsafe { CFDictionary::wrap_under_get_rule(window.cast()) };
        let number = |key| window.find(key)?.downcast::<CFNumber>()?.to_i32();
        if number(&keys[0])? == level {
            programs.push(number(&keys[1])?);
        }
    }
    Some(programs)
}

impl System for Shared {
    /// The tap misses what comes between two taps, and the system counts that, too.
    fn button(&self) -> (bool, u64) {
        // SAFETY: these take numbers and only answer.
        let (is_held, counted) = unsafe {
            let count = |kind| u64::from(CGEventSourceCounterForEventType(HARDWARE, kind));
            let is_held = CGEventSourceButtonState(HARDWARE, LEFT);
            (is_held, count(LEFT_DOWN) + count(LEFT_UP))
        };
        (is_held, counted + self.core().clicks)
    }

    fn picture(&self) -> Picture {
        let programs = autorelease::within(programs_that_drag);
        match programs.as_deref() {
            Some([]) => Picture::None,
            Some([first, others @ ..])
                if others.iter().all(|p| p == first) && *first != std::process::id() as i32 =>
            {
                Picture::Of(*first)
            }
            _ => Picture::Unclear,
        }
    }

    fn counts(&self) -> Option<(i64, i64)> {
        let at_press = self.core().count?;
        let now = autorelease::within(|| pasteboard().changeCount() as i64);
        Some((at_press, now))
    }

    fn files(&self) -> Vec<String> {
        autorelease::within(|| {
            let Some(items) = pasteboard().pasteboardItems() else {
                return Vec::new();
            };
            // SAFETY: a constant `NSString` of AppKit.
            let kind = unsafe { NSPasteboardTypeFileURL };
            let paths = (0..items.count().min(MAX_FILES + 1))
                .map(|i| path(&*items.objectAtIndex(i).stringForType(kind)?));
            paths.collect::<Option<_>>().unwrap_or_default()
        })
    }

    fn flags(&self) -> u64 {
        // SAFETY: takes a number and only answers.
        unsafe { CGEventSourceFlagsState(HARDWARE) }
    }

    fn why_not(&self) -> Option<Reason> {
        autorelease::within(why_not)
    }

    /// Not to all: the program with the keyboard would get it, and that need not be the one that drags.
    /// With the flag of Option or Command it does not end a drag.
    fn escape(&self, program: i32) {
        let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState);
        for down in [true, false] {
            let event = source.clone();
            let event = event.and_then(|s| CGEvent::new_keyboard_event(s, ESCAPE, down));
            let Ok(event) = event else {
                return debug!("kvm: macOS did not create an event");
            };
            event.set_flags(CGEventFlags::empty());
            event.set_integer_value_field(EventField::EVENT_SOURCE_USER_DATA, MARK);
            event.post_to_pid(program);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_the_level_of_a_dragged_picture() {
        // SAFETY: takes a number and only answers.
        assert_eq!(unsafe { CGWindowLevelForKey(DRAGGING) }, 500);
    }
}
