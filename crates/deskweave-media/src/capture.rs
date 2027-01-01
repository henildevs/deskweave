// SPDX-License-Identifier: GPL-3.0-only

//! The picture of one display, for each system in its own way. For who uses it they all look the same.

#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "linux")]
mod memory;
#[cfg(target_os = "linux")]
mod pipewire;
#[cfg(target_os = "linux")]
mod pod;
#[cfg(target_os = "linux")]
pub mod portal;
#[cfg(target_os = "linux")]
mod ring;
#[cfg(target_os = "linux")]
pub mod wayland;
#[cfg(windows)]
pub mod windows;
#[cfg(target_os = "linux")]
pub mod x11;

#[cfg(target_os = "linux")]
use std::fs::File;
#[cfg(target_os = "linux")]
use std::io::{Read as _, Write as _};
#[cfg(target_os = "linux")]
use std::os::fd::{AsFd, AsRawFd as _, BorrowedFd, FromRawFd as _, OwnedFd};
use std::time::Duration;

#[cfg(target_os = "linux")]
use crate::tiles::{Frame, Rect};

/// The longest side of the pointer's picture. A larger one is made smaller.
pub const LARGEST_POINTER: u16 = 384;

/// There is no picture to be had here. The text is for the log.
#[derive(Debug)]
pub struct NotThere(pub String);

/// What the desktop does while the capture begins.
#[derive(PartialEq, Eq)]
pub enum Told {
    /// It may ask the person now, or has its answer.
    Asks(bool),
    /// For the next time, in place of the old one, so that it does not ask again. An empty one: there is none.
    /// Whoever has it can see the screen, so it is a secret.
    Token(String),
    /// The capture is over. The next `news()` says the same, but whoever fetches the pictures may be waiting for something else.
    /// Not each desktop tells it.
    Ended(End),
}

/// Without the token, so that it gets into no log.
impl std::fmt::Debug for Told {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Asks(asks) => f.debug_tuple("Asks").field(asks).finish(),
            Self::Token(_) => f.write_str("Token"),
            Self::Ended(end) => f.debug_tuple("Ended").field(end).finish(),
        }
    }
}

/// How the capture begins on a desktop that asks the person itself.
pub struct Ask {
    /// The person has allowed it once and for all.
    pub always: bool,
    /// The last one that came as [`Told::Token`].
    pub token: Option<String>,
    /// Called in the thread of the capture. That one ends with the [`Screen`], so it cannot be dropped in there.
    pub tell: Box<dyn FnMut(Told) + Send>,
}

/// Why there is no capture.
#[derive(Debug)]
pub enum NotOpen {
    /// The person said no to the desktop.
    SaidNo,
    /// The screen is locked, and nobody was asked.
    Locked,
    /// The text is for the log.
    NotThere(String),
}

impl<T: Into<String>> From<T> for NotOpen {
    fn from(text: T) -> Self {
        Self::NotThere(text.into())
    }
}

/// The capture is over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    /// The person stopped it in the desktop.
    Stopped,
    /// The screen was locked. On Windows and macOS also: the person there went away from this desktop in another way.
    Locked,
    /// The permission was taken away.
    #[cfg(target_os = "macos")]
    Forbidden,
    /// The display that is shown was taken away or switched off, or its desktop ended (X11, wlroots). On GNOME this is also any
    /// other change of the displays.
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
    Portal(portal::Portal),
}

#[cfg(target_os = "linux")]
impl Screen {
    /// Waits as long as the person takes to answer, where the desktop asks.
    pub fn open(ask: Ask) -> Result<Self, NotOpen> {
        match Self::open_unasked() {
            // GNOME and KDE.
            Err(NotThere(why)) if why == wayland::LETS_NOBODY => {
                portal::Portal::open(ask).map(Self::Portal)
            }
            other => other.map_err(|NotThere(why)| why.into()),
        }
    }

    /// GNOME and KDE: they give their picture only after a question.
    pub fn has_to_ask() -> bool {
        matches!(Self::open_unasked(), Err(NotThere(why)) if why == wayland::LETS_NOBODY)
    }

    /// Only where the desktop asks nobody.
    pub fn open_unasked() -> Result<Self, NotThere> {
        // On Wayland there is mostly an X11 as well, for old programs. It shows nothing else.
        if std::env::var_os("WAYLAND_DISPLAY").is_none_or(|name| name.is_empty()) {
            return x11::X11::open().map(Self::X11);
        }
        wayland::Wayland::open().map(Self::Wayland)
    }

    /// The next picture could go out now. X11 makes it only when it is fetched, so there is nothing to ask for.
    pub fn want_picture(&mut self) {
        match self {
            Self::X11(_) => {}
            Self::Wayland(wayland) => wayland.want_picture(),
            Self::Portal(portal) => portal.want_picture(),
        }
    }

    /// The last call before each wait for the descriptor.
    pub fn news(&mut self) -> Result<News, End> {
        match self {
            Self::X11(x11) => x11.news(),
            Self::Wayland(wayland) => wayland.news(),
            Self::Portal(portal) => portal.news(),
        }
    }

    /// For who looks at no picture now: takes what the desktop tells off its hands, and asks for nothing. So GNOME and KDE go
    /// on drawing nothing for us.
    pub fn heed(&mut self) -> Result<(), End> {
        match self {
            Self::X11(x11) => x11.news().map(drop),
            Self::Wayland(wayland) => wayland.news().map(drop),
            Self::Portal(portal) => portal.heed(),
        }
    }

    /// Waits until `news` may have something to say, at most so long. `news` is the last call before it.
    pub fn wait(&self, limit: Option<Duration>) {
        self.wait_or(None, limit);
    }

    /// The same, or until somebody rings.
    pub fn wait_or(&self, bell: Option<&Bell>, limit: Option<Duration>) {
        wait(self.as_fd(), bell.map(Bell::as_fd), limit);
    }

    /// Which one is shown, and how many there are to choose from, both from 1. Not each desktop lets us choose.
    pub fn screens(&self) -> (u8, u8) {
        match self {
            Self::X11(x11) => x11.screens(),
            Self::Wayland(wayland) => wayland.screens(),
            // The person has picked one in the question of the desktop.
            Self::Portal(_) => (1, 1),
        }
    }

    /// Shows this one from now on, or the next one that is still there. `false`: the old one stays.
    pub fn choose(&mut self, number: u8) -> Result<bool, End> {
        match self {
            Self::X11(x11) => x11.choose(number),
            Self::Wayland(wayland) => wayland.choose(number),
            Self::Portal(_) => Ok(false),
        }
    }

    pub fn grab(&mut self) -> Result<(Frame<'_>, &[Rect]), End> {
        match self {
            Self::X11(x11) => x11.grab(),
            Self::Wayland(wayland) => wayland.grab(),
            Self::Portal(portal) => portal.grab(),
        }
    }

    pub fn pointer(&mut self) -> Result<Pointer, End> {
        match self {
            Self::X11(x11) => x11.pointer(),
            Self::Wayland(wayland) => wayland.pointer(),
            Self::Portal(portal) => portal.pointer(),
        }
    }
}

#[cfg(target_os = "linux")]
impl AsFd for Screen {
    fn as_fd(&self) -> BorrowedFd<'_> {
        match self {
            Self::X11(x11) => x11.as_fd(),
            Self::Wayland(wayland) => wayland.as_fd(),
            Self::Portal(portal) => portal.as_fd(),
        }
    }
}

/// One display of Windows, first the main one.
#[cfg(windows)]
pub use windows::Windows as Screen;

/// The main display of macOS.
#[cfg(target_os = "macos")]
pub use macos::Mac as Screen;

/// Can be read as soon as another thread has rung.
#[cfg(target_os = "linux")]
pub struct Bell(File);

#[cfg(target_os = "linux")]
impl Bell {
    pub fn new() -> std::io::Result<Self> {
        // SAFETY: it takes no pointer.
        let bell = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if bell < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: it is new, and nobody else has it.
        Ok(Self(File::from(unsafe { OwnedFd::from_raw_fd(bell) })))
    }

    pub fn ring(&self) {
        // It cannot be full: nobody rings so often.
        let _ = (&self.0).write(&1_u64.to_ne_bytes());
    }

    /// Whether anybody has rung since the last time.
    pub fn silence(&self) -> bool {
        (&self.0).read(&mut [0; 8]).is_ok()
    }

    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

/// Waits until one of them has something to read, at most so long. Whether there is.
#[cfg(target_os = "linux")]
fn wait(from: BorrowedFd<'_>, or: Option<BorrowedFd<'_>>, limit: Option<Duration>) -> bool {
    // What has no number is passed over.
    let mut both = [from.as_raw_fd(), or.map_or(-1, |or| or.as_raw_fd())].map(|fd| libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    });
    // SAFETY: there are two entries, and both stay open until the call is over.
    unsafe { libc::poll(both.as_mut_ptr(), 2, whole_ms(limit)) > 0 }
}

/// Never shorter than `limit`: whoever waits for what is left of a time would else ask again and again at its end. Only what is
/// longer than a day ends after a day, as `poll` has no number for every time. Then nothing has come, and it is asked again.
#[cfg(target_os = "linux")]
fn whole_ms(limit: Option<Duration>) -> i32 {
    limit.map_or(-1, |limit| {
        let seconds = limit.as_secs().min(24 * 60 * 60) as i32;
        seconds * 1000 + limit.subsec_nanos().div_ceil(1_000_000) as i32
    })
}

/// What this clock says.
#[cfg(unix)]
pub fn clock(clock: libc::clockid_t) -> Duration {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: it only writes to `time`. It cannot fail with the clocks that we ask.
    unsafe { libc::clock_gettime(clock, &raw mut time) };
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

/// More screens than this are not offered.
#[cfg(any(target_os = "linux", windows))]
const MOST: usize = crate::message::MOST_SCREENS as usize;

/// Left edge, upper edge, width and height.
#[cfg(any(target_os = "linux", windows))]
type Place = (i32, i32, i32, i32);

/// The numbers of the screens to choose from: from left to right, and the upper one first. Two at the same place show the
/// same, so they are one.
#[cfg(any(target_os = "linux", windows))]
fn in_order(all: &[(Place, u32)], main: u32) -> Vec<u32> {
    let (mut numbers, mut last) = (Vec::new(), None);
    // The sort of the library would cost 8 KB.
    loop {
        let rest = all.iter().filter(|(at, _)| Some(*at) > last);
        let Some((at, number)) = rest.min_by_key(|(at, number)| (*at, *number != main)) else {
            break;
        };
        last = Some(*at);
        numbers.push(*number);
    }
    if let Some(shown @ MOST..) = numbers.iter().position(|number| *number == main) {
        numbers.swap(shown, MOST - 1);
    }
    numbers.truncate(MOST);
    numbers
}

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

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn no_wait_is_shorter_than_it_should_be() {
        let ms = |nanos| whole_ms(Some(Duration::from_nanos(nanos)));
        assert_eq!([0, 1, 1_000_000, 1_000_100].map(ms), [0, 1, 1, 2]);
        assert_eq!(whole_ms(Some(Duration::from_secs(5))), 5000);
        assert_eq!(whole_ms(Some(Duration::MAX)), 86_401_000);
        assert_eq!(whole_ms(None), -1);
    }
}
