// SPDX-License-Identifier: GPL-3.0-only
//! Files and folders that somebody drags over the window, and lets go there. winit tells of them on a
//! Mac and on X11, but not where they are: that we ask ourselves. On Wayland it tells nothing, so there we listen ourselves, on
//! the connection that the window has already.
use slint::winit_030::winit::{event::WindowEvent, window::Window};
use std::path::PathBuf;

pub enum Held {
    /// Where, in the window. `None`: ask `place`.
    Over(Option<(f32, f32)>),
    Gone,
    /// Let go. X11 and a Mac say it once for each file.
    Dropped(Vec<PathBuf>),
}

/// What winit knows.
pub fn heard(event: &WindowEvent) -> Option<Held> {
    match event {
        WindowEvent::HoveredFile(_) => Some(Held::Over(None)),
        WindowEvent::HoveredFileCancelled => Some(Held::Gone),
        WindowEvent::DroppedFile(path) => Some(Held::Dropped(vec![path.clone()])),
        _ => None,
    }
}

/// Where the pointer is. X11 says this at any time, also during a drag. Wayland does not.
#[cfg(target_os = "linux")]
pub fn place(window: &Window) -> Option<(f32, f32)> {
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use x11rb::{protocol::xproto::ConnectionExt, rust_connection::RustConnection};
    thread_local!(static X: Option<RustConnection> = x11rb::connect(None).ok().map(|x| x.0));
    let RawWindowHandle::Xlib(handle) = window.window_handle().ok()?.as_raw() else {
        return None;
    };
    let ask = |x: &RustConnection| x.query_pointer(handle.window as u32).ok()?.reply().ok();
    let at = X.with(|x| x.as_ref().and_then(ask))?;
    let scale = window.scale_factor() as f32;
    Some((f32::from(at.win_x) / scale, f32::from(at.win_y) / scale))
}

/// A Mac says it at any time, too.
#[cfg(target_os = "macos")]
pub fn place(window: &Window) -> Option<(f32, f32)> {
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    objc2::MainThreadMarker::new()?;
    let RawWindowHandle::AppKit(handle) = window.window_handle().ok()?.as_raw() else {
        return None;
    };
    // SAFETY: winit gives its view, which lives as long as `window`, and this is the main thread.
    let view: &objc2_app_kit::NSView = unsafe { handle.ns_view.cast().as_ref() };
    let at = view.window()?.mouseLocationOutsideOfEventStream();
    let at = view.convertPoint_fromView(at, None);
    let y = if view.isFlipped() {
        at.y
    } else {
        view.bounds().size.height - at.y
    };
    Some((at.x as f32, y as f32))
}

#[cfg(target_os = "linux")]
pub use wayland::Listener;

#[cfg(target_os = "linux")]
mod wayland {
    use super::Held;
    use slint::winit_030::winit::raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
    use slint::winit_030::winit::window::Window;
    use std::io::{self, Read, Write};
    use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    use std::thread::JoinHandle;
    use wayland_client::backend::{Backend, WaylandError};
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::{
        wl_data_device::{self, WlDataDevice},
        wl_data_device_manager::{DndAction, WlDataDeviceManager},
        wl_data_offer::{self, WlDataOffer},
        wl_registry::{self, WlRegistry},
        wl_seat::WlSeat,
    };
    use wayland_client::{
        Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop,
        event_created_child,
    };

    const LIST: &str = "text/uri-list";
    /// How long the other program may take for the names, and how many bytes they may have.
    const NAMES_WAIT_MS: i32 = 5000;
    const MAX_NAMES: usize = 4 << 20;

    /// Listens in a thread of its own, and ends when it is dropped: before the window closes its connection.
    pub struct Listener {
        /// A byte: the focus came or went. Closed: stop.
        line: Option<UnixStream>,
        thread: Option<JoinHandle<()>>,
    }

    impl Listener {
        /// `None`: this is not Wayland, or it has no drags.
        pub fn start(window: &Window, tell: impl Fn(Held) + Send + 'static) -> Option<Self> {
            let RawDisplayHandle::Wayland(handle) = window.display_handle().ok()?.as_raw() else {
                return None;
            };
            // SAFETY: the window closes this connection after its event loop, and `drop` waits for the
            // thread before that.
            let backend = unsafe { Backend::from_foreign_display(handle.display.as_ptr().cast()) };
            let (line, window) = UnixStream::pair().ok()?;
            let thread = std::thread::spawn(move || {
                // Without drags the buttons still work.
                let _ = listen(&Connection::from_backend(backend), tell, window);
            });
            Some(Self {
                line: Some(line),
                thread: Some(thread),
            })
        }

        pub fn focus_changed(&self) {
            let _ = self.line.as_ref().map(|mut line| line.write(&[0]));
        }
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            self.line.take();
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn listen(
        connection: &Connection,
        tell: impl Fn(Held) + Send + 'static,
        window: UnixStream,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (globals, mut queue): (_, EventQueue<Drags>) = registry_queue_init(connection)?;
        let new = queue.handle();
        let manager: WlDataDeviceManager = globals.bind(&new, 3..=3, ())?;
        let seat: WlSeat = globals.bind(&new, 1..=1, ())?;
        let mut device = manager.get_data_device(&seat, &new, ());
        let mut is_old = false;
        let mut drags = Drags {
            tell: Box::new(tell),
            connection: connection.clone(),
            window,
            held: None,
        };
        loop {
            // The clipboard of the window has such a device too, and GNOME tells only one of them of a
            // drag: the newest one, until the focus changes.
            if is_old && drags.held.is_none() {
                device.release();
                device = manager.get_data_device(&seat, &new, ());
                is_old = false;
            }
            queue.dispatch_pending(&mut drags)?;
            connection.flush()?;
            let Some(reading) = connection.prepare_read() else {
                continue;
            };
            let fd = reading.connection_fd();
            let fds = [(fd, libc::POLLIN), (drags.window.as_fd(), libc::POLLIN)];
            if wait_for(fds, -1)?[1] {
                drop(reading);
                if drags.window.read(&mut [0; 64])? == 0 {
                    return Ok(());
                }
                is_old = true;
                continue;
            }
            match reading.read() {
                // The window has read it already.
                Err(WaylandError::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {}
                read => drop(read?),
            }
        }
    }

    /// Which of them have what is asked for, or have ended. None: the time is over.
    fn wait_for<const N: usize>(fds: [(BorrowedFd<'_>, i16); N], ms: i32) -> io::Result<[bool; N]> {
        let mut polls = fds.map(|(fd, events)| libc::pollfd {
            fd: fd.as_raw_fd(),
            events,
            revents: 0,
        });
        // SAFETY: `polls` are that many, and their files stay open meanwhile.
        while unsafe { libc::poll(polls.as_mut_ptr(), N as libc::nfds_t, ms) } < 0 {
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(e);
            }
        }
        Ok(polls.map(|poll| poll.revents != 0))
    }

    struct Drags {
        tell: Box<dyn Fn(Held) + Send>,
        connection: Connection,
        window: UnixStream,
        /// What hangs over the window, if it has files, and the number of its coming.
        held: Option<(WlDataOffer, u32)>,
    }

    /// What is known of an offer.
    #[derive(Default)]
    struct Offer {
        has_list: AtomicBool,
        /// Both sides agree on it. To finish without that would end the connection, and so the window.
        is_copy: AtomicBool,
    }

    impl Drags {
        fn leave(&mut self) {
            if let Some((offer, _)) = self.held.take() {
                offer.destroy();
                (self.tell)(Held::Gone);
            }
        }

        /// Says yes to files. With each step again: what the program that they come from said about its own
        /// window before may arrive after the first yes.
        fn accept(&self, x: f64, y: f64) {
            let Some((offer, serial)) = &self.held else {
                return;
            };
            offer.accept(*serial, Some(LIST.into()));
            offer.set_actions(DndAction::Copy, DndAction::Copy);
            (self.tell)(Held::Over(Some((x as f32, y as f32))));
        }

        /// The files of an offer. The other program writes their names into a pipe.
        fn names(&self, offer: &WlDataOffer) -> io::Result<Vec<PathBuf>> {
            let (mut reader, writer) = io::pipe()?;
            offer.receive(LIST.into(), writer.as_fd());
            self.connection.flush().map_err(io::Error::other)?;
            drop(writer);
            let mut list = Vec::new();
            loop {
                // Of the window only its end counts here.
                let fds = [(reader.as_fd(), libc::POLLIN), (self.window.as_fd(), 0)];
                match wait_for(fds, NAMES_WAIT_MS)? {
                    [true, false] if list.len() < MAX_NAMES => {}
                    _ => return Err(io::ErrorKind::TimedOut.into()),
                }
                let mut part = [0; 4096];
                match reader.read(&mut part)? {
                    0 => return Ok(paths(&String::from_utf8_lossy(&list))),
                    n => list.extend(&part[..n]),
                }
            }
        }
    }

    /// `text/uri-list`: one in each line, and lines with `#` are remarks.
    fn paths(list: &str) -> Vec<PathBuf> {
        list.lines().filter_map(crate::chooser::path).collect()
    }

    impl Dispatch<WlDataDevice, ()> for Drags {
        fn event(
            drags: &mut Self,
            _: &WlDataDevice,
            event: wl_data_device::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match event {
                wl_data_device::Event::Enter {
                    serial, x, y, id, ..
                } => {
                    drags.leave();
                    let Some(offer) = id else { return };
                    let has_list = |offer: &Offer| offer.has_list.load(Relaxed);
                    if offer.data().is_some_and(has_list) {
                        drags.held = Some((offer, serial));
                        drags.accept(x, y);
                    } else {
                        offer.destroy();
                    }
                }
                wl_data_device::Event::Motion { x, y, .. } => drags.accept(x, y),
                wl_data_device::Event::Leave => drags.leave(),
                wl_data_device::Event::Drop => {
                    let Some((offer, _)) = drags.held.take() else {
                        return;
                    };
                    let names = drags.names(&offer);
                    let is_copy = |offer: &Offer| offer.is_copy.load(Relaxed);
                    if names.is_ok() && offer.data().is_some_and(is_copy) {
                        offer.finish();
                    }
                    offer.destroy();
                    (drags.tell)(Held::Dropped(names.unwrap_or_default()));
                }
                // What was copied. That is not for us.
                wl_data_device::Event::Selection { id: Some(offer) } => offer.destroy(),
                _ => {}
            }
        }

        event_created_child!(Drags, WlDataDevice, [
            wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, Offer::default()),
        ]);
    }

    impl Dispatch<WlDataOffer, Offer> for Drags {
        fn event(
            _: &mut Self,
            _: &WlDataOffer,
            event: wl_data_offer::Event,
            offer: &Offer,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match event {
                wl_data_offer::Event::Offer { mime_type } if mime_type == LIST => {
                    offer.has_list.store(true, Relaxed);
                }
                wl_data_offer::Event::Action { dnd_action } => {
                    let is_copy = dnd_action == WEnum::Value(DndAction::Copy);
                    offer.is_copy.store(is_copy, Relaxed);
                }
                _ => {}
            }
        }
    }

    impl Dispatch<WlRegistry, GlobalListContents> for Drags {
        fn event(
            _: &mut Self,
            _: &WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    delegate_noop!(Drags: ignore WlSeat);
    delegate_noop!(Drags: WlDataDeviceManager);

    #[test]
    fn a_list_of_dropped_files() {
        let list = "# a remark\r\nfile:///a/b%20c\r\nhttps://example.org/\r\nfile:///photos\r\n";
        assert_eq!(paths(list), ["/a/b c", "/photos"].map(PathBuf::from));
        assert!(paths("").is_empty());
    }
}
