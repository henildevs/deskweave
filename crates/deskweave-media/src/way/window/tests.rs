// SPDX-License-Identifier: GPL-3.0-only

use super::*;

const PACKET: u64 = 1_400;
const MS: Duration = Duration::from_millis(1);

/// A line of made-up numbers. What goes into it waits behind the others, and there is only so much place.
#[derive(Clone, Copy)]
struct Line {
    /// Mbit/s.
    rate: f64,
    /// There and back, in ms, and at most so much more.
    way: f64,
    wobbles: f64,
    /// Bytes that may wait.
    place: f64,
    /// One of so many packets is lost whatever happens, 0: none.
    loses: u64,
}

const LINE: Line = Line {
    rate: 50.0,
    way: 40.0,
    wobbles: 0.0,
    place: 290_000.0,
    loses: 0,
};

struct Run {
    window: Window,
    line: Line,
    now: Instant,
    number: u64,
    /// When the line has sent all that it has.
    free: Instant,
    /// When it arrives, or that it does not.
    under_way: VecDeque<(Instant, u64, bool)>,
    under_way_bytes: u64,
    /// When there was nothing under way. After 2 s [`crate::pace`] lets the way run empty.
    empty: Instant,
    drains: bool,
    /// So many bytes at once.
    may: f64,
    /// Since the last look.
    sent: u64,
    lost: u64,
    random: u64,
}

impl Run {
    fn new(line: Line) -> Self {
        let now = Instant::now();
        Self {
            window: Window::new(now),
            line,
            now,
            number: 0,
            free: now,
            under_way: VecDeque::new(),
            under_way_bytes: 0,
            empty: now,
            drains: false,
            may: 0.0,
            sent: 0,
            lost: 0,
            random: 1,
        }
    }

    fn random(&mut self) -> f64 {
        self.random = self
            .random
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (self.random >> 40) as f64 / (1u64 << 24) as f64
    }

    /// There is always more to send.
    fn lasts(&mut self, time: Duration) -> &mut Self {
        let end = self.now + time;
        (self.sent, self.lost) = (0, 0);
        while self.now < end {
            self.now += MS / 4;
            self.arrives();
            if self.under_way.is_empty() {
                (self.empty, self.drains) = (self.now, false);
            }
            self.drains |= self.now > self.empty + 2_000 * MS;
            // QUIC spreads a window over a bit less than one way.
            let window = self.window.bytes();
            let way = self.window.way.as_ref().map_or(30.0, |way| way.now * 1e3);
            self.may = (self.may + 1.25 * window as f64 / way / 4.0).min(15_000.0);
            while !self.drains
                && self.may > PACKET as f64
                && self.under_way_bytes + PACKET <= window
            {
                self.may -= PACKET as f64;
                self.send();
            }
        }
        self
    }

    fn send(&mut self) {
        self.number += 1;
        self.sent += 1;
        self.window.sent(self.now, self.number, PACKET);
        self.under_way_bytes += PACKET;
        let rate = self.line.rate * 1e6 / 8.0;
        let waits = self.free.saturating_duration_since(self.now);
        let is_lost = waits.as_secs_f64() * rate > self.line.place
            || (self.line.loses > 0 && self.random() < 1.0 / self.line.loses as f64);
        if !is_lost {
            self.free = self.free.max(self.now) + Duration::from_secs_f64(PACKET as f64 / rate);
        }
        let way = self.line.way + self.random() * self.line.wobbles;
        let at = self.free.max(self.now) + Duration::from_secs_f64(way / 1e3);
        // They keep their order.
        let at = self.under_way.back().map_or(at, |last| last.0.max(at));
        self.under_way.push_back((at, self.number, is_lost));
    }

    fn arrives(&mut self) {
        let mut newest = None;
        while let Some((_, number, is_lost)) = self.under_way.pop_front_if(|p| p.0 <= self.now) {
            self.under_way_bytes -= PACKET;
            if is_lost {
                self.lost += 1;
                self.window.lost(PACKET);
            } else {
                newest = Some(number);
            }
        }
        if newest.is_some() {
            self.window.arrived(self.now, self.under_way_bytes, newest);
        }
    }

    /// Mbit/s that arrived in `time`.
    fn got(&self, time: Duration) -> f64 {
        ((self.sent - self.lost) * PACKET * 8) as f64 / 1e6 / time.as_secs_f64()
    }

    #[track_caller]
    fn is_sound(&mut self) {
        let time = 4_000 * MS;
        self.lasts(time);
        let (got, lost) = (self.got(time), self.lost as f64 / self.sent as f64);
        let random = if self.line.loses > 0 {
            1.0 / self.line.loses as f64
        } else {
            0.0
        };
        assert!(got > self.line.rate * 0.6, "only {got} Mbit/s");
        assert!(lost < random + 0.02, "{lost} lost");
    }
}

#[test]
fn it_fills_the_line_and_loses_nothing() {
    for rate in [5.0, 20.0, 50.0, 100.0] {
        let line = Line { rate, ..LINE };
        Run::new(line).lasts(3_000 * MS).is_sound();
    }
}

/// What is lost there by chance must not count as our fault, also not after a while.
#[test]
fn a_line_that_wobbles_and_loses_is_used_too() {
    for seed in 1..9 {
        let mut run = Run::new(Line {
            wobbles: 40.0,
            loses: 20,
            place: 1.4e6,
            ..LINE
        });
        run.random = seed;
        run.lasts(3_000 * MS);
        for _ in 0..10 {
            run.is_sound();
        }
    }
}

#[test]
fn a_line_that_gets_ten_times_slower_or_faster() {
    let mut run = Run::new(LINE);
    run.lasts(5_000 * MS).is_sound();
    run.line.rate = 5.0;
    run.lasts(4_000 * MS).is_sound();
    run.line.rate = 50.0;
    run.lasts(4_000 * MS).is_sound();
}

#[test]
fn a_way_that_gets_100_ms_longer_and_short_again() {
    let mut run = Run::new(LINE);
    run.lasts(5_000 * MS).is_sound();
    run.line.way += 100.0;
    run.lasts(5_000 * MS).is_sound();
    run.line.way -= 100.0;
    run.lasts(5_000 * MS).is_sound();
}

#[test]
fn a_clock_that_stood_still() {
    let mut run = Run::new(LINE);
    run.lasts(5_000 * MS).is_sound();
    // Everything under way arrives while the program stands.
    run.now += 2_000 * MS;
    run.lasts(1_000 * MS).is_sound();
}

/// Little can wait there, so losses alone tell that it is too much.
#[test]
fn a_short_queue_is_not_kept_full() {
    for (rate, place) in [(20.0, 49_000.0), (50.0, 119_000.0)] {
        let line = Line {
            rate,
            way: 20.0,
            place,
            ..LINE
        };
        Run::new(line).lasts(3_000 * MS).is_sound();
    }
}
