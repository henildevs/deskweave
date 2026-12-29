// SPDX-License-Identifier: GPL-3.0-only

//! When the next part of a picture may go out, and how large it may be. QUIC lets out only what the network can take
//! ([`crate::way`]), and this keeps short what waits before it: that cannot be replaced by something newer.
//!
//! Neither the network nor a clock is asked here. Whoever sends tells the time.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::tiles::{LARGEST_PART, SMALLEST_ROOM};

/// Bytes in a second: 20 Mbit/s until something was measured.
const FIRST_RATE: f64 = 20e6 / 8.0;
/// 1 Mbit/s. On less nobody can look, and with less it would take too long to notice that there is more again.
const LOWEST_RATE: f64 = 1e6 / 8.0;
/// 1 Gbit/s. No picture needs more, and a view that says "got" too early does not get beyond it. How much may be under way
/// does not depend on the rate.
const HIGHEST_RATE: f64 = 1e9 / 8.0;
/// How much of a new measurement counts.
const NEW: f64 = 0.25;
/// A shorter stretch says little, as many parts can arrive at the same moment.
const STRETCH: Duration = Duration::from_millis(50);
/// What arrives sooner than this after the way itself took no time that can be measured.
const AT_ONCE: Duration = Duration::from_millis(5);
/// How long one part may keep the way busy.
const ONE_PART: Duration = Duration::from_millis(25);
/// If the way was busy for so long before anything came, it is slow, however little was sent.
const SLOW: Duration = Duration::from_millis(250);
/// After so long the way has to be empty once. Only then [`crate::way`] can measure how long it is without us.
const EMPTY_AFTER: Duration = Duration::from_secs(2);
/// Pictures that the view has not drawn.
pub const WAITING_PICTURES: usize = 2;
/// If the way holds up a picture for longer, dear tiles go at half size, until the next one as a whole would need less.
/// Whatever is under way already holds nothing up, so this fits only to that [`Pace::most`].
pub const GOOD_TIME: Duration = Duration::from_millis(125);

/// The view confirms what cannot be, so the session has to end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Untrue;

struct Part {
    number: u32,
    picture: u32,
    bytes: usize,
    sent: Instant,
}

struct Picture {
    number: u32,
    begun: Instant,
    /// All its parts are out.
    whole: bool,
}

/// What was measured since the last value.
struct Stretch {
    begun: Instant,
    bytes: usize,
    /// Only while something was under way.
    time: Duration,
    /// The rule held something back, so the way was as full as it may be.
    full: bool,
}

/// What QUIC knows about the network now.
#[derive(Clone, Copy, Debug)]
pub struct Network {
    /// So many bytes it takes at once.
    pub takes: usize,
    /// The shortest there and back so far. QUIC begins with [`crate::way::FIRST_WAY`] and only makes it shorter. So on a longer
    /// way it is too short and the rate too low, but never too high, and a view that answers late cannot make it longer.
    pub way: Duration,
}

pub struct Pace {
    rate: f64,
    pub network: Network,
    parts: VecDeque<Part>,
    under_way: usize,
    /// When it was empty.
    empty: Instant,
    pictures: VecDeque<Picture>,
    stretch: Stretch,
    /// Up to when the time of `stretch` is counted.
    counted: Instant,
}

impl Pace {
    pub fn new(now: Instant, network: Network) -> Self {
        Self {
            rate: FIRST_RATE,
            network,
            parts: VecDeque::new(),
            under_way: 0,
            empty: now,
            pictures: VecDeque::new(),
            stretch: Stretch::new(now),
            counted: now,
        }
    }

    /// So many bytes may be under way: what the network takes, and as much again behind it. A part that lost something is
    /// still under way until that has come again, and meanwhile the others go on. More would only make the next picture later.
    fn most(&self) -> usize {
        2 * self.network.takes
    }

    /// How large the next part may be, or `None` while nothing may go out.
    pub fn room(&self, now: Instant) -> Option<usize> {
        let one = (self.rate * ONE_PART.as_secs_f64()) as usize;
        let fits = self.under_way < self.most() && now < self.empty + EMPTY_AFTER;
        let free = self.parts.is_empty() || fits;
        free.then(|| one.clamp(SMALLEST_ROOM, LARGEST_PART))
    }

    /// How long so many bytes would keep the way busy.
    pub fn takes(&self, bytes: usize) -> Duration {
        Duration::from_secs_f64(bytes as f64 / self.rate)
    }

    /// Whether the view has not drawn this picture yet.
    pub fn waits_for(&self, picture: u32) -> bool {
        self.pictures.iter().any(|p| p.number == picture)
    }

    /// Whether the view keeps up, so that a new picture is worth taking.
    pub fn may_begin(&self) -> bool {
        self.pictures.len() < WAITING_PICTURES
    }

    pub fn sent(&mut self, now: Instant, number: u32, picture: u32, bytes: usize, last: bool) {
        if self.parts.is_empty() {
            self.empty = now;
        }
        self.parts.push_back(Part {
            number,
            picture,
            bytes,
            sent: now,
        });
        self.under_way += bytes;
        self.stretch.full |= self.under_way >= self.most();
        if self.pictures.back().is_none_or(|p| p.number != picture) {
            self.pictures.push_back(Picture {
                number: picture,
                begun: now,
                whole: false,
            });
        }
        if let Some(picture) = self.pictures.back_mut() {
            picture.whole = last;
        }
    }

    /// The view has the whole part.
    pub fn got(&mut self, now: Instant, number: u32) -> Result<(), Untrue> {
        let place = self.parts.iter().position(|part| part.number == number);
        let part = place.and_then(|n| self.parts.remove(n)).ok_or(Untrue)?;
        self.under_way -= part.bytes;
        self.stretch.bytes += part.bytes;
        // The way itself does not count. Otherwise small pictures on a long way look like a slow one, and stay small.
        let from = self.counted.max(part.sent + self.network.way);
        self.stretch.time += now.saturating_duration_since(from);
        self.counted = now;
        // A picture that was already under way when the stretch began would count with too little time.
        let is_whole = self.pictures.iter().any(|p| {
            p.number == part.picture
                && p.whole
                && p.begun >= self.stretch.begun
                && self.parts.iter().all(|part| part.picture != p.number)
        });
        if self.stretch.time >= STRETCH || is_whole {
            let new = self.stretch.bytes as f64 / self.stretch.time.max(AT_ONCE).as_secs_f64();
            // With little to send, the way was hardly used. That says how much is possible at least, not at most.
            if new > self.rate || self.stretch.full || self.stretch.time >= SLOW {
                let rate = self.rate + (new - self.rate) * NEW;
                self.rate = rate.clamp(LOWEST_RATE, HIGHEST_RATE);
            }
            self.stretch = Stretch::new(now);
            self.stretch.full = self.under_way >= self.most();
        }
        Ok(())
    }

    /// The view shows this picture, so it is done with those before it, too.
    pub fn drawn(&mut self, picture: u32) -> Result<(), Untrue> {
        let place = self.pictures.iter().position(|p| p.number == picture);
        let place = place.ok_or(Untrue)?;
        // It cannot show what it does not have.
        let has_all = self.pictures[place].whole
            && (self.parts.iter()).all(|part| {
                self.pictures
                    .range(..=place)
                    .all(|p| p.number != part.picture)
            });
        if !has_all {
            return Err(Untrue);
        }
        self.pictures.drain(..=place);
        Ok(())
    }
}

impl Stretch {
    fn new(now: Instant) -> Self {
        Self {
            begun: now,
            bytes: 0,
            time: Duration::ZERO,
            full: false,
        }
    }
}

#[cfg(test)]
mod tests;
