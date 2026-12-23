// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: linux-helper/src/capture.c

//! Input capture on Wayland, with Lan Mouse's `input-capture`: the InputCapture portal (GNOME,
//! KDE, Hyprland) or layer-shell (sway and other wlroots). It takes the pointer as soon as that
//! touches an edge, so until a push has crossed, everything here must be ready to give it back.

use std::mem::ManuallyDrop;
use std::pin::Pin;
use std::time::{Duration, Instant};

use futures_core::Stream;
use input_capture::{
    CaptureCreationError, CaptureError, CaptureEvent, CaptureHandle, InputCapture, Position,
};
use input_event::{Event, KeyboardEvent, PointerEvent};
use log::{debug, info, warn};

use super::capture::{Captured, Watch};
use super::crossing::{Held, PUSH_GAP, outward};
use super::keys::repeats;
use super::lane::{EventKind, ScrollAxis};
use super::receiver::Edge;
use crate::features::Reason;

const TERMINATE_TRY: Duration = Duration::from_millis(100);
const TERMINATE_TRIES: u32 = 15;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Mode {
    /// The pointer is not ours.
    Free,
    /// It is at the edge, and is let go if nothing comes until then.
    Pushing(Edge, Instant),
    Driving,
}

pub struct WaylandCapture {
    /// Panics if it is dropped before `terminate` has finished: see [`Self::close`].
    inner: ManuallyDrop<InputCapture>,
    /// It has ended, and must not be polled again.
    ended: bool,
    handles: Vec<(CaptureHandle, Edge)>,
    /// `input-capture` panics on an ID that it has seen before.
    next_handle: CaptureHandle,
    watch: Watch,
    mode: Mode,
    held: Held,
}

type Next = Option<Result<(CaptureHandle, CaptureEvent), CaptureError>>;

impl WaylandCapture {
    pub async fn open() -> Result<Self, Reason> {
        info!("kvm: on GNOME and KDE the desktop now asks whether it may capture the input");
        // It tries the portal, then layer-shell, but not if the user said no.
        let inner = InputCapture::new(None).await.map_err(|e| {
            // Its only other error is that the user said no.
            let why = match e {
                CaptureCreationError::NoAvailableBackend => "not_possible",
                _ => "portal_refused",
            };
            let text = if cfg!(feature = "kvm-portal") {
                e.to_string()
            } else {
                format!("this program was built without portal support; {e}")
            };
            Reason::new(why, text)
        })?;
        Ok(Self {
            inner: ManuallyDrop::new(inner),
            ended: false,
            handles: Vec::new(),
            next_handle: 1,
            watch: Watch::default(),
            mode: Mode::Free,
            held: Held::default(),
        })
    }

    /// Every edge has one handle for as long as it may be needed: a new one means a new session
    /// of the portal, and another question to the user.
    pub async fn watch(&mut self, watch: &Watch) -> Result<(), String> {
        self.watch = watch.clone();
        let wanted = |edge: &Edge| watch.placed.contains(edge) || watch.back == Some(*edge);
        let gone: Vec<_> = self.handles.extract_if(.., |(_, e)| !wanted(e)).collect();
        for (handle, _) in gone {
            let destroyed = self.inner.destroy(handle).await;
            destroyed.map_err(|e| e.to_string())?;
        }
        for &edge in watch.placed.iter().chain(&watch.back) {
            if self.handles.iter().any(|(_, e)| *e == edge) {
                continue;
            }
            let handle = self.next_handle;
            self.next_handle += 1;
            self.handles.push((handle, edge));
            let position = match edge {
                Edge::Left => Position::Left,
                Edge::Right => Position::Right,
                Edge::Top => Position::Top,
                Edge::Bottom => Position::Bottom,
            };
            let created = self.inner.create(handle, position).await;
            created.map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Everything that comes from now on is for the other computer.
    pub fn start(&mut self) -> Result<(), String> {
        if !matches!(self.mode, Mode::Pushing(..)) {
            return Err("the pointer is not at the edge".to_owned());
        }
        self.mode = Mode::Driving;
        Ok(())
    }

    /// Gives the pointer and the keyboard back; the pointer is just inside the edge then.
    pub async fn release(&mut self) {
        self.mode = Mode::Free;
        self.held = Held::default();
        self.inner.take_pressed_keys();
        if let Err(e) = self.inner.release().await {
            debug!("kvm: Wayland: {e}");
        }
    }

    async fn poll(&mut self) -> Next {
        let inner = &mut *self.inner;
        std::future::poll_fn(|cx| Pin::new(&mut *inner).poll_next(cx)).await
    }

    pub async fn next(&mut self) -> Captured {
        if self.ended {
            return std::future::pending().await;
        }
        loop {
            let let_go_at = match self.mode {
                Mode::Pushing(_, until) => Some(until),
                _ => None,
            };
            let event = tokio::select! {
                event = self.poll() => event,
                () = super::service::wait_deadline(let_go_at) => {
                    self.release().await;
                    continue;
                }
            };
            let (handle, event) = match event {
                Some(Ok(event)) => event,
                Some(Err(e)) => {
                    self.ended = true;
                    return Captured::Closed(e.to_string().into());
                }
                None => {
                    self.ended = true;
                    return Captured::Closed("the desktop ended it".into());
                }
            };
            let edge = self.handles.iter().find(|(h, _)| *h == handle);
            let Some(&(_, edge)) = edge else { continue };
            // Nothing below waits: release() only tells the backend.
            let captured = match event {
                CaptureEvent::Begin => self.begin(edge).await,
                CaptureEvent::Input(event) => match self.mode {
                    Mode::Free => None,
                    Mode::Pushing(edge, _) => self.push(edge, event).await,
                    Mode::Driving => captured(event),
                },
            };
            if let Some(captured) = captured {
                return captured;
            }
        }
    }

    async fn begin(&mut self, edge: Edge) -> Option<Captured> {
        if self.mode == Mode::Driving {
            // It starts only once, so the desktop has taken the input in between.
            return Some(Captured::Lost("the desktop took the input".into()));
        }
        if !self.watch.driven && self.watch.open.contains(&edge) {
            self.mode = Mode::Pushing(edge, Instant::now() + PUSH_GAP);
            return None;
        }
        self.release().await;
        (self.watch.driven && self.watch.back == Some(edge)).then_some(Captured::AtBackEdge)
    }

    /// Input while the pointer is at the edge, but has not crossed.
    async fn push(&mut self, edge: Edge, event: Event) -> Option<Captured> {
        match event {
            Event::Pointer(PointerEvent::Motion { dx, dy, .. }) => {
                self.mode = Mode::Pushing(edge, Instant::now() + PUSH_GAP);
                return Some(Captured::Push {
                    edge,
                    outward: outward(edge, dx, dy),
                    position: None,
                    held: self.held,
                });
            }
            Event::Keyboard(KeyboardEvent::Modifiers { depressed, .. }) => {
                self.held = held_modifiers(depressed);
            }
            // The user types, clicks or scrolls: the pointer only rests at the edge.
            Event::Keyboard(KeyboardEvent::Key { key, state: 1, .. })
                if u16::try_from(key).is_ok_and(repeats) =>
            {
                self.release().await;
            }
            Event::Pointer(
                PointerEvent::Button { .. }
                | PointerEvent::Axis { .. }
                | PointerEvent::AxisDiscrete120 { .. },
            ) => self.release().await,
            _ => {}
        }
        None
    }

    pub async fn close(mut self) {
        self.release().await;
        for _ in 0..TERMINATE_TRIES {
            let ended = self.inner.terminate();
            if let Ok(result) = tokio::time::timeout(TERMINATE_TRY, ended).await {
                if let Err(e) = result {
                    debug!("kvm: Wayland: {e}");
                }
                drop(ManuallyDrop::into_inner(self.inner));
                return;
            }
            // It may be waiting for room for one more event.
            if !self.ended {
                let event = tokio::time::timeout(Duration::ZERO, self.poll()).await;
                self.ended = matches!(event, Ok(None | Some(Err(_))));
            }
        }
        // Dropping it now would panic, so it stays.
        warn!("kvm: the input capture did not end in time");
    }
}

/// The modifier bits of xkb's usual keymaps.
fn held_modifiers(bits: u32) -> Held {
    Held {
        shift: bits & 1 != 0,
        control: bits & 4 != 0,
        alt: bits & 8 != 0,
        super_key: bits & 64 != 0,
        ..Held::default()
    }
}

fn captured(event: Event) -> Option<Captured> {
    let kind = match event {
        Event::Pointer(PointerEvent::Motion { dx, dy, .. }) => {
            return Some(Captured::Motion { dx, dy });
        }
        Event::Pointer(PointerEvent::Button { button, state, .. }) => EventKind::Button {
            code: u16::try_from(button).ok()?,
            pressed: state != 0,
        },
        Event::Pointer(PointerEvent::Axis { axis, value, .. }) => EventKind::ScrollSmooth {
            axis: ScrollAxis::from_wire(axis)?,
            value,
        },
        Event::Pointer(PointerEvent::AxisDiscrete120 { axis, value }) => EventKind::Scroll {
            axis: ScrollAxis::from_wire(axis)?,
            v120: value,
        },
        Event::Keyboard(KeyboardEvent::Key { key, state, .. }) => EventKind::Key {
            code: u16::try_from(key).ok()?,
            pressed: state != 0,
        },
        Event::Keyboard(KeyboardEvent::Modifiers { .. }) => return None,
    };
    Some(Captured::Event(kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_stays_a_release() {
        let key = |state| {
            Event::Keyboard(KeyboardEvent::Key {
                time: 0,
                key: 30,
                state,
            })
        };
        for (state, pressed) in [(1, true), (0, false)] {
            let kind = EventKind::Key { code: 30, pressed };
            assert_eq!(captured(key(state)), Some(Captured::Event(kind)));
        }
    }
}
