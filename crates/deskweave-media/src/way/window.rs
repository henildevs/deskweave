// SPDX-License-Identifier: GPL-3.0-only

//! How many bytes QUIC may have under way. The text about it is in docs/plan/11-screen.md.
//!
//! Neither a clock nor the network is asked here, and nothing that the view says: only what was sent, what QUIC knows to have
//! arrived, and when.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Bytes in a second: 20 Mbit/s until something was measured, and never less than 1 Mbit/s.
const FIRST_RATE: f64 = 20e6 / 8.0;
const LOWEST_RATE: f64 = 1e6 / 8.0;
/// How much of a new measurement counts: of a rate, of a way, and of a way after nothing was known for `LONG_AGO`.
const NEW_RATE: f64 = 0.25;
const NEW_WAY: f64 = 0.0625;
const NEW_WAY_AFTER: f64 = 0.5;
const LONG_AGO: Duration = Duration::from_secs(1);
/// How much the ways differ is at most so many times how much two of them do, so long after each other.
const SHORTLY: Duration = Duration::from_millis(30);
const JUMPS: f64 = 3.0;
/// A packet that goes out with less than this before it finds the way empty.
const EMPTY: u64 = 3_000;
/// A shorter round says little.
const ROUND: Duration = Duration::from_millis(50);
/// Seconds. A break or a computer that slept looks like a longer one.
const LONGEST_WAY: f64 = 0.2;
/// Of 1. More than twice of what the line loses anyway and this: it is because of us. More than `LOST_TOO_MUCH` always is,
/// whatever was measured.
const LOST: f64 = 0.005;
const LOST_TOO_MUCH: f64 = 0.11;
/// What a bad Wi-Fi loses. Believed until something else was measured.
const OWN: f64 = 0.05;
/// Bytes. A round counts in what is lost by its part of so many, as chance has a say in it, and never more than `MOST_COUNTS`.
/// After so many we know what is still lost at half the speed.
const ENOUGH: f64 = 300_000.0;
const MOST_COUNTS: f64 = 0.3;
/// How much of that counts in what the line loses anyway, when less than a quarter of it is lost. What was measured while
/// somebody else filled the queue must not stay.
const LESS_OWN: f64 = 0.3;
/// How much of a longer way counts for the usual one in each round while we do not press.
const NEW_USUAL: f64 = 0.25;
/// Longer than usual by so much, or by so many times the usual difference: something waits.
const WAITS: f64 = 0.020;
const WAITS_TIMES: f64 = 3.0;
/// Seconds beyond the usual way: at the start, at least, at most, and more with each good round.
const EXTRA: f64 = 0.005;
const LEAST_EXTRA: f64 = 0.003;
const MOST_EXTRA: f64 = 0.050;
const MORE: f64 = 0.003;
/// With no more than this we do not press.
const LITTLE: f64 = 0.006;
/// What stays of it when too much was lost, and while something waits.
const LESS: f64 = 0.4;
const SHRINK: f64 = 0.9;
/// What stays of the rate when too much was lost, so that others on the same line get their part. It comes back slowly at
/// first: with each good round by one more time of this.
const GIVES: f64 = 0.5;
const COMES_BACK: f64 = 0.002;
/// Bytes.
const LEAST: f64 = 10_000.0;
pub const MOST: u64 = 1_000_000;
/// If nothing went out for so long, there is room for one packet. If the network breaks while the window is full, QUIC may not
/// send its signs of life either, only questions at doubling distance, so a network that is back after 7 to 8 s is noticed
/// after the limit of 9 s.
const SIGN: Duration = Duration::from_millis(900);
/// QUIC also tells of packets that nobody confirms. With `MOST` under way there are fewer than this.
const MOST_PACKETS: usize = 1_000;

#[derive(Clone)]
struct Packet {
    number: u64,
    at: Instant,
    /// The way was empty before it.
    alone: bool,
}

/// What was measured since the last decision.
#[derive(Clone)]
struct Round {
    begun: Instant,
    got: u64,
    lost: u64,
    /// Only while something was under way.
    time: Duration,
    /// The window held something back.
    full: bool,
}

impl Round {
    fn new(begun: Instant) -> Self {
        Self {
            begun,
            got: 0,
            lost: 0,
            time: Duration::ZERO,
            full: false,
        }
    }
}

#[derive(Clone)]
struct Times {
    /// There and back, in seconds: of packets that found it empty, how much these differ, and of all.
    usual: f64,
    differs: f64,
    now: f64,
    /// How much two differ that arrive `SHORTLY` after each other, and the last one.
    jumps: f64,
    last: (Instant, f64),
    /// When `usual` was measured, and whether it was only guessed to be longer since then.
    known: Instant,
    guessed: bool,
}

#[derive(Clone)]
pub struct Window {
    rate: f64,
    /// The rate stays below this after a loss, for as many good rounds as were since then.
    ceiling: f64,
    good: f64,
    way: Option<Times>,
    /// So long after the usual way a packet may still be under way, in seconds.
    extra: f64,
    /// Of 1. It follows the rounds.
    lost: f64,
    /// What the line loses without our doing.
    own: f64,
    /// All bytes and the lost ones since we gave way, until these are enough to know `own`.
    asks: Option<(f64, f64)>,
    /// Until then come the losses of what was under way when `extra` became smaller.
    settles: Instant,
    packets: VecDeque<Packet>,
    under_way: u64,
    /// When the last one went out.
    sent: Instant,
    round: Round,
    /// Up to when the time of `round` is counted.
    counted: Instant,
}

impl Window {
    pub fn new(now: Instant) -> Self {
        Self {
            rate: FIRST_RATE,
            ceiling: f64::INFINITY,
            good: 0.0,
            way: None,
            extra: EXTRA,
            lost: 0.0,
            own: OWN,
            asks: None,
            settles: now,
            packets: VecDeque::new(),
            under_way: 0,
            sent: now,
            round: Round::new(now),
            counted: now,
        }
    }

    pub fn bytes(&self, now: Instant) -> u64 {
        let usual = self.way.as_ref().map_or(0.03, |way| way.usual);
        let bytes = self.rate * (usual.min(LONGEST_WAY) + self.extra);
        let bytes = bytes.clamp(LEAST, MOST as f64) as u64;
        if now > self.sent + SIGN {
            return bytes.max(self.one_more());
        }
        bytes
    }

    /// So large it has room for one more packet.
    pub fn one_more(&self) -> u64 {
        self.under_way + EMPTY
    }

    pub fn sent(&mut self, now: Instant, number: u64, bytes: u64) {
        if self.under_way == 0 {
            self.counted = now;
        }
        self.packets.push_back(Packet {
            number,
            at: now,
            alone: self.under_way < EMPTY,
        });
        if self.packets.len() > MOST_PACKETS {
            self.packets.pop_front();
        }
        self.under_way += bytes;
        self.sent = now;
        self.round.full |= self.under_way + EMPTY > self.bytes(now);
    }

    pub fn lost(&mut self, bytes: u64) {
        self.under_way = self.under_way.saturating_sub(bytes);
        self.round.lost += bytes;
    }

    /// `under_way`: still so many bytes. `newest`: the highest number that has arrived.
    pub fn arrived(&mut self, now: Instant, under_way: u64, newest: Option<u64>) {
        self.round.got += self.under_way.saturating_sub(under_way);
        self.under_way = under_way;
        self.round.time += now.saturating_duration_since(self.counted);
        self.counted = now;
        // The other end answers some packets at once, so the one that found it empty is seldom the newest.
        let mut alone = false;
        while let Some(packet) = self.packets.pop_front_if(|p| Some(p.number) <= newest) {
            let took = now.saturating_duration_since(packet.at);
            alone |= packet.alone;
            if Some(packet.number) == newest {
                self.took(now, took.as_secs_f64(), alone);
            }
        }
        let usual = self.way.as_ref().map_or(0.0, |way| way.usual);
        let lasts = now.saturating_duration_since(self.round.begun);
        // With nothing in it, a round has no rate and no share.
        let is_empty = self.round.time.is_zero() || self.round.got + self.round.lost == 0;
        if lasts >= ROUND.max(Duration::from_secs_f64(usual.min(LONGEST_WAY))) && !is_empty {
            self.decide(now);
            self.round = Round::new(now);
        }
    }

    fn took(&mut self, now: Instant, took: f64, alone: bool) {
        let Some(way) = &mut self.way else {
            // One value says nothing about the differences. Too much is better than too little.
            self.way = Some(Times {
                usual: took,
                differs: took / 2.0,
                now: took,
                jumps: took / 2.0,
                last: (now, took),
                known: now,
                guessed: false,
            });
            return;
        };
        way.now += (took - way.now) * NEW_WAY;
        if now > way.last.0 + SHORTLY {
            way.jumps += ((took - way.last.1).abs() - way.jumps) * NEW_WAY;
            way.last = (now, took);
        }
        if alone {
            if way.guessed && took < way.usual {
                // It was ours what waited there. That was a mistake, and does not mean that the line wobbles.
                way.usual += (took - way.usual) * NEW_WAY_AFTER;
                return;
            }
            way.guessed = false;
            let is_old = now > way.known + LONG_AGO;
            let new = if is_old { NEW_WAY_AFTER } else { NEW_WAY };
            way.known = now;
            let differs = (took - way.usual).abs();
            // Two alike in a row are chance.
            let calmer = differs < way.differs;
            way.differs += (differs - way.differs) * if calmer { NEW_WAY } else { new };
            way.usual += (took - way.usual) * new;
        }
    }

    fn decide(&mut self, now: Instant) {
        let Some(way) = &mut self.way else { return };
        // The line itself wobbles from packet to packet. What others let wait there changes slowly.
        let differs = way.differs.min(JUMPS * way.jumps);
        let round = &self.round;
        let rate = round.got as f64 / round.time.as_secs_f64();
        let waits = way.now > way.usual + WAITS.max(WAITS_TIMES * differs);
        // Without the window in its way, or while nothing waits, more would have been possible.
        if rate > self.rate || (round.full && waits) {
            self.rate += (rate - self.rate) * NEW_RATE;
        }
        self.good += 1.0;
        self.ceiling *= 1.0 + self.good * COMES_BACK;
        self.rate = self.rate.min(self.ceiling).max(LOWEST_RATE);
        if round.begun < self.settles {
            return;
        }
        let (all, lost) = ((round.got + round.lost) as f64, round.lost as f64);
        // After we gave way, what is still lost is not lost because of us.
        if let Some((all_then, lost_then)) = &mut self.asks {
            *all_then += all;
            *lost_then += lost;
            if *all_then < ENOUGH {
                return;
            }
            self.own = *lost_then / *all_then;
            self.lost = self.own;
            self.asks = None;
        }
        let counts = (all / ENOUGH).min(MOST_COUNTS);
        self.lost += (lost / all - self.lost) * counts;
        if self.lost < self.own / 4.0 {
            self.own += (self.lost - self.own) * counts * LESS_OWN;
        }
        if self.lost > (2.0 * self.own + LOST).min(LOST_TOO_MUCH) {
            self.rate *= GIVES;
            (self.ceiling, self.good) = (self.rate, 0.0);
            self.extra = (self.extra * LESS).max(LEAST_EXTRA);
            self.asks = Some((0.0, 0.0));
            self.settles = now + Duration::from_secs_f64(2.0 * way.now);
        } else if waits {
            // Not below what the way needs anyway: then less would arrive, that looks like a slower way, and so on.
            let least = (2.0 * differs).max(LEAST_EXTRA);
            self.extra = self.extra.min((self.extra * SHRINK).max(least));
            // What still waits while we do not press does not wait because of us: the way itself is longer now.
            if self.extra <= least.max(LITTLE) {
                way.usual += (way.now - way.usual) * NEW_USUAL;
                way.guessed = true;
            }
        } else {
            self.extra = (self.extra + MORE).min(MOST_EXTRA + 2.0 * differs);
        }
    }
}

#[cfg(test)]
mod tests;
