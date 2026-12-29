// SPDX-License-Identifier: GPL-3.0-only

//! What the icon shows of the daemon, and what a press on it does. How it gets on the screen is in `icon.rs`,
//! or `windows_icon.rs`, which know nothing of the daemon.
#![cfg(feature = "icon")]

use std::cell::Cell;
use std::env::consts::EXE_SUFFIX;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use log::warn;
#[cfg(unix)]
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::app::{AppState, set_paused};
#[cfg(not(target_os = "macos"))]
use crate::arrivals::{self, Arrivals};
use crate::devices::DeviceEntry;
use crate::pairing::PairState;
use crate::{changes, features, icon_view as icon};

#[derive(Default)]
pub struct Tray {
    /// `None`: not known yet.
    pub shown: Cell<Option<icon::Seen>>,
    /// The program of the window that we have started.
    #[cfg(unix)]
    window_runs: Cell<bool>,
    #[cfg(windows)]
    window_runs: std::cell::RefCell<Option<crate::windows_start::Program>>,
    /// The daemon ends.
    ends: Cell<bool>,
    /// See [`icon::View::told_stays`].
    #[cfg(all(feature = "kvm", target_os = "linux"))]
    told_stays: Rc<Cell<bool>>,
    /// `None` while nobody wants to hear of it.
    #[cfg(not(target_os = "macos"))]
    arrivals: std::cell::RefCell<Option<Arrivals>>,
    /// The app says that it is in front. True only while there is one.
    pub is_in_front: Cell<bool>,
}

/// `None`: the icon is not possible here. `shutdown` ends the daemon.
pub fn start(app: &Rc<AppState>, shutdown: &Rc<Notify>, is_test: bool) -> Option<JoinHandle<()>> {
    app.features.check(features::ICON).ok()?;
    let (app, shutdown) = (Rc::clone(app), Rc::clone(shutdown));
    Some(crate::task::spawn(async move {
        let changes = app.link_ctx.registry.borrow().changes.clone();
        let press = |press| pressed(&app, &shutdown, press);
        let stops = || app.tray.ends.get();
        let time = |name| {
            let ms = std::env::var(name).ok().filter(|_| is_test)?;
            ms.parse().ok().map(Duration::from_millis)
        };
        let wait = time("DESKWEAVE_ICON_WAIT_MS");
        #[cfg(not(target_os = "macos"))]
        let away = time("DESKWEAVE_AWAY_MS").unwrap_or(arrivals::AWAY);
        let view = || {
            #[cfg_attr(target_os = "macos", expect(unused_mut))]
            let mut view = view(&app);
            if view.is_none() {
                // When it is on again, there is a new answer.
                let _was = app.tray.shown.take();
                #[cfg(feature = "screen")]
                if _was.is_some() {
                    app.screen.sign_changed();
                }
            }
            #[cfg(not(target_os = "macos"))]
            look_who_is_here(&app, view.as_mut(), away);
            view
        };
        let shown = |shown| {
            if app.tray.shown.replace(Some(shown)) != Some(shown) {
                changes.mark(changes::SETTINGS);
                #[cfg(feature = "screen")]
                app.screen.sign_changed();
            }
        };
        icon::run(&changes, view, press, stops, shown, wait).await;
    }))
}

pub async fn stop(app: &AppState, tray: Option<JoinHandle<()>>) {
    let Some(tray) = tray else { return };
    app.tray.ends.set(true);
    let changes = app.link_ctx.registry.borrow().changes.clone();
    changes.mark(changes::SETTINGS);
    let _ = tokio::time::timeout(2 * icon::TIME_TO_LEAVE, tray).await;
}

fn view(app: &AppState) -> Option<icon::View> {
    if !app.applied.borrow().icon {
        return None;
    }
    let registry = app.link_ctx.registry.borrow();
    let name = |id: &str| registry.shown_name(id).unwrap_or("?").to_owned();
    // Always in the same order.
    let here = registry.trust.iter().map(|device| &*device.device_id);
    let here = here.filter(|id| {
        let device = registry.devices.get(*id);
        device.is_some_and(DeviceEntry::is_connected)
    });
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
    #[cfg_attr(
        not(any(feature = "kvm", feature = "files", feature = "screen")),
        allow(unused_mut)
    )]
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
        let ready = crate::control::kvm::ready(app);
        view.ready = ready.map(|ids| ids.iter().map(|id| name(id)).collect());
        #[cfg(target_os = "linux")]
        {
            view.stays = kvm.stays.get();
            view.told_stays = Rc::clone(&app.tray.told_stays);
        }
    }
    #[cfg(feature = "screen")]
    {
        let seen_by = app.screen.seen_by();
        view.seen_by = seen_by.map(|(device, since)| icon::Looker {
            name: name(&device),
            device,
            since,
        });
    }
    #[cfg(feature = "files")]
    if let Ok(files) = &app.files {
        let moving = files.moving().into_iter();
        let moving = moving.map(|(id, device, comes)| (id, name(&device), comes));
        view.moving = moving.collect();
        #[cfg(target_os = "linux")]
        {
            view.waiting = files.waiting();
        }
    }
    #[cfg(all(feature = "drag", target_os = "linux"))]
    {
        (view.notes, view.again) = crate::dropped::notes(app);
    }
    Some(view)
}

/// `away`: so long nobody hears that a computer went.
#[cfg(not(target_os = "macos"))]
fn look_who_is_here(app: &AppState, view: Option<&mut icon::View>, away: Duration) {
    let mut arrivals = app.tray.arrivals.borrow_mut();
    let registry = &mut *app.link_ctx.registry.borrow_mut();
    // Off, too, while everything is. When it is on again, what was before is no news.
    let is_on = app.applied.borrow().arrivals;
    let has_app = app.tray.is_in_front.get() && app.window.borrow().strong_count() > 0;
    if has_app || !is_on || view.is_none() {
        // Nobody has to say it, or nobody can.
        while registry.setup_added().is_some() {}
    }
    if view.is_none() || !is_on {
        (registry.devices.values_mut()).for_each(|device| device.arrival = None);
    }
    let Some(view) = view else {
        *arrivals = None;
        #[cfg(feature = "files")]
        if let Ok(files) = &app.files {
            files.told(None);
        }
        return;
    };
    // Without these features nobody is lost there, and there are no files.
    let lost = <(String, u64)>::default();
    #[cfg(feature = "kvm")]
    let lost = (app.kvm.as_ref()).map_or(lost, |kvm| kvm.lost.borrow().clone());
    #[cfg(feature = "files")]
    let files_first = |device: &str| {
        let files = app.files.as_ref();
        files.is_ok_and(|files| files.has_news(device))
    };
    #[cfg(not(feature = "files"))]
    let files_first = |_: &str| false;
    let arrivals = arrivals.get_or_insert_with(|| Arrivals::new(away, lost.1));
    let now = arrivals.now();
    // Of two computers one after the other, with time to read each.
    let may_say = arrivals.free_at() <= now;
    let added = may_say.then(|| registry.setup_added()).flatten();
    let has_news = registry.has_setup_news();
    #[cfg(feature = "files")]
    let is_next = arrivals.is_next(now);
    #[cfg(feature = "files")]
    let mut may_be_more = is_next;
    // Before a computer that goes: that is why its files did not come, and then nobody has to say it twice.
    #[cfg(feature = "files")]
    {
        // The pop-up about the pointer waits for nobody.
        if !arrivals.is_lost(&lost) && !is_next && added.is_none() {
            let from = arrivals.at(arrivals.free_at());
            match crate::files_say::news(app, registry, away, from) {
                Ok(Some(news)) => {
                    arrivals.say(now, news);
                    may_be_more = true;
                }
                Ok(None) => {}
                Err(at) => view.again = view.again.into_iter().chain([at]).min(),
            }
        }
    }
    let computers = registry.devices.values_mut().filter(|_| is_on);
    let mut computers = computers.filter_map(|device| {
        let Some(trusted) = registry.trust.get(&device.id) else {
            device.arrival = None;
            return None;
        };
        // A phone comes and goes all day. But a computer that says it is one for a moment does not start anew.
        let is_computer = features::COMPUTERS.contains(&&*device.device_type);
        let (name, is_here) = (trusted.shown_name(), device.is_connected());
        is_computer.then_some((&*device.id, name, is_here, &mut device.arrival))
    });
    arrivals.look(now, &mut computers, &lost, &files_first);
    if let Some((name, words)) = added {
        // Somebody at the other computer has done that. It goes before all that comes in the same moment.
        arrivals.say(
            now,
            arrivals::News {
                title: format!("\u{201c}{name}\u{201d} is connected"),
                body: words,
                #[cfg(target_os = "linux")]
                opens: view.window,
                ..arrivals::News::default()
            },
        );
    }
    view.arrivals = arrivals.news.clone();
    view.again = view.again.into_iter().chain(arrivals.next()).min();
    if has_news {
        let free = arrivals.at(arrivals.free_at());
        view.again = view.again.into_iter().chain(free).min();
    }
    #[cfg(feature = "files")]
    if may_be_more {
        // Another device can have files that nobody has told yet.
        let files = arrivals.at(arrivals.free_at());
        view.again = view.again.into_iter().chain(files).min();
    }
}

fn pressed(app: &Rc<AppState>, shutdown: &Notify, press: icon::Press) {
    match press {
        icon::Press::GoHome =>
        {
            #[cfg(feature = "kvm")]
            if let Ok(kvm) = &app.kvm {
                kvm.go_home();
            }
        }
        #[cfg(target_os = "linux")]
        icon::Press::AskAgain => {
            #[cfg(feature = "kvm")]
            crate::task::spawn(ask_again(Rc::clone(app)));
        }
        icon::Press::Stop(_id) => {
            #[cfg(feature = "files")]
            if let Ok(files) = &app.files {
                // It may have ended in this moment.
                let _ = files.cancel(_id);
            }
        }
        #[cfg(feature = "screen")]
        icon::Press::StopShowing(number) => {
            let registry = app.link_ctx.registry.borrow();
            let devices = registry.trust.iter().map(|d| d.device_id.clone());
            let devices: Vec<_> = devices
                .filter(|id| icon::stop_showing(id) == number)
                .collect();
            drop(registry);
            for device in devices {
                drop(app.screen.stop_device(&device));
            }
        }
        icon::Press::Pause(on) => {
            let app = Rc::clone(app);
            crate::task::spawn(async move {
                match set_paused(&app, on).await {
                    Ok(None) => {}
                    Ok(Some(reason)) => warn!("{}", reason.text),
                    Err(refusal) => warn!("{}", refusal.1),
                }
            });
        }
        icon::Press::Open => open_window(app),
        icon::Press::Quit => shutdown.notify_one(),
    }
}

/// The desktop did not allow that the mouse leaves this computer. Now somebody wants it.
#[cfg(all(feature = "kvm", target_os = "linux"))]
async fn ask_again(app: Rc<AppState>) {
    let config = app.applied.borrow().kvm.clone();
    if let Ok(kvm) = &app.kvm {
        let again = crate::kvm::Allowed::of(&[features::KVM_SEND]);
        kvm.apply(config, true, again).await;
    }
}

/// Like a double click on the app. Only macOS itself brings one to the front that is hidden (Command-H), and
/// gives it the keyboard when it was made small. `None`: the program lies in no app.
#[cfg(target_os = "macos")]
fn double_click(program: &std::path::Path) -> Option<std::process::Command> {
    let app = program.ancestors().nth(3)?; // Weave.app/Contents/MacOS/deskweave-ui
    (app.extension()? == "app").then(|| {
        let mut open = std::process::Command::new("/usr/bin/open");
        open.arg(app);
        open
    })
}

/// The program of the window. It lies next to this one, also after an update has replaced both.
fn window_program() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?;
    let program = program.with_file_name(format!("deskweave-ui{EXE_SUFFIX}"));
    program.is_file().then_some(program)
}

pub fn open_window(app: &Rc<AppState>) {
    #[cfg(target_os = "macos")]
    if let Some(open) = window_program().and_then(|program| double_click(&program)) {
        start_window(app, open);
        return;
    }
    if let Some(window) = app.window.borrow().upgrade() {
        window.notify_one();
        return;
    }
    // It has not said yet that it is there.
    #[cfg(unix)]
    let is_starting = app.tray.window_runs.get();
    #[cfg(windows)]
    let is_starting = (app.tray.window_runs.borrow().as_ref()).is_some_and(|window| window.runs());
    if is_starting {
        return;
    }
    let Some(program) = window_program() else {
        return;
    };
    #[cfg(windows)]
    match crate::windows_start::Program::start(&program) {
        Ok(window) => *app.tray.window_runs.borrow_mut() = Some(window),
        Err(e) => warn!("cannot open the window: {e}"),
    }
    #[cfg(unix)]
    start_window(app, std::process::Command::new(program));
}

#[cfg(unix)]
fn start_window(app: &Rc<AppState>, mut command: std::process::Command) {
    let null = std::process::Stdio::null;
    command.stdin(null()).stdout(null()).stderr(null());
    // Before it starts, so that its end cannot be missed.
    let started = signal(SignalKind::child()).and_then(|ended| Ok((ended, command.spawn()?)));
    match started {
        Ok((mut ended, mut window)) => {
            app.tray.window_runs.set(true);
            let app = Rc::clone(app);
            crate::task::spawn(async move {
                while matches!(window.try_wait(), Ok(None)) {
                    ended.recv().await;
                }
                app.tray.window_runs.set(false);
            });
        }
        Err(e) => warn!("cannot open the window: {e}"),
    }
}
