// SPDX-License-Identifier: GPL-3.0-only

//! A connection to a Wayland desktop, read by tokio, and where its screens are. For what injects
//! (`virtual_input.rs`) and what captures (`edge_strips.rs`).

use std::io::ErrorKind;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;

use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use wayland_client::backend::WaylandError;
use wayland_client::protocol::wl_callback::WlCallback;
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1;
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_v1::{self, ZxdgOutputV1};

use super::receiver::ScreenRect;

pub fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn is_later(e: &WaylandError) -> bool {
    matches!(e, WaylandError::Io(e) if e.kind() == ErrorKind::WouldBlock)
}

/// The same socket once more, for tokio.
pub fn socket_of(conn: &Connection) -> Result<AsyncFd<UnixStream>, String> {
    let socket = conn.as_fd().try_clone_to_owned().map_err(text)?;
    let socket = UnixStream::from(socket);
    socket.set_nonblocking(true).map_err(text)?;
    // Not for writing: each time that the desktop reads would wake us.
    // SAFETY: the `AsyncFd` owns the socket, and nobody takes it out or changes it.
    let socket = unsafe { AsyncFd::register_with_interest(socket, Interest::READABLE) };
    socket.map_err(text)
}

/// Whether all of it is out.
pub fn flush(conn: &Connection) -> Result<bool, String> {
    match conn.flush() {
        Err(e) if is_later(&e) => Ok(false),
        done => done.map(|()| true).map_err(text),
    }
}

/// Can be dropped at any time.
pub async fn step<S>(
    conn: &Connection,
    socket: &AsyncFd<UnixStream>,
    queue: &mut EventQueue<S>,
    seen: &mut S,
) -> Result<(), String> {
    while queue.dispatch_pending(seen).map_err(text)? == 0 {
        let Some(guard) = conn.prepare_read() else {
            continue;
        };
        let mut ready = socket.readable().await.map_err(text)?;
        match guard.read() {
            Err(e) if is_later(&e) => ready.clear_ready(),
            done => drop(done.map_err(text)?),
        }
    }
    Ok(())
}

/// Waits until the desktop has done all that was written. The callback sets `is_synced`.
pub async fn sync<S: Dispatch<WlCallback, ()> + 'static>(
    conn: &Connection,
    socket: &AsyncFd<UnixStream>,
    queue: &mut EventQueue<S>,
    seen: &mut S,
    is_synced: fn(&mut S) -> &mut bool,
) -> Result<(), String> {
    *is_synced(seen) = false;
    conn.display().sync(&queue.handle(), ());
    while !*is_synced(seen) {
        flush(conn)?;
        step(conn, socket, queue, seen).await?;
    }
    Ok(())
}

pub struct Output {
    pub name: u32,
    pub output: WlOutput,
    xdg: Option<ZxdgOutputV1>,
    /// Where it is, with its scaling counted.
    pub screen: ScreenRect,
}

#[derive(Default)]
pub struct Screens {
    places: Option<ZxdgOutputManagerV1>,
    pub outputs: Vec<Output>,
}

impl Screens {
    /// Takes what is new on the desktop, if it is for this.
    pub fn add<S>(
        &mut self,
        registry: &WlRegistry,
        name: u32,
        interface: &str,
        version: u32,
        qh: &QueueHandle<S>,
    ) where
        S: Dispatch<WlOutput, ()> + Dispatch<ZxdgOutputManagerV1, ()> + 'static,
        S: Dispatch<ZxdgOutputV1, u32>,
    {
        match interface {
            "zxdg_output_manager_v1" => {
                self.places = Some(registry.bind(name, version.min(3), qh, ()));
            }
            "wl_output" => self.outputs.push(Output {
                name,
                output: registry.bind(name, 1, qh, ()),
                xdg: None,
                screen: ScreenRect {
                    x: 0,
                    y: 0,
                    width: 0,
                    height: 0,
                },
            }),
            _ => return,
        }
        // Asks where the screens are, as far as nobody has asked yet.
        let Some(places) = &self.places else {
            return;
        };
        for o in self.outputs.iter_mut().filter(|o| o.xdg.is_none()) {
            o.xdg = Some(places.get_xdg_output(&o.output, qh, o.name));
        }
    }

    /// Whether the desktop says where they are.
    pub fn are_told(&self) -> bool {
        self.places.is_some()
    }

    pub fn remove(&mut self, name: u32) {
        for gone in self.outputs.extract_if(.., |o| o.name == name) {
            gone.xdg.inspect(ZxdgOutputV1::destroy);
        }
    }

    pub fn told(&mut self, name: u32, event: &zxdg_output_v1::Event) {
        let Some(output) = self.outputs.iter_mut().find(|o| o.name == name) else {
            return;
        };
        let screen = &mut output.screen;
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => (screen.x, screen.y) = (*x, *y),
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                let size = |n: &i32| u32::try_from(*n).unwrap_or(0);
                (screen.width, screen.height) = (size(width), size(height));
            }
            _ => {}
        }
    }

    pub fn rects(&self) -> Vec<ScreenRect> {
        self.outputs.iter().map(|o| o.screen).collect()
    }
}
