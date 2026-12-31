// SPDX-License-Identifier: GPL-3.0-only

use std::cell::{Cell, RefCell};
use std::net::{IpAddr, SocketAddr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use deskweave_core::ipc::ErrorCode;
use log::{info, warn};
use tokio::net::UdpSocket;
use tokio::sync::Notify;

use crate::changes;
#[cfg(feature = "clipboard")]
use crate::clipboard::controller::ClipboardController;
use crate::colour::Colour;
use crate::devices::Registry;
use crate::discovery;
use crate::features::{self, COMPUTERS, Feature, Features, Reason, Refusal};
#[cfg(feature = "files")]
use crate::files::Files;
use crate::identity::{self, Config};
#[cfg(feature = "kvm")]
use crate::kvm::FOLLOWS;
#[cfg(feature = "kvm")]
use crate::kvm::service::KvmService;
use crate::limits::RateLimiter;
use crate::link::{self, CALL_AGAIN_AFTER, LinkContext};
use crate::login::Login;
#[cfg(feature = "mdns")]
use crate::mdns::Mdns;
use crate::memory::release_memory;
use crate::missing::Missing;
use crate::netif::Adapter;
#[cfg(feature = "notifications")]
use crate::notify;
use crate::packet;
#[cfg(feature = "notifications")]
use crate::payload::PayloadLimits;
#[cfg(feature = "kvm")]
use crate::place::Move;
use crate::saving::{self, Saving, Turn};
use crate::trust::TrustStore;

pub struct AppState {
    pub started: Instant,
    pub config_dir: PathBuf,
    pub login: Login,
    pub features: Rc<Features>,
    /// Held while something is being changed: one change at a time.
    pub changing: tokio::sync::Mutex<()>,
    /// How often everything was turned off. Who turns it on again sees by it whether somebody turned it off meanwhile.
    pub pauses: Cell<u32>,
    /// Each watcher has a copy.
    pub watchers: Rc<()>,
    /// Tells the watcher that is a window to come to the front. Gone with that watcher.
    pub window: RefCell<Weak<Notify>>,
    #[cfg(feature = "icon")]
    pub tray: crate::tray::Tray,
    /// The settings that the modules have now.
    pub applied: RefCell<Config>,
    pub tcp_port: u16,
    pub udp_port: u16,
    /// The system or another program keeps that port, so we do not hear when others search.
    pub udp_blocked: bool,
    pub adapters: Rc<RefCell<Vec<Adapter>>>,
    /// A computer that is missing can perhaps be called again: another network, or the end of a pause.
    pub missing_again: Notify,
    pub missing: RefCell<Missing>,
    pub extra_targets: Vec<SocketAddrV4>,
    pub discovery_targets_override: Option<Vec<SocketAddr>>,
    #[cfg(feature = "mdns")]
    pub mdns_port: u16,
    #[cfg(feature = "mdns")]
    pub mdns: RefCell<Option<Rc<Mdns>>>,
    pub udp_socket: Rc<UdpSocket>,
    pub link_ctx: Rc<LinkContext>,
    #[cfg(feature = "clipboard")]
    pub clipboard: Rc<ClipboardController>,
    #[cfg(feature = "files")]
    pub files: Result<Rc<Files>, Refusal>,
    /// Runs also while sending and receiving are off, but not if both are locked off.
    #[cfg(feature = "kvm")]
    pub kvm: Result<KvmService, Refusal>,
    #[cfg(feature = "notifications")]
    pub payload_limits: PayloadLimits,
    #[cfg(feature = "screen")]
    pub screen: Rc<crate::screen::Screen>,
}

pub fn current_targets(app: &AppState) -> Vec<SocketAddr> {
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

/// Each section is a write of its own: it reads the file, and leaves the others as they are.
fn save_section(config_dir: &Path, config: &Config, section: &'static str) -> Saving {
    let (folder, config) = (config_dir.to_owned(), config.clone());
    let place = config_dir.join("config.json").join(section);
    saving::save(&place, Turn::First, move || {
        identity::save_section(&folder, &config, section).map_err(|e| std::io::Error::other(e.0))
    })
}

/// Changes the settings of one section, saves them, and turns its features on or off. When that
/// cannot be saved, turning on fails, but turning off works and returns a warning.
pub async fn change_section(
    app: &AppState,
    section: &'static str,
    turns_on: bool,
    edit: &dyn Fn(&mut Config) -> Result<(), Refusal>,
) -> Result<Option<Reason>, Refusal> {
    change_section_as(app, section, section, turns_on, edit).await
}

/// `also`: for [`apply_settings`].
async fn change_section_as(
    app: &AppState,
    section: &'static str,
    also: &str,
    turns_on: bool,
    edit: &dyn Fn(&mut Config) -> Result<(), Refusal>,
) -> Result<Option<Reason>, Refusal> {
    let one_at_a_time = app.changing.lock().await;
    let mut config = app.features.stored();
    let places = config.kvm.neighbours.clone();
    edit(&mut config)?;
    let mut saving = Some(save_section(&app.config_dir, &config, section));
    if turns_on && let Some(saving) = saving.take() {
        saving.await.or_else(|e| not_saved(true, &e).map(drop))?;
        // A pause does not wait for this lock.
        config = app.features.stored();
        if let Err(no) = edit(&mut config) {
            // It is on the disk already, and must not come with the next start.
            drop(save_section(
                &app.config_dir,
                &app.features.stored(),
                section,
            ));
            return Err(no);
        }
    }
    app.features.store(config);
    if section == "kvm" {
        let mut registry = app.link_ctx.registry.borrow_mut();
        registry.places_changed(&places, also == section);
    }
    let slow = apply_settings(app, &[also], turns_on).await;
    drop(one_at_a_time);
    let warning = match saving {
        Some(saving) => saving.await.err(),
        None => None,
    };
    let warning = warning.map(|e| not_saved(false, &e)).transpose()?;
    Ok(warning.or(slow))
}

/// Gives this computer the colour that the user picked, and tells it. No link ends. `None`: another one, if a
/// paired computer has the better right to the one of now. That is done also if it cannot be saved.
pub async fn change_colour(app: &AppState, picked: Option<&'static str>) -> Result<(), Refusal> {
    let _one_at_a_time = app.changing.lock().await;
    let mut config = app.features.stored();
    let picked = picked.map(|name| Colour { name, picked: true });
    let other = || app.link_ctx.registry.borrow().other_colour(config.colour);
    let Some(colour) = picked.or_else(other) else {
        return Ok(());
    };
    config.colour = colour;
    let saving = save_section(&app.config_dir, &config, "colour");
    if picked.is_some() {
        saving.await.or_else(|e| not_saved(true, &e).map(drop))?;
        config = app.features.stored();
        config.colour = colour;
    }
    app.features.store(config);
    let registry = app.link_ctx.registry.borrow();
    registry.changes.mark(changes::SETTINGS);
    registry.send_to_capable_peers(&colour.packet());
    // What the user picked can be the picked one of a stronger computer, too.
    registry.coloured.notify_one();
    Ok(())
}

/// Asks first without the lock: whoever waits for it here does not hear the emergency keys.
async fn give_way(app: &AppState) {
    let ours = app.features.stored().colour;
    let other = app.link_ctx.registry.borrow().other_colour(ours);
    if other.is_some() {
        let _ = change_colour(app, None).await;
    }
}

/// Brings the modules to the settings that count now: those of the sections `also` (or features, where
/// only that counts), and those whose settings are not what they had. Whoever calls this holds `changing`.
#[allow(unused_variables, unused_mut)] // in a build without features
async fn apply_settings(app: &AppState, also: &[&str], turns_on: bool) -> Option<Reason> {
    let changes = app.link_ctx.registry.borrow().changes.clone();
    changes.mark(changes::SETTINGS);
    let config = app.features.config(&app.link_ctx.registry.borrow().trust);
    let before = app.applied.replace(config.clone());
    let mut warning = None;
    #[cfg(feature = "clipboard")]
    app.clipboard.drop_notes(&app.link_ctx.registry.borrow());
    #[cfg(all(windows, feature = "clipboard"))]
    app.clipboard.drop_waiting(&app.link_ctx.registry.borrow());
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
        let again = crate::kvm::Allowed::of(also);
        kvm.apply(config.kvm.clone(), turns_on, again).await;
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

/// What a person here, or the emergency keys, changes: that also ends choosing for both computers. See [`allow`].
pub async fn set_allowed(
    app: &Rc<AppState>,
    devices: &[String],
    ids: &[&'static str],
    on: bool,
) -> Result<Option<Reason>, Refusal> {
    (app.link_ctx.registry.borrow_mut()).changed_by_hand(devices, ids);
    allow(app, devices, ids, on, &|_| true).await
}

/// Lets paired devices use features, or takes them away: saves it, tells the modules, and gives
/// each device a new link if it has to learn other lists. Returns what the user should know.
/// During a pause it is only saved. `still`: asked in the step in which it begins to count.
pub async fn allow(
    app: &Rc<AppState>,
    devices: &[String],
    ids: &[&'static str],
    on: bool,
    still: &dyn Fn(&mut Registry) -> bool,
) -> Result<Option<Reason>, Refusal> {
    let gone = || Refusal(ErrorCode::NotFound, "device is not paired".to_owned(), None);
    if on {
        let mut savings = Vec::new();
        for device in devices {
            let saving = app.link_ctx.registry.borrow_mut().trust.ask(device, ids);
            savings.push(saving.ok_or_else(gone));
        }
        let mut result = Ok(());
        for saving in savings {
            let saved = match saving {
                Ok(saving) => saving.await.or_else(|e| not_saved(true, &e).map(drop)),
                Err(gone) => Err(gone),
            };
            result = result.and(saved);
        }
        if let Err(refusal) = result {
            let trust = &mut app.link_ctx.registry.borrow_mut().trust;
            devices.iter().for_each(|d| trust.answer(d, ids, false));
            return Err(refusal);
        }
    }
    let change = |registry: &mut Registry| {
        let mut savings = Vec::new();
        let still = still(registry);
        for device in devices {
            if on {
                registry.trust.answer(device, ids, still);
            } else if still {
                savings.extend(registry.trust.deny(device, ids));
            }
        }
        savings
    };
    let mut notes = Vec::new();
    if on && app.features.is_paused() {
        let text = "everything is off for now; it works after:  deskweave pause off";
        notes.push(Reason::new("paused", text));
    }
    change_rights(app, devices, ids, on, notes, &change).await
}

/// Turns everything off for now, or on again: for all devices what [`set_allowed`] does for one.
pub async fn set_paused(app: &Rc<AppState>, paused: bool) -> Result<Option<Reason>, Refusal> {
    let devices: Vec<String> = {
        let registry = app.link_ctx.registry.borrow();
        registry.trust.iter().map(|d| d.device_id.clone()).collect()
    };
    let ids: Vec<&'static str> = features::FEATURES.iter().map(|f| f.id).collect();
    let store = || {
        let mut config = app.features.stored();
        config.paused = paused;
        config
    };
    if paused {
        // Who turns everything off does not want more of it by the choice of another computer.
        (app.link_ctx.registry.borrow_mut()).changed_by_hand(&devices, &[]);
        app.pauses.update(|n| n.wrapping_add(1));
    } else {
        let pauses = app.pauses.get();
        // What turning it off took away is on the disk before that is on again there.
        let _ = saving::all_until(Turn::Later).await;
        if app.pauses.get() == pauses {
            let saving = save_section(&app.config_dir, &store(), "paused");
            saving.await.or_else(|e| not_saved(true, &e).map(drop))?;
        }
        if app.pauses.get() != pauses {
            // Somebody paused it again while the disk was slow.
            return Ok(None);
        }
    }
    let change = |_registry: &mut Registry| {
        let config = store();
        let saving = paused.then(|| save_section(&app.config_dir, &config, "paused"));
        app.features.store(config);
        #[cfg(feature = "screen")]
        let forgets = paused.then(|| _registry.trust.forget_always());
        // If it is on again before the modules hear of it, what was copied meanwhile must not go out.
        #[cfg(feature = "clipboard")]
        {
            app.clipboard.forget();
            _registry.changes.mark(changes::CLIPBOARD);
        }
        let savings = saving.into_iter();
        #[cfg(feature = "screen")]
        let savings = savings.chain(forgets.into_iter().flatten());
        savings.collect()
    };
    if !paused {
        app.missing.borrow_mut().go_on(Instant::now());
        app.missing_again.notify_one();
    }
    change_rights(app, &devices, &ids, !paused, Vec::new(), &change).await
}

/// What cannot be saved is not turned on. Turning off works, with a warning.
pub fn not_saved(turns_on: bool, error: &std::io::Error) -> Result<Reason, Refusal> {
    if turns_on {
        let msg = format!("cannot save it: {error}");
        return Err(Refusal(ErrorCode::BadState, msg, Some("not_saved")));
    }
    let text = format!("it will be on again after a restart: {error}");
    Ok(Reason::new("not_saved", text))
}

/// The one way in which rights change: `change` closes or opens the gate, and what follows from it
/// is done here. It gives back what still has to be saved, and only the answer waits for that.
async fn change_rights(
    app: &Rc<AppState>,
    devices: &[String],
    ids: &[&'static str],
    on: bool,
    mut notes: Vec<Reason>,
    change: &dyn Fn(&mut Registry) -> Vec<Saving>,
) -> Result<Option<Reason>, Refusal> {
    #[cfg(feature = "clipboard")]
    let mut lost_images = false;
    let mut closed = Vec::new();
    let mut broken_off = false;
    let savings = {
        let mut reg = app.link_ctx.registry.borrow_mut();
        let had = |reg: &Registry, device: &String| {
            // Also what needs one of them and is not named: the images go with the text.
            let all = features::FEATURES.iter().map(|f| f.id);
            all.filter(|id| reg.allows(device, id)).collect::<Vec<_>>()
        };
        let before: Vec<_> = devices.iter().map(|device| had(&reg, device)).collect();
        #[cfg(feature = "clipboard")]
        let copies = app.features.config(&reg.trust).clipboard;
        // From here on the gate is closed, or open.
        let savings = change(&mut reg);
        // Not only when the modules hear of it: until then a new link would still bring what was copied before.
        #[cfg(feature = "clipboard")]
        (app.clipboard).begins(copies, app.features.config(&reg.trust).clipboard);
        for (device, before) in devices.iter().zip(before) {
            #[cfg(feature = "files")]
            let is_busy = app.files.as_ref().is_ok_and(|files| files.is_busy(device));
            #[cfg(not(feature = "files"))]
            let is_busy = false;
            let after = had(&reg, device);
            let lost = before.into_iter().filter(|id| !after.contains(id));
            let lost: Vec<_> = lost.collect();
            #[cfg(feature = "clipboard")]
            (lost_images |= [features::IMAGES_RECEIVE, features::IMAGES_SEND]
                .iter()
                .any(|id| lost.contains(id)));
            reg.take_away(device, &lost);
            // Before anything waits: until its link ends, a mouse on the lane still works.
            let address = reg.close_outdated_link(device);
            broken_off |= address.is_some() && is_busy;
            closed.push((device.clone(), address));
        }
        reg.changes.mark(changes::DEVICES);
        savings
    };
    let closed_at = Instant::now();
    if broken_off {
        let msg = "files were on their way; they may not arrive";
        notes.push(Reason::new("broken_off", msg));
    }

    let sections = ids.iter().filter_map(|id| features::find(id).ok());
    // Allowing again also tries again what did not start.
    let also: Vec<_> = sections
        .map(|f| f.section)
        .chain(ids.iter().copied())
        .collect();
    let also = if on { &also[..] } else { &[] };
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
        let app = Rc::clone(app);
        crate::task::spawn(async move {
            // It may not have heard that: a device that has not noticed yet that its link ended does not listen.
            if let Some(address) = link_again(&app, &device, address, wait).await {
                call_lost_device(app, device, address, false).await;
            }
        });
    }
    for saving in savings {
        if let Err(e) = saving.await {
            notes.push(not_saved(false, &e)?);
        }
    }
    let why = notes.iter().find_map(|note| note.why);
    let texts: Vec<String> = notes.into_iter().map(|note| note.text).collect();
    let text = texts.join("; ");
    Ok((!text.is_empty()).then_some(Reason { text, why }))
}

/// Once after a change, here or there: the device gets a link with its new lists. A phone needs the
/// wait: an earlier link would replace the old one there, and it would keep the old buttons.
/// Returns the address if there was a call.
async fn link_again(
    app: &AppState,
    device: &str,
    mut closed: Option<SocketAddr>,
    mut wait: Duration,
) -> Option<SocketAddr> {
    loop {
        tokio::time::sleep(wait).await;
        let mut reg = app.link_ctx.registry.borrow_mut();
        // A link that was starting during the change still has the old lists.
        let outdated = reg.close_outdated_link(device);
        if outdated.is_none() {
            if reg.has_link(device) {
                return None;
            }
            break;
        }
        (closed, wait) = (outdated, CALL_AGAIN_AFTER);
    }
    let address = closed?;
    // Only to this device: a phone calls back even if it is linked.
    let targets = match (&app.discovery_targets_override, address.ip().to_canonical()) {
        (None, ip @ IpAddr::V4(_)) => vec![SocketAddr::new(ip, packet::UDP_PORT)],
        _ => current_targets(app),
    };
    discovery::announce(&app.udp_socket, &app.link_ctx, app.tcp_port, &targets).await;
    Some(address)
}

/// Those that [`Registry::want`] has named. But nobody is called at each word that is copied.
fn call_wanted(app: &Rc<AppState>, last_calls: &mut RateLimiter<String>) {
    let mut wanted = app.link_ctx.registry.borrow().changes.wanted.devices.take();
    wanted.retain(|device| !last_calls.limited(device.clone(), Instant::now()));
    call_missing(app, &|device| wanted.contains(device));
}

/// Calls each of these paired devices that has no link and was near the last time.
pub fn call_missing(app: &Rc<AppState>, who: &dyn Fn(&str) -> bool) {
    let registry = app.link_ctx.registry.borrow();
    for (device, ip) in registry
        .trust
        .iter()
        .filter_map(|d| Some((&d.device_id, IpAddr::V4(d.last_address?))))
    {
        if who(device) && !registry.has_link(device) && is_near(app, ip) {
            let address = SocketAddr::new(ip, packet::UDP_PORT);
            crate::task::spawn(call_device(Rc::clone(app), device.to_owned(), address));
        }
    }
}

pub fn is_near(app: &AppState, ip: IpAddr) -> bool {
    app.discovery_targets_override.is_some()
        || matches!(ip.to_canonical(), IpAddr::V4(ip)
            if discovery::is_near(&app.adapters.borrow(), &app.extra_targets, ip))
}

/// Those of the computers that are due hear where we are. It is enough: by now both sides have ended the dead link.
async fn call_long_missing(app: &Rc<AppState>) {
    let due = app.missing.borrow_mut().take_due(Instant::now());
    for device in due {
        let trusted = app.link_ctx.registry.borrow().trust.get(&device).cloned();
        let address = trusted.and_then(|trusted| trusted.last_address);
        let Some(ip) = address.map(IpAddr::V4) else {
            app.missing.borrow_mut().forget(&device);
            continue;
        };
        if app.features.is_paused() || !is_near(app, ip) {
            app.missing.borrow_mut().rest(&device);
            continue;
        }
        let to = Some(SocketAddr::new(ip, packet::UDP_PORT));
        if (link_again(app, &device, to, Duration::ZERO).await).is_none() {
            app.missing.borrow_mut().forget(&device);
        }
    }
}

/// Tells the device where we are, so that it calls. If it still believes in a dead link it does not listen to that, but
/// a call of ours ends that link, once we have shown who we are. Returns `false` if it has a link already.
async fn call_device(app: Rc<AppState>, device: String, address: SocketAddr) -> bool {
    if (link_again(&app, &device, Some(address), Duration::ZERO).await).is_none() {
        return false;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    // Its first port has the number of discovery. A test has targets of its own, or none: at 1716 a real Weave may run.
    let port = match &app.discovery_targets_override {
        Some(targets) => targets.first().map(SocketAddr::port),
        None => Some(packet::TCP_PORT_MIN),
    };
    let Some(port) = port else { return true };
    let address = SocketAddr::new(address.ip().to_canonical(), port);
    let (claim, now) = ((device.clone(), address.ip()), Instant::now());
    let trusted = {
        let registry = app.link_ctx.registry.borrow();
        // An event and a broken link can both ask for this call. It does not count as one for an announcement: the device may
        // say in this moment where it is, maybe only once, while a firewall there keeps this call waiting.
        let is_called = registry.has_link(&device)
            || registry.device_id_limiter.recent(&claim, now)
            || registry.calls.ours(&claim, now).0;
        let trusted = registry.trust.get(&device).filter(|_| !is_called);
        trusted.map(|trusted| trusted.protocol_version)
    };
    if let Some(version) = trusted {
        // Nothing was heard from there, and in another network a stranger can have this address.
        let (ctx, ip) = (&app.link_ctx, address.ip());
        link::call(ctx, ip, address, &device, version, false).await;
    }
    true
}

/// After sleep or a break in the network one side can believe in the dead link for a minute, and does
/// not listen to the other, only to a call that gets through. So a broken link is called at once, there is
/// one more call soon, and some until that minute is over: it began when the last packet came there, up to
/// 12 s before we gave up the link. A device that is away for longer calls us when it is back. If a firewall or
/// a taken UDP port here stops that, the two stay apart until the network changes, somebody opens the app,
/// copies or sends something, or one of them starts anew.
const LOST_CALLS: [Duration; 5] = [
    // The other side announces itself, but maybe a firewall here stops that. Then only we can make
    // the link, so we do the same a moment later.
    CALL_AGAIN_AFTER.saturating_mul(2),
    Duration::from_secs(12),
    Duration::from_secs(24),
    Duration::from_secs(24),
    Duration::from_secs(12),
];

/// Returns whether it is a computer that may still be missing after all these calls.
async fn call_lost_device(
    app: Rc<AppState>,
    device: String,
    address: SocketAddr,
    is_broken: bool,
) -> bool {
    let last = |reg: &Registry| {
        reg.paired(&device)
            .map(|d| (d.last_connected, d.link.is_some()))
    };
    let Some((lost, _)) = last(&app.link_ctx.registry.borrow()) else {
        return false;
    };
    // Not a device that takes each link and drops it: the calls would follow each other without a pause.
    let has_lived = lost.is_some_and(|since| since.elapsed() > LOST_CALLS[0]);
    let at_once = (is_broken && has_lived).then_some(Duration::ZERO);
    // A call to nobody takes some seconds itself. The next one comes at its time all the same. But after a sleep of this
    // computer not all of them follow at once.
    let mut at = tokio::time::Instant::now();
    for wait in at_once.into_iter().chain(LOST_CALLS) {
        at += wait;
        tokio::time::sleep_until(at).await;
        if at.elapsed() > LOST_CALLS[1] {
            at = tokio::time::Instant::now();
        }
        match last(&app.link_ctx.registry.borrow()) {
            Some((_, true)) => {}
            Some((at, false)) if at == lost => {
                if !is_near(&app, address.ip()) {
                    continue;
                }
            }
            // Unpaired, or it was back and is lost again: that loss has its own calls.
            _ => return false,
        }
        if !call_device(Rc::clone(&app), device.clone(), address).await {
            return false;
        }
    }
    let registry = app.link_ctx.registry.borrow();
    let kind = registry.trust.get(&device).map(|d| d.device_type.as_str());
    is_broken && kind.is_some_and(|kind| COMPUTERS.contains(&kind))
}

/// Until plan 05c one switch counted for all devices. Once, each device that has no choice of its
/// own yet gets what is on. So what worked goes on working, and nothing else is turned on. The switch that swaps Control
/// and Command counted for all until later, so each computer gets that one also if it has its choice. Each only once, also if
/// something else cannot be saved: it may be turned off again before the next start.
pub fn take_over_switches(config_dir: &Path, features: &Features, trust: &mut TrustStore) {
    let (on, config) = features.old_switches();
    let swaps = on.iter().any(|f| f.id == features::SWAP_CONTROL);
    let new: Vec<_> = trust
        .iter()
        .filter(|d| d.allow.is_none() || (swaps && !d.own_keys))
        .cloned()
        .collect();
    let mut all_saved = true;
    for mut device in new {
        // They did nothing for a phone until now.
        let is_phone = features::PHONES.contains(&device.device_type.as_str());
        let fits = on.iter().filter(|f| !(is_phone && f.section == "kvm"));
        let fits = fits.map(|f| f.id.to_owned());
        match &mut device.allow {
            Some(_) if is_phone => continue,
            Some(allow) if allow.iter().any(|id| id == features::SWAP_CONTROL) => {}
            Some(allow) => allow.push(features::SWAP_CONTROL.to_owned()),
            None => device.allow = Some(fits.collect()),
        }
        device.own_keys = true;
        let id = device.device_id.clone();
        info!("{id} may use what was on: {:?}", device.allow);
        if let Err(e) = trust.keep(device).wait() {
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
        if let Err(e) = save_section(config_dir, &config, section).wait() {
            warn!("cannot save that the old switches are off: {e}");
        }
    }
    features.store(config);
}

/// Turns a feature on or off that belongs to no device.
pub async fn switch_global(
    app: &AppState,
    f: &Feature,
    on: bool,
) -> Result<Option<Reason>, Refusal> {
    if on {
        app.features.check(f.id)?;
    }
    let switch = |config: &mut Config| {
        *(f.switch)(config) = on;
        Ok(())
    };
    change_section(app, f.section, on, &switch).await
}

/// The emergency keys turned controlling off, and it stays off: no device may be controlled.
#[cfg(feature = "kvm")]
async fn after_emergency(app: &Rc<AppState>) {
    {
        // Also the one of a computer that may not be controlled yet: it could turn that on later.
        let mut registry = app.link_ctx.registry.borrow_mut();
        let all: Vec<String> = registry.trust.iter().map(|d| d.device_id.clone()).collect();
        registry.changed_by_hand(&all, &[features::KVM_SEND]);
    }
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

/// The place of a computer follows what somebody chose there. Not while a pointer is away or a guest is here. Returns
/// when to look again.
#[cfg(feature = "kvm")]
async fn follow_places(app: &AppState) -> Option<Instant> {
    let registry = &app.link_ctx.registry;
    let asks = crate::kvm::desktop_asks();
    let next = || {
        let is_home = app
            .kvm
            .as_ref()
            .is_ok_and(|kvm| kvm.pointer.borrow().0 == "home");
        if !is_home {
            return Err(None);
        }
        registry.borrow().next_move(asks, Instant::now())
    };
    loop {
        let to = match next() {
            Ok(to) => to,
            Err(later) => return later,
        };
        let Move { device, edge } = &to;
        let place = |config: &mut Config| {
            // Somebody here may have been faster.
            if next().as_ref() != Ok(&to) {
                return Err(Refusal(
                    ErrorCode::BadState,
                    "it has changed".to_owned(),
                    None,
                ));
            }
            let places = &mut config.kvm.neighbours;
            places.retain(|_, placed| placed != device);
            if let Some(edge) = edge {
                places.insert((*edge).to_owned(), device.clone());
            }
            Ok(())
        };
        let moved = change_section_as(app, "kvm", FOLLOWS, edge.is_some(), &place).await;
        if let Err(e) = moved {
            warn!("kvm: the place of {device} does not follow: {}", e.1);
        }
        registry.borrow_mut().has_followed(device, asks);
    }
}

/// What a device may do can also change by itself: the emergency keys, or a device is unpaired. Or it
/// changes on the other side, and that ends the link. A link can also be lost.
pub async fn follow_changes(app: Rc<AppState>) {
    let unpaired = Rc::clone(&app.link_ctx.registry.borrow().unpaired);
    let coloured = Rc::clone(&app.link_ctx.registry.borrow().coloured);
    let (ended_tx, mut ended) = tokio::sync::mpsc::unbounded_channel();
    app.link_ctx.registry.borrow_mut().set_ended_tx(ended_tx);
    // Both on their own: a change that waits for a slow disk may not hold up the rest.
    #[cfg(feature = "kvm")]
    {
        let app = Rc::clone(&app);
        crate::task::spawn(async move {
            let Ok(kvm) = &app.kvm else { return };
            loop {
                kvm.emergency().await;
                let app = Rc::clone(&app);
                crate::task::spawn(async move { after_emergency(&app).await });
            }
        });
    }
    #[cfg(feature = "kvm")]
    {
        let app = Rc::clone(&app);
        crate::task::spawn(async move {
            let placed = Rc::clone(&app.link_ctx.registry.borrow().placed);
            let mut look_again = None;
            loop {
                // Somebody chose a place there, everybody is home again, or it is time for the next one.
                tokio::select! {
                    () = placed.notified() => {}
                    () = crate::task::wait_deadline(look_again) => {}
                }
                look_again = follow_places(&app).await;
            }
        });
    }
    let wanted = Rc::clone(&app.link_ctx.registry.borrow().changes.wanted);
    let mut last_calls = RateLimiter::every(Duration::from_secs(5));
    // It may have ended before it gave way.
    give_way(&app).await;
    loop {
        let next = app.missing.borrow().next();
        tokio::select! {
            () = coloured.notified() => give_way(&app).await,
            () = unpaired.notified() => {
                // Turning images off ends them, but another device may keep it on. Before anything waits: the next
                // device in the queue for a picture may be this one.
                #[cfg(feature = "clipboard")]
                app.clipboard.end_transfers().await;
                let _one_at_a_time = app.changing.lock().await;
                apply_settings(&app, &[], false).await;
            }
            // Another one, or they can perhaps be called again.
            () = app.missing_again.notified() => {}
            () = tokio::time::sleep_until(next.unwrap_or_else(Instant::now).into()), if next.is_some() => {
                call_long_missing(&app).await;
            }
            () = wanted.news.notified() => call_wanted(&app, &mut last_calls),
            Some((device, address, is_broken)) = ended.recv() => {
                let app = Rc::clone(&app);
                crate::task::spawn(async move {
                    if call_lost_device(Rc::clone(&app), device.clone(), address, is_broken).await {
                        app.missing.borrow_mut().add(device, Instant::now());
                        app.missing_again.notify_one();
                    }
                });
            }
        }
    }
}
