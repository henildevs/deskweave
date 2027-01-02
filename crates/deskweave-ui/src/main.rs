// SPDX-License-Identifier: GPL-3.0-only
//! Start, one window, and what each press does. The daemon has the state; here is only what it does
//! not have: what is open, what is working, and what can be taken back.
// Windows opens a black console for every other kind of program.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![cfg_attr(not(test), warn(clippy::too_many_lines))]
mod answering;
mod answers;
#[cfg(all(test, any(target_os = "linux", target_os = "macos", windows)))]
mod by_hand;
mod chooser;
mod connecting;
mod daemon;
mod drag;
mod dropping;
mod early;
mod known;
mod login_line;
#[cfg(target_os = "linux")]
mod looks;
#[cfg(target_os = "macos")]
mod mac_bar;
#[cfg(all(test, target_os = "macos"))]
mod mac_bar_real;
#[cfg(all(test, target_os = "macos"))]
mod mac_real;
#[cfg(all(test, any(target_os = "macos", windows)))]
mod one_real;
#[cfg(all(test, unix))]
#[path = "../../deskweave/tests/common/put_program.rs"]
mod put_program;
#[cfg(all(test, target_os = "linux"))]
mod real;
mod sending;
mod sight;
#[cfg(windows)]
mod windows_bar;
#[cfg(all(test, windows))]
mod windows_real;
#[cfg(windows)]
mod windows_shell;

use answers::{TONES, entries, entry};
use daemon::{Answers, Away, News, No, Steps};
use deskweave_ui::frame;
use deskweave_ui::{App, Do, Look, end_typing, show};
use deskweave_ui::{loads, state::*, window, words as w};
use dropping::hear_drag;
use early::{Sent, why_files};
use known::bar;
use sending::{file_name, named, sized};
use serde_json::{Value, json};
use slint::ComponentHandle;
use slint::winit_030::winit::event::WindowEvent;
use slint::winit_030::winit::window::{UserAttentionType, Window};
use slint::winit_030::{EventResult, WinitWindowAccessor};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, UNIX_EPOCH};

/// A page may have turned by itself, just under the finger.
const SEEN: Duration = Duration::from_millis(500);
/// How long "Forget" can be taken back.
const TAKE_BACK: Duration = Duration::from_secs(6);
/// How often it asks whether the system allows it by now, while the window says that it does not.
const ASK_AGAIN: Duration = Duration::from_secs(2);
/// How long the text of another device is shown.
const READABLE: Duration = Duration::from_secs(20);
/// How high the picture is that another device has copied, at most. A usual screenshot is as wide as its row then.
const PICTURE_HEIGHT: f32 = 165.0;
/// After a change a link starts again, which takes one to two seconds.
const LINK_AGAIN: Duration = Duration::from_secs(3);

/// How long a word stands there, and one about something that went wrong.
const SAID: Duration = Duration::from_secs(10);
/// Files that take less are told only when they are there.
const SHOWS: Duration = Duration::from_millis(300);
const WARNED: Duration = Duration::from_secs(30);
/// So long what has come stands where its progress was.
const ARRIVED: Duration = Duration::from_secs(10);

/// A switch that was pressed.
struct Busy {
    id: String,
    word: String,
    /// It is being turned off.
    off: bool,
    /// What the other side allowed before.
    they: Value,
    /// None while it works. Then the device counts as connected until here.
    until: Option<Instant>,
}

struct Desk {
    app: slint::Weak<App>,
    start: Sender<()>,
    /// The last answer to each command.
    all: Value,
    away: Option<Away>,
    /// With our button for it, and nobody has looked at the app since.
    minimized: bool,
    /// What a double click on the line does.
    #[cfg(target_os = "linux")]
    twice: Act,
    open: Open,
    /// Presses without an answer. Until they have one, what the daemon says of connecting is old.
    pending: u32,
    /// What was asked before this is older than what a press brought.
    since: Instant,
    jobs: Vec<JoinHandle<()>>,
    busy: Vec<Busy>,
    undo: Option<Undo>,
    /// The map before the last move, for taking it back.
    map: Value,
    /// What the last one that was forgotten could do, for taking it back.
    rights: Value,
    /// The text of another device that is shown for a moment, and since when.
    copied: Option<(String, Instant)>,
    /// The picture that the open device has copied: what the daemon said of it, how large it may be, and itself, once
    /// it is here.
    picture: Option<(Value, (u32, u32), slint::Image)>,
    /// A picture is on its way here.
    fetches: bool,
    /// It draws again within a minute, as a time is to be seen.
    ticks: bool,
    /// Counts the times when it had to go: an answer that comes after that is not shown.
    hidden_texts: u64,
    /// The lost connection that was put away.
    lost: Value,
    /// When the last one was forgotten.
    forgot: Instant,
    /// When something got another place.
    moved: Instant,
    /// Forgotten here, but the daemon may not know it yet.
    hidden: Vec<String>,
    bar: Option<Problem>,
    /// An update has replaced this program while it runs.
    updated: bool,
    /// The window has just been opened. That takes a moment, and nobody has pressed anything.
    opens: bool,
    /// When it was said. `None`: it stays until somebody has read it.
    said: Option<(Instant, Duration)>,
    /// The transfers that this window saw fail.
    broken: Vec<Value>,
    /// The highest number of a transfer that it has looked at. `None`: it has seen none of this service yet.
    last: Option<u64>,
    /// The numbers of those whose rest may come, and since when the other one is here. `None`: it does not send it.
    rests: Vec<(Value, Option<Instant>)>,
    /// What has just come, once for each device. Gone after a moment.
    came: Vec<answers::Came>,
    /// What was pressed while connecting, and is not sent yet.
    going: connecting::Going,
    /// This one does not answer, and its last page was put away. The map leads there again.
    left: Option<String>,
    /// Since when this page is shown. A clock that rings for an earlier one does nothing.
    turned: Instant,
    /// It asks soon whether macOS allows it by now.
    asks_again: bool,
    /// The transfer that runs, when we first saw it, and how much of it was there then.
    speed: Option<(u64, Instant, f64)>,
    /// Since when files are on their way.
    loads: Option<Instant>,
    /// What this window sends.
    sent: Vec<Sent>,
    /// Files hang over the window.
    drags: bool,
    /// Looks since the hand has let go. X11 and a Mac tell of the files a bit later, or never.
    looks: u32,
    /// `follow_drag` runs.
    follows: bool,
    dropped: Option<Dropped>,
    #[cfg(target_os = "linux")]
    listener: Option<drag::Listener>,
    /// The question that is on the screen, and since when the service knows it.
    question: Option<(u64, String, Option<Instant>)>,
    /// How the last look at a screen ended, for the page of the other computer.
    ended: Option<Value>,
    /// Somebody wants to close the app, which has to stay.
    leaves: bool,
    /// What this desktop needs before it starts anything at login.
    login: login_line::Found,
    /// What a press would have sent, where there is no window.
    #[cfg(test)]
    tried: Steps,
    /// How the page for the number was held, and whether this computer shows it.
    #[cfg(test)]
    held: Vec<(bool, bool)>,
    /// How often it was drawn.
    #[cfg(test)]
    draws: usize,
    /// How often the system was asked whether something may move.
    #[cfg(test)]
    calm_asked: usize,
    /// Who got what was dropped, and how many files.
    #[cfg(test)]
    gave: Vec<(String, usize)>,
    /// How often it asked by itself.
    #[cfg(test)]
    looked: std::cell::Cell<u32>,
    /// What waits for the answers to them, and for the dialog.
    #[cfg(test)]
    waits: Vec<Then<Vec<Result<Value, No>>>>,
    #[cfg(test)]
    chooses: Vec<(&'static str, Then<Vec<Chosen>>)>,
}

/// What was let go. Who gets it is fixed at that time.
struct Dropped {
    to: String,
    files: Vec<PathBuf>,
    /// So many are not on this computer.
    others: usize,
    at: Instant,
}

/// A file with its size. `None`: a folder. How much is in it, the daemon counts.
type Chosen = (PathBuf, Option<u64>);

thread_local!(static DESK: RefCell<Option<Desk>> = const { RefCell::new(None) });

fn main() -> Result<(), slint::PlatformError> {
    #[cfg(target_os = "macos")]
    without_menu()?;
    let app = open()?;
    let ended = slint::run_event_loop_until_quit().and_then(|()| app.hide());
    close(); // also if the desktop has gone away
    ended
}

/// "Quit" in the menu that macOS programs get from winit ends the program at once, without `close`.
/// Cmd+Q is a key of the window instead.
#[cfg(target_os = "macos")]
fn without_menu() -> Result<(), slint::PlatformError> {
    use slint::winit_030::winit::platform::macos::EventLoopBuilderExtMacOS;
    use slint::winit_030::{EventLoopBuilder, winit::event_loop::EventLoop};
    let mut events: EventLoopBuilder = EventLoop::with_user_event();
    events.with_default_menu(false);
    let backend = slint::BackendSelector::new()
        .with_winit_event_loop_builder(events)
        .with_winit_window_attributes_hook(mac_bar::frame);
    backend.select()
}

/// macOS keeps the memory of what a page was drawn with for the next one: about 3 MB.
#[cfg(target_os = "macos")]
fn release_frames() {
    unsafe extern "C" {
        fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
    }
    // SAFETY: null means all zones, and 0 as much as possible. It only gives free memory back.
    unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) };
}

/// Call it when something is about to be drawn: macOS draws without an event that we could see. The
/// memory goes back a second later, and once more after the last call: that frame may have come just after.
#[cfg(target_os = "macos")]
fn release_later() {
    thread_local!(static FRAMES: (slint::Timer, std::cell::Cell<bool>) = Default::default());
    FRAMES.with(|(timer, drew)| {
        drew.set(true);
        if !timer.running() {
            timer.start(slint::TimerMode::Repeated, Duration::from_secs(1), || {
                release_frames();
                FRAMES.with(|(timer, drew)| {
                    if !drew.replace(false) {
                        timer.stop();
                    }
                });
            });
        }
    });
}

/// What the desktop says of the app.
fn heard(app: &slint::Weak<App>, event: &WindowEvent) {
    // Put away or covered, by whatever button, and now it is to be seen again.
    thread_local!(static IS_GONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
    let is_gone = match event {
        WindowEvent::Occluded(is_covered) => Some(*is_covered),
        // There this is all that Windows says of it.
        #[cfg(windows)]
        WindowEvent::Resized(_) => app
            .upgrade()
            .and_then(|app| app.window().with_winit_window(Window::is_minimized)?),
        _ => None,
    };
    if let Some(is_gone) = is_gone
        && IS_GONE.replace(is_gone)
        && !is_gone
    {
        in_window(|desk| desk.rest());
    }
    // While it is put away Slint gives up the picture that is due, and never asks for another one. On X11 some desktops keep
    // the app where it is and ask for none either, such as GNOME.
    #[cfg(target_os = "linux")]
    if let WindowEvent::Focused(true) | WindowEvent::CursorEntered { .. } = event
        && let Some(app) = app.upgrade()
    {
        app.window().request_redraw();
    }
    // A narrow app has another page under its buttons.
    #[cfg(target_os = "macos")]
    if let WindowEvent::Resized(_) = event
        && let Some(app) = app.upgrade()
    {
        mac_bar::look(&app);
    }
    // Whoever looks at another window does not look at the text.
    match event {
        WindowEvent::Focused(false) => in_window(|desk| {
            desk.hide();
            #[cfg(not(target_os = "macos"))]
            daemon::front(false);
            #[cfg(target_os = "linux")]
            if let Some(listener) = &desk.listener {
                listener.focus_lost();
            }
        }),
        // Draws again: "2 minutes ago" may be an hour ago by now.
        WindowEvent::Focused(true) => in_window(|desk| {
            #[cfg(not(target_os = "macos"))]
            daemon::front(true);
            desk.is_back();
            desk.updated = daemon::was_replaced();
            // The disk with the folder may be there again.
            if desk.all["files"]["why"] == "folder_missing" {
                desk.look_at("files");
            }
            if desk.waits_for_system() {
                desk.look_at("kvm");
            }
            desk.look_for_line_again();
        }),
        WindowEvent::Occluded(is_covered) => {
            if let Some(app) = app.upgrade() {
                loads::cover(&app, *is_covered);
            }
        }
        #[cfg(windows)]
        WindowEvent::ScaleFactorChanged { .. } => windows_shell::place_again(app.clone()),
        #[cfg(windows)]
        WindowEvent::ThemeChanged(_) => in_window(|_| {}),
        _ => {}
    }
}

/// The window stays hidden until it is clear that there is no other one.
fn open() -> Result<App, slint::PlatformError> {
    deskweave_core::starts();
    daemon::was_replaced(); // the first call remembers which file this is
    #[cfg(target_os = "linux")]
    looks::follow();
    let app = window()?;
    #[cfg(target_os = "macos")]
    frame::put(&app, frame::MAC);
    #[cfg(target_os = "linux")]
    let kde = frame::start(&app);
    let (start, wanted) = channel();
    DESK.set(Some(Desk::new(app.as_weak(), start)));
    app.global::<Do>()
        .on_act(|act, of| with(|desk| desk.act(act, &of)));
    app.global::<Do>()
        .on_placed(|id, place| with(|desk| desk.put(&id, place)));
    app.global::<Do>()
        .on_key(|text| with(|desk| desk.type_digit(&text)));
    // It can say so in the middle of a change.
    app.on_resized(|| drop(slint::invoke_from_event_loop(see)));
    #[cfg(target_os = "linux")]
    let is_first = std::cell::Cell::new(true);
    let seen = app.as_weak();
    app.window().on_winit_window_event(move |_, event| {
        // From now on it has a connection to the desktop.
        #[cfg(target_os = "linux")]
        if is_first.replace(false) {
            in_window(Desk::listen_to_drags);
        }
        // One follows each answer of KDE, the first one before anything is drawn.
        #[cfg(target_os = "linux")]
        if let Some(ours) = &kde
            && matches!(event, WindowEvent::RedrawRequested)
            && let Some(app) = seen.upgrade()
        {
            frame::of_kde(&app, ours);
        }
        if let Some(held) = drag::heard(event) {
            hear_drag(held);
        }
        // A pointer over a button draws, too.
        #[cfg(target_os = "macos")]
        release_later();
        heard(&seen, event);
        EventResult::Propagate
    });
    let weak = app.as_weak();
    // Alt+F4, or the menu of the desktop.
    app.window().on_close_requested(move || {
        let mut stays = false;
        if let Some(app) = weak.upgrade() {
            end_typing(&app);
            // Whoever pressed it twice has not read yet what the first press asks.
            stays = !app.get_question().is_empty() && app.global::<Do>().invoke_waits(true);
        }
        with(|desk| stays = stays || desk.asks_to_stay());
        if stays {
            return slint::CloseRequestResponse::KeepWindowShown;
        }
        quit();
        slint::CloseRequestResponse::HideWindow
    });
    // Before the first start the first page says what the system will ask.
    let is_first = daemon::is_first();
    if is_first {
        in_window(|desk| desk.open = Open::Pair(Step::First));
    }
    daemon::listen(wanted, !is_first, |news| in_window(|desk| desk.hear(news)));
    Ok(app)
}

fn knows_minimized(app: &App) -> bool {
    let knows = |window: &Window| window.is_minimized().is_some();
    app.window().with_winit_window(knows).unwrap_or(true)
}

fn quit() {
    slint::quit_event_loop().expect("the loop runs");
}

/// Closing leaves the question, and what was forgotten can no longer be taken back.
fn close() {
    let Some(mut desk) = DESK.take() else { return };
    // Before the last commands, which may take a while: nobody looks for the daemon any more.
    desk.start = channel().0;
    #[cfg(target_os = "linux")]
    drop(desk.listener.take()); // while there is a connection to the desktop
    daemon::leave();
    let was = std::mem::replace(&mut desk.open, Open::Map);
    desk.entered(&was);
    desk.forget();
    for job in desk.jobs {
        let _ = job.join();
    }
}

/// Changes something and draws. What is drawn may press something itself, so the desk is free then.
fn with(change: impl FnOnce(&mut Desk)) {
    let mut change = Some(change);
    change_and_draw(&mut |desk| {
        if let Some(change) = change.take() {
            change(desk);
        }
    });
}

/// The same for all, so that it is in the program only once.
fn change_and_draw(change: &mut dyn FnMut(&mut Desk)) {
    let drawn = DESK.with_borrow_mut(|desk| {
        let desk = desk.as_mut()?;
        let was = desk.open.clone();
        change(desk);
        // Without a daemon nothing can go on; the map says what is wrong.
        let can_connect = matches!(desk.away, None | Some(Away::Starting))
            || desk.open == Open::Pair(Step::First);
        if !can_connect && matches!(desk.open, Open::Pair(_)) {
            desk.open = Open::Map;
        }
        if desk.open != was {
            desk.entered(&was);
        }
        #[cfg(test)]
        {
            desk.draws += 1;
        }
        let known = desk.known();
        let view = view(&known, &desk.open);
        let app = desk.app.upgrade()?;
        if !desk.ticks && !app.window().is_minimized() && tells_time(&known, &desk.open) {
            desk.ticks = true;
            let again: fn(&mut Desk) = |desk| desk.ticks = false;
            later(Duration::from_secs(60), again);
        }
        Some((app, known.theme, view))
    });
    if let Some((app, theme, view)) = drawn {
        app.global::<Look>().set_theme(theme);
        show(&app, view);
        #[cfg(windows)]
        windows_shell::tint(&app);
        #[cfg(target_os = "macos")]
        mac_bar::look(&app);
        see();
        DESK.with_borrow_mut(|desk| desk.as_mut().map(Desk::show_question));
        #[cfg(target_os = "macos")]
        release_later();
    }
}

/// Only what is drawn tells how much room a picture has.
fn see() {
    DESK.with_borrow_mut(|desk| desk.as_mut().map(Desk::see));
}

/// The most pixels that a picture may have, in a row of this width.
fn fit(width: f32, scale: f32) -> (u32, u32) {
    let pixels = |side: f32| (side * scale) as u32;
    (pixels(width), pixels(PICTURE_HEIGHT))
}

/// Whether something like "2 minutes ago" is to be seen.
fn tells_time(known: &Known, open: &Open) -> bool {
    let Open::Device(id) = open else { return false };
    known
        .device(id)
        .is_some_and(|d| !d.here || !d.copied.is_empty() || !d.received.is_empty())
}

/// The same from another thread. When the window is closed, nobody needs it any more.
fn in_window(change: impl FnOnce(&mut Desk) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || with(change));
}

/// Something is told differently by then.
fn draw_after(time: Duration) {
    later(time, |_| ());
}

fn later(time: Duration, change: impl FnOnce(&mut Desk) + 'static) {
    slint::Timer::single_shot(time, move || with(change));
}

/// The device that is open.
fn opened(open: &Open) -> String {
    open.device().unwrap_or_default().into()
}

/// The map with a device at a place. Who stood there gets its old place. Everything else stays as
/// the daemon said it, also what this window does not know.
fn moved(all: &Value, id: &str, place: Place) -> Value {
    let map = all["kvm"]["neighbours"].as_object();
    let mut map = map.cloned().unwrap_or_default();
    let there = edge(place).and_then(|edge| map.remove(edge));
    if let Some(old) = edge(answers::place(all, id)) {
        map.remove(old);
        if let Some(there) = there {
            map.insert(old.into(), there);
        }
    }
    if let Some(edge) = edge(place) {
        map.insert(edge.into(), json!(id));
    }
    json!({ "places": map })
}

impl Desk {
    fn new(app: slint::Weak<App>, start: Sender<()>) -> Self {
        Self {
            app,
            start,
            all: json!({}),
            away: Some(Away::Starting),
            minimized: false,
            #[cfg(target_os = "linux")]
            twice: Act::Maximize,
            opens: true,
            open: Open::Map,
            pending: 0,
            since: Instant::now(),
            jobs: Vec::new(),
            busy: Vec::new(),
            undo: None,
            map: Value::Null,
            rights: Value::Null,
            copied: None,
            picture: None,
            fetches: false,
            ticks: false,
            hidden_texts: 0,
            lost: Value::Null,
            forgot: Instant::now(),
            moved: Instant::now(),
            hidden: Vec::new(),
            bar: None,
            updated: false,
            said: None,
            broken: Vec::new(),
            last: None,
            rests: Vec::new(),
            came: Vec::new(),
            going: connecting::Going::default(),
            left: None,
            turned: Instant::now(),
            asks_again: false,
            speed: None,
            loads: None,
            sent: Vec::new(),
            drags: false,
            looks: 0,
            follows: false,
            dropped: None,
            question: None,
            ended: None,
            leaves: false,
            login: login_line::Found::default(),
            #[cfg(target_os = "linux")]
            listener: None,
            #[cfg(test)]
            tried: Vec::new(),
            #[cfg(test)]
            held: Vec::new(),
            #[cfg(test)]
            draws: 0,
            #[cfg(test)]
            calm_asked: 0,
            #[cfg(test)]
            gave: Vec::new(),
            #[cfg(test)]
            looked: std::cell::Cell::default(),
            #[cfg(test)]
            waits: Vec::new(),
            #[cfg(test)]
            chooses: Vec::new(),
        }
    }

    fn come_forward(&mut self) {
        let Some(app) = self.app.upgrade() else {
            return;
        };
        // A desktop can ignore what the button asked for. Then it is there all the time.
        self.minimized = false;
        app.window().set_minimized(false);
        app.window().with_winit_window(|window| {
            window.focus_window();
            // Wayland lets no program do that itself.
            window.request_user_attention(Some(UserAttentionType::Informational));
        });
        self.rest();
    }

    fn hear(&mut self, news: News) {
        let Some(app) = self.app.upgrade() else {
            return;
        };
        self.updated = daemon::was_replaced();
        match news {
            News::Elsewhere => return quit(),
            // Wayland does not say whether it is minimized, and lets no program end that. A new window is in front.
            News::Front if self.minimized && !knows_minimized(&app) => {
                let (size, is_large) = (app.window().size(), app.window().is_maximized());
                let _ = app.hide(); // the old one goes at the end of this turn of the loop
                slint::Timer::single_shot(Duration::from_millis(20), move || {
                    let _ = app.show();
                    // One that was as large as the screen comes back in its normal size.
                    if !is_large {
                        app.window().set_size(size);
                    }
                    app.invoke_turned();
                    with(|desk| desk.minimized = false);
                });
                return;
            }
            #[cfg(windows)]
            News::Front if windows_shell::comes_back(&app, || with(Desk::come_forward)) => {}
            News::Front => self.come_forward(),
            News::Away(Away::Stopped) if self.away == Some(Away::Ending) => return quit(),
            // Its last changes. They must not look as if it went on.
            News::Answers(_) if self.away == Some(Away::Ending) => {}
            News::Away(away) => self.lose(away),
            News::Slow => self.slow(),
            News::Answers(answers) => self.is_there(answers),
        }
        if !app.window().is_visible() {
            #[cfg(windows)]
            windows_shell::place(&app);
            #[cfg(windows)]
            if let Some(shape) = windows_shell::shape(&app) {
                frame::put(&app, shape);
            }
            app.show()
                .expect("the display is there: the loop runs on it");
            #[cfg(target_os = "macos")]
            app.window().with_winit_window(mac_bar::take);
        }
    }

    /// It runs, and says how all of it is.
    fn is_there(&mut self, answers: Answers) {
        self.opens = false;
        if self.away.take().is_some() {
            self.unsay();
            // The numbers of the transfers may begin again.
            self.all["files"] = Value::Null;
            self.broken.clear();
            self.last = None;
            self.rests.clear();
        }
        let is_first = self.all["devices"].is_null();
        self.take(answers);
        // Who has nothing connected yet starts with that.
        if is_first && !entries(&self.all).any(|d| d["paired"] == true) {
            self.open = Open::Pair(Step::Open);
        } else if self.open == Open::Pair(Step::First) {
            self.open = Open::Map;
        }
        self.follow();
    }

    /// It is not there after a moment, as it should be.
    fn slow(&mut self) {
        self.opens = false;
    }

    /// Without Deskweave this window knows nothing of the others any more.
    fn lose(&mut self, away: Away) {
        for sent in std::mem::take(&mut self.sent) {
            let Some(number) = &sent.number else {
                self.sent.push(sent); // it had ended before
                continue;
            };
            let transfer = answers::transfer_of(&self.all, number);
            let mut rest = sent.rest(transfer.unwrap_or(&Value::Null));
            if !rest.is_done() {
                // Since that answer one more may have arrived.
                (rest.unsure, rest.why[0]) = (true, "broken_off".into());
                self.sent.push(rest);
            }
        }
        if away != Away::Starting {
            self.opens = false;
            self.unsay();
        }
        self.away = Some(away);
        self.hide();
        self.all["notifications"] = Value::Null;
        self.all["screen"] = Value::Null;
    }

    fn starts(&mut self) {
        self.away = Some(Away::Starting);
        self.opens = false;
    }

    /// Asks again, but not for the user: no press waits for it.
    fn look_at(&self, command: &'static str) {
        #[cfg(test)]
        self.looked.set(self.looked.get() + 1);
        // Nobody waits for it at a window that is put away; it asks when it comes back.
        let app = self.app.upgrade();
        if app.is_some_and(|app| !app.window().is_minimized()) {
            daemon::look(command, |answers| {
                in_window(|desk| {
                    desk.take(answers);
                    desk.follow();
                });
            });
        }
    }

    fn waits_for_system(&self) -> bool {
        answers::waits_for_system(&self.all, std::env::consts::OS)
    }

    fn take(&mut self, Answers(asked, answers): Answers) {
        let side = |open: &Open| !matches!(open, Open::Pair(_));
        let id = opened(&self.open);
        let was = answers::other(&self.all, &id).name;
        let paired = entries(&self.all).filter(|d| d["paired"] == true);
        let paired: Vec<_> = paired
            .map(|d| answers::other(&self.all, &answers::text(&d["id"])))
            .map(|it| (it.id, it.name))
            .collect();
        let failed = answers::failed(&self.all);
        let old_came = answers::came(&self.all);
        let screen = self.all["screen"].clone();
        for (command, answer) in answers {
            let is_old = asked < self.since
                && ["devices", "kvm", "notifications"].contains(&command)
                // While a press is on its way the map is as the user wants it.
                || self.pending > 0 && command == "kvm";
            if answer.is_object() && !is_old {
                if command == "clipboard" && answer["last"] != self.all[command]["last"] {
                    self.hide();
                }
                self.all[command] = answer;
            }
        }
        if self.all["screen"] != screen {
            self.see_end(&screen);
        }
        if !id.is_empty() && side(&self.open) && entry(&self.all, &id)["paired"] != true {
            self.open = Open::Map;
            if !answers::is_noted(&self.all, &id) {
                self.say_for(w::forgot_us(&was), Some(WARNED));
            }
        } else if self.open == Open::Map {
            // Nobody has its page open, but it does not go without a word.
            let is_gone = |(id, _): &&(String, String)| {
                entry(&self.all, id)["paired"] != true
                    && !self.hidden.contains(id)
                    && !answers::is_noted(&self.all, id)
            };
            if let Some((_, name)) = paired.iter().find(is_gone) {
                let says = w::forgot_us(name);
                self.say_for(says, Some(WARNED));
            }
        }
        // The switch is in the settings of the system, and nobody tells when it is turned.
        if self.waits_for_system() && !self.asks_again {
            self.asks_again = true;
            later(ASK_AGAIN, |desk| {
                desk.asks_again = false;
                desk.look_at("kvm");
            });
        }
        let running = answers::transfer(&self.all).filter(|t| t["state"] == "running");
        self.speed = running.and_then(|t| {
            let id = t["id"].as_u64()?;
            let new = (id, Instant::now(), t["bytesDone"].as_f64()?);
            Some(self.speed.filter(|old| old.0 == id).unwrap_or(new))
        });
        self.loading();
        self.sending();
        // What waits a moment longer is said.
        if answers::list(&self.all["files"]["transfers"]).any(early::may_begin) {
            draw_after(early::AT_ONCE);
        }
        if let Some(failed) = failed.filter(|_| self.all["files"].is_object()) {
            self.sees_broken(&failed);
            // The newest last: its path counts.
            for mut came in answers::came(&self.all).into_iter().rev() {
                if old_came.iter().any(|old| old.id == came.id) {
                    continue;
                }
                // Many small ones after each other are one.
                if let Some(at) = self.came.iter().position(|old| old.from == came.from) {
                    came.and(&self.came.remove(at));
                }
                came.at = Some(Instant::now());
                self.came.push(came.clone());
                later(ARRIVED, move |desk| desk.came.retain(|it| *it != came));
            }
        }
        // Without the switch the daemon forgets the messages, and so does this window.
        let mut messages = self.all["notifications"]["items"].take();
        let is_on = |device: &str| {
            self.all["devices"]["paused"] != true
                && answers::is_on(entry(&self.all, device), "notifications")
        };
        if let Some(messages) = messages.as_array_mut() {
            messages.retain(|m| is_on(&answers::text(&m["device"])));
        }
        if let Open::Message(Message { device, .. }) = &self.open
            && !is_on(device)
        {
            self.open = Open::Device(device.clone());
            self.say(w::CHANGED.into());
        }
        self.all["notifications"]["items"] = messages;
        // It was opened while its phone was away, or before the phone took an answer. Now it does.
        if let Open::Message(open) = &mut self.open
            && !open.can_reply
            && answers::message(&self.all, |m| m["version"] == open.version)
                .is_some_and(|now| now.can_reply)
        {
            open.can_reply = true;
        }
        if self.known().devices.iter().all(|d| d.copied.is_empty()) {
            self.hide();
        }
    }

    /// They began just now.
    fn is_new(&self) -> bool {
        self.loads.is_some_and(|since| since.elapsed() < SHOWS)
    }

    /// Files are on their way, or not any more.
    fn loading(&mut self) {
        let is_loading = answers::transfer(&self.all).is_some();
        if is_loading && self.loads.is_none() {
            // A little later, or it could be too early by a hair. What is over by then need not ask.
            later(SHOWS + Duration::from_millis(10), |desk| {
                if desk.loads.is_some() {
                    desk.ask_calm();
                }
            });
        }
        self.loads = is_loading.then(|| self.loads.unwrap_or_else(Instant::now));
    }

    /// The picture that the open device has copied last. Nobody sees it on another page, or while the app is minimized.
    fn copied_picture(&self) -> Option<&Value> {
        let last = &self.all["clipboard"]["last"];
        let app = self.app.upgrade();
        let is_seen = matches!(&self.open, Open::Device(id) if last["device"] == *id)
            && last["kind"] == "image"
            && self.away.is_none()
            && app.is_none_or(|app| !app.window().is_minimized());
        is_seen.then_some(last)
    }

    /// Fetches the picture if it is not here in the size that has room now, one at a time. What nobody sees goes.
    fn see(&mut self) {
        let Some(last) = self.copied_picture().cloned() else {
            self.picture = None;
            return;
        };
        let app = self.app.upgrade();
        let fit = app.as_ref().map_or((0, 0), |app| {
            fit(app.get_picture_width(), app.window().scale_factor())
        });
        let is_here = matches!(&self.picture, Some((of, size, _)) if *of == last && *size == fit);
        if self.fetches || is_here {
            return;
        }
        self.fetches = true;
        #[cfg(test)]
        self.looked.set(self.looked.get() + 1);
        if app.is_some() {
            daemon::see(last.clone(), fit, move |small| {
                in_window(move |desk| desk.saw(last, fit, small));
            });
        }
    }

    /// One that cannot be shown is not asked for again. After a silent daemon the next look asks: that comes at once,
    /// but each one waits as long as the first.
    fn saw(&mut self, last: Value, fit: (u32, u32), small: Result<daemon::Small, daemon::Silent>) {
        self.fetches = false;
        let Ok(small) = small else { return };
        // Another one may have been copied meanwhile, or its page is not open any more.
        if self.copied_picture() == Some(&last) {
            let image = small.map(slint::Image::from_rgb8);
            self.picture = Some((last, fit, image.unwrap_or_default()));
        }
    }

    fn hide(&mut self) {
        self.copied = None;
        self.hidden_texts += 1;
    }

    /// Sends commands. `then` runs in the window when all are answered.
    fn press(
        &mut self,
        steps: Steps,
        then: impl FnOnce(&mut Desk, Vec<Result<Value, No>>) + Send + 'static,
    ) {
        self.jobs.retain(|job| !job.is_finished());
        self.pending += 1;
        #[cfg(test)]
        if self.app.upgrade().is_none() {
            self.tried.extend(steps);
            return self.waits.push(Box::new(then));
        }
        self.jobs.push(daemon::press(steps, |said, now| {
            in_window(|desk| desk.answered(said, now, then));
        }));
    }

    fn answered(
        &mut self,
        said: Vec<Result<Value, No>>,
        now: Option<Answers>,
        then: impl FnOnce(&mut Desk, Vec<Result<Value, No>>),
    ) {
        self.pending -= 1;
        if let Some(answers) = now {
            self.since = answers.0;
            self.take(answers);
        }
        then(self, said);
        self.follow();
    }

    /// One command, and what went wrong.
    fn set(&mut self, command: &'static str, args: Value) {
        self.press(vec![(command, args)], Desk::complain);
    }

    fn complain(&mut self, said: Vec<Result<Value, No>>) {
        let wrong = said.iter().find_map(|said| match said {
            Err(no) => Some((no.why.clone(), no.text.clone())),
            Ok(answer) => {
                let warning = answer["warning"].as_str()?;
                // It was done all the same, and a refusal was not.
                let why = match answers::text(&answer["warningWhy"]) {
                    why if why == "not_saved" => w::NOT_KEPT.into(),
                    why => why,
                };
                Some((why, warning.into()))
            }
        });
        if let Some((why, text)) = wrong {
            self.explain(&why, &text);
        }
    }

    fn explain(&mut self, why: &str, said: &str) {
        let text = early::explained(why, said);
        // A right that was taken away may come back.
        let is_short = !["not_saved", w::NOT_KEPT].contains(&why);
        let time = is_short.then_some(WARNED);
        self.say_for(text, time);
    }

    fn say(&mut self, text: String) {
        self.say_for(text, Some(SAID));
    }

    /// What is over with a new state of Deskweave. A warning is not.
    fn unsay(&mut self) {
        if self.said.is_some() {
            self.bar = None;
        }
    }

    /// Without a time it stays until it is pressed, and nothing with a time takes its place.
    fn say_for(&mut self, text: String, time: Option<Duration>) {
        if time.is_some() && self.bar.is_some() && self.said.is_none() {
            return;
        }
        self.bar = Some(Problem {
            press: answers::press(w::OK, Act::None, ""),
            ..bar(text, "", "")
        });
        self.said = None;
        if let Some(time) = time {
            self.unsay_after(time);
        }
    }

    fn unsay_after(&mut self, time: Duration) {
        let said = Some((Instant::now(), time));
        self.said = said;
        later(time, move |desk| {
            if desk.said == said && desk.away.is_none() {
                desk.bar = None;
            }
        });
    }

    /// It has the keyboard, so it is on the screen.
    fn is_back(&mut self) {
        // Else the desktop may have put it away, and only the keyboard says that it is there again. On some it follows the
        // pointer, so only a question waits then, and the page that gives all chosen rights at once.
        let shares = self.open == Open::Pair(Step::Share);
        let may_be =
            |app: App| (shares || !app.get_question().is_empty()) && !knows_minimized(&app);
        if std::mem::take(&mut self.minimized) || self.app.upgrade().is_some_and(may_be) {
            self.rest();
        }
    }

    /// The app came to the front. Whoever presses in the next moment has not read what lies there.
    fn rest(&self) {
        let app = self.app.clone();
        slint::Timer::single_shot(Duration::ZERO, move || {
            if let Some(app) = app.upgrade() {
                app.invoke_waits();
            }
        });
    }

    #[cfg(target_os = "macos")]
    fn is_full(&self) -> bool {
        let app = self.app.upgrade();
        app.is_some_and(|app| app.window().is_fullscreen())
    }

    /// A double click on the line. The button always does what it says.
    #[cfg(target_os = "linux")]
    fn meant(&self, act: Act, of: &str) -> Act {
        match act {
            Act::Maximize if of == "line" => self.twice,
            _ => act,
        }
    }

    fn on_window(&self, does: impl FnOnce(&Window)) {
        if let Some(app) = self.app.upgrade() {
            app.window().with_winit_window(does);
        }
    }

    #[expect(clippy::too_many_lines, reason = "a flat list: one arm for each press")]
    fn act(&mut self, act: Act, of: &str) {
        let id = opened(&self.open);
        let index = of.parse::<usize>().unwrap_or(0);
        // Who has not seen it has not answered it.
        if self.away.is_none() && !matches!(act, Act::Minimize | Act::Maximize) {
            self.bar = None;
        }
        #[cfg(target_os = "linux")]
        let act = self.meant(act, of);
        match act {
            Act::None if of == "lost" => self.lost = self.all["kvm"]["lastEnd"].clone(),
            Act::None => {}
            Act::Close if self.asks_to_stay() => {}
            Act::Close => quit(),
            // Not with Slint's own switches. Where the desktop refuses, Slint would believe it for ever, and on
            // Wayland nobody tells it that the app is back.
            Act::Minimize => {
                // In the next turn: that the same press brought the app to the front is said in this one.
                in_window(|desk| desk.minimized = true);
                self.on_window(|window| window.set_minimized(true));
            }
            // Only a double click says it there. In full screen macOS 26 would do it later, after that.
            #[cfg(target_os = "macos")]
            Act::Maximize if self.is_full() => {}
            #[cfg(target_os = "macos")]
            Act::Maximize if mac_bar::minimizes() => self.act(Act::Minimize, ""),
            #[cfg(target_os = "macos")]
            Act::Maximize if mac_bar::stays() => {}
            Act::Maximize => self.on_window(|window| window.set_maximized(!window.is_maximized())),
            Act::Sight => self.sight(&id, of),
            Act::Map => self.open = Open::Map,
            Act::Cancel => self.escape(),
            Act::Walk => self.go_on(of),
            Act::Allow => self.allow(of),
            Act::Login if of == "yes" => self.start_at_login(true, true),
            Act::Login => self.set("settings", json!({ "loginAsked": true })),
            Act::Open => self.open_device(of.into()),
            Act::Settings => self.open = Open::Settings,
            Act::Keys => self.open = Open::Keys,
            Act::Edit => self.open = Open::Edit(id),
            Act::Forget => self.open = Open::Forget(id),
            Act::Add => {
                let is_one = self.ready().take(2).count() == 1;
                self.look_for_one(is_one);
            }
            // What lies with this computer is said on its own page, too, and belongs to a device all the same.
            Act::Choice if self.open == Open::Settings => {
                let ours = self
                    .known()
                    .our_problem()
                    .map(|(device, _)| device.id.clone());
                self.switch(ours.unwrap_or_default(), of);
            }
            Act::Choice => self.switch(id, of),
            Act::Send => self.choose(w::SEND, false, |desk, files| desk.send(id, files)),
            Act::SendFolder => {
                self.choose(w::SEND_FOLDER, true, |desk, files| desk.send(id, files));
            }
            Act::Folder => self.choose(w::RECEIVED, true, |desk, folder| {
                if let Some((path, _)) = folder.first() {
                    match path.to_str() {
                        Some(path) => desk.set("files", json!({ "folder": path })),
                        None => desk.explain("cannot_read", ""),
                    }
                }
            }),
            Act::Rest => {
                // Taken away, so that a second press does not send it twice.
                // "Stop" was there until just now, and a press on that must not send it all again.
                let is_seen =
                    |at: &usize| self.sent[*at].shown.is_some_and(|at| at.elapsed() >= SEEN);
                if let Some(at) = self.ended(of).filter(is_seen) {
                    let rest = self.sent.remove(at);
                    // The next one has its place now.
                    let others = self.sent.iter_mut().filter(|sent| sent.to == rest.to);
                    others.for_each(|sent| sent.shown = None);
                    self.send_these(rest, true);
                }
            }
            Act::Reveal | Act::Inside => {
                let path = PathBuf::from(of);
                let inside = act == Act::Inside;
                let folder = path.parent().filter(|_| !inside).unwrap_or(&path);
                let folder = folder.to_string_lossy();
                let lies = match inside {
                    true => w::they_lie_in(&folder),
                    false => w::lies_in(&folder),
                };
                chooser::reveal(path, inside, move |is_there| {
                    let text = if is_there { lies } else { w::GONE.into() };
                    in_window(move |desk| {
                        desk.say(text);
                        // Files go to another folder now, and the page names it.
                        if inside && !is_there {
                            desk.look_at("files");
                        }
                    });
                });
            }
            Act::Copied if of == "hide" => self.hide(),
            Act::Copied => {
                let steps = vec![("clipboard", json!({ "show": true }))];
                let hidden = self.hidden_texts;
                self.press(steps, move |desk, said| {
                    // Here somebody else may have copied something, or the page has changed.
                    if desk.hidden_texts != hidden {
                        return;
                    }
                    let answer = match said.into_iter().next() {
                        Some(Ok(answer)) => answer,
                        Some(Err(no)) => return desk.explain(&no.why, &no.text),
                        None => return,
                    };
                    match answer["text"].as_str() {
                        Some(text) if answer["last"]["device"] == *id => {
                            let now = Instant::now();
                            desk.copied = Some((text.into(), now));
                            later(READABLE, move |desk| {
                                desk.copied.take_if(|copied| copied.1 == now);
                            });
                        }
                        _ => desk.say(w::NOT_COPIED.into()),
                    }
                });
            }
            Act::Stop => {
                let step = |number: &str| {
                    let number = number.parse::<u64>().ok()?;
                    Some(("files", json!({ "cancel": number })))
                };
                let steps = of.split(' ').filter_map(step).collect();
                self.press(steps, |desk, mut said| {
                    // It ended by itself just before.
                    said.retain(|said| !matches!(said, Err(no) if no.why == "not_found"));
                    desk.complain(said);
                });
            }
            Act::Message => {
                let known = self.known();
                let mut messages = known.devices.into_iter().filter_map(|d| d.message);
                if let Some(message) = messages.find(|m| m.version == of) {
                    self.open = Open::Message(message);
                }
            }
            Act::Answer => self.answer(of),
            Act::Name => match &mut self.open {
                Open::Message(message) => message.typed = of.into(),
                Open::Settings => self.set("settings", json!({ "name": of })),
                _ => self.set("device", json!({ "id": id, "label": of })),
            },
            Act::Colour => {
                let chosen = TONES.iter().find(|t| COLOURS.get(index) == Some(&t.1));
                if let Some((colour, _)) = chosen {
                    let (what, args) = match self.open {
                        Open::Settings => ("settings", json!({ "colour": colour })),
                        _ => ("device", json!({ "id": id, "colour": colour })),
                    };
                    self.set(what, args);
                }
            }
            Act::Place => self.put(&id, PLACES.get(index).copied().unwrap_or(Place::Nowhere)),
            Act::ForgetNow => {
                self.forget_now(id);
                let at = self.forgot;
                later(TAKE_BACK, move |desk| {
                    if desk.forgot == at {
                        desk.forget();
                    }
                });
            }
            Act::Undo => match self.undo.take() {
                Some(Undo::Moved(..)) => self.set("kvm", json!({ "places": self.map })),
                Some(Undo::Forgot(device)) => {
                    self.hidden.retain(|id| *id != device.id);
                    if self.rights["features"][0].is_string() {
                        self.set("allow", self.rights.clone());
                    }
                }
                None => {}
            },
            Act::Resume => match of {
                "start" => {
                    self.starts();
                    let _ = self.start.send(());
                }
                "restart" => {
                    self.starts();
                    // If it hangs, nothing starts either.
                    self.press(vec![("shutdown", json!({}))], |desk, said| {
                        desk.has_ended(&said);
                    });
                    let _ = self.start.send(());
                }
                _ => self.set("pause", json!({ "on": false })),
            },
            Act::Pause => self.set("pause", json!({ "on": true })),
            Act::Quit => {
                self.away = Some(Away::Ending);
                // First, in the same row: without the daemon nothing is forgotten any more.
                let mut steps = vec![("shutdown", json!({}))];
                if let Some(Undo::Forgot(device)) = self.undo.take() {
                    steps.insert(0, ("unpair", json!({ "id": device.id })));
                }
                self.press(steps, |desk, said| {
                    desk.hidden.clear();
                    if desk.has_ended(&said) {
                        quit();
                    }
                });
            }
            Act::Theme => {
                let look = answers::LOOKS.get(index);
                self.set("settings", json!({ "look": look }));
            }
            Act::AtLogin => {
                let on = self.known().at_login != Some(true);
                self.start_at_login(on, false);
            }
            Act::CopyLine => self.copy_line(),
            Act::Icon => {
                let on = self.known().icon != Some(true);
                self.set("settings", json!({ "icon": on }));
            }
            Act::Arrivals => {
                let on = self.known().arrivals != Some(true);
                self.set("settings", json!({ "arrivals": on }));
            }
        }
    }

    /// It can be taken back for a time.
    fn forget_now(&mut self, id: String) {
        self.forget();
        let Some(device) = self.known().device(&id).cloned() else {
            return;
        };
        // It can do nothing from now on, whatever becomes of this window.
        let rights = answers::allowed(entry(&self.all, &id));
        self.rights = json!({ "id": id, "features": rights });
        if !rights.is_empty() {
            self.set("deny", self.rights.clone());
        }
        let at = Instant::now();
        (self.undo, self.forgot) = (Some(Undo::Forgot(Box::new(device))), at);
        self.hidden.push(id);
        self.open = Open::Map;
    }

    /// `of`: a word, and `on`, `off` or `again`.
    fn switch(&mut self, id: String, of: &str) {
        let Some((word, wanted)) = of.split_once(' ') else {
            return;
        };
        let is_it = |b: &Busy| b.id == id && b.word == word && b.until.is_none();
        if self.busy.iter().any(is_it) {
            return;
        }
        let device = entry(&self.all, &id);
        // After another switch the link may be away just now; then it is as it was before that.
        let before = self.busy.iter().find(|b| b.id == id && b.they.is_array());
        let they = match &device["theyAllow"] {
            Value::Null => before.map_or(Value::Null, |b| b.they.clone()),
            they => they.clone(),
        };
        let deny = ("deny", json!({ "id": id, "features": [word] }));
        let ids = answers::to_allow(device, &they, word, wanted == "again");
        let allow = ("allow", json!({ "id": id, "features": ids }));
        let steps = match (wanted, answers::is_on(device, word)) {
            ("again", true) => vec![deny, allow],
            ("off", true) => vec![deny],
            ("on", false) => vec![allow],
            _ => return,
        };
        let word = word.to_owned();
        let of = (id.clone(), word.clone());
        self.busy.push(Busy {
            off: wanted == "off",
            id,
            word,
            they,
            until: None,
        });
        self.press(steps, move |desk, said| {
            desk.complain(said);
            let is_it = |b: &&mut Busy| b.until.is_none() && (&b.id, &b.word) == (&of.0, &of.1);
            for busy in desk.busy.iter_mut().filter(is_it) {
                busy.until = Some(Instant::now() + LINK_AGAIN);
            }
            later(LINK_AGAIN, |desk| {
                let now = Instant::now();
                desk.busy.retain(|b| b.until.is_none_or(|end| end > now));
            });
        });
    }

    /// Two computers change places if somebody stands there already.
    fn put(&mut self, id: &str, place: Place) {
        let was = self.known().devices;
        let Some(device) = was.iter().find(|d| d.id == id) else {
            return;
        };
        if device.place == place {
            return;
        }
        let there = |d: &&Device| d.place == place && place != Place::Nowhere;
        let there = was.iter().find(there);
        let what = match there {
            Some(there) => w::swapped(&device.name, &there.name),
            None => {
                let at = PLACES.iter().position(|p| *p == place).unwrap_or(4);
                w::stands_now(&device.name, w::PLACES[at])
            }
        };
        let map = self.all["kvm"]["neighbours"].clone();
        let wanted = moved(&self.all, id, place);
        // The next move starts from here, also before the daemon has answered.
        self.all["kvm"]["neighbours"] = wanted["places"].clone();
        let steps = vec![("kvm", wanted)];
        self.press(steps, |desk, said| {
            let worked = said.iter().all(Result::is_ok);
            desk.complain(said);
            if worked {
                desk.forget();
                (desk.undo, desk.map) = (Some(Undo::Moved(what, was)), map);
                desk.moved = Instant::now();
                let at = desk.moved;
                later(TAKE_BACK, move |desk| {
                    if desk.moved == at {
                        desk.undo.take_if(|undo| matches!(undo, Undo::Moved(..)));
                    }
                });
            }
        });
    }

    /// What came of `shutdown`, the last command. `false`: it hangs.
    fn has_ended(&mut self, said: &[Result<Value, No>]) -> bool {
        let hangs = matches!(said.last(), Some(Err(no)) if no.why == "silent");
        if hangs {
            // The listener hangs with it otherwise, and never looks again.
            daemon::leave();
            self.lose(Away::Silent);
        }
        !hangs
    }

    /// What was forgotten can no longer be taken back.
    fn forget(&mut self) {
        let Some(Undo::Forgot(device)) = self.undo.take_if(|u| matches!(u, Undo::Forgot(_))) else {
            return;
        };
        self.sent.retain(|sent| sent.to != device.id);
        let steps = vec![("unpair", json!({ "id": device.id }))];
        self.press(steps, move |desk, said| {
            desk.hidden.retain(|id| *id != device.id);
            desk.complain(said);
        });
    }
}

/// What needs no daemon and no display. Nothing here may press: that would call the real one.
#[cfg(test)]
type Then<T> = Box<dyn FnOnce(&mut Desk, T) + Send>;

#[cfg(test)]
mod tests {
    use super::*;

    pub fn desk(open: Step, device: Value) -> Desk {
        let mut desk = Desk::new(slint::Weak::default(), channel().0);
        desk.away = None;
        desk.open = Open::Pair(open);
        desk.all["devices"] = json!({ "devices": [device] });
        desk
    }
    pub fn asks(code: &str) -> Value {
        json!({ "id": "b", "name": "laptop", "type": "laptop", "paired": false, "connected": true,
            "pair_state": "requested_by_peer", "verification": code, "expiresIn": 15 })
    }

    impl Desk {
        /// The daemon says something new.
        pub fn hears(&mut self, command: &'static str, answer: Value) {
            self.take(Answers(Instant::now(), vec![(command, answer)]));
        }
        /// The first device that the daemon knows.
        pub fn first(&mut self) -> &mut Value {
            &mut self.all["devices"]["devices"][0]
        }
        pub fn add(&mut self, device: Value) {
            let devices = self.all["devices"]["devices"].as_array_mut();
            devices.expect("a list").push(device);
        }
    }

    /// Asks the desk that is drawn.
    pub fn ask<T>(what: impl FnOnce(&Desk) -> T) -> T {
        DESK.with_borrow(|desk| what(desk.as_ref().expect("a desk")))
    }

    /// The page of a paired device that may do everything.
    pub fn beside() -> Desk {
        beside_with(json!({ "clipboard": "on", "files-send": "on" }))
    }

    /// The same one with other rights.
    pub fn beside_with(features: Value) -> Desk {
        let mut device = asks("");
        (device["paired"], device["pair_state"]) = (json!(true), json!("paired"));
        device["features"] = features;
        let mut desk = desk(Step::Open, device);
        desk.open = Open::Device("b".into());
        desk
    }

    /// The same one, and files can be sent to it.
    pub fn beside_with_files() -> Desk {
        let mut desk = beside();
        desk.open = Open::Map;
        desk.all["files"] = json!({ "transfers": [] });
        desk.first()["offers"] = json!(["files"]);
        desk
    }

    /// What ended early stands there for longer than a moment.
    pub fn looked_at(desk: &mut Desk) {
        desk.follow();
        let times = desk.sent.iter_mut();
        let times = times.flat_map(|sent| [&mut sent.ended, &mut sent.shown]);
        times.flatten().for_each(|at| *at -= SEEN);
    }

    /// The daemon answers the oldest press.
    pub fn answer(desk: &mut Desk, said: Result<Value, No>) {
        let then = desk.waits.remove(0);
        desk.answered(vec![said], None, then);
    }

    /// With the clock of the tests, and where `later` looks for it.
    pub fn on_the_clock(desk: Desk) {
        i_slint_backend_testing::init_no_event_loop();
        DESK.set(Some(desk));
    }
    pub fn after(seconds: u64) {
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(seconds));
    }

    #[test]
    fn what_the_app_opens_when_the_service_is_there() {
        for (is_known, is_paired, opens) in [
            (false, false, Open::Pair(Step::Open)),
            (false, true, Open::Map),
            (true, true, Open::Map),
        ] {
            let devices = json!({ "devices": [{ "id": "b", "name": "b", "paired": is_paired }] });
            let mut desk = Desk::new(slint::Weak::default(), channel().0);
            desk.open = Open::Pair(Step::First);
            if is_known {
                desk.all["devices"] = devices.clone();
            }
            // The numbers of its files begin again.
            desk.all["files"] = json!({ "transfers": [] });
            assert!(desk.opens);
            desk.is_there(Answers(Instant::now(), vec![("devices", devices)]));
            assert!(desk.open == opens, "{is_known} {is_paired}");
            assert!(!desk.opens && desk.away.is_none() && desk.all["files"].is_null());
        }
    }

    #[test]
    fn every_press_sends_its_command() {
        let device = Open::Device("b".into());
        let edit = Open::Edit("b".into());
        let on = |on: bool| json!({ "on": on });
        for (page, act, of, command, args) in [
            (&Open::Map, Act::Pause, "", "pause", on(true)),
            (&Open::Map, Act::Resume, "", "pause", on(false)),
            (&Open::Map, Act::Resume, "restart", "shutdown", json!({})),
            (&Open::Settings, Act::Quit, "", "shutdown", json!({})),
            (&device, Act::Stop, "7", "files", json!({ "cancel": 7 })),
            (
                &edit,
                Act::Name,
                "Studio",
                "device",
                json!({ "id": "b", "label": "Studio" }),
            ),
            (
                &edit,
                Act::Colour,
                "2",
                "device",
                json!({ "id": "b", "colour": "sky" }),
            ),
            (
                &Open::Settings,
                Act::Colour,
                "5",
                "settings",
                json!({ "colour": "slate" }),
            ),
            (
                &Open::Settings,
                Act::Name,
                "Desk",
                "settings",
                json!({ "name": "Desk" }),
            ),
            (
                &Open::Settings,
                Act::Theme,
                "2",
                "settings",
                json!({ "look": "dark" }),
            ),
            (
                &Open::Settings,
                Act::AtLogin,
                "",
                "settings",
                json!({ "startAtLogin": true }),
            ),
            (
                &Open::Settings,
                Act::Icon,
                "",
                "settings",
                json!({ "icon": false }),
            ),
            (
                &Open::Settings,
                Act::Arrivals,
                "",
                "settings",
                json!({ "arrivals": false }),
            ),
            (
                &Open::Settings,
                Act::Folder,
                "",
                "files",
                json!({ "folder": "/a b" }),
            ),
        ] {
            let (start, wanted) = channel();
            let mut desk = beside();
            (desk.start, desk.open) = (start, page.clone());
            desk.all["settings"] = json!({ "startAtLogin": false, "icon": true, "arrivals": true });
            desk.all["files"] = json!({ "transfers": [
                { "id": 7, "direction": "out", "state": "running", "kind": "file" }
            ] });
            desk.act(act, of);
            for (_, then) in std::mem::take(&mut desk.chooses) {
                then(&mut desk, vec![("/a b".into(), Some(0))]);
            }
            assert_eq!(desk.tried, [(command, args)], "{act:?}");
            assert_eq!(wanted.try_recv().is_ok(), of == "restart");
        }
    }

    #[test]
    fn a_refused_switch_says_so() {
        let mut desk = beside();
        desk.act(Act::Choice, "clipboard off");
        answer(&mut desk, no("locked"));
        let says = answers::explain("locked", "").title;
        assert!(desk.bar.is_some_and(|bar| bar.text.starts_with(&*says)));
    }

    #[test]
    fn a_text_is_shown_only_where_it_was_asked_for_and_not_for_long() {
        let text = |of: &str| Ok(json!({ "text": "a", "last": { "device": of } }));
        let mut late = beside();
        late.act(Act::Copied, "");
        late.hide();
        answer(&mut late, text("b"));
        assert!(late.copied.is_none() && late.bar.is_none());

        let mut another = beside();
        another.act(Act::Copied, "");
        answer(&mut another, text("c"));
        assert!(another.copied.is_none());
        assert!(another.bar.is_some_and(|bar| bar.text == w::NOT_COPIED));

        on_the_clock(beside());
        with(|desk| {
            desk.act(Act::Copied, "");
            answer(desk, text("b"));
        });
        let is_shown = || ask(|desk| desk.copied.is_some());
        after(19);
        assert!(is_shown());
        after(2);
        assert!(!is_shown());
    }

    #[test]
    fn an_old_undo_does_not_end_a_new_one() {
        on_the_clock(beside());
        let forget = || {
            with(|desk| {
                desk.open = Open::Forget("b".into());
                desk.act(Act::ForgetNow, "");
            });
        };
        let is_gone = || ask(|desk| desk.tried.iter().any(|step| step.0 == "unpair"));
        forget();
        after(3);
        with(|desk| desk.act(Act::Undo, ""));
        forget();
        after(4);
        assert!(!is_gone());
        after(3);
        assert!(is_gone());
    }

    /// At rest nothing may wake up, so this is the only page that draws by itself.
    #[test]
    fn only_a_page_with_a_time_goes_on() {
        let mut known = beside_with(json!({})).known();
        let page = Open::Device("b".into());
        assert!(!tells_time(&known, &page));
        known.devices[0].received.push(Default::default());
        assert!(tells_time(&known, &page));
        assert!(!tells_time(&known, &Open::Map));
    }

    #[test]
    fn a_device_does_not_go_without_a_word() {
        let mut device = asks("");
        device["paired"] = json!(true);
        for (hidden, says) in [(vec![], true), (vec!["b".to_owned()], false)] {
            let mut desk = desk(Step::Open, device.clone());
            (desk.open, desk.hidden) = (Open::Map, hidden);
            desk.hears("devices", json!({ "devices": [] }));
            assert_eq!(desk.bar.is_some(), says);
            // The pair may have ended here, outside the app.
            assert!(!desk.bar.is_some_and(|bar| bar.text.contains("removed")));
        }
        // A note says it until somebody has read it, also with its page open.
        for open in [Open::Map, Open::Edit("b".into())] {
            let mut desk = desk(Step::Open, device.clone());
            desk.open = open;
            let note = json!({ "id": "b", "name": "laptop", "lastLook": 5, "lastLookFor": null });
            desk.hears("devices", json!({ "devices": [], "gone": [note] }));
            assert!(desk.bar.is_none() && desk.open == Open::Map);
            let note = desk.known().gone.expect("a note");
            assert!(note.text.contains("removed this computer"));
            desk.act(Act::Sight, "read 5 b");
            let args = json!({ "do": "read", "id": "b", "number": 5 });
            assert_eq!(desk.tried.last(), Some(&("screen", args)));
        }
    }

    #[test]
    fn who_is_forgotten_can_do_nothing_from_then_on() {
        let mut desk = beside_with(json!({ "clipboard": "on", "clipboard-images": "off",
            "kvm-send": "paused", "files-send": "locked" }));
        desk.open = Open::Forget("b".into());
        desk.forget_now("b".into());
        let rights = json!({ "id": "b", "features": ["clipboard", "kvm-send"] });
        assert_eq!(desk.tried, [("deny", rights.clone())]);
        assert!(desk.open == Open::Map && desk.known().devices.is_empty());
        desk.act(Act::Undo, "");
        assert_eq!(desk.tried[1..], [("allow", rights)]);
        assert_eq!(desk.known().devices.len(), 1);
    }

    #[test]
    fn a_switch_does_what_it_showed() {
        let mut device = asks("");
        device["features"] = json!({ "clipboard": "on" });
        for (of, sent) in [
            ("clipboard on", &[][..]),
            ("clipboard off", &["deny"]),
            ("clipboard again", &["deny", "allow"]),
            ("control on", &["allow"]),
            ("control off", &[]),
            ("control again", &[]),
        ] {
            let mut desk = desk(Step::Open, device.clone());
            desk.open = Open::Device("b".into());
            desk.act(Act::Choice, of);
            let commands: Vec<_> = desk.tried.iter().map(|step| step.0).collect();
            assert_eq!(commands, sent, "{of}");
            assert_eq!(desk.busy.is_empty(), sent.is_empty());
        }
    }

    /// After "On" with one way nothing goes the other way.
    #[test]
    fn a_switch_keeps_its_way() {
        for (state, of, sent) in [
            ("on", "files off", json!([["deny", ["files"]]])),
            ("off", "files on", json!([["allow", ["files-send"]]])),
            (
                "on",
                "files again",
                json!([["deny", ["files"]], ["allow", ["files-send"]]]),
            ),
        ] {
            let mut device = asks("");
            device["features"] = json!({ "files-send": state, "files-receive": "off" });
            device["theyAllow"] = json!(["files-send"]);
            let mut desk = desk(Step::Open, device);
            desk.open = Open::Device("b".into());
            desk.act(Act::Choice, of);
            let tried = desk
                .tried
                .iter()
                .map(|(what, args)| json!([what, args["features"]]));
            assert_eq!(json!(tried.collect::<Vec<_>>()), sent, "{of}");
        }
    }

    /// The page of this computer says what one device has, and that need not be the first.
    #[test]
    fn try_again_goes_to_the_device_that_has_the_problem() {
        let mut desk = beside_with(json!({ "clipboard": "on" }));
        let mut other = desk.first().clone();
        (other["id"], other["name"]) = (json!("c"), json!("studio"));
        (other["connected"], other["offers"]) = (json!(true), json!(["be-controlled"]));
        other["features"] = json!({ "kvm-receive": "on" });
        desk.all["devices"]["devices"] = json!([desk.first().clone(), other]);
        desk.all["kvm"] = json!({ "why": "not_possible", "reason": "" });
        desk.open = Open::Settings;
        let press = view(&desk.known(), &desk.open).right.said.problem.press;
        assert_eq!(press.of, "be-controlled again");
        desk.act(press.act, &press.of);
        let ids: Vec<_> = desk
            .tried
            .iter()
            .map(|(what, args)| (*what, &args["id"]))
            .collect();
        assert_eq!(ids, [("deny", &json!("c")), ("allow", &json!("c"))]);
    }

    #[test]
    fn it_asks_macos_again_until_the_permission_is_there() {
        on_the_clock(beside());
        let hear = |kvm: Value| {
            with(move |desk| desk.hears("kvm", kvm));
        };
        let looked = || ask(|desk| desk.looked.get());
        after(5);
        assert_eq!(looked(), 0);
        let missing = json!({ "why": "no_permission", "reason": "" });
        // Two answers at once do not make it ask twice.
        hear(missing.clone());
        hear(missing.clone());
        after(3);
        assert_eq!(looked(), 1);
        hear(missing);
        after(3);
        assert_eq!(looked(), 2);
        hear(json!({}));
        after(9);
        assert_eq!(looked(), 2);
    }

    #[test]
    fn what_it_says_goes_by_itself() {
        on_the_clock(beside());
        let is_there = || ask(|desk| desk.bar.is_some());
        with(|desk| desk.say(w::DONE_BUT.into()));
        after(9);
        assert!(is_there());
        // The clock of the first one does not end the second.
        with(|desk| desk.explain("disk_full", ""));
        after(20);
        assert!(is_there());
        after(11);
        assert!(!is_there());
    }

    /// What is turned on is refused then. What is turned off is off, and on again after a restart.
    #[test]
    fn what_was_not_saved_says_whether_it_was_done() {
        let done = || json!({ "warning": "on again", "warningWhy": "not_saved" });
        for (said, text) in [
            (vec![no("not_saved")], "So it was not done."),
            (vec![Ok(done())], "After a restart it is as before."),
            // "Ask again" turns it off first. That it is on again was not done.
            (vec![Ok(json!({})), no("not_saved")], "So it was not done."),
        ] {
            let mut desk = Desk::new(slint::Weak::default(), channel().0);
            desk.complain(said);
            let bar = desk.bar.expect("it is said").text;
            let whole = format!("This could not be saved. {text} Is the disk full?");
            assert_eq!(bar, whole);
        }
    }

    #[test]
    fn a_warning_stays_until_it_is_read() {
        on_the_clock(beside());
        let says = || ask(|desk| desk.known().bar);
        with(|desk| desk.explain(w::NOT_KEPT, ""));
        let warning = says().expect("a warning").text;
        with(|desk| desk.lose(Away::Stopped));
        assert_eq!(says().expect("another line").text, w::NOT_RUNNING);
        with(|desk| {
            desk.act(Act::Resume, "start");
            assert_eq!(desk.known().bar.expect("a line").text, w::STARTING);
            desk.say(w::DONE_BUT.into());
            desk.away = None;
            desk.unsay();
        });
        after(60);
        assert_eq!(says().expect("still there").text, warning);
        // Nobody has read it by that.
        with(|desk| desk.act(Act::Minimize, ""));
        with(|desk| desk.act(Act::Maximize, ""));
        assert_eq!(says().expect("still there").text, warning);
        with(|desk| desk.act(Act::None, ""));
        assert!(says().is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_double_click_does_something_else_and_the_button_does_not() {
        let mut desk = Desk::new(slint::Weak::default(), channel().0);
        assert_eq!(desk.meant(Act::Maximize, "line"), Act::Maximize);
        desk.twice = Act::Minimize;
        assert_eq!(desk.meant(Act::Maximize, "line"), Act::Minimize);
        assert_eq!(desk.meant(Act::Maximize, ""), Act::Maximize);
        assert_eq!(desk.meant(Act::Close, ""), Act::Close);
    }

    #[test]
    fn a_press_that_starts_it_is_seen() {
        let says = |desk: &Desk| desk.known().bar.map(|bar| bar.text.to_string());
        let mut desk = Desk::new(slint::Weak::default(), channel().0);
        desk.lose(Away::Starting);
        assert_eq!(says(&desk), None, "the window has just been opened");
        assert!(!desk.known().away, "nothing goes away for a moment");
        desk.slow();
        assert_eq!(says(&desk).as_deref(), Some(w::STARTING));
        let not_started = Away::NotStarted("no such file (os error 2)".into());
        for away in [Away::Stopped, Away::Silent, not_started] {
            desk.lose(away.clone());
            assert!(desk.known().away);
            assert!(says(&desk).is_some_and(|says| !says.contains("os error")));
            let was = says(&desk);
            desk.act(Act::Resume, "start");
            assert_eq!(says(&desk).as_deref(), Some(w::STARTING));
            desk.lose(away);
            assert_eq!(says(&desk), was);
        }
        // The old one ends, and another one starts.
        desk.act(Act::Resume, "restart");
        assert_eq!(says(&desk).as_deref(), Some(w::STARTING));
        desk.lose(Away::Stopped);
        desk.lose(Away::Starting);
        assert_eq!(says(&desk).as_deref(), Some(w::STARTING));
        desk.act(Act::Settings, "");
        assert_eq!(says(&desk).as_deref(), Some(w::STARTING), "it still does");
        answer(&mut desk, no("silent"));
        assert!(desk.away == Some(Away::Silent));
    }

    #[test]
    fn quitting_forgets_first_and_says_if_it_hangs() {
        let mut desk = beside();
        desk.act(Act::ForgetNow, "b");
        desk.tried.clear();
        desk.waits.clear();
        desk.act(Act::Settings, "");
        desk.act(Act::Quit, "");
        let steps = [("unpair", json!({ "id": "b" })), ("shutdown", json!({}))];
        assert_eq!(desk.tried, steps);
        let bar = |desk: &Desk| desk.known().bar.expect("a bar");
        assert_eq!(
            (&*bar(&desk).text, &*bar(&desk).press.text),
            (w::ENDING, "")
        );
        let then = desk.waits.remove(0);
        desk.answered(vec![no("silent"), no("silent")], None, then);
        assert!(bar(&desk).text.starts_with(w::SILENT) && bar(&desk).press.of == "start");
        assert!(
            desk.hidden.is_empty(),
            "nobody knows whether it is forgotten"
        );
    }

    #[test]
    fn a_text_is_hidden_again() {
        let mut desk = beside_with(json!({ "clipboard": "on" }));
        let device = desk.first().clone();
        let last = |at: u64| json!({ "last": { "kind": "text", "device": "b", "at": at } });
        desk.all["clipboard"] = last(1);
        let line = |desk: &Desk| seen(desk).copied.remove(0);
        for by in ["the button", "another page", "another text"] {
            desk.copied = Some(("secret".into(), Instant::now()));
            assert_eq!(line(&desk).text, "secret");
            match by {
                "the button" => desk.act(Act::Copied, &line(&desk).press.of),
                "another page" => desk.entered(&Open::Map),
                _ => desk.hears("clipboard", last(2)),
            }
            assert_ne!(line(&desk).text, "secret");
        }
        desk.act(Act::Copied, &line(&desk).press.of);
        assert_eq!(desk.tried, [("clipboard", json!({ "show": true }))]);

        // Paused from elsewhere, turned off for this device, or no daemon: gone, and no "Show".
        let nothing = |desk: &Desk| {
            let shown = seen(desk).copied;
            shown.is_empty() && desk.copied.is_none()
        };
        let mut off = device.clone();
        off["features"] = json!({});
        for answer in [
            json!({ "devices": [device], "paused": true }),
            json!({ "devices": [off] }),
        ] {
            let was = desk.copied.replace(("secret".into(), Instant::now()));
            assert!(was.is_none());
            let before = desk.hidden_texts;
            desk.hears("devices", answer);
            assert!(nothing(&desk) && desk.hidden_texts > before);
            desk.hears("devices", json!({ "devices": [device] }));
        }
        desk.away = Some(Away::Stopped);
        assert!(nothing(&desk));
    }

    /// `known` and `shown` are what `with` draws from, and it calls `see` before that.
    #[test]
    fn a_picture_is_here_only_while_its_page_is_open() {
        let mut desk = beside_with(json!({ "clipboard": "on" }));
        let last = |n: u64| json!({ "kind": "image", "device": "b", "at": 1, "width": 9, "height": 9, "number": n });
        let small = || {
            let mut small = slint::SharedPixelBuffer::<slint::Rgb8Pixel>::new(3, 2);
            small.make_mut_slice().fill([1, 2, 3].into());
            Ok(Some(small))
        };
        let width = |desk: &Desk| seen(desk).picture.size().width;
        // How often it asks from here on.
        let asks = |desk: &mut Desk| {
            let before = desk.looked.get();
            desk.see();
            desk.see();
            desk.looked.get() - before
        };
        desk.all["clipboard"]["last"] = last(1);
        for open in [
            Open::Map,
            Open::Settings,
            Open::Edit("b".into()),
            Open::Device("c".into()),
        ] {
            desk.open = open;
            assert_eq!(asks(&mut desk), 0, "nobody sees it");
        }
        desk.open = Open::Device("b".into());
        assert_eq!((asks(&mut desk), width(&desk)), (1, 0), "only once");
        assert_eq!(seen(&desk).copied[0].name, w::PICTURE);
        desk.saw(last(1), (0, 0), small());
        assert_eq!((asks(&mut desk), width(&desk)), (0, 3));
        // Made for less room than there is now: it stays until the next one is here.
        desk.saw(last(1), (9, 9), small());
        assert_eq!((asks(&mut desk), width(&desk)), (1, 3));
        desk.saw(last(1), (0, 0), small());

        // The next ones have the same size and came in the same second. What comes too late is an old one.
        desk.all["clipboard"]["last"] = last(2);
        assert_eq!((asks(&mut desk), width(&desk)), (1, 0));
        desk.all["clipboard"]["last"] = last(3);
        assert_eq!(asks(&mut desk), 0, "one at a time");
        desk.saw(last(2), (0, 0), small());
        assert_eq!((asks(&mut desk), width(&desk)), (1, 0));
        desk.saw(last(3), (0, 0), Err(daemon::Silent));
        assert_eq!((asks(&mut desk), width(&desk)), (1, 0), "it may come now");
        desk.saw(last(3), (0, 0), Ok(None));
        assert_eq!((asks(&mut desk), width(&desk)), (0, 0), "it is broken");
        desk.all["clipboard"]["last"] = last(2);
        assert_eq!(asks(&mut desk), 1);
        desk.saw(last(2), (0, 0), small());

        // Its page closes, something else is copied, or the daemon ends.
        let was = desk.all.clone();
        for gone in ["page", "text", "secret", "mine", "daemon"] {
            match gone {
                "page" => desk.open = Open::Map,
                "text" => desk.all["clipboard"]["last"]["kind"] = json!("text"),
                "secret" => desk.all["clipboard"]["last"]["kind"] = json!("hidden"),
                "mine" => desk.all["clipboard"]["last"]["device"] = Value::Null,
                _ => desk.away = Some(Away::Stopped),
            }
            assert_eq!(asks(&mut desk), 0, "{gone}");
            assert!(desk.picture.is_none(), "{gone}");
            desk.saw(last(2), (0, 0), small());
            assert!(desk.picture.is_none(), "it comes too late: {gone}");
            (desk.all, desk.open, desk.away) = (was.clone(), Open::Device("b".into()), None);
            assert_eq!(asks(&mut desk), 1, "it is there again: {gone}");
            desk.saw(last(2), (0, 0), small());
        }

        i_slint_backend_testing::init_no_event_loop();
        let app = App::new().expect("a window");
        desk.app = app.as_weak();
        assert_eq!((desk.copied_picture().is_some(), width(&desk)), (true, 3));
        app.window().set_minimized(true);
        assert_eq!((asks(&mut desk), width(&desk)), (0, 0));
        assert!(desk.picture.is_none());
    }

    #[test]
    fn a_covered_app_draws_no_step() {
        i_slint_backend_testing::init_no_event_loop();
        let app = App::new().expect("a window");
        let part = |part| {
            loads::go(&app, Some(part), true);
            app.global::<deskweave_ui::Now>().get_part()
        };
        assert_eq!(part(0.5), 0.5);
        heard(&app.as_weak(), &WindowEvent::Occluded(true));
        assert_eq!(part(0.25), 0.5);
        heard(&app.as_weak(), &WindowEvent::Occluded(false));
        assert_eq!(part(0.25), 0.25);
    }

    #[test]
    fn a_picture_has_room_in_pixels_of_the_screen() {
        assert_eq!(fit(294.0, 1.0), (294, 165));
        assert_eq!(fit(294.0, 2.0), (588, 330));
        assert_eq!(fit(-86.0, 1.0).0, 0);
    }

    /// Else "just now" would stand there for ever.
    #[test]
    fn what_was_copied_has_a_time() {
        let mut desk = beside_with(json!({ "clipboard": "on" }));
        let open = Open::Device("b".into());
        assert!(!tells_time(&desk.known(), &open));
        desk.all["clipboard"]["last"] = json!({ "kind": "image", "device": "b", "at": 1 });
        assert!(tells_time(&desk.known(), &open));
    }

    pub fn seen(desk: &Desk) -> deskweave_ui::state::Part {
        view(&desk.known(), &desk.open).right
    }
    pub fn says(desk: &Desk) -> &str {
        desk.bar.as_ref().map_or("", |bar| &bar.text)
    }
    pub fn no(why: &str) -> Result<Value, No> {
        Err(No {
            why: why.into(),
            text: String::new(),
        })
    }

    #[test]
    fn a_second_move_starts_from_the_first_one() {
        let computer = |id: &str| json!({ "id": id, "name": id, "type": "laptop", "paired": true, "connected": true });
        let mut desk = desk(Step::Open, computer("b"));
        desk.add(computer("c"));
        desk.open = Open::Map;
        desk.put("b", Place::Left);
        // What the daemon still said before it heard of that.
        desk.hears("kvm", json!({ "neighbours": {} }));
        desk.put("c", Place::Right);
        let places = json!({ "places": { "left": "b", "right": "c" } });
        assert_eq!(desk.tried[1], ("kvm", places));
    }

    #[test]
    fn a_move_changes_only_who_moves() {
        let all =
            json!({ "kvm": { "neighbours": { "left": "a", "top": "b", "bottom": "unpaired" } } });
        for (id, place, map) in [
            (
                "a",
                Place::Right,
                json!({ "right": "a", "top": "b", "bottom": "unpaired" }),
            ),
            (
                "a",
                Place::Above,
                json!({ "top": "a", "left": "b", "bottom": "unpaired" }),
            ),
            (
                "a",
                Place::Left,
                json!({ "left": "a", "top": "b", "bottom": "unpaired" }),
            ),
            (
                "a",
                Place::Nowhere,
                json!({ "top": "b", "bottom": "unpaired" }),
            ),
            (
                "c",
                Place::Left,
                json!({ "left": "c", "top": "b", "bottom": "unpaired" }),
            ),
        ] {
            assert_eq!(moved(&all, id, place), json!({ "places": map }));
        }
        let first = moved(&json!({}), "a", Place::Right);
        assert_eq!(first, json!({ "places": { "right": "a" } }));
    }
}
