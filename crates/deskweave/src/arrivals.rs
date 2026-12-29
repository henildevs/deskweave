// SPDX-License-Identifier: GPL-3.0-only

//! Which computer went and which is back: when that is worth a pop-up, and what it says. The rules are in
//! `docs/plan/18c-comes-and-goes.md`.

#[cfg(target_os = "linux")]
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// So long a computer must be away before anybody hears of it: a short gap of the network says nothing.
pub const AWAY: Duration = Duration::from_secs(15);

/// It goes on when this is turned off and on again: the icon remembers the last one.
static LAST: AtomicU64 = AtomicU64::new(0);

/// Names of computers that go and come are only in the title: some desktops read markup in the body.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct News {
    /// The next ones have a higher one.
    pub number: u64,
    /// Empty if it is not true any more.
    pub title: String,
    pub body: String,
    /// It is about files, and these are here. `None`: it is about a computer.
    #[cfg(target_os = "linux")]
    pub files: Option<Vec<PathBuf>>,
    /// Something is missing: the next one does not take its place, unless it is about the same job.
    #[cfg(target_os = "linux")]
    pub stays: bool,
    /// It is about a job that waits for its computer. True only as long as it does.
    #[cfg(target_os = "linux")]
    pub waits: bool,
    /// The first job that it tells of. 0: it is about a computer. Only the last job of a device can go on, so if it tells of
    /// several, it is never the one that does.
    #[cfg(target_os = "linux")]
    pub job: u64,
    /// It has a button that opens the app.
    #[cfg(target_os = "linux")]
    pub opens: bool,
    /// Whose files.
    #[cfg(target_os = "linux")]
    pub device: String,
}

impl News {
    /// `told`: the number of the last one that was shown.
    pub fn is_new(&self, told: u64) -> bool {
        self.number > told && !self.title.is_empty()
    }
}

/// A moment, in ms: numbers cost less code than [`Instant`]. 0 is never.
type Time = u64;
/// When we began to look. So all that is counted back from now is after 0.
const START: Time = 1 << 32;

/// What is known about one paired computer. It lives as long as the pair.
pub struct Known {
    is_here: bool,
    /// When that changed last.
    since: Time,
    /// It was here since we look.
    was_here: bool,
    /// What the user believes.
    seems_here: bool,
    /// It came back while the user believed that it was gone.
    is_return: bool,
    /// Its last return was a short one.
    was_brief: bool,
    /// When the last pop-up about it came.
    told: Time,
    /// When the last one said that the pointer came home from it.
    lost: Time,
}

impl Known {
    /// It comes or goes. A visit that is shorter than `stay` is a short one.
    fn changes(&mut self, is_here: bool, now: Time, stay: Time) {
        if !is_here {
            // Not if the pointer was there: then somebody used it. And who only lost the line for a moment did not come
            // back, but a long stay after it counts.
            self.was_brief = (self.is_return || self.was_brief)
                && now < self.since + stay
                && self.lost < self.since;
        }
        self.is_return = is_here && !self.seems_here;
        (self.is_here, self.since, self.was_here) = (is_here, now, true);
    }
}

/// A paired computer as it is now: its ID, its name, whether it is here, and what was known until now.
pub type Computer<'a> = (&'a str, &'a str, bool, &'a mut Option<Known>);

pub struct Arrivals {
    away: Time,
    start: Instant,
    /// How often the pointer came home because a connection broke.
    lost: u64,
    /// When the last pop-up came.
    last: Time,
    /// When to look again, if nothing changes before.
    next: Time,
    /// The last pop-up was about files.
    was_files: bool,
    pub news: News,
}

impl Arrivals {
    /// `lost`: as for [`Self::look`]. What was before is no news.
    pub fn new(away: Duration, lost: u64) -> Self {
        Self {
            away: away.as_millis() as Time,
            start: Instant::now(),
            lost,
            last: 0,
            next: 0,
            was_files: false,
            news: News::default(),
        }
    }

    pub fn now(&self) -> Time {
        START + self.start.elapsed().as_millis() as Time
    }

    pub fn next(&self) -> Option<Instant> {
        self.at(self.next)
    }

    /// `None`: never.
    pub fn at(&self, time: Time) -> Option<Instant> {
        let wait = time.checked_sub(START)?;
        Some(self.start + Duration::from_millis(wait))
    }

    /// `lost`: the device from which the pointer came home last because the connection broke, and how often that
    /// was. `files_first`: files from or to this device still go on, or nobody has said yet how they ended. That says why
    /// something is missing, so it comes before the device is said to be gone.
    pub fn look(
        &mut self,
        now: Time,
        computers: &mut dyn Iterator<Item = Computer>,
        lost: &(String, u64),
        files_first: &dyn Fn(&str) -> bool,
    ) {
        // Between two pop-ups about the same computer: one that comes and goes all the time does not fill the
        // screen. And so long each pop-up has the screen for itself.
        let (pause, reading) = (self.away * 4, self.away * 2 / 3);
        // A laptop with a closed lid wakes up for a moment again and again. After the first time, only a return that
        // lasts so long is told.
        let stay = self.away * 12;
        let is_lost = std::mem::replace(&mut self.lost, lost.1) != lost.1;
        let mut next = Time::MAX;
        let (mut names, mut several) = (String::new(), false);
        let (mut what, mut body) = (None, "");
        for (id, name, is_here, known) in computers {
            let known = known.get_or_insert(Known {
                is_here,
                since: now,
                was_here: is_here,
                seems_here: true,
                is_return: false,
                was_brief: false,
                told: 0,
                lost: 0,
            });
            let is_home = is_lost && lost.0 == id && now >= known.lost + pause;
            if is_home {
                known.lost = now;
            }
            if known.is_here != is_here {
                // Another pop-up can still be on the screen. Then this one is not true any more when its turn comes.
                if known.told == self.last {
                    self.news.title.clear();
                }
                known.changes(is_here, now, stay);
                // A moment before, the pop-up about the pointer said it.
                known.seems_here &= is_here || now >= known.lost + reading;
            }
            if is_home {
                body = "The connection was interrupted.";
                if is_here != known.seems_here {
                    next = next.min(now + pause);
                }
            } else if is_here == known.seems_here {
                continue;
            } else {
                let wait = match (is_here, known.was_brief) {
                    (false, _) => self.away,
                    (true, false) => 0,
                    (true, true) => stay,
                };
                let mut due = (known.since + wait).max(known.told + pause);
                due = due.max(self.last + reading);
                // The pointer goes first, and one pop-up tells of one kind.
                if is_lost || what.is_some_and(|what| what != is_here) {
                    due = due.max(now + reading);
                }
                if due > now {
                    next = next.min(due);
                    continue;
                }
                // They end by themselves. If not, it is said all the same.
                let end = known.since + pause;
                if !is_here && now < end && files_first(id) {
                    next = next.min(end);
                    continue;
                }
                known.seems_here = is_here;
                if !known.was_here {
                    continue;
                }
                what = Some(is_here);
            }
            known.told = now;
            several = !names.is_empty();
            let comma = if several { ", " } else { "" };
            names = [&names, comma, "\u{201c}", name, "\u{201d}"].concat();
        }
        if !names.is_empty() {
            let before = if what.is_none() {
                "Your pointer is back here from "
            } else {
                ""
            };
            let is = if several { " are" } else { " is" };
            let after = match what {
                None => [""; 2],
                Some(false) => [is, " not here any more"],
                Some(true) => [is, " connected"],
            };
            (self.last, self.was_files) = (now, false);
            next = next.max(now + reading);
            self.news = News {
                number: 1 + LAST.fetch_add(1, Relaxed),
                title: [before, &names, after[0], after[1]].concat(),
                body: body.to_owned(),
                #[cfg(target_os = "linux")]
                files: None,
                #[cfg(target_os = "linux")]
                stays: false,
                #[cfg(target_os = "linux")]
                waits: false,
                #[cfg(target_os = "linux")]
                job: 0,
                #[cfg(target_os = "linux")]
                opens: false,
                #[cfg(target_os = "linux")]
                device: String::new(),
            };
        }
        self.next = if next == Time::MAX { 0 } else { next };
    }
}

impl Arrivals {
    /// When the next one may come.
    pub fn free_at(&self) -> Time {
        self.last + self.away * 2 / 3
    }

    /// It comes now.
    pub fn say(&mut self, now: Time, news: News) {
        let number = 1 + LAST.fetch_add(1, Relaxed);
        (self.last, self.news) = (now, News { number, ..news });
        self.was_files = true;
    }
}

/// The files have their pop-ups in the same row: one for both, and time to read each.
#[cfg(feature = "files")]
impl Arrivals {
    /// The last one was about files, and now a computer has its turn: else who sends all the time keeps that away.
    pub fn is_next(&self, now: Time) -> bool {
        self.was_files && (START..=now).contains(&self.next)
    }

    /// The pointer has just come home from somewhere, which goes first.
    pub fn is_lost(&self, lost: &(String, u64)) -> bool {
        self.lost != lost.1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Some computers, and what they do.
    struct Desk {
        arrivals: Arrivals,
        now: Time,
        /// The name, whether it is here, and what is known.
        computers: Vec<(&'static str, bool, Option<Known>)>,
        lost: (String, u64),
        /// Whose files still go on.
        busy: Vec<&'static str>,
        number: u64,
    }

    impl Desk {
        fn new(computers: &[(&'static str, bool)]) -> Self {
            let computer = |c: &(&'static str, bool)| (c.0, c.1, None);
            let mut desk = Self {
                // The pointer came home from there before anybody looked.
                arrivals: Arrivals::new(AWAY, 7),
                now: START,
                computers: computers.iter().map(computer).collect(),
                lost: ("Mac".into(), 7),
                busy: Vec::new(),
                number: 0,
            };
            assert_eq!(desk.after(0), None, "no news at the start");
            desk
        }

        /// The news after so many seconds, if there are new ones.
        fn after(&mut self, seconds: u64) -> Option<String> {
            self.now += seconds * 1000;
            let (now, lost, busy) = (self.now, &self.lost, &self.busy);
            let files_first = |id: &str| busy.contains(&id);
            let computers = self.computers.iter_mut();
            let mut computers = computers.map(|c| (c.0, c.0, c.1, &mut c.2));
            (self.arrivals).look(now, &mut computers, lost, &files_first);
            let news = &self.arrivals.news;
            let is_new = std::mem::replace(&mut self.number, news.number) != news.number;
            is_new.then(|| format!("{}|{}", news.title, news.body))
        }

        fn is(&mut self, computer: usize, is_here: bool) -> Option<String> {
            self.computers[computer].1 = is_here;
            self.after(0)
        }

        /// The seconds until it wants to look again.
        fn next(&self) -> Option<u64> {
            (self.arrivals.next > 0).then(|| (self.arrivals.next - self.now) / 1000)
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
    fn a_laptop_that_wakes_up_for_a_moment_all_night_is_told_only_the_first_time() {
        let mut desk = Desk::new(&[("Mac", true)]);
        assert_eq!(desk.after(3600), None);
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.after(15), says(GONE));
        // Its lid is closed. The first time nobody can know that it does not stay.
        assert_eq!(desk.after(900), None);
        assert_eq!(desk.is(0, true), says(BACK));
        assert_eq!(desk.after(45), None);
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.after(15), says(GONE));
        for _ in 0..30 {
            assert_eq!(desk.after(900), None);
            assert_eq!(desk.is(0, true), None);
            assert_eq!(desk.next(), Some(180));
            assert_eq!(desk.after(179), None);
            assert_eq!(desk.is(0, false), None);
            assert_eq!(desk.next(), None, "nobody heard that it was back");
        }
        // Somebody opens it.
        assert_eq!(desk.is(0, true), None);
        assert_eq!(desk.after(180), says(BACK));
        assert_eq!(desk.after(3600), None);
        // From then on it is told at once again.
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.after(15), says(GONE));
        assert_eq!(desk.after(60), None);
        assert_eq!(desk.is(0, true), says(BACK));
    }

    #[test]
    fn a_long_stay_counts_also_after_a_short_visit_and_a_gap() {
        let mut desk = Desk::new(&[("Mac", true)]);
        assert_eq!(desk.after(3600), None);
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.after(15), says(GONE));
        assert_eq!(desk.after(900), None);
        assert_eq!(desk.is(0, true), says(BACK));
        assert_eq!(desk.after(4), None);
        // The Wi-Fi of a computer that has just woken up.
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.after(5), None);
        assert_eq!(desk.is(0, true), None);
        assert_eq!(desk.after(3 * 3600), None);
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.after(15), says(GONE));
        assert_eq!(desk.after(3600), None);
        assert_eq!(desk.is(0, true), says(BACK));
    }

    #[test]
    fn a_gap_does_not_make_a_short_visit_a_long_one() {
        let mut desk = Desk::new(&[("Mac", true)]);
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.after(15), says(GONE));
        assert_eq!(desk.after(900), None);
        assert_eq!(desk.is(0, true), says(BACK));
        assert_eq!(desk.after(4), None);
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.after(5), None);
        assert_eq!(desk.is(0, true), None);
        assert_eq!(desk.after(80), None);
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.after(15), says(GONE));
        assert_eq!(desk.after(900), None);
        assert_eq!(desk.is(0, true), None, "it can be gone again in a moment");
        // The pointer comes home from there, and the connection holds: it still has to be told.
        assert_eq!(desk.after(100), None);
        desk.lost.1 += 1;
        assert_eq!(desk.after(0), says(HOME));
        assert_eq!(desk.next(), Some(60));
        assert_eq!(desk.after(80), says(BACK));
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
        desk.computers.push(("Tower", true, None));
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
        // Ten minutes, every second another state.
        let mut told = Vec::new();
        for second in 1..=600 {
            desk.lost.1 += 1;
            desk.computers[0].1 = second % 2 == 1;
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
        assert_eq!(desk.next(), Some(10), "not before it was read");
        assert_eq!(desk.after(9), None);
        let others = "“Tower”, “Deck”, “Pi” are not here any more|";
        assert_eq!(desk.after(1), says(others));
        desk.after(60);
        assert_eq!(desk.is(3, true), says("“Pi” is connected|"));
        assert_eq!(desk.is(0, true), None);
        assert_eq!(desk.is(1, true), None);
        assert_eq!(desk.after(10), says("“Mac”, “Tower” are connected|"));
        assert_eq!(desk.after(60), None);
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.after(15), says(GONE));
        assert_eq!(desk.is(1, false), None);
        assert_eq!(desk.after(14), None);
        assert_eq!(desk.is(2, true), says("“Deck” is connected|"));
        assert_eq!(desk.after(10), says("“Tower” is not here any more|"));
    }

    #[test]
    fn one_pop_up_tells_of_one_kind() {
        let mut desk = Desk::new(&[("Mac", true), ("Tower", true)]);
        assert_eq!(desk.is(1, false), None);
        assert_eq!(desk.after(15), says("“Tower” is not here any more|"));
        assert_eq!(desk.after(60), None);
        assert_eq!(desk.is(0, false), None);
        desk.computers[1].1 = true;
        assert_eq!(desk.after(15), says(GONE));
        assert_eq!(desk.after(10), says("“Tower” is connected|"));
    }

    #[test]
    fn a_pop_up_that_was_not_shown_yet_is_taken_back_when_it_is_not_true_any_more() {
        let mut desk = Desk::new(&[("Mac", true), ("Tower", true)]);
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.after(15), says(GONE));
        assert!(desk.arrivals.news.is_new(0));
        assert!(!desk.arrivals.news.is_new(desk.number));
        assert_eq!(desk.is(1, false), None);
        assert!(desk.arrivals.news.is_new(0), "that is another one");
        assert_eq!(desk.is(0, true), None);
        assert!(!desk.arrivals.news.is_new(0));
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
        // It counts as one about the computer: that it is back again waits for a minute.
        assert_eq!(desk.is(0, true), None);
        assert_eq!(desk.after(60), says(BACK));
        desk.lost.1 += 1;
        assert_eq!(desk.after(60), says(HOME));
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.after(20), None);
        assert_eq!(desk.is(0, true), None);
        assert_eq!(desk.after(39), None);
        assert_eq!(desk.after(1), says(BACK));
        // Of a device that is not a computer, or not paired.
        desk.lost = ("Phone".into(), 99);
        assert_eq!(desk.after(60), None);
    }

    #[test]
    #[cfg(feature = "files")]
    fn who_sends_files_all_the_time_does_not_keep_away_who_went() {
        let mut desk = Desk::new(&[("Mac", true), ("Studio", true)]);
        let files = |desk: &mut Desk| {
            let is_free = desk.arrivals.free_at() <= desk.now;
            let says = is_free && !desk.arrivals.is_next(desk.now);
            if says {
                desk.arrivals.say(desk.now, News::default());
                desk.number = desk.arrivals.news.number;
            }
            says
        };
        assert!(files(&mut desk));
        assert_eq!(desk.is(0, false), None);
        let mut said = Vec::new();
        for second in 1..=40 {
            desk.now += 1000;
            if files(&mut desk) {
                said.push((second, "files".to_owned()));
            }
            said.extend(desk.after(0).map(|says| (second, says)));
        }
        let files = |second| (second, "files".to_owned());
        let gone = (20, GONE.to_owned());
        assert_eq!(said, [files(10), gone, files(30), files(40)]);
    }

    #[test]
    fn files_are_told_before_their_computer_has_gone() {
        let mut desk = Desk::new(&[("Mac", true), ("Studio", true)]);
        desk.busy = vec!["Mac"];
        assert_eq!((desk.is(0, false), desk.is(1, false)), (None, None));
        assert_eq!(
            desk.after(15).as_deref(),
            Some("\u{201c}Studio\u{201d} is not here any more|")
        );
        assert_eq!(desk.after(20), None);
        desk.busy.clear();
        assert_eq!(desk.after(0), says(GONE));
        // Whoever comes back is told at once, and no file holds that up for ever.
        assert_eq!(desk.after(90), None);
        desk.busy = vec!["Mac"];
        assert_eq!(desk.is(0, true), says(BACK));
        assert_eq!(desk.after(90), None);
        assert_eq!(desk.is(0, false), None);
        assert_eq!(desk.after(15), None);
        assert_eq!(desk.next(), Some(45));
        assert_eq!(desk.after(45), says(GONE));
    }
}
