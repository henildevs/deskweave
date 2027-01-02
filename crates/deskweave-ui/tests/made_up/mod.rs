// SPDX-License-Identifier: GPL-3.0-only
//! Made-up devices, and each situation of the window with them: for the example and the tests.
pub mod walk;

use deskweave_ui::{Shape, frame, state::*};

pub fn known() -> Known {
    use Switch::{Off, On};
    let device = |id: &str, name: &str, tone, kind, place| Device {
        id: id.into(),
        name: name.into(),
        tone,
        kind,
        place,
        here: true,
        choices: vec![
            ("control", On),
            ("clipboard", On),
            ("files", On),
            ("drag", Off),
            ("be-controlled", Off),
        ],
        folders: kind != Kind::Phone,
        added: "on 3 May".into(),
        saves: "/home/me/Downloads".into(),
        ..Device::default()
    };
    Known {
        name: "Home PC".into(),
        tone: Tone::Slate,
        taken: vec![Tone::Coral, Tone::Leaf, Tone::Sand, Tone::Plum],
        address: "192.168.1.14".into(),
        folder: "Downloads".into(),
        controls: true,
        at_login: Some(true),
        icon: Some(true),
        arrivals: Some(true),
        devices: vec![
            device("mac", "MacBook", Tone::Coral, Kind::Laptop, Place::Right),
            device("imac", "Studio iMac", Tone::Leaf, Kind::Screen, Place::Left),
            device("media", "Media PC", Tone::Sand, Kind::Screen, Place::Above),
            Device {
                here: false,
                last: "yesterday at 22:14".into(),
                ..device(
                    "kitchen",
                    "Kitchen laptop",
                    Tone::Plum,
                    Kind::Laptop,
                    Place::Below,
                )
            },
            Device {
                choices: vec![("notifications", On), ("clipboard", Off), ("files", On)],
                ..device("phone", "Phone", Tone::Sky, Kind::Phone, Place::Nowhere)
            },
            Device {
                here: false,
                last: "on 2 May".into(),
                ..device("old", "Old phone", Tone::Sky, Kind::Phone, Place::Nowhere)
            },
        ],
        ..Known::default()
    }
}

/// It may type here, comes from another system, and nobody has chosen about its keys.
fn types_here(device: &mut Device) {
    device.other_system = true;
    let its = device.choices.iter_mut().find(|c| c.0 == "be-controlled");
    its.expect("a computer").1 = Switch::On;
    device.choices.push(("swap-control", Switch::Off));
}

fn message(from: &str) -> Message {
    Message {
        device: "phone".into(),
        n: 1,
        version: "9f3c2a7b1d5e6f80".into(),
        app: "Messages".into(),
        title: from.into(),
        text: "Do we still meet tomorrow at eight? I would like to bring somebody along.".into(),
        buttons: vec!["Mark as read".into(), "Mute".into()],
        can_reply: true,
        ..Message::default()
    }
}

pub fn sending(part: f32) -> Sending {
    let files = [
        ("Holiday photos.zip", 48_000_000),
        ("Invoice March.pdf", 1_200_000),
        ("IMG_2041.jpg", 4_600_000),
    ];
    Sending {
        to: "mac".into(),
        number: "7".into(),
        files: files.map(|(name, size)| (name.into(), Some(size))).into(),
        part,
        how: deskweave_ui::words::left(Some((3, 0)), ((1.0 - part) * 11.0).ceil() as u64),
        ..Sending::default()
    }
}

/// Files of a device that do not move: the lines below its name, why, how many of them are listed, and a button.
fn early(of: &str, lines: [&str; 2], why: &str, listed: usize, button: &str) -> Early {
    use deskweave_ui::words as w;
    let act = match button {
        "" => Act::None,
        w::STOP => Act::Stop,
        _ => Act::Rest,
    };
    let (title, text) = w::why(why).unwrap_or(("", why));
    let why = [title, text].join(if title.is_empty() { "" } else { ". " });
    Early {
        of: of.into(),
        lines: lines.map(String::from),
        is_over: [w::NOT_FINISHED, w::STOPPED].contains(&lines[0]),
        why,
        files: sending(0.0)
            .files
            .into_iter()
            .rev()
            .take(listed)
            .rev()
            .collect(),
        press: Press {
            text: button.into(),
            act,
            of: if act == Act::Stop { "7" } else { of }.into(),
            ..Press::default()
        },
        ..Early::default()
    }
}

/// The MacBook sees this screen, or the other way round.
fn looks(known: &mut Known, name: &str, it: &str) -> Open {
    use deskweave_ui::words as w;
    let device = &mut known.devices[0];
    device.other_system = true;
    device.always_sees = ["screen-always", "screen-last", "screen-seen"].contains(&name);
    if name == "screen-last-away" {
        (device.here, device.last) = (false, "2 hours ago".into());
    }
    device.last_look = match name {
        "screen-last" => "today from 10:38 to\u{a0}10:52, and 2 more times since 12\u{a0}December",
        "screen-seen" => "today from 10:38 to\u{a0}10:52",
        "screen-last-asks" => "yesterday from 10:38 to\u{a0}10:52, and 1 more time on Monday",
        "screen-last-away" => "on Monday from 10:38 to\u{a0}10:52",
        "screen-last-old" => "on 12\u{a0}December from 10:38 to\u{a0}10:52",
        _ => "",
    }
    .into();
    let rights = ["screen-show", "screen-look"].map(|word| (word, Switch::On));
    device.choices.extend(rights);
    let sight = |shows, stage| {
        Some(Sight {
            number: 7,
            device: "mac".into(),
            shows,
            stage,
            name: String::new(),
            since: "10:38".into(),
            screens: if name == "screen-seen-three" { 3 } else { 1 },
            leave_open: ["screen-sign", "screen-leaves"].contains(&name),
        })
    };
    let ended = |why| {
        let (title, text) = w::ended(why, it, false, true, None).expect("it is told");
        let (title, text) = (title.into(), text.into());
        let said = Problem {
            title,
            text,
            ..Problem::default()
        };
        Some(("mac".into(), said))
    };
    known.leaves = name == "screen-leaves";
    match name {
        "screen" | "screen-always" | "screen-last" | "screen-last-asks" | "screen-last-away"
        | "screen-last-old" => {}
        "screen-asks" | "screen-asks-map" => known.sight = sight(false, Stage::Asks),
        "screen-looks" => known.sight = sight(false, Stage::On),
        "screen-question" => known.sight = sight(true, Stage::Asks),
        "screen-no" => known.ended = ended("no"),
        "screen-permission" => known.ended = ended("permission"),
        "screen-locked" => known.ended = ended("locked"),
        _ => known.sight = sight(true, Stage::On),
    }
    match name {
        "screen-seen-map" | "screen-seen-three" | "screen-question" | "screen-asks-map" => {
            Open::Map
        }
        "screen-seen-settings" => Open::Settings,
        "screen-seen-pair" => Open::Pair(Step::Open),
        _ => Open::Device("mac".into()),
    }
}

fn gone(known: &mut Known, device: usize) {
    (known.devices[device].here, known.devices[device].last) = (false, "2 minutes ago".into());
}

/// A folder and a file behind it. `size`: it is counted.
fn sending_a_folder(size: Option<u64>, how: &str) -> Sending {
    Sending {
        to: "mac".into(),
        number: "7".into(),
        files: vec![
            ("Holiday photos".into(), size),
            ("Invoice March.pdf".into(), Some(1_200_000)),
        ],
        how: how.into(),
        ..Sending::default()
    }
}

pub const NAMES: &[&str] = &[
    "first-mac",
    "first-windows",
    "open-1",
    "open-2",
    "open-3",
    "open-left",
    "open-left-4",
    "open-old",
    "open-updated",
    "open-off",
    "open-unread",
    "open-unread-long",
    "offline-unread",
    "code-shows",
    "code-types",
    "code-types-2",
    "code-wrong",
    "code-busy",
    "code-wrong-3-shows",
    "code-wrong-3-types",
    "share-1",
    "share-2",
    "share-3",
    "share-4",
    "share-locked",
    "share-waits",
    "allow",
    "allow-waits",
    "stands-1",
    "stands-2",
    "stands-waits",
    "stands-more-1",
    "stands-more-2",
    "stands-full",
    "stands-taken-1",
    "stands-taken-2",
    "stands-none",
    "linux-gnome",
    "linux-kde",
    "linux-more-gnome",
    "linux-more-kde",
    "linux-no",
    "linux-waits",
    "linux-waits-late",
    "go-1",
    "go-one-way",
    "go-late",
    "go-late-why",
    "go-clash",
    "done-1",
    "done-2",
    "back-1",
    "back-waits",
    "back-one-way",
    "without-1",
    "without-2",
    "none-windows",
    "none-mac",
    "none-linux",
    "address-1",
    "address-2",
    "offline",
    "many",
    "many-5",
    "many-same",
    "share-1-here",
    "share-2-here",
    "share-3-here",
    "share-waits-here",
    "allow-here",
    "allow-waits-here",
    "linux-gnome-here",
    "linux-waits-here",
    "stands-1-here",
    "stands-waits-here",
    "go-1-here",
    "go-late-here",
    "done-1-here",
    "back-1-here",
    "back-one-way-here",
    "unheard-here",
    "gone",
    "unheard",
    "unfinished",
    "seen",
    "desk-1",
    "desk-nothing",
    "desk-waits",
    "desk-offer",
    "desk-offer-long",
    "desk-offer-line",
    "desk-offer-nothing",
    "old-version",
    "map-1",
    "map-2",
    "map-3",
    "map-5",
    "moved",
    "pointer-there",
    "ready-about",
    "ready-nobody",
    "waits-at-edge",
    "ready-asks",
    "driven",
    "driven-settings",
    "scroll-lock",
    "desktop-asks",
    "notes",
    "nobody",
    "device",
    "device-keys",
    "device-left",
    "phone",
    "messages",
    "message",
    "message-away",
    "not-here",
    "device-gone",
    "phone-gone",
    "no-network",
    "no-network-device",
    "working",
    "half",
    "over-there",
    "sending",
    "coming",
    "not-sent",
    "not-sure",
    "away",
    "may-come",
    "not-got",
    "map-sending",
    "map-sending-folder",
    "map-coming",
    "map-to-phone",
    "map-files-wait",
    "map-not-finished",
    "map-stopped",
    "map-rest-may-come",
    "phone-not-finished",
    "map-files-arrived",
    "map-files-sent",
    "counting",
    "saving",
    "empty-files",
    "left-out",
    "folder-not-sent",
    "drag",
    "drag-to-nobody",
    "drag-side",
    "no-folders",
    "received",
    "arrived",
    "map-arrived",
    "copied",
    "picture",
    "picture-tall",
    "picture-tiny",
    "picture-unseen",
    "problem",
    "both-differ",
    "mac-asks",
    "place-there",
    "nothing-on",
    "paused",
    "paused-device",
    "settings",
    "settings-files",
    "login-line",
    "login-line-copied",
    "login-step",
    "no-panel",
    "keys",
    "edit",
    "edit-computer",
    "forget",
    "forgotten",
    "forgot-us",
    "forgot-us-last",
    "screen",
    "screen-asks",
    "screen-asks-map",
    "screen-question",
    "screen-seen",
    "screen-seen-map",
    "screen-seen-three",
    "screen-seen-settings",
    "screen-seen-pair",
    "screen-sign",
    "screen-leaves",
    "screen-looks",
    "screen-no",
    "screen-permission",
    "screen-locked",
    "screen-always",
    "screen-last",
    "screen-last-asks",
    "screen-last-old",
    "screen-last-away",
    "bar-windows",
    "bar-windows-device",
    "bar-windows-connect",
    "bar-windows-question",
    "bar-its-own",
    "bar-mac",
    "bar-mac-device",
    "bar-mac-connect",
    "bar-three",
    "bar-three-connect",
    "bar-gnome",
    "bar-gnome-device",
    "bar-gnome-connect",
    "bar-gnome-three",
    "bar-gnome-left",
    "bar-gnome-left-device",
    "bar-gnome-left-connect",
    "bar-gnome-left-question",
    "bar-kde",
    "bar-kde-device",
    "bar-kde-connect",
];

/// The page that is shown there. The others only have other buttons for the app itself.
#[allow(dead_code)] // the example does not ask
pub fn page(name: &'static str) -> &'static str {
    bar(name).map_or(name, |(page, _)| page)
}

fn bar(name: &str) -> Option<(&str, Shape)> {
    if name == "bar-its-own" {
        return Some(("map-5", frame::WINDOWS_ITSELF));
    }
    let of = |shape, start| Some((shape, name.strip_prefix(start)?));
    let (shape, page) = of(frame::WINDOWS, "bar-windows")
        .or(of(frame::MAC, "bar-mac"))
        .or(of(frame::THREE, "bar-three"))
        .or(of(
            frame::gnome(":minimize,maximize,close"),
            "bar-gnome-three",
        ))
        .or(of(
            frame::gnome("close,minimize,maximize:"),
            "bar-gnome-left",
        ))
        .or(of(frame::GNOME, "bar-gnome"))
        .or(of(frame::KDE, "bar-kde"))?;
    let page = match page {
        "-device" => "device",
        "-connect" => "code-types",
        "-question" => "screen-question",
        _ => "map-5",
    };
    Some((page, shape))
}

/// Call it before the app is shown.
pub fn put_bar(app: &deskweave_ui::App, name: &str) {
    if let Some((_, shape)) = bar(name) {
        frame::put(app, shape);
    }
}

pub fn situation(name: &str) -> Option<(Known, Open)> {
    situation_with(name, "MacBook")
}

/// `it`: the name in the sentences that the program makes itself.
pub fn situation_with(name: &str, it: &str) -> Option<(Known, Open)> {
    use deskweave_ui::words as w;
    let name = bar(name).map_or(name, |(page, _)| page);
    if let Some(page) = walk::page(name, it).or_else(|| walk::desk(name, it)) {
        return Some(page);
    }
    let note = Problem {
        text: w::forgot_us_after(it, "today from 10:38 to\u{a0}10:52").into(),
        press: Press {
            text: w::OK.into(),
            act: Act::Sight,
            of: "read 7 mac".into(),
            ..Press::default()
        },
        ours: true,
        ..Problem::default()
    };
    // Nobody is paired any more, so the app opens there.
    if name == "forgot-us-last" {
        let (mut known, open) = walk::page("open-1", it)?;
        known.gone = Some(note);
        return Some((known, open));
    }
    let mut known = known();
    let line_on_top = |text: String, button: &str, act| {
        let press = Press {
            text: button.into(),
            act,
            ..Press::default()
        };
        Some(Problem {
            text: text.into(),
            press,
            ..Problem::default()
        })
    };
    let wrong = |title: &str, button: &str| {
        let act = if button.is_empty() {
            Act::None
        } else {
            Act::Choice
        };
        let press = Press {
            text: button.into(),
            act,
            main: true,
            ..Press::default()
        };
        Some(Problem {
            title: title.into(),
            press,
            ..Problem::default()
        })
    };
    let ours = |problem: Problem| {
        Some(Problem {
            ours: true,
            ..problem
        })
    };
    let mac = || Open::Device("mac".into());
    let keep =
        |known: &mut Known, ids: &[&str]| known.devices.retain(|d| ids.contains(&d.id.as_str()));
    let open = match name {
        "old-version" => {
            known.bar = line_on_top(w::OTHER_VERSION.into(), w::START_AGAIN, Act::Resume);
            Open::Map
        }
        "mac-asks" => {
            let (title, text) = w::why("no_permission")?;
            let problem = Problem {
                text: text.into(),
                ..wrong(title, w::TRY_AGAIN)?
            };
            known.devices[0].problem = Some(problem.clone());
            known.devices[0].stops = Some(problem);
            mac()
        }
        "both-differ" => {
            let place = w::PLACES[0];
            let mut problem = wrong(w::BOTH_DIFFER, &w::put_it(place))?;
            problem.text = w::differ_why(it, place, w::PLACES[1]).into();
            (problem.press.act, problem.press.of) = (Act::Place, "0".into());
            known.devices[0].problem = Some(problem.clone());
            known.devices[0].stops = Some(problem);
            mac()
        }
        "place-there" => {
            let place = w::PLACES[0];
            let mut offer = wrong(w::NO_PLACE, &w::put_it(place))?;
            offer.text = w::says_it_is(it, place).into();
            (offer.press.act, offer.press.of) = (Act::Place, "0".into());
            offer.press.main = false;
            keep(&mut known, &["mac", "phone"]);
            (known.devices[0].place, known.devices[0].offer) = (Place::Nowhere, Some(offer));
            mac()
        }
        "map-1" => {
            known.devices.clear();
            Open::Map
        }
        "map-2" => {
            keep(&mut known, &["mac", "phone"]);
            Open::Map
        }
        "map-3" => {
            keep(&mut known, &["mac", "imac", "phone", "old"]);
            Open::Map
        }
        "map-5" => Open::Map,
        "ready-about" => {
            known.ready = Some(vec![it.into()]);
            Open::Settings
        }
        // One may control it, and the desktop asks whether it may control another one.
        "ready-asks" => {
            known.ready = Some(vec![it.into()]);
            let (title, text) = w::why("portal_asks")?;
            let mut problem = wrong(title, "")?;
            problem.text = text.into();
            known.devices[0].problem = ours(problem);
            Open::Settings
        }
        "waits-at-edge" => {
            known.waits_at_edge = true;
            Open::Settings
        }
        "ready-nobody" => {
            known.ready = Some(Vec::new());
            Open::Settings
        }
        "moved" => {
            let was = known.devices.clone();
            known.devices[0].place = Place::Left;
            known.devices[1].place = Place::Right;
            let what = deskweave_ui::words::swapped("MacBook", "Studio iMac");
            known.undo = Some(Undo::Moved(what, was));
            Open::Map
        }
        "pointer-there" | "over-there" => {
            known.pointer = "mac".into();
            if name == "over-there" {
                mac()
            } else {
                Open::Map
            }
        }
        "driven" => {
            known.driven = "mac".into();
            known.devices[0].problem = wrong(w::DRIVEN, "");
            Open::Map
        }
        // This computer was pressed on that map.
        "driven-settings" => {
            known.driven = "mac".into();
            known.ready = Some(vec![it.into()]);
            let mut problem = wrong(w::DRIVEN, w::TURN_OFF)?;
            problem.text = w::DRIVEN_WAYLAND.into();
            problem.press.act = Act::Pause;
            known.devices[0].problem = Some(problem);
            Open::Settings
        }
        // Each is about this computer, so all that it may control say it.
        "scroll-lock" => {
            for device in known.devices.iter_mut().filter(|d| d.kind != Kind::Phone) {
                device.problem = ours(wrong(w::LOCKED, "")?);
            }
            Open::Map
        }
        "desktop-asks" => {
            keep(&mut known, &["mac", "phone"]);
            known.devices[0].problem = ours(wrong(w::why("portal_asks")?.0, "")?);
            Open::Map
        }
        // Something is wrong with every one of them.
        "notes" => {
            known.devices[0].problem = ours(wrong(w::why("portal_asks")?.0, "")?);
            known.devices[1].problem = wrong(w::why("raised")?.0, "");
            known.devices[2].problem = wrong(w::NO_MOUSE, "");
            known.devices[3].here = true;
            for (at, state) in [(3, Switch::Off), (4, Switch::Half)] {
                let choices = &mut known.devices[at].choices;
                choices.iter_mut().for_each(|c| c.1 = state);
            }
            Open::Map
        }
        "nobody" => {
            known.devices.iter_mut().for_each(|d| d.here = false);
            Open::Map
        }
        "device" => mac(),
        _ if name.starts_with("screen") => looks(&mut known, name, it),
        // It may type here, and has other keys.
        "device-keys" => {
            types_here(&mut known.devices[0]);
            mac()
        }
        "device-left" => Open::Device("imac".into()),
        "phone" => Open::Device("phone".into()),
        "messages" => {
            let phone = known.devices.iter_mut().find(|d| d.id == "phone")?;
            phone.message = Some(message(it));
            Open::Device("phone".into())
        }
        "message" => Open::Message(Message {
            typed: "Yes, at eight. I bring the cake, you bring the coffee, as we said.".into(),
            ..message(it)
        }),
        "message-away" => {
            known.devices.iter_mut().find(|d| d.id == "phone")?.here = false;
            Open::Message(Message {
                can_reply: false,
                ..message(it)
            })
        }
        "not-here" => Open::Device("kitchen".into()),
        "device-gone" => {
            (known.devices[0].here, known.devices[0].last) = (false, w::ago(0));
            known.devices[0].problem = Some(Problem {
                title: w::NO_ANSWER.into(),
                text: w::NO_ANSWER_WHY.into(),
                press: Press {
                    text: w::OK.into(),
                    main: true,
                    ..Press::default()
                },
                ..Problem::default()
            });
            mac()
        }
        "phone-gone" => {
            let phone = known.devices.iter_mut().find(|d| d.id == "phone")?;
            (phone.here, phone.last) = (false, w::ago(0));
            Open::Device("phone".into())
        }
        "no-network" | "no-network-device" => {
            known.no_network = true;
            for device in &mut known.devices {
                (device.here, device.last) = (false, w::ago(0));
            }
            if name == "no-network" {
                Open::Map
            } else {
                mac()
            }
        }
        "working" => {
            known.devices[0].choices[0].1 = Switch::Working;
            mac()
        }
        "half" => {
            known.devices[0].choices[0].1 = Switch::Half;
            mac()
        }
        "sending" => {
            known.sending = Some(sending(0.12));
            mac()
        }
        "coming" => {
            let files = vec![("3 of 12: IMG_2041.jpg".into(), Some(48_000_000))];
            known.sending = Some(Sending {
                files,
                incoming: true,
                // It could be a folder, and nobody knows that here.
                how: w::left(None, 7),
                ..sending(0.4)
            });
            mac()
        }
        "not-sent" => {
            let lines = [w::NOT_FINISHED, &w::so_far(1, 4, true)];
            known.early = vec![early("mac", lines, "breaks_off", 3, w::SEND_REST)];
            mac()
        }
        "not-sure" => {
            let lines = [w::NOT_FINISHED, w::in_doubt(0, 3, false)];
            known.early = vec![early("mac", lines, "unanswered", 3, w::SEND_AGAIN)];
            mac()
        }
        "away" => {
            gone(&mut known, 0);
            let lines = [w::DISCONNECTED, &w::waiting("", 2, 0)];
            known.early = vec![early("mac", lines, w::GOES_ON, 2, w::STOP)];
            mac()
        }
        "may-come" => {
            gone(&mut known, 0);
            let lines = [w::DISCONNECTED, &w::so_far(1, 3, true)];
            known.early = vec![early("mac", lines, w::MAY_COME, 0, "")];
            mac()
        }
        "not-got" => {
            let lines = [w::NOT_FINISHED, &w::so_far(1, 3, true)];
            known.early = vec![early("mac", lines, "disk_full", 0, "")];
            mac()
        }
        "map-sending" | "map-coming" | "map-to-phone" => {
            let to = if name == "map-to-phone" {
                "phone"
            } else {
                "mac"
            };
            let mut sending = sending(0.4);
            sending.to = to.into();
            if name == "map-coming" {
                (sending.incoming, sending.how) = (true, w::left(None, 7));
            }
            known.sending = Some(sending);
            Open::Map
        }
        "map-sending-folder" => {
            known.sending = Some(sending_a_folder(None, w::IS_COUNTING));
            Open::Map
        }
        "map-files-wait" => {
            gone(&mut known, 0);
            let folder = w::waiting("Holiday photos from the lake", 1, 1);
            let lines = [w::DISCONNECTED, &w::waiting("", 2, 0)];
            known.early = vec![
                early("mac", lines, w::GOES_ON, 2, w::STOP),
                Early {
                    is_folder: true,
                    ..early("imac", ["", &folder], "", 1, w::STOP)
                },
                early(
                    "kitchen",
                    [w::DISCONNECTED, &w::waiting("", 1, 0)],
                    "",
                    1,
                    w::STOP,
                ),
            ];
            Open::Map
        }
        "map-not-finished" => {
            let lines = [w::NOT_FINISHED, &w::so_far(1, 3, true)];
            let nothing = [w::NOT_FINISHED, &w::so_far(0, 1, true)];
            let doubt = [w::NOT_FINISHED, w::in_doubt(1, 3, false)];
            known.early = vec![
                early("mac", lines, "breaks_off", 2, w::SEND_REST),
                Early {
                    is_folder: true,
                    ..early("imac", nothing, "stopped_there", 1, w::SEND_AGAIN)
                },
                early("media", doubt, "unanswered", 2, w::SEND_AGAIN),
            ];
            Open::Map
        }
        "map-stopped" => {
            let lines = [w::STOPPED, &w::so_far(1, 3, true)];
            let doubt = [w::STOPPED, w::in_doubt(1, 3, true)];
            known.early = vec![
                early("mac", lines, "", 2, ""),
                early("media", doubt, "", 2, ""),
            ];
            Open::Map
        }
        "map-rest-may-come" => {
            gone(&mut known, 0);
            known.early = vec![
                early("mac", [w::DISCONNECTED, &w::so_far(1, 3, true)], "", 0, ""),
                early("imac", ["", &w::may_come(2)], "", 0, ""),
            ];
            Open::Map
        }
        "phone-not-finished" => {
            let lines = [w::NOT_FINISHED, w::in_doubt(1, 3, false)];
            known.early = vec![early("phone", lines, "broken_off", 2, w::SEND_AGAIN)];
            Open::Map
        }
        "map-files-arrived" | "map-files-sent" => {
            let went = |of, files, folders| {
                // A phone never says that it has a file.
                let is_there = name == "map-files-arrived" && of != "phone";
                Early {
                    done: Some(is_there),
                    is_folder: folders == 1,
                    ..early(of, ["", &w::arrived(files, folders, is_there)], "", 0, "")
                }
            };
            known.early = vec![went("mac", 3, 0), went("imac", 1, 1), went("phone", 1, 0)];
            Open::Map
        }
        "counting" => {
            known.sending = Some(sending_a_folder(None, w::IS_COUNTING));
            mac()
        }
        "saving" => {
            known.sending = Some(Sending {
                part: 0.9995,
                ..sending_a_folder(Some(2_400_000_000), w::IS_SAVING)
            });
            mac()
        }
        "empty-files" => {
            known.sending = Some(Sending {
                files: vec![("empty.txt".into(), Some(0)); 3],
                done: 2,
                part: 0.67,
                ..sending_a_folder(None, w::IS_MOVING)
            });
            mac()
        }
        "left-out" => {
            known.bar = line_on_top(w::sent_to(it, true, 3), "", Act::None);
            mac()
        }
        "folder-not-sent" => {
            let lines = [w::NOT_FINISHED, &w::so_far(0, 2, true)];
            known.early = vec![Early {
                files: sending_a_folder(None, "").files,
                ..early("mac", lines, "stopped_there", 0, w::SEND_AGAIN)
            }];
            mac()
        }
        "drag" | "drag-side" => {
            known.drag = Some("mac".into());
            if name == "drag" { Open::Map } else { mac() }
        }
        "drag-to-nobody" => {
            known.drag = Some(String::new());
            known.bar = line_on_top(w::DROP_ON.into(), "", Act::None);
            Open::Map
        }
        "no-folders" => {
            let (what, why) = w::why("is_folder")?;
            known.bar = line_on_top(format!("{what}. {why}"), "", Act::None);
            Open::Device("phone".into())
        }
        "copied" => {
            known.devices[0].copied = vec![Line {
                name: w::TEXT.into(),
                text: "The meeting moves to Thursday, 14:30, in the small room. \
                    https://example.org/a-very-long-address-without-any-place-to-break-it/2026/12"
                    .into(),
                kind: LineKind::Button,
                press: Press {
                    text: w::HIDE.into(),
                    act: Act::Copied,
                    ..Press::default()
                },
                ..Line::default()
            }];
            mac()
        }
        "picture" | "picture-tall" | "picture-tiny" | "picture-unseen" => {
            known.devices[0].copied = vec![Line {
                name: w::PICTURE.into(),
                text: "just now".into(),
                ..Line::default()
            }];
            let (width, height) = match name {
                "picture" => (1200, 700),
                "picture-tall" => (300, 2400),
                "picture-tiny" => (12, 5),
                _ => return Some((known, mac())),
            };
            let file = a_picture(width, height);
            // As large as it can be in the smallest side.
            let small = deskweave_ui::picture::small(&file[..], (266, 165));
            known.picture = slint::Image::from_rgb8(small.expect("it is whole"));
            mac()
        }
        "received" | "arrived" => {
            let line = |icon: &str, name: &str, text: String| Line {
                icon: icon.into(),
                name: name.into(),
                text: text.into(),
                kind: LineKind::Button,
                press: Press {
                    text: deskweave_ui::words::SHOW.into(),
                    act: Act::Reveal,
                    of: name.into(),
                    ..Press::default()
                },
                ..Line::default()
            };
            known.devices[0].received = vec![
                line(
                    "files",
                    "Invoice March.pdf",
                    w::came(false, 1, 0, "1.2 MB", "just now"),
                ),
                line(
                    "folder",
                    "site.old",
                    w::came(true, 1, 0, "3.1 MB", "7 minutes ago"),
                ),
                line(
                    "files",
                    "IMG_2041.jpg",
                    w::came(false, 12, 3, "48.0 MB", "2 hours ago"),
                ),
            ];
            if name == "arrived" {
                known.devices[0].arrived = vec![known.devices[0].received.remove(0)];
                known.devices[0].came = w::arrived(1, 0, true);
                known.devices[0].landed = Some(Landed {
                    line: w::landed(1, 0, "Downloads"),
                    press: known.devices[0].arrived[0].press.clone(),
                    ..Landed::default()
                });
            }
            mac()
        }
        "map-arrived" => {
            known.devices[0].came = w::arrived(3, 0, true);
            known.devices[0].landed = Some(Landed {
                line: w::landed(3, 0, "Downloads"),
                press: Press {
                    text: w::SHOW.into(),
                    act: Act::Reveal,
                    of: "Invoice March.pdf".into(),
                    ..Press::default()
                },
                ..Landed::default()
            });
            Open::Map
        }
        "problem" => {
            known.devices[0].choices[0].1 = Switch::Off;
            known.devices[0].emergency = true;
            mac()
        }
        "nothing-on" => {
            known.devices[0]
                .choices
                .iter_mut()
                .for_each(|c| c.1 = Switch::Off);
            mac()
        }
        "paused" | "paused-device" => {
            known.paused = true;
            // As from the daemon: nobody may send files then.
            known.devices.iter_mut().for_each(|d| d.saves.clear());
            if name == "paused" { Open::Map } else { mac() }
        }
        "settings" => Open::Settings,
        "settings-files" => {
            known.files_move = true;
            Open::Settings
        }
        "login-line" | "login-line-copied" => {
            known.login_line = Some(LoginLine {
                desktop: "Hyprland",
                line: Some("exec-once = deskweaved".into()),
                copied: name == "login-line-copied",
            });
            Open::Settings
        }
        "login-step" => {
            known.bar = line_on_top(w::ONE_MORE_STEP.into(), w::OK, Act::None);
            Open::Map
        }
        "no-panel" => {
            known.no_panel = true;
            Open::Settings
        }
        "keys" => Open::Keys,
        "edit" => Open::Edit("mac".into()),
        "edit-computer" => {
            known.devices[0].own_tone = true;
            Open::Edit("mac".into())
        }
        "forget" => Open::Forget("mac".into()),
        "forgot-us" => {
            known.devices.remove(0);
            known.gone = Some(note);
            Open::Map
        }
        "forgotten" => {
            known.undo = Some(Undo::Forgot(Box::new(known.devices.remove(0))));
            Open::Map
        }
        _ => return None,
    };
    Some((known, open))
}

/// A PNG with something to recognise: a coloured field with a frame, and lines on it as of a text. The lower right
/// is see-through.
pub fn a_picture(width: u32, height: u32) -> Vec<u8> {
    let mut file = Vec::new();
    let mut png = png::Encoder::new(&mut file, width, height);
    png.set_color(png::ColorType::Rgba);
    png.set_depth(png::BitDepth::Eight);
    let pixel = |x: u32, y: u32| {
        let (across, down) = (x * 100 / width, y * 100 / height);
        let edge = (width.min(height) / 40).max(1);
        let is_frame = x < edge || y < edge || x + edge >= width || y + edge >= height;
        let is_line = down % 12 > 7 && (10..80 - down % 7 * 4).contains(&across);
        match () {
            () if is_frame => [30, 60, 90, 255],
            () if across > 70 && down > 70 => [0, 0, 0, 0],
            () if is_line => [255, 255, 255, 255],
            () => [40 + across as u8, 120, 190 - down as u8, 255],
        }
    };
    let pixels: Vec<u8> = (0..height)
        .flat_map(|y| (0..width).flat_map(move |x| pixel(x, y)))
        .collect();
    let mut writer = png.write_header().expect("a header");
    writer.write_image_data(&pixels).expect("written");
    writer.finish().expect("written");
    file
}

/// A window that is only calculated, with real letters. The short start functions of the testing
/// backend use made-up sizes for them.
pub fn without_a_display() {
    let options = i_slint_backend_testing::TestingBackendOptions {
        mock_time: true,
        renderer_name: Some("software".into()),
        ..Default::default()
    };
    let backend = i_slint_backend_testing::TestingBackend::new(options);
    i_slint_core::platform::set_platform(Box::new(backend)).expect("nothing was started before");
}

pub fn picture(app: &deskweave_ui::App, file: &str) -> Result<(), Box<dyn std::error::Error>> {
    use slint::ComponentHandle;
    write(&app.window().take_snapshot()?, file)
}

pub fn write(
    shot: &slint::SharedPixelBuffer<slint::Rgba8Pixel>,
    file: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut png = png::Encoder::new(std::fs::File::create(file)?, shot.width(), shot.height());
    png.set_color(png::ColorType::Rgba);
    png.set_depth(png::BitDepth::Eight);
    png.write_header()?.write_image_data(shot.as_bytes())?;
    Ok(())
}
