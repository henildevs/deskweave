// SPDX-License-Identifier: GPL-3.0-only

//! Which picture is lost on its way through PipeWire. The desktop draws into its buffers one after the other, in a ring. If the next
//! one is not free, that picture is lost, nobody is told, and the one after it goes into the next buffer.
//!
//! Not free is a buffer that is still here. With PipeWire 1.0 so is one that was given back until PipeWire has taken it: it takes
//! one each time that a picture comes, so after two at once the last one waits for two pictures. Newer ones take all at once.
//! Which of both it is shows only in what comes, and once in a while also that is wrong, so all of it counts.

use std::collections::VecDeque;

/// Both ways it takes no more than this to believe something else.
const ENOUGH: i8 = 8;

/// What becomes of the next picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Next {
    Comes,
    /// If it follows before whoever looks has taken the last one. After that its buffer is given back.
    LostNow,
    /// Whenever it follows.
    Lost,
}

#[derive(Default)]
pub struct Ring {
    all: Vec<u64>,
    here: Vec<u64>,
    /// Given back, but not taken yet.
    back: VecDeque<u64>,
    /// How often one came that should still have been in the way, less how often one was lost for that. Above 0 all are taken at
    /// once.
    takes_all: i8,
    /// The desktop draws into this one.
    next: Option<u64>,
    /// It is not here, but was not taken yet when the last one came.
    is_next_back: bool,
}

impl Ring {
    pub fn add(&mut self, number: u64) {
        self.all.push(number);
    }

    pub fn remove(&mut self, number: u64) {
        if self.next == Some(number) {
            self.next = None;
        }
        self.all.retain(|one| *one != number);
        self.here.retain(|one| *one != number);
        self.back.retain(|one| *one != number);
    }

    /// Whether one before it was lost.
    pub fn came(&mut self, number: u64) -> bool {
        let is_lost = self.next.is_some_and(|next| next != number);
        if is_lost && self.is_next_back {
            self.takes_all = (self.takes_all - 1).max(-ENOUGH);
        }
        if let Some(at) = self.back.iter().position(|one| *one == number) {
            self.takes_all = (self.takes_all + 1).min(ENOUGH);
            self.back.drain(..at);
        }
        self.back.pop_front();
        self.here.push(number);
        self.next = self.after(number);
        self.is_next_back = self.next.is_some_and(|next| self.back.contains(&next));
        is_lost
    }

    /// Whether it was here. Otherwise the size has changed, and with it all of them.
    pub fn give_back(&mut self, number: u64) -> bool {
        let at = self.here.iter().position(|one| *one == number);
        if let Some(at) = at {
            self.back.push_back(self.here.remove(at));
        }
        at.is_some()
    }

    /// Ask when one has come, before anything is given back: another one may be on its way already.
    pub fn next(&self) -> Next {
        let is_here = self.next.is_some_and(|next| self.here.contains(&next));
        match (is_here || self.is_next_back, self.takes_all > 0) {
            (true, false) => Next::Lost,
            (true, true) if is_here => Next::LostNow,
            _ => Next::Comes,
        }
    }

    fn after(&self, number: u64) -> Option<u64> {
        let at = self.all.iter().position(|one| *one == number)?;
        Some(self.all[(at + 1) % self.all.len()])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ring(count: u64) -> Ring {
        let mut ring = Ring::default();
        (1..=count).for_each(|number| ring.add(number));
        ring
    }

    /// What came, and what was given back after that. Gives whether one was lost before it, and what becomes of the next one.
    fn seen(ring: &mut Ring, came: u64, back: &[u64]) -> (bool, Next) {
        let is_lost = ring.came(came);
        let next = ring.next();
        for number in back {
            assert!(ring.give_back(*number), "{number} is not here");
        }
        (is_lost, next)
    }

    #[test]
    fn with_one_always_here_nothing_is_lost() {
        for count in 3..9 {
            let mut ring = ring(count);
            for turn in 0..99 {
                let back = [(turn + count - 1) % count + 1];
                let back = if turn > 0 { &back[..] } else { &[] };
                let came = turn % count + 1;
                assert_eq!(seen(&mut ring, came, back), (false, Next::Comes), "{count}");
            }
        }
    }

    /// This was seen with PipeWire 1.0, and the picture for the third buffer did not come.
    #[test]
    fn who_gives_back_more_than_one_at_once_loses_one_later() {
        let mut ring = ring(5);
        let all: [(u64, &[u64]); 5] = [(1, &[]), (2, &[1]), (3, &[2]), (4, &[]), (5, &[4])];
        for (came, back) in all {
            assert_eq!(seen(&mut ring, came, back), (false, Next::Comes));
        }
        // Nobody looks.
        assert!(ring.give_back(5) && ring.give_back(3));
        assert_eq!(seen(&mut ring, 1, &[]), (false, Next::Comes));
        assert_eq!(seen(&mut ring, 2, &[1]), (false, Next::Lost));
        assert_eq!(seen(&mut ring, 4, &[2]), (true, Next::Comes));
    }

    /// Two that were given back were not taken yet, and the second one is the next. This was seen with PipeWire 1.0, too.
    fn waiting(takes_all: i8) -> Ring {
        Ring {
            here: vec![5],
            back: [4, 1].into(),
            takes_all,
            next: Some(1),
            is_next_back: true,
            ..ring(5)
        }
    }

    #[test]
    fn one_that_is_lost_takes_none_back() {
        let mut ring = waiting(0);
        assert_eq!(seen(&mut ring, 2, &[2, 5]), (true, Next::Comes));
        assert_eq!(seen(&mut ring, 3, &[]), (false, Next::Comes));
        assert_eq!(seen(&mut ring, 4, &[3]), (false, Next::Lost));
    }

    /// Seen with KDE: who looks was slow, and each time the next buffer was still here when a picture came.
    #[test]
    fn who_gives_back_too_late_is_told_when_the_picture_comes() {
        let mut ring = Ring {
            takes_all: 1,
            ..ring(3)
        };
        assert_eq!(seen(&mut ring, 1, &[]), (false, Next::Comes));
        assert_eq!(seen(&mut ring, 2, &[]), (false, Next::Comes));
        assert_eq!(seen(&mut ring, 3, &[2, 1]), (false, Next::LostNow));
        assert_eq!(seen(&mut ring, 2, &[3]), (true, Next::LostNow));
        assert_eq!(seen(&mut ring, 1, &[2]), (true, Next::LostNow));
        assert!(!ring.give_back(2), "it is not here any more");
    }

    #[test]
    fn one_that_comes_too_early_says_that_those_before_it_were_taken() {
        let mut ring = Ring {
            back: [4, 1, 3].into(),
            ..waiting(0)
        };
        ring.came(1);
        assert_eq!(ring.back, [3]);
    }

    #[test]
    fn after_another_size_nothing_is_left_of_the_old_ones() {
        let mut ring = waiting(0);
        (1..=5).for_each(|number| ring.remove(number));
        assert_eq!((&ring.here[..], ring.back.len()), (&[][..], 0));
        (6..9).for_each(|number| ring.add(number));
        assert_eq!(seen(&mut ring, 7, &[]), (false, Next::Comes));
    }

    #[test]
    fn it_learns_from_what_comes_how_they_are_taken() {
        let mut ring = waiting(0);
        assert_eq!(ring.next(), Next::Lost);
        assert_eq!(seen(&mut ring, 1, &[]), (false, Next::Comes), "it was free");
        assert_eq!(waiting(ring.takes_all).next(), Next::Comes);
        // One that is lost for it says the opposite.
        let mut ring = waiting(ring.takes_all);
        assert_eq!(seen(&mut ring, 2, &[]), (true, Next::Comes));
        assert_eq!(waiting(ring.takes_all).next(), Next::Lost);
        // More than enough counts no more.
        for (known, came) in [(-ENOUGH, 2), (ENOUGH, 1)] {
            let mut ring = waiting(known);
            ring.came(came);
            assert_eq!(ring.takes_all, known);
        }
        // Whoever has seen it often does not believe a single one.
        let mut ring = waiting(-3);
        ring.came(1);
        assert_eq!(waiting(ring.takes_all).next(), Next::Lost);
    }
}
