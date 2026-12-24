// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: shared/traymenu.js

//! What the icon shows, its menu and its pictures: the same on all systems. How it gets into the panel
//! is in `icon.rs` and `windows_icon.rs`.

use deskweave_core::name;
use std::time::Duration;
#[cfg(target_os = "linux")]
use std::time::Instant;

use log::info;

use crate::changes::Changes;
#[cfg(target_os = "linux")]
use crate::icon::Note;
use crate::icon::show;

/// Many changes at once are one new look.
pub const PAUSE: Duration = Duration::from_millis(250);
const MAX_STOPS: usize = 8;
/// After a failure.
pub const AGAIN: Duration = Duration::from_secs(30);
/// For a panel that is slow to answer when we leave. Else it takes no time.
pub const TIME_TO_LEAVE: Duration = Duration::from_millis(1500);
/// So that nobody in the network can fill the screen. For each kind of pop-up.
pub const BETWEEN_POP_UPS: Duration = Duration::from_secs(10);

/// What there is to see.
#[derive(Default)]
pub struct View {
    pub paused: bool,
    /// The names of the paired devices that are here.
    pub connected: Vec<String>,
    /// "home", or with the name of the other device "driving" or "driven".
    pub pointer: (&'static str, String),
    /// The number of each transfer, the name of the device, and whether it comes from there.
    pub moving: Vec<(u64, String, bool)>,
    /// Whether there is a window to open.
    pub window: bool,
    /// Those who want to connect now.
    pub requests: Vec<Request>,
    /// About dragged files.
    #[cfg(target_os = "linux")]
    pub note: Option<Note>,
    /// When there will be something else to see, if nothing changes before.
    #[cfg(target_os = "linux")]
    pub again: Option<Instant>,
}

pub struct Request {
    /// The ID of the device and the code: another request has another code.
    pub key: (String, String),
    pub name: String,
    pub is_phone: bool,
}

/// What the user wants.
#[derive(Debug, PartialEq)]
pub enum Press {
    GoHome,
    Stop(u64),
    Pause(bool),
    Open,
    Quit,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum State {
    #[default]
    Nobody,
    Connected,
    /// The pointer is on the other one.
    Away,
    /// The other one uses this computer.
    Used,
    Moving,
    Off,
}

impl View {
    pub fn state(&self) -> State {
        match self.pointer.0 {
            _ if self.paused => State::Off,
            "driving" => State::Away,
            "driven" => State::Used,
            _ if !self.moving.is_empty() => State::Moving,
            _ if !self.connected.is_empty() => State::Connected,
            _ => State::Nobody,
        }
    }

    pub fn menu(&self) -> Vec<Item> {
        let device = &self.pointer.1;
        let how = match self.state() {
            State::Off => "Turned off for now".to_owned(),
            State::Away => format!("The pointer is on {device}"),
            State::Used => format!("{device} uses this computer"),
            _ if self.connected.is_empty() => "Nobody is here".to_owned(),
            _ => format!("Connected: {}", self.connected.join(", ")),
        };
        let mut items = vec![Item::text(HOW, how)];
        if self.state() == State::Away {
            items.push(Item::button(GO_HOME, "Bring the pointer back"));
        }
        if !self.moving.is_empty() {
            items.push(Item::line(LINE));
        }
        for (transfer, device, comes) in self.moving.iter().take(MAX_STOPS) {
            // Its own number, so that a click on an old menu never stops another one.
            if let Ok(id) = i32::try_from(transfer + FIRST_STOP) {
                let what = if *comes {
                    "receiving from"
                } else {
                    "sending to"
                };
                items.push(Item::button(id, &format!("Stop {what} {device}")));
            }
        }
        items.push(Item::line(LINE + 1));
        items.push(if self.paused {
            Item::button(GO_ON, "Turn on again")
        } else {
            Item::button(PAUSE_ALL, "Turn off for now")
        });
        if self.window {
            items.push(Item::button(OPEN, concat!("Open ", name!())));
        }
        let quit = "Quit (this computer cannot be reached then)";
        items.push(Item::button(QUIT, quit));
        items
    }
}

const HOW: i32 = 1;
const GO_HOME: i32 = 2;
/// Two numbers, so that a click on an old menu never does the opposite.
const PAUSE_ALL: i32 = 3;
const GO_ON: i32 = 8;
pub const OPEN: i32 = 4;
const QUIT: i32 = 5;
const LINE: i32 = 6;
const FIRST_STOP: u64 = 100;

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: i32,
    /// Empty: a line between two parts.
    pub label: String,
    pub enabled: bool,
}

/// One marks the next letter as a shortcut, two are the character itself.
const MARK: (char, &str) = match cfg!(windows) {
    true => ('&', "&&"),
    false => ('_', "__"),
};

impl Item {
    fn text(id: i32, label: String) -> Self {
        Self {
            id,
            label: label.replace(MARK.0, MARK.1),
            enabled: false,
        }
    }

    fn button(id: i32, label: &str) -> Self {
        let text = Self::text(id, label.to_owned());
        Self {
            enabled: true,
            ..text
        }
    }

    fn line(id: i32) -> Self {
        Self::text(id, String::new())
    }
}

/// What a click on this number asks for, if the menu offers it now.
pub fn press(items: &[Item], id: i32) -> Option<Press> {
    let item = items.iter().find(|item| item.id == id)?;
    if !item.enabled {
        return None;
    }
    Some(match id {
        GO_HOME => Press::GoHome,
        PAUSE_ALL => Press::Pause(true),
        GO_ON => Press::Pause(false),
        OPEN => Press::Open,
        QUIT => Press::Quit,
        stop => Press::Stop(u64::try_from(stop).ok()?.checked_sub(FIRST_STOP)?),
    })
}

/// Shows the icon while it is on, until the daemon stops. `view`: `None` while it is off. `shown`
/// hears whether there is a panel for it, often without a change. `wait`: for tests, in place of the
/// two long times.
pub async fn run(
    changes: &Changes,
    view: impl Fn() -> Option<View>,
    press: impl Fn(Press),
    stops: impl Fn() -> bool,
    shown: impl Fn(bool),
    wait: Option<Duration>,
) {
    let view = || if stops() { None } else { view() };
    let mut changed = changes.subscribe();
    let mut is_first = true;
    loop {
        while view().is_none() {
            is_first = true;
            if stops() {
                return;
            }
            let _ = changed.changed().await;
        }
        if let Err(problem) = show(changes, &view, &press, &shown, wait, &mut is_first).await {
            if is_first {
                info!("no icon in the panel: {problem}");
            }
            shown(false);
            // Once by itself, because the desktop can start after us. Then only when something
            // changes: a daemon at rest does not wake up.
            let mut later = changes.subscribe();
            let again = async {
                tokio::time::sleep(wait.unwrap_or(AGAIN)).await;
                if !is_first {
                    let _ = later.changed().await;
                }
            };
            let off = async {
                while view().is_some() {
                    let _ = changed.changed().await;
                    tokio::time::sleep(PAUSE).await;
                }
            };
            tokio::select! {
                () = again => {}
                () = off => {}
            }
            is_first = false;
        }
    }
}

impl State {
    /// Some panels read markup here, so it has no name in it.
    pub fn hint(self) -> &'static str {
        match self {
            Self::Nobody => "Nobody is here",
            Self::Connected => "Connected",
            Self::Away => "The pointer is on another computer",
            Self::Used => "Another computer uses this one",
            Self::Moving => "Something is on its way",
            Self::Off => "Turned off for now",
        }
    }
}

/// The pictures are drawn on so many fields in each direction.
const FIELDS: usize = 22;

/// Two small computers, this one on the left. The one with the pointer is filled, and below them is
/// what goes on between them. Row by row, `side` pixels each: all edges are at whole pixels, so it is
/// sharp in each size.
pub fn draw(state: State, side: usize) -> Vec<bool> {
    let mut pixels = vec![false; side * side];
    let mut fill = |left: usize, top: usize, width: usize, height: usize, on: bool| {
        for row in top..top + height {
            pixels[row * side + left..][..width].fill(on);
        }
    };
    let at = |field: usize| (field * side + FIELDS / 2) / FIELDS;
    // One step of a slanted line, and how thick a line is.
    let (step, thick) = ((side / FIELDS).max(1), at(2).max(2));
    let filled = match state {
        State::Nobody | State::Used => [true, false],
        State::Connected | State::Moving => [true, true],
        State::Away => [false, true],
        State::Off => [false, false],
    };
    for (left, filled) in [0, 12].into_iter().zip(filled) {
        let (start, width, height) = (at(left), at(left + 10) - at(left), at(9) - at(1));
        fill(start, at(1), width, height, true);
        let (inside, below) = (width - 2 * step, height - 2 * step);
        fill(start + step, at(1) + step, inside, below, filled);
        let middle = at(left + 4);
        fill(middle, at(9), at(left + 6) - middle, at(11) - at(9), true);
        let foot = at(left + 2);
        fill(foot, at(11), at(left + 8) - foot, step, true);
    }
    let (start, end, middle) = (at(4), at(18), at(17));
    let mut fill = |left, top, width, height| fill(left, top, width, height, true);
    match state {
        State::Nobody => {}
        // A cable.
        State::Connected => {
            for left in [start, end - thick] {
                fill(left, at(14), thick, middle - at(14));
            }
            fill(start, middle, end - start, thick);
        }
        State::Away | State::Used => {
            fill(start, middle, end - start, thick);
            for i in (0..=side - middle - thick).step_by(step) {
                let left = match state {
                    State::Away => end - step - i,
                    _ => start + i,
                };
                fill(left, middle - i, step, thick + 2 * i);
            }
        }
        State::Moving => {
            for left in [start, (start + end - thick) / 2, end - thick] {
                fill(left, middle, thick, thick);
            }
        }
        // Crossed out.
        State::Off => {
            let size = at(7);
            for i in (0..size).step_by(step) {
                fill(at(7) + i, at(14) + i, thick, step);
                fill(at(7) + size - step - i, at(14) + i, thick, step);
            }
        }
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The smallest one is for Windows at 100 percent.
    #[test]
    fn each_state_has_a_picture_of_its_own() {
        use State::{Away, Connected, Moving, Nobody, Off, Used};
        for side in [16, 20, 22, 24, 28, 32, 44] {
            let all = [Nobody, Connected, Away, Used, Moving, Off].map(|state| draw(state, side));
            for (i, picture) in all.iter().enumerate() {
                assert_eq!(picture.len(), side * side);
                assert!(!all[..i].contains(picture), "picture {i} with {side}");
            }
        }
    }

    /// The filled computer has the pointer, and what is below says the rest.
    #[test]
    fn the_pictures_and_their_words_are_as_they_should_be() {
        use State::{Away, Connected, Moving, Nobody, Off, Used};
        let first = "
            ......................  ......................  ......................
            ##########..##########  ##########..##########  ##########..##########
            ##########..#........#  ##########..##########  #........#..##########
            ##########..#........#  ##########..##########  #........#..##########
            ##########..#........#  ##########..##########  #........#..##########
            ##########..#........#  ##########..##########  #........#..##########
            ##########..#........#  ##########..##########  #........#..##########
            ##########..#........#  ##########..##########  #........#..##########
            ##########..##########  ##########..##########  ##########..##########
            ....##..........##....  ....##..........##....  ....##..........##....
            ....##..........##....  ....##..........##....  ....##..........##....
            ..######......######..  ..######......######..  ..######......######..
            ......................  ......................  ......................
            ......................  ......................  ......................
            ......................  ....##..........##....  ..............#.......
            ......................  ....##..........##....  ..............##......
            ......................  ....##..........##....  ..............###.....
            ......................  ....##############....  ....##############....
            ......................  ....##############....  ....##############....
            ......................  ......................  ..............###.....
            ......................  ......................  ..............##......
            ......................  ......................  ..............#.......";
        let second = "
            ......................  ......................  ......................
            ##########..##########  ##########..##########  ##########..##########
            ##########..#........#  ##########..##########  #........#..#........#
            ##########..#........#  ##########..##########  #........#..#........#
            ##########..#........#  ##########..##########  #........#..#........#
            ##########..#........#  ##########..##########  #........#..#........#
            ##########..#........#  ##########..##########  #........#..#........#
            ##########..#........#  ##########..##########  #........#..#........#
            ##########..##########  ##########..##########  ##########..##########
            ....##..........##....  ....##..........##....  ....##..........##....
            ....##..........##....  ....##..........##....  ....##..........##....
            ..######......######..  ..######......######..  ..######......######..
            ......................  ......................  ......................
            ......................  ......................  ......................
            .......#..............  ......................  .......##....##.......
            ......##..............  ......................  ........##..##........
            .....###..............  ......................  .........####.........
            ....##############....  ....##....##....##....  ..........##..........
            ....##############....  ....##....##....##....  .........####.........
            .....###..............  ......................  ........##..##........
            ......##..............  ......................  .......##....##.......
            .......#..............  ......................  ......................";
        for (states, rows) in [
            ([Nobody, Connected, Away], first),
            ([Used, Moving, Off], second),
        ] {
            let pictures = states.map(|state| draw(state, FIELDS));
            let row = |at: usize| {
                let row = |picture: &Vec<bool>| -> String {
                    let pixels = picture[at * FIELDS..][..FIELDS].iter();
                    pixels.map(|&on| if on { '#' } else { '.' }).collect()
                };
                pictures.iter().map(row).collect::<Vec<_>>().join("  ")
            };
            let drawn: Vec<_> = (0..FIELDS).map(row).collect();
            let meant: Vec<_> = rows.trim().lines().map(str::trim).collect();
            assert_eq!(drawn, meant, "{states:?}");
        }
        let hints = [Nobody, Connected, Away, Used, Moving, Off].map(State::hint);
        let meant = [
            "Nobody is here",
            "Connected",
            "The pointer is on another computer",
            "Another computer uses this one",
            "Something is on its way",
            "Turned off for now",
        ];
        assert_eq!(hints, meant);
    }

    #[test]
    fn each_line_of_the_menu_does_what_it_says() {
        let mut view = View {
            window: true,
            connected: vec!["Desk".to_owned()],
            pointer: ("driving", "Desk".to_owned()),
            moving: vec![(7, "Desk".to_owned(), true)],
            ..View::default()
        };
        let does = |view: &View| {
            let items = view.menu();
            let does = |item: &Item| Some((item.label.clone(), press(&items, item.id)?));
            items.iter().filter_map(does).collect::<Vec<_>>()
        };
        let mut meant = [
            ("Bring the pointer back", Press::GoHome),
            ("Stop receiving from Desk", Press::Stop(7)),
            ("Turn off for now", Press::Pause(true)),
            ("Open Weave", Press::Open),
            (QUIT_TEXT, Press::Quit),
        ]
        .map(|(label, press)| (label.to_owned(), press));
        assert_eq!(does(&view), meant);
        // An old menu cannot do what is not offered any more.
        assert_eq!(press(&View::default().menu(), GO_HOME), None);

        (view.paused, view.pointer) = (true, Default::default());
        meant[2] = ("Turn on again".to_owned(), Press::Pause(false));
        assert_eq!(does(&view), meant[1..]);
    }

    fn labels(view: &View) -> Vec<String> {
        let items = view.menu().into_iter();
        let items = items.filter(|item| !item.label.is_empty());
        items.map(|item| item.label).collect()
    }

    const QUIT_TEXT: &str = "Quit (this computer cannot be reached then)";

    /// From traymenu.js: only what is possible now is in the menu.
    #[test]
    fn the_menu_has_only_what_can_be_done_now() {
        let mut view = View::default();
        assert_eq!(view.state(), State::Nobody);
        assert_eq!(
            labels(&view),
            ["Nobody is here", "Turn off for now", QUIT_TEXT]
        );

        let phone = format!("my{}phone", MARK.0);
        view.window = true;
        view.connected = vec!["Desk".to_owned(), phone.clone()];
        assert_eq!(view.state(), State::Connected);
        let shown = format!("my{}phone", MARK.1);
        let how = &*format!("Connected: Desk, {shown}");
        let end = ["Turn off for now", "Open Weave", QUIT_TEXT];
        assert_eq!(labels(&view), [&[how], &end[..]].concat());

        view.moving = vec![(3, phone, true), (4, "Desk".to_owned(), false)];
        assert_eq!(view.state(), State::Moving);
        let stops = [
            &*format!("Stop receiving from {shown}"),
            "Stop sending to Desk",
        ];
        assert_eq!(labels(&view), [&[how], &stops[..], &end[..]].concat());

        view.pointer = ("driven", "Desk".to_owned());
        assert_eq!(view.state(), State::Used);
        assert_eq!(labels(&view)[0], "Desk uses this computer");

        view.pointer = ("driving", "Desk".to_owned());
        assert_eq!(view.state(), State::Away);
        let home = ["The pointer is on Desk", "Bring the pointer back"];
        assert_eq!(labels(&view), [&home[..], &stops[..], &end[..]].concat());

        view.paused = true;
        assert_eq!(view.state(), State::Off);
        let labels = labels(&view);
        assert_eq!(labels[0], "Turned off for now");
        assert!(labels.contains(&"Turn on again".to_owned()), "{labels:?}");
    }

    #[test]
    fn many_transfers_do_not_fill_the_screen() {
        let moving = (1..=1000).map(|id| (id, "Desk".to_owned(), true));
        let view = View {
            moving: moving.collect(),
            ..View::default()
        };
        assert_eq!(labels(&view).len(), MAX_STOPS + 3);
        let mut ids: Vec<i32> = view.menu().iter().map(|item| item.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), view.menu().len());
    }
}
