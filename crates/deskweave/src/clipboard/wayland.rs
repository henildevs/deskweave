// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: linux/wlclip.js

use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::rc::Rc;
use std::sync::atomic::Ordering::Relaxed;

use log::{debug, warn};
use tokio::io::unix::AsyncFd;
use wayland_client::backend::WaylandError;
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, delegate_noop};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::{self, ExtDataControlOfferV1},
    ext_data_control_source_v1::{self, ExtDataControlSourceV1},
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1::{self, ZwlrDataControlDeviceV1},
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
    zwlr_data_control_offer_v1::{self, ZwlrDataControlOfferV1},
    zwlr_data_control_source_v1::{self, ZwlrDataControlSourceV1},
};

use super::{Change, MAX_TEXT_BYTES, SharedImageConfig, Tasks, is_kde_password_hint_value};

const KDE_PASSWORD_HINT_MIME: &str = "x-kde-passwordManagerHint";
const HINT_MAX_BYTES: usize = 64;

pub const TEXT_MIME_PRIORITY: &[&str] = &["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];
pub const IMAGE_PNG_MIME: &str = "image/png";

/// Chooses the best text MIME type from an offer's advertised list.
pub fn choose_text_mime(mimes: &[String]) -> Option<&'static str> {
    TEXT_MIME_PRIORITY
        .iter()
        .copied()
        .find(|candidate| mimes.iter().any(|m| m == candidate))
}

/// Returns whether the offer advertises any text MIME type (text wins over images).
pub fn has_any_text_mime(mimes: &[String]) -> bool {
    choose_text_mime(mimes).is_some()
        || mimes
            .iter()
            .any(|m| m.starts_with("text/") || m == "STRING" || m == "TEXT")
}

/// Returns whether an offer should be read as `image/png` (no text type present).
pub fn should_read_image_png(mimes: &[String]) -> bool {
    !has_any_text_mime(mimes) && mimes.iter().any(|m| m == IMAGE_PNG_MIME)
}

enum Protocol {
    Ext {
        manager: ExtDataControlManagerV1,
        device: ExtDataControlDeviceV1,
        source: Option<ExtDataControlSourceV1>,
    },
    Wlr {
        manager: ZwlrDataControlManagerV1,
        device: ZwlrDataControlDeviceV1,
        source: Option<ZwlrDataControlSourceV1>,
    },
}

enum PendingOffer {
    Ext(ExtDataControlOfferV1, Vec<String>),
    Wlr(ZwlrDataControlOfferV1, Vec<String>),
}

impl PendingOffer {
    fn mimes(&self) -> &[String] {
        match self {
            Self::Ext(_, m) | Self::Wlr(_, m) => m,
        }
    }

    fn receive(&self, mime: String, fd: &OwnedFd) {
        match self {
            Self::Ext(offer, _) => offer.receive(mime, fd.as_fd()),
            Self::Wlr(offer, _) => offer.receive(mime, fd.as_fd()),
        }
    }

    fn destroy(self) {
        match self {
            Self::Ext(offer, _) => offer.destroy(),
            Self::Wlr(offer, _) => offer.destroy(),
        }
    }
}

/// What we bound from the compositor's registry.
#[derive(Default)]
struct Globals {
    seat: Option<wl_seat::WlSeat>,
    ext_manager: Option<ExtDataControlManagerV1>,
    wlr_manager: Option<ZwlrDataControlManagerV1>,
}

enum OwnedSelection {
    Text(String),
    ImagePng(Rc<Vec<u8>>),
}

struct RuntimeState {
    globals: Globals,
    /// Offers introduced by `data_offer` before `selection` or `primary_selection` claims them.
    ext_offers: Vec<(ExtDataControlOfferV1, Vec<String>)>,
    wlr_offers: Vec<(ZwlrDataControlOfferV1, Vec<String>)>,
    /// Latest selection offer waiting to be read by `next_change`.
    pending_selection: Option<PendingOffer>,
    /// Current selection we own (served via `send(mime, fd)`).
    owned: Option<OwnedSelection>,
    /// Ready outgoing selections that were cancelled (unused queue placeholder).
    finished: bool,
    /// The clipboard was emptied, and `next_change` has not told it yet.
    is_cleared: bool,
    /// Our content on its way to programs that asked for it.
    writes: Tasks,
}

impl RuntimeState {
    fn new(writes: Tasks) -> Self {
        Self {
            globals: Globals::default(),
            ext_offers: Vec::new(),
            wlr_offers: Vec::new(),
            pending_selection: None,
            owned: None,
            finished: false,
            is_cleared: false,
            writes,
        }
    }

    fn take_ext_offer(&mut self, offer: &ExtDataControlOfferV1) -> Option<Vec<String>> {
        let idx = self.ext_offers.iter().position(|(o, _)| o == offer)?;
        Some(self.ext_offers.swap_remove(idx).1)
    }

    fn take_wlr_offer(&mut self, offer: &ZwlrDataControlOfferV1) -> Option<Vec<String>> {
        let idx = self.wlr_offers.iter().position(|(o, _)| o == offer)?;
        Some(self.wlr_offers.swap_remove(idx).1)
    }

    fn set_pending_selection(&mut self, next: Option<PendingOffer>) {
        if let Some(prev) = self.pending_selection.take() {
            prev.destroy();
        }
        self.is_cleared = next.is_none();
        self.pending_selection = next;
    }
}

pub struct WaylandBackend {
    // Declared before `conn` so epoll deregisters before `conn` closes the display socket.
    async_fd: AsyncFd<RawFd>,
    conn: Connection,
    queue: EventQueue<RuntimeState>,
    qh: QueueHandle<RuntimeState>,
    protocol: Protocol,
    image_cfg: SharedImageConfig,
    state: RuntimeState,
    has_told_end: bool,
}

impl WaylandBackend {
    pub fn open(image_cfg: SharedImageConfig, writes: Tasks) -> Result<Self, String> {
        let conn =
            Connection::connect_to_env().map_err(|e| format!("Wayland connect failed: {e}"))?;
        // One queue for everything. An event that is never dispatched keeps its queue alive, so a
        // second queue only for the start would leak each time.
        let mut queue: EventQueue<RuntimeState> = conn.new_event_queue();
        let qh = queue.handle();
        let _registry = conn.display().get_registry(&qh, ());

        let mut state = RuntimeState::new(writes);
        queue
            .roundtrip(&mut state)
            .map_err(|e| format!("Wayland registry roundtrip failed: {e}"))?;
        let globals = &state.globals;
        let seat = globals
            .seat
            .as_ref()
            .ok_or_else(|| "no wl_seat advertised by Wayland compositor".to_owned())?;

        // Choose ext-data-control-v1 first, then zwlr_data_control_manager_v1 (version >= 2).
        let protocol = if let Some(manager) = globals.ext_manager.clone() {
            let device = manager.get_data_device(seat, &qh, ());
            Protocol::Ext {
                manager,
                device,
                source: None,
            }
        } else if let Some(manager) = globals.wlr_manager.clone() {
            let device = manager.get_data_device(seat, &qh, ());
            Protocol::Wlr {
                manager,
                device,
                source: None,
            }
        } else {
            return Err("compositor lacks ext/wlr data-control protocol".to_owned());
        };

        let _ = conn.flush();
        let raw_fd = conn.as_fd().as_raw_fd();
        // SAFETY: it borrows the display socket owned by `conn`, and `async_fd` is declared
        // before `conn` in `WaylandBackend` so epoll deregisters before `conn` closes it.
        let async_fd = unsafe { AsyncFd::register(raw_fd) }
            .map_err(|e| format!("AsyncFd registration failed: {e}"))?;

        let mut backend = Self {
            async_fd,
            conn,
            queue,
            qh,
            protocol,
            image_cfg,
            state,
            has_told_end: false,
        };
        // Consume the initial selection event that data-control sends on bind so enabling
        // sync matches X11 and macOS by reacting only to changes made afterwards.
        if let Err(e) = backend.queue.roundtrip(&mut backend.state) {
            return Err(format!("Wayland initial roundtrip failed: {e}"));
        }
        backend.state.set_pending_selection(None);
        Ok(backend)
    }

    pub fn backend_name(&self) -> &'static str {
        match self.protocol {
            Protocol::Ext { .. } => "wayland-ext",
            Protocol::Wlr { .. } => "wayland-wlr",
        }
    }

    /// If the connection ends, the last change is an empty clipboard.
    pub async fn next_change(&mut self) -> Change {
        loop {
            if let Some(offer) = self.state.pending_selection.take() {
                return self.read_offer(offer).await;
            }
            if self.has_told_end {
                return std::future::pending().await;
            }
            self.has_told_end = self.state.finished;
            if std::mem::take(&mut self.state.is_cleared) || self.state.finished {
                return Change::empty();
            }

            if let Err(e) = self.queue.dispatch_pending(&mut self.state) {
                warn!("clipboard: Wayland dispatch failed: {e}");
                self.state.finished = true;
                continue;
            }
            let _ = self.conn.flush();
            if self.state.pending_selection.is_some() || self.state.is_cleared {
                continue;
            }

            if let Err(e) = self.read_events().await {
                warn!("clipboard: Wayland read failed: {e}");
                self.state.finished = true;
            }
        }
    }

    async fn read_events(&mut self) -> io::Result<()> {
        loop {
            let Some(guard) = self.conn.prepare_read() else {
                self.queue
                    .dispatch_pending(&mut self.state)
                    .map_err(|e| io::Error::other(e.to_string()))?;
                return Ok(());
            };
            let mut ready = self.async_fd.readable().await?;
            match guard.read() {
                Ok(_) => {
                    self.queue
                        .dispatch_pending(&mut self.state)
                        .map_err(|e| io::Error::other(e.to_string()))?;
                    return Ok(());
                }
                Err(WaylandError::Io(e)) if e.kind() == ErrorKind::WouldBlock => {
                    ready.clear_ready();
                }
                Err(e) => return Err(io::Error::other(e.to_string())),
            }
        }
    }

    async fn read_offer(&mut self, offer: PendingOffer) -> Change {
        let mimes = offer.mimes();
        let has_hint = mimes.iter().any(|m| m == KDE_PASSWORD_HINT_MIME);
        let text_mime = choose_text_mime(mimes);
        let max_image_bytes = self.image_cfg.load(Relaxed);
        let read_image = text_mime.is_none() && max_image_bytes > 0 && should_read_image_png(mimes);
        if text_mime.is_none() && !read_image {
            offer.destroy();
            return Change {
                concealed: has_hint,
                ..Change::default()
            };
        }

        let mut concealed = false;
        if has_hint && let Ok((rfd, wfd)) = make_nonblock_pipe() {
            offer.receive(KDE_PASSWORD_HINT_MIME.to_owned(), &wfd);
            let _ = self.conn.flush();
            drop(wfd);
            if let Ok(Some(bytes)) = self.read_pipe_while_dispatching(rfd, HINT_MAX_BYTES).await {
                concealed = is_kde_password_hint_value(&bytes);
            }
        }

        let Ok((rfd, wfd)) = make_nonblock_pipe() else {
            offer.destroy();
            return Change::default();
        };
        let (mime, max_bytes) = if let Some(m) = text_mime {
            (m, MAX_TEXT_BYTES)
        } else {
            (IMAGE_PNG_MIME, max_image_bytes)
        };
        offer.receive(mime.to_owned(), &wfd);
        let _ = self.conn.flush();
        drop(wfd);
        offer.destroy();

        let res = self.read_pipe_while_dispatching(rfd, max_bytes).await;
        if text_mime.is_some() {
            let text = match res {
                Ok(Some(bytes)) => String::from_utf8(bytes).ok(),
                Ok(None) => {
                    debug!(
                        "clipboard: skipped oversized Wayland selection (over {MAX_TEXT_BYTES} bytes)"
                    );
                    None
                }
                Err(e) => {
                    debug!("clipboard: Wayland offer pipe read error: {e}");
                    None
                }
            };
            Change {
                text,
                image_png: None,
                concealed,
                ..Change::default()
            }
        } else {
            let image_png = match res {
                Ok(Some(bytes)) => Some(bytes),
                Ok(None) => {
                    debug!(
                        "clipboard: skipped oversized Wayland image selection (over {max_bytes} bytes)"
                    );
                    None
                }
                Err(e) => {
                    debug!("clipboard: Wayland image offer pipe read error: {e}");
                    None
                }
            };
            Change {
                text: None,
                image_png,
                concealed,
                ..Change::default()
            }
        }
    }

    async fn read_pipe_while_dispatching(
        &mut self,
        fd: OwnedFd,
        max_bytes: usize,
    ) -> io::Result<Option<Vec<u8>>> {
        // SAFETY: `fd` is an OwnedFd whose descriptor stays valid and exclusively owned by
        // `AsyncFd` for its entire lifetime.
        let async_fd =
            unsafe { AsyncFd::register_with_interest(fd, tokio::io::Interest::READABLE) }?;
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            tokio::select! {
                ready = async_fd.readable() => {
                    let mut guard = ready?;
                    let raw_fd = async_fd.get_ref().as_raw_fd();
                    loop {
                        // SAFETY: `raw_fd` is a valid non-blocking pipe owned by `async_fd` and
                        // `chunk` is writable stack memory of length 8192.
                        let n = unsafe { libc::read(raw_fd, chunk.as_mut_ptr().cast(), chunk.len()) };
                        if n > 0 {
                            let n = n as usize;
                            if buf.len().saturating_add(n) > max_bytes {
                                return Ok(None);
                            }
                            buf.extend_from_slice(&chunk[..n]);
                            continue;
                        }
                        if n == 0 {
                            return Ok(Some(buf));
                        }
                        let err = io::Error::last_os_error();
                        match err.kind() {
                            ErrorKind::Interrupted => continue,
                            ErrorKind::WouldBlock => {
                                guard.clear_ready();
                                break;
                            }
                            _ => return Err(err),
                        }
                    }
                }
                res = self.read_events(), if !self.state.finished => {
                    if let Err(e) = res {
                        warn!("clipboard: Wayland read failed during offer read: {e}");
                        self.state.finished = true;
                        return Err(e);
                    }
                    let _ = self.conn.flush();
                }
            }
        }
    }

    pub fn has_ended(&self) -> bool {
        self.state.finished
    }

    pub fn set_text(&mut self, text: &str) {
        self.state.owned = Some(OwnedSelection::Text(text.to_owned()));
        self.set_selection_mimes(TEXT_MIME_PRIORITY);
    }

    pub fn set_image(&mut self, png: Rc<Vec<u8>>) {
        self.state.owned = Some(OwnedSelection::ImagePng(png));
        self.set_selection_mimes(&[IMAGE_PNG_MIME]);
    }

    fn set_selection_mimes(&mut self, mimes: &[&str]) {
        match self.protocol {
            Protocol::Ext {
                ref manager,
                ref device,
                ref mut source,
            } => {
                let src = manager.create_data_source(&self.qh, ());
                for mime in mimes {
                    src.offer((*mime).to_owned());
                }
                device.set_selection(Some(&src));
                // Not before: the clipboard would be empty for a moment.
                if let Some(old) = source.replace(src) {
                    old.destroy();
                }
            }
            Protocol::Wlr {
                ref manager,
                ref device,
                ref mut source,
            } => {
                let src = manager.create_data_source(&self.qh, ());
                for mime in mimes {
                    src.offer((*mime).to_owned());
                }
                device.set_selection(Some(&src));
                // Not before: the clipboard would be empty for a moment.
                if let Some(old) = source.replace(src) {
                    old.destroy();
                }
            }
        }
        let _ = self.conn.flush();
    }
}

fn make_nonblock_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: `fds` is a valid mutable array of two `c_int` values for `pipe2`.
    let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `pipe2` succeeded and returned two freshly created, exclusively owned fds.
    let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    // SAFETY: `fds[1]` is the write end returned by `pipe2`, exclusively owned here.
    let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    Ok((read_fd, write_fd))
}

fn spawn_pipe_writer(writes: &Tasks, fd: OwnedFd, bytes: Vec<u8>) {
    // Set O_NONBLOCK on the compositor-supplied write fd before registering with AsyncFd.
    let raw_fd = fd.as_raw_fd();
    // SAFETY: `raw_fd` is a valid pipe fd exclusively owned by `fd`.
    let flags = unsafe { libc::fcntl(raw_fd, libc::F_GETFL) };
    if flags >= 0 {
        // SAFETY: Preserving existing flags and enabling O_NONBLOCK on our owned fd.
        let _ = unsafe { libc::fcntl(raw_fd, libc::F_SETFL, flags | libc::O_NONBLOCK) };
    }

    writes.spawn(async move {
        // SAFETY: `fd` is an OwnedFd whose descriptor stays valid and exclusively owned by
        // `AsyncFd` for its entire lifetime.
        let Ok(async_fd) =
            (unsafe { AsyncFd::register_with_interest(fd, tokio::io::Interest::WRITABLE) })
        else {
            return;
        };
        let mut offset = 0usize;
        while offset < bytes.len() {
            let Ok(mut guard) = async_fd.writable().await else {
                return;
            };
            let raw = async_fd.get_ref().as_raw_fd();
            let remaining = &bytes[offset..];
            // SAFETY: `raw` is a valid non-blocking pipe owned by `async_fd`, and `remaining` is a
            // valid readable slice.
            let n = unsafe { libc::write(raw, remaining.as_ptr().cast(), remaining.len()) };
            if n > 0 {
                offset += n as usize;
                continue;
            }
            if n == 0 {
                return;
            }
            let err = io::Error::last_os_error();
            match err.kind() {
                ErrorKind::Interrupted => continue,
                ErrorKind::WouldBlock => guard.clear_ready(),
                _ => return,
            }
        }
    });
}

impl Dispatch<wl_registry::WlRegistry, ()> for RuntimeState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            let globals = &mut state.globals;
            match interface.as_str() {
                "wl_seat" if globals.seat.is_none() => {
                    globals.seat = Some(registry.bind::<wl_seat::WlSeat, _, _>(name, 1, qh, ()));
                }
                "ext_data_control_manager_v1" if globals.ext_manager.is_none() => {
                    globals.ext_manager =
                        Some(registry.bind::<ExtDataControlManagerV1, _, _>(name, 1, qh, ()));
                }
                "zwlr_data_control_manager_v1" if globals.wlr_manager.is_none() && version >= 2 => {
                    globals.wlr_manager =
                        Some(registry.bind::<ZwlrDataControlManagerV1, _, _>(name, 2, qh, ()));
                }
                _ => {}
            }
        }
    }
}

delegate_noop!(RuntimeState: ignore wl_seat::WlSeat);
delegate_noop!(RuntimeState: ignore ExtDataControlManagerV1);
delegate_noop!(RuntimeState: ignore ZwlrDataControlManagerV1);

// --- ext-data-control-v1 handlers ---

impl Dispatch<ExtDataControlDeviceV1, ()> for RuntimeState {
    fn event(
        state: &mut Self,
        _proxy: &ExtDataControlDeviceV1,
        event: ext_data_control_device_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_device_v1::Event::DataOffer { id } => {
                state.ext_offers.push((id, Vec::new()));
            }
            ext_data_control_device_v1::Event::Selection { id } => {
                let pending = id.map(|offer| {
                    let mimes = state.take_ext_offer(&offer).unwrap_or_default();
                    PendingOffer::Ext(offer, mimes)
                });
                state.set_pending_selection(pending);
            }
            ext_data_control_device_v1::Event::PrimarySelection { id: Some(offer) } => {
                let _ = state.take_ext_offer(&offer);
                offer.destroy();
            }
            ext_data_control_device_v1::Event::Finished => {
                state.finished = true;
            }
            _ => {}
        }
    }

    wayland_client::event_created_child!(RuntimeState, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ExtDataControlOfferV1, ()> for RuntimeState {
    fn event(
        state: &mut Self,
        proxy: &ExtDataControlOfferV1,
        event: ext_data_control_offer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_data_control_offer_v1::Event::Offer { mime_type } = event
            && let Some((_, mimes)) = state.ext_offers.iter_mut().find(|(o, _)| o == proxy)
        {
            mimes.push(mime_type);
        }
    }
}

impl Dispatch<ExtDataControlSourceV1, ()> for RuntimeState {
    fn event(
        state: &mut Self,
        proxy: &ExtDataControlSourceV1,
        event: ext_data_control_source_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_source_v1::Event::Send { mime_type, fd } => match state.owned {
                Some(OwnedSelection::Text(ref text))
                    if TEXT_MIME_PRIORITY.contains(&mime_type.as_str()) =>
                {
                    spawn_pipe_writer(&state.writes, fd, text.as_bytes().to_vec());
                }
                Some(OwnedSelection::ImagePng(ref png)) if mime_type == IMAGE_PNG_MIME => {
                    spawn_pipe_writer(&state.writes, fd, png.to_vec());
                }
                _ => {}
            },
            ext_data_control_source_v1::Event::Cancelled => {
                proxy.destroy();
            }
            _ => {}
        }
    }
}

// --- wlr-data-control-v1 handlers ---

impl Dispatch<ZwlrDataControlDeviceV1, ()> for RuntimeState {
    fn event(
        state: &mut Self,
        _proxy: &ZwlrDataControlDeviceV1,
        event: zwlr_data_control_device_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_data_control_device_v1::Event::DataOffer { id } => {
                state.wlr_offers.push((id, Vec::new()));
            }
            zwlr_data_control_device_v1::Event::Selection { id } => {
                let pending = id.map(|offer| {
                    let mimes = state.take_wlr_offer(&offer).unwrap_or_default();
                    PendingOffer::Wlr(offer, mimes)
                });
                state.set_pending_selection(pending);
            }
            zwlr_data_control_device_v1::Event::PrimarySelection { id: Some(offer) } => {
                let _ = state.take_wlr_offer(&offer);
                offer.destroy();
            }
            zwlr_data_control_device_v1::Event::Finished => {
                state.finished = true;
            }
            _ => {}
        }
    }

    wayland_client::event_created_child!(RuntimeState, ZwlrDataControlDeviceV1, [
        zwlr_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ZwlrDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ZwlrDataControlOfferV1, ()> for RuntimeState {
    fn event(
        state: &mut Self,
        proxy: &ZwlrDataControlOfferV1,
        event: zwlr_data_control_offer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_data_control_offer_v1::Event::Offer { mime_type } = event
            && let Some((_, mimes)) = state.wlr_offers.iter_mut().find(|(o, _)| o == proxy)
        {
            mimes.push(mime_type);
        }
    }
}

impl Dispatch<ZwlrDataControlSourceV1, ()> for RuntimeState {
    fn event(
        state: &mut Self,
        proxy: &ZwlrDataControlSourceV1,
        event: zwlr_data_control_source_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_data_control_source_v1::Event::Send { mime_type, fd } => match state.owned {
                Some(OwnedSelection::Text(ref text))
                    if TEXT_MIME_PRIORITY.contains(&mime_type.as_str()) =>
                {
                    spawn_pipe_writer(&state.writes, fd, text.as_bytes().to_vec());
                }
                Some(OwnedSelection::ImagePng(ref png)) if mime_type == IMAGE_PNG_MIME => {
                    spawn_pipe_writer(&state.writes, fd, png.to_vec());
                }
                _ => {}
            },
            zwlr_data_control_source_v1::Event::Cancelled => {
                proxy.destroy();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mime_choice_order() {
        let mimes = |xs: &[&str]| xs.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            choose_text_mime(&mimes(&[
                "text/plain",
                "UTF8_STRING",
                "text/plain;charset=utf-8"
            ])),
            Some("text/plain;charset=utf-8")
        );
        assert_eq!(
            choose_text_mime(&mimes(&["text/plain", "UTF8_STRING"])),
            Some("UTF8_STRING")
        );
        assert_eq!(
            choose_text_mime(&mimes(&["image/png", "text/plain"])),
            Some("text/plain")
        );
        assert_eq!(choose_text_mime(&mimes(&["image/png"])), None);
        assert_eq!(choose_text_mime(&[]), None);
    }

    #[test]
    fn image_mime_selection_prefers_text() {
        let mimes = |xs: &[&str]| xs.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert!(should_read_image_png(&mimes(&["image/png"])));
        assert!(!should_read_image_png(&mimes(&["image/png", "text/plain"])));
        assert!(!should_read_image_png(&mimes(&[
            "image/png",
            "UTF8_STRING"
        ])));
        assert!(!should_read_image_png(&mimes(&[
            "image/png",
            "text/plain;charset=utf-8"
        ])));
        assert!(!should_read_image_png(&mimes(&["image/png", "text/html"])));
        assert!(!should_read_image_png(&mimes(&["text/plain"])));
        assert!(!should_read_image_png(&mimes(&[])));
    }
}
