// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: mac-helper/Sources/macshare-helper/Capture.swift

//! The rules at the edge that leads to another computer, and while the mouse and the keyboard belong to that one: what
//! goes there, what the programs here get nevertheless, what is held back afterwards, and when all of it comes home
//! because the daemon is silent. No system is known here. The part of each system says what somebody did and what the
//! time is: on a Mac `mac_core.rs`, on Windows `windows_core.rs`.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use super::capture::Captured;
use super::crossing::{Held, at_outer_edge, in_top_corner, outward};
use super::lane::EventKind;
use super::receiver::{Edge, ScreenRect};

/// Taking something out of the queue is the daemon's sign of life. If something waits there for longer
/// than this, or if so much waits, the daemon does not work any more.
const SILENT: Duration = Duration::from_millis(1500);
pub const QUEUE_MAX: usize = 1024;
/// The longest wait for the user to let go of what was pressed for the other computer.
pub const RELEASE_WAIT: Duration = Duration::from_secs(3);

/// A key or a button. The part of the system gives each a number of its own.
pub type Thing = u32;

/// The few that are held. A list, because a `BTreeSet` of them is some KB of program.
#[derive(Default)]
pub struct Things(Vec<Thing>);

impl Things {
    pub fn contains(&self, it: &Thing) -> bool {
        self.0.contains(it)
    }

    /// Whether it was not there.
    pub fn insert(&mut self, it: Thing) -> bool {
        let is_new = !self.contains(&it);
        if is_new {
            self.0.push(it);
        }
        is_new
    }

    /// Whether it was there.
    pub fn remove(&mut self, it: &Thing) -> bool {
        let place = self.0.iter().position(|one| one == it);
        place.map(|place| self.0.swap_remove(place)).is_some()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// What somebody did. Without `Debug`: a key must not get into the log by accident.
pub enum Did {
    /// To the right and down.
    Move(i64, i64),
    Press(Thing),
    /// It is still held, and the system says so again.
    Repeat(Thing),
    Release(Thing),
    /// Only this computer can do something with it.
    OnlyHere,
    /// Nothing that can be held, such as a wheel.
    Other,
}

/// What to do now. Nothing of it may happen while the lock is held.
#[derive(Debug, Default, PartialEq)]
pub struct Answer {
    /// The programs here get the event.
    pub pass: bool,
    pub wake: bool,
    /// Nobody else gives the mouse back: do it now, with the pointer there.
    pub home: Option<(Edge, f64)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum State {
    /// At home, or driven.
    Free,
    /// Events can be kept from now on, and all of them still pass.
    Starting,
    Driving,
    /// At home again, but until then something may be held that was pressed for the other computer.
    Leaving(Instant),
}

pub struct Hold {
    state: State,
    /// Pressed while driving. Only the other computer knows of the press, so nobody here may see the
    /// release. With all others it is the other way round.
    pressed: Things,
    /// For the daemon, each with the time since when it waits.
    pub queue: VecDeque<(Instant, Captured)>,
    /// Edges where the pointer was with the last motion at home.
    pub touched: Vec<Edge>,
    /// Where the pointer touched an edge last.
    left: (Edge, f64),
}

impl Default for Hold {
    fn default() -> Self {
        Self {
            state: State::Free,
            pressed: Things::default(),
            queue: VecDeque::new(),
            touched: Vec::new(),
            left: (Edge::Left, 0.5),
        }
    }
}

impl Hold {
    pub fn is_free(&self) -> bool {
        self.state == State::Free
    }

    pub fn is_driving(&self) -> bool {
        self.state == State::Driving
    }

    /// When to stop waiting for what is held.
    pub fn leaves_at(&self) -> Option<Instant> {
        match self.state {
            State::Leaving(at) => Some(at),
            _ => None,
        }
    }

    pub fn left(&self) -> (Edge, f64) {
        self.left
    }

    pub fn pop(&mut self) -> Option<Captured> {
        self.queue.pop_front().map(|(_, captured)| captured)
    }

    /// Before events can be kept.
    pub fn prepare(&mut self) {
        self.pressed.clear();
        self.state = State::Starting;
    }

    /// They cannot.
    pub fn give_up(&mut self) {
        self.state = State::Free;
    }

    pub fn begin(&mut self) {
        self.queue.clear();
        self.state = State::Driving;
    }

    /// Whether it drove until now. If not, somebody else has given the mouse back already.
    pub fn leave(&mut self, now: Instant) -> bool {
        let drove = self.is_driving();
        if drove {
            self.queue.clear();
            self.state = State::Leaving(now + RELEASE_WAIT);
        }
        drove
    }

    /// Whether nothing is left to keep. It says so once.
    pub fn has_left(&mut self, now: Instant) -> bool {
        let over = |until| self.pressed.is_empty() || until <= now;
        let is_over = self.leaves_at().is_some_and(over);
        if is_over {
            self.state = State::Free;
        }
        is_over
    }

    /// The input is not ours any more. If it drove, this says where the pointer has to go.
    pub fn lose(&mut self, why: &'static str, now: Instant) -> Option<(Edge, f64)> {
        self.leave(now).then(|| {
            self.tell(Captured::Lost(why.into()), now);
            self.left
        })
    }

    pub fn tell(&mut self, captured: Captured, now: Instant) {
        // Only at home or driven. While driving, `event` ends it before.
        if self.queue.len() >= QUEUE_MAX {
            self.queue.pop_front();
        }
        self.queue.push_back((now, captured));
    }

    /// Steps that wait one behind the other become one, as old as the first of them.
    pub fn tell_move(&mut self, right: i64, down: i64, now: Instant) {
        let (right, down) = (right as f64, down as f64);
        match self.queue.back_mut() {
            _ if (right, down) == (0.0, 0.0) => {}
            Some((_, Captured::Motion { dx, dy })) => {
                *dx += right;
                *dy += down;
            }
            _ => self.tell(
                Captured::Motion {
                    dx: right,
                    dy: down,
                },
                now,
            ),
        }
    }

    /// The pointer moved at home by `step` and is at `at` now. At one of `edges` that is a push.
    pub fn at_edges(
        &mut self,
        edges: &[Edge],
        displays: &[ScreenRect],
        at: (f64, f64),
        step: (f64, f64),
        held: Held,
        now: Instant,
    ) {
        for &edge in edges {
            let position = at_outer_edge(displays, edge, at.0, at.1);
            let was_there = self.touched.contains(&edge);
            let mut outward = outward(edge, step.0, step.1);
            if let Some(position) = position {
                self.left = (edge, position);
                if !was_there {
                    self.touched.push(edge);
                }
            } else if was_there {
                // This ends the push.
                self.touched.retain(|e| *e != edge);
                outward = outward.min(-1.0);
            } else {
                continue;
            }
            let push = Captured::Push {
                edge,
                outward,
                position,
                corner: position.is_some() && in_top_corner(displays, edge, at.0, at.1),
                held,
            };
            self.tell(push, now);
        }
    }

    /// Everything that happens while it is not free. `input` is what the other computer gets of it.
    pub fn event(
        &mut self,
        did: Did,
        input: impl IntoIterator<Item = EventKind>,
        now: Instant,
    ) -> Answer {
        let mut answer = Answer {
            pass: true,
            ..Answer::default()
        };
        let is_old =
            |(since, _): &(Instant, Captured)| now.saturating_duration_since(*since) > SILENT;
        if self.queue.len() >= QUEUE_MAX || self.queue.front().is_some_and(is_old) {
            let why = concat!(deskweave_core::name!(), " did not keep up");
            answer.home = self.lose(why, now);
        }
        match self.state {
            State::Free | State::Starting => {}
            State::Driving => {
                let waiting = self.queue.len();
                if let Did::Move(right, down) = did {
                    self.tell_move(right, down, now);
                }
                for kind in input {
                    self.tell(Captured::Event(kind), now);
                }
                answer.wake = self.queue.len() > waiting;
                answer.pass = match did {
                    Did::Press(it) => {
                        self.pressed.insert(it);
                        false
                    }
                    Did::Release(it) => !self.pressed.remove(&it),
                    Did::OnlyHere => true,
                    // The other computer repeats by itself.
                    Did::Move(..) | Did::Repeat(_) | Did::Other => false,
                };
            }
            State::Leaving(_) => {
                answer.pass = match did {
                    Did::Press(it) => {
                        // Nobody saw its release: it belongs to the programs here now.
                        self.pressed.remove(&it);
                        true
                    }
                    Did::Repeat(it) => !self.pressed.contains(&it),
                    Did::Release(it) => !self.pressed.remove(&it),
                    Did::Move(..) | Did::OnlyHere | Did::Other => true,
                };
                answer.wake = self.pressed.is_empty() || answer.home.is_some();
            }
        }
        answer
    }
}
