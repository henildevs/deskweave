// SPDX-License-Identifier: GPL-3.0-only

//! When the desktop draws for us. This knows only what it is told, and when: nothing of PipeWire, and it has no clock.
//!
//! While nobody looks it is off. And where a picture is lost, or may be, it is switched off and on: after that comes one of the
//! whole screen. Otherwise the last change could stay unseen for a long time.

use std::time::{Duration, Instant};

/// Something new lies here, and for so long nobody has asked for it: nobody looks.
pub const NOBODY: Duration = Duration::from_secs(1);
/// While more pictures come, one that is lost needs nothing.
const QUIET: Duration = Duration::from_millis(250);
/// So long the first picture may take. Twice as long after each try, for a desktop that is slow or dark.
const FIRST: Duration = Duration::from_millis(500);
/// After the second one it is not lost any more. Without a limit it would never end where the guess is wrong.
const TRIES: u8 = 2;
const LONGEST: Duration = Duration::from_secs(8);
/// So long somebody counts as slow. A copy of each picture costs something, and perhaps the computer only had much to do.
const SLOW: Duration = Duration::from_secs(60);

pub struct Switch {
    /// What the desktop was told.
    is_on: bool,
    /// Somebody looks.
    is_wanted: bool,
    /// When somebody asked the last time. Who sleeps until the bell rings may have done that long ago, so it also counts from
    /// the moment when it rang.
    asked: Instant,
    /// It rang only to hear whether somebody is there.
    has_called: bool,
    /// When something came, or when it was switched on. While a picture is missing it stays.
    came: Instant,
    /// No picture has come since it was switched on.
    is_first: bool,
    patience: Duration,
    /// One was lost, and since then only the pointer has come.
    is_missing: bool,
    /// One that followed the last one may be lost, and nobody says so.
    is_next_lost: bool,
    /// So often it was switched off and on for that, since the last picture that was new.
    tries: u8,
    /// When whoever looks had kept a picture for so long that another one was lost, or may be.
    was_slow: Option<Instant>,
}

pub struct Came {
    /// Otherwise only the pointer.
    pub is_picture: bool,
    pub is_one_lost: bool,
    pub is_next_lost: bool,
}

pub struct Now {
    pub at: Instant,
    /// The desktop has heard that it shall not draw. That can take a while.
    pub is_paused: bool,
    /// Something can be fetched.
    pub has_news: bool,
}

/// What is to be done.
#[derive(Debug, Default, PartialEq)]
pub struct Turn {
    /// The desktop shall draw, or not.
    pub tell: Option<bool>,
    /// Ring the bell: whoever looks asks then.
    pub call: bool,
    /// Come here again at this time, if nothing happens before.
    pub wake: Option<Instant>,
}

impl Switch {
    /// It is on from the beginning.
    pub fn new(now: Instant) -> Self {
        Self {
            is_on: true,
            is_wanted: true,
            asked: now,
            has_called: false,
            came: now,
            is_first: true,
            patience: FIRST,
            is_missing: false,
            is_next_lost: false,
            tries: 0,
            was_slow: None,
        }
    }

    /// Somebody looks. Whether nobody had, so that the desktop has to hear of it.
    pub fn asked(&mut self, now: Instant) -> bool {
        (self.asked, self.has_called) = (now, false);
        !std::mem::replace(&mut self.is_wanted, true)
    }

    /// Something can be fetched, and before there was nothing.
    pub fn has_news(&mut self, now: Instant) {
        self.asked = now;
    }

    pub fn is_wanted(&self) -> bool {
        self.is_wanted
    }

    /// Whoever looks shall keep no buffer.
    pub fn is_slow(&self, now: Instant) -> bool {
        self.was_slow.is_some_and(|was| now < was + SLOW)
    }

    /// The desktop gave something. Whether all of the picture counts as new.
    pub fn came(&mut self, new: &Came, now: Instant) -> bool {
        let is_whole = self.is_first || self.is_missing || new.is_one_lost;
        // Otherwise it was on its way, and after the next switch there is another first one.
        if self.is_on && new.is_picture {
            if !self.is_first {
                self.tries = 0;
            }
            (self.came, self.is_first, self.is_missing) = (now, false, false);
            self.is_next_lost = new.is_next_lost;
            self.patience = FIRST;
        } else if !self.is_first && !self.is_missing {
            (self.came, self.is_missing) = (now, new.is_one_lost);
            self.is_next_lost |= new.is_next_lost;
        }
        is_whole
    }

    pub fn turn(&mut self, now: &Now) -> Turn {
        if self.nobody(now).is_some_and(|at| at <= now.at) {
            (self.is_wanted, self.has_called) = (false, false);
            (self.patience, self.tries) = (FIRST, 0);
        }
        let mut turn = Turn::default();
        if !self.is_on {
            if self.is_wanted && now.is_paused {
                (self.is_on, self.is_first, self.came) = (true, true, now.at);
                self.is_missing = false;
                turn.tell = Some(true);
            }
        } else if !self.is_wanted {
            self.is_on = false;
            turn.tell = Some(false);
        } else if self.missing(now).is_some_and(|at| at <= now.at) {
            self.is_on = false;
            if !self.is_first {
                self.tries += u8::from(!self.is_missing);
                self.was_slow = Some(now.at);
            }
            turn.tell = Some(false);
            if self.is_first {
                self.patience = LONGEST.min(self.patience * 2);
                // Nothing has come, so who looks may sleep, and may also be gone.
                if !now.has_news && !self.has_called {
                    (self.asked, self.has_called, turn.call) = (now.at, true, true);
                }
            }
        }
        let missing = self.missing(now).filter(|_| self.is_on);
        turn.wake = self.nobody(now).into_iter().chain(missing).min();
        turn
    }

    /// When it is sure that nobody looks.
    fn nobody(&self, now: &Now) -> Option<Instant> {
        (self.is_wanted && (now.has_news || self.has_called)).then(|| self.asked + NOBODY)
    }

    /// When it is switched off and on for a picture that is missing, or may be.
    fn missing(&self, now: &Now) -> Option<Instant> {
        if self.is_first {
            return Some(self.came + self.patience);
        }
        // Whoever looks still has the one before it, and that may be just what is in the way.
        if now.has_news {
            return None;
        }
        (self.is_missing || self.is_next_lost && self.tries < TRIES).then(|| self.came + QUIET)
    }
}

#[cfg(test)]
mod tests;
