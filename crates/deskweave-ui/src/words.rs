// SPDX-License-Identifier: GPL-3.0-only
//! Every sentence of the window. A space that must not end a line is `\u{a0}`.

pub const PROGRAM: &str = "Deskweave";
pub const DESK: &str = "Your desk";
pub const BACK: &str = "All devices";
pub const ADD: &str = "Add a device";
pub const SETTINGS: &str = "Settings";
pub const EDIT: &str = "Name and colour";
pub const CLOSE: &str = "Close";
pub const UNDO: &str = "Undo";
/// In the order of `state::PLACES`.
pub const PLACES: &[&str] = &["on the left", "on the right", "above", "below", "nowhere"];
pub const SPOTS: &[&str] = &["Left", "Right", "Above", "Below"];
pub const LOOKS: &[&str] = &["Like the system", "Light", "Dark"];

pub const CONNECTED: &str = "Connected";
pub const NOT_HERE: &str = "Not here";
pub const NO_PLACE: &str = "No place yet";
pub const DONE: &str = "Done";
pub const BACK_ONE: &str = "Back";
pub const NO_NAME: &str = "A device without a name";

// Connecting
pub const TWO: &str = "Two computers, one\u{a0}mouse";
pub const OPEN_THERE: &str = "Open Deskweave on your other computer now.";
pub const LOOKING: &str = "Looking for it";
pub const SAME_NETWORK: &str = "Both have to be in the same network.";
pub const PHONE_INSTEAD: &str = "Connect a phone instead";
pub const THERE_IT_IS: &str = "There it is.";
pub const FOUND: &str = "Found in your network.";
pub const CONNECT: &str = "Connect";
pub const LOOK_AGAIN: &str = "Look again";
pub const SAME_CODE: &str = "Do both show this code?";
pub const YES_SAME: &str = "Yes, the same";
pub const NO: &str = "No";
pub const DIFFER: &str = "Good that you looked";
pub const DIFFER_SMALL: &str = "It is not connected, and nothing was shared.";
pub const DIFFER_WHY: &str =
    "Another device in this network may use its name. Try again, or do it at home.";
pub const TRY_AGAIN: &str = "Try again";
pub const ASKS_THERE: &str = "It asks the same question there.";
pub const WAITING: &str = "Waiting for you";
pub const CANCEL: &str = "Cancel";
pub const WHAT_WORKS: &str = "What should work between\u{a0}them?";
pub const ALL_OFF: &str = "Everything is off until you say so.";
pub const ALL_THREE: &str = "Mouse, clipboard and\u{a0}files";
pub const TURN_ON_ALL: &str = "Turn on all three";
pub const CHOOSE: &str = "Let me choose";
pub const ASKS_YOU_THERE: &str = "It asks you there.";
pub const LATER: &str = "Later";
pub const TRY: &str = "Try it";
pub const SKIP: &str = "Skip";
pub const COME_BACK: &str = "Come back the same way, or press Right Alt twice.";
pub const ANOTHER_COMPUTER: &str = "Another computer";
pub const WITH_COMPUTER: &str = "With Linux or macOS.";
pub const COMPUTER: &str = "Computer";
pub const A_PHONE: &str = "A phone";
pub const WITH_PHONE: &str = "With Android.";
pub const PHONE: &str = "Phone";
pub const ON_PHONE: &str = "On your phone";
pub const THREE_STEPS: &str = "Three steps, one minute.";

pub fn look_at(it: &str) -> String {
    format!("Look at {}.", stranger(it))
}
pub fn not_yours(it: &str) -> String {
    format!("That was not your {}", stranger(it))
}
pub fn say_yes_on(it: &str) -> String {
    format!("Now say yes on {}", stranger(it))
}
pub fn same_on(it: &str) -> String {
    format!("Now the same on {}", the(it))
}
pub const SAME_WAY: &str = "Come back the same way.";
pub const PLACE_FIRST: &str = "Say where it stands first.";
pub fn push_from_there(it: &str, edge: &str) -> String {
    format!(
        "On {}, push the pointer past the {edge} edge of its screen.",
        the(it)
    )
}
pub fn push_past(edge: &str) -> String {
    format!("Push the pointer past the {edge} edge of your screen.")
}
pub fn you_are_on(it: &str) -> String {
    format!("You are on {}", the(it))
}
pub fn phone_steps(me: &str) -> [(&'static str, String); 3] {
    [
        (
            "Install",
            "The app KDE Connect, from Google Play or F-Droid.".into(),
        ),
        ("Open", "In the same Wi-Fi as this computer.".into()),
        ("Choose", format!("Tap “{}”, then Pair.", apart(me))),
    ]
}

/// A name as it is shown. The daemon has cleaned it already; what turns the direction of a text and
/// what breaks a line does no harm here either.
pub fn shown(name: &str) -> String {
    let name: String = name
        .chars()
        .filter(|c| !matches!(c, '\u{61C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'))
        .map(|c| if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') { ' ' } else { c })
        .collect();
    if name.chars().all(draws_nothing) {
        NO_NAME.into()
    } else {
        name
    }
}

/// Spaces, letters that are only there to fill, and signs that only change others.
fn draws_nothing(c: char) -> bool {
    c.is_whitespace()
        || matches!(c, '\u{AD}' | '\u{34F}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}'
            | '\u{180B}'..='\u{180F}' | '\u{200B}'..='\u{200D}' | '\u{2060}'..='\u{206F}' | '\u{2800}'
            | '\u{3164}' | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{FFA0}' | '\u{E0000}'..='\u{E0FFF}')
}

/// A name in a sentence. The two signs around it draw nothing: a name that is written from right to
/// left turns only itself.
fn apart(name: &str) -> String {
    format!("\u{2068}{}\u{2069}", shown(name))
}

/// The name of a device that nobody has checked yet. The quotes show where it ends, so that it cannot
/// say something in our place.
fn stranger(name: &str) -> String {
    let name: String = name
        .chars()
        .filter(|c| !matches!(c, '“'..='‟' | '❝' | '❞' | '＂'))
        .collect();
    format!("“{}”", apart(&name))
}

/// A name that is a thing gets its article: "the MacBook", but "Asha’s laptop" and "The old one".
pub fn the(name: &str) -> String {
    let has_one = name
        .get(..4)
        .is_some_and(|n| n.eq_ignore_ascii_case("the "));
    if shown(name) == NO_NAME {
        "a device without a name".into()
    } else if has_one || name.contains("’s ") || name.contains("'s ") {
        apart(name)
    } else {
        format!("the {}", apart(name))
    }
}

// One device
pub const JUST_CONNECTED: &str = "Connected.";
pub const NOTHING_ON: &str = "Connected. Turn on what you want to use.";
pub const DRAG_IT: &str = "Connected. Drag it to its place to use your mouse on it.";
pub const OFF_THERE: &str = "Waits until you turn Deskweave on again.";
pub const GETS: &str = "Gets your files.";
pub const SEND: &str = "Send files";
pub const STOP: &str = "Stop";
pub const TURNING_ON: &str = "Turning on";
pub const TURNING_OFF: &str = "Turning off";
pub const TURN_ON: &str = "Turn on";
pub const FORGET_DEVICE: &str = "Forget this device";

pub fn go_past(edge: &str) -> String {
    format!("Move past the {edge} edge of this screen to get there.")
}
pub fn you_control(edge: &str) -> String {
    format!("You control it now. Move past the {edge} edge to go back, or press Right Alt twice.")
}
pub fn come_back(edge: &str) -> String {
    format!("Go {edge} to come back")
}
pub fn on_there(it: &str) -> String {
    format!("Now turn it on at {}", the(it))
}
pub fn not_here(last: &str) -> String {
    let when = if last.is_empty() {
        String::new()
    } else {
        format!(" It was here {last}.")
    };
    format!("Not here.{when} It connects by itself when it is back.")
}
pub fn left(seconds: u32) -> String {
    let (many, what) = match seconds {
        0..120 => (seconds, "second"),
        120..7200 => (seconds.div_ceil(60), "minute"),
        _ => (seconds.div_ceil(3600), "hour"),
    };
    format!("{many} {what}{} left", if many == 1 { "" } else { "s" })
}
pub fn size(bytes: u64) -> String {
    match bytes {
        0..1000 => format!("{bytes} bytes"),
        1000..1_000_000 => format!("{} KB", bytes / 1000),
        1_000_000..1_000_000_000 => format!("{:.1} MB", bytes as f64 / 1e6),
        _ => format!("{:.1} GB", bytes as f64 / 1e9),
    }
}

/// Name and line of a choice. `None`: this version does not know the word.
pub fn choice(
    word: &str,
    on: bool,
    phone: bool,
    edge: Option<&str>,
) -> Option<(&'static str, String)> {
    let (name, line) = match word {
        "control" => match edge {
            Some(edge) if on => {
                return Some(("Mouse and keyboard", format!("Go past the {edge} edge")));
            }
            _ => ("Mouse and keyboard", "Use yours on it"),
        },
        "clipboard" if phone => ("Clipboard", "Copied text goes to the phone"),
        "clipboard" => ("Clipboard", "Copy on one, paste on the other"),
        "files" => ("Files", "Send and receive"),
        "be-controlled" if on => ("Its own mouse", "It can control this computer"),
        "be-controlled" => ("Its own mouse", "Let it control this computer"),
        "notifications" => ("Notifications", "See them on this computer"),
        _ => return None,
    };
    Some((name, line.into()))
}

// Problems
pub const EMERGENCY: &str = "Mouse and keyboard are off";
pub const EMERGENCY_WHY: &str = "You pressed Ctrl+Alt+Super+Esc.";
pub const IS_OFF: &str = "Deskweave is off. Nothing is shared.";
pub const ON_AGAIN: &str = "Turn on again";

// This computer
pub const NAME: &str = "Name";
pub const OTHERS_SEE: &str = "Others see this name";
pub const RECEIVED: &str = "Received files";
pub const CHANGE: &str = "Change";
pub const LOOK: &str = "Look";
pub const BY_ITSELF: &str = "Start by itself";
pub const AT_LOGIN: &str = "When you log in";
pub const ICON: &str = "Icon in the panel";
pub const ICON_SHOWS: &str = "Shows where your pointer is";
pub const KEYS: &str = "Keys and help";
pub const HELP: &str = "Help";
pub const KEY_LIST: [(&str, &str); 3] = [
    ("Come back", "Right Alt twice"),
    ("Stay here", "Scroll Lock, and again to go on"),
    ("Stop controlling", "Ctrl+Alt+Super+Esc"),
];
pub const ADDRESS: &str = "Address";
pub const VERSION: &str = "Version";

// One device: its settings
pub const ONLY_YOU: &str = "Only you see this name";
pub const COLOUR: &str = "Colour";
pub const STANDS: &str = "Stands";
pub const FORGET_WHAT: &str =
    "They share nothing any more. To connect again, you compare the code once more.";
pub const FORGET: &str = "Forget";
pub const KEEP: &str = "Keep it";

pub fn added(when: &str) -> String {
    if when.is_empty() {
        String::new()
    } else {
        format!("Added {when}.")
    }
}
pub fn forget(it: &str) -> String {
    format!("Forget {}?", the(it))
}
pub fn forgotten(it: &str) -> String {
    let it = the(it);
    let it = match it.split_at_checked(1) {
        Some((first @ ("t" | "a"), rest)) => first.to_uppercase() + rest,
        _ => it,
    };
    format!("{it} is forgotten")
}
pub fn swapped(one: &str, other: &str) -> String {
    format!("{} and {} changed places.", apart(one), apart(other))
}
pub fn stands_now(it: &str, place: &str) -> String {
    format!("{} stands {place} now.", apart(it))
}
