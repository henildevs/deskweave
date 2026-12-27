// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: shared/traymenu.js

//! What the icon shows, its menu and its pictures: the same on all systems. How it gets into the panel
//! is in `icon.rs` and `windows_icon.rs`.

use deskweave_core::name;
#[cfg(target_os = "linux")]
use std::cell::Cell;
#[cfg(target_os = "linux")]
use std::rc::Rc;
use std::time::{Duration, Instant};

use log::info;
#[cfg(any(target_os = "macos", test))]
use serde::{Deserialize, Serialize};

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
const BETWEEN_POP_UPS: Duration = Duration::from_secs(10);

/// What there is to see.
#[derive(Default)]
pub struct View {
    pub paused: bool,
    /// The names of the paired devices that are here.
    pub connected: Vec<String>,
    /// "home", or with the name of the other device "driving" or "driven".
    pub pointer: (&'static str, String),
    #[cfg(feature = "screen")]
    pub seen_by: Option<Looker>,
    /// The number of each transfer, the name of the device, and whether it comes from there.
    pub moving: Vec<(u64, String, bool)>,
    /// Whether there is a window to open.
    pub window: bool,
    /// Those who want to connect now.
    pub requests: Vec<Request>,
    /// About dragged files, the oldest first.
    #[cfg(target_os = "linux")]
    pub notes: Vec<Note>,
    /// Files for a computer that has to come back first.
    #[cfg(target_os = "linux")]
    pub waiting: Vec<u64>,
    /// When there will be something else to see, if nothing changes before.
    #[cfg(not(target_os = "macos"))]
    pub again: Option<Instant>,
    /// The desktop may show that something is shared, but nobody uses it now. Those who may, and are here.
    pub ready: Option<Vec<String>>,
    /// The desktop did not allow that the mouse goes to another computer.
    #[cfg(target_os = "linux")]
    pub stays: bool,
    /// A pop-up has said so. Once for each start of Weave: it is not the icon that remembers it, as that comes and goes.
    #[cfg(target_os = "linux")]
    pub told_stays: Rc<Cell<bool>>,
    /// Which computer went or is back.
    #[cfg(not(target_os = "macos"))]
    pub arrivals: crate::arrivals::News,
}

pub struct Request {
    /// The ID of the device and the code: another request has another code.
    pub key: (String, String),
    pub name: String,
    pub is_phone: bool,
}

/// What to do with a request. There is no "Yes" in a pop-up: that is worth nothing before the user has seen
/// the code.
pub fn advice(has_window: bool) -> &'static str {
    match has_window {
        true => concat!("Compare the code in ", name!(), " before you accept."),
        false => "To see the code, type:  deskweave devices",
    }
}

/// Which requests had their pop-up: each has one, and they come one after the other.
#[derive(Default)]
pub struct Told {
    keys: Vec<(String, String)>,
    /// Of the last pop-up, and when it came.
    asks: (String, String),
    last: Option<Instant>,
    /// Between two of them.
    pub pause: Duration,
}

impl Told {
    /// `wait`: for tests, in place of the pause.
    pub fn new(wait: Option<Duration>) -> Self {
        Self {
            pause: wait.unwrap_or(BETWEEN_POP_UPS),
            ..Self::default()
        }
    }

    /// Forgets those that wait no longer. Whether the last pop-up is over with that.
    pub fn is_over(&mut self, requests: &[Request]) -> bool {
        let waits = |key: &(String, String)| requests.iter().any(|r| r.key == *key);
        self.keys.retain(waits);
        !waits(&self.asks)
    }

    fn first_new<'a>(&self, requests: &'a [Request]) -> Option<&'a Request> {
        requests.iter().find(|r| !self.keys.contains(&r.key))
    }

    /// When the next one may show itself.
    pub fn next_at(&self, requests: &[Request]) -> Option<Instant> {
        self.first_new(requests)?;
        Some(
            self.last
                .map_or_else(Instant::now, |last| last + self.pause),
        )
    }

    /// The next one. It has its pop-up now.
    pub fn next<'a>(&mut self, requests: &'a [Request]) -> Option<&'a Request> {
        let request = self.first_new(requests)?;
        self.asks = request.key.clone();
        self.keys.push(request.key.clone());
        self.last = Some(Instant::now());
        Some(request)
    }
}

/// Who sees this screen, and since when.
#[cfg(feature = "screen")]
#[derive(Clone, Debug, PartialEq)]
pub struct Looker {
    pub device: String,
    pub name: String,
    pub since: Option<String>,
}

/// What the user wants.
#[derive(Debug, PartialEq)]
pub enum Press {
    GoHome,
    #[cfg(target_os = "linux")]
    AskAgain,
    Stop(u64),
    /// To whom [`stop_showing`] has given this number.
    #[cfg(feature = "screen")]
    StopShowing(i32),
    Pause(bool),
    Open,
    Quit,
}

#[cfg_attr(any(target_os = "macos", test), derive(Serialize, Deserialize))]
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
    /// Somebody sees this screen. That comes before all else.
    #[cfg(feature = "screen")]
    Seen,
    Off,
}

impl View {
    pub fn state(&self) -> State {
        #[cfg(feature = "screen")]
        if self.seen_by.is_some() {
            return State::Seen;
        }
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
        let mut items = Vec::new();
        #[cfg(feature = "screen")]
        if let Some(Looker {
            device,
            name,
            since,
        }) = &self.seen_by
        {
            items.push(Item::text(SEEN, format!("{name} sees this screen")));
            if let Some(since) = since {
                items.push(Item::text(SINCE, format!("Since {since}")));
            }
            items.push(Item::line(LINES_OF_SEEN[0]));
            items.push(Item::button(stop_showing(device), "Stop showing it"));
            items.push(Item::line(LINES_OF_SEEN[1]));
        }
        let is_away = !self.paused && self.pointer.0 == "driving";
        let how = match self.pointer.0 {
            _ if self.paused => "Turned off for now".to_owned(),
            "driving" => format!("The pointer is on {device}"),
            "driven" => format!("{device} uses this computer"),
            _ if self.connected.is_empty() => "Nobody is here".to_owned(),
            _ => format!("Connected: {}", self.connected.join(", ")),
        };
        items.push(Item::text(HOW, how));
        if let Some(ready) = &self.ready {
            let ready = match &ready[..] {
                [] => String::new(),
                names => format!("Ready for {}. ", names.join(", ")),
            };
            items.push(Item::text(
                READY,
                ready + concat!("Nobody is in control through ", name!()),
            ));
        }
        #[cfg(target_os = "linux")]
        if self.stays {
            items.push(Item::button(ASK_AGAIN, "The mouse stays here. Ask again"));
        }
        if is_away {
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
const READY: i32 = 9;
#[cfg(target_os = "linux")]
const ASK_AGAIN: i32 = 10;
const LINE: i32 = 6;
#[cfg(feature = "screen")]
const SEEN: i32 = 11;
#[cfg(feature = "screen")]
const SINCE: i32 = 12;
#[cfg(feature = "screen")]
const LINES_OF_SEEN: [i32; 2] = [14, 15];
const FIRST_STOP: u64 = 100;
#[cfg(feature = "screen")]
const FIRST_STOP_SHOWING: i32 = 1 << 30;

/// The entry that ends the look of this device. Always the same number, so that a click on an old menu still means the
/// device that the menu named.
// ponytail: two devices with one number are stopped together, which is one case in half a billion.
#[cfg(feature = "screen")]
pub fn stop_showing(device: &str) -> i32 {
    let mix = |mix: i32, b: u8| mix.wrapping_mul(31).wrapping_add(b.into());
    FIRST_STOP_SHOWING + (device.bytes().fold(0, mix) & (FIRST_STOP_SHOWING / 2 - 1))
}

#[cfg_attr(any(target_os = "macos", test), derive(Serialize, Deserialize))]
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub id: i32,
    /// Empty: a line between two parts.
    pub label: String,
    pub enabled: bool,
}

/// One marks the next letter as a shortcut, two are the character itself. On a Mac nothing does.
const MARK: (char, &str) = if cfg!(windows) {
    ('&', "&&")
} else if cfg!(target_os = "macos") {
    ('_', "_")
} else {
    ('_', "__")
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
    // Also a moment later: "Always" must not outlive it.
    #[cfg(feature = "screen")]
    if id >= FIRST_STOP_SHOWING {
        return Some(Press::StopShowing(id));
    }
    let item = items.iter().find(|item| item.id == id)?;
    if !item.enabled {
        return None;
    }
    Some(match id {
        GO_HOME => Press::GoHome,
        #[cfg(target_os = "linux")]
        ASK_AGAIN => Press::AskAgain,
        PAUSE_ALL => Press::Pause(true),
        GO_ON => Press::Pause(false),
        OPEN => Press::Open,
        QUIT => Press::Quit,
        stop => Press::Stop(u64::try_from(stop).ok()?.checked_sub(FIRST_STOP)?),
    })
}

/// Whether people can see the icon.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seen {
    Yes,
    /// There is no place for it now.
    No,
    /// What shows it is not there, or broke.
    Broken,
}

/// Shows the icon while it is on, until the daemon stops. `view`: `None` while it is off. `shown`
/// hears whether it is seen, often without a change. `wait`: for tests, in place of the
/// two long times.
pub async fn run(
    changes: &Changes,
    view: impl Fn() -> Option<View>,
    press: impl Fn(Press),
    stops: impl Fn() -> bool,
    shown: impl Fn(Seen),
    wait: Option<Duration>,
) {
    let view = || if stops() { None } else { view() };
    let is_there = |is| shown(if is { Seen::Yes } else { Seen::No });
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
        if let Err(problem) = show(changes, &view, &press, &is_there, wait, &mut is_first).await {
            if is_first {
                info!("no icon in the panel: {problem}");
            }
            shown(Seen::Broken);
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
            #[cfg(feature = "screen")]
            Self::Seen => "Another computer sees this screen",
            Self::Off => "Turned off for now",
        }
    }
}

/// The outline of the W, a letter of our heading font (its licence: `deskweave-ui/ui/font-license.txt`).
/// From the left and from the line it stands on, 1057 wide and 729 high.
const W: [(f32, f32); 22] = [
    (183., 0.),
    (0., 729.),
    (195., 729.),
    (273., 353.),
    (304., 170.),
    (314., 170.),
    (348., 352.),
    (429., 729.),
    (633., 729.),
    (714., 362.),
    (752., 168.),
    (760., 168.),
    (791., 364.),
    (865., 729.),
    (1057., 729.),
    (877., 0.),
    (642., 0.),
    (569., 332.),
    (533., 520.),
    (526., 520.),
    (490., 332.),
    (418., 0.),
];

/// What is below the W tells the state, and with a sign the W stands still. Without one it is in the middle, like
/// all else in a panel. Two bars if all is off. Row by row, `side` pixels each: how much of each pixel is covered,
/// up to 255. Made for 24 pixels. `side` is even and at least 16. Level and upright edges are at whole pixels, so
/// they are sharp in each size.
pub fn draw(state: State, side: usize) -> Vec<u8> {
    let size = side as f32;
    let whole = |of_24: f32| (of_24 * size / 24.0).round().max(1.0);
    let (left, right) = (whole(1.0), size - whole(1.0));
    // The line below the W, and how far a sign on it stands out above and below.
    let (thick, wing) = (whole(2.6).max(2.0), whole(2.9));
    let (low, high) = (size - wing, size - wing - thick);
    let bar =
        |left, top, right, bottom| vec![(left, top), (right, top), (right, bottom), (left, bottom)];

    let mut shapes = Vec::new();
    if state != State::Off {
        let foot = high - wing - whole(0.8);
        let tall = whole(14.0).min(foot);
        let foot = match state {
            State::Nobody => ((size + tall) / 2.0).floor(),
            _ => foot,
        };
        let place = |(x, y)| (left + x * (right - left) / 1057.0, foot - y * tall / 729.0);
        shapes.push(W.map(place).to_vec());
    }
    match state {
        State::Nobody => {}
        // A thread: one wave.
        State::Connected => {
            // A little higher than in the logo, or it looks like a level line in a small size.
            let swing = whole(1.9).max(2.0);
            let point = |x: usize| {
                let turn = (x as f32 - left) / (right - left) * std::f32::consts::TAU;
                (x as f32, high - swing * turn.sin())
            };
            let above = (left as usize..=right as usize).map(point);
            let below = above.clone().rev().map(|(x, y)| (x, y + thick));
            shapes.push(above.chain(below).collect());
        }
        // An arrow to the other one, or from there.
        State::Away | State::Used => {
            let neck = right - whole(7.5);
            let mut arrow = vec![
                (left, high),
                (neck, high),
                (neck, high - wing),
                (right, high + thick / 2.0),
                (neck, low + wing),
                (neck, low),
                (left, low),
            ];
            if state == State::Used {
                arrow.iter_mut().for_each(|(x, _)| *x = size - *x);
            }
            shapes.push(arrow);
        }
        // A parcel on the line.
        State::Moving => {
            let (middle, half, gap) = (size / 2.0, whole(3.2), whole(1.3));
            let out = (half - thick / 2.0).round();
            shapes.push(bar(left, high, middle - half - gap, low));
            shapes.push(bar(middle - half, high - out, middle + half, low + out));
            shapes.push(bar(middle + half + gap, high, right, low));
        }
        // A dot, as on a camera that runs.
        #[cfg(feature = "screen")]
        State::Seen => {
            let (half, middle) = (thick / 2.0 + 0.8 * wing, high + thick / 2.0);
            let round = |step: u8| {
                let turn = f32::from(step) / 24.0 * std::f32::consts::TAU;
                (size / 2.0 + half * turn.cos(), middle + half * turn.sin())
            };
            shapes.push((0..24).map(round).collect());
        }
        State::Off => {
            let (near, far, top) = (size / 2.0 - whole(2.0), whole(5.0), whole(4.0));
            shapes.push(bar(near - far, top, near, size - top));
            shapes.push(bar(size - near, top, size - near + far, size - top));
        }
    }
    fill(&shapes, side)
}

/// The shapes must not lie on each other. Exact from left to right, and in `STEPS` steps from top to bottom.
fn fill(shapes: &[Vec<(f32, f32)>], side: usize) -> Vec<u8> {
    const STEPS: usize = 8;
    let mut covered = vec![0.0; side * side];
    // Kept in order while it fills: the sorting of the library would make the program 7 KB larger.
    let mut cuts: Vec<f32> = Vec::new();
    for step in 0..side * STEPS {
        let y = (step as f32 + 0.5) / STEPS as f32;
        let row = &mut covered[step / STEPS * side..][..side];
        for shape in shapes {
            cuts.clear();
            for (i, &(x, from)) in shape.iter().enumerate() {
                let (end, to) = shape[(i + 1) % shape.len()];
                if (from <= y) != (to <= y) {
                    let cut = x + (y - from) * (end - x) / (to - from);
                    let at = cuts.partition_point(|&other| other < cut);
                    cuts.insert(at, cut);
                }
            }
            for &[from, to] in cuts.as_chunks().0 {
                let first = from as usize;
                for (i, pixel) in row[first..to.ceil() as usize].iter_mut().enumerate() {
                    let x = (first + i) as f32;
                    *pixel += to.min(x + 1.0) - from.max(x);
                }
            }
        }
    }
    let part = |of: f32| (of * 255.0 / STEPS as f32).round() as u8;
    covered.into_iter().map(part).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    use State::{Away, Connected, Moving, Nobody, Off, Used};

    const ALL: [State; 6 + cfg!(feature = "screen") as usize] = [
        Nobody,
        Connected,
        Away,
        Used,
        Moving,
        Off,
        #[cfg(feature = "screen")]
        State::Seen,
    ];
    /// From 100 to 300 percent, on Windows and in the panels of Linux.
    const SIDES: [usize; 13] = [16, 18, 20, 22, 24, 28, 32, 40, 44, 48, 56, 64, 96];

    /// From the first row or column with something in it to after the last one.
    fn ends(lines: &[bool]) -> (usize, usize) {
        let first = lines.iter().position(|&on| on).expect("a picture");
        let last = lines.iter().rposition(|&on| on).expect("a picture");
        (first, last + 1)
    }

    fn rows(picture: &[u8], side: usize) -> Vec<bool> {
        let rows = picture.chunks(side);
        rows.map(|row| row.iter().any(|&part| part > 0)).collect()
    }

    /// Told apart by the shape alone, so on a light panel as well as on a dark one.
    #[test]
    fn each_state_has_a_picture_of_its_own_in_the_middle() {
        for side in SIDES {
            let all = ALL.map(|state| draw(state, side));
            for (i, picture) in all.iter().enumerate() {
                assert_eq!(picture.len(), side * side);
                for other in &all[..i] {
                    let both = picture.iter().zip(other);
                    let clear = both.filter(|(one, two)| one.abs_diff(**two) > 127).count();
                    assert!(clear >= side, "picture {i} with {side}: {clear}");
                }
                let column = |at: usize| picture.iter().skip(at).step_by(side).any(|&on| on > 0);
                let (before, end) = ends(&(0..side).map(column).collect::<Vec<_>>());
                assert!(before > 0, "picture {i} with {side} touches the edge");
                assert!(before.abs_diff(side - end) <= 1, "picture {i} with {side}");
            }
        }
    }

    /// The W is the same with each sign, and in the middle without one. There is none if all is off. Each sign is the
    /// same if it is turned around, and one arrow is the other one turned around: so nothing of them is cut off.
    #[test]
    fn the_w_stands_still_and_nothing_is_cut_off() {
        for side in SIDES {
            let nobody = draw(Nobody, side);
            let (top, foot) = ends(&rows(&nobody, side));
            assert!(top.abs_diff(side - foot) <= 1, "in the middle with {side}");
            let alone = &nobody[top * side..foot * side];
            let connected = draw(Connected, side);
            let on = rows(&connected, side);
            let top = on.iter().position(|&on| on).expect("a picture");
            let foot = top + alone.len() / side;
            let connected = &connected[..foot * side];
            assert_eq!(&connected[top * side..], alone, "the same W with {side}");
            assert!(
                2 * (foot - top) > side && top <= side / 12,
                "the W with {side}"
            );
            let last = &draw(Away, side)[side * (side - 1)..];
            assert!(
                last.iter().any(|&part| part > 0),
                "unused space with {side}"
            );
            for edge in [top, foot - 1] {
                let row = &connected[edge * side..][..side];
                assert!(row.contains(&255), "the W with {side} is cut or not sharp");
            }
            let sign = |state| {
                let mut picture = draw(state, side);
                let below = picture.split_off(foot * side);
                assert_eq!(picture, connected, "{state:?} with {side}");
                let (first, end) = ends(&rows(&below, side));
                assert!(first > 0, "{state:?} with {side} touches the W");
                below[first * side..end * side].to_vec()
            };
            for (one, turned) in [
                (Connected, Connected),
                (Moving, Moving),
                (Away, Used),
                #[cfg(feature = "screen")]
                (State::Seen, State::Seen),
            ] {
                let (one, turned) = (sign(one), sign(turned));
                assert_eq!(one.len(), turned.len());
                let mut both = one.iter().zip(turned.iter().rev());
                assert!(both.all(|(a, b)| a.abs_diff(*b) < 3), "cut with {side}");
            }

            let off = draw(Off, side);
            let (first, end) = ends(&rows(&off, side));
            assert_eq!(first, side - end, "in the middle with {side}");
            assert!(5 * (end - first) >= 3 * side, "short bars with {side}");
            let bars = &off[first * side..][..side];
            assert!(
                off[first * side..end * side]
                    .chunks(side)
                    .all(|row| row == bars)
            );
            assert!(bars.iter().all(|part| [0, 255].contains(part)));
            let starts = bars.windows(2).filter(|two| two[0] < two[1]).count();
            assert_eq!(starts, 2, "two bars and no W");
        }
    }

    const WIDTH: usize = 22;

    /// `#` is a covered pixel, `+` about half of one.
    #[test]
    fn the_pictures_and_their_words_are_as_they_should_be() {
        let first = "
            ......................  .####....####....+###.  .####....####....+###.
            ......................  .+###....####+...###+.  .+###....####+...###+.
            ......................  .+###...+####+...###+.  .+###...+####+...###+.
            ......................  ..###+..+#####..+###..  ..###+..+#####..+###..
            .####....####....+###.  ..###+..######..+###..  ..###+..######..+###..
            .+###....####+...###+.  ..+###..##++##+.###+..  ..+###..##++##+.###+..
            .+###...+####+...###+.  ..+###.+##++##+.###+..  ..+###.+##++##+.###+..
            ..###+..+#####..+###..  ...###++##..##+.###...  ...###++##..##+.###...
            ..###+..######..+###..  ...+##+###..###+###...  ...+##+###..###+###...
            ..+###..##++##+.###+..  ...+##+##+..+##+##+...  ...+##+##+..+##+##+...
            ..+###.+##++##+.###+..  ....#####+..+#####+...  ....#####+..+#####+...
            ...###++##..##+.###...  ....#####+...#####....  ....#####+...#####....
            ...+##+###..###+###...  ....+####....####+....  ....+####....####+....
            ...+##+##+..+##+##+...  ......................  ......................
            ....#####+..+#####+...  ......................  ..............+.......
            ....#####+...#####....  ...+####+.............  ..............##+.....
            ....+####....####+....  .+########+...........  ..............####+...
            ......................  .##+....+##+........+.  .###################+.
            ......................  .+........+##+....+##.  .###################+.
            ......................  ...........+########+.  ..............####+...
            ......................  .............+####+...  ..............##+.....
            ......................  ......................  ..............+.......";
        let second = "
            .####....####....+###.  .####....####....+###.  ......................
            .+###....####+...###+.  .+###....####+...###+.  ......................
            .+###...+####+...###+.  .+###...+####+...###+.  ......................
            ..###+..+#####..+###..  ..###+..+#####..+###..  ......................
            ..###+..######..+###..  ..###+..######..+###..  ....#####....#####....
            ..+###..##++##+.###+..  ..+###..##++##+.###+..  ....#####....#####....
            ..+###.+##++##+.###+..  ..+###.+##++##+.###+..  ....#####....#####....
            ...###++##..##+.###...  ...###++##..##+.###...  ....#####....#####....
            ...+##+###..###+###...  ...+##+###..###+###...  ....#####....#####....
            ...+##+##+..+##+##+...  ...+##+##+..+##+##+...  ....#####....#####....
            ....#####+..+#####+...  ....#####+..+#####+...  ....#####....#####....
            ....#####+...#####....  ....#####+...#####....  ....#####....#####....
            ....+####....####+....  ....+####....####+....  ....#####....#####....
            ......................  ......................  ....#####....#####....
            .......+..............  ......................  ....#####....#####....
            .....+##..............  ........######........  ....#####....#####....
            ...+####..............  ........######........  ....#####....#####....
            .+###################.  .######.######.######.  ....#####....#####....
            .+###################.  .######.######.######.  ......................
            ...+####..............  ........######........  ......................
            .....+##..............  ........######........  ......................
            .......+..............  ......................  ......................";
        for (states, rows) in [
            ([Nobody, Connected, Away], first),
            ([Used, Moving, Off], second),
        ] {
            let pictures = states.map(|state| draw(state, WIDTH));
            let sign = |&part: &u8| match part {
                0..64 => '.',
                64..192 => '+',
                _ => '#',
            };
            let row = |at: usize| {
                let row = |picture: &Vec<u8>| -> String {
                    picture[at * WIDTH..][..WIDTH].iter().map(sign).collect()
                };
                pictures.iter().map(row).collect::<Vec<_>>().join("  ")
            };
            let drawn: Vec<_> = (0..WIDTH).map(row).collect();
            let meant: Vec<_> = rows.trim().lines().map(str::trim).collect();
            assert_eq!(drawn, meant, "{states:?}");
        }
        let hints = ALL.map(State::hint);
        let meant = [
            "Nobody is here",
            "Connected",
            "The pointer is on another computer",
            "Another computer uses this one",
            "Something is on its way",
            "Turned off for now",
            #[cfg(feature = "screen")]
            "Another computer sees this screen",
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

        #[cfg(target_os = "linux")]
        {
            view.stays = true;
            let line = "The mouse stays here. Ask again".to_owned();
            assert_eq!(does(&view)[0], (line, Press::AskAgain));
            view.stays = false;
        }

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
        // Written out: `how` goes through `MARK`, as the menu does.
        #[cfg(target_os = "macos")]
        assert_eq!(Item::text(1, "a_b & c".to_owned()).label, "a_b & c");

        view.moving = vec![(3, phone, true), (4, "Desk".to_owned(), false)];
        assert_eq!(view.state(), State::Moving);
        let stops = [
            &*format!("Stop receiving from {shown}"),
            "Stop sending to Desk",
        ];
        assert_eq!(labels(&view), [&[how], &stops[..], &end[..]].concat());

        view.ready = Some(vec!["Desk".to_owned()]);
        assert_eq!(
            labels(&view)[1],
            concat!("Ready for Desk. Nobody is in control through ", name!())
        );
        view.ready = Some(Vec::new());
        assert_eq!(
            labels(&view)[1],
            concat!("Nobody is in control through ", name!())
        );
        view.ready = None;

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

    #[cfg(feature = "screen")]
    #[test]
    fn who_sees_this_screen_stands_first_and_can_be_stopped() {
        let mut view = View {
            seen_by: Some(Looker {
                device: "b".repeat(32),
                name: "MacBook".to_owned(),
                since: Some("10:38".to_owned()),
            }),
            pointer: ("driving", "Desk".to_owned()),
            ..View::default()
        };
        assert_eq!(view.state(), State::Seen);
        let first = ["MacBook sees this screen", "Since 10:38", "Stop showing it"];
        assert_eq!(labels(&view)[..3], first);
        let id = stop_showing(&"b".repeat(32));
        assert!(view.menu().iter().any(|item| item.id == id));
        assert_eq!(press(&view.menu(), id), Some(Press::StopShowing(id)));
        assert_ne!(stop_showing(&"c".repeat(32)), id);
        // What was there before is there now, too.
        assert_eq!(
            labels(&view)[3..5],
            ["The pointer is on Desk", "Bring the pointer back"]
        );
        let ids: std::collections::BTreeSet<i32> = view.menu().iter().map(|item| item.id).collect();
        assert_eq!(ids.len(), view.menu().len());
        // No time rather than a wrong one.
        view.seen_by.as_mut().expect("somebody").since = None;
        assert_eq!(labels(&view)[..2], [first[0], first[2]]);
        // A menu that is still open names who has just gone.
        view.seen_by = None;
        assert_eq!(press(&view.menu(), id), Some(Press::StopShowing(id)));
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
