// SPDX-License-Identifier: GPL-3.0-only

use core_foundation::base::TCFType;
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::string::{CFString, CFStringRef};
use core_graphics::display::CGDisplay;
use core_graphics::event::CGEvent;
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use input_emulation::{Backend as EmBackend, EmulationHandle, InputEmulation};

use super::crossing::at_outer_edge;
use super::receiver::{Edge, InjectOp, ScreenRect};
use crate::features::Reason;

const EMULATION_HANDLE: EmulationHandle = 1;

pub struct MacosBackend {
    emulation: InputEmulation,
    source: CGEventSource,
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    static kAXTrustedCheckOptionPrompt: CFStringRef;
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> u8;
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

fn event_source() -> Result<CGEventSource, String> {
    CGEventSource::new(CGEventSourceStateID::CombinedSessionState)
        .map_err(|()| "no event source".to_owned())
}

/// The displays and the pointer now, in points: the unit of the injected motion, too. Asked anew
/// each time, so that a display that was moved or unplugged needs no handling; not tried on a Mac
/// yet. Neither question needs a permission.
fn displays_and_pointer(source: &CGEventSource) -> Option<(Vec<ScreenRect>, f64, f64)> {
    let pointer = CGEvent::new(source.clone()).ok()?.location();
    let displays = CGDisplay::active_displays().ok()?;
    let displays = displays.into_iter().map(|id| {
        let bounds = CGDisplay::new(id).bounds();
        ScreenRect {
            x: bounds.origin.x.round() as i32,
            y: bounds.origin.y.round() as i32,
            width: bounds.size.width.round() as u32,
            height: bounds.size.height.round() as u32,
        }
    });
    Some((displays.collect(), pointer.x, pointer.y))
}

impl MacosBackend {
    pub async fn open() -> Result<Self, Reason> {
        let mut emulation = InputEmulation::new(Some(EmBackend::MacOs))
            .await
            .map_err(|e| {
                let text = e.to_string();
                // The words of `input-emulation`, for both permissions.
                let why = if text.contains("permission is required") {
                    "no_permission"
                } else {
                    "not_possible"
                };
                Reason::new(why, text)
            })?;
        emulation.create(EMULATION_HANDLE).await;
        let source = event_source()?;
        Ok(Self { emulation, source })
    }

    /// See [`super::Backend::at_edge`].
    pub fn at_edge(&self, edge: Edge) -> Option<Option<f64>> {
        let (displays, x, y) = displays_and_pointer(&self.source)?;
        Some(at_outer_edge(&displays, edge, x, y))
    }

    pub async fn apply(&mut self, op: InjectOp) -> Result<(), String> {
        let Some(event) = super::op_to_event(op) else {
            return Ok(());
        };
        self.emulation
            .consume(event, EMULATION_HANDLE)
            .await
            .map_err(|e| e.to_string())
    }

    pub async fn shutdown(mut self) {
        self.emulation.destroy(EMULATION_HANDLE).await;
        self.emulation.terminate().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Only asks, so it may run on somebody's Mac.
    #[test]
    fn the_pointer_is_on_a_display() {
        let source = event_source().expect("event source");
        let (displays, x, y) = displays_and_pointer(&source).expect("displays and pointer");
        println!("displays {displays:?}, pointer {x}, {y}");
        let on = |d: &ScreenRect| {
            let (left, top) = (f64::from(d.x), f64::from(d.y));
            (left..=left + f64::from(d.width)).contains(&x)
                && (top..=top + f64::from(d.height)).contains(&y)
        };
        assert!(displays.iter().any(on), "{displays:?} {x} {y}");
    }
}
