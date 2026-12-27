// SPDX-License-Identifier: GPL-3.0-only

//! Whether the display that is shown has gone. KDE ends the session then in the same way as when the person stops it, and
//! says nothing.

use std::io::ErrorKind;
use std::os::fd::{AsFd as _, OwnedFd};
use std::time::{Duration, Instant};

use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use wayland_client::backend::{ReadEventsGuard, WaylandError};
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};

/// KDE ends the session at once when the display goes. What went longer ago was not the reason.
const AT_ONCE: Duration = Duration::from_secs(2);
/// From this version on a display has a name.
const NAMED: u32 = 4;

struct Display {
    number: u32,
    name: Option<String>,
    went: Option<Instant>,
}

struct Seen(Vec<Display>);

/// The desktop tells this connection about its displays.
pub struct Displays {
    queue: EventQueue<Seen>,
    seen: Seen,
    socket: AsyncFd<OwnedFd>,
}

impl Displays {
    pub fn here() -> Option<Self> {
        let connection = Connection::connect_to_env().ok()?;
        let queue = connection.new_event_queue();
        connection.display().get_registry(&queue.handle(), ());
        let socket = connection.as_fd().try_clone_to_owned().ok()?;
        // SAFETY: it owns the socket, and nobody takes it out.
        let socket = unsafe { AsyncFd::register_with_interest(socket, Interest::READABLE) };
        let mut displays = Self {
            queue,
            seen: Seen(Vec::new()),
            socket: socket.ok()?,
        };
        displays.queue.roundtrip(&mut displays.seen).ok()?;
        Some(displays)
    }

    /// Only who listens all the time knows when a display went.
    pub async fn listen(&mut self) -> ! {
        while let Ok(events) = self.queue.dispatch_pending(&mut self.seen)
            && self.queue.flush().is_ok()
        {
            // Not each version of the library says it when there was nothing to read.
            if events == 0 {
                match self.socket.readable().await {
                    Ok(mut ready) => ready.clear_ready(),
                    Err(_) => break,
                }
            }
            match self.queue.prepare_read().map(ReadEventsGuard::read) {
                None | Some(Ok(_)) => {}
                Some(Err(WaylandError::Io(e))) if e.kind() == ErrorKind::WouldBlock => {}
                Some(Err(_)) => break,
            }
        }
        std::future::pending().await
    }

    /// `name`: of the one that is shown, if the desktop has said it (KDE, since 2026). In doubt it has not gone, and then the
    /// end was the person's wish.
    pub fn has_just_lost(&mut self, name: Option<&str>) -> bool {
        self.queue.roundtrip(&mut self.seen).is_ok() && has_just_lost(&self.seen.0, name)
    }
}

fn has_just_lost(seen: &[Display], name: Option<&str>) -> bool {
    seen.iter().any(|one| {
        one.went.is_some_and(|at| at.elapsed() < AT_ONCE)
            && name.is_none_or(|name| one.name.as_deref() == Some(name))
    })
}

impl Dispatch<WlRegistry, ()> for Seen {
    fn event(
        seen: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name: number,
                interface,
                version,
            } if interface == "wl_output" => {
                registry.bind::<WlOutput, _, _>(number, version.min(NAMED), queue, number);
                seen.0.push(Display {
                    number,
                    name: None,
                    went: None,
                });
            }
            wl_registry::Event::GlobalRemove { name: number } => {
                // An older one is of no use any more.
                seen.0
                    .retain(|one| one.went.is_none_or(|at| at.elapsed() < AT_ONCE));
                if let Some(one) = seen.0.iter_mut().find(|one| one.number == number) {
                    one.went = Some(Instant::now());
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, u32> for Seen {
    fn event(
        seen: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        number: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event
            && let Some(one) = seen.0.iter_mut().find(|one| one.number == *number)
        {
            one.name = Some(name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_shown_one_counts_and_only_at_once() {
        let one = |name: Option<&str>, ago: Option<u64>| Display {
            number: 1,
            name: name.map(ToOwned::to_owned),
            went: ago.map(|ago| {
                let ago = Duration::from_secs(ago);
                Instant::now().checked_sub(ago).expect("a time")
            }),
        };
        for (seen, shown, wanted) in [
            (vec![one(Some("a"), None)], Some("a"), false),
            (vec![one(Some("a"), Some(0))], Some("a"), true),
            (vec![one(Some("a"), Some(0))], None, true),
            (vec![one(Some("b"), Some(0))], Some("a"), false),
            (vec![one(None, Some(0))], Some("a"), false),
            (vec![one(Some("a"), Some(3))], Some("a"), false),
            (vec![one(Some("a"), Some(3))], None, false),
            (vec![], None, false),
        ] {
            assert_eq!(has_just_lost(&seen, shown), wanted, "{shown:?}");
        }
    }
}
