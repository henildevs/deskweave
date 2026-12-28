// SPDX-License-Identifier: GPL-3.0-only

//! Which picture is lost on its way through PipeWire. The desktop draws into its buffers one after the other, in a ring. If the next
//! one is not free, that picture is lost, nobody is told, and the one after it goes into the next buffer.
//!
//! Not free is a buffer that is still here. With PipeWire 1.0 so is one that was given back until PipeWire has taken it: it takes
//! one each time that a picture comes, so after two at once the last one waits for two pictures. Newer ones take all at once.

use std::collections::VecDeque;

#[derive(Default)]
pub struct Ring {
    all: Vec<u64>,
    here: Vec<u64>,
    /// Given back, but not taken yet.
    back: VecDeque<u64>,
    /// It has been seen that one that was given back is free at once.
    takes_all: bool,
    /// The desktop draws into this one.
    next: Option<u64>,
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
        let mut is_lost = false;
        while let Some(next) = self.next.filter(|next| *next != number) {
            is_lost = true;
            // It was drawn, and thrown away on our side. That counts as one that came.
            if self.back.contains(&next) {
                self.back.pop_front();
            }
            self.next = self.after(next);
        }
        if self.back.contains(&number) {
            self.takes_all = true;
            self.back.clear();
        }
        self.back.pop_front();
        self.here.push(number);
        self.next = self.after(number);
        is_lost
    }

    /// Whether it was here. Otherwise the size has changed, and with it all of them.
    pub fn give_back(&mut self, number: u64) -> bool {
        let at = self.here.iter().position(|one| *one == number);
        if let Some(at) = at {
            let number = self.here.remove(at);
            if !self.takes_all {
                self.back.push_back(number);
            }
        }
        at.is_some()
    }

    /// If not, the next picture is lost, however long that takes.
    pub fn is_next_free(&self) -> bool {
        let next = self.next.as_ref();
        next.is_none_or(|next| !self.here.contains(next) && !self.back.contains(next))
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

    #[test]
    fn with_one_always_here_nothing_is_lost() {
        for count in 3..9 {
            let mut ring = ring(count);
            for turn in 0..99 {
                assert!(!ring.came(turn % count + 1), "{count} {turn}");
                if turn > 0 {
                    assert!(ring.give_back((turn - 1) % count + 1));
                }
                assert!(ring.is_next_free(), "{count} {turn}");
            }
        }
    }

    /// This order was seen, and the picture for the third buffer did not come.
    #[test]
    fn who_gives_back_more_than_one_at_once_loses_one_later() {
        let mut ring = ring(5);
        for (came, back) in [(1, 0), (2, 1), (3, 2), (4, 0), (5, 4)] {
            assert!(!ring.came(came));
            ring.give_back(back);
        }
        // Nobody looks.
        ring.give_back(5);
        ring.give_back(3);
        assert!(!ring.came(1));
        assert!(ring.is_next_free());
        assert!(!ring.came(2));
        assert!(!ring.is_next_free());
        ring.give_back(1);
        assert!(!ring.is_next_free(), "however long it takes");
        assert!(ring.came(4));
        assert_eq!(
            ring.back, [0; 0],
            "the third was thrown away, but it was taken"
        );
        ring.give_back(2);
        assert!(ring.is_next_free());
        assert!(!ring.came(5));
    }

    #[test]
    fn a_buffer_that_is_here_for_long_is_in_the_way() {
        let mut ring = ring(3);
        assert!(!ring.came(1));
        assert!(!ring.came(2));
        ring.give_back(2);
        assert!(ring.is_next_free());
        ring.came(3);
        assert!(!ring.is_next_free());
        ring.give_back(1);
        assert!(!ring.is_next_free(), "it was not taken yet");
        assert!(!ring.give_back(1), "it is not here any more");
    }

    #[test]
    fn it_learns_from_what_comes() {
        let mut ring = ring(3);
        for number in 1..=3 {
            ring.came(number);
        }
        for number in 1..=3 {
            ring.give_back(number);
        }
        assert!(!ring.is_next_free());
        assert!(!ring.came(1), "but it was");
        assert!(ring.is_next_free());
        assert!(!ring.came(2));
        ring.give_back(2);
        ring.give_back(1);
        ring.came(3);
        assert!(ring.is_next_free(), "all are taken at once here");
        // Another size.
        (1..=3).for_each(|number| ring.remove(number));
        (4..7).for_each(|number| ring.add(number));
        assert!(!ring.came(4));
    }
}
