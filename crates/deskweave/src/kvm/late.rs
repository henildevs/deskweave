// SPDX-License-Identifier: GPL-3.0-only

//! What waits while the desktop stands still and reads nothing.

use std::collections::VecDeque;
use std::os::fd::{AsRawFd, BorrowedFd};
use std::time::{Duration, Instant};

use tokio::net::UnixStream;

use super::receiver::InjectOp;
use super::service::wait_deadline;
use crate::features::Reason;

/// Only a guard for the memory: nobody types so many keys within [`LONGEST`].
const MOST: usize = 10_000;
/// What waits longer, waits for a desktop that hangs. Who sees that stops typing, and what was typed
/// before could go to another program when the desktop wakes up.
pub const LONGEST: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });

#[derive(Default)]
pub struct Late {
    queue: VecDeque<(Instant, InjectOp)>,
    /// Since then the desktop has not read all that was written.
    unread: Option<Instant>,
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

fn adds_up(op: InjectOp) -> bool {
    matches!(
        op,
        InjectOp::Move { .. } | InjectOp::Scroll { .. } | InjectOp::ScrollSmooth { .. }
    )
}

impl Late {
    pub fn push(&mut self, op: InjectOp, now: Instant) {
        // The desktop repeats a held key itself.
        if self.gave_up || matches!(op, InjectOp::KeyRepeat { .. }) {
            return;
        }
        // Moves and both wheels come in turn, so not only the last one is looked at. Their order is lost: after a
        // hang the wheel turns where the pointer ends.
        let near = self.queue.iter_mut().rev();
        let mut near = near.take_while(|(_, before)| adds_up(*before));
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

    /// The desktop has read all that was written. Who gave up only begins again after the session has ended.
    pub fn all_read(&mut self) {
        self.unread = None;
        self.gave_up &= self.is_news || !self.queue.is_empty();
    }

    /// When it has taken too long.
    pub fn limit(&self) -> Option<Instant> {
        // What was written is older than what waits.
        let oldest = self.unread.or_else(|| Some(self.queue.front()?.0));
        oldest.filter(|_| !self.gave_up).map(|at| at + LONGEST)
    }

    /// Nobody is to type into a desktop that stands still. When it goes on, it holds nothing.
    pub fn give_up(&mut self) {
        let now = Instant::now();
        self.queue = self.held.iter().map(|op| (now, *op)).collect();
        (self.gave_up, self.is_news) = (true, true);
    }

    /// Who sent it may not control this computer any more.
    pub fn forget(&mut self) {
        self.queue.retain(|(_, op)| op.lets_go());
    }

    /// `all_read`: whether the desktop has read all that was written.
    pub fn hangs(&self, all_read: bool) -> bool {
        self.gave_up && !(all_read && self.queue.is_empty())
    }

    /// Once each time that it gave up.
    pub fn take_news(&mut self) -> bool {
        std::mem::take(&mut self.is_news)
    }

    /// The desktop gets this now.
    pub fn sent(&mut self, op: InjectOp, now: Instant) {
        self.unread.get_or_insert(now);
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

    /// The keys that the desktop holds.
    pub fn keys(&self) -> impl Iterator<Item = u16> {
        self.held.iter().filter_map(|op| match op {
            InjectOp::Key { code, .. } => Some(*code),
            _ => None,
        })
    }

    /// The desktop has let go by itself: of the keys, or of the buttons.
    #[cfg(any(feature = "kvm-portal", test))]
    pub fn let_go(&mut self, keys: bool, buttons: bool) {
        self.held.retain(|op| match op {
            InjectOp::Key { .. } => !keys,
            _ => !buttons,
        });
    }
}

fn hangs() -> Reason {
    // The other computer has no sentence for this word, and says that it is not possible right now.
    Reason::new("hangs", "the desktop stands still")
}

/// To wait for room on this socket: another one, as the first may be registered for reading.
pub fn to_write(socket: BorrowedFd<'_>) -> std::io::Result<UnixStream> {
    UnixStream::from_std(socket.try_clone_to_owned()?.into())
}

/// Whether the desktop has read all that was written. Typing alone needs half a minute to fill the socket.
fn is_read(socket: BorrowedFd<'_>) -> bool {
    let mut unread: libc::c_int = 0;
    // SAFETY: it only writes to `unread`. If it cannot tell, that stays 0.
    unsafe { libc::ioctl(socket.as_raw_fd(), libc::TIOCOUTQ, &raw mut unread) };
    unread == 0
}

/// A desktop that reads from a socket what is done here. When it stands still, nobody waits for it but [`Late`].
/// Everywhere `Err` says that it has ended, and must be closed.
pub trait Reader {
    fn late(&self) -> &Late;
    fn late_mut(&mut self) -> &mut Late;
    fn socket(&self) -> BorrowedFd<'_>;
    /// Whether there was room for all that was written.
    fn flush(&self) -> Result<bool, String>;
    /// Whether there was something to write.
    fn write(&mut self, op: InjectOp) -> bool;
    /// Waits for something that the desktop says. Can be dropped at any time.
    async fn step(&mut self) -> Result<(), String>;

    /// Sends what waits, as far as the desktop reads. Whether that was all.
    fn go_on(&mut self) -> Result<bool, String> {
        while self.flush()? {
            let Some(op) = self.late_mut().pop() else {
                return Ok(true);
            };
            if !self.late().is_idle(op) && self.write(op) {
                self.late_mut().sent(op, Instant::now());
            }
        }
        Ok(false)
    }

    fn look(&mut self) {
        if is_read(self.socket()) {
            self.late_mut().all_read();
        }
    }

    fn apply(&mut self, op: InjectOp) -> Result<(), String> {
        self.look();
        self.late_mut().push(op, Instant::now());
        self.go_on().map(drop)
    }

    /// Why nobody can type here now.
    fn hindrance(&self) -> Option<Reason> {
        self.late().hangs(is_read(self.socket())).then(hangs)
    }

    /// Comes when nobody can control this computer for now, for this reason. Can be dropped at any time.
    async fn next(&mut self) -> Result<Reason, String> {
        loop {
            if self.late_mut().take_news() {
                return Ok(hangs());
            }
            let is_done = self.go_on()?;
            let limit = self.late().limit();
            let full = (!is_done).then(|| to_write(self.socket())).transpose();
            let full = full.map_err(|e| e.to_string())?;
            let room = async {
                match &full {
                    Some(socket) => socket.writable().await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                step = self.step() => step?,
                room = room => room.map_err(|e| e.to_string())?,
                () = wait_deadline(limit) => {
                    self.look();
                    if self.late().limit() == limit {
                        self.late_mut().give_up();
                    }
                }
            }
        }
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
        let warp = InjectOp::Warp {
            edge: super::super::receiver::Edge::Left,
            position: 0.5,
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
            moved(1.0),
            warp,
            moved(8.0),
        ]);
        let want = [
            InjectOp::Move { dx: 5.0, dy: 2.0 },
            key(30, true),
            moved(4.0),
            step(Vertical, 180),
            step(Horizontal, 30),
            smooth(2.5),
            InjectOp::CapsLock { on: true },
            key(30, false),
            step(Vertical, -113),
            InjectOp::Move { dx: 6.0, dy: 2.0 },
            warp,
            moved(8.0),
        ];
        assert_eq!(all(late), want);
    }

    #[test]
    fn too_many_keys_are_given_up_and_only_what_is_held_is_let_go() {
        let mut late = Late::default();
        // The desktop got these before it stood still.
        for op in [key(42, true), key(30, true), key(30, false)] {
            late.sent(op, Instant::now());
        }
        for i in 0..MOST {
            late.push(key(31, i % 2 == 0), Instant::now());
        }
        assert!(!late.gave_up);
        assert!(!late.take_news());
        late.push(key(31, true), Instant::now());
        assert!(late.gave_up);
        late.all_read();
        assert!(late.gave_up, "nobody has heard of it");
        assert!(late.take_news() && !late.take_news());
        assert_eq!(late.limit(), None);
        // The session ends.
        late.push(key(31, false), Instant::now());
        late.push(key(42, false), Instant::now());
        late.all_read();
        assert!(late.hangs(true), "this waits");
        assert_eq!(late.pop(), Some(key(42, false)));
        assert!(late.hangs(false) && !late.hangs(true));
        assert_eq!(late.pop(), None);
        late.all_read();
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
        // The desktop has not read the first one.
        late.sent(key(30, true), at(5));
        late.push(key(30, false), at(6));
        late.push(key(31, true), at(7));
        late.sent(key(30, false), at(7));
        assert_eq!(late.limit(), Some(at(5) + LONGEST));
        late.all_read();
        assert_eq!(late.limit(), Some(at(6) + LONGEST));
    }

    #[test]
    fn only_what_the_desktop_holds_is_let_go() {
        let left = |pressed| InjectOp::Button { code: 272, pressed };
        let mut late = Late::default();
        for op in [key(42, true), key(42, true), left(true)] {
            late.sent(op, Instant::now());
        }
        assert!(!late.is_idle(key(42, false)) && !late.is_idle(key(42, true)));
        late.sent(key(42, false), Instant::now());
        assert!(late.is_idle(key(42, false)));
        late.let_go(true, false);
        assert!(!late.is_idle(left(false)));
        late.let_go(false, true);
        assert!(late.is_idle(left(false)));
    }
}
