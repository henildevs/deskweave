// SPDX-License-Identifier: GPL-3.0-only

//! The picture of the main display, for each system in its own way. For who uses it they all look the same.

#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "linux")]
mod memory;
#[cfg(target_os = "linux")]
pub mod wayland;
#[cfg(target_os = "linux")]
pub mod x11;

#[cfg(target_os = "linux")]
use std::os::fd::{AsFd, BorrowedFd};
use std::time::Duration;

#[cfg(target_os = "linux")]
use crate::tiles::{Frame, Rect};

/// The longest side of the pointer's picture. A larger one is made smaller.
pub const LARGEST_POINTER: u16 = 384;

/// There is no picture to be had here. The text is for the log.
#[derive(Debug)]
pub struct NotThere(pub String);

/// What macOS does while the capture begins, and later.
#[cfg(target_os = "macos")]
#[derive(Debug, PartialEq, Eq)]
pub enum Told {
    /// It asks the person now, or has its answer.
    Asks(bool),
    /// The capture is over. The next `news()` says the same, but whoever fetches the pictures may be waiting for something else.
    Ended(End),
}

/// How the capture begins where macOS asks the person itself.
#[cfg(target_os = "macos")]
pub struct Ask {
    /// The person has allowed it once and for all.
    pub always: bool,
    /// Called in a thread of macOS.
    pub tell: Box<dyn FnMut(Told) + Send>,
}

/// Why there is no capture.
#[cfg(target_os = "macos")]
#[derive(Debug)]
pub enum NotOpen {
    /// The person said no to macOS, or has not given the permission.
    SaidNo,
    /// The screen is locked, and nobody was asked.
    Locked,
    /// The text is for the log.
    NotThere(String),
}

/// The capture is over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    /// The person stopped it in the desktop.
    #[cfg(target_os = "macos")]
    Stopped,
    /// The screen was locked, or the person there went away from this desktop in another way.
    #[cfg(target_os = "macos")]
    Locked,
    /// The permission was taken away.
    #[cfg(target_os = "macos")]
    Forbidden,
    /// The display that is shown was taken away.
    Gone,
    /// The connection ended. The text is for the log.
    Broken(String),
}

/// What is there to be fetched. It stays so until it is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct News {
    pub picture: bool,
    pub pointer: bool,
    /// The display is switched off to save power, so no picture comes. It goes on by itself, and then this is false again. Not
    /// every desktop lets us know when it happens later on: then the last picture just stays.
    pub is_dark: bool,
    /// After this time `news()` wants to be called again, even if nothing can be read.
    pub again: Option<Duration>,
}

#[derive(Debug)]
pub struct Pointer {
    /// On the display that is shown. `None` while it is on another one.
    pub place: Option<(u16, u16)>,
    /// Only if it is another one than the last time.
    pub shape: Option<Shape>,
}

/// Each pixel is `0xAARRGGBB`, the colours already multiplied by A.
#[derive(Debug, PartialEq, Eq)]
pub struct Shape {
    pub width: u16,
    pub height: u16,
    pub hot_x: u16,
    pub hot_y: u16,
    pub pixels: Vec<u32>,
}

/// The main display of this desktop, whichever it is.
#[cfg(target_os = "linux")]
#[allow(clippy::large_enum_variant)] // There is only one of it.
pub enum Screen {
    X11(x11::X11),
    Wayland(wayland::Wayland),
}

#[cfg(target_os = "linux")]
impl Screen {
    pub fn open() -> Result<Self, NotThere> {
        // On Wayland there is mostly an X11 as well, for old programs. It shows nothing else.
        if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|name| !name.is_empty()) {
            return wayland::Wayland::open().map(Self::Wayland);
        }
        x11::X11::open().map(Self::X11)
    }

    /// The next picture could go out now. X11 makes it only when it is fetched, so there is nothing to ask for.
    pub fn want_picture(&mut self) {
        if let Self::Wayland(wayland) = self {
            wayland.want_picture();
        }
    }

    /// The last call before each wait for the descriptor.
    pub fn news(&mut self) -> Result<News, End> {
        match self {
            Self::X11(x11) => x11.news(),
            Self::Wayland(wayland) => wayland.news(),
        }
    }

    pub fn grab(&mut self) -> Result<(Frame<'_>, &[Rect]), End> {
        match self {
            Self::X11(x11) => x11.grab(),
            Self::Wayland(wayland) => wayland.grab(),
        }
    }

    pub fn pointer(&mut self) -> Result<Pointer, End> {
        match self {
            Self::X11(x11) => x11.pointer(),
            Self::Wayland(wayland) => wayland.pointer(),
        }
    }
}

#[cfg(target_os = "linux")]
impl AsFd for Screen {
    fn as_fd(&self) -> BorrowedFd<'_> {
        match self {
            Self::X11(x11) => x11.as_fd(),
            Self::Wayland(wayland) => wayland.as_fd(),
        }
    }
}

/// The main display of macOS.
#[cfg(target_os = "macos")]
pub use macos::Mac as Screen;

/// The pointer's picture, with every second, third, ... pixel if it is too large.
#[cfg(target_os = "linux")]
fn small((width, height): (u16, u16), hot: (u16, u16), pixels: &[u32]) -> Shape {
    if width == 0 || height == 0 || pixels.len() < usize::from(width) * usize::from(height) {
        return Shape {
            width: 1,
            height: 1,
            hot_x: 0,
            hot_y: 0,
            pixels: vec![0],
        };
    }
    let step = width.max(height).div_ceil(LARGEST_POINTER);
    let rows = pixels.chunks_exact(width.into()).take(height.into());
    let pixels = rows
        .step_by(step.into())
        .flat_map(|row| row.iter().copied().step_by(step.into()))
        .collect();
    let (width, height) = (width.div_ceil(step), height.div_ceil(step));
    Shape {
        width,
        height,
        hot_x: (hot.0 / step).min(width - 1),
        hot_y: (hot.1 / step).min(height - 1),
        pixels,
    }
}
