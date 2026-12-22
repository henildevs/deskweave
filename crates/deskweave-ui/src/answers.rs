// SPDX-License-Identifier: GPL-3.0-only
//! What the daemon answers -> what is known. `all` is one object: each command with its last answer.
//! What is missing or has another kind counts as nothing, so an answer of another version breaks
//! nothing.
use deskweave_ui::{state::*, words as w};
use serde_json::Value;

/// The words of `offers` in the order of the window, and the features that each stands for.
const WORDS: [(&str, &[&str]); 5] = [
    ("control", &["kvm-send"]),
    ("notifications", &["notifications-receive"]),
    ("clipboard", &["clipboard", "clipboard-images"]),
    ("files", &["files-send", "files-receive"]),
    ("be-controlled", &["kvm-receive"]),
];
/// The words of the daemon for the edges.
pub const EDGES: [(&str, Place); 4] = [
    ("left", Place::Left),
    ("right", Place::Right),
    ("top", Place::Above),
    ("bottom", Place::Below),
];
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

fn list(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}

pub fn entries(all: &Value) -> impl Iterator<Item = &Value> {
    list(&all["devices"]["devices"])
}

/// Null if there is no such device.
pub fn entry<'a>(all: &'a Value, id: &str) -> &'a Value {
    entries(all).find(|d| d["id"] == id).unwrap_or(&Value::Null)
}

fn paired(all: &Value) -> Vec<&Value> {
    let mut paired: Vec<_> = entries(all).filter(|d| d["paired"] == true).collect();
    paired.sort_by_key(|d| d["pairedAt"].as_u64());
    paired
}

fn first_of(values: [&Value; 2]) -> String {
    let texts = values.map(text);
    let found = texts.into_iter().find(|t| !t.is_empty());
    found.unwrap_or_default()
}

fn name(device: &Value) -> String {
    first_of([&device["label"], &device["name"]])
}

pub fn is_phone(device: &Value) -> bool {
    device["type"] == "phone" || device["type"] == "tablet"
}

/// The chosen colours, then the first free ones in the order of pairing. The last one of the answer
/// is the next that is free.
fn tones(paired: &[&Value]) -> Vec<Tone> {
    let chosen = |d: &Value| TONES.iter().find(|t| d["colour"] == t.0).map(|t| t.1);
    let mut taken: Vec<Tone> = paired.iter().filter_map(|d| chosen(d)).collect();
    let free = |taken: &[Tone]| {
        let mut five = TONES[..5].iter().map(|t| t.1);
        five.find(|t| !taken.contains(t)).unwrap_or(Tone::Slate)
    };
    let mut tones = Vec::new();
    for device in paired {
        tones.push(chosen(device).unwrap_or_else(|| {
            let tone = free(&taken);
            taken.push(tone);
            tone
        }));
    }
    tones.push(free(&taken));
    tones
}

/// Somebody to connect with, as it will be called.
pub fn other(all: &Value, id: &str) -> Other {
    let paired = paired(all);
    let at = paired.iter().position(|d| d["id"] == id);
    Other {
        id: id.into(),
        name: name(entry(all, id)),
        tone: tones(&paired)[at.unwrap_or(paired.len())],
    }
}

/// Whether we allow this word to the device.
pub fn is_on(device: &Value, word: &str) -> bool {
    let ids = WORDS.iter().find(|w| w.0 == word).map_or(&[][..], |w| w.1);
    let is_off = |state: &Value| ["off", "locked", "not-built"].contains(&text(state).as_str());
    ids.iter()
        .any(|id| device["features"][id].is_string() && !is_off(&device["features"][id]))
}

/// Whether the other side allows its half. `None`: not known, as it is not connected.
pub fn they_allow(device: &Value, word: &str) -> Option<bool> {
    let theirs = device["theyAllow"].as_array()?;
    let ids = WORDS.iter().find(|w| w.0 == word)?.1;
    Some(ids.iter().any(|id| theirs.iter().any(|t| t == id)))
}

fn choices(device: &Value) -> Vec<(&'static str, Switch)> {
    let offered = WORDS
        .iter()
        .filter(|w| list(&device["offers"]).any(|o| o == w.0));
    let choice = |word| match (is_on(device, word), they_allow(device, word)) {
        (false, _) => Switch::Off,
        (true, Some(false)) => Switch::Half,
        (true, _) => Switch::On,
    };
    offered.map(|w| (w.0, choice(w.0))).collect()
}

pub fn place(all: &Value, id: &str) -> Place {
    let edge = |e: &&(&str, Place)| all["kvm"]["neighbours"][e.0] == id;
    EDGES.iter().find(edge).map_or(Place::Nowhere, |e| e.1)
}

/// The one thing to say about a device, the most important first.
fn problem(all: &Value, device: &Value) -> Option<Problem> {
    let (kvm, id) = (&all["kvm"], &device["id"]);
    let say = |title: &str, text: &str| Problem {
        title: title.into(),
        text: text.into(),
        ..Problem::default()
    };
    // Who asked the desktop and got a no can ask again, by turning it off and on.
    let ask = |word: &str, reason: &Value, text_of: &Value| {
        let mut problem = explain(&text(reason), &text(text_of));
        if reason == "portal_refused" {
            problem.press = press(w::ASK_AGAIN, Act::Choice, &format!("again {word}"));
        }
        problem
    };
    let is_text = |v: &Value| v.is_string();
    if list(&device["offers"]).next().is_none() {
        let mut whys = list(&all["features"]["features"]).map(|f| &f["why"]);
        return whys
            .find(|why| is_text(why))
            .map(|why| explain(&text(why), ""));
    }
    if kvm["state"] == "driven" && kvm["device"] == *id {
        return Some(say(w::DRIVEN, w::DRIVEN_WHY));
    }
    if is_on(device, "control") {
        if is_text(&kvm["captureWhy"]) || is_text(&kvm["captureReason"]) {
            return Some(ask("control", &kvm["captureWhy"], &kvm["captureReason"]));
        }
        if kvm["locked"] == true {
            return Some(say(w::LOCKED, w::LOCKED_WHY));
        }
        if kvm["lastEnd"]["why"] == "lost" && kvm["lastEnd"]["device"] == *id {
            return Some(say(w::LOST, w::LOST_WHY));
        }
    }
    if is_on(device, "be-controlled") && (is_text(&kvm["why"]) || is_text(&kvm["reason"])) {
        return Some(ask("be-controlled", &kvm["why"], &kvm["reason"]));
    }
    if is_on(device, "clipboard") && is_text(&all["clipboard"]["why"]) {
        return Some(explain(&text(&all["clipboard"]["why"]), ""));
    }
    if is_on(device, "files") && is_text(&all["files"]["why"]) {
        return Some(explain(&text(&all["files"]["why"]), ""));
    }
    None
}

/// A word of the daemon in the words of the window. One that it does not know: what the daemon said.
pub fn explain(why: &str, said: &str) -> Problem {
    let (title, text) = w::why(why).unwrap_or((w::DID_NOT_WORK, said));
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

/// The files that this computer sends now.
pub fn transfer(all: &Value) -> Option<&Value> {
    let is_it =
        |t: &&Value| t["direction"] == "out" && t["state"] == "running" && t["kind"] == "file";
    list(&all["files"]["transfers"]).find(is_it)
}

/// `now`: the seconds since 1970.
pub fn known(all: &Value, now: u64) -> Known {
    let (status, settings, kvm) = (&all["status"], &all["settings"], &all["kvm"]);
    let when = |at: &Value| {
        at.as_u64()
            .map_or(String::new(), |at| w::ago(now.saturating_sub(at)))
    };
    let paired = paired(all);
    let devices = paired.iter().zip(tones(&paired)).map(|(device, tone)| {
        let id = text(&device["id"]);
        let ended = &kvm["lastEnd"];
        Device {
            name: name(device),
            tone,
            kind: match device["type"].as_str() {
                Some("phone" | "tablet") => Kind::Phone,
                Some("laptop") => Kind::Laptop,
                _ => Kind::Screen,
            },
            place: place(all, &id),
            here: device["connected"] == true,
            choices: choices(device),
            added: when(&device["pairedAt"]),
            last: when(&device["lastSeen"]),
            emergency: ended["why"] == "emergency"
                && ended["device"] == id
                && !is_on(device, "control"),
            problem: problem(all, device),
            id,
        }
    });
    let port = status["tcp_port"].as_u64().filter(|port| *port != 1716);
    let address = text(&status["addresses"][0]);
    Known {
        name: first_of([&settings["name"], &status["device_name"]]),
        address: match port {
            Some(port) if !address.is_empty() => format!("{address}:{port}"),
            _ => address,
        },
        folder: first_of([&settings["folder"], &all["files"]["folder"]]),
        theme: LOOKS
            .iter()
            .position(|l| settings["look"] == *l)
            .map_or(Theme::System, |i| THEMES[i]),
        at_login: settings["startAtLogin"] == true,
        icon: settings["icon"] == true,
        paused: [status, settings, &all["devices"]]
            .iter()
            .any(|answer| answer["paused"] == true),
        pointer: match kvm["state"].as_str() {
            Some("driving") => text(&kvm["device"]),
            _ => String::new(),
        },
        devices: devices.collect(),
        sending: transfer(all).map(|t| {
            let (all, done) = (t["bytes"].as_f64(), t["bytesDone"].as_f64());
            let bytes = t["bytes"].as_u64().map_or(String::new(), w::size);
            Sending {
                to: text(&t["device"]),
                files: vec![(text(&t["name"]), bytes)],
                part: (done.unwrap_or(0.0) / all.unwrap_or(0.0).max(1.0)) as f32,
                seconds: 0,
            }
        }),
        ..Known::default()
    }
}
