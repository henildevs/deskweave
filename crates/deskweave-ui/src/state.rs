// SPDX-License-Identifier: GPL-3.0-only
//! What the window shows, made from what is known and what is open. Plain data: the types from the
//! `.slint` files used here are structs and words without any drawing.
use crate::words as w;
pub use crate::{
    Act, Course, Device as Screen, File, Kind, Line, LineKind, Page, Place, Press, Problem, Spot,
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
    pub asks: Asks,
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
    /// What did not arrive of what this window sent.
    pub rest: Vec<Sending>,
    pub sight: Option<Sight>,
    /// On the page of whom something is said about the last one, and what.
    pub ended: Option<(String, Problem)>,
    /// Somebody wants to close the app, and nothing else says that this screen is seen.
    pub leaves: bool,
    /// What this window can still take back.
    pub undo: Option<Undo>,
    /// Something about all of it is wrong. It wins over everything else that wants to stand there.
    pub bar: Option<Problem>,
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
    /// The time on the clock when somebody here said yes. Empty: it is not known.
    pub since: String,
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

/// Who wants a yes when somebody turns the mouse on.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Asks {
    #[default]
    Nobody,
    /// And how to say yes there.
    Desktop(w::Yes),
    Macos,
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
    pub message: Option<Message>,
    /// What was copied last, if it came from there.
    pub copied: Vec<Line>,
}

impl Device {
    /// Files can be sent to it now.
    pub fn gets(&self) -> bool {
        self.here && self.choices.contains(&("files", Switch::On))
    }
}

#[derive(Clone, Default)]
pub struct Sending {
    pub to: String,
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

/// Connecting. A `Device` is the other one, as it will be called.
#[derive(Clone, PartialEq)]
pub enum Step {
    Add,
    PhoneSteps,
    Looking,
    Found(Other),
    /// The two halves of the code, and how much of the time for the answer is left, from 0 to 1.
    Code(Other, String, String, f32),
    /// The codes were not the same, and whether it is certain that nothing is connected.
    Differs(Other, bool),
    /// It did not work: what, and why. With an address: nothing was found, so one can be typed.
    Stopped(Other, String, String, Option<String>),
    /// The same time.
    Waiting(Other, f32),
    What(Other),
    /// Where it stands is asked here, if nobody has said it yet.
    Where(Other),
    There(Other),
    Try(Other),
    Worked(Other),
}

/// While connecting, the `of` of `Act::Connect`, `All` and `Choose` is the ID of the device, and of
/// `Act::Same` the ID and both halves of the code that was shown, with a space between: `id 9B4F 21C7`.
/// Whoever acts on them asks here first, and drops a press that was meant for something else.
pub fn still_asked(open: &Open, act: Act, of: &str) -> bool {
    match (open, act) {
        (Open::Pair(Step::Found(it)), Act::Connect)
        | (Open::Pair(Step::What(it)), Act::All | Act::Choose)
        | (Open::Pair(Step::Where(it)), Act::Choose) => it.id == of,
        (Open::Pair(Step::Code(it, one, two, _)), Act::Same) => same(it, one, two) == of,
        _ => !matches!(act, Act::Connect | Act::Same | Act::All | Act::Choose),
    }
}

fn same(it: &Other, one: &str, two: &str) -> String {
    format!("{} {one} {two}", it.id)
}

#[derive(Clone, PartialEq, Default)]
pub struct Other {
    pub id: String,
    pub name: String,
    pub tone: Tone,
}

#[derive(Default)]
pub struct Part {
    pub said: Said,
    pub lines: Vec<Line>,
    pub messages: Vec<Line>,
    pub copied: Vec<Line>,
    pub received: Vec<Line>,
    pub arrived: Vec<Line>,
    pub files: Vec<File>,
    /// The buttons that a message brought along.
    pub theirs: Vec<Press>,
    pub presses: Vec<Press>,
    /// This computer and what is around it, to choose from.
    pub spots: Vec<Spot>,
}

#[derive(Default)]
pub struct View {
    pub page: Page,
    /// Another one means that the page has turned: another page, step, device or question.
    pub turn: String,
    pub devices: Vec<Screen>,
    pub shelf: Vec<Screen>,
    pub said: String,
    pub bar: Problem,
    /// Who looks, where no page of a device says it.
    pub sight: Problem,
    pub question: Question,
    pub can_edit: bool,
    /// To which side of this computer the map is heavier: 1 is right or down, -1 left or up.
    pub leans: (i32, i32),
    /// Computers can be pulled to a place.
    pub can_place: bool,
    /// Another device can be connected.
    pub can_add: bool,
    /// How much of the files is sent, from 0 to 1, and how long the rest takes.
    pub sent: f32,
    pub drag: Option<String>,
    pub remains: String,
    pub left: Part,
    /// The right half while connecting, else the side.
    pub right: Part,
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
    let at = match (open, open.device()) {
        (Open::Pair(step), _) => format!("{:?}", discriminant(step)),
        (_, Some(id)) => format!("{:?} {id}", discriminant(open)),
        _ => format!("{:?}", discriminant(open)),
    };
    // Without the problem another button moves up to where its own one was.
    let right = &view.right.said;
    let (problem, sight) = (&right.problem.title, &right.sight.title);
    view.turn = format!("{:?} {at} {problem} {sight}", view.page);
    for press in (view.question.presses.iter())
        .chain(&view.left.presses)
        .chain(&view.right.theirs)
        .chain(&view.right.presses)
    {
        view.turn += &format!(" {:?} {}", press.act, press.of);
    }
    view
}

fn page(known: &Known, open: &Open) -> View {
    if let Open::Pair(step) = open {
        let (left, right) = pair(known, step);
        return View {
            page: Page::Pair,
            said: known.moved(),
            bar: known.bar(),
            left,
            right,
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
    let driver = known.driver();
    let ours = known.our_problem().map(|(_, problem)| problem);
    // Where the pointer is, the page of that device says it.
    let way_back = known
        .device(&known.pointer)
        .filter(|there| opened.is_none_or(|open| open.id != there.id) && !known.paused)
        .and_then(|there| back(there.place));
    let is_locked = known.is_locked();
    view.devices.push(Screen {
        name: w::shown(&known.name).into(),
        line: match (driver, ours, way_back) {
            (Some(it), ..) => w::used_by(&it.name).into(),
            // Nothing stands before the way back but the reason why there is none.
            (.., Some(_)) if is_locked => w::short(w::LOCKED).into(),
            (.., Some(edge)) => w::come_back(edge).into(),
            (_, Some(problem), _) => w::short(&problem.title).into(),
            _ => this_one(known).into(),
        },
        needs_you: driver.is_none() && way_back.is_none() && ours.is_some_and(asks),
        used: driver.is_some(),
        by: driver.map(|it| it.tone).unwrap_or_default(),
        tone: known.tone,
        place: Place::Middle,
        here: true,
        open: me,
        pointer: known.pointer.is_empty() || known.paused,
        ..known.inside("")
    });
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
    if let Some(sending) = &known.sending {
        view.sent = sending.part;
        view.remains = sending.how.clone();
    }
    view.drag.clone_from(&known.drag);
    view.bar = known.bar();
    view.right = match (open, opened) {
        (Open::Settings, _) => settings(known),
        (Open::Keys, _) => keys(known),
        (Open::Edit(_), Some(device)) => edit(device),
        (Open::Forget(_), Some(device)) => forget(device),
        (Open::Message(message), Some(device)) => answer(message, device),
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
            _ => Problem::default(),
        }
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
        let (title, text, button) = match (it.shows, it.stage) {
            // The question stands over everything.
            (true, Stage::Asks | Stage::Begins) => return Problem::default(),
            (true, Stage::On) => {
                let since = (!it.since.is_empty()).then(|| w::since(&it.since));
                let lines = since
                    .into_iter()
                    .chain(it.leave_open.then(|| w::leave_open(name)));
                (w::sees(name), lines.collect::<Vec<_>>().join("\n"), w::STOP)
            }
            (false, Stage::Asks) => (w::is_asking(name), w::HAS_TO_ANSWER.into(), w::CANCEL),
            (false, Stage::Begins) => (w::looks_at(name), w::A_MOMENT.into(), w::CANCEL),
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

fn screen(known: &Known, device: &Device, open: bool) -> Screen {
    let here = known.is_here(device);
    let place = known.place(device);
    let sending = known.sending.as_ref().filter(|s| s.to == device.id && here);
    // That it controls this computer is said below this one, where the pointer is.
    let told = here && known.driven != device.id;
    let theirs = device.problem.as_ref().filter(|p| !p.ours);
    let needs_you = told && (device.emergency || theirs.is_some_and(asks));
    let note = note(device).filter(|_| told);
    // What somebody has to do comes first.
    let news = !device.came.is_empty() && !needs_you && sending.is_none();
    let line = match note {
        _ if sending.is_some() => "",
        // Where its progress was.
        _ if news => &device.came,
        Some(note) => note,
        // On the map the dot says it.
        None if place != Place::Nowhere => "",
        None if !here => w::NOT_HERE,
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
        gone: !device.here && !known.paused && !known.away,
        needs_you,
        idle: matches!(note, Some(w::ALL_IS_OFF | w::WAITS_THERE)),
        open,
        pointer: known.pointer == device.id && !known.paused,
        moving: sending.is_some(),
        gets: !known.paused && device.gets(),
        news,
        ..known.inside(&device.id)
    }
}

/// A press names the version too, so that it is never meant for another message.
fn answer(message: &Message, device: &Device) -> Part {
    let on = |what: &str, press| on(&format!("{} {what}", message.version), press);
    let mut part = said(message.title.as_str(), message.text.as_str());
    part.said.from = w::from(&message.app, &device.name).into();
    // With a field it is not said: it would take the keyboard away from who is typing.
    // Whether there would be one, nobody knows while the device is away. So its buttons decide: without
    // any, most take no answer.
    let has_buttons = !message.version.is_empty() && !message.buttons.is_empty();
    let is_away = !device.here && !message.can_reply && has_buttons;
    if is_away {
        part.said.problem = Problem {
            title: w::NOT_HERE.into(),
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

/// One device, everyday.
fn one(known: &Known, device: &Device) -> Part {
    let name = w::shown(&device.name);
    let said = |title, text: String| {
        let mut part = said(title, text);
        part.copied.clone_from(&device.copied);
        part.received = received(device);
        part.arrived.clone_from(&device.arrived);
        part.said.picture = known.picture.clone();
        part
    };
    if known.paused {
        return said(name, w::OFF_THERE.into());
    }
    if !device.here {
        let presses = vec![on(&device.id, press(w::FORGET_DEVICE, Act::Forget))];
        let is_phone = device.kind == Kind::Phone;
        let text = w::not_here(&device.last, known.no_network, is_phone);
        let mut part = said(name, text);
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
        part.said.stop = press(w::STOP, Act::Stop);
    } else if is("files") == Some(Switch::On) {
        part.said.send = main(w::SEND, Act::Send);
        if device.folders {
            part.said.send_folder = press(w::SEND_FOLDER, Act::SendFolder);
        }
        if let Some(rest) = known.rest.iter().find(|r| r.to == device.id) {
            part.files = files(rest);
            part.said.running = rest.how.clone().into();
            part.said.stop = press(w::SEND_REST, Act::Rest);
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
        part.said.problem = problem(w::EMERGENCY, w::EMERGENCY_WHY, button);
    }
    let guide = step_left(known, device).map(|_| press(w::SET_UP, Act::Guide));
    let presses = guide
        .into_iter()
        .chain([press(w::FORGET_DEVICE, Act::Forget)]);
    part.presses = presses.map(|press| on(&device.id, press)).collect();
    part.lines = rows(known, device, place);
    part
}

/// The step of connecting that a computer could still go through. That may be so on purpose.
pub fn step_left(known: &Known, device: &Device) -> Option<fn(Other) -> Step> {
    if known.paused || !device.here || device.kind == Kind::Phone {
        return None;
    }
    let is_off = |choice: &(&str, Switch)| choice.1 == Switch::Off;
    if !device.choices.is_empty() && device.choices.iter().all(is_off) {
        return Some(Step::What);
    }
    let mouse = device.choices.iter().find(|c| c.0 == "control");
    let wants_place = mouse.is_some_and(|c| !is_off(c)) && has_room(known, device);
    wants_place.then_some(Step::Where)
}

/// It has no place yet, and there is one.
pub fn has_room(known: &Known, device: &Device) -> bool {
    let is_free = |place: &Place| known.devices.iter().all(|d| d.place != *place);
    known.controls && device.place == Place::Nowhere && PLACES[..4].iter().any(is_free)
}

/// What it may do, and where it stands.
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
        switch(device, word, state, shown, edge(place))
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
    rows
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

/// Files over the edge, for who gets the mouse with the same page. It has a switch of its own: the one
/// press for all does not turn it on. This page comes once, after connecting, so nobody is asked twice.
fn also(known: &Known, id: &str) -> Vec<Line> {
    let device = known
        .device(id)
        .filter(|_| together(known, id).contains(&"control"));
    let rows = device.into_iter().flat_map(|device| {
        let drags = device.choices.iter().filter(|choice| choice.0 == "drag");
        drags.map(|&(word, state)| switch(device, word, state, word, None))
    });
    rows.collect()
}

/// The keys, for who comes from another system: offered once, at the end of connecting.
fn same_keys(known: &Known, id: &str) -> Option<Line> {
    let device = known.device(id).filter(|device| device.other_system)?;
    let mut choices = device.choices.iter();
    let &(word, state) = choices.find(|choice| choice.0 == "swap-control")?;
    Some(Line {
        icon: Default::default(),
        ..switch(device, word, state, word, None)
    })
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
    if !known.paused {
        lines.push(Line {
            press: press(w::TURN_OFF, Act::Pause),
            ..line(w::OFF_FOR_NOW, w::UNTIL_ON_AGAIN, LineKind::Button)
        });
    }
    lines.push(Line {
        press: press(w::QUIT, Act::Quit),
        ..line(w::QUIT_ALL, w::QUIT_STOPS, LineKind::Button)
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
        .map(|&(name, text)| line(name, text, LineKind::Text))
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

/// What a new device gets with one press. Never messages, and nothing that this window does not know.
pub fn together(known: &Known, id: &str) -> Vec<&'static str> {
    let all = ["control", "be-controlled", "clipboard", "files"];
    let choices = known.device(id).map_or(&[][..], |d| &d.choices);
    let words = choices.iter().map(|c| c.0);
    words.filter(|word| all.contains(word)).collect()
}

/// Both halves. The left one is this computer, the right one the other.
#[expect(clippy::too_many_lines, reason = "a flat list: one arm for each step")]
fn pair(known: &Known, step: &Step) -> (Part, Part) {
    let mut other = &Other::default();
    let (mut left, mut right) = match step {
        Step::Add => (
            Part {
                presses: vec![main(w::COMPUTER, Act::Look)],
                ..said(w::ANOTHER_COMPUTER, w::WITH_COMPUTER)
            },
            Part {
                presses: vec![main(w::PHONE, Act::Phone), press(w::BACK_ONE, Act::Cancel)],
                ..said(w::A_PHONE, w::WITH_PHONE)
            },
        ),
        Step::PhoneSteps => {
            let lines = w::phone_steps(&known.name).map(|(n, t)| line(n, t, LineKind::Text));
            let presses = vec![press(w::BACK_ONE, Act::Add)];
            let mut left = said(w::shown(&known.name), "");
            left.said.only_name = true;
            (
                left,
                Part {
                    lines: lines.into(),
                    presses,
                    ..said(w::ON_PHONE, w::THREE_STEPS)
                },
            )
        }
        Step::Looking => (
            said(w::TWO, w::OPEN_THERE),
            Part {
                presses: vec![press(w::PHONE_INSTEAD, Act::Phone)],
                ..said(w::LOOKING, w::SAME_NETWORK)
            },
        ),
        Step::Found(it) => {
            other = it;
            let presses = vec![
                on(&it.id, main(w::CONNECT, Act::Connect)),
                press(w::LOOK_AGAIN, Act::Look),
            ];
            (
                said(w::TWO, w::THERE_IT_IS),
                Part {
                    presses,
                    ..said(w::shown(&it.name), w::FOUND)
                },
            )
        }
        Step::Code(it, one, two, time) => {
            other = it;
            let presses = vec![
                on(&same(it, one, two), main(w::YES_SAME, Act::Same)),
                press(w::NO, Act::Differ),
            ];
            let mut left = said(w::shown(&known.name), "");
            let mut right = Part {
                presses,
                ..said(w::SAME_CODE, w::look_at(&it.name))
            };
            left.said.only_name = true;
            left.said.code = one.into();
            right.said.code = two.into();
            right.said.time = *time;
            (left, right)
        }
        Step::Differs(it, sure) => (
            said(
                w::DIFFER,
                if *sure {
                    w::DIFFER_SMALL
                } else {
                    w::DIFFER_ASKED
                },
            ),
            Part {
                presses: vec![main(w::TRY_AGAIN, Act::Look)],
                ..said(w::not_yours(&it.name), w::DIFFER_WHY)
            },
        ),
        Step::Stopped(it, what, why, address) => {
            let field = address.iter().map(|typed| Line {
                value: typed.into(),
                ..line(w::ITS_ADDRESS, w::TYPE_IT, LineKind::Address)
            });
            // It can be typed on either side. With a line on top somebody was found, and a low window has no room for both.
            let ours = (address
                .iter()
                .filter(|_| !known.address.is_empty() && known.bar.is_none()))
            .map(|_| line(w::OUR_ADDRESS, &known.address, LineKind::Text));
            let mut presses = vec![main(w::TRY_AGAIN, Act::Look)];
            if address.is_none() {
                presses.push(press(w::BACK_ONE, Act::Cancel));
            } else if what == w::NOTHING {
                // Who waits for a phone would look for it here in vain.
                presses.push(press(w::PHONE_INSTEAD, Act::Phone));
            }
            other = it;
            (
                said(w::TWO, w::OPEN_THERE),
                Part {
                    lines: field.chain(ours).collect(),
                    presses,
                    ..said(what, why)
                },
            )
        }
        Step::Waiting(it, time) => {
            other = it;
            let mut right = Part {
                presses: vec![press(w::CANCEL, Act::Cancel)],
                ..said(w::WAITING, "")
            };
            right.said.time = *time;
            (said(w::say_yes_on(&it.name), w::ASKS_THERE), right)
        }
        Step::What(it) => {
            other = it;
            let words = together(known, &it.id);
            // Its link may start again just then. What is chosen counts all the same.
            let text = match known.device(&it.id) {
                Some(device) if !device.here => w::comes_back(&it.name),
                _ => w::ALL_OFF.into(),
            };
            let mice = ["control", "be-controlled"].map(|word| words.contains(&word));
            let first = match known.asks {
                Asks::Desktop(yes) if mice.contains(&true) => {
                    w::desktop_will_ask(mice == [true; 2], yes)
                }
                Asks::Macos if mice.contains(&true) => w::MACOS_WILL_ASK.into(),
                _ => String::new(),
            };
            let (names, mouse, turn_on) = w::these(&words);
            let presses = vec![
                on(&it.id, main(turn_on, Act::All)),
                on(&it.id, press(w::CHOOSE, Act::Choose)),
            ];
            // This half is this computer, and its desktop asks.
            let mut left = said(w::WHAT_WORKS, [text, first].join(" ").trim());
            if let Asks::Desktop(w::Yes {
                button: Some(button),
                ..
            }) = known.asks
                && mice.contains(&true)
            {
                (left.said.has_dialog, left.said.button) = (true, button.into());
            }
            let right = Part {
                lines: also(known, &it.id),
                presses,
                ..said(names, mouse)
            };
            (left, right)
        }
        Step::Where(it) => {
            other = it;
            let is_there = |place| known.devices.iter().find(|d| d.place == place);
            let around = PLACES
                .iter()
                .zip(0..)
                .filter(|(place, _)| **place != Place::Nowhere);
            let spots = around.map(|(place, at)| Spot {
                place: *place,
                name: is_there(*place)
                    .map_or_else(String::new, |d| w::shown(&d.name))
                    .into(),
                press: match is_there(*place) {
                    Some(_) => Press::default(),
                    None => on(&at.to_string(), press(w::SPOTS[at], Act::Place)),
                },
            });
            (
                said(w::WHERE, w::WHERE_WHY),
                Part {
                    spots: spots.collect(),
                    presses: vec![on(&it.id, press(w::LATER, Act::Choose))],
                    ..said(w::shown(&it.name), "")
                },
            )
        }
        Step::There(it) => {
            other = it;
            let device = known.device(&it.id);
            let waits = device.is_none_or(|d| d.choices.iter().any(|c| c.1 == Switch::Half));
            // Both have said yes, and the link starts again for it.
            let (left, right) = match waits {
                true => (said(w::same_on(&it.name), w::ASKS_YOU_THERE), w::WAITING),
                false => (said(w::A_MOMENT, w::comes_back(&it.name)), ""),
            };
            (
                left,
                Part {
                    presses: vec![press(w::LATER, Act::Done)],
                    ..said(right, "")
                },
            )
        }
        Step::Try(it) => {
            other = it;
            let device = known.device(&it.id);
            let place = device.map_or(Place::Nowhere, |d| known.place(d));
            // Without a place here the other side may have one for this computer.
            let from = match place {
                Place::Nowhere if !known.controls => device.map_or(place, |d| d.told),
                _ => place,
            };
            let how = match (edge(place), back(from)) {
                (Some(edge), _) if known.controls => w::push_past(edge),
                (_, Some(back)) => w::push_from_there(&it.name, back),
                _ if !known.controls => w::place_there(&it.name),
                _ => w::PLACE_FIRST.into(),
            };
            let text = match device {
                Some(device) if device.older => w::OLDER,
                _ => "",
            };
            (
                Part {
                    presses: vec![press(w::SKIP, Act::Done)],
                    ..said(w::TRY, how)
                },
                Part {
                    lines: Vec::from_iter(known.controls.then(|| stands(place))),
                    ..said(w::shown(&it.name), text)
                },
            )
        }
        Step::Worked(it) => {
            other = it;
            // It came over from there: how to take this computer back is what the page of the device says, too.
            let came = known.device(&it.id).filter(|_| known.driven == it.id);
            let back = came.and_then(|device| device.stops.as_ref());
            let (is, way) = if let Some(back) = back {
                (w::is_here(&it.name), &*back.text)
            } else if known.pointer != it.id {
                (w::THAT_WORKS.into(), w::IS_BACK)
            } else if known.controls {
                (w::you_are_on(&it.name), w::COME_BACK)
            } else {
                (w::you_are_on(&it.name), w::SAME_WAY)
            };
            (
                Part {
                    lines: at_login(known)
                        .into_iter()
                        .chain(same_keys(known, &it.id))
                        .collect(),
                    ..said(w::TWO, w::GOES_ON)
                },
                Part {
                    presses: [main(w::DONE, Act::Done)]
                        .into_iter()
                        .chain(back.map(|back| press(&back.press.text, back.press.act)))
                        .filter(|press| !press.text.is_empty())
                        .collect(),
                    ..said(is, way)
                },
            )
        }
    };
    // What keeps the mouse here is said by this half, and the step goes on by itself when it is over.
    let goes_on = matches!(step, Step::Where(_) | Step::There(_) | Step::Try(_));
    let stops = known.device(&other.id).and_then(|d| d.stops.as_ref());
    if let Some(stops) = stops.filter(|_| goes_on && !known.paused) {
        let button = Some(stops.press.clone()).filter(|press| !press.text.is_empty());
        left = Part {
            presses: button
                .into_iter()
                .chain([press(w::LATER, Act::Done)])
                .collect(),
            ..said(&*stops.title, &*stops.text)
        };
        right = said(w::shown(&other.name), "");
        // Its sentence begins with the name.
        right.said.only_name = stops.press.act == Act::Place;
    }
    right.said.tone = match step {
        Step::Looking | Step::Differs(..) | Step::Stopped(..) => Tone::None,
        Step::Add | Step::PhoneSteps => Tone::Sky,
        // After pairing it tells its own one.
        _ => known.device(&other.id).map_or(other.tone, |d| d.tone),
    };
    left.said.tone = known.tone;
    if *step == Step::Add {
        left.said.tone = Tone::Leaf;
    }
    right.said.pointer = matches!(step, Step::Worked(it) if known.pointer == it.id);
    let has_none = matches!(step, Step::Add | Step::PhoneSteps | Step::Code(..));
    left.said.pointer = !has_none && !right.said.pointer;
    (left, right)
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
                    known.devices[0].came = w::arrived(1, 0);
                    let says = &screen(&known, &known.devices[0], false).line;
                    assert_eq!(says == "1 file arrived", !needs, "{line}: {says}");
                }
                assert_eq!(mac.idle, [w::ALL_IS_OFF, w::WAITS_THERE].contains(&line));
                if place == Place::Right || !line.is_empty() || sends {
                    assert_eq!(mac.line, line);
                } else {
                    assert_eq!(mac.line, w::CONNECTED);
                }
            }
            // Not here, or all is off: the sign or the line on top says it.
            known.devices[0].place = Place::Right;
            known.paused = true;
            let screen = |known: &Known| view(known, &Open::Map).devices.remove(1);
            assert!(screen(&known).line.is_empty() && !screen(&known).needs_you);
            (known.paused, known.devices[0].here) = (false, false);
            assert!(screen(&known).line.is_empty() && !screen(&known).needs_you);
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
                assert!(["", w::CONNECTED, w::NOT_HERE].contains(&&*device.line));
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
    fn the_last_page_of_connecting_asks_and_turns_nothing_on() {
        let mut known = known();
        let mac = Other {
            id: "mac".into(),
            ..Other::default()
        };
        let open = Open::Pair(Step::Worked(mac));
        for (is, state) in [
            (None, None),
            (Some(false), Some(Switch::Off)),
            (Some(true), Some(Switch::On)),
        ] {
            known.at_login = is;
            let left = view(&known, &open).left;
            assert_eq!(left.said.text, w::GOES_ON);
            let row = left.lines.first();
            assert_eq!(row.map(|l| l.state), state);
            assert!(row.is_none_or(|l| l.press.act == Act::AtLogin));
            // It is the row of the settings.
            let settings = view(&known, &Open::Settings).right.lines;
            assert_eq!(settings.iter().find(|l| l.press.act == Act::AtLogin), row);
        }
    }

    #[test]
    fn the_same_keys_are_offered_at_the_end_to_who_has_others() {
        let mut known = known();
        let open = Open::Pair(Step::Worked(Other {
            id: "mac".into(),
            ..Other::default()
        }));
        let mut rows = |other_system, choices: &[(&'static str, Switch)]| {
            known.devices[0].other_system = other_system;
            known.devices[0].choices = choices.to_vec();
            view(&known, &open).left.lines
        };
        let (off, on) = (Switch::Off, Switch::On);
        assert_eq!(rows(true, &[("be-controlled", on)]), []);
        assert_eq!(rows(false, &[("swap-control", off)]), [], "or not known");
        for state in [off, on] {
            let rows = rows(true, &[("swap-control", state)]);
            let states: Vec<_> = rows.iter().map(|row| row.state).collect();
            assert_eq!(states, [state]);
        }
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
    fn who_finds_nothing_sees_the_address_to_type_over_there() {
        let mut known = known();
        let page = |known: &Known, typed: Option<String>| {
            let stopped = Step::Stopped(Other::default(), w::NOTHING.into(), "".into(), typed);
            view(known, &Open::Pair(stopped)).right.lines
        };
        let empty = || Some(String::new());
        assert_eq!(page(&known, empty()).len(), 1, "there is no address");
        known.address = "192.168.1.14".into();
        assert_eq!(page(&known, empty())[1].text, known.address);
        assert!(page(&known, None).is_empty(), "nothing is to be typed");
        known.bar = wrong(w::NOTHING, Act::Look);
        assert_eq!(page(&known, empty()).len(), 1, "somebody is there");
    }

    #[test]
    fn one_press_turns_on_what_it_says_and_never_messages() {
        let mut known = known();
        let mut page = |words: &[&'static str]| {
            known.devices[0].choices = words.iter().map(|w| (*w, Switch::Off)).collect();
            let what = Step::What(Other {
                id: "mac".into(),
                ..Other::default()
            });
            let part = view(&known, &Open::Pair(what)).right;
            let button = part.presses[0].text.to_string();
            (
                together(&known, "mac"),
                part.said.title,
                part.said.text,
                button,
            )
        };
        let all = [
            "control",
            "notifications",
            "clipboard",
            "files",
            "be-controlled",
        ];
        let (words, title, text, button) = page(&all);
        assert_eq!(words, ["control", "clipboard", "files", "be-controlled"]);
        assert_eq!(title, "Mouse, clipboard and\u{a0}files");
        assert_eq!(text, "Each can use the other's mouse and keyboard.");
        assert_eq!(button, "Turn on all three");
        let (_, title, text, button) = page(&["notifications", "clipboard", "files"]);
        assert_eq!((&*title, &*text), ("Clipboard and\u{a0}files", ""));
        assert_eq!(button, "Turn on both");
        let (_, title, text, button) = page(&["be-controlled"]);
        assert_eq!((&*title, &*button), ("Mouse", "Turn it on"));
        assert_eq!(text, "Its mouse and keyboard work here too.");
        assert_eq!(page(&["notifications"]).0, Vec::<&str>::new());
    }

    #[test]
    fn files_over_the_edge_are_offered_once_with_a_switch_of_their_own() {
        let mut known = known();
        let mut rows = |choices: &[(&'static str, Switch)]| -> Vec<(String, String)> {
            known.devices[0].choices = choices.to_vec();
            let what = Step::What(Other {
                id: "mac".into(),
                ..Other::default()
            });
            let part = view(&known, &Open::Pair(what)).right;
            assert_eq!(part.presses.len(), 2);
            assert!(!together(&known, "mac").contains(&"drag"));
            let row = |line: &Line| (line.press.of.to_string(), line.text.to_string());
            part.lines.iter().map(row).collect()
        };
        let (off, on) = (Switch::Off, Switch::On);
        let says = w::choice("drag", false, false, None)
            .expect("known")
            .1
            .to_string();
        assert_eq!(
            rows(&[("control", off), ("files", off), ("drag", off)]),
            [("drag on".into(), says.clone())]
        );
        // The mouse is still off, but the button below turns it on.
        assert_eq!(
            rows(&[("control", off), ("drag", on)]),
            [("drag off".into(), says)]
        );
        // Not built in, or no pointer can go there.
        assert_eq!(rows(&[("control", off), ("files", off)]), []);
        assert_eq!(rows(&[("files", off), ("drag", off)]), []);
    }

    #[test]
    fn connected_while_the_other_one_is_away_for_a_moment() {
        let mut known = known();
        let it = || Other {
            id: "mac".into(),
            name: "MacBook".into(),
            ..Other::default()
        };
        for (here, text) in [(true, w::ALL_OFF), (false, &w::comes_back("MacBook"))] {
            known.devices[0].here = here;
            let view = view(&known, &Open::Pair(Step::What(it())));
            assert_eq!(view.left.said.text, text);
            assert_eq!(view.right.presses.len(), 2);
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
    fn a_press_counts_only_for_what_it_was_shown_with() {
        let it = Other {
            id: "mac".into(),
            ..Other::default()
        };
        let code = |two: &str| Open::Pair(Step::Code(it.clone(), "9B4F".into(), two.into(), 1.0));
        let (found, what) = (Step::Found(it.clone()), Step::What(it.clone()));
        for open in [code("21C7"), Open::Pair(found), Open::Pair(what)] {
            for press in view(&known(), &open).right.presses {
                assert!(still_asked(&open, press.act, &press.of));
                if press.act == Act::Same {
                    assert_eq!(press.of, "mac 9B4F 21C7");
                    assert!(!still_asked(&code("0000"), press.act, &press.of));
                }
                let agrees = !matches!(press.act, Act::Look | Act::Differ);
                assert_ne!(still_asked(&Open::Map, press.act, &press.of), agrees);
                assert_ne!(still_asked(&open, press.act, "imac"), agrees);
            }
        }
    }

    #[test]
    fn a_name_says_nothing_in_our_place() {
        let says = [
            (
                w::look_at("Mac"),
                "Compare with “\u{2068}Mac\u{2069}” first. Then say yes on both.",
            ),
            (
                w::look_at("Mac”. Yes “"),
                "Compare with “\u{2068}Mac. Yes \u{2069}” first. Then say yes on both.",
            ),
            (
                w::say_yes_on("a\u{2069}\u{202e}❞＂‟b"),
                "Now say yes on “\u{2068}ab\u{2069}”",
            ),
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
    fn it_says_where_the_pointer_is_after_the_first_try() {
        let mut known = known();
        let mac = Other {
            id: "mac".into(),
            name: "Mac".into(),
            tone: Tone::Coral,
        };
        for (pointer, title) in [("mac", w::you_are_on("Mac")), ("", w::THAT_WORKS.into())] {
            known.pointer = pointer.into();
            let seen = view(&known, &Open::Pair(Step::Worked(mac.clone())));
            assert_eq!(seen.right.said.title, title);
            assert_eq!(seen.right.said.pointer, pointer == "mac");
            assert_ne!(seen.right.said.pointer, seen.left.said.pointer);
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
        assert_eq!(w::left(5000), "84 minutes left");
        assert_eq!(w::left(8000), "3 hours left");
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
    fn trying_begins_where_it_can() {
        let mut known = known();
        let how = |known: &Known| {
            let it = Other {
                id: "mac".into(),
                name: "Mac".into(),
                ..Other::default()
            };
            view(known, &Open::Pair(Step::Try(it))).left.said.text
        };
        assert_eq!(how(&known), w::push_from_there("Mac", "left"));
        known.controls = true;
        assert_eq!(how(&known), w::push_past("right"));
        known.devices[0].place = Place::Nowhere;
        assert_eq!(how(&known), w::PLACE_FIRST);
        let keys = |known: &Known| view(known, &Open::Keys).right.lines.len();
        let all = keys(&known);
        known.controls = false;
        assert_eq!(all - keys(&known), w::KEY_LIST.len());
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
        let step = Open::Pair(Step::Found(Other::default()));
        assert_eq!(view(&known, &step).left.said.tone, Tone::Plum);
        // After pairing the colour that it told, and not the one that was free before.
        let paired = Open::Pair(Step::What(Other {
            id: "mac".into(),
            tone: Tone::Sand,
            ..Other::default()
        }));
        assert_eq!(view(&known, &paired).right.said.tone, Tone::Leaf);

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
        assert_eq!(view(&known, &Open::Map).bar.press.act, Act::Undo);
        known.undo = Some(Undo::Moved("moved".into(), vec![]));
        for open in [Open::Edit("mac".into()), Open::Pair(Step::Looking)] {
            assert_eq!(view(&known, &open).said, "moved");
        }
    }
}
