// SPDX-License-Identifier: GPL-3.0-only

//! The real screen as what takes the pictures.

use crate::End;
use crate::show::{Begin, Source};

#[cfg(not(target_os = "linux"))]
pub fn open(_: Begin) -> Result<Box<dyn Source>, End> {
    // macOS with 11f, Windows with 11g.
    Err(End::NothingToShow)
}

#[cfg(target_os = "linux")]
pub fn open(begin: Begin) -> Result<Box<dyn Source>, End> {
    let Begin {
        always,
        token,
        ends,
        says,
    } = begin;
    let ask = Ask {
        always,
        token,
        tell: Box::new(move |told| match told {
            Told::Asks(asks) => says(FromMedia::Desktop { asks }),
            Told::Token(token) => says(FromMedia::Token { token }),
            // Whoever takes the pictures may wait for the view just now.
            Told::Ended(end) => ends(over(end)),
        }),
    };
    let screen = Screen::open(ask).map_err(|why| match why {
        // A no to the desktop's question.
        NotOpen::SaidNo => End::Permission,
        NotOpen::Locked => End::Locked,
        NotOpen::NotThere(why) => {
            log(&why);
            End::NothingToShow
        }
    })?;
    Ok(Box::new(Real {
        screen,
        next: Instant::now(),
        next_pointer: Instant::now(),
        place: None,
        is_dark: false,
    }))
}

#[cfg(target_os = "linux")]
use {
    crate::capture::{Ask, End as Over, NotOpen, Screen, Told},
    crate::message::Pointer,
    crate::show::New,
    crate::tiles::{Frame, Rect},
    deskweave_core::screen_line::FromMedia,
    std::io::Write,
    std::os::fd::{AsFd, AsRawFd},
    std::thread::sleep,
    std::time::{Duration, Instant},
};

/// To the log of the service, which hears it if somebody asked for that.
#[cfg(target_os = "linux")]
fn log(why: &str) {
    // `eprintln` would end the program if nobody can hear it.
    let _ = writeln!(std::io::stderr(), "screen: {why}");
}

/// A mouse can report 1000 times a second. More often than this nobody looks what is new, and the view takes no more
/// than 200 news of the pointer in a second.
#[cfg(target_os = "linux")]
const TURN: Duration = Duration::from_micros(16_667);

#[cfg(target_os = "linux")]
struct Real {
    screen: Screen,
    next: Instant,
    next_pointer: Instant,
    /// As the view knows it.
    place: Option<Option<(u16, u16)>>,
    is_dark: bool,
}

#[cfg(target_os = "linux")]
impl Source for Real {
    fn wait(&mut self) -> Result<New, End> {
        self.screen.want_picture();
        loop {
            sleep(self.next.saturating_duration_since(Instant::now()));
            self.next = Instant::now() + TURN;
            let news = self.screen.news().map_err(over)?;
            if news.is_dark != self.is_dark {
                self.is_dark = news.is_dark;
                return Ok(New::ScreenOff(news.is_dark));
            }
            if news.picture {
                return Ok(New::Picture);
            }
            if news.pointer {
                return Ok(New::Pointer);
            }
            // Some desktops have to be asked whether the display is on again.
            let limit = news.again.map_or(-1, |time| time.as_millis() as i32 + 1);
            let mut socket = libc::pollfd {
                fd: self.screen.as_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: it is one entry, and it lives until the call is over. An error is only another turn.
            unsafe { libc::poll(&raw mut socket, 1, limit) };
        }
    }

    fn grab(&mut self) -> Result<(Frame<'_>, &[Rect]), End> {
        self.screen.grab().map_err(over)
    }

    fn pointer(&mut self) -> Result<Vec<Pointer>, End> {
        let begin = Instant::now();
        if begin < self.next_pointer {
            return Ok(Vec::new());
        }
        self.next_pointer = begin + TURN;
        let now = self.screen.pointer().map_err(over)?;
        let mut new: Vec<_> = now.shape.map(Pointer::Shape).into_iter().collect();
        if self.place != Some(now.place) {
            self.place = Some(now.place);
            new.push(Pointer::Place(now.place));
        }
        Ok(new)
    }
}

#[cfg(target_os = "linux")]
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
