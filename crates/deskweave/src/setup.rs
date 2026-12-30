// SPDX-License-Identifier: GPL-3.0-only

//! For ten minutes after a pairing by the number, one of the two computers may choose for both what they share: "Setup
//! packets" in `docs/protocol.md`. The rules are in [`Setup`], without anything around them.

use std::rc::Rc;
use std::time::{Duration, Instant};

use deskweave_core::ipc::{self, ErrorCode};
use log::{debug, info, warn};
use serde_json::{Map, Value};

use crate::app::{AppState, allow};
use crate::changes;
use crate::devices::{LinkMsg, Numbered, Registry, counts};
use crate::features::{self, Features, Refusal};
use crate::json::json;
use crate::packet::{Packet, SETUP_PREFIX};
use crate::task::wait_deadline;
use crate::trust::TrustedDevice;

/// So long after the number a person is taken to sit at both.
const TIME: Duration = Duration::from_secs(600);
/// So often somebody looks while the system asks. macOS tells nobody that a permission was given.
const LOOK: Duration = Duration::from_secs(1);
/// So long after the number both still tell each other what is on, also after the end: so that it is the same at both.
const KEPT: Duration = Duration::from_secs(1200);
/// However many packets come: not more often than this.
const PACE: Duration = Duration::from_millis(100);

/// Whether there is anything to choose in this build. Else the program has nothing of this.
pub const HAS: bool = cfg!(any(
    feature = "kvm",
    feature = "screen",
    feature = "clipboard",
    feature = "files"
));

/// What can be chosen. A [`Set`] has one bit for each, in this order.
const THINGS: [&str; 4] = ["control", "screen", "clipboard", "files"];
type Set = u8;
const CONTROL: Set = 1;

/// Two for each thing: that the other computer acts on this one, and that this one acts on the other. [`Rights`] has one bit
/// for each, in this order. The pictures come last: they go with the text, and may be missing.
const RIGHTS: [&str; 10] = [
    features::KVM_RECEIVE,
    features::KVM_SEND,
    features::SCREEN_LOOK,
    features::SCREEN_SHOW,
    features::CLIPBOARD_RECEIVE,
    features::CLIPBOARD_SEND,
    features::FILES_RECEIVE,
    features::FILES_SEND,
    features::IMAGES_RECEIVE,
    features::IMAGES_SEND,
];
type Rights = u16;
const TEXTS: Rights = 0b11 << 4;
const IMAGES: Rights = 0b11 << 8;

const PAGES: [&str; 6] = ["share", "system", "place", "go", "over", "back"];
const ACCESSIBILITY: &str = "accessibility";
const CONTROLLED: &str = "controlled";
const CONTROLS: &str = "controls";
const QUESTIONS: [&str; 4] = ["", ACCESSIBILITY, CONTROLLED, CONTROLS];
const DESKTOPS: [&str; 3] = ["other", "gnome", "kde"];
const DONE: &str = "done";
const OVER: &str = "over";
const CHANGED: &str = "changed";

/// The names of these things.
fn names(set: Set) -> Vec<&'static str> {
    pick(&THINGS, set.into())
}

fn pick(all: &[&'static str], bits: Rights) -> Vec<&'static str> {
    let is_in = |(i, name): (usize, &&'static str)| (bits & 1 << i != 0).then_some(*name);
    all.iter().enumerate().filter_map(is_in).collect()
}

/// The rights for these things, both ways.
fn rights_for(set: Set) -> Rights {
    let both = |rights, i| rights | Rights::from((set >> i & 1) * 3) << (2 * i);
    let rights = (0..THINGS.len()).fold(0, both);
    rights | (rights & TEXTS) << 4
}

/// The things that one of these rights belongs to.
fn things_of(rights: Rights) -> Set {
    (0..THINGS.len()).fold(0, |set, i| set | Set::from(rights >> (2 * i) & 3 != 0) << i)
}

/// Of all the rights those for which this is so.
fn those(is_so: impl Fn(&'static str) -> bool) -> Rights {
    let bit = |rights, (i, right): (usize, &&'static str)| rights | Rights::from(is_so(right)) << i;
    RIGHTS.iter().enumerate().fold(0, bit)
}

/// Nothing at all if one of them is unknown.
fn read_things(from: Option<&Value>) -> Option<Set> {
    let words = from?
        .as_array()
        .filter(|words| words.len() <= THINGS.len())?;
    words.iter().try_fold(0, |set, word| {
        let at = THINGS.iter().position(|thing| word == *thing)?;
        Some(set | 1 << at)
    })
}

fn one_of(from: Option<&Value>, words: &[&'static str]) -> Option<&'static str> {
    let word = from?.as_str()?;
    words.iter().copied().find(|known| *known == word)
}

/// Seen from the computer that says it. `To`: it acts on the other one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    Both,
    To,
    From,
}

impl Way {
    fn read(from: Option<&Value>) -> Option<Self> {
        let way = from?.as_str()?;
        [Self::Both, Self::To, Self::From]
            .into_iter()
            .find(|w| w.name() == way)
    }

    fn name(self) -> &'static str {
        match self {
            Self::Both => "both",
            Self::To => "to",
            Self::From => "from",
        }
    }

    /// The same, seen from the other computer.
    fn turned(self) -> Self {
        match self {
            Self::Both => Self::Both,
            Self::To => Self::From,
            Self::From => Self::To,
        }
    }

    /// The rights that this way needs on this computer.
    fn rights(self) -> Rights {
        match self {
            Self::Both => Rights::MAX,
            Self::To => 0b10_1010_1010,
            Self::From => 0b01_0101_0101,
        }
    }
}

/// How it stands with a question of the system.
#[cfg_attr(
    not(any(
        all(test, feature = "kvm", feature = "clipboard", feature = "files"),
        all(target_os = "macos", feature = "kvm"),
        all(target_os = "linux", feature = "kvm-portal")
    )),
    expect(dead_code, reason = "no other system asks")
)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Answer {
    /// It is answered, or never comes.
    #[default]
    Open,
    Waits,
    Refused,
    /// The desktop has nothing that could ask.
    Cannot,
}

/// What the system of this computer still wants to know from the person here.
#[derive(Debug, Clone, Copy, Default)]
struct System {
    /// One question for both ways.
    is_mac: bool,
    desktop: &'static str,
    /// To be controlled, and to control.
    answers: [Answer; 2],
    /// Only on a Mac: the app is open, maybe behind the System Settings.
    has_app: bool,
}

/// What one of the two says of itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Is {
    way: Way,
    on: Set,
    locked: Set,
    cannot: Set,
    /// One of [`QUESTIONS`].
    asks: &'static str,
    /// The desktop said no, and has not been asked again.
    refused: bool,
    /// One of [`DESKTOPS`].
    desktop: &'static str,
}

impl Is {
    fn read(from: &Map<String, Value>) -> Option<Self> {
        let set = |name| read_things(from.get(name));
        Some(Self {
            way: Way::read(from.get("way"))?,
            on: set("on")?,
            locked: set("locked")?,
            cannot: set("cannot")?,
            asks: one_of(from.get("asks"), &QUESTIONS)?,
            refused: from.get("refused") == Some(&Value::Bool(true)),
            desktop: one_of(from.get("desktop"), &DESKTOPS)?,
        })
    }

    fn json(self) -> Value {
        json!({
            "way": self.way.name(),
            "on": names(self.on),
            "locked": names(self.locked),
            "cannot": names(self.cannot),
            "asks": self.asks,
            "refused": self.refused,
            "desktop": self.desktop,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setup {
    since: Instant,
    /// This computer chooses for both.
    asks_here: bool,
    /// How often that has moved.
    turn: u32,
    page: &'static str,
    /// Whoever chose it, seen from here.
    chosen: Option<(Set, Way)>,
    here: Option<Is>,
    there: Option<Is>,
    /// The person has read the page before the question: to be controlled, and to control.
    read: [bool; 2],
    /// The system has answered.
    answered: [bool; 2],
    /// What the desktop here has no answer for, and what went off after "Done" here: they do not go on any more.
    broken: Rights,
    /// It has turned on as much as it may in a minute, and goes on later.
    is_held: bool,
    ended: Option<&'static str>,
    /// Somebody here has changed them by hand. Nothing takes that back.
    hand: Rights,
    /// "Done" was pressed here. It ends as soon as both have done the last choice.
    is_seen: bool,
    /// More is on, or the other one is done, and nobody has told the person yet.
    has_more: bool,
}

impl Setup {
    fn new(pairing: Numbered) -> Self {
        Self {
            since: pairing.at,
            asks_here: pairing.typed_here,
            turn: 0,
            page: PAGES[0],
            chosen: None,
            here: None,
            there: None,
            read: [false; 2],
            answered: [false; 2],
            broken: 0,
            is_held: false,
            ended: None,
            hand: 0,
            is_seen: false,
            has_more: false,
        }
    }

    fn is_open(&self) -> bool {
        self.ended.is_none()
    }

    /// Also right if nobody has looked at the clock since.
    fn is_running(&self) -> bool {
        self.is_open() && self.since.elapsed() < TIME
    }

    fn way(&self) -> Way {
        self.chosen.map_or(Way::Both, |chosen| chosen.1)
    }

    /// What the other one said about the way that is chosen now. Else its answer is still on the way.
    fn there(&self) -> Option<Is> {
        self.there.filter(|there| there.way == self.way().turned())
    }

    /// What is on at both.
    fn shared(&self) -> Set {
        let on = |is: Option<Is>| is.map_or(0, |is| is.on);
        on(self.here.filter(|here| here.way == self.way())) & on(self.there())
    }

    /// The same for the person here: without what a hand has changed here.
    fn shown(&self) -> Set {
        self.shared() & !things_of(self.hand)
    }

    /// Whether one of the two has not done the last choice yet. A question of the system is no reason to wait.
    fn waits(&self) -> bool {
        let Some((set, way)) = self.chosen else {
            return self.waits_for_choice();
        };
        let here = self.here.filter(|here| here.way == way);
        let (Some(here), Some(there)) = (here, self.there()) else {
            return true;
        };
        let asks = !here.asks.is_empty() || !there.asks.is_empty();
        let no = here.locked | here.cannot | there.locked | there.cannot;
        let known = if asks { !CONTROL } else { Set::MAX };
        ((here.on ^ set & !no) | (there.on ^ set & !no)) & known != 0
    }

    /// The other one has taken it, and its own choice is still on the way. Until then all stays as it is.
    fn waits_for_choice(&self) -> bool {
        self.chosen.is_none() && self.here.is_some_and(|here| here.on != 0)
    }

    fn take(&mut self) -> bool {
        let is_new = !self.asks_here;
        if is_new {
            self.asks_here = true;
            self.turn += 1;
            // The other one forgets its choice for this one, so there has to be one.
            self.chosen.get_or_insert((0, Way::Both));
        }
        is_new
    }

    /// What came from the other computer. `false`: it makes no sense. `is_greater`: this one has the greater ID.
    fn hears(&mut self, what: &str, body: &Map<String, Value>, is_greater: bool) -> bool {
        let heard = match what {
            "take" => self.hears_take(body, is_greater),
            // Only who asks may choose.
            "choice" | "page" if self.asks_here => None,
            "choice" => (|| {
                let set = read_things(body.get("things"))?;
                self.chosen = Some((set, Way::read(body.get("way"))?.turned()));
                Some(())
            })(),
            "page" => one_of(body.get("page"), &PAGES).map(|page| self.page = page),
            "is" => Is::read(body).map(|is| self.there = Some(is)),
            "end" => one_of(body.get("why"), &[DONE, OVER, CHANGED]).map(|why| {
                self.ended = Some(why);
                self.has_more |= why == DONE;
            }),
            _ => None,
        };
        heard.is_some()
    }

    fn hears_take(&mut self, body: &Map<String, Value>, is_greater: bool) -> Option<()> {
        let turn = u32::try_from(body.get("turn")?.as_u64()?).ok()?;
        // It moves by one each time, so nobody can be further ahead.
        if turn < self.turn || turn > self.turn.saturating_add(1) || turn == 0 {
            return None;
        }
        // At the same turn both have taken it.
        if (turn > self.turn || !is_greater) && self.asks_here {
            self.asks_here = false;
            // What was chosen here did not count there any more.
            self.chosen = None;
        }
        self.turn = turn;
        Some(())
    }

    /// The things that an administrator locks here, and those that this computer cannot do.
    fn split(&self, way: Way, features: &Features) -> (Set, Set) {
        let needs = way.rights() & !IMAGES;
        let locked = those(|right| features.usable(right).is_err_and(|e| e.2.is_some()));
        let cannot = those(|right| features.usable(right).is_err_and(|e| e.2.is_none()));
        let cannot = cannot | self.broken;
        let locked = things_of(locked & needs);
        (locked, things_of(cannot & needs) & !locked)
    }

    /// What is chosen and possible on both sides.
    fn agreed(&self, features: &Features) -> Set {
        let Some((set, way)) = self.chosen else {
            return 0;
        };
        let (locked, cannot) = self.split(way, features);
        let there = self.there().map_or(0, |there| there.locked | there.cannot);
        set & !(locked | cannot | there)
    }

    /// Whether this question of the system has to come yet: for to be controlled (0), or to control (1).
    fn has_question(&self, i: usize, system: &System) -> bool {
        system.answers[i] != Answer::Open && !self.answered[i]
    }

    /// The question of the system that is next, if its page may be shown now.
    fn asks(&self, features: &Features, system: &System) -> &'static str {
        if self.agreed(features) & CONTROL == 0 {
            return "";
        }
        let way = self.way();
        let controlled = way != Way::To && self.has_question(0, system);
        let controls = way != Way::From && self.has_question(1, system);
        if system.is_mac {
            return if controlled || controls {
                ACCESSIBILITY
            } else {
                ""
            };
        }
        // The desktop asks for the second one only when the other computer lets this one in.
        let is_ready = self.there().is_some_and(|there| match self.asks_here {
            true => there.on & CONTROL != 0,
            false => there.asks != CONTROLLED,
        });
        match (controlled, controls && is_ready) {
            (true, _) => CONTROLLED,
            (_, true) => CONTROLS,
            _ => "",
        }
    }

    /// What this computer says of itself now.
    fn is(&self, features: &Features, device: &TrustedDevice, system: &System) -> Is {
        let way = self.way();
        let (locked, cannot) = self.split(way, features);
        let chosen = self.chosen.map_or(0, |chosen| chosen.0) & !(locked | cannot);
        let missing = those(|right| !features::has(device, right)) & way.rights() & !IMAGES;
        // What a hand did here is no reason for the other one to change anything.
        let missing = missing & !self.hand;
        let asks = self.asks(features, system);
        // Its right is on by then, or the system would not ask. But nothing works before the yes. Who chooses lets the other
        // one in before that is asked there.
        let there = self.there().filter(|_| self.asks_here);
        let is_asked = !asks.is_empty() || there.is_some_and(|there| !there.asks.is_empty());
        let waits = if is_asked { CONTROL } else { 0 };
        Is {
            way,
            on: chosen & !things_of(missing) & !waits,
            locked,
            cannot,
            asks,
            refused: match asks {
                CONTROLLED => system.answers[0] == Answer::Refused,
                CONTROLS => system.answers[1] == Answer::Refused,
                _ => false,
            },
            desktop: system.desktop,
        }
    }

    /// The rights that have to go off now, and those that have to go on.
    fn wants(&self, features: &Features, device: &TrustedDevice, system: &System) -> [Rights; 2] {
        // After the end a choice that never came is none.
        let none = (!self.is_open()).then_some((0, Way::Both));
        let Some((set, way)) = self.chosen.or(none) else {
            return [0; 2];
        };
        // At the end each side keeps the chosen things that both have, and nothing goes on any more. The last choice may
        // not have been done yet.
        let stays = if self.is_open() {
            self.agreed(features)
        } else {
            self.shared() & set
        };
        let mut stays = rights_for(stays) & way.rights();
        stays &= !(IMAGES & those(|right| features.usable(right).is_err()));
        let mut may = Rights::MAX;
        if self.asks_here {
            // It goes on only where it is on there, too.
            may = rights_for(self.there().map_or(0, |there| there.on));
            // The desktop asks this one before the other computer is at its own question, and only after its page.
            may |= Rights::from(self.has_question(0, system) && !system.is_mac);
            // And the desktop there asks whether it may control only if it may control this one.
            may |= Rights::from(self.there().is_some_and(|there| there.asks == CONTROLS));
        }
        for i in [0, 1] {
            if self.has_question(i, system) && !self.read[i] {
                may &= !(1 << i);
            }
        }
        if !self.is_open() {
            may = 0;
        }
        let has = those(|right| features::has(device, right));
        [has & !stays & !self.hand, stays & !has & may]
    }

    /// The person has read the page before the question that is next. Returns the rights that it is about.
    fn reads(&mut self) -> Rights {
        let about = match self.here.map_or("", |here| here.asks) {
            CONTROLLED => 1,
            CONTROLS => 2,
            ACCESSIBILITY => 3 & self.way().rights(),
            _ => 0,
        };
        for i in [0, 1] {
            self.read[i] |= about & 1 << i != 0;
        }
        about
    }

    fn json(&self, features: &Features, now: Instant) -> Value {
        let side = |is: Option<Is>| {
            let asks = is.map(|is| is.asks).filter(|asks| !asks.is_empty());
            json!({
                "asks": asks,
                "desktop": is.map_or(DESKTOPS[0], |is| is.desktop),
                "refused": is.is_some_and(|is| is.refused),
            })
        };
        let both = |set: fn(Is) -> Set| {
            let sides = [self.here, self.there];
            sides.into_iter().flatten().fold(0, |all, is| all | set(is))
        };
        let mut locked = names(both(|is| is.locked));
        if self.asks_here
            && features
                .usable(features::KVM_SEND)
                .is_err_and(|e| e.2.is_some())
        {
            // Where the other one stands cannot be chosen here.
            locked.push("place");
        }
        let left = (self.since + TIME).saturating_duration_since(now);
        json!({
            "asks_here": self.asks_here,
            "page": self.page,
            "on": names(self.shown()),
            "way": self.way().name(),
            "locked": locked,
            "cannot": names(both(|is| is.cannot)),
            "here": side(self.here),
            "there": side(self.there),
            "seconds": if self.is_open() { left.as_secs() } else { 0 },
            "waits": self.is_open() && self.waits(),
            "ended": self.ended,
        })
    }
}

fn packet(what: &str, body: &Value) -> Packet {
    let body = body.as_object().cloned().unwrap_or_default();
    Packet::new(format!("{SETUP_PREFIX}{what}"), body)
}

impl Registry {
    fn setup(&mut self, device: &str) -> Option<&mut Setup> {
        self.devices.get_mut(device)?.setup.as_deref_mut()
    }

    fn tell_setup(&self, device: &str, what: &str, body: &Value) -> bool {
        let link = self.devices.get(device).and_then(|d| d.link.as_ref());
        link.is_some_and(|link| link.tx.send(LinkMsg::Send(packet(what, body))).is_ok())
    }

    /// The device is paired by the number, and that is saved.
    pub(crate) fn begin_setup(&mut self, device: &str, pairing: Numbered) {
        if let Some(entry) = self.devices.get_mut(device).filter(|d| HAS && d.paired) {
            info!("for ten minutes one computer may choose for both: this one and {device}");
            entry.setup = Some(Box::new(Setup::new(pairing)));
            self.setup_changed();
        }
    }

    /// The person at the other one chooses for both now.
    pub(crate) fn they_ask(&self, device: &str) -> bool {
        let setup = self.devices.get(device).and_then(|d| d.setup.as_deref());
        setup.is_some_and(|s| HAS && s.is_running() && !s.is_seen && !s.asks_here)
    }

    fn setup_changed(&self) {
        self.changes.mark(changes::DEVICES);
        self.setup_news.notify_one();
    }

    /// A new link: what the last one may not have brought there any more.
    pub(crate) fn tell_setup_again(&mut self, device: &str) {
        if !HAS {
            return;
        }
        let Some(setup) = self.setup(device).map(|setup| setup.clone()) else {
            return;
        };
        if setup.since.elapsed() >= KEPT {
            return;
        }
        if setup.asks_here && setup.is_open() {
            if setup.turn > 0 {
                self.tell_setup(device, "take", &json!({ "turn": setup.turn }));
            }
            self.tell_setup(device, "page", &json!({ "page": setup.page }));
            if let Some(chosen) = setup.chosen {
                self.tell_choice(device, chosen);
            }
        }
        if let Some(here) = setup.here {
            self.tell_setup(device, "is", &here.json());
        }
        if let Some(why) = setup.ended {
            self.tell_setup(device, "end", &json!({ "why": why }));
        }
    }

    fn tell_choice(&self, device: &str, (set, way): (Set, Way)) {
        let body = json!({ "things": names(set), "way": way.name() });
        self.tell_setup(device, "choice", &body);
    }

    fn end_setup(&mut self, device: &str, why: &'static str) {
        let Some(setup) = self.setup(device).filter(|s| s.is_open()) else {
            return;
        };
        setup.ended = Some(why);
        info!("choosing for both ends with {device}: {why}");
        self.tell_setup(device, "end", &json!({ "why": why }));
        self.setup_changed();
    }

    /// Somebody here, or the emergency keys, changes these rights of these devices. Nothing takes that back.
    pub(crate) fn changed_by_hand(&mut self, devices: &[String], ids: &[&str]) {
        for device in devices.iter().filter(|_| HAS) {
            self.end_setup(device, CHANGED);
            if let Some(setup) = self.setup(device) {
                setup.hand |= those(|right| ids.contains(&right));
            }
        }
    }

    pub(crate) fn on_setup(&mut self, device: &str, pkt: &Packet) {
        if !HAS {
            return;
        }
        let is_greater = self.our_id.as_str() > device;
        let what = pkt.packet_type.trim_start_matches(SETUP_PREFIX);
        let is_saving = self.new_pairings.has(device);
        let Some(entry) = self.devices.get_mut(device) else {
            return;
        };
        // What is on there counts after the end, too, and then takes away only.
        let counts_late = |s: &Setup| what == "is" && s.since.elapsed() < KEPT;
        let setup = entry.setup.as_deref();
        let Some(before) = setup.filter(|s| s.is_running() || counts_late(s)) else {
            // Who tells what is on believes that it is open.
            let is_unknown = what == "is" && setup.is_none() && !is_saving;
            let wants_answer = is_unknown || ["take", "choice", "page"].contains(&what);
            if wants_answer && counts(&mut entry.setups) {
                self.tell_setup(device, "end", &json!({ "why": OVER }));
            }
            return;
        };
        let mut setup = before.clone();
        if !setup.hears(what, &pkt.body, is_greater) {
            debug!("ignoring a setup packet from {device}: {what}");
            return;
        }
        if setup == *before {
            return;
        }
        if before.is_seen && ["take", "choice"].contains(&what) {
            // For the person here it is over: only what was chosen before "Done" still comes. That may be lost now, so the
            // app shows once more what is shared.
            self.end_setup(device, DONE);
            if let Some(setup) = self.setup(device) {
                (setup.is_seen, setup.has_more) = (false, true);
            }
            return;
        }
        // Ours may have come before the other one had saved the pairing.
        let again = setup
            .here
            .filter(|_| before.there.is_none() && setup.there.is_some());
        entry.setup = Some(Box::new(setup));
        if let Some(here) = again {
            self.tell_setup(device, "is", &here.json());
        }
        self.setup_changed();
    }

    /// What has to change here now. Ends what is over.
    fn setup_wants(&mut self, device: &str, system: &System) -> [Rights; 2] {
        let is_over = |setup: &mut Setup| !setup.is_running();
        if self.setup(device).is_some_and(is_over) {
            self.end_setup(device, OVER);
        }
        let (Some(trusted), Some(entry)) = (self.trust.get(device), self.devices.get_mut(device))
        else {
            return Default::default();
        };
        let Some(setup) = entry.setup.as_deref_mut() else {
            return Default::default();
        };
        for (i, answer) in system.answers.into_iter().enumerate() {
            setup.answered[i] |= answer == Answer::Open;
            // Only if it has just been tried: what it says before is old.
            let is_tried = features::has(trusted, RIGHTS[i]) && !setup.answered[i];
            setup.broken |= Rights::from(answer == Answer::Cannot && is_tried) << i;
        }
        let [off, on] = setup.wants(&self.features, trusted, system);
        if setup.is_seen && setup.is_open() {
            // Nor does what the other one takes back after "Done" come on once more.
            setup.broken |= off;
        }
        // The last choice always counts, but nobody lets this computer turn on and off all the time.
        setup.is_held = on != 0 && !counts(&mut entry.setups);
        [off, if setup.is_held { 0 } else { on }]
    }

    /// Tells what is so now. Returns when to look again.
    fn setup_is(&mut self, device: &str, system: &System) -> Option<Instant> {
        let features = Rc::clone(&self.features);
        let trusted = self.trust.get(device).cloned()?;
        let setup = self.setup(device)?;
        let is_open = setup.is_open();
        let end = setup.since + if is_open { TIME } else { KEPT };
        if !is_open && end <= Instant::now() {
            if setup.is_seen {
                self.devices.get_mut(device)?.setup = None;
            }
            return None;
        }
        if is_open && setup.waits_for_choice() {
            return Some(end);
        }
        let rights = rights_for(setup.agreed(&features)) & setup.way().rights();
        for i in [0, 1] {
            // No packet makes a system ask: when it is chosen again, the page comes again, too.
            setup.read[i] &= rights >> i & 1 != 0;
        }
        if !setup.is_seen && setup.chosen.is_none_or(|chosen| chosen.0 & CONTROL == 0) {
            // Chosen again, it is tried again.
            setup.broken = 0;
        }
        let mut is = setup.is(&features, &trusted, system);
        if !is_open {
            // Then it only gets less, and both become quiet.
            let before = setup.here.filter(|here| here.way == is.way);
            is.on &= before.map_or(0, |here| here.on);
        }
        // Somebody may give the permission in the System Settings without the button of the page.
        let is_on_page = is_open && setup.page == "system" && system.has_app;
        let looks = match is.asks {
            "" => false,
            ACCESSIBILITY if is_on_page => true,
            _ => setup.read != [false; 2],
        };
        let next = match setup.is_held || looks {
            true => end.min(Instant::now() + LOOK),
            false => end,
        };
        let before = setup.here.replace(is);
        if before != Some(is) {
            // The same thing the other way is news, too.
            let before = before.filter(|before| before.way == is.way);
            let on = before.map_or(0, |is| is.on);
            setup.has_more |= is_open && is.on & !on != 0;
            self.tell_setup(device, "is", &is.json());
            self.setup_changed();
        }
        if self.setup(device).is_some_and(|s| s.is_seen && !s.waits()) {
            self.end_setup(device, DONE);
        }
        Some(next)
    }

    /// For the answer of `devices`.
    pub(crate) fn setup_json(&self, setup: Option<&Setup>) -> Value {
        let setup = setup.filter(|setup| HAS && !setup.is_seen);
        setup.map_or(Value::Null, |s| s.json(&self.features, Instant::now()))
    }

    /// The name of one computer that shares more now, and what the two share. Once each time.
    #[cfg(all(feature = "icon", not(target_os = "macos")))]
    pub(crate) fn setup_added(&mut self) -> Option<(String, String)> {
        let (id, words) = self.devices.iter_mut().find_map(|(id, entry)| {
            let setup = entry.setup.as_deref_mut()?;
            std::mem::take(&mut setup.has_more).then(|| (id.clone(), setup.words()))
        })?;
        Some((self.shown_name(&id)?.to_owned(), words))
    }

    /// Whether [`Self::setup_added`] has something to say.
    #[cfg(all(feature = "icon", not(target_os = "macos")))]
    pub(crate) fn has_setup_news(&self) -> bool {
        let mut setups = self.devices.values().filter_map(|d| d.setup.as_deref());
        setups.any(|setup| setup.has_more)
    }
}

#[cfg(all(feature = "icon", not(target_os = "macos")))]
impl Setup {
    fn words(&self) -> String {
        let on = if self.is_open() {
            self.here.map_or(0, |here| here.on)
        } else {
            self.shown() & self.chosen.map_or(0, |chosen| chosen.0)
        };
        if on == 0 {
            return "Nothing is shared yet.".to_owned();
        }
        let names = [
            "mouse and keyboard",
            "screen (it asks each time)",
            "clipboard",
            "files",
        ];
        let way = match self.way() {
            Way::Both => "Both share",
            Way::To => "Only from here to there",
            Way::From => "Only from there to here",
        };
        format!("{way}: {}.", pick(&names, on.into()).join(", "))
    }
}

/// What the system here still has to ask. In a build without mouse and keyboard, on X11, on Windows and on the small Wayland
/// desktops: nothing.
#[cfg_attr(
    not(any(
        all(target_os = "macos", feature = "kvm"),
        all(target_os = "linux", feature = "kvm-portal")
    )),
    expect(clippy::unused_async, unused_variables)
)]
async fn system(app: &AppState) -> System {
    #[cfg_attr(
        not(any(
            all(target_os = "macos", feature = "kvm"),
            all(target_os = "linux", feature = "kvm-portal")
        )),
        expect(unused_mut)
    )]
    let mut system = System {
        desktop: DESKTOPS[0],
        ..System::default()
    };
    #[cfg(all(target_os = "macos", feature = "kvm"))]
    {
        system.is_mac = true;
        system.has_app = app.window.borrow().strong_count() > 0;
        if !crate::kvm::macos::may_control() {
            system.answers = [Answer::Waits; 2];
        } else if let Ok(kvm) = &app.kvm {
            // It opens what waited for that.
            kvm.status().await;
        }
    }
    #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
    if let Some((desktop, saved)) = crate::kvm::allowed_for_good()
        && let Ok(kvm) = &app.kvm
        && let Some(status) = kvm.status().await
    {
        system.desktop = desktop;
        system.answers = answers(&status, saved);
    }
    system
}

/// What the desktop has answered: whether this computer is controlled, and whether it controls. `saved`: for good.
#[cfg(all(target_os = "linux", feature = "kvm-portal"))]
fn answers(status: &Value, saved: [bool; 2]) -> [Answer; 2] {
    let answer = |i: usize, open: &str, why: &str| match &status[why] {
        _ if saved[i] || status[open] != "none" => Answer::Open,
        why if why == "portal_refused" => Answer::Refused,
        why if why == "not_possible" => Answer::Cannot,
        _ => Answer::Waits,
    };
    [
        answer(0, "backend", "why"),
        answer(1, "capture", "captureWhy"),
    ]
}

/// Does what the open setups want. Returns when to look again.
async fn step(app: &Rc<AppState>) -> Option<Instant> {
    let registry = &app.link_ctx.registry;
    let ids: Vec<String> = {
        let registry = registry.borrow();
        let has_one = registry.devices.values().filter(|d| d.setup.is_some());
        has_one.map(|d| d.id.clone()).collect()
    };
    if ids.is_empty() {
        return None;
    }
    let system = system(app).await;
    let mut next: Option<Instant> = None;
    for id in ids {
        let wants = registry.borrow_mut().setup_wants(&id, &system);
        for (rights, on) in wants.into_iter().zip([false, true]) {
            if rights == 0 {
                continue;
            }
            // Somebody may end it, or change the same by hand, while this waits for the disk.
            let still = |registry: &mut Registry| {
                let may = |s: &mut Setup| s.hand & rights == 0 && (s.is_running() || !on);
                registry.setup(&id).is_some_and(may)
            };
            let rights = pick(&RIGHTS, rights);
            match allow(app, std::slice::from_ref(&id), &rights, on, &still).await {
                Ok(None) => {}
                Ok(Some(reason)) => warn!("{}", reason.text),
                Err(refusal) => warn!("{}", refusal.1),
            }
        }
        let at = registry.borrow_mut().setup_is(&id, &system);
        next = [next, at].into_iter().flatten().min();
    }
    next
}

impl Registry {
    /// Returns the rights that the system asks about now.
    fn does_setup(&mut self, args: &Map<String, Value>) -> Result<Rights, Refusal> {
        let bad = |name| {
            let msg = format!("missing or invalid '{name}'");
            Refusal(ErrorCode::BadArgs, msg, None)
        };
        let refuse = |msg: &str, why| Refusal(ErrorCode::BadState, msg.to_owned(), why);
        let id = args.get("id").and_then(Value::as_str).unwrap_or_default();
        let what = args.get("do").and_then(Value::as_str).unwrap_or_default();
        let is_done = what == DONE;
        let setup = self
            .setup(id)
            .filter(|s| HAS && !s.is_seen && (is_done || s.is_running()));
        let Some(setup) = setup else {
            return Err(refuse("choosing for both computers is over", Some(OVER)));
        };
        if ["choose", "page"].contains(&what) && !setup.asks_here {
            return Err(refuse("the other computer chooses", Some("not_here")));
        }
        let mut about = 0;
        match what {
            "take" => {
                if setup.take() {
                    // With what is chosen now: the other one has forgotten its own.
                    self.tell_setup_again(id);
                }
                self.insist(id);
            }
            "choose" => {
                let set = read_things(args.get("things")).ok_or_else(|| bad("things"))?;
                let way = Way::read(args.get("way")).ok_or_else(|| bad("way"))?;
                setup.chosen = Some((set, way));
                self.tell_choice(id, (set, way));
            }
            "page" => {
                let page = one_of(args.get("page"), &PAGES).ok_or_else(|| bad("page"))?;
                setup.page = page;
                self.tell_setup(id, what, &json!({ "page": page }));
            }
            "ask" => {
                about = setup.reads();
                if about == 0 {
                    return Err(refuse("the system has nothing to ask now", None));
                }
            }
            DONE => {
                setup.is_seen = true;
                if !setup.waits() {
                    self.end_setup(id, DONE);
                }
            }
            _ => return Err(bad("do")),
        }
        self.setup_changed();
        Ok(about)
    }
}

/// The `setup` command: what a person here does in an open setup.
pub async fn setup_command(req: &ipc::Request, app: &Rc<AppState>) -> Result<Value, Refusal> {
    let registry = &app.link_ctx.registry;
    let about = registry.borrow_mut().does_setup(&req.args)?;
    let id = req
        .args
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    #[cfg(all(target_os = "macos", feature = "kvm"))]
    if about != 0 {
        crate::kvm::macos::ask_for_permission();
    }
    // The desktop said no before, or did not answer. Allowing it once more asks once more.
    let mut about = pick(&RIGHTS, about);
    about.retain(|right| registry.borrow().allows(id, right));
    if !about.is_empty() {
        let still = |registry: &mut Registry| registry.setup(id).is_some_and(|s| s.is_running());
        allow(app, &[id.to_owned()], &about, true, &still).await?;
    }
    let registry = registry.borrow();
    let setup = registry.devices.get(id).and_then(|d| d.setup.as_deref());
    Ok(json!({ "setup": registry.setup_json(setup) }))
}

/// Costs nothing while no setup is open: it waits until one begins.
pub async fn follow(app: Rc<AppState>) {
    let news = Rc::clone(&app.link_ctx.registry.borrow().setup_news);
    loop {
        let next = step(&app).await;
        if next.is_some() {
            wait_deadline(Some(Instant::now() + PACE)).await;
        }
        tokio::select! {
            () = news.notified() => {}
            () = wait_deadline(next) => {}
        }
    }
}

#[cfg(test)]
#[cfg(all(feature = "kvm", feature = "clipboard", feature = "files"))]
mod tests {
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    use super::*;
    use crate::devices::LinkMeta;
    use crate::features::{
        CLIPBOARD_RECEIVE, CLIPBOARD_SEND, FILES_RECEIVE, FILES_SEND, IMAGES_RECEIVE, IMAGES_SEND,
        KVM_RECEIVE, KVM_SEND, NOTIFICATIONS_RECEIVE, Policy,
    };
    use crate::identity::{self, Config};
    use crate::trust::{TrustStore, tests::device};

    /// Both ways, as they are sorted.
    const COPIES: [&str; 4] = [
        IMAGES_RECEIVE,
        IMAGES_SEND,
        CLIPBOARD_RECEIVE,
        CLIPBOARD_SEND,
    ];
    const IDS: [&str; 2] = [
        "11111111111111111111111111111111",
        "22222222222222222222222222222222",
    ];
    /// Another paired device of both.
    const OTHER: &str = "33333333333333333333333333333333";
    const GNOME: System = System {
        is_mac: false,
        desktop: "gnome",
        answers: [Answer::Waits; 2],
        has_app: false,
    };
    const MAC: System = System {
        is_mac: true,
        desktop: "other",
        answers: [Answer::Waits; 2],
        has_app: false,
    };
    const QUIET: System = System {
        is_mac: false,
        desktop: "other",
        answers: [Answer::Open; 2],
        has_app: false,
    };
    const BOTH_KVM: [&str; 2] = [KVM_RECEIVE, KVM_SEND];

    struct Side {
        registry: Registry,
        link: Option<UnboundedReceiver<LinkMsg>>,
        system: System,
        /// How often a right changed: each time costs the link.
        changes: usize,
        _tmp: tempfile::TempDir,
    }

    /// Two computers that were just paired by the number, and it was typed on the first one.
    struct Two([Side; 2]);

    impl Two {
        fn new(systems: [System; 2], locked: [&[&str]; 2]) -> Self {
            let mut two = Self::strangers(systems, locked);
            for i in [0, 1] {
                let typed_here = i == 0;
                let at = Instant::now();
                let registry = &mut two.0[i].registry;
                registry.begin_setup(IDS[1 - i], Numbered { at, typed_here });
            }
            two.run();
            two
        }

        /// Paired, but by no number.
        fn strangers(systems: [System; 2], locked: [&[&str]; 2]) -> Self {
            let side = |i: usize| {
                let tmp = tempfile::tempdir().expect("tempdir");
                let ours = identity::load_or_create(&tmp.path().join("a"), &tmp.path().join("b"));
                let mut trust = TrustStore::load(tmp.path()).expect("load");
                for id in [IDS[1 - i], OTHER] {
                    let allow: &[&str] = if id == OTHER { &[FILES_SEND] } else { &[] };
                    trust.keep(device(id, allow)).wait().expect("save");
                }
                let locked = locked[i].iter().map(|id| (*id).to_owned()).collect();
                let features = Features::new(Config::default(), Policy::Off(locked));
                let ours = ours.expect("identity");
                let mut registry = Registry::new(trust, &ours, Rc::new(features));
                registry.our_id = IDS[i].to_owned();
                Side {
                    registry,
                    link: None,
                    system: systems[i],
                    changes: 0,
                    _tmp: tmp,
                }
            };
            let mut two = Self([side(0), side(1)]);
            two.link();
            two
        }

        fn link(&mut self) {
            for i in [0, 1] {
                let side = &mut self.0[i];
                let (tx, link) = unbounded_channel();
                let meta = LinkMeta::example(IDS[1 - i], side.registry.capabilities_for(&[]));
                side.link = Some(link);
                side.registry.add_link(meta, tx).expect("accepted");
            }
        }

        fn cut(&mut self) {
            for i in [0, 1] {
                self.0[i].registry.end_links(|_| true);
                self.0[i].link = None;
            }
        }

        fn setup(&self, i: usize) -> &Setup {
            self.0[i].registry.devices[IDS[1 - i]]
                .setup
                .as_deref()
                .expect("a setup")
        }

        fn change(&mut self, i: usize, change: impl FnOnce(&mut Setup)) {
            change(self.0[i].registry.setup(IDS[1 - i]).expect("a setup"));
        }

        fn has(&self, i: usize, right: &str) -> bool {
            let device = self.0[i].registry.trust.get(IDS[1 - i]).expect("paired");
            features::has(device, right)
        }

        /// The rights that each side has given, without those that nobody chooses here.
        fn rights(&self, i: usize) -> Vec<String> {
            let device = self.0[i].registry.trust.get(IDS[1 - i]).expect("paired");
            let mut rights = device.allow.clone().unwrap_or_default();
            rights.sort();
            rights
        }

        fn on(&self, i: usize) -> Value {
            self.json(i)["on"].clone()
        }

        fn json(&self, i: usize) -> Value {
            let registry = &self.0[i].registry;
            registry.setup_json(registry.devices[IDS[1 - i]].setup.as_deref())
        }

        /// One step of the side, as `step` does it.
        fn step(&mut self, i: usize) {
            let (id, side) = (IDS[1 - i], &mut self.0[i]);
            let [off, on] = side.registry.setup_wants(id, &side.system);
            for (rights, is_on) in [(off, false), (on, true)] {
                let rights = pick(&RIGHTS, rights);
                if !rights.is_empty() {
                    side.changes += 1;
                    let trust = &mut side.registry.trust;
                    trust.set_allowed(id, &rights, is_on).expect("save");
                }
            }
            side.registry.setup_is(id, &side.system);
        }

        fn deliver(&mut self, i: usize) -> bool {
            let sent = self.0[i]
                .link
                .as_mut()
                .and_then(|link| link.try_recv().ok());
            let Some(LinkMsg::Send(packet)) = sent else {
                return sent.is_some();
            };
            if packet.packet_type.starts_with(SETUP_PREFIX) {
                self.0[1 - i].registry.on_setup(IDS[i], &packet);
            }
            true
        }

        /// Until both are quiet.
        fn run(&mut self) {
            for _ in 0..100 {
                let is_busy = [0, 1].into_iter().fold(false, |busy, i| {
                    self.step(i);
                    self.deliver(i) || busy
                });
                if !is_busy {
                    return;
                }
            }
            panic!("they never become quiet");
        }

        /// What a person does there. Returns the rights that the system asks about.
        fn does(&mut self, i: usize, what: &str, more: Value) -> Result<Rights, Refusal> {
            let mut args = more;
            (args["id"], args["do"]) = (json!(IDS[1 - i]), json!(what));
            let args = args.as_object().expect("an object");
            self.0[i].registry.does_setup(args)
        }

        fn choose(&mut self, i: usize, words: &[&str], way: &str) {
            let choice = json!({ "things": words, "way": way });
            assert_eq!(self.does(i, "choose", choice).ok(), Some(0));
            self.run();
        }

        /// The person has read the page.
        fn ask(&mut self, i: usize) -> Vec<&'static str> {
            let about = self.does(i, "ask", json!({ "page": "" })).unwrap_or(0);
            self.run();
            pick(&RIGHTS, about)
        }

        fn done(&mut self, i: usize) {
            assert_eq!(self.does(i, DONE, json!({ "page": "" })).ok(), Some(0));
        }

        /// As `set_allowed` does it.
        fn by_hand(&mut self, i: usize, right: &'static str, on: bool) {
            let (id, side) = (IDS[1 - i], &mut self.0[i]);
            side.registry.changed_by_hand(&[id.to_owned()], &[right]);
            side.changes += 1;
            let changed = side.registry.trust.set_allowed(id, &[right], on);
            changed.expect("save");
        }

        fn answers(&mut self, i: usize, answers: [Answer; 2]) {
            self.0[i].system.answers = answers;
            self.run();
        }

        fn sends(&mut self, i: usize, what: &str, body: &Value) {
            let packet = packet(what, body);
            self.0[1 - i].registry.on_setup(IDS[i], &packet);
            self.run();
        }

        fn is_over_for_time(&mut self, i: usize) {
            self.is_since(i, TIME);
        }

        fn is_since(&mut self, i: usize, time: Duration) {
            let long_ago = Instant::now().checked_sub(time).expect("a time");
            self.change(i, |setup| setup.since = long_ago);
        }
    }

    const ALL: [&str; 3] = ["control", "clipboard", "files"];

    fn asks(two: &Two, i: usize) -> [Value; 2] {
        let json = two.json(i);
        [json["here"]["asks"].clone(), json["there"]["asks"].clone()]
    }

    #[test]
    fn one_choice_turns_on_the_same_at_both() {
        let mut two = Two::new([QUIET; 2], [&[]; 2]);
        for i in [0, 1] {
            assert!(two.rights(i).is_empty(), "nothing is on before");
            assert_eq!(two.json(i)["asks_here"], i == 0);
        }
        two.choose(0, &ALL, "both");
        for i in [0, 1] {
            assert_eq!(two.on(i), json!(ALL));
            assert!(!two.setup(i).asks_here || i == 0);
            let files = [FILES_RECEIVE, FILES_SEND];
            assert_eq!(two.rights(i), [&COPIES[..], &files, &BOTH_KVM].concat());
            assert_eq!(two.0[i].changes, 1, "the link ends once");
        }
        // Only one way, seen from each of the two.
        two.choose(0, &["control", "files"], "to");
        assert_eq!(two.rights(0), [FILES_SEND, KVM_SEND]);
        assert_eq!(two.rights(1), [FILES_RECEIVE, KVM_RECEIVE]);
        assert_eq!(
            (two.json(0)["way"].clone(), two.json(1)["way"].clone()),
            (json!("to"), json!("from"))
        );
        two.choose(0, &["files"], "from");
        assert_eq!(
            (two.rights(0), two.rights(1)),
            (vec![FILES_RECEIVE.into()], vec![FILES_SEND.into()])
        );
        two.choose(0, &[], "both");
        assert!(two.rights(0).is_empty() && two.rights(1).is_empty());
        for side in &two.0 {
            let other = side.registry.trust.get(OTHER).expect("paired");
            assert_eq!(
                other.allow.as_deref(),
                Some(&[FILES_SEND.to_owned()][..]),
                "nobody else"
            );
        }
    }

    #[cfg(feature = "screen")]
    #[test]
    fn who_chooses_to_sees_the_other_one_and_never_without_a_question() {
        let mut two = Two::new([QUIET; 2], [&[]; 2]);
        two.choose(0, &["screen"], "to");
        assert_eq!(two.rights(0), [features::SCREEN_SHOW]);
        assert_eq!(two.rights(1), [features::SCREEN_LOOK]);
        let trusted = two.0[1].registry.trust.get(IDS[0]).expect("paired");
        assert!(trusted.always_sees.is_none());
    }

    #[test]
    fn the_clipboard_goes_one_way_with_its_pictures() {
        let gives = [IMAGES_SEND, CLIPBOARD_SEND];
        let takes = [IMAGES_RECEIVE, CLIPBOARD_RECEIVE];
        let mut two = Two::new([QUIET; 2], [&[]; 2]);
        // From one way to the other, and what both had goes off again.
        for (way, here, there) in [
            ("to", gives, takes),
            ("from", takes, gives),
            ("both", [""; 2], [""; 2]),
            ("to", gives, takes),
        ] {
            two.choose(0, &["clipboard"], way);
            for (i, rights) in [here, there].into_iter().enumerate() {
                assert_eq!(two.on(i), json!(["clipboard"]), "{way}");
                match way {
                    "both" => assert_eq!(two.rights(i), COPIES),
                    _ => assert_eq!(two.rights(i), rights, "{way}"),
                }
            }
        }
        // A lock counts only in the way that needs it.
        for (locked, goes) in [("clipboard", false), (CLIPBOARD_SEND, true)] {
            let mut two = Two::new([QUIET; 2], [&[], &[locked]]);
            two.choose(0, &["clipboard"], "to");
            assert_eq!(two.on(0) == json!(["clipboard"]), goes, "{locked}");
            assert_eq!(two.has(1, CLIPBOARD_RECEIVE), goes, "{locked}");
            two.choose(0, &["clipboard"], "both");
            assert!(two.rights(0).is_empty() && two.rights(1).is_empty());
            assert_eq!(two.json(0)["locked"], json!(["clipboard"]));
        }
    }

    #[test]
    fn what_an_administrator_locks_stays_off_at_both() {
        for i in [0, 1] {
            let mut locked: [&[&str]; 2] = [&[]; 2];
            locked[i] = &[KVM_SEND];
            let mut two = Two::new([QUIET; 2], locked);
            // Known before anybody chooses.
            let word = json!("control");
            for side in [0, 1] {
                let locked = two.json(side)["locked"].clone();
                assert_eq!(locked[0], word);
                // Where the other one stands cannot be chosen here.
                assert_eq!(locked[1] == "place", side == 0 && i == 0);
            }
            two.choose(0, &["control", "files"], "both");
            for side in [0, 1] {
                assert_eq!(two.on(side), json!(["files"]));
                assert!(!BOTH_KVM.iter().any(|right| two.has(side, right)));
            }
            // The other direction is not locked.
            two.choose(0, &["control"], if i == 0 { "from" } else { "to" });
            assert_eq!(
                (two.on(0), two.on(1)),
                (json!(["control"]), json!(["control"]))
            );
            assert!(!two.has(i, KVM_SEND));
        }
        // Pictures are locked, and the text goes all the same.
        let mut two = Two::new([QUIET; 2], [&[], &["clipboard-images"]]);
        two.choose(0, &["clipboard"], "both");
        assert_eq!(two.on(0), json!(["clipboard"]));
        assert_eq!(two.rights(1), [CLIPBOARD_RECEIVE, CLIPBOARD_SEND]);
    }

    #[test]
    fn nothing_changes_without_the_right_to_choose() {
        let choice = json!({ "things": ["control", "files"], "way": "both" });
        // Paired, but not by a number.
        let mut two = Two::strangers([QUIET; 2], [&[]; 2]);
        two.sends(0, "choice", &choice);
        assert!(two.0[1].registry.devices[IDS[0]].setup.is_none() && two.rights(1).is_empty());
        // The one that does not ask.
        let mut two = Two::new([QUIET; 2], [&[]; 2]);
        two.sends(1, "choice", &choice);
        two.sends(1, "page", &json!({ "page": "go" }));
        assert_eq!((two.setup(0).chosen, two.setup(0).page), (None, "share"));
        // After ten minutes, even if this computer has not looked at the clock before. Then it takes nothing away, either.
        two.choose(0, &["clipboard"], "both");
        two.is_over_for_time(1);
        two.sends(0, "choice", &choice);
        let is = COPIES;
        assert_eq!(
            (two.rights(0), two.rights(1)),
            (
                is.map(str::to_owned).to_vec(),
                is.map(str::to_owned).to_vec()
            )
        );
        assert_eq!(two.json(0)["ended"], "over", "it hears so");
        two.sends(0, "choice", &choice);
        assert_eq!(two.rights(1), is);
        // An unpaired one has no setup any more.
        let mut two = Two::new([QUIET; 2], [&[]; 2]);
        let gone = vec![crate::pairing::PairEffect::RemoveTrust];
        drop(two.0[1].registry.apply_effects(IDS[0], gone));
        assert!(two.0[1].registry.devices[IDS[0]].setup.is_none());
    }

    #[test]
    fn a_packet_that_makes_no_sense_changes_nothing() {
        let mut two = Two::new([QUIET; 2], [&[]; 2]);
        let before = two.setup(1).clone();
        let is = |name: &str, value: Value| {
            let mut is = before.there.expect("told").json();
            is[name] = value;
            is
        };
        for (what, body) in [
            (
                "choice",
                json!({ "things": ["control", "all"], "way": "both" }),
            ),
            (
                "choice",
                json!({ "things": ["notifications"], "way": "both" }),
            ),
            ("choice", json!({ "things": ["files"; 5], "way": "both" })),
            ("choice", json!({ "things": "files", "way": "both" })),
            ("choice", json!({ "things": ["files"], "way": "mine" })),
            ("choice", json!({ "things": ["files"] })),
            ("choice", json!({ "way": "both" })),
            ("page", json!({ "page": "elsewhere" })),
            ("page", json!({})),
            ("take", json!({})),
            ("take", json!({ "turn": 0 })),
            ("take", json!({ "turn": 2 })),
            ("take", json!({ "turn": -1 })),
            ("take", json!({ "turn": u64::MAX })),
            ("end", json!({ "why": "because" })),
            ("is", is("asks", json!("password"))),
            ("is", is("desktop", json!("<b>"))),
            ("is", is("on", json!(["everything"]))),
            ("is", json!({})),
            ("more", json!({})),
        ] {
            two.sends(0, what, &body);
            assert_eq!(*two.setup(1), before, "{what} {body:?}");
        }
        assert!(two.rights(1).is_empty());
    }

    #[test]
    fn so_many_packets_count_in_a_minute() {
        let mut two = Two::new([QUIET; 2], [&[]; 2]);
        for i in 0..100 {
            let things: &[&str] = if i % 2 == 0 { &["files"] } else { &[] };
            two.sends(0, "choice", &json!({ "things": things, "way": "both" }));
        }
        // Each time on and off.
        assert!(two.0[1].changes <= 60, "{}", two.0[1].changes);
    }

    #[test]
    fn the_last_choice_counts_after_any_number_of_them() {
        let mut two = Two::new([QUIET; 2], [&[]; 2]);
        let mut things: [&[&str]; 2] = [&["control", "files"], &["control"]];
        for _ in 0..61 {
            two.choose(0, things[0], "both");
            things.reverse();
        }
        for i in [0, 1] {
            assert_eq!(two.on(i), json!(["control"]), "no more goes on for now");
            assert_eq!(two.json(i)["waits"], true);
        }
        let (id, side) = (IDS[0], &mut two.0[1]);
        let looks = side.registry.setup_is(id, &QUIET).expect("open");
        assert!(looks <= Instant::now() + LOOK);
        // But it is taken away at once.
        two.choose(0, &["files"], "both");
        assert!(two.rights(0).is_empty() && two.rights(1).is_empty());
        // The minute is over.
        for i in [0, 1] {
            let device = two.0[i].registry.devices.get_mut(IDS[1 - i]);
            device.expect("listed").setups = None;
        }
        two.run();
        for i in [0, 1] {
            assert_eq!(two.on(i), json!(["files"]));
            assert_eq!(two.json(i)["waits"], false);
        }
    }

    #[cfg(all(feature = "icon", not(target_os = "macos")))]
    #[test]
    fn the_other_way_is_told_too() {
        let mut two = Two::new([QUIET; 2], [&[]; 2]);
        for (way, says) in [
            ("from", "Only from here to there: mouse and keyboard."),
            ("both", "Both share: mouse and keyboard."),
            ("to", "Only from there to here: mouse and keyboard."),
        ] {
            two.choose(0, &["control"], way);
            let registry = &mut two.0[1].registry;
            let told = registry.setup_added().map(|added| added.1);
            assert_eq!(told.as_deref(), Some(says));
            assert!(
                !registry.has_setup_news() && registry.setup_added().is_none(),
                "once"
            );
        }
    }

    #[test]
    fn a_hand_leaves_nothing_on_that_still_waits() {
        // The desktop of the first one has not been asked yet, so it does not control.
        let mut two = Two::new([GNOME, QUIET], [&[]; 2]);
        two.choose(0, &["control", "clipboard", "files"], "both");
        assert!(two.has(1, KVM_SEND) && !two.has(0, KVM_RECEIVE));
        two.by_hand(1, FILES_SEND, false);
        two.run();
        assert_eq!(two.on(1), json!(["clipboard"]), "a hand did the rest");
        let copies = COPIES;
        assert_eq!(two.rights(1), [&copies[..], &[FILES_RECEIVE]].concat());
        assert_eq!(
            two.rights(0),
            [&copies[..], &[FILES_RECEIVE, FILES_SEND]].concat()
        );
    }

    #[test]
    fn what_the_system_has_not_allowed_is_not_on_and_does_not_stay() {
        for (system, answers) in [
            (GNOME, [Answer::Refused, Answer::Waits]),
            (GNOME, [Answer::Waits; 2]),
            (MAC, [Answer::Waits; 2]),
        ] {
            let mut two = Two::new([QUIET, system], [&[]; 2]);
            two.choose(0, &["control", "files"], "to");
            assert!(!two.ask(1).is_empty(), "the page was read");
            two.answers(1, answers);
            assert!(two.has(1, KVM_RECEIVE), "else the system would not ask");
            for i in [0, 1] {
                assert_eq!(two.on(i), json!(["files"]));
            }
            two.0[0].registry.end_setup(IDS[1], DONE);
            two.run();
            assert_eq!(two.rights(0), [FILES_SEND]);
            assert_eq!(two.rights(1), [FILES_RECEIVE]);
        }
    }

    #[cfg(all(feature = "icon", not(target_os = "macos")))]
    #[test]
    fn of_two_computers_both_are_told() {
        let mut two = Two::new([QUIET; 2], [&[]; 2]);
        let registry = &mut two.0[1].registry;
        let meta = LinkMeta::example(OTHER, registry.capabilities_for(&[]));
        registry
            .add_link(meta, unbounded_channel().0)
            .expect("accepted");
        let (at, typed_here) = (Instant::now(), false);
        registry.begin_setup(OTHER, Numbered { at, typed_here });
        for device in [OTHER, IDS[0]] {
            registry.setup(device).expect("open").has_more = true;
        }
        for _ in 0..2 {
            assert!(registry.has_setup_news() && registry.setup_added().is_some());
        }
        assert!(!registry.has_setup_news() && registry.setup_added().is_none());
    }

    #[test]
    fn a_desktop_that_controls_is_let_in_before_it_asks() {
        for way in ["both", "from"] {
            let mut two = Two::new([QUIET, GNOME], [&[]; 2]);
            two.choose(0, &["control"], way);
            if way == "both" {
                two.ask(1);
                assert!(!two.has(0, KVM_RECEIVE), "not before its turn");
                two.answers(1, [Answer::Open, Answer::Waits]);
            }
            assert_eq!(two.ask(1), [KVM_SEND]);
            assert!(two.has(0, KVM_RECEIVE) && two.has(1, KVM_SEND), "{way}");
            assert_eq!(two.on(0), json!(Vec::<&str>::new()));
            two.answers(1, [Answer::Open, Answer::Refused]);
            two.0[0].registry.end_setup(IDS[1], DONE);
            two.run();
            assert!(two.rights(0).is_empty() && two.rights(1).is_empty());
        }
    }

    #[test]
    fn who_takes_it_chooses() {
        let mut two = Two::new([QUIET; 2], [&[]; 2]);
        let take = |two: &mut Two, i: usize| {
            let taken = two.does(i, "take", json!({ "page": "" }));
            assert_eq!(taken.ok(), Some(0));
        };
        for i in [1, 0, 1] {
            take(&mut two, i);
            two.run();
            assert!(two.setup(i).asks_here && !two.setup(1 - i).asks_here);
            two.choose(i, &["files"], "to");
            assert!(two.has(i, FILES_SEND) && !two.has(i, FILES_RECEIVE));
        }
        // An old one comes once more.
        two.sends(0, "take", &json!({ "turn": 2 }));
        assert!(two.setup(1).asks_here);
        // It is lost with the link, and told at the next one.
        two.cut();
        take(&mut two, 0);
        assert!(two.setup(0).asks_here && two.setup(1).asks_here);
        two.link();
        two.run();
        assert!(two.setup(0).asks_here && !two.setup(1).asks_here);
        // Both at the same turn: the greater ID has it.
        two.change(1, |setup| setup.asks_here = true);
        let turn = json!({ "turn": two.setup(0).turn });
        two.sends(0, "take", &turn);
        two.sends(1, "take", &turn);
        assert!(!two.setup(0).asks_here && two.setup(1).asks_here);
    }

    /// Its place counts here, also after an earlier choice here, only for so long.
    #[test]
    fn the_other_one_chooses_the_side_only_while_it_chooses_for_both() {
        let asks = |two: &Two, i: usize| two.0[i].registry.they_ask(IDS[1 - i]);
        let new = || Two::new([QUIET; 2], [&[]; 2]);
        let mut two = new();
        assert!(!asks(&two, 0) && asks(&two, 1));
        assert!(!two.0[1].registry.they_ask("another one"));
        two.is_over_for_time(1);
        assert!(!asks(&two, 1), "the time is over");
        let mut two = new();
        // "Done" here, while the last choice is still being saved.
        two.change(1, |setup| setup.is_seen = true);
        assert!(!asks(&two, 1), "a person here has seen the end");
    }

    #[test]
    fn a_choice_that_was_lost_with_the_link_comes_again() {
        let mut two = Two::new([QUIET; 2], [&[]; 2]);
        two.cut();
        two.choose(0, &ALL, "both");
        assert!(
            two.rights(0).is_empty() && two.rights(1).is_empty(),
            "never only one side"
        );
        two.link();
        two.run();
        for i in [0, 1] {
            assert_eq!(two.on(i), json!(ALL));
        }
        two.choose(0, &["files"], "both");
        for i in [0, 1] {
            assert_eq!(two.on(i), json!(["files"]));
        }
        let changes = two.0.each_ref().map(|side| side.changes);
        two.cut();
        two.link();
        two.run();
        assert_eq!(
            two.0.each_ref().map(|side| side.changes),
            changes,
            "the same choice twice"
        );
    }

    #[test]
    fn a_desktop_is_asked_only_after_its_page() {
        let mut two = Two::new([QUIET, GNOME], [&[]; 2]);
        two.choose(0, &["control", "files"], "both");
        assert_eq!((two.on(0), two.on(1)), (json!(["files"]), json!(["files"])));
        // The desktop asks as soon as a right is on.
        assert!(
            !BOTH_KVM
                .iter()
                .any(|right| two.has(1, right) || two.has(0, right))
        );
        assert_eq!(asks(&two, 1), [json!(CONTROLLED), Value::Null]);
        assert_eq!(asks(&two, 0), [Value::Null, json!(CONTROLLED)]);
        assert_eq!(two.json(0)["there"]["desktop"], "gnome");
        // No packet can do that.
        for what in ["ask", "is", "page"] {
            two.sends(0, what, &json!({ "page": "go", "asks": "" }));
            assert!(!two.has(1, KVM_RECEIVE));
        }
        assert_eq!(two.ask(1), [KVM_RECEIVE]);
        assert!(two.has(1, KVM_RECEIVE) && !two.has(1, KVM_SEND));
        assert_eq!(
            asks(&two, 1)[0],
            json!(CONTROLLED),
            "it has not answered yet"
        );
        two.answers(1, [Answer::Refused, Answer::Waits]);
        assert_eq!(two.json(0)["there"]["refused"], true);
        assert_eq!(two.ask(1), [KVM_RECEIVE], "once more");
        two.answers(1, [Answer::Open, Answer::Waits]);
        assert_eq!(asks(&two, 1)[0], json!(CONTROLS));
        assert!(!two.has(1, KVM_SEND) && two.on(0) == json!(["files"]));
        assert_eq!(two.ask(1), [KVM_SEND]);
        two.answers(1, [Answer::Open; 2]);
        for i in [0, 1] {
            assert_eq!(two.on(i), json!(["control", "files"]));
            assert_eq!(asks(&two, i), [Value::Null, Value::Null]);
        }
        // Its desktop closes it for a while: that is no new question.
        two.answers(1, [Answer::Waits; 2]);
        assert_eq!(asks(&two, 1)[0], Value::Null);
        assert!(two.ask(1).is_empty());
    }

    #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
    #[test]
    fn a_no_of_the_desktop_is_a_no() {
        for (why, answer) in [
            ("portal_refused", Answer::Refused),
            ("not_possible", Answer::Cannot),
            ("portal_asks", Answer::Waits),
            ("nobody_here", Answer::Waits),
        ] {
            let status = |open: [&str; 2]| json!({ "backend": open[0], "why": why, "capture": open[1], "captureWhy": why });
            let nothing = [false; 2];
            assert_eq!(answers(&status(["none"; 2]), nothing), [answer; 2]);
            let one = [Answer::Open, answer];
            assert_eq!(answers(&status(["libei", "none"]), nothing), one);
            assert_eq!(answers(&status(["none"; 2]), [true, false]), one);
        }
    }

    #[test]
    fn two_desktops_that_ask_do_so_one_after_the_other() {
        let mut two = Two::new([GNOME; 2], [&[]; 2]);
        two.choose(0, &["control"], "both");
        let mut order = Vec::new();
        while let Some(i) = [0, 1].into_iter().find(|i| !asks(&two, *i)[0].is_null()) {
            let about = two.ask(i);
            order.push((i, about[0]));
            let mut answers = two.0[i].system.answers;
            answers[usize::from(about[0] == KVM_SEND)] = Answer::Open;
            two.answers(i, answers);
            assert!(order.len() <= 4, "{order:?}");
        }
        let is = [
            (0, KVM_RECEIVE),
            (1, KVM_RECEIVE),
            (1, KVM_SEND),
            (0, KVM_SEND),
        ];
        assert_eq!(order, is);
        assert_eq!(
            (two.on(0), two.on(1)),
            (json!(["control"]), json!(["control"]))
        );
    }

    /// How often this side looks at its system from now until nothing is left of the setup, if nobody does anything.
    fn looks(two: &mut Two, i: usize) -> usize {
        let mut looks = 0;
        loop {
            two.run();
            let since = two.setup(i).since;
            let end = since + if two.setup(i).is_open() { TIME } else { KEPT };
            let side = &mut two.0[i];
            let news = Rc::clone(&side.registry.setup_news);
            let is_woken = || {
                let mut context = std::task::Context::from_waker(std::task::Waker::noop());
                std::pin::pin!(news.notified())
                    .poll(&mut context)
                    .is_ready()
            };
            is_woken();
            let Some(next) = side.registry.setup_is(IDS[1 - i], &side.system) else {
                return looks;
            };
            assert!(!is_woken(), "a look is no reason for the next one");
            let wait = next.saturating_duration_since(Instant::now());
            looks += usize::from(next < end);
            // The clock goes on.
            for i in [0, 1] {
                two.change(i, |s| {
                    s.since = s.since.checked_sub(wait).expect("a time");
                });
            }
        }
    }

    #[test]
    fn a_mac_looks_by_itself_only_while_its_page_is_open() {
        let new = |mac: usize, system: System, page: &str| {
            let mut systems = [QUIET; 2];
            systems[mac] = System {
                has_app: true,
                ..system
            };
            let mut two = Two::new(systems, [&[]; 2]);
            two.choose(0, &["control"], "both");
            let told = two.does(0, "page", json!({ "page": page }));
            assert_eq!(told.ok(), Some(0));
            two.run();
            two
        };
        for mac in [0, 1] {
            // Each second, but not after the ten minutes.
            let mut two = new(mac, MAC, "system");
            let times = looks(&mut two, mac);
            assert!((595..=601).contains(&times), "{times}");
            assert_eq!(two.json(mac)["ended"], OVER);
            // To look is not to press: nothing went on, and the button still asks.
            let mut two = new(mac, MAC, "system");
            for _ in 0..3 {
                two.run();
            }
            assert_eq!(two.setup(mac).read, [false; 2]);
            assert!(two.rights(mac).is_empty());
            assert_eq!(two.ask(mac).len(), 2);

            // The yes comes without the button. Both go on, and nobody looks any more.
            let mut two = new(mac, MAC, "system");
            two.answers(mac, [Answer::Open; 2]);
            for i in [0, 1] {
                assert_eq!(two.on(i), json!(["control"]));
                assert_eq!(asks(&two, i), [Value::Null, Value::Null]);
            }
            assert_eq!(looks(&mut two, mac), 0);

            for page in ["share", "place", "go", "over", "back"] {
                assert_eq!(looks(&mut new(mac, MAC, page), mac), 0, "{page}");
            }
            let mut two = new(mac, MAC, "system");
            two.0[mac].system.has_app = false;
            assert_eq!(looks(&mut two, mac), 0, "the app is closed");
            assert_eq!(looks(&mut new(mac, GNOME, "system"), mac), 0, "no Mac");
        }
    }

    #[test]
    fn a_mac_asks_once_and_after_its_page() {
        for (mac, way) in [
            (0, "both"),
            (0, "to"),
            (0, "from"),
            (1, "both"),
            (1, "to"),
            (1, "from"),
        ] {
            let mut systems = [QUIET; 2];
            systems[mac] = MAC;
            let mut two = Two::new(systems, [&[]; 2]);
            two.choose(0, &["control"], way);
            assert_eq!(asks(&two, mac), [json!(ACCESSIBILITY), Value::Null]);
            assert!(two.rights(mac).is_empty());
            let looks = two.0[mac]
                .registry
                .setup_is(IDS[1 - mac], &MAC)
                .expect("open");
            assert!(
                looks > Instant::now() + LOOK,
                "nobody looks before it is asked"
            );
            assert_eq!(two.ask(mac).len(), if way == "both" { 2 } else { 1 });
            let looks = two.0[mac]
                .registry
                .setup_is(IDS[1 - mac], &MAC)
                .expect("open");
            assert!(looks <= Instant::now() + LOOK);
            two.answers(mac, [Answer::Open; 2]);
            assert_eq!(asks(&two, mac)[0], Value::Null);
            assert_eq!(
                (two.on(0), two.on(1)),
                (json!(["control"]), json!(["control"]))
            );
        }
    }

    #[test]
    fn done_ends_it_for_both() {
        for i in [0, 1] {
            let mut two = Two::new([QUIET; 2], [&[]; 2]);
            two.choose(0, &["files"], "both");
            two.done(i);
            two.run();
            assert_eq!(two.json(i), Value::Null);
            let json = two.json(1 - i);
            assert_eq!(
                (&json["ended"], &json["on"]),
                (&json!(DONE), &json!(["files"]))
            );
            assert_eq!(json["seconds"], 0);
            // It allows nothing any more.
            for what in ["choice", "take"] {
                let body = json!({ "things": ["control"], "way": "both", "turn": 1 });
                two.sends(i, what, &body);
                two.sends(1 - i, what, &body);
            }
            for side in [0, 1] {
                assert_eq!(two.rights(side), [FILES_RECEIVE, FILES_SEND]);
            }
            two.is_since(i, KEPT);
            two.run();
            assert!(two.0[i].registry.devices[IDS[1 - i]].setup.is_none());
        }
    }

    #[test]
    fn an_end_without_a_link_is_told_at_the_next_one() {
        let mut two = Two::new([QUIET; 2], [&[]; 2]);
        two.choose(0, &["files"], "both");
        two.cut();
        two.done(1);
        two.run();
        assert!(two.setup(0).is_open());
        // The next one breaks, too, before anything arrives.
        two.link();
        two.step(1);
        two.cut();
        two.link();
        two.run();
        assert_eq!(two.json(0)["ended"], DONE);
        assert_eq!(
            (two.rights(0), two.rights(1)),
            (two.rights(1), two.rights(0))
        );
    }

    #[test]
    fn a_hand_ends_it_and_nothing_takes_back_what_it_did() {
        for (i, on) in [(0, true), (0, false), (1, true), (1, false)] {
            let mut two = Two::new([QUIET, GNOME], [&[]; 2]);
            two.choose(0, &["control", "files"], "both");
            let right = if on { KVM_SEND } else { FILES_SEND };
            let registry = &mut two.0[i].registry;
            registry.changed_by_hand(&[OTHER.to_owned()], &[right]);
            assert!(two.setup(i).is_open());
            two.by_hand(i, right, on);
            two.run();
            assert_eq!(two.has(i, right), on, "{i} {on}");
            for side in [0, 1] {
                assert_eq!(two.json(side)["ended"], CHANGED);
            }
            two.sends(
                0,
                "choice",
                &json!({ "things": ["clipboard"], "way": "both" }),
            );
            assert!(!two.has(1, CLIPBOARD_RECEIVE));
        }
    }

    #[test]
    fn a_hand_right_after_the_end_counts() {
        let mut two = Two::new([QUIET; 2], [&[]; 2]);
        two.choose(0, &["files"], "both");
        two.0[0].registry.end_setup(IDS[1], DONE);
        while two.setup(1).is_open() {
            two.step(0);
            assert!(two.deliver(0), "the end comes");
        }
        // Before this side did anything about it.
        two.by_hand(1, KVM_SEND, true);
        two.run();
        assert!(two.has(1, KVM_SEND) && two.has(1, FILES_SEND));
    }

    #[test]
    fn less_and_done_at_once_takes_it_away() {
        let mut two = Two::new([QUIET; 2], [&[]; 2]);
        two.choose(0, &["clipboard", "files"], "both");
        let less = json!({ "things": ["clipboard"], "way": "both" });
        assert!(two.does(0, "choose", less).is_ok());
        two.done(0);
        two.run();
        for i in [0, 1] {
            assert_eq!(two.rights(i), COPIES);
        }
    }

    #[test]
    fn an_end_in_the_middle_leaves_nothing_on_at_one_side_only() {
        // Both have the files, and control waits at a question: at each of the four.
        for questions in 0..4 {
            for ends in [0, 1] {
                for why in [DONE, OVER] {
                    let mut two = Two::new([GNOME; 2], [&[]; 2]);
                    two.choose(0, &["control", "files"], "both");
                    for _ in 0..questions {
                        let i = [0, 1].into_iter().find(|i| !asks(&two, *i)[0].is_null());
                        let i = i.expect("a question");
                        let about = two.ask(i);
                        let mut answers = two.0[i].system.answers;
                        answers[usize::from(about[0] == KVM_SEND)] = Answer::Open;
                        two.answers(i, answers);
                    }
                    if why == DONE {
                        two.0[ends].registry.end_setup(IDS[1 - ends], DONE);
                    } else {
                        two.is_over_for_time(ends);
                    }
                    two.run();
                    for i in [0, 1] {
                        assert_eq!(two.json(i)["ended"], why);
                        let is = [FILES_RECEIVE, FILES_SEND];
                        assert_eq!(two.rights(i), is, "{questions} {ends} {why} {i}");
                    }
                }
            }
        }
    }

    #[test]
    fn what_nobody_chooses_stays_as_it_is() {
        let mut two = Two::new([QUIET; 2], [&[]; 2]);
        let trust = &mut two.0[1].registry.trust;
        trust
            .set_allowed(
                IDS[0],
                &[NOTIFICATIONS_RECEIVE, features::SWAP_CONTROL],
                true,
            )
            .expect("save");
        two.choose(0, &ALL, "both");
        two.choose(0, &[], "both");
        two.0[0].registry.end_setup(IDS[1], DONE);
        two.run();
        assert_eq!(
            two.rights(1),
            [NOTIFICATIONS_RECEIVE, features::SWAP_CONTROL]
        );
    }

    #[test]
    fn done_right_after_the_choice_waits_for_it() {
        let mut two = Two::new([QUIET; 2], [&[]; 2]);
        assert_eq!(two.json(0)["waits"], false, "nothing is chosen");
        let files = json!({ "things": ["files"], "way": "both" });
        assert!(two.does(0, "choose", files.clone()).is_ok());
        assert_eq!(two.json(0)["waits"], true);
        two.done(0);
        assert!(two.setup(0).is_open());
        let refused = two.does(0, "choose", files).map_err(|e| e.2);
        assert_eq!(refused, Err(Some(OVER)), "for the person here it is over");
        two.run();
        assert_eq!(two.json(1)["ended"], DONE);
        for i in [0, 1] {
            assert_eq!(two.rights(i), [FILES_RECEIVE, FILES_SEND]);
        }
        // A question of the system is no reason to wait.
        let mut two = Two::new([QUIET, GNOME], [&[]; 2]);
        two.choose(0, &["control", "files"], "both");
        assert_eq!(two.json(0)["waits"], false);
    }

    #[test]
    fn nothing_new_goes_on_after_done() {
        for (what, more) in [
            (
                "choice",
                json!({ "things": ["control", "files"], "way": "both" }),
            ),
            ("take", json!({ "turn": 1 })),
        ] {
            let mut two = Two::new([QUIET; 2], [&[]; 2]);
            // The one that takes it did not choose before.
            let i = usize::from(what == "choice");
            two.choose(0, &["files"], "both");
            assert!(
                two.does(
                    0,
                    "choose",
                    json!({ "things": ["clipboard"], "way": "both" })
                )
                .is_ok()
            );
            assert!(two.deliver(0));
            two.done(i);
            assert!(two.setup(i).is_open(), "the last choice is not done yet");
            // The same once more is nothing new.
            two.cut();
            two.link();
            while two.deliver(1 - i) {}
            assert!(two.setup(i).is_open());
            assert_eq!(two.json(i), Value::Null);
            two.0[i].registry.on_setup(IDS[1 - i], &packet(what, &more));
            assert_eq!(two.json(i)["ended"], DONE, "{what}");
            two.run();
            assert_eq!(two.on(i), json!(Vec::<&str>::new()), "and that is told");
            assert!(two.setup(i).has_more);
            assert!(!two.has(i, KVM_RECEIVE) && !two.has(i, KVM_SEND));
        }
    }

    /// The other computer says whatever it likes.
    fn one_that_cheats(seed: u64) {
        let mut any = random(seed);
        let system = [QUIET, GNOME, MAC][any(3)];
        let locked: &[&str] = [&[][..], &[KVM_SEND]][any(2)];
        let mut two = Two::new([QUIET, system], [&[], locked]);
        let has = |two: &Two| those(|right| two.has(1, right));
        let lists: [&[&str]; 5] = [&["control"], &["files"], &ALL, &["clipboard"], &[]];
        // What was chosen when "Done" was pressed here, without what went off since then.
        let mut at_done: Option<Rights> = None;
        for _ in 0..40 {
            let (before, was_running) = (has(&two), two.setup(1).is_running());
            let (things, way) = (lists[any(5)], ["both", "to", "from"][any(3)]);
            let mut by_hand = 0;
            let mut hears = |what: &str, body: Value| {
                two.0[1].registry.on_setup(IDS[0], &packet(what, &body));
            };
            match any(16) {
                0..4 => hears("choice", json!({ "things": things, "way": way })),
                4 => hears("take", json!({ "turn": any(5) })),
                5..10 => {
                    let no = lists[[0, 1, 4, 4][any(4)]];
                    hears(
                        "is",
                        json!({ "way": way, "on": things, "locked": no, "cannot": lists[4],
                        "asks": QUESTIONS[any(4)], "refused": false, "desktop": "other" }),
                    );
                }
                10 if any(4) == 0 => hears("end", json!({ "why": OVER })),
                11 if two.does(1, DONE, json!({ "page": "" })).is_ok() => {
                    let chosen = two.setup(1).chosen;
                    let rights = chosen.map(|(set, way)| rights_for(set) & way.rights());
                    at_done.get_or_insert(rights.unwrap_or(0));
                }
                12 if any(3) == 0 => {
                    let at = any(RIGHTS.len());
                    two.by_hand(1, RIGHTS[at], any(2) == 0);
                    by_hand = 1 << at;
                }
                13 => drop(two.does(1, "ask", json!({ "page": "" }))),
                14 => {
                    two.0[1].system.answers =
                        [[Answer::Open, Answer::Refused, Answer::Waits][any(3)]; 2]
                }
                15 if any(3) == 0 => two.is_since(1, [TIME, KEPT][any(2)]),
                _ => drop(two.does(1, "take", json!({ "page": "" }))),
            }
            for _ in 0..3 {
                two.step(1);
            }
            let device = &two.0[1].registry.devices[IDS[0]];
            let Some(setup) = device.setup.as_deref() else {
                return;
            };
            let (now, hand) = (has(&two), setup.hand);
            let new = now & !before & !by_hand;
            assert!(was_running || new == 0, "seed {seed}: it is over");
            assert_eq!(
                (now ^ before) & hand & !by_hand,
                0,
                "seed {seed}: a hand did that"
            );
            assert!(
                locked.is_empty() || pick(&RIGHTS, new).iter().all(|right| *right != KVM_SEND),
                "seed {seed}: locked"
            );
            let chosen = setup
                .chosen
                .map_or(0, |(set, way)| rights_for(set) & way.rights());
            assert_eq!(new & !chosen, 0, "seed {seed}: nobody chose it");
            let told = rights_for(setup.shown() | things_of(hand)) | hand;
            assert!(
                setup.is_open() || now & !told == 0,
                "seed {seed}: it is on, and nobody tells it"
            );
            if let Some(may) = &mut at_done {
                assert_eq!(new & !*may, 0, "seed {seed}: after \"Done\"");
                *may &= !before | now;
            }
        }
    }

    #[test]
    fn who_cheats_gets_no_more_than_a_person_allows() {
        (1..=5 * walks()).for_each(one_that_cheats);
    }

    #[test]
    fn who_loses_it_forgets_what_was_chosen_there() {
        let mut two = Two::new([QUIET; 2], [&[]; 2]);
        two.choose(0, &["files"], "both");
        // Both at once.
        let more = json!({ "things": ["control", "files"], "way": "both" });
        assert!(two.does(0, "choose", more).is_ok());
        assert!(two.does(1, "take", json!({ "page": "" })).is_ok());
        assert!(two.deliver(1), "it is taken");
        two.step(0);
        assert_eq!(two.setup(0).chosen, None);
        assert_eq!(two.json(0)["waits"], true, "until the choice comes");
        assert_eq!(two.rights(0), [FILES_RECEIVE, FILES_SEND], "as it was");
        two.run();
        for i in [0, 1] {
            assert_eq!(two.on(i), json!(["files"]));
            assert_eq!(two.rights(i), [FILES_RECEIVE, FILES_SEND]);
        }
    }

    #[test]
    fn who_takes_it_back_before_the_choice_came_begins_with_nothing() {
        let mut two = Two::new([QUIET; 2], [&[]; 2]);
        two.choose(0, &["files"], "both");
        let take = || json!({ "page": "" });
        assert!(two.does(1, "take", take()).is_ok());
        assert!(two.deliver(1), "it is taken");
        assert!(two.does(0, "take", take()).is_ok());
        two.run();
        for i in [0, 1] {
            assert_eq!(two.json(i)["waits"], false);
            assert!(two.rights(i).is_empty());
        }
    }

    #[test]
    fn news_that_were_lost_before_the_end_still_count() {
        for time in [true, false] {
            let mut two = Two::new([QUIET; 2], [&[]; 2]);
            two.choose(0, &["control", "files"], "both");
            two.cut();
            let less = json!({ "things": ["files"], "way": "both" });
            assert!(two.does(0, "choose", less).is_ok());
            two.step(0);
            for i in [0, 1] {
                if time {
                    two.is_over_for_time(i);
                } else {
                    two.0[i].registry.end_setup(IDS[1 - i], DONE);
                }
                two.step(i);
            }
            two.link();
            two.run();
            assert_eq!(two.rights(0), two.rights(1));
            assert_eq!(two.on(0), two.on(1));
            assert!(!two.has(1, KVM_SEND) && !two.has(1, KVM_RECEIVE));
        }
    }

    #[test]
    fn what_a_hand_turns_on_after_the_end_is_no_news() {
        let mut two = Two::new([QUIET, GNOME], [&[]; 2]);
        two.choose(0, &["control"], "from");
        two.cut();
        // Both believe that they choose, and each would wait for the other one.
        assert!(two.does(1, "take", json!({ "page": "" })).is_ok());
        two.by_hand(0, KVM_RECEIVE, true);
        two.link();
        two.run();
        assert_eq!(two.on(1), json!(Vec::<&str>::new()));
        assert!(two.has(0, KVM_RECEIVE) && two.rights(1).is_empty());
    }

    #[test]
    fn a_choice_alone_never_lets_the_desktop_ask_again() {
        for between in [(&["files"][..], "to"), (&["control"], "from")] {
            let mut two = Two::new([QUIET, GNOME], [&[]; 2]);
            two.choose(0, &["control"], "to");
            assert_eq!(two.ask(1), [KVM_RECEIVE]);
            two.answers(1, [Answer::Refused, Answer::Waits]);
            two.choose(0, between.0, between.1);
            two.choose(0, &["control"], "to");
            assert_eq!(asks(&two, 1)[0], json!(CONTROLLED));
            assert!(!two.has(1, KVM_RECEIVE), "its page comes first");
            assert_eq!(two.ask(1), [KVM_RECEIVE]);
            assert!(two.has(1, KVM_RECEIVE));
        }
    }

    #[test]
    fn a_desktop_that_has_nothing_to_ask_with_cannot() {
        let mut two = Two::new([QUIET, GNOME], [&[]; 2]);
        two.choose(0, &["control", "files"], "to");
        two.ask(1);
        two.answers(1, [Answer::Cannot, Answer::Waits]);
        // Off again, it only knows that nobody has tried.
        two.answers(1, [Answer::Waits; 2]);
        for i in [0, 1] {
            let json = two.json(i);
            assert_eq!(
                (&json["on"], &json["waits"]),
                (&json!(["files"]), &json!(false))
            );
            assert!(
                json["cannot"]
                    .as_array()
                    .expect("a list")
                    .contains(&json!("control"))
            );
            assert_eq!(asks(&two, i), [Value::Null, Value::Null]);
        }
        assert_eq!(two.rights(1), [FILES_RECEIVE]);
        // The other way does not need that.
        two.choose(0, &["control"], "from");
        assert_eq!(asks(&two, 1)[0], json!(CONTROLS));
        // Chosen again, it is tried again, whatever the desktop said the last time.
        two.answers(1, [Answer::Cannot, Answer::Waits]);
        two.choose(0, &["files"], "to");
        two.choose(0, &["control", "files"], "to");
        assert_eq!(asks(&two, 1)[0], json!(CONTROLLED));
        assert_eq!(two.ask(1), [KVM_RECEIVE]);
    }

    #[test]
    fn who_knows_nothing_of_it_says_that_it_is_over() {
        let mut two = Two::new([QUIET; 2], [&[]; 2]);
        two.choose(0, &["files"], "both");
        // Started again.
        two.cut();
        let device = two.0[0].registry.devices.get_mut(IDS[1]);
        device.expect("listed").setup = None;
        two.link();
        // But while the pairing is still being saved it is only early.
        let registry = &mut two.0[0].registry;
        registry.new_pairings.insert(IDS[1].to_owned(), 1);
        while two.deliver(1) {}
        two.run();
        assert!(two.setup(1).is_open());
        two.cut();
        two.0[0].registry.new_pairings.remove(IDS[1]);
        two.link();
        two.run();
        assert_eq!(two.json(1)["ended"], OVER);
        assert_eq!(two.rights(1), [FILES_RECEIVE, FILES_SEND]);
    }

    #[test]
    fn what_was_said_about_another_way_does_not_count() {
        let mut two = Two::new([QUIET; 2], [&[]; 2]);
        two.choose(0, &["files"], "both");
        let from = json!({ "things": ["files"], "way": "from" });
        assert!(two.does(0, "choose", from).is_ok());
        assert_eq!(two.on(0), json!(Vec::<&str>::new()), "nobody has answered");
        // This side is first, and the other one has not heard of it.
        two.step(0);
        assert_eq!(two.on(0), json!(Vec::<&str>::new()));
        assert_eq!(two.setup(0).there(), None);
        // The other one has heard of it, and has not done it yet.
        while two.deliver(0) {}
        assert_eq!(two.on(1), json!(Vec::<&str>::new()));
        two.run();
        assert_eq!(two.on(0), json!(["files"]));
    }

    #[test]
    fn a_new_link_tells_all_of_it_again() {
        let mut two = Two::new([QUIET; 2], [&[]; 2]);
        two.choose(0, &["files"], "both");
        two.cut();
        assert!(two.does(0, "page", json!({ "page": "go" })).is_ok());
        two.link();
        two.run();
        assert_eq!(two.setup(1).page, "go");
        // The first answer came before the other one had saved the pairing.
        two.change(1, |setup| setup.there = None);
        two.change(0, |setup| setup.there = None);
        let here = two.setup(0).here.expect("told").json();
        two.sends(0, "is", &here);
        assert!(two.setup(0).there.is_some(), "it is said once more");
    }

    impl Two {
        /// As in life: a right that changes ends the link, and what is on its way is lost.
        fn walks(&mut self, i: usize) {
            let before = self.0[i].changes;
            self.step(i);
            if self.0[i].changes != before {
                self.cut();
            }
        }

        fn settles(&mut self) -> bool {
            for _ in 0..200 {
                if self.0[0].link.is_none() {
                    self.link();
                }
                let is_busy = [0, 1].into_iter().fold(false, |busy, i| {
                    self.walks(i);
                    self.0[0].link.is_none() || self.deliver(i) || busy
                });
                if !is_busy {
                    return true;
                }
            }
            false
        }

        /// What is wrong now that both are quiet.
        fn wrong(&self) -> Option<&'static str> {
            let [a, b] = [self.setup(0), self.setup(1)];
            if a.is_open() != b.is_open() {
                return Some("only one has ended");
            }
            let is_asking = [a, b]
                .into_iter()
                .any(|s| s.here.is_some_and(|is| !is.asks.is_empty()));
            if a.is_open() {
                if a.is_seen || b.is_seen {
                    return Some("\"Done\" was pressed, and it goes on");
                }
                if a.page != b.page {
                    return Some("each shows another page");
                }
                if a.there != b.here || b.there != a.here {
                    return Some("one has an old picture of the other");
                }
                if a.asks_here == b.asks_here {
                    return Some("both choose, or none");
                }
                if a.chosen != b.chosen.map(|(set, way)| (set, way.turned())) {
                    return Some("each has another choice");
                }
                if a.waits() || b.waits() {
                    return Some("one still waits");
                }
            }
            // The pictures belong to the clipboard.
            let hand = a.hand | b.hand;
            let hand = things_of(hand | hand >> 4 & TEXTS);
            let has = [0, 1].map(|i| those(|right| self.has(i, right)));
            // The right of the other one that belongs to it.
            let other = |i: usize| {
                those(|right| {
                    let at = RIGHTS
                        .iter()
                        .position(|r| *r == right)
                        .expect("one of them");
                    let at = at ^ 1;
                    has[1 - i] >> at & 1 != 0
                })
            };
            for (i, setup) in [(0, a), (1, b)] {
                let (set, way) = setup.chosen.unwrap_or((0, Way::Both));
                if has[i] & !(rights_for(set) & way.rights() | setup.hand) != 0 {
                    return Some("something is on that nobody chose");
                }
                let is_real = has[i] & other(i) & way.rights();
                let real = !things_of(!is_real & way.rights());
                let real = real
                    & set
                    & if is_asking && setup.is_open() {
                        !CONTROL
                    } else {
                        Set::MAX
                    };
                if (setup.shown() ^ real) & !hand != 0 {
                    return Some("the app tells what is not so");
                }
                let asks = if is_asking && setup.is_open() { 3 } else { 0 };
                if has[i] & !other(i) & !asks & !rights_for(hand) != 0 {
                    return Some("only one shares it");
                }
            }
            None
        }
        fn wrong_when_quiet(&mut self) -> Option<&'static str> {
            if self.settles() {
                self.wrong()
            } else {
                Some("they never become quiet")
            }
        }

        /// From here everybody who is asked says yes, and then one presses "Done". What is wrong then.
        fn goes_on(&mut self, i: usize) -> Option<&'static str> {
            if !self.setup(0).is_open() {
                return None;
            }
            for _ in 0..5 {
                let is_asked =
                    |i: &usize| self.setup(*i).here.is_some_and(|is| !is.asks.is_empty());
                let Some(i) = [0, 1].into_iter().find(is_asked) else {
                    let before = [self.rights(0), self.rights(1)];
                    self.done(i);
                    return self.wrong_when_quiet().or_else(|| {
                        let is_same = before == [self.rights(0), self.rights(1)];
                        (self.setup(0).is_open() || !is_same)
                            .then_some("\"Done\" does something else")
                    });
                };
                let about = self.does(i, "ask", json!({ "page": "" })).unwrap_or(0);
                if about == 0 {
                    return Some("nobody can answer the question");
                }
                for at in [0, 1] {
                    if about >> at & 1 != 0 {
                        self.0[i].system.answers[at] = Answer::Open;
                    }
                }
                let wrong = self.wrong_when_quiet();
                if wrong.is_some() {
                    return wrong;
                }
            }
            Some("the questions never end")
        }
    }

    /// The same numbers for the same seed.
    fn random(seed: u64) -> impl FnMut(usize) -> usize {
        let mut random = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        move |n: usize| {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            (random >> 11) as usize % n
        }
    }

    /// Longer: `DESKWEAVE_TEST_WALKS=5000`.
    fn walks() -> u64 {
        let walks = std::env::var("DESKWEAVE_TEST_WALKS").ok();
        walks.map_or(100, |walks| walks.parse().expect("a number"))
    }

    /// Both persons do anything at any time, and links break. Returns what they did, if it ends badly.
    fn random_walk(seed: u64, systems: [System; 2]) -> Option<String> {
        let mut any = random(seed);
        let locks: [[&[&str]; 2]; 9] = [
            [&[]; 2],
            [&[KVM_SEND], &[]],
            [&[], &[KVM_SEND]],
            [&[], &[FILES_RECEIVE]],
            [&[CLIPBOARD_SEND], &[]],
            [&[CLIPBOARD_RECEIVE], &[]],
            [&[], &[CLIPBOARD_SEND]],
            [&[], &[CLIPBOARD_RECEIVE]],
            [&["clipboard"], &[]],
        ];
        let mut two = Two::new(systems, locks[any(9)]);
        let mut said = Vec::new();
        // For each: what may still go on after "Done" there.
        let mut at_done: [Option<Rights>; 2] = [None; 2];
        let has = |two: &Two, i: usize| those(|right| two.has(i, right));
        for _ in 0..4 + any(40) {
            let i = any(2);
            let before = [has(&two, 0), has(&two, 1)];
            let mut by_hand = [0; 2];
            // Who does not choose, or has ended it, is refused.
            let what = match any(27) {
                0..5 => {
                    let i = usize::from(!two.setup(0).asks_here);
                    let things: &[&str] =
                        [&[][..], &["files"], &["control"], &ALL, &["clipboard"]][any(5)];
                    let way = ["both", "to", "from"][any(3)];
                    let choice = json!({ "things": things, "way": way });
                    let done = two.does(i, "choose", choice).is_ok();
                    format!("{i} chooses {things:?} {way}: {done}")
                }
                5 | 6 => {
                    let done = two.does(i, "take", json!({ "page": "" })).is_ok();
                    format!("{i} takes: {done}")
                }
                7 | 8 => {
                    two.cut();
                    "cut".to_owned()
                }
                9..12 => {
                    let about = two.does(i, "ask", json!({ "page": "" })).unwrap_or(0);
                    let answer =
                        [Answer::Open, Answer::Refused, Answer::Cannot][any(8).saturating_sub(5)];
                    for at in [0, 1] {
                        if about >> at & 1 != 0 {
                            two.0[i].system.answers[at] = answer;
                        }
                    }
                    format!("{i} asks about {about}: {answer:?}")
                }
                12 if any(3) == 0 => {
                    let done = two.does(i, DONE, json!({ "page": "" })).is_ok();
                    let chosen = two.setup(i).chosen.unwrap_or((0, Way::Both));
                    if done && at_done[i].is_none() {
                        at_done[i] = Some(rights_for(chosen.0) & chosen.1.rights());
                    }
                    format!("{i} done: {done}")
                }
                13 if any(4) == 0 => {
                    let (at, on) = (any(RIGHTS.len()), any(2) == 0);
                    let right = RIGHTS[at];
                    by_hand[i] = 1 << at;
                    two.by_hand(i, right, on);
                    two.cut();
                    format!("{i} by hand {right} {on}")
                }
                14 if any(4) == 0 => {
                    two.is_over_for_time(i);
                    if any(2) == 0 {
                        two.is_over_for_time(1 - i);
                    }
                    format!("time is over for {i}")
                }
                26 => {
                    let i = usize::from(!two.setup(0).asks_here);
                    let page = PAGES[any(PAGES.len())];
                    let done = two.does(i, "page", json!({ "page": page })).is_ok();
                    format!("{i} page {page}: {done}")
                }
                15..20 => {
                    two.walks(i);
                    format!("step {i}")
                }
                _ if two.0[0].link.is_none() => {
                    two.link();
                    "link".to_owned()
                }
                _ => format!("from {i}: {}", two.deliver(i)),
            };
            said.push(what);
            for i in [0, 1] {
                let new = has(&two, i) & !before[i] & !by_hand[i];
                if let Some(may) = &mut at_done[i] {
                    assert_eq!(new & !*may, 0, "after \"Done\", seed {seed}: {said:?}");
                    *may &= !before[i] | has(&two, i);
                }
            }
        }
        let wrong = two.wrong_when_quiet().or_else(|| two.goes_on(any(2)))?;
        let rights = [two.rights(0), two.rights(1)];
        Some(format!(
            "{wrong}: {rights:?}, seed {seed}\n{}\n{:#?}\n{:#?}",
            said.join("\n"),
            two.setup(0),
            two.setup(1)
        ))
    }

    #[test]
    fn whatever_two_persons_do_both_share_the_same() {
        let walks = walks();
        for systems in [
            [QUIET; 2],
            [QUIET, GNOME],
            [GNOME; 2],
            [MAC, QUIET],
            [GNOME, MAC],
        ] {
            let bad: Vec<String> = (1..=walks)
                .filter_map(|seed| random_walk(seed, systems))
                .collect();
            let shortest = bad.iter().min_by_key(|said| said.lines().count());
            if let Some(shortest) = shortest {
                panic!("{} of {walks}, the shortest: {shortest}", bad.len());
            }
        }
    }

    #[cfg(all(feature = "icon", not(target_os = "macos")))]
    #[test]
    fn what_is_added_is_told_once_each_time() {
        let mut two = Two::new([QUIET; 2], [&[]; 2]);
        let told = |two: &mut Two, i: usize| {
            let added = two.0[i].registry.setup_added();
            assert!(two.0[i].registry.setup_added().is_none(), "once");
            added.map(|(_, words)| words)
        };
        assert_eq!(told(&mut two, 1), None);
        two.choose(0, &["files"], "both");
        assert_eq!(told(&mut two, 1).as_deref(), Some("Both share: files."));
        two.choose(0, &["control", "files"], "to");
        let words = "Only from there to here: mouse and keyboard, files.";
        assert_eq!(told(&mut two, 1).as_deref(), Some(words));
        two.choose(0, &["files"], "to");
        assert_eq!(told(&mut two, 1), None, "less is no news");
        two.choose(0, &["clipboard", "files"], "both");
        // The app is in front and shows it.
        while two.0[1].registry.setup_added().is_some() {}
        assert_eq!(told(&mut two, 1), None);
        // Done over there, and once more what is so now.
        two.0[0].registry.end_setup(IDS[1], DONE);
        two.run();
        let words = "Both share: clipboard, files.";
        assert_eq!(told(&mut two, 1).as_deref(), Some(words));
        assert_eq!(
            two.0[0].registry.setup(IDS[1]).expect("a setup").ended,
            Some(DONE)
        );
    }
}
