// SPDX-License-Identifier: GPL-3.0-only
//! Files and folders that somebody drags over the window, and lets go there. winit tells of them on a
//! Mac, on X11 and on Windows, but not where they are: that we ask ourselves. On Wayland it tells nothing, so there we listen ourselves, on
//! the connection that the window has already.
use slint::winit_030::winit::event::WindowEvent;
#[cfg(unix)]
use slint::winit_030::winit::window::Window;
use std::path::PathBuf;

// A Mac and Windows tell of each file by itself, and so never need two of these.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub enum Held {
    /// Where, in the window. `None`: ask `hand`.
    Over(Option<(f32, f32)>),
    Gone,
    /// Let go. The names come later.
    LetGo,
    /// The names of all of them, and how many are not on this computer.
    Dropped(Vec<PathBuf>, usize),
    /// Let go, too: X11, a Mac and Windows say each by itself.
    File(PathBuf),
}

/// The pointer in the window, and the hand.
pub enum Hand {
    Holds(f32, f32),
    /// No button is held any more. A Mac tells of the drop at once, and of a program that died.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    Up,
}

/// What winit knows.
pub fn heard(event: &WindowEvent) -> Option<Held> {
    match event {
        WindowEvent::HoveredFile(_) => Some(Held::Over(None)),
        WindowEvent::HoveredFileCancelled => Some(Held::Gone),
        WindowEvent::DroppedFile(path) => Some(Held::File(path.clone())),
        _ => None,
    }
}

/// X11 says this at any time, also during a drag. Wayland does not.
#[cfg(target_os = "linux")]
pub fn hand(window: &Window) -> Option<Hand> {
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use x11rb::protocol::xproto::{ConnectionExt, KeyButMask};
    use x11rb::rust_connection::RustConnection;
    thread_local!(static X: Option<RustConnection> = x11rb::connect(None).ok().map(|x| x.0));
    let RawWindowHandle::Xlib(handle) = window.window_handle().ok()?.as_raw() else {
        return None;
    };
    let ask = |x: &RustConnection| x.query_pointer(handle.window as u32).ok()?.reply().ok();
    let at = X.with(|x| x.as_ref().and_then(ask))?;
    let buttons = KeyButMask::BUTTON1 | KeyButMask::BUTTON2 | KeyButMask::BUTTON3;
    if !at.mask.intersects(buttons) {
        return Some(Hand::Up);
    }
    let scale = window.scale_factor() as f32;
    let [x, y] = [at.win_x, at.win_y].map(|at| f32::from(at) / scale);
    Some(Hand::Holds(x, y))
}

/// A Mac says it at any time, too.
#[cfg(target_os = "macos")]
pub fn hand(window: &Window) -> Option<Hand> {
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
    Some(Hand::Holds(at.x as f32, y as f32))
}

#[cfg(windows)]
pub use crate::windows_shell::hand;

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
    use std::time::{Duration, Instant};
    use wayland_client::backend::{Backend, ObjectId, WaylandError};
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::{
        wl_data_device::{self, WlDataDevice},
        wl_data_device_manager::{DndAction, WlDataDeviceManager},
        wl_data_offer::{self, WlDataOffer},
        wl_registry::{self, WlRegistry},
        wl_seat::{self, WlSeat},
    };
    use wayland_client::{
        Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop,
        event_created_child,
    };

    const LIST: &str = "text/uri-list";
    /// How long the other program may take for all names, and how many bytes they may have.
    const NAMES_WAIT: Duration = Duration::from_secs(5);
    const MAX_NAMES: usize = 4 << 20;

    /// Listens in a thread of its own, and ends when it is dropped: before the window closes its connection.
    pub struct Listener {
        /// A byte: the focus went away. Closed: stop.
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
            // The window never waits for the thread.
            line.set_nonblocking(true).ok()?;
            let thread = std::thread::spawn(move || {
                // Without drags the buttons still work.
                let _ = listen(&Connection::from_backend(backend), tell, window);
            });
            Some(Self {
                line: Some(line),
                thread: Some(thread),
            })
        }

        pub fn focus_lost(&self) {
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
        // Never released: an offer that is on its way to it would end the connection, and so the window.
        manager.get_data_device(&seat, &new, ());
        let mut drags = Drags {
            tell: Box::new(tell),
            connection: connection.clone(),
            window,
            held: None,
            others: Vec::new(),
            missing: 0,
        };
        loop {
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
                // The clipboard of the window has such a device, too. GNOME tells only the first one in its
                // list of a drag: the newest, and with each new focus the list is turned round. With one
                // of ours at each end it is always ours.
                if drags.missing > 0 {
                    drags.missing -= 1;
                    manager.get_data_device(&seat, &new, ());
                }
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
        held: Option<Over>,
        /// Of the same drag. Most desktops tell each of our devices.
        others: Vec<WlDataOffer>,
        /// So many devices are still to be made, each when the focus goes away.
        missing: u8,
    }

    struct Over {
        offer: WlDataOffer,
        serial: u32,
        /// The one that was told first. What the others hear is the same.
        device: ObjectId,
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
            if let Some(over) = self.held.take() {
                over.offer.destroy();
                (self.tell)(Held::Gone);
            }
            self.others.drain(..).for_each(|offer| offer.destroy());
        }

        /// Says yes to files. With each step again: what the program that they come from said about its own
        /// window before may arrive after the first yes.
        fn accept(&self, x: f64, y: f64) {
            let Some(Over { offer, serial, .. }) = &self.held else {
                return;
            };
            offer.accept(*serial, Some(LIST.into()));
            offer.set_actions(DndAction::Copy, DndAction::Copy);
            (self.tell)(Held::Over(Some((x as f32, y as f32))));
        }

        /// The files of an offer. The other program writes their names into a pipe.
        fn names(&self, offer: &WlDataOffer) -> io::Result<String> {
            let (reader, writer) = io::pipe()?;
            offer.receive(LIST.into(), writer.as_fd());
            self.connection.flush().map_err(io::Error::other)?;
            drop(writer);
            read_all(reader, &self.window, NAMES_WAIT)
        }
    }

    /// All of it in this time, or nothing.
    fn read_all(
        mut reader: io::PipeReader,
        window: &UnixStream,
        time: Duration,
    ) -> io::Result<String> {
        let end = Instant::now() + time;
        let mut list = Vec::new();
        loop {
            let left = end.saturating_duration_since(Instant::now());
            // Of the window only its end counts here.
            let fds = [(reader.as_fd(), libc::POLLIN), (window.as_fd(), 0)];
            match wait_for(fds, left.as_millis() as i32)? {
                [true, false] if !left.is_zero() && list.len() < MAX_NAMES => {}
                _ => return Err(io::ErrorKind::TimedOut.into()),
            }
            let mut part = [0; 4096];
            match reader.read(&mut part)? {
                0 => return Ok(String::from_utf8_lossy(&list).into_owned()),
                n => list.extend(&part[..n]),
            }
        }
    }

    /// The recipient is fixed before anybody waits for the names: the next drag may come meanwhile.
    fn let_go(tell: &dyn Fn(Held), names: impl FnOnce() -> String) {
        tell(Held::LetGo);
        let (files, others) = paths(&names());
        tell(Held::Dropped(files, others));
    }

    /// `text/uri-list`: one in each line, and lines with `#` are remarks. Also how many are no files of
    /// this computer.
    fn paths(list: &str) -> (Vec<PathBuf>, usize) {
        let lines = list.lines().map(str::trim);
        let lines = lines.filter(|line| !line.is_empty() && !line.starts_with('#'));
        let all: Vec<_> = lines.map(crate::chooser::path).collect();
        let others = all.iter().filter(|path| path.is_none()).count();
        (all.into_iter().flatten().collect(), others)
    }

    impl Dispatch<WlDataDevice, ()> for Drags {
        fn event(
            drags: &mut Self,
            device: &WlDataDevice,
            event: wl_data_device::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            let is_first = drags.held.as_ref().is_none_or(|h| h.device == device.id());
            match event {
                wl_data_device::Event::Enter { id: offer, .. } if !is_first => {
                    drags.others.extend(offer);
                }
                wl_data_device::Event::Enter {
                    serial, x, y, id, ..
                } => {
                    drags.leave();
                    let Some(offer) = id else { return };
                    let has_list = |offer: &Offer| offer.has_list.load(Relaxed);
                    if offer.data().is_some_and(has_list) {
                        let device = device.id();
                        drags.held = Some(Over {
                            offer,
                            serial,
                            device,
                        });
                        drags.accept(x, y);
                    } else {
                        offer.destroy();
                    }
                }
                wl_data_device::Event::Motion { x, y, .. } if is_first => drags.accept(x, y),
                wl_data_device::Event::Leave if is_first => drags.leave(),
                wl_data_device::Event::Drop if is_first => {
                    let Some(Over { offer, .. }) = drags.held.take() else {
                        return;
                    };
                    let_go(&drags.tell, || {
                        let names = drags.names(&offer);
                        let is_copy = |offer: &Offer| offer.is_copy.load(Relaxed);
                        if names.is_ok() && offer.data().is_some_and(is_copy) {
                            offer.finish();
                        }
                        offer.destroy();
                        names.unwrap_or_default()
                    });
                    drags.leave();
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

    impl Dispatch<WlSeat, ()> for Drags {
        fn event(
            drags: &mut Self,
            _: &WlSeat,
            event: wl_seat::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            // With a new keyboard the clipboard makes its device anew. After two more of ours, one is at
            // each end again.
            if let wl_seat::Event::Capabilities { .. } = event {
                drags.missing = 2;
            }
        }
    }

    delegate_noop!(Drags: WlDataDeviceManager);

    #[test]
    fn a_list_of_dropped_files() {
        let list = "# a remark\r\nfile:///a/b%20c\r\nhttps://example.org/\r\nfile:///photos\r\n";
        let files = ["/a/b c", "/photos"].map(PathBuf::from).to_vec();
        assert_eq!(paths(list), (files, 1), "one is not on this computer");
        assert_eq!(paths(""), (vec![], 0));
    }

    #[test]
    fn it_is_let_go_before_the_names_come() {
        let said = std::cell::RefCell::new(Vec::new());
        let tell = |held| {
            said.borrow_mut().push(match held {
                Held::LetGo => "let go",
                Held::Dropped(files, 0) if files.len() == 1 => "one file",
                _ => "something else",
            });
        };
        let_go(&tell, || {
            assert_eq!(*said.borrow(), ["let go"]);
            "file:///a".into()
        });
        assert_eq!(*said.borrow(), ["let go", "one file"]);
    }

    /// One byte after the other would hold the thread for hours.
    #[test]
    fn a_list_that_drips_ends_in_time() {
        let (reader, mut writer) = io::pipe().expect("a pipe");
        let (_window, thread) = UnixStream::pair().expect("a pair");
        std::thread::spawn(move || {
            while writer.write_all(b"f").is_ok() {
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let start = Instant::now();
        let read = read_all(reader, &thread, Duration::from_millis(200));
        assert_eq!(read.expect_err("not all").kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}

#[test]
fn a_mac_and_x11_say_what_happens() {
    let file = PathBuf::from("/a");
    let says = |event| match heard(&event) {
        Some(Held::Over(None)) => "over",
        Some(Held::Gone) => "gone",
        Some(Held::File(path)) if path == file => "file",
        Some(_) => "something else",
        None => "",
    };
    assert_eq!(says(WindowEvent::HoveredFile(file.clone())), "over");
    assert_eq!(says(WindowEvent::HoveredFileCancelled), "gone");
    assert_eq!(says(WindowEvent::DroppedFile(file.clone())), "file");
    assert_eq!(says(WindowEvent::Focused(true)), "");
}
