// SPDX-License-Identifier: GPL-3.0-only

//! Whether anybody can see the view on Wayland, where `winit` does not say it. There are two signs:
//! 1. The desktop names the displays that the view is on. Named one before, and none now: nobody can see it, also if a
//!    drawing is still answered.
//! 2. In every other case the answers decide: a desktop answers a drawing when it shows it.

use std::cell::Cell;
use std::time::{Duration, Instant};

/// A desktop that shows the view answers within a moment, also a slow one. If this one is only busy, nothing is lost: the
/// look goes on with its answer, and only half a minute without one ends it.
const PATIENCE: Duration = Duration::from_secs(3);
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
        }
        self.away = (self.was_on_display && !is).then_some(now);
    }

    pub fn ask(&self, now: Instant) {
        self.waits.set(self.waits.get().or(Some(now)));
    }

    pub fn is_asked(&self) -> bool {
        self.waits.get().is_some()
    }

    /// We may draw, and so the drawing before was shown. Says whether we have asked for it.
    pub fn may_draw(&mut self, now: Instant) -> bool {
        if std::mem::take(&mut self.is_owed) {
            self.last = now;
        }
        self.waits.take().is_some()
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
        let is_long = |since| now >= since + PATIENCE;
        self.count && (self.is_away() || self.waits.get().is_some_and(is_long))
    }

    /// The last answer is so old that we have to draw for the next one.
    pub fn is_due(&self, now: Instant) -> bool {
        self.count && now >= self.last + REST
    }

    /// When to look again. While it does not answer only the desktop wakes us.
    pub fn next(&self, is_hidden: bool) -> Option<Instant> {
        let answer = self.waits.get().map_or(self.last + REST, |t| t + PATIENCE);
        let away = self.away.map(|looked| looked + AWAY);
        away.or((!is_hidden).then_some(answer))
            .filter(|_| self.count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A desktop by a made-up clock, in tenths of a second: when something is new, and from when to when it shows nothing.
    /// Returns when the view was hidden and seen again, how often it woke by itself, and how often it drew.
    fn runs(until: u64, new: &[u64], hides: &[(u64, u64)]) -> (Vec<(u64, bool)>, u32, u32) {
        let start = Instant::now();
        let at = |t: u64| start + Duration::from_millis(t * 100);
        let mut answers = Answers::new(start);
        answers.count = true;
        let (mut said, mut wakes, mut drawn) = (vec![], 0, 0);
        let (mut is_hidden, mut is_waiting, mut is_dirty) = (false, false, false);
        for t in 0..until {
            // The answer to the last drawing.
            is_waiting &= hides.iter().any(|(from, to)| (*from..*to).contains(&t));
            if new.contains(&t) {
                is_dirty = true;
                answers.ask(at(t));
            }
            if answers.next(is_hidden).is_some_and(|next| next <= at(t)) {
                wakes += 1;
                if answers.is_hidden(at(t)) {
                    is_hidden = true;
                    said.push((t, false));
                } else {
                    assert!(answers.is_due(at(t)), "it wakes for nothing");
                    answers.ask(at(t));
                }
            }
            if !is_waiting && answers.is_asked() {
                if std::mem::take(&mut is_hidden) {
                    said.push((t, true));
                }
                assert!(answers.may_draw(at(t)));
                if std::mem::take(&mut is_dirty) || answers.is_due(at(t)) {
                    answers.has_drawn();
                    (is_waiting, drawn) = (true, drawn + 1);
                }
            }
        }
        (said, wakes, drawn)
    }

    #[test]
    fn whoever_does_not_answer_shows_nothing() {
        // Something is new all the time.
        let always: Vec<u64> = (0..600).collect();
        let said = runs(600, &always, &[(100, 300)]).0;
        assert_eq!(said, [(130, false), (300, true)]);
        // At rest it takes up to 10 s more, and it is found out all the same.
        let (said, _, drawn) = runs(1200, &[0], &[(110, 900)]);
        assert_eq!(said.len(), 2, "{said:?}");
        assert!((140..=240).contains(&said[0].0) && !said[0].1, "{said:?}");
        assert_eq!(said[1], (900, true));
        assert!(drawn < 9, "nothing is drawn while it is hidden: {drawn}");
        // A desktop that is busy for a moment.
        assert_eq!(runs(600, &always, &[(100, 128), (200, 229)]).0, []);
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
        assert!(!answers.is_hidden(at(93)) && answers.is_hidden(at(94)));
    }

    #[test]
    fn at_rest_it_wakes_seldom() {
        let (said, wakes, drawn) = runs(6000, &[0], &[]);
        assert_eq!(said, []);
        assert!(
            (55..=62).contains(&drawn) && wakes <= 124,
            "{drawn}, {wakes}"
        );
        // Each answer counts, so with letters all the time it does not wake at all.
        let always: Vec<u64> = (0..6000).step_by(3).collect();
        assert!(runs(6000, &always, &[]).1 <= 1);
    }

    #[test]
    fn where_the_system_says_it_nobody_guesses() {
        let start = Instant::now();
        let answers = Answers::new(start);
        answers.ask(start);
        let late = start + 10 * REST;
        assert!(!answers.is_hidden(late) && !answers.is_due(late));
        assert_eq!(answers.next(false), None);
    }
}
