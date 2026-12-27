// SPDX-License-Identifier: GPL-3.0-only

//! Whether a display has gone. KDE ends the session then in the same way as when the person stops it, and says nothing.

use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};

#[derive(Default)]
struct Seen {
    displays: Vec<u32>,
    has_lost_one: bool,
}

/// The desktop tells this connection about its displays. Nobody reads that before the end.
pub struct Displays {
    queue: EventQueue<Seen>,
    seen: Seen,
}

impl Displays {
    pub fn here() -> Option<Self> {
        let connection = Connection::connect_to_env().ok()?;
        let queue = connection.new_event_queue();
        connection.display().get_registry(&queue.handle(), ());
        let mut displays = Self {
            queue,
            seen: Seen::default(),
        };
        displays.queue.roundtrip(&mut displays.seen).ok()?;
        Some(displays)
    }

    pub fn has_lost_one(&mut self) -> bool {
        self.queue.roundtrip(&mut self.seen).is_ok() && self.seen.has_lost_one
    }
}

impl Dispatch<WlRegistry, ()> for Seen {
    fn event(
        seen: &mut Self,
        _: &WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name, interface, ..
            } if interface == "wl_output" => seen.displays.push(name),
            wl_registry::Event::GlobalRemove { name } => {
                seen.has_lost_one |= seen.displays.contains(&name);
            }
            _ => {}
        }
    }
}
