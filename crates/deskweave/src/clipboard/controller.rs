// SPDX-License-Identifier: GPL-3.0-only

//! The daemon's side of the clipboard: settings, the backend task, and the links' events.

use std::cell::{Cell, RefCell};
#[cfg(not(target_os = "macos"))]
use std::pin::pin;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

use deskweave_core::ipc;
use log::{debug, info};
use serde_json::Value;
#[cfg(target_os = "macos")]
use tokio::sync::watch;
use tokio::sync::{mpsc, oneshot};
use tokio::task::{AbortHandle, JoinHandle};
#[cfg(not(target_os = "macos"))]
use tokio::time::Instant;

use super::{Asked, Backend as ClipboardBackend, Tasks};
use crate::clipboard;
use crate::devices::{ClipboardEvent, Registry};
use crate::features;
use crate::few::FewMap;
use crate::identity;
use crate::json::json;
use crate::link::LinkContext;
use crate::packet;
use crate::payload::{self, PayloadError, PayloadLimits, PayloadState};

/// A clipboard manager (GPaste) takes a copied image over at once and offers it with other bytes.
/// Only what is there after this time is sent, so that it is not sent twice.
// ponytail: fixed time; a manager that needs longer, for a huge image, still causes a second copy.
#[cfg(not(target_os = "macos"))]
const IMAGE_SETTLES: Duration = Duration::from_millis(300);

/// A display has so long to answer. Then the rest of Weave goes on, and the clipboard comes later.
#[cfg(target_os = "linux")]
const DISPLAY_ANSWERS: Duration = Duration::from_millis(500);

/// The name of the backend, and why there is none.
struct BackendState(&'static str, Option<String>);

impl BackendState {
    fn of(backend: &ClipboardBackend) -> Self {
        Self(backend.name(), backend.reason().map(str::to_owned))
    }
}

/// So long another program may take to hand over a picture that somebody wants to see.
const READ_AGAIN: Duration = Duration::from_secs(2);

/// What a device sent, with its ID.
enum ClipboardCmd {
    Text(String, String),
    Image(String, Vec<u8>),
    /// Somebody wants to see the picture that is there.
    ReadAgain(Asked),
    /// The device has lost the right to what it sent.
    #[cfg(windows)]
    DropWaiting,
}

pub struct ClipboardController {
    sync: Rc<RefCell<clipboard::Sync>>,
    cfg: Cell<identity::ClipboardConfig>,
    image_cfg: clipboard::SharedImageConfig,
    payload_state: Rc<PayloadState>,
    /// Images on their way in or out.
    transfers: Tasks,
    /// By device, the image that comes in or was the last one. A new one ends it.
    fetches: RefCell<FewMap<String, AbortHandle>>,
    /// Content that a program on this computer is still reading from us (Wayland).
    writes: Tasks,
    backend: Rc<RefCell<BackendState>>,
    cmd_tx: RefCell<Option<mpsc::UnboundedSender<ClipboardCmd>>>,
    #[cfg(target_os = "macos")]
    peer_active_tx: RefCell<Option<watch::Sender<bool>>>,
    reader_task: RefCell<Option<JoinHandle<ClipboardBackend>>>,
    /// Backends that are not used any more, and may wait for a last answer.
    closing: Tasks,
    events_task: RefCell<Option<JoinHandle<()>>>,
}

impl ClipboardController {
    /// Starts handling the links' clipboard events, and the backend if sync is on.
    pub async fn start(
        cfg: identity::ClipboardConfig,
        limits: PayloadLimits,
        link_ctx: &Rc<LinkContext>,
    ) -> Rc<Self> {
        let ctrl = Rc::new(Self::new(cfg, Rc::new(PayloadState::new(limits))));
        ctrl.sync.borrow_mut().changes = link_ctx.registry.borrow().changes.clone();
        if cfg.sync() {
            ctrl.start_backend(link_ctx).await;
        }
        let (tx, mut rx) = mpsc::unbounded_channel();
        link_ctx.registry.borrow_mut().set_clipboard_tx(tx);
        let (this, ctx) = (Rc::clone(&ctrl), Rc::clone(link_ctx));
        *ctrl.events_task.borrow_mut() = Some(crate::task::spawn(async move {
            while let Some(ev) = rx.recv().await {
                this.handle_event(ev, &ctx);
            }
        }));
        ctrl
    }

    pub async fn stop(&self) {
        if let Some(task) = self.events_task.borrow_mut().take() {
            task.abort();
        }
        self.stop_backend().await;
    }

    /// After [`Self::stop`]: waits until the desktop's clipboard is left clean. It can take 1.5 s.
    pub async fn closed(&self) {
        self.closing.done().await;
    }

    pub fn summary(&self) -> ipc::ClipboardStatus {
        let cfg = self.cfg.get();
        ipc::ClipboardStatus {
            sync: cfg.sync(),
            images: cfg.images(),
            backend: self.backend.borrow().0.to_owned(),
        }
    }

    fn new(cfg: identity::ClipboardConfig, payload_state: Rc<PayloadState>) -> Self {
        let max_bytes = clipboard::max_image_bytes_from_mb(cfg.max_image_mb);
        Self {
            sync: Rc::new(RefCell::new(clipboard::Sync::new_with_images(
                cfg.sync(),
                cfg.send_concealed,
                cfg.images(),
                max_bytes,
            ))),
            cfg: Cell::new(cfg),
            image_cfg: Arc::new(AtomicUsize::new(if cfg.images() { max_bytes } else { 0 })),
            payload_state,
            transfers: Tasks::default(),
            fetches: RefCell::default(),
            writes: Tasks::default(),
            backend: Rc::new(RefCell::new(BackendState(
                "none",
                (!cfg.sync()).then(|| "sync off".to_owned()),
            ))),
            cmd_tx: RefCell::new(None),
            #[cfg(target_os = "macos")]
            peer_active_tx: RefCell::new(None),
            reader_task: RefCell::new(None),
            closing: Tasks::default(),
            events_task: RefCell::new(None),
        }
    }

    /// The notes are about images, from the device or to it: they go with the last right to images.
    pub fn drop_notes(&self, registry: &Registry) {
        let mut sync = self.sync.borrow_mut();
        let before = sync.notes.len();
        let images = [features::IMAGES_RECEIVE, features::IMAGES_SEND];
        let shares_images = |id: &str| images.iter().any(|right| registry.allows(id, right));
        sync.notes.retain(|id, _| shares_images(id));
        if sync.notes.len() != before {
            registry.changes.mark(crate::changes::CLIPBOARD);
        }
    }

    /// On Windows what a device sent can wait for seconds, while another program keeps the clipboard open. It goes
    /// with the right.
    #[cfg(windows)]
    pub fn drop_waiting(&self, registry: &Registry) {
        let current = &self.sync.borrow().current;
        let right = match current.kind {
            "image" => features::IMAGES_RECEIVE,
            _ => features::CLIPBOARD_RECEIVE,
        };
        if let Some(device) = &current.device
            && !registry.allows(device, right)
            && let Some(tx) = &*self.cmd_tx.borrow()
        {
            let _ = tx.send(ClipboardCmd::DropWaiting);
        }
    }

    pub fn status_json(&self, registry: &Registry) -> Value {
        let cfg = self.cfg.get();
        let BackendState(backend, reason) = &*self.backend.borrow();
        let mut obj = json!({
            "sync": cfg.sync(),
            "sendConcealed": cfg.send_concealed,
            "images": cfg.images(),
            "maxImageMB": cfg.max_image_mb,
            "backend": backend,
        });
        if *backend == "none"
            && let Some(reason) = reason
            && let Some(map) = obj.as_object_mut()
        {
            map.insert("reason".to_owned(), json!(reason));
        }
        self.drop_notes(registry);
        let sync = self.sync.borrow();
        obj["notes"] = json!(sync.notes.values().collect::<Vec<_>>());
        obj["notesOf"] = json!(sync.notes.keys().collect::<Vec<_>>());
        if cfg.sync() && *backend == "none" {
            obj["why"] = json!("not_possible");
        } else if !sync.notes.is_empty() {
            obj["why"] = json!("image_failed");
        }
        obj["last"] = sync.current_json();
        obj
    }

    pub fn text_from_device(&self, registry: &Registry) -> Option<String> {
        let may = |device: &str| registry.allows(device, features::CLIPBOARD_RECEIVE);
        self.sync.borrow().text_from_device(may)
    }

    /// What was copied last, and the picture if it is one that a device sent, for as long as that device has the
    /// right.
    pub async fn picture_from_device(
        &self,
        registry: &RefCell<Registry>,
    ) -> (Value, Option<Rc<Vec<u8>>>) {
        let may = |id: &str| registry.borrow().allows(id, features::IMAGES_RECEIVE);
        let current = self.sync.borrow().current.clone();
        let mut png = None;
        if self.sync.borrow().has_picture_from_device(may) {
            png = self.sync.borrow().picture.upgrade();
            if png.is_none() {
                png = self.read_again().await.map(Rc::new);
            }
        }
        // Meanwhile something else may have been copied, or the right was taken away.
        let sync = self.sync.borrow();
        let is_still = sync.current == current && sync.has_picture_from_device(may);
        let is_it = |png: &Rc<Vec<u8>>| is_still && clipboard::image_pixels(png) == current.pixels;
        (sync.current_json(), png.filter(is_it))
    }

    /// Asks whoever has the picture now: the system, or a clipboard manager.
    async fn read_again(&self) -> Option<Vec<u8>> {
        let (asked, answer) = oneshot::channel();
        let sent = (self.cmd_tx.borrow().as_ref()?).send(ClipboardCmd::ReadAgain(asked));
        sent.ok()?;
        tokio::time::timeout(READ_AGAIN, answer).await.ok()?.ok()
    }

    async fn start_backend(&self, link_ctx: &Rc<LinkContext>) {
        let runs = |task: &JoinHandle<_>| !task.is_finished();
        if self.reader_task.borrow().as_ref().is_some_and(runs) {
            return;
        }
        #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
        let mut backend = ClipboardBackend::open(Arc::clone(&self.image_cfg), self.writes.clone());
        *self.backend.borrow_mut() = BackendState::of(&backend);
        if !backend.is_there_or_comes() {
            return;
        }

        #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<ClipboardCmd>();
        *self.cmd_tx.borrow_mut() = Some(cmd_tx);

        #[cfg(target_os = "macos")]
        let peer_active_rx = {
            let active = link_ctx.registry.borrow().has_connected_clipboard_peer();
            let (tx, rx) = watch::channel(active);
            *self.peer_active_tx.borrow_mut() = Some(tx);
            rx
        };

        let sync = Rc::clone(&self.sync);
        let ctx = Rc::clone(link_ctx);
        let payload_state = Rc::clone(&self.payload_state);
        let transfers = self.transfers.clone();
        #[cfg(target_os = "linux")]
        let (opened, is_opened) = oneshot::channel::<()>();
        #[cfg(target_os = "linux")]
        let state = Rc::clone(&self.backend);
        let handle = crate::task::spawn(async move {
            #[cfg(target_os = "linux")]
            {
                // The newest copy that a device sent meanwhile.
                let mut late = None;
                let commands = async {
                    while let Some(cmd) = cmd_rx.recv().await {
                        if !matches!(cmd, ClipboardCmd::ReadAgain(_)) {
                            late = Some(cmd);
                        }
                    }
                };
                tokio::select! {
                    () = backend.opened() => {}
                    () = commands => return backend,
                }
                *state.borrow_mut() = BackendState::of(&backend);
                sync.borrow().changes.mark(crate::changes::CLIPBOARD);
                drop(opened);
                if !backend.is_there_or_comes() {
                    return backend;
                }
                if let Some(cmd) = late {
                    put(&mut backend, &sync, &ctx.registry, cmd);
                }
            }
            run_clipboard_backend(
                backend,
                sync,
                ctx,
                payload_state,
                transfers,
                cmd_rx,
                #[cfg(target_os = "macos")]
                peer_active_rx,
            )
            .await
        });
        *self.reader_task.borrow_mut() = Some(handle);
        #[cfg(target_os = "linux")]
        let _ = tokio::time::timeout(DISPLAY_ANSWERS, is_opened).await;
    }

    /// Ends every task of the clipboard, and waits for them: then the memory and files are free.
    async fn stop_backend(&self) {
        self.cmd_tx.borrow_mut().take();
        #[cfg(target_os = "macos")]
        self.peer_active_tx.borrow_mut().take();
        let reader = self.reader_task.borrow_mut().take();
        if let Some(reader) = reader {
            // It ends by itself, at once, as nobody sends it commands any more.
            if let Ok(backend) = reader.await {
                self.closing.spawn(backend.close());
            }
        }
        self.transfers.stop().await;
        self.writes.stop().await;
        *self.backend.borrow_mut() = BackendState("none", Some("sync off".to_owned()));
    }

    /// Brings the clipboard to these settings. What is turned off has ended when this returns.
    pub async fn apply(&self, new_cfg: identity::ClipboardConfig, link_ctx: &Rc<LinkContext>) {
        let max_bytes = clipboard::max_image_bytes_from_mb(new_cfg.max_image_mb);
        self.cfg.set(new_cfg);
        let hides_passwords = {
            let mut s = self.sync.borrow_mut();
            let hides = s.send_concealed() && !new_cfg.send_concealed;
            s.set_sync(new_cfg.sync());
            s.set_send_concealed(new_cfg.send_concealed);
            s.set_images(new_cfg.images());
            s.set_max_image_bytes(max_bytes);
            s.notes.clear();
            hides
        };
        let largest = if new_cfg.images() { max_bytes } else { 0 };
        self.image_cfg.store(largest, Relaxed);
        if !new_cfg.sync() {
            self.stop_backend().await;
            // Nearly always it is closed at once. If not, the other settings do not wait for it.
            let _ = tokio::time::timeout(Duration::from_millis(50), self.closed()).await;
            return;
        }
        // Nobody knows any more whether a picture that is on its way is a concealed one.
        if !new_cfg.images() || hides_passwords {
            self.end_transfers().await;
        }
        self.start_backend(link_ctx).await;
    }

    /// What was copied while nobody got it stays here. In the step in which the gate opens.
    pub fn begins(&self, old: identity::ClipboardConfig, new: identity::ClipboardConfig) {
        let (texts, images) = (new.send && !old.send, new.images_send && !old.images_send);
        if texts {
            self.forget();
        } else if images {
            self.sync.borrow_mut().forget_image();
        }
        // On a Mac it can be there, and nobody has looked yet. Without a backend the next one skips it.
        #[cfg(target_os = "macos")]
        if self.cmd_tx.borrow().is_some()
            && (texts && clipboard::macos::skip() || images && clipboard::macos::skip_image())
        {
            self.sync.borrow_mut().skipped(packet::now_millis());
        }
    }

    /// What was copied until now goes to nobody any more.
    pub fn forget(&self) {
        self.sync.borrow_mut().forget();
    }

    /// Ends all images on their way, from and to every device, and waits for that.
    pub async fn end_transfers(&self) {
        self.transfers.stop().await;
    }

    fn send_to_backend(&self, device: String, text: String) {
        if let Some(ref tx) = *self.cmd_tx.borrow() {
            let _ = tx.send(ClipboardCmd::Text(device, text));
        }
    }

    fn update_peer_active(&self, registry: &Rc<RefCell<Registry>>) {
        #[cfg(target_os = "macos")]
        if let Some(ref tx) = *self.peer_active_tx.borrow() {
            let active = registry.borrow().has_connected_clipboard_peer();
            tx.send_if_modified(|cur| {
                if *cur == active {
                    false
                } else {
                    *cur = active;
                    true
                }
            });
        }
        #[cfg(not(target_os = "macos"))]
        let _ = registry;
    }

    fn send_last_text(&self, dev_id: String, link_ctx: &LinkContext) {
        let registry = link_ctx.registry.borrow();
        let takes_images = registry.peer_accepts_packet(&dev_id, packet::TYPE_CLIPBOARD_FILE);
        if let Some(pkt) = self.sync.borrow().on_link(takes_images)
            && registry.send_to_peer_if_capable(&dev_id, &pkt)
        {
            let content_len = pkt.body_str("content").map_or(0, str::len);
            clipboard::log_sent(content_len, &[dev_id]);
        }
    }

    fn handle_event(&self, ev: ClipboardEvent, link_ctx: &Rc<LinkContext>) {
        match ev {
            ClipboardEvent::Incoming { device_id, content } => {
                let mut sync = self.sync.borrow_mut();
                // It works again, and the image that did not arrive is no longer the last copy.
                sync.note(&device_id, None);
                let to_set = sync.on_remote(&content);
                drop(sync);
                if let Some(text) = to_set {
                    self.send_to_backend(device_id, text);
                }
            }
            ClipboardEvent::IncomingConnect {
                device_id,
                content,
                timestamp,
            } => {
                let to_set = self
                    .sync
                    .borrow_mut()
                    .on_remote_connect(&content, timestamp);
                if let Some(text) = to_set {
                    self.send_to_backend(device_id, text);
                }
            }
            ClipboardEvent::IncomingFile {
                device_id,
                peer_ip,
                cert_der,
                mut packet,
            } => {
                let (should_fetch, max_bytes) = {
                    let s = self.sync.borrow();
                    let filename = packet.body_str("filename").unwrap_or("");
                    (s.should_fetch_image(filename), s.max_image_bytes())
                };
                // It may have waited here while the device lost the right.
                let registry = link_ctx.registry.borrow();
                if !should_fetch || !registry.allows(&device_id, features::IMAGES_RECEIVE) {
                    return;
                }
                drop(registry);
                let client_cfg = Arc::clone(&link_ctx.client_cfg);
                let limits = self.payload_state.limits;
                let sync = Rc::clone(&self.sync);
                let cmd_tx = self.cmd_tx.borrow().clone();
                let name = device_name(link_ctx, &device_id);
                let id = device_id.clone();
                let copies = {
                    let sync = self.sync.borrow();
                    sync.copied();
                    sync.copies()
                };
                packet.keep_payload();
                let fetch = self.transfers.spawn(async move {
                    let bytes = match payload::fetch(
                        client_cfg, peer_ip, &cert_der, &packet, max_bytes, &limits,
                    )
                    .await
                    {
                        Ok(b) => b,
                        Err(e) => {
                            debug!("clipboard: image fetch from {device_id} failed: {e}");
                            let is_last = sync.borrow().copies() == copies;
                            if matches!(e, PayloadError::NoAnswer) && is_last {
                                let note = format!(
                                    "{name} sent an image, but this computer could not get it. A \
                                     firewall on {name} may block deskweaved."
                                );
                                if !sync.borrow_mut().note(&device_id, Some(note)) {
                                    info!("clipboard: could not get an image from {device_id}");
                                }
                            }
                            return;
                        }
                    };
                    sync.borrow_mut().note(&device_id, None);
                    if sync.borrow().copies() != copies {
                        debug!("clipboard: an image from {device_id} came after something newer");
                        return;
                    }
                    let byte_len = bytes.len();
                    let to_set = sync.borrow_mut().on_remote_image(bytes);
                    if let Some(png) = to_set {
                        clipboard::log_received_image(byte_len, &device_id);
                        if let Some(tx) = cmd_tx {
                            let _ = tx.send(ClipboardCmd::Image(device_id, png));
                        }
                    }
                });
                if let Some(old) = self.fetches.borrow_mut().insert(id, fetch) {
                    old.abort();
                }
            }
            ClipboardEvent::PeerReady(dev_id) => {
                self.send_last_text(dev_id, link_ctx);
                self.update_peer_active(&link_ctx.registry);
            }
            ClipboardEvent::PeersChanged => {
                self.update_peer_active(&link_ctx.registry);
            }
        }
    }
}

fn device_name(link_ctx: &LinkContext, id: &str) -> String {
    let registry = link_ctx.registry.borrow();
    registry.shown_name(id).unwrap_or(id).to_owned()
}

fn handle_local_change(
    change: clipboard::Change,
    sync: &Rc<RefCell<clipboard::Sync>>,
    link_ctx: &Rc<LinkContext>,
    payload_state: &Rc<PayloadState>,
    transfers: &Tasks,
) {
    if let Some(text) = change.text {
        let pkt = sync
            .borrow_mut()
            .on_local_change(&text, change.concealed, packet::now_millis());
        if let Some(pkt) = pkt {
            sync.borrow_mut().forget_notes();
            link_ctx.registry.borrow().want_for_copy();
            let sent = link_ctx.registry.borrow().send_to_capable_peers(&pkt);
            clipboard::log_sent(text.len(), &sent);
        }
    } else if let Some(png) = change.image_png {
        let offered =
            sync.borrow_mut()
                .on_local_image(&png, change.concealed, packet::now_millis());
        if let Some((pkt, bytes)) = offered {
            sync.borrow_mut().forget_notes();
            link_ctx.registry.borrow().want_for_copy();
            let copies = sync.borrow().copies();
            let peers = link_ctx
                .registry
                .borrow()
                .capable_peers(packet::TYPE_CLIPBOARD_FILE);
            for (peer_id, peer_ip, cert_der, tx) in peers {
                let server_cfg = Arc::clone(&link_ctx.server_cfg);
                let ps = Rc::clone(payload_state);
                let pkt_clone = pkt.clone();
                let bytes_clone = Rc::clone(&bytes);
                let byte_len = bytes.len();
                let (sync, name) = (Rc::clone(sync), device_name(link_ctx, &peer_id));
                let newer = sync.borrow().newer();
                transfers.spawn(async move {
                    let target = payload::OfferTarget {
                        peer_ip,
                        cert_der,
                        tx,
                    };
                    match payload::offer(server_cfg, &ps, target, pkt_clone, bytes_clone, newer)
                        .await
                    {
                        Ok(()) => {
                            sync.borrow_mut().note(&peer_id, None);
                            clipboard::log_sent_image(byte_len, &[peer_id]);
                        }
                        // Something newer may have been copied or arrived meanwhile.
                        Err(PayloadError::Timeout) if sync.borrow().copies() == copies => {
                            info!("clipboard: {peer_id} did not fetch an image");
                            let note = format!(
                                "{name} did not fetch the last image. A firewall on this computer \
                                 may block deskweaved."
                            );
                            sync.borrow_mut().note(&peer_id, Some(note));
                        }
                        Err(e) => {
                            debug!("clipboard: image offer to {peer_id} failed: {e}");
                        }
                    }
                });
            }
        }
    }
}

fn put(
    backend: &mut ClipboardBackend,
    sync: &RefCell<clipboard::Sync>,
    registry: &RefCell<Registry>,
    cmd: ClipboardCmd,
) {
    // What was still waiting when the device lost the right must not come any more.
    let may = |device: &str, right| registry.borrow().allows(device, right);
    let is_on = match &cmd {
        ClipboardCmd::Text(device, _) => may(device, features::CLIPBOARD_RECEIVE),
        ClipboardCmd::Image(device, _) => may(device, features::IMAGES_RECEIVE),
        _ => true,
    };
    if backend.has_ended() {
        // So the same text or picture can be sent again.
        let mut sync = sync.borrow_mut();
        (sync.last, sync.last_image) = (None, None);
        return;
    }
    if !is_on {
        return;
    }
    match cmd {
        ClipboardCmd::Text(device, text) => {
            backend.set_text(&text);
            sync.borrow_mut().is_from(device, Some(text), None);
        }
        ClipboardCmd::Image(device, png) => {
            let png = Rc::new(png);
            backend.set_image(&png);
            let mut sync = sync.borrow_mut();
            sync.is_from(device, None, Some(&png));
            sync.picture = Rc::downgrade(&png);
        }
        ClipboardCmd::ReadAgain(asked) => drop(backend.read_again(asked)),
        #[cfg(windows)]
        ClipboardCmd::DropWaiting => {
            if let ClipboardBackend::Windows(backend) = backend {
                backend.drop_waiting();
            }
        }
    }
}

/// Hands over the picture that somebody wants to see. A change that is new is known by now: what was copied here has
/// no device.
#[cfg(not(target_os = "macos"))]
fn give(asked: Option<Asked>, change: &clipboard::Change, sync: &RefCell<clipboard::Sync>) {
    if let (Some(asked), Some(png)) = (asked, &change.image_png)
        && sync.borrow().current.device.is_some()
        && !change.concealed
    {
        let _ = asked.send(png.clone());
    }
}

async fn run_clipboard_backend(
    mut backend: ClipboardBackend,
    sync: Rc<RefCell<clipboard::Sync>>,
    link_ctx: Rc<LinkContext>,
    payload_state: Rc<PayloadState>,
    transfers: Tasks,
    mut cmd_rx: mpsc::UnboundedReceiver<ClipboardCmd>,
    #[cfg(target_os = "macos")] mut peer_active_rx: watch::Receiver<bool>,
) -> ClipboardBackend {
    #[cfg(target_os = "macos")]
    let mut driven = link_ctx.registry.borrow().driven.subscribe();
    #[cfg(target_os = "macos")]
    driven.mark_changed();
    #[cfg(target_os = "macos")]
    loop {
        let active = *peer_active_rx.borrow();
        if !active {
            backend.reset_poll_interval();
            sync.borrow_mut().forget_current();
        }
        tokio::select! {
            change = backend.next_change(), if active => {
                sync.borrow_mut().saw(&change);
                handle_local_change(change, &sync, &link_ctx, &payload_state, &transfers);
            }
            msg = cmd_rx.recv() => {
                match msg {
                    Some(cmd) => put(&mut backend, &sync, &link_ctx.registry, cmd),
                    None => break,
                }
            }
            res = peer_active_rx.changed() => {
                if res.is_err() {
                    break;
                }
            }
            Ok(()) = driven.changed() => backend.set_driven(*driven.borrow()),
        }
    }

    #[cfg(not(target_os = "macos"))]
    let mut driven = link_ctx.registry.borrow().driven.subscribe();
    // The newest image, and when to send it: a moment after the first one.
    #[cfg(not(target_os = "macos"))]
    let mut held: Option<(clipboard::Change, Instant)> = None;
    // Who waits for the picture that is read again. It comes as a change, or something newer does.
    #[cfg(not(target_os = "macos"))]
    let mut asked: Option<Asked> = None;
    #[cfg(not(target_os = "macos"))]
    loop {
        let (mut looks_again, mut asks) = (false, None);
        let cmd = {
            // One future until something changes: on Wayland, content that is read half-way would
            // be lost if the timer ended it.
            let mut next_change = pin!(backend.next_change());
            loop {
                let due = held.as_ref().map(|h| h.1);
                let settled = tokio::time::sleep_until(due.unwrap_or_else(Instant::now));
                tokio::select! {
                    change = &mut next_change => {
                        if !change.again {
                            sync.borrow_mut().saw(&change);
                        }
                        give(asked.take(), &change, &sync);
                        if change.again {
                            break None;
                        }
                        if change.image_png.is_some() {
                            let due = due.unwrap_or_else(|| Instant::now() + IMAGE_SETTLES);
                            held = Some((change, due));
                            break None;
                        }
                        if change.text.as_ref().is_some_and(|text| !text.is_empty()) {
                            held = None;
                        }
                        handle_local_change(change, &sync, &link_ctx, &payload_state, &transfers);
                        break None;
                    }
                    () = settled, if due.is_some() => {
                        if let Some((image, _)) = held.take() {
                            handle_local_change(image, &sync, &link_ctx, &payload_state, &transfers);
                        }
                    }
                    // Only these two end the wait and keep `held`.
                    Ok(()) = driven.changed(), if cfg!(windows) => {
                        looks_again = true;
                        break None;
                    }
                    cmd = cmd_rx.recv() => match cmd {
                        Some(ClipboardCmd::ReadAgain(asked)) => {
                            asks = Some(asked);
                            break None;
                        }
                        cmd => break Some(cmd),
                    },
                }
            }
        };
        if looks_again {
            backend.look_again();
        }
        asked = asks.and_then(|asks| backend.read_again(asks)).or(asked);
        let Some(cmd) = cmd else {
            continue;
        };
        (held, asked) = (None, None); // what a device sent is newer
        match cmd {
            Some(cmd) => put(&mut backend, &sync, &link_ctx.registry, cmd),
            None => break,
        }
    }
    backend
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::LinkMsg;
    use crate::tls;
    use crate::trust::{TrustStore, tests::device};

    const ID: &str = "0123456789abcdef0123456789abcdef";

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_picture_is_seen_only_if_a_device_sent_it_and_nobody_hides_it() {
        let png = b"a picture".to_vec();
        let given = |device: bool, concealed: bool| {
            let sync = RefCell::new(clipboard::Sync::new(true, false));
            if device {
                sync.borrow_mut().is_from(ID.into(), None, Some(&png));
            }
            let change = clipboard::Change {
                image_png: Some(png.clone()),
                concealed,
                again: true,
                ..clipboard::Change::default()
            };
            let (asked, mut answer) = oneshot::channel();
            give(Some(asked), &change, &sync);
            answer.try_recv().ok()
        };
        assert_eq!(given(true, false).as_ref(), Some(&png));
        assert_eq!(given(true, true), None, "a password manager hides it");
        assert_eq!(given(false, false), None, "it was copied here");
    }

    fn context(folder: &std::path::Path) -> Rc<LinkContext> {
        let ours = identity::load_or_create(&folder.join("a"), &folder.join("b"));
        let ours = ours.expect("identity");
        let credentials = || (ours.cert_der.clone(), ours.key_der.clone_key());
        let (cert, key) = credentials();
        let server_cfg = tls::build_server_config(cert, key).expect("server");
        let (cert, key) = credentials();
        let client_cfg = tls::build_client_config(cert, key).expect("client");
        let trust = TrustStore::load(folder).expect("load");
        let registry = Registry::new(trust, &ours, Rc::default());
        Rc::new(LinkContext {
            registry: Rc::new(RefCell::new(registry)),
            identity: Rc::new(ours),
            server_cfg,
            client_cfg,
            pair_timeout: std::time::Duration::from_secs(1),
            test_mode: true,
        })
    }

    /// More devices than there are places: each gets the picture, but not one that is old by then.
    #[tokio::test(start_paused = true)]
    async fn a_picture_also_gets_to_the_devices_that_have_to_wait() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ctx = context(tmp.path());
        let mut links = Vec::new();
        for n in 0..=payload::MAX_OPEN_OFFERS {
            let id = n.to_string().repeat(32);
            let mut registry = ctx.registry.borrow_mut();
            let device = device(&id, &["clipboard", "clipboard-images"]);
            registry.trust.keep(device).wait().expect("save");
            let (tx, link) = mpsc::unbounded_channel();
            let types = [packet::TYPE_CLIPBOARD, packet::TYPE_CLIPBOARD_FILE];
            let meta = crate::devices::LinkMeta {
                incoming_capabilities: types.map(str::to_owned).into(),
                ..crate::devices::LinkMeta::example(&id, registry.capabilities_for(&[]))
            };
            registry.add_link(meta, tx).expect("accepted");
            links.push(link);
        }
        let state = Rc::new(PayloadState::new(PayloadLimits::default()));
        let sync = clipboard::Sync::new_with_images(true, false, true, 1000);
        let (sync, tasks) = (Rc::new(RefCell::new(sync)), Tasks::default());
        let copy = |text: Option<&str>, image_png: Option<Vec<u8>>| {
            let change = clipboard::Change {
                text: text.map(str::to_owned),
                image_png,
                ..clipboard::Change::default()
            };
            handle_local_change(change, &sync, &ctx, &state, &tasks);
        };
        let picture = |n: u8| Some([&clipboard::PNG_SIGNATURE[..], &[n]].concat());
        // How many devices were told of a picture, and of a text, since the last time.
        let mut told = async |after: Duration| {
            tokio::time::sleep(after).await;
            let messages = links
                .iter_mut()
                .flat_map(|link| std::iter::from_fn(|| link.try_recv().ok()));
            messages.fold((0, 0), |(pictures, texts), message| match message {
                LinkMsg::Send(p) if p.packet_type == packet::TYPE_CLIPBOARD_FILE => {
                    (pictures + 1, texts)
                }
                LinkMsg::Send(p) if p.packet_type == packet::TYPE_CLIPBOARD => {
                    (pictures, texts + 1)
                }
                _ => (pictures, texts),
            })
        };
        let soon = Duration::from_millis(10);
        // Nobody fetches it, so the places are free when the offers run out.
        let later = PayloadLimits::default().timeout + soon;
        let run = async {
            copy(None, picture(1));
            assert_eq!(told(soon).await, (payload::MAX_OPEN_OFFERS, 0));
            assert_eq!(told(later).await, (1, 0), "the last one had to wait");
            told(later).await;
            copy(None, picture(2));
            assert_eq!(told(soon).await, (payload::MAX_OPEN_OFFERS, 0));
            copy(Some("newer"), None);
            assert_eq!(told(later).await, (0, 1 + payload::MAX_OPEN_OFFERS));

            copy(None, picture(3));
            assert_eq!(told(soon).await, (payload::MAX_OPEN_OFFERS, 0));
            copy(None, picture(4));
            assert_eq!(told(later).await, (payload::MAX_OPEN_OFFERS, 0));
            assert_eq!(told(later).await, (1, 0), "only of the newer picture");
            told(later).await;

            sync.borrow_mut().set_send_concealed(true);
            copy(None, picture(5));
            assert_eq!(told(soon).await, (payload::MAX_OPEN_OFFERS, 0));
            sync.borrow_mut().set_send_concealed(false);
            assert_eq!(told(later).await, (0, 0), "it may be a concealed one");
        };
        tokio::task::LocalSet::new().run_until(run).await;
    }

    /// The device had the right when the offer came in.
    #[tokio::test]
    async fn an_offer_that_waited_here_needs_the_right_too() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ctx = context(tmp.path());
        let device = device(ID, &["clipboard"]);
        ctx.registry
            .borrow_mut()
            .trust
            .keep(device)
            .wait()
            .expect("save");
        let cfg = identity::ClipboardConfig {
            receive: true,
            images_receive: true,
            ..identity::ClipboardConfig::default()
        };
        let state = Rc::new(PayloadState::new(PayloadLimits::default()));
        let ctrl = ClipboardController::new(cfg, state);
        let local = tokio::task::LocalSet::new();
        let _in_it = local.enter();
        for on in [false, true] {
            let saved =
                (ctx.registry.borrow_mut().trust).set_allowed(ID, &[features::IMAGES_RECEIVE], on);
            saved.expect("save");
            let offer = ClipboardEvent::IncomingFile {
                device_id: ID.to_owned(),
                peer_ip: std::net::Ipv4Addr::LOCALHOST.into(),
                cert_der: Vec::new(),
                packet: packet::Packet::clipboard_file("1.png"),
            };
            let copies = ctrl.sync.borrow().copies();
            ctrl.handle_event(offer, &ctx);
            assert_eq!(ctrl.fetches.borrow().has(ID), on);
            let is_newer = ctrl.sync.borrow().copies() != copies;
            assert_eq!(is_newer, on, "then nobody waits for an older picture");
        }
        // Now it has the right. A picture of another size than the last one is an older one.
        for size in [1_u8, 2] {
            let png = |size: u8| Rc::new([&[0; 16][..], &[size; 8]].concat());
            let (last, found) = (png(1), png(size));
            (ctrl.sync.borrow_mut()).is_from(ID.to_owned(), None, Some(&last));
            ctrl.sync.borrow_mut().picture = Rc::downgrade(&found);
            let (_, given) = ctrl.picture_from_device(&ctx.registry).await;
            assert_eq!(given.is_some(), size == 1);
        }
    }

    #[test]
    fn what_waited_is_not_put_when_the_device_may_not_give_it() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ctx = context(tmp.path());
        for (allow, text, image) in [
            (&[][..], false, false),
            (&["clipboard"], true, false),
            (&["clipboard", "clipboard-images"], true, true),
            (
                &[features::CLIPBOARD_SEND, features::IMAGES_SEND],
                false,
                false,
            ),
        ] {
            let saved = ctx.registry.borrow_mut().trust.keep(device(ID, allow));
            saved.wait().expect("save");
            for (cmd, goes) in [
                (ClipboardCmd::Text(ID.to_owned(), "text".to_owned()), text),
                (ClipboardCmd::Image(ID.to_owned(), Vec::new()), image),
            ] {
                let sync = RefCell::new(clipboard::Sync::new(true, false));
                put(
                    &mut ClipboardBackend::none("test"),
                    &sync,
                    &ctx.registry,
                    cmd,
                );
                assert_eq!(
                    sync.borrow().current_json()["kind"] != "none",
                    goes,
                    "{allow:?}"
                );
            }
        }
    }

    /// What was copied while everybody only gave goes to nobody, also not at the next link.
    #[tokio::test]
    async fn what_was_copied_before_somebody_gets_it_stays_here() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ctx = context(tmp.path());
        let only_takes = identity::ClipboardConfig {
            receive: true,
            images_receive: true,
            ..identity::ClipboardConfig::default()
        };
        let ctrl = ClipboardController::new(
            only_takes,
            Rc::new(PayloadState::new(PayloadLimits::default())),
        );
        let copied = |text: &str| {
            let sync = &ctrl.sync;
            drop(sync.borrow_mut().on_local_change(text, false, 1));
            sync.borrow().on_link(false).is_some()
        };
        assert!(copied("before"));
        let both = identity::ClipboardConfig {
            send: true,
            ..only_takes
        };
        ctrl.begins(only_takes, both);
        let applied = tokio::task::LocalSet::new();
        applied.run_until(ctrl.apply(both, &ctx)).await;
        assert!(ctrl.sync.borrow().on_link(false).is_none());
        assert!(copied("after"));
        // Another change of the settings costs nothing.
        applied.run_until(ctrl.apply(both, &ctx)).await;
        assert!(ctrl.sync.borrow().on_link(false).is_some());
        applied.run_until(ctrl.stop()).await;
    }

    #[tokio::test]
    async fn stopping_ends_every_task_and_waits_for_it() {
        let local = tokio::task::LocalSet::new();
        let stopped = local.run_until(async {
            let state = Rc::new(PayloadState::new(PayloadLimits::default()));
            let ctrl = ClipboardController::new(identity::ClipboardConfig::default(), state);
            let held = Rc::new(());
            for tasks in [&ctrl.transfers, &ctrl.writes] {
                let held = Rc::clone(&held);
                tasks.spawn(async move {
                    std::future::pending::<()>().await;
                    drop(held);
                });
            }
            tokio::task::yield_now().await;
            ctrl.stop().await;
            Rc::strong_count(&held)
        });
        assert_eq!(stopped.await, 1);
    }
}
