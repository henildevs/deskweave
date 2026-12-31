// SPDX-License-Identifier: GPL-3.0-only

//! The number: two computers pair when the number that one shows is typed on the other. Who shows it, who types it, and each
//! try, as a machine without a clock and without a network: what comes and the time are its arguments, what it sends is its answer.
//! The check of a try is CPace, in `cpace.rs`.

use std::time::{Duration, Instant};

use ring::rand::{SecureRandom, SystemRandom};
use serde_json::Value;

use crate::cpace::{self, Keys, Party, Role};
use crate::json::json;
use crate::packet::Packet;

/// In both lists of a computer that pairs only by the number.
pub const CAPABILITY: &str = "deskweave.number";
pub const PREFIX: &str = "deskweave.number.";
pub const READY: &str = "deskweave.number.ready";
pub const TRY: &str = "deskweave.number.try";
pub const GO: &str = "deskweave.number.go";
pub const ANSWER: &str = "deskweave.number.answer";
pub const END: &str = "deskweave.number.end";
/// A line of these is longer for nobody honest. Its body is not read then.
pub const MAX_LINE: usize = 512;
/// A try has so long in all.
pub const TRY_TIME: Duration = Duration::from_secs(10);
/// So long after a stop each "New number" is good for one try only.
const STOP_TIME: Duration = Duration::from_mins(10);
const TRIES: u8 = 3;
/// So many may be put aside at once; the oldest goes first.
const MAX_ASIDE: usize = 42;
/// The reasons of an `end` other than `paired`.
const ENDS: [&str; 4] = ["wrong", "busy", "closed", "not_saved"];

/// What a computer tells about its page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Looks,
    Shows,
    Types,
    /// After the wrong ones: it waits for "New number". Still the one that shows.
    Stopped,
    /// The page is closed, or the one that hears it was put aside.
    Away,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Looks => "looks",
            State::Shows => "shows",
            State::Types => "types",
            State::Stopped => "stopped",
            State::Away => "away",
        }
    }

    fn read(text: &str) -> Option<Self> {
        [
            State::Looks,
            State::Shows,
            State::Types,
            State::Stopped,
            State::Away,
        ]
        .into_iter()
        .find(|state| state.as_str() == text)
    }

    /// The one that shows a number, or would without the wrong ones.
    fn shows(self) -> bool {
        matches!(self, State::Shows | State::Stopped)
    }
}

/// What the machine does.
#[derive(Debug)]
pub enum Do {
    Send(String, Packet),
    /// Paired: save it. `end` goes out once it is saved.
    Paired {
        id: String,
        typed_here: bool,
        end: Option<Packet>,
    },
    /// The answer for `type`: `paired`, or why not.
    Answer(Result<(), &'static str>),
}

struct Peer {
    id: String,
    /// What it told last.
    state: State,
    /// Not offered either, until it says `away`, its link ends, our page opens anew, or somebody here wants it back. Closing
    /// our page alone does not bring it back.
    hidden: bool,
    /// It takes part only while not paired. What it tells is kept: a pairing can end while the link lives.
    paired: bool,
    /// Our wrong tries with its number, as the one that types.
    typed_wrong: u8,
}

enum Step {
    /// We type, and our `try` is out.
    Asked {
        number: u16,
        random: [u8; 32],
        channel: Vec<u8>,
    },
    /// We type, and our `answer` is out.
    Answered(Keys),
    /// We show, and our `go` is out: from here it counts.
    Went(Party),
}

struct Try {
    peer: String,
    step: Step,
    ends: Instant,
}

pub struct Number {
    our_id: String,
    our_key: Vec<u8>,
    /// The control connections that hold the page open.
    holders: usize,
    /// "Show it here".
    pressed: bool,
    shown: Option<u16>,
    /// Wrong tries with our number since the last "New number" or pairing, and how many there may be.
    wrong: u8,
    may: u8,
    stopped_at: Option<Instant>,
    /// Linked, and they name the number.
    peers: Vec<Peer>,
    /// "Not this one", until the page here closes or somebody here wants it back: also after a new link.
    aside: Vec<String>,
    told: State,
    running: Option<Try>,
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    // The system's generator does not fail where Weave runs; zeros would make every try fail, not pass.
    let _ = SystemRandom::new().fill(&mut bytes);
    bytes
}

/// 0000 to 9999, each as likely.
fn new_number() -> u16 {
    loop {
        let n = u16::from_le_bytes(random()) & 0x3fff;
        if n < 10_000 {
            return n;
        }
    }
}

pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// Exactly 64 small hex characters.
fn bytes(packet: &Packet, field: &str) -> Option<[u8; 32]> {
    let text = packet.body_str(field)?.as_bytes();
    let digit = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    let mut out = [0; 32];
    if text.len() != 64 {
        return None;
    }
    for (i, pair) in text.chunks(2).enumerate() {
        out[i] = digit(pair[0])? << 4 | digit(pair[1])?;
    }
    Some(out)
}

fn made(kind: &str, fields: &[(&str, &str)]) -> Packet {
    let body = fields
        .iter()
        .map(|(k, v)| ((*k).to_owned(), Value::from(*v)));
    Packet::new(kind, body.collect())
}

pub fn ready(state: State) -> Packet {
    made(READY, &[("state", state.as_str())])
}

pub fn end(why: &str, proof: Option<&[u8]>) -> Packet {
    match proof {
        Some(proof) => made(END, &[("why", why), ("proof", &hex(proof))]),
        None => made(END, &[("why", why)]),
    }
}

fn sid(typer: &[u8; 32], shower: &[u8; 32]) -> [u8; 64] {
    let mut sid = [0; 64];
    sid[..32].copy_from_slice(typer);
    sid[32..].copy_from_slice(shower);
    sid
}

impl Number {
    pub fn new(our_id: &str, our_key: &[u8]) -> Self {
        Self {
            our_id: our_id.to_owned(),
            our_key: our_key.to_vec(),
            holders: 0,
            pressed: false,
            shown: None,
            wrong: 0,
            may: TRIES,
            stopped_at: None,
            peers: Vec::new(),
            aside: Vec::new(),
            told: State::Away,
            running: None,
        }
    }

    fn is_open(&self) -> bool {
        self.holders > 0
    }

    fn is_stopped(&self) -> bool {
        self.wrong >= self.may
    }

    /// Those that count here.
    fn ready(&self) -> impl Iterator<Item = &Peer> {
        self.peers
            .iter()
            .filter(|p| !p.paired && !self.aside.contains(&p.id) && p.state != State::Away)
    }

    fn state(&self) -> State {
        let greatest = self
            .ready()
            .all(|p| !p.state.shows() && *p.id < *self.our_id);
        if !self.is_open() {
            State::Away
        } else if self.is_stopped() {
            State::Stopped
        } else if self.pressed || greatest && self.ready().next().is_some() {
            State::Shows
        } else if self.ready().any(|p| p.state.shows()) {
            State::Types
        } else {
            State::Looks
        }
    }

    /// After each change: a number if this one shows, and the others hear what is new.
    fn settle(&mut self, out: &mut Vec<Do>) {
        let state = self.state();
        if state == State::Shows && self.shown.is_none() {
            self.shown = Some(new_number());
        }
        if state != self.told {
            self.told = state;
            let hears = |p: &&Peer| !p.paired && !self.aside.contains(&p.id);
            for peer in self.peers.iter().filter(hears) {
                out.push(Do::Send(peer.id.clone(), ready(state)));
            }
        }
    }

    /// Our `try` is out, and nothing has come back yet.
    fn is_asking(&self) -> bool {
        self.running
            .as_ref()
            .is_some_and(|t| matches!(t.step, Step::Asked { .. }))
    }

    /// When a try runs, until when.
    pub fn ends(&self) -> Option<Instant> {
        self.running.as_ref().map(|t| t.ends)
    }

    /// For `devices`: whether this device has its page open, if it takes part.
    pub fn is_ready(&self, id: &str) -> Option<bool> {
        let peer = self.peers.iter().find(|p| p.id == id && !p.paired)?;
        Some(peer.state != State::Away && !peer.hidden)
    }

    /// All that `devices` shows of it.
    pub fn seen(&self) -> (Value, Vec<Option<bool>>) {
        let ready = self.peers.iter().map(|p| self.is_ready(&p.id));
        (self.view(), ready.collect())
    }

    /// `number` in `devices`.
    pub fn view(&self) -> Value {
        if !self.is_open() {
            return Value::Null;
        }
        let state = self.state();
        let shows = self.shown.filter(|_| state == State::Shows);
        let from = self.ready().filter(|p| p.state == State::Shows);
        let from: Vec<&str> = from.map(|p| p.id.as_str()).collect();
        let stopped = if self.is_stopped() {
            Some("here")
        } else if let Some(peer) = self.ready().find(|p| p.typed_wrong >= TRIES) {
            // Typed wrong here three times: for this one it is as if that one had stopped.
            Some(peer.id.as_str())
        } else if from.is_empty() {
            // Only while nobody shows: else anybody could hide the one that does.
            let stopped = self.ready().find(|p| p.state == State::Stopped);
            stopped.map(|p| p.id.as_str())
        } else {
            None
        };
        json!({
            "shows": shows.map(|n| format!("{n:04}")),
            "wrong": self.wrong,
            "stopped": stopped,
            "from": from,
            "aside": self.aside,
        })
    }

    /// The page opens, maybe with "Show it here".
    pub fn open(&mut self, show: bool) -> Vec<Do> {
        let mut out = Vec::new();
        if !self.is_open() {
            for peer in &mut self.peers {
                (peer.typed_wrong, peer.hidden) = (0, false);
            }
        }
        self.holders += 1;
        self.pressed |= show;
        self.settle(&mut out);
        out
    }

    /// One that held the page lets it go.
    pub fn close(&mut self, now: Instant) -> Vec<Do> {
        let mut out = Vec::new();
        self.holders = self.holders.saturating_sub(1);
        if self.is_open() {
            return out;
        }
        if let Some(t) = &self.running {
            out.push(Do::Send(t.peer.clone(), end("closed", None)));
            self.end_try("closed", now, &mut out);
        }
        self.pressed = false;
        self.shown = None;
        self.aside.clear();
        self.settle(&mut out);
        out
    }

    /// "Show it here".
    pub fn show(&mut self) -> Vec<Do> {
        let mut out = Vec::new();
        self.pressed = self.is_open();
        self.settle(&mut out);
        out
    }

    /// "New number" after the wrong ones.
    pub fn new_number(&mut self, now: Instant) -> Vec<Do> {
        let mut out = Vec::new();
        if self.is_stopped() {
            let is_soon = self
                .stopped_at
                .is_some_and(|at| now.duration_since(at) < STOP_TIME);
            (self.wrong, self.may) = (0, if is_soon { 1 } else { TRIES });
            self.shown = None;
        }
        self.settle(&mut out);
        out
    }

    /// "Not this one".
    pub fn aside(&mut self, id: &str, now: Instant) -> Vec<Do> {
        let mut out = Vec::new();
        if !self.is_open() || !self.peers.iter().any(|p| p.id == id) {
            return out;
        }
        if self.running.as_ref().is_some_and(|t| t.peer == id) {
            out.push(Do::Send(id.to_owned(), end("closed", None)));
            self.end_try("closed", now, &mut out);
        }
        if let Some(peer) = self.peers.iter_mut().find(|p| p.id == id) {
            peer.hidden = true;
        }
        if !self.aside.iter().any(|aside| aside == id) {
            if self.aside.len() >= MAX_ASIDE {
                self.aside.remove(0);
            }
            self.aside.push(id.to_owned());
        }
        out.push(Do::Send(id.to_owned(), ready(State::Away)));
        self.settle(&mut out);
        out
    }

    /// "Not this one" was a mistake. What was counted stays.
    pub fn back(&mut self, id: &str) -> Vec<Do> {
        let mut out = Vec::new();
        let Some(at) = self.aside.iter().position(|aside| aside == id) else {
            return out;
        };
        self.aside.remove(at);
        let Some(peer) = self.peers.iter_mut().find(|p| p.id == id) else {
            return out;
        };
        peer.hidden = false;
        if peer.paired {
            return out;
        }
        // If both show a number now, the one that hears it gives way.
        let told = self.told;
        self.settle(&mut out);
        if self.told == told {
            out.push(Do::Send(id.to_owned(), ready(told)));
        }
        out
    }

    /// `type`: a number of four digits for the one that shows it. Exactly one try, never repeated by itself.
    pub fn type_number(
        &mut self,
        id: &str,
        number: u16,
        their_key: &[u8],
        now: Instant,
    ) -> Result<Vec<Do>, &'static str> {
        if !self.is_open() {
            return Err("closed");
        }
        if self.running.is_some() {
            return Err("busy");
        }
        if self
            .peers
            .iter()
            .any(|p| p.id == id && p.typed_wrong >= TRIES)
        {
            return Err("stopped");
        }
        let shows = self.ready().any(|p| p.id == id && p.state == State::Shows);
        if !shows || number > 9999 {
            return Err("gone");
        }
        if their_key == self.our_key {
            return Err("closed");
        }
        let random = random();
        self.running = Some(Try {
            peer: id.to_owned(),
            step: Step::Asked {
                number,
                random,
                channel: cpace::channel(their_key, &self.our_key),
            },
            ends: now + TRY_TIME,
        });
        let body = made(TRY, &[("random", &hex(&random))]);
        Ok(vec![Do::Send(id.to_owned(), body)])
    }

    /// A device that names the number links, or its pairing ends while it is linked.
    pub fn linked(&mut self, id: &str, paired: bool) -> Vec<Do> {
        let mut out = Vec::new();
        // While paired it heard nothing, so it can believe an old state: it hears `away`, too.
        let is_known = self.peers.iter().any(|p| p.id == id);
        match self.peers.iter_mut().find(|p| p.id == id) {
            Some(peer) => {
                // Both can have been pressed while one counted the other as paired.
                let is_aside = self.aside.iter().any(|aside| aside == id);
                if peer.paired && !paired && peer.state == State::Shows && !is_aside {
                    self.pressed = false;
                }
                peer.paired = paired;
            }
            None => self.peers.push(Peer {
                id: id.to_owned(),
                state: State::Away,
                hidden: false,
                paired,
                typed_wrong: 0,
            }),
        }
        let is_aside = self.aside.iter().any(|aside| aside == id);
        if (is_known || self.told != State::Away) && !is_aside && !paired {
            out.push(Do::Send(id.to_owned(), ready(self.told)));
        }
        self.settle(&mut out);
        out
    }

    /// Its link ended.
    pub fn unlinked(&mut self, id: &str, now: Instant) -> Vec<Do> {
        let mut out = Vec::new();
        if self.running.as_ref().is_some_and(|t| t.peer == id) {
            self.end_try("gone", now, &mut out);
        }
        self.peers.retain(|p| p.id != id);
        self.settle(&mut out);
        out
    }

    /// The time of the try is over.
    pub fn timeout(&mut self, now: Instant) -> Vec<Do> {
        let mut out = Vec::new();
        if let Some(t) = self.running.as_ref().filter(|t| t.ends <= now) {
            out.push(Do::Send(t.peer.clone(), end("wrong", None)));
            self.end_try("gone", now, &mut out);
        }
        out
    }

    /// Ends the try that runs. As the one that shows, it was a wrong one, and the number is used up.
    fn end_try(&mut self, why: &'static str, now: Instant, out: &mut Vec<Do>) {
        let Some(t) = self.running.take() else {
            return;
        };
        if matches!(t.step, Step::Went(_)) {
            self.wrong = (self.wrong + 1).min(self.may);
            self.shown = None;
            if self.is_stopped() {
                self.stopped_at = Some(now);
            }
        } else {
            if matches!(t.step, Step::Answered(_))
                && let Some(peer) = self.peers.iter_mut().find(|p| p.id == t.peer)
            {
                peer.typed_wrong = (peer.typed_wrong + 1).min(TRIES);
            }
            out.push(Do::Answer(Err(why)));
        }
        self.settle(out);
    }

    /// Ends it as wrong, also for the other one.
    fn fail(&mut self, now: Instant, out: &mut Vec<Do>) {
        if let Some(t) = &self.running {
            out.push(Do::Send(t.peer.clone(), end("wrong", None)));
            self.end_try("wrong", now, out);
        }
    }

    fn paired(&mut self, id: &str, typed_here: bool, end: Option<Packet>, out: &mut Vec<Do>) {
        self.running = None;
        (self.wrong, self.may, self.stopped_at) = (0, TRIES, None);
        self.shown = None;
        for peer in &mut self.peers {
            peer.typed_wrong = 0;
            peer.paired |= peer.id == id;
        }
        out.push(Do::Paired {
            id: id.to_owned(),
            typed_here,
            end,
        });
        if typed_here {
            out.push(Do::Answer(Ok(())));
        }
        self.settle(out);
    }

    /// A packet of the number from a device. `their_key`: the public key of its TLS connection.
    pub fn packet(&mut self, id: &str, packet: &Packet, their_key: &[u8], now: Instant) -> Vec<Do> {
        let mut out = Vec::new();
        let Some(at) = self.peers.iter().position(|p| p.id == id) else {
            return out;
        };
        let is_its_try = self.running.as_ref().is_some_and(|t| t.peer == id);
        match packet.packet_type.as_str() {
            READY => {
                let Some(state) = packet.body_str("state").and_then(State::read) else {
                    return out;
                };
                let peer = &mut self.peers[at];
                let new =
                    peer.state == State::Stopped && !matches!(state, State::Stopped | State::Away);
                let shows_now = state == State::Shows && peer.state != State::Shows;
                peer.state = state;
                peer.hidden &= state != State::Away;
                if new {
                    peer.typed_wrong = 0;
                }
                // "Show it here" was pressed there after it was pressed here: the last press counts. Else both would show
                // a number, and nobody could type one.
                if shows_now && !peer.paired && !self.aside.iter().any(|it| it == id) {
                    self.pressed = false;
                }
                if is_its_try && state == State::Away {
                    // After our proof, as an `end`: it counts, and it is told as `wrong`.
                    let why = if self.is_asking() { "closed" } else { "wrong" };
                    self.end_try(why, now, &mut out);
                }
                self.settle(&mut out);
            }
            // Both type at the same moment: both tries end as `busy`, and nothing counts.
            TRY if is_its_try && self.is_asking() => {
                out.push(Do::Send(id.to_owned(), end("busy", None)));
                self.end_try("busy", now, &mut out);
            }
            TRY if is_its_try => self.fail(now, &mut out),
            TRY if self.running.is_some() => out.push(Do::Send(id.to_owned(), end("busy", None))),
            TRY => self.start(at, packet, their_key, now, &mut out),
            // It believes alone that both are paired: its `end` came after the try was over here.
            END if !is_its_try
                && !self.peers[at].paired
                && packet.body_str("why") == Some("paired") =>
            {
                out.push(Do::Send(id.to_owned(), Packet::pair_reject()));
            }
            _ if !is_its_try => {}
            END if let Some(why) = ENDS.iter().find(|why| packet.body_str("why") == Some(why)) => {
                // After our proof it counts, whatever they say: then it is never told as "try again" or "nothing happened".
                let is_free = self.is_asking() || !matches!(*why, "busy" | "closed");
                self.end_try(if is_free { why } else { "wrong" }, now, &mut out);
            }
            _ => self.step(id, packet, now, &mut out),
        }
        out
    }

    /// A `try` for this computer.
    fn start(
        &mut self,
        at: usize,
        packet: &Packet,
        their_key: &[u8],
        now: Instant,
        out: &mut Vec<Do>,
    ) {
        let peer = &self.peers[at];
        let id = peer.id.clone();
        let theirs = bytes(packet, "random");
        let is_there = !peer.paired && !self.aside.contains(&peer.id) && peer.state != State::Away;
        let (Some(number), Some(theirs), true) = (self.shown, theirs, is_there) else {
            out.push(Do::Send(id, end("closed", None)));
            return;
        };
        let ours: [u8; 32] = random();
        if self.state() != State::Shows || their_key == self.our_key || theirs == ours {
            out.push(Do::Send(id, end("closed", None)));
            return;
        }
        let channel = cpace::channel(&self.our_key, their_key);
        let party = Party::new(number, Role::Shows, sid(&theirs, &ours), &channel, random());
        let go = made(
            GO,
            &[("random", &hex(&ours)), ("point", &hex(&party.point()))],
        );
        out.push(Do::Send(id.clone(), go));
        self.running = Some(Try {
            peer: id,
            step: Step::Went(party),
            ends: now + TRY_TIME,
        });
    }

    /// The next packet of the try with this device.
    fn step(&mut self, id: &str, packet: &Packet, now: Instant, out: &mut Vec<Do>) {
        let Some(t) = self.running.as_ref() else {
            return;
        };
        let point = bytes(packet, "point");
        match (packet.packet_type.as_str(), &t.step) {
            (
                GO,
                Step::Asked {
                    number,
                    random: ours,
                    channel,
                },
            ) => {
                let theirs = bytes(packet, "random").filter(|theirs| theirs != ours);
                let (Some(theirs), Some(point)) = (theirs, point) else {
                    return self.fail(now, out);
                };
                let party = Party::new(*number, Role::Types, sid(ours, &theirs), channel, random());
                let Some(keys) = party.finish(&point) else {
                    return self.fail(now, out);
                };
                let proof = hex(&keys.proof(Role::Types));
                let answer = made(
                    ANSWER,
                    &[("point", &hex(&party.point())), ("proof", &proof)],
                );
                out.push(Do::Send(id.to_owned(), answer));
                if let Some(t) = self.running.as_mut() {
                    t.step = Step::Answered(keys);
                }
            }
            (ANSWER, Step::Went(party)) => {
                let proof = bytes(packet, "proof");
                let keys = point.and_then(|point| party.finish(&point));
                let keys = keys.filter(|keys| proof.is_some_and(|p| keys.check(Role::Types, &p)));
                let Some(keys) = keys else {
                    return self.fail(now, out);
                };
                let end = end("paired", Some(&keys.proof(Role::Shows)));
                self.paired(id, false, Some(end), out);
            }
            (END, Step::Answered(keys)) => {
                let proof = bytes(packet, "proof");
                if !proof.is_some_and(|proof| keys.check(Role::Shows, &proof)) {
                    return self.fail(now, out);
                }
                self.paired(id, true, None, out);
            }
            _ => self.fail(now, out),
        }
    }
}

#[cfg(test)]
mod tests;
