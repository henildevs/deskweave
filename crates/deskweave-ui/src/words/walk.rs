// SPDX-License-Identifier: GPL-3.0-only
//! The sentences of connecting, page by page as in the design.
pub use super::{CLOSE, shown, unquoted};
use super::{apart, start};
use crate::walk::{Walk, Way};
use deskweave_core::name;

pub const GO_ON: &str = "Go on";
pub const BACK: &str = "Back";
pub const LATER: &str = "Later";
pub const DONE: &str = "Done";
pub const CHANGE: &str = "Change";

// Before the first start
pub const MAC_ASKS: &str = "Press “Allow” next";
pub const MAC_WHY: &str = concat!("Then ", name!(), " can find your other computer.");
pub const WINDOWS_ASKS: &str = "If Windows asks, press “Allow”";
pub const WINDOWS_WHY: &str = "Then your other computer can find this one.";

// Looking
pub const OPEN_THERE: &str = concat!("Open ", name!(), " on your other computer");
pub const LOOKING: &str = "Looking for it…";
pub const STILL_LOOKING: &str = concat!("Still looking. Is ", name!(), " installed there?");
pub const IS_OPEN: &str = "It is open there";
pub const LEFT_ONE: &str = "You left this one out.";
pub const LEFT_SOME: &str = "You left these out.";
pub const CANNOT_SEE: &str = "They cannot see each other";
pub const PORT_TAKEN: &str = "Another program here uses port 1716.";
pub const NO_SIGHT: &str = concat!(
    "Use the same Wi-Fi or router, and let ",
    name!(),
    " through the firewall."
);
pub const NO_SIGHT_MAC: &str = concat!(
    "Use the same Wi-Fi or router, and turn on ",
    name!(),
    " under “Local Network”."
);
pub const OPEN_FIREWALL: &str = "Open the firewall settings";
pub const OPEN_SETTINGS: &str = "Open System Settings";
pub const BY_ADDRESS: &str = "Connect by address";
pub const ITS_ADDRESS: &str = "Or its address here";
pub const CONNECT: &str = "Connect";
pub const NOBODY_ANSWERS: &str = "Nobody answers there";
pub const CHECK_ADDRESS: &str = concat!(
    "Check the address. A firewall there can stop ",
    name!(),
    ", too."
);
pub const OFFLINE: &str = "This computer is offline";
pub const OFFLINE_WHY: &str = "Connect it to the same Wi-Fi or router as the other one.";
pub const WOULD_SEE: &str = "It would see the number, too.";
pub const STOP_IT: &str = "Stop it";

// The number
pub const TYPE_THIS: &str = "Type this on your other computer";
/// No name here: a name can be false, and the number is for whoever sees it.
pub const ONLY_TRUSTED: &str = "Only on one you trust.";
pub const NOT_THIS: &str = "Not this one";
pub const SHOW_HERE: &str = "Show it here";
pub const ANOTHER_NUMBER: &str = "That was another number";
/// Somebody else typed a number there at the same moment.
pub const WAS_BUSY: &str = "It was busy. Type the number once more.";
pub const THREE_WRONG: &str = "Three wrong numbers";
pub const ONLY_IF_YOU: &str = "Make a new one only if that was you.";
pub const NEW_NUMBER: &str = "New number";
pub const TOO_MANY: &str = "Too many tries";
pub const WHERE_IS_IT: &str = "Where do you see the number?";

// What to share
pub const CONNECTED: &str = "Connected";
pub const CHOOSE_WHAT: &str = "Choose what to share";
/// In the order of `walk::THINGS`.
pub const THINGS: [&str; 4] = ["Mouse and keyboard", "Screen", "Clipboard", "Files"];
pub const SHARE_ALL: &str = "Share all";
pub const NOT_NOW: &str = "Not now";
pub const CHOOSE_HERE: &str = "Choose here";
/// The last two words stay in one line.
pub const TURN_ON_ACCESS: &str = concat!("Turn on ", name!(), " under\u{a0}“Accessibility”");
pub const MOUSE_NEEDS_IT: &str = "The mouse and keyboard need it.";
/// After an update macOS can show a switch that is on and does nothing, or no Weave at all.
pub const MOUSE_NEEDS_IT_MAC: &str = concat!(
    "The mouse and keyboard need it. Is ",
    name!(),
    " missing there? Add it with “+”. Is it on already? Take it out with “−” first."
);
pub const ASKS_THERE: &str = "It asks you there.";
pub const NOT_ALLOWED: &str = "Not allowed yet";
pub const ASK_AGAIN: &str = "Ask again";

// Where it stands, and going over
pub const SIDES: &[&str] = &["Left", "Right", "Above", "Below"];
pub const ALL_TAKEN: &str = "All four sides are taken";
pub const MAKE_ROOM: &str = "Make room on “Your desk”, then the mouse can go there.";
pub const NONE_FREE: &str = "No side is free on both";
pub const NOT_OVER: &str = "Does it not go over?";
pub const SIDE_AGAIN: &str = "Choose the side again";
pub const CHOOSE_SIDE: &str = "Choose the side";
pub const IT_WORKS: &str = "It works";

// It is finished, or not
pub const NOTHING_YET: &str = "Nothing is shared yet.";
pub const BY_ITSELF: &str = "It goes on by itself as soon as it is back.";
pub const NOT_FINISHED: &str = "Not finished";
pub const CHOOSE_AGAIN: &str = "Choose again";

const ASKING: &str = ", the screen after asking";

/// The other computer in a sentence. A long name would fill it, and there is only one that can be meant.
fn them(name: &str) -> String {
    named(name, "the other one")
}
fn named(name: &str, long: &str) -> String {
    if is_long(name) {
        long.into()
    } else {
        apart(name)
    }
}
fn is_long(name: &str) -> bool {
    shown(name).chars().count() >= 16
}

/// Brings back one that was left out. With a long name there is no room for the last word.
pub fn again(it: &str) -> String {
    let after = if is_long(it) { "" } else { " again" };
    format!("Show {}{after}", shown(it))
}
/// `me`: this computer. The other one may have left it out, and does not say so.
pub fn open_again(me: &str) -> String {
    let press = again(&unquoted(me));
    let name = name!();
    format!("Open {name} there again. If it is open, press “\u{2068}{press}\u{2069}” there.")
}

/// Below the clipboard and the files of a device, if they go one way only.
pub fn only_to(way: Way, it: &str, me: &str) -> Option<String> {
    let to = match way {
        Way::Both => return None,
        Way::To => them(it),
        Way::From => named(me, "this one"),
    };
    Some(format!("Only to {to}"))
}

/// Somebody drops files, and they go only the other way.
pub fn files_only_come(me: &str) -> String {
    format!("Files only go to {}.", named(me, "this one"))
}

pub fn is_seen(it: &str, screens: u64) -> String {
    let what = deskweave_core::screen_line::seen_here(screens);
    format!("{} sees {what}", start(&them(it)))
}
pub fn what_shows(it: &str) -> String {
    format!("What does {} show?", them(it))
}
pub fn shows_new(it: &str) -> String {
    format!("{} shows a new one now.", start(&them(it)))
}
pub fn press_new_on(it: &str) -> String {
    format!("Press “{NEW_NUMBER}” on {}.", them(it))
}
pub fn choose_there(it: &str) -> String {
    format!("Choose on {} what to share.", them(it))
}
pub fn choose_side_there(it: &str) -> String {
    format!("Choose on {} where this one stands.", them(it))
}
pub fn mouse_waits(it: &str) -> String {
    format!("The mouse and keyboard still wait for {}.", them(it))
}
pub fn go_on_at(it: &str) -> String {
    format!("Go on at {}", them(it))
}
pub fn where_stands(it: &str) -> String {
    format!("Where does {} stand?", them(it))
}
/// Below that question, if a third computer stands beside the other one.
pub fn taken_there(sides: usize, it: &str) -> String {
    let what = match sides {
        1 => "The grey side is",
        _ => "Grey sides are",
    };
    format!("{what} taken on {}.", them(it))
}
pub fn make_room(it: &str) -> String {
    format!("Make room on “Your desk”, here or on {}.", them(it))
}
pub fn which_side(it: &str) -> String {
    format!("Which side is {} on?", them(it))
}
pub fn another_side(it: &str) -> String {
    format!("Maybe {} stands on another side.", them(it))
}
pub fn go_over(it: &str) -> String {
    format!("Now go over to {}", them(it))
}
/// To this computer.
pub fn go_over_here(me: &str) -> String {
    format!("Now go over to {}", named(me, "this one"))
}
pub fn push(edge: &str) -> String {
    format!("Push the mouse past the {edge} edge.")
}
pub fn push_from(it: &str, edge: &str) -> String {
    format!("Push the mouse of {} past the {edge} edge.", them(it))
}
/// `mac_keys`: a keyboard of a Mac has other names on its keys.
pub fn push_back(edge: &str, mac_keys: bool) -> String {
    let key = if mac_keys { "Option" } else { "Alt" };
    format!("Push the mouse back past the {edge} edge, or press Right {key} twice.")
}
pub fn mouse_is_on(it: &str) -> String {
    match them(it).as_str() {
        "the other one" => "Your mouse is over there".into(),
        it => format!("Your mouse is on {it}"),
    }
}
pub fn is_gone(it: &str) -> String {
    format!("{} is not there any more", start(&them(it)))
}
pub fn does_not_answer(it: &str) -> String {
    format!("{} does not answer", start(&them(it)))
}

/// `controls`: it asks whether this computer may control another one, which its dialog says in other words.
pub fn desktop_asks(kde: bool, controls: bool, is_second: bool) -> (&'static str, String) {
    let how = match (kde, controls) {
        (false, _) => "Turn on the switch, then press “Share”",
        (true, false) => "Press “Allow” next",
        (true, true) => "Tick the box, then press “Allow”",
    };
    let desktop = if kde { "KDE" } else { "GNOME" };
    let when = if is_second { "once more" } else { "now" };
    let why = format!("{desktop} asks {when}. It may not name {}.", name!());
    (how, why)
}

fn list(some: &[&str]) -> String {
    match some {
        [] => String::new(),
        [one] => (*one).into(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

fn capital(text: &str) -> String {
    let (first, rest) = text.split_at(1);
    first.to_uppercase() + rest
}

pub fn has_locked(words: &[&str]) -> String {
    let name = |word: &&str| match *word {
        "control" => "the mouse and keyboard",
        "screen" => "the screen",
        "clipboard" => "the clipboard",
        _ => "files",
    };
    let names: Vec<_> = words.iter().map(name).collect();
    format!("An administrator has locked {}.", list(&names))
}

/// Who acts, and on whom.
fn ends(walk: &Walk, me: &str) -> (String, String) {
    let (me, it) = (named(me, "this one"), them(&walk.other.name));
    if walk.way == Way::From {
        (it, me)
    } else {
        (me, it)
    }
}
/// The mouse and the screen, one way only.
fn rules(walk: &Walk, (from, to): &(String, String)) -> Option<String> {
    let screen = walk.on.contains(&"screen");
    if walk.on.contains(&"control") {
        let see = if screen { " and may ask to see it" } else { "" };
        Some(format!("Only {from} controls {to}{see}."))
    } else {
        screen.then(|| format!("Only {from} may ask to see {to}."))
    }
}
/// While it is chosen.
pub fn one_way(walk: &Walk, me: &str) -> String {
    let ends = ends(walk, me);
    rules(walk, &ends).unwrap_or_else(|| format!("Only from {} to {}.", ends.0, ends.1))
}
/// Two sides that do not fit, both of the computer in the title. First what this one says, if it says something.
pub fn sides_say(me: &str, here: Option<&str>, it: &str, there: &str) -> String {
    let says = |who: &str, place: &str| {
        let side = place.trim_start_matches("on the ");
        format!("{} says {side}.", start(who))
    };
    let there = says(&them(it), there);
    match here {
        Some(here) => format!("{} {there}", says(&named(me, "this computer"), here)),
        None => there,
    }
}
/// Before the signs of what the other one may use here, whatever it says itself.
pub fn shared_with(it: &str) -> String {
    format!("Shared with {}:", them(it))
}
/// What such a sign means. Only the clipboard and files can go one way.
pub fn sign(thing: &str, way: Way, it: &str) -> String {
    match way {
        Way::Both => thing.into(),
        Way::To => format!("{thing}, only to {}", them(it)),
        Way::From => format!("{thing}, only to this computer"),
    }
}
/// What is shared now.
pub fn result(walk: &Walk, me: &str) -> String {
    let is_on = |word| walk.on.contains(&word);
    let mut rest = Vec::from_iter(["clipboard", "files"].into_iter().filter(|w| is_on(*w)));
    let is_one = rest == ["clipboard"];
    if walk.on.is_empty() {
        return NOTHING_YET.into();
    }
    if walk.way == Way::Both {
        if is_on("control") {
            rest.splice(0..0, ["mouse", "keyboard"]);
        }
        let screen = if is_on("screen") { ASKING } else { "" };
        return match rest[..] {
            [] => "Each may ask to see the other’s screen.".into(),
            ["clipboard"] => format!("Both share the clipboard{screen}."),
            _ => format!("Both share {}{screen}.", list(&rest)),
        };
    }
    let ends = ends(walk, me);
    let to = &ends.1;
    let goes = match rest[..] {
        [] => None,
        _ if is_one => Some(format!("The clipboard only goes to {to}.")),
        _ => Some(format!("{} only go to {to}.", capital(&list(&rest)))),
    };
    Vec::from_iter(rules(walk, &ends).into_iter().chain(goes)).join(" ")
}
