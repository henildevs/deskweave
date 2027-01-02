// SPDX-License-Identifier: GPL-3.0-only
//! What a press, a key and a hand do in each situation, and that everything the state says is really
//! there. The other drawn tests search for parts by name; here a part that is not found is a failure.
#[allow(dead_code)] // the example and `drawn.rs` use the rest of it
mod made_up;
mod measure;

use deskweave_ui::state::{COLOURS, Known, Open, View, view};
use deskweave_ui::words::{ICON, ICON_BROKE, JUST_CONNECTED, NO_PANEL};
use deskweave_ui::{
    Act, App, Course, Do, Frame, Kind, LineKind, Look, Page, Place, Switch, Theme, Tone, frame,
    show, window,
};
use i_slint_backend_testing::mock_elapsed_time;
use measure::{Case, Rect, SIZES, contrast, near, open, open_this, words_in};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{
    Color, ComponentHandle, LogicalPosition, Model, PhysicalSize, Rgb8Pixel, Rgba8Pixel,
    SharedPixelBuffer, SharedString,
};
use std::{cell::RefCell, collections::HashSet, rc::Rc, time::Duration};

/// High enough that no side has to scroll.
const HIGH: (u32, u32) = (1060, 1000);

fn each(sizes: &[(u32, u32)], check: impl Fn(&Case)) {
    for name in made_up::NAMES {
        for size in sizes {
            check(&open(name, Theme::Light, *size));
        }
    }
}

impl Case {
    /// What can be pressed and has words on it.
    fn buttons(&self) -> Vec<(String, Rect)> {
        let lists: Vec<_> = self
            .any("Choice")
            .iter()
            .map(|e| e.absolute_position())
            .collect();
        self.on_top("Pressable")
            .iter()
            .filter(|e| !lists.contains(&e.absolute_position()))
            .filter_map(|e| Some((words_in(e)?, Rect::of(e))))
            .collect()
    }
    /// The colours to choose from.
    fn dots(&self) -> Vec<Rect> {
        let mut dots: Vec<_> = self.any("Pressable").iter().map(Rect::of).collect();
        dots.retain(|r| near(r.right - r.x, 28.0) && near(r.bottom - r.y, 28.0));
        dots.sort_by(|a, b| a.x.total_cmp(&b.x));
        dots
    }
    fn draw(&self) -> Picture {
        Picture(self.app.window().take_snapshot().unwrap())
    }
    /// A question stands over the page, and nothing else can be reached.
    fn asks(&self) -> bool {
        !self.view.question.title.is_empty()
    }
    /// What lies below such a window is not found.
    fn scrolls(&self) -> bool {
        self.h < HIGH.1 as f32 && self.view.page == Page::Side
    }
}

struct Picture(SharedPixelBuffer<Rgba8Pixel>);

impl Picture {
    fn at(&self, x: f32, y: f32) -> [u8; 3] {
        let p = self.0.as_slice()[y as usize * self.0.width() as usize + x as usize];
        [p.r, p.g, p.b]
    }
    /// How many pixels are to be told from those in the other picture.
    fn differs(&self, o: &Self) -> usize {
        let all = self.0.as_slice().iter().zip(o.0.as_slice());
        all.filter(|(a, b)| a != b && contrast([a.r, a.g, a.b], [b.r, b.g, b.b]) > 1.5)
            .count()
    }
    /// What lies around all pixels that are others. Nothing is one whose left edge is right of its right one.
    fn where_it_differs(&self, o: &Self) -> Rect {
        let wide = self.0.width() as usize;
        let all = self.0.as_slice().iter().zip(o.0.as_slice()).enumerate();
        let nothing = Rect {
            x: f32::MAX,
            y: f32::MAX,
            right: 0.0,
            bottom: 0.0,
        };
        all.filter(|(_, (a, b))| a != b).fold(nothing, |r, (i, _)| {
            let (x, y) = ((i % wide) as f32, (i / wide) as f32);
            Rect {
                x: r.x.min(x),
                y: r.y.min(y),
                right: r.right.max(x + 1.0),
                bottom: r.bottom.max(y + 1.0),
            }
        })
    }
}

fn rgb(c: Color) -> [u8; 3] {
    [c.red(), c.green(), c.blue()]
}

/// Every button with words, and what it says when it is pressed. Written out, because whoever mixes up
/// two of them in `state.rs` would else change the test with it: "No" must never accept a stranger.
const BUTTONS: &[(&str, &[(&str, &str)])] = &[
    ("first-mac", &[("Go on", "Walk start")]),
    ("first-windows", &[("Go on", "Walk start")]),
    ("open-1", &[]),
    ("open-2", &[("It is open there", "Walk nothing")]),
    ("open-3", &[("Back", "Walk back")]),
    ("open-left", &[("Show MacBook again", "Walk again mac")]),
    (
        "open-left-4",
        &[
            ("Show MacBook again", "Walk again 0"),
            ("Show MacBook again", "Walk again 1"),
            ("Show MacBook again", "Walk again 2"),
            ("Show MacBook again", "Walk again 3"),
            ("It is open there", "Walk nothing"),
            ("Back", "Walk back"),
        ],
    ),
    ("open-old", &[("Start again", "Resume ")]),
    ("open-updated", &[]),
    ("open-off", &[("Turn on again", "Resume ")]),
    ("open-unread", &[("Start again", "Resume ")]),
    ("open-unread-long", &[("Start again", "Resume ")]),
    ("offline-unread", &[("Start again", "Resume ")]),
    ("code-shows", &[("Not this one", "Walk aside")]),
    (
        "code-types",
        &[
            ("Show it here", "Walk show"),
            ("Not this one", "Walk aside"),
        ],
    ),
    (
        "code-types-2",
        &[
            ("Show it here", "Walk show"),
            ("Not this one", "Walk aside"),
        ],
    ),
    (
        "code-wrong",
        &[
            ("Show it here", "Walk show"),
            ("Not this one", "Walk aside"),
        ],
    ),
    (
        "code-busy",
        &[
            ("Show it here", "Walk show"),
            ("Not this one", "Walk aside"),
        ],
    ),
    (
        "code-wrong-3-shows",
        &[("New number", "Walk new"), ("Not this one", "Walk aside")],
    ),
    ("code-wrong-3-types", &[("Not this one", "Walk aside")]),
    (
        "share-1",
        &[
            ("Mouse and keyboard", "Walk thing control"),
            ("Screen", "Walk thing screen"),
            ("Clipboard", "Walk thing clipboard"),
            ("Files", "Walk thing files"),
            ("Share all", "Walk all"),
            ("Not now", "Walk later"),
        ],
    ),
    (
        "share-2",
        &[
            ("Mouse and keyboard", "Walk thing control"),
            ("Screen", "Walk thing screen"),
            ("Clipboard", "Walk thing clipboard"),
            ("Files", "Walk thing files"),
            ("Go on", "Walk share"),
        ],
    ),
    (
        "share-3",
        &[
            ("Mouse and keyboard", "Walk thing control"),
            ("Screen", "Walk thing screen"),
            ("Clipboard", "Walk thing clipboard"),
            ("Files", "Walk thing files"),
            ("Go on", "Walk share"),
        ],
    ),
    (
        "share-4",
        &[
            ("Mouse and keyboard", "Walk thing control"),
            ("Screen", "Walk thing screen"),
            ("Clipboard", "Walk thing clipboard"),
            ("Files", "Walk thing files"),
            ("Go on", "Walk share"),
        ],
    ),
    (
        "share-locked",
        &[
            ("Mouse and keyboard", "Walk thing control"),
            ("Screen", "Walk thing screen"),
            ("Clipboard", "Walk thing clipboard"),
            ("Files", ""),
            ("Go on", "Walk share"),
        ],
    ),
    ("share-waits", &[("Choose here", "Walk take")]),
    (
        "allow",
        &[
            ("Open System Settings", "Walk system"),
            ("Back", "Walk back"),
        ],
    ),
    ("allow-waits", &[]),
    (
        "stands-1",
        &[
            ("Above", "Walk side 2"),
            ("Left", "Walk side 0"),
            ("MacBook", ""),
            ("Right", "Walk side 1"),
            ("Below", "Walk side 3"),
        ],
    ),
    (
        "stands-2",
        &[
            ("Above", "Walk side 2"),
            ("Home PC", "Walk side 0"),
            ("MacBook", ""),
            ("Right", "Walk side 1"),
            ("Below", "Walk side 3"),
            ("Go on", "Walk side"),
        ],
    ),
    ("stands-waits", &[("Choose here", "Walk take")]),
    (
        "stands-more-1",
        &[
            ("Above", "Walk side 2"),
            ("Left", "Walk side 0"),
            ("Home PC", ""),
            ("MacBook", ""),
            ("Below", "Walk side 3"),
        ],
    ),
    (
        "stands-more-2",
        &[
            ("Above", "Walk side 2"),
            ("Laptop", "Walk side 0"),
            ("Home PC", ""),
            ("MacBook", ""),
            ("Below", "Walk side 3"),
            ("Go on", "Walk side"),
        ],
    ),
    (
        "stands-full",
        &[
            ("Media PC", ""),
            ("Studio PC", ""),
            ("Home PC", ""),
            ("MacBook", ""),
            ("Old laptop", ""),
            ("Go on", "Walk without"),
        ],
    ),
    (
        "stands-taken-1",
        &[
            ("Above", ""),
            ("Left", "Walk side 0"),
            ("Home PC", ""),
            ("MacBook", ""),
            ("Below", "Walk side 3"),
        ],
    ),
    (
        "stands-taken-2",
        &[
            ("Above", "Walk side 2"),
            ("Left", ""),
            ("Home PC", ""),
            ("MacBook", ""),
            ("Below", ""),
        ],
    ),
    (
        "stands-none",
        &[
            ("Above", ""),
            ("Left", ""),
            ("Home PC", ""),
            ("MacBook", ""),
            ("Below", ""),
            ("Go on", "Walk without"),
        ],
    ),
    (
        "linux-gnome",
        &[("Go on", "Walk system"), ("Back", "Walk back")],
    ),
    (
        "linux-kde",
        &[("Go on", "Walk system"), ("Back", "Walk back")],
    ),
    (
        "linux-more-gnome",
        &[("Go on", "Walk system"), ("Back", "Walk back")],
    ),
    (
        "linux-more-kde",
        &[("Go on", "Walk system"), ("Back", "Walk back")],
    ),
    (
        "linux-no",
        &[("Ask again", "Walk system"), ("Back", "Walk back")],
    ),
    ("linux-waits", &[]),
    ("linux-waits-late", &[("Later", "Walk done")]),
    ("go-1", &[("Back", "Walk stands")]),
    ("go-one-way", &[("Back", "Walk stands")]),
    (
        "go-late",
        &[
            ("Choose the side again", "Walk stands"),
            ("Later", "Walk later"),
        ],
    ),
    (
        "go-late-why",
        &[("Back", "Walk stands"), ("Later", "Walk later")],
    ),
    (
        "go-clash",
        &[("Choose the side", "Walk stands"), ("Later", "Walk later")],
    ),
    ("back-waits", &[]),
    ("done-1", &[]),
    ("done-2", &[]),
    (
        "back-1",
        &[("Done", "Walk done"), ("Change", "Walk change")],
    ),
    (
        "back-one-way",
        &[("Done", "Walk done"), ("Change", "Walk change")],
    ),
    (
        "without-1",
        &[("Done", "Walk done"), ("Change", "Walk change")],
    ),
    (
        "without-2",
        &[("Done", "Walk done"), ("Change", "Walk change")],
    ),
    (
        "none-windows",
        &[
            ("Open the firewall settings", "Walk system"),
            ("Connect by address", "Walk address"),
            ("Back", "Walk back"),
        ],
    ),
    (
        "none-mac",
        &[
            ("Open System Settings", "Walk system"),
            ("Connect by address", "Walk address"),
            ("Back", "Walk back"),
        ],
    ),
    (
        "none-linux",
        &[
            ("Connect by address", "Walk address"),
            ("Back", "Walk back"),
        ],
    ),
    (
        "address-1",
        &[("Connect", "Walk call "), ("Back", "Walk nothing")],
    ),
    (
        "address-2",
        &[
            ("Connect", "Walk call 192.168.1.42"),
            ("Back", "Walk nothing"),
        ],
    ),
    ("offline", &[]),
    (
        "many",
        &[
            ("Home PC", "Walk one mac"),
            ("Studio PC", "Walk one studio"),
            ("Show it here", "Walk show"),
        ],
    ),
    ("gone", &[("Back", "Walk back")]),
    (
        "many-same",
        &[
            ("Home PC", "Walk one 0"),
            ("Home PC", "Walk one 1"),
            ("Home PC", "Walk one 2"),
            ("Home PC", "Walk one 3"),
            ("Home PC", "Walk one 4"),
            ("Show it here", "Walk show"),
        ],
    ),
    (
        "many-5",
        &[
            ("Reading room PC", "Walk one 1"),
            ("Workshop laptop", "Walk one 2"),
            ("Kitchen Desktop", "Walk one 3"),
            ("Media room Mini", "Walk one 4"),
            ("Sewing room Mac", "Walk one 5"),
            ("Show it here", "Walk show"),
        ],
    ),
    ("unheard", &[("Close", "Walk done")]),
    ("unfinished", &[("Choose again", "Walk change")]),
    ("seen", &[("Stop it", "Walk unseen"), ("Back", "Walk back")]),
    ("desk-1", &[("Yes", "Login yes"), ("No", "Login no")]),
    ("desk-nothing", &[("Choose", "Open mac")]),
    ("desk-waits", &[("Go on", "Allow mac")]),
    ("desk-offer", &[("Connect Laptop", "Add ")]),
    ("desk-offer-long", &[("Connect one more", "Add ")]),
    (
        "desk-offer-line",
        &[
            ("Connect Laptop", "Add "),
            ("Yes", "Login yes"),
            ("No", "Login no"),
        ],
    ),
    (
        "desk-offer-nothing",
        &[("Connect Laptop", "Add "), ("Choose", "Open mac")],
    ),
    ("old-version", &[("Start again", "Resume ")]),
    ("map-1", &[("Connect a computer", "Add ")]),
    ("map-2", &[]),
    ("map-3", &[]),
    ("map-5", &[]),
    ("map-arrived", &[("Show", "Reveal Invoice March.pdf")]),
    ("moved", &[("Undo", "Undo ")]),
    ("forgotten", &[("Undo", "Undo ")]),
    ("forgot-us", &[("OK", "Sight read 7 mac")]),
    ("forgot-us-last", &[("OK", "Sight read 7 mac")]),
    (
        "screen",
        &[
            ALL,
            SEND,
            FOLDER,
            ("See its screen", "Sight ask"),
            OPEN,
            FORGET,
        ],
    ),
    (
        "screen-asks",
        &[
            ALL,
            ("Cancel", "Sight close 7 mac"),
            SEND,
            FOLDER,
            OPEN,
            FORGET,
        ],
    ),
    (
        "screen-question",
        &[
            ("Once", "Sight once 7 mac"),
            ("Always", "Sight always 7 mac"),
            ("No", "Sight no 7 mac"),
        ],
    ),
    (
        "screen-seen",
        &[
            STOP,
            STOP,
            ("Ask first", "Sight forget"),
            ALL,
            SEND,
            FOLDER,
            OPEN,
            FORGET,
        ],
    ),
    ("screen-seen-map", &[STOP]),
    ("screen-asks-map", &[("Cancel", "Sight close 7 mac")]),
    ("screen-seen-three", &[STOP]),
    (
        "screen-seen-settings",
        &[
            STOP,
            ALL,
            ("Change", "Folder "),
            ("Turn off", "Pause "),
            ("Quit", "Quit "),
            ("Done", "Map "),
            ("Keys and help", "Keys "),
        ],
    ),
    ("screen-seen-pair", &[STOP]),
    (
        "screen-sign",
        &[STOP, STOP, ALL, SEND, FOLDER, OPEN, FORGET],
    ),
    (
        "screen-leaves",
        &[("Close it", "Close "), ("Leave it open", "Sight stay")],
    ),
    (
        "screen-looks",
        &[
            ALL,
            ("Close", "Sight close 7 mac"),
            SEND,
            FOLDER,
            OPEN,
            FORGET,
        ],
    ),
    (
        "screen-no",
        &[
            ALL,
            SEND,
            FOLDER,
            ("See its screen", "Sight ask"),
            OPEN,
            FORGET,
        ],
    ),
    (
        "screen-permission",
        &[
            ALL,
            SEND,
            FOLDER,
            ("See its screen", "Sight ask"),
            OPEN,
            FORGET,
        ],
    ),
    (
        "screen-locked",
        &[
            ALL,
            SEND,
            FOLDER,
            ("See its screen", "Sight ask"),
            OPEN,
            FORGET,
        ],
    ),
    (
        "screen-always",
        &[
            ALL,
            SEND,
            FOLDER,
            ("See its screen", "Sight ask"),
            OPEN,
            ("Ask first", "Sight forget"),
            FORGET,
        ],
    ),
    (
        "screen-last",
        &[
            ALL,
            SEND,
            FOLDER,
            ("See its screen", "Sight ask"),
            OPEN,
            ("Ask first", "Sight forget"),
            FORGET,
        ],
    ),
    (
        "screen-last-asks",
        &[
            ALL,
            SEND,
            FOLDER,
            ("See its screen", "Sight ask"),
            OPEN,
            FORGET,
        ],
    ),
    (
        "screen-last-old",
        &[
            ALL,
            SEND,
            FOLDER,
            ("See its screen", "Sight ask"),
            OPEN,
            FORGET,
        ],
    ),
    ("screen-last-away", &[ALL, OPEN, FORGET]),
    ("pointer-there", &[]),
    ("driven", &[]),
    ("driven-settings", DRIVEN),
    ("scroll-lock", &[]),
    ("desktop-asks", &[]),
    ("notes", &[]),
    ("nobody", &[]),
    ("paused", &[("Turn on again", "Resume ")]),
    ("device", &[ALL, SEND, FOLDER, OPEN, FORGET]),
    ("device-keys", &[ALL, SEND, FOLDER, OPEN, FORGET]),
    ("device-left", &[ALL, SEND, FOLDER, OPEN, FORGET_IMAC]),
    ("phone", &[ALL, SEND, OPEN, FORGET_PHONE]),
    (
        "messages",
        &[
            ALL,
            SEND,
            ("Open", "Message 9f3c2a7b1d5e6f80"),
            OPEN,
            FORGET_PHONE,
        ],
    ),
    (
        "message",
        &[
            ALL,
            ("Send", "Answer 9f3c2a7b1d5e6f80 reply"),
            (
                "“\u{2068}Mark as read\u{2069}”",
                "Answer 9f3c2a7b1d5e6f80 1",
            ),
            ("“\u{2068}Mute\u{2069}”", "Answer 9f3c2a7b1d5e6f80 2"),
            ("Remove", "Answer 9f3c2a7b1d5e6f80 dismiss"),
            ("Back", "Open phone"),
        ],
    ),
    (
        "message-away",
        &[
            ALL,
            ("Remove", "Answer 9f3c2a7b1d5e6f80 dismiss"),
            ("Back", "Open phone"),
        ],
    ),
    ("working", &[ALL, SEND, FOLDER, OPEN, FORGET]),
    ("half", &[ALL, SEND, FOLDER, OPEN, FORGET]),
    ("over-there", &[ALL, SEND, FOLDER, OPEN, FORGET]),
    ("sending", &[ALL, ("Stop", "Stop 7"), OPEN, FORGET]),
    ("counting", &[ALL, ("Stop", "Stop 7"), OPEN, FORGET]),
    ("saving", &[ALL, ("Stop", "Stop 7"), OPEN, FORGET]),
    ("empty-files", &[ALL, ("Stop", "Stop 7"), OPEN, FORGET]),
    ("left-out", &[ALL, SEND, FOLDER, OPEN, FORGET]),
    (
        "folder-not-sent",
        &[ALL, ("Send again", "Rest mac"), SEND, FOLDER, OPEN, FORGET],
    ),
    ("drag", &[]),
    ("drag-to-nobody", &[]),
    ("drag-side", &[ALL, SEND, FOLDER, OPEN, FORGET]),
    ("no-folders", &[ALL, SEND, OPEN, FORGET_PHONE]),
    ("coming", &[ALL, ("Stop", "Stop 7"), OPEN, FORGET]),
    (
        "not-sent",
        &[
            ALL,
            ("Send the rest", "Rest mac"),
            SEND,
            FOLDER,
            OPEN,
            FORGET,
        ],
    ),
    (
        "not-sure",
        &[ALL, ("Send again", "Rest mac"), SEND, FOLDER, OPEN, FORGET],
    ),
    ("away", &[ALL, ("Stop", "Stop 7"), OPEN, FORGET]),
    ("may-come", &[ALL, OPEN, FORGET]),
    ("not-got", &[ALL, SEND, FOLDER, OPEN, FORGET]),
    (
        "map-files-wait",
        &[("Stop", "Stop 7"), ("Stop", "Stop 7"), ("Stop", "Stop 7")],
    ),
    (
        "map-not-finished",
        &[
            ("Send the rest", "Rest mac"),
            ("Send again", "Rest imac"),
            ("Send again", "Rest media"),
        ],
    ),
    ("map-sending", &[("Stop", "Stop 7")]),
    ("map-sending-folder", &[("Stop", "Stop 7")]),
    ("map-coming", &[("Stop", "Stop 7")]),
    ("map-to-phone", &[("Stop", "Stop 7")]),
    ("map-stopped", &[]),
    ("map-files-arrived", &[]),
    ("map-files-sent", &[]),
    ("map-rest-may-come", &[]),
    ("phone-not-finished", &[]),
    (
        "arrived",
        &[
            ALL,
            ("Show", "Reveal Invoice March.pdf"),
            SEND,
            FOLDER,
            ("Show", "Reveal site.old"),
            ("Show", "Reveal IMG_2041.jpg"),
            FORGET,
        ],
    ),
    (
        "received",
        &[
            ALL,
            SEND,
            FOLDER,
            ("Show", "Reveal Invoice March.pdf"),
            ("Show", "Reveal site.old"),
            ("Show", "Reveal IMG_2041.jpg"),
            FORGET,
        ],
    ),
    (
        "copied",
        &[ALL, SEND, FOLDER, ("Hide", "Copied "), OPEN, FORGET],
    ),
    ("picture", &[ALL, SEND, FOLDER, OPEN, FORGET]),
    ("picture-tall", &[ALL, SEND, FOLDER, OPEN, FORGET]),
    ("picture-tiny", &[ALL, SEND, FOLDER, OPEN, FORGET]),
    ("picture-unseen", &[ALL, SEND, FOLDER, OPEN, FORGET]),
    (
        "problem",
        &[
            ALL,
            ("Turn on", "Choice control on"),
            SEND,
            FOLDER,
            OPEN,
            FORGET,
        ],
    ),
    (
        "both-differ",
        &[
            ALL,
            ("Put it on the left", "Place 0"),
            SEND,
            FOLDER,
            OPEN,
            FORGET,
        ],
    ),
    (
        "mac-asks",
        &[ALL, ("Try again", "Choice "), SEND, FOLDER, OPEN, FORGET],
    ),
    (
        "nothing-on",
        &[ALL, ("Set it up", "Guide mac"), OPEN, FORGET],
    ),
    (
        "not-here",
        &[ALL, OPEN, ("Forget this device", "Forget kitchen")],
    ),
    (
        "place-there",
        &[
            ALL,
            ("Put it on the left", "Place 0"),
            SEND,
            FOLDER,
            ("Set it up", "Guide mac"),
            OPEN,
            FORGET,
        ],
    ),
    (
        "device-gone",
        &[
            ALL,
            ("OK", "None "),
            OPEN,
            ("Forget this device", "Forget mac"),
        ],
    ),
    (
        "phone-gone",
        &[ALL, OPEN, ("Forget this device", "Forget phone")],
    ),
    ("no-network", &[]),
    (
        "no-network-device",
        &[ALL, OPEN, ("Forget this device", "Forget mac")],
    ),
    ("paused-device", &[ALL, ("Turn on again", "Resume ")]),
    ("settings", SETTINGS),
    ("settings-files", SETTINGS),
    ("login-line", WITH_A_LINE),
    ("login-line-copied", WITH_COPIED),
    ("login-step", &[("OK", "None ")]),
    ("ready-about", SETTINGS),
    ("ready-nobody", SETTINGS),
    ("waits-at-edge", SETTINGS),
    ("ready-asks", SETTINGS),
    ("no-panel", SETTINGS),
    ("keys", &[ALL, ("Back", "Settings ")]),
    ("edit", EDIT),
    ("edit-computer", EDIT),
    (
        "forget",
        &[ALL, ("Forget", "ForgetNow mac"), ("Keep it", "Open mac")],
    ),
];
const STOP: (&str, &str) = ("Stop", "Sight stop 7 mac");
const SETTINGS: &[(&str, &str)] = &[
    ALL,
    ("Change", "Folder "),
    ("Turn off", "Pause "),
    ("Quit", "Quit "),
    ("Done", "Map "),
    ("Keys and help", "Keys "),
];
const WITH_A_LINE: &[(&str, &str)] = &[
    ALL,
    ("Change", "Folder "),
    ("Copy the line", "CopyLine "),
    ("Turn off", "Pause "),
    ("Quit", "Quit "),
    ("Done", "Map "),
    ("Keys and help", "Keys "),
];
const WITH_COPIED: &[(&str, &str)] = &[
    ALL,
    ("Change", "Folder "),
    ("Copied", "CopyLine "),
    ("Turn off", "Pause "),
    ("Quit", "Quit "),
    ("Done", "Map "),
    ("Keys and help", "Keys "),
];
/// Once beside the words that say who uses it, and once in its row.
const DRIVEN: &[(&str, &str)] = &[
    ALL,
    ("Turn off", "Pause "),
    ("Change", "Folder "),
    ("Turn off", "Pause "),
    ("Quit", "Quit "),
    ("Done", "Map "),
    ("Keys and help", "Keys "),
];
const EDIT: &[(&str, &str)] = &[ALL, ("Done", "Open mac")];
/// Where files from it are saved.
const OPEN: (&str, &str) = ("Open", "Inside /home/me/Downloads");
const FORGET: (&str, &str) = ("Forget this device", "Forget mac");
const FORGET_IMAC: (&str, &str) = ("Forget this device", "Forget imac");
const FORGET_PHONE: (&str, &str) = ("Forget this device", "Forget phone");
const SEND: (&str, &str) = ("Send files", "Send ");
const FOLDER: (&str, &str) = ("Send a folder", "SendFolder ");
const ALL: (&str, &str) = ("All devices", "Map ");

#[test]
fn every_button_says_what_it_does() {
    let of = |name: &str| BUTTONS.iter().find(|b| b.0 == name);
    assert!(BUTTONS.iter().all(|b| made_up::NAMES.contains(&b.0)));
    for name in made_up::NAMES {
        // The sentence about what is on here changes no button.
        let name = &made_up::page(name);
        let expected = of(name).or_else(|| of(name.strip_suffix("-here")?));
        let (_, expected) = expected.expect(name);
        for size in SIZES {
            let c = open(name, Theme::Light, size);
            let mut found = c.buttons();
            found.sort_by(|a, b| a.0.cmp(&b.0));
            let mut expected: Vec<_> = expected.iter().collect();
            expected.sort_by_key(|b| b.0);
            // On a small screen of the map there is no button.
            let is_small = name.starts_with("map-") && size.0 < 700;
            if is_small || c.scrolls() && !c.asks() {
                let mut left: Vec<_> = found.iter().map(|f| &*f.0).collect();
                let mut is_there = |word| {
                    left.iter()
                        .position(|w| *w == word)
                        .map(|at| left.remove(at))
                };
                expected.retain(|b| is_there(b.0).is_some());
            }
            assert_eq!(
                found.iter().map(|b| &*b.0).collect::<Vec<_>>(),
                expected.iter().map(|b| b.0).collect::<Vec<_>>(),
                "{}",
                c.what
            );
            // The row at the bottom stands before what scrolls.
            let bar = c.by_id("Side::bar").first().map_or(c.h, |b| Rect::of(b).y);
            for ((text, r), (_, says)) in found.into_iter().zip(expected) {
                if r.bottom <= bar || (r.y >= bar && r.bottom <= c.h) {
                    let says = [*says].into_iter().filter(|says| !says.is_empty());
                    // After "Stop" all of them rest.
                    mock_elapsed_time(Duration::from_millis(600));
                    assert!(
                        c.press(r.middle()).into_iter().eq(says),
                        "{}: {text}",
                        c.what
                    );
                } else {
                    assert!(
                        size.1 < HIGH.1 && c.app.get_page() == Page::Side,
                        "{}: {text} is not in sight",
                        c.what
                    );
                }
            }
        }
    }
}

#[test]
fn every_switch_and_icon_says_what_it_does() {
    each(&[HIGH, (600, HIGH.1)], |c| {
        let press_all = |kind: &str| -> Vec<String> {
            let mut all: Vec<_> = c.any(kind).iter().map(Rect::of).collect();
            all.sort_by(|a, b| (a.y, a.x).partial_cmp(&(b.y, b.x)).unwrap());
            all.iter().flat_map(|r| c.press(r.middle())).collect()
        };
        let states: Vec<_> = (c.view.right.lines.iter())
            .filter(|l| l.kind == LineKind::Switch)
            .map(|l| l.state)
            .collect();
        let words = match c.name {
            "phone" | "messages" | "no-folders" => &["notifications", "clipboard", "files"][..],
            "device-keys" => &[
                "control",
                "clipboard",
                "files",
                "drag",
                "be-controlled",
                "swap-control",
            ],
            _ if c.name.starts_with("screen") => &[
                "control",
                "clipboard",
                "files",
                "drag",
                "be-controlled",
                "screen-show",
                "screen-look",
            ],
            _ => &["control", "clipboard", "files", "drag", "be-controlled"],
        };
        let to = |state: &Switch| if *state == Switch::Off { "on" } else { "off" };
        let switches = match c.name {
            _ if c.asks() => vec![],
            "settings"
            | "settings-files"
            | "screen-seen-settings"
            | "ready-about"
            | "ready-nobody"
            | "waits-at-edge"
            | "ready-asks"
            | "driven-settings"
            | "login-line"
            | "login-line-copied"
            | "no-panel" => ["AtLogin ", "Icon ", "Arrivals "]
                .into_iter()
                .map(String::from)
                .collect(),
            _ if states.is_empty() => vec![],
            _ => {
                assert_eq!(states.len(), words.len(), "{}", c.what);
                let both = words.iter().zip(&states);
                both.map(|(word, state)| format!("Choice {word} {}", to(state)))
                    .collect()
            }
        };
        assert_eq!(press_all("Toggle"), switches, "{}", c.what);
        let edit = c.view.can_edit.then_some("Edit ");
        let mut icons: Vec<&str> = match c.view.page {
            _ if c.asks() => vec![],
            Page::Pair => vec!["Close "],
            // There the offer stands in place of it, as a button with words.
            Page::Map if !c.view.offer.is_empty() => vec!["Settings ", "Close "],
            Page::Map => vec!["Add ", "Settings ", "Close "],
            Page::Side if c.w > 740.0 => ["Add ", "Settings "]
                .into_iter()
                .chain(edit)
                .chain(["Close "])
                .collect(),
            Page::Side => edit.into_iter().chain(["Close "]).collect(),
        };
        // The app can be put away while a question waits, too.
        if c.what.starts_with("bar-") {
            icons.pop();
            if !["bar-its-own", "bar-mac", "bar-kde"]
                .iter()
                .any(|it| c.what.starts_with(it))
            {
                icons.extend(match which_bar(&c.what) {
                    Bar::One => &["Close "][..],
                    Bar::Left => &["Close ", "Minimize ", "Maximize "],
                    Bar::Right => &["Minimize ", "Maximize ", "Close "],
                });
            }
        }
        let mut found = press_all("IconButton");
        if c.what.starts_with("bar-windows") {
            found.rotate_left(3); // they begin higher
        }
        assert_eq!(found, icons, "{}", c.what);
    });
}

enum Bar {
    One,
    Left,
    Right,
}

fn which_bar(name: &str) -> Bar {
    match name {
        _ if name.starts_with("bar-gnome-left") => Bar::Left,
        _ if name.starts_with("bar-gnome") && !name.starts_with("bar-gnome-three") => Bar::One,
        _ => Bar::Right,
    }
}

/// The buttons of the app itself, from the left.
fn captions(c: &Case) -> Vec<Rect> {
    let mut all: Vec<_> = c.by_id("Captions::own").iter().map(Rect::of).collect();
    all.sort_by(|a, b| a.x.total_cmp(&b.x));
    all
}

/// With all three, on each page and with a question: nothing else reaches below them, and what was free stays so.
#[test]
fn the_buttons_of_the_app_cover_nothing() {
    let each_one = [
        frame::WINDOWS,
        frame::WINDOWS_ITSELF,
        frame::MAC,
        frame::THREE,
        frame::gnome(":minimize,maximize,close"),
        frame::gnome("close,minimize,maximize:"),
    ];
    for shape in each_one {
        let is_mac = shape == frame::MAC;
        each(&[(760, 620), (420, 680), (380, 480)], |c| {
            frame::put(&c.app, shape.clone());
            mock_elapsed_time(Duration::from_millis(20));
            let mut own = captions(c);
            assert_eq!(own.len(), if shape.drawn { 0 } else { 3 }, "{}", c.what);
            if is_mac {
                // The round ones are at the other end.
                let (x, y, right, bottom) = (12.0, 0.0, 84.0, 34.0);
                own = vec![Rect {
                    x,
                    y,
                    right,
                    bottom,
                }];
            } else if shape.drawn {
                // The room for those of Windows. Ours are not there, for no hand and no Tab key.
                own = [146.0, 97.0, 49.0]
                    .map(|x| Rect {
                        x: c.w - x,
                        y: 0.0,
                        right: c.w - x + 49.0,
                        bottom: 31.0,
                    })
                    .into();
            }
            let (at_left, at_right): (Vec<Rect>, _) = own.iter().partition(|it| it.x < c.w / 2.0);
            if shape.round {
                // As far from the side as from the top.
                let sides = at_left.first().map(|it| it.x);
                let sides = sides
                    .into_iter()
                    .chain(at_right.last().map(|it| c.w - it.right));
                assert!(sides.into_iter().all(|it| near(it, 11.0)), "{}", c.what);
                assert!(own.iter().all(|it| near(it.y, 11.0)), "{}", c.what);
                for side in [&at_left, &at_right] {
                    let even = |it: &[Rect]| near(it[1].x - it[0].right, 13.0);
                    assert!(side.windows(2).all(even), "{}: {own:?}", c.what);
                }
            } else if (c.view.page != Page::Pair || shape.corner) && !is_mac {
                let end = if shape.corner { c.w } else { c.w - c.m + 9.0 };
                assert!(near(own[2].right, end), "{}: {own:?}", c.what);
            }
            // One line: the others stand in its middle, and in the corner of Windows a button is as high as it.
            if c.view.page == Page::Map && !c.asks() {
                let settings = Rect::of(&c.any("IconButton")[0]).middle().y;
                let middle = own[0].middle().y;
                assert!(shape.drawn || near(middle, settings), "{}: {own:?}", c.what);
                assert!(near(settings, shape.line / 2.0), "{}: {settings}", c.what);
                let mut icons: Vec<_> = c.any("IconButton").iter().map(Rect::of).collect();
                icons.retain(|it| !own.contains(it));
                let last = icons.iter().map(|it| it.right).fold(0.0, f32::max);
                let free = at_right.first().map_or(c.w, |it: &Rect| it.x) - last;
                assert!(free >= 4.0, "{}: {last} {own:?}", c.what);
            }
            let mut others = c.on_top("Pressable");
            // Only the edge of a thing that is as wide as the app reaches there. Its name does not.
            others.retain(|it| c.view.page != Page::Pair || it.size().width < c.w);
            others.extend(c.on_top("Words"));
            others.extend(c.on_top("Meaning"));
            for it in &others {
                let mut r = Rect::of(it);
                // The letters of a name stand in the middle of its room.
                if c.view.page == Page::Pair && r.bottom - r.y > 20.0 && !own.contains(&r) {
                    (r.y, r.bottom) = (r.middle().y - 7.0, r.middle().y + 7.0);
                }
                // From the side to the last of them.
                let from = at_right.first().map_or(c.w, |it| it.x);
                let to = at_left.last().map_or(0.0, |it| it.right);
                let meets = (r.right > from + 1.0 || r.x < to)
                    && r.y + 1.0 < own[0].bottom
                    && r.right > r.x
                    && r.bottom > r.y;
                assert!(
                    !meets || own.contains(&r),
                    "{}: {:?} at {r:?} is below {own:?}",
                    c.what,
                    it.accessible_label()
                );
            }
        });
    }
}

#[test]
fn a_press_on_a_button_of_the_app_does_only_that() {
    let open = |name| {
        let c = open(name, Theme::Light, (1060, 640));
        c.heard.take();
        c
    };
    for name in [
        "bar-windows",
        "bar-windows-device",
        "bar-windows-connect",
        "bar-windows-question",
        "bar-three",
        "bar-three-connect",
        "bar-gnome-three",
        "bar-gnome-left",
        "bar-gnome-left-connect",
        "bar-gnome-left-question",
    ] {
        let c = open(name);
        let own = captions(&c);
        let at = |i: usize| own[i].middle();
        let all = match name.starts_with("bar-gnome-left") {
            true => ["Close ", "Minimize ", "Maximize "],
            false => ["Minimize ", "Maximize ", "Close "],
        };
        for (i, says) in all.iter().enumerate() {
            assert_eq!(c.press(at(i)), [*says], "{name}");
            // The finger slides to the next one before it is let go.
            c.down(at(i));
            c.up(at((i + 1) % 3));
            assert_eq!(c.heard.take(), [""; 0], "{name}: {says}");
        }
        // The corner of the screen is a button, too: the largest target there is.
        if name.starts_with("bar-windows") {
            let corner = LogicalPosition::new(c.w - 0.5, 0.5);
            assert_eq!(c.press(corner), ["Close "], "{name}");
        }
    }

    // What was meant for closing does not answer the question that it brings up.
    let c = open("bar-three");
    let (known, open_) = made_up::situation("screen-leaves").unwrap();
    show(&c.app, view(&known, &open_));
    mock_elapsed_time(Duration::from_millis(20));
    let close = captions(&c)[2].middle();
    assert_eq!(c.press(close), [""; 0]);
    mock_elapsed_time(Duration::from_secs(1));
    assert_eq!(c.press(close), ["Close "]);

    // When only other buttons came on the page, these are still what they were.
    let c = open("bar-three");
    c.app.invoke_waits();
    let settings = c.any("IconButton")[1].clone();
    assert_eq!(c.press(Rect::of(&settings).middle()), [""; 0]);
    assert_eq!(c.press(captions(&c)[0].middle()), ["Minimize "]);

    // Two of them, one, and what a double click does then.
    let free = LogicalPosition::new(300.0, 20.0);
    let c = open("map-1");
    frame::put(&c.app, frame::TWO);
    mock_elapsed_time(Duration::from_secs(1));
    assert_eq!(captions(&c).len(), 2);
    assert_eq!(c.press(captions(&c)[0].middle()), ["Maximize "]);
    mock_elapsed_time(Duration::from_secs(1));
    let twice = [c.press(free), c.press(free)].concat();
    assert_eq!(twice, ["Maximize line"]);
    let c = open("map-1");
    assert_eq!(captions(&c).len(), 1);
    assert!([c.press(free), c.press(free)].concat().is_empty());
}

#[test]
fn only_a_double_click_on_the_free_line_fills_the_screen() {
    for name in [
        "bar-windows",
        "bar-windows-question",
        "bar-windows-connect",
        "bar-mac",
        "bar-gnome",
        "bar-gnome-left",
        "bar-kde",
    ] {
        let c = open(name, Theme::Light, (1060, 640));
        let free = LogicalPosition::new(560.0, 20.0);
        for _ in 0..2 {
            let twice = [c.press(free), c.press(free)];
            assert_eq!(twice.concat(), ["Maximize line"], "{name}");
            mock_elapsed_time(Duration::from_secs(1));
        }
        // Two slow ones are no double click.
        c.press(free);
        mock_elapsed_time(Duration::from_secs(1));
        assert_eq!(c.press(free), [""; 0], "{name}");
    }
    // The line is lower on Windows, and what is below it belongs to the page.
    let c = open("bar-windows", Theme::Light, (1060, 640));
    let below = LogicalPosition::new(200.0, 52.0);
    assert_eq!([c.press(below), c.press(below)].concat(), [""; 0]);
    // A button takes the first click and goes, and the line takes the second.
    let c = open("bar-three", Theme::Light, (1060, 640));
    let icons = c.any("IconButton");
    let mut icons: Vec<_> = icons.iter().map(Rect::of).collect();
    icons.sort_by(|a, b| a.x.total_cmp(&b.x));
    let settings = icons[1].middle();
    c.press(LogicalPosition::new(300.0, 20.0));
    assert_eq!(c.press(settings), ["Settings "]);
    let (known, open_) = made_up::situation("code-types").unwrap();
    show(&c.app, view(&known, &open_));
    mock_elapsed_time(Duration::from_millis(20));
    assert_eq!(
        [c.press(settings), c.press(settings)].concat(),
        ["Maximize line"]
    );
    let c = open("bar-three", Theme::Light, (1060, 640));
    assert_eq!(c.press(settings), ["Settings "]);
    show(&c.app, view(&known, &open_));
    mock_elapsed_time(Duration::from_millis(20));
    // The hand does not move between the clicks.
    let (position, button) = (settings, PointerEventButton::Left);
    c.send(WindowEvent::PointerPressed { position, button });
    c.up(settings);
    assert_eq!(c.heard.take(), [""; 0], "a button took the first click");
}

/// On a Mac the line begins right of its round buttons. In full screen it has none. On GNOME they may stand there, too.
#[test]
fn the_line_makes_room_for_the_round_buttons() {
    let begins = |c: &Case, first: &str| Rect::of(&c.any(first)[0]).x;
    let device = open("bar-gnome-left-device", Theme::Light, (420, 680));
    let all = captions(&device);
    assert!(near(begins(&device, "Back") + 10.0, all[2].right + 13.0));
    for w in [420, 1060] {
        let c = open("bar-gnome-left", Theme::Light, (w, 680));
        let free = begins(&c, "Words") - captions(&c)[2].right;
        assert!(near(free, 13.0), "{free}");
        // It wants something else while the app is open.
        frame::put(&c.app, frame::GNOME);
        mock_elapsed_time(Duration::from_millis(20));
        assert!(near(begins(&c, "Words"), c.m));
        let own = captions(&c);
        assert!(own.len() == 1 && near(own[0].right, c.w - 11.0), "{own:?}");
    }
    let device = open("bar-mac-device", Theme::Light, (420, 680));
    assert!(begins(&device, "Back") > 80.0);
    // macOS draws the edge, and hears who pulls at it.
    let fills = |c: &Case| c.app.global::<Frame>().get_maximized();
    assert!(fills(&device));
    // Beside the map, and on other desktops, nothing is in its way.
    let wide = open("bar-mac-device", Theme::Light, (1060, 680));
    let other = open("device", Theme::Light, (420, 680));
    for (c, side) in [(&wide, 380.0), (&other, other.w)] {
        assert!(
            near(begins(c, "Back"), c.w - side + c.m - 10.0),
            "{}",
            c.what
        );
    }
    assert!(!fills(&other));
    let c = open("bar-mac", Theme::Light, (420, 680));
    assert!(near(begins(&c, "Words"), 96.0));
    // There it has none.
    for (full, x) in [(true, c.m), (false, 96.0)] {
        c.app.window().set_fullscreen(full);
        mock_elapsed_time(Duration::from_millis(50));
        assert!(near(begins(&c, "Words"), x), "{full}");
    }
}

/// KDE has the buttons in its own bar. Where it has none, such as in full screen, the app has its own one again.
#[test]
fn below_the_bar_of_kde_the_line_is_low_and_has_no_buttons_of_the_app() {
    for w in [420, 1060] {
        let c = open("bar-kde", Theme::Light, (w, 680));
        let stands = |line: f32, buttons: usize| {
            mock_elapsed_time(Duration::from_millis(20));
            let own = captions(&c);
            assert_eq!(own.len(), buttons);
            let words = Rect::of(&c.any("Words")[0]);
            assert!(near(words.x, c.m) && near(words.middle().y, line / 2.0));
            let icons = c.any("IconButton");
            let icons: Vec<_> = icons.iter().map(Rect::of).collect();
            assert!(icons.iter().all(|it| near(it.middle().y, line / 2.0)));
            let last = icons.iter().map(|it| it.right).fold(0.0, f32::max);
            assert!(near(last, c.w - c.m + 9.0), "{last}");
            // KDE draws the bar only for an app that asks for the frame of the system.
            assert_eq!(c.app.global::<Frame>().get_maximized(), buttons == 0);
        };
        stands(40.0, 0);
        let ours = App::new().unwrap().global::<Frame>().get_shape();
        frame::put(&c.app, ours);
        stands(56.0, 1);
        frame::put(&c.app, frame::KDE);
        stands(40.0, 0);
        #[cfg(target_os = "linux")]
        {
            mock_elapsed_time(Duration::from_secs(1));
            let rests = || c.app.global::<Do>().invoke_waits(false);
            frame::change(&c.app, frame::KDE);
            assert!(!rests(), "nothing has moved");
            frame::change(&c.app, frame::TWO);
            assert!(rests(), "the page has moved");
        }
    }
}

/// Something else lies under the pointer then.
#[test]
fn nothing_is_pressed_right_after_the_size_has_changed() {
    // Also when the desktop puts it to one half of the screen, or makes it only higher or wider.
    for (w, h) in [(960, 1080), (500, 1080), (960, 480)] {
        let c = open("bar-windows-question", Theme::Light, (500, 480));
        assert_eq!(c.press(captions(&c)[1].middle()), ["Maximize "]);
        c.app.window().set_size(PhysicalSize::new(w, h));
        mock_elapsed_time(Duration::from_millis(20));
        let answers = c.on_top("Button");
        let once = Rect::of(&answers[0]).middle();
        assert_eq!(c.press(once), [""; 0], "{w} {h}");
        mock_elapsed_time(Duration::from_secs(1));
        assert_eq!(c.press(once).len(), 1);
    }
}

/// As on Windows: only the one for closing turns red below the hand.
#[test]
fn closing_turns_red_in_the_corner() {
    let c = open("bar-windows", Theme::Light, (1060, 640));
    for (i, own) in captions(&c).iter().enumerate() {
        c.point(own.middle());
        mock_elapsed_time(Duration::from_secs(1));
        let below = c.draw().at(own.x + 3.0, own.y + 3.0);
        assert_eq!(below == [0xc4, 0x2b, 0x1c], i == 2, "{i}: {below:?}");
    }
}

/// As on GNOME: each one stands on a round ground, which is stronger below the hand. Also on the picture of connecting.
#[test]
fn a_round_button_stands_on_its_ground() {
    for theme in [Theme::Light, Theme::Dark] {
        for name in ["bar-gnome-three", "bar-gnome-left-connect"] {
            let c = open(name, theme, (1060, 640));
            c.point(LogicalPosition::new(500.0, 400.0));
            mock_elapsed_time(Duration::from_secs(1));
            let own = captions(&c)[0];
            let (x, y) = (own.middle().x, own.y + 3.0);
            let rest = c.draw();
            assert_eq!(rest.at(own.x - 5.0, y), rest.at(own.x + 1.0, own.y + 1.0));
            c.point(own.middle());
            mock_elapsed_time(Duration::from_secs(1));
            let (around, rest) = (rest.at(own.x - 5.0, y), rest.at(x, y));
            let over = c.draw().at(x, y);
            let (rest, over) = (contrast(rest, around), contrast(over, around));
            assert!(rest > 1.1 && over > rest + 0.05, "{name}: {rest} {over}");
        }
    }
}

/// The desktop has just put other buttons there. Who types is not disturbed by that.
#[test]
fn buttons_that_have_changed_places_rest_for_a_moment() {
    let c = open("bar-gnome-left", Theme::Light, (1060, 640));
    let at = captions(&c)[0].middle();
    c.down(at);
    frame::put(&c.app, frame::gnome("minimize,close:"));
    c.app.invoke_shifted();
    c.up(at);
    assert_eq!(c.heard.take(), [""; 0], "it was pressed before");
    assert_eq!(c.press(at), [""; 0]);
    mock_elapsed_time(Duration::from_millis(600));
    assert_eq!(c.press(at), ["Minimize "]);
}

/// The page of a device has a colour of its own. Buttons at the left stand on the map beside it.
#[test]
fn a_button_at_the_left_has_the_colour_of_what_lies_below_it() {
    for theme in [Theme::Light, Theme::Dark] {
        let of = |name| {
            let c = open(name, theme, (1060, 640));
            c.point(LogicalPosition::new(300.0, 620.0));
            mock_elapsed_time(Duration::from_secs(1));
            let all = captions(&c);
            let spots = |it: &Rect| [(it.middle().x, it.y + 3.0), (it.middle().x, it.middle().y)];
            let picture = c.draw();
            let found: Vec<_> = all
                .iter()
                .flat_map(spots)
                .map(|(x, y)| picture.at(x, y))
                .collect();
            found
        };
        assert_eq!(of("bar-gnome-left"), of("bar-gnome-left-device"));
    }
    // "Back" stands on that page, and needs no room for them. A finger need not meet the round ground itself.
    let back = |name| {
        let c = open(name, Theme::Light, (1060, 640));
        Rect::of(&c.any("Back")[0]).x
    };
    assert!(near(
        back("bar-gnome-left-device"),
        back("bar-gnome-device")
    ));
    let c = open("bar-gnome-left", Theme::Light, (1060, 640));
    let close = captions(&c)[0];
    let beside = LogicalPosition::new(close.x - 4.0, close.y - 4.0);
    assert_eq!(c.press(beside), ["Close "]);
}

/// Another computer may ask while one is being connected.
#[test]
fn a_question_over_a_page_of_connecting_shows_them_once() {
    let (mut known, open_) = made_up::situation("code-types").unwrap();
    known.sight = made_up::situation("screen-question").unwrap().0.sight;
    let gnome = frame::gnome(":minimize,maximize,close");
    for shape in [frame::WINDOWS, frame::THREE, gnome] {
        for size in [(1060, 640), (420, 680), (380, 480)] {
            let c = open_this("code-types", &known, &open_, Theme::Light, size);
            frame::put(&c.app, shape.clone());
            mock_elapsed_time(Duration::from_secs(1));
            assert!(c.asks());
            let own = captions(&c);
            assert_eq!(own.len(), 3, "{size:?}: {own:?}");
            assert_eq!(c.press(own[0].middle()), ["Minimize "]);
        }
    }
}

/// As large as the screen, the button for that leads back.
#[test]
fn the_button_leads_back_from_the_whole_screen() {
    let c = open("bar-windows", Theme::Light, (1060, 640));
    let says = |c: &Case| {
        c.point(LogicalPosition::new(500.0, 300.0));
        mock_elapsed_time(Duration::from_secs(1));
        c.point(captions(c)[1].middle());
        mock_elapsed_time(Duration::from_secs(3));
        c.any("Hint").iter().find_map(words_in)
    };
    assert_eq!(says(&c).as_deref(), Some("Maximize"));
    let large = |is| c.app.global::<Frame>().set_maximized(is);
    let small = c.draw();
    large(true);
    let filled = c.draw();
    assert!(filled.differs(&small) > 0, "the same sign");
    let place = filled.where_it_differs(&small);
    let own = captions(&c)[1];
    assert!(place.x >= own.x && place.right <= own.right && place.bottom <= own.bottom);
    // Only the square of the one for maximizing has something in this corner. The other sign has two, and one of them starts lower.
    let part = 4.5 / 24.0 * frame::WINDOWS.icon;
    let corner = |picture: &Picture| {
        let (x, y) = (own.middle().x - part, own.middle().y - part);
        contrast(picture.at(x, y), picture.at(own.x + 2.0, own.y + 2.0))
    };
    assert!(corner(&small) > 1.2, "{}", corner(&small));
    assert!(corner(&filled) < 1.05, "{}", corner(&filled));
    large(false);
    c.app.window().set_maximized(true);
    mock_elapsed_time(Duration::from_millis(50));
    assert_eq!(says(&c).as_deref(), Some("Restore"));
    c.app.window().set_maximized(false);
    mock_elapsed_time(Duration::from_millis(50));
    assert_eq!(says(&c).as_deref(), Some("Maximize"));
}

/// On a coloured page they have its colour, as all that is written there.
#[test]
fn the_buttons_of_the_app_have_the_ink_of_the_page() {
    for theme in [Theme::Light, Theme::Dark] {
        for name in ["bar-windows", "bar-three", "bar-windows-device"] {
            let c = open(name, theme, (1060, 640));
            let look = c.app.global::<Look>();
            let ink = match c.view.page {
                Page::Side => look.invoke_ink(c.app.get_right().tone),
                _ => look.get_plain(),
            };
            let (surface, ink) = (rgb(ink.surface), rgb(ink.second));
            let (own, picture) = (captions(&c)[0], c.draw());
            // The line of the first one. Its edges are soft, so the ink may be thinner, but it has no other colour.
            let line = (own.y as usize..own.bottom as usize)
                .map(|y| picture.at(own.middle().x, y as f32))
                .max_by(|a, b| contrast(*a, surface).total_cmp(&contrast(*b, surface)))
                .expect("a line");
            let part = |of: [u8; 3], i: usize| f32::from(of[i]) - f32::from(surface[i]);
            let most = (0..3)
                .max_by_key(|i| part(ink, *i).abs() as u32)
                .expect("three");
            let thick = part(line, most) / part(ink, most);
            assert!(thick > 0.4, "{}: {line:?}", c.what);
            for i in 0..3 {
                let should = thick * part(ink, i);
                assert!((part(line, i) - should).abs() < 4.0, "{}: {line:?}", c.what);
            }
        }
    }
}

/// The name is taken over before the app is put away, and Tab goes round behind a question.
#[test]
fn the_keyboard_and_the_buttons_of_the_app() {
    for i in 0..3 {
        let c = open("edit", Theme::Light, (1060, 640));
        frame::put(&c.app, frame::WINDOWS);
        mock_elapsed_time(Duration::from_millis(20));
        c.press(Rect::of(&c.any("Field")[0]).middle());
        c.key("x");
        c.key("y");
        let says = c.press(captions(&c)[i].middle());
        assert!(says[0].starts_with("Name ") && says[0].contains("xy"));
        assert_eq!(says[1..], [["Minimize ", "Maximize ", "Close "][i]]);
    }
    // First what is on the page, and these at the end.
    let c = open("bar-windows", Theme::Light, (1060, 640));
    let mut says = vec![];
    for _ in 0..20 {
        if says.last().is_some_and(|it| it == "Close ") {
            break;
        }
        c.key(Key::Tab);
        c.key(Key::Return);
        mock_elapsed_time(Duration::from_secs(2));
        says.extend(c.heard.take());
    }
    assert_eq!(says[..3], ["Add ", "Settings ", "Settings "]);
    let last = says.len() - 3;
    assert!(
        says[3..last].iter().all(|it| it.starts_with("Open ")),
        "{says:?}"
    );
    assert_eq!(says[last..], ["Minimize ", "Maximize ", "Close "]);
    let c = open("bar-windows-question", Theme::Light, (1060, 640));
    for _ in 0..8 {
        c.key(Key::Tab);
        c.key(Key::Return);
        mock_elapsed_time(Duration::from_secs(2));
        let says = c.heard.take();
        assert!(says.iter().all(|it| it.starts_with("Sight ")), "{says:?}");
    }
}

/// Also when the app is the only sign.
#[test]
fn who_sees_this_screen_stays_in_view() {
    let wheel = |c: &Case, delta_y| {
        let position = LogicalPosition::new(c.w - 100.0, c.h - 60.0);
        for _ in 0..30 {
            let delta_x = 0.0;
            c.send(WindowEvent::PointerScrolled {
                position,
                delta_x,
                delta_y,
            });
            mock_elapsed_time(Duration::from_millis(50));
        }
    };
    for name in [
        "screen-seen",
        "screen-sign",
        "screen-seen-settings",
        "screen-seen-pair",
    ] {
        for size in SIZES {
            let c = open(name, Theme::Light, size);
            let mut stops: Vec<_> = c.buttons().into_iter().filter(|b| b.0 == "Stop").collect();
            stops.sort_by(|a, b| a.1.y.total_cmp(&b.1.y));
            // The page of the one that looks has another one, beside "Looks at it now". In a low app it has to be scrolled to.
            let is_right = match name {
                "screen-seen" | "screen-sign" if size.1 >= 860 => stops.len() == 2,
                "screen-seen" | "screen-sign" => matches!(stops.len(), 1 | 2),
                _ => stops.len() == 1,
            };
            assert!(is_right, "{}: {} times “Stop”", c.what, stops.len());
            let (_, stop) = &stops[0];
            let before = c.draw();
            wheel(&c, -60.0);
            let after = c.draw();
            let dots = |p: &Picture| {
                let down = stop.y as i32..stop.bottom as i32;
                let dots =
                    down.flat_map(|y| (stop.x as i32..stop.right as i32).map(move |x| (x, y)));
                dots.map(|(x, y)| p.at(x as f32, y as f32))
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                dots(&before),
                dots(&after),
                "{}: “Stop” is covered or gone",
                c.what
            );
            let hidden = open("screen", Theme::Light, size);
            assert_ne!(
                dots(&before),
                dots(&hidden.draw()),
                "{}: it is not drawn",
                c.what
            );
        }
    }
}

/// What takes the place of a button in the line on top is not pressed by the second click of a double click.
#[test]
fn a_second_click_presses_nothing_that_comes_next() {
    type Then = fn(&mut Known);
    let next: Then = |known| {
        let note = known.gone.as_mut().unwrap();
        note.press.of = "read 8 think".into();
    };
    let text: Then = |known| known.gone.as_mut().unwrap().text = "Another.".into();
    let kind: Then = |known| known.gone.as_mut().unwrap().press.act = Act::Undo;
    let off: Then = |known| known.paused = true;
    let on: Then = |known| known.paused = false;
    let message: Then = |known| {
        let mut message = known.gone.take().unwrap();
        (message.press.act, message.press.of) = (Act::None, "".into());
        known.bar = Some(message);
    };
    let off_after: Then = |known| (known.bar, known.paused) = (None, true);
    let nothing: Then = |_| ();
    for (page, before, first, then, second) in [
        (
            "forgot-us",
            nothing,
            "Sight read 7 mac",
            next,
            "Sight read 8 think",
        ),
        (
            "forgot-us",
            nothing,
            "Sight read 7 mac",
            text,
            "Sight read 7 mac",
        ),
        (
            "forgot-us",
            nothing,
            "Sight read 7 mac",
            kind,
            "Undo read 7 mac",
        ),
        ("forgot-us", nothing, "Sight read 7 mac", off, "Resume "),
        ("forgot-us", off, "Resume ", on, "Sight read 7 mac"),
        (
            "forgot-us-last",
            nothing,
            "Sight read 7 mac",
            next,
            "Sight read 8 think",
        ),
        (
            "forgot-us-last",
            nothing,
            "Sight read 7 mac",
            off,
            "Resume ",
        ),
        ("forgot-us-last", off, "Resume ", on, "Sight read 7 mac"),
        ("forgot-us-last", message, "None ", off_after, "Resume "),
    ] {
        for pause in [0, 5, 100, 300] {
            let (mut known, at) = made_up::situation(page).unwrap();
            before(&mut known);
            let c = open_this(page, &known, &at, Theme::Light, HIGH);
            let button = |label: &str| {
                let all = c.buttons();
                let (_, at) = all.iter().find(|(text, _)| text == label).expect(label);
                at.middle()
            };
            let label = |heard: &str| {
                if heard == "Resume " {
                    "Turn on again"
                } else {
                    "OK"
                }
            };
            assert_eq!(c.press(button(label(first))), [first], "{page}");
            then(&mut known);
            show(&c.app, view(&known, &at));
            // The wait begins with the next look at the clock, and only then the time goes on.
            mock_elapsed_time(Duration::ZERO);
            mock_elapsed_time(Duration::from_millis(pause));
            assert!(
                c.press(button(label(second))).is_empty(),
                "{page}, {pause} ms: {second}"
            );
            mock_elapsed_time(Duration::from_millis(600));
            assert_eq!(c.press(button(label(second))), [second], "{page}");
        }
    }
}

/// However often the line on top changes, "Stop" is heard at once: that of who looks, and that of files.
#[test]
fn stop_is_heard_while_the_line_on_top_changes() {
    let (with_note, _) = made_up::situation("forgot-us").unwrap();
    for page in ["screen-seen", "screen-seen-pair", "sending"] {
        let (mut known, at) = made_up::situation(page).unwrap();
        known.gone = with_note.gone.clone();
        let c = open_this(page, &known, &at, Theme::Light, HIGH);
        for turn in 0..10 {
            // One press on "Stop" is not followed by another one at once.
            mock_elapsed_time(Duration::from_millis(600));
            known.no_network = !known.no_network;
            show(&c.app, view(&known, &at));
            mock_elapsed_time(Duration::ZERO);
            mock_elapsed_time(Duration::from_millis(300));
            let stops = c.buttons().into_iter().filter(|b| b.0 == "Stop");
            let stops: Vec<_> = stops.map(|(_, at)| at.middle()).collect();
            assert!(!stops.is_empty(), "{page}");
            for at in stops {
                assert_eq!(c.press(at).len(), 1, "{page}, change {turn}");
            }
        }
    }
}

/// Somebody types in a terminal when the question comes up, and the app gets the rest: "ls", Tab, Enter.
#[test]
fn typing_answers_no_question() {
    let after = |millis| mock_elapsed_time(Duration::from_millis(millis));
    for pause in [150, 400, 700, 900] {
        let c = open("screen", Theme::Light, HIGH);
        let (mut known, at) = made_up::situation("screen").unwrap();
        let (asks, _) = made_up::situation("screen-question").unwrap();
        c.key("l");
        known.sight.clone_from(&asks.sight);
        show(&c.app, view(&known, &at));
        let tab = || Key::Tab.into();
        let enter = || Key::Return.into();
        let keys: [SharedString; 8] = [
            "s".into(),
            tab(),
            enter(),
            tab(),
            enter(),
            " ".into(),
            tab(),
            " ".into(),
        ];
        for key in keys {
            after(pause);
            c.key(key);
        }
        assert!(c.heard.take().is_empty(), "{pause} ms between the keys");
        // A held key repeats, and that is no pause.
        c.key(Key::Tab);
        for _ in 0..20 {
            after(100);
            c.send(WindowEvent::KeyPressRepeated { text: "x".into() });
        }
        c.key(Key::Return);
        assert!(c.heard.take().is_empty(), "it was held just now");
    }
    // Who has read it goes there with Tab, and presses.
    for (tabs, answer) in ["once", "always", "no"].iter().enumerate() {
        let c = open("screen-question", Theme::Light, HIGH);
        for _ in 0..=tabs {
            c.key(Key::Tab);
        }
        after(900);
        c.key(Key::Return);
        assert!(c.heard.take().is_empty(), "too soon after Tab");
        after(1100);
        c.key(Key::Return);
        assert_eq!(c.heard.take(), [format!("Sight {answer} 7 mac")]);
    }
}

#[test]
fn escape_goes_back() {
    each(&[(1060, 640), (380, 480)], |c| {
        c.key(Key::Escape);
        let back = match c.view.page {
            _ if c.name == "screen-question" => vec!["Sight no 7 mac"],
            _ if c.name == "screen-leaves" => vec!["Sight stay"],
            Page::Map => vec![],
            Page::Side => vec!["Map "],
            Page::Pair => vec!["Cancel "],
        };
        assert_eq!(c.heard.take(), back, "{}", c.what);
    });
}

/// A held key repeats. That goes back once, and presses once, however many pages come meanwhile.
#[test]
fn a_held_key_does_one_thing() {
    let goes_on = |c: &Case, key: Key, next: &str| {
        for i in 0..30 {
            if i == 1 {
                let (known, at) = made_up::situation(next).unwrap();
                show(&c.app, view(&known, &at));
            }
            mock_elapsed_time(Duration::from_millis(40));
            c.send(WindowEvent::KeyPressRepeated { text: key.into() });
        }
    };
    for (page, next, once) in [
        ("stands-2", "share-2", "Cancel "),
        ("back-1", "screen-question", "Cancel "),
        ("screen-question", "back-1", "Sight no 7 mac"),
        ("device", "device", "Map "),
    ] {
        let c = open(page, Theme::Light, (1060, 640));
        c.send(WindowEvent::KeyPressed {
            text: Key::Escape.into(),
        });
        goes_on(&c, Key::Escape, next);
        assert_eq!(c.heard.take(), [once], "{page}");
        // Let go and pressed again it counts.
        c.key(Key::Escape);
        assert_eq!(c.heard.take().len(), 1, "{next}");
    }
    // The name stays there and keeps the keyboard, so it could be turned on and off again.
    for key in [Key::Return, Key::Space] {
        let c = open("share-2", Theme::Light, (1060, 640));
        c.key(Key::Tab);
        c.send(WindowEvent::KeyPressed { text: key.into() });
        goes_on(&c, key, "share-2");
        assert_eq!(c.heard.take(), ["Walk thing control"], "{key:?}");
    }
}

/// A side that is taken on the other computer is grey, its word too. And nothing moves when the page begins to say so.
#[test]
fn a_side_that_is_taken_there_is_grey_and_nothing_moves() {
    // In the last one there is so little room that the picture gets smaller for a line more.
    let sizes = SIZES.iter().copied().chain([(380, 380)]);
    for theme in [Theme::Light, Theme::Dark] {
        for size in sizes.clone() {
            let [free, taken] = [vec![], vec![Place::Above]].map(|taken| {
                let (mut known, page) = made_up::situation("stands-more-2").expect("a page");
                known.walk.taken = taken;
                open_this("stands-more-2", &known, &page, theme, size)
            });
            let stands = |c: &Case| {
                let titles = c.any("Heading").iter().map(Rect::of).collect::<Vec<_>>();
                (c.buttons(), titles)
            };
            assert_eq!(stands(&free), stands(&taken), "{}", taken.what);

            let picture = taken.draw();
            let light = |x: f32, y: f32| picture.at(x, y).map(u32::from).iter().sum::<u32>();
            let looks = |name: &str| {
                let sides = taken.buttons();
                let (_, r) = sides.iter().find(|(it, _)| it == name).expect("a side");
                let across = (r.x as u32 + 4)..(r.right as u32 - 4);
                let word = across.flat_map(|x| {
                    let down = (r.y as u32 + 4)..(r.bottom as u32 - 4);
                    down.map(move |y| light(x as f32, y as f32))
                });
                (light(r.x + 5.0, r.middle().y), word.max().expect("a word"))
            };
            let (grey, free) = (looks("Above"), looks("Below"));
            assert!(
                grey.0 < free.0 && grey.1 < free.1,
                "{}: {grey:?} {free:?}",
                taken.what
            );
        }
    }
}

/// Goes round with Tab, until it is where it began, and gives a picture of each step.
fn round(c: &Case) -> Vec<Picture> {
    let mut seen: Vec<Picture> = vec![];
    loop {
        c.key(Key::Tab);
        let now = c.draw();
        let again = |first: &Picture| first.0.as_slice() == now.0.as_slice();
        if seen.first().is_some_and(again) {
            return seen;
        }
        seen.push(now);
        assert!(seen.len() < 40, "{}: Tab finds no end", c.what);
    }
}

/// One situation for each kind of thing that can be reached.
fn the_keyboard_reaches_and_shows(theme: Theme) {
    let names = [
        "desk-nothing",
        "desk-offer",
        "map-5",
        "moved",
        "forgotten",
        "sending",
        "problem",
        "not-here",
        "settings",
        "edit",
    ];
    let mut hidden = vec![];
    let connecting = made_up::NAMES.iter().copied();
    let connecting = connecting.filter(|name| {
        let (known, open) = made_up::situation(name).expect("a page");
        view(&known, &open).page == Page::Pair
    });
    let connecting = connecting.flat_map(|name| [(name, HIGH), (name, (380, 680))]);
    for (name, size) in connecting.chain(names.map(|name| (name, HIGH))) {
        let c = open(name, theme, size);
        let taken = c
            .view
            .scene
            .tiles
            .iter()
            .filter(|tile| tile.word.is_empty())
            .count();
        let count = c.any("Pressable").len()
            + c.any("Grab").len()
            + c.any("Field").len()
            + c.any("AddressField").len()
            - taken
            - c.view.scene.ties.iter().filter(|tie| tie.locked).count();
        let without = c.draw();
        let round = round(&c);
        assert_eq!(round.len(), count, "{}", c.what);
        // As one reads, from the top and from the left, and the buttons of the app last. The arrows of one way stand beside "Go on", and
        // are chosen before it.
        if c.view.page == Page::Pair {
            let at: Vec<_> = round
                .iter()
                .map(|p| p.where_it_differs(&without).middle())
                .collect();
            let own = captions(&c).len();
            for (i, pair) in at[..at.len() - own].windows(2).enumerate() {
                let is_beside = (pair[1].y - pair[0].y).abs() < 12.0;
                let is_next = if is_beside {
                    pair[1].x > pair[0].x || c.view.scene.arrow >= 0
                } else {
                    pair[1].y > pair[0].y
                };
                assert!(is_next, "{}: {} {at:?}", c.what, i + 1);
            }
        }
        for (step, picture) in round.iter().enumerate() {
            let marked = picture.differs(&without);
            if marked < 100 {
                hidden.push(format!("{}: step {} ({marked})", c.what, step + 1));
            }
        }
    }
    assert!(hidden.is_empty(), "not to be seen: {hidden:#?}");
}
#[test]
fn the_keyboard_reaches_and_shows_everything_in_light() {
    the_keyboard_reaches_and_shows(Theme::Light);
}
#[test]
fn the_keyboard_reaches_and_shows_everything_in_dark() {
    the_keyboard_reaches_and_shows(Theme::Dark);
}

#[test]
fn a_list_is_chosen_from() {
    let words = [
        (Place::Left, "on the left"),
        (Place::Right, "on the right"),
        (Place::Above, "above"),
        (Place::Below, "below"),
        (Place::Nowhere, "nowhere"),
    ];
    let looks = [
        (Theme::System, "Like the system"),
        (Theme::Light, "Light"),
        (Theme::Dark, "Dark"),
    ];
    let check = |c: &Case, act: &str, at: usize, count: usize, word: &str| {
        let list = &c.any("Choice")[0];
        assert_eq!(words_in(list).unwrap(), word, "{}", c.what);
        let r = Rect::of(list);
        for i in 0..count {
            assert_eq!(c.press(r.middle()), [""; 0], "it only opens the list");
            let row = r.bottom + 4.0 + 5.0 + 32.0 * i as f32 + 16.0;
            let heard = c.press(LogicalPosition::new(r.x + 40.0, row));
            assert_eq!(heard, [format!("{act} {i}")], "{}", c.what);
        }
        // An arrow opens it, the next one moves in it, and Enter chooses.
        let opened = (0..30).any(|_| {
            c.key(Key::Tab);
            let before = c.draw().0;
            c.key(Key::DownArrow);
            let now = c.draw().0;
            let pixels = before.as_slice().iter().zip(now.as_slice());
            pixels.filter(|(a, b)| a != b).count() > 5000 // more than a cursor in a field
        });
        assert!(opened, "{}: no arrow opens the list", c.what);
        c.key(Key::DownArrow);
        c.key(Key::Return);
        let next = (at + 1).min(count - 1);
        assert_eq!(c.heard.take(), [format!("{act} {next}")], "{}", c.what);
    };
    for (at, (place, word)) in words.into_iter().enumerate() {
        let (mut known, open) = made_up::situation("device").unwrap();
        known.devices[0].place = place;
        check(
            &open_this("device", &known, &open, Theme::Light, HIGH),
            "Place",
            at,
            5,
            word,
        );
    }
    for (at, (theme, word)) in looks.into_iter().enumerate() {
        let (mut known, open) = made_up::situation("settings").unwrap();
        known.theme = theme;
        check(
            &open_this("settings", &known, &open, Theme::Light, HIGH),
            "Theme",
            at,
            3,
            word,
        );
    }
}

#[test]
fn the_colour_that_is_pressed_is_the_one_that_is_meant() {
    for (chosen, tone) in COLOURS.into_iter().enumerate() {
        let (mut known, open) = made_up::situation("edit").unwrap();
        known.devices[0].tone = tone;
        let c = open_this("edit", &known, &open, Theme::Light, HIGH);
        let dots = c.dots();
        assert_eq!(dots.len(), COLOURS.len());
        let picture = c.draw();
        for (i, (r, tone)) in dots.iter().zip(COLOURS).enumerate() {
            assert_eq!(c.press(r.middle()), [format!("Colour {i}")]);
            let drawn = picture.at(r.middle().x, r.middle().y);
            assert_eq!(
                drawn,
                rgb(c.app.global::<Look>().invoke_shades(tone).dark),
                "{tone:?}"
            );
            let around = [
                picture.at(r.middle().x, r.y - 2.5),
                picture.at(r.middle().x, r.y - 6.0),
            ];
            assert_eq!(
                contrast(around[0], around[1]) > 3.0,
                i == chosen,
                "the ring around {tone:?}"
            );
        }
    }
}

/// In the settings of this computer: what another device has is crossed out, and neither the pointer nor the
/// keyboard gets it.
#[test]
fn a_colour_that_is_taken_cannot_be_pressed() {
    for theme in [Theme::Light, Theme::Dark] {
        let (mut known, open) = made_up::situation("settings").unwrap();
        known.tone = Tone::Plum;
        let draw = |known: &Known| open_this("settings", known, &open, theme, HIGH);
        known.taken.clear();
        let all = draw(&known).dots();
        assert_eq!(all.len(), COLOURS.len());
        known.taken = vec![Tone::Coral, Tone::Sand, Tone::Slate];
        let c = draw(&known);
        assert_eq!(c.dots().len(), 3);
        let picture = c.draw();
        for (i, (r, tone)) in all.iter().zip(COLOURS).enumerate() {
            let is_taken = known.taken.contains(&tone);
            let expected = if is_taken {
                vec![]
            } else {
                vec![format!("Colour {i}")]
            };
            assert_eq!(c.press(r.middle()), expected, "{tone:?}");
            let shades = c.app.global::<Look>().invoke_shades(tone);
            let is_full = picture.at(r.middle().x - 8.0, r.middle().y) == rgb(shades.dark);
            assert_eq!(is_full, !is_taken, "{tone:?} looks as if");
            let line = picture.at(r.middle().x, r.middle().y);
            let beside = picture.at(r.middle().x - 8.0, r.middle().y);
            assert_eq!(
                contrast(line, beside) > 3.0,
                is_taken,
                "{tone:?} is crossed out"
            );
        }
    }
}

#[test]
fn everything_stands_where_it_says() {
    let stands = |me: &Rect, r: &Rect| match () {
        () if r.right < me.x => Place::Left,
        () if r.x > me.right => Place::Right,
        () if r.bottom < me.y => Place::Above,
        () if r.y > me.bottom => Place::Below,
        () => Place::Middle,
    };
    each(&SIZES, |c| {
        let screens: Vec<_> = c.by_id("Standing::glass").iter().map(Rect::of).collect();
        for (s, device) in screens.iter().zip(&c.view.devices) {
            assert_eq!(
                stands(&screens[0], s),
                device.place,
                "{}: {}",
                c.what,
                device.name
            );
        }
        for (name, device) in c.by_id("Standing::name").iter().zip(&c.view.devices) {
            assert_eq!(name.accessible_label().unwrap(), device.name, "{}", c.what);
        }
    });
    // While one is held, the free places have names.
    let c = open("map-2", Theme::Light, (1060, 640));
    let screens: Vec<_> = c.by_id("Standing::glass").iter().map(Rect::of).collect();
    let position = screens[1].middle();
    c.down(position);
    for step in 1..5u8 {
        c.point(LogicalPosition::new(
            position.x - f32::from(step) * 10.0,
            position.y + 40.0,
        ));
    }
    for (place, word) in [
        (Place::Left, "Left"),
        (Place::Right, "Right"),
        (Place::Above, "Above"),
        (Place::Below, "Below"),
    ] {
        let spot = c
            .any("Words")
            .into_iter()
            .find(|e| e.accessible_label().is_some_and(|l| l == word));
        assert_eq!(stands(&screens[0], &Rect::of(&spot.expect(word))), place);
    }
}

/// A Mac cannot control others yet, and without Deskweave nothing can be saved.
#[test]
fn where_no_place_can_be_given_nothing_is_pulled_and_there_is_no_plus() {
    let (known, open) = made_up::situation("map-2").unwrap();
    let icons = [true, false].map(|can| {
        let c = open_this("map-2", &known, &open, Theme::Light, (1060, 640));
        let mut view = view(&known, &open);
        (view.can_place, view.can_add) = (can, can);
        show(&c.app, view);
        let screens: Vec<_> = c.by_id("Standing::glass").iter().map(Rect::of).collect();
        let (me, other) = (screens[0].middle(), screens[1].middle());
        // To the other side of this computer, which goes back to the middle of the window meanwhile.
        let to = LogicalPosition::new(me.x - (other.x - me.x) / 2.0, me.y);
        c.down(other);
        for step in 1..=10u8 {
            let part = f32::from(step) / 10.0;
            let (x, y) = (to.x - other.x, to.y - other.y);
            c.point(LogicalPosition::new(other.x + x * part, other.y + y * part));
        }
        c.up(to);
        let sides = ["Left", "Right", "Above", "Below"];
        let is_place = |heard: &String| sides.iter().any(|side| heard.ends_with(side));
        assert_eq!(c.heard.take().iter().any(is_place), can);
        c.any("IconButton").len()
    });
    assert_eq!(icons[0], icons[1] + 1);
}

#[test]
fn a_dot_says_who_is_here() {
    for theme in [Theme::Light, Theme::Dark] {
        for name in ["map-5", "nobody", "problem", "notes"] {
            let c = open(name, theme, (1060, 640));
            let picture = c.draw();
            let look = c.app.global::<Look>();
            let dots = c.any("Dot");
            assert_eq!(
                dots.len(),
                c.view.devices.len() - 1,
                "{}: all but this computer",
                c.what
            );
            for (dot, device) in dots.iter().zip(&c.view.devices[1..]) {
                let r = Rect::of(dot);
                let middle = picture.at(r.middle().x, r.middle().y);
                let plain = look.get_plain();
                let (should, ring) = match (device.needs_you, device.idle, device.here) {
                    (true, ..) => (plain.main, plain.main),
                    (_, true, _) => (plain.surface, look.get_here()),
                    (.., true) => (look.get_here(), look.get_here()),
                    _ => (plain.surface, plain.second),
                };
                assert_eq!(middle, rgb(should), "{}: {}", c.what, device.name);
                let edge = picture.at(r.x + 0.5, r.middle().y);
                assert!(
                    contrast(edge, rgb(ring)) < 1.3,
                    "{}: {}",
                    c.what,
                    device.name
                );
                assert!(
                    contrast(edge, rgb(plain.surface)) > 1.8,
                    "{}: {}",
                    c.what,
                    device.name
                );
            }
        }
    }
}

/// The frame of this computer has the colour of who controls it.
#[test]
fn a_frame_says_who_controls_it() {
    for theme in [Theme::Light, Theme::Dark] {
        for (name, is_used) in [("map-5", false), ("driven", true)] {
            let c = open(name, theme, (1060, 640));
            let look = c.app.global::<Look>();
            let glass = Rect::of(&c.any("Glass")[0]);
            let should = match is_used {
                true => look.invoke_shades(c.view.devices[1].tone).dark,
                false => look.get_bezel(),
            };
            let seen = c.draw().at(glass.x + 1.5, glass.middle().y);
            assert!(contrast(seen, rgb(should)) < 1.05, "{}: {seen:?}", c.what);
        }
    }
}

/// The name of what is open stands on a ground, and the one below the pointer on a weaker one. Around a screen
/// stands nothing, or it would look as if it had two frames.
#[test]
fn what_is_open_has_a_ground_and_no_ring() {
    for theme in [Theme::Light, Theme::Dark] {
        for (name, open_one, other) in [
            ("map-5", None, 1),
            ("map-5", None, 5),
            ("device", Some(1), 2),
            ("driven-settings", Some(0), 1),
            ("phone", Some(5), 6),
        ] {
            let c = open(name, theme, (1060, 640));
            let devices: Vec<_> = c.view.devices.iter().chain(&c.view.shelf).collect();
            let is_open = devices.iter().position(|d| d.open);
            assert_eq!(is_open, open_one, "{}", c.what);
            let (glasses, grounds) = (c.any("Glass"), c.any("Ground"));
            assert_eq!(
                (glasses.len(), grounds.len()),
                (devices.len(), devices.len())
            );
            let surface = rgb(c.app.global::<Look>().get_plain().surface);
            let far = |i: usize| {
                let (picture, ground) = (c.draw(), Rect::of(&grounds[i]));
                contrast(picture.at(ground.x + 2.5, ground.middle().y), surface)
            };
            for i in 0..devices.len() {
                let is_seen = far(i) > 1.25;
                assert_eq!(is_seen, Some(i) == open_one, "{}: {i} {}", c.what, far(i));
            }
            c.point(Rect::of(&glasses[other]).middle());
            let weak = far(other);
            assert!(
                weak > 1.05 && weak < 1.25,
                "{}: {weak} below the pointer",
                c.what
            );
            assert_eq!(c.by_id("Standing::ring").len(), 0, "{}", c.what);
            let (picture, glass) = (c.draw(), Rect::of(&glasses[open_one.unwrap_or(other)]));
            for off in [2.5, 4.5, 8.5] {
                let beside = picture.at(glass.x - off, glass.middle().y);
                assert!(
                    contrast(beside, surface) < 1.02,
                    "{}: {off} px beside it",
                    c.what
                );
            }
        }
    }
}

/// The line of the sign goes through the middle of the screen.
#[test]
fn a_sign_says_who_is_gone() {
    for theme in [Theme::Light, Theme::Dark] {
        for (name, size, gone) in [
            ("device-gone", (1060, 640), 3),
            ("no-network", (1060, 640), 6),
            ("no-network", (380, 480), 6),
            ("paused", (1060, 640), 0),
        ] {
            let c = open(name, theme, size);
            let picture = c.draw();
            let dark = rgb(c.app.global::<Look>().get_glass_off());
            let glasses = c.any("Glass");
            let devices: Vec<_> = c.view.devices.iter().chain(&c.view.shelf).collect();
            assert_eq!(glasses.len(), devices.len(), "{}", c.what);
            assert_eq!(devices.iter().filter(|d| d.gone).count(), gone, "{name}");
            for (glass, device) in glasses.iter().zip(devices).filter(|(_, d)| !d.here) {
                let middle = Rect::of(glass).middle();
                let far = contrast(picture.at(middle.x, middle.y), dark);
                let is_drawn = if device.gone { far > 1.8 } else { far == 1.0 };
                assert!(is_drawn, "{}: {}: {far}", c.what, device.name);
                // In the middle, with room around it, and large enough to be seen.
                let inside = Rect::of(glass);
                let signs = c.any("Icon").into_iter().map(|e| Rect::of(&e));
                let sign =
                    signs.filter(|s| near(s.middle().x, middle.x) && near(s.middle().y, middle.y));
                let sizes: Vec<_> = sign.map(|s| s.right - s.x).collect();
                assert_eq!(sizes.len(), usize::from(device.gone), "{}", c.what);
                let room = (inside.right - inside.x).min(inside.bottom - inside.y);
                assert!(
                    sizes
                        .iter()
                        .all(|s| (15.0..=30.0).contains(s) && *s < 0.8 * room),
                    "{sizes:?} in {room}"
                );
            }
        }
    }
}

/// No icon without a hint. It stands still below its icon, wherever the mouse is on that, and not at the edge of the app.
#[test]
fn an_icon_has_a_hint() {
    let pages = [
        ("device", "IconButton", 1),
        ("map-1", "IconButton", 1),
        ("code-types", "IconButton", 1),
        ("back-1-here", "Meaning", 4),
        ("back-one-way-here", "Meaning", 2),
    ];
    let all = pages
        .into_iter()
        .flat_map(|page| [(1060, 640), (380, 680)].map(|size| (page, size)));
    for ((name, kind, count), size) in all {
        let c = open(name, Theme::Light, size);
        let icons = c.any(kind);
        assert!(icons.len() >= count, "{}: {}", c.what, icons.len());
        for icon in &icons {
            let r = Rect::of(icon);
            c.point(LogicalPosition::new(size.0 as f32 / 2.0, 28.0));
            mock_elapsed_time(Duration::from_secs(3));
            c.point(LogicalPosition::new(r.x + 2.0, r.y + 2.0));
            let before = c.draw();
            mock_elapsed_time(Duration::from_secs(3));
            let hint = c.draw();
            let marked = hint.differs(&before);
            // Over the dark picture only its words stand out.
            let least = if c.view.page == Page::Pair { 100 } else { 400 };
            assert!(marked > least, "{}: no hint at {r:?} ({marked})", c.what);
            let place = hint.where_it_differs(&before);
            let is_right = place.y >= r.bottom && place.y < r.bottom + 14.0;
            let edges = place.x >= 7.0 && place.right <= size.0 as f32 - 7.0;
            assert!(is_right && edges, "{}: {place:?} for {r:?}", c.what);
            c.point(LogicalPosition::new(r.right - 2.0, r.bottom - 2.0));
            let moved = c.draw().where_it_differs(&hint);
            assert!(moved.x > moved.right, "{}: moved, {moved:?}", c.what);
        }
    }
}

/// Each thing has its own picture, and its word is there for a hint and for a screen reader.
#[test]
fn every_picture_of_the_line_says_what_it_is() {
    let c = open("back-1-here", Theme::Light, (1060, 640));
    let (icons, all) = (c.any("Meaning"), c.draw());
    assert_eq!(icons.len(), 4);
    let looks: HashSet<Vec<_>> = icons
        .iter()
        .map(|icon| {
            let r = Rect::of(icon);
            let dots = (0..26 * 22).map(|i| ((i % 22) as f32, (i / 22) as f32));
            dots.map(|(x, y)| all.at(r.x + x, r.y + y)).collect()
        })
        .collect();
    assert_eq!(looks.len(), 4, "two look the same");
    for (icon, sign) in icons.iter().zip(&c.view.scene.signs) {
        assert_eq!(icon.accessible_label().as_deref(), Some(&*sign.text));
        c.point(Rect::of(icon).middle());
        mock_elapsed_time(Duration::from_secs(3));
        let hint = c.any("Hint").iter().find_map(words_in);
        assert_eq!(hint.as_deref(), Some(&*sign.text));
    }
}

/// The mouse leaves, a press, another page: nothing of a hint stays.
#[test]
fn no_hint_stays() {
    type Then = fn(&Case, LogicalPosition);
    let all: [(&str, &str, &str, Then); 3] = [
        ("left", "back-1-here", "Meaning", |c, _| {
            c.point(LogicalPosition::new(530.0, 300.0))
        }),
        ("pressed", "map-1", "IconButton", |c, at| c.down(at)),
        ("turned", "back-1-here", "Meaning", |c, _| {
            let (known, open) = made_up::situation("go-1-here").expect("a page");
            show(&c.app, view(&known, &open));
        }),
    ];
    for (what, page, kind, then) in all {
        let c = open(page, Theme::Light, (1060, 640));
        let says = || c.any("Hint").iter().find_map(words_in);
        let at = Rect::of(&c.any(kind)[0]).middle();
        c.point(at);
        mock_elapsed_time(Duration::from_secs(3));
        assert!(says().is_some(), "{what}: no hint");
        then(&c, at);
        mock_elapsed_time(Duration::from_millis(50));
        assert_eq!(says(), None, "{what}");
    }
}

/// The picture below the mouse goes, or means something else. It cannot say itself that the mouse has left it.
#[test]
fn a_hint_goes_with_its_icon() {
    for at in [3, 0] {
        let c = open("back-1-here", Theme::Light, (1060, 640));
        let says = || c.any("Hint").iter().find_map(words_in);
        c.point(Rect::of(&c.any("Meaning")[at]).middle());
        mock_elapsed_time(Duration::from_secs(3));
        assert!(says().is_some(), "{at}: no hint");
        let (known, open) = made_up::situation("back-1-here").expect("a page");
        let mut after = view(&known, &open);
        match at {
            3 => after.scene.signs.truncate(3),
            _ => after.scene.signs[0].text = "Other words".into(),
        }
        show(&c.app, after);
        mock_elapsed_time(Duration::from_millis(50));
        assert_eq!(says(), None, "{at}");
    }
}

#[test]
fn the_first_and_the_smallest_window() {
    // The settings scroll, "Done" does not: it is there in every window, and nothing lies on it.
    for size in [(1060, 672), (380, 480)] {
        let c = open("settings", Theme::Light, size);
        let at = |c: &Case, word| {
            let all = c.buttons().into_iter();
            all.filter(|b| b.0 == word).map(|b| b.1).next_back()
        };
        let bar = Rect::of(&c.by_id("Side::bar")[0]);
        for (word, says) in [("Done", "Map "), ("Keys and help", "Keys ")] {
            let r = at(&c, word).expect("in sight");
            assert!(r.y > bar.y && r.bottom < c.h, "{}: {word}", c.what);
            assert_eq!(c.press(r.middle()), [says]);
        }
        // The Tab key brings the last setting above it, with the ring around it.
        let is_seen = |c: &Case| at(c, "Quit").is_some_and(|r| r.bottom + 4.0 <= bar.y);
        assert!(!is_seen(&c), "{}: this one has to scroll", c.what);
        let steps = (0..30)
            .take_while(|_| !is_seen(&c))
            .map(|_| c.key(Key::Tab));
        assert!(steps.count() < 30, "{}: never came to the end", c.what);
        assert_eq!(c.press(at(&c, "Quit").unwrap().middle()), ["Quit "]);
    }
    let app = window().unwrap();
    show(&app, View::default());
    app.show().unwrap();
    assert_eq!(app.window().size(), PhysicalSize::new(1060, 672));
    let inner = i_slint_core::window::WindowInner::from_pub(app.window()).component();
    let least = |way| {
        let tree = i_slint_core::item_tree::ItemTreeRc::borrow_pin(&inner);
        tree.as_ref().layout_info(way).min
    };
    use i_slint_core::items::Orientation::{Horizontal, Vertical};
    assert_eq!((least(Horizontal), least(Vertical)), (380.0, 480.0));
    for (room, expected) in [(432.0, 432.0), (1032.0, 480.0)] {
        app.set_room(room);
        assert_eq!(least(Vertical), expected);
    }
}

/// The middle of the ribbon in its world, drawn from the numbers of the design: beside this computer, above it, on a phone.
fn beside(x: f32) -> (f32, f32) {
    let x0 = x + 132.5;
    (
        x,
        23.0 * (x0 / 92.0 + 0.5).sin() + 6.0 * (x0 / 41.0).sin() - 1.5,
    )
}
fn upright(y: f32) -> (f32, f32) {
    (24.0 * (y / 58.0 + 0.35).sin(), y)
}
fn on_a_phone(y: f32) -> (f32, f32) {
    (25.0 * ((y + 150.0) / 48.0 + 0.4).sin(), y)
}

/// Follows each of the five bands through `inside`, where it can be seen, and compares its colour in the
/// middle and close to both of its edges. The world has its
/// middle at `zero`, and one step of it is `scale` large. How many places were looked at.
#[allow(clippy::too_many_arguments)] // one place for all kinds of ribbon
fn follow(
    at: impl Fn(f32, f32) -> [u8; 3],
    line: fn(f32) -> (f32, f32),
    band: f32,
    dim: f32,
    tones: [[u8; 3]; 4],
    (inside, zero, scale): (Rect, (f32, f32), f32),
    is_seen: impl Fn((f32, f32), (f32, f32)) -> bool,
    what: &str,
) -> usize {
    let mut seen = 0;
    // An edge is one pixel soft, a pixel is no point, and a screen may lie between two pixels.
    let close = (0.45 - 2.2 / (band * scale)).max(0.0);
    for step in -200..200i16 {
        let along = f32::from(step) * 3.0;
        let ((x, y), before, after) = (line(along), line(along - 0.5), line(along + 0.5));
        let (dx, dy) = (after.0 - before.0, after.1 - before.1);
        let long = dx.hypot(dy);
        for n in 0..15usize {
            let (i, side) = (n / 3, (n % 3) as f32 - 1.0);
            let light = [0.98, 0.74, 0.54, 0.82, 0.62][i];
            let off = (i as f32 - 2.0 + side * close) * band;
            let (x, y) = (x - dy / long * off, y + dx / long * off);
            let (px, py) = (zero.0 + x * scale, zero.1 + y * scale);
            let is_inside =
                px > inside.x && px < inside.right && py > inside.y && py < inside.bottom;
            if !is_inside || !is_seen((x, y), (px, py)) {
                continue;
            }
            let k = light * dim * 3.0;
            let (a, b) = (tones[k as usize], tones[k as usize + 1]);
            let is = at(px, py);
            for c in 0..3 {
                let (a, b) = (f32::from(a[c]), f32::from(b[c]));
                let should = a + (b - a) * k.fract();
                assert!(
                    (f32::from(is[c]) - should).abs() < 2.0,
                    "{what}: band {i} at {x} {y} is {is:?}"
                );
            }
            seen += 1;
        }
    }
    seen
}

fn tones(app: &App, tone: Tone) -> [[u8; 3]; 4] {
    let s = app.global::<Look>().invoke_shades(tone);
    [s.darkest, s.dark, s.light, s.lightest].map(rgb)
}

/// One ribbon: it leaves one screen and goes on in the next, as far away as that really stands.
#[test]
fn the_ribbon_goes_on_in_the_next_screen() {
    use Place::{Above, Below, Left, Right};
    for places in [
        &[][..],
        &[Right],
        &[Left],
        &[Above],
        &[Below],
        &[Right, Below],
        &[Left, Right, Above, Below],
    ] {
        for size in &SIZES[..4] {
            let (mut known, open) = made_up::situation("map-5").unwrap();
            known.devices.retain(|d| places.contains(&d.place));
            known.devices.iter_mut().for_each(|d| d.here = true);
            let c = open_this("map-5", &known, &open, Theme::Light, *size);
            let what = format!("{}: {places:?}", c.what);
            let picture = c.draw();
            let glasses = c.any("Glass");
            assert_eq!(glasses.len(), 1 + places.len());
            let here = Rect::of(&glasses[0]);
            let zero = (here.middle().x, here.middle().y);
            let scale =
                ((here.right - here.x - 4.0) / 265.0).max((here.bottom - here.y - 4.0) / 163.0);
            let pointer = Rect::of(&c.any("Pointer")[0]);
            let clear = |(x, y): (f32, f32)| {
                x < pointer.x - 1.0
                    || x > pointer.right + 1.0
                    || y < pointer.y - 1.0
                    || y > pointer.bottom + 1.0
            };
            for (glass, device) in glasses.iter().zip(&c.view.devices) {
                let r = Rect::of(glass);
                // The frame lies on it, and its corners are round.
                let inside = Rect {
                    x: r.x + 6.0,
                    y: r.y + 6.0,
                    right: r.right - 6.0,
                    bottom: r.bottom - 6.0,
                };
                let tones = tones(&c.app, device.tone);
                let is_here = device.place == Place::Middle;
                let has = |some: &[Place]| places.iter().any(|p| some.contains(p));
                let is_beside = match device.place {
                    Place::Middle => has(&[Left, Right]) || places.is_empty(),
                    place => [Left, Right].contains(&place),
                };
                let is_upright = if is_here {
                    has(&[Above, Below])
                } else {
                    !is_beside
                };
                let at = |x, y| picture.at(x, y);
                if is_beside {
                    let n = follow(
                        at,
                        beside,
                        17.5,
                        1.0,
                        tones,
                        (inside, zero, scale),
                        |_, p| clear(p),
                        &what,
                    );
                    assert!(n > 200, "{what}: {n} places beside");
                }
                if is_upright {
                    let dim = if is_beside { 0.84 } else { 1.0 };
                    let clear = |(x, y): (f32, f32), p| {
                        clear(p) && (!is_beside || (y - beside(x).1).abs() > 70.0)
                    };
                    let n = follow(
                        at,
                        upright,
                        17.5,
                        dim,
                        tones,
                        (inside, zero, scale),
                        clear,
                        &what,
                    );
                    assert!(
                        n > if is_beside { 5 } else { 100 },
                        "{what}: {n} places upright"
                    );
                }
            }
        }
    }
}

/// A phone has a picture of its own, and that is what lies in the list.
#[test]
fn a_phone_has_its_own_ribbon() {
    let c = open("map-5", Theme::Light, (1060, 640));
    let shades = c.app.global::<Look>().invoke_shades(Tone::Sky);
    let draw = |w, h, scale: f32| {
        let (wide, high) = (w as f32 / scale, h as f32 / scale);
        let pictures = c.app.global::<deskweave_ui::Pictures>();
        let (x, y) = (-wide / 2.0, -high / 2.0);
        let image = pictures.invoke_ribbon(shades.clone(), w, h, x, y, wide, high, Course::Phone);
        image.to_rgb8().unwrap()
    };
    let at = |p: &SharedPixelBuffer<Rgb8Pixel>, x: f32, y: f32| {
        let p = p.as_slice()[y as usize * p.width() as usize + x as usize];
        [p.r, p.g, p.b]
    };
    let large = draw(300, 600, 2.0);
    let all = Rect {
        x: 0.0,
        y: 0.0,
        right: 300.0,
        bottom: 600.0,
    };
    let world = (all, (150.0, 300.0), 2.0);
    let tones = tones(&c.app, Tone::Sky);
    let n = follow(
        |x, y| at(&large, x, y),
        on_a_phone,
        15.0,
        1.0,
        tones,
        world,
        |_, _| true,
        "large",
    );
    assert!(n > 400, "{n} places");

    let phone = c.view.devices.len();
    assert_eq!(c.view.shelf[0].kind, Kind::Phone);
    let r = Rect::of(&c.any("Glass")[phone]);
    let small = draw(17, 39, 0.13);
    let picture = c.draw();
    for y in 5..34u8 {
        for x in 3..14u8 {
            let (x, y) = (f32::from(x), f32::from(y));
            assert_eq!(
                picture.at(r.x + 2.0 + x, r.y + 2.0 + y),
                at(&small, x, y),
                "{x} {y}"
            );
        }
    }
}

/// The ribbon stands out from its ground by a soft shadow. On the light grey of who is not found yet it is no
/// harder than on the colours.
#[test]
fn the_shadow_is_as_soft_on_every_ground() {
    let c = open("map-2", Theme::Light, (1060, 640));
    let pictures = c.app.global::<deskweave_ui::Pictures>();
    let depth = |tone| {
        let shades = c.app.global::<Look>().invoke_shades(tone);
        let size = (1060, 960, -132.5, -120.0, 265.0, 240.0);
        let (w, h, x, y, wide, high) = size;
        let image = pictures.invoke_ribbon(shades, w, h, x, y, wide, high, Course::Beside);
        let image = image.to_rgb8().unwrap();
        // Where the ribbon is level: right below it, and where the shadow has ended.
        let below = beside(-46.0).1 + 2.5 * 17.5;
        let at = |more: f32| {
            let (x, y) = ((-46.0 - x) * 4.0, (below + more - y) * 4.0);
            let p = image.as_slice()[y as usize * w as usize + x as usize];
            [p.r, p.g, p.b]
        };
        contrast(at(1.0), at(19.0))
    };
    let colours = COLOURS.map(depth);
    let (least, most) = colours
        .iter()
        .fold((f32::MAX, 0.0), |(a, b), c| (c.min(a), c.max(b)));
    assert!(least > 1.2, "a shadow is seen on each: {colours:?}");
    let grey = depth(Tone::None);
    assert!((1.2..=most).contains(&grey), "{grey}, and {colours:?}");
}

/// Its name is read over any other screen, and is where it was before.
#[test]
fn who_is_pulled_keeps_a_name_that_can_be_read() {
    for theme in [Theme::Light, Theme::Dark] {
        for name in [
            "Mac",
            "A computer with a really long name, longer than its screen",
        ] {
            let (mut known, _) = made_up::situation("sending").unwrap();
            known.devices.iter_mut().for_each(|d| d.here = true);
            known.devices[0].name = name.into();
            // The side is closed: only then has a long name more room than its screen.
            let c = open_this("sending", &known, &Open::Map, theme, (1060, 640));
            c.draw();
            let glasses: Vec<_> = c.any("Glass").iter().map(Rect::of).collect();
            let named = |c: &Case| {
                let mut all = c.by_id("Standing::name").into_iter();
                let mine = all.rfind(|e| e.accessible_label().is_some_and(|l| l == name));
                Rect::of(&mine.expect("its name"))
            };
            let (from, before) = (glasses[1].middle(), named(&c));
            c.down(from);
            let plain = rgb(c.app.global::<Look>().get_plain().surface);
            // Over this computer, and those to the left, above and below.
            for i in [0, 2, 3, 4] {
                let (to, half) = (glasses[i].middle(), glasses[i].bottom - glasses[i].y);
                // So high that its name lies on the middle of that screen.
                let to = LogicalPosition::new(to.x, to.y - half * 0.6 - 10.0);
                c.point(to);
                let now = named(&c);
                let (x, y) = (to.x - from.x, to.y - from.y);
                assert!(
                    near(now.x - x, before.x) && near(now.y - y, before.y),
                    "{now:?} {before:?}"
                );
                assert!(near(now.right - x, before.right), "{now:?} {before:?}");
                let picture = c.draw();
                let line = Rect::of(c.by_id("Standing::line").last().expect("the time left"));
                let rows = [
                    (now.x - 17.0, now.y - 1.0, now.right + 4.0),
                    (now.x - 17.0, now.bottom + 1.0, now.right + 4.0),
                    (line.x, line.bottom + 1.0, line.right),
                ];
                for (left, y, right) in rows {
                    for x in left as i32..right as i32 {
                        let is = picture.at(x as f32, y);
                        let far = contrast(is, plain);
                        assert!(far < 1.02, "{}: {i}: {is:?} at {x} {y}", c.what);
                    }
                }
            }
        }
    }
}

/// The picture stands still: nobody asks for it while nothing changes, and the same one is not drawn twice.
#[test]
fn no_ribbon_is_drawn_again() {
    let c = open("sending", Theme::Light, (1060, 640));
    let pictures = c.app.global::<deskweave_ui::Pictures>();
    let draw_at = |tone, x, runs| {
        let shades = c.app.global::<Look>().invoke_shades(tone);
        let image = pictures.invoke_ribbon(shades, 90, 60, x, 0.0, 90.0, 60.0, runs);
        image.to_rgb8().unwrap()
    };
    let draw = |runs| draw_at(Tone::Sky, 0.0, runs);
    let place = |p: &SharedPixelBuffer<Rgb8Pixel>| p.as_bytes().as_ptr();
    let (one, two) = (draw(Course::Both), draw(Course::Both));
    assert_eq!(place(&one), place(&two), "it is kept");
    let others = [
        draw(Course::Beside),
        draw_at(Tone::Coral, 0.0, Course::Both),
        draw_at(Tone::Sky, 40.0, Course::Both),
    ];
    for other in others {
        assert_ne!(one.as_bytes(), other.as_bytes(), "another is another");
    }
    // Only the last few are kept. `one` still has its memory, so a new one lies elsewhere.
    for x in 1..=12 {
        draw_at(Tone::Sky, x as f32, Course::Both);
    }
    assert_ne!(place(&one), place(&draw(Course::Both)), "the oldest goes");

    let asked = Rc::new(RefCell::new(Vec::new()));
    let list = asked.clone();
    pictures.on_ribbon(move |shades, w, h, x, y, wide, high, runs| {
        let this = format!("{shades:?} {w} {h} {x} {y} {wide} {high} {runs:?}");
        list.borrow_mut().push(this);
        slint::Image::from_rgb8(SharedPixelBuffer::new(w as u32, h as u32))
    });
    c.app.window().set_size(PhysicalSize::new(1400, 860));
    c.draw();
    let all = asked.take();
    assert!(!all.is_empty());
    // A file goes on, the pointer moves, and the same is said again.
    let (mut known, open) = made_up::situation("sending").unwrap();
    let from = Rect::of(&c.any("Glass")[1]).middle();
    for part in [0.5, 0.6, 0.7] {
        known.sending = Some(made_up::sending(part));
        show(&c.app, view(&known, &open));
        c.point(from);
        mock_elapsed_time(Duration::from_millis(300));
        c.draw();
    }
    assert_eq!(asked.take(), [""; 0], "while a file goes on");
    // Who is pulled takes the picture along that it has: asked for once more, but not drawn again.
    c.down(from);
    for i in 1..20u8 {
        c.point(LogicalPosition::new(from.x + 10.0 * f32::from(i), from.y));
        c.draw();
    }
    let pulled = asked.take();
    assert_eq!(pulled.len(), 1, "{pulled:?}");
    assert!(all.contains(&pulled[0]), "{pulled:?} is not in {all:?}");
}

#[test]
fn only_a_switch_that_works_moves_by_itself() {
    let moves = |l: &deskweave_ui::Line| matches!(l.state, Switch::Working | Switch::Stopping);
    let check = |c: &Case| {
        c.draw();
        let working = c.view.right.lines.iter().any(moves);
        assert_eq!(
            c.app.window().has_active_animations(),
            working,
            "{}",
            c.what
        );
    };
    each(&[(1060, 640)], check);
    let (mut known, open) = made_up::situation("working").unwrap();
    known.devices[0].choices[0].1 = Switch::Stopping;
    let c = open_this("stopping", &known, &open, Theme::Light, (1060, 640));
    check(&c);
    assert_eq!(c.view.right.lines[0].text, "Turning off");
}

/// Without this, a part that got another name would let every check of it pass.
#[test]
fn every_part_is_found() {
    let high = [(760, 1000), (600, 1000), (380, 1000)];
    each(&[&SIZES[..], &high].concat(), |c| {
        let v = &c.view;
        let count = |kind: &str| c.any(kind).len();
        let groups = |p: &deskweave_ui::state::Part| {
            [&p.lines, &p.received, &p.arrived, &p.copied, &p.messages].map(Vec::len)
        };
        let lines = groups(&v.right).into_iter();
        if c.scrolls() {
            assert!(count("LineView") <= lines.sum(), "{}", c.what);
        } else {
            assert_eq!(
                count("LineView"),
                lines.clone().sum::<usize>(),
                "{}",
                c.what
            );
            let all = lines.filter(|n| *n > 0).count();
            assert_eq!(count("Lines"), all, "{}", c.what);
        }
        assert_eq!(count("FileView"), v.right.files.len(), "{}", c.what);
        let problem = usize::from(!v.right.said.problem.title.is_empty());
        assert_eq!(count("ProblemView"), problem, "{}", c.what);
        let map = v.page == Page::Map || v.page == Page::Side && c.w > 740.0;
        let screens = if map { v.devices.len() } else { 0 };
        assert_eq!(c.by_id("Standing::glass").len(), screens, "{}", c.what);
        assert_eq!(c.by_id("Standing::name").len(), screens, "{}", c.what);
        // In the lowest window the message takes the place of the phones.
        let shelf = map && !(c.h <= 480.0 && !v.said.is_empty());
        let shelf = if shelf { v.shelf.len() } else { 0 };
        assert_eq!(count("Glass"), screens + shelf, "{}", c.what);
        let bar = usize::from(!v.bar.text.is_empty() || !v.bar.title.is_empty());
        assert_eq!(c.by_id("App::says").len(), bar, "{}", c.what);
        let is_copied = |text: &str| {
            let (copied, messages) = (&v.right.copied, &v.right.messages);
            copied.iter().chain(messages).any(|l| l.text == text)
        };
        // Everything that is said is drawn, whole.
        let texts: HashSet<String> = c
            .any("Words")
            .iter()
            .filter_map(|e| {
                let text = e.accessible_label()?.replace('\u{a0}', " ");
                let about = e.accessible_description()?;
                assert!(
                    // Of a copied text and of a message the first lines are enough.
                    text.is_empty() || !about.contains("low") || is_copied(&text),
                    "{}: “{text}” has no room for its lines",
                    c.what
                );
                Some(text)
            })
            .collect();
        // What lies below the visible part of the side is not in the search.
        if v.page == Page::Side && c.h < HIGH.1 as f32 {
            return;
        }
        let walk = &v.scene;
        let names = walk.tiles.iter().map(|tile| tile.name.as_str());
        for text in [&*walk.title, &*walk.text]
            .into_iter()
            .chain(names)
            .filter(|t| !t.is_empty())
        {
            let text = text.replace('\u{a0}', " ");
            assert!(texts.contains(&text), "{}: “{text}” is not there", c.what);
        }
        for part in [&v.right] {
            let s = &part.said;
            let title = s.title.as_str();
            let lines = part
                .lines
                .iter()
                .flat_map(|l| [l.name.as_str(), l.text.as_str()]);
            let left = if part.files.is_empty() {
                ""
            } else if !s.running.is_empty() {
                s.running.as_str()
            } else {
                &v.remains
            };
            let own = [
                title,
                &s.from,
                &s.text,
                left,
                &s.problem.title,
                &s.problem.text,
            ];
            for text in own.into_iter().chain(lines).filter(|t| !t.is_empty()) {
                let text = text.replace('\u{a0}', " ");
                assert!(texts.contains(&text), "{}: “{text}” is not there", c.what);
            }
        }
    });
}

#[test]
fn buttons_stand_on_the_margin_too() {
    each(&SIZES, |c| {
        let (m, v) = (c.m, &c.view);
        let areas = match v.page {
            Page::Map | Page::Pair => vec![],
            Page::Side => vec![(&v.right, c.side(), c.w)],
        };
        let buttons = c.buttons();
        if c.asks() {
            // Under its text, in one row, and each as wide as the others.
            let text = Rect::of(&c.on_top("Words")[0]);
            let (first, last) = (buttons[0].1, buttons[buttons.len() - 1].1);
            assert!(
                near(first.x, text.x) && near(last.right, text.right),
                "{}",
                c.what
            );
            for (_, r) in &buttons {
                let wide = near(r.right - r.x, first.right - first.x);
                assert!(wide && near(r.y, first.y), "{}: {r:?}", c.what);
            }
            return;
        }
        for (part, from, to) in areas {
            let of = |text: &str| {
                buttons
                    .iter()
                    .find(|b| b.0 == text && b.1.x >= from)
                    .map(|b| b.1)
            };
            if !part.said.send.text.is_empty() {
                let r = of(&part.said.send.text).unwrap();
                let last = of(&part.said.send_folder.text).unwrap_or(r);
                assert!(
                    near(r.x, from + m) && near(last.right, to - m),
                    "{}: {r:?}",
                    c.what
                );
            }
            if !part.files.is_empty() {
                assert!(
                    near(of(&part.said.stop.text).unwrap().right, to - m),
                    "{}: Stop",
                    c.what
                );
            }
            let row: Vec<_> = part.presses.iter().filter_map(|p| of(&p.text)).collect();
            assert!(row.len() == part.presses.len() || c.scrolls(), "{}", c.what);
            for (i, r) in row.iter().enumerate() {
                let first = i == 0 || row[i - 1].y < r.y;
                let last = i + 1 == row.len() || row[i + 1].y > r.y;
                assert!(
                    !first || near(r.x, from + m),
                    "{}: a button begins at {}",
                    c.what,
                    r.x
                );
                let to_the_end = last && v.page == Page::Side;
                assert!(
                    !to_the_end || near(r.right, to - m),
                    "{}: a button ends at {}",
                    c.what,
                    r.right
                );
            }
        }
    });
}

#[test]
fn the_settings_say_if_nothing_shows_the_icon() {
    for (name, broke, text) in [
        ("settings", false, "Shows where your pointer is"),
        ("no-panel", false, NO_PANEL),
        ("no-panel", true, ICON_BROKE),
    ] {
        let (mut known, open) = made_up::situation(name).unwrap();
        known.icon_broke = broke;
        let lines = view(&known, &open).right.lines;
        let icon = lines.iter().find(|l| l.name == ICON);
        assert_eq!(icon.unwrap().text, text);
    }
}

/// The sentence at the top, and what stands at a switch that does not simply say on or off.
#[test]
fn how_things_are_is_said() {
    for (name, text, first_switch) in [
        (
            "device",
            "Move past the right edge of this screen to get there.",
            "Go past the right edge",
        ),
        (
            "device-left",
            "Move past the left edge of this screen to get there.",
            "Go past the left edge",
        ),
        (
            "over-there",
            "You control it now. Move past the left edge to go back, or press Right Alt twice.",
            "Go past the right edge",
        ),
        ("working", JUST_CONNECTED, "Turning on"),
        (
            "half",
            JUST_CONNECTED,
            "Waits until the \u{2068}MacBook\u{2069} allows it, too",
        ),
        (
            "nothing-on",
            "Connected. Turn on what you want to use.",
            "Use yours on it",
        ),
        ("sending", "Gets your files.", "Go past the right edge"),
        ("problem", JUST_CONNECTED, "Use yours on it"),
    ] {
        let (known, open) = made_up::situation(name).unwrap();
        let right = view(&known, &open).right;
        // A Mac has the same key under another name.
        let is_mac = cfg!(target_os = "macos");
        let key = if is_mac { "Right Option" } else { "Right Alt" };
        assert_eq!(
            (right.said.text.as_str(), right.lines[0].text.as_str()),
            (text.replace("Right Alt", key).as_str(), first_switch),
            "{name}"
        );
    }
}

/// The edge follows in small steps, and nothing runs when there is none to draw.
#[test]
fn the_edge_follows_the_files() {
    let (known, open) = made_up::situation("map-sending").unwrap();
    let c = open_this("map-sending", &known, &open, Theme::Light, (1060, 640));
    let now = || c.app.global::<deskweave_ui::Now>().get_part();
    let sent = |part: f32| {
        let mut known = known.clone();
        known.sending = Some(made_up::sending(part));
        show(&c.app, view(&known, &open));
    };
    let near = |part: f32| (now() - part).abs() < 0.01;
    // How often it moves in three seconds, looked at every 20 ms.
    let steps = || {
        let mut all = vec![now()];
        for _ in 0..150 {
            mock_elapsed_time(Duration::from_millis(20));
            all.push(now());
        }
        assert!(all.is_sorted(), "{all:?}");
        all.dedup();
        all.len() - 1
    };
    assert!(near(0.4), "it is there at once");
    sent(0.6);
    assert!(near(0.4), "not in one step");
    let first = (0..10).map(|_| {
        mock_elapsed_time(Duration::from_millis(20));
        now()
    });
    let mut first: Vec<_> = first.collect();
    first.dedup();
    assert!(first.len() <= 2, "five a second: {first:?}");
    let count = first.len() + steps();
    assert!((4..=10).contains(&count) && near(0.6), "{count} {}", now());
    assert_eq!(slint::platform::duration_until_next_timer_update(), None);
    sent(0.601);
    assert_eq!(slint::platform::duration_until_next_timer_update(), None);
    sent(0.1);
    assert!(near(0.1), "others go");

    // A page lies over the map in a narrow app, and is beside it in a wide one.
    let (_, page) = made_up::situation("sending").unwrap();
    for (width, moves) in [(740, false), (741, true)] {
        c.app.window().set_size(PhysicalSize::new(width, 640));
        for part in [0.1, 0.3] {
            let mut known = known.clone();
            known.sending = Some(made_up::sending(part));
            show(&c.app, view(&known, &page));
        }
        let next = slint::platform::duration_until_next_timer_update();
        assert_eq!(next.is_some(), moves, "{width}");
    }
    c.app.window().set_size(PhysicalSize::new(1060, 640));
    sent(0.1);

    // It is away: no screen shows them, so nothing runs.
    let mut away = known.clone();
    away.devices.iter_mut().for_each(|d| d.here = false);
    for part in [0.3, 0.6] {
        away.sending = Some(made_up::sending(part));
        show(&c.app, view(&away, &open));
        assert_eq!(slint::platform::duration_until_next_timer_update(), None);
    }

    // Nobody can see it. Then it is where it should be.
    deskweave_ui::loads::cover(&c.app, true);
    for part in [0.5, 0.4, 0.5] {
        sent(part);
        assert!(near(0.1) && steps() == 0);
    }
    deskweave_ui::loads::cover(&c.app, false);
    assert!(near(0.5) && steps() == 0);
    sent(0.7);
    mock_elapsed_time(Duration::from_millis(100));
    deskweave_ui::loads::cover(&c.app, true);
    assert_eq!(steps(), 0);
    deskweave_ui::loads::cover(&c.app, false);
    assert!(near(0.7));

    c.app.window().set_minimized(true);
    sent(0.8);
    assert!(near(0.7) && steps() == 0);
    c.app.window().set_minimized(false);
    sent(0.8);
    assert!(near(0.8), "at once: nobody saw the picture before");

    // A switch that works moves by itself, so this does not.
    let (mut known, open) = made_up::situation("working").unwrap();
    let mut both = |part| {
        known.sending = Some(made_up::sending(part));
        show(&c.app, view(&known, &open));
    };
    both(0.85);
    assert!(near(0.85) && steps() == 0);

    // The system wants that nothing moves: ten times in all.
    c.app.global::<deskweave_ui::Loom>().set_calm(true);
    for (part, is) in [(0.85, 0.8), (0.89, 0.8), (0.91, 0.9), (1.0, 1.0)] {
        sent(part);
        assert!(near(is) && steps() == 0, "{part}: {}", now());
    }
}

#[test]
fn how_much_is_sent_is_drawn() {
    let (known, open) = made_up::situation("sending").unwrap();
    let c = open_this("sending", &known, &open, Theme::Light, HIGH);
    let screen = Rect::of(&c.by_id("Standing::glass")[1]);
    let sent = |part: f32| {
        let mut known = known.clone();
        known.sending = Some(made_up::sending(part));
        show(&c.app, view(&known, &open));
        (0..30).for_each(|_| mock_elapsed_time(Duration::from_millis(100)));
        c.draw()
    };
    let [none, some, more] = [0.0, 0.25, 0.75].map(sent);
    let y = screen.y + 12.0; // above the arrow
    let light = |p: &Picture| {
        // From the left, behind the frame.
        let across = (screen.x as u16 + 4..screen.right as u16).map(f32::from);
        across.take_while(|&x| p.at(x, y) != none.at(x, y)).count() as f32
    };
    // A step draws only this much again.
    for part in [0.0, 0.25, 0.5, 0.75, 1.0] {
        sent(part);
        let strip = c.by_id("Loads::strip")[0].size().width;
        assert!(strip <= 16.0, "{part}: {strip}");
    }
    for (picture, part) in [(&some, 0.25), (&more, 0.75)] {
        let (is, should) = (light(picture), part * (screen.right - screen.x - 4.0));
        assert!((is - should).abs() < 3.0, "on the map: {is} of {should}");
    }
    let file = Rect::of(&c.any("FileView")[0]);
    let y = file.y + 4.0; // above its name
    let filled = (file.x as u16..file.right as u16)
        .filter(|&x| some.at(f32::from(x), y) != none.at(f32::from(x), y))
        .count() as f32;
    // The first is 48 MB of 53.8.
    let should = 0.25 * 53.8 / 48.0 * (file.right - file.x);
    assert!((filled - should).abs() < 6.0, "{filled} of {should}");
}

/// Slint reaches the clipboard only through a field. Nobody sees it, the keyboard stays on the button, and afterwards
/// nothing goes on waking the app.
#[test]
fn the_line_goes_to_the_clipboard_as_it_is() {
    let c = open("login-line", Theme::Light, HIGH);
    let without = c.draw();
    let buttons = c.buttons();
    let button = buttons.iter().find(|b| b.0 == "Copy the line");
    let button = &button.expect("the button").1;
    let is_reached = (0..40).any(|_| {
        c.key(Key::Tab);
        let ring = c.draw().where_it_differs(&without);
        ring.x < button.x && ring.right > button.right && near(ring.middle().y, button.middle().y)
    });
    assert!(is_reached, "Tab does not come to {button:?}");
    let before = c.draw();
    for line in [
        "exec test -e 'a b' && c",
        "spawn-at-startup \"sh\" \"-c\" \"x\"",
    ] {
        let app = c.app.as_weak();
        c.app.global::<Do>().on_act(move |act, _| {
            assert_eq!(act, Act::CopyLine);
            app.unwrap().invoke_copy(line.into());
        });
        c.key(Key::Return);
        assert_eq!(c.draw().differs(&before), 0, "the ring stays");
        let there = i_slint_core::platform::Clipboard::DefaultClipboard;
        let there = i_slint_core::with_global_context(
            || panic!("the test has a platform"),
            |it| it.platform().clipboard_text(there),
        );
        assert_eq!(there.ok().flatten().as_deref(), Some(line));
    }
    mock_elapsed_time(Duration::from_secs(3));
    let next = i_slint_core::timers::TimerList::next_timeout();
    assert!(next.is_none(), "something goes on waking the app");
}

/// The next files follow at once, and their button lies where the one before was.
#[test]
fn a_double_click_on_stop_stops_only_one() {
    for page in ["map-sending", "map-coming", "sending"] {
        let (mut known, at) = made_up::situation(page).unwrap();
        let c = open_this(page, &known, &at, Theme::Light, HIGH);
        let buttons = c.buttons();
        let stop = buttons.iter().find(|b| b.0 == "Stop").expect(page);
        let stop = stop.1.middle();
        assert_eq!(c.press(stop), ["Stop 7"], "{page}");
        known.sending.as_mut().unwrap().number = "8".into();
        show(&c.app, view(&known, &at));
        mock_elapsed_time(Duration::from_millis(100));
        assert_eq!(c.press(stop), [""; 0], "{page}");
        mock_elapsed_time(Duration::from_millis(600));
        assert_eq!(c.press(stop), ["Stop 8"], "{page}");
    }
}

/// Files begin and end at any moment, also just before a press on "Quit".
#[test]
fn the_buttons_stay_when_files_begin() {
    // Only the width breaks a line, and what lies below a low app is not found.
    for w in (380..1100).step_by(20) {
        let h = HIGH.1;
        let [quiet, moves] = ["settings", "settings-files"].map(|name| {
            let c = open(name, Theme::Light, (w, h));
            let all = c.buttons().into_iter();
            all.map(|(text, r)| (text, r.x, r.y)).collect::<Vec<_>>()
        });
        assert!(quiet.iter().any(|b| b.0 == "Quit"), "{w}x{h}");
        assert_eq!(quiet, moves, "{w}x{h}");
    }
}

/// It was meant for what stood there before. Nothing else on the page waits for that.
#[test]
fn a_press_for_stop_does_not_show_the_files_and_the_other_way_round() {
    let (coming, at) = made_up::situation("map-coming").unwrap();
    let (arrived, _) = made_up::situation("map-arrived").unwrap();
    let c = open_this("map-coming", &coming, &at, Theme::Light, HIGH);
    let middle = |name: &str| {
        let all = c.buttons();
        all.iter().find(|b| b.0 == name).expect(name).1.middle()
    };
    let shows = "Reveal Invoice March.pdf";
    for (known, name, does) in [(&arrived, "Show", shows), (&coming, "Stop", "Stop 7")] {
        show(&c.app, view(known, &at));
        mock_elapsed_time(Duration::from_millis(100));
        let button = middle(name);
        assert_eq!(c.press(button), [""; 0], "{name}");
        let screens = c.by_id("Standing::glass");
        let other = c.app.get_devices().iter().position(|d| d.name == "MacBook");
        let other = Rect::of(&screens[other.expect("there")]).middle();
        assert_eq!(c.press(other), ["Open mac"], "{name}");
        mock_elapsed_time(Duration::from_millis(600));
        assert_eq!(c.press(button), [does], "{name}");
        mock_elapsed_time(Duration::from_millis(600));
    }
    // The same with the keyboard on it.
    for (before, was, known, does) in [
        (&coming, "Stop 7", &arrived, shows),
        (&arrived, shows, &coming, "Stop 7"),
    ] {
        let start = || open_this("map-coming", before, &at, Theme::Light, HIGH);
        let c = start();
        let steps = (1..30).find(|_| {
            c.key(Key::Tab);
            c.key(Key::Return);
            c.heard.take() == [was]
        });
        let c = start();
        (0..steps.expect(was)).for_each(|_| c.key(Key::Tab));
        show(&c.app, view(known, &at));
        mock_elapsed_time(Duration::from_millis(100));
        c.key(Key::Return);
        assert_eq!(c.heard.take(), [""; 0], "{does}");
        mock_elapsed_time(Duration::from_millis(600));
        c.key(Key::Return);
        assert_eq!(c.heard.take(), [does]);
    }
}

/// Up where they leave, down where they arrive. And what this computer has to say stays below it.
#[test]
fn the_arrows_say_from_where_to_where() {
    for (page, is_up) in [
        ("map-sending", [true, false]),
        ("map-coming", [false, true]),
    ] {
        let (mut known, at) = made_up::situation(page).unwrap();
        let c = open_this(page, &known, &at, Theme::Light, HIGH);
        let picture = c.draw();
        let icons = c.any("Icon");
        let screens = c.by_id("Standing::glass");
        for (name, is_up) in ["Home PC", "MacBook"].into_iter().zip(is_up) {
            let at = c.app.get_devices().iter().position(|d| d.name == name);
            let screen = Rect::of(&screens[at.expect(name)]);
            let inside = |r: &Rect| {
                r.x > screen.x
                    && r.right < screen.right
                    && r.y > screen.y
                    && r.bottom < screen.bottom
            };
            let icon = icons.iter().map(Rect::of).find(inside).expect(name);
            // On an arm of the one, and on an arm of the other.
            let white = |y: f32| {
                let unit = (icon.right - icon.x) / 24.0;
                picture
                    .at(icon.x + 8.5 * unit, icon.y + y * unit)
                    .iter()
                    .all(|c| *c > 150)
            };
            assert_eq!([white(8.0), white(12.5)], [is_up, !is_up], "{page}: {name}");
        }
        known.driven = "mac".into();
        show(&c.app, view(&known, &at));
        let says = deskweave_ui::words::used_by("MacBook");
        let all = c.any("Words");
        assert!(
            all.iter()
                .filter_map(|e| e.accessible_label())
                .any(|text| text == says),
            "{page}"
        );
    }
}
