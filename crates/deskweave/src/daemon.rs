// SPDX-License-Identifier: GPL-3.0-only

use std::cell::RefCell;
#[cfg(unix)]
use std::fs::{self, Permissions};
use std::io::ErrorKind;
use std::net::SocketAddr;
#[cfg(unix)]
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::task::{Poll, Waker};
use std::time::{Duration, Instant};

use deskweave_core::paths;
#[cfg(unix)]
use log::warn;
use log::{debug, error, info};
use tokio::net::TcpListener;
#[cfg(unix)]
use tokio::net::{UnixListener, UnixStream};
#[cfg(unix)]
use tokio::signal::unix::{SignalKind, signal};
#[cfg(windows)]
use tokio::signal::windows::{CtrlBreak, CtrlC, CtrlClose, ctrl_break, ctrl_c, ctrl_close};
use tokio::task::LocalSet;

#[cfg(all(feature = "icon", target_os = "linux"))]
use crate::app::set_paused;
use crate::app::{AppState, current_targets, follow_changes, take_over_switches};
use crate::changes;
#[cfg(feature = "clipboard")]
use crate::clipboard::controller::ClipboardController;
use crate::control::handle_connection;
use crate::devices::Registry;
use crate::discovery;
#[cfg(any(
    feature = "files",
    feature = "kvm",
    all(feature = "icon", target_os = "linux")
))]
use crate::features;
use crate::features::Features;
#[cfg(feature = "files")]
use crate::files::Files;
use crate::fsutil;
#[cfg(all(feature = "icon", target_os = "linux"))]
use crate::icon;
use crate::identity;
#[cfg(feature = "kvm")]
use crate::kvm::service::KvmService;
use crate::link::{self, LinkContext};
use crate::login::Login;
#[cfg(feature = "mdns")]
use crate::mdns::{self, Mdns};
use crate::netif;
use crate::netwatch;
#[cfg(feature = "notifications")]
use crate::notify;
use crate::packet;
#[cfg(all(feature = "icon", target_os = "linux"))]
use crate::pairing::PairState;
#[cfg(any(feature = "clipboard", feature = "files", feature = "notifications"))]
use crate::payload::PayloadLimits;
use crate::policy;
use crate::tls;
use crate::trust::TrustStore;
#[cfg(windows)]
use crate::windows_pipe::{UnixListener, clear_existing_socket};

#[cfg(unix)]
const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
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
        let l = netif::listen(port)?;
        l.set_nonblocking(true)?;
        l
    } else {
        let mut last_err = None;
        let mut bound = None;
        for port in packet::TCP_PORT_MIN..=packet::TCP_PORT_MAX {
            match netif::listen(port) {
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
pub(crate) struct ShutdownSignal(Rc<RefCell<ShutdownState>>);

#[derive(Default)]
struct ShutdownState {
    triggered: bool,
    waker: Option<Waker>,
}

impl ShutdownSignal {
    pub(crate) fn trigger(&self) {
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

/// Checks for an existing `ctl.sock`. Returns `Ok(())` if the path is free to
/// bind, or `Err(exit_code)` if another daemon is already running or removal failed.
#[cfg(unix)]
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
    #[cfg(feature = "drag")]
    {
        (view.note, view.again) = crate::dropped::note(app);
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

/// What the pointer may do with files that it takes over an edge.
#[cfg(feature = "drag")]
fn dragged_files(files: &Rc<Files>) -> crate::kvm::carry::Files {
    let files = Rc::clone(files);
    let slow = crate::kvm::carry::Slow::default();
    Rc::new(move |device, paths, sends| {
        let (files, slow) = (Rc::clone(&files), slow.clone());
        let asked = if sends { Vec::new() } else { paths.clone() };
        let answer = Box::pin(async move {
            let answer = match sends {
                true => files.send_dragged(&device, paths).await,
                false => files.check(&device, paths).await,
            };
            // The sentences have names of files, and these go into the log.
            answer.map_err(|refusal| features::Reason {
                text: match refusal.2 {
                    Some("cannot_read") => "a file cannot be read",
                    Some("too_many") => "these are too many at once",
                    Some("is_folder") => "that device cannot take folders",
                    _ => "they cannot go there now",
                }
                .to_owned(),
                why: refusal.2,
            })
        });
        if sends {
            return answer;
        }
        Box::pin(async move { slow.ask(&asked, answer).await })
    })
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

    #[cfg(unix)]
    if let Err(e) = fs::set_permissions(sock_path, Permissions::from_mode(0o600)) {
        error!("failed to set permissions on {}: {e}", sock_path.display());
        let _ = fs::remove_file(sock_path);
        return 1;
    }

    #[cfg(windows)]
    let mut listener = listener;
    #[cfg(windows)]
    let (mut sigterm, mut sigint) = match windows_signals() {
        Ok(both) => both,
        Err(e) => {
            error!("cannot hear Ctrl+C: {e}");
            return 1;
        }
    };
    #[cfg(unix)]
    let mut sigterm = match signal(SignalKind::terminate()) {
        Ok(s) => s,
        Err(e) => {
            error!("failed to register SIGTERM handler: {e}");
            let _ = fs::remove_file(sock_path);
            return 1;
        }
    };
    #[cfg(unix)]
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
        .map(|_| {
            KvmService::start(
                &link_ctx.registry,
                user_cfg.kvm,
                #[cfg(feature = "drag")]
                files.as_ref().ok().map(dragged_files),
            )
        });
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
    #[cfg(feature = "clipboard")]
    app.clipboard.closed().await;
    // Last: the disk can be slow, and the keys held on another computer had to come up first.
    app.link_ctx.registry.borrow_mut().save_last_seen();

    drop(listener);
    #[cfg(unix)]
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

/// Ctrl+Break, or the console is closed: then Windows waits 5 s for our end.
#[cfg(windows)]
struct Terminate(CtrlBreak, CtrlClose);

#[cfg(windows)]
impl Terminate {
    async fn recv(&mut self) -> Option<()> {
        tokio::select! {
            asked = self.0.recv() => asked,
            closed = self.1.recv() => closed,
        }
    }
}

#[cfg(windows)]
fn windows_signals() -> std::io::Result<(Terminate, CtrlC)> {
    Ok((Terminate(ctrl_break()?, ctrl_close()?), ctrl_c()?))
}

/// The loop of the daemon.
fn runtime() -> std::io::Result<tokio::runtime::Runtime> {
    let mut rt = tokio::runtime::Builder::new_current_thread();
    #[cfg(target_os = "macos")]
    rt.on_thread_park(crate::autorelease::drain);
    rt.enable_io()
        .enable_time()
        .thread_keep_alive(Duration::from_secs(1))
        .build()
}

pub fn run() -> i32 {
    #[cfg(windows)]
    if !matches!(deskweave_core::pipe::is_raised(), Ok(false)) {
        // Every program of the user could tell it what to do.
        error!("deskweaved must not run as administrator; start it the usual way");
        return 1;
    }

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

    let sock_path = paths::socket_in(&runtime_dir);

    let rt = match runtime() {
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

#[cfg(all(
    test,
    target_os = "macos",
    target_pointer_width = "64",
    feature = "kvm"
))]
mod tests {
    use std::ffi::c_void;
    use std::time::{Duration, Instant};

    use crate::kvm::macos::MacosBackend;
    use crate::kvm::receiver::InjectOp;

    #[repr(C)]
    #[derive(Default)]
    struct Heap {
        blocks: u32,
        bytes: [usize; 3],
    }

    unsafe extern "C" {
        fn malloc_zone_statistics(zone: *mut c_void, stats: *mut Heap);
    }

    /// The daemon grew while its Mac was driven. The events move nothing.
    #[test]
    fn events_leave_nothing_behind() {
        // Only the job that has the permission.
        if std::env::var("DESKWEAVE_TEST_KVM").as_deref() != Ok("macos") {
            return eprintln!("skipped (requires DESKWEAVE_TEST_KVM=macos)");
        }
        let mut mac = MacosBackend::open().map_err(|e| e.text).expect("open");
        let rt = super::runtime().expect("runtime");
        let blocks = || {
            let mut heap = Heap::default();
            // SAFETY: no zone means all of them, and the struct is that of `malloc/malloc.h`.
            unsafe { malloc_zone_statistics(std::ptr::null_mut(), &mut heap) };
            i64::from(heap.blocks)
        };
        let mut still = || {
            let still = InjectOp::Move { dx: 0.0, dy: 0.0 };
            mac.apply(still).expect("permission");
        };
        let mut round = || {
            let before = blocks();
            for _ in 0..100 {
                still();
                rt.block_on(async { tokio::time::sleep(Duration::from_millis(1)).await });
            }
            blocks() - before
        };
        round();
        // Each leaves 200 if only `once_a_second` empties the pool: it does not come in every round.
        let rounds: Vec<_> = (0..6).map(|_| round()).collect();
        assert!(rounds.iter().all(|grown| *grown < 100), "{rounds:?}");
        // Input without a pause: the loop never sleeps, and at most a second of it stays.
        let (before, begin, mut events) = (blocks(), Instant::now(), 0);
        while begin.elapsed() < Duration::from_secs(3) {
            still();
            events += 1;
            std::thread::sleep(Duration::from_millis(1));
        }
        let grown = blocks() - before;
        assert!(grown < events, "{grown} of {events} events");
    }
}

#[cfg(all(test, feature = "drag"))]
mod drag_tests {
    use super::*;
    use crate::devices::LinkMeta;
    use crate::trust::tests::device;

    const PEER: &str = "0123456789abcdef0123456789abcdef";

    /// The files of a daemon that is linked with a computer which takes files.
    fn files(allow: &[&str], dir: &Path) -> Rc<Files> {
        let ours = identity::load_or_create(&dir.join("cert"), &dir.join("key")).expect("identity");
        let credentials = || (ours.cert_der.clone(), ours.key_der.clone_key());
        let (cert, key) = credentials();
        let server_cfg = tls::build_server_config(cert, key).expect("server");
        let (cert, key) = credentials();
        let client_cfg = tls::build_client_config(cert, key).expect("client");
        let mut trust = TrustStore::load(dir).expect("load");
        trust.keep(device(PEER, allow)).expect("save");
        let mut registry = Registry::new(trust, &ours, Rc::default());
        let takes = [packet::TYPE_SHARE, packet::TYPE_FOLDER];
        let meta = LinkMeta {
            id: PEER.to_owned(),
            name: "Laptop".to_owned(),
            device_type: "laptop".to_owned(),
            protocol_version: 8,
            cert_der: Vec::new(),
            addr: "127.0.0.1:1716".parse().expect("address"),
            incoming_capabilities: takes.map(str::to_owned).into(),
            outgoing_capabilities: Default::default(),
            listed: registry.capabilities_for(&[]),
            lane_keys: None,
        };
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        registry.add_link(meta, tx).expect("accepted");
        let ctx = Rc::new(LinkContext {
            registry: Rc::new(RefCell::new(registry)),
            identity: Rc::new(ours),
            server_cfg,
            client_cfg,
            pair_timeout: Duration::from_secs(1),
            test_mode: false,
        });
        let config = identity::FilesConfig {
            send: true,
            ..Default::default()
        };
        let limits = PayloadLimits {
            port_min: 1739,
            port_max: 1764,
            timeout: Duration::from_secs(1),
        };
        Files::start(config, limits, &ctx)
    }

    #[tokio::test]
    async fn dragged_files_are_looked_at_and_sent_only_when_they_are_dropped() {
        let test = async {
            let tmp = tempfile::tempdir().expect("tempdir");
            let at = |name| {
                let path = tmp.path().join(name);
                path.into_os_string().into_string().expect("a path")
            };
            for name in ["one", "closed"] {
                fs::write(at(name), "a").expect("write");
            }
            // It is seen in its folder, and only opening it shows that it cannot be read.
            fs::set_permissions(at("closed"), Permissions::from_mode(0o000)).expect("chmod");
            let both = [features::FILES_SEND, features::FILES_DRAG];
            for allow in [&both[..], &both[..1]] {
                let files = files(allow, tmp.path());
                let ask = dragged_files(&files);
                let ask =
                    async |name, sends| ask(PEER.to_owned(), vec![at(name)], sends).await.err();

                assert_eq!(ask("one", false).await, None);
                for name in ["closed", "gone"] {
                    let refusal = ask(name, false).await.expect("a refusal");
                    assert_eq!(refusal.why, Some("cannot_read"), "{name}");
                    // It goes into the log.
                    assert!(!refusal.text.contains(name), "{}", refusal.text);
                }
                assert!(files.moving().is_empty(), "it was only a question");

                // The right to send files alone is not enough, also if it was taken away meanwhile.
                let is_built = cfg!(any(target_os = "macos", feature = "kvm-portal"));
                let may = allow == both && is_built;
                let why = ask("one", true).await.map(|refusal| refusal.why);
                assert_eq!(why, (!may).then_some(Some("drag_off")));
                assert_eq!(files.moving().len(), usize::from(may));
            }
        };
        LocalSet::new().run_until(test).await;
    }
}
