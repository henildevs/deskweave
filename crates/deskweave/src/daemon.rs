// SPDX-License-Identifier: GPL-3.0-only

use std::cell::{Cell, RefCell};
use std::fs::{self, Permissions};
use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Poll, Waker};
use std::time::{Duration, Instant};

use deskweave_core::ipc::{self, ErrorCode, Response};
use deskweave_core::paths;
use log::{debug, error, info, warn};
use serde_json::{Value, json};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, UdpSocket, UnixListener, UnixStream};
use tokio::signal::unix::{SignalKind, signal};
#[cfg(target_os = "macos")]
use tokio::sync::watch;
use tokio::sync::{mpsc, oneshot};
use tokio::task::{JoinHandle, LocalSet};

use crate::clipboard::{self, Backend as ClipboardBackend};
use crate::devices::{ClipboardEvent, KvmEvent, LinkMsg, Registry};
use crate::discovery;
use crate::fsutil;
use crate::identity;
use crate::kvm::{self, KvmCtl, KvmManager};
use crate::link::{self, LinkContext, ReadLine, read_line_limited};
use crate::mdns::{self, MdnsService};
use crate::netif::{self, Adapter};
use crate::netwatch;
use crate::packet::{self, Packet};
use crate::pairing::PairState;
use crate::payload::{self, PayloadLimits, PayloadState};
use crate::tls;
use crate::trust::TrustStore;

const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const UNKNOWN_CMD_LIMIT: usize = 64;
const DEFAULT_PAIR_TIMEOUT_MS: u64 = 30_000;

struct DaemonConfig {
    tcp_port: Option<u16>,
    udp_port: u16,
    mdns_port: u16,
    discovery_targets_override: Option<Vec<SocketAddr>>,
    test_mode: bool,
    pair_timeout: Duration,
    payload_limits: PayloadLimits,
}

fn parse_env_config() -> Result<DaemonConfig, String> {
    let tcp_port = match std::env::var("DESKWEAVE_TCP_PORT") {
        Ok(val) if !val.is_empty() => Some(
            val.parse::<u16>()
                .map_err(|_| format!("invalid DESKWEAVE_TCP_PORT: {val}"))?,
        ),
        _ => None,
    };

    let udp_port = match std::env::var("DESKWEAVE_UDP_PORT") {
        Ok(val) if !val.is_empty() => val
            .parse::<u16>()
            .map_err(|_| format!("invalid DESKWEAVE_UDP_PORT: {val}"))?,
        _ => packet::UDP_PORT,
    };

    let mdns_port = match std::env::var("DESKWEAVE_MDNS_PORT") {
        Ok(val) if !val.is_empty() => val
            .parse::<u16>()
            .map_err(|_| format!("invalid DESKWEAVE_MDNS_PORT: {val}"))?,
        _ => mdns::MDNS_PORT,
    };

    let discovery_targets_override = match std::env::var("DESKWEAVE_DISCOVERY_TARGETS") {
        Ok(raw) => {
            let mut targets = Vec::new();
            for part in raw.split(',') {
                let trimmed = part.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let addr = trimmed
                    .parse::<SocketAddr>()
                    .map_err(|_| format!("invalid DESKWEAVE_DISCOVERY_TARGETS entry: {trimmed}"))?;
                targets.push(addr);
            }
            Some(targets)
        }
        Err(_) => None,
    };

    let test_mode = matches!(std::env::var("DESKWEAVE_TEST_MODE").as_deref(), Ok("1"));

    let pair_timeout_ms = if test_mode {
        match std::env::var("DESKWEAVE_PAIR_TIMEOUT_MS") {
            Ok(val) if !val.is_empty() => val
                .parse::<u64>()
                .map_err(|_| format!("invalid DESKWEAVE_PAIR_TIMEOUT_MS: {val}"))?,
            _ => DEFAULT_PAIR_TIMEOUT_MS,
        }
    } else {
        DEFAULT_PAIR_TIMEOUT_MS
    };

    let payload_limits = PayloadLimits::from_env(test_mode)?;

    Ok(DaemonConfig {
        tcp_port,
        udp_port,
        mdns_port,
        discovery_targets_override,
        test_mode,
        pair_timeout: Duration::from_millis(pair_timeout_ms),
        payload_limits,
    })
}

fn bind_tcp_listener(port_override: Option<u16>) -> Result<(TcpListener, u16), std::io::Error> {
    let std_listener = if let Some(port) = port_override {
        let l = std::net::TcpListener::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port))?;
        l.set_nonblocking(true)?;
        l
    } else {
        let mut last_err = None;
        let mut bound = None;
        for port in packet::TCP_PORT_MIN..=packet::TCP_PORT_MAX {
            match std::net::TcpListener::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port)) {
                Ok(l) => {
                    l.set_nonblocking(true)?;
                    bound = Some(l);
                    break;
                }
                Err(e) => last_err = Some(e),
            }
        }
        match bound {
            Some(l) => l,
            None => {
                return Err(last_err.unwrap_or_else(|| {
                    std::io::Error::new(ErrorKind::AddrInUse, "no free TCP port in 1716..=1764")
                }));
            }
        }
    };
    let port = std_listener.local_addr()?.port();
    let listener = TcpListener::from_std(std_listener)?;
    Ok((listener, port))
}

#[derive(Clone, Default)]
struct ShutdownSignal(Rc<RefCell<ShutdownState>>);

#[derive(Default)]
struct ShutdownState {
    triggered: bool,
    waker: Option<Waker>,
}

impl ShutdownSignal {
    fn trigger(&self) {
        let mut state = self.0.borrow_mut();
        state.triggered = true;
        if let Some(waker) = state.waker.take() {
            waker.wake();
        }
    }

    async fn wait(&self) {
        std::future::poll_fn(|cx| {
            let mut state = self.0.borrow_mut();
            if state.triggered {
                Poll::Ready(())
            } else {
                state.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        })
        .await;
    }
}

enum ClipboardCmd {
    Text(String),
    Image(Vec<u8>),
}

struct ClipboardController {
    sync: Rc<RefCell<clipboard::Sync>>,
    max_image_mb: Cell<u32>,
    image_cfg: clipboard::SharedImageConfig,
    payload_state: Rc<PayloadState>,
    backend_name: RefCell<&'static str>,
    backend_reason: RefCell<Option<String>>,
    cmd_tx: RefCell<Option<mpsc::UnboundedSender<ClipboardCmd>>>,
    #[cfg(target_os = "macos")]
    peer_active_tx: RefCell<Option<watch::Sender<bool>>>,
    reader_task: RefCell<Option<JoinHandle<()>>>,
}

impl ClipboardController {
    fn new(cfg: identity::ClipboardConfig, payload_state: Rc<PayloadState>) -> Self {
        let max_bytes = clipboard::max_image_bytes_from_mb(cfg.max_image_mb);
        Self {
            sync: Rc::new(RefCell::new(clipboard::Sync::new_with_images(
                cfg.sync,
                cfg.send_concealed,
                cfg.images,
                max_bytes,
            ))),
            max_image_mb: Cell::new(cfg.max_image_mb),
            image_cfg: Rc::new(Cell::new((cfg.images, max_bytes))),
            payload_state,
            backend_name: RefCell::new("none"),
            backend_reason: RefCell::new(if cfg.sync {
                None
            } else {
                Some("sync off".to_owned())
            }),
            cmd_tx: RefCell::new(None),
            #[cfg(target_os = "macos")]
            peer_active_tx: RefCell::new(None),
            reader_task: RefCell::new(None),
        }
    }

    fn config(&self) -> identity::ClipboardConfig {
        let s = self.sync.borrow();
        identity::ClipboardConfig {
            sync: s.sync_enabled(),
            send_concealed: s.send_concealed(),
            images: s.images_enabled(),
            max_image_mb: self.max_image_mb.get(),
        }
    }

    fn sync_enabled(&self) -> bool {
        self.sync.borrow().sync_enabled()
    }

    fn images_enabled(&self) -> bool {
        self.sync.borrow().images_enabled()
    }

    fn backend_name(&self) -> &'static str {
        *self.backend_name.borrow()
    }

    fn status_json(&self) -> Value {
        let cfg = self.config();
        let backend = *self.backend_name.borrow();
        let mut obj = json!({
            "sync": cfg.sync,
            "sendConcealed": cfg.send_concealed,
            "images": cfg.images,
            "maxImageMB": cfg.max_image_mb,
            "backend": backend,
        });
        if backend == "none"
            && let Some(ref reason) = *self.backend_reason.borrow()
            && let Some(map) = obj.as_object_mut()
        {
            map.insert("reason".to_owned(), json!(reason));
        }
        obj
    }

    fn start_backend(&self, link_ctx: &Rc<LinkContext>) {
        if self.reader_task.borrow().is_some() {
            return;
        }
        let backend = ClipboardBackend::open(Rc::clone(&self.image_cfg));
        let name = backend.name();
        let reason = backend.reason().map(str::to_owned);
        *self.backend_name.borrow_mut() = name;
        *self.backend_reason.borrow_mut() = reason;
        if name == "none" {
            return;
        }

        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel::<ClipboardCmd>();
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
        let handle = tokio::task::spawn_local(run_clipboard_backend(
            backend,
            sync,
            ctx,
            payload_state,
            cmd_rx,
            #[cfg(target_os = "macos")]
            peer_active_rx,
        ));
        *self.reader_task.borrow_mut() = Some(handle);
    }

    fn stop_backend(&self) {
        self.cmd_tx.borrow_mut().take();
        #[cfg(target_os = "macos")]
        self.peer_active_tx.borrow_mut().take();
        if let Some(handle) = self.reader_task.borrow_mut().take() {
            handle.abort();
        }
        *self.backend_name.borrow_mut() = "none";
        *self.backend_reason.borrow_mut() = Some("sync off".to_owned());
    }

    fn apply_settings(&self, new_cfg: identity::ClipboardConfig, link_ctx: &Rc<LinkContext>) {
        let was_enabled = self.sync.borrow().sync_enabled();
        let max_bytes = clipboard::max_image_bytes_from_mb(new_cfg.max_image_mb);
        {
            let mut s = self.sync.borrow_mut();
            s.set_sync(new_cfg.sync);
            s.set_send_concealed(new_cfg.send_concealed);
            s.set_images(new_cfg.images);
            s.set_max_image_bytes(max_bytes);
        }
        self.max_image_mb.set(new_cfg.max_image_mb);
        self.image_cfg.set((new_cfg.images, max_bytes));
        if new_cfg.sync && (!was_enabled || self.reader_task.borrow().is_none()) {
            self.start_backend(link_ctx);
        } else if !new_cfg.sync && (was_enabled || self.reader_task.borrow().is_some()) {
            self.stop_backend();
        }
    }

    fn send_to_backend(&self, text: String) {
        if let Some(ref tx) = *self.cmd_tx.borrow() {
            let _ = tx.send(ClipboardCmd::Text(text));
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

    fn handle_event(&self, ev: ClipboardEvent, link_ctx: &Rc<LinkContext>) {
        match ev {
            ClipboardEvent::Incoming { content } => {
                let to_set = self.sync.borrow_mut().on_remote(&content);
                if let Some(text) = to_set {
                    self.send_to_backend(text);
                }
            }
            ClipboardEvent::IncomingConnect { content, timestamp } => {
                let to_set = self
                    .sync
                    .borrow_mut()
                    .on_remote_connect(&content, timestamp);
                if let Some(text) = to_set {
                    self.send_to_backend(text);
                }
            }
            ClipboardEvent::IncomingFile {
                device_id,
                peer_ip,
                cert_der,
                packet,
            } => {
                let (should_fetch, max_bytes) = {
                    let s = self.sync.borrow();
                    let filename = packet.body_str("filename").unwrap_or("");
                    (s.should_fetch_image(filename), s.max_image_bytes())
                };
                if !should_fetch {
                    return;
                }
                let client_cfg = Arc::clone(&link_ctx.client_cfg);
                let limits = self.payload_state.limits;
                let sync = Rc::clone(&self.sync);
                let cmd_tx = self.cmd_tx.borrow().clone();
                tokio::task::spawn_local(async move {
                    let bytes = match payload::fetch(
                        client_cfg, peer_ip, &cert_der, &packet, max_bytes, &limits,
                    )
                    .await
                    {
                        Ok(b) => b,
                        Err(e) => {
                            debug!("clipboard: image fetch from {device_id} failed: {e}");
                            return;
                        }
                    };
                    let byte_len = bytes.len();
                    let to_set = sync.borrow_mut().on_remote_image(bytes);
                    if let Some(png) = to_set {
                        clipboard::log_received_image(byte_len, &device_id);
                        if let Some(tx) = cmd_tx {
                            let _ = tx.send(ClipboardCmd::Image(png));
                        }
                    }
                });
            }
            ClipboardEvent::PeerReady(dev_id) => {
                let pkt = self.sync.borrow().on_link();
                if let Some(pkt) = pkt {
                    let content_len = pkt.body_str("content").map_or(0, str::len);
                    if link_ctx
                        .registry
                        .borrow()
                        .send_to_peer_if_capable(&dev_id, &pkt)
                    {
                        clipboard::log_sent(content_len, &[dev_id]);
                    }
                }
                self.update_peer_active(&link_ctx.registry);
            }
            ClipboardEvent::PeersChanged => {
                self.update_peer_active(&link_ctx.registry);
            }
        }
    }
}

fn handle_local_change(
    change: clipboard::Change,
    sync: &Rc<RefCell<clipboard::Sync>>,
    link_ctx: &Rc<LinkContext>,
    payload_state: &Rc<PayloadState>,
) {
    if let Some(text) = change.text {
        let pkt = sync
            .borrow_mut()
            .on_local_change(&text, change.concealed, packet::now_millis());
        if let Some(pkt) = pkt {
            let sent = link_ctx.registry.borrow().send_to_capable_peers(&pkt);
            clipboard::log_sent(text.len(), &sent);
        }
    } else if let Some(png) = change.image_png {
        let offered =
            sync.borrow_mut()
                .on_local_image(&png, change.concealed, packet::now_millis());
        if let Some((pkt, bytes)) = offered {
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
                tokio::task::spawn_local(async move {
                    let target = payload::OfferTarget {
                        peer_ip,
                        cert_der,
                        tx,
                    };
                    match payload::offer(server_cfg, &ps, target, pkt_clone, bytes_clone).await {
                        Ok(()) => {
                            clipboard::log_sent_image(byte_len, &[peer_id]);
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

async fn run_clipboard_backend(
    mut backend: ClipboardBackend,
    sync: Rc<RefCell<clipboard::Sync>>,
    link_ctx: Rc<LinkContext>,
    payload_state: Rc<PayloadState>,
    mut cmd_rx: mpsc::UnboundedReceiver<ClipboardCmd>,
    #[cfg(target_os = "macos")] mut peer_active_rx: watch::Receiver<bool>,
) {
    #[cfg(target_os = "macos")]
    loop {
        let active = *peer_active_rx.borrow();
        if !active {
            backend.reset_poll_interval();
        }
        tokio::select! {
            change = backend.next_change(), if active => {
                handle_local_change(change, &sync, &link_ctx, &payload_state);
            }
            msg = cmd_rx.recv() => {
                match msg {
                    Some(ClipboardCmd::Text(text)) => backend.set_text(&text),
                    Some(ClipboardCmd::Image(png)) => backend.set_image(&png),
                    None => break,
                }
            }
            res = peer_active_rx.changed() => {
                if res.is_err() {
                    break;
                }
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    loop {
        tokio::select! {
            change = backend.next_change() => {
                handle_local_change(change, &sync, &link_ctx, &payload_state);
            }
            msg = cmd_rx.recv() => {
                match msg {
                    Some(ClipboardCmd::Text(text)) => backend.set_text(&text),
                    Some(ClipboardCmd::Image(png)) => backend.set_image(&png),
                    None => break,
                }
            }
        }
    }
}

struct AppState {
    started: Instant,
    config_dir: PathBuf,
    tcp_port: u16,
    udp_port: u16,
    adapters: Rc<RefCell<Vec<Adapter>>>,
    extra_targets: Vec<SocketAddrV4>,
    discovery_targets_override: Option<Vec<SocketAddr>>,
    mdns_enabled: bool,
    udp_socket: Rc<UdpSocket>,
    link_ctx: Rc<LinkContext>,
    clipboard: ClipboardController,
    kvm_ctl_tx: mpsc::UnboundedSender<KvmCtl>,
}

/// How long `kvm receive on` waits for the backend before it answers "starting". Shorter than the
/// CLI's own timeout.
const KVM_START_WAIT: Duration = Duration::from_secs(2);

async fn kvm_status(app: &AppState) -> Option<Value> {
    let (tx, rx) = oneshot::channel();
    app.kvm_ctl_tx.send(KvmCtl::Status(tx)).ok()?;
    rx.await.ok()
}

/// Turns receiving on or off and returns the status. `None`: the daemon is stopping.
async fn kvm_set_receive(app: &AppState, enable: bool) -> Option<Value> {
    let (reply, rx) = oneshot::channel();
    app.kvm_ctl_tx
        .send(KvmCtl::SetReceive { enable, reply })
        .ok()?;
    match tokio::time::timeout(KVM_START_WAIT, rx).await {
        Ok(status) => status.ok(),
        Err(_) => kvm_status(app).await,
    }
}

fn current_targets(app: &AppState) -> Vec<SocketAddr> {
    if let Some(ref targets) = app.discovery_targets_override {
        return targets.clone();
    }
    discovery::announce_targets(&app.adapters.borrow(), &app.extra_targets)
        .into_iter()
        .map(SocketAddr::V4)
        .collect()
}

/// Checks for an existing `ctl.sock`. Returns `Ok(())` if the path is free to
/// bind, or `Err(exit_code)` if another daemon is already running or removal failed.
async fn clear_existing_socket(sock_path: &Path) -> Result<(), i32> {
    let meta = match fs::symlink_metadata(sock_path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => {
            error!("failed to inspect socket {}: {e}", sock_path.display());
            return Err(1);
        }
    };

    if !meta.file_type().is_socket() {
        warn!("removing stale socket {}", sock_path.display());
        if let Err(e) = fs::remove_file(sock_path) {
            error!("failed to remove stale socket {}: {e}", sock_path.display());
            return Err(1);
        }
        return Ok(());
    }

    match tokio::time::timeout(CONNECT_TIMEOUT, UnixStream::connect(sock_path)).await {
        Ok(Ok(_stream)) => {
            error!(
                "deskweaved is already running (socket {})",
                sock_path.display()
            );
            Err(3)
        }
        Ok(Err(e))
            if e.kind() == ErrorKind::ConnectionRefused || e.kind() == ErrorKind::NotFound =>
        {
            warn!("removing stale socket {}", sock_path.display());
            if let Err(rm_err) = fs::remove_file(sock_path) {
                error!(
                    "failed to remove stale socket {}: {rm_err}",
                    sock_path.display()
                );
                return Err(1);
            }
            Ok(())
        }
        Ok(Err(e)) => {
            error!(
                "failed to connect to existing socket {}: {e}",
                sock_path.display()
            );
            Err(1)
        }
        Err(_elapsed) => {
            error!(
                "timed out connecting to existing socket {}",
                sock_path.display()
            );
            Err(1)
        }
    }
}

fn require_id_arg(id: u64, args: &serde_json::Map<String, Value>) -> Result<String, Response> {
    match args.get("id").and_then(Value::as_str) {
        Some(s) if !s.is_empty() => Ok(s.to_owned()),
        _ => Err(ipc::err(id, ErrorCode::BadArgs, "missing or invalid 'id'")),
    }
}

fn handle_device_cmd(
    req: &ipc::Request,
    app: &AppState,
    require_connected: bool,
) -> Result<(String, bool), Response> {
    let dev_id = require_id_arg(req.id, &req.args)?;
    let reg = app.link_ctx.registry.borrow();
    let Some(entry) = reg.devices.get(&dev_id) else {
        return Err(ipc::err(req.id, ErrorCode::NotFound, "device not found"));
    };
    let connected = entry.link.is_some();
    if require_connected && !connected {
        return Err(ipc::err(
            req.id,
            ErrorCode::NotConnected,
            "device is not connected",
        ));
    }
    Ok((dev_id, connected))
}

async fn handle_command(req: &ipc::Request, app: Rc<AppState>) -> (Response, bool) {
    match req.cmd.as_str() {
        "status" => {
            let uptime_ms = u64::try_from(app.started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let ranked = netif::rank(
                app.adapters.borrow().clone(),
                netif::default_iface().as_deref(),
            );
            let addresses = ranked.into_iter().map(|a| a.ip.to_string()).collect();
            let announce_targets = current_targets(&app).len();
            let status = ipc::Status {
                version: deskweave_core::VERSION.to_owned(),
                pid: std::process::id(),
                uptime_ms,
                ipc: ipc::IPC_VERSION,
                device_id: app.link_ctx.identity.device_id.clone(),
                device_name: app.link_ctx.identity.device_name.clone(),
                tcp_port: app.tcp_port,
                udp_port: app.udp_port,
                addresses,
                mdns: app.mdns_enabled,
                announce_targets,
                clipboard: ipc::ClipboardStatus {
                    sync: app.clipboard.sync_enabled(),
                    images: app.clipboard.images_enabled(),
                    backend: app.clipboard.backend_name().to_owned(),
                },
            };
            let result = serde_json::to_value(status).expect("Status serialization cannot fail");
            (ipc::ok(req.id, result), false)
        }
        "shutdown" => (ipc::ok(req.id, json!({ "stopping": true })), true),
        "devices" => {
            let devices = app.link_ctx.registry.borrow().list_devices_json();
            (ipc::ok(req.id, json!({ "devices": devices })), false)
        }
        "connect" => {
            let Some(addr_str) = req.args.get("address").and_then(Value::as_str) else {
                return (
                    ipc::err(req.id, ErrorCode::BadArgs, "missing or invalid 'address'"),
                    false,
                );
            };
            let Ok(addr) = addr_str.parse::<SocketAddr>() else {
                return (
                    ipc::err(
                        req.id,
                        ErrorCode::BadArgs,
                        format!("invalid address: {addr_str}"),
                    ),
                    false,
                );
            };
            // Never open a second link to a device we are already linked with: once the
            // handshake completes, the peer replaces its working link with the new one, and real
            // KDE Connect then tears the whole device down. Discovery already skips linked device
            // IDs; `connect` only knows an address, so it checks the address. Review fix, PR #6.
            let already = app
                .link_ctx
                .registry
                .borrow()
                .devices
                .values()
                .find(|d| {
                    d.link
                        .as_ref()
                        .is_some_and(|l| l.addr.ip().to_canonical() == addr.ip().to_canonical())
                })
                .map(|d| d.name.clone());
            if let Some(name) = already {
                return (
                    ipc::err(
                        req.id,
                        ErrorCode::BadState,
                        format!("already connected to \"{name}\" at {}", addr.ip()),
                    ),
                    false,
                );
            }
            let ctx = Rc::clone(&app.link_ctx);
            tokio::task::spawn_local(async move {
                let _ = link::connect_outgoing(ctx, addr, None).await;
            });
            (ipc::ok(req.id, json!({ "connecting": true })), false)
        }
        "refresh" => {
            let targets = current_targets(&app);
            let n =
                discovery::announce(&app.udp_socket, &app.link_ctx, app.tcp_port, &targets).await;
            (ipc::ok(req.id, json!({ "announced": n })), false)
        }
        "pair" => {
            let (dev_id, _) = match handle_device_cmd(req, &app, true) {
                Ok(v) => v,
                Err(r) => return (r, false),
            };
            let mut reg = app.link_ctx.registry.borrow_mut();
            let our_spki = reg.our_spki().to_vec();
            let Some(entry) = reg.devices.get_mut(&dev_id) else {
                return (
                    ipc::err(req.id, ErrorCode::NotFound, "device not found"),
                    false,
                );
            };
            let peer_spki = tls::cert_spki_der(&entry.cert_der);
            let name = entry.name.clone();
            match entry
                .pairing
                .cmd_pair(packet::now_secs(), &our_spki, &peer_spki, &name, &dev_id)
            {
                Ok(effects) => {
                    let state = entry.pairing.state().as_str();
                    reg.apply_effects(&dev_id, effects);
                    (ipc::ok(req.id, json!({ "pair_state": state })), false)
                }
                Err(e) => (ipc::err(req.id, ErrorCode::BadState, e.0), false),
            }
        }
        "accept" => {
            let (dev_id, _) = match handle_device_cmd(req, &app, true) {
                Ok(v) => v,
                Err(r) => return (r, false),
            };
            let mut reg = app.link_ctx.registry.borrow_mut();
            let Some(entry) = reg.devices.get_mut(&dev_id) else {
                return (
                    ipc::err(req.id, ErrorCode::NotFound, "device not found"),
                    false,
                );
            };
            let name = entry.name.clone();
            match entry.pairing.cmd_accept(&name, &dev_id) {
                Ok(effects) => {
                    let state = entry.pairing.state().as_str();
                    reg.apply_effects(&dev_id, effects);
                    (ipc::ok(req.id, json!({ "pair_state": state })), false)
                }
                Err(e) => (ipc::err(req.id, ErrorCode::BadState, e.0), false),
            }
        }
        "reject" => {
            let (dev_id, _) = match handle_device_cmd(req, &app, true) {
                Ok(v) => v,
                Err(r) => return (r, false),
            };
            let mut reg = app.link_ctx.registry.borrow_mut();
            let Some(entry) = reg.devices.get_mut(&dev_id) else {
                return (
                    ipc::err(req.id, ErrorCode::NotFound, "device not found"),
                    false,
                );
            };
            match entry.pairing.cmd_reject() {
                Ok(effects) => {
                    let state = entry.pairing.state().as_str();
                    reg.apply_effects(&dev_id, effects);
                    (ipc::ok(req.id, json!({ "pair_state": state })), false)
                }
                Err(e) => (ipc::err(req.id, ErrorCode::BadState, e.0), false),
            }
        }
        "unpair" => {
            let (dev_id, connected) = match handle_device_cmd(req, &app, false) {
                Ok(v) => v,
                Err(r) => return (r, false),
            };
            let mut reg = app.link_ctx.registry.borrow_mut();
            let Some(entry) = reg.devices.get_mut(&dev_id) else {
                return (
                    ipc::err(req.id, ErrorCode::NotFound, "device not found"),
                    false,
                );
            };
            let name = entry.name.clone();
            match entry.pairing.cmd_unpair(connected, &name, &dev_id) {
                Ok(effects) => {
                    let state = entry.pairing.state().as_str();
                    reg.apply_effects(&dev_id, effects);
                    if !connected {
                        reg.devices.remove(&dev_id);
                    }
                    (ipc::ok(req.id, json!({ "pair_state": state })), false)
                }
                Err(e) => (ipc::err(req.id, ErrorCode::BadState, e.0), false),
            }
        }
        "ping" => {
            let (dev_id, _) = match handle_device_cmd(req, &app, true) {
                Ok(v) => v,
                Err(r) => return (r, false),
            };
            let reg = app.link_ctx.registry.borrow();
            let Some(entry) = reg.devices.get(&dev_id) else {
                return (
                    ipc::err(req.id, ErrorCode::NotFound, "device not found"),
                    false,
                );
            };
            if entry.pairing.state() != PairState::Paired {
                return (ipc::err(req.id, ErrorCode::BadState, "not paired"), false);
            }
            if let Some(ref link) = entry.link {
                let pkt = Packet::ping(None);
                let _ = link.tx.send(LinkMsg::Send(packet::encode(&pkt)));
            } else {
                return (
                    ipc::err(req.id, ErrorCode::NotConnected, "device is not connected"),
                    false,
                );
            }
            (ipc::ok(req.id, json!({ "sent": true })), false)
        }
        "clipboard" => {
            let mut next_cfg = app.clipboard.config();
            let mut changed = false;

            if let Some(val) = req.args.get("sync") {
                let Some(b) = val.as_bool() else {
                    return (
                        ipc::err(req.id, ErrorCode::BadArgs, "'sync' must be a boolean"),
                        false,
                    );
                };
                next_cfg.sync = b;
                changed = true;
            }
            if let Some(val) = req.args.get("sendConcealed") {
                let Some(b) = val.as_bool() else {
                    return (
                        ipc::err(
                            req.id,
                            ErrorCode::BadArgs,
                            "'sendConcealed' must be a boolean",
                        ),
                        false,
                    );
                };
                next_cfg.send_concealed = b;
                changed = true;
            }
            if let Some(val) = req.args.get("images") {
                let Some(b) = val.as_bool() else {
                    return (
                        ipc::err(req.id, ErrorCode::BadArgs, "'images' must be a boolean"),
                        false,
                    );
                };
                next_cfg.images = b;
                changed = true;
            }

            if changed {
                if let Err(e) = identity::update_clipboard_config(&app.config_dir, next_cfg) {
                    return (ipc::err(req.id, ErrorCode::BadState, e.0), false);
                }
                app.clipboard.apply_settings(next_cfg, &app.link_ctx);
            }

            (ipc::ok(req.id, app.clipboard.status_json()), false)
        }
        "kvm" => {
            let status = if let Some(val) = req.args.get("receive") {
                let Some(enable) = val.as_bool() else {
                    return (
                        ipc::err(req.id, ErrorCode::BadArgs, "'receive' must be a boolean"),
                        false,
                    );
                };
                // Off takes effect even if the setting cannot be saved.
                let stopped = if enable {
                    None
                } else {
                    kvm_set_receive(&app, false).await
                };
                if let Err(e) = identity::update_kvm_config(
                    &app.config_dir,
                    identity::KvmConfig { receive: enable },
                ) {
                    return (ipc::err(req.id, ErrorCode::BadState, e.0), false);
                }
                if enable {
                    kvm_set_receive(&app, true).await
                } else {
                    stopped
                }
            } else {
                kvm_status(&app).await
            };
            match status {
                Some(status) => (ipc::ok(req.id, status), false),
                None => (
                    ipc::err(req.id, ErrorCode::BadState, "daemon is stopping"),
                    false,
                ),
            }
        }
        other => {
            let truncated: String = other.chars().take(UNKNOWN_CMD_LIMIT).collect();
            (
                ipc::err(
                    req.id,
                    ErrorCode::UnknownCmd,
                    format!("unknown command: {truncated}"),
                ),
                false,
            )
        }
    }
}

async fn handle_connection(stream: UnixStream, app: Rc<AppState>, shutdown: ShutdownSignal) {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    loop {
        let line = match tokio::time::timeout(
            IDLE_TIMEOUT,
            read_line_limited(&mut reader, &mut Vec::new(), ipc::MAX_LINE),
        )
        .await
        {
            Ok(Ok(ReadLine::Line(line))) => line,
            Ok(Ok(ReadLine::TooLarge)) => {
                let resp = ipc::err(0, ErrorCode::TooLarge, "request line too large");
                let _ = write_half.write_all(&ipc::encode(&resp)).await;
                let _ = write_half.flush().await;
                break;
            }
            Ok(Ok(ReadLine::Eof)) => break,
            Ok(Err(e)) => {
                debug!("control socket read error: {e}");
                break;
            }
            Err(_elapsed) => break,
        };

        let req = match ipc::decode_request(&line) {
            Ok(r) => r,
            Err(err_resp) => {
                if write_half.write_all(&ipc::encode(&err_resp)).await.is_err()
                    || write_half.flush().await.is_err()
                {
                    break;
                }
                continue;
            }
        };

        let (resp, should_stop) = handle_command(&req, Rc::clone(&app)).await;

        if write_half.write_all(&ipc::encode(&resp)).await.is_err()
            || write_half.flush().await.is_err()
        {
            break;
        }

        if should_stop {
            shutdown.trigger();
            break;
        }
    }
}

async fn serve(
    sock_path: &Path,
    config_dir: PathBuf,
    cfg: DaemonConfig,
    user_cfg: identity::Config,
    identity: identity::Identity,
    trust: TrustStore,
) -> i32 {
    if let Err(code) = clear_existing_socket(sock_path).await {
        return code;
    }

    let server_cfg =
        match tls::build_server_config(identity.cert_der.clone_key(), identity.key_der.clone_key())
        {
            Ok(c) => c,
            Err(e) => {
                error!("failed to build TLS server config: {e}");
                return 1;
            }
        };
    let client_cfg =
        match tls::build_client_config(identity.cert_der.clone_key(), identity.key_der.clone_key())
        {
            Ok(c) => c,
            Err(e) => {
                error!("failed to build TLS client config: {e}");
                return 1;
            }
        };

    let (tcp_listener, tcp_port) = match bind_tcp_listener(cfg.tcp_port) {
        Ok(v) => v,
        Err(e) => {
            error!("failed to bind TCP listener: {e}");
            return 1;
        }
    };

    let (udp_socket, udp_listen) = if cfg.udp_port == 0 {
        match discovery::bind_send_only_socket() {
            Ok(s) => (Rc::new(s), false),
            Err(e) => {
                error!("failed to bind send-only UDP socket: {e}");
                return 1;
            }
        }
    } else {
        match discovery::bind_listen_socket(cfg.udp_port) {
            Ok(s) => (Rc::new(s), true),
            Err(e) => {
                error!(
                    "failed to bind UDP discovery socket on port {}: {e}",
                    cfg.udp_port
                );
                return 1;
            }
        }
    };

    let listener = match UnixListener::bind(sock_path) {
        Ok(l) => l,
        Err(e) => {
            error!("failed to bind socket {}: {e}", sock_path.display());
            return 1;
        }
    };

    if let Err(e) = fs::set_permissions(sock_path, Permissions::from_mode(0o600)) {
        error!("failed to set permissions on {}: {e}", sock_path.display());
        let _ = fs::remove_file(sock_path);
        return 1;
    }

    let mut sigterm = match signal(SignalKind::terminate()) {
        Ok(s) => s,
        Err(e) => {
            error!("failed to register SIGTERM handler: {e}");
            let _ = fs::remove_file(sock_path);
            return 1;
        }
    };
    let mut sigint = match signal(SignalKind::interrupt()) {
        Ok(s) => s,
        Err(e) => {
            error!("failed to register SIGINT handler: {e}");
            let _ = fs::remove_file(sock_path);
            return 1;
        }
    };

    let device_id = identity.device_id.clone();
    let (clip_event_tx, mut clip_event_rx) = mpsc::unbounded_channel::<ClipboardEvent>();
    let (kvm_event_tx, mut kvm_event_rx) = mpsc::unbounded_channel::<KvmEvent>();
    let (kvm_ctl_tx, mut kvm_ctl_rx) = mpsc::unbounded_channel::<KvmCtl>();
    let mut reg = Registry::new(trust, &identity);
    reg.set_clipboard_tx(clip_event_tx);
    reg.set_kvm_tx(kvm_event_tx);
    let registry = Rc::new(RefCell::new(reg));
    let link_ctx = Rc::new(LinkContext {
        identity: Rc::new(identity),
        server_cfg,
        client_cfg,
        registry,
        pair_timeout: cfg.pair_timeout,
        test_mode: cfg.test_mode,
    });

    let payload_state = Rc::new(PayloadState::new(cfg.payload_limits));
    let clipboard_ctrl = ClipboardController::new(user_cfg.clipboard, payload_state);
    if user_cfg.clipboard.sync {
        clipboard_ctrl.start_backend(&link_ctx);
    }

    let mut kvm_mgr = KvmManager::new(kvm_ctl_tx.clone());
    if user_cfg.kvm.receive {
        kvm_mgr.start_receiving();
    }

    let initial_adapters = netif::adapters();
    let initial_key_set = netwatch::adapter_key_set(&initial_adapters);
    let adapters = Rc::new(RefCell::new(initial_adapters.clone()));
    let extra_targets = discovery::parse_announce_to(&user_cfg.announce_to);

    let mdns_svc = if user_cfg.mdns {
        MdnsService::bind(cfg.mdns_port, &link_ctx, tcp_port, &initial_adapters)
    } else {
        None
    };

    let app = Rc::new(AppState {
        started: Instant::now(),
        config_dir,
        tcp_port,
        udp_port: cfg.udp_port,
        adapters: Rc::clone(&adapters),
        extra_targets,
        discovery_targets_override: cfg.discovery_targets_override,
        mdns_enabled: mdns_svc.is_some(),
        udp_socket: Rc::clone(&udp_socket),
        link_ctx: Rc::clone(&link_ctx),
        clipboard: clipboard_ctrl,
        kvm_ctl_tx,
    });

    let start_targets = current_targets(&app);
    if !start_targets.is_empty() {
        let _ = discovery::announce(&app.udp_socket, &link_ctx, tcp_port, &start_targets).await;
    }

    if udp_listen {
        tokio::task::spawn_local(discovery::listen_loop(
            Rc::clone(&udp_socket),
            Rc::clone(&link_ctx),
            tcp_port,
        ));
    }

    if let Some(ref svc) = mdns_svc {
        tokio::task::spawn_local(
            Rc::clone(svc).listen_loop(Rc::clone(&link_ctx), Rc::clone(&adapters)),
        );
        svc.startup_announce_and_browse(initial_adapters, cfg.test_mode)
            .await;
    }

    {
        let app_watch = Rc::clone(&app);
        let mdns_watch = mdns_svc.clone();
        let test_mode = cfg.test_mode;
        tokio::task::spawn_local(netwatch::watch(initial_key_set, move |new_adapters| {
            let app_inner = Rc::clone(&app_watch);
            let mdns_inner = mdns_watch.clone();
            async move {
                *app_inner.adapters.borrow_mut() = new_adapters.clone();
                let targets = current_targets(&app_inner);
                if !targets.is_empty() {
                    let _ = discovery::announce(
                        &app_inner.udp_socket,
                        &app_inner.link_ctx,
                        app_inner.tcp_port,
                        &targets,
                    )
                    .await;
                }
                if let Some(ref svc) = mdns_inner {
                    svc.startup_announce_and_browse(new_adapters, test_mode)
                        .await;
                }
            }
        }));
    }

    let shutdown = ShutdownSignal::default();

    info!(
        "ready socket={} pid={} device={} tcp={} udp={}",
        sock_path.display(),
        std::process::id(),
        device_id,
        tcp_port,
        cfg.udp_port,
    );

    let mut lane_buf = vec![0u8; kvm::lane::MAX_DATAGRAM_LEN + 1];

    loop {
        let lane_sock = kvm_mgr.lane_socket.clone();
        let kvm_deadline = kvm_mgr.next_timer_deadline();
        tokio::select! {
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _addr)) => {
                        let sd = shutdown.clone();
                        let app_clone = Rc::clone(&app);
                        tokio::task::spawn_local(handle_connection(stream, app_clone, sd));
                    }
                    Err(e) => {
                        error!("accept failed: {e}");
                        break;
                    }
                }
            }
            tcp_accepted = tcp_listener.accept() => {
                match tcp_accepted {
                    Ok((stream, addr)) => {
                        let ctx = Rc::clone(&link_ctx);
                        tokio::task::spawn_local(link::handle_incoming(ctx, stream, addr));
                    }
                    Err(e) => {
                        debug!("TCP accept error: {e}");
                    }
                }
            }
            Some(ev) = clip_event_rx.recv() => {
                app.clipboard.handle_event(ev, &link_ctx);
            }
            Some(ev) = kvm_event_rx.recv() => {
                match ev {
                    KvmEvent::PeerReady { device_id, link_id, peer_ip, lane_keys } => {
                        kvm_mgr.on_peer_ready(device_id, link_id, peer_ip, lane_keys).await;
                    }
                    KvmEvent::Unpaired { device_id } => {
                        kvm_mgr.on_unpaired(&device_id).await;
                    }
                    KvmEvent::LinkLost { device_id } => {
                        kvm_mgr.on_link_lost(&device_id).await;
                    }
                    KvmEvent::IncomingPacket { device_id, packet } => {
                        let reply_tx = link_ctx
                            .registry
                            .borrow()
                            .devices
                            .get(&device_id)
                            .and_then(|d| d.link.as_ref())
                            .map(|l| l.tx.clone());
                        kvm_mgr.handle_packet(&device_id, packet, reply_tx).await;
                    }
                }
            }
            Some(ctl) = kvm_ctl_rx.recv() => {
                kvm_mgr.handle_ctl(ctl).await;
            }
            Some((n, from)) = recv_lane(&lane_sock, &mut lane_buf) => {
                kvm_mgr.handle_datagram(&lane_buf[..n], from).await;
            }
            () = wait_deadline(kvm_deadline) => {
                kvm_mgr.on_tick().await;
            }
            () = shutdown.wait() => break,
            _ = sigterm.recv() => break,
            _ = sigint.recv() => break,
        }
    }

    kvm_mgr.stop_receiving().await;
    app.clipboard.stop_backend();

    if let Some(ref svc) = mdns_svc {
        let snapshot = adapters.borrow().clone();
        svc.send_goodbye(&snapshot).await;
    }

    drop(listener);
    if let Err(e) = fs::remove_file(sock_path)
        && e.kind() != ErrorKind::NotFound
    {
        warn!("failed to remove socket {}: {e}", sock_path.display());
    }
    info!("stopped");
    0
}

async fn recv_lane(sock: &Option<Rc<UdpSocket>>, buf: &mut [u8]) -> Option<(usize, SocketAddr)> {
    match sock {
        Some(s) => s.recv_from(buf).await.ok(),
        None => std::future::pending().await,
    }
}

async fn wait_deadline(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await,
        None => std::future::pending().await,
    }
}

trait CertClone {
    fn clone_key(&self) -> Self;
}

impl CertClone for rustls::pki_types::CertificateDer<'static> {
    fn clone_key(&self) -> Self {
        self.clone().into_owned()
    }
}

pub fn run() -> i32 {
    let runtime_dir = match paths::runtime_dir() {
        Ok(d) => d,
        Err(e) => {
            error!("{e}");
            return 2;
        }
    };
    let config_dir = match paths::config_dir() {
        Ok(d) => d,
        Err(e) => {
            error!("{e}");
            return 2;
        }
    };
    let data_dir = match paths::data_dir() {
        Ok(d) => d,
        Err(e) => {
            error!("{e}");
            return 2;
        }
    };

    let cfg = match parse_env_config() {
        Ok(c) => c,
        Err(e) => {
            error!("{e}");
            return 1;
        }
    };

    if let Err(e) = fsutil::ensure_private_dir(&runtime_dir) {
        error!(
            "failed to prepare runtime directory {}: {e}",
            runtime_dir.display()
        );
        return 1;
    }

    let (identity, user_cfg) = match identity::load_or_create_with_config(&data_dir, &config_dir) {
        Ok(v) => v,
        Err(e) => {
            error!("{e}");
            return 1;
        }
    };

    let trust = match TrustStore::load(&data_dir) {
        Ok(t) => t,
        Err(e) => {
            error!("failed to load trust store: {e}");
            return 1;
        }
    };

    let sock_path = runtime_dir.join("ctl.sock");

    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            error!("failed to start runtime: {e}");
            return 1;
        }
    };

    let local = LocalSet::new();
    rt.block_on(local.run_until(serve(
        &sock_path, config_dir, cfg, user_cfg, identity, trust,
    )))
}
