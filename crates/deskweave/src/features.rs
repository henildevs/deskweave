// SPDX-License-Identifier: GPL-3.0-only

//! Every feature of the program, and the one gate that decides which device may use it. A feature is
//! declared here and nowhere else.

use std::cell::RefCell;
use std::io;

use deskweave_core::ipc::ErrorCode;
use log::warn;
use serde_json::Value;

use crate::identity::Config;
use crate::json::json;
use crate::number;
use crate::packet;
use crate::trust::{TrustStore, TrustedDevice};

pub const MDNS: &str = "mdns";
pub const ICON: &str = "icon";
pub const ARRIVALS: &str = "arrivals";
/// The device may put its text here.
pub const CLIPBOARD_RECEIVE: &str = "clipboard-receive";
/// It gets the text that is copied here.
pub const CLIPBOARD_SEND: &str = "clipboard-send";
pub const IMAGES_RECEIVE: &str = "clipboard-images-receive";
pub const IMAGES_SEND: &str = "clipboard-images-send";
/// These two were features of their own until each way got a right. They stand in saved choices, in the files of
/// administrators and in what people type, and mean both ways.
pub const CLIPBOARD: &str = "clipboard";
pub const CLIPBOARD_IMAGES: &str = "clipboard-images";
pub const BOTH_WAYS: [(&str, [&str; 2]); 2] = [
    (CLIPBOARD, [CLIPBOARD_RECEIVE, CLIPBOARD_SEND]),
    (CLIPBOARD_IMAGES, [IMAGES_RECEIVE, IMAGES_SEND]),
];
pub const FILES_RECEIVE: &str = "files-receive";
pub const FILES_SEND: &str = "files-send";
pub const FILES_DRAG: &str = "files-drag";
pub const KVM_RECEIVE: &str = "kvm-receive";
pub const KVM_SEND: &str = "kvm-send";
pub const SWAP_CONTROL: &str = "swap-control";
/// What this computer tells the paired ones of its system: nothing else counts for the keys.
pub const IS_MAC: bool = cfg!(target_os = "macos");
pub const NOTIFICATIONS_RECEIVE: &str = "notifications-receive";
/// It may ask to see this screen.
pub const SCREEN_LOOK: &str = "screen-look";
/// This computer may ask to see its screen.
pub const SCREEN_SHOW: &str = "screen-show";

pub struct Feature {
    pub id: &'static str,
    /// The key of its settings in `config.json`. What a feature needs is in the same one.
    pub section: &'static str,
    pub(crate) built: bool,
    /// It belongs to no device: it has a switch for the whole computer, and is on from the start.
    pub global: bool,
    pub(crate) needs: &'static [&'static str],
    /// The packet types that a device may send, or get, if it may use this. No other one passes.
    pub(crate) incoming: &'static [&'static str],
    pub(crate) outgoing: &'static [&'static str],
    /// Where a module looks whether it runs. The default is the one of [`Config`].
    pub(crate) switch: fn(&mut Config) -> &mut bool,
}

const CLIPBOARD_TYPES: &[&str] = &[packet::TYPE_CLIPBOARD, packet::TYPE_CLIPBOARD_CONNECT];
/// What the computer that drives sends.
const KVM_DRIVE_TYPES: &[&str] = &[
    packet::TYPE_KVM_ENTER,
    packet::TYPE_KVM_LEAVE,
    packet::TYPE_KVM_EVENTS,
    packet::TYPE_KVM_MOVE,
    packet::TYPE_KVM_LOCK,
    packet::TYPE_KVM_PING,
    packet::TYPE_KVM_PLACE,
    packet::TYPE_KVM_SCALED,
];
/// What the driven computer answers.
const KVM_DRIVEN_TYPES: &[&str] = &[
    packet::TYPE_KVM_LANE,
    packet::TYPE_KVM_RETURN,
    packet::TYPE_KVM_PONG,
    // Both send it, and both take it.
    packet::TYPE_KVM_PLACE,
    // Both have it.
    packet::TYPE_KVM_SCALED,
];

pub(crate) static FEATURES: &[Feature] = &[
    Feature {
        id: MDNS,
        section: "mdns",
        built: cfg!(feature = "mdns"),
        global: true,
        needs: &[],
        incoming: &[],
        outgoing: &[],
        switch: |c| &mut c.mdns,
    },
    Feature {
        id: ICON,
        section: "icon",
        built: cfg!(feature = "icon"),
        global: true,
        needs: &[],
        incoming: &[],
        outgoing: &[],
        switch: |c| &mut c.icon,
    },
    // It speaks through the icon, which has no pop-ups on a Mac yet.
    Feature {
        id: ARRIVALS,
        section: "arrivals",
        built: cfg!(all(feature = "icon", not(target_os = "macos"))),
        global: true,
        needs: &[],
        incoming: &[],
        outgoing: &[],
        switch: |c| &mut c.arrivals,
    },
    Feature {
        id: CLIPBOARD_RECEIVE,
        section: "clipboard",
        built: cfg!(feature = "clipboard"),
        global: false,
        needs: &[],
        incoming: CLIPBOARD_TYPES,
        outgoing: &[],
        switch: |c| &mut c.clipboard.receive,
    },
    Feature {
        id: CLIPBOARD_SEND,
        section: "clipboard",
        built: cfg!(feature = "clipboard"),
        global: false,
        needs: &[],
        incoming: &[],
        outgoing: CLIPBOARD_TYPES,
        switch: |c| &mut c.clipboard.send,
    },
    Feature {
        id: IMAGES_RECEIVE,
        section: "clipboard",
        built: cfg!(feature = "clipboard"),
        global: false,
        needs: &[CLIPBOARD_RECEIVE],
        incoming: &[packet::TYPE_CLIPBOARD_FILE],
        outgoing: &[],
        switch: |c| &mut c.clipboard.images_receive,
    },
    Feature {
        id: IMAGES_SEND,
        section: "clipboard",
        built: cfg!(feature = "clipboard"),
        global: false,
        needs: &[CLIPBOARD_SEND],
        incoming: &[],
        outgoing: &[packet::TYPE_CLIPBOARD_FILE],
        switch: |c| &mut c.clipboard.images_send,
    },
    Feature {
        id: FILES_RECEIVE,
        section: "files",
        built: cfg!(feature = "files"),
        global: false,
        needs: &[],
        incoming: &[
            packet::TYPE_SHARE,
            packet::TYPE_SHARE_UPDATE,
            packet::TYPE_FOLDER,
            packet::TYPE_SAVED,
            packet::TYPE_REST,
        ],
        outgoing: &[],
        switch: |c| &mut c.files.receive,
    },
    Feature {
        id: FILES_SEND,
        section: "files",
        built: cfg!(feature = "files"),
        global: false,
        needs: &[],
        incoming: &[],
        outgoing: &[
            packet::TYPE_SHARE,
            packet::TYPE_FOLDER,
            packet::TYPE_SAVED,
            packet::TYPE_REST,
        ],
        switch: |c| &mut c.files.send,
    },
    Feature {
        id: FILES_DRAG,
        section: "files",
        built: cfg!(any(
            all(feature = "drag", target_os = "macos"),
            all(
                feature = "drag",
                feature = "kvm-portal",
                target_os = "linux"
            )
        )),
        global: false,
        needs: &[FILES_SEND],
        incoming: &[],
        outgoing: &[packet::TYPE_SHARE, packet::TYPE_FOLDER],
        switch: |c| &mut c.files.drag,
    },
    Feature {
        id: KVM_RECEIVE,
        section: "kvm",
        built: cfg!(feature = "kvm"),
        global: false,
        needs: &[],
        incoming: KVM_DRIVE_TYPES,
        outgoing: KVM_DRIVEN_TYPES,
        switch: |c| &mut c.kvm.receive,
    },
    Feature {
        id: KVM_SEND,
        section: "kvm",
        built: cfg!(feature = "kvm"),
        global: false,
        needs: &[],
        incoming: KVM_DRIVEN_TYPES,
        outgoing: KVM_DRIVE_TYPES,
        switch: |c| &mut c.kvm.send,
    },
    // It needs no other one, although it does nothing alone: who turns it on must not allow by it that the device controls
    // this computer.
    Feature {
        id: SWAP_CONTROL,
        section: "kvm",
        built: cfg!(feature = "kvm"),
        global: false,
        needs: &[],
        incoming: &[],
        outgoing: &[],
        switch: |c| &mut c.kvm.swap_control,
    },
    Feature {
        id: NOTIFICATIONS_RECEIVE,
        section: "notifications",
        built: cfg!(feature = "notifications"),
        global: false,
        needs: &[],
        incoming: &[packet::TYPE_NOTIFICATION],
        outgoing: &[
            packet::TYPE_NOTIFICATION_REQUEST,
            packet::TYPE_NOTIFICATION_REPLY,
            packet::TYPE_NOTIFICATION_ACTION,
        ],
        switch: |c| &mut c.notifications.receive,
    },
    // Without this feature nobody hears of the two: it is not in `full` yet (plan 11).
    #[cfg(feature = "screen")]
    Feature {
        id: SCREEN_LOOK,
        section: "screen",
        built: true,
        global: false,
        needs: &[],
        incoming: &[packet::TYPE_SCREEN_LOOK],
        outgoing: &[packet::TYPE_SCREEN_SHOW],
        switch: |c| &mut c.screen_look,
    },
    #[cfg(feature = "screen")]
    Feature {
        id: SCREEN_SHOW,
        section: "screen",
        built: true,
        global: false,
        needs: &[],
        incoming: &[packet::TYPE_SCREEN_SHOW],
        outgoing: &[packet::TYPE_SCREEN_LOOK],
        switch: |c| &mut c.screen_show,
    },
];

/// What people type, and the features it stands for. A word never gets another feature later: what
/// somebody allowed must not start to mean more.
pub struct Word {
    pub word: &'static str,
    /// What it allows, for people.
    pub text: &'static str,
    pub features: &'static [&'static str],
    /// The types of device that it is not offered for. A type that we do not know gets everything
    /// offered.
    not_for: &'static [&'static str],
}

pub const PHONES: &[&str] = &["phone", "tablet"];
pub const COMPUTERS: &[&str] = &["desktop", "laptop"];

pub const WORDS: &[Word] = &[
    Word {
        word: CLIPBOARD,
        text: "share copied text and images, both ways",
        features: &[
            CLIPBOARD_RECEIVE,
            CLIPBOARD_SEND,
            IMAGES_RECEIVE,
            IMAGES_SEND,
        ],
        not_for: &[],
    },
    Word {
        word: "files",
        text: "send it files, folders and links, and receive them",
        features: &[FILES_RECEIVE, FILES_SEND],
        not_for: &[],
    },
    // It does not bring `control` along: nobody gets more than was allowed.
    Word {
        word: "drag",
        text: "send it files by dragging them over the edge",
        features: &[FILES_DRAG],
        not_for: PHONES,
    },
    Word {
        word: "control",
        text: "use this mouse and keyboard on it",
        features: &[KVM_SEND],
        not_for: PHONES,
    },
    Word {
        word: "be-controlled",
        text: "let it control the mouse and keyboard here",
        features: &[KVM_RECEIVE],
        not_for: PHONES,
    },
    Word {
        word: SWAP_CONTROL,
        text: "swap Control and Command (Super) in what it types here",
        features: &[SWAP_CONTROL],
        not_for: PHONES,
    },
    Word {
        word: "notifications",
        text: "show its notifications here",
        features: &[NOTIFICATIONS_RECEIVE],
        not_for: COMPUTERS,
    },
    #[cfg(feature = "screen")]
    Word {
        word: SCREEN_LOOK,
        text: "let it ask to see your screen",
        features: &[SCREEN_LOOK],
        not_for: PHONES,
    },
    #[cfg(feature = "screen")]
    Word {
        word: SCREEN_SHOW,
        text: "ask to see its screen",
        features: &[SCREEN_SHOW],
        not_for: PHONES,
    },
];

/// Why something cannot be done: for programs, for people, and a word for the window (see
/// [`Reason`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal(pub ErrorCode, pub String, pub Option<&'static str>);

/// A problem: a sentence, and a word for the window, which has sentences of its own. The words are in
/// `docs/plan/06-window.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reason {
    pub text: String,
    pub why: Option<&'static str>,
}

impl Reason {
    pub fn new(why: &'static str, text: impl Into<String>) -> Self {
        let (why, text) = (Some(why), text.into());
        Self { text, why }
    }
}

impl From<String> for Reason {
    fn from(text: String) -> Self {
        Self { text, why: None }
    }
}

impl From<&str> for Reason {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

impl From<io::Error> for Reason {
    fn from(e: io::Error) -> Self {
        let why = match e.kind() {
            io::ErrorKind::StorageFull => Some("disk_full"),
            io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
                Some("cannot_write")
            }
            _ => None,
        };
        let text = e.to_string();
        Self { text, why }
    }
}

/// What an administrator turned off (`policy.rs`).
#[derive(Debug, Default, PartialEq, Eq)]
pub enum Policy {
    #[default]
    None,
    Off(Vec<String>),
    AllOff,
}

/// The features that this program has.
#[derive(Default)]
pub struct Features {
    /// The user's settings, as saved. A policy never changes them. Of the switches only
    /// the global ones count: the others are those of an older version, see [`Self::old_switches`].
    stored: RefCell<Config>,
    policy: Policy,
}

pub fn find(id: &str) -> Result<&'static Feature, Refusal> {
    FEATURES.iter().find(|f| f.id == id).ok_or_else(|| {
        let words: Vec<&str> = WORDS.iter().map(|w| w.word).collect();
        let msg = format!("unknown feature '{id}'; there are: {}", words.join(", "));
        Refusal(ErrorCode::NotFound, msg, None)
    })
}

/// The features of today for the names in a file, which may be from an older version.
pub fn renamed(ids: Vec<String>) -> Vec<String> {
    let mut all = Vec::new();
    for id in ids {
        match BOTH_WAYS.iter().find(|(old, _)| id == *old) {
            Some((_, ways)) => all.extend(ways.map(str::to_owned)),
            None => all.push(id),
        }
    }
    all
}

/// In both lists of every device.
const ALWAYS: [&str; 3] = [packet::TYPE_PING, packet::TYPE_COLOUR, number::CAPABILITY];

/// The types in this list of a device that Weave knows. Nothing asks for another one.
pub fn known_types(listed: &[String]) -> Vec<&'static str> {
    let all = FEATURES
        .iter()
        .flat_map(|f| f.incoming.iter().chain(f.outgoing));
    let mut types = Vec::new();
    for new in ALWAYS.iter().chain(all) {
        if !types.contains(new) && listed.iter().any(|name| name == *new) {
            types.push(*new);
        }
    }
    types
}

/// The features whose other half a device allows, by the two lists that it sent. One type is enough:
/// a phone does not know all of ours.
pub fn allowed_there(incoming: &[&str], outgoing: &[&str]) -> Vec<&'static str> {
    let lists = |f: &&Feature| {
        f.outgoing.iter().any(|t| incoming.contains(t))
            || f.incoming.iter().any(|t| outgoing.contains(t))
    };
    FEATURES.iter().filter(lists).map(|f| f.id).collect()
}

/// Those with a switch for the whole computer.
pub fn global() -> impl Iterator<Item = &'static str> {
    FEATURES.iter().filter(|f| f.global).map(|f| f.id)
}

pub fn has(device: &TrustedDevice, id: &str) -> bool {
    device.allow.iter().flatten().any(|allowed| allowed == id)
}

impl Features {
    pub fn new(stored: Config, mut policy: Policy) -> Self {
        if let Policy::Off(ids) = &mut policy {
            *ids = renamed(std::mem::take(ids));
            for id in ids.iter().filter(|id| find(id).is_err()) {
                warn!("the policy names an unknown feature: {id:?}");
            }
        }
        Self {
            stored: RefCell::new(stored),
            policy,
        }
    }

    pub fn stored(&self) -> Config {
        self.stored.borrow().clone()
    }

    pub fn store(&self, config: Config) {
        *self.stored.borrow_mut() = config;
    }

    /// Everything is off for now, whatever the devices may use.
    pub fn is_paused(&self) -> bool {
        self.stored.borrow().paused
    }

    /// The gate: whether this paired device may use a feature. It is built, not locked and allowed,
    /// and so is all it needs, and nothing is paused. Everything that comes from a device or goes to it asks this.
    pub fn allows(&self, device: &TrustedDevice, id: &str) -> bool {
        !self.is_paused()
            && self.usable(id).is_ok_and(|f| {
                has(device, f.id) && f.needs.iter().all(|need| self.allows(device, need))
            })
    }

    /// Whether we take this packet type from the device. One that is in no feature: never.
    pub fn may_receive(&self, device: &TrustedDevice, packet_type: &str) -> bool {
        let mut features = FEATURES.iter();
        features.any(|f| f.incoming.contains(&packet_type) && self.allows(device, f.id))
    }

    /// The same for what we send to it.
    pub fn may_send(&self, device: &TrustedDevice, packet_type: &str) -> bool {
        let mut features = FEATURES.iter();
        features.any(|f| f.outgoing.contains(&packet_type) && self.allows(device, f.id))
    }

    /// The settings to use. A feature runs if at least one paired device may use it, and only the
    /// computers that we may control are neighbours.
    pub fn config(&self, trust: &TrustStore) -> Config {
        let mut config = self.stored();
        for f in FEATURES {
            let runs = if f.global {
                *(f.switch)(&mut config) && self.check(f.id).is_ok()
            } else {
                trust.iter().any(|device| self.allows(device, f.id))
            };
            *(f.switch)(&mut config) = runs;
        }
        let may_control = |id: &str| trust.get(id).is_some_and(|d| self.allows(d, KVM_SEND));
        config.kvm.neighbours.retain(|_, id| may_control(id));
        let may_drag = trust.iter().filter(|d| self.allows(d, FILES_DRAG));
        config.kvm.drags = may_drag.map(|d| d.device_id.clone()).collect();
        let swaps = trust.iter().filter(|d| self.allows(d, SWAP_CONTROL));
        config.kvm.swaps = swaps.map(|d| d.device_id.clone()).collect();
        config.kvm.paused = config.paused;
        config
    }

    fn refusal(&self, f: &Feature) -> Option<Refusal> {
        let msg = if !f.built {
            format!("feature '{}' is not built into this program", f.id)
        } else if self.is_locked(f) {
            format!("feature '{}' is turned off by your administrator", f.id)
        } else {
            return None;
        };
        Some(Refusal(ErrorCode::BadState, msg, self.why_locked(f)))
    }

    fn why_locked(&self, f: &Feature) -> Option<&'static str> {
        let why = match self.policy {
            Policy::AllOff => "policy_unreadable",
            _ => "policy_locked",
        };
        (f.built && self.is_locked(f)).then_some(why)
    }

    fn is_locked(&self, f: &Feature) -> bool {
        match &self.policy {
            Policy::None => false,
            Policy::Off(ids) => ids.iter().any(|id| id == f.id),
            Policy::AllOff => true,
        }
    }

    /// Whether the feature can be used now. Without the pause: [`Self::usable`].
    pub fn check(&self, id: &str) -> Result<&'static Feature, Refusal> {
        let f = self.usable(id)?;
        // The icon stays: its menu is the way back.
        if self.is_paused() && id != ICON {
            let msg = "everything is off for now; to go on, type:  deskweave pause off";
            let why = Some("paused");
            return Err(Refusal(ErrorCode::BadState, msg.to_owned(), why));
        }
        Ok(f)
    }

    /// Whether the feature is built and not locked, and so is all it needs.
    pub fn usable(&self, id: &str) -> Result<&'static Feature, Refusal> {
        let f = find(id)?;
        if let Some(refusal) = self.refusal(f) {
            return Err(refusal);
        }
        for need in f.needs {
            self.usable(need)?;
        }
        Ok(f)
    }

    /// The features that a word or an ID stands for. To allow: only those that can be used, with
    /// what they need. To deny: all of them, also a locked one.
    pub fn choose(&self, word: &str, on: bool) -> Result<Vec<&'static str>, Refusal> {
        let ids = match WORDS.iter().find(|w| w.word == word) {
            Some(word) => word.features.to_vec(),
            None if word == CLIPBOARD_IMAGES => vec![IMAGES_RECEIVE, IMAGES_SEND],
            None => match find(word)? {
                f if f.global => {
                    let msg = format!("'{word}' is not for one device");
                    return Err(Refusal(ErrorCode::BadArgs, msg, None));
                }
                f => vec![f.id],
            },
        };
        if !on {
            return Ok(ids);
        }
        let mut chosen = Vec::new();
        let mut why_not = None;
        for id in ids {
            match self.usable(id) {
                Ok(f) => {
                    let ids = f.needs.iter().copied().chain([id]);
                    let new: Vec<_> = ids.filter(|id| !chosen.contains(id)).collect();
                    chosen.extend(new);
                }
                Err(refusal) => why_not = why_not.or(Some(refusal)),
            }
        }
        match why_not {
            Some(refusal) if chosen.is_empty() => Err(refusal),
            _ => Ok(chosen),
        }
    }

    /// The switches of a version in which each counted for all devices: those that are on, and the
    /// settings without them. A policy does not count: its lock may be lifted later.
    pub fn old_switches(&self) -> (Vec<&'static Feature>, Config) {
        let mut config = self.stored();
        let old = FEATURES.iter().filter(|f| !f.global);
        let on = old.filter(|f| std::mem::take((f.switch)(&mut config)));
        (on.collect(), config)
    }

    /// The packet types that we list for a device: ping, the colour and the number, and what a paired one may use. KDE
    /// Connect ignores empty lists, so ping is always there. The lists are read only when a link starts, so
    /// a device needs the colour in them before it is paired. It is told only to a paired one.
    pub fn capabilities(&self, device: Option<&TrustedDevice>) -> packet::Capabilities {
        let is_allowed = |f: &&Feature| device.is_some_and(|device| self.allows(device, f.id));
        let types = |list: fn(&Feature) -> &'static [&'static str]| {
            let allowed = FEATURES.iter().filter(is_allowed);
            let mut types = ALWAYS.to_vec();
            for new in allowed.flat_map(list) {
                // Two features may send the same.
                if !types.contains(new) {
                    types.push(new);
                }
            }
            types
        };
        packet::Capabilities {
            incoming: types(|f| f.incoming),
            outgoing: types(|f| f.outgoing),
        }
    }

    fn state<'a>(
        &self,
        f: &Feature,
        devices: impl Iterator<Item = &'a TrustedDevice>,
    ) -> &'static str {
        if !f.built {
            return "not-built";
        }
        if self.is_locked(f) {
            return "locked";
        }
        let mut state = "off";
        for device in devices.filter(|device| has(device, f.id)) {
            if self.is_paused() {
                return "paused";
            }
            if self.allows(device, f.id) {
                return "on";
            }
            state = "needs";
        }
        state
    }

    /// The state of each feature for one device.
    pub fn of_device(&self, device: &TrustedDevice) -> Value {
        let mut states = json!({});
        for f in FEATURES.iter().filter(|f| !f.global) {
            states[f.id] = json!(self.state(f, std::iter::once(device)));
        }
        states
    }

    /// The words to offer for a device: what fits it, then what it was allowed though it does not
    /// fit. This is no gate: its type is only what the device says of itself. Between two of the same system no key has to
    /// be swapped, and where nobody may type neither.
    pub fn offers(&self, device: &TrustedDevice) -> Vec<&'static str> {
        let usable = WORDS.iter().filter(|w| self.choose(w.word, true).is_ok());
        let (mut offers, other): (Vec<_>, Vec<_>) = usable.partition(|w| {
            let is_idle = device.is_mac == Some(IS_MAC) || self.usable(KVM_RECEIVE).is_err();
            !(w.word == SWAP_CONTROL && is_idle)
                && !w.not_for.contains(&device.device_type.as_str())
        });
        let is_allowed = |w: &&Word| w.features.iter().any(|id| has(device, id));
        offers.extend(other.into_iter().filter(is_allowed));
        offers.into_iter().map(|w| w.word).collect()
    }

    /// The answer of the control command `features`: on is what at least one device may use.
    pub fn list(&self, trust: &TrustStore) -> Value {
        let mut config = self.stored();
        let mut entry = |f: &Feature| {
            let on = if f.global {
                *(f.switch)(&mut config)
            } else {
                trust.iter().any(|device| has(device, f.id))
            };
            let state = match self.state(f, trust.iter()) {
                "off" if f.global && on && self.check(f.id).is_err() => "paused",
                "off" if f.global && on => "on",
                state => state,
            };
            let devices = trust.iter().filter(|device| self.allows(device, f.id));
            let devices: Vec<&str> = devices.map(|device| device.device_id.as_str()).collect();
            json!({
                "id": f.id,
                "on": on,
                "state": state,
                "why": self.why_locked(f).or((state == "paused").then_some(state)),
                "devices": devices,
                "needs": f.needs,
            })
        };
        let choice = |w: &Word| json!({ "word": w.word, "text": w.text, "features": w.features });
        json!({
            "features": FEATURES.iter().map(&mut entry).collect::<Vec<_>>(),
            "choices": WORDS.iter().map(choice).collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "clipboard")]
    use serde_json::json;

    use super::*;
    use crate::trust::tests::device;

    #[cfg(feature = "clipboard")]
    const COPIES: [&str; 4] = [
        CLIPBOARD_RECEIVE,
        CLIPBOARD_SEND,
        IMAGES_RECEIVE,
        IMAGES_SEND,
    ];
    /// As older versions saved it.
    #[cfg(feature = "clipboard")]
    const BOTH: &[&str] = &["clipboard", "clipboard-images"];

    fn features(locked: &[&str]) -> Features {
        let locked = locked.iter().map(|id| (*id).to_owned()).collect();
        Features::new(Config::default(), Policy::Off(locked))
    }

    /// Paired devices with these choices. Their files are gone with the folder.
    fn paired(devices: &[(&str, &[&str])]) -> TrustStore {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut trust = TrustStore::load(tmp.path()).expect("load");
        for (id, allow) in devices {
            trust.keep(device(id, allow)).wait().expect("save");
        }
        trust
    }

    fn state(list: &Value, id: &str) -> String {
        let all = list["features"].as_array().expect("list");
        let entry = all.iter().find(|e| e["id"] == id).expect("entry");
        entry["state"].as_str().expect("state").to_owned()
    }

    #[test]
    fn of_a_list_only_what_weave_knows_is_kept_and_once() {
        let listed = |names: &[&str]| {
            let names: Vec<_> = names.iter().map(|name| (*name).to_owned()).collect();
            known_types(&names)
        };
        let strange = [
            "kdeconnect.mpris",
            "",
            "deskweave.kvm",
            "deskweave.kvm.moves",
        ];
        assert_eq!(listed(&strange), [""; 0]);
        let (ping, share) = (packet::TYPE_PING, packet::TYPE_SHARE);
        assert_eq!(listed(&[share, strange[0], ping, share]), [ping, share]);
        // All that we list or ask for.
        let all = FEATURES
            .iter()
            .flat_map(|f| [f.incoming, f.outgoing].concat());
        for name in all.chain(ALWAYS) {
            assert_eq!(listed(&[strange[1], name]), [name]);
        }
    }

    #[test]
    fn the_table_is_consistent() {
        let mut defaults = Config::default();
        for f in FEATURES {
            let default = *(f.switch)(&mut defaults);
            assert_eq!(default, f.global, "default of {}", f.id);
            for need in f.needs {
                assert_eq!(find(need).expect("known").section, f.section);
            }
            let words = WORDS.iter().filter(|w| w.features.contains(&f.id)).count();
            assert_eq!(words, usize::from(!f.global), "words for {}", f.id);
        }
    }

    #[test]
    fn a_pause_lets_no_feature_through() {
        let ids = FEATURES.iter().filter(|f| !f.global).map(|f| f.id);
        let ids: Vec<_> = ids.collect();
        let trust = paired(&[("a", &ids)]);
        let device = trust.get("a").expect("paired");
        for paused in [false, true] {
            let config = Config {
                paused,
                ..Config::default()
            };
            let f = Features::new(config.clone(), Policy::Off(Vec::new()));
            let list = f.list(&trust);
            for id in ids.iter().filter(|id| f.usable(id).is_ok()) {
                assert_eq!(f.allows(device, id), !paused, "{id}");
                assert_eq!(state(&list, id), if paused { "paused" } else { "on" });
            }
            // The icon stays: its menu ends the pause.
            let icon = f.usable(ICON).is_ok();
            assert_eq!(state(&list, ICON), if icon { "on" } else { "not-built" });
            let mut nothing = Config {
                mdns: false,
                arrivals: false,
                icon,
                ..config
            };
            nothing.kvm.paused = paused;
            assert!(!paused || f.config(&trust) == nothing);
        }
    }

    #[test]
    fn unknown_features_are_not_found() {
        let err = Features::default().check("nope").err().expect("error");
        assert_eq!(err.0, ErrorCode::NotFound);
        let screen = match cfg!(feature = "screen") {
            true => ", screen-look, screen-show",
            false => "",
        };
        let there = "clipboard, files, drag, control, be-controlled, swap-control, notifications";
        let text = format!("unknown feature 'nope'; there are: {there}{screen}");
        assert_eq!(err.1, text);
    }

    #[test]
    #[cfg(not(feature = "clipboard"))]
    fn a_feature_that_is_not_built_never_runs() {
        let f = features(&[]);
        let trust = paired(&[("a", &[CLIPBOARD])]);
        let device = trust.get("a").expect("paired");
        assert!(!f.allows(device, CLIPBOARD_SEND) && !f.config(&trust).clipboard.sync());
        assert_eq!(state(&f.list(&trust), CLIPBOARD_SEND), "not-built");
        let err = f.choose("clipboard", true).expect_err("not built");
        assert_eq!(
            err.1,
            "feature 'clipboard-receive' is not built into this program"
        );
        assert!(f.choose("clipboard", false).is_ok());
    }

    #[test]
    #[cfg(feature = "clipboard")]
    fn the_gate() {
        // Allowed, locked, and the states of: text from it, text to it, images from it, images to it.
        for (allow, locked, states) in [
            (&[][..], &[][..], ["off"; 4]),
            (&["clipboard"], &[], ["on", "on", "off", "off"]),
            (&[CLIPBOARD_SEND], &[], ["off", "on", "off", "off"]),
            (
                &[CLIPBOARD_RECEIVE, "clipboard-images"],
                &[],
                ["on", "off", "on", "needs"],
            ),
            (&["clipboard-images"], &[], ["off", "off", "needs", "needs"]),
            (BOTH, &[], ["on"; 4]),
            (BOTH, &["clipboard"], ["locked", "locked", "needs", "needs"]),
            (
                BOTH,
                &["clipboard-images"],
                ["on", "on", "locked", "locked"],
            ),
            (BOTH, &[CLIPBOARD_SEND], ["on", "locked", "on", "needs"]),
            (BOTH, &["other"], ["on"; 4]),
            (&["Clipboard", "clip", "", "nope"], &[], ["off"; 4]),
        ] {
            let f = features(locked);
            let case = format!("allowed {allow:?}, locked {locked:?}");
            let trust = paired(&[("a", &[]), ("b", allow)]);
            let [a, b] = ["a", "b"].map(|id| trust.get(id).expect("paired"));
            let uses = states.map(|state| state == "on");
            assert_eq!(COPIES.map(|id| f.allows(a, id)), [false; 4], "{case}");
            assert_eq!(COPIES.map(|id| f.allows(b, id)), uses, "{case}");
            let config = f.config(&trust).clipboard;
            let runs = [
                config.receive,
                config.send,
                config.images_receive,
                config.images_send,
            ];
            assert_eq!(runs, uses, "{case}");
            let types = [packet::TYPE_CLIPBOARD, packet::TYPE_CLIPBOARD_FILE];
            let [text, image] = types.map(|t| [f.may_receive(b, t), f.may_send(b, t)]);
            assert_eq!([text, image].concat(), uses, "{case}");
            let (list, of_b) = (f.list(&trust), f.of_device(b));
            assert_eq!(COPIES.map(|id| state(&list, id)), states, "{case}");
            assert_eq!(COPIES.map(|id| of_b[id].clone()), states, "{case}");
        }
        let all_off = Features::new(Config::default(), Policy::AllOff);
        let all: Vec<&str> = FEATURES.iter().map(|f| f.id).collect();
        let device = device("a", &all);
        assert!(all.iter().all(|id| !all_off.allows(&device, id)));
    }

    // TwinDesk's consent.test.js: each device, each feature and each direction on its own, and
    // `any`.
    #[test]
    #[cfg(all(feature = "clipboard", feature = "files"))]
    fn devices_with_different_choices() {
        let f = features(&[]);
        let trust = paired(&[("a", &[FILES_RECEIVE]), ("b", &[FILES_SEND, CLIPBOARD])]);
        let [a, b] = ["a", "b"].map(|id| trust.get(id).expect("paired"));
        let share = packet::TYPE_SHARE;
        assert!(f.may_receive(a, share) && !f.may_send(a, share));
        assert!(!f.may_receive(b, share) && f.may_send(b, share));
        assert!(f.may_send(b, packet::TYPE_CLIPBOARD) && !f.may_send(a, packet::TYPE_CLIPBOARD));
        let config = f.config(&trust);
        assert!(config.files.receive && config.files.send && config.clipboard.sync());
        assert!(!config.clipboard.images() && !config.kvm.send && !config.notifications.receive);
        // What is in no feature never passes, and the list for each has only its own types.
        assert!(!f.may_receive(b, "kdeconnect.runcommand") && !f.may_send(b, "kdeconnect.sms"));
        let always = [packet::TYPE_PING, packet::TYPE_COLOUR, number::CAPABILITY];
        let (folder, saved) = (packet::TYPE_FOLDER, packet::TYPE_SAVED);
        let own = [
            share,
            packet::TYPE_SHARE_UPDATE,
            folder,
            saved,
            packet::TYPE_REST,
        ];
        let files = [&always[..], &own].concat();
        assert_eq!(f.capabilities(Some(a)).incoming, files);
        assert_eq!(f.capabilities(Some(a)).outgoing, always);
        let nobody = f.capabilities(None);
        assert_eq!(
            (nobody.incoming, nobody.outgoing),
            (always.to_vec(), always.to_vec())
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    #[cfg(feature = "kvm")]
    fn only_a_computer_that_we_may_control_is_a_neighbour() {
        let mut config = Config::default();
        let places = [("left", "a"), ("right", "b"), ("top", "gone")];
        let places = places.map(|(edge, id)| (edge.to_owned(), id.to_owned()));
        config.kvm.neighbours = places.into();
        let f = Features::new(config, Policy::None);
        let trust = paired(&[("a", &[KVM_RECEIVE]), ("b", &[KVM_SEND])]);
        let kvm = f.config(&trust).kvm;
        assert!(kvm.receive && kvm.send);
        assert_eq!(
            kvm.neighbours,
            [("right".to_owned(), "b".to_owned())].into()
        );
        assert_eq!(f.stored().kvm.neighbours.len(), 3, "the places are kept");
    }

    #[test]
    #[cfg(feature = "kvm")]
    fn swapped_keys_bring_nothing_else_along() {
        let f = features(&[]);
        assert_eq!(f.choose(SWAP_CONTROL, true), Ok(vec![SWAP_CONTROL]));
        let trust = paired(&[("a", &[SWAP_CONTROL]), ("b", &[KVM_RECEIVE])]);
        let config = f.config(&trust).kvm;
        assert_eq!((config.swaps, config.receive), (vec!["a".to_owned()], true));
        let trust = paired(&[("a", &[SWAP_CONTROL])]);
        assert!(!f.config(&trust).kvm.receive);
        let locked = features(&[SWAP_CONTROL]);
        assert!(locked.choose(SWAP_CONTROL, true).is_err());
        assert!(locked.config(&trust).kvm.swaps.is_empty());
        let nobody_types = features(&[KVM_RECEIVE]);
        assert!(
            !nobody_types
                .offers(&device("a", &[]))
                .contains(&SWAP_CONTROL)
        );
        // Between two of the same system it is only there to be taken away.
        for (allow, is_mac, is_offered) in [
            (&[][..], None, true),
            (&[], Some(!IS_MAC), true),
            (&[], Some(IS_MAC), false),
            (&[SWAP_CONTROL], Some(IS_MAC), true),
        ] {
            let mut device = device("a", allow);
            "laptop".clone_into(&mut device.device_type);
            device.is_mac = is_mac;
            let offers = f.offers(&device);
            assert_eq!(offers.contains(&SWAP_CONTROL), is_offered, "{is_mac:?}");
        }
    }

    /// Nobody gets more than he allowed.
    #[test]
    fn dragged_files_are_a_choice_of_their_own() {
        let ids = |word: &str| {
            let word = WORDS.iter().find(|w| w.word == word).expect("a word");
            let needs = |id: &&'static str| find(id).expect("known").needs.iter().copied();
            let all = word.features.iter().flat_map(|id| needs(id).chain([*id]));
            all.collect::<Vec<_>>()
        };
        assert_eq!(ids("files"), [FILES_RECEIVE, FILES_SEND]);
        assert_eq!(ids("drag"), [FILES_SEND, FILES_DRAG]);
        assert!(!ids("control").contains(&FILES_DRAG));

        let f = features(&[]);
        if f.usable(FILES_DRAG).is_err() {
            return;
        }
        assert_eq!(f.choose("drag", true), Ok(vec![FILES_SEND, FILES_DRAG]));
        assert_eq!(f.choose("drag", false), Ok(vec![FILES_DRAG]));
        let trust = paired(&[
            ("a", &[FILES_SEND, FILES_DRAG]),
            ("b", &[FILES_DRAG]),
            ("c", &[FILES_SEND, FILES_RECEIVE, KVM_SEND]),
        ]);
        assert_eq!(f.config(&trust).kvm.drags, ["a"]);
        let mut phone = device("p", &[]);
        assert!(f.offers(&phone).contains(&"drag"));
        "phone".clone_into(&mut phone.device_type);
        assert!(!f.offers(&phone).contains(&"drag"));
        // The administrator can lock it by itself.
        let f = features(&[FILES_DRAG]);
        assert!(f.config(&trust).kvm.drags.is_empty());
        assert!(f.choose("drag", true).is_err() && f.choose("files", true).is_ok());
    }

    #[test]
    #[cfg(feature = "clipboard")]
    fn words_and_ids() {
        let f = features(&[]);
        let both = Ok(COPIES.to_vec());
        for on in [true, false] {
            assert_eq!(f.choose("clipboard", on), both);
            assert_eq!(
                f.choose("nope", on).expect_err("unknown").0,
                ErrorCode::NotFound
            );
            for global in [MDNS, ICON] {
                let refusal = f.choose(global, on).expect_err("no choice");
                assert_eq!(refusal.0, ErrorCode::BadArgs);
            }
        }
        let mut with_text = f.choose("clipboard-images", true).expect("known");
        with_text.sort_by_key(|id| COPIES.iter().position(|copy| copy == id));
        assert_eq!(with_text, COPIES, "with what it needs");
        let images = vec![IMAGES_RECEIVE, IMAGES_SEND];
        assert_eq!(f.choose("clipboard-images", false), Ok(images));
        let one_way = vec![CLIPBOARD_SEND, IMAGES_SEND];
        assert_eq!(f.choose(IMAGES_SEND, true), Ok(one_way));

        // A locked feature cannot be allowed, and can be denied.
        let f = features(&["clipboard-images"]);
        assert_eq!(f.choose("clipboard", true), Ok(COPIES[..2].to_vec()));
        assert_eq!(f.choose("clipboard", false), both);
        let locked = |id: &str| format!("feature '{id}' is turned off by your administrator");
        let f = features(&["clipboard"]);
        for word in BOTH {
            let Refusal(code, msg, _) = f.choose(word, true).expect_err("locked");
            assert_eq!(
                (code, msg),
                (ErrorCode::BadState, locked(CLIPBOARD_RECEIVE))
            );
        }
    }

    // TwinDesk's sidebar-model.js: what is for a phone, for a computer and for both; a tablet is a
    // phone.
    #[test]
    #[cfg(all(feature = "clipboard", feature = "files", feature = "notifications"))]
    #[cfg(all(feature = "drag", feature = "kvm-portal", target_os = "linux"))]
    fn a_device_is_offered_what_fits_it() {
        let phone = &["clipboard", "files", "notifications"][..];
        let words = [
            "clipboard",
            "files",
            "drag",
            "control",
            "be-controlled",
            "swap-control",
        ];
        let screen: &[&str] = match cfg!(feature = "screen") {
            true => &[SCREEN_LOOK, SCREEN_SHOW],
            false => &[],
        };
        let computer = &[&words, screen].concat()[..];
        let all: Vec<&str> = [&words[..], &["notifications"], screen].concat();
        let offers = |f: &Features, kind: &str, allow: &[&str]| {
            let mut device = device("a", allow);
            kind.clone_into(&mut device.device_type);
            f.offers(&device)
        };
        let f = features(&[]);
        for (kind, expected) in [
            ("phone", phone),
            ("tablet", phone),
            ("desktop", computer),
            ("laptop", computer),
            ("tv", &all),
            ("unknown", &all),
            ("Phone", &all),
            ("", &all),
        ] {
            assert_eq!(offers(&f, kind, &[]), expected, "{kind}");
        }
        // What was allowed though it does not fit comes last, so that it can be taken away.
        let odd = offers(&f, "laptop", &[NOTIFICATIONS_RECEIVE, FILES_SEND]);
        assert_eq!(odd, [computer, &["notifications"]].concat());
        let odd = offers(&f, "phone", &[KVM_SEND]);
        assert_eq!(odd, [phone, &["control"]].concat());

        // What is locked is not offered, also if it was allowed. Half of a word is.
        let locked = [FILES_SEND, CLIPBOARD, KVM_SEND];
        let offered = offers(&features(&locked), "laptop", &locked);
        assert_eq!(
            offered,
            [&["files", "be-controlled", "swap-control"], screen].concat()
        );
        let all_off = Features::new(Config::default(), Policy::AllOff);
        assert!(offers(&all_off, "tv", &all).is_empty());
    }

    #[test]
    #[cfg(feature = "clipboard")]
    fn the_list_says_who_and_has_the_words() {
        let f = features(&[]);
        let trust = paired(&[("a", &[CLIPBOARD]), ("b", &[CLIPBOARD_IMAGES])]);
        let list = f.list(&trust);
        let entry = |id| {
            let mut all = list["features"].as_array().expect("list").iter();
            all.find(|e| e["id"] == id).expect("entry")
        };
        assert_eq!(
            *entry(CLIPBOARD_SEND),
            json!({ "id": "clipboard-send", "on": true, "state": "on", "devices": ["a"], "needs": [], "why": null })
        );
        let images = entry(IMAGES_SEND);
        assert_eq!(
            (&images["on"], &images["devices"]),
            (&json!(true), &json!([]))
        );
        assert_eq!(entry(MDNS)["devices"], json!([]));
        assert_eq!(list["choices"].as_array().map(Vec::len), Some(WORDS.len()));
        assert_eq!(
            list["choices"][0],
            json!({
                "word": "clipboard",
                "text": "share copied text and images, both ways",
                "features": COPIES,
            })
        );
    }

    #[test]
    fn capabilities_hold_what_the_device_may_use() {
        let all: Vec<&str> = FEATURES.iter().map(|f| f.id).collect();
        let device = device("a", &all);
        let none = Features::new(Config::default(), Policy::AllOff).capabilities(Some(&device));
        let always = ["kdeconnect.ping", "deskweave.colour", "deskweave.number"];
        assert_eq!(none.incoming, always);
        assert_eq!(none.outgoing, always);

        let mut incoming = always.to_vec();
        if cfg!(feature = "clipboard") {
            incoming.extend([
                "kdeconnect.clipboard",
                "kdeconnect.clipboard.connect",
                "kdeconnect.clipboard.file",
            ]);
        }
        let mut outgoing = incoming.clone();
        if cfg!(feature = "files") {
            let share = "kdeconnect.share.request";
            let own = [
                "deskweave.files.folder",
                "deskweave.files.saved",
                "deskweave.files.rest",
            ];
            outgoing.extend([&[share][..], &own].concat());
            incoming.extend([&[share, "kdeconnect.share.request.update"][..], &own].concat());
        }
        let drive = [
            "deskweave.kvm.enter",
            "deskweave.kvm.leave",
            "deskweave.kvm.events",
            "deskweave.kvm.move",
            "deskweave.kvm.lock",
            "deskweave.kvm.ping",
            "deskweave.kvm.place",
            "deskweave.kvm.scaled",
        ];
        let driven = [
            "deskweave.kvm.lane",
            "deskweave.kvm.return",
            "deskweave.kvm.pong",
            "deskweave.kvm.place",
            "deskweave.kvm.scaled",
        ];
        if find(KVM_RECEIVE).expect("feature").built {
            incoming.extend(drive);
            outgoing.extend(driven);
        }
        if find(KVM_SEND).expect("feature").built {
            incoming.extend(driven);
            outgoing.extend(drive);
        }
        // Both features send the place. It is there once.
        for list in [&mut incoming, &mut outgoing] {
            let mut seen = Vec::new();
            list.retain(|t| {
                !seen.contains(t) && {
                    seen.push(*t);
                    true
                }
            });
        }
        if cfg!(feature = "notifications") {
            incoming.push("kdeconnect.notification");
            outgoing.extend([
                "kdeconnect.notification.request",
                "kdeconnect.notification.reply",
                "kdeconnect.notification.action",
            ]);
        }
        if cfg!(feature = "screen") {
            incoming.extend(["deskweave.screen.look", "deskweave.screen.show"]);
            outgoing.extend(["deskweave.screen.show", "deskweave.screen.look"]);
        }
        let all = features(&[]).capabilities(Some(&device));
        assert_eq!(all.outgoing, outgoing);
        assert_eq!(all.incoming, incoming);

        // Without the clipboard there are no images either.
        let caps = features(&[CLIPBOARD]).capabilities(Some(&device));
        assert!(!caps.incoming.iter().any(|t| t.contains("clipboard")));
    }
}
