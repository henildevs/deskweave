// SPDX-License-Identifier: GPL-3.0-only
//! Made-up devices, and each situation of the window with them: for the example and the tests.
use deskweave_ui::state::*;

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

pub fn other() -> Other {
    Other {
        id: "mac".into(),
        name: "MacBook".into(),
        tone: Tone::Coral,
    }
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
        files: files.map(|(name, size)| (name.into(), Some(size))).into(),
        part,
        how: deskweave_ui::words::left(((1.0 - part) * 11.0).ceil() as u64),
        ..Sending::default()
    }
}

/// The MacBook sees this screen, or the other way round.
fn looks(known: &mut Known, name: &str, it: &str) -> Open {
    use deskweave_ui::words as w;
    let device = &mut known.devices[0];
    (device.other_system, device.always_sees) = (true, name == "screen-always");
    let rights = ["screen-show", "screen-look"].map(|word| (word, Switch::On));
    device.choices.extend(rights);
    let sight = |shows, stage| {
        Some(Sight {
            number: 7,
            device: "mac".into(),
            shows,
            stage,
            since: "10:38".into(),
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
        "screen" | "screen-always" => {}
        "screen-asks" => known.sight = sight(false, Stage::Asks),
        "screen-looks" => known.sight = sight(false, Stage::On),
        "screen-question" => known.sight = sight(true, Stage::Asks),
        "screen-no" => known.ended = ended("no"),
        "screen-permission" => known.ended = ended("permission"),
        "screen-locked" => known.ended = ended("locked"),
        _ => known.sight = sight(true, Stage::On),
    }
    match name {
        "screen-seen-map" | "screen-question" => Open::Map,
        "screen-seen-settings" => Open::Settings,
        "screen-seen-pair" => Open::Pair(Step::Add),
        _ => Open::Device("mac".into()),
    }
}

/// A folder and a file behind it. `size`: it is counted.
fn sending_a_folder(size: Option<u64>, how: &str) -> Sending {
    Sending {
        to: "mac".into(),
        files: vec![
            ("Holiday photos".into(), size),
            ("Invoice March.pdf".into(), Some(1_200_000)),
        ],
        how: how.into(),
        ..Sending::default()
    }
}

pub const NAMES: &[&str] = &[
    "looking",
    "found",
    "not-found",
    "port-taken",
    "typed",
    "no-answer",
    "clocks",
    "refused",
    "asked",
    "asked-typing",
    "another-there",
    "another-clock",
    "old-version",
    "code",
    "waiting",
    "what",
    "what-asks",
    "what-asks-gnome",
    "where",
    "where-taken",
    "where-asks",
    "there",
    "try",
    "try-refused",
    "worked-driven",
    "worked-driven-wayland",
    "try-older",
    "try-differ",
    "worked",
    "back",
    "differs",
    "add",
    "phone-steps",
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
    "gone",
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
    "place-there",
    "nothing-on",
    "paused",
    "paused-device",
    "settings",
    "no-panel",
    "keys",
    "edit",
    "edit-computer",
    "forget",
    "forgotten",
    "screen",
    "screen-asks",
    "screen-question",
    "screen-seen",
    "screen-seen-map",
    "screen-seen-settings",
    "screen-seen-pair",
    "screen-sign",
    "screen-leaves",
    "screen-looks",
    "screen-no",
    "screen-permission",
    "screen-locked",
    "screen-always",
];

pub fn situation(name: &str) -> Option<(Known, Open)> {
    situation_with(name, "MacBook")
}

/// `it`: the name in the sentences that the program makes itself.
pub fn situation_with(name: &str, it: &str) -> Option<(Known, Open)> {
    use deskweave_ui::words as w;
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
    let not_found = |(what, why): (&str, &str), typed: &str| {
        let typed = Some(typed.into());
        Open::Pair(Step::Stopped(
            Other::default(),
            what.into(),
            why.into(),
            typed,
        ))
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
    let why = w::nothing_why(name == "port-taken");
    let nothing = (w::NOTHING, why.as_str());
    let mac = || Open::Device("mac".into());
    let known_word = |word: &str, button: &str| {
        let (title, text) = w::why(word).expect("a word of the service");
        Problem {
            text: text.into(),
            ours: true,
            ..wrong(title, button).expect("a problem")
        }
    };
    let keep =
        |known: &mut Known, ids: &[&str]| known.devices.retain(|d| ids.contains(&d.id.as_str()));
    let open = match name {
        "looking" => Open::Pair(Step::Looking),
        "found" => Open::Pair(Step::Found(other())),
        "not-found" | "port-taken" => not_found(nothing, ""),
        "typed" => not_found(nothing, "studio-computer.example.org:17160"),
        "no-answer" => not_found(w::why("no_answer")?, "192.168.178.140:1716"),
        "clocks" => not_found(w::why("clock")?, ""),
        "refused" => {
            let why = w::NO_YES_WHY.into();
            Open::Pair(Step::Stopped(other(), w::no_yes(it), why, None))
        }
        "asked" => {
            known.bar = line_on_top(w::wants(it), w::SEE_IT, Act::Look);
            Open::Settings
        }
        "asked-typing" => {
            known.bar = line_on_top(w::wants(it), w::SEE_IT, Act::Look);
            not_found(nothing, "")
        }
        "another-there" => {
            known.bar = line_on_top(w::is_there(it), w::SEE_IT, Act::Look);
            not_found(nothing, "")
        }
        "another-clock" => {
            known.bar = line_on_top(w::other_clock(it), w::SEE_IT, Act::Look);
            not_found(nothing, "")
        }
        "old-version" => {
            known.bar = line_on_top(w::OTHER_VERSION.into(), w::START_AGAIN, Act::Resume);
            Open::Map
        }
        "code" => Open::Pair(Step::Code(other(), "9B4F".into(), "21C7".into(), 1.0)),
        "waiting" => Open::Pair(Step::Waiting(other(), 0.7)),
        "what" => Open::Pair(Step::What(other())),
        // The desktop of this computer wants a yes for it.
        "what-asks" | "what-asks-gnome" => {
            let desktop = if name == "what-asks" { "KDE" } else { "GNOME" };
            known.asks = Asks::Desktop(w::yes_on(desktop, "en_US.UTF-8"));
            Open::Pair(Step::What(other()))
        }
        "where" | "where-taken" | "where-asks" => {
            // The first computer, or one more.
            if name != "where-taken" {
                known.devices.retain(|d| d.id == "mac");
            }
            known.devices[0].place = Place::Nowhere;
            if name == "where-asks" {
                known.devices[0].stops = Some(known_word("portal_asks", ""));
            }
            Open::Pair(Step::Where(other()))
        }
        "there" => {
            // All is on here, and still off there.
            for choice in &mut known.devices[0].choices {
                choice.1 = Switch::Half;
            }
            Open::Pair(Step::There(other()))
        }
        "try" => Open::Pair(Step::Try(other())),
        "try-refused" => {
            known.devices[0].stops = Some(known_word("portal_refused", w::ASK_AGAIN));
            Open::Pair(Step::Try(other()))
        }
        "worked-driven" | "worked-driven-wayland" => {
            known.driven = "mac".into();
            let mut problem = wrong(w::DRIVEN, "")?;
            problem.text = w::DRIVEN_WHY.into();
            if name == "worked-driven-wayland" {
                problem.text = w::DRIVEN_WAYLAND.into();
                problem.press.text = w::TURN_OFF.into();
                problem.press.act = Act::Pause;
            }
            known.devices[0].stops = Some(problem);
            known.at_login = Some(false);
            types_here(&mut known.devices[0]);
            Open::Pair(Step::Worked(other()))
        }
        "try-older" => {
            known.devices[0].older = true;
            Open::Pair(Step::Try(other()))
        }
        "try-differ" | "both-differ" => {
            let place = w::PLACES[0];
            let mut problem = wrong(w::BOTH_DIFFER, &w::put_it(place))?;
            problem.text = w::differ_why(it, place, w::PLACES[1]).into();
            (problem.press.act, problem.press.of) = (Act::Place, "0".into());
            known.devices[0].problem = Some(problem.clone());
            known.devices[0].stops = Some(problem);
            match name {
                "both-differ" => mac(),
                _ => Open::Pair(Step::Try(other())),
            }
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
        "worked" | "back" => {
            known.at_login = Some(false);
            types_here(&mut known.devices[0]);
            if name == "worked" {
                known.pointer = other().id;
            }
            Open::Pair(Step::Worked(other()))
        }
        "differs" => Open::Pair(Step::Differs(other(), true)),
        "add" => Open::Pair(Step::Add),
        "phone-steps" => Open::Pair(Step::PhoneSteps),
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
        "gone" => {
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
                ..sending(0.4)
            });
            mac()
        }
        "not-sent" => {
            known.rest = vec![Sending {
                how: w::not_sent(3),
                ..sending(0.0)
            }];
            mac()
        }
        "not-sure" => {
            let [title, body] = w::why("unanswered").map_or([""; 2], |why| [why.0, why.1]);
            known.bar = line_on_top(format!("{title}. {body}"), "", Act::None);
            known.rest = vec![Sending {
                how: w::may_be_missing(3),
                ..sending(0.0)
            }];
            mac()
        }
        "away" => {
            known.sending = Some(Sending {
                done: 1,
                how: w::IS_AWAY.into(),
                ..sending(0.4)
            });
            mac()
        }
        "may-come" => {
            let text = format!("{} {}", w::not_all_from(it, None), w::MAY_COME);
            known.bar = line_on_top(text, w::STOP, Act::Stop);
            mac()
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
            known.bar = line_on_top(w::STOPPED.into(), "", Act::None);
            known.rest = vec![sending_a_folder(None, &w::not_sent(2))];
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
            }
            mac()
        }
        "map-arrived" => {
            known.devices[0].came = w::arrived(3, 0);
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
