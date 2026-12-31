// SPDX-License-Identifier: GPL-3.0-only
//! Connecting two computers, page by page: what stands on each of them, and how far the ribbons have come.
use crate::state::{Known, PLACES, Tone, edge};
use crate::words::walk as w;
use crate::{Act, Place, Press, Rope, Sign, Tie, Tile};

/// The pages of the walk, in its order, and then those for what may go wrong.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Step {
    /// The system will ask as soon as the service runs.
    First,
    #[default]
    Open,
    Code,
    Share,
    /// macOS has to allow the mouse and keyboard.
    Allow,
    Stands,
    /// GNOME or KDE has to allow it.
    Desktop,
    Go,
    /// The mouse has gone over.
    Over,
    /// It is finished: the mouse is back, or nothing of it is shared.
    Back,
    /// Nothing was found, although both have it open.
    Nothing,
    Address,
    Offline,
    /// Several show a number.
    Many,
    Gone,
    Unheard,
    Unfinished,
    /// Somebody sees this screen, and would see the number, too.
    Seen,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum System {
    #[default]
    Linux,
    Mac,
    Windows,
}

impl System {
    #[must_use]
    pub const fn here() -> Self {
        if cfg!(target_os = "macos") {
            Self::Mac
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Linux
        }
    }
}

/// What a system still has to allow, before the mouse and keyboard work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asks {
    Accessibility,
    /// This computer is controlled.
    Controlled,
    /// It controls the other one.
    Controls,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Way {
    #[default]
    Both,
    /// This computer acts on the other one, or the other way round.
    To,
    From,
}

/// The four things, in the order in which they stand, and as the service calls them.
pub const THINGS: [&str; 4] = ["control", "screen", "clipboard", "files"];

/// Everything that a page needs, beyond its name.
#[derive(Clone, Default)]
pub struct Walk {
    pub system: System,
    /// The other one.
    pub other: Other,
    /// So many screens here it sees.
    pub screens: u64,
    /// Another computer is connected already: there is a desk to go back to.
    pub more: bool,
    /// Beside the other one a third computer stands there, seen from here.
    pub taken: Vec<Place>,
    /// It takes longer than it should.
    pub late: bool,
    /// Those that show a number, or wait for one.
    pub many: Vec<Other>,
    /// Those that were left out here with "Not this one", the last one first.
    pub left: Vec<Other>,
    pub number: Number,
    /// Nobody has answered at this address.
    pub silent: Option<String>,
    /// This computer asks, and the other one shows that.
    pub asks_here: bool,
    /// The other one has not answered the last choice yet.
    pub waits: bool,
    pub on: Vec<&'static str>,
    pub way: Way,
    /// What the other one may use here, by the settings of this computer alone, and the page does not name otherwise.
    /// Before the two are connected there is nothing.
    pub on_here: Vec<(&'static str, Way)>,
    /// What an administrator has locked, and what one of the two cannot do.
    pub locked: Vec<&'static str>,
    pub cannot: Vec<&'static str>,
    pub asks: Option<Asks>,
    /// It is a desktop of KDE. Else GNOME: only these two ask.
    pub kde: bool,
    /// Somebody said no there.
    pub refused: bool,
    /// Where the other one stands, seen from here.
    pub side: Place,
    /// Where this one stands, seen from there.
    pub told: Place,
    /// The side that was chosen over there does not fit here.
    pub clash: String,
    /// What keeps the mouse from going over, if that is known.
    pub why: String,
    /// The mouse came here, and did not leave.
    pub came: bool,
    /// The keyboard that it belongs to is one of a Mac.
    pub mac_keys: bool,
    /// Another program has the port here, so nobody is found.
    pub port_taken: bool,
}

#[derive(Clone, Default, PartialEq)]
pub struct Number {
    /// This computer shows it.
    pub shows: Option<String>,
    pub typed: String,
    pub wrong: bool,
    /// Somebody else typed one there, twice in a row.
    pub was_busy: bool,
    /// Three wrong ones: this computer stopped it, or the other one.
    pub stopped: Option<Stopped>,
    /// This one has asked to show it, so it does not ask again.
    pub was_moved: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stopped {
    Here,
    There,
}

#[derive(Clone, PartialEq, Default)]
pub struct Other {
    pub id: String,
    pub name: String,
    pub tone: Tone,
    /// Not the first one with this name on the page where one of several is chosen: "(2)".
    pub mark: String,
}

/// One page.
#[derive(Default)]
pub struct Scene {
    pub title: String,
    pub text: String,
    pub presses: Vec<Press>,
    /// What stands behind their names, if anything does.
    pub marks: Vec<slint::SharedString>,
    /// With whom, and what, below the text.
    pub shared: String,
    pub signs: Vec<Sign>,
    /// They have their room already, but are neither seen nor pressed yet.
    pub waits: bool,
    /// The large number, or the address of this computer.
    pub number: String,
    pub is_address: bool,
    /// Four places for what is typed. The number is what stands in them.
    pub places: bool,
    /// An address can be typed. What was typed before.
    pub field: Option<String>,
    pub ropes: Vec<Rope>,
    pub ties: Vec<Tie>,
    pub tiles: Vec<Tile>,
    /// Which of the three arrows is chosen: to the left, both, to the right. Below 0 there are none.
    pub arrow: i32,
    pub names: [String; 2],
}

fn press(text: &str, of: &str) -> Press {
    Press {
        text: text.into(),
        act: Act::Walk,
        of: of.into(),
        main: false,
    }
}
/// The one button that most people want.
fn main(text: &str, of: &str) -> Press {
    Press {
        main: true,
        ..press(text, of)
    }
}
fn say(title: impl Into<String>, text: impl Into<String>, presses: Vec<Press>) -> Scene {
    Scene {
        title: title.into(),
        text: text.into(),
        presses,
        arrow: -1,
        ..Scene::default()
    }
}

/// Where a ribbon waits that is not there: outside, with all of its strips.
const AWAY: f32 = -9.0;
/// Across the whole picture.
const WOVEN: f32 = 112.0;

/// The page, with everything that stands on it.
#[must_use]
pub fn scene(known: &Known, step: Step) -> Scene {
    let walk = &known.walk;
    let mut scene = match step {
        Step::First | Step::Open | Step::Nothing | Step::Offline | Step::Seen => looks(walk, step),
        Step::Address => address(known),
        Step::Many | Step::Code => code(walk, step),
        Step::Share => share(known),
        Step::Allow | Step::Desktop => system(walk, step),
        Step::Stands => stands(known),
        Step::Go => go(known),
        Step::Over if walk.came => {
            let edge = edge(walk.side).unwrap_or_default();
            say(w::IT_WORKS, w::push_back(edge, walk.mac_keys), vec![])
        }
        Step::Over => say(w::mouse_is_on(&walk.other.name), "", vec![]),
        Step::Back => {
            let presses = vec![main(w::DONE, "done"), press(w::CHANGE, "change")];
            Scene {
                waits: walk.waits,
                ..say(w::CONNECTED, w::result(walk, &known.name), presses)
            }
        }
        Step::Gone => say(
            w::is_gone(&walk.other.name),
            w::open_again(&known.name),
            vec![press(w::BACK, "back")],
        ),
        Step::Unheard => {
            let title = w::does_not_answer(&walk.other.name);
            say(title, w::BY_ITSELF, vec![main(w::CLOSE, "done")])
        }
        Step::Unfinished => {
            let again = vec![main(w::CHOOSE_AGAIN, "change")];
            say(w::NOT_FINISHED, w::NOTHING_YET, again)
        }
    };
    if !walk.on_here.is_empty() {
        let other = &walk.other.name;
        let signs = walk.on_here.iter().map(|(word, way)| {
            let at = THINGS.iter().position(|thing| thing == word);
            Sign {
                word: (*word).into(),
                text: w::sign(w::THINGS[at.unwrap_or_default()], *way, other).into(),
            }
        });
        (scene.shared, scene.signs) = (w::shared_with(other), signs.collect());
        if scene.text == w::NOTHING_YET {
            scene.text.clear();
        }
    }
    scene.ropes = ropes(known, step);
    scene
}

/// Before another one is found.
fn looks(walk: &Walk, step: Step) -> Scene {
    let back = || press(w::BACK, "back");
    match (step, walk.system) {
        (Step::First, System::Windows) => {
            let go = vec![main(w::GO_ON, "start")];
            say(w::WINDOWS_ASKS, w::WINDOWS_WHY, go)
        }
        (Step::First, _) => say(w::MAC_ASKS, w::MAC_WHY, vec![main(w::GO_ON, "start")]),
        (Step::Nothing, system) => {
            let mut presses = vec![press(w::BY_ADDRESS, "address"), press(w::BACK, "back")];
            match system {
                System::Linux => presses[0].main = true,
                System::Mac => presses.insert(0, main(w::OPEN_SETTINGS, "system")),
                System::Windows => presses.insert(0, main(w::OPEN_FIREWALL, "system")),
            }
            let why = match system {
                _ if walk.port_taken => w::PORT_TAKEN,
                System::Mac => w::NO_SIGHT_MAC,
                _ => w::NO_SIGHT,
            };
            say(w::CANNOT_SEE, why, presses)
        }
        (Step::Offline, _) => {
            let out = Vec::from_iter(walk.more.then(back));
            say(w::OFFLINE, w::OFFLINE_WHY, out)
        }
        (Step::Seen, _) => {
            let stop = vec![main(w::STOP_IT, "unseen"), back()];
            let title = w::is_seen(&walk.other.name, walk.screens);
            say(title, w::WOULD_SEE, stop)
        }
        _ => {
            let again = |it: &Other| press(&w::again(&it.name), &format!("again {}", it.id));
            let mut presses: Vec<_> = walk.left.iter().map(again).collect();
            presses.extend(walk.late.then(|| press(w::IS_OPEN, "nothing")));
            presses.extend(walk.more.then(back));
            let text = match &walk.left[..] {
                [] if walk.late => w::STILL_LOOKING,
                [] => w::LOOKING,
                [_] => w::LEFT_ONE,
                _ => w::LEFT_SOME,
            };
            Scene {
                marks: marks(&walk.left),
                ..say(w::OPEN_THERE, text, presses)
            }
        }
    }
}

fn marks(all: &[Other]) -> Vec<slint::SharedString> {
    all.iter().map(|it| it.mark.as_str().into()).collect()
}

fn address(known: &Known) -> Scene {
    let presses = vec![main(w::CONNECT, "call"), press(w::BACK, "nothing")];
    let (title, text) = match known.walk.silent {
        Some(_) => (w::NOBODY_ANSWERS, w::CHECK_ADDRESS),
        None => (w::TYPE_THIS, ""),
    };
    Scene {
        number: known.address.clone(),
        is_address: true,
        field: Some(known.walk.silent.clone().unwrap_or_default()),
        ..say(title, text, presses)
    }
}

fn code(walk: &Walk, step: Step) -> Scene {
    let other = &walk.other.name;
    let not_this = || press(w::NOT_THIS, "aside");
    let number = &walk.number;
    if step == Step::Many {
        let one = |it: &Other| press(&w::shown(&it.name), &format!("one {}", it.id));
        // Anybody can say that it shows one. So there is always another way on.
        let others = walk.many.iter().map(one);
        let presses = others.chain([press(w::SHOW_HERE, "show")]).collect();
        return Scene {
            marks: marks(&walk.many),
            ..say(w::WHERE_IS_IT, "", presses)
        };
    }
    match (number.stopped, &number.shows) {
        (Some(Stopped::Here), _) => {
            let new = vec![main(w::NEW_NUMBER, "new"), not_this()];
            say(w::THREE_WRONG, w::ONLY_IF_YOU, new)
        }
        (Some(Stopped::There), _) => say(w::TOO_MANY, w::press_new_on(other), vec![not_this()]),
        (None, Some(shows)) => Scene {
            number: shows.clone(),
            ..say(w::TYPE_THIS, w::ONLY_TRUSTED, vec![not_this()])
        },
        (None, None) => {
            let mut presses = vec![press(w::SHOW_HERE, "show"), not_this()];
            if number.was_moved {
                presses.remove(0);
            }
            let (title, text) = match (number.wrong, number.was_busy) {
                (true, _) => (w::ANOTHER_NUMBER.into(), w::shows_new(other)),
                (_, true) => (w::what_shows(other), w::WAS_BUSY.into()),
                _ => (w::what_shows(other), String::new()),
            };
            Scene {
                number: number.typed.clone(),
                places: true,
                ..say(title, text, presses)
            }
        }
    }
}

fn share(known: &Known) -> Scene {
    let walk = &known.walk;
    let other = &walk.other.name;
    if !walk.asks_here {
        let here = vec![press(w::CHOOSE_HERE, "take")];
        return say(w::CONNECTED, w::choose_there(other), here);
    }
    let is_on = |word: &&str| walk.on.contains(word);
    let ties = THINGS.iter().zip(w::THINGS);
    let ties = ties.filter(|(word, _)| !walk.cannot.contains(word));
    let ties = ties.map(|(word, text)| Tie {
        word: (*word).into(),
        text: (*text).into(),
        on: is_on(word),
        locked: walk.locked.contains(word),
    });
    let nothing = walk.on.is_empty();
    let text = match (nothing || walk.way == Way::Both, &walk.locked[..]) {
        (false, _) => w::one_way(walk, &known.name),
        (true, []) => String::new(),
        (true, locked) => w::has_locked(locked),
    };
    let presses = match nothing {
        true => vec![main(w::SHARE_ALL, "all"), press(w::NOT_NOW, "later")],
        false => vec![main(w::GO_ON, "share")],
    };
    let names = [&known.name, other].map(|name| w::shown(name));
    Scene {
        ties: ties.collect(),
        arrow: match walk.way {
            _ if nothing => -1,
            Way::Both => 1,
            Way::To => 2,
            Way::From => 0,
        },
        names,
        ..say(w::CHOOSE_WHAT, text, presses)
    }
}

/// What a system still has to allow, here or there.
/// Somebody has to do something at the other one. If that takes long, there is a way out.
fn meanwhile(walk: &Walk, title: String, text: String) -> Scene {
    Scene {
        waits: !walk.late,
        ..say(title, text, vec![press(w::LATER, "done")])
    }
}

fn system(walk: &Walk, step: Step) -> Scene {
    let other = &walk.other.name;
    let back = || press(w::BACK, "back");
    match (step, walk.asks) {
        (Step::Allow, Some(_)) => {
            let open = vec![main(w::OPEN_SETTINGS, "system"), back()];
            say(w::TURN_ON_ACCESS, w::MOUSE_NEEDS_IT_MAC, open)
        }
        (Step::Allow, None) => meanwhile(walk, w::CONNECTED.into(), w::mouse_waits(other)),
        (_, None) => meanwhile(walk, w::go_on_at(other), w::ASKS_THERE.into()),
        _ if walk.refused => {
            let again = vec![main(w::ASK_AGAIN, "system"), back()];
            say(w::NOT_ALLOWED, w::MOUSE_NEEDS_IT, again)
        }
        (_, Some(asks)) => {
            let is_second = asks == Asks::Controls && walk.way == Way::Both;
            let (title, why) = w::desktop_asks(walk.kde, asks == Asks::Controls, is_second);
            say(title, why, vec![main(w::GO_ON, "system"), back()])
        }
    }
}

fn stands(known: &Known) -> Scene {
    let walk = &known.walk;
    let other = &walk.other.name;
    if !walk.asks_here {
        let here = vec![press(w::CHOOSE_HERE, "take")];
        return say(w::CONNECTED, w::choose_side_there(other), here);
    }
    let is_there = |place| {
        let mut others = known.devices.iter().filter(|d| d.id != walk.other.id);
        others.find(|d| d.place == place)
    };
    let mut tiles = vec![Tile {
        place: Place::Middle,
        name: w::shown(&known.name).into(),
        tone: known.tone,
        ..Tile::default()
    }];
    // As one reads: so the Tab key goes.
    for i in [2, 0, 1, 3] {
        let place = &PLACES[i];
        let taken = is_there(*place);
        let is_free = taken.is_none() && !walk.taken.contains(place);
        let chosen = is_free && walk.side == *place;
        let (name, tone) = match taken {
            Some(device) => (w::shown(&device.name), device.tone),
            None if chosen => (w::shown(other), walk.other.tone),
            None => (w::SIDES[i].into(), Tone::None),
        };
        let word = match is_free {
            true => format!("side {i}"),
            false => String::new(),
        };
        tiles.push(Tile {
            place: *place,
            name: name.into(),
            tone,
            chosen,
            word: word.into(),
        });
    }
    let grey = |t: &&Tile| t.word.is_empty() && t.tone == Tone::None;
    let grey = tiles[1..].iter().filter(grey).count();
    let text = match grey {
        0 => String::new(),
        _ => w::taken_there(grey, other),
    };
    let go_on = |of| vec![main(w::GO_ON, of)];
    let scene = if tiles[1..].iter().any(|t| t.chosen) {
        say(w::where_stands(other), text, go_on("side"))
    } else if tiles[1..].iter().any(|t| !t.word.is_empty()) {
        say(w::where_stands(other), text, vec![])
    } else if grey == 0 {
        say(w::ALL_TAKEN, w::MAKE_ROOM, go_on("without"))
    } else {
        say(w::NONE_FREE, w::make_room(other), go_on("without"))
    };
    Scene { tiles, ..scene }
}

fn go(known: &Known) -> Scene {
    let walk = &known.walk;
    let other = &walk.other.name;
    let back = press(w::BACK, "stands");
    // Whose mouse goes over.
    let from_here = walk.way != Way::From;
    if !walk.clash.is_empty() {
        let presses = vec![main(w::CHOOSE_SIDE, "stands"), press(w::LATER, "later")];
        return say(w::which_side(other), walk.clash.as_str(), presses);
    }
    if walk.late && from_here && (walk.asks_here || walk.way == Way::To) {
        let later = press(w::LATER, "later");
        return if walk.why.is_empty() {
            let again = main(w::SIDE_AGAIN, "stands");
            say(w::NOT_OVER, w::another_side(other), vec![again, later])
        } else {
            say(w::NOT_OVER, walk.why.as_str(), vec![back, later])
        };
    }
    let edge = |place| edge(place).unwrap_or_default();
    match from_here {
        // The place has not come yet.
        _ if edge(if from_here { walk.side } else { walk.told }).is_empty() => {
            let to = if from_here {
                w::go_over(other)
            } else {
                w::go_over_here(&known.name)
            };
            say(to, "", vec![back])
        }
        true => say(w::go_over(other), w::push(edge(walk.side)), vec![back]),
        false => say(
            w::go_over_here(&known.name),
            w::push_from(other, edge(walk.told)),
            vec![back],
        ),
    }
}

/// How far each ribbon has come, in percent of the picture, and how far it is moved. This computer is always on the
/// left: nobody knows yet where the other one stands. Only the tiles show the true places.
fn ropes(known: &Known, step: Step) -> Vec<Rope> {
    let walk = &known.walk;
    let is_woven = match step {
        Step::Go | Step::Over => true,
        Step::Back => !walk.on.is_empty() || !walk.on_here.is_empty(),
        _ => false,
    };
    // On the left one comes further than on the right one, so that they do not look the same.
    let near = [55.0, 43.0];
    let (mine, theirs) = match step {
        _ if is_woven => (WOVEN, WOVEN),
        Step::First | Step::Open | Step::Nothing | Step::Offline | Step::Seen => (62.0, AWAY),
        Step::Address => (AWAY, AWAY),
        Step::Stands | Step::Share if walk.asks_here => (AWAY, AWAY),
        Step::Code => (17.0, 15.5),
        Step::Many => (44.0, 33.0),
        Step::Gone | Step::Unheard => (near[0], 12.0),
        Step::Back | Step::Unfinished => (49.0, 49.0),
        _ => (near[0], near[1]),
    };
    let up = if step == Step::Many {
        [-86.0, 18.0]
    } else {
        [0.0; 2]
    };
    let rope = |tone, right, reach, down| Rope {
        tone,
        right,
        reach,
        down,
        beside: step == Step::Code,
    };
    let mut others = walk.many.iter().map(|it| it.tone);
    let first = others.next().filter(|_| step == Step::Many);
    let first = first.unwrap_or(walk.other.tone);
    let mut ropes = vec![
        rope(known.tone, false, mine, 0.0),
        rope(first, true, theirs, up[0]),
    ];
    if step == Step::Many
        && let Some(tone) = others.next()
    {
        ropes.push(rope(tone, true, theirs, up[1]));
    }
    ropes
}
