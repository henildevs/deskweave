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
            ("be-controlled", Off),
        ],
        added: "on 3 May".into(),
        ..Device::default()
    };
    Known {
        name: "This computer".into(),
        address: "192.168.1.14".into(),
        folder: "Downloads".into(),
        controls: true,
        at_login: Some(true),
        icon: Some(true),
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

pub fn other() -> Other {
    Other {
        id: "mac".into(),
        name: "MacBook".into(),
        tone: Tone::Coral,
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
        files: files.map(|(name, size)| (name.into(), size)).into(),
        part,
        incoming: false,
        how: deskweave_ui::words::left(((1.0 - part) * 11.0).ceil() as u64),
    }
}

pub const NAMES: &[&str] = &[
    "looking",
    "found",
    "not-found",
    "code",
    "waiting",
    "what",
    "there",
    "try",
    "worked",
    "differs",
    "add",
    "phone-steps",
    "map-1",
    "map-2",
    "map-3",
    "map-5",
    "moved",
    "pointer-there",
    "nobody",
    "device",
    "device-left",
    "phone",
    "not-here",
    "working",
    "half",
    "over-there",
    "sending",
    "coming",
    "not-sent",
    "received",
    "copied",
    "problem",
    "nothing-on",
    "paused",
    "paused-device",
    "settings",
    "keys",
    "edit",
    "forget",
    "forgotten",
];

pub fn situation(name: &str) -> Option<(Known, Open)> {
    let mut known = known();
    let mac = || Open::Device("mac".into());
    let keep =
        |known: &mut Known, ids: &[&str]| known.devices.retain(|d| ids.contains(&d.id.as_str()));
    let open = match name {
        "looking" => Open::Pair(Step::Looking),
        "found" => Open::Pair(Step::Found(other())),
        "not-found" => {
            use deskweave_ui::words as w;
            let (what, why) = (w::NOTHING.into(), w::NOTHING_WHY.into());
            Open::Pair(Step::Stopped(
                Default::default(),
                what,
                why,
                Some("".into()),
            ))
        }
        "code" => Open::Pair(Step::Code(other(), "9B4F".into(), "21C7".into())),
        "waiting" => Open::Pair(Step::Waiting(other(), 0.7)),
        "what" => Open::Pair(Step::What(other())),
        "there" => Open::Pair(Step::There(other())),
        "try" => Open::Pair(Step::Try(other())),
        "worked" => Open::Pair(Step::Worked(other())),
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
        "nobody" => {
            known.devices.iter_mut().for_each(|d| d.here = false);
            Open::Map
        }
        "device" => mac(),
        "device-left" => Open::Device("imac".into()),
        "phone" => Open::Device("phone".into()),
        "not-here" => Open::Device("kitchen".into()),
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
            let files = vec![("3 of 12: IMG_2041.jpg".into(), "48 MB".into())];
            known.sending = Some(Sending {
                files,
                incoming: true,
                ..sending(0.4)
            });
            mac()
        }
        "not-sent" => {
            known.rest = vec![sending(0.0)];
            mac()
        }
        "copied" => {
            use deskweave_ui::words as w;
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
        "received" => {
            let line = |name: &str, text: String| Line {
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
                    "Invoice March.pdf",
                    deskweave_ui::words::came(1, "1.2 MB", "just now"),
                ),
                line(
                    "IMG_2041.jpg",
                    deskweave_ui::words::came(12, "48.0 MB", "2 hours ago"),
                ),
            ];
            mac()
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
            if name == "paused" { Open::Map } else { mac() }
        }
        "settings" => Open::Settings,
        "keys" => Open::Keys,
        "edit" => Open::Edit("mac".into()),
        "forget" => Open::Forget("mac".into()),
        "forgotten" => {
            known.undo = Some(Undo::Forgot(Box::new(known.devices.remove(0))));
            Open::Map
        }
        _ => return None,
    };
    Some((known, open))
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
