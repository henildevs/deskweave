// SPDX-License-Identifier: GPL-3.0-only

//! Taking input from this computer: the edges, and everything while it drives another one.

#[cfg(feature = "drag")]
use std::sync::{Arc, atomic::AtomicBool};

#[cfg(feature = "drag")]
use super::carry::{self, Taking};
use super::crossing::Held;
use super::lane::EventKind;
use super::receiver::{Edge, InjectOp};
use crate::features::Reason;

/// What a capture reports.
#[derive(Debug, Clone, PartialEq)]
pub enum Captured {
    /// The pointer moved at an edge. `outward` is negative when it moved away from it. While driven,
    /// that is what the other computer sends, and on Wayland only what a hand here does.
    Push {
        edge: Edge,
        outward: f64,
        /// Where along the edge, if the system tells it.
        position: Option<f64>,
        /// See [`in_top_corner`](super::crossing::in_top_corner).
        corner: bool,
        held: Held,
    },
    /// While driving: the input to send. While driven (X11): what a local device does.
    Motion {
        dx: f64,
        dy: f64,
    },
    Event(EventKind),
    /// The pointer touched the edge that leads back (Wayland), here if the desktop tells it.
    AtBackEdge(Option<f64>),
    /// A button was let go while the input was ours, but it was pressed before: home believes that
    /// it is held. If it can be injected, press it now, and only we see it; see
    /// [`Capture::cannot_repair`]. The next three come only from GNOME.
    MissedRelease(u16),
    /// The input is home again. The button of [`Self::MissedRelease`] may be let go there.
    GiveRelease(u16),
    /// The same as [`Self::MissedRelease`], but the input was given back a moment ago. The pointer
    /// must be moved out through this edge once more, by so many pixels. Also after a drag has ended,
    /// but then only to just before the edge.
    TakeAgain(Edge, f64),
    /// Home has the input again, and Escape has to be pressed there: it ends what is dragged.
    Escape,
    /// While driven: this key, or this button that was let go, came to us, and home does not know of it. Only our own portal says it.
    Swallowed(InjectOp),
    /// Home has the input again, so what is injected gets there: see [`Capture::is_away`].
    Home,
    /// The window is gone that covered the whole screen and kept the pointer here (X11).
    #[cfg(target_os = "linux")]
    Uncovered,
    /// The input is no longer ours, for this reason.
    Lost(Reason),
    /// The capture ended, and cannot be used any more.
    Closed(Reason),
    /// Another computer drives this one, and that has to end, for this reason.
    Hindered(Reason),
    /// The backend that injects does not work any more (Wayland).
    BackendEnded(String),
    /// The screens or the edges have changed, and this desktop needs a new capture for that.
    Anew,
    /// The desktop ended it, because of a lock or because somebody stopped it. Another one would begin without a question
    /// (GNOME from 51 on).
    #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
    Ended,
}

/// Which edges matter at the moment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Watch {
    /// All edges with a neighbour, connected or not.
    pub placed: Vec<Edge>,
    /// Those that the pointer may leave through now.
    pub open: Vec<Edge>,
    /// Those of them that dragged files may cross, too.
    pub drags: Vec<Edge>,
    /// The edge that leads back to the computer that drives this one, or did last.
    pub back: Option<Edge>,
    pub driven: bool,
    /// Meanwhile: where a hand here can end that, on Wayland, which shows it only at an edge.
    pub hand: Vec<Edge>,
    /// A key has to be held to cross.
    pub needs_key: bool,
}

pub enum Capture {
    #[cfg(target_os = "linux")]
    X11(Box<super::x11_capture::X11Capture>),
    #[cfg(target_os = "linux")]
    Wayland(Box<super::wayland_capture::WaylandCapture>),
    #[cfg(target_os = "macos")]
    MacOs(Box<super::macos_capture::MacCapture>),
    #[cfg(windows)]
    Windows(super::windows_capture::WindowsCapture),
    None {
        reason: Reason,
    },
    #[cfg(test)]
    Recording(tests::Recorder),
}

impl Capture {
    pub fn none(reason: impl Into<Reason>) -> Self {
        Self::None {
            reason: reason.into(),
        }
    }

    pub async fn open() -> Self {
        if cfg!(test) {
            // Unit tests may run on somebody's desktop.
            return Self::none("in a test");
        }
        #[cfg(target_os = "linux")]
        {
            let (try_wayland, try_x11) = super::systems_here();
            let mut reason = Reason::new("not_possible", "no display");
            if try_wayland {
                match super::wayland_capture::WaylandCapture::open().await {
                    Ok(c) => return Self::Wayland(Box::new(c)),
                    Err(e) => {
                        reason.why = e.why;
                        reason.text = format!("no Wayland input capture available ({})", e.text);
                    }
                }
            }
            if try_x11 {
                match super::x11_capture::X11Capture::open().await {
                    Ok(c) => return Self::X11(Box::new(c)),
                    Err(e) => {
                        let text = format!("X11 input capture unavailable: {e}");
                        reason = Reason::new("not_possible", text);
                    }
                }
            }
            log::warn!("kvm: {}", reason.text);
            Self::None { reason }
        }

        #[cfg(target_os = "macos")]
        match super::macos_capture::MacCapture::open() {
            Ok(c) => Self::MacOs(Box::new(c)),
            Err(reason) => {
                log::warn!("kvm: no input capture: {}", reason.text);
                Self::None { reason }
            }
        }

        #[cfg(windows)]
        super::windows_capture::WindowsCapture::open().map_or_else(Self::none, Self::Windows)
    }

    pub fn name(&self) -> &'static str {
        match self {
            #[cfg(target_os = "linux")]
            Self::X11(_) => "x11",
            #[cfg(target_os = "linux")]
            Self::Wayland(_) => "wayland",
            #[cfg(target_os = "macos")]
            Self::MacOs(_) => "macos",
            #[cfg(windows)]
            Self::Windows(_) => "windows",
            Self::None { .. } => "none",
            #[cfg(test)]
            Self::Recording(_) => "recording",
        }
    }

    pub fn reason(&self) -> Option<&Reason> {
        match self {
            Self::None { reason } => Some(reason),
            _ => None,
        }
    }

    pub fn is_open(&self) -> bool {
        self.reason().is_none()
    }

    /// The display stood still for too long. It can be opened again, and that waits until the display goes on.
    pub fn gave_up(&self) -> bool {
        #[cfg(target_os = "linux")]
        return matches!(self, Self::X11(c) if c.gave_up());
        #[cfg(not(target_os = "linux"))]
        false
    }

    /// By how much a step that it tells is larger than one in scaled pixels, now that the pointer goes over.
    pub fn scale(&self) -> f64 {
        match self {
            #[cfg(target_os = "linux")]
            Self::X11(c) => c.scale(),
            #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
            Self::Wayland(c) => c.scale(),
            #[cfg(windows)]
            Self::Windows(_) => super::windows_capture::scale(),
            #[cfg(test)]
            Self::Recording(r) => r.scale.get().unwrap_or(1.0),
            _ => 1.0,
        }
    }

    /// Whether the edge back must stay watched after the pointer went home: a portal can ask the user about each new
    /// one. A strip there would take the clicks on the last pixel.
    pub fn keeps_back_edge(&self) -> bool {
        #[cfg(target_os = "linux")]
        if let Self::Wayland(c) = self {
            return c.has_portal();
        }
        self.is_wayland()
    }

    /// Whether a push while this computer is controlled is one of the hand here.
    pub fn is_wayland(&self) -> bool {
        #[cfg(test)]
        if let Self::Recording(r) = self {
            return r.is_wayland.get();
        }
        #[cfg(target_os = "linux")]
        return matches!(self, Self::Wayland(_));
        #[cfg(not(target_os = "linux"))]
        false
    }

    /// Whether it stays open while nobody is there for it.
    #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
    pub fn stays(&self) -> bool {
        match self {
            Self::Wayland(capture) => capture.stays(),
            #[cfg(test)]
            Self::Recording(r) => r.stays.get(),
            _ => false,
        }
    }

    /// Whether a permission of the desktop is in use, which may show a sign for sharing.
    #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
    pub fn shows_sign(&self) -> bool {
        match self {
            Self::Wayland(capture) => capture.shows_sign(),
            #[cfg(test)]
            Self::Recording(r) => !r.stays.get(),
            _ => false,
        }
    }

    /// Whether the thread of a capture that was given up still hangs, so that a new one would only wait for it.
    #[cfg(any(windows, test))]
    pub fn is_hung() -> bool {
        #[cfg(windows)]
        return super::windows_capture::is_hung();
        #[cfg(not(windows))]
        false
    }

    /// Whether Scroll Lock is on and keeps the pointer here. Only Windows says it: the others know the key.
    pub fn is_scroll_lock_on(&self) -> bool {
        match self {
            #[cfg(windows)]
            Self::Windows(_) => super::windows_capture::is_scroll_lock_on(),
            #[cfg(test)]
            Self::Recording(r) => r.is_scroll_lock_on.get(),
            _ => false,
        }
    }

    /// Watches these edges from now on. An error means that the capture no longer works.
    pub fn watch(&mut self, watch: &Watch) -> Result<(), Reason> {
        match self {
            #[cfg(target_os = "linux")]
            Self::X11(c) => c.watch(watch).map_err(Reason::from),
            #[cfg(target_os = "linux")]
            Self::Wayland(c) => {
                c.watch(watch);
                Ok(())
            }
            #[cfg(target_os = "macos")]
            Self::MacOs(c) => c.watch(watch),
            #[cfg(windows)]
            Self::Windows(c) => {
                c.watch(watch);
                Ok(())
            }
            Self::None { .. } => Ok(()),
            #[cfg(test)]
            Self::Recording(r) => r.watch(watch).map_err(Reason::from),
        }
    }

    /// Takes all input, right after a push that crossed.
    pub async fn start(&mut self) -> Result<(), Reason> {
        match self {
            #[cfg(target_os = "linux")]
            Self::X11(c) => c.start().await,
            #[cfg(target_os = "linux")]
            Self::Wayland(c) => c.start().map_err(Reason::from),
            #[cfg(target_os = "macos")]
            Self::MacOs(c) => c.start(),
            #[cfg(windows)]
            Self::Windows(c) => c.start().await,
            Self::None { reason } => Err(reason.clone()),
            #[cfg(test)]
            Self::Recording(r) => r.start(),
        }
    }

    /// The push does not count: the pointer moves freely again.
    pub fn let_go(&mut self) {
        match self {
            #[cfg(target_os = "linux")]
            Self::Wayland(c) => c.release(),
            #[cfg(test)]
            Self::Recording(r) => r.log("let go"),
            _ => {}
        }
    }

    /// What the other computer sent was injected just now.
    pub fn injected(&mut self) {
        match self {
            #[cfg(target_os = "linux")]
            Self::Wayland(c) => c.injected(),
            #[cfg(test)]
            Self::Recording(r) => r.injected.set(r.injected.get() + 1),
            _ => {}
        }
    }

    /// The other computer comes in here just now.
    pub fn comes_in(&mut self, edge: Edge, position: f64) {
        match self {
            #[cfg(target_os = "linux")]
            Self::Wayland(c) => c.comes_in(edge, position),
            #[cfg(test)]
            Self::Recording(r) => r.came_in.set(Some((edge, position))),
            _ => _ = (edge, position),
        }
    }

    /// What is injected now would come to us, and not to home. [`Captured::Home`] or the end of the
    /// capture says when that is over. Only our own portal knows it.
    pub fn is_away(&self) -> bool {
        match self {
            #[cfg(target_os = "linux")]
            Self::Wayland(c) => c.is_away(),
            #[cfg(test)]
            Self::Recording(r) => r.is_away.get(),
            _ => false,
        }
    }

    /// The answer to [`Captured::MissedRelease`] if nothing can be injected.
    pub fn cannot_repair(&mut self) {
        match self {
            #[cfg(target_os = "linux")]
            Self::Wayland(c) => c.cannot_repair(),
            #[cfg(test)]
            Self::Recording(r) => r.log("cannot repair"),
            _ => {}
        }
    }

    /// Gives all input back, with the pointer at `position` of `edge` where the system allows it.
    pub async fn stop(&mut self, edge: Edge, position: f64) {
        match self {
            #[cfg(target_os = "linux")]
            Self::X11(c) => c.stop(edge, position).await,
            #[cfg(target_os = "linux")]
            Self::Wayland(c) => c.stop(position),
            #[cfg(target_os = "macos")]
            Self::MacOs(c) => c.stop(edge, position),
            #[cfg(windows)]
            Self::Windows(c) => c.stop(edge, position),
            Self::None { .. } => {}
            #[cfg(test)]
            Self::Recording(r) => r.log(format!("stop {edge:?} {position}")),
        }
    }

    /// Ends a drag here, if its files may go to `device`: see [`super::carry::take`]. `None`: here none
    /// may cross.
    #[cfg(feature = "drag")]
    pub fn take(
        &mut self,
        files: Result<carry::Files, Reason>,
        device: String,
        is_over: Arc<AtomicBool>,
    ) -> Option<Taking> {
        match self {
            #[cfg(target_os = "linux")]
            Self::Wayland(c) => Some(c.take(files, device, is_over)),
            #[cfg(target_os = "macos")]
            Self::MacOs(c) => Some(Box::pin(carry::take(c.drags(), files, device, is_over))),
            #[cfg(test)]
            Self::Recording(r) => {
                let system = r.system.borrow().clone()?;
                Some(Box::pin(carry::take(system, files, device, is_over)))
            }
            _ => None,
        }
    }

    /// Whether the button is still held since [`Self::take`].
    #[cfg(feature = "drag")]
    pub fn still_held(&self, clicks: u64) -> bool {
        match self {
            #[cfg(target_os = "linux")]
            Self::Wayland(c) => clicks == 0 && !c.is_let_go(),
            #[cfg(target_os = "macos")]
            Self::MacOs(c) => c.drags().button() == (true, clicks),
            #[cfg(test)]
            Self::Recording(r) => {
                let system = r.system.borrow().clone();
                system.is_some_and(|system| system.button() == (true, clicks))
            }
            // It has closed, and nobody saw a release.
            _ => true,
        }
    }

    /// Whether a drag is ended with what injects the input of others.
    #[cfg(feature = "drag")]
    pub fn injects_escape(&self) -> bool {
        match self {
            #[cfg(target_os = "linux")]
            Self::Wayland(_) => true,
            #[cfg(test)]
            Self::Recording(r) => r.injects_escape.get(),
            _ => false,
        }
    }

    /// Waits for the next report. Dropping the future loses nothing.
    pub async fn next(&mut self) -> Captured {
        match self {
            #[cfg(target_os = "linux")]
            Self::X11(c) => c.next().await,
            #[cfg(target_os = "linux")]
            Self::Wayland(c) => c.next().await,
            #[cfg(target_os = "macos")]
            Self::MacOs(c) => c.next().await,
            #[cfg(windows)]
            Self::Windows(c) => c.next().await,
            _ => std::future::pending().await,
        }
    }

    pub async fn close(self) {
        match self {
            #[cfg(target_os = "linux")]
            Self::X11(c) => c.close().await,
            #[cfg(target_os = "linux")]
            Self::Wayland(c) => c.close().await,
            #[cfg(target_os = "macos")]
            Self::MacOs(c) => c.close(),
            #[cfg(windows)]
            Self::Windows(c) => drop(c),
            Self::None { .. } => {}
            #[cfg(test)]
            Self::Recording(r) => r.log("close"),
        }
    }
}

#[cfg(test)]
pub mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::{Reason, Watch};

    /// Capture that writes down what it is asked to do.
    #[derive(Clone, Default)]
    pub struct Recorder {
        log: Rc<RefCell<Vec<String>>>,
        pub watched: Rc<RefCell<Watch>>,
        /// Why it does not begin.
        pub refuses: Rc<RefCell<Option<Reason>>>,
        /// So many times it was told that something was injected.
        pub injected: Rc<std::cell::Cell<u32>>,
        /// Where it came in last.
        pub came_in: Rc<std::cell::Cell<Option<(super::Edge, f64)>>>,
        pub is_wayland: Rc<std::cell::Cell<bool>>,
        pub stays: Rc<std::cell::Cell<bool>>,
        pub is_away: Rc<std::cell::Cell<bool>>,
        pub is_scroll_lock_on: Rc<std::cell::Cell<bool>>,
        /// `None`: 1.
        pub scale: Rc<std::cell::Cell<Option<f64>>>,
        #[cfg(feature = "drag")]
        pub system: Rc<RefCell<Option<std::sync::Arc<dyn super::super::carry::System>>>>,
        #[cfg(feature = "drag")]
        pub injects_escape: Rc<std::cell::Cell<bool>>,
    }

    impl Recorder {
        pub fn log(&self, what: impl Into<String>) {
            self.log.borrow_mut().push(what.into());
        }

        pub fn take(&self) -> Vec<String> {
            self.log.take()
        }

        pub fn watch(&self, watch: &Watch) -> Result<(), String> {
            *self.watched.borrow_mut() = watch.clone();
            match self.refuses.borrow().clone() {
                Some(reason) => Err(reason.text),
                None => Ok(()),
            }
        }

        pub fn start(&self) -> Result<(), Reason> {
            if let Some(reason) = self.refuses.borrow().clone() {
                return Err(reason);
            }
            self.log("start");
            Ok(())
        }
    }
}
