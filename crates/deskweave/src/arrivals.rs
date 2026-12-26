// SPDX-License-Identifier: GPL-3.0-only

//! Which computer went and which is back: when that is worth a pop-up, and what it says. The rules are in
//! `docs/plan/18c-comes-and-goes.md`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// So long a computer must be away before anybody hears of it: a short gap of the network says nothing.
pub const AWAY: Duration = Duration::from_secs(15);
/// All news of this time are one pop-up: else the last one would hide the one before.
const TOGETHER: Duration = Duration::from_secs(10);
/// Files can break off so long before anybody notices that the other computer is gone.
const BEFORE: Duration = Duration::from_secs(5);

/// It goes on when this is turned off and on again: the icon remembers the last one.
static LAST: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct News {
    /// The next ones have a higher one.
    pub number: u64,
    pub title: String,
    pub body: String,
}

/// A paired computer as it is now.
pub struct Computer {
    pub id: String,
    pub name: String,
    pub is_here: bool,
}

#[derive(Default)]
struct Known {
    is_here: bool,
    /// It was here since we look.
    was_here: bool,
    /// When it went, while nobody has heard of it.
    went: Option<Instant>,
    /// The pop-up about the pointer said that it does not answer.
    told: Option<Instant>,
    /// Files that were on their way, and when that was.
    files: Vec<u64>,
    files_at: Option<Instant>,
}

#[derive(Clone, Copy, PartialEq)]
enum Word {
    Pointer,
    Gone,
    Back,
}

struct Said {
    word: Word,
    id: String,
    name: String,
    with_files: bool,
    at: Instant,
}

pub struct Arrivals {
    away: Duration,
    known: HashMap<String, Known>,
    /// How often the pointer came home because a connection broke.
    lost: u64,
    said: Vec<Said>,
    news: News,
}

impl Arrivals {
    /// `lost`: as for [`Self::look`]. What was before is no news.
    pub fn new(away: Duration, lost: u64) -> Self {
        Self {
            away,
            known: HashMap::new(),
            lost,
            said: Vec::new(),
            news: News::default(),
        }
    }

    /// `lost`: the device from which the pointer came home last because the connection broke, and how often that
    /// was. `files`: the number and the device of all that go on (`true`) or broke off.
    pub fn look(
        &mut self,
        now: Instant,
        computers: &[Computer],
        lost: &(String, u64),
        files: &[(u64, String, bool)],
    ) {
        self.known
            .retain(|id, _| computers.iter().any(|c| c.id == *id));
        self.said.retain(|said| {
            let is_paired = computers.iter().any(|c| c.id == said.id);
            is_paired && now.saturating_duration_since(said.at) < TOGETHER
        });
        let mut is_new = false;
        let is_lost = std::mem::replace(&mut self.lost, lost.1) != lost.1;
        for computer in computers {
            let known = self.known.entry(computer.id.clone()).or_insert_with(|| {
                let went = (!computer.is_here).then_some(now);
                Known {
                    is_here: computer.is_here,
                    went,
                    ..Known::default()
                }
            });
            let mut words = Vec::new();
            if is_lost && lost.0 == computer.id {
                known.told = Some(now);
                words.push((Word::Pointer, false));
            }
            let of_it = files.iter().filter(|file| file.1 == computer.id);
            let broke_off = known.files_at.is_some_and(|at| now - at < BEFORE)
                && of_it.clone().any(|file| known.files.contains(&file.0));
            match (known.is_here, computer.is_here) {
                (true, false) => {
                    known.went = Some(now);
                    if broke_off {
                        known.went = None;
                        words.push((Word::Gone, true));
                    }
                }
                (false, true) if known.went.take().is_none() => words.push((Word::Back, false)),
                _ => {}
            }
            known.is_here = computer.is_here;
            known.was_here |= computer.is_here;
            let active: Vec<u64> = of_it.filter(|file| file.2).map(|file| file.0).collect();
            if !active.is_empty() {
                (known.files, known.files_at) = (active, Some(now));
            }
            if let Some(went) = known.went.filter(|went| now - *went >= self.away) {
                known.went = None;
                let is_told = known.told.is_some_and(|told| went - told < TOGETHER);
                if known.was_here && !is_told {
                    words.push((Word::Gone, false));
                }
            }
            for (word, with_files) in words {
                is_new = true;
                // That the pointer came home stays true, too.
                let stays = |said: &Said| said.word == Word::Pointer && word == Word::Gone;
                self.said
                    .retain(|said| said.id != computer.id || stays(said));
                self.said.push(Said {
                    word,
                    id: computer.id.clone(),
                    name: computer.name.clone(),
                    with_files,
                    at: now,
                });
            }
        }
        if is_new {
            self.news = self.write();
        }
    }

    /// When somebody will have been away long enough.
    pub fn next(&self) -> Option<Instant> {
        let went = self.known.values().filter_map(|known| known.went).min();
        went.map(|went| went + self.away)
    }

    pub fn news(&self) -> &News {
        &self.news
    }

    /// The most important first.
    fn write(&self) -> News {
        let of = |word| self.said.iter().filter(move |said| said.word == word);
        let names = |word| together(&of(word).map(|said| &*said.name).collect::<Vec<_>>());
        let are = |word| if of(word).count() == 1 { "is" } else { "are" };
        let mut lines = Vec::new();
        if of(Word::Pointer).next().is_some() {
            lines.push("Your pointer is back here".to_owned());
            let names = names(Word::Pointer);
            lines.push(format!("The connection to {names} was interrupted."));
        }
        if of(Word::Gone).next().is_some() {
            let (names, are) = (names(Word::Gone), are(Word::Gone));
            lines.push(format!("{names} {are} not here any more"));
            if of(Word::Gone).any(|said| said.with_files) {
                lines.push("Files were on their way.".to_owned());
            }
        }
        if of(Word::Back).next().is_some() {
            let (names, are) = (names(Word::Back), are(Word::Back));
            lines.push(format!("{names} {are} connected"));
        }
        News {
            number: 1 + LAST.fetch_add(1, Relaxed),
            title: lines.remove(0),
            body: lines.join("\n"),
        }
    }
}

/// "A", "A and B", "A, B and 3 more".
fn together(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [one, two] => format!("{one} and {two}"),
        [one, two, others @ ..] => format!("{one}, {two} and {} more", others.len()),
    }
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
        files: Vec<(u64, String, bool)>,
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
                now: Instant::now(),
                computers: computers.iter().map(computer).collect(),
                lost: ("mac".into(), 7),
                files: Vec::new(),
                number: 0,
            };
            assert_eq!(desk.after(0), None, "no news at the start");
            desk
        }

        /// The news after so many seconds, if there are new ones.
        fn after(&mut self, seconds: u64) -> Option<String> {
            self.now += Duration::from_secs(seconds);
            let (now, lost) = (self.now, &self.lost);
            (self.arrivals).look(now, &self.computers, lost, &self.files);
            let news = self.arrivals.news();
            let is_new = std::mem::replace(&mut self.number, news.number) != news.number;
            is_new.then(|| format!("{}|{}", news.title, news.body))
        }

        fn is(&mut self, computer: usize, is_here: bool) -> Option<String> {
            self.computers[computer].is_here = is_here;
            self.after(0)
        }
    }

    fn says(text: &str) -> Option<String> {
        Some(text.to_owned())
    }

    #[test]
    fn who_goes_for_long_is_told_and_so_is_the_return() {
        let mut desk = Desk::new(&[("Mac", true)]);
        // A short gap says nothing, also when there are two.
        for _ in 0..2 {
            assert_eq!(desk.is(0, false), None);
            assert_eq!(desk.after(14), None);
            assert_eq!(desk.is(0, true), None);
            assert_eq!(desk.arrivals.next(), None, "nothing wakes it at rest");
        }
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.arrivals.next(), Some(desk.now + AWAY));
        assert_eq!(desk.after(15), says("Mac is not here any more|"));
        assert_eq!(desk.arrivals.next(), None, "nothing wakes it at rest");
        assert_eq!(desk.after(60), None, "once");
        assert_eq!(desk.is(0, true), says("Mac is connected|"));
        assert_eq!(desk.after(60), None, "once");
    }

    #[test]
    fn who_was_never_here_is_told_only_when_it_comes_late() {
        let mut desk = Desk::new(&[("Mac", false), ("Tower", false)]);
        assert_eq!(desk.after(3), None);
        assert_eq!(desk.is(0, true), None, "soon after our own start");
        assert_eq!(desk.after(60), None, "it was not here, so it did not go");
        assert_eq!(desk.is(1, true), says("Tower is connected|"));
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
        assert_eq!(desk.arrivals.next(), None);
    }

    #[test]
    fn several_at_once_are_one_pop_up() {
        let names = [("Mac", true), ("Tower", true), ("Deck", true), ("Pi", true)];
        let mut desk = Desk::new(&names);
        let all = |desk: &mut Desk, is_here| {
            desk.computers.iter_mut().for_each(|c| c.is_here = is_here);
        };
        all(&mut desk, false);
        assert_eq!(desk.after(0), None);
        let gone = "Mac, Tower and 2 more are not here any more|";
        assert_eq!(desk.after(15), says(gone));
        desk.after(60);
        // The others come back one after the other. Nobody's line gets lost.
        assert_eq!(desk.is(0, true), says("Mac is connected|"));
        assert_eq!(desk.after(3), None);
        assert_eq!(desk.is(1, true), says("Mac and Tower are connected|"));
        desk.after(60);
        // One goes while another one comes.
        assert_eq!(desk.is(0, false), None);
        desk.after(12);
        assert_eq!(desk.is(2, true), says("Deck is connected|"));
        let both = "Mac is not here any more|Deck is connected";
        assert_eq!(desk.after(3), says(both));
        // What is not true any more is not said again.
        assert_eq!(desk.is(0, true), says("Deck and Mac are connected|"));
    }

    #[test]
    fn the_pointer_that_comes_home_is_told_at_once_and_only_once() {
        let mut desk = Desk::new(&[("Mac", true), ("Tower", true)]);
        desk.lost.1 += 1;
        let home = "Your pointer is back here|The connection to Mac was interrupted.";
        assert_eq!(desk.after(0), says(home));
        // The connection is given up a moment later.
        assert_eq!(desk.after(3), None);
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.after(15), None, "that was said");
        assert_eq!(desk.after(60), None);
        assert_eq!(desk.is(0, true), says("Mac is connected|"));
        assert_eq!(desk.arrivals.next(), None, "nothing wakes it at rest");
        // With files on their way there is more to say.
        desk.files = vec![(1, "mac".into(), true)];
        assert_eq!(desk.after(60), None);
        desk.lost.1 += 1;
        let more = "\nMac is not here any more\nFiles were on their way.";
        assert_eq!(desk.is(0, false), says(&format!("{home}{more}")));
        assert_eq!(desk.is(0, true), says("Mac is connected|"));
        desk.files.clear();
        // It was only a gap: what comes an hour later is news.
        desk.lost.1 += 1;
        assert_eq!(desk.after(3600), says(home));
        assert_eq!(desk.after(3600), None);
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.after(15), says("Mac is not here any more|"));
        // Of a device that is not a computer, or not paired.
        desk.lost = ("phone".into(), 99);
        assert_eq!(desk.after(60), None);
    }

    #[test]
    fn files_that_break_off_are_told_at_once() {
        let gone = "Mac is not here any more|Files were on their way.";
        // They may break off a moment before, or go on for a moment.
        for goes_on in [false, true] {
            let mut desk = Desk::new(&[("Mac", true)]);
            desk.files = vec![(1, "mac".into(), false), (2, "mac".into(), true)];
            assert_eq!(desk.after(0), None);
            desk.files[1].2 = goes_on;
            assert_eq!(desk.after(1), None);
            assert_eq!(desk.is(0, false), says(gone));
            assert_eq!(desk.after(60), None, "once");
            assert_eq!(desk.is(0, true), says("Mac is connected|"));
        }
        // Those that arrived, those of long ago, and those of others.
        for (then, wait) in [
            (vec![], 1),
            (vec![(2, "mac", false)], 60),
            (vec![(2, "pi", true)], 1),
        ] {
            let mut desk = Desk::new(&[("Mac", true)]);
            desk.files = vec![(2, "mac".into(), true)];
            assert_eq!(desk.after(0), None);
            let own = |(id, of, goes_on): (u64, &str, bool)| (id, of.to_owned(), goes_on);
            desk.files = then.into_iter().map(own).collect();
            assert_eq!(desk.after(wait), None);
            assert_eq!(desk.is(0, false), None);
            assert_eq!(desk.after(15), says("Mac is not here any more|"));
        }
    }
}
