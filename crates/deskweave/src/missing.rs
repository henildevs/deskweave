//! Computers whose link broke and that did not come back. A break in the middle of the network can be over without
//! anybody noticing, and by then both sides have stopped calling. So each hears from us now and then. All of them share
//! one timer, and without them there is none.

use std::time::{Duration, Instant};

/// For the first [`HALF_HOUR`], then [`LATER`].
const SOON: Duration = Duration::from_secs(2 * 60);
const LATER: Duration = Duration::from_secs(10 * 60);
const HALF_HOUR: Duration = Duration::from_secs(30 * 60);
/// Who is due so soon after another one goes along with it.
const TOGETHER: Duration = Duration::from_secs(60);

struct Computer {
    device: String,
    since: Instant,
    /// `None` while its address is in none of our networks.
    next: Option<Instant>,
}

#[derive(Default)]
pub struct Missing(Vec<Computer>);

impl Missing {
    pub fn add(&mut self, device: String, now: Instant) {
        self.forget(&device);
        self.0.push(Computer {
            device,
            since: now,
            next: Some(now + SOON),
        });
    }

    pub fn forget(&mut self, device: &str) {
        self.0.retain(|computer| computer.device != device);
    }

    /// Until [`Missing::network_changed`].
    pub fn rest(&mut self, device: &str) {
        for computer in self.0.iter_mut().filter(|c| c.device == device) {
            computer.next = None;
        }
    }

    pub fn network_changed(&mut self, now: Instant) {
        for computer in &mut self.0 {
            computer.next.get_or_insert(now + SOON);
        }
    }

    pub fn next(&self) -> Option<Instant> {
        self.0.iter().filter_map(|computer| computer.next).min()
    }

    /// Each only once, also if this computer has slept for hours.
    pub fn take_due(&mut self, now: Instant) -> Vec<String> {
        let is_due = |c: &&mut Computer| c.next.is_some_and(|next| next <= now + TOGETHER);
        let take = |computer: &mut Computer| {
            let is_new = now.duration_since(computer.since) < HALF_HOUR;
            computer.next = Some(now + if is_new { SOON } else { LATER });
            computer.device.clone()
        };
        self.0.iter_mut().filter(is_due).map(take).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The minutes at which somebody is due, and who.
    fn run(missing: &mut Missing, start: Instant, minutes: u64) -> Vec<(u64, String)> {
        let mut all = Vec::new();
        while let Some(next) = missing.next() {
            let minute = next.duration_since(start).as_secs() / 60;
            if minute > minutes {
                break;
            }
            all.push((minute, missing.take_due(next).concat()));
        }
        all
    }

    #[test]
    fn it_is_every_two_minutes_and_after_half_an_hour_every_ten() {
        let (mut missing, start) = (Missing::default(), Instant::now());
        assert_eq!(missing.next(), None, "no timer");
        missing.add("a".to_owned(), start);
        let times: Vec<_> = run(&mut missing, start, 60).iter().map(|t| t.0).collect();
        let soon = (2..=30).step_by(2);
        assert_eq!(times, soon.chain([40, 50, 60]).collect::<Vec<_>>());
        missing.forget("a");
        assert_eq!(missing.next(), None);
    }

    #[test]
    fn two_that_are_missing_share_the_timer() {
        let (mut missing, start) = (Missing::default(), Instant::now());
        missing.add("a".to_owned(), start);
        missing.add("b".to_owned(), start + Duration::from_secs(50));
        let due = run(&mut missing, start, 6);
        let both = |minute| (minute, "ab".to_owned());
        assert_eq!(due, [both(2), both(4), both(6)]);
    }

    #[test]
    fn a_sleep_of_hours_is_one_call() {
        let (mut missing, start) = (Missing::default(), Instant::now());
        missing.add("a".to_owned(), start);
        let morning = start + Duration::from_secs(8 * 3600);
        assert_eq!(missing.take_due(morning), ["a"]);
        assert_eq!(missing.next(), Some(morning + LATER));
    }

    #[test]
    fn nobody_is_due_while_the_address_is_in_another_network() {
        let (mut missing, start) = (Missing::default(), Instant::now());
        missing.add("a".to_owned(), start);
        missing.rest("a");
        assert_eq!(missing.next(), None);
        missing.network_changed(start);
        assert_eq!(missing.next(), Some(start + SOON));
    }
}
