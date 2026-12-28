// SPDX-License-Identifier: GPL-3.0-only

use super::*;

/// Many buffers are away, so there is memory for each picture.
const PLENTY: usize = 9;

struct Desk {
    switch: Switch,
    start: Instant,
}

impl Desk {
    fn new() -> Self {
        let start = Instant::now();
        let switch = Switch::new(start);
        Self { switch, start }
    }

    /// All times are in milliseconds since the beginning.
    fn at(&self, ms: u64) -> Instant {
        self.start + Duration::from_millis(ms)
    }

    fn asked(&mut self, ms: u64) -> bool {
        self.switch.asked(self.at(ms))
    }

    /// A picture comes, and there is always one that is not fetched yet.
    fn comes(&mut self, away: usize, ms: u64) -> bool {
        self.switch.has_news(self.at(ms));
        self.switch.came(true, away, self.at(ms))
    }

    /// Somebody is quick to fetch it.
    fn comes_and_goes(&mut self, away: usize, ms: u64) -> bool {
        let is_first = self.comes(away, ms);
        self.asked(ms);
        is_first
    }

    fn turn(&mut self, is_paused: bool, has_news: bool, ms: u64) -> (Option<bool>, Option<u64>) {
        let turn = self.switch.turn(is_paused, has_news, self.at(ms));
        assert!(!turn.call, "a call at {ms}");
        self.short(turn)
    }

    fn short(&self, turn: Turn) -> (Option<bool>, Option<u64>) {
        let wake = turn.wake.map(|at| (at - self.start).as_millis() as u64);
        (turn.tell, wake)
    }

    /// Nothing happens until it wants to be woken, then it is off, and on again when the desktop has heard it.
    fn once_off_and_on(&mut self, from: u64, at: u64) {
        assert_eq!(self.turn(false, false, from), (None, Some(at)));
        assert_eq!(self.turn(false, false, at - 1), (None, Some(at)));
        assert_eq!(self.turn(false, false, at).0, Some(false));
        assert_eq!(self.turn(false, false, at).0, None, "it has not heard yet");
        assert_eq!(self.turn(true, false, at).0, Some(true));
    }

    /// After the first picture and the one that comes once more.
    fn at_rest() -> Self {
        let mut desk = Self::new();
        assert!(desk.comes_and_goes(PLENTY, 0));
        desk.once_off_and_on(0, 1000);
        assert!(desk.comes_and_goes(PLENTY, 1000));
        assert_eq!(desk.turn(false, false, 1000), (None, None));
        desk
    }
}

#[test]
fn it_is_off_while_nobody_looks() {
    let mut desk = Desk::at_rest();
    assert_eq!(desk.turn(false, false, 90_000), (None, None), "a rest");
    assert!(!desk.comes(PLENTY, 90_000));
    assert_eq!(desk.turn(false, true, 90_000), (None, Some(91_000)));
    assert_eq!(desk.turn(false, true, 90_999), (None, Some(91_000)));
    assert_eq!(desk.turn(false, true, 91_000), (Some(false), None));
    assert!(!desk.switch.is_wanted());
    // One that was on its way changes nothing.
    assert!(!desk.comes(PLENTY, 91_001));
    assert_eq!(desk.turn(true, true, 99_000), (None, None));
    assert!(desk.asked(99_000));
    assert!(!desk.asked(99_001), "the desktop hears it once");
    assert_eq!(desk.turn(true, false, 99_001), (Some(true), Some(99_501)));
    assert!(desk.comes(PLENTY, 99_002), "all of it is new");
}

#[test]
fn who_looks_often_enough_is_somebody() {
    let mut desk = Desk::at_rest();
    desk.comes(PLENTY, 2000);
    for ms in [2900, 3800, 4700] {
        desk.asked(ms);
        assert_eq!(desk.turn(false, true, ms), (None, Some(ms + 1000)));
    }
}

/// The desktop hears of the pause so late that somebody has asked for longer than it takes to count as nobody.
#[test]
fn who_asks_before_the_pause_has_begun_is_not_forgotten() {
    let mut desk = Desk::at_rest();
    desk.comes(PLENTY, 2000);
    assert_eq!(desk.turn(false, true, 3000).0, Some(false));
    assert!(desk.asked(3100));
    assert_eq!(desk.turn(false, false, 3100), (None, None));
    assert_eq!(desk.turn(false, false, 9000), (None, None));
    assert_eq!(desk.turn(true, false, 9000), (Some(true), Some(9500)));
}

#[test]
fn the_first_picture_is_tried_again_and_each_time_for_longer() {
    let mut desk = Desk::new();
    // At the beginning, and after a pause.
    for begins in [0, 100_000] {
        let mut now = begins;
        for wait in [500, 1000, 2000, 4000, 8000, 8000] {
            assert_eq!(desk.turn(false, false, now).0, None);
            assert_eq!(desk.turn(false, false, now + wait - 1).0, None);
            now += wait;
            // The bell rings, and somebody is there.
            let turn = desk.switch.turn(false, false, desk.at(now));
            assert_eq!((turn.tell, turn.call), (Some(false), true));
            assert!(!desk.asked(now));
            let next = 8000.min(wait * 2);
            assert_eq!(desk.turn(true, false, now), (Some(true), Some(now + next)));
        }
        assert!(desk.comes_and_goes(PLENTY, now));
        // Then all begins anew.
        desk.once_off_and_on(now, now + 1000);
        assert_eq!(
            desk.turn(false, false, now + 1000),
            (None, Some(now + 1500))
        );
        assert!(desk.comes(PLENTY, now + 1001));
        assert_eq!(desk.turn(false, true, now + 9000), (Some(false), None));
        assert!(desk.asked(100_000));
        assert_eq!(desk.turn(true, false, 100_000), (Some(true), Some(100_500)));
    }
}

#[test]
fn after_a_pause_it_is_done_once_more() {
    let mut desk = Desk::at_rest();
    desk.comes(PLENTY, 5000);
    assert_eq!(desk.turn(false, true, 6000).0, Some(false));
    desk.asked(7000);
    assert_eq!(desk.turn(true, false, 7000).0, Some(true));
    // It counts from the first picture, also when others follow and when there was no memory for one of them.
    assert!(desk.comes_and_goes(1, 7300));
    assert!(!desk.comes_and_goes(1, 7900));
    assert_eq!(desk.turn(false, false, 7900), (None, Some(8300)));
    assert!(!desk.comes_and_goes(PLENTY, 8290));
    desk.once_off_and_on(8290, 8300);
    assert!(desk.comes_and_goes(1, 8310));
    assert_eq!(desk.turn(false, false, 8310), (None, None), "but only once");
}

/// The tries before it do not count for the next one.
#[test]
fn a_pause_before_the_first_picture_begins_anew() {
    let mut desk = Desk::new();
    let mut now = 0;
    for wait in [500, 1000, 2000] {
        now += wait;
        assert_eq!(
            desk.switch.turn(false, false, desk.at(now)).tell,
            Some(false)
        );
        desk.asked(now);
        assert_eq!(desk.turn(true, false, now).0, Some(true));
    }
    // Only the pointer comes, and nobody fetches it.
    desk.switch.has_news(desk.at(now));
    assert!(desk.switch.came(false, PLENTY, desk.at(now)));
    assert_eq!(desk.turn(false, true, now + 1000).0, Some(false));
    desk.asked(20_000);
    assert_eq!(desk.turn(true, false, 20_000), (Some(true), Some(20_500)));
    assert!(desk.comes_and_goes(PLENTY, 20_100));
    assert_eq!(desk.turn(false, false, 20_100), (None, Some(21_100)));
}

/// Without a picture nobody knows whether somebody sleeps or is gone, so it rings.
#[test]
fn nobody_looks_and_no_picture_ever_came() {
    let mut desk = Desk::new();
    let turn = desk.switch.turn(false, false, desk.at(500));
    assert!(turn.call);
    assert_eq!(desk.short(turn), (Some(false), Some(1500)));
    assert_eq!(desk.turn(true, false, 510), (Some(true), Some(1500)));
    assert_eq!(desk.turn(false, false, 1500), (Some(false), None));
    assert_eq!(desk.turn(true, false, 99_000), (None, None));
    assert!(desk.asked(99_000));
    assert_eq!(desk.turn(true, false, 99_000), (Some(true), Some(99_500)));
    // Also when the desktop hears of nothing in all that time.
    assert!(desk.switch.turn(false, false, desk.at(99_500)).call);
    assert_eq!(desk.turn(false, false, 100_500), (None, None));
    assert!(!desk.switch.is_wanted());
}

#[test]
fn the_desktop_may_have_had_no_memory_left() {
    // Five in all, one is always here, and a picture comes now and then.
    let mut desk = Desk::at_rest();
    for turn in 20..29 {
        desk.comes_and_goes(4, turn * 100);
        desk.switch.gave_back(desk.at(turn * 100 + 10));
    }
    assert_eq!(desk.turn(false, false, 2811), (None, None));
    // Many in a short time. Then it waits for a rest.
    desk.comes_and_goes(4, 2820);
    desk.switch.gave_back(desk.at(2821));
    desk.comes_and_goes(4, 2830);
    assert_eq!(desk.turn(false, false, 2830), (None, Some(3080)));
    desk.comes_and_goes(PLENTY, 3000);
    desk.once_off_and_on(3000, 3250);
    // With three in all it ends after that one.
    assert!(desk.comes_and_goes(1, 3260));
    assert_eq!(desk.turn(false, false, 3260), (None, None));
    // The pointer needs a buffer, too, but is no picture.
    assert!(!desk.switch.came(false, 1, desk.at(3300)));
    assert_eq!(desk.turn(false, false, 3300), (None, Some(3510)));
}
