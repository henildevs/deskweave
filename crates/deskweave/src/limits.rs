// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: shared/pairfail.js

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::net::IpAddr;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

pub const RATE_LIMIT_WINDOW: Duration = Duration::from_millis(500);
pub const MAX_TRACKED_KEYS: usize = 1024;

pub const MAX_CALLS: usize = 32;
/// More than one, because a router can pass on the mDNS answers of several devices.
pub const MAX_CALLS_PER_SENDER: usize = 4;

pub const PAIR_FAIL_LIMIT: usize = 5;
pub const PAIR_FAIL_WINDOW: Duration = Duration::from_secs(600);

/// Limits repeated events per key to at most one per 500 ms.
/// Tracks at most 1024 keys; when full, new keys are treated as limited.
pub struct RateLimiter<K> {
    seen: HashMap<K, Instant>,
    last_cleanup: Option<Instant>,
    window: Duration,
    max_keys: usize,
}

impl<K: Eq + Hash> Default for RateLimiter<K> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K: Eq + Hash> RateLimiter<K> {
    pub fn new() -> Self {
        Self {
            seen: HashMap::new(),
            last_cleanup: None,
            window: RATE_LIMIT_WINDOW,
            max_keys: MAX_TRACKED_KEYS,
        }
    }

    /// Returns `true` if `key` should be dropped/ignored right now.
    pub fn limited(&mut self, key: K, now: Instant) -> bool {
        let should_cleanup = match self.last_cleanup {
            None => true,
            Some(prev) => now.saturating_duration_since(prev) >= self.window,
        };
        if should_cleanup {
            let window = self.window;
            self.seen
                .retain(|_, ts| now.saturating_duration_since(*ts) < window);
            self.last_cleanup = Some(now);
        }

        if self.recent(&key, now) {
            return true;
        }

        if !self.seen.contains_key(&key) && self.seen.len() >= self.max_keys {
            return true;
        }

        self.seen.insert(key, now);
        false
    }

    /// Lets the next event of `key` through, unless there was a newer one than `at`.
    pub fn forget<Q: Eq + Hash + ?Sized>(&mut self, key: &Q, at: Instant)
    where
        K: std::borrow::Borrow<Q>,
    {
        if self.seen.get(key) == Some(&at) {
            self.seen.remove(key);
        }
    }

    /// Whether `key` was let through less than one window ago. Counts as no event itself.
    pub fn recent(&self, key: &K, now: Instant) -> bool {
        let last = self.seen.get(key);
        last.is_some_and(|last| now.saturating_duration_since(*last) < self.window)
    }
}

/// A device ID, and the address that says it has it. An ID is not a secret, so whoever uses the one
/// of another device must use up only a limit of his own.
pub type Claim = (String, IpAddr);

impl RateLimiter<Claim> {
    /// Whether another address was let through with the same ID less than one window ago.
    pub fn elsewhere(&self, (id, ip): &Claim, now: Instant) -> bool {
        self.seen.iter().any(|((other_id, other_ip), last)| {
            let is_recent = now.saturating_duration_since(*last) < self.window;
            is_recent && other_id == id && other_ip != ip
        })
    }
}

/// Our calls that announcements have caused, by the sender of the announcement. Each counts until
/// it ends, and at least for one window.
#[derive(Default)]
pub struct AnnouncedCalls(Vec<(IpAddr, Instant, Weak<()>)>);

impl AnnouncedCalls {
    /// Returns what the call has to keep until it ends, or `None` if there are too many calls.
    pub fn start(&mut self, sender: IpAddr, now: Instant) -> Option<Rc<()>> {
        self.0.retain(|(_, start, call)| {
            call.strong_count() > 0 || now.saturating_duration_since(*start) < RATE_LIMIT_WINDOW
        });
        let of_sender = self.0.iter().filter(|(ip, ..)| *ip == sender).count();
        if self.0.len() >= MAX_CALLS || of_sender >= MAX_CALLS_PER_SENDER {
            return None;
        }
        let call = Rc::new(());
        self.0.push((sender, now, Rc::downgrade(&call)));
        Some(call)
    }
}

/// Tracks failed pairing attempts per peer IP address.
/// Locks an address when 5 failures fall within the last 10 minutes.
/// Tracks at most 1024 IPs; when full, evicts the IP whose newest failure is oldest.
pub struct PairFailures {
    entries: HashMap<IpAddr, VecDeque<Instant>>,
    limit: usize,
    window: Duration,
    max_ips: usize,
}

impl Default for PairFailures {
    fn default() -> Self {
        Self::new()
    }
}

impl PairFailures {
    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
            limit: PAIR_FAIL_LIMIT,
            window: PAIR_FAIL_WINDOW,
            max_ips: MAX_TRACKED_KEYS,
        }
    }

    pub fn record(&mut self, ip: IpAddr, now: Instant) {
        let ip = ip.to_canonical();
        if !self.entries.contains_key(&ip) && self.entries.len() >= self.max_ips {
            // Evict the IP whose newest failure is oldest.
            let victim = self
                .entries
                .iter()
                .min_by_key(|(_, q)| q.back().copied())
                .map(|(&addr, _)| addr);
            if let Some(addr) = victim {
                self.entries.remove(&addr);
            }
        }

        let window = self.window;
        let q = self.entries.entry(ip).or_default();
        while let Some(&oldest) = q.front() {
            if now.saturating_duration_since(oldest) >= window {
                q.pop_front();
            } else {
                break;
            }
        }
        q.push_back(now);
    }

    pub fn locked(&self, ip: IpAddr, now: Instant) -> bool {
        let ip = ip.to_canonical();
        let Some(q) = self.entries.get(&ip) else {
            return false;
        };
        let window = self.window;
        let live = q
            .iter()
            .filter(|&&ts| now.saturating_duration_since(ts) < window)
            .count();
        live >= self.limit
    }

    pub fn clear(&mut self, ip: IpAddr) {
        let ip = ip.to_canonical();
        self.entries.remove(&ip);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn announced_calls_are_limited_in_all_and_per_sender() {
        let (mut calls, now) = (AnnouncedCalls::default(), Instant::now());
        let ip = |n: usize| IpAddr::from([10, 0, 0, u8::try_from(n).expect("small")]);
        let mut open: Vec<_> = (0..MAX_CALLS)
            .map(|n| {
                calls
                    .start(ip(n / MAX_CALLS_PER_SENDER), now)
                    .expect("free")
            })
            .collect();
        assert!(calls.start(ip(99), now).is_none(), "in all");

        open.truncate(MAX_CALLS_PER_SENDER);
        assert!(calls.start(ip(99), now).is_none(), "ended, but too early");
        let later = now + RATE_LIMIT_WINDOW;
        assert!(calls.start(ip(99), later).is_some());
        assert!(calls.start(ip(0), later).is_none(), "per sender");
        open.pop();
        assert!(calls.start(ip(0), later).is_some());
    }

    #[test]
    fn rate_limiter_blocks_within_500ms_and_allows_after() {
        let mut rl = RateLimiter::new();
        let t0 = Instant::now();
        let ip = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10));

        assert!(!rl.limited(ip, t0));
        assert!(rl.limited(ip, t0 + Duration::from_millis(499)));
        assert!(!rl.limited(ip, t0 + Duration::from_millis(500)));
    }

    #[test]
    fn rate_limiter_caps_at_1024_keys() {
        let mut rl = RateLimiter::new();
        let t0 = Instant::now();

        for i in 0..MAX_TRACKED_KEYS {
            assert!(!rl.limited(format!("k{i}"), t0));
        }
        // Full table limits any new key while entries are still fresh.
        assert!(rl.limited("overflow".to_owned(), t0 + Duration::from_millis(10)));
        // After the window passes, cleanup frees space.
        assert!(!rl.limited("overflow".to_owned(), t0 + Duration::from_millis(500)));
    }

    #[test]
    fn pair_failures_four_do_not_lock_fifth_does_and_others_unaffected() {
        let mut pf = PairFailures::new();
        let t0 = Instant::now();
        let ip1 = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 9));
        let ip2 = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10));

        for _ in 0..(PAIR_FAIL_LIMIT - 1) {
            pf.record(ip1, t0);
        }
        assert!(!pf.locked(ip1, t0));
        pf.record(ip1, t0);
        assert!(pf.locked(ip1, t0));
        assert!(!pf.locked(ip2, t0));
    }

    #[test]
    fn pair_failures_lock_ends_when_oldest_leaves_window() {
        let mut pf = PairFailures::new();
        let t0 = Instant::now();
        let ip = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2));

        pf.record(ip, t0);
        for i in 1..PAIR_FAIL_LIMIT {
            pf.record(ip, t0 + Duration::from_secs(i as u64 * 10));
        }
        assert!(pf.locked(ip, t0 + Duration::from_secs(599)));
        assert!(!pf.locked(ip, t0 + Duration::from_secs(600)));
    }

    #[test]
    fn pair_failures_clear_unlocks_address() {
        let mut pf = PairFailures::new();
        let t0 = Instant::now();
        let ip = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 3));

        for _ in 0..PAIR_FAIL_LIMIT {
            pf.record(ip, t0);
        }
        assert!(pf.locked(ip, t0));
        pf.clear(ip);
        assert!(!pf.locked(ip, t0));
    }

    #[test]
    fn pair_failures_evicts_ip_with_oldest_newest_failure() {
        let mut pf = PairFailures::new();
        let t0 = Instant::now();
        let oldest_ip = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1));

        for _ in 0..PAIR_FAIL_LIMIT {
            pf.record(oldest_ip, t0);
        }
        for i in 1..MAX_TRACKED_KEYS {
            let b2 = ((i >> 8) & 0xff) as u8;
            let b3 = (i & 0xff) as u8;
            let ip = IpAddr::V4(Ipv4Addr::new(10, 1, b2, b3));
            pf.record(ip, t0 + Duration::from_secs(1));
        }
        assert!(pf.locked(oldest_ip, t0 + Duration::from_secs(2)));

        // Adding one more IP evicts `oldest_ip` because its newest failure is t0.
        let new_ip = IpAddr::V4(Ipv4Addr::new(10, 2, 0, 1));
        pf.record(new_ip, t0 + Duration::from_secs(2));
        assert!(!pf.locked(oldest_ip, t0 + Duration::from_secs(2)));
    }
}
