// SPDX-License-Identifier: GPL-3.0-only
//! Start, one window, and what each press does. The daemon has the state; here is only what it does
//! not have: what is open, what is working, and what can be taken back.
// Windows opens a black console for every other kind of program.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![cfg_attr(not(test), warn(clippy::too_many_lines))]
mod answers;
#[cfg(all(test, any(target_os = "linux", windows)))]
mod by_hand;
mod chooser;
mod daemon;
mod drag;
#[cfg(all(test, unix))]
#[path = "../../deskweave/tests/common/put_program.rs"]
mod put_program;
#[cfg(all(test, target_os = "linux"))]
mod real;
#[cfg(all(test, windows))]
mod windows_real;
#[cfg(windows)]
mod windows_shell;

use answers::{EDGES, TONES, entries, entry};
use daemon::{Answers, Away, News, No, Steps};
use deskweave_ui::{App, Do, Drag, Look, ask_who_is_under, end_typing, show};
use deskweave_ui::{state::*, window, words as w};
use serde_json::{Value, json};
use slint::ComponentHandle;
use slint::winit_030::winit::{event::WindowEvent, window::UserAttentionType};
use slint::winit_030::{EventResult, WinitWindowAccessor};
use std::cell::RefCell;
use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, UNIX_EPOCH};

/// How long the daemon waits for a yes.
const ANSWER_TIME: f32 = 30.0;
/// Nobody compares a code faster. A yes before that was meant for what stood there before: another
/// code, or "Connect" in a double click.
const READ: Duration = Duration::from_secs(1);
/// The same for a page that may have turned by itself, just under the finger.
const SEEN: Duration = Duration::from_millis(500);
/// How long "Forget" can be taken back.
const TAKE_BACK: Duration = Duration::from_secs(6);
/// How long it looks for another computer than the one that it shows. All that are there answer in
/// this time.
const LOOKS: Duration = Duration::from_secs(4);
/// How often it asks whether the system allows it by now, while the window says that it does not.
const ASK_AGAIN: Duration = Duration::from_secs(2);
/// How long the text of another device is shown.
const READABLE: Duration = Duration::from_secs(20);
/// How high the picture is that another device has copied, at most. A usual screenshot is as wide as its row then.
const PICTURE_HEIGHT: f32 = 165.0;
/// After a change a link starts again, which takes one to two seconds.
const LINK_AGAIN: Duration = Duration::from_secs(3);

/// How often we look where a drag is, and how many looks after the hand has let go it is over.
const LOOK: Duration = Duration::from_millis(20);
const MAX_LOOKS: u32 = 50;
/// How long a word stands there, and one about something that went wrong.
const SAID: Duration = Duration::from_secs(10);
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
    covered: bool,
    /// Whose files did not arrive, and when that was said last.
    failed: HashMap<String, Instant>,
    /// Who the last files came from, the path of one, and when. Gone after a moment.
    came: Option<(String, String, Instant)>,
    /// We asked the other computer, not it us.
    asked: bool,
    /// The code that the user said yes to.
    yes: String,
    /// Since when this page, or this code, is shown. A clock that rings for an earlier one does nothing.
    turned: Instant,
    /// When a request to connect ends.
    ends: Option<Instant>,
    /// Found, but not the one that was looked for.
    skip: Vec<String>,
    /// It was found, but the user looks for another one.
    other_than: Option<String>,
    /// It asks soon whether macOS allows it by now.
    asks_again: bool,
    /// The transfer that runs, when we first saw it, and how much of it was there then.
    speed: Option<(u64, Instant, f64)>,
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
    /// What a press would have sent, where there is no window.
    #[cfg(test)]
    tried: Steps,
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

struct Sent {
    /// Of the transfer. `None`: it ended early, and `files` are those that did not arrive.
    number: Option<Value>,
    to: String,
    files: Vec<Chosen>,
    /// The user stopped it.
    stopped: bool,
}

impl Sent {
    /// What did not arrive, when the transfer has ended early.
    fn rest(mut self, transfer: &Value) -> Option<Self> {
        let there = transfer["filesDone"].as_u64().unwrap_or(0) as usize;
        self.files.drain(..there.min(self.files.len()));
        self.number = None;
        (!self.files.is_empty()).then_some(self)
    }
}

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
    let backend = slint::BackendSelector::new().with_winit_event_loop_builder(events);
    backend.select()
}

/// Each frame is a new picture of the whole window, and macOS keeps the memory of the old ones for the
/// next. That is a third of all memory of this program.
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

/// The window stays hidden until it is clear that there is no other one.
fn open() -> Result<App, slint::PlatformError> {
    #[cfg(windows)]
    windows_shell::load_only_from_windows();
    daemon::was_replaced(); // the first call remembers which file this is
    let app = window()?;
    let (start, wanted) = channel();
    DESK.set(Some(Desk::new(app.as_weak(), start)));
    app.global::<Do>()
        .on_act(|act, of| with(|desk| desk.act(act, &of)));
    app.global::<Do>()
        .on_placed(|id, place| with(|desk| desk.put(&id, place)));
    // It can say so in the middle of a change.
    app.on_resized(|| drop(slint::invoke_from_event_loop(see)));
    #[cfg(target_os = "linux")]
    let is_first = std::cell::Cell::new(true);
    #[cfg(windows)]
    let scaled = app.as_weak();
    app.window().on_winit_window_event(move |_, event| {
        // From now on it has a connection to the desktop.
        #[cfg(target_os = "linux")]
        if is_first.replace(false) {
            in_window(Desk::listen_to_drags);
        }
        if let Some(held) = drag::heard(event) {
            hear_drag(held);
        }
        // A pointer over a button draws, too.
        #[cfg(target_os = "macos")]
        release_later();
        // Whoever looks at another window does not look at the text.
        match event {
            WindowEvent::Focused(false) => in_window(|desk| {
                desk.hide();
                #[cfg(target_os = "linux")]
                if let Some(listener) = &desk.listener {
                    listener.focus_lost();
                }
            }),
            // Draws again: "2 minutes ago" may be an hour ago by now.
            WindowEvent::Focused(true) => in_window(|desk| {
                desk.updated = daemon::was_replaced();
                // The disk with the folder may be there again.
                if desk.all["files"]["why"] == "folder_missing" {
                    desk.look_at("files");
                }
                if desk.waits_for_system() {
                    desk.look_at("kvm");
                }
            }),
            #[cfg(windows)]
            WindowEvent::ScaleFactorChanged { .. } => windows_shell::place_again(scaled.clone()),
            _ => {}
        }
        EventResult::Propagate
    });
    let weak = app.as_weak();
    // Alt+F4, or the menu of the desktop.
    app.window().on_close_requested(move || {
        if let Some(app) = weak.upgrade() {
            end_typing(&app);
        }
        quit();
        slint::CloseRequestResponse::HideWindow
    });
    daemon::listen(wanted, |news| in_window(|desk| desk.hear(news)));
    Ok(app)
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
    let drawn = DESK.with_borrow_mut(|desk| {
        let desk = desk.as_mut()?;
        let was = desk.open.clone();
        change(desk);
        // Without a daemon nothing can go on; the map says what is wrong.
        let can_connect = matches!(desk.away, None | Some(Away::Starting));
        if !can_connect && matches!(desk.open, Open::Pair(_)) {
            desk.open = Open::Map;
        }
        if desk.open != was {
            desk.entered(&was);
        }
        desk.uncover();
        let known = desk.known();
        let view = view(&known, &desk.shown());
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
        see();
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

/// From any thread.
fn hear_drag(held: drag::Held) {
    let _ = slint::invoke_from_event_loop(move || held_now(held));
}

fn held_now(held: drag::Held) {
    use drag::Held::{Dropped, File, Gone, LetGo, Over};
    match held {
        Over(at) => {
            // Another drag: of the one before, all files are here.
            if DESK.with_borrow(|desk| desk.as_ref().is_some_and(Desk::has_files)) {
                with(Desk::send_dropped);
            }
            if let Some((x, y)) = at {
                aim(x, y);
            }
            if DESK.with_borrow(|desk| desk.as_ref().is_some_and(|desk| !desk.drags)) {
                with(|desk| (desk.drags, desk.looks) = (true, 0));
                if at.is_none() {
                    // Not where the drag before was, if this one is let go before we look.
                    aim(-1.0, -1.0);
                    look_at_hand();
                    follow_drag();
                }
            }
        }
        Gone => with(|desk| desk.drags = false),
        LetGo => let_go(),
        Dropped(files, others) => with(|desk| {
            if let Some(dropped) = &mut desk.dropped {
                (dropped.files, dropped.others) = (files, others);
            }
            desk.send_dropped();
        }),
        File(file) => {
            if DESK.with_borrow(|desk| desk.as_ref().is_some_and(|desk| desk.dropped.is_none())) {
                let_go();
                let at = with_dropped(|dropped| dropped.at);
                // Soon, when the last one is here.
                later(Duration::from_millis(50), move |desk| {
                    if desk.dropped.as_ref().map(|dropped| dropped.at) == at {
                        desk.send_dropped();
                    }
                });
            }
            with_dropped(|dropped| dropped.files.push(file));
        }
    }
}

fn with_dropped<T>(change: impl FnOnce(&mut Dropped) -> T) -> Option<T> {
    DESK.with_borrow_mut(|desk| Some(change(desk.as_mut()?.dropped.as_mut()?)))
}

/// Where the files are that hang over the window. This comes with each step of the pointer, so it draws
/// only what changes by it.
fn aim(x: f32, y: f32) {
    if let Some(app) = DESK.with_borrow(|desk| desk.as_ref()?.app.upgrade()) {
        app.global::<Drag>().set_x(x);
        app.global::<Drag>().set_y(y);
        #[cfg(target_os = "macos")]
        release_later();
    }
}

/// Who gets them, is asked now and never again: the pointer may go on to somebody else.
fn let_go() {
    let Some(app) = DESK.with_borrow(|desk| desk.as_ref()?.app.upgrade()) else {
        return;
    };
    ask_who_is_under(&app);
    slint::platform::update_timers_and_animations(); // also lets those on the map answer
    let dropped = Dropped {
        to: app.global::<Drag>().get_to().into(),
        files: Vec::new(),
        others: 0,
        at: Instant::now(),
    };
    with(|desk| (desk.drags, desk.dropped) = (false, Some(dropped)));
}

/// winit does not tell where they are, and not always that they are gone: the other program may have
/// died. So we look ourselves, as long as they hang over the window.
fn follow_drag() {
    let starts = |desk: &mut Option<Desk>| {
        let desk = desk.as_mut().filter(|desk| desk.drags && !desk.follows);
        desk.map(|desk| desk.follows = true).is_some()
    };
    if DESK.with_borrow_mut(starts) {
        slint::Timer::single_shot(LOOK, || {
            DESK.with_borrow_mut(|desk| desk.iter_mut().for_each(|desk| desk.follows = false));
            look_at_hand();
            follow_drag();
        });
    }
}

fn look_at_hand() {
    let app = DESK.with_borrow(|desk| desk.as_ref()?.app.upgrade());
    let hand = app.and_then(|app| app.window().with_winit_window(drag::hand)?);
    if let Some(hand) = hand {
        saw_hand(hand);
    }
}

/// Only while a button is held they go where the pointer is.
fn saw_hand(hand: drag::Hand) {
    let looks = DESK.with_borrow_mut(|desk| {
        let desk = desk.as_mut()?;
        if matches!(hand, drag::Hand::Up) {
            desk.looks += 1;
        }
        Some(desk.looks)
    });
    match (looks, hand) {
        (Some(0), drag::Hand::Holds(x, y)) => aim(x, y),
        (Some(MAX_LOOKS), _) => with(|desk| desk.drags = false),
        _ => {}
    }
}

fn later(time: Duration, change: impl FnOnce(&mut Desk) + 'static) {
    slint::Timer::single_shot(time, move || with(change));
}

/// Not in the window: the disk may sleep.
fn sized(paths: Vec<PathBuf>) -> Vec<Chosen> {
    let sized = |path: PathBuf| {
        let size = match path.metadata() {
            Ok(meta) if meta.is_dir() => None,
            meta => Some(meta.map_or(0, |meta| meta.len())),
        };
        (path, size)
    };
    paths.into_iter().map(sized).collect()
}

/// Asks for files, or for one folder.
fn ask_for(
    title: &'static str,
    folder: bool,
    then: impl FnOnce(&mut Desk, Vec<Chosen>) + Send + 'static,
) {
    chooser::choose(title, folder, move |chosen| {
        let chosen = chosen.map(sized);
        in_window(move |desk| match chosen {
            Ok(chosen) => then(desk, chosen),
            Err(_) => desk.say(w::NO_CHOOSER.into()),
        });
    });
}

fn bar(text: String, button: &str, of: &str) -> Problem {
    Problem {
        text: text.into(),
        press: answers::press(button, Act::Resume, of),
        ..Problem::default()
    }
}

/// Files as they are shown: name and size. `folders`: the bytes of those that are counted, in their order.
fn named(files: &[Chosen], folders: &Value) -> Vec<(String, Option<u64>)> {
    let mut folders = folders.as_array().into_iter().flatten();
    let file = |(path, size): &Chosen| {
        let size = size.or_else(|| folders.next()?.as_u64());
        (w::file(&file_name(path)), size)
    };
    files.iter().map(file).collect()
}

fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

/// Somebody was asked whether both show the same code, and which.
fn question<'a>(open: &'a Open, yes: &str) -> Option<(&'a Other, String)> {
    match open {
        Open::Pair(Step::Code(it, one, two)) => Some((it, format!("{one}{two}"))),
        Open::Pair(Step::Waiting(it, _)) => Some((it, yes.into())),
        _ => None,
    }
}

/// The device that is open, also while connecting.
fn opened(open: &Open) -> String {
    use Step::*;
    match open {
        Open::Device(id)
        | Open::Edit(id)
        | Open::Forget(id)
        | Open::Message(Message { device: id, .. }) => id.clone(),
        Open::Pair(
            Found(it)
            | Code(it, ..)
            | Differs(it, _)
            | Stopped(it, ..)
            | Waiting(it, _)
            | What(it)
            | There(it)
            | Try(it)
            | Worked(it),
        ) => it.id.clone(),
        _ => String::new(),
    }
}

/// The map with a device at a place. Who stood there gets its old place. Everything else stays as
/// the daemon said it, also what this window does not know.
fn moved(all: &Value, id: &str, place: Place) -> Value {
    let map = all["kvm"]["neighbours"].as_object();
    let mut map = map.cloned().unwrap_or_default();
    let edge = |place| EDGES.iter().find(|e| e.1 == place).map(|e| e.0);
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
            covered: false,
            failed: HashMap::new(),
            came: None,
            asked: false,
            yes: String::new(),
            turned: Instant::now(),
            ends: None,
            skip: Vec::new(),
            other_than: None,
            asks_again: false,
            speed: None,
            sent: Vec::new(),
            drags: false,
            looks: 0,
            follows: false,
            dropped: None,
            #[cfg(target_os = "linux")]
            listener: None,
            #[cfg(test)]
            tried: Vec::new(),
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

    fn hear(&mut self, news: News) {
        let Some(app) = self.app.upgrade() else {
            return;
        };
        self.updated = daemon::was_replaced();
        match news {
            News::Elsewhere => return quit(),
            News::Front => {
                app.window().set_minimized(false);
                app.window().with_winit_window(|window| {
                    window.focus_window();
                    // Wayland lets no program do that itself.
                    window.request_user_attention(Some(UserAttentionType::Informational));
                });
            }
            News::Away(Away::Stopped) if self.away == Some(Away::Ending) => return quit(),
            // Its last changes. They must not look as if it went on.
            News::Answers(_) if self.away == Some(Away::Ending) => {}
            News::Away(away) => self.lose(away),
            News::Slow => self.slow(),
            News::Answers(answers) => {
                self.opens = false;
                if self.away.take().is_some() {
                    self.unsay();
                    // The numbers of the transfers may begin again.
                    self.all["files"] = Value::Null;
                }
                let is_first = self.all["devices"].is_null();
                self.take(answers);
                // Who has nothing connected yet starts with that.
                if is_first && !entries(&self.all).any(|d| d["paired"] == true) {
                    self.open = Open::Pair(Step::Looking);
                }
                self.follow();
            }
        }
        if !app.window().is_visible() {
            #[cfg(windows)]
            windows_shell::place(&app);
            app.show()
                .expect("the display is there: the loop runs on it");
        }
    }

    /// It is not there after a moment, as it should be.
    fn slow(&mut self) {
        self.opens = false;
    }

    /// Without Deskweave this window knows nothing of the others any more.
    fn lose(&mut self, away: Away) {
        for sent in std::mem::take(&mut self.sent) {
            let number = sent.number.as_ref();
            let transfer = number.and_then(|n| answers::transfer_of(&self.all, n));
            let rest = sent.rest(transfer.unwrap_or(&Value::Null));
            self.sent.extend(rest);
        }
        if away != Away::Starting {
            self.opens = false;
            self.unsay();
        }
        self.away = Some(away);
        self.hide();
        self.all["notifications"] = Value::Null;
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
        let not_got = answers::not_got(&self.all);
        let newest = answers::newest(&self.all);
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
        if !id.is_empty() && side(&self.open) && entry(&self.all, &id)["paired"] != true {
            self.open = Open::Map;
            self.say_for(w::forgot_us(&was), Some(WARNED));
        } else if self.open == Open::Map {
            // Nobody has its page open, but it does not go without a word.
            let is_gone = |(id, _): &&(String, String)| {
                entry(&self.all, id)["paired"] != true && !self.hidden.contains(id)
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
        self.sending();
        if let (Some(old), Some(new)) = (not_got, answers::not_got(&self.all)) {
            let is_new = |t: &Value| old.iter().all(|old| old["id"] != t["id"]);
            if let Some(failed) = new.into_iter().find(is_new) {
                self.not_got(failed);
            }
            let now = answers::newest(&self.all).filter(|now| Some(now) != newest.as_ref());
            if let Some((_, from, path)) = now {
                let came = Some((from, path, Instant::now()));
                self.came.clone_from(&came);
                later(ARRIVED, move |desk| {
                    if desk.came == came {
                        desk.came = None;
                    }
                });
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

    /// Says how the transfers of this window ended.
    fn sending(&mut self) {
        for sent in std::mem::take(&mut self.sent) {
            let number = sent.number.as_ref();
            let transfer = number.and_then(|number| answers::transfer_of(&self.all, number));
            let transfer = transfer.cloned().unwrap_or_default();
            let it = answers::other(&self.all, &sent.to).name;
            match transfer["state"].as_str() {
                // Not over something that went wrong.
                Some("done") if self.bar.is_none() => {
                    let skipped = transfer["skipped"].as_u64().unwrap_or(0);
                    let time = if skipped > 0 { WARNED } else { SAID };
                    self.say_for(w::sent_to(&it, skipped), Some(time));
                }
                Some("done") => {}
                Some("cancelled") if sent.stopped => {}
                Some("cancelled") => self.say(w::STOPPED.into()),
                Some("failed") => {
                    let [why, said] = ["why", "error"].map(|key| answers::text(&transfer[key]));
                    self.explain_files(&why, &said);
                }
                _ => {
                    self.sent.push(sent);
                    continue;
                }
            }
            if transfer["state"] != "done" {
                self.sent.extend(sent.rest(&transfer));
            }
        }
    }

    fn can_be_connected(&self) -> Option<Other> {
        self.found(|d| {
            let is_free = d["why"] != "clock" && d["pair_state"] != "requested_by_peer";
            d["connected"] == true && is_free && !answers::is_phone(d)
        })
    }

    fn has_another_time(&self) -> Option<Other> {
        self.found(|d| d["why"] == "clock")
    }

    /// Something else stands where `bar` would.
    fn is_covered(&self) -> bool {
        self.away.is_some() || self.on_top().is_some()
    }

    /// Who comes along does not take a page away where somebody may be typing.
    fn on_top(&self) -> Option<Problem> {
        // These have a line of their own.
        let is_forgotten = matches!(self.undo, Some(Undo::Forgot(_)));
        if self.all["devices"]["paused"] == true || is_forgotten {
            return None;
        }
        let of = match &self.open {
            Open::Pair(Step::Stopped(it, .., Some(_))) => Some(&it.id),
            Open::Pair(_) => return None,
            _ => None,
        };
        let (text, what) = if let Some(device) = self.asking() {
            (w::wants(&answers::text(&device["name"])), "asks")
        } else if let Some(it) = of.and_then(|_| self.can_be_connected()) {
            (w::is_there(&it.name), "there")
        } else {
            let it = of.and_then(|_| self.has_another_time())?;
            // The page itself says it.
            if of == Some(&it.id) {
                return None;
            }
            (w::other_clock(&it.name), "there")
        };
        Some(Problem {
            press: answers::press(w::SEE_IT, Act::Look, what),
            ..bar(text, "", "")
        })
    }

    /// Another device wants to connect with this one.
    fn asking(&self) -> Option<Value> {
        let asks =
            |d: &&Value| d["pair_state"] == "requested_by_peer" && d["verification"].is_string();
        entries(&self.all).find(asks).cloned()
    }

    /// Connecting goes on by itself when something was answered here or there.
    fn follow(&mut self) {
        use Step::*;
        if self.pending > 0 || self.away.is_some() {
            return;
        }
        let all = &self.all;
        let is_waiting = |d: &&Value| d["verification"].is_string();
        // Elsewhere somebody may be typing. There a line on top says it.
        let is_free = match &self.open {
            Open::Map => true,
            Open::Pair(step) => {
                !matches!(step, Code(..) | Waiting(..) | What(_) | There(_) | Try(_))
                    && !matches!(step, Stopped(.., Some(_)))
            }
            _ => false,
        };
        if is_free && let Some(device) = self.asking() {
            self.asked = false;
            return self.code(device);
        }
        let Open::Pair(step) = self.open.clone() else {
            return;
        };
        let id = opened(&self.open);
        let device = entry(all, &id).clone();
        let is_paired = device["paired"] == true;
        let is_code = matches!(step, Code(..));
        let was_asked = is_code || matches!(step, Waiting(..));
        match step {
            // Not by a yes of this window: it still asks.
            Code(..) if is_paired => {}
            Waiting(it, _) if is_paired => self.agreed(it),
            Code(..) | Waiting(..) if is_waiting(&&device) => {
                let asked = device["pair_state"] != "requested_by_peer";
                let shown = match step {
                    Code(_, one, two) => one + &two,
                    _ => self.yes.clone(),
                };
                if device["verification"] != shown || asked != self.asked {
                    // Another request, or now it asks us. A yes to the old one does not count.
                    self.asked = asked;
                    return self.code(device);
                }
                self.until(&device);
                if device["pair_state"] == "accepted_by_peer"
                    && let Open::Pair(Waiting(it, _)) = &self.open
                {
                    self.accept(it.clone());
                }
            }
            Code(it, ..) | Waiting(it, _) | What(it) | There(it) | Try(it) if !is_paired => {
                let soon = Instant::now() + Duration::from_secs(2);
                let is_late = self.ends.is_some_and(|ends| ends <= soon);
                let (what, why) = if was_asked && device["connected"] != true {
                    (w::LOST.into(), w::NOTHING_CONNECTED)
                } else if is_code && is_late {
                    // The yes was missing here.
                    (w::TOO_LONG.into(), w::TOO_LONG_WHY)
                } else {
                    (w::no_yes(&it.name), w::NO_YES_WHY)
                };
                self.open = Open::Pair(Stopped(it, what, why.into(), None));
            }
            Found(_) if device["connected"] != true => self.open = Open::Pair(Looking),
            Looking => {
                if let Some(it) = self.can_be_connected() {
                    self.open = Open::Pair(Found(it));
                } else if let Some(it) = self.has_another_time() {
                    self.stopped(it, "clock", "", Some(String::new()));
                }
            }
            There(it) => {
                let theirs = |word| answers::they_allow(&device, word) == Some(true);
                if self.trouble(&id) {
                    self.open = Open::Device(id);
                } else if theirs("control") && answers::is_on(&device, "control") {
                    self.open = Open::Pair(Try(it));
                } else if ["control", "be-controlled", "clipboard", "files"]
                    .into_iter()
                    .any(theirs)
                {
                    self.open = Open::Device(id);
                }
            }
            // The device says what is wrong, and what to do.
            Try(_) if self.trouble(&id) => self.open = Open::Device(id),
            Try(it) if all["kvm"]["device"] == id => {
                self.open = match all["kvm"]["state"].as_str() {
                    Some("driving") => Open::Pair(Worked(it)),
                    _ => Open::Device(id),
                }
            }
            _ => {}
        }
    }

    /// Something is wrong with a device, for example a permission of macOS is missing.
    fn trouble(&self, id: &str) -> bool {
        let known = self.known();
        known.device(id).is_some_and(|d| d.problem.is_some())
    }

    /// The first device that is not connected with us and that nobody said no to.
    fn found(&self, is_it: impl Fn(&Value) -> bool) -> Option<Other> {
        let is_new = |d: &&Value| !self.skip.iter().any(|id| d["id"] == *id);
        let mut new = entries(&self.all).filter(is_new);
        let device = new.find(|d| d["paired"] == false && is_it(d))?;
        Some(answers::other(&self.all, &answers::text(&device["id"])))
    }

    fn code(&mut self, device: Value) {
        self.until(&device);
        let code = answers::text(&device["verification"]);
        let (one, two) = code.split_at_checked(4).unwrap_or((&code, ""));
        let it = answers::other(&self.all, &answers::text(&device["id"]));
        self.open = Open::Pair(Step::Code(it, one.into(), two.into()));
    }

    fn until(&mut self, device: &Value) {
        let left = device["expiresIn"].as_u64().map(Duration::from_secs);
        self.ends = left.map(|left| Instant::now() + left);
    }

    fn stopped(&mut self, it: Other, why: &str, said: &str, address: Option<String>) {
        let problem = answers::explain(why, said);
        let (title, text) = (problem.title.into(), problem.text.into());
        self.open = Open::Pair(Step::Stopped(it, title, text, address));
    }

    /// Both said yes.
    fn agreed(&mut self, it: Other) {
        let device = entry(&self.all, &it.id);
        let nothing = together(&self.known(), &it.id).is_empty();
        let is_phone = answers::is_phone(device);
        self.open = if nothing || is_phone {
            Open::Device(it.id)
        } else {
            Open::Pair(Step::What(it))
        };
    }

    /// Something else was opened. Leaving the question means that the codes differ.
    fn entered(&mut self, was: &Open) {
        use Step::*;
        self.hide();
        self.turned = Instant::now();
        let turn = self.turned;
        if let Some((it, code)) = question(was, &self.yes)
            && !matches!(
                self.open,
                Open::Device(_) | Open::Pair(Code(..) | Waiting(..) | What(_) | Stopped(..))
            )
        {
            // Our yes may be on its way; then it is paired.
            let it = it.clone();
            let id = json!({ "id": it.id });
            let no = vec![
                ("reject", json!({ "id": it.id, "code": code })),
                ("unpair", id),
            ];
            let before = self.since;
            self.press(no, move |desk, _| {
                if desk.open != Open::Pair(Differs(it.clone(), false)) {
                    return;
                }
                if desk.since > before && entry(&desk.all, &it.id)["paired"] != true {
                    desk.open = Open::Pair(Differs(it, true));
                } else {
                    desk.say_for(w::DIFFER_UNKNOWN.into(), None);
                    desk.open = Open::Map;
                }
            });
        }
        if matches!(self.undo, Some(Undo::Moved(..))) {
            self.undo = None;
        }
        match &self.open {
            Open::Pair(Looking) => {
                self.press(vec![("refresh", json!({}))], |_, _| {});
                if let Some(id) = self.other_than.take() {
                    later(LOOKS, move |desk| {
                        if desk.turned == turn {
                            desk.no_other(&id);
                        }
                    });
                }
                later(Duration::from_secs(20), move |desk| {
                    if desk.turned == turn {
                        let (it, what) = (Other::default(), w::NOTHING);
                        let why = w::nothing_why(desk.all["status"]["udp_blocked"] == true);
                        let nothing = Stopped(it, what.into(), why, Some(String::new()));
                        desk.open = Open::Pair(nothing);
                    }
                });
            }
            Open::Pair(PhoneSteps) => self.press(vec![("refresh", json!({}))], |_, _| {}),
            Open::Pair(Waiting(..)) => tick(turn),
            _ => {}
        }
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

    fn choose(
        &mut self,
        title: &'static str,
        folder: bool,
        then: impl FnOnce(&mut Desk, Vec<Chosen>) + Send + 'static,
    ) {
        #[cfg(test)]
        if self.app.upgrade().is_none() {
            return self.chooses.push((title, Box::new(then)));
        }
        ask_for(title, folder, then);
    }

    /// There is a window now.
    #[cfg(target_os = "linux")]
    fn listen_to_drags(&mut self) {
        if let Some(app) = self.app.upgrade() {
            let start = |window: &_| drag::Listener::start(window, hear_drag);
            self.listener = app.window().with_winit_window(start).flatten();
        }
    }

    /// Who gets files that are let go beside all devices: the open one, or the only one that can.
    fn aimed_at(&self, devices: &[Device]) -> String {
        let open = opened(&self.open);
        let mut can = devices.iter().filter(|d| d.gets());
        match (can.next(), can.next()) {
            _ if devices.iter().any(|d| d.id == open) => open,
            (Some(only), None) => only.id.clone(),
            _ => String::new(),
        }
    }

    fn has_files(&self) -> bool {
        let files = self.dropped.as_ref().map(|dropped| dropped.files.len());
        files.is_some_and(|n| n > 0)
    }

    fn send_dropped(&mut self) {
        let Some(Dropped {
            to, files, others, ..
        }) = self.dropped.take()
        else {
            return;
        };
        #[cfg(test)]
        self.gave.push((to.clone(), files.len()));
        std::thread::spawn(move || {
            let files = sized(files);
            in_window(move |desk| desk.give(to, files, others));
        });
    }

    /// Sends what was dropped, or says why not.
    fn give(&mut self, to: String, files: Vec<Chosen>, others: usize) {
        let known = self.known();
        // The window says that it is off, and how that ends.
        if known.paused || known.away {
            return;
        }
        let Some(device) = known.device(&to) else {
            let is_alone = known.devices.is_empty();
            return self.say(if is_alone { w::NOBODY } else { w::DROP_ON }.into());
        };
        if files.is_empty() {
            self.say(w::NO_FILES.into());
        } else if !device.here {
            self.say(w::is_not_here(&device.name));
        } else if !device.gets() {
            // There is the switch, and why it waits.
            self.open = Open::Device(to);
            self.say(w::gets_none(&device.name));
        } else if !device.folders && files.iter().any(|file| file.1.is_none()) {
            self.explain("is_folder", "");
        } else {
            // The daemon has a queue for each device, only for what goes there.
            let waits = answers::goes_to(&self.all, &to);
            match others {
                0 if waits => self.say(w::IS_NEXT.into()),
                0 => {}
                n => self.say_for(w::not_from_here(n), Some(WARNED)),
            }
            self.send(to, files, false);
        }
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
                Some((answers::text(&answer["warningWhy"]), warning.into()))
            }
        });
        if let Some((why, text)) = wrong {
            self.explain(&why, &text);
        }
    }

    fn explain(&mut self, why: &str, said: &str) {
        let problem = answers::explain(why, said);
        let text = format!("{}. {}", problem.title, problem.text);
        // A right that was taken away may come back.
        let time = (why != "not_saved").then_some(WARNED);
        self.say_for(text.trim_end().into(), time);
    }

    /// The same for files that were sent.
    fn explain_files(&mut self, why: &str, said: &str) {
        // `'photos/secret': Permission denied`. In a folder it can be anything.
        let name = said
            .strip_prefix('\'')
            .and_then(|said| said.rsplit_once("': ")); // Windows' own words can have a `'`, too
        match (why, name) {
            ("cannot_read", Some((name, _))) => {
                let text = w::why(why).map_or("", |why| why.1);
                self.say_for(format!("{}. {text}", w::cannot_read(name)), Some(WARNED));
            }
            ("no_answer", _) => self.explain("not_fetched", said),
            _ => self.explain(why, said),
        }
    }

    fn say(&mut self, text: String) {
        self.say_for(text, Some(SAID));
    }

    /// Another device can cause this at any time. So it takes no place away from something that went
    /// wrong, and is not said again while it would still stand there.
    // ponytail: then it is lost; a queue if somebody misses it.
    fn not_got(&mut self, failed: Value) {
        let [from, why, said] = ["device", "why", "error"].map(|key| answers::text(&failed[key]));
        let last = self.failed.get(&from);
        let is_wrong = self.bar.is_some() && self.said.is_none_or(|said| said.1 != SAID);
        // A device that was just forgotten has "Undo" there.
        let is_forgotten = self.hidden.contains(&from);
        if is_wrong || is_forgotten || last.is_some_and(|at| at.elapsed() < WARNED) {
            return;
        }
        let mut text = w::not_all_from(&answers::other(&self.all, &from).name);
        if why != "broken_off" {
            let why = if why == "no_answer" { "not_got" } else { &why };
            let problem = answers::explain(why, &said);
            text = format!("{text} {}. {}", problem.title, problem.text);
        }
        self.failed.insert(from, Instant::now());
        self.say_for(text.trim_end().into(), Some(WARNED));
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
            if desk.said == said && !desk.is_covered() {
                desk.bar = None;
            }
        });
    }

    /// Nobody can read a line while something else stands over it: then its time begins again.
    fn uncover(&mut self) {
        let covered = self.is_covered();
        let was = std::mem::replace(&mut self.covered, covered);
        if let Some((_, time)) = self.said.filter(|_| was && !covered && self.bar.is_some()) {
            self.unsay_after(time);
        }
    }

    #[expect(clippy::too_many_lines, reason = "a flat list: one arm for each press")]
    fn act(&mut self, act: Act, of: &str) {
        use Step::*;
        let id = opened(&self.open);
        let index = of.parse::<usize>().unwrap_or(0);
        let wait = match act {
            Act::Same => READ,
            Act::Connect | Act::All => SEEN,
            _ => Duration::ZERO,
        };
        // Another device may have taken the place of the one that was shown.
        if self.turned.elapsed() < wait || !still_asked(&self.open, act, of) {
            return;
        }
        // Who has not seen it has not answered it.
        if !self.is_covered() {
            self.bar = None;
        }
        match act {
            Act::None if of == "lost" => self.lost = self.all["kvm"]["lastEnd"].clone(),
            Act::None => {}
            Act::Close => quit(),
            Act::Map | Act::Cancel | Act::Done => self.open = Open::Map,
            Act::Open => self.open = Open::Device(of.into()),
            Act::Settings => self.open = Open::Settings,
            Act::Keys => self.open = Open::Keys,
            Act::Edit => self.open = Open::Edit(id),
            Act::Forget => self.open = Open::Forget(id),
            Act::Add => self.open = Open::Pair(Add),
            Act::Phone => self.open = Open::Pair(PhoneSteps),
            Act::Choose => self.open = Open::Device(id),
            Act::Look => self.look(id, of),
            Act::Connect => self.connect(id),
            Act::Same => self.same(),
            Act::Differ => {
                self.open = Open::Pair(Differs(answers::other(&self.all, &id), false));
            }
            Act::All => self.all_three(id),
            Act::Choice => self.switch(id, of),
            Act::Send => self.choose(w::SEND, false, |desk, files| desk.send(id, files, false)),
            Act::SendFolder => {
                self.choose(w::SEND_FOLDER, true, |desk, files| {
                    desk.send(id, files, false)
                });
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
                let is_it = |sent: &Sent| sent.number.is_none() && sent.to == id;
                // Taken away, so that a second press does not send it twice.
                if let Some(at) = self.sent.iter().position(is_it) {
                    let rest = self.sent.remove(at);
                    self.send(rest.to, rest.files, true);
                }
            }
            Act::Reveal => {
                let path = PathBuf::from(of);
                let folder = path.parent().unwrap_or(&path).to_string_lossy();
                let lies = w::lies_in(&folder);
                chooser::reveal(path, |is_there| {
                    let text = if is_there { lies } else { w::GONE.into() };
                    in_window(|desk| desk.say(text));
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
                if let Some(number) = answers::transfer(&self.all).map(|t| t["id"].clone()) {
                    for sent in self
                        .sent
                        .iter_mut()
                        .filter(|s| s.number.as_ref() == Some(&number))
                    {
                        sent.stopped = true;
                    }
                    let steps = vec![("files", json!({ "cancel": number }))];
                    self.press(steps, |desk, mut said| {
                        // It ended by itself just before.
                        said.retain(|said| !matches!(said, Err(no) if no.why == "not_found"));
                        desk.complain(said);
                    });
                }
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
                Open::Settings => {
                    let steps = vec![("settings", json!({ "name": of }))];
                    self.press(steps, |desk, said| desk.complain(said));
                }
                Open::Pair(_) => self.call(of),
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
                self.set("settings", json!({ "startAtLogin": on }));
            }
            Act::Icon => {
                let on = self.known().icon != Some(true);
                self.set("settings", json!({ "icon": on }));
            }
            Act::SwapControl => {
                let on = self.known().swap_control != Some(true);
                self.set("kvm", json!({ "swapControl": on }));
            }
        }
    }

    /// `of`: the version of the message, and what to do with it.
    fn answer(&mut self, of: &str) {
        let Open::Message(message) = &mut self.open else {
            return;
        };
        let Some((version, what)) = of.split_once(' ') else {
            return;
        };
        let (typed, n) = (message.typed.trim(), message.n);
        if message.busy || version != message.version || what == "reply" && typed.is_empty() {
            return;
        }
        message.busy = true;
        let mut args = json!({ "n": n, "version": version });
        let command = match what {
            "reply" => {
                args["text"] = json!(typed);
                "reply"
            }
            "dismiss" => "dismiss",
            button => {
                args["button"] = json!(button.parse::<u8>().unwrap_or(0));
                "action"
            }
        };
        let sent = (command == "reply").then(|| typed.to_owned());
        self.press(
            vec![("notifications", json!({ command: args }))],
            move |desk, said| {
                let mut message = match &desk.open {
                    Open::Message(message) if message.n == n => message.clone(),
                    _ => return desk.complain(said),
                };
                message.busy = false;
                let why = said.iter().find_map(|said| said.as_ref().err());
                let why = why.map(|no| no.why.as_str());
                if why.is_none() && sent.is_some() {
                    desk.say(w::ANSWERED.into());
                }
                let typed = message.typed.trim();
                if why.is_none() && (typed.is_empty() || sent.as_deref() == Some(typed)) {
                    desk.open = Open::Device(message.device);
                    return;
                }
                // After a restart of the daemon the number can be another chat. The app stands for a title
                // that is missing, so such a one says nothing about the chat.
                let now = answers::message(&desk.all, |m| m["n"] == n).filter(|now| {
                    now.version == message.version
                        || !now.app.is_empty()
                            && now.title != now.app
                            && (&now.device, &now.app, &now.title)
                                == (&message.device, &message.app, &message.title)
                });
                let is_here = entry(&desk.all, &message.device)["connected"] == true;
                match (why, now) {
                    (Some(no), _) if no != "bad_state" && no != "not_found" => desk.complain(said),
                    (_, None) => {
                        message = Message {
                            device: message.device,
                            n,
                            app: message.app,
                            title: w::IS_GONE.into(),
                            typed: message.typed,
                            ..Message::default()
                        };
                    }
                    (None, _) if sent.is_some() => {}
                    (None, _) => desk.say(w::DONE_BUT.into()),
                    _ if !is_here => desk.explain("not_connected", ""),
                    (_, Some(now)) if now.version != message.version => {
                        message = Message {
                            can_reply: now.can_reply || !message.typed.is_empty(),
                            typed: message.typed,
                            ..now
                        };
                        desk.say(w::CHANGED.into());
                    }
                    _ => desk.say(w::NOT_NOW.into()),
                }
                desk.open = Open::Message(message);
            },
        );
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

    /// Looks again. The one that was found was not the right one, or the address gets another try.
    fn look(&mut self, found: String, of: &str) {
        if of == "asks" {
            // It may have been taken back just now.
            if let Some(device) = self.asking() {
                self.asked = false;
                self.code(device);
            }
            return;
        }
        if of.is_empty()
            && let Open::Pair(Step::Stopped(.., Some(typed))) = &self.open
            && !typed.is_empty()
        {
            return self.call(&typed.clone());
        }
        // After a no, or without an answer, it is the same one again.
        if let Open::Pair(Step::Stopped(it, .., None) | Step::Waiting(it, _)) = &self.open
            && let device = entry(&self.all, &it.id)
            && device["connected"] == true
            && device["paired"] == false
        {
            self.open = Open::Pair(Step::Found(it.clone()));
            return;
        }
        let shown = matches!(self.open, Open::Pair(Step::Found(_)));
        if shown || matches!(self.open, Open::Pair(Step::Differs(..))) {
            self.skip.push(found.clone());
        }
        let is_none = |desk: &Desk| desk.found(|d| !answers::is_phone(d)).is_none();
        if is_none(self) {
            self.skip.retain(|id| shown && *id == found);
        }
        if shown && is_none(self) {
            // It would be back at once, as if the press had done nothing.
            self.other_than = Some(found);
        }
        self.open = Open::Pair(Step::Looking);
    }

    /// Nobody else is there: back to the one that was shown.
    fn no_other(&mut self, id: &str) {
        self.skip.clear();
        let device = entry(&self.all, id);
        if device["connected"] == true && device["paired"] == false {
            self.open = Open::Pair(Step::Found(answers::other(&self.all, id)));
            self.say(w::NO_OTHER.into());
        }
    }

    /// Calls an address.
    fn call(&mut self, typed: &str) {
        let typed = typed.trim().to_owned();
        if typed.is_empty() {
            // Without an address it looks around again.
            if matches!(self.open, Open::Pair(Step::Stopped(.., Some(_)))) {
                self.open = Open::Pair(Step::Looking);
            }
            return;
        }
        let address = match typed.parse::<Ipv4Addr>() {
            Ok(ip) => format!("{ip}:1716"),
            Err(_) => typed.clone(),
        };
        self.open = Open::Pair(Step::Looking);
        self.press(
            vec![("connect", json!({ "address": address }))],
            move |desk, said| {
                if desk.open != Open::Pair(Step::Looking) {
                    return;
                }
                let id = match said.into_iter().next() {
                    Some(Ok(answer)) => Ok(answers::text(&answer["id"])),
                    // It is refused as well when that computer is there already.
                    Some(Err(no)) => answers::at(&desk.all, &address).ok_or(no),
                    None => return,
                };
                desk.open = match id {
                    Ok(id) if entry(&desk.all, &id)["paired"] == true => Open::Device(id),
                    Ok(id) => Open::Pair(Step::Found(answers::other(&desk.all, &id))),
                    Err(no) => {
                        return desk.stopped(Other::default(), &no.why, &no.text, Some(typed));
                    }
                };
            },
        );
    }

    /// Asks the other computer. `confirm`: its yes is not enough, ours comes with `accept`.
    fn connect(&mut self, id: String) {
        if self.pending > 0 {
            return;
        }
        let device = entry(&self.all, &id).clone();
        if ["requested", "accepted_by_peer"]
            .map(Value::from)
            .contains(&device["pair_state"])
        {
            // A window before this one asked.
            self.asked = true;
            return self.code(device);
        }
        let args = json!({ "id": id, "confirm": true });
        self.press(vec![("pair", args)], move |desk, said| {
            let device = entry(&desk.all, &id).clone();
            match said.into_iter().next() {
                Some(Ok(answer)) => {
                    desk.asked = answer["pair_state"] != "requested_by_peer";
                    desk.code(json!({ "id": id, "verification": answer["verification"] }));
                }
                Some(Err(no)) if device["pair_state"] != "requested_by_peer" => {
                    desk.stopped(answers::other(&desk.all, &id), &no.why, &no.text, None);
                }
                _ => {}
            }
        });
    }

    /// Yes, the codes are the same.
    fn same(&mut self) {
        let Open::Pair(Step::Code(it, one, two)) = self.open.clone() else {
            return;
        };
        let device = entry(&self.all, &it.id);
        if device["paired"] == true {
            return self.agreed(it);
        }
        let can = device["pair_state"] != "requested";
        self.yes = one + &two;
        self.open = Open::Pair(Step::Waiting(it.clone(), 1.0));
        if can {
            self.accept(it);
        }
    }

    /// Tells the daemon our yes. If we asked, it takes that only after the yes of the other side.
    fn accept(&mut self, it: Other) {
        let args = json!({ "id": it.id, "code": self.yes });
        self.press(vec![("accept", args)], |desk, said| {
            if let Some(Err(no)) = said.into_iter().next() {
                desk.stopped(it, &no.why, &no.text, None);
            }
        });
    }

    /// Everything that the page names. The one who asked gets the other computer on the right, the
    /// other one on the left, so that both agree.
    fn all_three(&mut self, id: String) {
        let known = self.known();
        let words = together(&known, &id);
        let mut steps = vec![("allow", json!({ "id": id, "features": words }))];
        let first = if self.asked {
            Place::Right
        } else {
            Place::Left
        };
        let is_free = |place: &Place| known.devices.iter().all(|d| d.place != *place);
        let place = [first].into_iter().chain(PLACES).find(is_free);
        let has_none = known.device(&id).is_some_and(|d| d.place == Place::Nowhere);
        if has_none
            && words.contains(&"control")
            && let Some(place) = place
        {
            steps.push(("kvm", moved(&self.all, &id, place)));
        }
        self.open = Open::Pair(Step::There(answers::other(&self.all, &id)));
        self.press(steps, move |desk, said| {
            desk.complain(said);
            if desk.bar.is_some() {
                desk.open = Open::Device(id);
            }
        });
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
        let args = json!({ "id": id, "features": [word] });
        let steps = match (wanted, answers::is_on(device, word)) {
            ("again", true) => vec![("deny", args.clone()), ("allow", args)],
            ("off", true) => vec![("deny", args)],
            ("on", false) => vec![("allow", args)],
            _ => return,
        };
        // After another switch the link may be away just now; then it is as it was before that.
        let before = self.busy.iter().find(|b| b.id == id && b.they.is_array());
        let they = match &device["theyAllow"] {
            Value::Null => before.map_or(Value::Null, |b| b.they.clone()),
            they => they.clone(),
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

    /// `again`: the rest of an earlier transfer. It stays if it cannot be sent this time either.
    fn send(&mut self, id: String, files: Vec<Chosen>, again: bool) {
        if files.is_empty() {
            return;
        }
        // JSON has only text, so a name that is none cannot be sent.
        let paths: Option<Vec<_>> = files.iter().map(|f| f.0.to_str()).collect();
        let Some(paths) = paths else {
            return self.explain("cannot_read", "");
        };
        let steps = vec![("send", json!({ "id": id, "paths": paths }))];
        // Something new for it: the old rest is no longer offered.
        self.sent
            .retain(|sent| sent.number.is_some() || sent.to != id);
        self.press(steps, move |desk, said| {
            match said.into_iter().next() {
                Some(Ok(answer)) => desk.sent.push(Sent {
                    number: Some(answer["transfer"].clone()),
                    to: id,
                    files,
                    stopped: false,
                }),
                Some(Err(no)) => {
                    desk.explain_files(&no.why, &no.text);
                    if again {
                        desk.sent.push(Sent {
                            number: None,
                            to: id,
                            files,
                            stopped: false,
                        });
                    }
                }
                None => {}
            }
            // A small file may have arrived already.
            desk.sending();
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

    /// What the daemon said, and over it what only this window knows.
    #[expect(
        clippy::too_many_lines,
        reason = "one thing after the other that only the window knows, then the choice of the bar"
    )]
    fn known(&self) -> Known {
        let mut all = self.all.clone();
        let devices = all["devices"]["devices"].as_array_mut();
        for device in devices.into_iter().flatten().filter(|d| d.is_object()) {
            let busy = self.busy.iter().find(|b| device["id"] == b.id);
            if self.away.is_some() {
                device["connected"] = json!(false);
            } else if let Some(busy) = busy.filter(|b| b.they.is_array())
                && device["connected"] == false
            {
                device["connected"] = json!(true);
                device["theyAllow"] = busy.they.clone();
            }
        }
        if self.away.is_some() {
            all["kvm"]["state"] = Value::Null;
            all["kvm"]["lastEnd"] = Value::Null;
        }
        if all["kvm"]["lastEnd"] == self.lost {
            all["kvm"]["lastEnd"] = Value::Null;
        }
        let now = UNIX_EPOCH.elapsed().map_or(0, |t| t.as_secs());
        let mut known = answers::known(&all, now);
        known.devices.retain(|d| !self.hidden.contains(&d.id));
        if let Some((from, path, _)) = &self.came {
            for device in known.devices.iter_mut().filter(|d| d.id == *from) {
                // Not always the first one: of the next files some can be here already.
                let is_it = |line: &mut Line| line.press.of == path.as_str();
                device.arrived = device.received.extract_if(.., is_it).collect();
            }
        }
        for busy in self.busy.iter().filter(|b| b.until.is_none()) {
            let device = known.devices.iter_mut().find(|d| d.id == busy.id);
            let choices = device.into_iter().flat_map(|d| &mut d.choices);
            for choice in choices.filter(|c| c.0 == busy.word) {
                choice.1 = if busy.off {
                    Switch::Stopping
                } else {
                    Switch::Working
                };
            }
        }
        if let (Some(sending), Some((_, since, before))) = (&mut known.sending, self.speed) {
            let transfer = answers::transfer(&self.all).unwrap_or(&Value::Null);
            let number = |v: &Value| v.as_f64().unwrap_or(0.0);
            let done = number(&transfer["bytesDone"]);
            let rest = (number(&transfer["bytes"]) - done).max(0.0);
            let time = since.elapsed().as_secs_f64();
            // Not while it counts, or while it is saved there.
            let is_moving = sending.how == w::IS_MOVING && transfer["bytes"].is_u64();
            if is_moving && done > before && time >= 1.0 {
                sending.how = w::left((rest / (done - before) * time).round() as u64);
            }
            // Of a transfer that this window did not start, only the sums are known.
            let mut sent = self.sent.iter();
            if let Some(Sent { files, .. }) =
                sent.find(|sent| sent.number.as_ref() == Some(&transfer["id"]))
            {
                sending.files = named(files, &transfer["folders"]);
            }
        }
        if self.away.is_some() {
            known.devices.iter_mut().for_each(|d| d.copied.clear());
        }
        let rest = self.sent.iter().filter(|sent| sent.number.is_none());
        let rest = rest.map(|sent| Sending {
            to: sent.to.clone(),
            files: named(&sent.files, &Value::Null),
            ..Sending::default()
        });
        known.rest = rest.collect();
        if let Some((text, _)) = &self.copied {
            for line in known.devices.iter_mut().flat_map(|d| &mut d.copied) {
                (line.text, line.press.text) = (text.into(), w::HIDE.into());
                line.press.of = "hide".into();
            }
        }
        if let Some((of, _, image)) = &self.picture
            && self.copied_picture() == Some(of)
        {
            known.picture = image.clone();
        }
        known.drag = self.drags.then(|| self.aimed_at(&known.devices));
        known.undo.clone_from(&self.undo);
        known.away = !matches!(self.away, None | Some(Away::Starting));
        let version = &self.all["status"]["version"];
        let is_pairing = matches!(self.open, Open::Pair(_));
        let is_alone =
            known.paused || known.no_network || matches!(known.undo, Some(Undo::Forgot(_)));
        let on_top = self.on_top();
        known.bar = match &self.away {
            Some(Away::Starting) => (!self.opens).then(|| bar(w::STARTING.into(), "", "")),
            Some(Away::Ending) => Some(bar(w::ENDING.into(), "", "")),
            Some(Away::NotStarted(why)) if why == w::MOVE_FIRST => Some(bar(why.clone(), "", "")),
            #[cfg(windows)]
            Some(Away::NotStarted(why)) if [w::NOT_RAISED, w::NOT_BESIDE].contains(&&**why) => {
                Some(bar(why.clone(), "", ""))
            }
            Some(Away::Stopped) => Some(bar(w::NOT_RUNNING.into(), w::START, "start")),
            Some(Away::NotStarted(why)) => {
                let why = why.split(" (os error").next().unwrap_or_default();
                let text = format!("{} {why}", w::NOT_STARTED);
                Some(bar(text.trim_end().into(), w::TRY_AGAIN, "start"))
            }
            Some(Away::Silent) => Some(bar(format!("{}.", w::SILENT), w::TRY_AGAIN, "start")),
            Some(Away::Old) => Some(bar(w::OTHER_VERSION.into(), w::START_AGAIN, "restart")),
            // Somebody waits there. What was said waits under it.
            None if on_top.is_some() => on_top,
            None if self.bar.is_some() => self.bar.clone(),
            // First of all these: the daemon may be the new one.
            None if self.updated => Some(bar(w::UPDATED.into(), "", "")),
            None if version.is_string() && version != env!("CARGO_PKG_VERSION") => {
                Some(bar(w::OTHER_VERSION.into(), w::START_AGAIN, "restart"))
            }
            None if !is_pairing && self.all["status"]["settings_unread"].is_string() => {
                let file = answers::text(&self.all["status"]["settings_unread"]);
                let text = format!("{} {file}", w::SETTINGS_UNREAD);
                Some(bar(text, w::START_AGAIN, "restart"))
            }
            None if is_alone || is_pairing || known.new_name.is_none() => None,
            None => Some(bar(w::NEW_NAME.into(), w::START_AGAIN, "restart")),
        };
        // It would break them off.
        if let Some(bar) = known.bar.as_mut().filter(|bar| bar.press.of == "restart")
            && answers::is_moving(&self.all)
        {
            bar.text = format!("{} {}", bar.text, w::FILES_FIRST).into();
            bar.press = answers::press("", Act::None, "");
        }
        known
    }

    /// What is open. Only while it waits for a yes the time runs.
    fn shown(&self) -> Open {
        match &self.open {
            Open::Pair(Step::Waiting(it, _)) => {
                let left = |ends: Instant| ends.saturating_duration_since(Instant::now());
                let left = self
                    .ends
                    .map_or(ANSWER_TIME, |ends| left(ends).as_secs_f32());
                Open::Pair(Step::Waiting(it.clone(), (left / ANSWER_TIME).min(1.0)))
            }
            open => open.clone(),
        }
    }
}

/// Draws the time that is left once a second, while that is what the window shows.
fn tick(turn: Instant) {
    later(Duration::from_secs(1), move |desk| {
        if desk.turned == turn {
            tick(turn);
        }
    });
}

/// What needs no daemon and no display. Nothing here may press: that would call the real one.
#[cfg(test)]
type Then<T> = Box<dyn FnOnce(&mut Desk, T) + Send>;

#[cfg(test)]
mod tests {
    use super::*;

    fn desk(open: Step, device: Value) -> Desk {
        let mut desk = Desk::new(slint::Weak::default(), channel().0);
        desk.away = None;
        desk.open = Open::Pair(open);
        desk.all["devices"] = json!({ "devices": [device] });
        desk
    }
    fn asks(code: &str) -> Value {
        json!({ "id": "b", "name": "laptop", "type": "laptop", "paired": false, "connected": true,
            "pair_state": "requested_by_peer", "verification": code, "expiresIn": 15 })
    }

    fn other_one() -> Other {
        Other {
            id: "b".into(),
            ..Other::default()
        }
    }

    /// The page of a paired device that may do everything.
    fn beside() -> Desk {
        let mut device = asks("");
        (device["paired"], device["pair_state"]) = (json!(true), json!("paired"));
        device["features"] = json!({ "clipboard": "on", "files-send": "on" });
        let mut desk = desk(Step::Looking, device);
        desk.open = Open::Device("b".into());
        desk
    }

    /// The same one, and files can be sent to it.
    fn beside_with_files() -> Desk {
        let mut desk = beside();
        desk.open = Open::Map;
        desk.all["files"] = json!({ "transfers": [] });
        desk.all["devices"]["devices"][0]["offers"] = json!(["files"]);
        desk
    }

    /// The daemon answers the oldest press.
    fn answer(desk: &mut Desk, said: Result<Value, No>) {
        let then = desk.waits.remove(0);
        desk.answered(vec![said], None, then);
    }

    /// With the clock of the tests, and where `later` looks for it.
    fn on_the_clock(desk: Desk) {
        i_slint_backend_testing::init_no_event_loop();
        DESK.set(Some(desk));
    }
    fn after(seconds: u64) {
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(seconds));
    }

    #[test]
    fn every_press_sends_its_command() {
        let device = Open::Device("b".into());
        let edit = Open::Edit("b".into());
        let found = Open::Pair(Step::Found(other_one()));
        let on = |on: bool| json!({ "on": on });
        for (page, act, of, command, args) in [
            (
                &found,
                Act::Connect,
                "b",
                "pair",
                json!({ "id": "b", "confirm": true }),
            ),
            (&Open::Map, Act::Pause, "", "pause", on(true)),
            (&Open::Map, Act::Resume, "", "pause", on(false)),
            (&Open::Map, Act::Resume, "restart", "shutdown", json!({})),
            (&Open::Settings, Act::Quit, "", "shutdown", json!({})),
            (&device, Act::Stop, "", "files", json!({ "cancel": 7 })),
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
                Act::SwapControl,
                "",
                "kvm",
                json!({ "swapControl": true }),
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
            desk.turned -= READ;
            desk.all["settings"] = json!({ "startAtLogin": false, "icon": true });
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
    fn what_is_on_is_turned_off() {
        let mut desk = beside();
        desk.open = Open::Settings;
        desk.all["kvm"] = json!({ "receive": true, "swapControl": true });
        desk.act(Act::SwapControl, "");
        assert_eq!(desk.tried, [("kvm", json!({ "swapControl": false }))]);
    }

    #[test]
    fn a_switch_works_also_while_connecting() {
        let mut desk = beside();
        desk.open = Open::Pair(Step::What(other_one()));
        desk.act(Act::Choice, "drag on");
        let args = json!({ "id": "b", "features": ["drag"] });
        assert_eq!(desk.tried, [("allow", args)]);
        answer(&mut desk, Ok(json!({})));
        assert!(matches!(desk.open, Open::Pair(Step::What(_))));
    }

    #[test]
    fn a_refused_switch_says_so() {
        let mut desk = beside();
        desk.act(Act::Choice, "clipboard off");
        let no = No {
            why: "locked".into(),
            text: String::new(),
        };
        answer(&mut desk, Err(no));
        let says = answers::explain("locked", "").title;
        assert!(desk.bar.is_some_and(|bar| bar.text.starts_with(&*says)));
    }

    #[test]
    fn files_go_to_whom_they_were_chosen_for() {
        let mut desk = beside();
        desk.act(Act::Send, "");
        desk.open = Open::Device("c".into());
        desk.chooses.remove(0).1(&mut desk, vec![("/a".into(), Some(1))]);
        let to_b = json!({ "id": "b", "paths": ["/a"] });
        assert_eq!(desk.tried, [("send", to_b)]);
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
        let is_shown =
            || DESK.with_borrow(|desk| desk.as_ref().is_some_and(|d| d.copied.is_some()));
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
        let is_gone = || {
            let gone = |desk: &Desk| desk.tried.iter().any(|step| step.0 == "unpair");
            DESK.with_borrow(|desk| desk.as_ref().is_some_and(gone))
        };
        forget();
        after(3);
        with(|desk| desk.act(Act::Undo, ""));
        forget();
        after(4);
        assert!(!is_gone());
        after(3);
        assert!(is_gone());
    }

    #[test]
    fn an_answer_from_before_the_press_does_not_count() {
        let mut desk = beside();
        let before = Instant::now();
        desk.since = before + Duration::from_millis(1);
        for (asked, left) in [(before, 1), (desk.since, 0)] {
            let none = vec![("devices", json!({ "devices": [] }))];
            desk.take(Answers(asked, none));
            assert_eq!(entries(&desk.all).count(), left);
        }
        // The press has asked for the messages too.
        let mut desk = with_a_message("");
        desk.since = Instant::now();
        let none = vec![("notifications", json!({ "items": [] }))];
        desk.take(Answers(before, none));
        assert!(desk.known().devices[1].message.is_some());
    }

    #[test]
    fn who_asks_is_shown_with_the_code() {
        let mut desk = desk(Step::Looking, asks("9B4F21C7"));
        desk.follow();
        let Open::Pair(Step::Code(it, one, two)) = &desk.open else {
            panic!("no code");
        };
        assert_eq!((&*it.name, &**one, &**two), ("laptop", "9B4F", "21C7"));
        // Another request came in its place: this one was not seen yet.
        desk.all["devices"]["devices"][0] = asks("00000000");
        desk.follow();
        assert!(matches!(&desk.open, Open::Pair(Step::Code(_, one, _)) if one == "0000"));
        assert!(!desk.asked);
        desk.all["devices"]["devices"][0]["verification"] = json!(null);
        desk.follow();
        assert!(matches!(&desk.open, Open::Pair(Step::Stopped(.., None))));
    }

    #[test]
    fn a_request_never_hides_another_question() {
        let mut desk = desk(Step::What(Other::default()), asks("9B4F21C7"));
        let mine = json!({ "id": "", "paired": true, "connected": true });
        let devices = desk.all["devices"]["devices"].as_array_mut();
        devices.expect("a list").push(mine);
        desk.follow();
        assert!(matches!(desk.open, Open::Pair(Step::What(_))));
    }

    #[test]
    fn who_finds_nothing_learns_that_the_port_is_taken() {
        on_the_clock(desk(Step::Add, json!({})));
        for (status, says) in [
            (json!({ "udp_blocked": true }), true),
            (json!({ "udp_blocked": false }), false),
            (json!({}), false), // an older daemon
        ] {
            with(|desk| {
                desk.all["status"] = status;
                desk.open = Open::Pair(Step::Add);
                desk.act(Act::Look, "");
            });
            let why = || {
                DESK.with_borrow(|desk| match &desk.as_ref().expect("a window").open {
                    Open::Pair(Step::Stopped(_, _, why, Some(_))) => why.clone(),
                    _ => String::new(),
                })
            };
            after(19);
            assert_eq!(why(), "", "it still looks");
            after(2);
            assert_eq!(why().contains("port 1716"), says);
            assert!(why().starts_with("Both have to be in the same network"));
        }
    }

    #[test]
    fn the_clocks_differ() {
        let device = json!({ "id": "b", "name": "laptop", "type": "laptop", "paired": false,
            "connected": true, "pair_state": "not_paired", "why": "clock" });
        let mut desk = desk(Step::Looking, device);
        desk.follow();
        let title = w::why("clock").expect("a known word").0;
        assert!(matches!(&desk.open, Open::Pair(Step::Stopped(_, what, ..)) if what == title));
        // One with a wrong clock is not in the way of another.
        let good = json!({ "id": "c", "name": "studio", "type": "laptop", "paired": false,
            "connected": true, "pair_state": "not_paired" });
        let devices = desk.all["devices"]["devices"].as_array_mut();
        devices.expect("a list").push(good);
        for _ in 0..2 {
            desk.open = Open::Pair(Step::Looking);
            desk.follow();
            desk.follow();
            assert!(matches!(&desk.open, Open::Pair(Step::Found(it)) if it.id == "c"));
        }
    }

    #[test]
    fn a_request_does_not_take_the_address_away() {
        let typed = Step::Stopped(Other::default(), "".into(), "".into(), Some("".into()));
        let mut desk = desk(typed.clone(), asks("9B4F21C7"));
        desk.follow();
        assert!(desk.open == Open::Pair(typed));
        let press = |desk: &mut Desk| {
            let press = view(&desk.known(), &desk.shown()).bar.press;
            assert_eq!(press.text, w::SEE_IT);
            desk.act(press.act, &press.of);
            desk.follow();
        };
        press(&mut desk);
        assert!(matches!(&desk.open, Open::Pair(Step::Code(..))));

        // "Try again" under an address calls that one, whoever asks.
        let typed = |it: Other, typed: &str| {
            Open::Pair(Step::Stopped(it, "".into(), "".into(), Some(typed.into())))
        };
        desk.open = typed(Other::default(), "10.0.0.9");
        desk.act(Act::Look, "");
        assert_eq!(desk.tried[0].0, "connect");
        desk.pending = 0;

        // A click takes the text out of the field first, and then it is pressed.
        for (field, open) in [("10.0.0.7", ""), ("10.0.0.7", "10.0.0.9"), ("", "10.0.0.9")] {
            desk.open = typed(Other::default(), open);
            desk.tried.clear();
            desk.act(Act::Name, field);
            desk.act(Act::Look, "");
            assert!(desk.open == Open::Pair(Step::Looking));
            let call = ("connect", json!({ "address": format!("{field}:1716") }));
            assert!(desk.tried == if field.is_empty() { vec![] } else { vec![call] });
        }
        // Typed and deleted again: the first press looks around already.
        desk.open = typed(Other::default(), "");
        desk.act(Act::Name, "");
        assert!(desk.open == Open::Pair(Step::Looking));
        desk.pending = 0;

        // Whoever connects or has another time does not take it away either.
        let b = |desk: &mut Desk, state: &str, why: Value| {
            let b = &mut desk.all["devices"]["devices"][0];
            (b["pair_state"], b["why"]) = (json!(state), why);
        };
        b(&mut desk, "not_paired", Value::Null);
        for text in ["", "10.0.0.9"] {
            desk.open = typed(Other::default(), text);
            desk.follow();
            assert!(desk.open == typed(Other::default(), text));
            press(&mut desk);
            assert!(matches!(&desk.open, Open::Pair(Step::Found(_))));
        }
        b(&mut desk, "not_paired", json!("clock"));
        desk.open = typed(Other::default(), "");
        desk.follow();
        assert!(desk.open == typed(Other::default(), ""));
        press(&mut desk);
        assert!(matches!(&desk.open, Open::Pair(Step::Stopped(it, .., Some(_))) if it.id == "b"));
        assert!(desk.known().bar.is_none(), "the page says it already");
    }

    #[test]
    fn nothing_connects_while_another_version_runs() {
        let mut desk = desk(Step::Looking, asks("9B4F21C7"));
        (desk.away, desk.open) = (Some(Away::Old), Open::Map);
        desk.follow();
        assert!(desk.open == Open::Map);
        assert_eq!(desk.known().bar.expect("a line").press.of, "restart");
        assert!(desk.tried.is_empty());
    }

    /// After an update the daemon of before goes on running.
    #[test]
    fn a_daemon_of_another_version_can_be_started_again() {
        let mut desk = beside();
        for (version, is_other) in [("0.0.9", true), (env!("CARGO_PKG_VERSION"), false)] {
            desk.all["status"] = json!({ "version": version });
            let bar = desk.known().bar.map(|bar| (bar.text, bar.press.of));
            let other = (w::OTHER_VERSION.into(), "restart".into());
            assert_eq!(bar, is_other.then_some(other), "{version}");
        }
        // Then this window is the old one, whatever version the daemon has.
        desk.updated = true;
        for version in ["99.0.0", env!("CARGO_PKG_VERSION")] {
            desk.all["status"] = json!({ "version": version });
            let bar = desk.known().bar.expect("a line");
            assert_eq!((&*bar.text, &*bar.press.text), (w::UPDATED, ""));
        }
    }

    fn yes(desk: &Desk) -> String {
        let presses = view(&desk.known(), &desk.shown()).right.presses;
        let yes = presses.into_iter().find(|press| press.act == Act::Same);
        yes.expect("the question is open").of.to_string()
    }

    #[test]
    fn a_yes_before_the_code_was_read_does_not_count() {
        let mut desk = desk(Step::Looking, asks("9B4F21C7"));
        desk.follow();
        desk.act(Act::Same, &yes(&desk));
        assert!(matches!(&desk.open, Open::Pair(Step::Code(..))));
    }

    /// "Turn on all three" comes where "Cancel" was, when the other side says yes.
    #[test]
    fn a_page_that_turned_by_itself_takes_no_press_yet() {
        let mut device = asks("9B4F21C7");
        (device["paired"], device["offers"]) = (json!(true), json!(["clipboard"]));
        let waiting = Step::Waiting(other_one(), 1.0);
        let mut desk = desk(waiting.clone(), device);
        desk.turned -= READ;
        desk.follow();
        desk.entered(&Open::Pair(waiting));
        desk.tried.clear();
        desk.act(Act::All, "b");
        assert!(matches!(&desk.open, Open::Pair(Step::What(_))) && desk.tried.is_empty());
        desk.turned -= SEEN;
        desk.act(Act::All, "b");
        assert_eq!(desk.tried[0].1["features"], json!(["clipboard"]));
    }

    #[test]
    fn a_yes_waits_for_the_other_side_and_goes_out_once_with_its_code() {
        let mut device = asks("9B4F21C7");
        device["pair_state"] = json!("requested");
        let code = Step::Code(other_one(), "9B4F".into(), "21C7".into());
        let mut desk = desk(code, device);
        (desk.asked, desk.turned) = (true, Instant::now() - READ);
        desk.act(Act::Same, "b 9B4F 21C7");
        desk.follow();
        assert!(matches!(&desk.open, Open::Pair(Step::Waiting(..))) && desk.tried.is_empty());
        // The link may start again meanwhile.
        let there = &mut desk.all["devices"]["devices"][0];
        (there["pair_state"], there["connected"]) = (json!("accepted_by_peer"), json!(false));
        desk.follow();
        desk.follow();
        let yes = ("accept", json!({ "id": "b", "code": "9B4F21C7" }));
        assert_eq!(desk.tried, [yes]);
    }

    #[test]
    fn a_yes_of_the_other_side_alone_changes_nothing_here() {
        let mut device = asks("9B4F21C7");
        device["pair_state"] = json!("accepted_by_peer");
        let code = Step::Code(other_one(), "9B4F".into(), "21C7".into());
        let mut desk = desk(code.clone(), device);
        desk.asked = true;
        desk.follow();
        assert!(desk.open == Open::Pair(code.clone()) && desk.tried.is_empty());
        // "They differ" is sure of itself only when the daemon has said so.
        let was = desk.open.clone();
        desk.act(Act::Differ, "");
        desk.entered(&was);
        assert!(matches!(&desk.open, Open::Pair(Step::Differs(_, false))));
        let no = ("reject", json!({ "id": "b", "code": "9B4F21C7" }));
        assert_eq!(desk.tried, [no, ("unpair", json!({ "id": "b" }))]);
    }

    #[test]
    fn it_says_whose_yes_was_missing() {
        let code = Step::Code(other_one(), "9B4F".into(), "21C7".into());
        let waiting = Step::Waiting(other_one(), 0.0);
        let mut there = asks("");
        there["pair_state"] = json!("not_paired");
        there["verification"] = Value::Null;
        let mut away = there.clone();
        away["connected"] = json!(false);
        let no_yes = w::no_yes("laptop");
        for (step, device, left, what) in [
            (&code, &there, 0, w::TOO_LONG),
            (&code, &there, 50, &no_yes),
            (&waiting, &there, 0, &no_yes),
            (&code, &away, 0, w::LOST),
            (&waiting, &away, 50, w::LOST),
        ] {
            let mut desk = desk(step.clone(), device.clone());
            if let Open::Pair(Step::Code(it, ..) | Step::Waiting(it, _)) = &mut desk.open {
                it.name = "laptop".into();
            }
            desk.ends = Some(Instant::now() + Duration::from_secs(left));
            desk.follow();
            assert!(matches!(&desk.open, Open::Pair(Step::Stopped(_, is, ..)) if is == what));
        }
    }

    #[test]
    fn a_request_of_an_earlier_window_goes_on() {
        for state in ["requested", "accepted_by_peer"] {
            let mut device = asks("9B4F21C7");
            device["pair_state"] = json!(state);
            let mut desk = desk(Step::Found(other_one()), device);
            desk.turned -= SEEN;
            desk.act(Act::Connect, "b");
            assert!(matches!(&desk.open, Open::Pair(Step::Code(_, one, _)) if one == "9B4F"));
            assert!(desk.asked && desk.tried.is_empty());
        }
    }

    /// At rest nothing may wake up, so this is the only page that draws by itself.
    #[test]
    fn only_a_page_with_a_time_goes_on() {
        let mut device = asks("");
        device["paired"] = json!(true);
        let desk = desk(Step::Looking, device);
        let mut known = desk.known();
        let page = Open::Device("b".into());
        assert!(!tells_time(&known, &page));
        known.devices[0].received.push(Default::default());
        assert!(tells_time(&known, &page));
        assert!(!tells_time(&known, &Open::Map));
    }

    #[test]
    fn without_a_daemon_nothing_can_be_connected() {
        for (away, stays) in [(Away::Starting, true), (Away::Stopped, false)] {
            let mut desk = beside();
            desk.away = Some(away);
            DESK.set(Some(desk));
            with(|desk| desk.act(Act::Add, ""));
            let is_open = |desk: &Desk| matches!(desk.open, Open::Pair(_));
            let is_open = DESK.with_borrow(|desk| desk.as_ref().is_some_and(is_open));
            assert_eq!(is_open, stays);
        }
    }

    /// We asked and said yes. The other side dropped that and asks us now.
    #[test]
    fn a_yes_does_not_count_for_the_request_of_the_other_side() {
        for code in ["9B4F21C7", "00000000"] {
            let mut desk = desk(Step::Waiting(other_one(), 1.0), asks(code));
            (desk.asked, desk.yes) = (true, "9B4F21C7".into());
            desk.follow();
            assert!(matches!(&desk.open, Open::Pair(Step::Code(..))) && !desk.asked);
            assert!(desk.tried.is_empty());
        }
    }

    #[test]
    fn a_request_does_not_replace_a_page_where_somebody_types() {
        let mut desk = desk(Step::Looking, asks("9B4F21C7"));
        let pages = [
            Open::Settings,
            Open::Edit("a".into()),
            Open::Device("a".into()),
        ];
        for page in pages {
            desk.open = page.clone();
            // What was said before does not hide it.
            desk.say(w::DONE_BUT.into());
            desk.follow();
            assert!(desk.open == page);
            let bar = desk.known().bar.expect("a line on top");
            assert_eq!(bar.text, w::wants("laptop"));
            desk.act(bar.press.act, &bar.press.of);
            assert!(matches!(&desk.open, Open::Pair(Step::Code(..))));
        }
        desk.open = Open::Map;
        desk.follow();
        assert!(matches!(&desk.open, Open::Pair(Step::Code(..))));
    }

    #[test]
    fn a_device_does_not_go_without_a_word() {
        let mut device = asks("");
        device["paired"] = json!(true);
        for (hidden, says) in [(vec![], true), (vec!["b".to_owned()], false)] {
            let mut desk = desk(Step::Looking, device.clone());
            (desk.open, desk.hidden) = (Open::Map, hidden);
            let none = vec![("devices", json!({ "devices": [] }))];
            desk.take(Answers(Instant::now(), none));
            assert_eq!(desk.bar.is_some(), says);
        }
    }

    #[test]
    fn who_is_forgotten_can_do_nothing_from_then_on() {
        let mut device = asks("");
        (device["paired"], device["pair_state"]) = (json!(true), json!("paired"));
        device["features"] = json!({ "clipboard": "on", "clipboard-images": "off",
            "kvm-send": "paused", "files-send": "locked" });
        let mut desk = desk(Step::Looking, device);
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
            let mut desk = desk(Step::Looking, device.clone());
            desk.open = Open::Device("b".into());
            desk.act(Act::Choice, of);
            let commands: Vec<_> = desk.tried.iter().map(|step| step.0).collect();
            assert_eq!(commands, sent, "{of}");
            assert_eq!(desk.busy.is_empty(), sent.is_empty());
        }
    }

    #[test]
    fn nobody_is_told_to_try_it_without_the_permission() {
        let mut device = asks("");
        (device["paired"], device["offers"]) = (json!(true), json!(["be-controlled"]));
        device["features"] = json!({ "kvm-receive": "on" });
        for step in [Step::There(other_one()), Step::Try(other_one())] {
            let mut desk = desk(step.clone(), device.clone());
            desk.follow();
            assert!(desk.open == Open::Pair(step));
            desk.all["kvm"] = json!({ "why": "no_permission", "reason": "" });
            desk.follow();
            assert!(desk.open == Open::Device("b".into()));
        }
    }

    #[test]
    fn a_transfer_says_how_it_goes_and_how_it_ended() {
        let mut device = asks("");
        device["paired"] = json!(true);
        let mut desk = desk(Step::Looking, device);
        let go = |desk: &mut Desk, state: &str, done: u64| {
            let transfer = json!({ "id": 7, "direction": "out", "device": "b", "kind": "file",
                "state": state, "name": "a", "files": 1, "filesDone": 0, "bytes": 1 << 30,
                "bytesDone": done, "why": "peer_refused", "error": "" });
            let files = json!({ "transfers": [transfer] });
            desk.take(Answers(Instant::now(), vec![("files", files)]));
            desk.known().sending.map(|sending| sending.how)
        };
        let sent = |number: u64, stopped| Sent {
            number: Some(json!(number)),
            to: "b".into(),
            files: vec![("/x/a".into(), Some(1 << 30))],
            stopped,
        };
        desk.sent = vec![sent(7, false)];
        assert_eq!(go(&mut desk, "waiting", 0).as_deref(), Some(w::IS_WAITING));
        assert!(desk.speed.is_none(), "it stood in the queue");
        assert_eq!(go(&mut desk, "running", 0).as_deref(), Some(w::IS_MOVING));
        desk.speed.as_mut().expect("seen").1 -= Duration::from_secs(2);
        assert_eq!(go(&mut desk, "running", 0).as_deref(), Some(w::IS_MOVING));
        assert_eq!(
            go(&mut desk, "running", 1 << 29).as_deref(),
            Some("2 seconds left")
        );
        let unknown = json!({ "transfers": [{ "id": 7, "direction": "in", "device": "b",
            "kind": "file", "state": "running", "name": "a", "bytes": null, "bytesDone": 1 << 30 }] });
        desk.take(Answers(Instant::now(), vec![("files", unknown)]));
        let how = desk.known().sending.expect("it runs").how;
        assert_eq!(how, w::IS_MOVING, "nobody knows how much comes");
        for (state, text) in [
            ("done", w::sent_to("laptop", 0)),
            ("cancelled", w::STOPPED.into()),
        ] {
            desk.sent = vec![sent(7, false)];
            go(&mut desk, state, 1 << 30);
            assert_eq!(desk.bar.take().expect("it says so").text, text);
            go(&mut desk, state, 1 << 30);
            assert!(desk.bar.is_none(), "only once");
        }
        desk.sent = vec![sent(7, true)];
        go(&mut desk, "cancelled", 0);
        assert!(desk.bar.is_none(), "whoever stops it knows that");
        // The end of one does not hide what went wrong with another.
        desk.sent = vec![sent(6, false), sent(7, false)];
        let failed = json!({ "id": 6, "state": "failed", "why": "peer_refused" });
        let done = json!({ "id": 7, "state": "done" });
        let files = json!({ "transfers": [done, failed] });
        desk.take(Answers(Instant::now(), vec![("files", files)]));
        let bar = desk.bar.expect("it says so").text;
        assert!(bar.starts_with("It was refused there"));
        assert_eq!(desk.sent.len(), 1, "it can be sent again");
    }

    #[test]
    fn what_has_just_come_stands_where_its_progress_was() {
        let mut device = asks("");
        (device["paired"], device["connected"]) = (json!(true), json!(true));
        let mut other = device.clone();
        other["id"] = json!("c");
        let mut desk = desk(Step::Looking, device);
        desk.all["devices"]["devices"] = json!([desk.all["devices"]["devices"][0], other]);
        desk.all["files"] = Value::Null;
        on_the_clock(desk);
        let transfer = |id: u64, from: &str, way: &str, kind: &str, state: &str| {
            json!({ "id": id, "direction": way, "device": from, "kind": kind, "files": 2,
                "state": state, "name": "a", "received": [{ "path": format!("/x/{id}") }] })
        };
        let file = |id, from, state| transfer(id, from, "in", "file", state);
        let hear = |all: &[&Value]| {
            let files = json!({ "transfers": all });
            with(|desk| desk.take(Answers(Instant::now(), vec![("files", files)])));
        };
        // What has just come, and the list below.
        let page = |of: &str| {
            let known = DESK.with_borrow(|desk| desk.as_ref().expect("a desk").known());
            let part = view(&known, &Open::Device(of.into())).right;
            [part.arrived, part.received].map(|lines| {
                let names = lines.iter().map(|line| line.name.to_string());
                names.collect::<Vec<_>>().join(" ")
            })
        };
        let first = file(1, "b", "done");
        hear(&[&first]);
        assert_eq!(page("b"), ["", "1"], "not new");
        hear(&[&file(2, "b", "running"), &first]);
        assert_eq!(page("b"), ["", "2 1"], "it is on its way");
        // Of the next ones the first is here already, and that one stays below.
        let second = file(2, "b", "done");
        // From another one, with the same name, and moved away since.
        let mut same = file(7, "c", "done");
        same["received"] = second["received"].clone();
        for state in ["running", "failed"] {
            hear(&[&file(3, "b", state), &second, &same, &first]);
            assert_eq!(page("b"), ["2", "3 1"], "{state}");
            assert_eq!(page("c"), ["", "2"], "it is from another one");
        }
        let sent = transfer(4, "b", "out", "file", "done");
        let mut text = transfer(5, "b", "in", "text", "done");
        text["received"] = json!([]);
        for no_file in [&sent, &text] {
            hear(&[no_file, &second, &first]);
            assert_eq!(page("b"), ["2", "1"], "{no_file}");
        }
        after(6);
        let next = file(6, "c", "done");
        hear(&[&next, &second, &first]);
        assert_eq!([page("b"), page("c")], [["", "2 1"], ["6", ""]]);
        after(6);
        assert_eq!(
            page("c"),
            ["6", ""],
            "only the time of the one before is over"
        );
        after(5);
        assert_eq!(page("c"), ["", "6"]);
        with(|desk| desk.all["files"] = Value::Null);
        hear(&[&first]);
        assert_eq!(page("b"), ["", "1"], "after a new start");
    }

    /// From the button to its end, with what is in it.
    #[test]
    fn a_folder_is_sent_and_a_broken_one_is_offered_again() {
        let mut desk = beside_with_files();
        let page = |desk: &Desk| view(&desk.known(), &Open::Device("b".into())).right;
        let press = |part: &deskweave_ui::state::Part| part.said.send_folder.act;
        assert_eq!(press(&page(&desk)), Act::None, "it cannot take one");
        desk.all["devices"]["devices"][0]["takesFolders"] = json!(true);
        assert_eq!(press(&page(&desk)), Act::SendFolder);
        desk.open = Open::Device("b".into());
        desk.act(Act::SendFolder, "");
        let (title, then) = desk.chooses.remove(0);
        assert_eq!(title, w::SEND_FOLDER);
        then(&mut desk, vec![("/x/Photos".into(), None)]);
        assert_eq!(
            desk.tried,
            [("send", json!({ "id": "b", "paths": ["/x/Photos"] }))]
        );
        answer(&mut desk, Ok(json!({ "transfer": 7 })));

        let mut transfer = json!({ "id": 7, "direction": "out", "device": "b", "kind": "file",
            "state": "running", "name": "Photos", "files": 1, "filesDone": 0, "bytes": null,
            "bytesDone": 0, "folders": [], "saving": false, "skipped": 0 });
        let hear = |desk: &mut Desk, transfer: &Value| {
            let files = json!({ "transfers": [transfer] });
            desk.take(Answers(Instant::now(), vec![("files", files)]));
            let sending = desk.known().sending?;
            Some((sending.how, sending.files[0].1, sending.part))
        };
        let is = |how: &str, size, part| Some((how.to_owned(), size, part));
        let mut two = transfer.clone();
        (two["files"], two["filesDone"]) = (json!(2), json!(1));
        hear(&mut desk, &two);
        assert_eq!(desk.known().sending.expect("it runs").done, 1);
        assert_eq!(hear(&mut desk, &transfer), is(w::IS_COUNTING, None, 0.0));
        transfer["bytes"] = json!(4000);
        transfer["folders"] = json!([4000]);
        assert_eq!(
            hear(&mut desk, &transfer),
            is(w::IS_MOVING, Some(4000), 0.0)
        );
        // All of it is on the way. No time is left, and still it is not there.
        desk.speed.as_mut().expect("seen").1 -= Duration::from_secs(2);
        transfer["bytesDone"] = json!(4000);
        transfer["saving"] = json!(true);
        assert_eq!(
            hear(&mut desk, &transfer),
            is(w::IS_SAVING, Some(4000), 1.0)
        );

        // Without a byte the files count.
        let mut empty = transfer.clone();
        (empty["bytes"], empty["bytesDone"], empty["folders"]) = (json!(0), json!(0), json!([0]));
        (empty["files"], empty["filesDone"]) = (json!(4), json!(3));
        assert_eq!(hear(&mut desk, &empty).expect("sending").2, 0.75);

        // It breaks: all of it is offered again, and nobody knows its size by then.
        transfer["state"] = json!("failed");
        transfer["why"] = json!("cannot_read");
        transfer["error"] = json!("'Photos/2026/secret': Permission denied");
        transfer["folders"] = json!([]);
        hear(&mut desk, &transfer);
        let bar = desk.bar.take().expect("it says so").text;
        assert!(bar.starts_with("Photos/2026/secret cannot"), "{bar}");
        let part = page(&desk);
        assert_eq!(part.said.stop.act, Act::Rest);
        assert_eq!((&*part.files[0].name, &*part.files[0].size), ("Photos", ""));
        desk.tried.clear();
        desk.act(Act::Rest, "");
        assert_eq!(desk.tried[0].1["paths"], json!(["/x/Photos"]));
        answer(&mut desk, Ok(json!({ "transfer": 8 })));
        let done = json!({ "id": 8, "state": "done", "skipped": 3 });
        hear(&mut desk, &done);
        let (bar, time) = (
            desk.bar.expect("it says so").text,
            desk.said.expect("time").1,
        );
        assert_eq!(bar, w::sent_to("laptop", 3));
        assert_eq!(time, WARNED, "there is more to read");
    }

    #[test]
    fn what_is_dropped_is_sent_or_says_why_not() {
        let file = || vec![("/x/a".into(), Some(1))];
        let folder = || vec![("/x/Photos".into(), None)];
        let new = |change: &dyn Fn(&mut Value)| {
            let mut desk = beside_with_files();
            change(&mut desk.all["devices"]["devices"][0]);
            desk
        };
        let takes = |device: &mut Value| device["takesFolders"] = json!(true);
        let give = |mut desk: Desk, to: &str, files| {
            desk.give(to.into(), files, 0);
            let said = desk.bar.as_ref().map(|bar| bar.text.to_string());
            (desk.tried.len(), said.unwrap_or_default(), desk.open)
        };
        let (map, side) = (Open::Map, Open::Device("b".into()));
        let sent = (1, String::new(), map.clone());
        assert!(give(new(&|_| ()), "b", file()) == sent);
        assert!(give(new(&takes), "b", folder()) == sent);
        let (no, said, _) = give(new(&|_| ()), "b", folder());
        let why = w::why("is_folder").expect("words").0;
        assert_eq!((no, said.contains(why)), (0, true));
        let no = |said: &str, open: &Open| (0, said.to_owned(), open.clone());
        assert!(give(new(&takes), "", file()) == no(w::DROP_ON, &map));
        assert!(give(new(&takes), "b", vec![]) == no(w::NO_FILES, &map));
        let away = |device: &mut Value| device["connected"] = json!(false);
        assert!(give(new(&away), "b", file()) == no(&w::is_not_here("laptop"), &map));
        // The page with the switch opens.
        let off = |device: &mut Value| device["features"]["files-send"] = json!("off");
        assert!(give(new(&off), "b", file()) == no(&w::gets_none("laptop"), &side));
        let mut desk = beside_with_files();
        desk.all["devices"]["devices"] = json!([]);
        assert!(give(desk, "", file()) == no(w::NOBODY, &map));
        // Behind another one to the same device. What goes elsewhere, or comes in, does not hold it up.
        for (direction, device, state, said) in [
            ("out", "b", "running", w::IS_NEXT),
            ("out", "b", "waiting", w::IS_NEXT),
            ("out", "b", "done", ""),
            ("out", "c", "running", ""),
            ("in", "b", "running", ""),
        ] {
            let mut desk = new(&takes);
            desk.all["files"] = json!({ "transfers": [
                { "id": 7, "direction": direction, "device": device, "kind": "file", "state": state }
            ] });
            assert!(
                give(desk, "b", file()) == (1, said.into(), map.clone()),
                "{direction} {device} {state}"
            );
        }
        // The window says already that it is off.
        for off in ["paused", "away"] {
            let mut desk = new(&takes);
            match off {
                "paused" => desk.all["devices"]["paused"] = json!(true),
                _ => desk.away = Some(Away::Silent),
            }
            assert!(give(desk, "b", file()) == no("", &map), "{off}");
        }
        // Some of them are on another computer.
        let mut desk = new(&takes);
        desk.give("b".into(), file(), 2);
        assert_eq!(desk.tried.len(), 1);
        assert_eq!(desk.bar.expect("it says so").text, w::not_from_here(2));
        assert_eq!(desk.said.expect("a time").1, WARNED);
    }

    #[test]
    fn a_folder_has_no_size_until_it_is_counted() {
        let tmp = std::env::temp_dir().join(format!("deskweave-sized-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).expect("created");
        std::fs::write(tmp.join("a"), "hello").expect("written");
        let all = sized(vec![tmp.join("a"), tmp.clone(), tmp.join("b")]);
        std::fs::remove_file(tmp.join("a")).expect("removed");
        std::fs::remove_dir(&tmp).expect("removed");
        let sizes: Vec<_> = all.iter().map(|file| file.1).collect();
        assert_eq!(sizes, [Some(5), None, Some(0)]);
        // Each folder gets its own, also behind a file.
        let files = ["/a", "/x", "/b", "/y"].map(PathBuf::from);
        let files: Vec<_> = files
            .into_iter()
            .zip([Some(5), None, Some(6), None])
            .collect();
        let sizes = |folders| {
            named(&files, &folders)
                .into_iter()
                .map(|f| f.1)
                .collect::<Vec<_>>()
        };
        assert_eq!(sizes(json!([4000])), [Some(5), Some(4000), Some(6), None]);
        assert_eq!(sizes(json!([1, 2])), [Some(5), Some(1), Some(6), Some(2)]);
    }

    /// A window with two devices on the map, and the middle of each.
    fn with_two() -> (App, [(f32, f32); 2]) {
        i_slint_backend_testing::init_no_event_loop();
        let app = App::new().expect("a window");
        app.window()
            .set_size(slint::LogicalSize::new(1060.0, 640.0));
        let mut desk = beside_with_files();
        desk.app = app.as_weak();
        let mut other = desk.all["devices"]["devices"][0].clone();
        other["id"] = json!("c");
        let devices = desk.all["devices"]["devices"].as_array_mut();
        devices.expect("a list").push(other);
        DESK.set(Some(desk));
        with(|desk| desk.drags = true);
        // To look for something lays it out.
        let find = i_slint_backend_testing::ElementHandle::find_by_element_id;
        assert_eq!(find(&app, "Grab::touch").count(), 3);
        let at = |id: &str| {
            let is_there = |&(x, y): &(f32, f32)| {
                aim(x, y);
                slint::platform::update_timers_and_animations();
                app.global::<Drag>().get_on() == id
            };
            let all = (0..64).flat_map(|y| (0..106).map(move |x| (x, y)));
            let mut all = all.map(|(x, y)| (x as f32 * 10.0, y as f32 * 10.0));
            all.find(is_there).expect("it is on the map")
        };
        let places = [at("b"), at("c")];
        with(|desk| desk.drags = false);
        (app, places)
    }

    fn goes_to() -> Option<(String, usize)> {
        with_dropped(|dropped| (dropped.to.clone(), dropped.files.len()))
    }

    fn gave() -> Vec<(String, usize)> {
        DESK.with_borrow(|desk| desk.as_ref().expect("a desk").gave.clone())
    }

    /// Wayland: the names may come seconds later, when something else hangs over another device.
    #[test]
    fn a_later_drag_does_not_change_who_gets_the_files() {
        use drag::Held::{Dropped, Gone, LetGo, Over};
        let (app, [b, c]) = with_two();
        let ring = || app.global::<Drag>().get_over();
        held_now(Over(Some(b)));
        assert!(ring());
        held_now(Gone);
        assert!(!ring());
        held_now(Over(Some(b)));
        held_now(LetGo);
        assert!(!ring());
        assert_eq!(goes_to(), Some(("b".into(), 0)));
        held_now(Over(Some(c)));
        slint::platform::update_timers_and_animations();
        assert_eq!(app.global::<Drag>().get_to(), "c");
        assert_eq!(goes_to(), Some(("b".into(), 0)), "it still waits");
        held_now(Dropped(vec!["/a".into()], 0));
        held_now(LetGo);
        held_now(Dropped(vec!["/b".into(), "/c".into()], 0));
        assert_eq!(gave(), [("b".into(), 1), ("c".into(), 2)]);
    }

    /// X11 and a Mac: we ask where the pointer is, and it goes on after the hand has let go.
    #[test]
    fn a_pointer_that_goes_on_does_not_change_who_gets_the_files() {
        use drag::{Hand::Holds, Hand::Up, Held::File, Held::Over};
        let (_app, [b, c]) = with_two();
        held_now(Over(None));
        saw_hand(Holds(b.0, b.1));
        saw_hand(Up);
        // Another press belongs to something else.
        saw_hand(Holds(c.0, c.1));
        held_now(File("/a".into()));
        saw_hand(Holds(c.0, c.1));
        held_now(File("/b".into()));
        assert_eq!(goes_to(), Some(("b".into(), 2)));
        // The next drag, before the time for more files is over.
        held_now(Over(None));
        assert_eq!(gave(), [("b".into(), 2)]);
        saw_hand(Holds(c.0, c.1));
        held_now(File("/c".into()));
        assert_eq!(goes_to(), Some(("c".into(), 1)));
        // One that is let go before we look: nobody knows over whom.
        held_now(Over(None));
        saw_hand(Up);
        held_now(File("/d".into()));
        assert_eq!(goes_to(), Some((String::new(), 1)));
    }

    /// The other program has died: nobody says that the drag is over.
    #[test]
    fn a_drag_without_a_hand_is_over() {
        use drag::{Hand::Holds, Hand::Up, Held::File, Held::Over};
        let (app, [b, _]) = with_two();
        held_now(Over(None));
        let over = || app.global::<Drag>().get_over();
        for _ in 0..2 * MAX_LOOKS {
            saw_hand(Holds(b.0, b.1));
        }
        assert!(over(), "somebody may take his time");
        for _ in 1..MAX_LOOKS {
            saw_hand(Up);
        }
        assert!(over(), "the files may still come");
        saw_hand(Up);
        assert!(!over());
        assert!(!DESK.with_borrow(|desk| desk.as_ref().expect("a desk").drags));
        // Too late, and nobody knows any more over whom it was.
        held_now(File("/a".into()));
        assert_eq!(goes_to(), Some((String::new(), 1)));
    }

    #[test]
    fn files_beside_every_device_go_to_the_open_or_the_only_one() {
        let device = |id: &str, gets| Device {
            id: id.into(),
            here: true,
            choices: vec![("files", if gets { Switch::On } else { Switch::Off })],
            ..Device::default()
        };
        let mut desk = beside_with_files();
        let two = [device("a", true), device("b", true)];
        assert_eq!(desk.aimed_at(&two), "");
        assert_eq!(desk.aimed_at(&[device("a", false), device("b", true)]), "b");
        assert_eq!(desk.aimed_at(&[]), "");
        desk.open = Open::Device("a".into());
        assert_eq!(desk.aimed_at(&two), "a");
        // Never another one than the open one, also if that gets nothing.
        assert_eq!(desk.aimed_at(&[device("a", false), device("b", true)]), "a");
        desk.open = Open::Settings;
        assert_eq!(desk.aimed_at(&two), "");
        assert_eq!(desk.known().drag, None);
        desk.drags = true;
        assert_eq!(desk.known().drag.as_deref(), Some("b"));
    }

    #[test]
    fn files_that_come_in_do_not_fail_without_a_word() {
        for (first, words) in [
            ("disk_full", "The disk is full"),
            // Of the daemon it is the same word as for an address.
            ("no_answer", "The files could not be fetched"),
        ] {
            let mut desk = beside();
            let mut go = |state: &str, why: &str| {
                let transfer = json!({ "id": 7, "direction": "in", "device": "b", "kind": "file",
                "state": state, "why": why, "error": "" });
                let files = json!({ "transfers": [transfer] });
                desk.take(Answers(Instant::now(), vec![("files", files)]));
                desk.bar.take().map(|bar| bar.text.to_string())
            };
            assert!(go("running", "").is_none() && go("cancelled", "").is_none());
            assert!(go("running", "").is_none());
            let says = go("failed", first).expect("it says so");
            assert!(says.contains("laptop") && says.contains(words), "{says}");
            // It may be a device that wants to be a nuisance.
            for _ in 0..2 {
                assert!(go("failed", "disk_full").is_none() && go("running", "").is_none());
            }
        }
    }

    #[test]
    fn it_asks_macos_again_until_the_permission_is_there() {
        on_the_clock(beside());
        let hear = |kvm: Value| {
            with(move |desk| desk.take(Answers(Instant::now(), vec![("kvm", kvm)])));
        };
        let looked = || DESK.with_borrow(|desk| desk.as_ref().map(|desk| desk.looked.get()));
        after(5);
        assert_eq!(looked(), Some(0));
        let missing = json!({ "why": "no_permission", "reason": "" });
        // Two answers at once do not make it ask twice.
        hear(missing.clone());
        hear(missing.clone());
        after(3);
        assert_eq!(looked(), Some(1));
        hear(missing);
        after(3);
        assert_eq!(looked(), Some(2));
        hear(json!({}));
        after(9);
        assert_eq!(looked(), Some(2));
    }

    #[test]
    fn files_that_fail_at_once_do_not_fail_without_a_word() {
        let failed = |id: u64| {
            json!({ "id": id, "direction": "in", "device": "b", "kind": "file",
                "state": "failed", "why": "disk_full" })
        };
        let hear = |desk: &mut Desk, ids: &[u64]| {
            let transfers: Vec<_> = ids.iter().map(|id| failed(*id)).collect();
            let files = json!({ "transfers": transfers });
            desk.take(Answers(Instant::now(), vec![("files", files)]));
            desk.bar.take().is_some()
        };
        let mut desk = beside();
        assert!(!hear(&mut desk, &[7]), "it was so before the window opened");
        assert!(hear(&mut desk, &[8, 7]), "it never was seen on its way");
        desk.failed.clear();
        assert!(!hear(&mut desk, &[8, 7]), "only once");
        // What went well gives way, what went wrong does not.
        desk.say(w::DONE_BUT.into());
        assert!(hear(&mut desk, &[9]));
        for (wrong, number) in [("disk_full", 10), ("not_saved", 11)] {
            desk.failed.clear();
            desk.explain(wrong, "");
            hear(&mut desk, &[number]);
            assert!(desk.failed.is_empty(), "{wrong}");
        }
        desk.hidden.push("b".into());
        assert!(!hear(&mut desk, &[12]), "\"Undo\" stands there");
        let mut desk = beside();
        assert!(!hear(&mut desk, &[]) && hear(&mut desk, &[1]), "the first");
    }

    #[test]
    fn a_stop_that_comes_too_late_is_no_mistake() {
        for (why, says) in [("not_found", false), ("silent", true)] {
            let mut desk = beside();
            desk.all["files"] = json!({ "transfers": [
                { "id": 7, "direction": "out", "state": "running", "kind": "file" }
            ] });
            desk.act(Act::Stop, "");
            let (why, text) = (why.into(), String::new());
            answer(&mut desk, Err(No { why, text }));
            assert_eq!(desk.bar.is_some(), says);
        }
    }

    #[test]
    fn what_it_says_goes_by_itself() {
        on_the_clock(beside());
        let is_there = || DESK.with_borrow(|desk| desk.as_ref().is_some_and(|d| d.bar.is_some()));
        with(|desk| desk.say(w::DONE_BUT.into()));
        after(9);
        assert!(is_there());
        // The clock of the first one does not end the second.
        with(|desk| desk.explain("disk_full", ""));
        after(20);
        assert!(is_there());
        after(11);
        assert!(!is_there());
        // While somebody asks nobody can read it, so it waits.
        with(|desk| {
            desk.explain("disk_full", "");
            desk.all["devices"]["devices"] = json!([asks("9B4F21C7")]);
        });
        after(29);
        with(|desk| desk.all["devices"]["devices"] = json!([]));
        after(29);
        assert!(is_there(), "the whole time begins when it can be read");
        with(|desk| desk.all["devices"]["devices"] = json!([asks("9B4F21C7")]));
        after(31);
        assert!(is_there());
        with(|desk| desk.act(Act::Look, "asks"));
        assert!(is_there(), "looking at who asks does not answer it");
        with(|desk| {
            desk.open = Open::Map;
            desk.all["devices"]["devices"] = json!([]);
        });
        after(31);
        assert!(!is_there());
    }

    #[test]
    fn a_warning_stays_until_it_is_read() {
        on_the_clock(beside());
        let says = || DESK.with_borrow(|desk| desk.as_ref().and_then(|d| d.known().bar));
        let unknown = |desk: &mut Desk| {
            // They differ, and the daemon ends before it has said that it refused.
            desk.open = Open::Pair(Step::Differs(other_one(), false));
            let was = Open::Pair(Step::Code(other_one(), "9B4F".into(), "21C7".into()));
            desk.entered(&was);
            let (why, text) = ("gone".into(), String::new());
            answer(desk, Err(No { why, text }));
        };
        let not_saved = |desk: &mut Desk| desk.explain("not_saved", "");
        for warn in [unknown as fn(&mut Desk), not_saved] {
            with(warn);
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
            with(|desk| desk.act(Act::None, ""));
            assert!(says().is_none());
        }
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
        let (why, text) = ("silent".into(), String::new());
        answer(&mut desk, Err(No { why, text }));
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
        let silent = || No {
            why: "silent".into(),
            text: String::new(),
        };
        desk.answered(vec![Err(silent()), Err(silent())], None, then);
        assert!(bar(&desk).text.starts_with(w::SILENT) && bar(&desk).press.of == "start");
        assert!(
            desk.hidden.is_empty(),
            "nobody knows whether it is forgotten"
        );
    }

    #[test]
    fn in_a_disk_image_it_says_only_what_to_do() {
        let mut desk = Desk::new(slint::Weak::default(), channel().0);
        desk.lose(Away::NotStarted(w::MOVE_FIRST.into()));
        assert_eq!(desk.known().name, w::THIS_COMPUTER);
        let bar = desk.known().bar.expect("a bar");
        assert_eq!((&*bar.text, &*bar.press.text), (w::MOVE_FIRST, ""));
    }

    /// The whole sentence has room only without a button: the last words are what helps.
    #[cfg(windows)]
    #[test]
    fn without_its_service_it_says_only_what_to_do() {
        let mut desk = Desk::new(slint::Weak::default(), channel().0);
        desk.lose(Away::NotStarted(w::NOT_BESIDE.into()));
        let bar = desk.known().bar.expect("a bar");
        assert_eq!((&*bar.text, &*bar.press.text), (w::NOT_BESIDE, ""));
    }

    #[test]
    fn what_went_wrong_with_files() {
        for (why, said, text) in [
            (
                "cannot_read",
                "'b c.txt': No such file",
                "b c.txt cannot be read. Is it ",
            ),
            (
                "cannot_read",
                "'Asha's photos/secret': Permission denied",
                "Asha's photos/secret cannot be read. Is it ",
            ),
            (
                "is_folder",
                "'photos' is a folder, and Phone cannot take folders",
                "This device cannot take folders. Choose the files in it.",
            ),
            (
                "cannot_read",
                "'a.txt': Le chemin d'accès est introuvable.",
                "a.txt cannot be read. Is it ",
            ),
            ("cannot_read", "something", "A file cannot be read. Is it "),
            (
                "no_answer",
                "",
                "The files were not fetched. A firewall on this computer ",
            ),
            (
                "peer_refused",
                "",
                "It was refused there. Allow it there too.",
            ),
            (
                "left_out",
                "3 left out",
                "Some files were left out. 3 left out",
            ),
            ("policy_locked", "", "Your administrator turned this off."),
        ] {
            let mut desk = desk(Step::Looking, asks(""));
            desk.explain_files(why, said);
            let bar = desk.bar.expect("it says so").text;
            assert!(bar.starts_with(text), "{bar}");
        }
    }

    #[test]
    fn a_text_is_hidden_again() {
        let mut device = asks("");
        device["paired"] = json!(true);
        device["features"] = json!({ "clipboard": "on" });
        let mut desk = desk(Step::Looking, device.clone());
        desk.open = Open::Device("b".into());
        let last = |at: u64| json!({ "last": { "kind": "text", "device": "b", "at": at } });
        desk.all["clipboard"] = last(1);
        let line = |desk: &Desk| view(&desk.known(), &desk.shown()).right.copied.remove(0);
        for by in ["the button", "another page", "another text"] {
            desk.copied = Some(("secret".into(), Instant::now()));
            assert_eq!(line(&desk).text, "secret");
            match by {
                "the button" => desk.act(Act::Copied, &line(&desk).press.of),
                "another page" => desk.entered(&Open::Map),
                _ => desk.take(Answers(Instant::now(), vec![("clipboard", last(2))])),
            }
            assert_ne!(line(&desk).text, "secret");
        }
        desk.act(Act::Copied, &line(&desk).press.of);
        assert_eq!(desk.tried, [("clipboard", json!({ "show": true }))]);

        // Paused from elsewhere, turned off for this device, or no daemon: gone, and no "Show".
        let nothing = |desk: &Desk| {
            let shown = view(&desk.known(), &desk.shown()).right.copied;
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
            desk.take(Answers(Instant::now(), vec![("devices", answer)]));
            assert!(nothing(&desk) && desk.hidden_texts > before);
            desk.take(Answers(
                Instant::now(),
                vec![("devices", json!({ "devices": [device] }))],
            ));
        }
        desk.away = Some(Away::Stopped);
        assert!(nothing(&desk));
    }

    /// `known` and `shown` are what `with` draws from, and it calls `see` before that.
    #[test]
    fn a_picture_is_here_only_while_its_page_is_open() {
        let mut device = asks("");
        device["paired"] = json!(true);
        device["features"] = json!({ "clipboard": "on" });
        let mut desk = desk(Step::Looking, device);
        let last = |n: u64| json!({ "kind": "image", "device": "b", "at": 1, "width": 9, "height": 9, "number": n });
        let small = || {
            let mut small = slint::SharedPixelBuffer::<slint::Rgb8Pixel>::new(3, 2);
            small.make_mut_slice().fill([1, 2, 3].into());
            Ok(Some(small))
        };
        let width = |desk: &Desk| {
            let part = view(&desk.known(), &desk.shown()).right;
            part.said.picture.size().width
        };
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
    fn a_picture_has_room_in_pixels_of_the_screen() {
        assert_eq!(fit(294.0, 1.0), (294, 165));
        assert_eq!(fit(294.0, 2.0), (588, 330));
        assert_eq!(fit(-86.0, 1.0).0, 0);
    }

    /// Else "just now" would stand there for ever.
    #[test]
    fn what_was_copied_has_a_time() {
        let mut device = asks("");
        device["paired"] = json!(true);
        device["features"] = json!({ "clipboard": "on" });
        let mut desk = desk(Step::Looking, device);
        let open = Open::Device("b".into());
        assert!(!tells_time(&desk.known(), &open));
        desk.all["clipboard"]["last"] = json!({ "kind": "image", "device": "b", "at": 1 });
        assert!(tells_time(&desk.known(), &open));
    }

    /// The page of a message, opened as the user opens it, with something typed.
    fn with_a_message(typed: &str) -> Desk {
        let mut desk = beside();
        let mut b = desk.all["devices"]["devices"][0].take();
        b["features"] = json!({ "notifications-receive": "on" });
        let mut c = b.clone();
        (c["id"], c["name"]) = (json!("c"), json!("phone"));
        desk.all["devices"]["devices"] = json!([c, b]);
        news(&mut desk, vec![of_c(), item("v2", "At eight?")]);
        open_the_message(&mut desk);
        desk.act(Act::Name, typed);
        desk
    }
    #[test]
    fn a_message_can_be_answered_when_its_phone_is_back() {
        let mut desk = with_a_message("");
        let phone = |desk: &mut Desk, here: bool| {
            desk.all["devices"]["devices"][1]["connected"] = json!(here);
            let mut same = item("v2", "At eight?");
            same["canReply"] = json!(here);
            news(desk, vec![same]);
        };
        phone(&mut desk, false);
        let message = desk.known().devices[1].message.clone();
        desk.open = Open::Message(message.expect("it is still there"));
        let page = seen(&desk);
        assert!(page.lines.is_empty() && page.said.problem.title == w::NOT_HERE);
        phone(&mut desk, true);
        let page = seen(&desk);
        assert_eq!(page.lines[0].name, w::YOUR_ANSWER);
        assert!(page.presses[0].text == w::SEND_IT && page.said.problem.title.is_empty());
        // Away again, maybe while somebody types: everything stays as it is.
        phone(&mut desk, false);
        let page = seen(&desk);
        assert_eq!(page.lines[0].name, w::YOUR_ANSWER);
        assert!(page.theirs.len() == 1 && page.said.problem.title.is_empty());
        // One that only tells something waits for nothing.
        let Open::Message(open) = &mut desk.open else {
            panic!("no message");
        };
        (open.can_reply, open.buttons) = (false, Vec::new());
        assert!(seen(&desk).said.problem.title.is_empty());
        // Another text is another message: it says so when something is pressed.
        let mut desk = with_a_message("");
        let Open::Message(open) = &mut desk.open else {
            panic!("no message");
        };
        open.can_reply = false;
        news(&mut desk, vec![item("v3", "At nine?")]);
        assert!(seen(&desk).lines.is_empty());
    }
    fn open_the_message(desk: &mut Desk) {
        let press = &seen(desk).messages[0].press;
        desk.act(press.act, &press.of);
    }
    fn item(version: &str, text: &str) -> Value {
        json!({ "n": 2, "version": version, "device": "b", "app": "Chat", "title": "Anna",
            "text": text, "buttons": ["Mark as read"], "canReply": true })
    }
    fn of_c() -> Value {
        json!({ "n": 3, "version": "c1", "device": "c", "app": "Chat", "title": "Bob" })
    }
    fn news(desk: &mut Desk, items: Vec<Value>) {
        let items = vec![("notifications", json!({ "items": items }))];
        desk.take(Answers(Instant::now(), items));
    }
    fn seen(desk: &Desk) -> deskweave_ui::state::Part {
        view(&desk.known(), &desk.shown()).right
    }
    fn says(desk: &Desk) -> &str {
        desk.bar.as_ref().map_or("", |bar| &bar.text)
    }
    fn no(why: &str) -> Result<Value, No> {
        Err(No {
            why: why.into(),
            text: String::new(),
        })
    }

    #[test]
    fn an_answer_goes_to_the_message_that_was_read() {
        let mut desk = with_a_message("");
        desk.act(Act::Answer, "v2 reply");
        desk.act(Act::Name, " ");
        desk.act(Act::Answer, "v2 reply");
        assert_eq!(desk.tried, [], "nothing was typed");
        // It changes while somebody types.
        desk.act(Act::Name, "yes");
        let mut late = item("v3", "At nine?");
        late["canReply"] = json!(false);
        news(&mut desk, vec![of_c(), late]);
        let page = seen(&desk);
        assert_eq!(page.said.text, "At eight?");
        assert_eq!(page.lines[0].value, "yes");
        assert_eq!(page.lines[0].press.of, page.presses[0].of);
        for press in page.theirs.iter().chain(&page.presses[..2]) {
            desk.act(press.act, &press.of);
            // The second one of a double press.
            desk.act(press.act, &press.of);
            answer(&mut desk, no("silent"));
            assert!(says(&desk).starts_with(answers::explain("silent", "").title.as_str()));
        }
        desk.act(Act::Answer, "v3 reply");
        let command = |args| ("notifications", args);
        let expected = [
            command(json!({ "action": { "n": 2, "version": "v2", "button": 1 } })),
            command(json!({ "reply": { "n": 2, "version": "v2", "text": "yes" } })),
            command(json!({ "dismiss": { "n": 2, "version": "v2" } })),
        ];
        assert_eq!(desk.tried, expected);
        // Too late: the new one is there, with what was typed.
        desk.act(Act::Answer, "v2 reply");
        answer(&mut desk, no("bad_state"));
        let page = seen(&desk);
        assert_eq!((&*page.said.text, says(&desk)), ("At nine?", w::CHANGED));
        assert_eq!(page.lines[0].value, "yes");
        // Even if it takes no answer yet: else nothing could send what was typed.
        assert_eq!(page.presses[0].of, "v3 reply");
        desk.act(Act::Answer, "v3 reply");
        answer(&mut desk, Ok(json!({})));
        assert!(desk.open == Open::Device("b".into()));
        assert_eq!(says(&desk), w::ANSWERED);
    }

    #[test]
    fn an_answer_waits_until_the_phone_is_back() {
        let mut desk = with_a_message("yes");
        let mut late = item("v2", "At eight?");
        late["canReply"] = json!(false);
        news(&mut desk, vec![late]);
        for (is_here, word) in [
            (false, answers::explain("not_connected", "").title),
            (true, w::NOT_NOW.into()),
        ] {
            desk.all["devices"]["devices"][1]["connected"] = json!(is_here);
            desk.act(Act::Answer, "v2 reply");
            answer(&mut desk, no("bad_state"));
            assert!(says(&desk).starts_with(word.as_str()), "{}", says(&desk));
            let page = seen(&desk);
            assert_eq!(
                (&*page.said.text, &*page.lines[0].value),
                ("At eight?", "yes")
            );
            assert_eq!(page.presses[0].of, "v2 reply");
        }
        assert_eq!(desk.tried.len(), 2, "each press is tried");
    }

    #[test]
    fn an_answer_never_stands_under_another_chat() {
        let another = |key: &str, value: &str| {
            let mut another = item("v9", "Another text");
            another[key] = json!(value);
            vec![another]
        };
        for items in [
            another("title", "Bob"),
            another("app", "Mail"),
            another("device", "c"),
            another("n", "none"),
            vec![],
        ] {
            for why in ["bad_state", "not_found"] {
                let mut desk = with_a_message("yes");
                news(&mut desk, items.clone());
                desk.act(Act::Answer, "v2 reply");
                answer(&mut desk, no(why));
                let page = seen(&desk);
                assert_eq!((&*page.said.title, &*page.said.text), (w::IS_GONE, ""));
                assert_eq!(page.lines[0].value, "yes");
                assert!(page.lines[0].press.act != Act::Answer && page.theirs.is_empty());
                assert_eq!(page.presses.len(), 1, "only the way back");
            }
        }
        // Without a title of its own only the version says which chat it is.
        for app in ["Chat", ""] {
            let untitled = |version: &str| {
                let mut it = item(version, "Another text");
                (it["title"], it["app"]) = (json!(""), json!(app));
                vec![it]
            };
            for (version, is_gone) in [("v2", false), ("v9", true)] {
                let mut desk = with_a_message("");
                news(&mut desk, untitled("v2"));
                desk.act(Act::Open, "b");
                open_the_message(&mut desk);
                desk.act(Act::Name, "yes");
                news(&mut desk, untitled(version));
                desk.act(Act::Answer, "v2 reply");
                answer(&mut desk, no("bad_state"));
                assert_eq!(seen(&desk).said.title == w::IS_GONE, is_gone, "{app}");
            }
        }
    }

    #[test]
    fn what_is_typed_outlives_a_press() {
        let left = |typed: &str, press: &str, later: &str, items: Vec<Value>| {
            let mut desk = with_a_message(typed);
            desk.act(Act::Answer, press);
            desk.act(Act::Name, later);
            news(&mut desk, items);
            answer(&mut desk, Ok(json!({})));
            let line = seen(&desk).lines.first().map(|line| line.value.to_string());
            let title = seen(&desk).said.title.to_string();
            (title, line, says(&desk).to_owned())
        };
        let there = || vec![item("v2", "At eight?")];
        let page = |title: &str, line: &str, says: &str| {
            (title.to_owned(), Some(line.to_owned()), says.to_owned())
        };
        assert_eq!(
            left("ye", "v2 1", "ye", there()),
            page("Anna", "ye", w::DONE_BUT)
        );
        assert_eq!(
            left("ye", "v2 dismiss", "ye", vec![]),
            page(w::IS_GONE, "ye", "")
        );
        let more = left("yes", "v2 reply", "yes, at", there());
        assert_eq!(more, page("Anna", "yes, at", w::ANSWERED));
        assert_eq!(
            left("", "v2 dismiss", "", vec![]),
            ("laptop".into(), None, String::new())
        );
    }

    #[test]
    fn a_late_answer_changes_no_other_message() {
        let mut desk = with_a_message("yes");
        desk.act(Act::Answer, "v2 reply");
        desk.act(Act::Open, "c");
        open_the_message(&mut desk);
        assert_eq!(seen(&desk).said.title, "Bob");
        answer(&mut desk, Ok(json!({})));
        assert_eq!(seen(&desk).said.title, "Bob");
    }

    #[test]
    fn no_message_without_the_switch() {
        let off = |desk: &mut Desk, change: fn(&mut Value)| {
            let mut devices = desk.all["devices"].clone();
            change(&mut devices);
            desk.take(Answers(Instant::now(), vec![("devices", devices)]));
        };
        for change in [
            (|all| all["devices"][1]["features"]["notifications-receive"] = json!("off"))
                as fn(&mut Value),
            |all| all["devices"][1]["features"]["notifications-receive"] = json!("locked"),
            |all| all["devices"][1]["features"]["notifications-receive"] = json!("not-built"),
            |all| all["paused"] = json!(true),
        ] {
            let mut desk = with_a_message("ye");
            off(&mut desk, change);
            assert!(!desk.all["notifications"].to_string().contains("Anna"));
            assert!(desk.open == Open::Device("b".into()));
            assert_eq!(says(&desk), w::CHANGED);
        }
        let mut desk = with_a_message("ye");
        off(&mut desk, |_| {});
        assert!(matches!(desk.open, Open::Message(_)));
        desk.lose(Away::Stopped);
        assert!(!desk.all.to_string().contains("Anna"));
        assert_eq!(seen(&desk).lines[0].value, "ye");
    }

    #[test]
    fn a_message_is_safe_to_show() {
        let mut desk = with_a_message("");
        let mut bad = item("v2", "one\n\u{202e}two\u{2028}\u{7}\n\nthree");
        bad["title"] = json!("\u{202e}Anna");
        bad["app"] = json!("\u{202e}Chat");
        bad["buttons"] = json!(["\u{202e}Back", "“\u{202e}”", "“Send”"]);
        bad["canReply"] = json!(false);
        news(&mut desk, vec![bad]);
        desk.act(Act::Open, "b");
        open_the_message(&mut desk);
        let page = seen(&desk);
        assert_eq!(page.said.title, "Anna");
        assert_eq!(page.said.text, "one\ntwo  \n\nthree");
        assert_eq!(page.said.from, w::from("Chat", "laptop"));
        let theirs: Vec<_> = page.theirs.iter().map(|b| (&*b.text, &*b.of)).collect();
        let (back, send) = (w::stranger("Back"), w::stranger("Send"));
        assert_eq!(theirs, [(&*back, "v2 1"), (&*send, "v2 3")]);
        assert!(
            page.lines.is_empty() && page.presses.len() == 2,
            "it takes no answer"
        );
        let empty = json!({ "n": 2, "device": "b", "app": "\u{202e}Chat", "title": "\u{3164}" });
        let all = json!({ "notifications": { "items": [empty] } });
        let message = answers::message(&all, |_| true).unwrap();
        assert_eq!((&*message.title, &*message.text), ("Chat", ""));
    }

    #[test]
    fn a_second_switch_while_the_link_starts_again() {
        let mut device = asks("");
        (device["paired"], device["offers"]) = (json!(true), json!(["clipboard", "files"]));
        device["features"] = json!({ "clipboard": "on", "files-send": "on" });
        device["theyAllow"] = json!(["clipboard"]);
        let mut desk = desk(Step::Looking, device);
        desk.open = Open::Device("b".into());
        desk.act(Act::Choice, "files off");
        let choices = &desk.known().devices[0].choices;
        assert!(choices.contains(&("files", Switch::Stopping)));
        let there = &mut desk.all["devices"]["devices"][0];
        (there["connected"], there["theyAllow"]) = (json!(false), Value::Null);
        desk.act(Act::Choice, "clipboard off");
        desk.busy.remove(0);
        assert!(desk.known().devices[0].here, "nothing flickers");
    }

    #[test]
    fn damaged_settings_name_their_file() {
        let mut desk = desk(Step::Looking, json!({}));
        desk.open = Open::Settings;
        assert!(desk.known().bar.is_none());
        desk.all["status"]["settings_unread"] = json!("/home/ann/config.json");
        let bar = desk.known().bar.expect("a line");
        assert!(bar.text.ends_with(": /home/ann/config.json") && bar.press.of == "restart");
        desk.open = Open::Pair(Step::Looking);
        assert!(
            desk.known().bar.is_none(),
            "not in the middle of connecting"
        );
    }

    #[test]
    fn a_new_name_waits_for_the_files() {
        let mut desk = desk(Step::Looking, json!({}));
        desk.open = Open::Settings;
        desk.all["settings"] = json!({ "name": "desk", "newName": "Studio" });
        let bar = desk.known().bar.expect("a line");
        assert_eq!((&*bar.text, &*bar.press.of), (w::NEW_NAME, "restart"));
        desk.all["files"] = json!({ "transfers": [{ "direction": "in", "state": "running" }] });
        let bar = desk.known().bar.expect("a line");
        assert!(
            bar.text.ends_with(w::FILES_FIRST) && bar.press == answers::press("", Act::None, "")
        );
        assert_eq!(desk.known().name, "desk", "others still see this one");
        // Everything else is more important.
        desk.all["devices"]["devices"] = json!([asks("9B4F21C7")]);
        let press = |desk: &Desk| view(&desk.known(), &desk.shown()).bar.press.act;
        assert_eq!(press(&desk), Act::Look, "somebody asks");
        let mut device = asks("");
        device["paired"] = json!(true);
        let gone = answers::known(&json!({ "devices": { "devices": [device] } }), 0);
        desk.all["status"]["addresses"] = json!([]);
        desk.all["devices"]["devices"] = json!([{ "id": "b", "name": "b", "paired": true }]);
        let text = view(&desk.known(), &desk.shown()).bar.text;
        assert_eq!(text, w::NO_NETWORK, "nobody is there");
        desk.undo = Some(Undo::Forgot(gone.devices[0].clone().into()));
        assert_eq!(press(&desk), Act::Undo);
        desk.undo = None;
        desk.all["devices"]["paused"] = json!(true);
        assert_eq!(press(&desk), Act::Resume);
    }

    #[test]
    fn a_lost_connection_can_be_put_away_until_the_next_one() {
        let mut device = asks("");
        (device["paired"], device["features"]) = (json!(true), json!({ "kvm-send": "on" }));
        device["offers"] = json!(["control"]);
        let mut desk = desk(Step::Looking, device);
        desk.open = Open::Device("b".into());
        let end = |at: u64| json!({ "lastEnd": { "why": "lost", "device": "b", "at": at } });
        let now = UNIX_EPOCH.elapsed().expect("a clock").as_secs();
        desk.all["kvm"] = end(now - 1);
        let problem = |desk: &Desk| desk.known().devices[0].problem.clone();
        let press = problem(&desk).expect("it was lost").press;
        desk.act(press.act, &press.of);
        assert!(problem(&desk).is_none());
        desk.all["kvm"] = end(now);
        assert!(problem(&desk).is_some());
        desk.away = Some(Away::Stopped);
        assert!(problem(&desk).is_none(), "the reason is not over there");
        let view = view(&desk.known(), &desk.shown());
        assert!(view.devices.iter().chain(&view.shelf).all(|d| !d.gone));
    }

    #[test]
    fn a_second_move_starts_from_the_first_one() {
        let computer = |id: &str| json!({ "id": id, "name": id, "type": "laptop", "paired": true, "connected": true });
        let mut desk = desk(Step::Looking, computer("b"));
        let devices = desk.all["devices"]["devices"].as_array_mut();
        devices.expect("a list").push(computer("c"));
        desk.open = Open::Map;
        desk.put("b", Place::Left);
        // What the daemon still said before it heard of that.
        let old = vec![("kvm", json!({ "neighbours": {} }))];
        desk.take(Answers(Instant::now(), old));
        desk.put("c", Place::Right);
        let places = json!({ "places": { "left": "b", "right": "c" } });
        assert_eq!(desk.tried[1], ("kvm", places));
    }

    #[test]
    fn the_rest_can_be_sent_once() {
        let mut device = asks("");
        (device["paired"], device["offers"]) = (json!(true), json!(["files"]));
        device["features"] = json!({ "files-send": "on" });
        for ending in ["cancelled", "failed", "the daemon is gone"] {
            let mut desk = desk(Step::Looking, device.clone());
            desk.open = Open::Device("b".into());
            desk.sent = vec![Sent {
                number: Some(json!(7)),
                to: "b".into(),
                files: ["/x/a", "/x/b", "/x/c"]
                    .map(|path| (path.into(), Some(5)))
                    .into(),
                stopped: false,
            }];
            let files = json!({ "transfers": [{ "id": 7, "state": ending, "filesDone": 1 }] });
            desk.take(Answers(Instant::now(), vec![("files", files)]));
            if desk.sent[0].number.is_some() {
                let transfer = desk.all["files"]["transfers"][0].clone();
                desk.sent = vec![desk.sent.remove(0).rest(&transfer).expect("two are left")];
            }
            let part = view(&desk.known(), &desk.shown()).right;
            assert_eq!(part.files.len(), 2);
            assert_eq!(part.said.running, w::not_sent(2));
            for _ in 0..2 {
                desk.act(part.said.stop.act, &part.said.stop.of);
            }
            let rest = json!({ "id": "b", "paths": ["/x/b", "/x/c"] });
            assert_eq!(desk.tried, [("send", rest)]);
        }
    }

    #[test]
    fn a_yes_counts_only_for_the_one_that_was_shown() {
        let mut desk = desk(Step::Looking, asks("9B4F21C7"));
        desk.follow();
        let first = yes(&desk);
        let other = &mut desk.all["devices"]["devices"][0];
        (other["id"], other["verification"]) = (json!("c"), json!("00000000"));
        desk.follow();
        desk.follow();
        desk.turned -= READ;
        desk.act(Act::Same, &first);
        assert!(matches!(&desk.open, Open::Pair(Step::Code(it, ..)) if it.id == "c"));
    }

    #[test]
    fn after_no_answer_the_same_computer_is_offered_again() {
        let device = |id: &str| {
            json!({ "id": id, "name": id, "type": "laptop", "paired": false, "connected": true,
                "pair_state": "not_paired" })
        };
        let no = Step::Stopped(other_one(), "".into(), "".into(), None);
        let sure = Step::Differs(other_one(), true);
        let waiting = Step::Waiting(other_one(), 1.0);
        for (step, next) in [(no, "b"), (waiting, "b"), (sure, "a")] {
            let mut desk = desk(step, device("a"));
            let devices = desk.all["devices"]["devices"].as_array_mut();
            devices.expect("a list").push(device("b"));
            desk.look("b".into(), "");
            desk.follow();
            assert!(matches!(&desk.open, Open::Pair(Step::Found(it)) if it.id == next));
        }
    }

    #[test]
    fn looking_again_goes_through_all_computers() {
        let device = |id: &str, kind: &str| {
            json!({ "id": id, "name": id, "type": kind, "paired": false, "connected": true,
                "pair_state": "not_paired" })
        };
        let mut desk = desk(Step::Looking, device("phone", "phone"));
        desk.follow();
        assert!(desk.open == Open::Pair(Step::Looking));
        for id in ["a", "b"] {
            let devices = desk.all["devices"]["devices"].as_array_mut();
            devices.expect("a list").push(device(id, "laptop"));
        }
        for id in ["a", "b", "a", "b"] {
            desk.look(opened(&desk.open), "");
            desk.follow();
            assert!(matches!(&desk.open, Open::Pair(Step::Found(it)) if it.id == id));
        }
        // One goes. The other one does not come back at once: it was not the right one.
        let devices = desk.all["devices"]["devices"].as_array_mut();
        devices.expect("a list").retain(|d| d["id"] != "a");
        desk.look("b".into(), "");
        desk.follow();
        assert!(desk.open == Open::Pair(Step::Looking));
        assert_eq!(desk.other_than.as_deref(), Some("b"));
        desk.no_other("b");
        assert!(matches!(&desk.open, Open::Pair(Step::Found(it)) if it.id == "b"));
        assert_eq!(desk.known().bar.expect("a word").text, w::NO_OTHER);
        // It went meanwhile: nothing is shown that is not there.
        desk.open = Open::Pair(Step::Looking);
        desk.no_other("a");
        assert!(desk.open == Open::Pair(Step::Looking));
    }

    /// The link starts again after a change; until then nothing flickers.
    #[test]
    fn a_switch_keeps_the_device_here() {
        let device = json!({ "id": "b", "name": "laptop", "type": "laptop", "paired": true,
            "connected": false, "offers": ["files"], "features": { "files-send": "on" } });
        let mut desk = desk(Step::Add, device);
        let busy = |until| Busy {
            off: false,
            id: "b".into(),
            word: "files".into(),
            they: json!(["files-send"]),
            until,
        };
        assert!(!desk.known().devices[0].here);
        desk.busy = vec![busy(None)];
        assert!(desk.known().devices[0].here);
        assert_eq!(desk.known().devices[0].choices[0].1, Switch::Working);
        desk.busy = vec![busy(Some(Instant::now()))];
        assert!(desk.known().devices[0].here);
        assert_eq!(desk.known().devices[0].choices[0].1, Switch::On);
        desk.away = Some(Away::Stopped);
        assert!(!desk.known().devices[0].here);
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
