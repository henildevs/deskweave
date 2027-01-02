// SPDX-License-Identifier: GPL-3.0-only
//! What the window shows, made from what is known and what is open. Plain data: the types from the
//! `.slint` files used here are structs and words without any drawing.
pub use crate::walk::{Other, Step, Walk};
use crate::walk::{Scene, Way, scene};
use crate::words as w;
pub use crate::{
    Act, Course, Device as Screen, File, Kind, Line, LineKind, Page, Place, Press, Problem,
};
pub use crate::{Part as Said, Switch, Theme, Tone};
use std::mem::discriminant;

/// In the order of `words::PLACES`.
pub const PLACES: [Place; 5] = [
    Place::Left,
    Place::Right,
    Place::Above,
    Place::Below,
    Place::Nowhere,
];
/// The colours to choose from, in the order in which they are drawn.
pub const COLOURS: [Tone; 6] = [
    Tone::Coral,
    Tone::Leaf,
    Tone::Sky,
    Tone::Sand,
    Tone::Plum,
    Tone::Slate,
];
pub const THEMES: [Theme; 3] = [Theme::System, Theme::Light, Theme::Dark];

/// Everything that is known.
#[derive(Clone, Default)]
pub struct Known {
    pub name: String,
    /// The colour of this computer.
    pub tone: Tone,
    /// What paired devices have, and this computer cannot take.
    pub taken: Vec<Tone>,
    /// Another name, from the next start on.
    pub new_name: Option<String>,
    pub address: String,
    pub folder: String,
    /// Files are not built in, or the administrator does not allow them.
    pub no_files: bool,
    pub theme: Theme,
    /// `None`: this Deskweave does not have it.
    pub at_login: Option<bool>,
    /// This desktop starts nothing at login without a line in its own settings.
    pub login_line: Option<LoginLine>,
    pub icon: Option<bool>,
    /// A pop-up when a computer goes or is back.
    pub arrivals: Option<bool>,
    /// The icon is on, but nothing on this desktop shows it.
    pub no_panel: bool,
    /// Or the program that shows it on a Mac is not there, or broke.
    pub icon_broke: bool,
    pub paused: bool,
    /// The desktop may show that something is shared, but nobody uses it now. Those who may, and are here.
    pub ready: Option<Vec<String>>,
    /// The desktop lets Weave wait at the edges all the time, also while nobody is here. Before GNOME 48.
    pub waits_at_edge: bool,
    /// This computer has no address in a local network, and nobody is connected.
    pub no_network: bool,
    /// Deskweave does not run, or does not answer.
    pub away: bool,
    /// This computer can control others. If not, nothing speaks of its keys, and "Try it" begins there.
    pub controls: bool,
    /// Scroll Lock keeps the pointer where it is.
    pub locked: bool,
    /// Connecting: with whom, and how far it is.
    pub walk: Walk,
    /// The one thing that Your desk still asks.
    pub note: Note,
    /// The names of those that look for this computer.
    pub looking: Vec<String>,
    pub devices: Vec<Device>,
    /// What the open device has copied last, if it is a picture and here.
    pub picture: slint::Image,
    /// The device that has the pointer. Empty: it is here.
    pub pointer: String,
    /// The device that controls this computer. Empty: none does.
    pub driven: String,
    pub sending: Option<Sending>,
    /// Files hang over the window. They go to this one if they are let go beside all devices. Empty: to none.
    pub drag: Option<String>,
    /// Files that wait, or did not all arrive. At most one for each device.
    pub early: Vec<Early>,
    pub sight: Option<Sight>,
    /// On the page of whom something is said about the last one, and what.
    pub ended: Option<(String, Problem)>,
    /// Somebody wants to close the app, and nothing else says that this screen is seen.
    pub leaves: bool,
    /// Files come or go, or wait. To quit or to turn all off stops them.
    pub files_move: bool,
    /// What this window can still take back.
    pub undo: Option<Undo>,
    /// A computer that had looked at this screen ended the pair. It stays until somebody has read it.
    pub gone: Option<Problem>,
    /// Something about all of it is wrong. It wins over everything else that wants to stand there.
    pub bar: Option<Problem>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LoginLine {
    pub desktop: &'static str,
    /// `None`: a path in it has a character that would break it.
    pub line: Option<String>,
    /// Just now.
    pub copied: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Note {
    #[default]
    Nobody,
    /// Nothing is shared with this one, or it needs a permission of the system.
    Nothing(String),
    Waits(String),
    /// Whether it starts when the user logs in.
    Login,
}

/// Somebody looks at a screen, or wants to. There is one at a time.
#[derive(Clone, Debug, PartialEq)]
pub struct Sight {
    pub number: u64,
    /// The ID of the other computer.
    pub device: String,
    /// It sees this screen. Else this computer looks at that one.
    pub shows: bool,
    pub stage: Stage,
    /// Its name when somebody here said yes. Empty: it is not known.
    pub name: String,
    /// The time on the clock when somebody here said yes. Empty: it is not known.
    pub since: String,
    /// So many screens here it can choose from.
    pub screens: u64,
    /// No icon says that this screen is seen, so the app has to stay.
    pub leave_open: bool,
}

impl Sight {
    /// A press counts only for the session that it was shown for. Each computer counts its own ones.
    fn press(&self, text: &str, what: &str) -> Press {
        let of = format!("{what} {} {}", self.number, self.device);
        on(&of, press(text, Act::Sight))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Somebody has to answer.
    Asks,
    Begins,
    On,
}

/// Something that has to be answered before anything else. It stands over the page.
#[derive(Default)]
pub struct Question {
    pub title: String,
    pub text: String,
    pub presses: Vec<Press>,
}

#[derive(Clone, Default)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub tone: Tone,
    /// It told us this colour, so it is changed only over there.
    pub own_tone: bool,
    pub kind: Kind,
    pub place: Place,
    pub here: bool,
    /// The words of `offers`, and how each of them stands.
    pub choices: Vec<(&'static str, Switch)>,
    /// Of those with a half for each way, which of them go.
    pub ways: [(&'static str, Way); 2],
    /// It takes whole folders, too.
    pub folders: bool,
    pub added: String,
    pub last: String,
    /// The emergency keys ended it, and nothing was turned on again since.
    pub emergency: bool,
    /// What is wrong with this one.
    pub problem: Option<Problem>,
    /// What of that keeps the mouse from going over, or is about it. While connecting nothing else is said.
    pub stops: Option<Problem>,
    /// It has no place here, but a computer over there knows one. Only its page says so.
    pub offer: Option<Problem>,
    /// Where somebody at the other one has put this one, seen from here.
    pub told: Place,
    /// It sees this screen without a question.
    pub always_sees: bool,
    /// When it saw this screen last, such as "today at 10:38". Empty: never.
    pub last_look: String,
    /// It cannot be told where it stands.
    pub older: bool,
    /// One of the two is a Mac, and the other is not. An older version does not say it.
    pub other_system: bool,
    /// The last files that came from it.
    pub received: Vec<Line>,
    /// The folder where files from it are saved. Empty if it may send none now.
    pub saves: String,
    /// What has just come. It is not in `received` yet.
    pub arrived: Vec<Line>,
    /// The same in a few words, for the map.
    pub came: String,
    /// The same for this computer. Only of the newest.
    pub landed: Option<Landed>,
    pub message: Option<Message>,
    /// What was copied last, if it came from there.
    pub copied: Vec<Line>,
}

impl Device {
    /// Files can be sent to it now.
    pub fn gets(&self) -> bool {
        self.here && self.sends()
    }
    fn sends(&self) -> bool {
        self.choices.contains(&("files", Switch::On)) && self.way("files") != Way::From
    }
    pub fn way(&self, word: &str) -> Way {
        let way = self.ways.iter().find(|way| way.0 == word);
        way.map_or(Way::Both, |way| way.1)
    }
}

/// What has just come, as this computer says it.
#[derive(Clone, Default)]
pub struct Landed {
    pub line: String,
    pub is_folder: bool,
    /// Shows it in its folder.
    pub press: Press,
}

#[derive(Clone, Default)]
pub struct Sending {
    pub to: String,
    /// Of its transfer.
    pub number: String,
    /// The name of each, and its size in bytes. A folder has none until it is counted.
    pub files: Vec<(String, Option<u64>)>,
    /// So many of them are there.
    pub done: usize,
    /// How much of all files together is there, from 0 to 1.
    pub part: f32,
    /// It comes from there.
    pub incoming: bool,
    /// The time that is left, or why there is none.
    pub how: String,
    /// It began just now. What is over in a moment is told only at its end.
    pub is_new: bool,
}

/// Files to or from a device that do not move: they wait, or it ended before all were there.
#[derive(Clone, Default)]
pub struct Early {
    /// The ID of the device.
    pub of: String,
    /// What happened, and how far it came. The first can be empty.
    pub lines: [String; 2],
    /// It has ended: no more comes by itself.
    pub is_over: bool,
    /// All of it went there. `true`: the other one has said that it is there.
    pub done: Option<bool>,
    /// It is one folder.
    pub is_folder: bool,
    /// For the page: the reason, or what happens next.
    pub why: String,
    /// What is still to be sent, as in [`Sending`]. Empty if they come from there, or were not sent by the app.
    pub files: Vec<(String, Option<u64>)>,
    /// To stop it, or to send the rest.
    pub press: Press,
}

#[derive(Clone)]
pub enum Undo {
    /// What happened, and the devices as they were.
    Moved(String, Vec<Device>),
    /// It is forgotten only when this is over.
    Forgot(Box<Device>),
}

/// A notification of another device.
#[derive(Clone, PartialEq, Default)]
pub struct Message {
    pub device: String,
    pub n: u64,
    /// Another one if anything of it changes.
    /// None if the message is gone.
    pub version: String,
    pub app: String,
    pub title: String,
    pub text: String,
    pub buttons: Vec<String>,
    pub can_reply: bool,
    /// The answer, so far.
    pub typed: String,
    /// A press of its page is on its way.
    pub busy: bool,
}

/// What the user looks at. A `String` is the ID of a device.
#[derive(Clone, PartialEq, Default)]
pub enum Open {
    #[default]
    Map,
    Device(String),
    Edit(String),
    Forget(String),
    /// As it was when it was opened: an answer goes to what was read.
    Message(Message),
    Settings,
    Keys,
    Pair(Step),
}

impl Open {
    /// The ID of the device whose page it is.
    pub fn device(&self) -> Option<&str> {
        match self {
            Self::Device(id)
            | Self::Edit(id)
            | Self::Forget(id)
            | Self::Message(Message { device: id, .. }) => Some(id),
            _ => None,
        }
    }
}

#[derive(Default)]
pub struct Part {
    pub said: Said,
    pub lines: Vec<Line>,
    pub messages: Vec<Line>,
    pub copied: Vec<Line>,
    /// What was copied last, if it can be seen.
    pub picture: slint::Image,
    pub received: Vec<Line>,
    pub arrived: Vec<Line>,
    pub files: Vec<File>,
    /// The buttons that a message brought along.
    pub theirs: Vec<Press>,
    pub presses: Vec<Press>,
}

#[derive(Default)]
pub struct View {
    pub page: Page,
    /// Another one means that the page has turned: another page, step, device or question.
    pub turn: String,
    /// Another one means that only the buttons are others: the page stays, and what was meant for the ones before does nothing.
    pub row: String,
    pub devices: Vec<Screen>,
    pub shelf: Vec<Screen>,
    pub said: String,
    pub bar: Problem,
    /// Who looks, where no page of a device says it.
    pub sight: Problem,
    pub question: Question,
    /// The line at the bottom of Your desk.
    pub note: String,
    pub notes: Vec<Press>,
    /// Somebody stands below this computer, where that line would be.
    pub is_under: bool,
    /// Who stands above this computer, and who below it, has a second line below its name.
    pub is_long: [bool; 2],
    /// What the button for one more computer says while one looks for this one. Empty: only its sign.
    pub offer: String,
    /// Nothing else on Your desk is as important.
    pub is_first: bool,
    pub can_edit: bool,
    /// To which side of this computer the map is heavier: 1 is right or down, -1 left or up.
    pub leans: (i32, i32),
    /// Computers can be pulled to a place.
    pub can_place: bool,
    /// Another device can be connected.
    pub can_add: bool,
    /// How much of the files is there, from 0 to 1, if a screen shows it, and how long the rest takes.
    pub sent: Option<f32>,
    pub drag: Option<String>,
    pub remains: String,
    /// The side.
    pub right: Part,
    /// The page of connecting.
    pub scene: Scene,
}

pub fn view(known: &Known, open: &Open) -> View {
    let mut view = page(known, open);
    view.question = known.question();
    // Unless it stands on the page.
    if view.right.said.sight.title.is_empty() {
        view.sight = known.sight_says();
    }
    view.can_place = known.controls && !known.paused && !known.away;
    view.can_add = !known.away;
    let is_said = |line: &Problem| !line.title.is_empty() || !line.text.is_empty();
    let is_quiet = *open == Open::Map && !is_said(&view.bar) && !is_said(&view.sight);
    if is_quiet {
        (view.note, view.notes) = bottom(&known.note);
    }
    view.is_under = known.devices.iter().any(|d| d.place == Place::Below);
    view.is_long = [Place::Above, Place::Below].map(|place| {
        let mut devices = view.devices.iter();
        devices.any(|d| d.place == place && !d.more.is_empty())
    });
    view.offer = match &known.looking[..] {
        [] => String::new(),
        [name] if name.chars().count() < 16 => w::connect(name),
        _ => w::ADD.into(),
    };
    view.is_first = is_quiet && view.note.is_empty() && !known.devices.is_empty();
    let at = match (open, open.device()) {
        (Open::Pair(step), _) => {
            let Walk { other, number, .. } = &known.walk;
            let shows = number.shows.is_some();
            format!("{step:?} {} {:?} {shows}", other.id, number.stopped)
        }
        (_, Some(id)) => format!("{:?} {id}", discriminant(open)),
        _ => format!("{:?}", discriminant(open)),
    };
    // Without the problem another button moves up to where its own one was.
    let right = &view.right.said;
    let (problem, sight) = (&right.problem.title, &right.sight.title);
    view.turn = format!("{:?} {at} {problem} {sight}", view.page);
    for press in (view.question.presses.iter())
        .chain(&view.right.theirs)
        .chain(&view.right.presses)
    {
        view.turn += &format!(" {:?} {}", press.act, press.of);
    }
    for press in view.scene.presses.iter().filter(|_| !view.scene.waits) {
        view.row += &format!(" {:?} {}", press.act, press.of);
    }
    view
}

fn bottom(note: &Note) -> (String, Vec<Press>) {
    let (text, presses) = match note {
        Note::Nobody => return Default::default(),
        Note::Nothing(id) => (w::NOTHING_SHARED, vec![on(id, main(w::CHOOSE, Act::Open))]),
        Note::Waits(id) => (
            w::NEEDS_ACCESS,
            vec![on(id, main(w::walk::GO_ON, Act::Allow))],
        ),
        Note::Login => {
            let yes = on("yes", main(w::YES, Act::Login));
            (
                w::START_AT_LOGIN,
                vec![yes, on("no", press(w::NO, Act::Login))],
            )
        }
    };
    (text.into(), presses)
}

/// A page of connecting. Nothing lies over it: a line about all of it takes the place of its words.
fn over(known: &Known, step: Step) -> Scene {
    let mut scene = scene(known, step);
    let is_off = known.paused && known.bar.is_none();
    let line = known.bar();
    // A pair that is being made goes first. The note is there again after it.
    let is_note = known.is_note(&line) && matches!(step, Step::Open | Step::Nothing);
    // The first page itself says why nothing runs, and the one without a network says that.
    if step == Step::First || known.bar.is_none() && !is_off && !is_note {
        return scene;
    }
    let is_main = !line.press.text.is_empty();
    // While files move, the button is not there, and the page stays as it is. UPDATED never has one.
    let is_whole = is_main || line.text == w::UPDATED;
    let own = if is_note {
        Some((w::WAS_REMOVED, line.text.to_string()))
    } else {
        is_whole.then(|| w::on_a_page(&line.text)).flatten()
    };
    if let Some((title, text)) = own {
        (scene.title, scene.text) = (title.into(), text);
        if is_main {
            // They belong to the title of before. An address that was half typed is lost.
            (scene.field, scene.arrow) = (None, -1);
            scene.shared.clear();
            scene.signs.clear();
        }
    } else {
        // A short message with "OK", too: beside it the page can be used.
        scene.text = match (line.title.is_empty(), line.text.is_empty()) {
            (true, _) => line.text.into(),
            (_, true) => line.title.into(),
            _ => format!("{}. {}", line.title, line.text),
        };
    }
    if is_main {
        // The only coloured one. Of the others only the way back stays.
        let is_back = |press: &Press| press.text == w::walk::BACK && !scene.waits;
        scene.presses.retain(is_back);
        let press = Press {
            main: true,
            ..line.press
        };
        scene.presses.insert(0, press);
        scene.waits = false;
    }
    scene
}

/// This computer on the map.
fn here(known: &Known, opened: Option<&Device>, me: bool) -> Screen {
    let driver = known.driver();
    let ours = known.our_problem().map(|(_, problem)| problem);
    // Where the pointer is, the page of that device says it.
    let way_back = known
        .device(&known.pointer)
        .filter(|there| opened.is_none_or(|open| open.id != there.id) && !known.paused)
        .and_then(|there| back(there.place));
    let is_locked = known.is_locked();
    let way = known.on_the_way();
    let shown = way.filter(|way| way.1).map(|way| way.0);
    let landed = known.landed();
    let line = match (driver, ours, way_back) {
        (Some(it), ..) => w::used_by(&it.name),
        // Nothing stands before the way back but the reason why there is none.
        (.., Some(_)) if is_locked => w::short(w::LOCKED).into(),
        (.., Some(edge)) => w::come_back(edge),
        (_, Some(problem), _) => w::short(&problem.title).into(),
        _ if shown.is_some() => String::new(),
        _ => landed.map_or(this_one(known), |(_, it)| &it.line).into(),
    };
    let has_room = !line.is_empty() && known.devices.iter().all(|d| d.place != Place::Below);
    Screen {
        more: shown
            .filter(|_| has_room)
            .map(|it| it.how.as_str().into())
            .unwrap_or_default(),
        moving: shown.is_some(),
        sign: match (way, landed) {
            (Some(way), _) => sign(way.0.incoming),
            (_, Some((_, it))) if it.is_folder => "folder",
            (_, Some(_)) => "files",
            _ => "",
        }
        .into(),
        there: landed.is_some(),
        news: landed.is_some(),
        // Its own page has the button, too, and one is enough.
        press: shown
            .map(|it| (&it.to, stop(it)))
            .or_else(|| landed.map(|(from, it)| (&from.id, it.press.clone())))
            .filter(|(of, _)| opened.is_none_or(|open| open.id != **of))
            .map(|(_, press)| press)
            .unwrap_or_default(),
        name: w::shown(&known.name).into(),
        line: line.into(),
        needs_you: driver.is_none() && way_back.is_none() && ours.is_some_and(asks),
        used: driver.is_some(),
        by: driver.map(|it| it.tone).unwrap_or_default(),
        tone: known.tone,
        place: Place::Middle,
        here: true,
        open: me,
        pointer: (known.pointer.is_empty() || known.paused) && way.is_none() && landed.is_none(),
        ..known.inside("")
    }
}

fn page(known: &Known, open: &Open) -> View {
    if let Open::Pair(step) = open {
        return View {
            page: Page::Pair,
            scene: over(known, *step),
            ..View::default()
        };
    }
    let opened = open.device().and_then(|id| known.device(id));
    let me = matches!(open, Open::Settings | Open::Keys);
    let mut view = View {
        page: if opened.is_some() || me {
            Page::Side
        } else {
            Page::Map
        },
        ..View::default()
    };
    view.devices.push(here(known, opened, me));
    for device in &known.devices {
        let screen = screen(known, device, opened.is_some_and(|o| o.id == device.id));
        if screen.place == Place::Nowhere {
            &mut view.shelf
        } else {
            &mut view.devices
        }
        .push(screen);
    }
    view.shelf.sort_by_key(|s| !s.here);
    let at = |place| i32::from(view.devices.iter().any(|d| d.place == place));
    let beside = at(Place::Left) + at(Place::Right) > 0;
    let upright = at(Place::Above) + at(Place::Below) > 0;
    view.leans = (
        at(Place::Right) - at(Place::Left),
        at(Place::Below) - at(Place::Above),
    );
    // This computer. Alone it has a ribbon, too.
    view.devices[0].runs = match (beside, upright) {
        (true, true) => Course::Both,
        (false, true) => Course::Upright,
        _ => Course::Beside,
    };
    view.said = known.moved();
    view.sent = known.on_the_way().map(|way| way.0.part);
    if let Some(sending) = &known.sending {
        view.remains = sending.how.clone();
    }
    view.drag.clone_from(&known.drag);
    view.bar = known.bar();
    if let Some(text) = w::in_the_bar(&view.bar.text) {
        (view.bar.text, view.bar.ours) = (text.into(), true);
    }
    view.right = match (open, opened) {
        (Open::Settings, _) => settings(known),
        (Open::Keys, _) => keys(known),
        (Open::Edit(_), Some(device)) => edit(device),
        (Open::Forget(_), Some(device)) => forget(device),
        (Open::Message(message), Some(device)) => answer(known, message, device),
        (_, Some(device)) => {
            // Its name and colour are saved here, so it need not be here itself.
            view.can_edit = !known.away;
            one(known, device)
        }
        _ => Part::default(),
    };
    if let Some(device) = opened {
        view.right.said.tone = if known.is_here(device) {
            device.tone
        } else {
            Tone::None
        };
        let is_meant = view.drag.as_ref() == Some(&device.id);
        view.right.said.takes = is_meant && !known.paused && device.gets();
    } else {
        view.right.said.tone = known.tone;
    }
    view
}

impl Known {
    pub fn device(&self, id: &str) -> Option<&Device> {
        self.devices.iter().find(|d| d.id == id)
    }
    /// Where it stands on the map. Of two at one edge the second has no place.
    fn place(&self, device: &Device) -> Place {
        let first = self.devices.iter().find(|d| d.place == device.place);
        if first.is_some_and(|d| d.id == device.id) {
            device.place
        } else {
            Place::Nowhere
        }
    }
    fn moved(&self) -> String {
        match &self.undo {
            Some(Undo::Moved(what, _)) => what.clone(),
            _ => String::new(),
        }
    }
    fn bar(&self) -> Problem {
        if let Some(bar) = &self.bar {
            return bar.clone();
        }
        match &self.undo {
            Some(Undo::Forgot(device)) => {
                problem(w::forgotten(&device.name), "", press(w::UNDO, Act::Undo))
            }
            _ if self.paused => problem("", w::IS_OFF, press(w::ON_AGAIN, Act::Resume)),
            _ if self.no_network => problem("", w::NO_NETWORK, Press::default()),
            // What is wrong now goes first. This waits.
            _ => self.gone.clone().unwrap_or_default(),
        }
    }
    fn is_note(&self, line: &Problem) -> bool {
        self.gone.as_ref() == Some(line)
    }
    /// While everything is off, nothing is said of its files.
    fn early_of(&self, device: &Device) -> Option<&Early> {
        let mut early = self.early.iter().filter(|_| !self.paused);
        early.find(|early| early.of == device.id)
    }
    /// Files on their way, and whether this computer shows how far they are: they come here, or go to one that is too
    /// small for it.
    fn on_the_way(&self) -> Option<(&Sending, bool)> {
        let sending = self.sending.as_ref().filter(|s| !s.is_new)?;
        let device = self.device(&sending.to).filter(|d| self.is_here(d))?;
        let is_small = self.place(device) == Place::Nowhere;
        Some((sending, sending.incoming || is_small))
    }
    /// What has just come, and from whom, if this computer has nothing else to say. Else it stands below its sender.
    fn landed(&self) -> Option<(&Device, &Landed)> {
        let is_free = !self.paused
            && !self.away
            && self.pointer.is_empty()
            && self.driver().is_none()
            && self.our_problem().is_none()
            && self.on_the_way().is_none();
        let mut all = self.devices.iter();
        all.find_map(|d| Some((d, d.landed.as_ref().filter(|_| is_free)?)))
    }
    fn is_here(&self, device: &Device) -> bool {
        device.here && !self.paused
    }
    /// What lies with this computer, and a device that it keeps from working. What asks for somebody comes first.
    pub fn our_problem(&self) -> Option<(&Device, &Problem)> {
        let here = self.devices.iter().filter(|d| self.is_here(d));
        let ours = here.filter_map(|d| Some((d, d.problem.as_ref().filter(|p| p.ours)?)));
        // The first of those that are the same.
        ours.min_by_key(|(_, p)| !asks(p))
    }
    /// With Scroll Lock on, the pointer does not come back past the edge. A device may have worse to say.
    fn is_locked(&self) -> bool {
        if self.locked {
            return true;
        }
        let problems = self.devices.iter().filter(|d| self.is_here(d));
        let mut problems = problems.filter_map(|d| d.problem.as_ref());
        problems.any(|p| p.title == w::LOCKED)
    }
    /// This computer wants to see its screen, and has no answer yet. Never the other way round: an eye on a screen must
    /// not look as if this one were seen from there.
    fn asked(&self, device: &Device) -> bool {
        let is_it = |it: &Sight| !it.shows && it.stage == Stage::Asks && it.device == device.id;
        self.sight.as_ref().is_some_and(is_it)
    }
    /// The picture of another screen that is seen on this one now. `id`: empty for this computer.
    fn inside(&self, id: &str) -> Screen {
        let sight = self.sight.as_ref().filter(|it| it.stage == Stage::On);
        let inside = sight.and_then(|it| match it.shows {
            true if it.device == id => Some(self.tone),
            false if id.is_empty() => Some(self.device(&it.device)?.tone),
            _ => None,
        });
        Screen {
            has_inside: inside.is_some(),
            inside: inside.unwrap_or_default(),
            ..Screen::default()
        }
    }
    /// The sign: who looks at whom, and the one press that ends it.
    fn sight_says(&self) -> Problem {
        let Some(it) = &self.sight else {
            return Problem::default();
        };
        // Who is not in the list any more is still said.
        let name = self.device(&it.device).map_or("", |device| &device.name);
        let name = if it.name.is_empty() { name } else { &it.name };
        let (title, text, button) = match (it.shows, it.stage) {
            // The question stands over everything.
            (true, Stage::Asks | Stage::Begins) => return Problem::default(),
            (true, Stage::On) => {
                let since = (!it.since.is_empty()).then(|| w::since(&it.since));
                let lines = since
                    .into_iter()
                    .chain(it.leave_open.then(|| w::leave_open(name)));
                (
                    w::sees(name, it.screens),
                    lines.collect::<Vec<_>>().join("\n"),
                    w::STOP,
                )
            }
            (false, Stage::Asks) => (w::waits_for(name), w::MAY_HAVE_TO.into(), w::CANCEL),
            (false, Stage::Begins) => (w::waits_for(name), w::A_MOMENT.into(), w::CANCEL),
            (false, Stage::On) => (w::looks_at(name), String::new(), w::CLOSE),
        };
        problem(
            title,
            &text,
            it.press(button, if it.shows { "stop" } else { "close" }),
        )
    }
    fn question(&self) -> Question {
        let sight = self.sight.as_ref().filter(|it| it.shows);
        let Some((it, device)) = sight.and_then(|it| Some((it, self.device(&it.device)?))) else {
            return Question::default();
        };
        // None of them stands out.
        match it.stage {
            Stage::Asks => Question {
                title: w::wants_to_see(&device.name),
                text: w::SEES_ALL.into(),
                presses: vec![
                    it.press(w::ONCE, "once"),
                    it.press(w::ALWAYS, "always"),
                    it.press(w::NO, "no"),
                ],
            },
            _ if self.leaves && it.leave_open => Question {
                title: w::leave_open(&device.name),
                text: w::CLOSING_ENDS_IT.into(),
                presses: vec![
                    press(w::CLOSE_IT, Act::Close),
                    on("stay", press(w::STAY_OPEN, Act::Sight)),
                ],
            },
            _ => Question::default(),
        }
    }
    /// The device that controls this computer.
    fn driver(&self) -> Option<&Device> {
        self.device(&self.driven).filter(|_| !self.paused)
    }
}

/// The edge of this screen that leads to a device there.
pub fn edge(place: Place) -> Option<&'static str> {
    Some(match place {
        Place::Left => "left",
        Place::Right => "right",
        Place::Above => "top",
        Place::Below => "bottom",
        Place::Nowhere | Place::Middle => return None,
    })
}

/// The edge of the other screen that leads back.
fn back(place: Place) -> Option<&'static str> {
    edge(match place {
        Place::Left => Place::Right,
        Place::Right => Place::Left,
        Place::Above => Place::Below,
        Place::Below => Place::Above,
        nowhere => nowhere,
    })
}

fn press(text: &str, act: Act) -> Press {
    Press {
        text: text.into(),
        act,
        ..Press::default()
    }
}

/// The one button that most people want.
fn main(text: &str, act: Act) -> Press {
    Press {
        main: true,
        ..press(text, act)
    }
}

fn on(of: &str, press: Press) -> Press {
    Press {
        of: of.into(),
        ..press
    }
}

fn problem(title: impl Into<slint::SharedString>, text: &str, button: Press) -> Problem {
    Problem {
        title: title.into(),
        text: text.into(),
        press: Press {
            main: true,
            ..button
        },
        ..Problem::default()
    }
}

fn said(title: impl Into<slint::SharedString>, text: impl Into<slint::SharedString>) -> Part {
    Part {
        said: Said {
            title: title.into(),
            text: text.into(),
            ..Said::default()
        },
        ..Part::default()
    }
}

fn line(name: &str, text: impl Into<slint::SharedString>, kind: LineKind) -> Line {
    Line {
        name: name.into(),
        text: text.into(),
        kind,
        ..Line::default()
    }
}

/// Whether somebody has to do something about it here.
fn asks(problem: &Problem) -> bool {
    let is = |word| w::why(word).is_some_and(|why| problem.title == why.0);
    // These two have a button for who does not want to wait, but they end by themselves.
    let ends = is("after_lock") || is("portal_gone");
    !ends && (problem.press.act != Act::None || is("portal_asks"))
}

/// What is not as the green dot promises, in a few words. The most important wins, and all is well without any.
/// What lies with this computer is said once, below this one.
fn note(device: &Device) -> Option<&str> {
    let is = |states: &[Switch]| {
        let has_any = !device.choices.is_empty();
        has_any && device.choices.iter().all(|c| states.contains(&c.1))
    };
    match &device.problem {
        _ if device.emergency => Some(w::short(w::EMERGENCY)),
        Some(problem) if !problem.ours => Some(w::short(&problem.title)),
        _ if is(&[Switch::Off]) => Some(w::ALL_IS_OFF),
        _ if is(&[Switch::Off, Switch::Half]) => Some(w::WAITS_THERE),
        _ => None,
    }
}

/// Which way the files go, on the screen where they arrive or leave.
fn sign(arrives: bool) -> &'static str {
    if arrives { "receive" } else { "send" }
}

fn stop(sending: &Sending) -> Press {
    on(&sending.number, press(w::STOP, Act::Stop))
}

fn screen(known: &Known, device: &Device, open: bool) -> Screen {
    let here = known.is_here(device);
    let place = known.place(device);
    let way = known.on_the_way().filter(|way| way.0.to == device.id);
    // That it controls this computer is said below this one, where the pointer is.
    let told = here && known.driven != device.id;
    let theirs = device.problem.as_ref().filter(|p| !p.ours);
    let needs_you = told && (device.emergency || theirs.is_some_and(asks));
    let note = note(device).filter(|_| told);
    // What somebody has to do comes first.
    let is_told = known.landed().is_some_and(|(from, _)| from.id == device.id);
    let news = !device.came.is_empty() && !is_told && !needs_you && way.is_none();
    let early = known
        .early_of(device)
        .filter(|_| !needs_you && !news && way.is_none());
    let [first, second] = early.map_or([""; 2], |early| [&*early.lines[0], &*early.lines[1]]);
    let is_on_map = place != Place::Nowhere;
    // What is red, and files, need that screen more. The bar says it, too, and has the button.
    let is_free = here && is_on_map && !needs_you && !news && early.is_none() && way.is_none();
    let is_asked = is_free && known.asked(device);
    let gone = !device.here && !known.paused && !known.away;
    let shown = way.filter(|way| !way.1).map(|way| way.0);
    let line = match note {
        _ if way.is_some() && is_on_map => "",
        // Where its progress was.
        _ if news => &device.came,
        // In the row below there is room for one: what has ended says that, the others how much it is.
        _ if early.is_some_and(|early| early.is_over || is_on_map) && !first.is_empty() => first,
        _ if early.is_some() => second,
        _ if is_asked => w::WAITS_FOR_ANSWER,
        Some(note) => note,
        None if gone => w::DISCONNECTED,
        // On the map the dot says it. And one that is not gone may still be connected: the bar says what is wrong.
        None if is_on_map || !here => "",
        None if device.kind == Kind::Phone || !known.controls => w::CONNECTED,
        None => w::NO_PLACE,
    };
    Screen {
        id: device.id.as_str().into(),
        name: w::shown(&device.name).into(),
        line: line.into(),
        tone: device.tone,
        kind: device.kind,
        place,
        runs: match (place, device.kind) {
            (Place::Above | Place::Below, _) => Course::Upright,
            (Place::Nowhere, Kind::Phone) => Course::Phone,
            _ => Course::Beside,
        },
        here,
        gone,
        needs_you,
        idle: !is_asked && matches!(note, Some(w::ALL_IS_OFF | w::WAITS_THERE)),
        open,
        pointer: known.pointer == device.id && !known.paused && way.is_none() && !is_asked,
        moving: shown.is_some(),
        gets: !known.paused && device.gets(),
        news: news || early.is_some_and(|early| early.done.is_some()),
        more: if is_on_map && !first.is_empty() {
            second
        } else {
            ""
        }
        .into(),
        // Whoever is not connected has a sign for that.
        sign: match early {
            _ if way.is_some() => sign(way.is_some_and(|way| !way.0.incoming)),
            Some(early) if here || early.is_over || early.done.is_some() => {
                if early.is_folder {
                    "folder"
                } else {
                    "files"
                }
            }
            _ if is_asked => "screen",
            _ => "",
        }
        .into(),
        ended: early.is_some_and(|early| early.is_over),
        there: early.is_some_and(|early| early.done == Some(true)),
        press: early
            .map(|early| early.press.clone())
            .or_else(|| shown.map(stop))
            .unwrap_or_default(),
        ..known.inside(&device.id)
    }
}

/// A press names the version too, so that it is never meant for another message.
fn answer(known: &Known, message: &Message, device: &Device) -> Part {
    let on = |what: &str, press| on(&format!("{} {what}", message.version), press);
    let mut part = said(message.title.as_str(), message.text.as_str());
    part.said.from = w::from(&message.app, &device.name).into();
    // With a field it is not said: it would take the keyboard away from who is typing.
    // Whether there would be one, nobody knows while the device is away. So its buttons decide: without
    // any, most take no answer.
    let has_buttons = !message.version.is_empty() && !message.buttons.is_empty();
    let is_away = !device.here && !message.can_reply && has_buttons;
    // While Weave does not answer, nobody knows it. The bar says so.
    if is_away && !known.away {
        part.said.problem = Problem {
            title: w::DISCONNECTED.into(),
            text: w::WHEN_BACK.into(),
            ..Problem::default()
        };
    }
    let mut answer = line(w::YOUR_ANSWER, "", LineKind::Answer);
    answer.value = message.typed.as_str().into();
    if message.can_reply {
        answer.press = on("reply", main(w::SEND_IT, Act::Answer));
        part.presses.push(answer.press.clone());
    }
    // What was typed stays in sight, also if nobody takes it any more.
    if message.can_reply || !message.typed.is_empty() {
        part.lines.push(answer);
    }
    let theirs = (1..)
        .zip(&message.buttons)
        .filter(|(_, b)| !is_away && !w::clean(&w::unquoted(b)).is_empty());
    let theirs =
        theirs.map(|(i, button)| on(&i.to_string(), press(&w::stranger(button), Act::Answer)));
    part.theirs = theirs.collect();
    if !message.version.is_empty() {
        part.presses
            .push(on("dismiss", press(w::REMOVE, Act::Answer)));
    }
    let back = press(w::BACK_ONE, Act::Open);
    part.presses.push(self::on(&device.id, back));
    part
}

/// The files that came from a device, or while there are none: where they are saved.
fn received(device: &Device) -> Vec<Line> {
    let folder = device.saves.as_str();
    // The list begins anew with each start of Weave, and the files are still there.
    if !device.received.is_empty() || !device.arrived.is_empty() || folder.is_empty() {
        return device.received.clone();
    }
    // A whole disk has no name.
    let name = std::path::Path::new(folder).file_name();
    let name = name.map_or(folder.into(), |name| name.to_string_lossy());
    vec![Line {
        icon: "folder".into(),
        press: Press {
            of: folder.into(),
            ..press(w::OPEN, Act::Inside)
        },
        ..line(&w::file(&name), w::SAVED_HERE, LineKind::Button)
    }]
}

/// How far each file is.
fn files(sending: &Sending) -> Vec<File> {
    let all: u64 = sending.files.iter().filter_map(|f| f.1).sum();
    let mut there = f64::from(sending.part) * all as f64;
    let file = |(i, (name, size)): (usize, &(String, Option<u64>))| {
        let bytes = size.unwrap_or(0);
        // An empty file has no bytes that could fill its bar.
        let part = if sending.files.len() == 1 {
            sending.part
        } else if i < sending.done {
            1.0
        } else {
            (there / bytes.max(1) as f64).clamp(0.0, 1.0) as f32
        };
        there -= bytes as f64;
        File {
            name: name.into(),
            size: size.map(w::size).unwrap_or_default().into(),
            part,
        }
    };
    sending.files.iter().enumerate().map(file).collect()
}

/// What waits, or did not all arrive, on the page of its device.
fn early(part: &mut Part, early: &Early) {
    let [first, second] = &early.lines;
    let (name, text) = if !early.files.is_empty() {
        (first, early.why.clone())
    } else if first.is_empty() {
        (second, early.why.clone())
    } else {
        (first, format!("{second}. {}", early.why))
    };
    if !name.is_empty() {
        let line = line(name, text.trim_end(), LineKind::Text);
        part.arrived.insert(0, line);
    }
    part.files = files(&Sending {
        files: early.files.clone(),
        ..Sending::default()
    });
    part.said.running = second.into();
    part.said.stop = early.press.clone();
}

/// One device, everyday.
fn one(known: &Known, device: &Device) -> Part {
    let name = w::shown(&device.name);
    let said = |title, text: String| {
        let mut part = said(title, text);
        part.copied.clone_from(&device.copied);
        part.received = received(device);
        part.arrived.clone_from(&device.arrived);
        part.picture = known.picture.clone();
        part
    };
    if known.paused {
        return said(name, w::OFF_THERE.into());
    }
    if !device.here {
        let presses = vec![on(&device.id, press(w::FORGET_DEVICE, Act::Forget))];
        let is_phone = device.kind == Kind::Phone;
        // While Weave does not answer, nobody knows it.
        let mut text = match known.away {
            true => String::new(),
            false => w::not_here(&device.last, known.no_network, is_phone),
        };
        // Whoever comes home and finds it off wants to know that. To stop it is above the page.
        if let Some(last) = last_look(known, device, true) {
            text = format!("{text}\n{}", last.text).trim_start().to_owned();
        }
        let mut part = said(name, text);
        if let Some(it) = known.early_of(device) {
            early(&mut part, it);
        }
        part.said.problem = device.problem.clone().unwrap_or_default();
        return Part { presses, ..part };
    }
    let is = |word: &str| device.choices.iter().find(|c| c.0 == word).map(|c| c.1);
    let place = known.place(device);
    let edge = edge(place);
    let sending = known.sending.as_ref().filter(|s| s.to == device.id);
    let text = match edge {
        _ if sending.is_some_and(|s| s.incoming) => w::GIVES.into(),
        _ if sending.is_some() => w::GETS.into(),
        _ if !device.choices.is_empty() && device.choices.iter().all(|c| c.1 == Switch::Off) => {
            w::NOTHING_ON.into()
        }
        Some(_) if known.pointer == device.id => {
            w::you_control(back(place).expect("it has a place"))
        }
        Some(edge) if is("control") == Some(Switch::On) => w::go_past(edge),
        None if is("control") == Some(Switch::On) => w::DRAG_IT.into(),
        _ if !known.controls && is("be-controlled") == Some(Switch::On) => w::PLACE_THERE.into(),
        _ => w::JUST_CONNECTED.into(),
    };
    let mut part = said(name, text);
    let message = |m: &Message| Line {
        press: on(&m.version, press(w::OPEN, Act::Message)),
        ..line(&m.title, m.text.replace('\n', " "), LineKind::Button)
    };
    part.messages = device.message.iter().map(message).collect();
    let offer = device.offer.as_ref().filter(|_| known.controls);
    part.said.problem = device
        .problem
        .as_ref()
        .or(offer)
        .cloned()
        .unwrap_or_default();
    if let Some(sending) = sending {
        part.files = files(sending);
        part.said.stop = stop(sending);
    } else {
        let it = known.early_of(device);
        if let Some(it) = it {
            early(&mut part, it);
        }
        // What waits goes first.
        if device.sends() && part.said.stop.act != Act::Stop {
            part.said.send = main(w::SEND, Act::Send);
            if device.folders {
                part.said.send_folder = press(w::SEND_FOLDER, Act::SendFolder);
            }
        }
    }
    let sight = known.sight.as_ref();
    // Who sees this screen stands above every page, where it does not scroll away.
    if sight.is_some_and(|it| it.device == device.id && !it.shows) {
        part.said.sight = known.sight_says();
    } else if sight.is_none() && is("screen-show") == Some(Switch::On) {
        part.said.see = on("ask", press(w::SEE_SCREEN, Act::Sight));
    }
    if let Some((_, ended)) = known.ended.as_ref().filter(|(id, _)| *id == device.id) {
        part.said.problem = ended.clone();
    }
    // Before all others: nobody else says how to end it.
    if device.emergency {
        let button = Press {
            of: "control on".into(),
            ..press(w::TURN_ON, Act::Choice)
        };
        part.said.problem = problem(w::EMERGENCY, &w::keys(w::EMERGENCY_WHY), button);
    }
    part.presses = vec![on(&device.id, press(w::FORGET_DEVICE, Act::Forget))];
    part.lines = rows(known, device, place);
    part
}

fn rows(known: &Known, device: &Device, place: Place) -> Vec<Line> {
    let has_no_control = device.choices.contains(&("control", Switch::Off));
    let choice = |&(word, state): &(&'static str, Switch)| {
        let on = state == Switch::On;
        // Before somebody looks for the button, or drops one.
        let shown = match word {
            "files" if on && !device.folders => "files without folders",
            "drag" if on && has_no_control => "drag without control",
            _ => word,
        };
        let mut row = switch(device, word, state, shown, edge(place));
        if on && let Some(line) = w::walk::only_to(device.way(word), &device.name, &known.name) {
            row.text = line.into();
        }
        row
    };
    let mut rows: Vec<_> = device.choices.iter().map(choice).collect();
    if device.always_sees {
        rows.push(Line {
            icon: "screen-look".into(),
            press: on("forget", press(w::ASK_FIRST, Act::Sight)),
            ..line(w::NEVER_ASKED, "", LineKind::Button)
        });
    }
    if device.kind != Kind::Phone && known.controls {
        rows.push(Line {
            icon: "place".into(),
            ..stands(place)
        });
    }
    // Below the row that it is about: the newest of the two that can be there. An administrator can have locked both.
    let row = rows.iter().rposition(|row| row.icon == "screen-look");
    if let Some(line) = last_look(known, device, row.is_none()) {
        rows.insert(row.map_or(rows.len(), |row| row + 1), line);
    }
    rows
}

/// Whether this one looks at the screen here, or when it last did. It has no name: it goes on with the row above.
/// `alone`: no row says what it looks at.
fn last_look(known: &Known, device: &Device, alone: bool) -> Option<Line> {
    let sight = known.sight.as_ref();
    let looks = sight.filter(|it| it.shows && it.stage == Stage::On && it.device == device.id);
    if let Some(it) = looks {
        return Some(Line {
            press: it.press(w::STOP, "stop"),
            ..line("", w::looks_now(alone, it.screens), LineKind::Button)
        });
    }
    let when = device.last_look.as_str();
    (!when.is_empty()).then(|| line("", w::last_looked(when, alone), LineKind::Text))
}

/// Where a computer stands, to choose from.
fn stands(place: Place) -> Line {
    Line {
        index: index(&PLACES, place),
        ..line(w::STANDS, "", LineKind::Place)
    }
}

/// The row of a choice. `shown`: which words of ours it has.
fn switch(device: &Device, word: &str, state: Switch, shown: &str, edge: Option<&str>) -> Line {
    let (name, line) = w::choice(shown, state == Switch::On, device.kind == Kind::Phone, edge)
        .unwrap_or((word, String::new()));
    Line {
        icon: word.into(),
        state,
        press: Press {
            act: Act::Choice,
            // What the press is for, and not just the opposite of what is by then.
            of: format!("{word} {}", if state == Switch::Off { "on" } else { "off" }).into(),
            ..Press::default()
        },
        text: match state {
            Switch::Working => w::TURNING_ON.into(),
            Switch::Stopping => w::TURNING_OFF.into(),
            Switch::Half => w::screen_on_there(word, &device.name)
                .unwrap_or_else(|| w::on_there(&device.name))
                .into(),
            _ => line.into(),
        },
        ..self::line(name, "", LineKind::Switch)
    }
}

fn edit(device: &Device) -> Part {
    let lines = vec![
        Line {
            value: device.name.as_str().into(),
            ..line(w::NAME, w::ONLY_YOU, LineKind::Name)
        },
        match device.own_tone {
            true => line(w::COLOUR, w::CHANGED_THERE, LineKind::Text),
            false => Line {
                index: index(&COLOURS, device.tone),
                ..line(w::COLOUR, "", LineKind::Colour)
            },
        },
    ];
    Part {
        lines,
        presses: vec![on(&device.id, main(w::DONE, Act::Open))],
        ..said(w::shown(&device.name), w::added(&device.added))
    }
}

fn forget(device: &Device) -> Part {
    let id = device.id.as_str();
    let presses = vec![
        on(id, main(w::FORGET, Act::ForgetNow)),
        on(id, press(w::KEEP, Act::Open)),
    ];
    Part {
        presses,
        ..said(w::forget(&device.name), w::FORGET_WHAT)
    }
}

/// A switch of this computer. `None`: this Weave does not have it.
fn own_switch(name: &str, text: &str, on: Option<bool>, act: Act) -> Option<Line> {
    on.map(|on| Line {
        state: if on { Switch::On } else { Switch::Off },
        press: press("", act),
        ..line(name, text, LineKind::Switch)
    })
}

fn at_login(known: &Known) -> Option<Line> {
    own_switch(w::BY_ITSELF, w::AT_LOGIN, known.at_login, Act::AtLogin)
}

fn settings(known: &Known) -> Part {
    let mut lines = vec![
        Line {
            value: known.new_name.as_ref().unwrap_or(&known.name).into(),
            ..line(w::NAME, w::OTHERS_SEE, LineKind::Name)
        },
        Line {
            index: index(&COLOURS, known.tone),
            taken: known.taken.iter().map(|t| 1 << index(&COLOURS, *t)).sum(),
            ..line(
                w::COLOUR,
                if known.taken.is_empty() {
                    w::ONE_COLOUR
                } else {
                    w::SOME_TAKEN
                },
                LineKind::Colour,
            )
        },
        Line {
            press: press(w::CHANGE, Act::Folder),
            ..line(w::RECEIVED, &known.folder, LineKind::Button)
        },
        Line {
            index: index(&THEMES, known.theme),
            ..line(w::LOOK, "", LineKind::Look)
        },
    ];
    lines.retain(|l| !(known.no_files && l.press.act == Act::Folder));
    lines.extend(at_login(known));
    lines.extend(known.login_line.as_ref().map(|it| {
        let text = w::needs_a_line(it.desktop);
        let button = if it.copied {
            w::LINE_COPIED
        } else {
            w::COPY_THE_LINE
        };
        match it.line {
            None => line(&text, "", LineKind::Text),
            Some(_) => Line {
                press: press(button, Act::CopyLine),
                ..line(&text, "", LineKind::Button)
            },
        }
    }));
    let shows = if known.icon_broke {
        w::ICON_BROKE
    } else if known.no_panel {
        w::NO_PANEL
    } else {
        w::ICON_SHOWS
    };
    lines.extend(own_switch(w::ICON, shows, known.icon, Act::Icon));
    lines.extend(own_switch(
        w::ARRIVALS,
        w::ARRIVALS_SHOWS,
        known.arrivals,
        Act::Arrivals,
    ));
    let [off, quits] = match known.files_move {
        true => [w::OFF_STOPS_NOW, w::QUIT_STOPS_NOW],
        false => [w::UNTIL_ON_AGAIN, w::QUIT_STOPS],
    };
    if !known.paused {
        lines.push(Line {
            press: press(w::TURN_OFF, Act::Pause),
            ..line(w::OFF_FOR_NOW, off, LineKind::Button)
        });
    }
    lines.push(Line {
        press: press(w::QUIT, Act::Quit),
        ..line(w::QUIT_ALL, quits, LineKind::Button)
    });
    let presses = vec![main(w::DONE, Act::Map), press(help(known), Act::Keys)];
    // Who is in control stands below, in the frame.
    let below = match (&known.ready, known.driver()) {
        (_, Some(_)) => this_one(known).to_owned(),
        // It would say that nobody sees this screen.
        _ if known.sight.is_some() => this_one(known).to_owned(),
        (Some(names), _) => w::why_ready(names),
        _ if known.waits_at_edge => w::WAITS_AT_EDGE.to_owned(),
        _ => this_one(known).to_owned(),
    };
    let mut part = said(w::shown(&known.name), below);
    part.said.fixed = true;
    // Who presses this computer on the map wants to know what the line there means.
    part.said.problem = match (known.driver(), known.our_problem()) {
        (Some(it), _) => Problem {
            title: w::used_by(&it.name).into(),
            ..it.problem.clone().unwrap_or_default()
        },
        (_, Some((_, problem))) => problem.clone(),
        _ => Problem::default(),
    };
    Part {
        lines,
        presses,
        ..part
    }
}

/// What stands below the name of this computer: no colour says it.
fn this_one(known: &Known) -> &'static str {
    // So it is called as long as Weave does not answer.
    match known.name == w::THIS_COMPUTER {
        true => "",
        false => w::THIS_COMPUTER,
    }
}

fn help(known: &Known) -> &'static str {
    if known.controls { w::KEYS } else { w::HELP }
}

fn keys(known: &Known) -> Part {
    let mut lines: Vec<Line> = w::KEY_LIST
        .iter()
        .filter(|_| known.controls)
        .map(|&(name, text)| line(name, w::keys(text), LineKind::Text))
        .collect();
    lines.push(line(w::ADDRESS, &known.address, LineKind::Text));
    lines.push(line(w::VERSION, env!("CARGO_PKG_VERSION"), LineKind::Text));
    Part {
        lines,
        presses: vec![main(w::BACK_ONE, Act::Settings)],
        ..said(help(known), "")
    }
}

fn index<T: PartialEq>(all: &[T], one: T) -> i32 {
    all.iter().position(|a| *a == one).map_or(-1, |i| i as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known() -> Known {
        let device = |id: &str, place, here| Device {
            id: id.into(),
            name: id.into(),
            tone: Tone::Leaf,
            place,
            here,
            choices: vec![("control", Switch::On), ("files", Switch::On)],
            ..Device::default()
        };
        Known {
            devices: vec![
                device("mac", Place::Right, true),
                device("old", Place::Nowhere, false),
                device("phone", Place::Nowhere, true),
            ],
            ..Known::default()
        }
    }

    #[test]
    fn the_ribbon_runs_as_the_computers_stand() {
        use Course::{Beside, Both, Upright};
        use Place::{Above, Below, Left, Right};
        for (places, this) in [
            (&[][..], Beside),
            (&[Left], Beside),
            (&[Right], Beside),
            (&[Above], Upright),
            (&[Below], Upright),
            (&[Above, Below], Upright),
            (&[Left, Below], Both),
            (&[Right, Above], Both),
            (&[Left, Right, Above, Below], Both),
        ] {
            let mut known = known();
            known.devices[2].kind = Kind::Phone;
            let first = known.devices.remove(0);
            for place in places {
                let id = format!("{place:?}");
                // Who is away still stands there.
                known.devices.push(Device {
                    id,
                    place: *place,
                    here: false,
                    ..first.clone()
                });
            }
            let view = view(&known, &Open::Map);
            assert_eq!(view.devices[0].runs, this, "{places:?}");
            for (screen, place) in view.devices[1..].iter().zip(places) {
                let is_beside = [Left, Right].contains(place);
                assert_eq!(screen.runs, if is_beside { Beside } else { Upright });
            }
            let shelf: Vec<_> = view.shelf.iter().map(|s| (s.id.as_str(), s.runs)).collect();
            // Without a place, and who is here comes first.
            assert_eq!(shelf, [("phone", Course::Phone), ("old", Beside)]);
        }
    }

    #[test]
    fn who_cannot_control_others_gives_no_places() {
        let mut known = known();
        known.devices[1].here = true;
        known.devices[0].place = Place::Nowhere;
        for device in &mut known.devices {
            device.choices = vec![("be-controlled", Switch::On)];
        }
        let seen = |known: &Known| {
            let map = view(known, &Open::Map);
            let page = view(known, &Open::Device("mac".into())).right;
            let text = page.said.text;
            let places = page
                .lines
                .iter()
                .filter(|l| l.kind == LineKind::Place)
                .count();
            (
                map.can_place,
                map.shelf[0].line.to_string(),
                places,
                text.to_string(),
            )
        };
        let there = (false, w::CONNECTED.into(), 0, w::PLACE_THERE.into());
        assert_eq!(seen(&known), there);
        known.controls = true;
        let here = (true, w::NO_PLACE.into(), 1, w::JUST_CONNECTED.into());
        assert_eq!(seen(&known), here);
        // It would be refused.
        known.paused = true;
        assert!(!view(&known, &Open::Map).can_place);
    }

    #[test]
    fn nothing_is_offered_that_cannot_work() {
        let mut known = known();
        let mac = Open::Device("mac".into());
        assert!(view(&known, &Open::Map).can_add && view(&known, &mac).can_edit);
        known.away = true;
        assert!(!view(&known, &mac).can_edit, "nobody would hear the name");
        assert!(!view(&known, &Open::Map).can_add && !view(&known, &Open::Map).can_place);
        // An administrator turned everything off.
        known.devices[0].choices.clear();
        assert_eq!(view(&known, &mac).right.said.text, w::JUST_CONNECTED);
        for no_files in [false, true] {
            known.no_files = no_files;
            let lines = view(&known, &Open::Settings).right.lines;
            assert_eq!(lines.iter().any(|l| l.name == w::RECEIVED), !no_files);
        }
    }

    #[test]
    fn the_way_back_is_the_other_way() {
        let mut known = known();
        for (place, back) in [
            (Place::Right, "left"),
            (Place::Left, "right"),
            (Place::Above, "bottom"),
            (Place::Below, "top"),
        ] {
            known.devices[0].place = place;
            known.pointer = "mac".into();
            let view = view(&known, &Open::Map);
            assert_eq!(view.devices[0].line, w::come_back(back));
            assert!(!view.devices[0].pointer && view.devices[1].pointer);
        }
    }

    fn wrong(title: &str, act: Act) -> Option<Problem> {
        Some(problem(title, "", press("", act)))
    }

    #[test]
    fn the_map_says_what_is_not_as_the_dot_promises() {
        use Switch::{Half, Off, On, Working};
        // What is wrong, the choices, and whether files are on their way; then the line, and whether it needs us.
        let asks = w::why("portal_asks").expect("known").0;
        for (problem, choices, sends, line, needs) in [
            (None, [On, On], false, "", false),
            (None, [On, Off], false, "", false),
            (None, [Off, Half], false, w::WAITS_THERE, false),
            (None, [Half, On], false, "", false),
            (None, [Off, Off], false, w::ALL_IS_OFF, false),
            (None, [Off, Working], false, "", false),
            (
                wrong(w::NO_MOUSE, Act::None),
                [On, On],
                false,
                "No mouse there",
                false,
            ),
            (wrong(w::NO_MOUSE, Act::None), [On, On], true, "", false),
            (
                wrong(asks, Act::None),
                [On, On],
                false,
                w::short(asks),
                true,
            ),
            (
                wrong(w::DID_NOT_WORK, Act::Choice),
                [Off, Off],
                false,
                w::DID_NOT_WORK,
                true,
            ),
        ] {
            let mut known = known();
            known.devices[0].problem = problem;
            for (choice, state) in known.devices[0].choices.iter_mut().zip(choices) {
                choice.1 = state;
            }
            known.sending = sends.then(|| Sending {
                to: "mac".into(),
                ..Sending::default()
            });
            // In the shelf the same stands before "No place yet".
            for place in [Place::Right, Place::Nowhere] {
                known.devices[0].place = place;
                // From the shelf the files are shown on this computer.
                let is_free = sends && place == Place::Nowhere;
                let line = if is_free { "No mouse there" } else { line };
                let view = view(&known, &Open::Map);
                let mac = view
                    .devices
                    .iter()
                    .chain(&view.shelf)
                    .find(|d| d.id == "mac");
                let mac = mac.expect("it is shown");
                assert_eq!(mac.needs_you, needs, "{line}");
                if !sends {
                    let mut known = known.clone();
                    known.devices[0].came = w::arrived(1, 0, true);
                    let says = &screen(&known, &known.devices[0], false).line;
                    assert_eq!(says == "1 file arrived", !needs, "{line}: {says}");
                }
                assert_eq!(mac.idle, [w::ALL_IS_OFF, w::WAITS_THERE].contains(&line));
                if place == Place::Right || !line.is_empty() {
                    assert_eq!(mac.line, line);
                } else {
                    assert_eq!(mac.line, w::CONNECTED);
                }
            }
            // All is off, or Weave does not answer: the line on top says it. Who is away has no other word.
            known.devices[0].place = Place::Right;
            known.paused = true;
            let screen = |known: &Known| view(known, &Open::Map).devices.remove(1);
            assert!(screen(&known).line.is_empty() && !screen(&known).needs_you);
            (known.paused, known.devices[0].here) = (false, false);
            let mac = screen(&known);
            assert_eq!((&*mac.line, mac.needs_you), (w::DISCONNECTED, false));
            assert!(mac.gone, "the word and the crossed sign are one");
            known.away = true;
            assert!(screen(&known).line.is_empty() && !screen(&known).gone);
        }
    }

    #[test]
    fn after_the_emergency_keys_the_map_says_what_is_off() {
        let mut known = known();
        known.devices[0].emergency = true;
        known.devices[0].problem = wrong(w::LOCKED, Act::None);
        let mac = &view(&known, &Open::Map).devices[1];
        assert_eq!((&*mac.line, mac.needs_you), (w::short(w::EMERGENCY), true));
        // Its button is the way back, so no other note hides it.
        let id = known.devices[0].id.clone();
        known.ended = Some((id.clone(), wrong("It said no", Act::None).expect("a note")));
        let said = view(&known, &Open::Device(id)).right.said.problem;
        assert_eq!(
            (&*said.title, &*said.press.of),
            (w::EMERGENCY, "control on")
        );
        assert!(said.text.contains("+\u{200b}Esc"), "{}", said.text);
    }

    #[test]
    fn what_lies_with_this_computer_is_said_once_below_it() {
        let ours = |title, act| {
            Some(Problem {
                ours: true,
                ..wrong(title, act)?
            })
        };
        let mut known = known();
        let asks = w::why("portal_asks").expect("known").0;
        known.devices[0].problem = ours(w::LOCKED, Act::None);
        known.devices[2].problem = ours(w::LOCKED, Act::None);
        let seen = |known: &Known| {
            let view = view(known, &Open::Map);
            for device in view.devices[1..].iter().chain(&view.shelf) {
                assert!(!device.needs_you && !device.idle, "{}", device.id);
                assert!(["", w::CONNECTED, w::DISCONNECTED].contains(&&*device.line));
            }
            let settings = super::view(known, &Open::Settings).right.said.problem;
            (
                view.devices[0].line.to_string(),
                view.devices[0].needs_you,
                settings,
            )
        };
        let (line, needs, problem) = seen(&known);
        assert_eq!((&*line, needs), ("Scroll Lock is on", false));
        assert_eq!(problem.title, w::LOCKED);
        // It says so also while the pointer is over there: with Scroll Lock it does not come back past the edge.
        known.pointer = "mac".into();
        assert_eq!(seen(&known).0, "Scroll Lock is on");
        // Nothing else stands before the way back, whatever this computer needs, and whoever is open.
        for (act, title) in [(Act::None, asks), (Act::Choice, w::DID_NOT_WORK)] {
            known.devices[2].problem = ours(title, act);
            assert_eq!(seen(&known).0, "Scroll Lock is on");
            let lock = known.devices[0]
                .problem
                .replace(wrong(w::NO_MOUSE, Act::None).unwrap());
            known.locked = true;
            assert_eq!(
                super::view(&known, &Open::Map).devices[0].line,
                "Scroll Lock is on"
            );
            (known.locked, known.devices[0].problem) = (false, None);
            let back = w::come_back("left");
            let (line, needs, problem) = seen(&known);
            assert_eq!((&*line, needs), (&*back, false), "{title}");
            assert_eq!(problem.title, title, "its page still says it");
            let line = |open| super::view(&known, &open).devices[0].line.to_string();
            assert_eq!(line(Open::Settings), back);
            assert_eq!(line(Open::Device("phone".into())), back);
            assert_ne!(
                line(Open::Device("mac".into())),
                back,
                "it is said beside it"
            );
            known.devices[0].problem = lock;
        }
        known.pointer.clear();
        // What asks for somebody comes first, whichever device has it.
        for (act, title) in [(Act::None, asks), (Act::Choice, w::DID_NOT_WORK)] {
            known.devices[2].problem = ours(title, act);
            let (line, needs, problem) = seen(&known);
            assert_eq!((&*line, needs), (w::short(title), true));
            assert_eq!((&*problem.title, problem.press.act), (title, act));
        }
        // This ends by itself. The button is only for who does not want to wait.
        for word in ["after_lock", "portal_gone"] {
            let title = w::why(word).expect("known").0;
            known.devices[0].problem = ours(title, Act::Choice);
            known.devices[2].problem = None;
            let (line, needs, _) = seen(&known);
            assert_eq!((&*line, needs), (w::short(title), false));
        }
        for device in &mut known.devices {
            device.here = false;
        }
        assert_eq!(view(&known, &Open::Map).devices[0].line, w::THIS_COMPUTER);
    }

    #[test]
    fn who_controls_this_computer_is_named_below_it() {
        let mut known = known();
        known.driven = "mac".into();
        // With or without a button: nothing is wrong with it.
        for act in [Act::None, Act::Pause] {
            known.devices[0].problem = wrong(w::DRIVEN, act);
            for open in [Open::Map, Open::Device("phone".into()), Open::Settings] {
                let view = view(&known, &open);
                assert_eq!(view.devices[0].line, w::used_by("mac"));
                assert!(view.devices[0].pointer, "it is drawn where it is");
                assert!(view.devices[0].used && !view.devices[1].used);
                assert_eq!(view.devices[0].by, known.devices[0].tone);
                if open == Open::Settings {
                    let problem = view.right.said.problem;
                    assert_eq!(
                        (&*problem.title, problem.press.act),
                        (&*w::used_by("mac"), act)
                    );
                }
                assert!(view.devices[1].line.is_empty() && !view.devices[1].needs_you);
            }
        }
        known.paused = true;
        assert_eq!(view(&known, &Open::Map).devices[0].line, w::THIS_COMPUTER);
        assert!(!view(&known, &Open::Map).devices[0].used);
        (known.paused, known.driven) = (false, String::new());
        assert_eq!(view(&known, &Open::Map).devices[0].line, w::THIS_COMPUTER);
    }

    #[test]
    fn place_and_forget_are_on_the_page_of_the_device() {
        let mut known = known();
        known.controls = true;
        known.devices[2].kind = Kind::Phone;
        for (id, has_place) in [("mac", true), ("phone", false)] {
            let page = view(&known, &Open::Device(id.into())).right;
            let place = page.lines.iter().position(|l| l.kind == LineKind::Place);
            assert_eq!(place, has_place.then_some(2), "the last row");
            let last = page.presses.last().expect("a button");
            assert_eq!((last.act, &*last.of), (Act::Forget, id));
            let edit = view(&known, &Open::Edit(id.into())).right;
            assert_eq!((edit.lines.len(), edit.presses.len()), (2, 1));
        }
    }

    #[test]
    fn it_can_be_turned_off_only_while_it_is_on() {
        let mut known = known();
        for paused in [false, true] {
            known.paused = paused;
            let view = view(&known, &Open::Settings);
            let off = view.right.lines.iter().any(|l| l.press.act == Act::Pause);
            assert_eq!((off, view.bar.press.act == Act::Resume), (!paused, paused));
            assert!(view.right.lines.iter().any(|l| l.press.act == Act::Quit));
        }
    }

    /// While all is off they stay connected, and a service that does not answer may still have its links.
    #[test]
    fn only_who_is_away_is_called_disconnected() {
        let mut known = known();
        let old = Open::Device("old".into());
        let says = |known: &Known| {
            let shelf = view(known, &Open::Map).shelf;
            let it = shelf.iter().find(|d| d.id == "old").expect("it is shown");
            let text = view(known, &old).right.said.text;
            (
                it.line == w::DISCONNECTED,
                text.starts_with(w::DISCONNECTED),
            )
        };
        assert_eq!(says(&known), (true, true));
        known.paused = true;
        assert_eq!(says(&known), (false, false));
        (known.paused, known.away) = (false, true);
        assert_eq!(says(&known), (false, false));
    }

    #[test]
    fn nothing_can_be_switched_on_a_device_that_is_not_here() {
        let mut known = known();
        for paused in [false, true] {
            known.paused = paused;
            let open = Open::Device(if paused { "mac" } else { "old" }.into());
            let view = view(&known, &open);
            assert!(view.right.lines.is_empty());
            assert!(view.can_edit, "its name is only for this computer");
            assert_eq!(view.right.said.tone, Tone::None);
            assert_eq!(view.right.said.send, Press::default());
            assert_eq!(view.bar.press.act == Act::Resume, paused);
            // What is turned off is not gone.
            let is_gone = |id: &str| {
                let all = view.devices.iter().chain(&view.shelf);
                all.clone().find(|d| d.id == id).expect("it is shown").gone
            };
            assert_eq!((is_gone("mac"), is_gone("old")), (false, !paused));
        }
    }

    #[test]
    fn the_folder_is_there_while_no_file_is_in_the_list() {
        let mut known = known();
        let rows = |known: &Known| view(known, &Open::Device("mac".into())).right.received;
        assert_eq!(known.devices[0].id, "mac");
        assert!(rows(&known).is_empty(), "it may send none");
        for (folder, name) in [("/home/me/Downloads", "Downloads"), ("/", "/")] {
            known.devices[0].saves = folder.into();
            let row = rows(&known).remove(0);
            assert_eq!((row.name.as_str(), row.press.act), (name, Act::Inside));
            assert_eq!(row.press.of, folder);
        }
        let file = || vec![line("a.pdf", "", LineKind::Button)];
        known.devices[0].received = file();
        assert_eq!(rows(&known), file(), "the list has its own way there");
        (known.devices[0].received, known.devices[0].arrived) = (vec![], file());
        assert!(rows(&known).is_empty(), "it is on top");
    }

    /// How far they are is on the screen where they arrive, and an arrow on both.
    #[test]
    fn files_are_shown_where_they_go() {
        // This computer, and the other one: its sign, whether the picture comes back, its button and its line.
        let shown = |known: &Known, id: &str, open: &Open| {
            let view = view(known, open);
            let other = view.devices.iter().chain(&view.shelf).find(|d| d.id == id);
            [&view.devices[0], other.expect("shown")].map(|d| {
                assert!(d.sign.is_empty() || !d.pointer, "it lies on the arrow");
                let press = if d.press.act == Act::Stop { "Stop" } else { "" };
                let line = d.line.replace("This computer", "here");
                format!("{} {} {press} {line}", d.sign, d.moving)
            })
        };
        let mut known = known();
        let sends = |to: &str, incoming| Sending {
            to: to.into(),
            number: "7".into(),
            incoming,
            how: w::left(None, 100),
            ..Sending::default()
        };
        let (map, mac) = (Open::Map, Open::Device("mac".into()));
        known.sending = Some(sends("mac", false));
        let is = shown(&known, "mac", &map);
        assert_eq!(is, ["send false  here", "receive true Stop "]);
        known.sending = Some(sends("mac", true));
        let is = shown(&known, "mac", &map);
        assert_eq!(is, ["receive true Stop ", "send false  "]);
        let is = shown(&known, "mac", &mac);
        assert_eq!(is, ["receive true  ", "send false  "], "one button");
        // Too small for a button: a phone, and who has no place yet.
        known.sending = Some(sends("phone", false));
        let is = shown(&known, "phone", &map);
        let row = format!("receive false  {}", w::CONNECTED);
        assert_eq!(is, ["send true Stop ".to_owned(), row]);

        // What this computer has to say stays, and the time comes below it, if nobody stands there.
        known.driven = "mac".into();
        let here = |known: &Known| {
            let it = view(known, &Open::Map).devices.remove(0);
            (it.line == w::used_by("mac"), it.more.to_string())
        };
        assert_eq!(here(&known), (true, w::left(None, 100)));
        known.devices[1].place = Place::Below;
        assert_eq!(here(&known), (true, String::new()));

        let nothing =
            |known: &Known| shown(known, "phone", &Open::Map).map(|it| it.starts_with(' '));
        known.sending.as_mut().expect("above").is_new = true;
        assert_eq!(nothing(&known), [true; 2], "it can be over in a moment");
        known.devices[2].came = "3 files arrived".into();
        let is = shown(&known, "phone", &Open::Map);
        assert!(
            is[1].ends_with("3 files arrived"),
            "what has come stays: {is:?}"
        );
        known.sending = Some(sends("phone", false));
        known.devices[2].here = false;
        assert_eq!(nothing(&known), [true; 2], "it is away");
    }

    /// Who uses this computer, the way back, a reason and the next files come first.
    #[test]
    fn what_has_come_gives_way_on_this_computer() {
        let mut free = known();
        let line = "3 files in Downloads";
        free.devices[0].came = w::arrived(3, 0, true);
        free.devices[0].landed = Some(Landed {
            line: line.into(),
            is_folder: true,
            press: Press {
                act: Act::Reveal,
                ..Press::default()
            },
        });
        let says = |known: &Known| {
            let open = Open::Map;
            let [here, mac] = [0, 1].map(|at| view(known, &open).devices.remove(at));
            let is_shown = here.press.act == Act::Reveal;
            assert_eq!([here.there, here.news], [is_shown; 2]);
            assert_eq!(here.sign == "folder", is_shown);
            assert_eq!(here.line == line, is_shown, "{}", here.line);
            (is_shown, mac.line == "3 files arrived")
        };
        assert_eq!(says(&free), (true, false));
        // The page of the sender has the button, too.
        let here = view(&free, &Open::Device("mac".into())).devices.remove(0);
        assert_eq!((&*here.line, here.press.act), (line, Act::None));
        type Take = fn(&mut Known);
        let take: [(&str, Take); 4] = [
            ("driven", |k| k.driven = "mac".into()),
            ("pointer", |k| k.pointer = "mac".into()),
            ("reason", |k| {
                k.devices[2].problem = Some(Problem {
                    ours: true,
                    title: w::NO_MOUSE.into(),
                    ..Problem::default()
                });
            }),
            ("files", |k| {
                k.sending = Some(Sending {
                    to: "phone".into(),
                    incoming: true,
                    ..Sending::default()
                });
            }),
        ];
        for (what, take) in take {
            let mut known = free.clone();
            take(&mut known);
            assert_eq!(says(&known), (false, true), "{what}");
        }
        for take in [
            |k: &mut Known| k.paused = true,
            |k: &mut Known| k.away = true,
        ] {
            let mut known = free.clone();
            take(&mut known);
            assert!(!says(&known).0);
        }
    }

    #[test]
    fn files_go_one_after_the_other() {
        let mut known = known();
        known.sending = Some(Sending {
            to: "mac".into(),
            files: vec![
                ("a".into(), Some(3_000_000)),
                ("b".into(), Some(1000)),
                ("c".into(), Some(999_000)),
            ],
            part: 0.875,
            ..Sending::default()
        });
        let right = view(&known, &Open::Device("mac".into())).right;
        let parts: Vec<_> = right.files.iter().map(|f| f.part).collect();
        let near = |a: f32, b: f32| (a - b).abs() < 0.01;
        assert!(parts[..2] == [1.0, 1.0] && near(parts[2], 0.5), "{parts:?}");
        assert_eq!(right.files[0].size, "3.0 MB");
        assert_eq!(right.said.stop.act, Act::Stop);
        assert_eq!(right.said.send, Press::default(), "one transfer at a time");
    }

    #[test]
    fn the_bar_of_empty_files_and_of_folders() {
        let mut known = known();
        let mut bars = |sizes: &[Option<u64>], done, part| {
            known.sending = Some(Sending {
                to: "mac".into(),
                files: sizes.iter().map(|size| ("a".into(), *size)).collect(),
                done,
                part,
                ..Sending::default()
            });
            let right = view(&known, &Open::Device("mac".into())).right;
            let one = |f: &File| (f.part, f.size.to_string());
            right.files.iter().map(one).collect::<Vec<_>>()
        };
        let (none, zero) = (String::new, || "0 bytes".to_string());
        assert_eq!(
            bars(&[Some(0), Some(0), Some(0)], 2, 0.6),
            [(1.0, zero()), (1.0, zero()), (0.0, zero())]
        );
        // It is counted: nothing is known yet.
        assert_eq!(bars(&[None], 0, 0.0), [(0.0, none())]);
        assert_eq!(
            bars(&[Some(1000), None], 0, 0.0),
            [(0.0, "1 KB".into()), (0.0, none())]
        );
        // One folder of empty files, and it is there.
        assert_eq!(bars(&[Some(0)], 1, 1.0), [(1.0, zero())]);
    }

    #[test]
    fn who_was_forgotten_meanwhile_is_not_open() {
        let view = view(&known(), &Open::Edit("gone".into()));
        assert!(view.page == Page::Map);
    }

    #[test]
    fn a_name_says_nothing_in_our_place() {
        let says = [
            (w::forget("Mac"), "Forget the \u{2068}Mac\u{2069}?"),
            (w::forget("The Mac"), "Forget \u{2068}The Mac\u{2069}?"),
            (
                w::forget("Asha’s Mac"),
                "Forget \u{2068}Asha’s Mac\u{2069}?",
            ),
            (w::forgotten("Mac"), "The \u{2068}Mac\u{2069} is forgotten"),
            (
                w::forgotten("\u{3164}"),
                "A device without a name is forgotten",
            ),
            (w::shown("\n \u{200b}"), w::NO_NAME),
            (w::shown("a\nb"), "a b"),
        ];
        for (is, should) in says {
            assert_eq!(is, should);
        }
    }
    #[test]
    fn many_files_are_shown() {
        let mut known = known();
        known.sending = Some(Sending {
            to: "mac".into(),
            files: vec![("a".into(), Some(0)); 1000],
            part: 0.5,
            ..Sending::default()
        });
        let right = view(&known, &Open::Device("mac".into())).right;
        assert_eq!(right.files.len(), 1000);
    }

    #[test]
    fn the_second_at_an_edge_has_no_place() {
        let mut known = known();
        known.devices[1].place = Place::Right;
        let seen = view(&known, &Open::Map);
        assert_eq!((seen.devices.len(), seen.shelf.len()), (2, 2));
        assert_eq!(seen.devices[1].id, "mac");
        assert!(seen.shelf.iter().all(|d| d.place == Place::Nowhere));
    }

    #[test]
    fn who_cannot_control_has_no_keys_for_it() {
        let mut known = known();
        known.controls = true;
        let keys = |known: &Known| view(known, &Open::Keys).right.lines.len();
        let all = keys(&known);
        known.controls = false;
        assert_eq!(all - keys(&known), w::KEY_LIST.len());
        known.controls = true;
        let lines = view(&known, &Open::Keys).right.lines;
        assert!(lines.iter().any(|line| line.text.contains("+\u{200b}Esc")));
    }

    #[test]
    fn this_computer_has_its_own_colour_and_says_that_it_is_this_one() {
        let mut known = known();
        (known.name, known.tone) = ("desk".into(), Tone::Plum);
        known.taken = vec![Tone::Coral, Tone::Sky];
        let map = view(&known, &Open::Map);
        let me = &map.devices[0];
        assert_eq!((me.tone, me.line.as_str()), (Tone::Plum, w::THIS_COMPUTER));
        for open in [Open::Settings, Open::Keys] {
            assert_eq!(view(&known, &open).right.said.tone, Tone::Plum);
        }
        let settings = view(&known, &Open::Settings).right;
        assert_eq!(settings.said.text, w::THIS_COMPUTER);
        let row = |part: &Part| part.lines.iter().find(|l| l.name == w::COLOUR).cloned();
        let colour = row(&settings).expect("a row");
        assert_eq!((colour.index, colour.taken), (4, 0b101));
        assert_eq!(
            (colour.kind, colour.text.as_str()),
            (LineKind::Colour, w::SOME_TAKEN)
        );
        // Another computer: only its words say where. One that tells none has the choice here.
        let edit = Open::Edit("mac".into());
        assert_eq!(
            row(&view(&known, &edit).right).unwrap().kind,
            LineKind::Colour
        );
        known.devices[0].own_tone = true;
        let there = row(&view(&known, &edit).right).unwrap();
        assert_eq!(
            (there.kind, there.text.as_str()),
            (LineKind::Text, w::CHANGED_THERE)
        );

        // Before Weave has answered, its name is these words already.
        known.name = w::THIS_COMPUTER.into();
        assert_eq!(view(&known, &Open::Map).devices[0].line, "");
        assert_eq!(view(&known, &Open::Settings).right.said.text, "");
    }

    /// What is wrong now goes first, and the note is there as soon as that is over.
    #[test]
    fn a_note_waits_until_all_else_is_said() {
        type Set = fn(&mut Known, bool);
        let mut known = known();
        known.gone = Some(problem("", "It looked.", press(w::OK, Act::Sight)));
        let bar = |known: &Known| view(known, &Open::Map).bar.text;
        let title = |known: &Known, step| view(known, &Open::Pair(step)).scene.title;
        let wrong: [(Set, &str); 3] = [
            (|known, is| known.paused = is, w::IS_OFF),
            (|known, is| known.no_network = is, w::NO_NETWORK),
            (
                |known, is| known.bar = is.then(|| problem("", w::NOT_COPIED, Press::default())),
                w::NOT_COPIED,
            ),
        ];
        for (set, says) in wrong {
            set(&mut known, true);
            assert_eq!(bar(&known), says);
            assert_ne!(title(&known, Step::Open), w::WAS_REMOVED, "{says}");
            set(&mut known, false);
            assert_eq!(bar(&known), "It looked.", "after {says}");
            for step in [Step::Open, Step::Nothing] {
                assert_eq!(title(&known, step), w::WAS_REMOVED, "after {says}");
            }
        }
        // It comes between nobody who is just making a pair.
        for step in [
            Step::First,
            Step::Code,
            Step::Many,
            Step::Address,
            Step::Gone,
        ] {
            assert_ne!(title(&known, step), w::WAS_REMOVED, "{step:?}");
        }
    }

    #[test]
    fn what_can_be_undone_stays_while_all_is_off() {
        let mut known = known();
        known.paused = true;
        known.pointer = "mac".into();
        assert_eq!(view(&known, &Open::Map).devices[0].line, w::THIS_COMPUTER);
        known.ready = Some(vec!["MacBook".into()]);
        assert_eq!(view(&known, &Open::Map).devices[0].line, w::THIS_COMPUTER);
        assert!(
            view(&known, &Open::Settings)
                .right
                .said
                .text
                .contains("Nobody controls this")
        );
        known.ready = None;
        let gone = known.devices.pop().unwrap();
        known.undo = Some(Undo::Forgot(Box::new(gone)));
        known.gone = Some(problem("", "It looked.", press(w::OK, Act::Sight)));
        assert_eq!(view(&known, &Open::Map).bar.press.act, Act::Undo);
        known.undo = Some(Undo::Moved("moved".into(), vec![]));
        assert_eq!(view(&known, &Open::Edit("mac".into())).said, "moved");
    }
}
