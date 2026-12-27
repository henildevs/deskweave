// SPDX-License-Identifier: GPL-3.0-only

//! Two devices that find each other call each other, and one of them can call twice. Only one of these calls may become the
//! link, the same on both sides: a new link ends the one before, so two of them in another order on each side end both.
//!
//! Of two calls one is weaker (`gives_way`), and its caller decides, once the other side has taken it: if the stronger one
//! has come to him by then, he ends his own. The caller of the stronger one waits for that if he has taken the weaker one
//! ([`Calls::take`]). So it does not matter how long a call is on its way. A phone or an older Weave does not do that. There
//! the window of [`Calls::meets`] helps, if both calls take less than that.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use crate::limits::{Claim, MAX_TRACKED_KEYS, RATE_LIMIT_WINDOW};

/// A call between a device and us. Whoever makes a link of it keeps this until the link is there, or the call has ended.
pub struct Call {
    claim: Claim,
    is_ours: bool,
    /// It says in plain text whom it is for.
    pub names_it: bool,
    start: Instant,
    /// The other side has taken our call, so it becomes the link.
    is_taken: Cell<bool>,
}

impl Call {
    fn is_recent(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.start) < RATE_LIMIT_WINDOW
    }
}

/// The calls that go on, and those of ours in the last window that have not failed.
#[derive(Default)]
pub struct Calls(Vec<Rc<Call>>);

impl Calls {
    pub fn start(&mut self, claim: Claim, is_ours: bool, names_it: bool, now: Instant) -> Rc<Call> {
        self.0
            .retain(|call| goes_on(call) || (call.is_ours && call.is_recent(now)));
        let call = Rc::new(Call {
            claim,
            is_ours,
            names_it,
            start: now,
            is_taken: Cell::new(false),
        });
        // The limits before this let far fewer calls through. Whatever they do one day, this list stays small.
        if self.0.len() < MAX_TRACKED_KEYS {
            self.0.push(Rc::clone(&call));
        }
        call
    }

    pub fn failed(&mut self, call: &Rc<Call>) {
        self.0.retain(|other| !Rc::ptr_eq(other, call));
    }

    /// Whether there is a call of ours in this window to the device at this address, and whether to another one.
    pub fn ours(&self, claim: &Claim, now: Instant) -> (bool, bool) {
        self.any(claim, |call| call.is_recent(now))
    }

    /// Whether a call of theirs ends for one of ours to this address, and whether for one to another. Ours counts only for
    /// one window: a firewall may stop it, but not theirs.
    pub fn meets(&self, our_id: &str, claim: &Claim, names_it: bool, now: Instant) -> (bool, bool) {
        let theirs = (&*claim.0, names_it);
        let stays = |c: &Rc<Call>| c.is_taken.get() || gives_way((our_id, c.names_it), theirs);
        self.any(claim, |c| c.is_recent(now) && stays(c))
    }

    /// The other side has taken our call, and does not know yet who we are. Returns whether we go on, or `None` as long as
    /// that is not decided.
    pub fn take(&self, our_id: &str, call: &Rc<Call>) -> Option<bool> {
        let ours = (our_id, call.names_it);
        let others = self
            .0
            .iter()
            .filter(|c| goes_on(c) && c.claim == call.claim);
        let mut is_first = Some(true);
        for other in others {
            if other.is_ours {
                if other.is_taken.get() {
                    return Some(false);
                }
            } else if gives_way(ours, (&other.claim.0, other.names_it)) {
                is_first = None;
            } else {
                return Some(false);
            }
        }
        call.is_taken.set(is_first.is_some());
        is_first
    }

    fn any(&self, (id, ip): &Claim, counts: impl Fn(&Rc<Call>) -> bool) -> (bool, bool) {
        let ours = (self.0.iter()).filter(|c| c.is_ours && c.claim.0 == *id && counts(c));
        ours.fold((false, false), |(here, elsewhere), call| {
            let is_here = call.claim.1 == *ip;
            (here || is_here, elsewhere || !is_here)
        })
    }
}

fn goes_on(call: &Rc<Call>) -> bool {
    Rc::strong_count(call) > 1
}

/// Whether their call ends for ours. Each has the ID of its caller, and whether it says whom it is for. If only one says it,
/// that one stays: the caller of the other does not know that it is calling this device. Both sides must come to the same.
fn gives_way(ours: (&str, bool), theirs: (&str, bool)) -> bool {
    match (ours.1, theirs.1) {
        (true, false) => true,
        (false, true) => false,
        _ => ours.0 < theirs.0,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::net::Ipv4Addr;
    use std::time::Duration;

    use super::*;

    #[test]
    fn of_two_calls_at_once_exactly_one_stays() {
        for (one, two) in [(true, true), (true, false), (false, true), (false, false)] {
            let (a, b) = (("a", one), ("b", two));
            assert_ne!(gives_way(a, b), gives_way(b, a), "{a:?} {b:?}");
        }
    }

    /// How far a call is.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum At {
        Rest,
        Sent,
        /// Its caller does not know it yet.
        Refused,
        Come,
        /// By its caller, and the other side does not know it yet.
        GivenUp,
        /// It becomes the link, on each side at its own time.
        Taken,
        Over,
    }

    /// What a side has of a call.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    enum Has {
        Nothing,
        Call,
        Link,
        Ended,
    }

    /// The side that makes a call, and whether it names the other one.
    type Made = (usize, bool);
    type State = Vec<(At, [Has; 2])>;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Kind {
        New,
        /// Weave 0.2.3: only what it refuses ends. It names the other side always.
        Old,
        /// It takes every call.
        Phone,
    }

    const IDS: [&str; 2] = ["a", "b"];

    fn claim(side: usize) -> Claim {
        (IDS[side].to_owned(), Ipv4Addr::LOCALHOST.into())
    }

    struct Walk<'a> {
        made: &'a [Made],
        kinds: [Kind; 2],
        /// A call can take longer than one window.
        is_slow: bool,
        now: Instant,
    }

    impl Walk<'_> {
        /// What `side` knows, and what it holds of that. `recent` has a bit for each call of its window.
        fn known(&self, state: &State, side: usize, recent: usize) -> (Calls, Vec<Rc<Call>>) {
            let all = self.made.iter().zip(state).enumerate();
            let all = all.map(|(n, (&(caller, names_it), &(at, has)))| {
                let is_ours = caller == side;
                let was_made = is_ours && !matches!(at, At::Rest | At::Over);
                let is_recent = was_made && recent & (1 << n) != 0;
                let call = Rc::new(Call {
                    claim: claim(1 - side),
                    is_ours,
                    names_it,
                    start: self.now - RATE_LIMIT_WINDOW * u32::from(!is_recent),
                    is_taken: Cell::new(is_ours && at == At::Taken),
                });
                let held = (has[side] == Has::Call).then(|| Rc::clone(&call));
                ((held.is_some() || is_recent).then_some(call), held)
            });
            let (known, held): (Vec<_>, Vec<_>) = all.unzip();
            let known = known.into_iter().flatten().collect();
            (Calls(known), held.into_iter().flatten().collect())
        }

        /// Whether a call that comes is refused: all that can be.
        fn answers(&self, state: &State, (caller, names_it): Made) -> HashSet<bool> {
            let side = 1 - caller;
            let is_refused = |recent| {
                let (calls, _held) = self.known(state, side, recent);
                let from = claim(caller);
                match self.kinds[side] {
                    Kind::New => calls.meets(IDS[side], &from, names_it, self.now).0,
                    Kind::Old => calls.ours(&from, self.now).0 && (side < caller || !names_it),
                    Kind::Phone => false,
                }
            };
            let all = 1 << self.made.len();
            let recent = if self.is_slow { 0..all } else { all - 1..all };
            let mut answers: HashSet<_> = recent.map(is_refused).collect();
            // Of the calls from one device in one window all but the first are refused.
            let was_taken = |((from, _), (at, _)): (&Made, &(At, _))| {
                *from == caller && matches!(at, At::Come | At::GivenUp | At::Taken)
            };
            if self.kinds[side] != Kind::Phone && self.made.iter().zip(state).any(was_taken) {
                answers.insert(true);
                answers.retain(|is_refused| self.is_slow || *is_refused);
            }
            answers
        }

        /// All that can happen next.
        fn next(&self, state: &State) -> Vec<State> {
            let mut all = Vec::new();
            let mut then = |n: usize, at: At, has: [Has; 2]| {
                let mut new = state.clone();
                // A new link ends the one before.
                for side in [0, 1] {
                    if has[side] == Has::Link && state[n].1[side] != Has::Link {
                        let old = new.iter_mut().find(|(_, has)| has[side] == Has::Link);
                        old.into_iter().for_each(|(_, has)| has[side] = Has::Ended);
                    }
                }
                new[n] = (at, has);
                all.push(new);
            };
            for (n, &(caller, names_it)) in self.made.iter().enumerate() {
                let (at, has) = state[n];
                // What both sides have, if `side` gets `new`.
                let with = |side: usize, new| {
                    if side == 0 {
                        [new, has[1]]
                    } else {
                        [has[0], new]
                    }
                };
                let has_link = state.iter().any(|(_, has)| has[caller] == Has::Link);
                match at {
                    At::Rest if !has_link => then(n, At::Sent, with(caller, Has::Call)),
                    At::Rest | At::Over => {}
                    At::Sent => {
                        for is_refused in self.answers(state, (caller, names_it)) {
                            match is_refused {
                                true => then(n, At::Refused, has),
                                false => then(n, At::Come, with(1 - caller, Has::Call)),
                            }
                        }
                    }
                    At::Refused | At::GivenUp => then(n, At::Over, [Has::Ended; 2]),
                    At::Come => {
                        let (calls, _held) = self.known(state, caller, 0);
                        let mut calls_of_ours = calls.0.iter().filter(|c| c.is_ours);
                        let ours = calls_of_ours.find(|c| c.names_it == names_it);
                        let goes_on = match self.kinds[caller] {
                            Kind::New if has_link => Some(false),
                            Kind::New => {
                                let ours = ours.expect("it goes on");
                                let goes_on = calls.take(IDS[caller], ours);
                                // From here on `At::Taken` stands for it.
                                assert_eq!(ours.is_taken.get(), goes_on == Some(true));
                                goes_on
                            }
                            Kind::Old | Kind::Phone => Some(true),
                        };
                        match goes_on {
                            Some(true) => then(n, At::Taken, has),
                            Some(false) => then(n, At::GivenUp, with(caller, Has::Ended)),
                            None => {}
                        }
                    }
                    At::Taken => {
                        for side in [0, 1] {
                            if has[side] == Has::Call {
                                then(n, at, with(side, Has::Link));
                            }
                            if has[side] != Has::Ended && has[1 - side] == Has::Ended {
                                then(n, at, with(side, Has::Ended));
                            }
                        }
                    }
                }
            }
            all
        }

        /// Goes through every order, until one ends without exactly one link that both sides mean.
        fn check(&self) -> Result<(), Vec<State>> {
            let start: State = vec![(At::Rest, [Has::Nothing; 2]); self.made.len()];
            let mut seen = HashSet::from([start.clone()]);
            let mut open = vec![vec![start]];
            while let Some(way) = open.pop() {
                let last = way.last().expect("a state");
                let ended =
                    |(at, has): &(At, [Has; 2])| *at == At::Taken && has.contains(&Has::Ended);
                let all = self.next(last);
                let has_one = last.iter().any(|(_, has)| *has == [Has::Link; 2]);
                let is_new = self.kinds == [Kind::New; 2];
                if all.is_empty() && !has_one || is_new && last.iter().any(ended) {
                    return Err(way);
                }
                for state in all {
                    if seen.insert(state.clone()) {
                        open.push([&*way, &[state]].concat());
                    }
                }
            }
            Ok(())
        }
    }

    /// Up to four calls: each side makes one that names the other, and one that does not.
    #[test]
    fn in_every_order_both_sides_keep_the_same_call() {
        use Kind::{New, Old, Phone};
        let all = [(0, true), (0, false), (1, true), (1, false)];
        let pairs = [
            (New, New),
            (New, Old),
            (Old, New),
            (New, Phone),
            (Phone, New),
        ];
        for (which, (one, two)) in (1..16).flat_map(|which| pairs.map(|kinds| (which, kinds))) {
            let kinds = [one, two];
            let is_made =
                |n: &usize| which & (1 << n) != 0 && (all[*n].1 || kinds[all[*n].0] == New);
            let made: Vec<_> = (0..4).filter(is_made).map(|n| all[n]).collect();
            // The others decide by the clock, so there a call that takes longer than a window can cost the link.
            let ways = if kinds == [New, New] {
                &[false, true][..]
            } else {
                &[false]
            };
            for &is_slow in ways.iter().filter(|_| !made.is_empty()) {
                let now = Instant::now() + Duration::from_secs(9);
                let walk = Walk {
                    made: &made,
                    kinds,
                    is_slow,
                    now,
                };
                if let Err(way) = walk.check() {
                    let way: Vec<_> = way.iter().map(|state| format!("{state:?}")).collect();
                    panic!("{kinds:?}, slow: {is_slow}, {made:?}:\n{}", way.join("\n"));
                }
            }
        }
    }
}
