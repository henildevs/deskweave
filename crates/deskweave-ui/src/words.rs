// SPDX-License-Identifier: GPL-3.0-only
//! Every sentence of the window. A space that must not end a line is `\u{a0}`.

use crate::letters::readable;
use deskweave_core::name;

pub const PROGRAM: &str = name!();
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
// On the map something has room for about 20 letters: the narrowest window, with five computers.
pub const ALL_IS_OFF: &str = "Nothing is on";
/// All that is on here is still off on the other side.
pub const WAITS_THERE: &str = "Waits for its yes";
/// Below this computer: who controls it. If the name is long, only its end is cut.
pub fn used_by(it: &str) -> String {
    format!("Used by {}", apart(it))
}
pub const DONE: &str = "Done";
pub const BACK_ONE: &str = "Back";
pub const NO_NAME: &str = "A device without a name";

// Connecting
pub const TWO: &str = "Two computers, one\u{a0}mouse";
pub const OPEN_THERE: &str = concat!("Open ", name!(), " on your other computer now.");
pub const LOOKING: &str = "Looking for it";
pub const SAME_NETWORK: &str = "Both have to be in the same network.";
pub const PHONE_INSTEAD: &str = "Connect a phone instead";
pub const THERE_IT_IS: &str = "There it is.";
pub const FOUND: &str = "Found in your network.";
pub const CONNECT: &str = "Connect";
pub const SEE_IT: &str = "Look";
pub const LOOK_AGAIN: &str = "Look again";
pub const NO_OTHER: &str = concat!("No other computer found. Is ", name!(), " open there?");
pub const SAME_CODE: &str = "Do both show this code?";
pub const YES_SAME: &str = "Yes, the same";
pub const NO: &str = "No";
pub const DIFFER: &str = "Good that you looked";
pub const DIFFER_SMALL: &str = "It is not connected, and nothing was shared.";
pub const DIFFER_ASKED: &str = "One moment, it is being refused.";
pub const DIFFER_UNKNOWN: &str = concat!(
    name!(),
    " does not say whether it was refused. Look at your devices: \
     if it is there, forget it."
);
pub const DIFFER_WHY: &str =
    "Another device in this network may use its name. Try again, or do it at home.";
pub const TRY_AGAIN: &str = "Try again";
pub const ASKS_THERE: &str = "It asks the same question there.";
pub const WAITING: &str = "Waiting for you";
pub const A_MOMENT: &str = "One moment";
pub const CANCEL: &str = "Cancel";
pub const WHAT_WORKS: &str = "What should work between\u{a0}them?";
pub const ALL_OFF: &str = "Everything is off until you say so.";
/// What one press turns on: its names, what that means, and the button.
pub fn these(words: &[&str]) -> (String, &'static str, &'static str) {
    let has = |word| words.contains(&word);
    let (there, here) = (has("control"), has("be-controlled"));
    let names = [
        ("Mouse", there || here),
        ("Clipboard", has("clipboard")),
        ("Files", has("files")),
    ];
    let names: Vec<_> = names.iter().filter(|n| n.1).map(|n| n.0).collect();
    let mouse = match (there, here) {
        (true, true) => "Each can use the other's mouse and keyboard.",
        (true, false) => "Your mouse and keyboard work there too.",
        (false, true) => "Its mouse and keyboard work here too.",
        _ => "",
    };
    let lower = |i: usize| names[i].to_lowercase();
    match names.len() {
        0 => Default::default(),
        1 => (names[0].into(), mouse, "Turn it on"),
        2 => (
            format!("{} and\u{a0}{}", names[0], lower(1)),
            mouse,
            "Turn on both",
        ),
        _ => {
            let names = format!("{}, {} and\u{a0}{}", names[0], lower(1), lower(2));
            (names, mouse, "Turn on all three")
        }
    }
}
pub const CHOOSE: &str = "Let me choose";
/// How to say yes where the desktop asks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Yes {
    /// While it asks. The dialog lies over the app, so the lines are short.
    pub how: &'static str,
    /// Before it asks. `None`: we have not seen its dialogs.
    pub before: Option<&'static str>,
    /// For a drawing of a switch and a button: the word on that. Empty: not known in this language.
    pub button: Option<&'static str>,
}

/// The desktop is the one that this program runs in, too.
pub fn yes_here() -> Yes {
    let read = |name: &str| std::env::var(name).unwrap_or_default();
    let languages = ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"].map(read);
    let language = languages.iter().find(|language| !language.is_empty());
    let language = language.map_or("", String::as_str);
    yes_on(&read("XDG_CURRENT_DESKTOP"), language)
}

/// Only a desktop whose dialogs we have seen gets more than the general words.
pub fn yes_on(desktop: &str, language: &str) -> Yes {
    let is_english = ["", "C", "POSIX"].contains(&language)
        || ["en", "C."].iter().any(|start| language.starts_with(start));
    // Others call themselves "Budgie:GNOME", and nobody has looked at their dialogs.
    let is_same = |part| ["ubuntu", "GNOME-Classic"].contains(&part);
    let is_on = |name| {
        let mut parts = desktop.split(':').filter(|part| !is_same(part));
        parts.next() == Some(name) && parts.next().is_none()
    };
    let (how, before, button) = if is_on("GNOME") && is_english {
        (
            "Turn on the switch,\nthen press Share.",
            Some("Turn on the switch there, then press Share."),
            Some("Share"),
        )
    } else if is_on("GNOME") {
        (
            "Turn on the switch,\nthen confirm.",
            Some("Turn on the switch there, then confirm."),
            Some(""),
        )
    } else if is_on("KDE") {
        (
            "Allow it in its dialog.",
            Some("Allow it there. With a tick in the box it does not ask again."),
            None,
        )
    } else {
        ("Say yes in its dialog.", None, None)
    };
    Yes {
        how,
        before,
        button,
    }
}

/// Before it is turned on. `both`: it is controlled and controls, and the desktop asks for each.
pub fn desktop_will_ask(both: bool, yes: Yes) -> String {
    let times = if both { " up to twice" } else { "" };
    match yes.before {
        // The desktop knows our name only if it started us.
        Some(before) => {
            format!("Your desktop asks{times}, and may not name {PROGRAM}. {before}")
        }
        None => format!("Your desktop asks{times} whether {PROGRAM} may do this. Say yes."),
    }
}
pub const MACOS_WILL_ASK: &str = concat!(
    "macOS may then want you to allow ",
    name!(),
    " in the System Settings."
);
pub const WHERE: &str = "Where does it stand?";
pub const WHERE_WHY: &str = "Press the side where you see it.";
pub const THIS_ONE: &str = "This one";
/// It cannot be told where it stands.
pub const OLDER: &str = concat!(
    "Say there, too, where this computer stands. ",
    name!(),
    " is older there and does not hear it from here."
);
pub const BOTH_DIFFER: &str = "They do not agree";
pub fn differ_why(it: &str, there: &str, here: &str) -> String {
    format!("{} Here it is {here}.", says_it_is(it, there))
}
pub fn says_it_is(it: &str, there: &str) -> String {
    format!("{} says it is {there}.", apart(it))
}
pub fn put_it(place: &str) -> String {
    format!("Put it {place}")
}
pub const ASKS_YOU_THERE: &str = "It asks you there.";
pub const LATER: &str = "Later";
pub const TRY: &str = "Try it";
pub const SKIP: &str = "Skip";
pub const THAT_WORKS: &str = "That works";
/// After the first crossing. True also where no icon shows it.
pub const GOES_ON: &str = concat!("You can close this. ", name!(), " goes on.");
pub const IS_BACK: &str = "You are back on this computer.";
pub const COME_BACK: &str = if cfg!(target_os = "macos") {
    "Come back the same way, or press Right Option twice."
} else {
    "Come back the same way, or press Right Alt twice."
};
pub const ANOTHER_COMPUTER: &str = "Another computer";
pub const WITH_COMPUTER: &str = "With Linux, macOS or Windows.";
pub const COMPUTER: &str = "Computer";
pub const A_PHONE: &str = "A phone";
pub const WITH_PHONE: &str = "With Android and the free app KDE\u{a0}Connect.";
pub const PHONE: &str = "Phone";
pub const ON_PHONE: &str = "On your phone";
pub const THREE_STEPS: &str = "Three steps, one minute.";

pub const NOTHING: &str = "Nothing found yet";
const NOTHING_WHY: &str = if cfg!(target_os = "macos") {
    "Both have to be in the same network, and allowed to use it: System Settings, Privacy, Local Network."
} else if cfg!(windows) {
    "Both have to be in the same network, and allowed to use it: Windows Security, Firewall."
} else {
    "Both have to be in the same network, and a firewall may block it."
};
/// Why a search has found nothing. `port_taken`: this computer cannot hear when others search.
pub fn nothing_why(port_taken: bool) -> String {
    let port = "Something else uses port 1716 here, so always search from this computer.";
    match port_taken {
        true => format!("{NOTHING_WHY} {port}"),
        false => NOTHING_WHY.into(),
    }
}
pub const ITS_ADDRESS: &str = "Address of the other computer";
pub const TYPE_IT: &str = "Its settings show it under Help, or Keys and help.";
pub const OUR_ADDRESS: &str = "Address of this computer";
pub const EXAMPLE: &str = "192.168.1.20";
pub const TOO_LONG: &str = "That took too long";
pub const TOO_LONG_WHY: &str = "Nothing is connected. Say yes on both within the time.";
pub const NOTHING_CONNECTED: &str = "Nothing is connected.";
pub const NO_YES_WHY: &str = "Nobody said yes there in time, or somebody said no.";

pub fn no_yes(it: &str) -> String {
    format!("No yes from {}", the(it))
}
pub fn look_at(it: &str) -> String {
    // Over there the code goes away with its yes.
    format!("Compare with {} first. Then say yes on both.", stranger(it))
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
/// This computer cannot control others, so only the other one can.
pub fn place_there(it: &str) -> String {
    format!(
        "On {}, say where this computer stands. Then use its mouse here.",
        the(it)
    )
}
pub fn push_from_there(it: &str, edge: &str) -> String {
    format!(
        "On {}, push the pointer past the {edge} edge of its screen.",
        the(it)
    )
}
pub fn push_past(edge: &str) -> String {
    format!("Push the pointer past the {edge} edge of your screen.")
}
/// The mouse of the other computer has come over.
pub fn is_here(it: &str) -> String {
    format!("{} is here now", shown(it))
}
pub fn you_are_on(it: &str) -> String {
    format!("You are on {}", the(it))
}
pub fn phone_steps(me: &str) -> [(&'static str, String); 3] {
    [
        (
            "Install",
            "The free app KDE Connect, from F-Droid or Google\u{a0}Play.".into(),
        ),
        ("Open", "In the same Wi-Fi as this computer.".into()),
        (
            "Pair",
            format!(
                "Tap “{}”, then Pair. The code to compare comes up here.",
                apart(me)
            ),
        ),
    ]
}

/// A name as it is shown. The daemon has cleaned it already; what turns the direction of a text and
/// what breaks a line does no harm here either.
pub fn shown(name: &str) -> String {
    let name = clean(name);
    if name.is_empty() {
        NO_NAME.into()
    } else {
        name
    }
}

/// One line of another device's text, made safe as above. Empty if nobody would see anything of it.
pub fn clean(line: &str) -> String {
    let line: String = line
        .chars()
        .filter(|c| !matches!(c, '\u{61C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'))
        .map(|c| if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') { ' ' } else { c })
        .collect();
    if line.chars().all(draws_nothing) {
        String::new()
    } else {
        line
    }
}

/// Spaces, letters that are only there to fill, and signs that only change others.
pub fn draws_nothing(c: char) -> bool {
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

/// The name of a device that nobody has checked yet, or a button of a message. The quotes show where
/// it ends, so that it cannot say something in our place.
pub fn stranger(name: &str) -> String {
    format!("“{}”", apart(&unquoted(name)))
}

pub fn unquoted(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, '“'..='‟' | '❝' | '❞' | '＂'))
        .collect()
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
/// This computer cannot control others, so places are given over there.
pub const PLACE_THERE: &str = "Connected. To use its mouse here, give this computer a place there.";
pub const OFF_THERE: &str = concat!("Waits until you turn ", name!(), " on again.");
pub const GETS: &str = "Gets your files.";
pub const GIVES: &str = "Sends you files.";
pub const SEND: &str = "Send files";
pub const SEND_FOLDER: &str = "Send a folder";
pub const OR_DROP: &str = "Or drop them here.";
/// Files hang over the window, and this is who gets them.
pub const LET_GO: &str = "Let go to send";
pub const STOP: &str = "Stop";
pub const SEND_REST: &str = "Send the rest";
pub const SHOW: &str = "Show";
pub const GONE: &str = "It is not there any more.";
pub const TURNING_ON: &str = "Turning on";
pub const TURNING_OFF: &str = "Turning off";
pub const TURN_ON: &str = "Turn on";
/// Leads from the page of a computer back into the steps of connecting.
pub const SET_UP: &str = "Set it up";
pub const FORGET_DEVICE: &str = "Forget this device";

pub fn go_past(edge: &str) -> String {
    format!("Move past the {edge} edge of this screen to get there.")
}
pub fn you_control(edge: &str) -> String {
    let key = if cfg!(target_os = "macos") {
        "Option"
    } else {
        "Alt"
    };
    format!("You control it now. Move past the {edge} edge to go back, or press Right {key} twice.")
}
pub fn come_back(edge: &str) -> String {
    format!("Go {edge} to come back")
}
pub fn on_there(it: &str) -> String {
    format!("Waits until {} allows it, too", the(it))
}
/// `word`: that of the row here. The other one has the row for the same thing on the page of this computer.
pub fn screen_on_there(word: &str, it: &str) -> Option<String> {
    let there = match word {
        "screen-show" => "This screen",
        "screen-look" => "Its screen",
        _ => return None,
    };
    let it = seen(it);
    Some(format!(
        "Turn on “{there}” on {it}, too. An older version there does not have it."
    ))
}
/// `no_network`: the reason is this computer, and stands on top. On a phone no Weave runs.
pub fn not_here(last: &str, no_network: bool, is_phone: bool) -> String {
    let when = if last.is_empty() {
        String::new()
    } else {
        format!(" It was here {last}.")
    };
    let then = if no_network {
        ""
    } else if is_phone {
        " It connects by itself when it is back."
    } else {
        concat!(" It connects by itself when ", name!(), " runs there.")
    };
    format!("Not here.{when}{then}")
}
pub const IS_WAITING: &str = "Waiting";
pub const IS_AWAY: &str = "Waits for up to a day";
pub const MAY_COME: &str = "The rest may still come.";
pub const IS_MOVING: &str = "On the way";
pub const IS_COUNTING: &str = "Counting what is in it";
/// A folder is complete there only when its disk has all of it.
pub const IS_SAVING: &str = "Being saved there";
/// The name of a file. The dots come before its ending: that says what it is.
pub fn file(name: &str) -> String {
    let name = shown(name);
    let count = name.chars().count();
    if name == NO_NAME {
        "A file without a name".into()
    } else if count <= 30 {
        name
    } else {
        let start: String = name.chars().take(17).collect();
        let end: String = name.chars().skip(count - 12).collect();
        format!("{}…{end}", start.trim_end())
    }
}

/// Of files that come in, only the current name and the numbers are known.
pub fn one_of(name: &str, at: u64, files: u64) -> String {
    match files {
        0 | 1 => file(name),
        _ => format!("{at} of {files}: {}", file(name)),
    }
}
pub fn not_sent(files: usize) -> String {
    match files {
        1 => "This was not sent".into(),
        _ => format!("{files} were not sent"),
    }
}
/// Nobody knows whether the first one of them arrived.
pub fn may_be_missing(files: usize) -> String {
    match files {
        1 => "This may be missing there".into(),
        _ => format!("{files} may be missing there"),
    }
}
/// `folders`: how many of them are folders.
pub fn arrived(files: u64, folders: u64) -> String {
    match (files, folders) {
        (1, 0) => "1 file arrived".into(),
        (1, _) => "1 folder arrived".into(),
        (n, 0) => format!("{n} files arrived"),
        (n, folders) if n == folders => format!("{n} folders arrived"),
        (n, _) => format!("{n} arrived"),
    }
}
/// `missing`: so many more were to come.
pub fn came(is_folder: bool, files: u64, missing: u64, size: &str, when: &str) -> String {
    let more = files.max(1) - 1;
    let size = &match missing {
        0 => size.to_owned(),
        _ => format!("{missing} missing, {size}"),
    };
    match (is_folder, more) {
        (false, 0) => format!("{size}, {when}"),
        (true, 0) => format!("Folder, {size}, {when}"),
        (false, _) => format!("and {more} more, {size}, {when}"),
        (true, _) => format!("Folder and {more} more, {size}, {when}"),
    }
}
/// On the page of a device, beside the name of the folder.
pub const SAVED_HERE: &str = "Files from it are saved here";
/// This desktop cannot show a file, but it can be said where it is.
pub fn lies_in(folder: &str) -> String {
    format!("It is in {folder}.")
}
/// The same of all files from a device.
pub fn they_lie_in(folder: &str) -> String {
    format!("They are in {folder}.")
}
pub fn left(seconds: u64) -> String {
    let (many, what) = match seconds {
        0..120 => (seconds.max(1), "second"),
        120..7200 => (seconds.div_ceil(60), "minute"),
        _ => (seconds.div_ceil(3600), "hour"),
    };
    format!("{many} {what}{} left", if many == 1 { "" } else { "s" })
}
pub fn cannot_read(name: &str) -> String {
    format!("{} cannot be read", file(name))
}
/// `arrived`: the other device has said so. `skipped`: what is in a folder, but cannot be sent.
pub fn sent_to(it: &str, arrived: bool, skipped: u64) -> String {
    let but = match skipped {
        0 => String::new(),
        1 => " 1 item in it was not sent, such as a link.".into(),
        _ => format!(" {skipped} items in it were not sent, such as links."),
    };
    let went = if arrived { "Arrived on" } else { "Sent to" };
    format!("{went} {}.{but}", the(it))
}
// Files were dropped, and nothing can be sent.
pub const DROP_ON: &str = "Drop it on one of your devices on the map.";
pub fn is_not_here(it: &str) -> String {
    format!("{} is not here. Send it when it is back.", start(&the(it)))
}
pub fn gets_none(it: &str) -> String {
    format!(
        "{} gets no files yet. Turn on “Files” first.",
        start(&the(it))
    )
}
pub const NOBODY: &str = "Connect a device first.";
pub const NO_FILES: &str = "Only files and folders on this computer can be sent this way.";
pub fn not_from_here(n: usize) -> String {
    match n {
        1 => "1 item is not on this computer, and is not sent.".into(),
        _ => format!("{n} items are not on this computer, and are not sent."),
    }
}
/// They were dropped, and something else is still on its way.
pub const IS_NEXT: &str = "This is sent next.";
/// `known`: how many are here, and how many there were to be. `None`: more may still come.
pub fn not_all_from(it: &str, known: Option<(u64, u64)>) -> String {
    let it = the(it);
    match known {
        Some((0, 1)) => format!("A file from {it} did not arrive."),
        Some((0, files)) => format!("{files} files from {it} did not arrive."),
        Some((done, files)) if done < files => {
            let rest = files - done;
            format!("{done} of {files} files from {it} arrived, {rest} did not.")
        }
        _ => format!("Not everything from {it} has arrived."),
    }
}
pub const STOPPED: &str = "Stopped. Not everything has arrived.";
/// All of one had left already. It need not be the last one: the next may be on its way.
pub const STOPPED_LATE: &str = "Stopped. One file may have arrived.";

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
        "files without folders" => ("Files", "Send and receive, no folders"),
        "drag" if cfg!(target_os = "linux") => {
            ("Files over the edge", "Drag them there, only on GNOME")
        }
        "drag" => ("Files over the edge", "Drag them there and let go"),
        "drag without control" => ("Files over the edge", "Turn on “Mouse and keyboard” too"),
        "screen-show" => ("Its screen", "Somebody at its own keyboard says yes first"),
        "screen-look" => ("This screen", "It may ask to see it"),
        "be-controlled" if on => ("Its mouse and keyboard", "It can control this computer"),
        "be-controlled" => ("Its mouse and keyboard", "Let it control this computer"),
        "swap-control" if cfg!(target_os = "macos") => {
            ("Ctrl works as Command", "Ctrl+C copies here, too")
        }
        "swap-control" => ("Command works as Ctrl", "Command+C copies here, too"),
        // Windows has no pop-ups for these yet (docs/plan/19-windows.md, part 10).
        "notifications" if cfg!(windows) => ("Notifications", "See them in this window"),
        "notifications" => ("Notifications", "See them on this computer"),
        _ => return None,
    };
    Some((name, line.into()))
}

// Problems
pub const EMERGENCY: &str = "Mouse and keyboard are off";
pub const EMERGENCY_WHY: &str = if cfg!(target_os = "macos") {
    "You pressed Control+Option+Command+Esc."
} else if cfg!(windows) {
    "You pressed Ctrl+Alt+Windows+Esc."
} else {
    "You pressed Ctrl+Alt+Super+Esc."
};
pub const IS_OFF: &str = concat!(name!(), " is off. Nothing is shared.");
pub const ON_AGAIN: &str = "Turn on again";
pub const OFF_FOR_NOW: &str = "Turn off for now";
pub const UNTIL_ON_AGAIN: &str = "Until you turn it on again";
pub const TURN_OFF: &str = "Turn off";
pub const QUIT_ALL: &str = concat!("Quit ", name!());
pub const QUIT_STOPS: &str = "This computer cannot be reached then, and files on their way stop";
pub const QUIT: &str = "Quit";

pub const OK: &str = "OK";
pub const NOT_RUNNING: &str = concat!(name!(), " does not run. Nothing is shared.");
pub const START: &str = "Start it";
pub const SILENT: &str = concat!(name!(), " does not answer");
pub const NOT_BESIDE: &str = if cfg!(windows) {
    concat!(
        "A part of ",
        name!(),
        " is missing. A protection program may have taken it away. Install ",
        name!(),
        " again."
    )
} else {
    "The program deskweaved does not lie beside this one."
};
pub const MOVE_FIRST: &str = concat!("Move ", name!(), " to Applications, and open it there.");
#[cfg(windows)]
pub const NOT_RAISED: &str = concat!(
    name!(),
    " was opened as administrator. Close this window and open it the usual way."
);
pub const STARTING: &str = concat!(name!(), " is starting.");
pub const ENDING: &str = concat!(name!(), " is ending.");
pub const NOT_STARTED: &str = concat!(name!(), " could not be started.");
pub const UPDATED: &str = concat!(
    name!(),
    " was updated. Close this window and open it again."
);
pub const OTHER_VERSION: &str = concat!("Another version of ", name!(), " still runs.");
pub const START_AGAIN: &str = "Start again";
pub const NEW_NAME: &str = concat!(
    "Others see the new name when ",
    name!(),
    " has started again."
);
/// Before the path of the file.
pub const SETTINGS_UNREAD: &str = "The settings cannot be read, and no change is saved. Repair or \
                                   delete this file, then start again:";
pub const FILES_FIRST: &str = "That can be done when the files have arrived.";
pub const ASK_AGAIN: &str = "Ask again";
pub const DID_NOT_WORK: &str = "That did not work";
pub const LOCKED: &str = "The pointer stays here";
pub const LOCKED_WHY: &str = "Scroll Lock is on. Press it again to go on.";
pub const LOST: &str = "The connection was lost";
/// The pointer was on another computer, which is not connected any more. From there nothing says why.
pub const NO_ANSWER: &str = "It does not answer";
pub const NO_ANSWER_WHY: &str =
    "Your pointer is back here. Look whether it is awake and in the same network.";
/// The same, but the computer is still connected, or nobody knows yet that it is not. So nothing says
/// that the pointer can go there again.
pub const CAME_BACK: &str = "Your pointer is back here";
pub const CAME_BACK_WHY: &str = "It was interrupted.";
/// Below the bar each device says only that it is not here. "Local": it can still reach the internet.
pub const NO_NETWORK: &str = "This computer is not in a local network. Once it is, your devices connect \
                              by themselves.";
pub const DRIVEN: &str = "It uses this computer now";
pub const DRIVEN_WHY: &str = "Move your own mouse to take it back.";
/// With Wayland the daemon sees that mouse only at an edge.
pub const DRIVEN_WAYLAND: &str =
    "To take it back, push your own mouse to the edge that leads there, or turn it off for now.";
pub const NO_MOUSE: &str = "Its pointer may be invisible";
pub const NO_MOUSE_WHY: &str =
    "It has no mouse. Plug one in there, or turn on Mouse Keys: Settings, Accessibility, Mouse.";
pub const NO_CHOOSER: &str = "This desktop has no dialog for files.";

pub fn forgot_us(it: &str) -> String {
    format!("{} does not know this computer any more.", start(&the(it)))
}
/// What the daemon says in one word (`why`): what, and what can be done.
#[expect(
    clippy::too_many_lines,
    reason = "a flat list: two sentences for each word"
)]
pub fn why(word: &str) -> Option<(&'static str, &'static str)> {
    Some(match word {
        "no_answer" => (
            "No answer there",
            concat!("Is ", name!(), " open on it, and is the address right?"),
        ),
        "clock" => (
            "The clocks differ",
            "Set the time right on both, then try again.",
        ),
        "bad_address" => ("This is not an address", "It looks like this: 192.168.1.14"),
        "no_network" => (
            "This computer is in no network",
            "Both have to be in the same one.",
        ),
        "portal_asks" => ("Your desktop asks you", yes_here().how),
        "portal_refused" => (
            "Your desktop did not allow it",
            "It asks you once more if you want.",
        ),
        "no_permission" => (
            "macOS has to allow it",
            concat!(
                "In the System Settings, under Privacy and Security, Accessibility, turn on ",
                name!(),
                ". If you started it in the Terminal, turn on the Terminal."
            ),
        ),
        "password_field" => (
            "A password is typed here",
            "Until that is done, macOS keeps the keyboard for it. Then go over the edge again.",
        ),
        "covered" => (
            "Another app covers the whole screen",
            "It may be a lock screen, so the pointer stays here. Close that app, then go over the edge again.",
        ),
        "no_keyboard" => (
            "Another app keeps the keyboard",
            "It may be an open menu. Close it, then go over the edge again.",
        ),
        "not_possible" => (
            "Not possible on this desktop",
            concat!(
                "It does not offer what ",
                name!(),
                " needs, or it was not ready yet."
            ),
        ),
        // Why this computer cannot be controlled now, on GNOME and KDE.
        "after_lock" => (
            "Your screen was locked",
            "Until it is unlocked, nobody can control this computer. Then it works again by itself, as soon as somebody comes over the edge.",
        ),
        "portal_gone" => (
            "Your desktop interrupted it",
            "It works again by itself, as soon as somebody comes over the edge.",
        ),
        "stopped_here" => (
            "It was stopped on this computer",
            concat!(
                "By hand, or by the desktop itself. Nobody can control this computer until you turn it on again here, or until ",
                name!(),
                " starts again."
            ),
        ),
        // The same for the other direction.
        "control_stopped" => (
            "It was stopped on this computer",
            concat!(
                "By hand, or by the desktop itself. You cannot control another computer from here until you turn it on again, or until ",
                name!(),
                " starts again."
            ),
        ),
        "desktop_ended" => (
            "Your desktop ended it",
            concat!(
                "The screen may have been locked, somebody may have stopped it, or the desktop crashed. It stays off until you turn it on again here, or until ",
                name!(),
                " starts again."
            ),
        ),
        // Why a computer with Windows gives the pointer back.
        "raised" => (
            "An administrator's program is in front there",
            "Windows lets no other computer use it. Bring another program to the front there, then go over the edge again.",
        ),
        "locked" => (
            "It is locked, or asks for permission",
            "Answer there, with its own mouse. Then go over the edge again.",
        ),
        "remote" => (
            "Somebody uses it from far away",
            "It can be controlled again when the remote desktop there is closed.",
        ),
        // A reason that only a later version knows.
        "not_now" => (
            "Your pointer came back",
            "The other computer cannot be controlled right now.",
        ),
        // The same on the computer where it happened. Whoever reads it has just ended it. That it was locked, everybody there knows.
        "raised_here" => (
            "An administrator's program was in front",
            "Windows lets no other computer use this one then.",
        ),
        "remote_here" => (
            "This computer was used from far away",
            "No other one can control it while a remote desktop is open.",
        ),
        // The same while this computer controlled the other one, or was about to.
        "raised_home" => (
            "An administrator's program is in front here",
            concat!(
                "Windows does not let ",
                name!(),
                " hear its keys, so your pointer stays here. Bring another program to the front, then go over the edge again."
            ),
        ),
        "locked_home" => (
            "This computer was locked, or asked for permission",
            "So your pointer came back here. When that is done, go over the edge again.",
        ),
        "remote_home" => (
            "This computer is used from far away",
            "It can control others again when the remote desktop is closed.",
        ),
        "places_home" => (
            "This mouse cannot stay over there",
            "It tells places on the screen instead of steps, as a tablet or the mouse of a virtual machine does. Use an ordinary mouse or a touchpad.",
        ),
        "asleep_home" => (
            "This computer went to sleep",
            "So your pointer came back here. Go over the edge again.",
        ),
        "mouse_hung" => (
            "The mouse got stuck",
            concat!(
                name!(),
                " gave it back to this computer and tries again by itself. If that does not help, quit ",
                name!(),
                " and open it again."
            ),
        ),
        "bad_name" => (
            "This name does not work",
            "It has 1 to 32 letters or digits, and none of \" ' , ; : . ! ? ( ) [ ] < >",
        ),
        "bad_place" => (
            "It cannot start by itself from where it is",
            if cfg!(target_os = "macos") {
                concat!("Move ", name!(), " to Applications, and open it there.")
            } else {
                concat!(
                    "Move the folder of ",
                    name!(),
                    " to a place that stays, without special characters \
                 in its path, and open it there."
                )
            },
        ),
        "login_blocked" => (
            "Windows has this turned off",
            concat!(
                "Turn on ",
                name!(),
                " in the settings of Windows, under Apps, Startup."
            ),
        ),
        "policy_locked" => ("Your administrator turned this off", ""),
        "policy_unreadable" => (
            "Everything is off",
            "The rules of your administrator cannot be read.",
        ),
        "paused" => (concat!(name!(), " is off"), "Nothing is shared."),
        "disk_full" => ("The disk is full", "Make room, then try again."),
        "folder_missing" => (
            "The folder for received files is gone",
            "Choose another one in the settings.",
        ),
        "cannot_write" => (
            "Files cannot be saved there",
            "Choose another folder in the settings.",
        ),
        "is_folder" => ("This device cannot take folders", "Choose the files in it."),
        "folder_too_big" => (
            "This folder is too big",
            "More than 1 000 000 items, more than 32 folders in each other, or a path that is too long.",
        ),
        "cannot_read" => (
            "A file cannot be read",
            "Is it still there, and may you open it?",
        ),
        // Of the daemon it is `no_answer` too, but there it is about an address.
        "not_fetched" => (
            "The files were not fetched",
            concat!("A firewall on this computer may block ", name!(), "."),
        ),
        // The same for files that come in.
        "not_got" => (
            "The files could not be fetched",
            concat!("A firewall on the other computer may block ", name!(), "."),
        ),
        "too_many" => (
            "Too many at once",
            "Send fewer files, or a folder, or wait for those on their way.",
        ),
        "drag_keys" => (
            "A key was held",
            "Files go over the edge only while no key is held.",
        ),
        "drag_cross_key" => (
            "Files cannot go over the edge",
            "You have to hold a key to go over it, and files cannot be dragged with a key held.",
        ),
        "drag_no_file" => (
            "Only files can go over the edge",
            "Save it as a file first, then drag that.",
        ),
        "drag_no_end" => (
            "The files stayed here",
            "They did not get over the edge. Try again, and keep pushing.",
        ),
        "drag_slow" => (
            "The files stayed here",
            "Their disk takes too long to answer. Try again.",
        ),
        "drag_needs_control" => (
            "Files cannot go over the edge yet",
            concat!(
                "A device that may control this computer has to be connected. ",
                name!(),
                " needs that to end the drag here."
            ),
        ),
        "drag_off" => (
            "It gets no dragged files now",
            "Turn on “Files over the edge” for it.",
        ),
        "left_out" => ("Some files were left out", ""),
        "peer_refused" => ("It was refused there", "Allow it there too."),
        "not_taken" => (
            "It did not take the files",
            "They may have been cancelled there.",
        ),
        // Of the command `screen`.
        "not_allowed" => ("It is turned off here", ITS_SCREEN_FIRST),
        "not_there" => (
            "It does not allow it",
            "Turn on “This screen” there. An older version does not have it.",
        ),
        "busy" => (
            "Only one at a time",
            "A screen is seen already. End that first.",
        ),
        "over" | "too_early" => ("That question is over", ""),
        "too_much_open" => ("Too much is open here", "Try again in a moment."),
        "broken_off" => (
            "Files were on their way",
            "The rest of them may not have arrived.",
        ),
        "unanswered" => (
            "Not sure if all of it arrived",
            "The connection broke off before the last answer. Look there.",
        ),
        "stopped_there" => (
            "It does not take the rest",
            concat!(
                "It was stopped there, or it could not be saved, or ",
                name!(),
                " was restarted there."
            ),
        ),
        "changed" => (
            "A file has changed",
            "It is not what you chose any more. Choose it again.",
        ),
        "breaks_off" => (
            "The connection breaks off again and again",
            "Send the rest when it is better.",
        ),
        "stayed_away" => (
            "It did not come back",
            "Send the rest when it is here again.",
        ),
        "timeout" => ("It took too long", "Try again."),
        "incomplete" => (
            "It stopped in the middle",
            "It was stopped there, or the connection broke off.",
        ),
        "image_failed" => ("A copied image did not arrive", "Copy it once more."),
        "asks_again" => (
            "“Always” could not be saved",
            "After a restart it asks again. Is the disk full?",
        ),
        "not_saved" => (
            "This could not be saved",
            "After a restart it is as before. Is the disk full?",
        ),
        "not_connected" => (
            "It is not connected right now",
            concat!("It connects by itself when ", name!(), " runs there."),
        ),
        "gone" => (concat!(name!(), " does not run"), ""),
        "silent" => (SILENT, "Try again in a moment."),
        "window_open" => ("The window is open already", ""),
        "unknown_cmd" => (concat!(name!(), " cannot do this yet"), ""),
        _ => return None,
    })
}
/// The title of a problem as the map says it. It goes by the words of the daemon, so that the sentences above can change.
/// The page of the device says more.
pub fn short(title: &str) -> &str {
    let is = |words: &[&str]| {
        words
            .iter()
            .any(|word| why(word).is_some_and(|why| why.0 == title))
    };
    match title {
        LOCKED => "Scroll Lock is on",
        BOTH_DIFFER => "Place differs there",
        EMERGENCY => "Mouse is off",
        NO_MOUSE => "No mouse there",
        CAME_BACK => POINTER_BACK,
        _ => SHORT
            .iter()
            .find(|(words, _)| is(words))
            .map_or(title, |s| s.1),
    }
}
const POINTER_BACK: &str = "Pointer came back";
const SHORT: &[(&[&str], &str)] = &[
    (&["portal_asks"], "Your desktop asks"),
    (&["portal_refused"], "Not allowed yet"),
    (&["no_permission"], "Allow it in macOS"),
    (&["desktop_ended"], "Desktop ended it"),
    (&["mouse_hung"], "Mouse got stuck"),
    (&["not_possible"], "Not possible here"),
    (&["after_lock"], "Screen was locked"),
    (&["portal_gone"], "Was interrupted"),
    (&["stopped_here", "control_stopped"], "Was stopped here"),
    (&["policy_locked"], "Not allowed here"),
    (&["image_failed"], "An image is missing"),
    (&["folder_missing"], "The folder is gone"),
    (&["cannot_write"], "Cannot save files"),
    (
        &["password_field", "covered", "raised_home"],
        "Pointer stayed here",
    ),
    (
        &[
            "no_keyboard",
            "raised",
            "locked",
            "remote",
            "not_now",
            "locked_home",
            "remote_home",
            "asleep_home",
            "places_home",
        ],
        POINTER_BACK,
    ),
    (&["raised_here", "remote_here"], "Could not be used"),
    (
        &[
            "too_many",
            "is_folder",
            "cannot_read",
            "peer_refused",
            "drag_keys",
            "drag_cross_key",
            "drag_no_file",
            "drag_no_end",
            "drag_slow",
            "drag_needs_control",
            "drag_off",
        ],
        "Files stayed here",
    ),
];

/// How long ago. Without a day of the calendar: Rust alone does not know the time zone.
pub fn ago(seconds: u64) -> String {
    let (many, what) = match seconds {
        0..60 => return "just now".into(),
        60..3600 => (seconds / 60, "minute"),
        3600..86400 => (seconds / 3600, "hour"),
        _ => (seconds / 86400, "day"),
    };
    format!("{many} {what}{} ago", if many == 1 { "" } else { "s" })
}
pub fn size(bytes: u64) -> String {
    match bytes {
        0..1000 => format!("{bytes} bytes"),
        1000..1_000_000 => format!("{} KB", bytes / 1000),
        1_000_000..1_000_000_000 => format!("{:.1} MB", bytes as f64 / 1e6),
        _ => format!("{:.1} GB", bytes as f64 / 1e9),
    }
}

// Looking at a screen: the app, the question, and the sentences of the view
/// Who looks always has a name here, also when no font has its letters.
fn seen(it: &str) -> String {
    apart(readable(it))
}
pub const SEE_SCREEN: &str = "See its screen";
pub fn is_asking(it: &str) -> String {
    format!("{} is asking", seen(it))
}
pub const HAS_TO_ANSWER: &str = "Somebody there has to answer";
pub fn looks_at(it: &str) -> String {
    format!("You are looking at {}", seen(it))
}
pub fn sees(it: &str) -> String {
    format!("{} sees this screen", seen(it))
}
pub fn since(time: &str) -> String {
    format!("Since {time}")
}
pub fn leave_open(it: &str) -> String {
    format!("Leave this open while {} looks", seen(it))
}
pub const CLOSING_ENDS_IT: &str = "Minimised is enough. Closing it ends the picture.";
pub const CLOSE_IT: &str = "Close it";
pub const STAY_OPEN: &str = "Leave it open";

pub fn wants_to_see(it: &str) -> String {
    format!("{} wants to see this screen", seen(it))
}
pub const SEES_ALL: &str = if cfg!(target_os = "macos") {
    "It sees everything on it, messages and passwords too. Its mouse waits until you have answered. After \
     “Always”, macOS asks again about once a month."
} else {
    "It sees everything on it, messages and passwords too. Its mouse waits until you have answered."
};
pub const ONCE: &str = "Once";
pub const ALWAYS: &str = "Always";

pub const NEVER_ASKED: &str = "Sees this screen without asking";
pub const ASK_FIRST: &str = "Ask first";

/// Why there is no picture, or none any more. `None`: whoever is here has ended it, or is not told. `shows`: it was this
/// screen. `is_mac`: the other computer.
pub fn ended(
    why: &str,
    it: &str,
    shows: bool,
    is_mac: bool,
    again: Option<u64>,
) -> Option<(String, String)> {
    let it = seen(it);
    let (title, text) = match why {
        "permission" if shows && cfg!(target_os = "macos") => (MACOS_FIRST.into(), MACOS_HERE),
        "nothing_to_show" | "permission" | "broken" | "version" if shows => {
            // Perhaps it was, until just now.
            ("This screen is not shown".into(), "")
        }
        // A device that is not paired any more has no page.
        _ if shows || why == "unpaired" => return None,
        "closed" => {
            let title = format!("{it} was asked just now");
            return again.map(|_| (title, ask_again(again)));
        }
        "no" => return Some((format!("{it} said no"), ask_again(again))),
        "no_answer" => return Some((format!("Nobody at {it} answered"), ask_again(again))),
        "stopped" if again.is_some() => {
            return Some((format!("{it} stopped it"), ask_again(again)));
        }
        "permission" if is_mac => (MACOS_FIRST.into(), MACOS_THERE),
        "permission" => {
            let title = format!("The desktop of {it} did not allow it");
            return Some((title, again.map(|_| ask_again(again)).unwrap_or_default()));
        }
        "stopped" => (format!("{it} does not show it any more"), ""),
        "locked" => (
            // Windows does not tell which of the two.
            format!("{it} is locked, or asks for permission"),
            "Unlock it or answer there. Then you can look again.",
        ),
        "busy" => (
            format!("{it} is busy"),
            "Somebody looks at a screen there already.",
        ),
        "off" => (format!("{it} does not allow it"), "Turn it on there first."),
        "not_there" => (
            format!("{it} does not allow it any more"),
            "Turn it on there first.",
        ),
        "forbidden" => ("It was turned off here".into(), ITS_SCREEN_FIRST),
        "paused" => (concat!(name!(), " was off here").into(), CAN_LOOK_AGAIN),
        "hidden" => ("Ended while it was hidden".into(), CAN_LOOK_AGAIN),
        "locked_home" => ("Ended as this computer was locked".into(), CAN_LOOK_AGAIN),
        "no_sign" => (
            format!(concat!(name!(), " is closed on {}"), it),
            "Open it there, then try again.",
        ),
        "nothing_to_show" => (format!("{it} cannot show its screen"), ""),
        "no_view" => (
            "This computer cannot show the picture".into(),
            concat!("After an update, close ", name!(), " and open it again."),
        ),
        "silent" => (
            format!("{it} does not answer"),
            "Look whether it is awake and in the same network.",
        ),
        "version" => (
            "The versions do not fit".into(),
            concat!("Both computers need the same version of ", name!(), "."),
        ),
        "lost" | "refused" => ("The connection ended".into(), CAN_LOOK_AGAIN),
        BEFORE_A_YES => (
            "The connection ended before an answer".into(),
            "You can ask again.",
        ),
        "display_gone" => (
            format!("The screen of {it} is not there any more"),
            CAN_LOOK_AGAIN,
        ),
        // It ended, and nobody knows more, such as with "broken".
        _ => ("The picture ended".into(), CAN_LOOK_AGAIN),
    };
    Some((title, text.into()))
}
/// For [`ended`]: the connection broke while it was only asked.
pub const BEFORE_A_YES: &str = "before_a_yes";
const CAN_LOOK_AGAIN: &str = "You can look again.";
const ITS_SCREEN_FIRST: &str = "Turn on “Its screen” for it first.";
const MACOS_FIRST: &str = "macOS has to allow it first";
const MACOS_THERE: &str = concat!(
    "There, turn on ",
    name!(),
    " under Screen Recording. macOS asks again about once a month."
);
const MACOS_HERE: &str = concat!(
    "Turn on ",
    name!(),
    " under Screen Recording. macOS asks again about once a month."
);
fn ask_again(seconds: Option<u64>) -> String {
    match seconds.unwrap_or(60).div_ceil(60) {
        0 | 1 => "You can ask again in a minute.".into(),
        minutes @ 2..60 => format!("You can ask again in {minutes} minutes."),
        _ => "You can ask again in an hour.".into(),
    }
}

/// The sentences of the view, each with the line below it, by the names of the private line. All are drawn here, as only the
/// app has the letters for every language.
pub fn of_the_view(it: &str) -> [(&'static str, String, String); 11] {
    let it_is = seen(it);
    let within = if shown(readable(it)) == NO_NAME {
        "a device without a name".to_owned()
    } else {
        it_is.clone()
    };
    let line = |name, title: &str| (name, title.to_owned(), String::new());
    [
        line("name", &shown(readable(it))),
        // Behind what has no room in the bar.
        line("more", "…"),
        line("looking", "You are looking"),
        line("close", CLOSE),
        (
            "silent",
            format!("{it_is} does not answer"),
            format!("This picture is old. It goes on by itself when {within} is back."),
        ),
        line("slow", "Less sharp, because the network is slow"),
        line("weak", &format!("Less sharp, because {within} is busy")),
        (
            "desktop_asks",
            format!("The desktop of {within} is asking"),
            // In the app it stands without a full stop, as in the sketch.
            format!("{HAS_TO_ANSWER}."),
        ),
        line("waiting", A_MOMENT),
        line("not_here", NOT_HERE),
        (
            "screen_off",
            format!("The screen of {within} is off"),
            "The picture comes when it is on again.".into(),
        ),
    ]
}

// This computer
pub const THIS_COMPUTER: &str = "This computer";
pub const WAITS_AT_EDGE: &str = concat!(
    "Your desktop lets ",
    name!(),
    " wait at the edges all the time. It reads nothing before your pointer touches an edge with a computer."
);
/// As long as the desktop may show a sign for sharing.
pub fn why_ready(names: &[String]) -> String {
    let nobody = concat!(
        "Nobody controls this computer or sees your screen through ",
        name!(),
        "."
    );
    if names.is_empty() {
        return format!("{nobody} A sign for sharing goes away in a few minutes.");
    }
    let names = names.iter().map(|n| the(n)).collect::<Vec<_>>().join(", ");
    format!("{nobody} A sign for sharing means that it is ready for {names}.")
}
pub const NAME: &str = "Name";
pub const OTHERS_SEE: &str = "Others see this name";
pub const ONE_COLOUR: &str = "All your computers show this one in it";
pub const SOME_TAKEN: &str = "Crossed out: another device has it";
/// Who a message is from, in our words: its title and text can pretend to be anybody.
pub fn from(app: &str, device: &str) -> String {
    let app = if app.is_empty() {
        A_MESSAGE.into()
    } else {
        apart(&file(app))
    };
    format!("{app} on {}", apart(device))
}
pub const MESSAGES: &str = "Last notification";
pub const A_MESSAGE: &str = "A notification";
pub const OPEN: &str = "Open";
pub const YOUR_ANSWER: &str = "Your answer";
pub const SEND_IT: &str = "Send";
pub const REMOVE: &str = "Remove";
pub const ANSWERED: &str = "Your answer is on its way.";
pub const CHANGED: &str = "Too late: this has changed meanwhile. Nothing was done.";
pub const DONE_BUT: &str = "Done. Your answer is still here.";
/// Its device is away, and the field for the answer is missing.
pub const WHEN_BACK: &str = "You can answer when it is back.";
pub const NOT_NOW: &str = "The other device does not take this right now. Nothing was done.";
pub const IS_GONE: &str = "This message is gone";
pub const COPIED: &str = "Last copied";
pub const TEXT: &str = "Text";
pub const HIDDEN: &str = "Something secret";
pub const OTHER_KIND: &str = "Something that cannot be shown";
pub const HIDE: &str = "Hide";
pub const NOT_COPIED: &str = "Something else was copied since then.";
pub const PICTURE: &str = "Picture";
/// Files and folders, on the page of a device.
pub const CAME: &str = "Received";
pub const RECEIVED: &str = "Received files";
pub const CHANGE: &str = "Change";
pub const LOOK: &str = "Look";
pub const BY_ITSELF: &str = "Start by itself";
pub const AT_LOGIN: &str = "When you log in";
pub const ICON: &str = if cfg!(windows) {
    "Icon beside the clock"
} else if cfg!(target_os = "macos") {
    "Icon in the menu bar"
} else {
    "Icon in the panel"
};
pub const ICON_SHOWS: &str = "Shows where your pointer is";
pub const NO_PANEL: &str = if cfg!(windows) {
    "Windows does not show it right now"
} else if cfg!(target_os = "macos") {
    "macOS does not show it right now"
} else {
    "This desktop shows no such icons"
};
/// Also if its program is not there.
pub const ICON_BROKE: &str = "It broke. Turn it off and on again.";
pub const ARRIVALS: &str = "Say who goes and comes back";
pub const ARRIVALS_SHOWS: &str = "A short message about your computers";
pub const KEYS: &str = "Keys and help";
pub const HELP: &str = "Help";
#[cfg(not(target_os = "macos"))]
pub const KEY_LIST: &[(&str, &str)] = &[
    ("Come back", "Right Alt twice"),
    ("Stay here", "Scroll Lock, and again to go on"),
    ("Stop controlling", STOP_KEYS),
];
#[cfg(not(target_os = "macos"))]
const STOP_KEYS: &str = if cfg!(windows) {
    "Ctrl+Alt+Windows+Esc"
} else {
    "Ctrl+Alt+Super+Esc"
};
/// The keyboard of a Mac has no Scroll Lock.
#[cfg(target_os = "macos")]
pub const KEY_LIST: &[(&str, &str)] = &[
    ("Come back", "Right Option twice"),
    ("Stop controlling", "Control+Option+Command+Esc"),
];
pub const ADDRESS: &str = "Address";
pub const VERSION: &str = "Version";

// One device: its settings
pub const ONLY_YOU: &str = "Only you see this name";
pub const COLOUR: &str = "Colour";
pub const CHANGED_THERE: &str = "You change it on that computer, in the settings";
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
pub fn comes_back(it: &str) -> String {
    format!("Connected. Waiting for {} to come back.", the(it))
}
pub fn wants(it: &str) -> String {
    format!(
        "A device that calls itself {} wants to connect.",
        stranger(it)
    )
}
pub fn is_there(it: &str) -> String {
    format!("A device that calls itself {} is there.", stranger(it))
}
pub fn other_clock(it: &str) -> String {
    let it = stranger(it);
    format!("A device that calls itself {it} is there, but its clock differs from this one.")
}
pub fn forgotten(it: &str) -> String {
    format!("{} is forgotten", start(&the(it)))
}
fn start(it: &str) -> String {
    match it.split_at_checked(1) {
        Some((first @ ("t" | "a"), rest)) => first.to_uppercase() + rest,
        _ => it.into(),
    }
}
pub fn swapped(one: &str, other: &str) -> String {
    format!("{} and {} changed places.", apart(one), apart(other))
}
pub fn stands_now(it: &str, place: &str) -> String {
    format!("{} stands {place} now.", apart(it))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_map_says_is_short() {
        for (words, short) in SHORT {
            assert!(short.chars().count() <= 20, "{short}");
            for word in *words {
                assert_eq!(super::short(why(word).expect(word).0), *short);
            }
        }
        assert_eq!(short("The disk is full"), "The disk is full");
    }

    /// No desktop gets words that do not stand in its dialog.
    #[test]
    fn how_to_say_yes_fits_the_desktop_and_its_language() {
        let share = "Turn on the switch,\nthen press Share.";
        let confirm = "Turn on the switch,\nthen confirm.";
        let allow = "Allow it in its dialog.";
        let general = "Say yes in its dialog.";
        let twice = "Your desktop asks up to twice";
        let says = |what: &str| format!("{twice}, and may not name {PROGRAM}. {what}");
        let share_there = says("Turn on the switch there, then press Share.");
        let confirm_there = says("Turn on the switch there, then confirm.");
        let allow_there = says("Allow it there. With a tick in the box it does not ask again.");
        let say_yes = format!("{twice} whether {PROGRAM} may do this. Say yes.");
        for (desktop, language, how, button) in [
            ("GNOME", "en_US.UTF-8", share, Some("Share")),
            ("ubuntu:GNOME", "en_GB:en", share, Some("Share")),
            ("GNOME", "C.UTF-8", share, Some("Share")),
            ("GNOME", "", share, Some("Share")),
            ("GNOME", "de_DE.UTF-8", confirm, Some("")),
            ("GNOME", "ca_ES.UTF-8", confirm, Some("")),
            ("GNOME-Classic:GNOME", "", share, Some("Share")),
            ("Budgie:GNOME", "", general, None),
            ("KDE", "de_DE.UTF-8", allow, None),
            ("sway", "", general, None),
            ("", "", general, None),
        ] {
            let yes = yes_on(desktop, language);
            let said = (yes.how, yes.button);
            assert_eq!(said, (how, button), "{desktop} {language}");
            let before = match how {
                _ if how == share => &share_there,
                _ if how == confirm => &confirm_there,
                _ if how == allow => &allow_there,
                _ => &say_yes,
            };
            assert_eq!(desktop_will_ask(true, yes), *before, "{desktop} {language}");
        }
    }

    #[test]
    fn the_view_has_whole_sentences() {
        let all = of_the_view("");
        let card = |name| {
            let (_, title, line) = all.iter().find(|(it, ..)| *it == name).unwrap();
            (title.as_str(), line.as_str())
        };
        let old = "This picture is old. It goes on by itself when a device without a name is back.";
        // A name keeps its own direction between these two.
        let title = "\u{2068}A device without a name\u{2069} does not answer";
        assert_eq!(card("silent"), (title, old));
        let asks = "The desktop of a device without a name is asking";
        assert_eq!(
            card("desktop_asks"),
            (asks, "Somebody there has to answer.")
        );
    }
}
