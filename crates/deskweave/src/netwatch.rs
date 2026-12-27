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

/// Whether one of these messages of the kernel is about an adapter that can lead to a device, not one of a container or
/// a VPN. A route alone does not count: an adapter or an address comes or goes with it, or it is not for our networks.
/// Nor does an address that is there: the router lends it for some time, and each time that is renewed, it is told again.
/// A new one changes our list, and one that was away for a moment was told as gone.
#[cfg(target_os = "linux")]
fn is_ours(mut messages: &[u8]) -> bool {
    const NAME: u16 = 3; // `IFLA_IFNAME` and `IFA_LABEL`
    let number = |bytes: &[u8]| bytes.try_into().map_or(0, u32::from_ne_bytes);
    let half = |bytes: &[u8]| bytes.try_into().map_or(0, u16::from_ne_bytes);
    while let Some(head) = messages.get(..16) {
        let len = number(&head[..4]) as usize;
        let start = match half(&head[4..6]) {
            libc::RTM_NEWLINK | libc::RTM_DELLINK => Some(32),
            libc::RTM_DELADDR => Some(24),
            _ => None,
        };
        let mut attributes = start.and_then(|start| messages.get(start..len));
        if start.is_some() && attributes.is_none() {
            return true; // cut off
        }
        let (mut name, mut is_scan) = (None, false);
        while let Some((head, rest)) = attributes.and_then(|all| all.split_at_checked(4)) {
            let (size, kind) = (half(&head[..2]) as usize, half(&head[2..]));
            if kind == NAME {
                let text = rest.split(|byte| *byte == 0).next().unwrap_or_default();
                name = Some(String::from_utf8_lossy(text));
            }
            // Wi-Fi tells of each look for networks this way.
            is_scan |= start == Some(32) && kind == libc::IFLA_WIRELESS;
            attributes = rest.get(size.next_multiple_of(4).max(4) - 4..);
        }
        let is_other = |name: &str| name == "lo" || crate::netif::is_virtual(name);
        if start.is_some() && !is_scan && !name.is_some_and(|name| is_other(&name)) {
            return true;
        }
        messages = messages
            .get(len.next_multiple_of(4).max(16)..)
            .unwrap_or_default();
    }
    false
}

/// Elsewhere nothing tells us that: see [`watch`].
#[cfg(all(unix, not(target_os = "linux")))]
fn is_ours(_messages: &[u8]) -> bool {
    true
}

/// Returns whether it can be about a way to a device.
#[cfg(unix)]
async fn wait_and_drain(async_fd: &AsyncFd<OwnedFd>) -> io::Result<bool> {
    let mut buf = [0u8; READ_BUF_LEN];
    loop {
        let mut guard = async_fd.readable().await?;
        let raw_fd = async_fd.get_ref().as_raw_fd();
        let (mut drained_any, mut about_us) = (false, false);
        loop {
            // SAFETY: `raw_fd` is a valid non-blocking socket owned by `async_fd`, and `buf` is a
            // writable stack slice of length `READ_BUF_LEN`.
            let n = unsafe { libc::read(raw_fd, buf.as_mut_ptr().cast(), buf.len()) };
            if let Ok(n @ 1..) = usize::try_from(n) {
                drained_any = true;
                about_us |= is_ours(&buf[..n]);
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
                (drained_any, about_us) = (true, true);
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
            return Ok(about_us);
        }
    }
}

/// Runs the OS network-change watcher task. Invokes `on_change` 1 s after the last event: with the new
/// adapter list if the set of `(ip, broadcast)` pairs has changed or, with `true`, the computer has
/// slept. With `None` the list is the same: an address was away for a moment, or the event was about an
/// adapter that the list leaves out. The last value says whether it can have been about a way to a device. Only
/// Linux tells us. The others wait for 3 more quiet seconds then, so a container that starts is asked about once.
pub async fn watch<F, Fut>(mut last_set: Vec<(Ipv4Addr, Ipv4Addr)>, mut on_change: F)
where
    F: FnMut(Option<Vec<Adapter>>, bool, bool) -> Fut,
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
    let (mut is_ours, mut has_waited) = (false, false);

    loop {
        let deadline = debounce.next_deadline();
        let until = tokio::time::Instant::from_std(deadline.unwrap_or_else(Instant::now));
        tokio::select! {
            event = wait_and_drain(&changes) => {
                match event {
                    Ok(about_us) => is_ours |= about_us,
                    Err(e) => {
                        warn!("network change watcher stopped: {e}");
                        return;
                    }
                }
                debug!("network event");
                has_waited = false;
                debounce.on_event(Instant::now());
            }
            () = tokio::time::sleep_until(until), if deadline.is_some() => {
                if !debounce.poll(Instant::now()) {
                    continue;
                }
                let current = netif::adapters();
                let current_set = adapter_key_set(&current);
                let has_woken = has_woken();
                if has_woken || current_set != last_set {
                    info!("network changed: {} adapter(s)", current.len());
                    last_set = current_set;
                    on_change(Some(current), has_woken, true).await;
                } else if cfg!(target_os = "linux") || has_waited {
                    debug!("network event did not change adapter set");
                    on_change(None, false, is_ours).await;
                } else {
                    has_waited = true;
                    debounce.on_event(Instant::now());
                    continue;
                }
                (is_ours, has_waited) = (false, false);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One message of the kernel, with these attributes after a head of `skip` bytes.
    #[cfg(target_os = "linux")]
    fn message(kind: u16, skip: usize, attributes: &[(u16, &str)]) -> Vec<u8> {
        let mut all = vec![0; 16 + skip];
        for (kind, text) in attributes {
            let size = 4 + text.len() + 1;
            all.extend((size as u16).to_ne_bytes());
            all.extend(kind.to_ne_bytes());
            all.extend(text.bytes());
            all.resize(all.len().next_multiple_of(4).max(all.len() + 1), 0);
            all.resize(all.len().next_multiple_of(4), 0);
        }
        let len = all.len() as u32;
        all[..4].copy_from_slice(&len.to_ne_bytes());
        all[4..6].copy_from_slice(&kind.to_ne_bytes());
        all
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_adapters_that_lead_to_a_device_count() {
        const NAME: u16 = 3;
        let link = |attributes| message(libc::RTM_NEWLINK, 16, attributes);
        let address = |attributes| message(libc::RTM_DELADDR, 8, attributes);
        let docker = link(&[(NAME, "docker0")]);
        assert!(!is_ours(&docker));
        assert!(!is_ours(&address(&[(NAME, "tailscale0")])));
        assert!(!is_ours(&link(&[(NAME, "wlan0"), (11, "scan")])));
        assert!(!is_ours(&message(libc::RTM_NEWROUTE, 12, &[])));
        let renewed = message(libc::RTM_NEWADDR, 8, &[(NAME, "wlan0")]);
        assert!(!is_ours(&renewed));
        assert!(is_ours(&link(&[(NAME, "wlan0")])));
        // In a message about an address 11 is who has set it.
        assert!(is_ours(&address(&[(NAME, "wlan0"), (11, "x")])));
        assert!(is_ours(&[docker, link(&[(NAME, "eth0")])].concat()));
        assert!(is_ours(&link(&[(NAME, "docker0")])[..24]), "cut off");
    }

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
