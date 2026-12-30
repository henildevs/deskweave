// SPDX-License-Identifier: GPL-3.0-only

//! Where two computers stand to each other, the same on both: "Place packet" in `docs/protocol.md`.

use std::time::{Duration, Instant};

use log::{debug, info};
use serde_json::{Map, Value};

use crate::devices::{DeviceEntry, Registry, counts};
use crate::features;
use crate::few::FewMap;
use crate::packet::{Packet, TYPE_KVM_PLACE};

const NONE: &str = "none";
/// So often the place of a device follows in this time. Each time costs a write to the disk and a new watch at the edges.
const FOLLOWS: (u8, Duration) = (6, Duration::from_secs(60));
/// The same where the desktop may ask somebody each time.
const FOLLOWS_IF_ASKED: (u8, Duration) = (3, Duration::from_secs(600));

/// What a computer told last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Told {
    /// It stands at this edge of ours. `None`: at none.
    pub edge: Option<&'static str>,
    /// Somebody chose it there, after both had agreed. Only such a place is followed, so nobody follows a follower.
    pub chosen: bool,
}

/// Where a device has to go now.
#[derive(Debug, PartialEq, Eq)]
pub struct Move {
    pub device: String,
    pub edge: Option<&'static str>,
}

/// The name of an edge, and of the one across.
fn edge(name: &str) -> Option<(&'static str, &'static str)> {
    let all = [
        ("left", "right"),
        ("right", "left"),
        ("top", "bottom"),
        ("bottom", "top"),
    ];
    all.into_iter().find(|edge| edge.0 == name)
}

impl Told {
    fn read(from: &Map<String, Value>) -> Option<Self> {
        let edge = match from.get("edge")?.as_str()? {
            NONE => None,
            name => Some(edge(name)?.0),
        };
        Some(Self {
            edge,
            chosen: from.get("chosen") == Some(&Value::Bool(true)),
        })
    }

    fn packet(self) -> Packet {
        let mut body = Map::new();
        body.insert("edge".to_owned(), self.edge.unwrap_or(NONE).into());
        body.insert("chosen".to_owned(), self.chosen.into());
        Packet::new(TYPE_KVM_PLACE, body)
    }
}

/// What one computer knows of where another one stands. The rules are here, without anything around them, so that a test can
/// walk through all orders of what may happen on two computers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Side {
    /// It stands at this edge here.
    edge: Option<&'static str>,
    /// See [`crate::trust::TrustedDevice::follows`].
    follows: bool,
    told: Option<Told>,
}

impl Side {
    fn says(self) -> Told {
        Told {
            edge: self.edge.and_then(edge).map(|edge| edge.1),
            chosen: !self.follows,
        }
    }

    /// Both say the same: from now on the next choice counts, whoever makes it.
    fn agree(&mut self) {
        self.follows |= self.told.is_some_and(|told| told.edge == self.edge);
    }

    /// `they_ask`: the person there chooses for both, right after the number. That counts more than an earlier choice here. The
    /// first word of a link is no choice yet, it only says how things stand there.
    fn hears(&mut self, told: Told, they_ask: bool) {
        self.follows |= they_ask && told.chosen && told.edge.is_some() && self.told.is_some();
        self.told = Some(told);
        self.agree();
    }

    /// Somebody here chooses for both. Whether the other one has to hear once more where it stands here: it says something else.
    fn insists(&mut self) -> bool {
        let differs = self.told.is_some_and(|told| told.edge != self.edge) && self.edge.is_some();
        self.follows &= !differs;
        differs
    }

    /// Somebody here has moved it, and it stood at this edge before.
    fn is_chosen(&mut self, before: Option<&str>) {
        // Both agreed on that. It follows now, and until it says so nothing is known of a choice over there.
        if let Some(told) = self.told.as_mut().filter(|told| told.edge == before) {
            told.chosen = false;
        }
        self.follows = false;
        self.agree();
    }

    /// Where it has to go now, because somebody chose that over there.
    fn has_to_go(self) -> Option<Option<&'static str>> {
        let told = self.told.filter(|told| told.chosen && self.follows)?;
        (told.edge != self.edge).then_some(told.edge)
    }

    /// Two that only follow agree. If they do not, both have taken over the place of the other one in the same moment.
    fn shows(self) -> Option<&'static str> {
        let told = self.told.filter(|told| told.chosen || self.follows)?;
        told.edge
    }
}

impl Registry {
    fn side(&self, device: &str) -> Option<Side> {
        Some(Side {
            edge: self.edge_of(device),
            follows: self.trust.get(device)?.follows,
            told: self.devices.get(device).and_then(|d| d.told),
        })
    }

    fn keep_side(&mut self, device: &str, side: Side) {
        if let Some(entry) = self.devices.get_mut(device) {
            entry.told = side.told;
        }
        let trusted = self.trust.get(device);
        if let Some(mut trusted) = trusted.filter(|d| d.follows != side.follows).cloned() {
            trusted.follows = side.follows;
            // It belongs to a choice of the user. Only the log hears if it cannot be saved.
            drop(self.trust.keep(trusted));
        }
    }

    /// The edge of this computer where a device stands.
    pub fn edge_of(&self, device: &str) -> Option<&'static str> {
        let places = self.features.stored().kvm.neighbours;
        let (name, _) = places.iter().find(|(_, placed)| *placed == device)?;
        Some(edge(name)?.0)
    }

    /// Tells a device where this computer stands beside it, if it knows the packet.
    pub fn tell_place(&self, device: &str) {
        if let Some(side) = self.side(device) {
            self.tell(device, side, !side.follows);
        }
    }

    fn tell(&self, device: &str, side: Side, chosen: bool) {
        let told = Told {
            chosen,
            ..side.says()
        };
        self.send_to_peer_if_capable(device, &told.packet());
    }

    /// Somebody here begins to choose the side for both. Without this, two that had both chosen before would stay as they are.
    pub(crate) fn insist(&mut self, device: &str) {
        if let Some(mut side) = self.side(device)
            && side.insists()
        {
            self.keep_side(device, side);
            self.tell(device, side, true);
        }
    }

    pub(crate) fn on_place(&mut self, device: &str, pkt: &Packet) {
        let Some(told) = Told::read(&pkt.body) else {
            debug!("ignoring a place from {device} that we do not know");
            return;
        };
        let Some(before) = self.side(device) else {
            return;
        };
        let mut side = before;
        // Where a third one stands it does not wait: it would come later, over what was chosen here.
        let is_free = told.edge.is_some_and(|edge| self.is_free(edge, device));
        side.hears(told, is_free && self.they_ask(device));
        if side == before {
            return;
        }
        let Some(entry) = self.devices.get_mut(device) else {
            return;
        };
        if !counts(&mut entry.places) {
            debug!("ignoring a place from {device}: too many");
            return;
        }
        self.keep_side(device, side);
        self.changes.mark(crate::changes::KVM);
        self.placed.notify_one();
    }

    /// Devices have been moved, added or taken away, by somebody here or as they follow. These were the places before. It is
    /// told in the same step: a choice there that comes before the answer to the last one would count as another one.
    pub fn places_changed(&mut self, before: &FewMap<String, String>, is_choice: bool) {
        let after = self.features.stored().kvm.neighbours;
        let at = |places: &FewMap<String, String>, id: &str| {
            places
                .iter()
                .find(|(_, placed)| *placed == id)
                .map(|(edge, _)| edge.clone())
        };
        let ids = self.trust.iter().map(|d| d.device_id.clone());
        let moved: Vec<String> = ids.filter(|id| at(before, id) != at(&after, id)).collect();
        for device in moved {
            let Some(mut side) = self.side(&device) else {
                continue;
            };
            if is_choice {
                side.is_chosen(at(before, &device).as_deref());
                self.keep_side(&device, side);
            }
            // Always that it is a choice, also if it fits: what the other one told last may be older than a move on its way there.
            self.tell(&device, side, is_choice);
        }
        // An edge may be free now.
        self.placed.notify_one();
    }

    /// This device may stand there, and no other one does.
    fn is_free(&self, edge: &str, device: &str) -> bool {
        let places = self.features.stored().kvm.neighbours;
        let there = places.get(edge).filter(|there| *there != device);
        self.features.check(features::KVM_SEND).is_ok()
            && there.is_none_or(|there| self.trust.get(there).is_none())
    }

    /// The next device whose place has to follow what it told, or when to look again.
    pub fn next_move(&self, asks: bool, now: Instant) -> Result<Move, Option<Instant>> {
        let mut later: Option<Instant> = None;
        for device in self.trust.iter() {
            let id = &device.device_id;
            let Some(entry) = self.devices.get(id).filter(|d| d.is_connected()) else {
                continue;
            };
            let Some(to) = self.side(id).and_then(Side::has_to_go) else {
                continue;
            };
            let is_free = to.is_none_or(|edge| self.is_free(edge, id));
            // The gate may have closed since it came.
            let may = [features::KVM_SEND, features::KVM_RECEIVE];
            let may = may
                .iter()
                .any(|feature| self.features.allows(device, feature));
            if !is_free || !may {
                continue;
            }
            let (most, time) = if asks { FOLLOWS_IF_ASKED } else { FOLLOWS };
            let full = entry.followed.filter(|(_, times)| *times >= most);
            match full.map(|(since, _)| since + time).filter(|at| *at > now) {
                Some(at) => later = Some(later.map_or(at, |first| first.min(at))),
                None => {
                    return Ok(Move {
                        device: id.clone(),
                        edge: to,
                    });
                }
            }
        }
        Err(later)
    }

    /// For the app: where each connected computer says that it stands, and null until it has told, or if its place here follows
    /// that now. `none` also if nobody chose it.
    /// Two that only follow and do not agree both say it, too.
    /// One that does not list the packet is not there: it is older, or does not allow it.
    pub fn told(&self, asks: bool) -> Value {
        let moves = self.next_move(asks, Instant::now()).ok();
        let knows =
            |d: &DeviceEntry| d.is_connected() && d.incoming_capabilities.contains(TYPE_KVM_PLACE);
        // One by one: `collect` would bring a sort of its own into the program, 7 KB.
        let mut all = Map::new();
        for (id, entry) in self.devices.iter().filter(|(_, entry)| knows(entry)) {
            let has_told = entry.told.is_some() && moves.as_ref().is_none_or(|to| to.device != *id);
            let shown = has_told.then(|| self.side(id).and_then(Side::shows).unwrap_or(NONE));
            all.insert(id.clone(), shown.into());
        }
        Value::Object(all)
    }

    /// Its place has followed, or that did not work: either way it counts.
    pub fn has_followed(&mut self, device: &str, asks: bool) {
        let (now, time) = (
            Instant::now(),
            if asks { FOLLOWS_IF_ASKED } else { FOLLOWS }.1,
        );
        if let Some(entry) = self.devices.get_mut(device) {
            let counted = entry.followed.filter(|(since, _)| *since + time > now);
            let (since, times) = counted.unwrap_or((now, 0));
            entry.followed = Some((since, times.saturating_add(1)));
        }
        info!("kvm: the place of {device} follows what it told");
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    enum Word {
        Place(Told),
        Take(u8),
    }

    /// Two computers and the words on their way.
    #[derive(Clone, PartialEq, Eq, Hash)]
    struct Two {
        sides: [Side; 2],
        on_way: [Vec<Word>; 2],
        /// Who chooses for both (`setup.rs`), how often that has moved, and how often somebody still presses the button for it.
        asks: [bool; 2],
        turns: [u8; 2],
        presses: [u8; 2],
        /// A third computer stands there.
        taken: [Option<&'static str>; 2],
        /// How often somebody still chooses on each side, and how often the link still ends.
        choices: [u8; 2],
        ends: u8,
        linked: bool,
    }

    impl Two {
        fn new(edge: Option<&'static str>, follows: bool, choices: u8, ends: u8) -> Self {
            let side = |edge| Side {
                edge,
                follows,
                told: None,
            };
            Self {
                sides: [side(edge), side(None)],
                on_way: [vec![], vec![]],
                asks: [true, false],
                turns: [0; 2],
                presses: [0; 2],
                taken: [None; 2],
                choices: [choices; 2],
                ends,
                linked: false,
            }
        }

        fn tell(&mut self, from: usize, says: Told) {
            if self.linked {
                self.on_way[1 - from].push(Word::Place(says));
            }
        }

        fn take(&mut self, i: usize) {
            if self.linked && self.turns[i] > 0 {
                self.on_way[1 - i].push(Word::Take(self.turns[i]));
            }
        }

        /// The first one has the greater ID.
        fn hears(&mut self, i: usize, word: Word) {
            match word {
                Word::Place(told) => {
                    let is_free = told.edge != self.taken[i];
                    self.sides[i].hears(told, is_free && !self.asks[i]);
                }
                Word::Take(turn) => {
                    self.asks[i] &= turn < self.turns[i] || turn == self.turns[i] && i == 0;
                    self.turns[i] = self.turns[i].max(turn);
                }
            }
        }

        /// "Choose the side", or "Choose here".
        fn press(&self, i: usize) -> Self {
            let mut next = self.clone();
            if !next.asks[i] {
                next.asks[i] = true;
                next.turns[i] += 1;
                next.take(i);
            }
            if next.sides[i].insists() {
                next.tell(i, next.sides[i].says());
            }
            next
        }

        /// The places that are free on both sides.
        fn free(&self, i: usize) -> impl Iterator<Item = &'static str> {
            let taken = [self.taken[i], self.taken[1 - i].and_then(edge).map(|e| e.1)];
            let all = EDGES.into_iter().flatten();
            all.filter(move |edge| !taken.contains(&Some(edge)))
        }

        fn ends(&self) -> Vec<Self> {
            let mut all = Vec::new();
            all_ends(self, &mut HashSet::new(), 0, &mut |two, is_end| {
                if is_end {
                    all.push(two.clone());
                }
            });
            all
        }

        /// All that can happen next by itself.
        fn goes_on(&self) -> Vec<Self> {
            let mut all = Vec::new();
            for i in [0, 1] {
                if !self.on_way[i].is_empty() {
                    let mut next = self.clone();
                    let word = next.on_way[i].remove(0);
                    next.hears(i, word);
                    all.push(next);
                }
                let to = self.sides[i].has_to_go().filter(|_| self.linked);
                if let Some(to) = to.filter(|to| to.is_none() || *to != self.taken[i]) {
                    let mut next = self.clone();
                    next.sides[i].edge = to;
                    next.tell(i, next.sides[i].says());
                    all.push(next);
                }
            }
            if !self.linked {
                let mut next = self.clone();
                next.linked = true;
                for i in [0, 1] {
                    next.tell(i, next.sides[i].says());
                    if next.asks[i] {
                        next.take(i);
                    }
                }
                all.push(next);
            }
            all
        }

        fn choose(&self, i: usize, edge: Option<&'static str>) -> Self {
            let mut next = self.clone();
            let before = std::mem::replace(&mut next.sides[i].edge, edge);
            next.sides[i].is_chosen(before);
            let says = Told {
                chosen: true,
                ..next.sides[i].says()
            };
            next.tell(i, says);
            next
        }

        /// All that people can do, or the network.
        fn is_changed(&self) -> Vec<Self> {
            let mut all = Vec::new();
            for i in [0, 1] {
                if self.presses[i] > 0 {
                    let mut next = self.press(i);
                    next.presses[i] -= 1;
                    all.push(next);
                }
                let edges = EDGES.into_iter().filter(|e| *e != self.sides[i].edge);
                for edge in edges.filter(|e| e.is_none() || *e != self.taken[i]) {
                    if self.choices[i] > 0 {
                        let mut next = self.choose(i, edge);
                        next.choices[i] -= 1;
                        all.push(next);
                    }
                }
            }
            if self.linked && self.ends > 0 {
                let mut next = self.clone();
                (next.linked, next.ends) = (false, self.ends - 1);
                next.on_way = [vec![], vec![]];
                for side in &mut next.sides {
                    side.told = None;
                }
                all.push(next);
            }
            all
        }

        fn fits(&self) -> bool {
            let [a, b] = self.sides;
            a.says().edge == b.edge
        }

        /// Who misses a place or has another one can see it: with two places both, else the one that has none.
        fn is_said(&self) -> bool {
            let says = |side: Side| side.shows().is_some_and(|edge| Some(edge) != side.edge);
            let [a, b] = self.sides;
            (a.edge.is_none() || says(b)) && (b.edge.is_none() || says(a))
        }
    }

    /// Two that are opposite each other, one across, and none.
    const EDGES: [Option<&str>; 4] = [Some("left"), Some("right"), Some("top"), None];

    /// Goes through everything that can follow by itself. A circle would never end.
    fn all_ends(
        two: &Two,
        seen: &mut HashSet<Two>,
        steps: usize,
        look: &mut dyn FnMut(&Two, bool),
    ) {
        assert!(steps < 100, "it does not end: {:?}", two.sides);
        if seen.contains(two) {
            return;
        }
        let next = two.goes_on();
        look(two, next.is_empty());
        for next in &next {
            all_ends(next, seen, steps + 1, look);
        }
        seen.insert(two.clone());
    }

    /// In whatever order two people choose and their words arrive, and with a break of the link in between.
    #[test]
    fn two_computers_agree_or_who_misses_something_can_see_it() {
        let mut count = 0;
        for start in [
            Two::new(None, true, 2, 0),
            Two::new(None, true, 1, 1),
            // Placed on one side only, before 0.2.3. That counts as chosen on both.
            Two::new(Some("right"), false, 1, 0),
        ] {
            let (mut seen, mut ended) = (HashSet::from([start.clone()]), HashSet::new());
            let mut rest = vec![start];
            while let Some(two) = rest.pop() {
                all_ends(&two, &mut ended, 0, &mut |two, is_end| {
                    assert!(!is_end || two.fits() || two.is_said(), "{:?}", two.sides);
                });
                for next in two.goes_on().into_iter().chain(two.is_changed()) {
                    if seen.insert(next.clone()) {
                        rest.push(next);
                    }
                }
            }
            count += seen.len();
            let agreed = |two: &&Two| {
                two.linked
                    && two.goes_on().is_empty()
                    && two.fits()
                    && two.sides.iter().all(|s| s.follows)
            };
            for two in seen.iter().filter(agreed) {
                one_choice_wins(two);
            }
        }
        assert!(count > 10_000, "{count}");
    }

    #[test]
    fn only_a_new_choice_of_who_chooses_for_both_counts_more() {
        let told = |edge, chosen| Told { edge, chosen };
        let (right, none) = (Some("right"), None);
        for (before, now, they_ask, follows) in [
            (Some(told(none, false)), told(right, true), true, true),
            // The same word once more, as before a choice here.
            (Some(told(right, true)), told(right, true), true, true),
            (Some(told(none, false)), told(right, true), false, false),
            (Some(told(none, false)), told(right, false), true, false),
            // It takes nothing away.
            (Some(told(right, false)), told(none, true), true, false),
            // The first word of a link.
            (None, told(right, true), true, false),
        ] {
            let mut side = Side {
                edge: Some("left"),
                follows: false,
                told: before,
            };
            side.hears(now, they_ask);
            assert_eq!(side.follows, follows, "{before:?}, {now:?}, {they_ask}");
        }
    }

    /// After any two choices, also where a third computer stands in the way, and with a break of the link in between: who presses
    /// "Choose the side" and chooses one that is free gets it on both. Both press at once: one of the two counts.
    #[test]
    fn who_chooses_for_both_ends_what_differs() {
        let (mut count, mut checked) = ([0; 2], HashSet::new());
        for (taken, choices, presses, ends) in [
            ([None, None], [1, 1], [1, 1], 0),
            ([Some("right"), None], [1, 1], [1, 1], 0),
            ([Some("right"), Some("right")], [1, 1], [1, 0], 0),
            ([Some("right"), None], [1, 1], [0, 1], 1),
        ] {
            let mut start = Two::new(None, true, 0, ends);
            (start.taken, start.choices, start.presses) = (taken, choices, presses);
            let (mut seen, mut rest) = (HashSet::from([start.clone()]), vec![start]);
            while let Some(two) = rest.pop() {
                let next = two.goes_on();
                if next.is_empty() {
                    count[0] += 1;
                    assert_ne!(two.asks[0], two.asks[1]);
                    count[1] += usize::from(!two.fits());
                    for i in [0, 1] {
                        chooses_for_both(&two, i);
                    }
                    both_choose_at_once(&two, &mut checked);
                    let both = two.press(0).press(1).ends();
                    assert!(both.iter().all(|end| end.asks[0] != end.asks[1]));
                    assert!(
                        both.iter().all(|end| end.sides == both[0].sides),
                        "{:?}",
                        two.sides
                    );
                }
                for next in next.into_iter().chain(two.is_changed()) {
                    if seen.insert(next.clone()) {
                        rest.push(next);
                    }
                }
            }
        }
        assert!(count[0] > 400 && count[1] > 200, "{count:?}");
    }

    fn chooses_for_both(two: &Two, i: usize) {
        for pressed in two.press(i).ends() {
            assert!(pressed.asks[i] && !pressed.asks[1 - i]);
            for edge in two.free(i) {
                // It says nothing if it stands there already.
                let chosen = match pressed.sides[i].edge == Some(edge) {
                    true => pressed.clone(),
                    false => pressed.choose(i, Some(edge)),
                };
                for end in chosen.ends() {
                    let is = end.sides[i].edge == Some(edge) && end.fits();
                    assert!(is, "{i} {edge}: {:?}, {:?}", two.sides, end.sides);
                }
            }
        }
    }

    /// Before a word of the other one arrives. Then they may still differ, but it can be seen, and the next one who presses
    /// ends that.
    fn both_choose_at_once(two: &Two, checked: &mut HashSet<Two>) {
        let new = |i: usize| two.free(i).filter(move |e| Some(*e) != two.sides[i].edge);
        for (here, there) in new(0).flat_map(|here| new(1).map(move |there| (here, there))) {
            let [a, b] = [(0, here), (1, there)].map(|(i, edge)| (i, Some(edge)));
            let now = two.press(a.0).choose(a.0, a.1).press(b.0).choose(b.0, b.1);
            for end in now.ends() {
                assert!(end.fits() || end.is_said(), "{:?}", end.sides);
                if checked.insert(end.clone()) {
                    for i in [0, 1] {
                        chooses_for_both(&end, i);
                    }
                }
            }
        }
    }

    /// If only one person chooses, it is so on both, and until then nobody hears that the two differ.
    fn one_choice_wins(two: &Two) {
        for i in [0, 1] {
            for edge in EDGES.into_iter().filter(|e| *e != two.sides[i].edge) {
                all_ends(
                    &two.choose(i, edge),
                    &mut HashSet::new(),
                    0,
                    &mut |now, is_end| {
                        let shows = now.sides[i].shows();
                        assert!(shows.is_none() || shows == edge, "{:?}", now.sides);
                        assert!(!is_end || now.fits() && now.sides[i].edge == edge);
                    },
                );
            }
        }
    }
}
