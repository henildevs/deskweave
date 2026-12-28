// SPDX-License-Identifier: GPL-3.0-only

//! The real screen as what takes the pictures.

use crate::End;
use crate::show::{Ends, Source};

#[cfg(not(any(target_os = "linux", windows)))]
pub fn open(_: Ends) -> Result<Box<dyn Source>, End> {
    // macOS with 11f.
    Err(End::NothingToShow)
}

#[cfg(target_os = "linux")]
pub fn open(_: Ends) -> Result<Box<dyn Source>, End> {
    // GNOME and KDE ask the person, and the service has to know of it. It does when the parts are joined.
    let screen = Screen::open_unasked().map_err(|NotThere(why)| {
        log(&why);
        End::NothingToShow
    })?;
    Ok(Real::of(screen))
}

/// A lock ends it at once, also while nothing changes on the screen.
#[cfg(windows)]
pub fn open(ends: Ends) -> Result<Box<dyn Source>, End> {
    let ended = Box::new(move || ends(over(Over::Locked)));
    let screen = Screen::open(ended).map_err(|why| match why {
        NotOpen::Locked => End::Locked,
        NotOpen::SaidNo => End::Permission,
        NotOpen::NotThere(why) => {
            log(&why);
            End::NothingToShow
        }
    })?;
    Ok(Real::of(screen))
}

#[cfg(windows)]
use crate::capture::NotOpen;
#[cfg(target_os = "linux")]
use {
    crate::capture::NotThere,
    std::os::fd::{AsFd, AsRawFd},
};
#[cfg(any(target_os = "linux", windows))]
use {
    crate::capture::{End as Over, Screen},
    crate::message::Pointer,
    crate::show::New,
    crate::tiles::{Frame, Rect},
    std::io::Write,
    std::thread::sleep,
    std::time::{Duration, Instant},
};

/// To the log of the service, which hears it if somebody asked for that.
#[cfg(any(target_os = "linux", windows))]
fn log(why: &str) {
    // `eprintln` would end the program if nobody can hear it.
    let _ = writeln!(std::io::stderr(), "screen: {why}");
}

/// A mouse can report 1000 times a second. More often than this nobody looks what is new, and the view takes no more
/// than 200 news of the pointer in a second.
#[cfg(any(target_os = "linux", windows))]
const TURN: Duration = Duration::from_micros(16_667);

#[cfg(any(target_os = "linux", windows))]
struct Real {
    screen: Screen,
    next: Instant,
    /// As the view knows it.
    place: Option<Option<(u16, u16)>>,
    is_dark: bool,
}

#[cfg(any(target_os = "linux", windows))]
impl Real {
    fn of(screen: Screen) -> Box<dyn Source> {
        Box::new(Self {
            screen,
            next: Instant::now(),
            place: None,
            is_dark: false,
        })
    }
}

#[cfg(any(target_os = "linux", windows))]
impl Source for Real {
    fn wait(&mut self, limit: Option<Duration>) -> Result<Option<New>, End> {
        let until = limit.map(|limit| Instant::now() + limit);
        self.screen.want_picture();
        loop {
            sleep(self.next.saturating_duration_since(Instant::now()));
            self.next = Instant::now() + TURN;
            let news = self.screen.news().map_err(over)?;
            if news.is_dark != self.is_dark {
                self.is_dark = news.is_dark;
                return Ok(Some(New::ScreenOff(news.is_dark)));
            }
            if news.picture {
                return Ok(Some(New::Picture));
            }
            if news.pointer {
                return Ok(Some(New::Pointer));
            }
            let left = until.map(|until| until.saturating_duration_since(Instant::now()));
            if left.is_some_and(|left| left.is_zero()) {
                return Ok(None);
            }
            // Some desktops have to be asked whether the display is on again.
            let limit = news.again.into_iter().chain(left).min();
            #[cfg(windows)]
            self.screen.wait(limit);
            #[cfg(target_os = "linux")]
            {
                let limit = limit.map_or(-1, |time| time.as_millis() as i32 + 1);
                let mut socket = libc::pollfd {
                    fd: self.screen.as_fd().as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: it is one entry, and it lives until the call is over. An error is only another turn.
                unsafe { libc::poll(&raw mut socket, 1, limit) };
            }
        }
    }

    fn grab(&mut self) -> Result<(Frame<'_>, &[Rect]), End> {
        self.screen.grab().map_err(over)
    }

    fn pointer(&mut self) -> Result<Vec<Pointer>, End> {
        let now = self.screen.pointer().map_err(over)?;
        let mut new: Vec<_> = now.shape.map(Pointer::Shape).into_iter().collect();
        if self.place != Some(now.place) {
            self.place = Some(now.place);
            new.push(Pointer::Place(now.place));
        }
        Ok(new)
    }
}

#[cfg(any(target_os = "linux", windows))]
fn over(end: Over) -> End {
    match end {
        Over::Stopped => End::Stopped,
        Over::Locked => End::Locked,
        Over::Gone => End::DisplayGone,
        Over::Broken(why) => {
            log(&why);
            End::Broken
        }
    }
}
