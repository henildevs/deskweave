// SPDX-License-Identifier: GPL-3.0-only

//! Where two computers stand to each other, the same on both: "Place packet" in `docs/protocol.md`.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use log::{debug, info, warn};
use serde_json::{Map, Value};

use crate::devices::{DeviceEntry, Registry, counts};
use crate::features;
use crate::packet::{Packet, TYPE_KVM_PLACE};

const NONE: &str = "none";
/// So often the place of a device follows in this time. Each time costs a write to the disk and a new watch at the edges.
const FOLLOWS: (u8, Duration) = (6, Duration::from_secs(60));
/// The same where the desktop may ask somebody each time.
const FOLLOWS_IF_ASKED: (u8, Duration) = (3, Duration::from_secs(600));

/// What a computer told last.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

impl Registry {
    /// The edge of this computer where a device stands.
    pub fn edge_of(&self, device: &str) -> Option<&'static str> {
        let places = self.features.stored().kvm.neighbours;
        let (name, _) = places.iter().find(|(_, placed)| *placed == device)?;
        Some(edge(name)?.0)
    }

    /// Tells a device where this computer stands beside it, if it knows the packet.
    pub fn tell_place(&self, device: &str) {
        let Some(chosen) = self.trust.get(device).map(|d| !d.follows) else {
            return;
        };
        let across = self.edge_of(device).and_then(edge).map(|edge| edge.1);
        let told = Told {
            edge: across,
            chosen,
        };
        self.send_to_peer_if_capable(device, &told.packet());
    }

    pub(crate) fn on_place(&mut self, device: &str, pkt: &Packet) {
        let Some(told) = Told::read(&pkt.body) else {
            debug!("ignoring a place from {device} that we do not know");
            return;
        };
        let Some(entry) = self.devices.get_mut(device) else {
            return;
        };
        if entry.told == Some(told) {
            return;
        }
        if !counts(&mut entry.places) {
            debug!("ignoring a place from {device}: too many");
            return;
        }
        entry.told = Some(told);
        self.agree(device);
        self.changes.mark(crate::changes::KVM);
        self.placed.notify_one();
    }

    /// Both say the same: from now on the next choice counts, whoever makes it.
    fn agree(&mut self, device: &str) {
        let told = self.devices.get(device).and_then(|d| d.told);
        if told.is_some_and(|told| told.edge == self.edge_of(device)) {
            self.set_follows(device, true);
        }
    }

    /// Somebody here has moved, added or taken away devices. These were the places before.
    pub fn places_chosen(&mut self, before: &BTreeMap<String, String>) {
        let after = self.features.stored().kvm.neighbours;
        let at = |places: &BTreeMap<String, String>, id: &str| {
            places
                .iter()
                .find(|(_, placed)| *placed == id)
                .map(|(edge, _)| edge.clone())
        };
        let ids = self.trust.iter().map(|d| d.device_id.clone());
        let chosen: Vec<String> = ids.filter(|id| at(before, id) != at(&after, id)).collect();
        for device in chosen {
            self.set_follows(&device, false);
            // Always as a choice, also if it fits: what the other one told last may be older than a move that is on its way there.
            self.tell_place(&device);
            self.agree(&device);
        }
        // An edge may be free now.
        self.placed.notify_one();
    }

    fn set_follows(&mut self, device: &str, follows: bool) {
        let trusted = self.trust.get(device);
        let Some(mut trusted) = trusted.filter(|d| d.follows != follows).cloned() else {
            return;
        };
        trusted.follows = follows;
        if let Err(e) = self.trust.keep(trusted) {
            warn!("failed to save who chose the place of {device}: {e}");
        }
    }

    /// The next device whose place has to follow what it told, or when to look again.
    pub fn next_move(&self, asks: bool, now: Instant) -> Result<Move, Option<Instant>> {
        let places = self.features.stored().kvm.neighbours;
        let may_place = self.features.check(features::KVM_SEND).is_ok();
        let mut later: Option<Instant> = None;
        for device in self.trust.iter().filter(|d| d.follows) {
            let id = &device.device_id;
            let Some(entry) = self.devices.get(id).filter(|d| d.is_connected()) else {
                continue;
            };
            let Some(told) = entry.told.filter(|told| told.chosen) else {
                continue;
            };
            let is_free = told.edge.is_none_or(|edge| {
                let there = places.get(edge).filter(|there| *there != id);
                may_place && there.is_none_or(|there| self.trust.get(there).is_none())
            });
            // The gate may have closed since it came.
            let may = [features::KVM_SEND, features::KVM_RECEIVE];
            let may = may
                .iter()
                .any(|feature| self.features.allows(device, feature));
            if told.edge == self.edge_of(id) || !is_free || !may {
                continue;
            }
            let (most, time) = if asks { FOLLOWS_IF_ASKED } else { FOLLOWS };
            let full = entry.followed.filter(|(_, times)| *times >= most);
            match full.map(|(since, _)| since + time).filter(|at| *at > now) {
                Some(at) => later = Some(later.map_or(at, |first| first.min(at))),
                None => {
                    return Ok(Move {
                        device: id.clone(),
                        edge: told.edge,
                    });
                }
            }
        }
        Err(later)
    }

    /// For the app: where each connected computer says that it stands, and null until it has told. `none` also if nobody chose it.
    /// Two that only follow and do not agree both say it, too.
    /// One that does not list the packet is not there: it is older, or does not allow it.
    pub fn told(&self) -> Value {
        let knows =
            |d: &DeviceEntry| d.is_connected() && d.incoming_capabilities.contains(TYPE_KVM_PLACE);
        // One by one: `collect` would bring a sort of its own into the program, 7 KB.
        let mut all = Map::new();
        for (id, entry) in self.devices.iter().filter(|(_, entry)| knows(entry)) {
            // Two that only follow agree. If they do not, both have taken over the place of the other one in the same moment.
            let follows = self.trust.get(id).is_some_and(|d| d.follows);
            let chosen = |told: Told| {
                let edge = told.edge.filter(|_| told.chosen || follows);
                edge.unwrap_or(NONE)
            };
            all.insert(id.clone(), entry.told.map(chosen).into());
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
        self.tell_place(device);
    }
}
