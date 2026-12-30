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
    other: Option<Other>,
}

/// Somebody else on the same line who always has more to send, as a download has.
struct Other {
    window: f64,
    under_way: VecDeque<(Instant, bool)>,
    settles: Instant,
    got: u64,
}

impl Other {
    fn new(run: &Run) -> Self {
        Self {
            window: run.line.place / PACKET as f64,
            under_way: VecDeque::new(),
            settles: run.now,
            got: 0,
        }
    }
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
            other: None,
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
            self.neighbour();
            if self.under_way.is_empty() {
                (self.empty, self.drains) = (self.now, false);
            }
            self.drains |= self.now > self.empty + 2_000 * MS;
            // QUIC spreads a window over a bit less than one way.
            let window = self.window.bytes(self.now);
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
        let (at, is_lost) = self.crosses();
        // They keep their order.
        let at = self.under_way.back().map_or(at, |last| last.0.max(at));
        self.under_way.push_back((at, self.number, is_lost));
    }

    /// When one packet arrives, and whether it does not.
    fn crosses(&mut self) -> (Instant, bool) {
        let rate = self.line.rate * 1e6 / 8.0;
        let waits = self.free.saturating_duration_since(self.now);
        let is_lost = waits.as_secs_f64() * rate > self.line.place
            || (self.line.loses > 0 && self.random() < 1.0 / self.line.loses as f64);
        if !is_lost {
            self.free = self.free.max(self.now) + Duration::from_secs_f64(PACKET as f64 / rate);
        }
        let way = self.line.way + self.random() * self.line.wobbles;
        let at = self.free.max(self.now) + Duration::from_secs_f64(way / 1e3);
        (at, is_lost)
    }

    /// One more packet with each way, and only half after a loss.
    fn neighbour(&mut self) {
        let Some(mut other) = self.other.take() else {
            return;
        };
        while let Some((_, is_lost)) = other.under_way.pop_front_if(|p| p.0 <= self.now) {
            if !is_lost {
                other.got += 1;
                other.window += 1.0 / other.window;
            } else if self.now > other.settles {
                other.window = (other.window / 2.0).max(2.0);
                other.settles = self.now + MS * self.line.way as u32 * 2;
            }
        }
        // At most two at once, as it also hears of two at once.
        for _ in 0..2 {
            if (other.under_way.len() as f64) < other.window {
                other.under_way.push_back(self.crosses());
            }
        }
        self.other = Some(other);
    }

    fn arrives(&mut self) {
        // As we ask QUIC to: every fourth is confirmed at once, and fewer after 2 ms.
        let is_there = |i: usize, ago| self.under_way.get(i).is_some_and(|p| p.0 + ago <= self.now);
        if !is_there(3, Duration::ZERO) && !is_there(0, 2 * MS) {
            return;
        }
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

/// What is lost by chance must not count as our fault, also not after a while.
#[test]
fn a_line_that_loses_by_chance_is_used_too() {
    // On average one of so many, and in ms how much it wobbles.
    for (loses, wobbles) in [
        (200, 0.0),
        (100, 0.0),
        (50, 0.0),
        (33, 0.0),
        (20, 0.0),
        (20, 40.0),
    ] {
        let line = Line {
            wobbles,
            loses,
            place: 1.4e6,
            ..LINE
        };
        let mut run = Run::new(line);
        run.lasts(3_000 * MS);
        // Fifteen times 4 s are a minute.
        for minute in 1..=20 {
            let parts: Vec<f64> = (0..15)
                .map(|_| run.lasts(4_000 * MS).got(4_000 * MS))
                .collect();
            let all = parts.iter().sum::<f64>() / 15.0;
            let least = parts.iter().copied().fold(f64::MAX, f64::min);
            assert!(
                all > 0.8 * line.rate,
                "minute {minute}, 1 of {loses} lost: {all} Mbit/s"
            );
            assert!(
                least > 0.4 * line.rate,
                "minute {minute}, 1 of {loses} lost: {least} Mbit/s for 4 s"
            );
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
    let short = Line {
        rate: 20.0,
        way: 20.0,
        place: 49_000.0,
        ..LINE
    };
    for line in [LINE, short] {
        let mut run = Run::new(line);
        run.lasts(5_000 * MS).is_sound();
        // Everything under way arrives while the program stands.
        for time in [60_000, 8_000, 2_000] {
            run.now += time * MS;
            run.lasts(2_000 * MS).is_sound();
            // Or only one was, so this is all that we know of the way.
            run.now += 500 * MS;
            run.arrives();
            run.send();
            run.now += time * MS;
            run.lasts(2_000 * MS).is_sound();
        }
    }
}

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

/// Mbit/s and bytes that may wait.
const SHARED: [(f64, f64); 4] = [
    (20.0, 49_000.0),
    (20.0, 238_000.0),
    (50.0, 119_000.0),
    (50.0, 588_000.0),
];

/// The part of both that is ours, in the 60 s after the next 10. The other one keeps the queue full.
fn part_beside(run: &mut Run, other: Other) -> f64 {
    run.other = Some(other);
    run.lasts(10_000 * MS);
    run.other.as_mut().expect("it is there").got = 0;
    run.lasts(60_000 * MS);
    let theirs = run.other.take().expect("it is there").got;
    let ours = run.sent - run.lost;
    ours as f64 / (ours + theirs) as f64
}

/// It is there before us, so its queue is all that we know of the way, and something is lost also while we give way.
/// Neither is the line's own.
#[test]
fn a_neighbour_gets_its_part_and_we_get_ours() {
    for (rate, place) in SHARED {
        let mut run = Run::new(Line {
            rate,
            way: 20.0,
            place,
            ..LINE
        });
        run.other = Some(Other::new(&run));
        for _ in 0..8_000 {
            run.now += MS / 4;
            run.neighbour();
        }
        (run.window, run.empty) = (Window::new(run.now), run.now);
        let other = run.other.take().expect("it is there");
        let part = part_beside(&mut run, other);
        assert!(
            (0.15..0.56).contains(&part),
            "{rate} Mbit/s, {place} bytes: {part}"
        );
        // Alone again, the line is ours, and still nothing is lost.
        run.lasts(5_000 * MS).is_sound();
    }
}

#[test]
fn a_neighbour_that_comes_while_we_measure_is_not_the_line() {
    let line = Line {
        way: 20.0,
        place: 119_000.0,
        ..LINE
    };
    let mut run = Run::new(line);
    run.lasts(5_000 * MS);
    for _ in 0..3 {
        for _ in 0..60_000 {
            if run.window.asks.is_some() {
                break;
            }
            run.lasts(MS);
        }
        assert!(run.window.asks.is_some(), "it never gave way");
        let other = Other::new(&run);
        let part = part_beside(&mut run, other);
        assert!((0.15..0.56).contains(&part), "{part}");
        run.lasts(5_000 * MS).is_sound();
    }
}

#[test]
fn a_line_that_loses_no_longer_is_not_believed_to() {
    let line = Line {
        place: 1.4e6,
        ..LINE
    };
    let mut run = Run::new(line);
    assert!(run.window.own > 0.04);
    run.lasts(20_000 * MS);
    assert!(run.window.own < 0.01, "{}", run.window.own);
}

/// Whatever the other end or somebody between us makes of the losses.
#[test]
fn a_line_that_loses_very_much_gets_little() {
    let mut run = Run::new(Line { loses: 4, ..LINE });
    let time = 10_000 * MS;
    run.lasts(time);
    let got = run.lasts(time).got(time);
    assert!(got < 0.1 * LINE.rate, "{got} Mbit/s");
}

#[test]
fn what_nobody_confirms_takes_no_room() {
    let now = Instant::now();
    let mut window = Window::new(now);
    for number in 0..100_000 {
        window.sent(now, number, 40);
    }
    assert!(window.packets.len() <= MOST_PACKETS);
}

/// A way that is back after some seconds is only noticed if something is sent.
#[test]
fn a_break_with_a_full_window_does_not_hold_back_signs_of_life() {
    let mut now = Instant::now();
    let mut window = Window::new(now);
    let mut number = 0;
    let mut fill = |now: Instant| {
        let before = number;
        while window.under_way + PACKET < window.bytes(now) {
            number += 1;
            window.sent(now, number, PACKET);
        }
        number - before
    };
    assert!(fill(now) > 5);
    for _ in 0..8 {
        assert_eq!(fill(now + 100 * MS), 0);
        now += 1_000 * MS;
        assert_eq!(fill(now), 1);
    }
}

/// Little arrived, but as quickly as ever: that says nothing about the line. Only when it also takes longer is it full.
#[test]
fn the_rate_falls_only_while_something_waits() {
    for (took, falls) in [(20, false), (200, true)] {
        let mut now = Instant::now();
        let mut window = Window::new(now);
        for number in 0..20 {
            window.sent(now, number, PACKET);
            now += 20 * MS;
            window.arrived(now, 0, Some(number));
        }
        let before = window.rate;
        for number in 20..40 {
            let room = window.bytes(now).saturating_sub(window.under_way);
            window.sent(now, number, room.max(PACKET));
            now += took * MS;
            window.arrived(now, window.under_way - PACKET, Some(number));
        }
        assert_eq!(window.rate < before, falls, "after {took} ms");
    }
}

/// While we always have more to send, what waits because of us counts as a part of the way. One packet that finds the line
/// empty tells better, and such a mistake does not mean that the line wobbles.
#[test]
fn a_slow_line_is_not_taken_for_a_long_one() {
    let mut run = Run::new(Line {
        rate: 5.0,
        way: 10.0,
        place: 436_000.0,
        ..LINE
    });
    run.lasts(2_000 * MS);
    let guessed = run.window.way.as_ref().expect("it is known").usual;
    assert!(guessed > 0.1, "{guessed}");
    run.lasts(3_000 * MS);
    let way = run.window.way.as_ref().expect("it is known");
    assert!(way.usual < 0.035, "{} s", way.usual);
    assert!(way.differs < 0.015, "{} s", way.differs);
}

/// What is shorter than a guess corrects it at once. After one packet that found the line empty it is measured, and no guess.
#[test]
fn a_guess_ends_with_the_first_measurement() {
    let mut now = Instant::now();
    let mut window = Window::new(now);
    window.took(now, 0.020, true);
    window.way.as_mut().expect("it is known").guessed = true;
    for took in [0.021, 0.012] {
        now += 10 * MS;
        window.took(now, took, true);
    }
    let usual = window.way.as_ref().expect("it is known").usual;
    assert!(usual > 0.019, "{usual} s");
}

/// After a guess the way counts as much as ever when it really is longer.
#[test]
fn a_way_that_gets_longer_does_not_leave_the_line_empty() {
    let mut run = Run::new(Line {
        rate: 20.0,
        way: 20.0,
        place: 1e6,
        ..LINE
    });
    run.lasts(6_000 * MS);
    run.line.way += 100.0;
    let got = run.lasts(10_000 * MS).got(10_000 * MS);
    assert!(got > 14.0, "{got} Mbit/s");
}

/// A Wi-Fi has short ways between long ones.
#[test]
fn one_short_way_says_little_if_the_usual_one_was_measured() {
    let (now, mut window) = (Instant::now(), Window::new(Instant::now()));
    for i in 0..20 {
        window.took(now + i * 50 * MS, 0.04, true);
    }
    window.took(now + 1_000 * MS, 0.01, true);
    let usual = window.way.expect("it is known").usual;
    assert!(usual > 0.037, "{usual} s");
}
