// SPDX-License-Identifier: GPL-3.0-only
//! Connecting: one state for each page of the design, under its name there. Home PC and MacBook are the two; which one
//! draws the page is said there, too.
use super::known;
use deskweave_ui::state::*;
use deskweave_ui::walk::{Asks, Number, Stopped, System, THINGS, Way};
use deskweave_ui::words as w;

fn one(id: &str, name: &str, tone: Tone) -> Other {
    Other {
        id: id.into(),
        name: name.into(),
        tone,
        ..Other::default()
    }
}

/// Several with one name.
fn same(it: &Other, marks: &[&str]) -> Vec<Other> {
    let one = |(i, mark): (usize, &&str)| Other {
        id: i.to_string(),
        mark: (*mark).into(),
        ..it.clone()
    };
    marks.iter().enumerate().map(one).collect()
}

/// On the MacBook. Else on Home PC.
fn is_on_the_mac(name: &str) -> bool {
    [
        "first-mac",
        "code-types",
        "code-types-2",
        "code-wrong",
        "code-busy",
        "code-wrong-3-types",
        "share-1",
        "share-2",
        "share-3",
        "share-4",
        "share-locked",
        "allow",
        "stands-1",
        "stands-2",
        "linux-waits",
        "linux-waits-late",
        "none-mac",
        "address-2",
        "many",
        "many-same",
        "unheard",
        "go-1",
        "go-one-way",
        "go-late",
        "done-2",
    ]
    .contains(&name)
}

/// A line about all of it, which takes the place of the words of the page.
fn line(what: &str) -> Option<Problem> {
    let unread = |file: &str| format!("{} {file}", w::SETTINGS_UNREAD);
    let text = match what {
        "old" => w::OTHER_VERSION.into(),
        "updated" => w::UPDATED.into(),
        "unread" => unread("/home/ann/.config/deskweave/config.json"),
        "unread-windows" => unread(r"C:\Users\Ann Example\AppData\Roaming\deskweave\config.json"),
        // The widest there is.
        "unread-wide" => unread(&format!("/home/ann/{}/config.json", "W".repeat(180))),
        // About 200 letters.
        "unread-long" => unread(&format!(
            "/home/ann/{}.config/deskweave/config.json",
            "a folder with a long name/Documents-from-the-last-year/".repeat(3)
        )),
        _ => return None,
    };
    let start_again = Press {
        text: w::START_AGAIN.into(),
        act: Act::Resume,
        ..Press::default()
    };
    Some(Problem {
        text: text.into(),
        press: match what {
            "updated" => Press::default(),
            _ => start_again,
        },
        ..Problem::default()
    })
}

/// `it`: what the other one is called.
pub fn page(name: &str, it: &str) -> Option<(Known, Open)> {
    for what in [
        "off",
        "old",
        "updated",
        "unread",
        "unread-long",
        "unread-wide",
        "unread-windows",
    ] {
        let name = name.strip_suffix(what).and_then(|n| n.strip_suffix('-'));
        if let Some((mut known, open)) = name.and_then(|name| page(name, it)) {
            (known.paused, known.bar) = (what == "off", line(what));
            return Some((known, open));
        }
    }
    // Everything is on here, and the other one says nothing of it.
    if let Some(name) = name.strip_suffix("-here") {
        let (mut known, open) = page(name, it)?;
        known.walk.on_here = ["control", "clipboard", "files", "screen"]
            .map(|thing| (thing, Way::Both))
            .into();
        if name.ends_with("one-way") {
            known.walk.on_here = vec![("clipboard", Way::To), ("files", Way::From)];
        }
        // All of it is chosen on this page. That it may look without asking is not.
        if name.starts_with("share-2") || name.starts_with("share-3") {
            known.walk.on_here = vec![("screen", Way::Both)];
            return Some((known, open));
        }
        known.walk.on.clear();
        return Some((known, open));
    }
    let mut known = known();
    let on_mac = is_on_the_mac(name);
    known.devices.retain(|d| d.id == "mac");
    known.devices[0].place = Place::Nowhere;
    let mut walk = Walk {
        other: one(
            "mac",
            if on_mac && it == "MacBook" {
                "Home PC"
            } else {
                it
            },
            Tone::Coral,
        ),
        asks_here: on_mac,
        on: THINGS.into(),
        mac_keys: true,
        ..Walk::default()
    };
    if on_mac {
        (known.name, known.tone) = ("MacBook".into(), Tone::Coral);
        known.address = "192.168.1.31".into();
        (known.devices[0].name, known.devices[0].tone) = ("Home PC".into(), Tone::Slate);
        walk.other.tone = Tone::Slate;
        walk.system = System::Mac;
    } else {
        known.address = "192.168.1.24".into();
    }
    (walk.side, walk.told) = match on_mac {
        true => (Place::Left, Place::Right),
        false => (Place::Right, Place::Left),
    };
    let step = change(name, &mut known, &mut walk)?;
    known.walk = walk;
    Some((known, Open::Pair(step)))
}

/// What is special about this page.
fn change(name: &str, known: &mut Known, walk: &mut Walk) -> Option<Step> {
    let stopped = |stopped| Number {
        stopped: Some(stopped),
        ..Number::default()
    };
    Some(match name {
        "first-mac" => {
            // Its colour comes with its service.
            known.tone = Tone::Slate;
            Step::First
        }
        "first-windows" => {
            walk.system = System::Windows;
            Step::First
        }
        "open" | "open-1" | "open-2" | "open-3" => {
            (walk.late, walk.more) = (name == "open-2", name == "open-3");
            Step::Open
        }
        "open-left" => {
            walk.left = vec![walk.other.clone()];
            Step::Open
        }
        // All that can stand there.
        "open-left-4" => {
            (walk.late, walk.more) = (true, true);
            walk.left = same(&walk.other, &["", "(2)", "(3)", "(4)"]);
            Step::Open
        }
        "code-shows" => {
            walk.number.shows = Some("4827".into());
            Step::Code
        }
        "code-types" => Step::Code,
        "code-types-2" => {
            walk.number.typed = "48".into();
            Step::Code
        }
        "code-busy" => {
            walk.number.was_busy = true;
            Step::Code
        }
        "code-wrong" => {
            walk.number.wrong = true;
            Step::Code
        }
        "code-wrong-3-shows" => {
            walk.number = stopped(Stopped::Here);
            Step::Code
        }
        "code-wrong-3-types" => {
            walk.number = stopped(Stopped::There);
            Step::Code
        }
        "share-1" => {
            walk.on.clear();
            Step::Share
        }
        "share-2" | "share-waits" => Step::Share,
        "share-3" | "share-4" => {
            walk.way = if name == "share-3" {
                Way::From
            } else {
                Way::To
            };
            Step::Share
        }
        "share-locked" => {
            walk.locked = walk.on.split_off(3);
            Step::Share
        }
        "allow" => {
            walk.asks = Some(Asks::Accessibility);
            Step::Allow
        }
        "allow-waits" => Step::Allow,
        "stands-1" => {
            walk.side = Place::Nowhere;
            Step::Stands
        }
        "stands-2" | "stands-waits" => Step::Stands,
        "stands-more-1" | "stands-more-2" | "stands-full" | "stands-taken-1" | "stands-taken-2"
        | "stands-none" => {
            several(name, known, walk);
            Step::Stands
        }
        "linux-gnome" | "linux-kde" | "linux-more-gnome" | "linux-more-kde" | "linux-no" => {
            walk.kde = name.ends_with("kde");
            walk.refused = name == "linux-no";
            walk.asks = Some(match name.contains("more") {
                true => Asks::Controls,
                false => Asks::Controlled,
            });
            Step::Desktop
        }
        "linux-waits" => Step::Desktop,
        "linux-waits-late" => {
            walk.late = true;
            Step::Desktop
        }
        "go-clash" => {
            let [there, here] = [w::PLACES[1], w::PLACES[0]];
            walk.clash = w::walk::sides_say(&known.name, Some(here), &walk.other.name, there);
            Step::Go
        }
        "go-1" | "go-one-way" | "go-late" | "go-late-why" => {
            walk.late = name.contains("late");
            if name == "go-one-way" {
                walk.way = Way::From;
            }
            if name == "go-late-why" {
                walk.way = Way::To;
                walk.why = "An administrator’s program is in front. \
                    Bring another one to the front."
                    .into();
            }
            Step::Go
        }
        "done-1" | "done-2" => {
            walk.came = name == "done-1";
            Step::Over
        }
        _ => return ends(name, known, walk),
    })
}

fn ends(name: &str, known: &mut Known, walk: &mut Walk) -> Option<Step> {
    Some(match name {
        "back-1" => Step::Back,
        "back-waits" => {
            walk.waits = true;
            Step::Back
        }
        "back-one-way" => {
            walk.way = Way::To;
            Step::Back
        }
        "without-1" => {
            walk.on = vec!["clipboard", "files"];
            Step::Back
        }
        "without-2" => {
            walk.on.clear();
            Step::Back
        }
        "none-windows" => {
            walk.system = System::Windows;
            Step::Nothing
        }
        "none-mac" | "none-linux" => Step::Nothing,
        "address-1" => Step::Address,
        "address-2" => {
            walk.silent = Some("192.168.1.42".into());
            Step::Address
        }
        "offline" => {
            known.no_network = true;
            Step::Offline
        }
        "many" => {
            let studio = one("studio", "Studio PC", Tone::Leaf);
            walk.many = vec![walk.other.clone(), studio];
            Step::Many
        }
        "many-same" => {
            walk.many = same(&walk.other, &["", "(2)", "(3)", "(4)", "(5)"]);
            Step::Many
        }
        "many-5" => {
            let names = [
                "Reading room PC",
                "Workshop laptop",
                "Kitchen Desktop",
                "Media room Mini",
                "Sewing room Mac",
            ];
            let ids = ["1", "2", "3", "4", "5"].iter().zip(names);
            walk.many = ids.map(|(id, name)| one(id, name, Tone::Leaf)).collect();
            Step::Many
        }
        "gone" => Step::Gone,
        "unheard" => Step::Unheard,
        "unfinished" => Step::Unfinished,
        "seen" => Step::Seen,
        _ => return None,
    })
}

/// One computer more. This one knows where the others stand.
fn several(name: &str, known: &mut Known, walk: &mut Walk) {
    let mac = known.devices[0].clone();
    let stands = |id: &str, name: &str, tone, place| Device {
        id: id.into(),
        name: name.into(),
        tone,
        place,
        ..mac.clone()
    };
    known.devices = vec![stands("macbook", "MacBook", Tone::Coral, Place::Right)];
    if walk.other.name == "MacBook" {
        walk.other = one("laptop", "Laptop", Tone::Leaf);
    }
    (walk.more, walk.asks_here) = (true, true);
    walk.side = match name {
        "stands-more-2" => Place::Left,
        _ => Place::Nowhere,
    };
    walk.taken = match name {
        "stands-taken-1" => vec![Place::Above],
        // Behind the one that stands here it is not said.
        "stands-taken-2" => vec![Place::Left, Place::Right, Place::Below],
        "stands-none" => vec![Place::Left, Place::Above, Place::Below],
        _ => vec![],
    };
    if name == "stands-full" {
        known.devices.extend([
            stands("studio", "Studio PC", Tone::Sand, Place::Left),
            stands("media", "Media PC", Tone::Plum, Place::Above),
            stands("old", "Old laptop", Tone::Sky, Place::Below),
        ]);
    }
}

/// Your desk with the one thing that it still asks, and with a computer that looks for this one.
pub fn desk(name: &str, it: &str) -> Option<(Known, Open)> {
    let kind = name.strip_prefix("desk-")?;
    let mut known = known();
    known.devices.retain(|d| d.id == "mac");
    let device = &mut known.devices[0];
    device.name = it.into();
    known.note = match kind {
        "1" | "offer-line" => Note::Login,
        "nothing" | "offer-nothing" => Note::Nothing("mac".into()),
        "waits" => Note::Waits("mac".into()),
        _ => Note::Nobody,
    };
    if kind == "waits" {
        (known.name, known.tone) = ("MacBook".into(), Tone::Coral);
        (device.kind, device.place, device.tone) = (Kind::Screen, Place::Left, Tone::Slate);
        if it == "MacBook" {
            device.name = "Home PC".into();
        }
    }
    known.looking = match kind {
        "offer-long" => vec!["Laptop in the kitchen".into()],
        _ if kind.starts_with("offer") => vec!["Laptop".into()],
        _ => vec![],
    };
    Some((known, Open::Map))
}
