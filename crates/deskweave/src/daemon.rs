// SPDX-License-Identifier: GPL-3.0-only

use std::cell::RefCell;
use std::fs::{self, Permissions};
use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::task::{Poll, Waker};
use std::time::{Duration, Instant};

use deskweave_core::ipc::{self, ErrorCode, Response};
use deskweave_core::paths;
use log::{debug, error, info, warn};
use serde_json::{Value, json};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, UdpSocket, UnixListener, UnixStream};
use tokio::signal::unix::{SignalKind, signal};
use tokio::task::LocalSet;

#[cfg(feature = "clipboard")]
use crate::clipboard::controller::ClipboardController;
use crate::devices::{LinkMsg, Registry};
use crate::discovery;
use crate::features::{self, Features, Refusal};
#[cfg(feature = "files")]
use crate::files::Files;
use crate::fsutil;
use crate::identity::{self, Config};
#[cfg(feature = "kvm")]
use crate::kvm::parse_edge;
#[cfg(feature = "kvm")]
use crate::kvm::service::KvmService;
use crate::link::{self, LinkContext, ReadLine, read_line_limited};
#[cfg(feature = "mdns")]
use crate::mdns::{self, Mdns};
use crate::netif::{self, Adapter};
use crate::netwatch;
#[cfg(feature = "notifications")]
use crate::notify;
use crate::packet::{self, Packet};
use crate::pairing::PairState;
#[cfg(any(feature = "clipboard", feature = "files", feature = "notifications"))]
use crate::payload::PayloadLimits;
use crate::policy;
use crate::tls;
use crate::trust::TrustStore;

const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const UNKNOWN_CMD_LIMIT: usize = 64;
const DEFAULT_PAIR_TIMEOUT_MS: u64 = 30_000;

struct DaemonConfig {
    tcp_port: Option<u16>,
    udp_port: u16,
    #[cfg(feature = "mdns")]
    mdns_port: u16,
    discovery_targets_override: Option<Vec<SocketAddr>>,
    test_mode: bool,
    pair_timeout: Duration,
    #[cfg(any(feature = "clipboard", feature = "files", feature = "notifications"))]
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

    #[cfg(feature = "mdns")]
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

    #[cfg(any(feature = "clipboard", feature = "files", feature = "notifications"))]
    let payload_limits = PayloadLimits::from_env(test_mode)?;

    Ok(DaemonConfig {
        tcp_port,
        udp_port,
        #[cfg(feature = "mdns")]
        mdns_port,
        discovery_targets_override,
        test_mode,
        pair_timeout: Duration::from_millis(pair_timeout_ms),
        #[cfg(any(feature = "clipboard", feature = "files", feature = "notifications"))]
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

struct AppState {
    started: Instant,
    config_dir: PathBuf,
    features: Features,
    /// Held while a feature is being turned on or off: one change at a time.
    changing: tokio::sync::Mutex<()>,
    tcp_port: u16,
    udp_port: u16,
    adapters: Rc<RefCell<Vec<Adapter>>>,
    extra_targets: Vec<SocketAddrV4>,
    discovery_targets_override: Option<Vec<SocketAddr>>,
    #[cfg(feature = "mdns")]
    mdns_port: u16,
    #[cfg(feature = "mdns")]
    mdns: RefCell<Option<Rc<Mdns>>>,
    udp_socket: Rc<UdpSocket>,
    link_ctx: Rc<LinkContext>,
    #[cfg(feature = "clipboard")]
    clipboard: Rc<ClipboardController>,
    #[cfg(feature = "files")]
    files: Result<Rc<Files>, Refusal>,
    /// Runs also while sending and receiving are off, but not if both are locked off.
    #[cfg(feature = "kvm")]
    kvm: Result<KvmService, Refusal>,
    #[cfg(feature = "notifications")]
    payload_limits: PayloadLimits,
}

fn current_targets(app: &AppState) -> Vec<SocketAddr> {
    if let Some(ref targets) = app.discovery_targets_override {
        return targets.clone();
    }
    let registry = app.link_ctx.registry.borrow();
    let last_seen = registry.trust.iter().filter_map(|d| d.last_address);
    discovery::announce_targets(&app.adapters.borrow(), &app.extra_targets, last_seen)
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
    // Between the user's look at the code and this command, another request may have come.
    if let Some(seen) = req.args.get("code")
        && seen.as_str() != entry.pairing.pending_code()
    {
        let message = "the pairing request has changed; look at: deskweave devices";
        return Err(ipc::err(req.id, ErrorCode::BadState, message));
    }
    Ok((dev_id, connected))
}

/// Changes the settings of one section, saves them, and turns its features on or off. When that
/// cannot be saved, turning on fails, but turning off works and returns a warning.
async fn change_section(
    app: &AppState,
    section: &str,
    turns_on: bool,
    edit: impl FnOnce(&mut Config) -> Result<(), Refusal>,
) -> Result<Option<String>, Refusal> {
    let _one_at_a_time = app.changing.lock().await;
    let mut config = app.features.stored();
    edit(&mut config)?;
    let mut warning = None;
    if let Err(e) = identity::save_section(&app.config_dir, &config, section) {
        if turns_on {
            return Err(Refusal(ErrorCode::BadState, e.0));
        }
        warning = Some(format!("it will be on again after a restart: {}", e.0));
    }
    app.features.store(config);

    match section {
        #[cfg(feature = "mdns")]
        "mdns" => {
            if !app.features.config().mdns {
                let mdns = app.mdns.take();
                if let Some(mdns) = mdns {
                    mdns.stop().await;
                }
            } else if app.mdns.borrow().is_none() {
                let (ctx, port) = (&app.link_ctx, app.mdns_port);
                let mdns = Mdns::start(port, ctx, app.tcp_port, &app.adapters).await;
                *app.mdns.borrow_mut() = mdns.map(Rc::new);
            }
        }
        #[cfg(feature = "clipboard")]
        "clipboard" => {
            let settings = app.features.config().clipboard;
            app.clipboard.apply(settings, &app.link_ctx).await;
        }
        #[cfg(feature = "files")]
        "files" => {
            if let Ok(files) = &app.files {
                let slow = files.apply(app.features.config().files).await;
                warning = warning.or(slow);
            }
        }
        #[cfg(feature = "kvm")]
        "kvm" => {
            if let Ok(kvm) = &app.kvm {
                kvm.apply(app.features.config().kvm, turns_on).await;
            }
        }
        #[cfg(feature = "notifications")]
        "notifications" => {
            let on = app.features.config().notifications.receive;
            notify::switch(&app.link_ctx, app.payload_limits, on).await;
        }
        _ => {}
    }
    if !turns_on {
        release_memory();
    }
    Ok(warning)
}

/// Gives the memory that a feature freed back to the system.
pub(crate) fn release_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: `malloc_trim` only returns free memory; it has no other requirements.
    unsafe {
        libc::malloc_trim(0);
    }
}

fn answer(id: u64, result: Result<Value, Refusal>) -> Response {
    match result {
        Ok(value) => ipc::ok(id, value),
        Err(Refusal(code, message)) => ipc::err(id, code, message),
    }
}

/// Reads the switches `names` from the request. Each may be missing.
fn switches<const N: usize>(
    req: &ipc::Request,
    names: [&str; N],
) -> Result<[Option<bool>; N], Refusal> {
    let mut out = [None; N];
    for (slot, name) in out.iter_mut().zip(names) {
        if let Some(value) = req.args.get(name) {
            let msg = || Refusal(ErrorCode::BadArgs, format!("'{name}' must be a boolean"));
            *slot = Some(value.as_bool().ok_or_else(msg)?);
        }
    }
    Ok(out)
}

fn with_warning(mut result: Value, warning: Option<String>) -> Value {
    if let Some(warning) = warning {
        result["warning"] = json!(warning);
    }
    result
}

/// The `feature` command: turns one feature on, with what it needs, or off.
async fn feature_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    let bad_args = |name| Refusal(ErrorCode::BadArgs, format!("missing or invalid '{name}'"));
    let id = req.args.get("id").and_then(Value::as_str);
    let id = id.ok_or_else(|| bad_args("id"))?;
    let [on] = switches(req, ["on"])?;
    let on = on.ok_or_else(|| bad_args("on"))?;

    let section = features::find(id)?.section;
    let mut also = Vec::new();
    let warning = change_section(app, section, on, |config| {
        also = app.features.switch_with_needs(config, id, on)?;
        Ok(())
    })
    .await?;
    let mut result = app.features.list();
    if !also.is_empty() {
        result["alsoOn"] = json!(also);
    }
    Ok(with_warning(result, warning))
}

/// The `clipboard` command: changes the given settings and returns the status.
#[cfg(feature = "clipboard")]
async fn clipboard_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    let given = switches(req, ["sync", "images", "sendConcealed"])?;
    if given.contains(&Some(true)) && given.contains(&Some(false)) {
        // Else a setting that cannot be saved would also keep something on.
        let msg = "turn on and turn off in separate requests".to_owned();
        return Err(Refusal(ErrorCode::BadArgs, msg));
    }
    let mut warning = None;
    if given.iter().any(Option::is_some) {
        let [sync, images, send_concealed] = given;
        warning = change_section(app, "clipboard", given.contains(&Some(true)), |config| {
            for (id, on) in [
                (features::CLIPBOARD, sync),
                (features::CLIPBOARD_IMAGES, images),
            ] {
                if let Some(on) = on {
                    app.features.switch(config, id, on)?;
                }
            }
            if let Some(on) = send_concealed {
                config.clipboard.send_concealed = on;
            }
            Ok(())
        })
        .await?;
    }
    let status = app.clipboard.status_json(&app.link_ctx.registry.borrow());
    Ok(with_warning(status, warning))
}

/// The `files` command: changes the folder or cancels a transfer if asked to, and returns the status.
#[cfg(feature = "files")]
async fn files_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    let files = app.files.as_ref().map_err(Clone::clone)?;
    let bad_args = |msg: &str| Refusal(ErrorCode::BadArgs, msg.to_owned());
    if let Some(id) = req.args.get("cancel") {
        files.cancel(
            id.as_u64()
                .ok_or_else(|| bad_args("'cancel' must be a number"))?,
        )?;
    }
    if let Some(folder) = req.args.get("folder") {
        let folder = folder
            .as_str()
            .filter(|f| f.is_empty() || f.starts_with('/'));
        let folder = folder.ok_or_else(|| bad_args("'folder' must be an absolute path"))?;
        if !folder.is_empty() && !Files::is_folder(folder).await {
            return Err(bad_args("there is no such folder"));
        }
        change_section(app, "files", true, |config| {
            folder.clone_into(&mut config.files.folder);
            Ok(())
        })
        .await?;
    }
    Ok(files.status().await)
}

/// The `send` command: sends files and links to one device.
#[cfg(feature = "files")]
async fn send_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    app.features.check(features::FILES_SEND)?;
    let files = app.files.as_ref().map_err(Clone::clone)?;
    let bad_args = |name| Refusal(ErrorCode::BadArgs, format!("missing or invalid '{name}'"));
    let device = req.args.get("id").and_then(Value::as_str);
    let device = device.ok_or_else(|| bad_args("id"))?;
    let strings = |name| {
        let Some(list) = req.args.get(name) else {
            return Ok(Vec::new());
        };
        let list = list.as_array().ok_or_else(|| bad_args(name))?;
        let strings = list.iter().map(|v| v.as_str().map(str::to_owned));
        let strings: Option<Vec<String>> = strings.collect();
        strings.ok_or_else(|| bad_args(name))
    };
    let transfer = files.send(device, strings("paths")?, strings("urls")?);
    Ok(json!({ "transfer": transfer.await? }))
}

/// The `kvm` command: changes one setting if asked to, and returns the status.
#[cfg(feature = "kvm")]
async fn kvm_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    let bad_args = |msg: &str| Refusal(ErrorCode::BadArgs, msg.to_owned());
    let [receive, send] = switches(req, ["receive", "send"])?;
    let (place, unplace) = (req.args.get("place"), req.args.get("unplace"));
    let given = [
        receive.is_some(),
        send.is_some(),
        place.is_some(),
        unplace.is_some(),
    ];
    if given.iter().filter(|given| **given).count() > 1 {
        return Err(bad_args("change one setting per request"));
    }
    let kvm = app.kvm.as_ref().map_err(Clone::clone)?;
    let mut warning = None;
    for (id, on) in [(features::KVM_RECEIVE, receive), (features::KVM_SEND, send)] {
        if let Some(on) = on {
            let switch = |config: &mut Config| app.features.switch(config, id, on).map(|_| ());
            warning = change_section(app, "kvm", on, switch).await?;
        }
    }
    if let Some(place) = place {
        let text = |name| place.get(name).and_then(Value::as_str);
        let device = text("device").ok_or_else(|| bad_args("missing or invalid 'device'"))?;
        let edge = text("edge").filter(|edge| parse_edge(edge).is_some());
        let edge = edge.ok_or_else(|| bad_args("'edge' must be left, right, top or bottom"))?;
        app.features.check(features::KVM_SEND)?;
        let registry = &app.link_ctx.registry;
        if !registry
            .borrow()
            .devices
            .get(device)
            .is_some_and(|d| d.paired)
        {
            let msg = "device is not paired".to_owned();
            return Err(Refusal(ErrorCode::NotFound, msg));
        }
        change_section(app, "kvm", true, |config| {
            let neighbours = &mut config.kvm.neighbours;
            neighbours.retain(|_, placed| placed != device);
            neighbours.insert(edge.to_owned(), device.to_owned());
            Ok(())
        })
        .await?;
    }
    if let Some(device) = unplace {
        let device = device.as_str();
        let device = device.ok_or_else(|| bad_args("'unplace' must be a device ID"))?;
        warning = change_section(app, "kvm", false, |config| {
            let neighbours = &mut config.kvm.neighbours;
            let before = neighbours.len();
            neighbours.retain(|_, placed| placed != device);
            if neighbours.len() == before {
                let msg = "this device is at no edge".to_owned();
                return Err(Refusal(ErrorCode::NotFound, msg));
            }
            Ok(())
        })
        .await?;
    }
    let stopping = || Refusal(ErrorCode::BadState, "daemon is stopping".to_owned());
    let status = kvm.status().await.ok_or_else(stopping)?;
    Ok(with_warning(status, warning))
}

/// The `notifications` command: changes one thing if asked to, and returns the list.
#[cfg(feature = "notifications")]
async fn notifications_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    let id = features::NOTIFICATIONS_RECEIVE;
    app.features.check(id)?;
    if req.args.len() > 1 {
        let msg = "change one thing per request".to_owned();
        return Err(Refusal(ErrorCode::BadArgs, msg));
    }
    let registry = &app.link_ctx.registry;
    let mut warning = None;
    if let [Some(on)] = switches(req, ["receive"])? {
        let switch = |config: &mut Config| app.features.switch(config, id, on).map(|_| ());
        warning = change_section(app, "notifications", on, switch).await?;
    } else if let Some((what, value)) = req.args.iter().next() {
        registry.borrow_mut().change_notification(what, value)?;
    }
    let status = registry.borrow_mut().notifications.status();
    Ok(with_warning(status, warning))
}

/// Saves that the emergency keys turned sending off.
#[cfg(feature = "kvm")]
async fn save_emergencies(app: Rc<AppState>) {
    let Ok(kvm) = &app.kvm else { return };
    loop {
        kvm.emergency().await;
        let off = |config: &mut Config| {
            config.kvm.send = false;
            Ok(())
        };
        if let Ok(Some(warning)) = change_section(&app, "kvm", false, off).await {
            warn!("kvm: sending is off, but {warning}");
        }
    }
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
                #[cfg(feature = "mdns")]
                mdns: app.mdns.borrow().is_some(),
                #[cfg(not(feature = "mdns"))]
                mdns: false,
                announce_targets,
                #[cfg(feature = "clipboard")]
                clipboard: app.clipboard.summary(),
                #[cfg(not(feature = "clipboard"))]
                clipboard: ipc::ClipboardStatus {
                    sync: false,
                    images: false,
                    backend: "none".to_owned(),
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
                    let code = entry.pairing.pending_code().map(str::to_owned);
                    reg.apply_effects(&dev_id, effects);
                    let result = json!({ "pair_state": state, "verification": code });
                    (ipc::ok(req.id, result), false)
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
        "features" => (ipc::ok(req.id, app.features.list()), false),
        "feature" => (answer(req.id, feature_command(req, &app).await), false),
        #[cfg(feature = "clipboard")]
        "clipboard" => (answer(req.id, clipboard_command(req, &app).await), false),
        #[cfg(feature = "kvm")]
        "kvm" => (answer(req.id, kvm_command(req, &app).await), false),
        #[cfg(feature = "files")]
        "files" => (answer(req.id, files_command(req, &app).await), false),
        #[cfg(feature = "files")]
        "files-text" => {
            let files = app.files.as_ref().map_err(Clone::clone);
            let text = files.map(|files| json!({ "text": files.text() }));
            (answer(req.id, text), false)
        }
        #[cfg(feature = "files")]
        "send" => (answer(req.id, send_command(req, &app).await), false),
        #[cfg(not(feature = "files"))]
        "send" => {
            let missing = app.features.check(features::FILES_SEND);
            (answer(req.id, missing.map(|_| Value::Null)), false)
        }
        #[cfg(feature = "notifications")]
        "notifications" => (
            answer(req.id, notifications_command(req, &app).await),
            false,
        ),
        #[cfg(not(feature = "notifications"))]
        "notifications" => {
            let missing = app.features.check(features::NOTIFICATIONS_RECEIVE);
            (answer(req.id, missing.map(|_| Value::Null)), false)
        }
        #[cfg(not(feature = "files"))]
        "files" | "files-text" => {
            let missing = app.features.check(features::FILES_RECEIVE);
            (answer(req.id, missing.map(|_| Value::Null)), false)
        }
        #[cfg(not(feature = "clipboard"))]
        "clipboard" => {
            let missing = app.features.check(features::CLIPBOARD);
            (answer(req.id, missing.map(|_| Value::Null)), false)
        }
        #[cfg(not(feature = "kvm"))]
        "kvm" => {
            let missing = app.features.check(features::KVM_RECEIVE);
            (answer(req.id, missing.map(|_| Value::Null)), false)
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
        // A list of thousands of files.
        if line.len() > 64 * 1024 {
            drop((line, req));
            release_memory();
        }
    }
}

async fn serve(
    sock_path: &Path,
    config_dir: PathBuf,
    cfg: DaemonConfig,
    features: Features,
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
    let user_cfg = features.config();
    let registry = Rc::new(RefCell::new(Registry::new(
        trust,
        &identity,
        features.capabilities().incoming,
    )));
    let link_ctx = Rc::new(LinkContext {
        capabilities: features.capabilities(),
        identity: Rc::new(identity),
        server_cfg,
        client_cfg,
        registry,
        pair_timeout: cfg.pair_timeout,
        test_mode: cfg.test_mode,
    });

    // Before anything that can make a link: a link announces itself to them once.
    #[cfg(feature = "clipboard")]
    let clipboard = ClipboardController::start(user_cfg.clipboard, cfg.payload_limits, &link_ctx);
    #[cfg(feature = "files")]
    let files = features
        .check(features::FILES_RECEIVE)
        .or_else(|refusal| features.check(features::FILES_SEND).map_err(|_| refusal))
        .map(|_| Files::start(user_cfg.files.clone(), cfg.payload_limits, &link_ctx));
    #[cfg(feature = "kvm")]
    let kvm = features
        .check(features::KVM_RECEIVE)
        .or_else(|refusal| features.check(features::KVM_SEND).map_err(|_| refusal))
        .map(|_| KvmService::start(&link_ctx.registry, user_cfg.kvm));
    #[cfg(feature = "notifications")]
    notify::switch(
        &link_ctx,
        cfg.payload_limits,
        user_cfg.notifications.receive,
    )
    .await;

    let initial_adapters = netif::adapters();
    let initial_key_set = netwatch::adapter_key_set(&initial_adapters);
    let adapters = Rc::new(RefCell::new(initial_adapters));
    let extra_targets = discovery::parse_announce_to(&user_cfg.announce_to);

    #[cfg(feature = "mdns")]
    let mdns = if user_cfg.mdns {
        let mdns = Mdns::start(cfg.mdns_port, &link_ctx, tcp_port, &adapters).await;
        mdns.map(Rc::new)
    } else {
        None
    };

    let app = Rc::new(AppState {
        started: Instant::now(),
        config_dir,
        features,
        changing: tokio::sync::Mutex::new(()),
        tcp_port,
        udp_port: cfg.udp_port,
        adapters: Rc::clone(&adapters),
        extra_targets,
        discovery_targets_override: cfg.discovery_targets_override,
        #[cfg(feature = "mdns")]
        mdns_port: cfg.mdns_port,
        #[cfg(feature = "mdns")]
        mdns: RefCell::new(mdns),
        udp_socket: Rc::clone(&udp_socket),
        link_ctx: Rc::clone(&link_ctx),
        #[cfg(feature = "clipboard")]
        clipboard,
        #[cfg(feature = "files")]
        files,
        #[cfg(feature = "kvm")]
        kvm,
        #[cfg(feature = "notifications")]
        payload_limits: cfg.payload_limits,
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

    {
        let app_watch = Rc::clone(&app);
        tokio::task::spawn_local(netwatch::watch(initial_key_set, move |new_adapters| {
            let app_inner = Rc::clone(&app_watch);
            async move {
                *app_inner.adapters.borrow_mut() = new_adapters;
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
                #[cfg(feature = "mdns")]
                {
                    let mdns = app_inner.mdns.borrow().clone();
                    if let Some(mdns) = mdns {
                        mdns.announce().await;
                    }
                }
            }
        }));
    }

    #[cfg(feature = "kvm")]
    tokio::task::spawn_local(save_emergencies(Rc::clone(&app)));

    let shutdown = ShutdownSignal::default();

    info!(
        "ready socket={} pid={} device={} tcp={} udp={}",
        sock_path.display(),
        std::process::id(),
        device_id,
        tcp_port,
        cfg.udp_port,
    );

    loop {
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
            () = shutdown.wait() => break,
            _ = sigterm.recv() => break,
            _ = sigint.recv() => break,
        }
    }

    #[cfg(feature = "kvm")]
    if let Ok(kvm) = &app.kvm {
        kvm.stop().await;
    }
    #[cfg(feature = "files")]
    if let Ok(files) = &app.files {
        files.stop().await;
    }
    #[cfg(feature = "clipboard")]
    app.clipboard.stop().await;
    #[cfg(feature = "notifications")]
    notify::switch(&app.link_ctx, app.payload_limits, false).await;
    #[cfg(feature = "mdns")]
    {
        let mdns = app.mdns.take();
        if let Some(mdns) = mdns {
            mdns.stop().await;
        }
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

    let features = Features::new(user_cfg, policy::load());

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
        .thread_keep_alive(Duration::from_secs(1))
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            error!("failed to start runtime: {e}");
            return 1;
        }
    };

    let local = LocalSet::new();
    let code = rt.block_on(local.run_until(serve(
        &sock_path, config_dir, cfg, features, identity, trust,
    )));
    drop(local);
    // Not for ever: a disk that does not answer would keep the program alive.
    rt.shutdown_timeout(Duration::from_secs(1));
    code
}
