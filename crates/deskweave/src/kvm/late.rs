// SPDX-License-Identifier: GPL-3.0-only

//! What waits while the desktop stands still and reads nothing.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use super::receiver::InjectOp;

/// More than this, or longer, waits only for a desktop that hangs. Who sees that stops typing, and what
/// was typed before could go to another program when the desktop wakes up.
const MOST: usize = 1000;
pub const LONGEST: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });

#[derive(Default)]
pub struct Late {
    queue: VecDeque<(Instant, InjectOp)>,
    /// To let go of what the desktop holds: each key and button that was pressed there.
    held: Vec<InjectOp>,
    /// It took too long. Only `held` goes out from now on, until the desktop has read that.
    gave_up: bool,
    is_news: bool,
}

/// Adds `op` to one of the same kind.
fn add(to: &mut InjectOp, op: InjectOp) -> bool {
    match (to, op) {
        (InjectOp::Move { dx, dy }, InjectOp::Move { dx: x, dy: y }) => {
            (*dx, *dy) = (*dx + x, *dy + y);
        }
        (InjectOp::Scroll { axis, v120 }, InjectOp::Scroll { axis: a, v120: v }) if *axis == a => {
            *v120 = v120.saturating_add(v);
        }
        (InjectOp::ScrollSmooth { axis, value }, InjectOp::ScrollSmooth { axis: a, value: v })
            if *axis == a =>
        {
            *value += v
        }
        _ => return false,
    }
    true
}

fn is_scroll(op: InjectOp) -> bool {
    matches!(op, InjectOp::Scroll { .. } | InjectOp::ScrollSmooth { .. })
}

impl Late {
    pub fn push(&mut self, op: InjectOp, now: Instant) {
        // The desktop repeats a held key itself, and does not say whether Caps Lock is on.
        let does_nothing = matches!(op, InjectOp::KeyRepeat { .. } | InjectOp::CapsLock { .. });
        if self.gave_up || does_nothing {
            return;
        }
        // Two fingers scroll along both axes in turn, so not only the last one is looked at.
        let scrolls = self.queue.iter().rev().take_while(|(_, op)| is_scroll(*op));
        let near = if is_scroll(op) { scrolls.count() } else { 1 };
        let mut near = self.queue.iter_mut().rev().take(near);
        if near.any(|(_, before)| add(before, op)) {
            return;
        }
        self.queue.push_back((now, op));
        if self.queue.len() > MOST {
            self.give_up();
        }
    }

    pub fn pop(&mut self) -> Option<InjectOp> {
        self.queue.pop_front().map(|(_, op)| op)
    }

    /// Nothing waits any more. Who gave up only begins again after the session has ended.
    pub fn is_done(&mut self) {
        self.gave_up &= self.is_news;
    }

    /// When it has taken too long.
    pub fn limit(&self) -> Option<Instant> {
        let oldest = self.queue.front().filter(|_| !self.gave_up);
        oldest.map(|(at, _)| *at + LONGEST)
    }

    /// Nobody is to type into a desktop that stands still. When it goes on, it holds nothing.
    pub fn give_up(&mut self) {
        let now = Instant::now();
        self.queue = self.held.iter().map(|op| (now, *op)).collect();
        (self.gave_up, self.is_news) = (true, true);
    }

    pub fn gave_up(&self) -> bool {
        self.gave_up
    }

    /// Once each time that it gave up.
    pub fn take_news(&mut self) -> bool {
        std::mem::take(&mut self.is_news)
    }

    /// The desktop gets this now.
    pub fn sent(&mut self, op: InjectOp) {
        let held = match op {
            InjectOp::Key { code, .. } => InjectOp::Key {
                code,
                pressed: false,
            },
            InjectOp::Button { code, .. } => InjectOp::Button {
                code,
                pressed: false,
            },
            _ => return,
        };
        self.held.retain(|h| *h != held);
        if !op.lets_go() {
            self.held.push(held);
        }
    }

    /// Whether this would let go of something that the desktop does not hold.
    pub fn is_idle(&self, op: InjectOp) -> bool {
        op.lets_go() && !self.held.contains(&op)
    }

    /// The desktop has let go by itself: of the keys, or of the buttons.
    pub fn let_go(&mut self, keys: bool, buttons: bool) {
        self.held.retain(|op| match op {
            InjectOp::Key { .. } => !keys,
            _ => !buttons,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::lane::ScrollAxis::{self, Horizontal, Vertical};
    use super::*;

    fn key(code: u16, pressed: bool) -> InjectOp {
        InjectOp::Key { code, pressed }
    }

    fn step(axis: ScrollAxis, v120: i32) -> InjectOp {
        InjectOp::Scroll { axis, v120 }
    }

    fn moved(dx: f64) -> InjectOp {
        InjectOp::Move { dx, dy: 1.0 }
    }

    fn late(ops: &[InjectOp]) -> Late {
        let mut late = Late::default();
        for op in ops {
            late.push(*op, Instant::now());
        }
        late
    }

    fn all(mut late: Late) -> Vec<InjectOp> {
        std::iter::from_fn(|| late.pop()).collect()
    }

    #[test]
    fn motion_and_wheels_are_added_up_and_nothing_overtakes_a_key() {
        let smooth = |value| InjectOp::ScrollSmooth {
            axis: Vertical,
            value,
        };
        let late = late(&[
            moved(2.0),
            moved(3.0),
            key(30, true),
            moved(4.0),
            step(Vertical, 120),
            step(Horizontal, 30),
            smooth(1.5),
            step(Vertical, 60),
            smooth(1.0),
            InjectOp::KeyRepeat { code: 30 },
            InjectOp::CapsLock { on: true },
            key(30, false),
            step(Vertical, -120),
            moved(5.0),
            step(Vertical, 7),
        ]);
        let want = [
            InjectOp::Move { dx: 5.0, dy: 2.0 },
            key(30, true),
            moved(4.0),
            step(Vertical, 180),
            step(Horizontal, 30),
            smooth(2.5),
            key(30, false),
            step(Vertical, -120),
            moved(5.0),
            step(Vertical, 7),
        ];
        assert_eq!(all(late), want);
    }

    #[test]
    fn too_many_keys_are_given_up_and_only_what_is_held_is_let_go() {
        let mut late = Late::default();
        // The desktop got these before it stood still.
        for op in [key(42, true), key(30, true), key(30, false)] {
            late.sent(op);
        }
        for i in 0..MOST {
            late.push(key(31, i % 2 == 0), Instant::now());
        }
        assert!(!late.gave_up());
        assert!(!late.take_news());
        late.push(key(31, true), Instant::now());
        assert!(late.gave_up());
        late.is_done();
        assert!(late.gave_up(), "nobody has heard of it");
        assert!(late.take_news() && !late.take_news());
        assert_eq!(late.limit(), None);
        // The session ends.
        late.push(key(31, false), Instant::now());
        late.push(key(42, false), Instant::now());
        assert_eq!(late.pop(), Some(key(42, false)));
        assert_eq!(late.pop(), None);
        late.is_done();
        late.push(key(30, true), Instant::now());
        assert_eq!(all(late), [key(30, true)]);
    }

    #[test]
    fn the_oldest_counts_also_if_more_was_added_to_it() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut late = Late::default();
        assert_eq!(late.limit(), None);
        late.push(step(Vertical, 1), at(1));
        for s in 2..5 {
            late.push(step(Vertical, 1), at(s));
        }
        assert_eq!(late.limit(), Some(at(1) + LONGEST));
        late.pop();
        assert_eq!(late.limit(), None);
    }

    #[test]
    fn only_what_the_desktop_holds_is_let_go() {
        let left = |pressed| InjectOp::Button { code: 272, pressed };
        let mut late = Late::default();
        for op in [key(42, true), key(42, true), left(true)] {
            late.sent(op);
        }
        assert!(!late.is_idle(key(42, false)) && !late.is_idle(key(42, true)));
        late.sent(key(42, false));
        assert!(late.is_idle(key(42, false)));
        late.let_go(true, false);
        assert!(!late.is_idle(left(false)));
        late.let_go(false, true);
        assert!(late.is_idle(left(false)));
    }
}
