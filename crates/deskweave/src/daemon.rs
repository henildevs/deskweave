// SPDX-License-Identifier: GPL-3.0-only

use std::cell::RefCell;
#[cfg(feature = "kvm")]
use std::collections::BTreeMap;
use std::fs::{self, Permissions};
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::task::{Poll, Waker};
use std::time::{Duration, Instant};

use deskweave_core::ipc::{self, ErrorCode, Response};
use deskweave_core::paths;
use log::{debug, error, info, warn};
use serde_json::{Value, json};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, UdpSocket, UnixListener, UnixStream};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::Notify;
use tokio::task::LocalSet;

use crate::changes;
#[cfg(feature = "clipboard")]
use crate::clipboard::controller::ClipboardController;
use crate::devices::{DeviceEntry, LinkMsg, Registry};
use crate::discovery;
use crate::features::{self, Feature, Features, Reason, Refusal, WORDS};
#[cfg(feature = "files")]
use crate::files::Files;
use crate::fsutil;
#[cfg(all(feature = "icon", target_os = "linux"))]
use crate::icon;
use crate::identity::{self, Config};
#[cfg(feature = "kvm")]
use crate::kvm::parse_edge;
#[cfg(feature = "kvm")]
use crate::kvm::service::KvmService;
use crate::link::{self, CALL_AGAIN_AFTER, LinkContext, ReadLine, read_line_limited};
use crate::login::Login;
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
use crate::trust::{COLOURS, TrustStore};

const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const UNKNOWN_CMD_LIMIT: usize = 64;
const MAX_WATCHERS: usize = 4;
/// The command `connect` waits this long for the device, and then ends the attempt.
const CONNECT_ANSWER: Duration = Duration::from_secs(5);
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
    login: Login,
    features: Rc<Features>,
    /// Held while something is being changed: one change at a time.
    changing: tokio::sync::Mutex<()>,
    /// Each watcher has a copy.
    watchers: Rc<()>,
    /// Tells the watcher that is a window to come to the front. Gone with that watcher.
    window: RefCell<Weak<Notify>>,
    /// The program of the window that we have started.
    #[cfg(all(feature = "icon", target_os = "linux"))]
    window_runs: std::cell::Cell<bool>,
    /// Whether there is a panel that shows the icon. `None`: not known yet.
    #[cfg(all(feature = "icon", target_os = "linux"))]
    icon_shown: std::cell::Cell<Option<bool>>,
    /// The settings that the modules have now.
    applied: RefCell<Config>,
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
    // Its yes is there already, so ours or our no can come without a link.
    let accepted = entry.pairing.state() == PairState::AcceptedByPeer;
    if require_connected && !connected && !accepted {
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
    edit: &dyn Fn(&mut Config) -> Result<(), Refusal>,
) -> Result<Option<Reason>, Refusal> {
    let _one_at_a_time = app.changing.lock().await;
    let mut config = app.features.stored();
    edit(&mut config)?;
    let mut warning = None;
    if let Err(e) = identity::save_section(&app.config_dir, &config, section) {
        warning = Some(not_saved(turns_on, &e.0)?);
    }
    app.features.store(config);
    let slow = apply_settings(app, &[section], turns_on).await;
    Ok(warning.or(slow))
}

/// Brings the modules to the settings that count now: those of the sections `also`, and those
/// whose settings are not what they had. Whoever calls this holds `changing`.
#[allow(unused_variables, unused_mut)] // in a build without features
async fn apply_settings(app: &AppState, also: &[&str], turns_on: bool) -> Option<Reason> {
    let changes = app.link_ctx.registry.borrow().changes.clone();
    changes.mark(changes::SETTINGS);
    let config = app.features.config(&app.link_ctx.registry.borrow().trust);
    let before = app.applied.replace(config.clone());
    #[cfg(all(feature = "icon", target_os = "linux"))]
    if before.icon != config.icon {
        app.icon_shown.set(None);
    }
    let mut warning = None;
    #[cfg(feature = "clipboard")]
    app.clipboard.drop_notes(&app.link_ctx.registry.borrow());
    #[cfg(feature = "mdns")]
    if also.contains(&"mdns") || before.mdns != config.mdns {
        if !config.mdns {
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
    if also.contains(&"clipboard") || before.clipboard != config.clipboard {
        app.clipboard.apply(config.clipboard, &app.link_ctx).await;
        changes.mark(changes::CLIPBOARD);
    }
    #[cfg(feature = "files")]
    if (also.contains(&"files") || before.files != config.files)
        && let Ok(files) = &app.files
    {
        warning = files.apply(config.files).await.map(Reason::from);
        changes.mark(changes::FILES);
    }
    #[cfg(feature = "kvm")]
    if (also.contains(&"kvm") || before.kvm != config.kvm)
        && let Ok(kvm) = &app.kvm
    {
        kvm.apply(config.kvm, turns_on).await;
        changes.mark(changes::KVM);
    }
    #[cfg(feature = "notifications")]
    if also.contains(&"notifications") || before.notifications != config.notifications {
        let on = config.notifications.receive;
        notify::switch(&app.link_ctx, app.payload_limits, on).await;
        changes.mark(changes::NOTIFICATIONS);
    }
    if !turns_on {
        release_memory();
    }
    warning
}

/// Lets paired devices use features, or takes them away: saves it, tells the modules, and gives
/// each device a new link if it has to learn other lists. Returns what the user should know.
/// During a pause it is only saved.
async fn set_allowed(
    app: &Rc<AppState>,
    devices: &[String],
    ids: &[&'static str],
    on: bool,
) -> Result<Option<Reason>, Refusal> {
    let change = |registry: &mut Registry| {
        let mut notes = Vec::new();
        for device in devices {
            if let Err(e) = registry.trust.set_allowed(device, ids, on) {
                notes.push(not_saved(on, &e.to_string())?);
            }
        }
        if on && app.features.is_paused() {
            let text = "everything is off for now; it works after:  deskweave pause off";
            notes.push(Reason::new("paused", text));
        }
        Ok(notes)
    };
    change_rights(app, devices, ids, on, &change).await
}

/// Turns everything off for now, or on again: for all devices what [`set_allowed`] does for one.
async fn set_paused(app: &Rc<AppState>, paused: bool) -> Result<Option<Reason>, Refusal> {
    let devices: Vec<String> = {
        let registry = app.link_ctx.registry.borrow();
        registry.trust.iter().map(|d| d.device_id.clone()).collect()
    };
    let ids: Vec<&'static str> = features::FEATURES.iter().map(|f| f.id).collect();
    let change = |_registry: &mut Registry| {
        let mut config = app.features.stored();
        config.paused = paused;
        let mut notes = Vec::new();
        if let Err(e) = identity::save_section(&app.config_dir, &config, "paused") {
            notes.push(not_saved(!paused, &e.0)?);
        }
        app.features.store(config);
        // If it is on again before the modules hear of it, what was copied meanwhile must not go out.
        #[cfg(feature = "clipboard")]
        {
            app.clipboard.forget();
            _registry.changes.mark(changes::CLIPBOARD);
        }
        Ok(notes)
    };
    change_rights(app, &devices, &ids, !paused, &change).await
}

/// What cannot be saved is not turned on. Turning off works, with a warning.
fn not_saved(turns_on: bool, error: &str) -> Result<Reason, Refusal> {
    if turns_on {
        let msg = format!("cannot save it: {error}");
        return Err(Refusal(ErrorCode::BadState, msg, Some("not_saved")));
    }
    let text = format!("it will be on again after a restart: {error}");
    Ok(Reason::new("not_saved", text))
}

/// The one way in which rights change: `change` closes or opens the gate, and what follows from it
/// is done here.
async fn change_rights(
    app: &Rc<AppState>,
    devices: &[String],
    ids: &[&'static str],
    on: bool,
    change: &dyn Fn(&mut Registry) -> Result<Vec<Reason>, Refusal>,
) -> Result<Option<Reason>, Refusal> {
    #[cfg(feature = "clipboard")]
    let mut lost_images = false;
    let mut closed = Vec::new();
    let mut broken_off = false;
    let mut notes = {
        let mut reg = app.link_ctx.registry.borrow_mut();
        let had = |reg: &Registry, device: &String| {
            let had = ids.iter().filter(|id| reg.allows(device, id));
            had.copied().collect::<Vec<_>>()
        };
        let before: Vec<_> = devices.iter().map(|device| had(&reg, device)).collect();
        // From here on the gate is closed, or open.
        let notes = change(&mut reg)?;
        for (device, before) in devices.iter().zip(before) {
            #[cfg(feature = "files")]
            let is_busy = app.files.as_ref().is_ok_and(|files| files.is_busy(device));
            #[cfg(not(feature = "files"))]
            let is_busy = false;
            let after = had(&reg, device);
            let lost = before.into_iter().filter(|id| !after.contains(id));
            let lost: Vec<_> = lost.collect();
            #[cfg(feature = "clipboard")]
            (lost_images |= lost.contains(&features::CLIPBOARD_IMAGES));
            reg.take_away(device, &lost);
            // Before anything waits: until its link ends, a mouse on the lane still works.
            let address = reg.close_outdated_link(device);
            broken_off |= address.is_some() && is_busy;
            closed.push((device.clone(), address));
        }
        reg.changes.mark(changes::DEVICES);
        notes
    };
    let closed_at = Instant::now();
    if broken_off {
        let msg = "files were on their way; they may not arrive";
        notes.push(Reason::new("broken_off", msg));
    }

    let sections = ids.iter().filter_map(|id| features::find(id).ok());
    let sections: Vec<_> = sections.map(|f| f.section).collect();
    // Allowing again also tries again what did not start.
    let also = if on { &sections[..] } else { &[] };
    #[cfg(feature = "clipboard")]
    if lost_images {
        app.clipboard.end_transfers().await;
    }
    // Only now: another change can wait for a slow disk or for the user, and the gate must not.
    let one_at_a_time = app.changing.lock().await;
    notes.extend(apply_settings(app, also, on).await);
    drop(one_at_a_time);
    for (device, address) in closed {
        let wait = CALL_AGAIN_AFTER.saturating_sub(closed_at.elapsed());
        tokio::task::spawn_local(link_again(Rc::clone(app), device, address, wait));
    }
    let why = notes.iter().find_map(|note| note.why);
    let texts: Vec<String> = notes.into_iter().map(|note| note.text).collect();
    let text = texts.join("; ");
    Ok((!text.is_empty()).then_some(Reason { text, why }))
}

/// Once after a change, here or there: the device gets a link with its new lists. A phone needs the
/// wait: an earlier link would replace the old one there, and it would keep the old buttons.
async fn link_again(
    app: Rc<AppState>,
    device: String,
    mut closed: Option<SocketAddr>,
    mut wait: Duration,
) {
    loop {
        tokio::time::sleep(wait).await;
        let mut reg = app.link_ctx.registry.borrow_mut();
        // A link that was starting during the change still has the old lists.
        let outdated = reg.close_outdated_link(&device);
        if outdated.is_none() {
            if reg.has_link(&device) {
                return;
            }
            break;
        }
        (closed, wait) = (outdated, CALL_AGAIN_AFTER);
    }
    let Some(address) = closed else {
        return;
    };
    // Only to this device: a phone calls back even if it is linked.
    let targets = match (&app.discovery_targets_override, address.ip().to_canonical()) {
        (None, ip @ IpAddr::V4(_)) => vec![SocketAddr::new(ip, packet::UDP_PORT)],
        _ => current_targets(&app),
    };
    discovery::announce(&app.udp_socket, &app.link_ctx, app.tcp_port, &targets).await;
}

/// Until plan 05c one switch counted for all devices. Once, each device that has no choice of its
/// own yet gets what is on. So what worked goes on working, and nothing else is turned on.
fn take_over_switches(config_dir: &Path, features: &Features, trust: &mut TrustStore) {
    let (on, config) = features.old_switches();
    let new: Vec<_> = trust
        .iter()
        .filter(|d| d.allow.is_none())
        .cloned()
        .collect();
    let mut all_saved = true;
    for mut device in new {
        // They did nothing for a phone until now.
        let is_phone = features::PHONES.contains(&device.device_type.as_str());
        let fits = on.iter().filter(|f| !(is_phone && f.section == "kvm"));
        device.allow = Some(fits.map(|f| f.id.to_owned()).collect());
        let id = device.device_id.clone();
        info!("{id} may use what was on: {:?}", device.allow);
        if let Err(e) = trust.keep(device) {
            warn!("cannot save what {id} may use; the next start tries again: {e}");
            all_saved = false;
        }
    }
    if on.is_empty() || !all_saved {
        return;
    }
    let mut sections: Vec<_> = on.iter().map(|f| f.section).collect();
    sections.dedup();
    for section in sections {
        info!("the switches of '{section}' are off now: each device has its own choice");
        if let Err(e) = identity::save_section(config_dir, &config, section) {
            warn!("cannot save that the old switches are off: {}", e.0);
        }
    }
    features.store(config);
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
        Err(Refusal(code, message, why)) => {
            let mut response = ipc::err(id, code, message);
            if let Some(error) = &mut response.error {
                error.why = why.map(str::to_owned);
            }
            response
        }
    }
}

/// Refuses what a command does not know. Older ones had switches that are gone.
#[cfg(any(feature = "clipboard", feature = "kvm"))]
fn only(req: &ipc::Request, known: &[&str]) -> Result<(), Refusal> {
    match req.args.keys().find(|name| !known.contains(&name.as_str())) {
        Some(name) => {
            let msg =
                format!("unknown argument '{name}'; features are changed with allow and deny");
            Err(Refusal(ErrorCode::BadArgs, msg, None))
        }
        None => Ok(()),
    }
}

fn with_warning(mut result: Value, warning: Option<Reason>) -> Value {
    if let Some(warning) = warning {
        result["warning"] = json!(warning.text);
        result["warningWhy"] = json!(warning.why);
    }
    result
}

/// Turns a feature on or off that belongs to no device.
async fn switch_global(app: &AppState, f: &Feature, on: bool) -> Result<Option<Reason>, Refusal> {
    if on {
        app.features.check(f.id)?;
    }
    let switch = |config: &mut Config| {
        *(f.switch)(config) = on;
        Ok(())
    };
    change_section(app, f.section, on, &switch).await
}

/// The `feature` command: takes a feature from all devices, or turns a global one on or off.
async fn feature_command(req: &ipc::Request, app: &Rc<AppState>) -> Result<Value, Refusal> {
    let bad_args = |name| Refusal(ErrorCode::BadArgs, missing(name), None);
    let id = req.args.get("id").and_then(Value::as_str);
    let id = id.ok_or_else(|| bad_args("id"))?;
    let on = req.args.get("on").and_then(Value::as_bool);
    let on = on.ok_or_else(|| bad_args("on"))?;

    let registry = &app.link_ctx.registry;
    let global = features::find(id).ok().filter(|f| f.global);
    let warning = if let Some(f) = global {
        switch_global(app, f, on).await?
    } else {
        let ids = app.features.choose(id, on)?;
        if on {
            let msg = format!(
                "each device has its own choice. To allow it for one, type:  \
                 deskweave allow <device> {id}"
            );
            return Err(Refusal(ErrorCode::BadState, msg, None));
        }
        let devices = registry
            .borrow()
            .trust
            .iter()
            .map(|d| d.device_id.clone())
            .collect::<Vec<_>>();
        set_allowed(app, &devices, &ids, false).await?
    };
    let result = app.features.list(&registry.borrow().trust);
    Ok(with_warning(result, warning))
}

/// The commands `allow` and `deny`: change what one paired device may use, and return its entry.
async fn choice_command(
    req: &ipc::Request,
    app: &Rc<AppState>,
    on: bool,
) -> Result<Value, Refusal> {
    let refuse = |code, msg: &str| Refusal(code, msg.to_owned(), None);
    let device = req.args.get("id").and_then(Value::as_str);
    let device = device.ok_or_else(|| refuse(ErrorCode::BadArgs, "missing or invalid 'id'"))?;
    let registry = &app.link_ctx.registry;
    {
        let reg = registry.borrow();
        let entry = reg.devices.get(device);
        let entry = entry.ok_or_else(|| refuse(ErrorCode::NotFound, "device not found"))?;
        if !entry.paired {
            return Err(refuse(ErrorCode::BadState, "not paired"));
        }
        if reg.trust.get(device).is_none() {
            let msg = "the pairing with this device could not be saved, so it may do nothing. \
                       Look at the log, then unpair it and pair again";
            return Err(refuse(ErrorCode::BadState, msg));
        }
    }
    let words = req.args.get("features").and_then(Value::as_array);
    let words = words.into_iter().flatten().map(Value::as_str);
    let words: Option<Vec<&str>> = words.collect();
    let words = words.filter(|words| !words.is_empty()).ok_or_else(|| {
        let words: Vec<&str> = WORDS.iter().map(|w| w.word).collect();
        let msg = format!("say what, one or more of: {}", words.join(", "));
        Refusal(ErrorCode::BadArgs, msg, None)
    })?;
    let mut ids = Vec::new();
    for word in words {
        ids.extend(app.features.choose(word, on)?);
    }
    ids.sort_unstable();
    ids.dedup();
    // Known only until the link closes.
    let not_there = registry.borrow().not_there(device, &ids);
    let warning = set_allowed(app, &[device.to_owned()], &ids, on).await?;
    let reg = registry.borrow();
    // Unpaired while we waited.
    let entry = reg.devices.get(device);
    let entry = entry.ok_or_else(|| refuse(ErrorCode::NotFound, "device not found"))?;
    #[cfg(all(feature = "kvm", target_os = "macos"))]
    if on
        && ids.contains(&features::KVM_RECEIVE)
        && !features::PHONES.contains(&entry.device_type.as_str())
    {
        crate::kvm::macos::ask_for_permission();
    }
    let mut result = reg.device_json(entry);
    if on {
        result["notThere"] = json!(not_there);
    }
    Ok(with_warning(result, warning))
}

/// The `clipboard` command: changes the setting if asked to, and returns the status.
#[cfg(feature = "clipboard")]
async fn clipboard_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    only(req, &["sendConcealed", "show"])?;
    let mut warning = None;
    if let Some(on) = req.args.get("sendConcealed") {
        let msg = || {
            let msg = "'sendConcealed' must be a boolean".to_owned();
            Refusal(ErrorCode::BadArgs, msg, None)
        };
        let on = on.as_bool().ok_or_else(msg)?;
        let switch = |config: &mut Config| {
            config.clipboard.send_concealed = on;
            Ok(())
        };
        warning = change_section(app, "clipboard", on, &switch).await?;
    }
    let registry = app.link_ctx.registry.borrow();
    let mut status = app.clipboard.status_json(&registry);
    if req.args.get("show") == Some(&json!(true)) {
        status["text"] = json!(app.clipboard.text_from_device(&registry));
    }
    Ok(with_warning(status, warning))
}

/// The `files` command: changes the folder or cancels a transfer if asked to, and returns the status.
#[cfg(feature = "files")]
async fn files_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    let files = app.files.as_ref().map_err(Clone::clone)?;
    let bad_args = |msg: &str| Refusal(ErrorCode::BadArgs, msg.to_owned(), None);
    if let Some(id) = req.args.get("cancel") {
        files.cancel(
            id.as_u64()
                .ok_or_else(|| bad_args("'cancel' must be a number"))?,
        )?;
    }
    if let Some(folder) = req.args.get("folder") {
        change_folder(app, folder).await?;
    }
    Ok(files.status().await)
}

/// Received files go there from now on. An empty one stands for Downloads.
#[cfg(feature = "files")]
async fn change_folder(app: &AppState, folder: &Value) -> Result<(), Refusal> {
    let folder = folder
        .as_str()
        .filter(|f| f.is_empty() || f.starts_with('/'));
    let folder = folder.ok_or_else(|| {
        let msg = "'folder' must be an absolute path".to_owned();
        Refusal(ErrorCode::BadArgs, msg, None)
    })?;
    if !folder.is_empty() && !Files::is_folder(folder).await {
        let msg = "there is no such folder".to_owned();
        return Err(Refusal(ErrorCode::BadArgs, msg, Some("folder_missing")));
    }
    change_section(app, "files", true, &|config| {
        folder.clone_into(&mut config.files.folder);
        Ok(())
    })
    .await?;
    Ok(())
}

/// The `settings` command: changes one setting of this computer if asked to, and returns them.
async fn settings_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    let bad_args = |msg: String| Refusal(ErrorCode::BadArgs, msg, None);
    if req.args.len() > 1 {
        return Err(bad_args("change one setting per request".to_owned()));
    }
    let mut warning = None;
    if let Some(on) = req.args.get("icon") {
        let on = on.as_bool().ok_or_else(|| bad_args(missing("icon")))?;
        warning = switch_global(app, features::find(features::ICON)?, on).await?;
    } else if let Some(on) = req.args.get("startAtLogin") {
        let on = on.as_bool();
        let on = on.ok_or_else(|| bad_args(missing("startAtLogin")))?;
        let refused = |e| Refusal(ErrorCode::BadState, e, Some("not_saved"));
        app.login.set(on).map_err(refused)?;
        app.link_ctx
            .registry
            .borrow()
            .changes
            .mark(changes::SETTINGS);
    } else if let Some((what, value)) = req.args.iter().next() {
        let text = value.as_str().unwrap_or_default().trim();
        let section = match what.as_str() {
            "name" if !text.is_empty() && packet::sanitize_name(text) == text => "deviceName",
            "look" if identity::LOOKS.contains(&text) => "look",
            "name" => {
                let msg = "a name has 1 to 32 characters, and none of \" ' , ; : . ! ? ( ) [ ] < >";
                return Err(bad_args(msg.to_owned()));
            }
            "look" => {
                let looks = identity::LOOKS.join(", ");
                return Err(bad_args(format!("'look' must be one of: {looks}")));
            }
            #[cfg(feature = "files")]
            "folder" => "files",
            _ => return Err(bad_args(format!("unknown setting '{what}'"))),
        };
        #[cfg(feature = "files")]
        if section == "files" {
            change_folder(app, value).await?;
        }
        if section != "files" {
            change_section(app, section, true, &|config| {
                let old = if section == "look" {
                    &mut config.look
                } else {
                    &mut config.name
                };
                text.clone_into(old);
                Ok(())
            })
            .await?;
        }
    }
    let config = app.features.stored();
    let name = &app.link_ctx.identity.device_name;
    let mut settings = json!({
        "name": name,
        "look": config.look,
        "folder": config.files.folder,
        "startAtLogin": app.login.is_on(),
        "icon": config.icon,
        "paused": config.paused,
    });
    if config.name != *name {
        settings["newName"] = json!(config.name);
    }
    #[cfg(all(feature = "icon", target_os = "linux"))]
    if let Some(shown) = app.icon_shown.get().filter(|_| app.applied.borrow().icon) {
        settings["iconShown"] = json!(shown);
    }
    Ok(with_warning(settings, warning))
}

/// The `pause` command.
async fn pause_command(req: &ipc::Request, app: &Rc<AppState>) -> Result<Value, Refusal> {
    let on = req.args.get("on").and_then(Value::as_bool);
    let on = on.ok_or_else(|| Refusal(ErrorCode::BadArgs, missing("on"), None))?;
    let warning = set_paused(app, on).await?;
    // Somebody may have changed it again while this waited.
    let paused = app.features.is_paused();
    Ok(with_warning(json!({ "paused": paused }), warning))
}

/// The `send` command: sends files and links to one device.
#[cfg(feature = "files")]
async fn send_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    app.features.check(features::FILES_SEND)?;
    let files = app.files.as_ref().map_err(Clone::clone)?;
    let bad_args = |name| Refusal(ErrorCode::BadArgs, missing(name), None);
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
    let bad_args = |msg: &str| Refusal(ErrorCode::BadArgs, msg.to_owned(), None);
    only(req, &["place", "unplace", "places"])?;
    let (place, unplace) = (req.args.get("place"), req.args.get("unplace"));
    if req.args.len() > 1 {
        return Err(bad_args("change one setting per request"));
    }
    let kvm = app.kvm.as_ref().map_err(Clone::clone)?;
    let mut warning = None;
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
            return Err(Refusal(ErrorCode::NotFound, msg, None));
        }
        change_section(app, "kvm", true, &|config| {
            let neighbours = &mut config.kvm.neighbours;
            neighbours.retain(|_, placed| placed != device);
            neighbours.insert(edge.to_owned(), device.to_owned());
            Ok(())
        })
        .await?;
        let registry = registry.borrow();
        if !registry.allows(device, features::KVM_SEND) {
            let name = registry.shown_name(device).unwrap_or("it");
            let text = format!(
                "this computer may not control {name} yet. To allow it, type:  \
                 deskweave allow {device} control"
            );
            warning = Some(text.into());
        }
    }
    if let Some(device) = unplace {
        let device = device.as_str();
        let device = device.ok_or_else(|| bad_args("'unplace' must be a device ID"))?;
        warning = change_section(app, "kvm", false, &|config| {
            let neighbours = &mut config.kvm.neighbours;
            let before = neighbours.len();
            neighbours.retain(|_, placed| placed != device);
            if neighbours.len() == before {
                let msg = "this device is at no edge".to_owned();
                return Err(Refusal(ErrorCode::NotFound, msg, None));
            }
            Ok(())
        })
        .await?;
    }
    if let Some(places) = req.args.get("places") {
        // Taking away is always possible.
        let stored = app.features.stored().kvm.neighbours;
        let adds = places.as_object().is_none_or(|places| {
            let is_new =
                |(edge, id): (&String, &Value)| stored.get(edge).map(String::as_str) != id.as_str();
            places.iter().any(is_new)
        });
        if adds {
            app.features.check(features::KVM_SEND)?;
        }
        warning = change_section(app, "kvm", adds, &|config| {
            let registry = app.link_ctx.registry.borrow();
            config.kvm.neighbours = checked_places(places, &config.kvm.neighbours, &registry)?;
            Ok(())
        })
        .await?;
    }
    let stopping = || Refusal(ErrorCode::BadState, "daemon is stopping".to_owned(), None);
    let mut status = kvm.status().await.ok_or_else(stopping)?;
    // Also the places of computers that we may not control now.
    status["neighbours"] = json!(app.features.stored().kvm.neighbours);
    Ok(with_warning(status, warning))
}

/// The whole map of edges and computers, or what is wrong with it.
#[cfg(feature = "kvm")]
fn checked_places(
    places: &Value,
    stored: &BTreeMap<String, String>,
    registry: &Registry,
) -> Result<BTreeMap<String, String>, Refusal> {
    let refuse = |code, msg: &str| Err(Refusal(code, msg.to_owned(), None));
    let Ok(places) = serde_json::from_value::<BTreeMap<String, String>>(places.clone()) else {
        return refuse(ErrorCode::BadArgs, "'places' must be edges with device IDs");
    };
    for (edge, device) in &places {
        if parse_edge(edge).is_none() {
            let msg = "an edge must be left, right, top or bottom";
            return refuse(ErrorCode::BadArgs, msg);
        }
        if places.values().filter(|other| *other == device).count() > 1 {
            return refuse(ErrorCode::BadArgs, "a device can be at one edge only");
        }
        // Whoever moves another device sends this one back as it was, even if it is no longer paired.
        if stored.get(edge) == Some(device) {
            continue;
        }
        let Some(entry) = registry.devices.get(device).filter(|d| d.paired) else {
            return refuse(ErrorCode::NotFound, "device is not paired");
        };
        if features::PHONES.contains(&entry.device_type.as_str()) {
            return refuse(ErrorCode::BadArgs, "a phone cannot be at an edge");
        }
    }
    Ok(places)
}

/// The `notifications` command: changes one thing if asked to, and returns the list.
#[cfg(feature = "notifications")]
async fn notifications_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    app.features.check(features::NOTIFICATIONS_RECEIVE)?;
    if req.args.len() > 1 {
        let msg = "change one thing per request".to_owned();
        return Err(Refusal(ErrorCode::BadArgs, msg, None));
    }
    let mut registry = app.link_ctx.registry.borrow_mut();
    let mut peek = req.args.get("peek") == Some(&json!(true));
    if !peek && let Some((what, value)) = req.args.iter().next() {
        registry.change_notification(what, value)?;
        // The user of the command line has not seen the list that a window gets here.
        peek = value.get("version").is_some();
    }
    Ok(registry.notifications.status(peek))
}

/// The emergency keys turned controlling off, and it stays off: no device may be controlled.
#[cfg(feature = "kvm")]
async fn after_emergency(app: &Rc<AppState>) {
    let devices: Vec<(String, String)> = {
        let registry = app.link_ctx.registry.borrow();
        let devices = registry.trust.iter();
        // Not `allows`: during a pause it would come back afterwards.
        let devices = devices.filter(|d| features::has(d, features::KVM_SEND));
        let devices = devices.map(|d| (d.device_id.clone(), d.shown_name().to_owned()));
        devices.collect()
    };
    for (id, name) in &devices {
        warn!(
            "kvm: the emergency keys took `control` from \"{name}\". To allow it again:  \
             deskweave allow {id} control"
        );
    }
    let ids: Vec<String> = devices.into_iter().map(|d| d.0).collect();
    if let Ok(Some(warning)) = set_allowed(app, &ids, &[features::KVM_SEND], false).await {
        warn!("kvm: controlling is off, but {}", warning.text);
    }
}

/// What a device may do can also change by itself: the emergency keys, or a device is unpaired. Or it
/// changes on the other side, and that ends the link.
async fn follow_changes(app: Rc<AppState>) {
    let unpaired = Rc::clone(&app.link_ctx.registry.borrow().unpaired);
    let (ended_tx, mut ended) = tokio::sync::mpsc::unbounded_channel();
    app.link_ctx.registry.borrow_mut().set_ended_tx(ended_tx);
    let emergency = async || {
        #[cfg(feature = "kvm")]
        if let Ok(kvm) = &app.kvm {
            return kvm.emergency().await;
        }
        std::future::pending().await
    };
    loop {
        tokio::select! {
            () = unpaired.notified() => {
                let _one_at_a_time = app.changing.lock().await;
                // Turning images off ends them, but another device may keep it on.
                #[cfg(feature = "clipboard")]
                app.clipboard.end_transfers().await;
                apply_settings(&app, &[], false).await;
            }
            Some((device, address)) = ended.recv() => {
                // The other side announces itself, but maybe a firewall here stops that. Then only
                // we can make the link, so we do the same a moment later.
                let wait = 2 * CALL_AGAIN_AFTER;
                tokio::task::spawn_local(link_again(Rc::clone(&app), device, Some(address), wait));
            }
            () = emergency() => {
                #[cfg(feature = "kvm")]
                after_emergency(&app).await;
            }
        }
    }
}

fn missing(name: &str) -> String {
    format!("missing or invalid '{name}'")
}

/// The `device` command: how the user calls a paired device, and its colour. Returns its entry.
fn device_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    let bad_args = |msg: String| Refusal(ErrorCode::BadArgs, msg, None);
    let id = req.args.get("id").and_then(Value::as_str);
    let id = id.ok_or_else(|| bad_args(missing("id")))?;
    let not_paired = || Refusal(ErrorCode::NotFound, "device is not paired".to_owned(), None);
    let mut registry = app.link_ctx.registry.borrow_mut();
    let mut device = registry.trust.get(id).cloned().ok_or_else(not_paired)?;
    if let Some(label) = req.args.get("label") {
        let label = label.as_str().ok_or_else(|| bad_args(missing("label")))?;
        let clean = packet::sanitize_name(label);
        if clean.is_empty() && !label.trim().is_empty() {
            return Err(bad_args(
                "'label' has no letter that can be shown".to_owned(),
            ));
        }
        device.label = Some(clean).filter(|label| !label.is_empty());
    }
    if let Some(colour) = req.args.get("colour") {
        let colour = colour.as_str().filter(|c| COLOURS.contains(c));
        let colour = colour.ok_or_else(|| {
            let msg = format!("'colour' must be one of: {}", COLOURS.join(", "));
            bad_args(msg)
        })?;
        device.colour = Some(colour.to_owned());
    }
    registry.trust.save(device).map_err(|e| {
        let msg = format!("cannot save it: {e}");
        Refusal(ErrorCode::BadState, msg, Some("not_saved"))
    })?;
    registry.changes.mark(changes::DEVICES);
    registry.renamed();
    let entry = registry.devices.get(id).ok_or_else(not_paired)?;
    Ok(registry.device_json(entry))
}

/// The `connect` command: calls an address, and answers when the device is there or cannot be
/// reached.
async fn connect_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    let bad_args = |msg| Refusal(ErrorCode::BadArgs, msg, Some("bad_address"));
    let address = req.args.get("address").and_then(Value::as_str);
    let address = address.ok_or_else(|| bad_args(missing("address")))?;
    let address: SocketAddr = address
        .parse()
        .map_err(|_| bad_args(format!("invalid address: {address}")))?;
    let ip = address.ip().to_canonical();
    let registry = &app.link_ctx.registry;
    let linked = || {
        let registry = registry.borrow();
        let is_it = |d: &&DeviceEntry| {
            let link = d.link.as_ref();
            link.is_some_and(|l| l.addr.ip().to_canonical() == ip)
        };
        let device = registry.devices.values().find(is_it);
        device.map(|d| {
            (
                d.id.clone(),
                registry.shown_name(&d.id).unwrap_or(&d.name).to_owned(),
            )
        })
    };
    // Never open a second link to a device we are already linked with: once the handshake
    // completes, the peer replaces its working link with the new one, and real KDE Connect then
    // tears the whole device down. Discovery already skips linked device IDs; `connect` only knows
    // an address, so it checks the address. Review fix, PR #6.
    if let Some((_, name)) = linked() {
        let msg = format!("already connected to \"{name}\" at {}", address.ip());
        return Err(Refusal(ErrorCode::BadState, msg, None));
    }
    let mut changes = registry.borrow().changes.subscribe();
    let ctx = Rc::clone(&app.link_ctx);
    let mut attempt = tokio::task::spawn_local(link::connect_outgoing(ctx, address, None));
    // Also if the device calls us while we try.
    let appears = async { while linked().is_none() && changes.changed().await.is_ok() {} };
    let fails = async {
        if matches!((&mut attempt).await, Ok(true)) {
            // The device still has to say who it is.
            std::future::pending::<()>().await;
        }
        // It refuses our call while its own is on the way.
        tokio::time::sleep(crate::limits::RATE_LIMIT_WINDOW).await;
    };
    let result = async {
        tokio::select! {
            () = appears => {}
            () = fails => {}
        }
    };
    let _ = tokio::time::timeout(CONNECT_ANSWER, result).await;
    // An attempt that goes on after the answer would open a second link beside the next one.
    attempt.abort();
    if let Some((id, _)) = linked() {
        return Ok(json!({ "connected": true, "id": id }));
    }
    let (why, msg) = if app.adapters.borrow().is_empty() && !ip.is_loopback() {
        ("no_network", "this computer is in no network".to_owned())
    } else {
        ("no_answer", format!("no answer from {address}"))
    };
    Err(Refusal(ErrorCode::NotConnected, msg, Some(why)))
}

/// The `watch` command. The watcher keeps both: the first one counts it, the second one calls it to
/// the front.
fn start_watching(req: &ipc::Request, app: &AppState) -> Result<(Rc<()>, Rc<Notify>), Refusal> {
    let refuse = |msg: &str, why| Refusal(ErrorCode::BadState, msg.to_owned(), why);
    let is_window = req.args.get("window") == Some(&json!(true));
    if is_window && let Some(other) = app.window.borrow().upgrade() {
        other.notify_one();
        return Err(refuse("a window is open already", Some("window_open")));
    }
    if Rc::strong_count(&app.watchers) > MAX_WATCHERS {
        return Err(refuse("too many programs watch already", None));
    }
    let front = Rc::new(Notify::new());
    if is_window {
        *app.window.borrow_mut() = Rc::downgrade(&front);
    }
    Ok((Rc::clone(&app.watchers), front))
}

#[cfg(all(feature = "icon", target_os = "linux"))]
fn icon_view(app: &AppState) -> Option<icon::View> {
    if !app.applied.borrow().icon {
        return None;
    }
    let registry = app.link_ctx.registry.borrow();
    let name = |id: &str| registry.shown_name(id).unwrap_or("?").to_owned();
    // Always in the same order.
    let here = registry.trust.iter().map(|device| &*device.device_id);
    let here = here.filter(|id| registry.has_link(id));
    let requests = registry.devices.values();
    let requests = requests.filter(|d| d.pairing.state() == PairState::RequestedByPeer);
    let requests = requests.map(|device| icon::Request {
        key: (
            device.id.clone(),
            device.pairing.pending_code().unwrap_or_default().to_owned(),
        ),
        name: device.name.clone(),
        is_phone: features::PHONES.contains(&&*device.device_type),
    });
    // Without both features nothing is added below.
    #[cfg_attr(not(any(feature = "kvm", feature = "files")), allow(unused_mut))]
    let mut view = icon::View {
        requests: requests.collect(),
        paused: app.features.is_paused(),
        connected: here.map(name).collect(),
        window: window_program().is_some(),
        ..icon::View::default()
    };
    #[cfg(feature = "kvm")]
    if let Ok(kvm) = &app.kvm {
        let (state, device) = &*kvm.pointer.borrow();
        view.pointer = (state, device.as_deref().map(name).unwrap_or_default());
    }
    #[cfg(feature = "files")]
    if let Ok(files) = &app.files {
        let moving = files.moving().into_iter();
        let moving = moving.map(|(id, device, comes)| (id, name(&device), comes));
        view.moving = moving.collect();
    }
    Some(view)
}

#[cfg(all(feature = "icon", target_os = "linux"))]
fn icon_pressed(app: &Rc<AppState>, shutdown: &ShutdownSignal, press: icon::Press) {
    match press {
        icon::Press::GoHome =>
        {
            #[cfg(feature = "kvm")]
            if let Ok(kvm) = &app.kvm {
                kvm.go_home();
            }
        }
        icon::Press::Stop(_id) => {
            #[cfg(feature = "files")]
            if let Ok(files) = &app.files {
                // It may have ended in this moment.
                let _ = files.cancel(_id);
            }
        }
        icon::Press::Pause(on) => {
            let app = Rc::clone(app);
            tokio::task::spawn_local(async move {
                match set_paused(&app, on).await {
                    Ok(None) => {}
                    Ok(Some(reason)) => warn!("{}", reason.text),
                    Err(refusal) => warn!("{}", refusal.1),
                }
            });
        }
        icon::Press::Open => open_window(app),
        icon::Press::Quit => shutdown.trigger(),
    }
}

/// The program of the window. It lies next to this one, also after an update has replaced both.
#[cfg(all(feature = "icon", target_os = "linux"))]
fn window_program() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?.with_file_name("deskweave-ui");
    program.is_file().then_some(program)
}

#[cfg(all(feature = "icon", target_os = "linux"))]
fn open_window(app: &Rc<AppState>) {
    if let Some(window) = app.window.borrow().upgrade() {
        window.notify_one();
        return;
    }
    // It has not said yet that it is there.
    if app.window_runs.get() {
        return;
    }
    let Some(program) = window_program() else {
        return;
    };
    let null = std::process::Stdio::null;
    let mut command = std::process::Command::new(program);
    command.stdin(null()).stdout(null()).stderr(null());
    // Before it starts, so that its end cannot be missed.
    let started = signal(SignalKind::child()).and_then(|ended| Ok((ended, command.spawn()?)));
    match started {
        Ok((mut ended, mut window)) => {
            app.window_runs.set(true);
            let app = Rc::clone(app);
            tokio::task::spawn_local(async move {
                while matches!(window.try_wait(), Ok(None)) {
                    ended.recv().await;
                }
                app.window_runs.set(false);
            });
        }
        Err(e) => warn!("cannot open the window: {e}"),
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
                paused: app.features.is_paused(),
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
            let paused = app.features.is_paused();
            let result = json!({ "devices": devices, "paused": paused });
            (ipc::ok(req.id, result), false)
        }
        "connect" => (answer(req.id, connect_command(req, &app).await), false),
        "device" => (answer(req.id, device_command(req, &app)), false),
        "refresh" => {
            app.link_ctx.registry.borrow_mut().forget_clocks();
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
            let confirm = req.args.get("confirm").unwrap_or(&Value::Bool(false));
            let Some(confirm) = confirm.as_bool() else {
                let message = missing("confirm");
                return (ipc::err(req.id, ErrorCode::BadArgs, message), false);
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
            match entry.pairing.cmd_pair(
                packet::now_secs(),
                &our_spki,
                &peer_spki,
                &name,
                &dev_id,
                confirm,
            ) {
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
            let (dev_id, _) = match handle_device_cmd(req, &app, false) {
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
            match entry.pairing.cmd_unpair(&name, &dev_id) {
                Ok(effects) => {
                    let state = entry.pairing.state().as_str();
                    reg.apply_effects(&dev_id, effects);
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
                let _ = link.tx.send(LinkMsg::Send(pkt));
            } else {
                return (
                    ipc::err(req.id, ErrorCode::NotConnected, "device is not connected"),
                    false,
                );
            }
            (ipc::ok(req.id, json!({ "sent": true })), false)
        }
        "allow" | "deny" => {
            let changed = choice_command(req, &app, req.cmd == "allow").await;
            (answer(req.id, changed), false)
        }
        "features" => {
            let list = app.features.list(&app.link_ctx.registry.borrow().trust);
            (ipc::ok(req.id, list), false)
        }
        "settings" => (answer(req.id, settings_command(req, &app).await), false),
        "pause" => (answer(req.id, pause_command(req, &app).await), false),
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

        if req.cmd == "watch" {
            let watcher = start_watching(&req, &app);
            let topics = watcher
                .as_ref()
                .map(|_| json!({ "topics": changes::TOPICS }));
            let resp = answer(req.id, topics.map_err(Clone::clone));
            if write_half.write_all(&ipc::encode(&resp)).await.is_err() {
                break;
            }
            let Ok((_counted, front)) = watcher else {
                continue;
            };
            let changes = app.link_ctx.registry.borrow().changes.clone();
            return changes.tell(&front, reader, write_half).await;
        }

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
    mut trust: TrustStore,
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
    take_over_switches(&config_dir, &features, &mut trust);
    let features = Rc::new(features);
    let user_cfg = features.config(&trust);
    let applied = RefCell::new(user_cfg.clone());
    let registry = Registry::new(trust, &identity, Rc::clone(&features));
    let registry = Rc::new(RefCell::new(registry));
    let link_ctx = Rc::new(LinkContext {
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
        .usable(features::FILES_RECEIVE)
        .or_else(|refusal| features.usable(features::FILES_SEND).map_err(|_| refusal))
        .map(|_| Files::start(user_cfg.files.clone(), cfg.payload_limits, &link_ctx));
    #[cfg(feature = "kvm")]
    let kvm = features
        .usable(features::KVM_RECEIVE)
        .or_else(|refusal| features.usable(features::KVM_SEND).map_err(|_| refusal))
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
        login: Login::new(cfg.test_mode),
        #[cfg(all(feature = "icon", target_os = "linux"))]
        window_runs: std::cell::Cell::new(false),
        #[cfg(all(feature = "icon", target_os = "linux"))]
        icon_shown: std::cell::Cell::default(),
        features,
        changing: tokio::sync::Mutex::new(()),
        watchers: Rc::default(),
        window: RefCell::default(),
        applied,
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
                (app_inner.link_ctx.registry.borrow().changes).mark(changes::SETTINGS);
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

    tokio::task::spawn_local(follow_changes(Rc::clone(&app)));

    let shutdown = ShutdownSignal::default();

    #[cfg(all(feature = "icon", target_os = "linux"))]
    let icon = app.features.check(features::ICON).is_ok().then(|| {
        let (app, shutdown) = (Rc::clone(&app), shutdown.clone());
        tokio::task::spawn_local(async move {
            let changes = app.link_ctx.registry.borrow().changes.clone();
            let press = |press| icon_pressed(&app, &shutdown, press);
            let stops = || shutdown.0.borrow().triggered;
            let shown = |shown| {
                if app.icon_shown.replace(Some(shown)) != Some(shown) {
                    changes.mark(changes::SETTINGS);
                }
            };
            let wait = std::env::var("DESKWEAVE_ICON_WAIT_MS").ok();
            let wait = wait
                .filter(|_| cfg.test_mode)
                .and_then(|ms| ms.parse().ok());
            let wait = wait.map(Duration::from_millis);
            icon::run(&changes, || icon_view(&app), press, stops, shown, wait).await;
        })
    });

    info!(
        "ready socket={} pid={} device={} tcp={} udp={}",
        sock_path.display(),
        std::process::id(),
        device_id,
        tcp_port,
        cfg.udp_port,
    );

    let pair_timer = Rc::clone(&link_ctx.registry.borrow().pair_timer);
    loop {
        let limit = Some(link_ctx.pair_timeout);
        let ends = link_ctx.registry.borrow_mut().end_requests(limit);
        tokio::select! {
            () = pair_timer.notified() => {}
            () = tokio::time::sleep_until(ends.unwrap_or_else(Instant::now).into()),
                if ends.is_some() => {}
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
    // Who said yes to us must not go on believing that we are paired.
    let refused = app.link_ctx.registry.borrow_mut().end_requests(None);
    if refused.is_some() {
        // The links write it as soon as this thread is free.
        tokio::time::sleep(Duration::from_millis(100)).await;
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
    #[cfg(all(feature = "icon", target_os = "linux"))]
    if let Some(icon) = icon {
        shutdown.trigger();
        let changes = link_ctx.registry.borrow().changes.clone();
        changes.mark(changes::SETTINGS);
        let _ = tokio::time::timeout(2 * icon::TIME_TO_LEAVE, icon).await;
    }
    // Last: the disk can be slow, and the keys held on another computer had to come up first.
    app.link_ctx.registry.borrow_mut().save_last_seen();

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
