// SPDX-License-Identifier: GPL-3.0-only

use super::*;

/// All times are in milliseconds since the beginning.
struct Desk {
    switch: Switch,
    start: Instant,
    is_paused: bool,
    next: Next,
    has_news: bool,
}

const ON: Option<bool> = Some(true);
const OFF: Option<bool> = Some(false);

impl Desk {
    fn new() -> Self {
        let start = Instant::now();
        Self {
            switch: Switch::new(start),
            start,
            is_paused: false,
            next: Next::Comes,
            has_news: false,
        }
    }

    fn at(&self, ms: u64) -> Instant {
        self.start + Duration::from_millis(ms)
    }

    /// All of the picture is new.
    fn picture(&mut self, ms: u64) -> bool {
        if !std::mem::replace(&mut self.has_news, true) {
            self.switch.has_news(self.at(ms));
        }
        self.came(true, false, ms)
    }

    fn came(&mut self, is_picture: bool, is_one_lost: bool, ms: u64) -> bool {
        let new = Came {
            is_picture,
            is_one_lost,
            next: self.next,
        };
        self.switch.came(&new, self.at(ms))
    }

    fn asked(&mut self, ms: u64) -> bool {
        self.has_news = false;
        self.switch.asked(self.at(ms))
    }

    /// Without a call.
    fn turn(&mut self, ms: u64) -> (Option<bool>, Option<u64>) {
        let (turn, wake) = self.whole_turn(ms);
        assert!(!turn.call, "a call at {ms}");
        (turn.tell, wake)
    }

    fn whole_turn(&mut self, ms: u64) -> (Turn, Option<u64>) {
        let now = Now {
            at: self.at(ms),
            is_paused: self.is_paused,
            has_news: self.has_news,
        };
        let turn = self.switch.turn(&now);
        self.has_news &= self.switch.is_wanted();
        let wake = turn.wake.map(|at| (at - self.start).as_millis() as u64);
        (turn, wake)
    }

    /// The desktop hears it at once.
    fn on_again(&mut self, ms: u64, until: u64) {
        self.is_paused = true;
        assert_eq!(self.turn(ms), (ON, Some(until)));
        self.is_paused = false;
    }

    /// Somebody has seen the first picture.
    fn at_rest() -> Self {
        let mut desk = Self::new();
        assert!(desk.picture(0), "all of the first one is new");
        desk.asked(0);
        assert_eq!(desk.turn(0), (None, None));
        desk
    }
}

#[test]
fn it_is_off_while_nobody_looks() {
    let mut desk = Desk::at_rest();
    assert_eq!(desk.turn(90_000), (None, None), "a rest is no pause");
    assert!(!desk.picture(90_000));
    assert_eq!(desk.turn(90_000), (None, Some(91_000)));
    desk.picture(90_500);
    assert_eq!(
        desk.turn(90_999),
        (None, Some(91_000)),
        "from the first one"
    );
    assert_eq!(desk.turn(91_000), (OFF, None));
    // One that was on its way changes nothing.
    desk.picture(91_001);
    desk.is_paused = true;
    assert_eq!(desk.turn(99_000), (None, None));
    assert!(desk.asked(99_000));
    assert!(!desk.asked(99_001), "the desktop hears it once");
    desk.on_again(99_001, 99_501);
    assert!(desk.picture(99_002));
}

#[test]
fn who_looks_often_enough_is_somebody() {
    let mut desk = Desk::at_rest();
    for ms in [2000, 2900, 3800, 4700] {
        desk.asked(ms);
        desk.picture(ms);
        assert_eq!(desk.turn(ms), (None, Some(ms + 1000)));
    }
}

/// The desktop hears of the pause so late that somebody has asked for longer than it takes to count as nobody.
#[test]
fn who_asks_before_the_pause_has_begun_is_not_forgotten() {
    let mut desk = Desk::at_rest();
    desk.picture(2000);
    assert_eq!(desk.turn(3000), (OFF, None));
    assert!(desk.asked(3100));
    assert_eq!(desk.turn(3100), (None, None));
    assert_eq!(desk.turn(9000), (None, None));
    desk.on_again(9000, 9500);
}

#[test]
fn the_first_picture_is_tried_again_and_each_time_for_longer() {
    let mut desk = Desk::new();
    // At the beginning, and after a pause.
    for begins in [0, 100_000] {
        let mut now = begins;
        for wait in [500, 1000, 2000, 4000, 8000, 8000] {
            assert_eq!(desk.turn(now), (None, Some(now + wait)));
            assert_eq!(desk.turn(now + wait - 1).0, None);
            now += wait;
            // The bell rings, and somebody is there.
            let (turn, _) = desk.whole_turn(now);
            assert_eq!((turn.tell, turn.call), (OFF, true));
            assert!(!desk.asked(now));
            desk.on_again(now, now + 8000.min(wait * 2));
        }
        // After a picture all begins anew.
        desk.next = Next::LostNow;
        assert!(desk.picture(now));
        desk.asked(now);
        assert_eq!(desk.turn(now + 250).0, OFF);
        desk.on_again(now + 250, now + 750);
        desk.next = Next::Comes;
        desk.picture(now + 251);
        assert_eq!(desk.turn(now + 2000), (OFF, None));
        assert!(desk.asked(100_000));
        desk.on_again(100_000, 100_500);
    }
}

/// The tries before it do not count for the next one.
#[test]
fn a_pause_before_the_first_picture_begins_anew() {
    let mut desk = Desk::new();
    let mut now = 0;
    for wait in [500, 1000, 2000] {
        now += wait;
        assert_eq!(desk.whole_turn(now).0.tell, OFF);
        desk.asked(now);
        desk.on_again(now, now + wait * 2);
    }
    // Only the pointer comes, and nobody fetches it.
    desk.switch.has_news(desk.at(now));
    desk.has_news = true;
    desk.came(false, false, now);
    assert_eq!(desk.turn(now + 1000), (OFF, None));
    desk.asked(20_000);
    desk.on_again(20_000, 20_500);
    assert!(desk.picture(20_100));
}

/// Without a picture nobody knows whether somebody sleeps or is gone, so it rings.
#[test]
fn nobody_looks_and_no_picture_ever_came() {
    let mut desk = Desk::new();
    let (turn, wake) = desk.whole_turn(500);
    assert_eq!((turn.tell, turn.call, wake), (OFF, true, Some(1500)));
    desk.on_again(510, 1500);
    assert_eq!(desk.turn(1500), (OFF, None));
    desk.is_paused = true;
    assert_eq!(desk.turn(99_000), (None, None));
    assert!(desk.asked(99_000));
    desk.on_again(99_000, 99_500);
    // Also when the desktop does not hear of it in all that time.
    assert!(desk.whole_turn(99_500).0.call);
    assert_eq!(desk.turn(100_500), (None, None));
    desk.is_paused = true;
    assert_eq!(desk.turn(100_501), (None, None));
}

#[test]
fn where_one_may_be_lost_unseen_it_is_switched_off_and_on() {
    let mut desk = Desk::at_rest();
    desk.next = Next::LostNow;
    for ms in [100, 349] {
        // While more pictures come, it is not needed. Whoever looks has given all back long ago, but that is too late.
        desk.picture(ms);
        desk.asked(ms);
        assert_eq!(desk.turn(ms), (None, Some(ms + 250)));
    }
    assert_eq!(desk.turn(598), (None, Some(599)));
    assert_eq!(desk.turn(599), (OFF, None));
    desk.on_again(599, 1099);
    desk.next = Next::Comes;
    assert!(desk.picture(610));
    desk.asked(610);
    assert_eq!(desk.turn(610), (None, None));
    // Nor after the next picture, if that one was sure.
    desk.next = Next::LostNow;
    desk.picture(700);
    desk.next = Next::Comes;
    desk.picture(800);
    desk.asked(800);
    assert_eq!(desk.turn(800), (None, None));
}

#[test]
fn it_waits_until_the_last_one_was_fetched() {
    let mut desk = Desk::at_rest();
    desk.next = Next::LostNow;
    desk.picture(100);
    assert_eq!(desk.turn(400), (None, Some(1100)));
    desk.asked(900);
    assert_eq!(desk.turn(900), (OFF, None));
}

#[test]
fn what_comes_with_the_pointer_counts_too() {
    for (first, then) in [(Next::Comes, Next::LostNow), (Next::LostNow, Next::Comes)] {
        let mut desk = Desk::at_rest();
        desk.next = first;
        desk.picture(100);
        desk.asked(100);
        desk.next = then;
        desk.came(false, false, 200);
        assert_eq!(desk.turn(200), (None, Some(450)));
    }
    // But for the first picture nobody waits longer.
    let mut desk = Desk::new();
    desk.came(false, false, 400);
    assert_eq!(desk.turn(400), (None, Some(500)));
}

/// Where that is so with each picture, also with the one after a switch: it must not go on for ever.
#[test]
fn it_is_not_tried_again_until_something_new_comes() {
    let mut desk = Desk::at_rest();
    desk.next = Next::LostNow;
    for ms in [1000, 2000, 3000] {
        desk.picture(ms);
        desk.asked(ms);
        assert_eq!(desk.turn(ms + 250), (OFF, None));
        desk.on_again(ms + 250, ms + 750);
        assert!(desk.picture(ms + 260));
        desk.asked(ms + 260);
        // The pointer is nothing new.
        desk.came(false, false, ms + 300);
        desk.asked(ms + 300);
        assert_eq!(desk.turn(ms + 900), (None, None));
    }
    // Twice where the next one is lost whenever it comes.
    desk.next = Next::Lost;
    desk.picture(3500);
    desk.asked(3500);
    for ms in [3750, 4000] {
        assert_eq!(desk.turn(ms), (OFF, None));
        desk.on_again(ms, ms + 500);
        desk.picture(ms);
        desk.asked(ms);
    }
    assert_eq!(desk.turn(9999), (None, None));
    // After a pause of who looks all begins anew.
    desk.picture(10_000);
    assert_eq!(desk.turn(11_000), (OFF, None));
    desk.asked(12_000);
    desk.on_again(12_000, 12_500);
    desk.picture(12_010);
    desk.asked(12_010);
    assert_eq!(desk.turn(12_010), (None, Some(12_260)));
}

#[test]
fn after_one_that_was_lost_all_is_new() {
    let mut desk = Desk::at_rest();
    assert!(desk.came(true, true, 100));
    assert_eq!(desk.turn(100), (None, None), "there it is already");
    assert!(!desk.picture(200));
    // The pointer has moved on since then, and goes on.
    for ms in [300, 400, 500] {
        desk.came(false, ms == 300, ms);
        desk.asked(ms);
        assert_eq!(desk.turn(ms), (None, Some(550)));
    }
    assert_eq!(desk.turn(550), (OFF, None));
    desk.on_again(550, 1050);
    assert!(desk.picture(560));
    desk.asked(560);
    assert_eq!(desk.turn(560), (None, None));
    // Or a picture comes in time.
    desk.came(false, true, 600);
    assert!(desk.picture(700));
    desk.asked(700);
    assert_eq!(desk.turn(700), (None, None));
}
