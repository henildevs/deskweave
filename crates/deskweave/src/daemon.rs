// SPDX-License-Identifier: GPL-3.0-only

use std::cell::{Cell, RefCell};
#[cfg(unix)]
use std::fs::{self, Permissions};
use std::io::ErrorKind;
use std::net::SocketAddr;
#[cfg(unix)]
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use deskweave_core::paths;
use log::{debug, error, info, warn};
use tokio::net::TcpListener;
#[cfg(unix)]
use tokio::net::{UnixListener, UnixStream};
#[cfg(unix)]
use tokio::signal::unix::{SignalKind, signal};
#[cfg(windows)]
use tokio::signal::windows::{CtrlBreak, CtrlC, CtrlClose, ctrl_break, ctrl_c, ctrl_close};
use tokio::sync::Notify;
use tokio::task::LocalSet;

use crate::app::{
    AppState, call_missing, current_targets, follow_changes, is_near, take_over_switches,
};
use crate::changes;
#[cfg(feature = "clipboard")]
use crate::clipboard::controller::ClipboardController;
use crate::control::handle_connection;
use crate::devices::{ActiveLink, Registry, end_pairings};
use crate::discovery;
#[cfg(any(feature = "files", feature = "kvm"))]
use crate::features;
use crate::features::Features;
#[cfg(feature = "files")]
use crate::files::Files;
use crate::fsutil;
use crate::identity;
#[cfg(feature = "kvm")]
use crate::kvm::service::KvmService;
use crate::limits::{UnfinishedCalls, next_caller};
use crate::link::{self, LinkContext};
use crate::login::Login;
#[cfg(feature = "mdns")]
use crate::mdns::{self, Mdns};
use crate::netif;
use crate::netwatch;
#[cfg(feature = "notifications")]
use crate::notify;
use crate::packet;
#[cfg(any(feature = "clipboard", feature = "files", feature = "notifications"))]
use crate::payload::PayloadLimits;
use crate::policy;
use crate::saving;
use crate::tls;
use crate::trust::TrustStore;
#[cfg(windows)]
use crate::windows_pipe::{UnixListener, clear_existing_socket};

#[cfg(unix)]
const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
const DEFAULT_PAIR_TIMEOUT_MS: u64 = 30_000;
/// For the answers to [`Registry::ask_links`].
const ANSWER_WAIT: Duration = Duration::from_millis(1200);
/// Longer than Wi-Fi needs to find its network again and to get the same address.
const ADDRESS_WAIT: Duration = Duration::from_secs(10);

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

/// After a change of the network. An address that is back soon, as after a short break of the Wi-Fi, did
/// the links with it no harm: the system sends again what got lost.
///
/// With a new address (`has_moved`), or another way to the device, the old one hardly comes back. And who is missing gets
/// a call, also if the link ends only now, because the other side gave it up during a break that nobody noticed here.
/// Without `asks` it is all about an adapter of a container or a VPN, and nobody hears from us.
async fn look_at_links(app: Rc<AppState>, has_moved: bool, asks: bool) {
    let registry = &app.link_ctx.registry;
    let is_moved = |link: &ActiveLink| has_moved || is_near(&app, link.addr.ip());
    registry
        .borrow_mut()
        .end_links(|link| link.is_cut() && is_moved(link));
    let cut = registry.borrow().cut_links();
    if asks {
        call_missing(&app, &|_| true);
        registry.borrow().ask_links(Duration::from_secs(1));
        tokio::time::sleep(ANSWER_WAIT).await;
        registry.borrow().ask_links(link::QUIET);
    }
    if !cut.is_empty() {
        tokio::time::sleep(ADDRESS_WAIT).await;
        let is_over = |link: &ActiveLink| cut.contains(&link.id) && link.is_cut();
        registry.borrow_mut().end_links(is_over);
        debug!("looked again at {} links without an address", cut.len());
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "a straight list of what starts and stops; the order matters"
)]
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
        match tls::build_server_config(identity.cert_der.clone(), identity.key_der.clone_key()) {
            Ok(c) => c,
            Err(e) => {
                error!("failed to build TLS server config: {e}");
                return 1;
            }
        };
    let client_cfg =
        match tls::build_client_config(identity.cert_der.clone(), identity.key_der.clone_key()) {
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

    let listening = match cfg.udp_port {
        0 => None,
        port => discovery::bind_listen_socket(port)
            .inspect_err(|e| warn!("cannot hear the search of others on UDP port {port}: {e}"))
            .ok(),
    };
    let udp_listen = listening.is_some();
    let udp_socket = match listening.map_or_else(discovery::bind_send_only_socket, Ok) {
        Ok(s) => Rc::new(s),
        Err(e) => {
            error!("failed to bind send-only UDP socket: {e}");
            return 1;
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

    crate::task::spawn(end_pairings(Rc::clone(&link_ctx.registry)));
    // Before anything that can make a link: a link announces itself to them once.
    #[cfg(feature = "clipboard")]
    let clipboard =
        ClipboardController::start(user_cfg.clipboard, cfg.payload_limits, &link_ctx).await;
    #[cfg(feature = "files")]
    let files = features
        .usable(features::FILES_RECEIVE)
        .or_else(|refusal| features.usable(features::FILES_SEND).map_err(|_| refusal))
        .map(|_| Files::start(user_cfg.files.clone(), cfg.payload_limits, &link_ctx));
    // Also when the administrator has locked both, and nobody else looks after it.
    #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
    if let Ok(desktop) = crate::kvm::again::Desktop::here() {
        desktop.forget(&user_cfg.kvm);
    }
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

    #[cfg(feature = "screen")]
    let screen =
        crate::screen::Screen::new(&link_ctx.registry, Box::new(crate::screen::start::start));
    // What the administrator locks is allowed anew after that.
    #[cfg(feature = "screen")]
    if (features.check(crate::features::SCREEN_LOOK)).is_err() {
        drop(link_ctx.registry.borrow_mut().trust.forget_always());
    }

    let app = Rc::new(AppState {
        started: Instant::now(),
        config_dir,
        login: Login::new(cfg.test_mode),
        #[cfg(feature = "icon")]
        tray: crate::tray::Tray::default(),
        features,
        changing: tokio::sync::Mutex::new(()),
        unpausing: Cell::default(),
        watchers: Rc::default(),
        window: RefCell::default(),
        applied,
        tcp_port,
        udp_port: cfg.udp_port,
        udp_blocked: cfg.udp_port != 0 && !udp_listen,
        missing_again: Notify::new(),
        missing: RefCell::default(),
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
        #[cfg(feature = "screen")]
        screen,
    });
    #[cfg(feature = "screen")]
    app.screen
        .run(Box::new(crate::control::screen::Here(Rc::clone(&app))));

    let start_targets = current_targets(&app);
    if !start_targets.is_empty() {
        let _ = discovery::announce(&app.udp_socket, &link_ctx, tcp_port, &start_targets).await;
    }

    if udp_listen {
        crate::task::spawn(discovery::listen_loop(
            Rc::clone(&udp_socket),
            Rc::clone(&link_ctx),
            tcp_port,
        ));
    }

    // The network of a computer that runs the tests changes at any time. Not in the released program.
    let is_deaf = cfg!(debug_assertions)
        && cfg.test_mode
        && std::env::var_os("DESKWEAVE_TEST_NETWORK").is_none();
    if !is_deaf {
        let app_watch = Rc::clone(&app);
        let looks = Rc::new(RefCell::new(None::<tokio::task::JoinHandle<()>>));
        crate::task::spawn(netwatch::watch(
            initial_key_set,
            move |adapters, slept, is_ours| {
                let (app_inner, last_look) = (Rc::clone(&app_watch), Rc::clone(&looks));
                async move {
                    if slept {
                        (app_inner.link_ctx.registry.borrow_mut()).end_links(|_| true);
                    }
                    let has_moved = adapters.as_ref().is_some_and(|now| {
                        let before = app_inner.adapters.borrow();
                        now.iter().any(|a| !before.iter().any(|b| b.ip == a.ip))
                    });
                    // It starts when this waits for the first time: then the adapters are the new ones.
                    // An address of the user's own can lie behind a VPN.
                    let asks = is_ours || !app_inner.extra_targets.is_empty();
                    let look = look_at_links(Rc::clone(&app_inner), has_moved, asks);
                    // Only the newest look goes on: an address may have been back since the last one.
                    let is_looking =
                        (last_look.borrow().as_ref()).is_some_and(|look| !look.is_finished());
                    if (asks || !is_looking)
                        && let Some(last) = last_look.replace(Some(crate::task::spawn(look)))
                    {
                        last.abort();
                    }
                    // Also with the same list: a program that asked while an address was away asks again.
                    (app_inner.link_ctx.registry.borrow().changes).mark(changes::SETTINGS);
                    let Some(adapters) = adapters else {
                        return;
                    };
                    *app_inner.adapters.borrow_mut() = adapters;
                    app_inner.missing.borrow_mut().go_on(Instant::now());
                    app_inner.missing_again.notify_one();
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
            },
        ));
    }

    crate::task::spawn(follow_changes(Rc::clone(&app)));

    let shutdown = Rc::<Notify>::default();
    #[cfg(feature = "icon")]
    let tray = crate::tray::start(&app, &shutdown, cfg.test_mode);

    info!(
        "ready socket={} pid={} device={} tcp={} udp={}",
        sock_path.display(),
        std::process::id(),
        device_id,
        tcp_port,
        cfg.udp_port,
    );

    let pair_timer = Rc::clone(&link_ctx.registry.borrow().pair_timer);
    let mut unfinished = UnfinishedCalls::default();
    loop {
        let limit = Some(link_ctx.pair_timeout);
        let ends = link_ctx.registry.borrow_mut().end_requests(limit);
        tokio::select! {
            () = pair_timer.notified() => {}
            () = tokio::time::sleep_until(ends.unwrap_or_else(Instant::now).into()),
                if ends.is_some() => {}
            accepted = next_caller(async || listener.accept().await) => {
                match accepted {
                    Ok((stream, _addr)) => {
                        let sd = shutdown.clone();
                        let app_clone = Rc::clone(&app);
                        crate::task::spawn(handle_connection(stream, app_clone, sd));
                    }
                    Err(e) => {
                        error!("accept failed: {e}");
                        break;
                    }
                }
            }
            tcp_accepted = next_caller(async || tcp_listener.accept().await) => {
                match tcp_accepted {
                    Ok((stream, addr)) => {
                        let (ctx, ip) = (Rc::clone(&link_ctx), addr.ip().to_canonical());
                        // First, so that one address cannot end the calls of all others.
                        let (is_limited, known) = {
                            let mut registry = ctx.registry.borrow_mut();
                            let known = registry.was_paired_at(ip).then(|| ip.to_string());
                            (registry.is_call_limited(ip, Instant::now()), known)
                        };
                        if is_limited {
                            debug!("rate-limiting incoming TCP connection from {ip}");
                            continue;
                        }
                        let one_ended = unfinished.start(known, Instant::now(), |place| {
                            let call = link::handle_incoming(ctx, stream, addr, place);
                            crate::task::spawn(call).abort_handle()
                        });
                        if one_ended {
                            // It gives its file back before the next one is let in.
                            tokio::task::yield_now().await;
                        }
                    }
                    Err(e) => {
                        error!("TCP accept failed: {e}");
                        break;
                    }
                }
            }
            () = shutdown.notified() => break,
            _ = sigterm.recv() => break,
            _ = sigint.recv() => break,
        }
    }

    #[cfg(feature = "screen")]
    app.screen.stop().await;
    #[cfg(feature = "kvm")]
    if let Ok(kvm) = &app.kvm {
        kvm.stop().await;
    }
    app.link_ctx.registry.borrow_mut().save_last_seen();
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
    #[cfg(feature = "icon")]
    crate::tray::stop(&app, tray).await;
    #[cfg(feature = "clipboard")]
    app.clipboard.closed().await;
    saving::finish().await;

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
    use tokio::sync::mpsc::UnboundedReceiver;

    use crate::devices::{LinkMeta, LinkMsg};
    use crate::trust::tests::device;

    const PEER: &str = "0123456789abcdef0123456789abcdef";

    /// The files of a daemon that is linked with a computer which takes files. What comes goes into `dir`.
    fn files(
        allow: &[&str],
        dir: &Path,
    ) -> (Rc<Files>, Rc<LinkContext>, UnboundedReceiver<LinkMsg>) {
        let ours = identity::load_or_create(&dir.join("cert"), &dir.join("key")).expect("identity");
        let credentials = || (ours.cert_der.clone(), ours.key_der.clone_key());
        let (cert, key) = credentials();
        let server_cfg = tls::build_server_config(cert, key).expect("server");
        let (cert, key) = credentials();
        let client_cfg = tls::build_client_config(cert, key).expect("client");
        let mut trust = TrustStore::load(dir).expect("load");
        trust.keep(device(PEER, allow)).wait().expect("save");
        let mut registry = Registry::new(trust, &ours, Rc::default());
        let takes = [packet::TYPE_SHARE, packet::TYPE_FOLDER];
        let meta = LinkMeta {
            id: PEER.to_owned(),
            name: "Laptop".to_owned(),
            device_type: "laptop".to_owned(),
            protocol_version: 8,
            cert_der: Vec::new(),
            addr: "127.0.0.1:1716".parse().expect("address"),
            ours: "127.0.0.1:1716".parse().expect("address"),
            incoming_capabilities: takes.map(str::to_owned).into(),
            outgoing_capabilities: Default::default(),
            listed: registry.capabilities_for(&[]),
            lane_keys: None,
        };
        let (tx, link) = tokio::sync::mpsc::unbounded_channel();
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
            receive: true,
            send: true,
            folder: dir.to_str().expect("a path").to_owned(),
            ..Default::default()
        };
        let limits = PayloadLimits {
            port_min: 1739,
            port_max: 1764,
            timeout: Duration::from_secs(1),
        };
        (Files::start(config, limits, &ctx), ctx, link)
    }

    /// From the drop over there to the finished words, with real files that go away.
    #[tokio::test]
    #[cfg(all(target_os = "linux", feature = "icon"))]
    async fn the_sender_hears_how_its_drag_ended() {
        use crate::icon::Stage;
        let test = async {
            let tmp = tempfile::tempdir().expect("tempdir");
            let (files, ctx, _link) = files(&[features::FILES_SEND], tmp.path());
            let mut news = crate::kvm::news::News::default();
            for name in ["a", "b", "c"] {
                fs::write(tmp.path().join(name), "").expect("write");
            }
            fs::create_dir(tmp.path().join("folder")).expect("a folder");
            let fetched = "To Laptop. It was not fetched. A firewall here may block it.";
            for (names, title, body) in [
                (&["a", "b", "c"][..], "3 files were sent", "To Laptop."),
                // Nobody fetches it.
                (&["folder"], "1 folder was not sent", fetched),
            ] {
                let paths = names.iter().map(|name| tmp.path().join(name));
                let paths = paths.map(|path| path.into_os_string().into_string().expect("a path"));
                news.goes(PEER, names.len() as u64, Instant::now());
                let sends = files.send(PEER, paths.collect(), Vec::new()).await;
                assert!(sends.is_ok(), "{title}");
                let begin = Instant::now();
                // Also while it takes long, the end is the only word.
                let note = loop {
                    let (mut notes, _, needs_folder) =
                        crate::dropped::look(&mut news, &ctx.registry.borrow(), &files);
                    assert!(!needs_folder, "nothing comes here");
                    notes.retain(|note| note.number == news.number);
                    if let Some(note) = notes.pop() {
                        break note;
                    }
                    assert!(begin.elapsed() < Duration::from_secs(20), "{title}");
                    tokio::time::sleep(Duration::from_millis(20)).await;
                };
                assert_eq!((&*note.title, &*note.body), (title, body));
                assert!(note.stage == Stage::End && !note.by_hand, "not urgent");
            }
        };
        LocalSet::new().run_until(test).await;
    }

    /// The list of transfers forgets one when twenty others have ended after it. Here that is the drag before.
    #[tokio::test]
    #[cfg(all(target_os = "linux", feature = "icon"))]
    async fn a_drag_is_told_by_its_own_files_also_when_others_are_forgotten() {
        use crate::icon::Stage;
        use crate::kvm::news::{About, Job, News};
        use serde_json::json;
        let test = async |waited: u64, is_cancelled: bool| {
            let tmp = tempfile::tempdir().expect("tempdir");
            let (files, ctx, _link) = files(&[features::FILES_RECEIVE], tmp.path());
            let link = ctx.registry.borrow().devices[PEER]
                .link
                .as_ref()
                .map(|l| l.id);
            let comes = |body: serde_json::Value| {
                let body = body.as_object().expect("a map").clone();
                let packet = packet::Packet::new(packet::TYPE_SHARE, body);
                let mut registry = ctx.registry.borrow_mut();
                registry.handle_packet(PEER, link.expect("a link"), packet, None);
            };
            // Empty files need no connection.
            let file = |name, of| comes(json!({ "filename": name, "numberOfFiles": of }));
            let news = RefCell::new(News::default());
            let said = RefCell::new(Vec::new());
            // Looks as the icon does, until this is so.
            let looks_until = async |is_so: &dyn Fn() -> bool| {
                let begin = Instant::now();
                loop {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    let registry = ctx.registry.borrow();
                    let (notes, ..) =
                        crate::dropped::look(&mut news.borrow_mut(), &registry, &files);
                    for note in notes.into_iter().filter(|n| n.stage == Stage::End) {
                        let word = (note.number, note.title);
                        if !said.borrow().contains(&word) {
                            said.borrow_mut().push(word);
                        }
                    }
                    if is_so() {
                        break;
                    }
                    assert!(begin.elapsed() < Duration::from_secs(5), "{said:?}");
                }
            };
            let drag = |files, let_go| {
                news.borrow_mut().entered(PEER, Some(files));
                news.borrow_mut().let_go(PEER, files, let_go);
            };
            let now = Instant::now();
            drag(1, now);
            // It had to wait for the small one so long.
            let before = now.checked_sub(Duration::from_secs(waited));
            drag(2, before.expect("a time"));
            file("small", 1);
            looks_until(&|| said.borrow().len() == 1).await;
            file("large", 2);
            let is_found = |about: &About| matches!(about, About::Comes(c) if c.job == Job::Is(2));
            looks_until(&|| news.borrow().drags.iter().any(|d| is_found(&d.about))).await;
            if is_cancelled {
                assert!(files.cancel(2).is_ok());
            }
            let texts = 20 - u64::from(is_cancelled);
            (0..texts).for_each(|n| comes(json!({ "text": n.to_string() })));
            looks_until(&|| files.found(1).is_none()).await;
            assert!(files.found(2).is_some());
            let folder = tmp.path().file_name().expect("a name").display();
            let mut all = vec![(1, format!("1 file is in {folder}"))];
            if !is_cancelled {
                file("its end", 2);
                looks_until(&|| said.borrow().len() == 2).await;
                all.push((2, format!("2 files are in {folder}")));
            }
            assert_eq!(*said.borrow(), all, "{waited} {is_cancelled}");
        };
        for (waited, is_cancelled) in [(0, false), (11, false), (11, true)] {
            LocalSet::new().run_until(test(waited, is_cancelled)).await;
        }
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
            let is_closed = fs::File::open(at("closed")).is_err();
            assert!(
                is_closed,
                "the administrator can read everything: run this as an ordinary user"
            );
            let both = [features::FILES_SEND, features::FILES_DRAG];
            for allow in [&both[..], &both[..1]] {
                let (files, ..) = files(allow, tmp.path());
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
