// SPDX-License-Identifier: GPL-3.0-only

//! The real screen as what takes the pictures.

use crate::End;
use crate::show::{Begin, Ready, Source};

/// GNOME and KDE ask, and all for that is there before the call.
#[cfg(target_os = "linux")]
pub fn prepare(always: bool, token: Option<&str>) -> Ready {
    if !Screen::has_to_ask() {
        return Ready::later(open);
    }
    let prepared = Prepared::new(always, token);
    Ready {
        is_all_open: true,
        open: Box::new(|begin| {
            let Begin {
                ends, says, gone, ..
            } = begin;
            let portal = prepared.and_then(|all| all.open(teller(ends, says), gone));
            real(portal.map(Screen::Portal))
        }),
    }
}

#[cfg(not(target_os = "linux"))]
pub fn prepare(_: bool, _: Option<&str>) -> Ready {
    Ready::later(open)
}

#[cfg(target_os = "linux")]
fn open(_: Begin) -> Result<Box<dyn Source>, End> {
    real(Screen::open_unasked().map_err(|NotThere(why)| why.into()))
}

/// To whom the news of the desktop goes.
#[cfg(target_os = "linux")]
fn teller(ends: Ends, says: Says) -> Box<dyn FnMut(Told) + Send> {
    Box::new(move |told| match told {
        Told::Asks(asks) => says(FromMedia::Desktop { asks }),
        Told::Token(token) => says(FromMedia::Token { token }),
        // Whoever takes the pictures may wait for the view just now.
        Told::Ended(end) => ends(over(end)),
    })
}

/// A lock or a Stop in the sign of macOS ends it at once, also while nothing changes on the screen.
#[cfg(target_os = "macos")]
pub fn open(Begin { ends, .. }: Begin) -> Result<Box<dyn Source>, End> {
    let tell = Box::new(move |told| {
        if let Told::Ended(end) = told {
            ends(over(end));
        }
    });
    // With the permission. The chooser for "Once" comes with 11f2, which hands over what was allowed.
    real(Screen::open(Ask {
        always: true,
        token: None,
        tell,
    }))
}

/// A lock ends it at once, also while nothing changes on the screen.
#[cfg(windows)]
pub fn open(Begin { ends, says, .. }: Begin) -> Result<Box<dyn Source>, End> {
    let ended = Box::new(move || ends(over(Over::Locked)));
    let steady = Box::new(move || says(deskweave_core::screen_line::FromMedia::Steady));
    real(Screen::open(ended, steady))
}

fn real(screen: Result<Screen, NotOpen>) -> Result<Box<dyn Source>, End> {
    screen.map(Real::of).map_err(|why| match why {
        NotOpen::Locked => End::Locked,
        // The person said no, or a Mac has no permission.
        NotOpen::SaidNo => End::Permission,
        NotOpen::NotThere(why) => {
            log(&why);
            End::NothingToShow
        }
    })
}

#[cfg(target_os = "macos")]
use crate::capture::{Ask, Told};
#[cfg(target_os = "linux")]
use {
    crate::capture::portal::Prepared,
    crate::capture::{Bell, NotThere, Told},
    crate::show::{Ends, Says},
    deskweave_core::screen_line::FromMedia,
};
use {
    crate::capture::{End as Over, NotOpen, Screen},
    crate::message::Pointer,
    crate::process::log,
    crate::show::New,
    crate::tiles::{Frame, Rect},
    std::thread::sleep,
    std::time::{Duration, Instant},
};

/// A mouse can report 1000 times a second. More often than this nobody looks what is new, and the view takes no more
/// than 200 news of the pointer in a second.
const TURN: Duration = Duration::from_micros(16_667);

pub struct Real {
    screen: Screen,
    next: Instant,
    /// As the view knows it.
    place: Option<Option<(u16, u16)>>,
    is_dark: bool,
    /// Only if there is a choice.
    #[cfg(target_os = "linux")]
    bell: Option<&'static Bell>,
}

impl Real {
    pub fn of(screen: Screen) -> Box<dyn Source> {
        Box::new(Self {
            // It lives as long as the program. Without it the wish waits for the next picture.
            #[cfg(target_os = "linux")]
            bell: (screen.screens().1 > 1)
                .then(Bell::new)
                .and_then(Result::ok)
                .map(|bell| &*Box::leak(Box::new(bell))),
            screen,
            next: Instant::now(),
            place: None,
            is_dark: false,
        })
    }
}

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
            if self.screen.was_rung() {
                return Ok(Some(New::Wish));
            }
            #[cfg(not(target_os = "linux"))]
            self.screen.wait(limit);
            #[cfg(target_os = "linux")]
            {
                self.screen.wait_or(self.bell, limit);
                if self.bell.is_some_and(Bell::silence) {
                    return Ok(Some(New::Wish));
                }
            }
        }
    }

    fn grab(&mut self) -> Result<(Frame<'_>, &[Rect]), End> {
        self.screen.grab().map_err(over)
    }

    #[cfg(target_os = "macos")]
    fn is_hidden(&mut self) -> Result<bool, End> {
        self.screen.is_hidden().map_err(over)
    }

    #[cfg(not(target_os = "macos"))]
    fn heed(&mut self) -> Result<(), End> {
        #[cfg(target_os = "linux")]
        let heard = self.screen.heed();
        // What it took stays there for `wait`.
        #[cfg(windows)]
        let heard = self.screen.news().map(drop);
        heard.map_err(over)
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

    #[cfg(not(target_os = "macos"))]
    fn screens(&self) -> (u8, u8) {
        self.screen.screens()
    }

    #[cfg(not(target_os = "macos"))]
    fn choose(&mut self, number: u8) -> Result<bool, End> {
        let is_new = self.screen.choose(number).map_err(over)?;
        if is_new && self.screen.news().map_err(over)?.is_dark {
            // `wait` says it again, also after one that was dark: it is the answer.
            self.is_dark = false;
        }
        Ok(is_new)
    }

    #[cfg(target_os = "linux")]
    fn bell(&self) -> Option<Box<dyn Fn() + Send>> {
        let bell = self.bell?;
        Some(Box::new(|| bell.ring()))
    }

    #[cfg(windows)]
    fn bell(&self) -> Option<Box<dyn Fn() + Send>> {
        (self.screen.screens().1 > 1).then(|| self.screen.bell())
    }
}

fn over(end: Over) -> End {
    match end {
        Over::Stopped => End::Stopped,
        Over::Locked => End::Locked,
        Over::Gone => End::DisplayGone,
        #[cfg(target_os = "macos")]
        Over::Forbidden => End::Permission,
        Over::Broken(why) => {
            log(&why);
            End::Broken
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn the_service_hears_why_macos_ended_it() {
    let words = [Over::Gone, Over::Forbidden, Over::Locked, Over::Stopped].map(over);
    let right = [End::DisplayGone, End::Permission, End::Locked, End::Stopped];
    assert_eq!(words, right);
}
