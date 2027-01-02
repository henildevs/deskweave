// SPDX-License-Identifier: GPL-3.0-only
//! Every sentence of the window. A space that must not end a line is `\u{a0}`.

pub mod walk;

use crate::letters::readable;
use deskweave_core::{clock::Clock, name};

pub const PROGRAM: &str = name!();
pub const DESK: &str = "Your desk";
pub const BACK: &str = "All devices";
pub const ADD: &str = "Connect one more";
pub const ADD_FIRST: &str = "Connect a computer";
pub fn connect(name: &str) -> String {
    format!("Connect {name}")
}

// The line at the bottom of Your desk
pub const NOTHING_SHARED: &str = "Nothing is shared yet";
pub const CHOOSE: &str = "Choose";
pub const NEEDS_ACCESS: &str = "The mouse and keyboard need Accessibility";
pub const START_AT_LOGIN: &str = concat!("Start ", name!(), " when you log in?");
pub const YES: &str = "Yes";
pub const SETTINGS: &str = "Settings";
pub const EDIT: &str = "Name and colour";
pub const CLOSE: &str = "Close";
pub const MINIMIZE: &str = "Minimize";
pub const MAXIMIZE: &str = "Maximize";
pub const RESTORE: &str = "Restore";
pub const UNDO: &str = "Undo";
/// In the order of `state::PLACES`.
pub const PLACES: &[&str] = &["on the left", "on the right", "above", "below", "nowhere"];
pub const SPOTS: &[&str] = &["Left", "Right", "Above", "Below"];
pub const LOOKS: &[&str] = &["Like the system", "Light", "Dark"];

pub const CONNECTED: &str = "Connected";
pub const DISCONNECTED: &str = "Disconnected";
pub const NO_PLACE: &str = "No place yet";
// On the map something has room for about 20 letters: the narrowest window, with five computers.
pub const ALL_IS_OFF: &str = "Nothing is on";
/// All that is on here is still off on the other side.
pub const WAITS_THERE: &str = "Waits for its yes";
/// Below a computer that was asked whether its screen may be seen.
pub const WAITS_FOR_ANSWER: &str = "Waits for an answer";
/// Below this computer: who controls it. If the name is long, only its end is cut.
pub fn used_by(it: &str) -> String {
    format!("Used by {}", apart(it))
}
pub const DONE: &str = "Done";
pub const BACK_ONE: &str = "Back";
pub const NO_NAME: &str = "A device without a name";

// Connecting
pub const NO: &str = "No";
pub const TRY_AGAIN: &str = "Try again";
pub const A_MOMENT: &str = "One moment";
pub const CANCEL: &str = "Cancel";
/// How to say yes where this desktop asks. The dialog lies over the app, so the lines are short.
fn yes_here() -> &'static str {
    let read = |name: &str| std::env::var(name).unwrap_or_default();
    let languages = ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"].map(read);
    let language = languages.iter().find(|language| !language.is_empty());
    let language = language.map_or("", String::as_str);
    yes_on(&read("XDG_CURRENT_DESKTOP"), language)
}

/// Only a desktop whose dialogs we have seen gets more than the general words.
fn yes_on(desktop: &str, language: &str) -> &'static str {
    let is_english = ["", "C", "POSIX"].contains(&language)
        || ["en", "C."].iter().any(|start| language.starts_with(start));
    // Others call themselves "Budgie:GNOME", and nobody has looked at their dialogs.
    let is_same = |part| ["ubuntu", "GNOME-Classic"].contains(&part);
    let is_on = |name| {
        let mut parts = desktop.split(':').filter(|part| !is_same(part));
        parts.next() == Some(name) && parts.next().is_none()
    };
    if is_on("GNOME") && is_english {
        "Turn on the switch,\nthen press Share."
    } else if is_on("GNOME") {
        "Turn on the switch,\nthen confirm."
    } else if is_on("KDE") {
        "Allow it in its dialog."
    } else {
        "Say yes in its dialog."
    }
}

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
pub const LATER: &str = "Later";
pub const COMPUTER: &str = "Computer";
pub const PHONE: &str = "Phone";

pub const ITS_ADDRESS: &str = "Address of the other computer";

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
pub const SEND_AGAIN: &str = "Send again";
pub const SHOW: &str = "Show";
pub const GONE: &str = "It is not there any more.";
pub const TURNING_ON: &str = "Turning on";
pub const TURNING_OFF: &str = "Turning off";
pub const TURN_ON: &str = "Turn on";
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
        "screen-show" => "Your screen",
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
    format!("{DISCONNECTED}.{when}{then}")
}
pub const IS_WAITING: &str = "Waiting";
pub const GOES_ON: &str = "Goes on by itself if it is back within a day.";
pub const MAY_COME: &str = "The rest may still come.";
pub const IS_MOVING: &str = "On the way";
pub const IS_COUNTING: &str = "Counting files";
/// A folder is complete there only when its disk has all of it.
pub const IS_SAVING: &str = "Being saved there";
/// The name of a file. The dots come before its ending: that says what it is.
pub fn file(name: &str) -> String {
    let name = shown(name);
    if name == NO_NAME {
        "A file without a name".into()
    } else {
        cut(name, 17, 12)
    }
}
/// So many letters of its start and of its end.
fn cut(name: String, start: usize, end: usize) -> String {
    let count = name.chars().count();
    if count <= start + 1 + end {
        return name;
    }
    let start: String = name.chars().take(start).collect();
    let end: String = name.chars().skip(count - end).collect();
    format!("{}…{end}", start.trim_end())
}

/// Of files that come in, only the current name and the numbers are known.
pub fn one_of(name: &str, at: u64, files: u64) -> String {
    match files {
        0 | 1 => file(name),
        _ => format!("{at} of {files}: {}", file(name)),
    }
}

// Below a device: files that wait, or did not all arrive. Each of the two lines has room for about 20 letters.
pub const NOT_FINISHED: &str = "Not finished";
pub const STOPPED: &str = "Stopped";
/// `folders`: how many of them are folders. Only a single one is called by its name.
pub fn waiting(name: &str, files: u64, folders: u64) -> String {
    match (files, folders) {
        (1, 0) => "1 file waiting".into(),
        (1, _) => format!("\u{2068}{}\u{2069} waiting", cut(shown(name), 7, 4)),
        (n, 0) => format!("{n} files waiting"),
        (n, _) => format!("{n} waiting"),
    }
}
/// `is_there`: the other one has said so. Without that they are only sent.
pub fn so_far(done: u64, files: u64, is_there: bool) -> String {
    match done {
        0 => "Nothing arrived".into(),
        _ if is_there => format!("{done} of {files} arrived"),
        _ => format!("{done} of {files} sent"),
    }
}
/// Nobody knows whether the next one after `done` arrived.
pub fn in_doubt(done: u64, files: u64, stopped: bool) -> &'static str {
    match (files, files - done) {
        (1, _) if stopped => "It may be there",
        _ if stopped && done == 0 => "One may be there",
        _ if stopped => "One more may be there",
        (1, _) => "It may be missing",
        (_, 1) => "One may be missing",
        _ => "Some may be missing",
    }
}
pub fn may_come(files: u64) -> String {
    format!("{files} may still come")
}
/// `folders`: how many of them are folders. Empty: some are.
fn what(files: u64, folders: u64) -> &'static str {
    match (files, folders) {
        (1, 0) => " file",
        (1, _) => " folder",
        (_, 0) => " files",
        _ if files == folders => " folders",
        _ => "",
    }
}
/// `folders`: as in [`what`]. `is_there`: as in [`so_far`].
pub fn arrived(files: u64, folders: u64, is_there: bool) -> String {
    let (what, end) = (
        what(files, folders),
        if is_there { "arrived" } else { "sent" },
    );
    format!("{files}{what} {end}")
}
/// The same on the computer where they are now. `folder`: the name of the one where all of them lie.
pub fn landed(files: u64, folders: u64, folder: &str) -> String {
    let line = format!("{files}{} in {}", what(files, folders), apart(folder));
    // The map has room for 20 letters. Nobody sees the two signs around the name.
    match folder.is_empty() || line.chars().count() > 22 {
        true => arrived(files, folders, true),
        false => line,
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
/// `files`: so many are not there yet, and so many of these are folders. `None`: nobody knows that.
pub fn left(files: Option<(u64, u64)>, seconds: u64) -> String {
    // To the nearest one. Rounded up, 61 would be "2 min", and a guess that moves a little would jump between that and "59 sec".
    let time = match seconds {
        0..60 => format!("{} sec", seconds.max(1)),
        60..7200 => format!("{} min", (seconds / 30).div_ceil(2)),
        _ => format!("{} h", (seconds / 1800).div_ceil(2)),
    };
    let all = files.map(|(files, folders)| (files, what(files, folders)));
    let all = all.filter(|(_, what)| !what.is_empty());
    let all = all.map(|(files, what)| format!("{files}{what}, {time}"));
    // The map has room for 20 letters.
    let has_room = |line: &String| line.len() <= 20;
    let long = all.as_ref().map(|all| format!("{all} left"));
    let line = long.filter(has_room).or(all.filter(has_room));
    line.unwrap_or_else(|| format!("{time} left"))
}
pub fn cannot_read(name: &str) -> String {
    format!("{} could not be read", file(name))
}
/// `arrived`: the other device has said so. `skipped`: what is in a folder, but cannot be sent. At least one.
pub fn sent_to(it: &str, arrived: bool, skipped: u64) -> String {
    let but = match skipped {
        1 => " 1 item in it was not sent, such as a link.".into(),
        _ => format!(" {skipped} items in it were not sent, such as links."),
    };
    let went = if arrived { "Arrived on" } else { "Sent to" };
    format!("{went} {}.{but}", the(it))
}
// Files were dropped, and nothing can be sent.
pub const DROP_ON: &str = "Drop it on one of your devices on the map.";
pub fn is_not_here(it: &str) -> String {
    format!(
        "{} is disconnected. Send it when it is back.",
        start(&the(it))
    )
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
pub const IS_NEXT: &str = "It waits for its turn.";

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
        "screen-look" => ("Your screen", "It may ask to see it"),
        "be-controlled" if on => ("Its mouse and keyboard", "It can control this computer"),
        "be-controlled" => ("Its mouse and keyboard", "Let it control this computer"),
        "swap-control" if cfg!(target_os = "macos") => {
            ("Ctrl works as Command", "Ctrl+C copies here, too")
        }
        "swap-control" => ("Command works as Ctrl", "Command+C copies here, too"),
        // Windows has no pop-ups for these yet (docs/plan/19-windows.md, part 10).
        "notifications" if cfg!(windows) => ("Notifications", "See them in this app"),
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
/// Two lines each, as those while files are on their way: the buttons must not move under the hand.
pub const UNTIL_ON_AGAIN: &str = "Until you turn it on again.\nFiles on their way stop then.";
pub const OFF_STOPS_NOW: &str = "Files are still on their way.\nThey stop then.";
pub const TURN_OFF: &str = "Turn off";
pub const QUIT_ALL: &str = concat!("Quit ", name!());
pub const QUIT_STOPS: &str = "No device can reach you then.\nFiles on their way stop.";
pub const QUIT_STOPS_NOW: &str = "Files are still on their way.\nIf you quit now, they stop.";
pub const QUIT: &str = "Quit";

pub const OK: &str = "OK";
pub const NOT_RUNNING: &str = concat!(name!(), " is not running. Nothing is shared.");
pub const START: &str = "Start";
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
    concat!(
        "A part of ",
        name!(),
        " is missing. Install ",
        name!(),
        " again."
    )
};
pub const MOVE_FIRST: &str = concat!("Move ", name!(), " to Applications, and open it there.");
#[cfg(windows)]
pub const NOT_RAISED: &str = concat!(
    name!(),
    " was opened as administrator. Close it and open it the usual way."
);
pub const STARTING: &str = concat!(name!(), " is starting.");
pub const ENDING: &str = concat!(name!(), " is ending.");
pub const NOT_STARTED: &str = concat!(name!(), " could not be started.");
pub const UPDATED: &str = concat!(name!(), " was updated. Close it and open it again.");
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
/// The same line on a page of connecting: there it has a title, which goes with its button.
pub fn on_a_page(line: &str) -> Option<(&'static str, String)> {
    let (title, text) = match line {
        OTHER_VERSION => (
            concat!("Start ", name!(), " again"),
            "Another version still runs.",
        ),
        IS_OFF => (concat!(name!(), " is off"), "Nothing is shared."),
        UPDATED => (
            concat!(name!(), " was updated"),
            "Close it and open it again.",
        ),
        _ => {
            let file = line.strip_prefix(SETTINGS_UNREAD)?.trim_start();
            // A line may end after it, as after "/".
            let file = file.replace('\\', "\\\u{200b}");
            let text = "No change is saved. Repair or delete this file, then start again:";
            return Some(("The settings cannot be read", format!("{text}\n{file}")));
        }
    };
    Some((title, text.into()))
}
/// The same line in the bar, which has no room for every path. The middle of a long one goes: its end says which file it is.
pub fn in_the_bar(line: &str) -> Option<String> {
    let file = line.strip_prefix(SETTINGS_UNREAD)?;
    let after = if file.ends_with(FILES_FIRST) {
        FILES_FIRST
    } else {
        ""
    };
    let mut file = file[..file.len() - after.len()].trim().to_owned();
    let count = file.chars().count();
    if count > 60 {
        let part = |from, many| file.chars().skip(from).take(many).collect::<String>();
        file = format!("{}…{}", part(0, 20), part(count - 39, 39));
    }
    let file = file.replace('\\', "\\\u{200b}");
    let line = format!("{SETTINGS_UNREAD} {file} {after}");
    Some(line.trim_end().into())
}
pub const FILES_FIRST: &str = "That can be done when the files have arrived.";
pub const ASK_AGAIN: &str = "Ask again";
pub const DID_NOT_WORK: &str = "That did not work";
pub const LOCKED: &str = "Scroll Lock is on";
pub const LOCKED_WHY: &str =
    "The pointer stays on the computer where it is. To free it, press Scroll Lock again.";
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
pub const SILENT_DESKTOP: &str = "The desktop did not answer.";

pub fn forgot_us(it: &str) -> String {
    format!("{} does not know this computer any more.", start(&the(it)))
}
/// Above the note on the page of connecting.
pub const WAS_REMOVED: &str = "This computer was removed";
/// Only this one says who did it: without a note the pair may have ended here, outside the app. `when`: from [`day_of`].
pub fn forgot_us_after(it: &str, when: &str) -> String {
    let it = start(&the(it));
    format!("{it} removed this computer. It last looked at your screen {when}.")
}
/// Our own word for [`why`].
pub const NOT_KEPT: &str = "not_kept";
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
        "portal_asks" => ("Your desktop asks you", yes_here()),
        "portal_refused" => (
            "Your desktop did not allow it",
            "It asks you once more if you want.",
        ),
        "no_permission" => (
            "macOS has to allow it",
            concat!(
                "In the System Settings, under Privacy and Security, Accessibility, turn on ",
                name!(),
                ". Is it missing there? Add it with “+”. Is it on already? Take it out with “−” first. \
                If you started it in the Terminal, turn on the Terminal."
            ),
        ),
        "password_field" => (
            // It says only that an app keeps the keyboard, and not what for. By now that may be over.
            "macOS kept the keyboard",
            "Often this is a password field. When that is done, go over the edge again.",
        ),
        "covered" => (
            "Another app covered the whole screen",
            "It may have been a lock screen, so the pointer stayed here. Close that app, then go over the edge again.",
        ),
        "no_keyboard" => (
            // Only that the desktop did not give it in time, and not why.
            concat!(name!(), " got no keyboard"),
            "An open menu may have kept it, or the desktop was slow. Close the menu, then go over the edge again.",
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
            "An administrator's program was in front there",
            "Windows lets no other computer use it then. Bring another program to the front there, then go over the edge again.",
        ),
        "locked" => (
            "It was locked, or asked for permission",
            "Answer there, with its own mouse. Then go over the edge again.",
        ),
        "remote" => (
            "Somebody used it from far away",
            "It can be controlled again when the remote desktop there is closed.",
        ),
        // A reason that only a later version knows.
        "not_now" => (
            "Your pointer came back",
            "The other computer could not be controlled.",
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
            "An administrator's program was in front here",
            concat!(
                "Windows does not let ",
                name!(),
                " hear its keys, so your pointer stayed here. Bring another program to the front, then go over the edge again."
            ),
        ),
        "locked_home" => (
            "This computer was locked, or asked for permission",
            "So your pointer came back here. When that is done, go over the edge again.",
        ),
        "remote_home" => (
            "This computer was used from far away",
            "It can control others again when the remote desktop is closed.",
        ),
        "places_home" => (
            "This mouse could not stay over there",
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
        // The service keeps some room free, so the disk is not full.
        "disk_full" => (
            "Not enough room here",
            concat!(
                name!(),
                " leaves a part of the disk free. Make room, then try again."
            ),
        ),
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
            "A file could not be read",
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
            "Save it as a file on this computer first, then drag that.",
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
            "The files stayed here",
            concat!(
                "A device that may control this computer has to be connected. ",
                name!(),
                " needs that to end the drag here."
            ),
        ),
        "drag_off" => (
            "It got no dragged files",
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
            "Turn on “Your screen” there. An older version does not have it.",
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
            "So it was not done. Is the disk full?",
        ),
        // Of `not_saved` as a warning: what was turned off or removed is so until a restart.
        NOT_KEPT => (
            "This could not be saved",
            "After a restart it is as before. Is the disk full?",
        ),
        "not_connected" => (
            "It is not connected right now",
            concat!("It connects by itself when ", name!(), " runs there."),
        ),
        "gone" => (concat!(name!(), " is not running"), ""),
        "silent" => (SILENT, "Try again in a moment."),
        "window_open" => (concat!(name!(), " is open already"), ""),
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
    (&["disk_full"], "Not enough room"),
    (&["folder_missing"], "The folder is gone"),
    (&["cannot_write"], "Cannot save files"),
    // These stay for a while, and the cause may be over after a second. So each says how it was.
    (&["locked"], "Maybe it was locked"),
    (
        &["remote", "remote_here", "remote_home"],
        "Was used remotely",
    ),
    (
        &["raised", "raised_here", "raised_home"],
        "An app blocked it",
    ),
    (&["covered"], "Screen was covered"),
    (&["password_field"], "Mac kept the keys"),
    (&["no_keyboard"], "Got no keyboard"),
    (&["asleep_home"], "Was asleep"),
    (&["places_home"], "Mouse did not stay"),
    (&["not_now", "locked_home"], POINTER_BACK),
    (&["peer_refused"], "It took no files"),
    (&["is_folder"], "It took no folders"),
    (&["cannot_read"], "File was unreadable"),
    (&["too_many"], "Too many at once"),
    (&["drag_keys"], "A key was held here"),
    (&["drag_no_file"], "No file to send"),
    (&["drag_off"], "Dragging was off"),
    (
        &[
            "drag_cross_key",
            "drag_no_end",
            "drag_slow",
            "drag_needs_control",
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
pub fn waits_for(it: &str) -> String {
    format!("Waiting for {}", seen(it))
}
/// Nobody has to, if it was always allowed, and it may not have heard of it yet.
pub const MAY_HAVE_TO: &str = "It may have to be allowed there";
pub fn looks_at(it: &str) -> String {
    format!("You are looking at {}", seen(it))
}
/// `screens`: so many there are here to see.
pub fn sees(it: &str, screens: u64) -> String {
    let what = deskweave_core::screen_line::seen_here(screens);
    format!("{} sees {what}", seen(it))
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
    format!("{} wants to see your screen", seen(it))
}
pub const SEES_ALL: &str = if cfg!(target_os = "macos") {
    "It sees everything on every screen here, messages and passwords too. Its mouse waits until you have answered. After \
     “Always”, macOS asks again about once a month."
} else {
    "It sees everything on every screen here, messages and passwords too. Its mouse waits until you have answered."
};
pub const ONCE: &str = "Once";
pub const ALWAYS: &str = "Always";

pub const NEVER_ASKED: &str = "Sees your screen without asking";
pub const ASK_FIRST: &str = "Ask first";
/// `alone`: no row above says what it looks at. `screens`: so many there are here to see.
pub fn looks_now(alone: bool, screens: u64) -> String {
    match alone {
        true => format!(
            "Looks at {} now",
            deskweave_core::screen_line::seen_here(screens)
        ),
        false => "Looks at it now".into(),
    }
}
/// Nobody keeps how many screens it could see then, so it says "your screen". `when`: of `day_of`, or how long ago without a
/// time zone, as there is no calendar then.
pub fn last_looked(when: &str, alone: bool) -> String {
    match alone {
        true => format!("Last looked at your screen {when}"),
        false => format!("Last looked {when}"),
    }
}
/// `then`: when it began. A clock that was wrong can have put it later than now. `until`: when it ended, if that is known.
///
/// No line ends inside a time, between a day and its month, or after "to".
pub fn day_of(then: &Clock, until: Option<&Clock>, now: &Clock) -> String {
    day_with(Clock::time, then, until, now)
}

/// `time`: how times are written here.
fn day_with(
    time: fn(&Clock) -> String,
    then: &Clock,
    until: Option<&Clock>,
    now: &Clock,
) -> String {
    let day = |it: &Clock| name_of_day(it, now);
    let time = |it: &Clock| time(it).replace(' ', "\u{a0}");
    let (day_then, start) = (day(then), time(then));
    let until = until.map(|it| (it.number, day(it), time(it)));
    if let Some((number, day, end)) = &until
        && *number != then.number
    {
        return format!("from {day_then} at {start} to\u{a0}{day} at {end}");
    }
    let back = now.number - then.number;
    let on = if matches!(back, 0 | 1) { "" } else { "on " };
    match until {
        Some((.., end)) if end != start => format!("{on}{day_then} {}", from_to(&start, &end)),
        _ if (0..=6).contains(&back) => format!("{on}{day_then} at {start}"),
        _ => format!("{on}{day_then}"),
    }
}

/// "today", "Monday" or "28 December".
fn name_of_day(it: &Clock, now: &Clock) -> String {
    const DAYS: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    match now.number - it.number {
        0 => "today".to_owned(),
        1 => "yesterday".to_owned(),
        2..=6 => DAYS[it.weekday()].to_owned(),
        _ => {
            let date = format!("{}\u{a0}{}", it.day, MONTHS[(it.month - 1) as usize]);
            match it.year == now.year {
                true => date,
                false => format!("{date} {}", it.year),
            }
        }
    }
}

/// Goes on with the time of the last look: how many others there were. `first`: when the first of them began, and now, if the
/// calendar knows it.
pub fn more_looks(others: u64, first: Option<(&Clock, &Clock)>) -> String {
    let mut line = match others {
        0 => return String::new(),
        1 => ", and 1 more time".to_owned(),
        _ => format!(", and {others} more times"),
    };
    if let Some((first, now)) = first {
        line += match (others, now.number - first.number) {
            (_, 0) | (1, 1) => " ",
            (1, _) => " on ",
            _ => " since ",
        };
        line += &name_of_day(first, now);
    }
    line
}

/// Two times of one day. "AM" or "PM" is said once if it is the same.
fn from_to(from: &str, to: &str) -> String {
    let half = |time: &str| time.split_once('\u{a0}').map(|(_, half)| half.to_owned());
    let from = match from.split_once('\u{a0}') {
        Some((time, _)) if half(from) == half(to) => time,
        _ => from,
    };
    format!("from {from} to\u{a0}{to}")
}

/// Why there is no picture, or none any more. `None`: whoever is here has ended it, or is not told. `shows`: it was a
/// screen here. `is_mac`: the other computer.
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
            ("Your screen is not shown".into(), "")
        }
        // A device that is not paired any more has no page.
        _ if shows || why == "unpaired" => return None,
        "closed" => {
            let title = format!("{it} was asked just now");
            return again.map(|_| (title, ask_again(again)));
        }
        // Also if the question was closed, or came too early after the last one.
        "no" => return Some((format!("{it} did not say yes"), ask_again(again))),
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
            if is_mac || cfg!(target_os = "macos") {
                // From macOS 15 on it asks when the first picture is to come, and the time may be over before the answer.
                concat!(
                    "Look whether it is awake. If macOS asked about ",
                    name!(),
                    " Screen, allow it, then try again."
                )
            } else {
                "Look whether it is awake and in the same network."
            },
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
    " under Screen Recording. If it is missing, add it with “+”. macOS asks again about once a month."
);
const MACOS_HERE: &str = concat!(
    "Turn on ",
    name!(),
    " under Screen Recording. If it is missing, add it with “+”. macOS asks again about once a month."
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
            "Somebody there has to answer.".into(),
        ),
        line("waiting", A_MOMENT),
        // It may still be connected.
        line("not_here", "Does not answer"),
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
/// Below that, on a desktop that starts nothing by itself.
pub fn needs_a_line(desktop: &str) -> String {
    format!("{desktop} needs one line in its own settings.")
}
pub const COPY_THE_LINE: &str = "Copy the line";
pub const LINE_COPIED: &str = "Copied";
/// On "Your desk", after the yes to starting at login.
pub const ONE_MORE_STEP: &str = "One more step in Settings";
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
/// A line may end after the "+" between two keys, and not in the middle of one.
pub fn keys(text: &str) -> String {
    text.replace('+', "+\u{200b}")
}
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
    "They share nothing any more. To connect again, you type a number once more.";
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
        assert_eq!(short("Everything is off"), "Everything is off");
        // Each of these could be mixed up with another one.
        assert_eq!(short("Not enough room here"), "Not enough room");
        for (word, title) in [
            ("covered", "Another app covered the whole screen"),
            ("raised", "An administrator's program was in front there"),
            ("locked", "It was locked, or asked for permission"),
            ("remote", "Somebody used it from far away"),
            ("drag_off", "It got no dragged files"),
            ("disk_full", "Not enough room here"),
            ("password_field", "macOS kept the keyboard"),
            ("no_keyboard", "Weave got no keyboard"),
        ] {
            assert_eq!(why(word).expect(word).0, title);
        }
        for (word, said) in [
            ("locked", "Maybe it was locked"),
            ("remote", "Was used remotely"),
            ("remote_here", "Was used remotely"),
            ("remote_home", "Was used remotely"),
            ("raised", "An app blocked it"),
            ("raised_here", "An app blocked it"),
            ("raised_home", "An app blocked it"),
            ("covered", "Screen was covered"),
            ("password_field", "Mac kept the keys"),
            ("no_keyboard", "Got no keyboard"),
            ("asleep_home", "Was asleep"),
            ("places_home", "Mouse did not stay"),
            ("not_now", "Pointer came back"),
            ("locked_home", "Pointer came back"),
            ("peer_refused", "It took no files"),
            ("is_folder", "It took no folders"),
            ("cannot_read", "File was unreadable"),
            ("too_many", "Too many at once"),
            ("drag_keys", "A key was held here"),
            ("drag_no_file", "No file to send"),
            ("drag_off", "Dragging was off"),
            ("drag_slow", "Files stayed here"),
            ("drag_no_end", "Files stayed here"),
            ("drag_cross_key", "Files stayed here"),
            ("drag_needs_control", "Files stayed here"),
        ] {
            assert_eq!(super::short(why(word).expect(word).0), said);
        }
    }

    #[test]
    fn how_much_is_on_its_way_has_room_on_the_map() {
        for (files, seconds, line) in [
            (None, 59, "59 sec left"),
            (None, 60, "1 min left"),
            (None, 61, "1 min left"),
            (None, 89, "1 min left"),
            (None, 90, "2 min left"),
            (Some((3, 0)), 100, "3 files, 2 min left"),
            (None, 5000, "83 min left"),
            (None, 7199, "120 min left"),
            (None, 7200, "2 h left"),
            (None, 8000, "2 h left"),
            (None, 9000, "3 h left"),
            (Some((1, 0)), 0, "1 file, 1 sec left"),
            (Some((3, 0)), 120, "3 files, 2 min left"),
            (Some((1, 1)), 9, "1 folder, 9 sec left"),
            (Some((1, 1)), 45, "1 folder, 45 sec"),
            (Some((12, 0)), 700, "12 files, 12 min"),
            (Some((12, 12)), 8000, "12 folders, 2 h left"),
            (Some((999, 0)), 45, "999 files, 45 sec"),
            (Some((100_000, 0)), 45, "100000 files, 45 sec"),
            (Some((100_000, 100_000)), 45, "45 sec left"),
            (Some((3, 1)), 45, "45 sec left"),
        ] {
            assert_eq!(left(files, seconds), line);
            assert!(line.len() <= 20, "{line}");
        }
    }

    #[test]
    fn what_has_come_says_where_it_lies_if_there_is_room() {
        for (files, folders, folder, line) in [
            (3, 0, "Downloads", "3 files in Downloads"),
            (1, 1, "Inbox", "1 folder in Inbox"),
            (4, 1, "Downloads", "4 in Downloads"),
            (12, 0, "Downloads", "12 files arrived"),
            (1, 1, "Downloads", "1 folder arrived"),
            (3, 0, "", "3 files arrived"),
            // Nobody would see such a name.
            (3, 0, "\u{202e}", "3 files arrived"),
        ] {
            let said = landed(files, folders, folder);
            assert_eq!(said.replace(['\u{2068}', '\u{2069}'], ""), line);
        }
        // A name from right to left turns only itself.
        let said = landed(3, 0, "הורדות");
        assert_eq!(said, "3 files in \u{2068}הורדות\u{2069}");
    }

    /// It gets mixed up with Windows.
    #[test]
    fn no_sentence_says_window() {
        for file in [include_str!("words.rs"), include_str!("words/walk.rs")] {
            let ours = file.split("#[cfg(test)]").next().unwrap_or_default();
            let is_code = |line: &&str| !line.trim_start().starts_with("//");
            for line in ours.lines().filter(is_code) {
                let line = line.to_lowercase();
                let ends = line.split("window").skip(1);
                let is_word = |end: &str| !end.starts_with(['s', '_', ':']);
                assert!(!ends.into_iter().any(is_word), "{line}");
            }
        }
    }

    #[test]
    fn a_mac_names_the_right_list_and_the_right_button() {
        let mouse = why("no_permission").unwrap().1;
        for says in ["Accessibility", "Add it with “+”", "Take it out with “−”"] {
            assert!(mouse.contains(says), "{says}: {mouse}");
        }
        let there = ended("permission", "MacBook", false, true, None).unwrap().1;
        assert!(there.starts_with("There, "), "{there}");
        for screen in [there.as_str(), MACOS_HERE] {
            assert!(screen.contains("under Screen Recording"), "{screen}");
            assert!(screen.contains("add it with “+”"), "{screen}");
        }
    }

    #[test]
    fn a_long_path_loses_only_its_middle() {
        let (start, end) = (
            "/home/ann/a folder w",
            "ith a long name/of Weave/deskweave.json",
        );
        let fits = format!("{start}-{end}");
        for (file, short) in [
            ("/home/ann/config.json", "/home/ann/config.json".to_owned()),
            (&fits, fits.clone()),
            (&format!("{start}--{end}"), format!("{start}…{end}")),
            (r"C:\Users\ann", "C:\\\u{200b}Users\\\u{200b}ann".to_owned()),
        ] {
            for after in ["", " That can be done when the files have arrived."] {
                let line = in_the_bar(&format!("{SETTINGS_UNREAD} {file}{after}"));
                assert_eq!(line, Some(format!("{SETTINGS_UNREAD} {short}{after}")));
            }
        }
        assert_eq!(fits.chars().count(), 60);
        assert_eq!(in_the_bar("Not enough room here"), None);
    }

    fn plain(text: &str) -> String {
        text.replace('\u{a0}', " ")
    }

    #[test]
    fn the_last_look_goes_by_the_days_of_the_calendar() {
        // Friday, 1 January 2027.
        let day = |number, year, month, day| Clock {
            year,
            month,
            day,
            hour: 10,
            minute: 38,
            number,
        };
        let now = day(20_819, 2027, 1, 1);
        let then = |back: i64, year, month, day_of| day(20_819 - back, year, month, day_of);
        let time = now.time();
        for (then, said) in [
            (then(0, 2027, 1, 1), format!("today at {time}")),
            (then(1, 2026, 12, 31), format!("yesterday at {time}")),
            (then(2, 2026, 12, 30), format!("on Wednesday at {time}")),
            (then(6, 2026, 12, 26), format!("on Saturday at {time}")),
            (then(7, 2026, 12, 25), "on 25 December 2026".into()),
            (then(20_819, 1970, 1, 1), "on 1 January 1970".into()),
            // A clock that was wrong. No line would mean that it never looked.
            (then(-1, 2027, 1, 2), "on 2 January".into()),
            (then(-400, 2028, 2, 5), "on 5 February 2028".into()),
        ] {
            let day = |until| plain(&day_of(&then, until, &now));
            assert_eq!(day(None), plain(&said));
            assert_eq!(day(Some(&then)), plain(&said), "less than a minute");
        }
        let summer = day(20_819 + 200, 2027, 7, 20);
        assert_eq!(day_of(&now, None, &summer), "on 1\u{a0}January");
        assert_eq!(last_looked("today", false), "Last looked today");
        assert_eq!(
            last_looked("today", true),
            "Last looked at your screen today"
        );
    }

    #[test]
    fn how_many_other_looks_there_were() {
        let day = |number: i64, year, month, day| Clock {
            year,
            month,
            day,
            hour: 10,
            minute: 38,
            number,
        };
        // Friday, 1 January 2027.
        let now = day(20_819, 2027, 1, 1);
        for (back, first, one, more) in [
            (0, (2027, 1, 1), "today", "today"),
            (1, (2026, 12, 31), "yesterday", "since yesterday"),
            (2, (2026, 12, 30), "on Wednesday", "since Wednesday"),
            (6, (2026, 12, 26), "on Saturday", "since Saturday"),
            (
                7,
                (2026, 12, 25),
                "on 25\u{a0}December 2026",
                "since 25\u{a0}December 2026",
            ),
            // A clock that was wrong.
            (
                -1,
                (2027, 1, 2),
                "on 2\u{a0}January",
                "since 2\u{a0}January",
            ),
        ] {
            let first = day(20_819 - back, first.0, first.1, first.2);
            let says = |others| more_looks(others, Some((&first, &now)));
            assert_eq!(says(0), "");
            assert_eq!(says(1), format!(", and 1 more time {one}"));
            assert_eq!(says(2), format!(", and 2 more times {more}"));
            assert_eq!(says(4320), format!(", and 4320 more times {more}"));
        }
        let without = [0, 1, 2].map(|others| more_looks(others, None));
        assert_eq!(without, ["", ", and 1 more time", ", and 2 more times"]);
    }

    /// One look can go over several screens, and nobody knows here how many. "This screen" would name only the one in front.
    #[test]
    fn what_may_be_all_screens_is_not_this_one() {
        let ended = ended("broken", "laptop", true, false, None).expect("words");
        for says in [
            choice("screen-look", false, false, None)
                .expect("a row")
                .0
                .to_owned(),
            NEVER_ASKED.to_owned(),
            last_looked("today", true),
            forgot_us_after("laptop", "today"),
            screen_on_there("screen-show", "laptop").expect("a row"),
            ended.0,
        ] {
            assert!(says.to_lowercase().contains("your screen"), "{says}");
            assert!(!says.to_lowercase().contains("this screen"), "{says}");
        }
    }

    #[test]
    fn the_last_look_has_an_end() {
        // Friday, 1 January 2027, and the days before.
        let at = |back: i64, hour| {
            let (year, month, day) = match back {
                0 => (2027, 1, 1),
                _ => (2026, 12, 32 - back as i32),
            };
            let number = 20_819 - back;
            Clock {
                year,
                month,
                day,
                hour,
                minute: 38,
                number,
            }
        };
        let now = at(0, 23);
        let time = |hour| at(0, hour).time().replace(' ', "\u{a0}");
        let same = from_to(&time(10), &time(11));
        for (then, until, said) in [
            (at(0, 10), at(0, 11), format!("today {same}")),
            (at(1, 10), at(1, 11), format!("yesterday {same}")),
            (at(2, 10), at(2, 11), format!("on Wednesday {same}")),
            (
                at(20, 10),
                at(20, 11),
                format!("on 12 December 2026 {same}"),
            ),
            (
                at(1, 23),
                at(0, 1),
                format!("from yesterday at {} to today at {}", time(23), time(1)),
            ),
            (
                at(4, 23),
                at(2, 1),
                format!("from Monday at {} to Wednesday at {}", time(23), time(1)),
            ),
            (
                at(20, 23),
                at(19, 1),
                format!(
                    "from 12 December 2026 at {} to 13 December 2026 at {}",
                    time(23),
                    time(1)
                ),
            ),
        ] {
            let is = day_of(&then, Some(&until), &now);
            assert_eq!(plain(&is), plain(&said));
            assert!(is.contains(&time(until.hour)), "{is}");
            for part in [" AM", " PM", "to ", "12 D", "13 D"] {
                assert!(!is.contains(part), "a line may end inside {part:?}: {is}");
            }
        }
        // Also where the times here have 24 hours.
        let twelve = |it: &Clock| format!("{}:38 PM", it.hour % 12);
        for (then, until, said) in [
            (at(0, 13), None, "today at 1:38_PM"),
            (at(0, 13), Some(at(0, 14)), "today from 1:38 to_2:38_PM"),
            (
                at(1, 23),
                Some(at(0, 13)),
                "from yesterday at 11:38_PM to_today at 1:38_PM",
            ),
        ] {
            let is = day_with(twelve, &then, until.as_ref(), &now);
            assert_eq!(is, said.replace('_', "\u{a0}"));
        }
        for (from, to, said) in [
            ("10:38", "10:52", "from 10:38 to_10:52"),
            ("10:38_PM", "10:52_PM", "from 10:38 to_10:52_PM"),
            ("10:38_AM", "12:52_PM", "from 10:38_AM to_12:52_PM"),
        ] {
            let [from, to, said] = [from, to, said].map(|it| it.replace('_', "\u{a0}"));
            assert_eq!(from_to(&from, &to), said);
        }
    }

    /// No desktop gets words that do not stand in its dialog.
    #[test]
    fn how_to_say_yes_fits_the_desktop_and_its_language() {
        let share = "Turn on the switch,\nthen press Share.";
        let confirm = "Turn on the switch,\nthen confirm.";
        let allow = "Allow it in its dialog.";
        let general = "Say yes in its dialog.";
        for (desktop, language, how) in [
            ("GNOME", "en_US.UTF-8", share),
            ("ubuntu:GNOME", "en_GB:en", share),
            ("GNOME", "C.UTF-8", share),
            ("GNOME", "", share),
            ("GNOME", "de_DE.UTF-8", confirm),
            ("GNOME", "ca_ES.UTF-8", confirm),
            ("GNOME-Classic:GNOME", "", share),
            ("Budgie:GNOME", "", general),
            ("KDE", "de_DE.UTF-8", allow),
            ("sway", "", general),
            ("", "", general),
        ] {
            assert_eq!(yes_on(desktop, language), how, "{desktop} {language}");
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
        assert_eq!(card("waiting").0, "One moment");
        assert_eq!(card("not_here").0, "Does not answer");
    }
}
