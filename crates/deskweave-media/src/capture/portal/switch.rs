// SPDX-License-Identifier: GPL-3.0-only

//! When the desktop draws for us. This knows only what it is told, and when: nothing of PipeWire, and it has no clock.
//!
//! Nobody looks: then it is off. And a desktop can leave a picture out without a word, also when that was the last change for a
//! long time. Where that may have happened, it is switched off and on: after that comes a picture of the whole screen.

use std::time::{Duration, Instant};

/// Something new lies here, and for so long nobody has asked for it: nobody looks.
pub const NOBODY: Duration = Duration::from_secs(1);
/// So long no picture came: then the desktop has time to draw one that may be missing.
pub const QUIET: Duration = Duration::from_millis(250);
/// So long the first picture may take. Twice as long after each try, for a desktop that is slow or dark.
const FIRST: Duration = Duration::from_millis(500);
const LONGEST: Duration = Duration::from_secs(8);
/// So long after the first picture that follows a pause it is done once more: until then changes can be missing, too. Not each
/// desktop needs it, but it costs only one picture.
const ONCE_MORE: Duration = Duration::from_secs(1);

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
    /// When the last picture came, or when it was switched on.
    came: Instant,
    /// No picture has come since it was switched on.
    is_first: bool,
    patience: Duration,
    /// Nobody had looked, and since then no picture has come.
    was_pause: bool,
    once_more: Option<Instant>,
    /// The desktop may have had no memory for a picture.
    was_short: bool,
    /// When a buffer was given back. A desktop that has much to do sees it only after some pictures more.
    back: Vec<Instant>,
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
            was_pause: true,
            once_more: None,
            was_short: false,
            back: Vec::new(),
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

    pub fn gave_back(&mut self, now: Instant) {
        self.back.push(now);
    }

    /// The desktop gave a picture, or only the pointer, and `away` buffers are not with us now. Whether all of the picture is new.
    pub fn came(&mut self, is_picture: bool, away: usize, now: Instant) -> bool {
        let is_first = self.is_first;
        // Otherwise it was on its way, and after the next switch there is another first one.
        if self.is_on {
            self.back.retain(|at| now.duration_since(*at) < QUIET);
            // The first one shows all that there is. With three buffers in all (KDE) this would never end otherwise.
            self.was_short |= !is_first && away <= self.back.len() + 1;
            if is_picture {
                self.came = now;
                if is_first {
                    (self.is_first, self.patience) = (false, FIRST);
                    let was_pause = std::mem::take(&mut self.was_pause);
                    self.once_more = was_pause.then(|| now + ONCE_MORE);
                }
            }
        }
        is_first
    }

    /// `is_paused`: the desktop has heard that it shall not draw, which can take a while. `has_news`: something can be fetched.
    pub fn turn(&mut self, is_paused: bool, has_news: bool, now: Instant) -> Turn {
        if self.nobody(has_news).is_some_and(|at| at <= now) {
            (self.is_wanted, self.has_called) = (false, false);
            (self.was_pause, self.patience) = (true, FIRST);
        }
        let mut turn = Turn::default();
        if !self.is_on {
            if self.is_wanted && is_paused {
                (self.is_on, self.is_first, self.came) = (true, true, now);
                (self.once_more, self.was_short) = (None, false);
                turn.tell = Some(true);
            }
        } else if !self.is_wanted {
            self.is_on = false;
            turn.tell = Some(false);
        } else if self.missing().is_some_and(|at| at <= now) {
            self.is_on = false;
            turn.tell = Some(false);
            if self.is_first {
                self.patience = LONGEST.min(self.patience * 2);
                // Nothing has come, so who looks may sleep, and may also be gone.
                if !has_news && !self.has_called {
                    (self.asked, self.has_called, turn.call) = (now, true, true);
                }
            }
        }
        let missing = self.missing().filter(|_| self.is_on);
        turn.wake = self.nobody(has_news).into_iter().chain(missing).min();
        turn
    }

    /// When it is sure that nobody looks.
    fn nobody(&self, has_news: bool) -> Option<Instant> {
        (self.is_wanted && (has_news || self.has_called)).then(|| self.asked + NOBODY)
    }

    /// When it is switched off and on, as a picture may be missing.
    fn missing(&self) -> Option<Instant> {
        if self.is_first {
            return Some(self.came + self.patience);
        }
        let quiet = self.was_short.then(|| self.came + QUIET);
        self.once_more.or(quiet)
    }
}

#[cfg(test)]
mod tests;
