// SPDX-License-Identifier: GPL-3.0-only

//! The rule on made-up networks. All of it is calculated, so a minute takes no time.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use super::*;
use crate::way::FIRST_WAY;

const MS: Duration = Duration::from_millis(1);

/// One way through which everything goes, one after the other.
struct Net {
    /// From when on: bytes in a second, and the way there and back.
    is: Vec<(Duration, f64, Duration)>,
    /// What arrives in the first 40 ms of each of these times is lost, and comes again one way later.
    bursts: Option<Duration>,
}

impl Net {
    fn new(mbit: f64, way: Duration) -> Self {
        let is = vec![(Duration::ZERO, mbit * 1e6 / 8.0, way)];
        Self { is, bursts: None }
    }

    fn then(mut self, from: Duration, mbit: f64, way: Duration) -> Self {
        self.is.push((from, mbit * 1e6 / 8.0, way));
        self
    }

    /// The rule for the way lets a bit more out than fits.
    fn network(&self, now: Duration) -> Network {
        let (rate, way) = self.at(now);
        let takes = (rate * (way + 20 * MS).as_secs_f64()) as usize;
        let way = way.min(FIRST_WAY);
        Network { takes, way }
    }

    fn at(&self, now: Duration) -> (f64, Duration) {
        let last = self.is.iter().rfind(|(from, _, _)| *from <= now);
        last.map(|(_, rate, way)| (*rate, *way))
            .expect("from the beginning")
    }
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Event {
    Changed(usize),
    Got(u32),
    Arrived(u32),
    Drawn(u32),
}

struct Seen {
    /// From each change until the view has a picture with it.
    lags: Vec<Duration>,
    /// The rate after each change, in Mbit/s.
    rates: Vec<f64>,
    /// How long each picture had to wait for room after its beginning.
    held: Vec<Duration>,
}

/// `changes`: when, and how many bytes it takes to show it. What changes while nothing may go out is joined, as a
/// screen does, up to `whole`, a new picture of everything.
fn run(net: &Net, changes: &[(Duration, usize)], whole: usize) -> Seen {
    let start = Instant::now();
    let mut pace = Pace::new(start, net.network(Duration::ZERO));
    let mut events = BinaryHeap::new();
    for (n, (at, _)) in changes.iter().enumerate() {
        events.push(Reverse((*at, Event::Changed(n))));
    }
    let mut seen = Seen {
        lags: vec![Duration::ZERO; changes.len()],
        rates: vec![0.0; changes.len()],
        held: Vec::new(),
    };
    let (mut waiting, mut unsent) = (Vec::new(), 0);
    let (mut part, mut picture, mut free) = (0, 0, Duration::ZERO);
    let mut stands = Duration::ZERO;
    let mut inside: Vec<Vec<usize>> = vec![Vec::new()];
    while let Some(Reverse((now, event))) = events.pop() {
        match event {
            Event::Changed(n) => waiting.push(n),
            Event::Got(number) => {
                pace.network = net.network(now);
                pace.got(start + now, number).expect("it was sent");
            }
            Event::Drawn(number) => pace.drawn(number).expect("it was sent"),
            Event::Arrived(number) => {
                for n in &inside[number as usize] {
                    seen.lags[*n] = now - changes[*n].0;
                    seen.rates[*n] = pace.rate * 8e-6;
                }
                let back = net.at(now).1 / 2;
                events.push(Reverse((now + 10 * MS + back, Event::Drawn(number))));
            }
        }
        while let Some(room) = pace.room(start + now) {
            if unsent == 0 {
                if waiting.is_empty() || !pace.may_begin() {
                    break;
                }
                picture += 1;
                unsent = waiting.iter().map(|n| changes[*n].1).sum();
                unsent = unsent.min(whole);
                inside.push(std::mem::take(&mut waiting));
                seen.held.push(Duration::ZERO);
                stands = now;
            }
            *seen.held.last_mut().expect("a picture") += now - stands;
            stands = now;
            part += 1;
            let bytes = unsent.min(room);
            unsent -= bytes;
            pace.sent(start + now, part, picture, bytes, unsent == 0);
            let (rate, way) = net.at(now.max(free));
            free = now.max(free) + Duration::from_secs_f64(bytes as f64 / rate);
            let mut there = free + way / 2;
            if let Some(every) = net.bursts
                && there.as_nanos() % every.as_nanos() < (40 * MS).as_nanos()
            {
                free += Duration::from_secs_f64(bytes as f64 / rate);
                there += way + 40 * MS;
            }
            events.push(Reverse((there + way / 2, Event::Got(part))));
            if unsent == 0 {
                events.push(Reverse((there, Event::Arrived(picture))));
            }
        }
    }
    assert!(seen.lags.iter().all(|lag| !lag.is_zero()), "all arrive");
    seen
}

/// A key now and then.
fn typing(from: u64, to: u64) -> impl Iterator<Item = (Duration, usize)> {
    (from..to)
        .step_by(100)
        .map(|ms| (Duration::from_millis(ms), 5_000))
}

/// 60 large changes a second, as when something scrolls.
fn scrolling(from: u64, to: u64) -> impl Iterator<Item = (Duration, usize)> {
    (from..to)
        .step_by(16)
        .map(|ms| (Duration::from_millis(ms), 60_000))
}

const WHOLE: usize = 350_000;

fn worst(lags: &[Duration]) -> Duration {
    lags.iter().copied().max().expect("some")
}

/// A film of 1.2 MB a picture. At 50 Mbit/s it goes at half size, at 100 all of it stays exact. If this fails, `most` and
/// `GOOD_TIME` do not fit together any more.
#[test]
fn a_film_is_held_up_at_50_mbit_and_not_at_100() {
    const FILM: usize = 1_200_000;
    let second = Duration::from_secs(1);
    let held = |mbit, gap: Duration| {
        let before = (0..60).map(|n| (50 * MS * n, 100_000));
        let changes: Vec<_> = before
            .chain((0..40).map(|n| (4 * second + gap * n, FILM)))
            .collect();
        let seen = run(&Net::new(mbit, 10 * MS), &changes, FILM);
        seen.held[seen.held.len() - 6..].to_vec()
    };
    let slow = held(50.0, second);
    assert!(slow.iter().all(|held| *held > GOOD_TIME), "{slow:?}");
    let good = held(100.0, 30 * MS);
    assert!(good.iter().all(|held| *held < GOOD_TIME), "{good:?}");
}

#[test]
fn the_first_picture_comes_as_fast_as_the_network() {
    // 28 ms is what 350 KB need at 100 Mbit/s.
    let seen = run(&Net::new(100.0, 5 * MS), &[(Duration::ZERO, WHOLE)], WHOLE);
    assert!(seen.lags[0] < 90 * MS, "{:?}", seen.lags);
    // 560 ms at 5 Mbit/s.
    let seen = run(&Net::new(5.0, 20 * MS), &[(Duration::ZERO, WHOLE)], WHOLE);
    assert!(seen.lags[0] < 620 * MS, "{:?}", seen.lags);
}

#[test]
fn a_minute_of_rest_changes_nothing() {
    let mut changes: Vec<_> = scrolling(0, 3_000).collect();
    let page = |s| (Duration::from_secs(s), WHOLE);
    changes.extend([page(4), page(64)]);
    let seen = run(&Net::new(100.0, 5 * MS), &changes, WHOLE);
    let [.., before, after] = seen.lags[..] else {
        panic!("two pages")
    };
    assert!(after <= before + MS, "{before:?} {after:?}");
    assert!(after < 45 * MS, "{after:?}");
}

#[test]
fn typing_does_not_make_the_next_page_slow() {
    let mut changes: Vec<_> = scrolling(0, 3_000).chain(typing(3_100, 60_000)).collect();
    changes.push((Duration::from_secs(61), WHOLE));
    let seen = run(&Net::new(100.0, 5 * MS), &changes, WHOLE);
    let page = seen.lags.last().expect("the page");
    assert!(*page < 45 * MS, "{page:?}");
    let keys = &seen.lags[200..seen.lags.len() - 1];
    assert!(worst(keys) < 5 * MS, "{:?}", worst(keys));
}

#[test]
fn ten_times_less_room_is_noticed_within_a_second() {
    let second = Duration::from_secs(1);
    let net = Net::new(50.0, 5 * MS).then(4 * second, 5.0, 5 * MS);
    let net = net.then(12 * second, 50.0, 5 * MS);
    let changes: Vec<_> = scrolling(0, 20_000).collect();
    let seen = run(&net, &changes, WHOLE);
    let between = |from: u32, to: u32| {
        let inside = |at: Duration| (from * second..to * second).contains(&at);
        let lags = changes.iter().zip(&seen.lags);
        lags.filter(|((at, _), _)| inside(*at))
            .map(|(_, lag)| *lag)
            .collect::<Vec<_>>()
    };
    assert!(worst(&between(1, 4)) < 150 * MS, "{:?}", between(1, 4));
    // A whole picture needs 560 ms at 5 Mbit/s. A change waits for the one before it and then for its own, and both for
    // what is in the way.
    let slow = worst(&between(5, 12));
    assert!(slow < 1_400 * MS, "{slow:?}");
    assert!(worst(&between(14, 20)) < 150 * MS, "{:?}", between(14, 20));
}

/// A film at half size on a network that is good again: these pictures are small, but they have to show that whole ones would
/// fit. Otherwise it stays soft for as long as it plays.
#[test]
fn small_pictures_on_a_long_way_do_not_look_like_a_slow_one() {
    let second = Duration::from_secs(1);
    for way in [2, 20, 40] {
        let net = Net::new(20.0, way * MS).then(4 * second, 300.0, way * MS);
        let film: Vec<_> = (0..300).map(|n| (33 * MS * n, 500_000)).collect();
        let rate = *run(&net, &film, 500_000).rates.last().expect("some");
        // Whole ones have 2 MB.
        let takes = Duration::from_secs_f64(2.0 * 8.0 / rate);
        assert!(takes < GOOD_TIME, "{way} ms: {rate} Mbit/s");
        assert!(rate < 303.0, "{way} ms: {rate} Mbit/s");
    }
}

/// It may arrive a moment after the way itself. That does not make the network a fast one.
#[test]
fn a_letter_does_not_make_the_network_fast() {
    let (now, mut pace) = new();
    pace.sent(now, 1, 1, 500, true);
    assert_eq!(pace.got(now + MS / 50, 1), Ok(()));
    assert_eq!(pace.rate, FIRST_RATE);
}

#[test]
fn a_way_ten_times_longer_holds_nothing_up_for_a_second() {
    let second = Duration::from_secs(1);
    for (mbit, way, limit) in [(100.0, 2, 100), (50.0, 5, 800), (20.0, 5, 500)] {
        let net = Net::new(mbit, way * MS).then(4 * second, mbit, 10 * way * MS);
        let changes: Vec<_> = scrolling(0, 30_000).collect();
        let seen = run(&net, &changes, WHOLE);
        let slowest = worst(&seen.lags);
        assert!(slowest < limit * MS, "{mbit} Mbit/s: {slowest:?}");
    }
}

/// When there is always more to send than fits, what waits because of that must not count as the way.
#[test]
fn a_way_that_is_always_full_does_not_seem_longer() {
    let changes: Vec<_> = scrolling(0, 60_000).collect();
    let seen = run(&Net::new(10.0, 5 * MS), &changes, WHOLE);
    // Two pictures of 380 KB need 610 ms, and what waits in the way before them up to 160 and one part.
    let slowest = worst(&seen.lags);
    assert!(slowest < 840 * MS, "{slowest:?}");
}

#[test]
fn losses_in_bursts_do_not_stop_it() {
    let mut net = Net::new(50.0, 10 * MS);
    net.bursts = Some(Duration::from_millis(500));
    let changes: Vec<_> = scrolling(0, 20_000).chain(typing(20_000, 30_000)).collect();
    let seen = run(&net, &changes, WHOLE);
    assert!(worst(&seen.lags) < 500 * MS, "{:?}", worst(&seen.lags));
    let lowest = seen.rates.iter().copied().fold(f64::MAX, f64::min);
    assert!(lowest > 5.0, "{lowest}");
}

fn new() -> (Instant, Pace) {
    let now = Instant::now();
    let (takes, way) = (12_500, Duration::ZERO);
    (now, Pace::new(now, Network { takes, way }))
}

#[test]
fn it_begins_with_twenty_mbit() {
    let (now, mut pace) = new();
    // 25 ms at 20 Mbit/s, and twice as much under way as the network takes.
    assert_eq!(pace.room(now), Some(62_500));
    assert_eq!(pace.most(), 25_000);
    pace.sent(now, 1, 1, 24_999, false);
    assert_eq!(pace.room(now), Some(62_500));
    pace.sent(now, 2, 1, 1, false);
    assert_eq!(pace.room(now), None);
    assert_eq!(pace.got(now + 5 * MS, 1), Ok(()));
    assert!(pace.room(now).is_some());
}

/// Only a way that was empty shows how long it is, also while there is always more to send.
#[test]
fn after_two_seconds_the_way_runs_empty_once() {
    let (start, mut pace) = new();
    pace.sent(start, 1, 1, 10_000, false);
    let before = start + EMPTY_AFTER - MS;
    pace.sent(before, 2, 1, 10_000, false);
    assert_eq!(pace.got(before, 1), Ok(()));
    assert!(pace.room(before).is_some());
    let after = start + EMPTY_AFTER;
    assert_eq!(pace.room(after), None);
    assert_eq!(pace.got(after, 2), Ok(()));
    assert!(pace.room(after).is_some());
}

#[test]
fn one_part_may_always_be_under_way() {
    let (mut now, mut pace) = new();
    for number in 1..50 {
        let room = pace.room(now).expect("nothing is under way");
        assert!(room >= SMALLEST_ROOM);
        pace.sent(now, number, number, SMALLEST_ROOM, true);
        now += Duration::from_secs(10);
        assert_eq!(pace.got(now, number), Ok(()));
        assert_eq!(pace.drawn(number), Ok(()));
    }
    assert_eq!(pace.rate, LOWEST_RATE);
}

#[test]
fn at_most_two_pictures_wait_at_the_view() {
    let (now, mut pace) = new();
    pace.sent(now, 1, 1, 10, true);
    assert!(pace.may_begin());
    pace.sent(now, 2, 2, 10, true);
    assert!(!pace.may_begin());
    for part in 1..=2 {
        assert_eq!(pace.got(now + MS, part), Ok(()));
    }
    assert!(!pace.may_begin());
    // The second one shows what was in the first one, too.
    assert_eq!(pace.drawn(2), Ok(()));
    assert!(pace.may_begin());
    assert_eq!(pace.drawn(1), Err(Untrue));
}

#[test]
fn a_view_cannot_confirm_what_it_did_not_get() {
    let (now, mut pace) = new();
    assert_eq!(pace.got(now, 1), Err(Untrue));
    assert_eq!(pace.drawn(1), Err(Untrue));
    pace.sent(now, 1, 1, 10, false);
    assert_eq!(pace.drawn(1), Err(Untrue), "half of it is not out");
    assert_eq!(pace.got(now, 1), Ok(()));
    assert_eq!(pace.got(now, 1), Err(Untrue), "twice");
    assert_eq!(pace.drawn(1), Err(Untrue));
    pace.sent(now, 2, 1, 10, true);
    assert_eq!(pace.drawn(1), Err(Untrue), "the second part is under way");
    assert_eq!(pace.got(now, 2), Ok(()));
    assert_eq!(pace.drawn(1), Ok(()));
}

#[test]
fn a_view_that_confirms_too_early_gets_no_more_than_the_limit() {
    let (mut now, mut pace) = new();
    for number in 1..1000 {
        pace.sent(now, number, number, LARGEST_PART, true);
        now += Duration::from_nanos(1);
        assert_eq!(pace.got(now, number), Ok(()));
        assert_eq!(pace.drawn(number), Ok(()));
    }
    assert_eq!(pace.rate, HIGHEST_RATE);
    assert_eq!(pace.room(now), Some(LARGEST_PART));
}

/// What arrives together after a gap says nothing about the rate of the moment in which it arrives.
#[test]
fn pictures_that_arrive_at_the_same_moment_do_not_raise_the_rate_much() {
    let (now, mut pace) = new();
    pace.sent(now, 1, 1, 40_000, true);
    pace.sent(now + MS, 2, 2, 40_000, true);
    assert_eq!(pace.got(now + 100 * MS, 1), Ok(()));
    let rate = pace.rate;
    assert_eq!(pace.got(now + 100 * MS + MS / 10, 2), Ok(()));
    assert_eq!(pace.rate, rate);
}
