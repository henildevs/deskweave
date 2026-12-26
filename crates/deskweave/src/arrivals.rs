// SPDX-License-Identifier: GPL-3.0-only

//! Which computer went and which is back: when that is worth a pop-up, and what it says. The rules are in
//! `docs/plan/18c-comes-and-goes.md`.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// So long a computer must be away before anybody hears of it: a short gap of the network says nothing.
pub const AWAY: Duration = Duration::from_secs(15);

/// It goes on when this is turned off and on again: the icon remembers the last one.
static LAST: AtomicU64 = AtomicU64::new(0);

/// Names are only in the title: some desktops read markup in the body.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct News {
    /// The next ones have a higher one.
    pub number: u64,
    /// Empty if it is not true any more.
    pub title: String,
    pub body: &'static str,
}

impl News {
    /// `told`: the number of the last one that was shown.
    pub fn is_new(&self, told: u64) -> bool {
        self.number > told && !self.title.is_empty()
    }
}

/// A paired computer as it is now.
pub struct Computer {
    pub id: String,
    pub name: String,
    pub is_here: bool,
}

struct Known {
    id: String,
    is_here: bool,
    /// When that changed last.
    since: Instant,
    /// It was here since we look.
    was_here: bool,
    /// What the user believes.
    seems_here: bool,
    /// When the last pop-up about it came.
    told: Option<Instant>,
    /// When the last one said that the pointer came home from it.
    lost: Option<Instant>,
}

pub struct Arrivals {
    away: Duration,
    /// Between two pop-ups about the same computer: one that comes and goes all the time does not fill the screen.
    pause: Duration,
    /// So long each pop-up has the screen for itself.
    reading: Duration,
    known: Vec<Known>,
    /// How often the pointer came home because a connection broke.
    lost: u64,
    /// When the last pop-up came.
    last: Option<Instant>,
    news: News,
}

impl Arrivals {
    /// `lost`: as for [`Self::look`]. What was before is no news.
    pub fn new(away: Duration, lost: u64) -> Self {
        Self {
            away,
            pause: away * 4,
            reading: away * 2 / 3,
            known: Vec::new(),
            lost,
            last: None,
            news: News::default(),
        }
    }

    /// `lost`: the device from which the pointer came home last because the connection broke, and how often that
    /// was. `have_failed`: whether files from or to this device did not arrive since then.
    pub fn look(
        &mut self,
        now: Instant,
        computers: &[Computer],
        lost: &(String, u64),
        have_failed: &dyn Fn(&str, Instant) -> bool,
    ) {
        self.known
            .retain(|known| computers.iter().any(|c| c.id == known.id));
        let is_lost = std::mem::replace(&mut self.lost, lost.1) != lost.1;
        let mut home = None;
        for computer in computers {
            let Some(known) = self.known.iter_mut().find(|k| k.id == computer.id) else {
                self.known.push(Known {
                    id: computer.id.clone(),
                    is_here: computer.is_here,
                    since: now,
                    was_here: computer.is_here,
                    seems_here: true,
                    told: None,
                    lost: None,
                });
                continue;
            };
            let waits = known.lost.is_some_and(|at| now < at + self.pause);
            if is_lost && lost.0 == computer.id && !waits {
                (known.lost, known.told) = (Some(now), Some(now));
                home = Some(&*computer.name);
            }
            if known.is_here != computer.is_here {
                // Who looks at another pop-up has not seen this one yet, and it is not true any more.
                if known.told.is_some() && known.told == self.last {
                    self.news.title.clear();
                }
                (known.is_here, known.since, known.was_here) = (computer.is_here, now, true);
                // A moment before, the pop-up about the pointer said it.
                let is_told = known.lost.is_some_and(|at| now < at + self.reading);
                known.seems_here &= computer.is_here || !is_told;
            }
        }
        if let Some(name) = home {
            let title = format!("Your pointer is back here from \u{201c}{name}\u{201d}");
            return self.say(now, title, "The connection was interrupted.");
        }
        let (mut gone, mut back, mut failed) = (Vec::new(), Vec::new(), false);
        for at in 0..self.known.len() {
            if self.due(&self.known[at]).is_none_or(|due| now < due) {
                continue;
            }
            let known = &mut self.known[at];
            known.seems_here = known.is_here;
            if !known.was_here {
                continue;
            }
            // It can take a minute until we notice that a computer is gone.
            let before = known.since.checked_sub(self.pause).unwrap_or(known.since);
            let told = known.told.replace(now);
            let from = told.filter(|told| known.is_here || *told > before);
            failed |= have_failed(&known.id, from.unwrap_or(before));
            let name = computers.iter().find(|c| c.id == known.id);
            let names = if known.is_here { &mut back } else { &mut gone };
            names.extend(name.map(|c| &*c.name));
        }
        let mut title = String::new();
        together(&mut title, &gone, " not here any more");
        together(&mut title, &back, " connected");
        if !title.is_empty() {
            let body = if failed {
                "Some files did not arrive."
            } else {
                ""
            };
            self.say(now, title, body);
        }
    }

    fn say(&mut self, now: Instant, title: String, body: &'static str) {
        self.last = Some(now);
        let number = 1 + LAST.fetch_add(1, Relaxed);
        self.news = News {
            number,
            title,
            body,
        };
    }

    /// When there is something to say about this one.
    fn due(&self, known: &Known) -> Option<Instant> {
        if known.is_here == known.seems_here {
            return None;
        }
        let away = if known.is_here {
            Duration::ZERO
        } else {
            self.away
        };
        let pause = known.told.map(|told| told + self.pause);
        let reading = self.last.map(|last| last + self.reading);
        Some(known.since + away).max(pause).max(reading)
    }

    /// When to look again, if nothing changes before.
    pub fn next(&self) -> Option<Instant> {
        self.known.iter().filter_map(|known| self.due(known)).min()
    }

    pub fn news(&self) -> &News {
        &self.news
    }
}

/// Adds "“A” is", "“A” and “B” are" or "“A”, “B” and 3 more are" and what they are.
fn together(text: &mut String, names: &[&str], what: &str) {
    if names.is_empty() {
        return;
    }
    if !text.is_empty() {
        text.push_str(", ");
    }
    for (at, name) in names.iter().take(2).enumerate() {
        if at > 0 {
            text.push_str(if names.len() == 2 { " and " } else { ", " });
        }
        text.push('\u{201c}');
        text.push_str(name);
        text.push('\u{201d}');
    }
    if names.len() > 2 {
        text.push_str(" and ");
        text.push_str(&(names.len() - 2).to_string());
        text.push_str(" more");
    }
    text.push_str(if names.len() == 1 { " is" } else { " are" });
    text.push_str(what);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Some computers, and what they do.
    struct Desk {
        arrivals: Arrivals,
        now: Instant,
        computers: Vec<Computer>,
        lost: (String, u64),
        /// Whose files did not arrive, and when that was.
        failed: Vec<(&'static str, Instant)>,
        number: u64,
    }

    impl Desk {
        fn new(computers: &[(&str, bool)]) -> Self {
            let computer = |(name, is_here): &(&str, bool)| Computer {
                id: name.to_lowercase(),
                name: (*name).to_owned(),
                is_here: *is_here,
            };
            let mut desk = Self {
                // The pointer came home from there before anybody looked.
                arrivals: Arrivals::new(AWAY, 7),
                // Far from the start of this computer, before which there is no time.
                now: Instant::now() + Duration::from_secs(3600),
                computers: computers.iter().map(computer).collect(),
                lost: ("mac".into(), 7),
                failed: Vec::new(),
                number: 0,
            };
            assert_eq!(desk.after(0), None, "no news at the start");
            desk
        }

        /// The news after so many seconds, if there are new ones.
        fn after(&mut self, seconds: u64) -> Option<String> {
            self.now += Duration::from_secs(seconds);
            let (now, lost, failed) = (self.now, &self.lost, &self.failed);
            let failed = |id: &str, since| failed.iter().any(|f| f.0 == id && f.1 >= since);
            (self.arrivals).look(now, &self.computers, lost, &failed);
            let news = self.arrivals.news();
            let is_new = std::mem::replace(&mut self.number, news.number) != news.number;
            is_new.then(|| format!("{}|{}", news.title, news.body))
        }

        fn is(&mut self, computer: usize, is_here: bool) -> Option<String> {
            self.computers[computer].is_here = is_here;
            self.after(0)
        }

        /// The seconds until it wants to look again.
        fn next(&self) -> Option<u64> {
            let next = self.arrivals.next();
            next.map(|at| (at - self.now).as_secs())
        }
    }

    fn says(text: &str) -> Option<String> {
        Some(text.to_owned())
    }

    const GONE: &str = "“Mac” is not here any more|";
    const BACK: &str = "“Mac” is connected|";
    const HOME: &str = "Your pointer is back here from “Mac”|The connection was interrupted.";

    #[test]
    fn who_goes_for_long_is_told_and_so_is_the_return() {
        let mut desk = Desk::new(&[("Mac", true)]);
        // A short gap says nothing, also when there are two.
        for _ in 0..2 {
            assert_eq!(desk.is(0, false), None);
            assert_eq!(desk.after(14), None);
            assert_eq!(desk.is(0, true), None);
            assert_eq!(desk.next(), None, "nothing wakes it at rest");
        }
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.next(), Some(15));
        assert_eq!(desk.after(15), says(GONE));
        assert_eq!(desk.next(), None, "nothing wakes it at rest");
        assert_eq!(desk.after(60), None, "once");
        assert_eq!(desk.is(0, true), says(BACK));
        assert_eq!(desk.after(60), None, "once");
    }

    #[test]
    fn who_was_never_here_is_told_only_when_it_comes_late() {
        let mut desk = Desk::new(&[("Mac", false), ("Tower", false)]);
        assert_eq!(desk.after(3), None);
        assert_eq!(desk.is(0, true), None, "soon after our own start");
        assert_eq!(desk.after(60), None, "it was not here, so it did not go");
        assert_eq!(desk.is(1, true), says("“Tower” is connected|"));
    }

    #[test]
    fn a_new_pair_or_an_end_of_one_is_no_news() {
        let mut desk = Desk::new(&[("Mac", true)]);
        desk.computers.push(Computer {
            id: "tower".into(),
            name: "Tower".into(),
            is_here: true,
        });
        assert_eq!(desk.after(1), None);
        assert_eq!(desk.is(1, false), None);
        desk.computers.pop();
        assert_eq!(desk.after(60), None);
        assert_eq!(desk.next(), None);
    }

    #[test]
    fn who_comes_and_goes_all_the_time_is_told_once_a_minute_and_only_what_is_true() {
        let mut desk = Desk::new(&[("Mac", true), ("Tower", true)]);
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.after(15), says(GONE));
        // Ten minutes, every second another state, and files that fail.
        let mut told = Vec::new();
        for second in 1..=600 {
            desk.failed.push(("mac", desk.now));
            desk.lost.1 += 1;
            desk.computers[0].is_here = second % 2 == 1;
            told.extend(desk.after(1).map(|_| second));
        }
        assert_eq!(told.len(), 10, "{told:?}");
        // With nothing of the pointer: that it is back is told when a minute is over, if it is true then.
        let mut desk = Desk::new(&[("Mac", true)]);
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.after(15), says(GONE));
        assert_eq!(desk.after(1), None);
        assert_eq!(desk.is(0, true), None);
        assert_eq!(desk.next(), Some(59));
        assert_eq!(desk.after(59), says(BACK));
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.after(50), None);
        assert_eq!(desk.is(0, true), None);
        assert_eq!(desk.next(), None);
        assert_eq!(desk.after(60), None, "nobody heard that it was gone");
    }

    #[test]
    fn each_pop_up_has_time_and_what_comes_meanwhile_is_one() {
        let names = ["Mac", "Tower", "Deck", "Pi"];
        let mut desk = Desk::new(&names.map(|name| (name, true)));
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.after(3), None);
        assert_eq!(desk.is(1, false), None);
        assert_eq!(desk.is(2, false), None);
        assert_eq!(desk.is(3, false), None);
        assert_eq!(desk.after(12), says(GONE));
        assert_eq!(desk.after(9), None);
        let others = "“Tower”, “Deck” and 1 more are not here any more|";
        assert_eq!(desk.after(1), says(others));
        desk.after(60);
        assert_eq!(desk.is(3, true), says("“Pi” is connected|"));
        assert_eq!(desk.is(0, true), None);
        assert_eq!(desk.is(1, true), None);
        assert_eq!(desk.after(10), says("“Mac” and “Tower” are connected|"));
        assert_eq!(desk.after(60), None);
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.after(15), says(GONE));
        assert_eq!(desk.is(1, false), None);
        assert_eq!(desk.after(14), None);
        assert_eq!(desk.is(2, true), says("“Deck” is connected|"));
        assert_eq!(desk.after(10), says("“Tower” is not here any more|"));
    }

    #[test]
    fn a_pop_up_that_was_not_shown_yet_is_taken_back_when_it_is_not_true_any_more() {
        let mut desk = Desk::new(&[("Mac", true), ("Tower", true)]);
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.after(15), says(GONE));
        assert!(desk.arrivals.news().is_new(0));
        assert!(!desk.arrivals.news().is_new(desk.number));
        assert_eq!(desk.is(1, false), None);
        assert!(desk.arrivals.news().is_new(0), "that is another one");
        assert_eq!(desk.is(0, true), None);
        assert!(!desk.arrivals.news().is_new(0));
    }

    #[test]
    fn the_pointer_that_comes_home_is_told_at_once() {
        let mut desk = Desk::new(&[("Mac", true), ("Tower", true)]);
        desk.lost.1 += 1;
        assert_eq!(desk.after(0), says(HOME));
        // The connection is given up a moment later.
        assert_eq!(desk.after(3), None);
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.after(3600), None, "that was said");
        assert_eq!(desk.is(0, true), says(BACK));
        // Right after any other, but only once a minute.
        desk.lost.1 += 1;
        assert_eq!(desk.after(1), says(HOME));
        desk.lost.1 += 1;
        assert_eq!(desk.after(58), None);
        desk.lost.1 += 1;
        assert_eq!(desk.after(2), says(HOME));
        // It was only a gap: what comes an hour later is news.
        assert_eq!(desk.after(3600), None);
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.after(15), says(GONE));
        // Of a device that is not a computer, or not paired.
        desk.lost = ("phone".into(), 99);
        assert_eq!(desk.after(60), None);
    }

    #[test]
    fn files_that_did_not_arrive_are_in_the_next_message() {
        let failed = "Some files did not arrive.";
        let mut desk = Desk::new(&[("Mac", true)]);
        // Long before, and on the way to somebody else.
        desk.failed = vec![
            ("mac", desk.now),
            ("tower", desk.now + Duration::from_secs(90)),
        ];
        assert_eq!(desk.after(90), None);
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.after(15), says(GONE));
        // After it, while the computer was away. That is told once.
        desk.failed
            .push(("mac", desk.now + Duration::from_secs(15)));
        assert_eq!(desk.after(600), None);
        assert_eq!(desk.is(0, true), says(&format!("{BACK}{failed}")));
        assert_eq!(desk.after(90), None);
        // Silence in the middle of a file: it fails half a minute before the connection does.
        desk.failed.push(("mac", desk.now));
        assert_eq!(desk.after(31), None);
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.after(15), says(&format!("{GONE}{failed}")));
        assert_eq!(desk.after(90), None);
        assert_eq!(desk.is(0, true), says(BACK));
        // A short gap in the middle of a file that goes on.
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.after(2), None);
        assert_eq!(desk.is(0, true), None);
        assert_eq!(desk.after(90), None);
    }
}
