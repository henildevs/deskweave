// SPDX-License-Identifier: GPL-3.0-only

//! Whether anybody can see the view on Wayland, where `winit` does not say it. There are two signs:
//! 1. The desktop names the displays that the view is on. Named one before, and none now: nobody can see it, also if a
//!    drawing is still answered.
//! 2. A desktop answers a drawing when it shows it. If it does not, that is only a doubt: the view may be covered, or the answer
//!    was lost. Then the view goes on, but slowly, and draws without being asked. Only after ten minutes it counts as hidden.

use std::cell::Cell;
use std::time::{Duration, Instant};

/// A desktop that shows the view answers within a moment, also a slow one.
const PATIENCE: Duration = Duration::from_secs(3);
/// After that the view draws by itself when something new has waited for so long. The other end sends no more than it hears to
/// be drawn, so all of it gets slow.
const ALONE: Duration = Duration::from_secs(1);
/// Nobody looks at a view that was not shown for so long.
const FORGOTTEN: Duration = Duration::from_secs(600);
/// At rest nothing is drawn. Then one dot is shown again this often, only to be answered.
const REST: Duration = Duration::from_secs(10);
/// Only while the view is on no display, so for half a minute at most: how often we look whether it is back, as `winit` does
/// not wake us for that.
const AWAY: Duration = Duration::from_secs(1);

pub struct Answers {
    /// Whether it counts here.
    pub count: bool,
    /// Since when we want to draw and wait for it. Without a time only the system wants it.
    waits: Cell<Option<Instant>>,
    /// Something was drawn, and the desktop has not answered yet.
    is_owed: bool,
    last: Instant,
    /// Since when it does not answer, once that is a doubt.
    doubt: Option<Instant>,
    /// The next drawing is one that the desktop has not asked for.
    is_alone: bool,
    /// The desktop has named a display once. Before that, none means nothing.
    was_on_display: bool,
    /// Since then it was on none, when we looked last.
    away: Option<Instant>,
}

impl Answers {
    pub fn new(now: Instant) -> Self {
        Self {
            count: false,
            waits: Cell::new(None),
            is_owed: false,
            last: now,
            doubt: None,
            is_alone: false,
            was_on_display: false,
            away: None,
        }
    }

    /// Whether the desktop says now that the view is on a display.
    pub fn is_on_display(&mut self, is: bool, now: Instant) {
        self.was_on_display |= is;
        if is && self.away.is_some() {
            // Back again. What it owed before that says nothing about now.
            self.waits.set(None);
            self.doubt = None;
        }
        self.away = (self.was_on_display && !is).then_some(now);
    }

    pub fn ask(&self, now: Instant) {
        self.waits.set(self.waits.get().or(Some(now)));
    }

    pub fn is_asked(&self) -> bool {
        self.waits.get().is_some()
    }

    /// We draw now, and unless we do it alone the drawing before was shown. Says whether we have asked for it.
    pub fn may_draw(&mut self, now: Instant) -> bool {
        if std::mem::take(&mut self.is_alone) {
            // The next one only to be answered has time, too.
            self.last = now;
        } else {
            self.doubt = None;
            if std::mem::take(&mut self.is_owed) {
                self.last = now;
            }
        }
        self.waits.take().is_some()
    }

    /// If it waits too long for the desktop, the next drawing does not wait for it.
    pub fn look(&mut self, now: Instant) {
        let is_late = self.alone_at().is_some_and(|at| at <= now);
        self.is_alone = self.count && is_late && !self.is_hidden(now);
        if self.is_alone {
            self.doubt = self.doubt.or(self.waits.get());
            // If nothing can be drawn, not again at once.
            self.waits.set(Some(now));
        }
    }

    pub fn is_alone(&self) -> bool {
        self.is_alone
    }

    fn alone_at(&self) -> Option<Instant> {
        let patience = self.doubt.map_or(PATIENCE, |_| ALONE);
        self.waits.get().map(|since| since + patience)
    }

    pub fn has_drawn(&mut self) {
        self.is_owed = true;
    }

    /// It is on no display, so its answers do not count.
    pub fn is_away(&self) -> bool {
        self.away.is_some()
    }

    /// Nobody can see it.
    pub fn is_hidden(&self, now: Instant) -> bool {
        let is_forgotten = |since| now >= since + FORGOTTEN;
        self.count && (self.is_away() || self.doubt.is_some_and(is_forgotten))
    }

    /// The last answer is so old that we have to draw for the next one.
    pub fn is_due(&self, now: Instant) -> bool {
        self.count && now >= self.last + REST
    }

    /// When to look again. After ten minutes without an answer only the desktop wakes us. Who was away and is back is hidden until
    /// the next drawing, and with something over it only one of our own comes.
    pub fn next(&self, is_hidden: bool) -> Option<Instant> {
        let answer = self.alone_at().unwrap_or(self.last + REST);
        let away = self.away.map(|looked| looked + AWAY);
        away.or((!is_hidden || self.doubt.is_none()).then_some(answer))
            .filter(|_| self.count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a view did: when it was hidden and seen again, when it drew, and how often it woke by itself.
    struct Did {
        said: Vec<(u64, bool)>,
        drawn: Vec<u64>,
        wakes: u32,
    }

    impl Did {
        fn drawn(&self, from: u64, to: u64) -> usize {
            self.drawn
                .iter()
                .filter(|t| (from..to).contains(*t))
                .count()
        }
    }

    /// A desktop by a made-up clock, in tenths of a second: when something is new, and from when to when it shows nothing. It
    /// answers when it shows the view, but only a drawing that came at `lost` or later.
    fn runs(until: u64, is_new: fn(u64) -> bool, hides: &[(u64, u64)], lost: Option<u64>) -> Did {
        let start = Instant::now();
        let at = |t: u64| start + Duration::from_millis(t * 100);
        let mut answers = Answers::new(start);
        answers.count = true;
        let mut did = Did {
            said: vec![],
            drawn: vec![],
            wakes: 0,
        };
        let (mut is_hidden, mut is_waiting, mut is_dirty) = (false, false, false);
        for t in 0..until {
            let shows = !hides.iter().any(|(from, to)| (*from..*to).contains(&t));
            // The answer to the last drawing.
            if shows && did.drawn.last().copied() != lost {
                is_waiting = false;
            }
            if is_new(t) {
                is_dirty = true;
                answers.ask(at(t));
            }
            if answers.next(is_hidden).is_some_and(|next| next <= at(t)) {
                did.wakes += 1;
                answers.look(at(t));
                if answers.is_hidden(at(t)) {
                    is_hidden = true;
                    did.said.push((t, false));
                    // The view wants to draw when it can be seen again.
                    answers.ask(at(t));
                } else if !answers.is_alone() {
                    assert!(answers.is_due(at(t)), "it wakes for nothing");
                    answers.ask(at(t));
                }
            }
            let is_alone = answers.is_alone();
            if is_alone || !is_waiting && answers.is_asked() {
                if std::mem::take(&mut is_hidden) {
                    did.said.push((t, true));
                }
                assert!(answers.may_draw(at(t)));
                if std::mem::take(&mut is_dirty) || is_alone || answers.is_due(at(t)) {
                    answers.has_drawn();
                    is_waiting = true;
                    did.drawn.push(t);
                }
            }
        }
        did
    }

    #[test]
    fn without_an_answer_it_goes_on_slowly() {
        // Something is new all the time, and the desktop shows nothing for 20 s.
        let did = runs(600, |_| true, &[(100, 300)], None);
        assert_eq!(did.said, [], "it can be seen as far as we know");
        assert_eq!(did.drawn(0, 100), 100);
        // After three seconds the first one, and then one each second.
        assert_eq!(did.drawn(100, 129), 0);
        assert!((16..=18).contains(&did.drawn(129, 300)), "{:?}", did.drawn);
        assert_eq!(did.drawn(300, 600), 300, "all of them again, and at once");
        // A desktop that is busy for a moment.
        let did = runs(600, |_| true, &[(100, 128), (200, 229)], None);
        assert_eq!((did.said, did.drawn.len()), (vec![], 600 - 28 - 29));
    }

    #[test]
    fn a_lost_answer_is_made_good_by_the_next_drawing() {
        let did = runs(600, |_| true, &[], Some(100));
        assert_eq!(did.said, []);
        assert_eq!(did.drawn(101, 131), 0);
        assert_eq!(did.drawn(131, 600), 469, "alone, and then all again");
        // At rest one dot is drawn for it.
        let did = runs(600, |t| t == 100 || t == 400, &[], Some(100));
        assert_eq!(did.said, []);
        assert_eq!(did.drawn(400, 401), 1, "{:?}", did.drawn);
    }

    #[test]
    fn who_is_not_shown_for_ten_minutes_is_forgotten() {
        let long = (100, 7000);
        for is_new in [|_| true, |t| t == 0] as [fn(u64) -> bool; 2] {
            let did = runs(9000, is_new, &[long], None);
            let [(ends, false), (7000, true)] = did.said[..] else {
                panic!("{:?}", did.said);
            };
            assert!((6090..=6350).contains(&ends), "{ends}");
            assert_eq!(did.drawn(ends, 7000), 0, "nothing while it is hidden");
        }
        // At rest it costs next to nothing, seen or not.
        let did = runs(9000, |t| t == 0, &[long], None);
        assert!(did.drawn.len() < 100 && did.wakes < 200);
    }

    #[test]
    fn on_no_display_it_is_hidden_whatever_it_answers() {
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        let mut answers = Answers::new(start);
        answers.count = true;
        // Not on one yet: that says nothing.
        answers.is_on_display(false, at(1));
        assert!(!answers.is_hidden(at(1)));
        answers.is_on_display(true, at(2));
        assert!(!answers.is_hidden(at(2)));
        for t in 3..30 {
            answers.is_on_display(false, at(t));
            if t < 20 {
                answers.may_draw(at(t));
            }
            answers.ask(at(t));
            assert!(answers.is_hidden(at(t)), "it answers, but is on none");
            assert_eq!(answers.next(true), Some(at(t + 1)), "it looks again");
        }
        answers.is_on_display(true, at(30));
        assert!(!answers.is_hidden(at(30)), "back, and nothing old counts");
        // From one to another, or across two of them: it is always on one.
        for t in 30..60 {
            answers.is_on_display(true, at(t));
            assert!(!answers.is_hidden(at(t)) && !answers.is_away());
        }
        // Gone and back within a moment, again and again: each time it is seen at once.
        for t in 60..90 {
            answers.is_on_display(t % 2 == 0, at(t));
            assert_eq!(answers.is_hidden(at(t)), t % 2 == 1);
        }
        answers.is_on_display(true, at(90));
        // On a display it still has to answer.
        answers.ask(at(91));
        for (t, is_alone) in [(93, false), (94, true)] {
            answers.look(at(t));
            assert_eq!(
                (answers.is_alone(), answers.is_hidden(at(t))),
                (is_alone, false)
            );
        }
        answers.is_on_display(false, at(95));
        answers.look(at(99));
        assert!(!answers.is_alone(), "nothing is drawn for no display");
    }

    #[test]
    fn back_under_another_app_it_goes_on_alone() {
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        let mut answers = Answers::new(start);
        answers.count = true;
        answers.is_on_display(true, start);
        answers.ask(start);
        answers.look(at(3));
        assert!(answers.is_alone());
        answers.may_draw(at(3));
        answers.is_on_display(false, at(4));
        answers.is_on_display(true, at(700));
        answers.ask(at(700));
        // The other end believes that nobody sees it, until it draws.
        assert_eq!(answers.next(true), Some(at(703)));
        answers.look(at(703));
        assert!(answers.is_alone() && !answers.is_hidden(at(703)));
    }

    #[test]
    fn at_rest_it_wakes_seldom() {
        let did = runs(6000, |t| t == 0, &[], None);
        assert_eq!(did.said, []);
        let (wakes, drawn) = (did.wakes, did.drawn.len());
        assert!(
            (55..=62).contains(&drawn) && wakes <= 124,
            "{drawn}, {wakes}"
        );
        // Each answer counts, so with letters all the time it does not wake at all.
        assert!(runs(6000, |t| t % 3 == 0, &[], None).wakes <= 1);
    }

    #[test]
    fn where_the_system_says_it_nobody_guesses() {
        let start = Instant::now();
        let mut answers = Answers::new(start);
        answers.ask(start);
        let late = start + 10 * REST;
        answers.look(late);
        assert!(!answers.is_alone());
        assert!(!answers.is_hidden(late) && !answers.is_due(late));
        assert_eq!(answers.next(false), None);
    }
}
