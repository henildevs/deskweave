// SPDX-License-Identifier: GPL-3.0-only

#[cfg(unix)]
use std::io;
use std::net::Ipv4Addr;
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::time::{Duration, Instant};

use log::{debug, info, warn};
#[cfg(unix)]
use tokio::io::unix::AsyncFd;

use crate::netif::{self, Adapter};

#[cfg(windows)]
#[path = "windows_netwatch.rs"]
mod windows;
#[cfg(all(windows, feature = "kvm"))]
pub use windows::SLEEPING;
#[cfg(windows)]
pub use windows::has_woken;
#[cfg(all(test, windows, feature = "kvm"))]
pub use windows::power_changed;
#[cfg(all(windows, feature = "icon"))]
pub use windows::woken;
#[cfg(windows)]
use windows::{open_changes, wait_and_drain};

/// The other systems are only asked for their addresses.
#[cfg(not(windows))]
fn has_woken() -> bool {
    false
}

pub const DEBOUNCE_DURATION: Duration = Duration::from_secs(1);
/// From one look to the next. A bad Wi-Fi comes and goes all the time.
const LEAST_PAUSE: Duration = Duration::from_secs(3);
#[cfg(unix)]
const READ_BUF_LEN: usize = 8192;

/// Pure debounce state: waits until `delay` elapses with no new event.
pub struct Debounce {
    delay: Duration,
    deadline: Option<Instant>,
    last: Option<Instant>,
}

impl Debounce {
    pub fn new(delay: Duration) -> Self {
        Self {
            delay,
            deadline: None,
            last: None,
        }
    }

    pub fn on_event(&mut self, now: Instant) {
        let earliest = self.last.map(|last| last + LEAST_PAUSE);
        self.deadline = earliest.max(Some(now + self.delay));
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        self.deadline
    }

    pub fn poll(&mut self, now: Instant) -> bool {
        if let Some(deadline) = self.deadline
            && now >= deadline
        {
            self.deadline = None;
            self.last = Some(now);
            true
        } else {
            false
        }
    }
}

/// In order. By hand, because a `BTreeSet` or `sort` of these few is 7 KB of program.
pub fn adapter_key_set(adapters: &[Adapter]) -> Vec<(Ipv4Addr, Ipv4Addr)> {
    let mut set = Vec::new();
    for key in adapters.iter().map(|a| (a.ip, a.broadcast)) {
        set.insert(set.partition_point(|other| *other < key), key);
    }
    set
}

#[cfg(target_os = "linux")]
fn open_route_socket() -> io::Result<OwnedFd> {
    // SAFETY: Calling libc::socket with valid Linux NETLINK_ROUTE constants creates a new file
    // descriptor or returns -1 on error.
    let fd = unsafe {
        libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_RAW | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            libc::NETLINK_ROUTE,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` is a valid, newly created file descriptor owned exclusively here.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };

    // SAFETY: Zero-initializing the C struct `sockaddr_nl` is valid because all fields are plain
    // integers.
    let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    addr.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    addr.nl_groups =
        (libc::RTMGRP_LINK | libc::RTMGRP_IPV4_IFADDR | libc::RTMGRP_IPV4_ROUTE) as u32;

    // SAFETY: `owned` is a valid netlink socket fd, `addr` is properly initialized for AF_NETLINK,
    // and the length matches `size_of::<sockaddr_nl>()`.
    let rc = unsafe {
        libc::bind(
            owned.as_raw_fd(),
            (&raw const addr).cast::<libc::sockaddr>(),
            std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        )
    };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(owned)
}

#[cfg(target_os = "macos")]
fn open_route_socket() -> io::Result<OwnedFd> {
    // SAFETY: Calling libc::socket with valid PF_ROUTE constants creates a new file descriptor
    // or returns -1 on error.
    let fd = unsafe { libc::socket(libc::PF_ROUTE, libc::SOCK_RAW, libc::AF_UNSPEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` is a valid, newly created file descriptor owned exclusively here.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };

    // SAFETY: Calling fcntl(F_GETFL) on our valid owned socket fd reads its status flags.
    let flags = unsafe { libc::fcntl(owned.as_raw_fd(), libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: Calling fcntl(F_SETFL) preserves existing flags and enables O_NONBLOCK.
    if unsafe { libc::fcntl(owned.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: Calling fcntl(F_GETFD) on our valid owned socket fd reads its descriptor flags.
    let fd_flags = unsafe { libc::fcntl(owned.as_raw_fd(), libc::F_GETFD) };
    if fd_flags < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: Calling fcntl(F_SETFD) preserves existing flags and enables FD_CLOEXEC.
    if unsafe {
        libc::fcntl(
            owned.as_raw_fd(),
            libc::F_SETFD,
            fd_flags | libc::FD_CLOEXEC,
        )
    } < 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(owned)
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn open_route_socket() -> io::Result<OwnedFd> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "network change watching is not supported on this platform",
    ))
}

#[cfg(unix)]
fn open_changes() -> io::Result<AsyncFd<OwnedFd>> {
    let fd = open_route_socket()?;
    // SAFETY: `fd` is an OwnedFd whose descriptor stays valid and exclusively owned by `AsyncFd`
    // for its entire lifetime.
    unsafe { AsyncFd::register_with_interest(fd, tokio::io::Interest::READABLE) }
        .map_err(Into::into)
}

#[cfg(unix)]
async fn wait_and_drain(async_fd: &AsyncFd<OwnedFd>) -> io::Result<()> {
    let mut buf = [0u8; READ_BUF_LEN];
    loop {
        let mut guard = async_fd.readable().await?;
        let raw_fd = async_fd.get_ref().as_raw_fd();
        let mut drained_any = false;
        loop {
            // SAFETY: `raw_fd` is a valid non-blocking socket owned by `async_fd`, and `buf` is a
            // writable stack slice of length `READ_BUF_LEN`.
            let n = unsafe { libc::read(raw_fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n > 0 {
                drained_any = true;
                continue;
            }
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "route socket closed",
                ));
            }
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ENOBUFS) {
                // The kernel dropped messages because too many arrived at once: that is a burst
                // of network changes, so report an event and keep watching. Review fix, PR #6.
                drained_any = true;
                continue;
            }
            match err.kind() {
                io::ErrorKind::Interrupted => continue,
                io::ErrorKind::WouldBlock => break,
                _ => {
                    guard.clear_ready();
                    return Err(err);
                }
            }
        }
        guard.clear_ready();
        if drained_any {
            return Ok(());
        }
    }
}

/// Runs the OS network-change watcher task. Invokes `on_change` 1 s after the last event: with the new
/// adapter list if the set of `(ip, broadcast)` pairs has changed or, with `true`, the computer has
/// slept. With `None` the list is the same: an address was away for a moment, or it is one that the
/// list leaves out.
pub async fn watch<F, Fut>(mut last_set: Vec<(Ipv4Addr, Ipv4Addr)>, mut on_change: F)
where
    F: FnMut(Option<Vec<Adapter>>, bool) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let changes = match open_changes() {
        Ok(changes) => changes,
        Err(e) => {
            warn!("network change detection disabled: {e}");
            return;
        }
    };

    let mut debounce = Debounce::new(DEBOUNCE_DURATION);

    loop {
        match debounce.next_deadline() {
            None => {
                if let Err(e) = wait_and_drain(&changes).await {
                    warn!("network change watcher stopped: {e}");
                    return;
                }
                debug!("network event");
                debounce.on_event(Instant::now());
            }
            Some(deadline) => {
                tokio::select! {
                    res = wait_and_drain(&changes) => {
                        if let Err(e) = res {
                            warn!("network change watcher stopped: {e}");
                            return;
                        }
                        debug!("network event");
                        debounce.on_event(Instant::now());
                    }
                    () = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => {
                        if debounce.poll(Instant::now()) {
                            let current = netif::adapters();
                            let current_set = adapter_key_set(&current);
                            let has_woken = has_woken();
                            if has_woken || current_set != last_set {
                                info!("network changed: {} adapter(s)", current.len());
                                last_set = current_set;
                                on_change(Some(current), has_woken).await;
                            } else {
                                debug!("network event did not change adapter set");
                                on_change(None, false).await;
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_storm_of_events_is_one_and_the_next_one_waits() {
        let mut d = Debounce::new(DEBOUNCE_DURATION);
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        assert!(!d.poll(t0));
        for ms in [0, 500, 1000] {
            d.on_event(at(ms));
            assert!(!d.poll(at(ms + 499)));
        }
        assert!(!d.poll(at(1999)));
        assert!(d.poll(at(2000)));
        assert_eq!(d.next_deadline(), None);

        // The Wi-Fi comes and goes.
        d.on_event(at(2100));
        assert!(!d.poll(at(4999)));
        assert!(d.poll(at(5000)));

        d.on_event(at(20_000));
        assert!(d.poll(at(21_000)), "after a while it is quick again");
    }
}
