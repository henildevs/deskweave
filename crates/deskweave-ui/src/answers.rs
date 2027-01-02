// SPDX-License-Identifier: GPL-3.0-only
//! What the daemon answers -> what is known. `all` is one object: each command with its last answer.
//! What is missing or has another kind counts as nothing, so an answer of another version breaks
//! nothing.
use deskweave_core::clock::Clock;
use deskweave_ui::{state::*, walk::Way, words as w};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// The words of `offers` in the order of the window, and the features that each stands for.
const WORDS: [(&str, &[&str]); 9] = [
    ("control", &["kvm-send"]),
    ("notifications", &["notifications-receive"]),
    (
        // The images need the text of the same way: alone they are chosen, and nothing goes.
        "clipboard",
        &[
            "clipboard-send",
            "clipboard-receive",
            // What a service of 0.3.1 or before calls it, until it starts anew.
            "clipboard",
        ],
    ),
    ("files", &["files-send", "files-receive"]),
    ("drag", &["files-drag"]),
    ("be-controlled", &["kvm-receive"]),
    (SWAP_CONTROL, &[SWAP_CONTROL]),
    ("screen-show", &["screen-show"]),
    ("screen-look", &["screen-look"]),
];
/// It is only for who may type here, and needs nothing of the other computer.
const SWAP_CONTROL: &str = "swap-control";
/// In the order in which devices get them.
pub const TONES: [(&str, Tone); 6] = [
    ("coral", Tone::Coral),
    ("leaf", Tone::Leaf),
    ("sand", Tone::Sand),
    ("sky", Tone::Sky),
    ("plum", Tone::Plum),
    ("slate", Tone::Slate),
];
pub const LOOKS: [&str; 3] = ["system", "light", "dark"];

pub fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().into()
}

pub fn list(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}

pub fn entries(all: &Value) -> impl Iterator<Item = &Value> {
    list(&all["devices"]["devices"])
}

/// Who is connected from this address. The ports differ when it called us.
pub fn at(all: &Value, address: &str) -> Option<String> {
    let ip = |address: &str| address.rsplit_once(':').map(|(ip, _)| ip.to_owned());
    let is_it = |d: &&Value| d["connected"] == true && ip(&text(&d["address"])) == ip(address);
    entries(all).find(is_it).map(|d| text(&d["id"]))
}

/// Null if there is no such device.
pub fn entry<'a>(all: &'a Value, id: &str) -> &'a Value {
    entries(all).find(|d| d["id"] == id).unwrap_or(&Value::Null)
}

fn paired(all: &Value) -> Vec<&Value> {
    // `sort` would bring 10 KB into the program.
    let mut sorted: Vec<&Value> = Vec::new();
    for device in entries(all).filter(|d| d["paired"] == true) {
        let later = |d: &&Value| d["pairedAt"].as_u64() > device["pairedAt"].as_u64();
        let at = sorted.iter().position(later).unwrap_or(sorted.len());
        sorted.insert(at, device);
    }
    sorted
}

fn first_of(values: [&Value; 2]) -> String {
    let texts = values.map(text);
    let found = texts.into_iter().find(|t| !t.is_empty());
    found.unwrap_or_default()
}

/// One of our own words would say something else on the map, as in "Used by nobody".
/// Without what nobody sees, else one such sign would make it another name that looks the same.
pub fn seen(name: &str) -> String {
    let name = name.chars().filter(|c| !w::draws_nothing(*c));
    name.collect::<String>().to_lowercase()
}

fn name(device: &Value) -> String {
    let name = first_of([&device["label"], &device["name"]]);
    let shown = seen(&w::shown(&name));
    let is_ours = |ours: &str| shown == seen(ours);
    match ["nobody", w::THIS_COMPUTER, w::PROGRAM]
        .iter()
        .any(|ours| is_ours(ours))
    {
        true if is_phone(device) => format!("{} {name}", w::PHONE),
        true => format!("{} {name}", w::COMPUTER),
        false => name,
    }
}

pub fn is_phone(device: &Value) -> bool {
    device["type"] == "phone" || device["type"] == "tablet"
}

/// The colour that a device or this computer has by the daemon.
fn tone(of: &Value) -> Option<Tone> {
    TONES.iter().find(|t| of["colour"] == t.0).map(|t| t.1)
}

/// For those that have no colour yet the first free ones, in the order of pairing. The last one of the
/// answer is the next that is free. `ours`: that of this computer.
fn tones(paired: &[&Value], ours: Tone) -> Vec<Tone> {
    let mut taken: Vec<Tone> = paired
        .iter()
        .filter_map(|d| tone(d))
        .chain([ours])
        .collect();
    let free = |taken: &[Tone]| {
        let mut all = TONES.iter().map(|t| t.1);
        all.find(|t| !taken.contains(t)).unwrap_or(Tone::Slate)
    };
    let mut tones = Vec::new();
    for device in paired {
        tones.push(tone(device).unwrap_or_else(|| {
            let tone = free(&taken);
            taken.push(tone);
            tone
        }));
    }
    tones.push(free(&taken));
    tones
}

/// The colour of this computer. `Slate` until the daemon has answered.
fn ours(all: &Value) -> Tone {
    tone(&all["settings"]).unwrap_or(Tone::Slate)
}

/// Somebody to connect with, as it will be called.
pub fn other(all: &Value, id: &str) -> Other {
    let paired = paired(all);
    let at = paired.iter().position(|d| d["id"] == id);
    Other {
        id: id.into(),
        name: name(entry(all, id)),
        tone: tones(&paired, ours(all))[at.unwrap_or(paired.len())],
        ..Other::default()
    }
}

fn is_off(state: &Value) -> bool {
    ["off", "locked", "not-built"].contains(&text(state).as_str())
}

fn is_set(device: &Value, id: &str) -> bool {
    device["features"][id].is_string() && !is_off(&device["features"][id])
}

/// The features of this word that we allow to the device.
fn given(device: &Value, word: &str) -> impl Iterator<Item = &'static str> {
    let ids = WORDS.iter().find(|w| w.0 == word).map_or(&[][..], |w| w.1);
    ids.iter().copied().filter(move |id| is_set(device, id))
}

/// Whether we allow this word to the device.
pub fn is_on(device: &Value, word: &str) -> bool {
    given(device, word).next().is_some()
}

/// Whether this thing goes that way, as far as it depends on this computer.
pub fn is_shared(device: &Value, thing: &str, way: Way) -> bool {
    let (to, from) = match thing {
        "control" => ("kvm-send", "kvm-receive"),
        "screen" => ("screen-show", "screen-look"),
        "files" => ("files-send", "files-receive"),
        _ => ("clipboard-send", "clipboard-receive"),
    };
    let is_on = |id: &str| device["features"][id] == "on";
    (way == Way::From || is_on(to)) && (way == Way::To || is_on(from))
}

/// Everything that we allow to the device, by the IDs of the daemon.
pub fn allowed(device: &Value) -> Vec<String> {
    let features = device["features"].as_object().into_iter().flatten();
    let on = features.filter(|(_, state)| state.is_string() && !is_off(state));
    on.map(|(id, _)| id.clone()).collect()
}

/// What is on here for this word, without what the other side is known to keep back.
fn goes(device: &Value, word: &str) -> Vec<&'static str> {
    let theirs = device["theyAllow"].as_array();
    let theirs = theirs.filter(|_| word != SWAP_CONTROL);
    let is_theirs = |id: &&str| theirs.is_none_or(|all| all.iter().any(|it| it == id));
    given(device, word).filter(is_theirs).collect()
}

/// For the clipboard and files, which have a half for each way.
fn way(device: &Value, word: &str) -> Way {
    let goes = goes(device, word);
    let has = |end| goes.iter().any(|id| id.ends_with(end));
    match (has("-send"), has("-receive")) {
        (true, false) => Way::To,
        (false, true) => Way::From,
        _ => Way::Both,
    }
}

/// What to ask for when a switch goes on, so that it goes no other way than before. `again`: what is on now. Else the
/// halves that the other side allows, which is `they`, and all if that is not known or nothing.
pub fn to_allow(device: &Value, they: &Value, word: &str, again: bool) -> Vec<String> {
    let features = &device["features"];
    let is_allowed = |id: &str| match again {
        true => is_set(device, id),
        false => list(they).any(|it| it == id),
    };
    let ways = ["send", "receive"].iter();
    let ways = ways.filter(|way| is_allowed(&format!("{word}-{way}")));
    let mut ids = Vec::new();
    for way in ways.filter(|_| ["clipboard", "files"].contains(&word)) {
        ids.push(format!("{word}-{way}"));
        let images = format!("clipboard-images-{way}");
        if word == "clipboard" && (!again || is_allowed(&images)) {
            ids.push(images);
        }
    }
    // One that is locked would refuse the others, too.
    let is_free = |id: &String| !["locked", "not-built"].contains(&&*text(&features[id]));
    if ids.iter().any(is_free) {
        ids.retain(is_free);
    }
    if ids.is_empty() {
        ids.push(word.into());
    }
    ids
}

fn choices(device: &Value) -> Vec<(&'static str, Switch)> {
    let offered = WORDS
        .iter()
        .filter(|w| list(&device["offers"]).any(|o| o == w.0))
        .filter(|w| w.0 != SWAP_CONTROL || is_on(device, "be-controlled"));
    let choice = |word| match is_on(device, word) {
        false => Switch::Off,
        true if goes(device, word).is_empty() => Switch::Half,
        true => Switch::On,
    };
    offered.map(|w| (w.0, choice(w.0))).collect()
}

pub fn place(all: &Value, id: &str) -> Place {
    let places = [Place::Left, Place::Right, Place::Above, Place::Below];
    let is_there = |place: &Place| edge(*place).is_some_and(|e| all["kvm"]["neighbours"][e] == id);
    places.into_iter().find(is_there).unwrap_or(Place::Nowhere)
}

/// Where a device cannot stand here, as it has a third computer there at its own end.
pub fn taken_there(all: &Value, id: &str) -> Vec<Place> {
    let taken = &all["kvm"]["takenThere"][id];
    let is_taken = |place: &Place| edge(*place).is_some_and(|e| list(taken).any(|it| it == e));
    PLACES.into_iter().filter(is_taken).collect()
}

/// The one thing to say about a device, the most important first.
fn problem(all: &Value, device: &Value, now: u64) -> Option<Problem> {
    let id = &device["id"];
    if list(&device["offers"]).next().is_none() {
        let mut whys = list(&all["features"]["features"]).map(|f| &f["why"]);
        return whys
            .find(|why| text(why).starts_with("policy"))
            .map(|why| lies_here(explain(&text(why), "")));
    }
    if let Some(stops) = stops(all, device) {
        return Some(stops);
    }
    let copies = &all["clipboard"];
    // An image that did not arrive is said only of the device where it was lost.
    let is_its = copies["why"] != "image_failed" || list(&copies["notesOf"]).any(|of| of == id);
    if is_on(device, "clipboard") && copies["why"].is_string() && is_its {
        return Some(Problem {
            ours: copies["why"] != "image_failed",
            ..explain(&text(&copies["why"]), "")
        });
    }
    if is_on(device, "files") && all["files"]["why"].is_string() {
        return Some(lies_here(explain(&text(&all["files"]["why"]), "")));
    }
    differs(all, device).or_else(|| interrupted(all, device, now))
}

fn say(title: &str, text: &str) -> Problem {
    Problem {
        title: title.into(),
        text: text.into(),
        ..Problem::default()
    }
}

fn lies_here(problem: Problem) -> Problem {
    Problem {
        ours: true,
        ..problem
    }
}

/// Why no mouse goes over now, in the one direction or the other.
fn stops(all: &Value, device: &Value) -> Option<Problem> {
    let (kvm, id) = (&all["kvm"], &device["id"]);
    // Who got a no can ask again, by turning it off and on.
    let ask = |word: &str, reason: &Value, text_of: &Value| {
        let mut problem = explain(&text(reason), &text(text_of));
        let button = match reason.as_str() {
            Some("portal_refused") => w::ASK_AGAIN,
            Some("portal_asks") => return problem,
            _ => w::TRY_AGAIN,
        };
        problem.press = press(button, Act::Choice, &format!("{word} again"));
        problem
    };
    let is_text = |v: &Value| v.is_string();
    if kvm["state"] == "driven" && kvm["device"] == *id {
        return Some(match kvm["backend"].as_str() {
            Some("libei" | "wlroots") => Problem {
                press: press(w::TURN_OFF, Act::Pause, ""),
                ..say(w::DRIVEN, w::DRIVEN_WAYLAND)
            },
            _ => say(w::DRIVEN, w::DRIVEN_WHY),
        });
    }
    if kvm["noMouse"] == true && kvm["device"] == *id {
        return Some(say(w::NO_MOUSE, w::NO_MOUSE_WHY));
    }
    if is_on(device, "control") {
        // Without a place there is nothing to go to yet, and the daemon says only that.
        let has_place = place(all, &text(id)) != Place::Nowhere;
        // Another computer that is placed is away, and this one has no place.
        let waits = kvm["captureWhy"] == "nobody_here";
        let is_off = is_text(&kvm["captureWhy"]) || has_place && is_text(&kvm["captureReason"]);
        if is_off && !waits {
            let asked = ask("control", &kvm["captureWhy"], &kvm["captureReason"]);
            return Some(lies_here(asked));
        }
        if kvm["locked"] == true {
            return Some(lies_here(say(w::LOCKED, w::LOCKED_WHY)));
        }
    }
    // It opens for the first one that may, and this one may only now.
    let waits = kvm["why"] == "nobody_here";
    let is_off = !waits && (is_text(&kvm["why"]) || is_text(&kvm["reason"]));
    if is_on(device, "be-controlled") && is_off {
        let asked = ask("be-controlled", &kvm["why"], &kvm["reason"]);
        return Some(lies_here(asked));
    }
    None
}

/// Whether the desktop asks now.
pub fn is_asking(problem: &Problem) -> bool {
    w::why("portal_asks").is_some_and(|why| problem.title == why.0)
}

/// Somebody chose another place for it on the other side.
fn differs(all: &Value, device: &Value) -> Option<Problem> {
    let (here, there, press) = other_place(all, device)?;
    let why = w::differ_why(&name(device), there, here?);
    Some(Problem {
        press,
        ..say(w::BOTH_DIFFER, &why)
    })
}

/// It has a place on the other side and none here, and this mouse may go over. Nothing is wrong, so its button does not shine.
fn offer(all: &Value, device: &Value) -> Option<Problem> {
    let (here, there, press) = other_place(all, device)?;
    let misses = here.is_none() && is_on(device, "control");
    misses.then(|| Problem {
        press: Press {
            main: false,
            ..press
        },
        ..say(w::NO_PLACE, &w::says_it_is(&name(device), there))
    })
}

/// The words for its place here, if it has one, and for the other place that it has told, with the button for that one. While
/// a pointer is away, a new place only waits.
fn other_place(all: &Value, device: &Value) -> Option<(Option<&'static str>, &'static str, Press)> {
    let (here, there) = (place(all, &text(&device["id"])), told(all, device));
    let is_away = ["driving", "driven"]
        .iter()
        .any(|state| all["kvm"]["state"] == *state);
    if is_away || here == there || there == Place::Nowhere {
        return None;
    }
    let at = |place| PLACES.iter().position(|p| *p == place).unwrap_or(4);
    let words = |place| w::PLACES[at(place)];
    let button = press(&w::put_it(words(there)), Act::Place, &at(there).to_string());
    let here = (here != Place::Nowhere).then_some(words(here));
    Some((here, words(there), button))
}

/// Somebody chose a side over there that does not fit: here it stands at another one, or somebody else has it already.
/// `me`: the name of this computer.
pub fn clash(all: &Value, id: &str, me: &str) -> Option<String> {
    let device = entry(all, id);
    let (here, there, _) = other_place(all, device)?;
    let taken = &all["kvm"]["neighbours"][edge(told(all, device))?];
    let differs = here.is_some() || taken.is_string();
    differs.then(|| w::walk::sides_say(me, here, &name(device), there))
}

/// Where somebody chose on the other side that it stands, seen from here.
fn told(all: &Value, device: &Value) -> Place {
    let told = &all["kvm"]["told"][text(&device["id"])];
    let is_it = |place: &Place| edge(*place).is_some_and(|edge| told == edge);
    let place = PLACES.into_iter().find(is_it);
    place.unwrap_or(Place::Nowhere)
}

/// It takes a mouse, or gives its own, but cannot be told where it stands.
fn is_older(all: &Value, device: &Value) -> bool {
    let has_mouse = device["theyAllow"].is_array()
        && ["control", "be-controlled"]
            .iter()
            .any(|word| !goes(device, word).is_empty());
    let told = all["kvm"]["told"].as_object();
    let knows = told.is_none_or(|told| told.contains_key(&text(&device["id"])));
    is_here(device) && has_mouse && !knows
}

/// What ended it, or why it did not even begin, or the files stayed here. And whether that lies with this computer.
const ENDS: [(&str, bool); 25] = [
    ("password_field", true),
    ("covered", true),
    ("no_keyboard", true),
    ("too_many", false),
    ("is_folder", false),
    ("cannot_read", false),
    ("peer_refused", false),
    ("drag_keys", false),
    ("drag_cross_key", false),
    ("drag_no_file", false),
    ("drag_no_end", false),
    ("drag_slow", false),
    ("drag_needs_control", false),
    ("drag_off", false),
    ("raised", false),
    ("locked", false),
    ("remote", false),
    ("not_now", false),
    ("raised_here", true),
    ("remote_here", true),
    ("raised_home", true),
    ("locked_home", true),
    ("remote_home", true),
    ("asleep_home", true),
    ("places_home", true),
];

/// Why the pointer, or what it carried, did not stay on this device. Nothing has to be done about it,
/// so it comes last and can be put away.
fn interrupted(all: &Value, device: &Value, now: u64) -> Option<Problem> {
    let (kvm, id) = (&all["kvm"], &device["id"]);
    let (end, a_while) = (&kvm["lastEnd"], 10 * 60);
    let is_new = end["at"].as_u64().is_some_and(|at| at + a_while > now);
    let why = end["why"].as_str()?;
    // It is about this computer, which the other one controlled.
    let word = match why.ends_with("_here") {
        true => "be-controlled",
        false => "control",
    };
    if end["device"] != *id || !is_new || !is_on(device, word) {
        return None;
    }
    let (title, text, ours) = match why {
        "lost" if !is_here(device) => (w::NO_ANSWER, w::NO_ANSWER_WHY, false),
        // All others are about a computer that is there.
        _ if !is_here(device) => return None,
        "lost" => (w::CAME_BACK, w::CAME_BACK_WHY, false),
        // Such as a locked screen, which everybody knows.
        _ => {
            let (_, ours) = ENDS.iter().find(|end| end.0 == why)?;
            let (title, text) = w::why(why)?;
            (title, text, *ours)
        }
    };
    Some(Problem {
        ours,
        press: press(w::OK, Act::None, "lost"),
        title: title.into(),
        text: text.into(),
    })
}

/// Who looks at a screen, or wants to. What only begins or ends here is said by nobody.
pub fn sight(status: &Value) -> Option<Sight> {
    // Who has just looked is said for some seconds more, unless there is something newer.
    one_sight(&status["now"]).or_else(|| one_sight(&status["sign"]))
}

fn one_sight(now: &Value) -> Option<Sight> {
    let shows = now["shows"] == true;
    let stage = match now["stage"].as_str()? {
        "question" if shows => Stage::Asks,
        // From the yes to the very end, so that nobody looks without a word here.
        _ if shows && now["seen"] == true => Stage::On,
        "asked" | "waits" if !shows => Stage::Asks,
        "starts" if !shows => Stage::Begins,
        "on" if !shows => Stage::On,
        _ => return None,
    };
    Some(Sight {
        number: now["number"].as_u64()?,
        device: text(&now["device"]),
        shows,
        stage,
        name: text(&now["name"]),
        since: text(&now["since"]),
        screens: now["screens"].as_u64().unwrap_or(1),
        leave_open: now["leaveOpen"] == true,
    })
}

/// What to say on the page of the other computer about a session that is over. `last`: of the command `screen`.
pub fn ended(last: &Value, devices: &[Device]) -> Option<(String, Problem)> {
    let device = devices.iter().find(|d| last["device"] == d.id)?;
    let is_mac = device.other_system != cfg!(target_os = "macos");
    let (shows, again) = (last["shows"] == true, last["again"].as_u64());
    let why = match last["why"].as_str()? {
        "lost" | "broken" if last["asked"] == true => w::BEFORE_A_YES,
        why => why,
    };
    let (title, line) = w::ended(why, &device.name, shows, is_mac, again)?;
    Some((device.id.clone(), say(&title, &line)))
}

fn is_here(device: &Value) -> bool {
    device["connected"] == true
}

/// Whether something can change without a word to us, so that we have to ask again. macOS has not allowed it yet, or cannot
/// watch the edge right now, for example while another user is at the screen; on Windows Scroll Lock
/// is on. The daemon looks only when it is asked. Elsewhere that would not help: there each try
/// can be a question of the desktop, so only the button does it.
pub fn waits_for_system(all: &Value, system: &str) -> bool {
    let kvm = &all["kvm"];
    let (why, capture) = (&kvm["why"], &kvm["captureWhy"]);
    why == "no_permission"
        || capture == "no_permission"
        || system == "macos" && capture == "not_possible"
        || system == "windows" && kvm["locked"] == true
}

/// A word of the daemon in the words of the window. One that it does not know: what the daemon said.
pub fn explain(why: &str, said: &str) -> Problem {
    let (title, text) = w::why(why).unwrap_or((w::DID_NOT_WORK, said));
    // Some sentences of the daemon are for a terminal, and some come from the system.
    // In quotes stands what only a program needs, or the name of a file.
    let is_plain = !["deskweave ", "os error", "'"]
        .iter()
        .any(|no| said.contains(no));
    let text = match text {
        _ if said.starts_with("GNOME ") => said, // It names the version.
        "" if is_plain => said,
        _ if text == said && !is_plain => "",
        _ => text,
    };
    Problem {
        title: title.into(),
        text: text.into(),
        ..Problem::default()
    }
}

pub fn press(text: &str, act: Act, of: &str) -> Press {
    Press {
        text: text.into(),
        act,
        of: of.into(),
        main: true,
    }
}

/// The files that move now, or next. Ours before those that come in. Not what waits for a device that is away.
pub fn transfer(all: &Value) -> Option<&Value> {
    let first = |(way, state): (&str, &str)| {
        let is_it = |t: &&Value| {
            t["direction"] == way
                && t["state"] == state
                && t["kind"] == "file"
                && t["why"] != "away"
        };
        list(&all["files"]["transfers"]).filter(is_it).last()
    };
    let ways = [
        ("out", "running"),
        ("in", "running"),
        ("out", "waiting"),
        ("in", "waiting"),
    ];
    ways.into_iter().find_map(first)
}

pub fn transfer_of<'a>(all: &'a Value, number: &Value) -> Option<&'a Value> {
    list(&all["files"]["transfers"]).find(|t| t["id"] == *number)
}

/// Files come or go, or wait for it.
pub fn is_moving(all: &Value) -> bool {
    list(&all["files"]["transfers"]).any(moves)
}
/// The same without links and texts.
pub fn files_move(all: &Value) -> bool {
    list(&all["files"]["transfers"]).any(|t| t["kind"] == "file" && moves(t))
}
pub fn moves(transfer: &Value) -> bool {
    transfer["state"] == "running" || transfer["state"] == "waiting"
}

/// Something goes to this device, or waits for it.
pub fn goes_to(all: &Value, id: &str) -> bool {
    let is_it = |t: &Value| t["direction"] == "out" && t["device"] == id && moves(t);
    list(&all["files"]["transfers"]).any(is_it)
}

/// The numbers of what did not arrive. `None`: nothing is known of any yet.
pub fn failed(all: &Value) -> Option<Vec<Value>> {
    let transfers = all["files"]["transfers"].as_array()?;
    let failed = transfers.iter().filter(|t| t["state"] == "failed");
    Some(failed.map(|t| t["id"].clone()).collect())
}

/// `files`: with the folders. `folders`: of many only those that are listed.
#[derive(Clone, PartialEq)]
pub struct Came {
    pub id: Value,
    pub from: String,
    pub path: String,
    pub files: u64,
    pub folders: u64,
    /// Where all of them lie. Empty: in more than one, or nobody knows.
    pub lies_in: PathBuf,
    pub at: Option<std::time::Instant>,
}

impl Came {
    /// What came just before is told with it.
    pub fn and(&mut self, old: &Came) {
        self.files += old.files;
        self.folders += old.folders;
        if self.lies_in != old.lies_in {
            self.lies_in = PathBuf::new();
        }
    }
}

/// The one folder in which all lies that came with a transfer.
fn lies_in(t: &Value) -> Option<PathBuf> {
    // Of very many only the last ones are listed.
    let is_all = list(&t["received"]).count() as u64 == t["filesDone"].as_u64()?;
    let mut folders = list(&t["received"]).map(|file| Path::new(file["path"].as_str()?).parent());
    let first = folders.next().filter(|_| is_all)??;
    folders.all(|it| it == Some(first)).then(|| first.into())
}

/// The files that came and are all here, the newest first.
pub fn came(all: &Value) -> Vec<Came> {
    let came = |t: &&Value| t["direction"] == "in" && t["kind"] == "file" && t["state"] == "done";
    let it = |t: &Value| Came {
        id: t["id"].clone(),
        from: text(&t["device"]),
        path: text(&t["received"][0]["path"]),
        files: t["filesDone"].as_u64().unwrap_or(1),
        folders: list(&t["received"])
            .filter(|file| file["isFolder"] == true)
            .count() as u64,
        lies_in: lies_in(t).unwrap_or_default(),
        at: None,
    };
    let all = list(&all["files"]["transfers"]);
    all.filter(came).map(it).collect()
}

/// The last files that came from a device, the newest first.
fn received(all: &Value, id: &str, when: impl Fn(&Value) -> String) -> Vec<Line> {
    let line = |t: &Value| {
        let path = t["received"][0]["path"].as_str()?;
        let name = Path::new(path).file_name()?.to_str()?;
        let size = w::size(t["bytesDone"].as_u64().unwrap_or(0));
        let files = t["filesDone"].as_u64().unwrap_or(1);
        let is_part = t["why"] == "incomplete";
        let all = t["files"].as_u64().filter(|_| is_part).unwrap_or(files);
        // The only time that the daemon tells in milliseconds.
        let at = (t["at"].as_u64().unwrap_or(0) / 1000).into();
        let is_folder = t["received"][0]["isFolder"].as_bool();
        Some(Line {
            // An older daemon does not say what it is.
            icon: is_folder
                .map_or("", |yes| if yes { "folder" } else { "files" })
                .into(),
            name: w::file(name).into(),
            text: w::came(
                is_folder == Some(true),
                files,
                all.saturating_sub(files),
                &size,
                &when(&at),
            )
            .into(),
            kind: LineKind::Button,
            press: Press {
                main: false,
                ..press(w::SHOW, Act::Reveal, path)
            },
            ..Line::default()
        })
    };
    let from_it = |t: &&Value| t["direction"] == "in" && t["device"] == id;
    let all = list(&all["files"]["transfers"]).filter(from_it);
    all.filter_map(line).take(5).collect()
}

/// The newest message that is meant, as text that is safe to show.
pub fn message(all: &Value, is_meant: impl Fn(&Value) -> bool) -> Option<Message> {
    let m = list(&all["notifications"]["items"]).find(|m| is_meant(m))?;
    let clean = |value| w::clean(&text(value));
    let app = clean(&m["app"]);
    let title = [clean(&m["title"]), app.clone()]
        .into_iter()
        .find(|t| !t.is_empty());
    let lines: Vec<_> = text(&m["text"]).lines().map(w::clean).collect();
    Some(Message {
        device: text(&m["device"]),
        n: m["n"].as_u64().unwrap_or(0),
        version: text(&m["version"]),
        app,
        title: title.unwrap_or(w::A_MESSAGE.into()),
        text: lines.join("\n"),
        buttons: list(&m["buttons"]).map(clean).collect(),
        can_reply: m["canReply"] == true,
        ..Message::default()
    })
}

/// What was copied last, if it came from this device. The text itself comes only when asked for.
fn copied(last: &Value, id: &str, when: impl Fn(&Value) -> String) -> Vec<Line> {
    let name = match last["kind"].as_str() {
        _ if last["device"] != id => return Vec::new(),
        Some("text") => w::TEXT,
        Some("image") => w::PICTURE,
        Some("hidden") => w::HIDDEN,
        Some("other") => w::OTHER_KIND,
        _ => return Vec::new(),
    };
    let mut line = Line {
        name: name.into(),
        text: when(&last["at"]).into(),
        ..Line::default()
    };
    if last["kind"] == "text" {
        line.kind = LineKind::Button;
        line.press = Press {
            main: false,
            ..press(w::SHOW, Act::Copied, "show")
        };
    }
    vec![line]
}

/// This computer has no network. One that is connected in another way knows better.
pub fn is_offline(all: &Value) -> bool {
    let addresses = all["status"]["addresses"].as_array();
    addresses.is_some_and(Vec::is_empty) && !entries(all).any(is_here)
}

/// When it looked at this screen the last time, and how many other looks there were. Empty: it never did.
/// `it`: a paired computer, or a note. `calendar`: `Clock::at`, which gives nothing without a time zone.
fn last_look(it: &Value, now: u64, calendar: fn(i64) -> Option<Clock>) -> String {
    let Some(at) = it["lastLook"].as_i64() else {
        return String::new();
    };
    let until = it["lastLookFor"].as_i64();
    let until = until.and_then(|seconds| calendar(at.checked_add(seconds)?));
    let today = calendar(now as i64);
    let when = match (calendar(at), &today) {
        (Some(then), Some(now)) => w::day_of(&then, until.as_ref(), now),
        _ => w::ago(now.saturating_sub(at.unsigned_abs())),
    };
    // A clock that was never set gives no day. Weave is from 2026.
    let (others, first) = other_looks(&it["looks"], at);
    let first = first.filter(|first| *first >= 1_767_225_600);
    let first = first.and_then(calendar).zip(today);
    when + &w::more_looks(others, first.as_ref().map(|(first, now)| (first, now)))
}

/// How many looks there were beside the last one, and when the first of them began. `looks`: for each day when its first look
/// began, and how many there were. `last`: when the last one began.
fn other_looks(looks: &Value, last: i64) -> (u64, Option<i64>) {
    let day = |at: i64| at.div_euclid(86_400);
    let (mut others, mut first, mut is_out) = (0_u64, None, false);
    for it in list(looks) {
        let (Some(at), Some(mut many)) = (it[0].as_i64(), it[1].as_u64()) else {
            continue;
        };
        if !is_out && day(at) == day(last) {
            (many, is_out) = (many.saturating_sub(1), true);
        }
        if many > 0 {
            others = others.saturating_add(many);
            first = Some(first.map_or(at, |first: i64| first.min(at)));
        }
    }
    (others, first)
}

/// Whether a note says that it ended the pair.
pub fn is_noted(all: &Value, id: &str) -> bool {
    list(&all["devices"]["gone"]).any(|it| it["id"] == id)
}

/// `now`: the seconds since 1970.
#[expect(
    clippy::too_many_lines,
    reason = "a flat list: one answer for each field"
)]
pub fn known(all: &Value, now: u64) -> Known {
    let (status, settings, kvm) = (&all["status"], &all["settings"], &all["kvm"]);
    let when = |at: &Value| {
        at.as_u64()
            .map_or(String::new(), |at| w::ago(now.saturating_sub(at)))
    };
    let is_paused = all["devices"]["paused"] == true;
    let paired = paired(all);
    let no_network = is_offline(all);
    let tones = tones(&paired, ours(all));
    let mut taken = Vec::new();
    for tone in paired.iter().filter_map(|d| tone(d)) {
        if tone != ours(all) && !taken.contains(&tone) {
            taken.push(tone);
        }
    }
    let devices = paired.iter().zip(tones).map(|(device, tone)| {
        let id = text(&device["id"]);
        let ended = &kvm["lastEnd"];
        Device {
            name: name(device),
            tone,
            own_tone: device["ownColour"] == true,
            kind: match device["type"].as_str() {
                Some("phone" | "tablet") => Kind::Phone,
                Some("laptop") => Kind::Laptop,
                _ => Kind::Screen,
            },
            place: place(all, &id),
            here: is_here(device),
            choices: choices(device),
            folders: device["takesFolders"] == true,
            added: when(&device["pairedAt"]),
            last: when(&device["lastSeen"]),
            emergency: ended["why"] == "emergency"
                && ended["device"] == id
                && !is_on(device, "control"),
            problem: match is_here(device) {
                true => problem(all, device, now),
                // The other reason is on top.
                false if no_network => None,
                false => interrupted(all, device, now),
            },
            stops: match is_here(device) {
                true => stops(all, device)
                    .or_else(|| differs(all, device))
                    .or_else(|| interrupted(all, device, now)),
                // The link starts again just when the mouse is turned on, and the desktop asks then.
                false => stops(all, device).filter(is_asking),
            },
            offer: offer(all, device).filter(|_| is_here(device)),
            told: told(all, device),
            older: is_older(all, device),
            always_sees: device["screenAlways"] == true,
            last_look: last_look(device, now, Clock::at),
            ways: ["clipboard", "files"].map(|word| (word, way(device, word))),
            other_system: device["mac"] == !cfg!(target_os = "macos"),
            message: message(all, |m| m["device"] == id),
            // Without the switch the daemon does not say it either.
            copied: if is_paused || !is_on(device, "clipboard") {
                Vec::new()
            } else {
                copied(&all["clipboard"]["last"], &id, when)
            },
            received: received(all, &id, when),
            // Not where they are turned off or locked, or during a pause.
            saves: match device["features"]["files-receive"] == "on" {
                true => text(&all["files"]["folder"]),
                false => String::new(),
            },
            arrived: Vec::new(),
            came: String::new(),
            landed: None,
            id,
        }
    });
    let port = status["tcp_port"].as_u64().filter(|port| *port != 1716);
    let address = text(&status["addresses"][0]);
    Known {
        controls: list(&all["features"]["features"]).any(|f| {
            let is_off = ["not-built", "locked"]
                .map(Value::from)
                .contains(&f["state"]);
            f["id"] == "kvm-send" && !is_off
        }),
        locked: kvm["locked"] == true,
        name: match first_of([&settings["name"], &status["device_name"]]) {
            unknown if unknown.is_empty() => w::THIS_COMPUTER.into(), // no daemon has answered yet
            name => name,
        },
        tone: ours(all),
        taken,
        new_name: settings["newName"].as_str().map(str::to_owned),
        address: match port {
            Some(port) if !address.is_empty() => format!("{address}:{port}"),
            _ => address,
        },
        no_files: !all["files"].is_object(),
        folder: first_of([&settings["folder"], &all["files"]["folder"]]),
        theme: LOOKS
            .iter()
            .position(|l| settings["look"] == *l)
            .map_or(Theme::System, |i| THEMES[i]),
        at_login: settings["startAtLogin"].as_bool(),
        icon: settings["icon"].as_bool(),
        // It comes from the icon, so without that there is nothing to choose.
        arrivals: (settings["arrivals"].as_bool()).filter(|_| settings["icon"] == true),
        // It is about the keys of a computer that controls this one.
        no_panel: settings["iconShown"] == false,
        icon_broke: settings["iconBroken"] == true,
        paused: is_paused,
        waits_at_edge: kvm["captureStays"] == true && !is_paused,
        ready: kvm["ready"].as_array().filter(|_| !is_paused).map(|ids| {
            let names = ids.iter().map(|id| name(entry(all, &text(id))));
            names.collect()
        }),
        gone: list(&all["devices"]["gone"]).next().map(|it| {
            let when = last_look(it, now, Clock::at);
            let of = format!("read {} {}", it["lastLook"], text(&it["id"]));
            Problem {
                text: w::forgot_us_after(&name(it), &when).into(),
                press: press(w::OK, Act::Sight, &of),
                // A long name takes none of it away.
                ours: true,
                ..Problem::default()
            }
        }),
        no_network: no_network && !paired.is_empty(),
        pointer: match kvm["state"].as_str() {
            Some("driving") => text(&kvm["device"]),
            _ => String::new(),
        },
        driven: match kvm["state"].as_str() {
            Some("driven") => text(&kvm["device"]),
            _ => String::new(),
        },
        devices: devices.collect(),
        sight: sight(&all["screen"]),
        sending: transfer(all).map(|t| {
            let [bytes, there, files, done] = ["bytes", "bytesDone", "files", "filesDone"]
                .map(|key| t[key].as_u64().unwrap_or(0));
            let incoming = t["direction"] == "in";
            // Of ours all is known, as soon as a folder is counted.
            let is_counting = !incoming && t["bytes"].is_null();
            // How much comes is not always known: then only how much is there.
            let size = if bytes > 0 { bytes } else { there };
            let part = match &t["bytes"] {
                Value::Null => 0.0,
                // Only empty files, or folders of them.
                _ if bytes == 0 => done as f64 / files.max(1) as f64,
                _ => there as f64 / bytes as f64,
            };
            Sending {
                to: text(&t["device"]),
                number: t["id"].to_string(),
                files: vec![(
                    w::one_of(&text(&t["name"]), done + 1, files),
                    (!is_counting).then_some(size),
                )],
                done: done as usize,
                incoming,
                is_new: false,
                part: part.min(1.0) as f32,
                how: match t["state"] == "waiting" {
                    true => w::IS_WAITING,
                    false if is_counting => w::IS_COUNTING,
                    false if t["saving"] == true => w::IS_SAVING,
                    false => w::IS_MOVING,
                }
                .into(),
            }
        }),
        ..Known::default()
    }
}

/// One test for each situation that the answers of the daemon can cause: from its JSON to what the
/// window shows.
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: u64 = 1_766_100_000;

    #[test]
    fn a_note_is_there_until_it_is_read() {
        let note = |id: &str, name: &str, seconds: Value| json!({ "id": id, "name": name, "lastLook": NOW, "lastLookFor": seconds });
        let notes = [
            note("mac", "MacBook", json!(840)),
            note("b", "nobody", Value::Null),
        ];
        let mut all = json!({ "devices": { "devices": [], "gone": notes } });
        let shown = known(&all, NOW).gone.expect("a note");
        let says = w::forgot_us_after("MacBook", "today from ").replace("from .", "from ");
        assert!(shown.text.starts_with(&says), "{}", shown.text);
        assert_eq!(
            (&*shown.press.text, &*shown.press.of),
            (w::OK, &*format!("read {NOW} mac"))
        );
        assert!(
            shown.ours
                && shown.press.act == Act::Sight
                && is_noted(&all, "b")
                && !is_noted(&all, "c")
        );

        all["devices"]["gone"] = json!([note("b", "nobody", Value::Null)]);
        let shown = known(&all, NOW).gone.expect("the next note").text;
        let says = w::forgot_us_after(&format!("{} nobody", w::COMPUTER), "today at ");
        assert!(shown.starts_with(says.trim_end_matches('.')), "{shown}");
        for none in [Value::Null, json!([])] {
            all["devices"]["gone"] = none;
            assert!(known(&all, NOW).gone.is_none() && !is_noted(&all, "b"));
        }
    }

    #[test]
    fn the_last_look_is_seen_from_now() {
        let device = json!({ "id": "mac", "paired": true, "lastLook": NOW });
        let mut all = json!({ "devices": { "devices": [device] } });
        for (days, said) in [(0, "today at "), (1, "yesterday at "), (2, "on ")] {
            let known = known(&all, NOW + days * 86400);
            let last = &known.devices[0].last_look;
            assert!(last.starts_with(said), "{days}: {last}");
        }
        for (at, said) in [(NOW - 3 * 3600, "3 hours ago"), (NOW - 86400, "1 day ago")] {
            assert_eq!(
                last_look(&json!({ "lastLook": at, "lastLookFor": 60 }), NOW, |_| None),
                said
            );
        }
        all["devices"]["devices"][0]["lastLookFor"] = json!(14 * 60);
        let last = known(&all, NOW).devices[0].last_look.clone();
        assert!(last.starts_with("today from "), "{last}");
        all["devices"]["devices"][0]["lastLook"] = Value::Null;
        assert_eq!(known(&all, NOW).devices[0].last_look, "");
    }

    /// Every look that the service knows counts, whatever the clock says, and the last one is no other one.
    #[test]
    fn the_other_looks_are_counted() {
        const DAY: i64 = 86_400;
        let of = |from: Value, last: i64| other_looks(&from, last);
        let last = 1_766_100_000;
        for (from, said) in [
            (Value::Null, (0, None)),
            (json!([]), (0, None)),
            (json!([[last, 1]]), (0, None)),
            (json!([[last, 0]]), (0, None)),
            (json!([[last - 60, 2]]), (1, Some(last - 60))),
            (json!([[last - DAY, 1], [last, 1]]), (1, Some(last - DAY))),
            (
                json!([[last - DAY, 4], [last - 60, 3]]),
                (6, Some(last - DAY)),
            ),
            // Nothing for 32 days, or for two years.
            (
                json!([[last - 32 * DAY, 1], [last, 1]]),
                (1, Some(last - 32 * DAY)),
            ),
            (
                json!([[last - 730 * DAY, 1], [last, 2]]),
                (2, Some(last - 730 * DAY)),
            ),
            // A clock that was wrong: the earliest one is the first, wherever it stands.
            (
                json!([[last + DAY, 1], [last - DAY, 1], [last, 1]]),
                (2, Some(last - DAY)),
            ),
            (json!([[last + DAY, 1], [last, 1]]), (1, Some(last + DAY))),
            // The day of the last one is not there: all are others.
            (json!([[last - DAY, 2]]), (2, Some(last - DAY))),
            (json!([5, ["x", 1], [last, 1]]), (0, None)),
            (
                json!([[last - DAY, u64::MAX], [last, u64::MAX]]),
                (u64::MAX, Some(last - DAY)),
            ),
        ] {
            assert_eq!(of(from.clone(), last), said, "{from}");
        }
        // The last one was in 2030, and now it is not.
        let ahead = 1_900_000_000;
        let from = json!([[last - DAY, 2], [ahead, 1]]);
        assert_eq!(of(from, ahead), (2, Some(last - DAY)));

        // On the page and in the note.
        let in_2026 = 1_798_200_000;
        let mut it = json!({ "id": "mac", "paired": true, "lastLook": in_2026 });
        it["looks"] = json!([[in_2026 - 3 * DAY, 2], [in_2026, 1]]);
        let says = |it: &Value| {
            let all = json!({ "devices": { "devices": [it], "gone": [it] } });
            let known = known(&all, in_2026 as u64);
            let page = known.devices[0].last_look.clone();
            let note = known.gone.expect("a note").text.to_string();
            assert!(note.ends_with(&format!("{page}.")), "{note}");
            page
        };
        assert!(
            says(&it).contains(", and 2 more times since "),
            "{}",
            says(&it)
        );
        // A clock that was never set counts, and gives no day.
        for first in [0, 1_767_225_599] {
            it["looks"] = json!([[first, 2], [in_2026, 2]]);
            assert!(says(&it).ends_with(", and 3 more times"), "{}", says(&it));
        }
        it["looks"] = json!([[1_767_225_600, 2], [in_2026, 2]]);
        assert!(says(&it).contains(", and 3 more times since "));
        it["looks"] = json!([[in_2026, 1]]);
        assert!(!says(&it).contains("more"));
        // Without a time zone.
        it["looks"] = json!([[in_2026 - DAY, 1], [in_2026, 1]]);
        for (after, when) in [(3 * 3600, "3 hours"), (400 * DAY, "400 days")] {
            let says = last_look(&it, (in_2026 + after) as u64, |_| None);
            assert_eq!(says, format!("{when} ago, and 1 more time"));
        }
    }

    /// The day that is said is that of the calendar here, and not that of the service.
    #[test]
    fn the_day_of_other_looks_is_the_one_here() {
        // Eleven hours west of London. Friday, 25 December 2026, noon there.
        let here = |at: i64| {
            let number = (at - 11 * 3600).div_euclid(86_400);
            let day = (number - 20_812) as i32 + 25;
            Some(Clock {
                year: 2026,
                month: 12,
                day,
                hour: 1,
                minute: 0,
                number,
            })
        };
        let now = 20_812 * 86_400 + 43_200;
        for (first, many, said) in [
            (now - 3 * 86_400, 1, ", and 1 more time on Tuesday"),
            (now - 3 * 86_400, 4, ", and 4 more times since Tuesday"),
            (
                now - 9 * 86_400,
                2,
                ", and 2 more times since 16\u{a0}December",
            ),
        ] {
            let it = json!({ "lastLook": now, "looks": [[first, many], [now, 1]] });
            let says = last_look(&it, now as u64, here);
            assert!(says.ends_with(said), "{says}");
        }
    }

    #[test]
    fn a_device_is_found_at_each_edge() {
        for place in [Place::Left, Place::Right, Place::Above, Place::Below] {
            let at = edge(place).expect("an edge");
            let all = json!({ "kvm": { "neighbours": { at: "mac" } } });
            assert_eq!(super::place(&all, "mac"), place);
            assert_eq!(super::place(&all, "pc"), Place::Nowhere);
        }
    }

    /// Each computer was put on a side of the other one, and both have chosen the same side. Both pages speak of the
    /// computer in their title, and each begins with the one at which somebody sits.
    #[test]
    fn two_sides_that_do_not_fit_are_said_the_right_way_round() {
        let sides = ["left", "right", "above", "below"];
        let of = |word| sides.iter().position(|s| *s == word).unwrap();
        for chosen in sides {
            // Here "it is on the left" means there "you are on the right", and the other way round.
            let opposite = sides[of(chosen) ^ 1];
            let place_of = |word| edge(PLACES[of(word)]).unwrap();
            for (me, it, long) in [
                ("Home PC", "MacBook", false),
                ("MacBook", "Home PC", false),
                (
                    "The computer below the stairs",
                    "The computer in the attic",
                    true,
                ),
            ] {
                let all = json!({
                    "devices": { "devices": [{ "id": "it", "name": it, "type": "desktop" }] },
                    "kvm": { "neighbours": { place_of(chosen): "it" }, "told": { "it": place_of(opposite) } },
                });
                let [me_said, it_said] = match long {
                    true => ["This computer", "The other one"],
                    false => [me, it],
                };
                let says = clash(&all, "it", me)
                    .unwrap()
                    .replace(['\u{2068}', '\u{2069}'], "");
                assert_eq!(
                    says,
                    format!("{me_said} says {chosen}. {it_said} says {opposite}.")
                );
            }
        }
        // It has no side here, but the one it says is taken.
        let mut taken = all();
        taken["kvm"]["told"] = json!({ "away": "right" });
        let says = clash(&taken, "away", "desk").unwrap();
        assert!(
            says.contains("attic") && says.ends_with("says right."),
            "{says}"
        );
    }

    /// A laptop on the right with everything on, a phone, and a computer that is away.
    fn all() -> Value {
        let on = json!({ "clipboard-send": "on", "clipboard-receive": "on", "files-receive": "on",
            "files-send": "on", "kvm-receive": "off", "kvm-send": "on", "notifications-receive": "off" });
        let offers = json!(["clipboard", "files", "control", "be-controlled"]);
        json!({
            "status": { "version": "0.1.0", "ipc": 4, "device_name": "desk", "tcp_port": 1716,
                "addresses": ["192.168.1.14", "10.0.0.2"], "paused": false },
            "settings": { "name": "desk", "look": "dark", "folder": "", "paused": false },
            "features": { "features": [{ "id": "kvm-send", "why": null }], "choices": [] },
            "files": { "receive": true, "folder": "/home/me/Downloads", "why": null, "transfers": [] },
            "clipboard": { "sync": true, "backend": "x11" },
            "kvm": { "state": "home", "device": null, "neighbours": { "right": "mac", "top": "gone" },
                "locked": false, "lastEnd": null },
            "devices": { "paused": false, "devices": [
                { "id": "away", "name": "attic", "type": "desktop", "paired": true, "connected": false,
                  "features": on, "offers": offers, "label": null, "colour": null,
                  "pairedAt": NOW - 200, "lastSeen": NOW - 7200 },
                { "id": "mac", "name": "MacBook", "type": "laptop", "paired": true, "connected": true,
                  "features": on, "offers": offers, "label": null, "colour": null,
                  "pairedAt": NOW - 90_000, "lastSeen": null,
                  "theyAllow": ["clipboard-send", "clipboard-receive", "files-send", "files-receive", "kvm-send"] },
                { "id": "phone", "name": "Pixel", "type": "phone", "paired": true, "connected": true,
                  "features": { "notifications-receive": "on" }, "colour": "coral",
                  "offers": ["clipboard", "files", "notifications"], "label": "My phone",
                  "pairedAt": NOW - 100, "theyAllow": ["notifications-receive"] },
                { "id": "new", "name": "stranger", "type": "desktop", "paired": false,
                  "connected": true, "pair_state": "not_paired" },
            ] },
        })
    }

    /// The laptop.
    fn mac(all: &mut Value) -> &mut Value {
        &mut all["devices"]["devices"][1]
    }

    fn side(all: &Value, id: &str) -> Part {
        view(&known(all, NOW), &Open::Device(id.into())).right
    }

    /// The lines on the map: of this computer, then of the laptop.
    fn map(all: &Value) -> Vec<String> {
        let map = view(&known(all, NOW), &Open::Map).devices;
        map.iter().map(|d| d.line.to_string()).collect()
    }

    /// What stands in the frame for problems, and its button.
    fn wrong(all: &Value) -> (String, String) {
        let problem = side(all, "mac").said.problem;
        (problem.title.into(), problem.press.text.into())
    }

    #[test]
    fn a_name_that_is_our_own_word_says_what_it_is() {
        for (called, shown) in [
            ("nobody", "Computer nobody"),
            ("\u{200E}This Computer ", "Computer \u{200E}This Computer "),
            ("weave", "Computer weave"),
            ("no\u{34F}body", "Computer no\u{34F}body"),
            ("nobody\u{200C}", "Computer nobody\u{200C}"),
            (
                "This\u{A0}\u{2060}computer",
                "Computer This\u{A0}\u{2060}computer",
            ),
            ("Weaver", "Weaver"),
            ("", ""),
        ] {
            assert_eq!(name(&json!({ "name": called })), shown);
        }
        assert_eq!(
            name(&json!({ "name": "Nobody", "type": "phone" })),
            "Phone Nobody"
        );
        assert_eq!(
            name(&json!({ "name": "nobody", "label": "Studio" })),
            "Studio"
        );
    }

    #[test]
    fn a_computer_is_known_by_its_address() {
        let device = |on| json!({ "id": "a", "address": "10.0.0.7:41000", "connected": on });
        let all = |on| json!({ "devices": { "devices": [device(on)] } });
        assert_eq!(at(&all(true), "10.0.0.7:1716"), Some("a".into()));
        assert_eq!(at(&all(true), "10.0.0.70:1716"), None);
        assert_eq!(at(&all(false), "10.0.0.7:1716"), None);
    }

    #[test]
    fn everyday() {
        let known = known(&all(), NOW);
        assert_eq!(
            (known.name.as_str(), known.address.as_str()),
            ("desk", "192.168.1.14")
        );
        assert_eq!(known.folder, "/home/me/Downloads");
        assert!(known.theme == Theme::Dark && !known.paused && known.pointer.is_empty());
        let ids: Vec<_> = known.devices.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(
            ids,
            ["mac", "away", "phone"],
            "in the order of pairing, without strangers"
        );

        let mac = &known.devices[0];
        assert!(mac.here && mac.kind == Kind::Laptop && mac.place == Place::Right);
        assert_eq!(mac.added, "1 day ago");
        let expected = [
            ("control", Switch::On),
            ("clipboard", Switch::On),
            ("files", Switch::On),
            ("be-controlled", Switch::Off),
        ];
        assert_eq!(mac.choices, expected);
        assert_eq!(side(&all(), "mac").said.text, w::go_past("right"));
        assert_eq!(wrong(&all()).0, "");
    }

    #[test]
    fn a_phone_and_a_label() {
        let known = known(&all(), NOW);
        let phone = known.device("phone").expect("it is there");
        assert_eq!(phone.name, "My phone");
        assert!(phone.kind == Kind::Phone && phone.place == Place::Nowhere);
        assert_eq!(phone.choices[0], ("notifications", Switch::On));
    }

    #[test]
    fn colours_are_chosen_or_the_first_free_ones() {
        let known = known(&all(), NOW);
        let tones: Vec<_> = known.devices.iter().map(|d| d.tone).collect();
        assert_eq!(tones, [Tone::Leaf, Tone::Sand, Tone::Coral]);
        assert_eq!(other(&all(), "new").tone, Tone::Sky);
        assert_eq!(other(&all(), "mac").tone, Tone::Leaf);
    }

    #[test]
    fn who_tells_a_colour_is_shown_in_it_and_the_others_keep_out_of_the_way() {
        let mut all = all();
        all["settings"]["colour"] = json!("leaf");
        let device = |all: &mut Value, id: &str, colour: &str| {
            let devices = all["devices"]["devices"].as_array_mut().unwrap();
            let it = devices.iter_mut().find(|d| d["id"] == id).unwrap();
            (it["colour"], it["ownColour"]) = (json!(colour), json!(true));
        };
        device(&mut all, "mac", "slate");
        let known = super::known(&all, NOW);
        let of = |id: &str| known.device(id).unwrap();
        assert_eq!((of("mac").tone, of("mac").own_tone), (Tone::Slate, true));
        // The phone keeps what was picked for it, and the last one gets what is free: not ours.
        assert_eq!(
            (of("phone").tone, of("phone").own_tone),
            (Tone::Coral, false)
        );
        assert_eq!(of("away").tone, Tone::Sand);
        assert_eq!(known.tone, Tone::Leaf);
        assert_eq!(known.taken, [Tone::Slate, Tone::Coral]);
        // What is free may be picked here: then the phone or the older Weave gets another one.
        assert!(!known.taken.contains(&Tone::Sand));

        // Two with ours, until one of them gives way: it is not crossed out under our finger.
        device(&mut all, "mac", "leaf");
        assert_eq!(super::known(&all, NOW).taken, [Tone::Coral]);
    }

    #[test]
    fn not_here() {
        let mut all = all();
        let away = side(&all, "away");
        assert_eq!(away.said.text, w::not_here("2 hours ago", false, false));
        assert!(away.lines.is_empty());
        assert!(
            away.said.text.contains("when Weave runs"),
            "it may not run there"
        );
        all["devices"]["devices"][0]["type"] = json!("phone");
        let text = side(&all, "away").said.text;
        assert!(
            !text.contains("when Weave runs"),
            "it does not run on a phone"
        );
    }

    #[test]
    fn nobody_here() {
        let mut all = all();
        for device in all["devices"]["devices"].as_array_mut().expect("a list") {
            device["connected"] = json!(false);
        }
        assert!(known(&all, NOW).devices.iter().all(|d| !d.here));
        assert!(!known(&all, NOW).no_network);
    }

    #[test]
    fn this_computer_is_in_no_network() {
        let mut all = all();
        all["kvm"]["lastEnd"] = json!({ "why": "lost", "device": "mac", "at": NOW });
        all["status"]["addresses"] = json!([]);
        assert!(!known(&all, NOW).no_network, "somebody is connected");
        for device in all["devices"]["devices"].as_array_mut().expect("a list") {
            device["connected"] = json!(false);
        }
        let known = known(&all, NOW);
        let view = view(&known, &Open::Device("mac".into()));
        assert_eq!(view.bar.text, w::NO_NETWORK);
        // The reason stands on top, and only there.
        assert_eq!(view.right.said.problem.title, "");
        assert_eq!(view.right.said.text, w::not_here("", true, false));
        assert_ne!(view.right.said.text, w::not_here("", false, false));
        assert!(view.devices[1..].iter().all(|d| d.gone));

        all["devices"]["devices"] = json!([]);
        assert!(
            !self::known(&all, NOW).no_network,
            "there is nobody to miss"
        );
    }

    #[test]
    fn nothing_on() {
        let mut all = all();
        mac(&mut all)["features"] = json!({ "clipboard-send": "off", "kvm-send": "off" });
        assert_eq!(side(&all, "mac").said.text, w::NOTHING_ON);
        assert_eq!(map(&all)[1], w::ALL_IS_OFF);
        // The images are still chosen, and wait for the text.
        for images in ["clipboard-images-send", "clipboard-images-receive"] {
            mac(&mut all)["features"][images] = json!("needs");
        }
        assert_eq!(map(&all)[1], w::ALL_IS_OFF);
        assert!(!is_on(mac(&mut all), "clipboard"));
        mac(&mut all)["features"]["clipboard-receive"] = json!("on");
        assert!(is_on(mac(&mut all), "clipboard"), "one way is enough");
    }

    /// What both allow counts, and each half for itself.
    #[test]
    fn one_way_only() {
        for (ours, theirs, state, line) in [
            ("send receive", Some("send receive"), Switch::On, None),
            (
                "send",
                Some("send receive"),
                Switch::On,
                Some("Only to MacBook"),
            ),
            (
                "send receive",
                Some("receive"),
                Switch::On,
                Some("Only to desk"),
            ),
            ("receive", None, Switch::On, Some("Only to desk")),
            ("send", Some("receive"), Switch::Half, None),
            ("send receive", Some(""), Switch::Half, None),
        ] {
            let mut all = all();
            for word in ["clipboard", "files"] {
                for way in ["send", "receive"] {
                    let is_on = ours.split(' ').any(|it| it == way);
                    let state = if is_on { "on" } else { "off" };
                    mac(&mut all)["features"][format!("{word}-{way}")] = json!(state);
                }
            }
            let ids = theirs.map(|theirs| {
                let ways = theirs.split(' ').filter(|way| !way.is_empty());
                let ids = ways.flat_map(|way| ["clipboard", "files"].map(|w| format!("{w}-{way}")));
                ids.collect::<Vec<_>>()
            });
            mac(&mut all)["theyAllow"] = json!(ids);
            let device = known(&all, NOW).devices.swap_remove(0);
            for (at, word) in [(1, "clipboard"), (2, "files")] {
                assert_eq!(device.choices[at], (word, state), "{ours} {theirs:?}");
                let text = side(&all, "mac").lines[at].text.to_string();
                let text = text.replace(['\u{2068}', '\u{2069}'], "");
                match line {
                    Some(line) => assert_eq!(text, line, "{ours} {theirs:?}"),
                    None => assert!(!text.starts_with("Only to"), "{text}"),
                }
            }
            // Nothing offers to send what does not go.
            let gets = state == Switch::On && line != Some("Only to desk");
            assert_eq!(device.gets(), gets, "{ours} {theirs:?}");
        }
    }

    #[test]
    fn a_switch_goes_on_as_it_was() {
        let half = |way: &str| {
            [
                format!("clipboard-{way}"),
                format!("clipboard-images-{way}"),
            ]
        };
        let (send, receive) = (half("send").to_vec(), half("receive").to_vec());
        let both = [send.clone(), receive.clone()].concat();
        let off = json!({ "features": {} });
        let on = |they: Value| to_allow(&off, &they, "clipboard", false);
        assert_eq!(on(json!(["clipboard-send", "files-receive"])), send);
        assert_eq!(on(json!(["clipboard-receive"])), receive);
        assert_eq!(on(json!(both)), both);
        assert_eq!(on(json!(["kvm-send"])), ["clipboard"], "nothing of it");
        assert_eq!(on(Value::Null), ["clipboard"], "not known");
        let files = to_allow(&off, &json!(["files-receive"]), "files", false);
        assert_eq!(files, ["files-receive"]);
        let control = to_allow(&off, &json!(["kvm-receive"]), "control", false);
        assert_eq!(control, ["control"]);

        // Exactly what was on, whatever the other one allows.
        let again = |features: Value| {
            to_allow(
                &json!({ "features": features }),
                &json!(both),
                "clipboard",
                true,
            )
        };
        let mut features = json!({ "clipboard-send": "on", "clipboard-receive": "off",
            "clipboard-images-send": "off", "clipboard-images-receive": "needs" });
        assert_eq!(again(features.clone()), ["clipboard-send"]);
        features["clipboard-images-send"] = json!("on");
        assert_eq!(again(features), send);
        let old = json!({ "clipboard": "on", "clipboard-images": "on" });
        assert_eq!(again(old), ["clipboard"], "a service of before");

        // One that an administrator has locked does not keep the other one off.
        let locked = json!({ "features": { "clipboard-receive": "locked", "clipboard-images-send": "locked",
            "clipboard-images-receive": "locked" } });
        assert_eq!(
            to_allow(&locked, &json!(both), "clipboard", false),
            ["clipboard-send"]
        );
        let refused = to_allow(&locked, &json!(["clipboard-receive"]), "clipboard", false);
        assert_eq!(refused, receive, "it says why, and gives nothing else");
    }

    #[test]
    fn allowed_on_one_side_only() {
        let mut all = all();
        mac(&mut all)["theyAllow"] = json!(["files-send"]);
        let mac = known(&all, NOW).devices.swap_remove(0);
        assert_eq!(mac.choices[0], ("control", Switch::Half));
        assert_eq!(mac.choices[1], ("clipboard", Switch::Half));
        assert_eq!(mac.choices[2], ("files", Switch::On));
        assert_eq!(mac.choices[3], ("be-controlled", Switch::Off));

        // Dragged files need `files` over there, and no word of their own.
        self::mac(&mut all)["offers"] = json!(["files", "drag"]);
        self::mac(&mut all)["features"]["files-drag"] = json!("on");
        self::mac(&mut all)["theyAllow"] = json!(["files-receive"]);
        let half = known(&all, NOW).devices.swap_remove(0).choices;
        assert_eq!(half[1], ("drag", Switch::Half));
        self::mac(&mut all)["theyAllow"] = json!(["files-send", "files-drag"]);
        let whole = known(&all, NOW).devices.swap_remove(0).choices;
        assert_eq!(whole[1], ("drag", Switch::On));
        let line = |all: &Value| side(all, "mac").lines[1].text.to_string();
        assert_eq!(
            line(&all),
            w::choice("drag", true, false, None).expect("known").1
        );
        self::mac(&mut all)["offers"] = json!(["files", "drag", "control"]);
        self::mac(&mut all)["features"]["kvm-send"] = json!("off");
        let lines = side(&all, "mac").lines;
        assert!(
            lines[2].text.contains("Mouse and keyboard"),
            "{}",
            lines[2].text
        );
    }

    #[test]
    fn no_place_yet() {
        let mut all = all();
        all["kvm"]["neighbours"] = json!({});
        assert_eq!(side(&all, "mac").said.text, w::DRAG_IT);
        assert_eq!(view(&known(&all, NOW), &Open::Map).shelf.len(), 3);
    }

    #[test]
    fn the_pointer_is_over_there() {
        let mut all = all();
        (all["kvm"]["state"], all["kvm"]["device"]) = (json!("driving"), json!("mac"));
        assert_eq!(known(&all, NOW).pointer, "mac");
        assert_eq!(side(&all, "mac").said.text, w::you_control("left"));
    }

    #[test]
    fn the_pointer_may_be_invisible_over_there() {
        let mut all = all();
        (all["kvm"]["state"], all["kvm"]["device"]) = (json!("driving"), json!("mac"));
        all["kvm"]["noMouse"] = json!(true);
        assert_eq!(wrong(&all).0, w::NO_MOUSE);
        all["kvm"]["device"] = json!("another");
        assert_eq!(wrong(&all).0, "", "it is not about this one");
        all["kvm"]["device"] = json!("mac");
        all["kvm"]["noMouse"] = json!(false);
        assert_eq!(wrong(&all).0, "");
    }

    #[test]
    fn this_computer_could_not_be_controlled() {
        let mut all = all();
        for (why, on, title) in [
            ("raised_here", "off", ""),
            (
                "raised_here",
                "on",
                "An administrator's program was in front",
            ),
            ("remote_here", "on", "This computer was used from far away"),
            ("locked_here", "on", ""),
            // These are about control by this one, which is on.
            (
                "raised_home",
                "off",
                "An administrator's program was in front here",
            ),
            (
                "locked_home",
                "off",
                "This computer was locked, or asked for permission",
            ),
            ("remote_home", "off", "This computer was used from far away"),
            ("asleep_home", "off", "This computer went to sleep"),
            ("places_home", "off", "This mouse could not stay over there"),
        ] {
            mac(&mut all)["features"]["kvm-receive"] = json!(on);
            all["kvm"]["lastEnd"] = json!({ "why": why, "device": "mac", "at": NOW });
            assert_eq!(wrong(&all).0, title, "{why} {on}");
        }
    }

    #[test]
    fn driven_by_the_other_one() {
        let mut all = all();
        (all["kvm"]["state"], all["kvm"]["device"]) = (json!("driven"), json!("mac"));
        assert_eq!(known(&all, NOW).pointer, "");
        assert_eq!(wrong(&all).0, w::DRIVEN);
        assert!(known(&all, NOW).devices[1].problem.is_none());
        assert_eq!(map(&all)[0], w::used_by("MacBook"));
        for (backend, text, button) in [
            ("x11", w::DRIVEN_WHY, ""),
            ("windows", w::DRIVEN_WHY, ""),
            ("libei", w::DRIVEN_WAYLAND, w::TURN_OFF),
            ("wlroots", w::DRIVEN_WAYLAND, w::TURN_OFF),
        ] {
            all["kvm"]["backend"] = json!(backend);
            let problem = side(&all, "mac").said.problem;
            assert_eq!((&*problem.text, &*problem.press.text), (text, button));
        }
        all["kvm"]["state"] = json!("driving");
        assert_eq!(known(&all, NOW).driven, "");
    }

    #[test]
    fn kept_by_scroll_lock() {
        let mut all = all();
        assert_eq!(map(&all)[0], "This computer");
        all["kvm"]["locked"] = json!(true);
        assert_eq!(wrong(&all).0, w::LOCKED);
        assert_eq!(map(&all)[..2], ["Scroll Lock is on", ""]);
    }

    #[test]
    fn after_the_emergency_keys() {
        let mut all = all();
        all["kvm"]["lastEnd"] = json!({ "why": "emergency", "device": "mac", "at": NOW });
        assert_eq!(wrong(&all).0, "", "it was turned on again since");
        mac(&mut all)["features"]["kvm-send"] = json!("off");
        assert_eq!(wrong(&all), (w::EMERGENCY.into(), w::TURN_ON.into()));
    }

    #[test]
    fn lost_while_the_pointer_was_there() {
        let mut all = all();
        all["kvm"]["lastEnd"] = json!({ "why": "lost", "device": "mac", "at": NOW });
        assert_eq!(wrong(&all).0, w::CAME_BACK);
        all["kvm"]["captureWhy"] = json!("not_possible");
        assert_ne!(wrong(&all).0, w::CAME_BACK, "this is more important");
        mac(&mut all)["connected"] = json!(false);
        assert_eq!(wrong(&all), (w::NO_ANSWER.into(), w::OK.into()));
        assert_eq!(
            side(&all, "away").said.problem.title,
            "",
            "it is about the other"
        );
        mac(&mut all)["features"]["kvm-send"] = json!("off");
        assert_eq!(wrong(&all).0, "", "the pointer cannot go there any more");
        mac(&mut all)["features"]["kvm-send"] = json!("on");
        assert_eq!(wrong(&all).0, w::NO_ANSWER);
        all["kvm"]["lastEnd"]["why"] = json!("too_many");
        assert_eq!(wrong(&all).0, "", "nobody can do that now");
        mac(&mut all)["connected"] = json!(true);
        all["kvm"]["captureWhy"] = Value::Null;
        all["kvm"]["lastEnd"]["why"] = json!("a new word");
        assert_eq!(wrong(&all).0, "");
    }

    #[test]
    fn paused() {
        let mut all = all();
        all["devices"]["paused"] = json!(true);
        for state in mac(&mut all)["features"]
            .as_object_mut()
            .expect("states")
            .values_mut()
        {
            *state = json!("paused");
        }
        let known = known(&all, NOW);
        assert!(known.paused);
        assert_eq!(
            known.devices[0].choices[0].1,
            Switch::On,
            "the choices stay"
        );
        assert_eq!(view(&known, &Open::Map).bar.text, w::IS_OFF);
    }

    #[test]
    fn two_with_one_name() {
        let mut all = all();
        all["devices"]["devices"][0]["name"] = json!("MacBook");
        let known = known(&all, NOW);
        assert_eq!(known.devices[0].name, known.devices[1].name);
        assert_ne!(known.devices[0].tone, known.devices[1].tone);
        assert!(known.devices[0].here && !known.devices[1].here);
    }

    #[test]
    fn what_the_desktop_says() {
        for (why, button) in [
            ("portal_asks", ""),
            ("portal_refused", w::ASK_AGAIN),
            ("no_permission", w::TRY_AGAIN),
            ("not_possible", w::TRY_AGAIN),
            ("after_lock", w::TRY_AGAIN),
            ("stopped_here", w::TRY_AGAIN),
            ("control_stopped", w::TRY_AGAIN),
            ("something_new", w::TRY_AGAIN),
        ] {
            let title = w::why(why).map_or(w::DID_NOT_WORK, |why| why.0);
            let mut capture = all();
            capture["kvm"]["captureWhy"] = json!(why);
            capture["kvm"]["captureReason"] = json!("a sentence for the terminal");
            assert_eq!(wrong(&capture), (title.into(), button.into()));
            let mut emulate = all();
            emulate["kvm"]["why"] = json!(why);
            assert_eq!(wrong(&emulate).0, "", "it may not control this computer");
            mac(&mut emulate)["features"]["kvm-receive"] = json!("on");
            assert_eq!(wrong(&emulate), (title.into(), button.into()));
        }
        let old = "GNOME 47 cannot do this. 46, 48 and newer ones can.";
        assert_eq!(explain("not_possible", old).text, old);
        assert_ne!(
            explain("not_possible", "no such device").text,
            "no such device"
        );
    }

    #[test]
    fn what_was_copied_last() {
        let mut all = all();
        let mut line = |last: Value| {
            all["clipboard"]["last"] = last;
            let mut lines = known(&all, NOW).device("mac")?.copied.clone();
            assert!(lines.len() < 2);
            lines.pop()
        };
        let text = line(json!({ "kind": "text", "device": "mac", "at": NOW - 120 }));
        let text = text.expect("a line");
        assert_eq!((&*text.name, &*text.text), (w::TEXT, "2 minutes ago"));
        assert_eq!(text.press.act, Act::Copied);
        let image = json!({ "kind": "image", "device": "mac", "width": 1280, "height": 720 });
        let image = line(image).expect("a line");
        assert_eq!((&*image.name, image.press.act), (w::PICTURE, Act::None));
        let secret = line(json!({ "kind": "hidden", "device": "mac" })).expect("a line");
        assert_eq!(secret.press.act, Act::None);
        assert!(line(json!({ "kind": "text", "device": "phone" })).is_none());
        assert!(line(json!({ "kind": "text", "device": null })).is_none());
        assert!(line(json!({ "kind": "none", "device": null })).is_none());
    }

    #[test]
    fn the_ending_of_a_file_stays() {
        assert_eq!(w::file("Invoice March 2026.pdf"), "Invoice March 2026.pdf");
        let hidden = format!("photo.jpg{}.exe", " ".repeat(60));
        assert_eq!(w::file(&hidden), "photo.jpg…        .exe");
        assert!(w::file(&("W".repeat(200) + ".exe")).ends_with("W.exe"));
        assert_eq!(w::file("photo\u{202e}gpj.exe"), "photogpj.exe");
        assert_eq!(w::file(" "), "A file without a name");
    }

    #[test]
    fn what_came_in() {
        let mut all = all();
        let file = |path: &str| json!({ "path": path, "bytes": 1 });
        all["files"]["transfers"] = json!([
            { "id": 4, "direction": "in", "device": "mac", "kind": "file", "state": "running",
              "name": "c.jpg", "files": 3, "filesDone": 1, "bytes": 4000, "bytesDone": 1000,
              "received": [], "at": NOW },
            { "id": 3, "direction": "in", "device": "mac", "kind": "file", "state": "done",
              "files": 2, "filesDone": 2, "bytesDone": 5000, "at": (NOW - 120) * 1000,
              "received": [file("/d/a b.txt"), file("/d/b.txt")] },
            { "id": 2, "direction": "in", "device": "phone", "kind": "link", "url": "https://x" },
            { "id": 1, "direction": "out", "device": "mac", "kind": "file", "state": "done" },
        ]);
        let known = known(&all, NOW);
        let mac = known.device("mac").expect("it is there");
        assert_eq!(mac.received.len(), 1);
        let line = &mac.received[0];
        assert_eq!((&*line.name, &*line.press.of), ("a b.txt", "/d/a b.txt"));
        assert_eq!(line.text, w::came(false, 2, 0, "5 KB", "2 minutes ago"));
        assert_eq!(line.icon, "", "an older daemon does not say what it is");
        assert!(known.device("phone").expect("there").received.is_empty());
        let coming = known.sending.expect("something moves");
        assert!(coming.incoming && coming.files[0].0 == "2 of 3: c.jpg");
    }

    /// Also while it is not here. Not if it may send none: the state counts the administrator and a pause, too.
    #[test]
    fn where_files_from_a_device_are_saved() {
        let mut all = all();
        let saves = |all: &Value| known(all, NOW).devices[0].saves.clone();
        for (state, folder) in [
            ("on", "/home/me/Downloads"),
            ("off", ""),
            ("locked", ""),
            ("paused", ""),
            ("not-built", ""),
        ] {
            mac(&mut all)["features"]["files-receive"] = json!(state);
            assert_eq!(saves(&all), folder, "{state}");
        }
        mac(&mut all)["features"]["files-receive"] = json!("on");
        // The chosen one is gone, so they go to another one: the daemon says to which.
        all["settings"]["folder"] = json!("/media/stick");
        assert_eq!(saves(&all), "/home/me/Downloads");
        mac(&mut all)["connected"] = json!(false);
        assert_eq!(saves(&all), "/home/me/Downloads");
        all["files"]["folder"] = Value::Null;
        assert_eq!(saves(&all), "");
    }

    /// The daemon says it. A name with a dot can be a folder, and one without an ending a file.
    #[test]
    fn a_folder_is_seen_as_one() {
        let mut all = all();
        let mut came = |path: &str, is_folder: bool, files: u64| {
            all["files"]["transfers"] = json!([
                { "id": 1, "direction": "in", "device": "mac", "kind": "file", "state": "done",
                  "files": files, "filesDone": files, "bytesDone": 5000, "at": NOW * 1000,
                  "received": [{ "path": path, "isFolder": is_folder }, { "path": "/d/b" }] },
            ]);
            let line = known(&all, NOW).devices[0].received.remove(0);
            (
                line.icon.to_string(),
                line.name.to_string(),
                line.text.to_string(),
            )
        };
        let line = |icon: &str, name: &str, text: &str| (icon.into(), name.into(), text.into());
        let now = w::ago(0);
        let folder = line("folder", "site.old", &format!("Folder, 5 KB, {now}"));
        assert_eq!(came("/d/site.old", true, 1), folder);
        let file = line("files", "LICENSE", &format!("5 KB, {now}"));
        assert_eq!(came("/d/LICENSE", false, 1), file);
        let folder = line("folder", "a", &format!("Folder and 2 more, 5 KB, {now}"));
        assert_eq!(came("/d/a", true, 3), folder);
        let file = line("files", "a", &format!("and 2 more, 5 KB, {now}"));
        assert_eq!(came("/d/a", false, 3), file);
    }

    /// Everything that can be wrong, and on whose side. What is new has to come in here: nothing else is shown.
    #[test]
    fn every_problem_stands_below_the_computer_that_has_it() {
        let end = |why: &str| json!({ "lastEnd": { "why": why, "device": "mac", "at": NOW } });
        let driven = json!({ "state": "driven", "device": "mac" });
        let no_mouse = json!({ "state": "driving", "device": "mac", "noMouse": true });
        let mut kinds = vec![
            ("kvm", driven, false),
            ("kvm", no_mouse, false),
            ("kvm", json!({ "locked": true }), true),
            ("kvm", json!({ "captureReason": "a sentence" }), true),
            ("kvm", json!({ "reason": "a sentence" }), true),
            ("kvm", end("lost"), false),
        ];
        let titled = "portal_asks portal_refused no_permission not_possible after_lock portal_gone stopped_here \
            control_stopped desktop_ended";
        for why in titled.split_whitespace().chain(["a new word"]) {
            kinds.push(("kvm", json!({ "captureWhy": why }), true));
            kinds.push(("kvm", json!({ "why": why }), true));
        }
        for why in ["not_possible", "disk_full", "image_failed"] {
            let (its, id) = (why != "image_failed", "mac");
            let copies = json!({ "why": why, "notesOf": [id] });
            kinds.push(("clipboard", copies, its));
        }
        for why in ["folder_missing", "cannot_write", "disk_full"] {
            kinds.push(("files", json!({ "why": why }), true));
        }
        for (why, ours) in ENDS {
            let (title, _) = w::why(why).expect(why);
            assert!(w::short(title).chars().count() <= 20, "{why}");
            let is_here = ["_here", "_home"].iter().any(|end| why.ends_with(end));
            assert_eq!(
                ours,
                is_here || ["password_field", "covered", "no_keyboard"].contains(&why),
                "{why}"
            );
            kinds.push(("kvm", end(why), ours));
        }
        for (part, says, ours) in kinds {
            let mut all = all();
            mac(&mut all)["features"]["kvm-receive"] = json!("on");
            for (field, value) in says.as_object().expect("an object") {
                all[part][field] = value.clone();
            }
            let known = known(&all, NOW);
            let problem = known.devices[0].problem.as_ref();
            let problem = problem.unwrap_or_else(|| panic!("nothing is said: {says}"));
            assert_eq!(problem.ours, ours, "{says}");
            let lines = map(&all);
            let below = if ours { 0 } else { 1 };
            if known.driven.is_empty() {
                assert_eq!(lines[below], w::short(&problem.title), "{says}");
                assert_ne!(lines[1 - below], w::short(&problem.title), "{says}");
            }
        }
        // An administrator turned everything off.
        let mut all = all();
        all["features"]["features"][0]["why"] = json!("policy_locked");
        mac(&mut all)["offers"] = json!([]);
        assert!(
            known(&all, NOW).devices[0]
                .problem
                .as_ref()
                .is_some_and(|p| p.ours)
        );
    }

    #[test]
    fn no_place_is_not_a_problem() {
        let mut all = all();
        all["kvm"]["captureReason"] = json!("no neighbour is placed");
        all["kvm"]["neighbours"] = json!({});
        assert_eq!(wrong(&all).0, "");
        all["kvm"]["captureWhy"] = json!("no_permission");
        assert_ne!(wrong(&all).0, "");
    }

    #[test]
    fn what_is_closed_until_somebody_comes_is_not_a_problem() {
        let mut all = all();
        for (word, reason) in [("captureWhy", "captureReason"), ("why", "reason")] {
            mac(&mut all)["features"]["kvm-receive"] = json!("on");
            all["kvm"][word] = json!("nobody_here");
            all["kvm"][reason] = json!("closed");
            assert_eq!(wrong(&all).0, "");
        }
    }

    /// Whether this computer asks for somebody, and all titles of problems: on the map, on the page of the laptop
    /// and in the settings.
    fn told(all: &Value) -> (bool, Vec<String>) {
        let known = known(all, NOW);
        let map = view(&known, &Open::Map);
        let pages = [Open::Device("mac".into()), Open::Settings];
        let sides = pages
            .iter()
            .map(|open| view(&known, open).right.said.problem);
        let titles = sides.map(|p| p.title.to_string());
        let lines = map.devices.iter().take(2).map(|d| d.line.to_string());
        let said = lines.chain(titles).filter(|t| !t.is_empty());
        (map.devices[0].needs_you, said.collect())
    }

    #[test]
    fn the_app_asks_for_a_permission_only_when_the_desktop_does() {
        let mut all = all();
        for id in ["kvm-send", "kvm-receive"] {
            mac(&mut all)["features"][id] = json!("on");
        }
        let well = told(&all);
        assert!(!well.0 && !well.1.contains(&w::DID_NOT_WORK.into()));
        let (waits, asks) = (json!("nobody_here"), json!("portal_asks"));
        for (why, capture, is_asked) in [
            (&waits, &waits, false),
            (&waits, &Value::Null, false),
            (&Value::Null, &waits, false),
            // One of them opens now, the other one has nobody.
            (&asks, &waits, true),
            (&waits, &asks, true),
            (&asks, &asks, true),
        ] {
            for (word, reason, of) in [
                ("why", "reason", why),
                ("captureWhy", "captureReason", capture),
            ] {
                all["kvm"][word] = of.clone();
                all["kvm"][reason] = of.as_str().map_or(Value::Null, |_| json!("closed"));
            }
            let said = told(&all);
            if !is_asked {
                assert_eq!(said, well, "{why} {capture}");
                continue;
            }
            assert!(said.0, "{why} {capture}");
            let title = w::why("portal_asks").expect("known").0;
            assert_eq!(said.1[0], w::short(title));
            let sides = said.1.iter().filter(|t| *t == title);
            assert_eq!(sides.count(), 2, "{:?}", said.1);
        }
    }

    /// Its link starts again when the mouse is turned on. All else that keeps the mouse here counts only when it is back.
    #[test]
    fn of_one_that_is_away_only_the_question_of_the_desktop_is_said() {
        let mut all = all();
        mac(&mut all)["features"]["kvm-send"] = json!("on");
        for (is_here, why, is_said) in [
            (true, "portal_asks", true),
            (true, "portal_refused", true),
            (false, "portal_asks", true),
            (false, "portal_refused", false),
        ] {
            mac(&mut all)["connected"] = json!(is_here);
            all["kvm"]["captureWhy"] = json!(why);
            let known = known(&all, NOW);
            let stops = &known.device("mac").expect("it").stops;
            assert_eq!(stops.is_some(), is_said, "{is_here} {why}");
        }
    }

    #[test]
    fn who_is_in_control_is_not_only_ready() {
        let mut all = all();
        let id = "mac";
        all["kvm"]["ready"] = json!([id]);
        let about = |all: &Value| {
            let said = view(&known(all, NOW), &Open::Settings).right.said;
            (said.text.to_string(), said.problem.title.to_string())
        };
        assert_eq!(
            about(&all),
            (w::why_ready(&["MacBook".into()]), String::new())
        );
        all["kvm"]["state"] = json!("driven");
        all["kvm"]["device"] = json!("mac");
        let (text, title) = about(&all);
        assert_eq!(title, w::used_by("MacBook"));
        assert!(!text.contains("Nobody"), "{text}");
    }

    #[test]
    fn who_sees_the_sign_of_the_desktop_finds_out_why() {
        let mut all = all();
        assert_eq!(known(&all, 0).ready, None);
        let id = "mac";
        all["kvm"]["ready"] = json!([id]);
        let names = known(&all, 0).ready.expect("ready");
        assert_eq!(names, [name(entry(&all, "mac"))]);
        all["devices"]["paused"] = json!(true);
        assert_eq!(known(&all, 0).ready, None);
    }

    #[test]
    fn what_stays_open_is_said_unless_there_is_more_to_say() {
        let mut all = all();
        let about = |all: &Value| {
            let said = view(&known(all, NOW), &Open::Settings).right.said;
            said.text.to_string()
        };
        all["kvm"]["captureStays"] = json!(true);
        assert_eq!(about(&all), w::WAITS_AT_EDGE);
        all["kvm"]["ready"] = json!([]);
        assert_eq!(about(&all), w::why_ready(&[]));
        all["kvm"]["ready"] = Value::Null;
        all["devices"]["paused"] = json!(true);
        assert_ne!(about(&all), w::WAITS_AT_EDGE);
    }

    #[test]
    fn what_the_administrator_says() {
        for why in ["policy_locked", "policy_unreadable"] {
            let mut all = all();
            all["features"]["features"][0]["why"] = json!(why);
            assert_eq!(wrong(&all).0, "", "one locked feature is just not offered");
            mac(&mut all)["offers"] = json!([]);
            assert_eq!(wrong(&all).0, w::why(why).expect("a known word").0);
        }
    }

    #[test]
    fn clipboard_and_files_in_trouble() {
        let mut all = all();
        all["files"]["why"] = json!("folder_missing");
        assert_eq!(wrong(&all).0, w::why("folder_missing").expect("known").0);
        all["clipboard"]["why"] = json!("image_failed");
        for (of, why) in [("phone", "folder_missing"), ("mac", "image_failed")] {
            all["clipboard"]["notesOf"] = json!([of]);
            assert_eq!(wrong(&all).0, w::why(why).expect("known").0);
        }
        all["clipboard"] = json!({ "why": "not_possible" });
        assert_eq!(wrong(&all).0, w::why("not_possible").expect("known").0);
    }

    #[test]
    fn either_direction_can_wait_for_the_system() {
        let on = |system, kvm: Value| waits_for_system(&json!({ "kvm": kvm }), system);
        let waits = |kvm: Value| on("macos", kvm);
        assert!(waits(json!({ "why": "no_permission" })));
        assert!(waits(json!({ "captureWhy": "no_permission" })));
        assert!(!waits(json!({ "why": "not_possible", "captureWhy": null })));
        // The edge can be watched again when the screen is back. Linux is not asked for that.
        assert!(waits(json!({ "captureWhy": "not_possible" })));
        assert!(!on("linux", json!({ "captureWhy": "not_possible" })));
        // Windows does not tell when its light goes off.
        assert!(on("windows", json!({ "locked": true })));
        assert!(!on("linux", json!({ "locked": true })));
        assert!(!on("windows", json!({ "locked": false })));
    }

    #[test]
    fn a_connection_that_was_lost_long_ago_is_no_news() {
        let mut all = all();
        for (ago, title) in [(60, w::CAME_BACK), (3600, "")] {
            all["kvm"]["lastEnd"] = json!({ "why": "lost", "device": "mac", "at": NOW - ago });
            assert_eq!(wrong(&all).0, title);
        }
        for why in [
            "password_field",
            "covered",
            "no_keyboard",
            "peer_refused",
            "drag_no_file",
            "drag_cross_key",
            "raised",
            "locked",
            "remote",
            "not_now",
        ] {
            all["kvm"]["lastEnd"] = json!({ "why": why, "device": "mac", "at": NOW });
            assert_eq!(wrong(&all).0, w::why(why).expect("known").0);
        }
        // The screen was locked while this computer drove.
        all["kvm"]["lastEnd"]["why"] = json!("not_possible");
        assert_eq!(wrong(&all).0, "");
        all["kvm"]["lastEnd"]["why"] = json!("drag_no_file");
        all["kvm"]["lastEnd"]["device"] = json!("another");
        assert_eq!(wrong(&all).0, "");
    }

    #[test]
    fn how_much_comes_is_not_always_known() {
        let mut all = all();
        all["files"]["transfers"] = json!([
            { "id": 4, "direction": "in", "state": "running", "kind": "file", "device": "mac",
              "name": "a", "bytes": null, "bytesDone": 5000 },
        ]);
        let file = &side(&all, "mac").files[0];
        assert_eq!((&*file.size, file.part), ("5 KB", 0.0));
        all["files"]["transfers"][0]["bytes"] = json!(4000);
        assert_eq!(side(&all, "mac").files[0].part, 1.0);
    }

    #[test]
    fn files_on_their_way() {
        let mut all = all();
        all["files"]["transfers"] = json!([
            { "id": 4, "direction": "in", "state": "running", "kind": "file", "device": "phone" },
            { "id": 3, "direction": "out", "state": "running", "kind": "file", "device": "mac",
              "name": "a.zip", "bytes": 48_000_000, "bytesDone": 12_000_000 },
        ]);
        let side = side(&all, "mac");
        assert_eq!(
            (&*side.files[0].name, &*side.files[0].size),
            ("a.zip", "48.0 MB")
        );
        assert_eq!(side.files[0].part, 0.25);
    }

    #[test]
    fn a_switch_that_this_deskweave_does_not_have() {
        let mut all = all();
        assert_eq!(known(&all, NOW).at_login, None);
        all["settings"]["startAtLogin"] = json!(false);
        assert_eq!(known(&all, NOW).at_login, Some(false));
    }

    #[test]
    fn the_keys_are_offered_for_who_may_type_here() {
        let mut all = all();
        let row = |all: &Value| {
            let lines = side(all, "mac").lines;
            let mut rows = lines
                .iter()
                .filter(|l| l.press.of.starts_with(SWAP_CONTROL));
            rows.next().map(|l| (l.state, l.press.of.to_string()))
        };
        let offers = json!(["clipboard", "control", "be-controlled", "swap-control"]);
        mac(&mut all)["offers"] = offers;
        assert_eq!(row(&all), None, "it may not type here");
        mac(&mut all)["features"]["kvm-receive"] = json!("on");
        assert_eq!(row(&all), Some((Switch::Off, "swap-control on".into())));
        // It is no matter of the other one, which has no such word.
        mac(&mut all)["features"][SWAP_CONTROL] = json!("on");
        assert_eq!(row(&all), Some((Switch::On, "swap-control off".into())));
        for (said, is_other) in [
            (Value::Null, false),
            (json!(cfg!(target_os = "macos")), false),
            (json!(!cfg!(target_os = "macos")), true),
        ] {
            mac(&mut all)["mac"] = said;
            let known = known(&all, NOW);
            assert_eq!(known.device("mac").expect("it").other_system, is_other);
        }
    }

    #[test]
    fn without_files_there_is_no_folder_to_choose() {
        let mut all = all();
        all["files"] = json!({ "folder": "/home/me/Downloads" });
        assert!(!known(&all, NOW).no_files);
        all["files"] = Value::Null;
        assert!(known(&all, NOW).no_files);
    }

    /// An older Deskweave does not say it.
    #[test]
    fn a_desktop_without_a_panel_for_the_icon() {
        let mut all = all();
        assert!(!known(&all, NOW).no_panel);
        for shown in [true, false] {
            all["settings"]["iconShown"] = json!(shown);
            assert_eq!(known(&all, NOW).no_panel, !shown);
        }
        assert!(!known(&all, NOW).icon_broke);
        all["settings"]["iconBroken"] = json!(true);
        assert!(known(&all, NOW).icon_broke);
    }

    #[test]
    fn who_can_control_others() {
        let mut all = all();
        assert!(known(&all, NOW).controls);
        for state in ["not-built", "locked"] {
            all["features"]["features"][0]["state"] = json!(state);
            assert!(!known(&all, NOW).controls);
        }
    }

    #[test]
    fn a_new_name_and_another_port() {
        let mut all = all();
        all["settings"]["newName"] = json!("Studio");
        all["status"]["tcp_port"] = json!(1717);
        let known = known(&all, NOW);
        assert_eq!(
            (known.name.as_str(), known.address.as_str()),
            ("desk", "192.168.1.14:1717")
        );
        assert_eq!(known.new_name.as_deref(), Some("Studio"));
    }

    /// Every word of the plan has words here, and an unknown one shows what the daemon said.
    #[test]
    fn every_why() {
        for why in
            "no_answer clock bad_address no_network portal_asks portal_refused no_permission \
            not_possible after_lock portal_gone stopped_here control_stopped desktop_ended bad_name bad_place login_blocked not_got policy_locked policy_unreadable paused disk_full folder_missing cannot_write is_folder folder_too_big \
            too_many drag_keys drag_cross_key drag_no_file drag_no_end drag_slow drag_needs_control drag_off \
            not_allowed not_connected not_there busy over too_early cannot_read left_out peer_refused not_taken too_much_open broken_off timeout image_failed not_saved window_open silent gone"
                .split_whitespace()
        {
            assert!(w::why(why).is_some(), "{why}");
        }
        let problem = explain("something_new", "a sentence");
        assert_eq!(
            (&*problem.title, &*problem.text),
            (w::DID_NOT_WORK, "a sentence")
        );
        assert_eq!(explain("left_out", "a sentence").text, "a sentence");
        for said in [
            "it works after:  deskweave pause off",
            "Broken pipe (os error 32)",
            "'a.zip': control link closed",
        ] {
            assert_eq!(explain("something_new", said).text, "");
            assert_eq!(explain("left_out", said).text, "");
        }
    }

    /// Whatever stands anywhere in the answers: nothing breaks.
    #[test]
    fn nothing_unknown_breaks_it() {
        fn paths(value: &Value, at: String, all: &mut Vec<String>) {
            match value {
                Value::Object(map) => map
                    .iter()
                    .for_each(|(k, v)| paths(v, format!("{at}/{k}"), all)),
                Value::Array(list) => (0..)
                    .zip(list)
                    .for_each(|(i, v)| paths(v, format!("{at}/{i}"), all)),
                _ => {}
            }
            all.push(at);
        }
        let mut places = Vec::new();
        paths(&all(), String::new(), &mut places);
        assert!(places.len() > 80);
        for place in places {
            for strange in [
                json!(null),
                json!(7),
                json!("new"),
                json!([1]),
                json!({ "a": [] }),
            ] {
                let mut all = all();
                *all.pointer_mut(&place).expect("it is there") = strange;
                let known = known(&all, NOW);
                for open in [Open::Map, Open::Device("mac".into()), Open::Settings] {
                    view(&known, &open);
                }
                other(&all, "new");
            }
        }
        assert!(known(&Value::Null, NOW).devices.is_empty());
    }
}
