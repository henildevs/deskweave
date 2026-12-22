// SPDX-License-Identifier: GPL-3.0-only

//! Every feature of the program, and the one gate that decides whether it runs. A feature is
//! declared here and nowhere else.

use std::cell::RefCell;

use deskweave_core::ipc::ErrorCode;
use log::warn;
use serde_json::{Value, json};

use crate::identity::Config;
use crate::packet;

pub const MDNS: &str = "mdns";
pub const CLIPBOARD: &str = "clipboard";
pub const CLIPBOARD_IMAGES: &str = "clipboard-images";
pub const FILES_RECEIVE: &str = "files-receive";
pub const FILES_SEND: &str = "files-send";
pub const KVM_RECEIVE: &str = "kvm-receive";
pub const KVM_SEND: &str = "kvm-send";
pub const NOTIFICATIONS_RECEIVE: &str = "notifications-receive";

pub struct Feature {
    pub id: &'static str,
    /// The key in `config.json` that holds its switch. What a feature needs is in the same one.
    pub section: &'static str,
    built: bool,
    needs: &'static [&'static str],
    /// The packet types it adds to our capability lists.
    incoming: &'static [&'static str],
    outgoing: &'static [&'static str],
    /// Its switch. The default is the one of [`Config`].
    switch: fn(&mut Config) -> &mut bool,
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
];
/// What the driven computer answers.
const KVM_DRIVEN_TYPES: &[&str] = &[
    packet::TYPE_KVM_LANE,
    packet::TYPE_KVM_RETURN,
    packet::TYPE_KVM_PONG,
];

static FEATURES: &[Feature] = &[
    Feature {
        id: MDNS,
        section: "mdns",
        built: cfg!(feature = "mdns"),
        needs: &[],
        incoming: &[],
        outgoing: &[],
        switch: |c| &mut c.mdns,
    },
    Feature {
        id: CLIPBOARD,
        section: "clipboard",
        built: cfg!(feature = "clipboard"),
        needs: &[],
        incoming: CLIPBOARD_TYPES,
        outgoing: CLIPBOARD_TYPES,
        switch: |c| &mut c.clipboard.sync,
    },
    Feature {
        id: CLIPBOARD_IMAGES,
        section: "clipboard",
        built: cfg!(feature = "clipboard"),
        needs: &[CLIPBOARD],
        incoming: &[packet::TYPE_CLIPBOARD_FILE],
        outgoing: &[packet::TYPE_CLIPBOARD_FILE],
        switch: |c| &mut c.clipboard.images,
    },
    Feature {
        id: FILES_RECEIVE,
        section: "files",
        built: cfg!(feature = "files"),
        needs: &[],
        incoming: &[packet::TYPE_SHARE, packet::TYPE_SHARE_UPDATE],
        outgoing: &[],
        switch: |c| &mut c.files.receive,
    },
    Feature {
        id: FILES_SEND,
        section: "files",
        built: cfg!(feature = "files"),
        needs: &[],
        incoming: &[],
        outgoing: &[packet::TYPE_SHARE],
        switch: |c| &mut c.files.send,
    },
    Feature {
        id: KVM_RECEIVE,
        section: "kvm",
        built: cfg!(feature = "kvm"),
        needs: &[],
        incoming: KVM_DRIVE_TYPES,
        outgoing: KVM_DRIVEN_TYPES,
        switch: |c| &mut c.kvm.receive,
    },
    Feature {
        id: KVM_SEND,
        section: "kvm",
        // On a Mac it comes with plan 04c.
        built: cfg!(all(feature = "kvm", target_os = "linux")),
        needs: &[],
        incoming: KVM_DRIVEN_TYPES,
        outgoing: KVM_DRIVE_TYPES,
        switch: |c| &mut c.kvm.send,
    },
    Feature {
        id: NOTIFICATIONS_RECEIVE,
        section: "notifications",
        built: cfg!(feature = "notifications"),
        needs: &[],
        incoming: &[packet::TYPE_NOTIFICATION],
        outgoing: &[
            packet::TYPE_NOTIFICATION_REQUEST,
            packet::TYPE_NOTIFICATION_REPLY,
            packet::TYPE_NOTIFICATION_ACTION,
        ],
        switch: |c| &mut c.notifications.receive,
    },
];

/// Why a feature cannot be changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal(pub ErrorCode, pub String);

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
    /// The user's choices, as saved. A policy never changes them.
    stored: RefCell<Config>,
    policy: Policy,
}

pub fn find(id: &str) -> Result<&'static Feature, Refusal> {
    let unknown = || Refusal(ErrorCode::NotFound, format!("unknown feature '{id}'"));
    FEATURES.iter().find(|f| f.id == id).ok_or_else(unknown)
}

impl Features {
    pub fn new(stored: Config, policy: Policy) -> Self {
        if let Policy::Off(ids) = &policy {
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

    /// The settings to use, and the gate: the user's, with every switch off that is locked or not
    /// built. A switch stays on if only something it needs is off.
    pub fn config(&self) -> Config {
        let mut config = self.stored();
        for f in FEATURES {
            if self.refusal(f).is_some() {
                *(f.switch)(&mut config) = false;
            }
        }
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
        Some(Refusal(ErrorCode::BadState, msg))
    }

    fn is_locked(&self, f: &Feature) -> bool {
        match &self.policy {
            Policy::None => false,
            Policy::Off(ids) => ids.iter().any(|id| id == f.id),
            Policy::AllOff => true,
        }
    }

    fn is_switched_on(&self, f: &Feature) -> bool {
        *(f.switch)(&mut self.stored.borrow_mut())
    }

    /// Whether the feature is built and not locked, and so is all it needs.
    pub fn check(&self, id: &str) -> Result<&'static Feature, Refusal> {
        let f = find(id)?;
        if let Some(refusal) = self.refusal(f) {
            return Err(refusal);
        }
        for need in f.needs {
            self.check(need)?;
        }
        Ok(f)
    }

    /// Built, switched on, not locked, and everything it needs runs.
    fn runs(&self, id: &str) -> bool {
        self.check(id)
            .is_ok_and(|f| self.is_switched_on(f) && f.needs.iter().all(|need| self.runs(need)))
    }

    /// Sets one switch in `config`, and returns its feature. A locked one can be switched off.
    pub fn switch(
        &self,
        config: &mut Config,
        id: &str,
        on: bool,
    ) -> Result<&'static Feature, Refusal> {
        let f = match find(id)? {
            f if f.built && !on => f,
            _ => self.check(id)?,
        };
        *(f.switch)(config) = on;
        Ok(f)
    }

    /// Like [`Self::switch`], and turns on what the feature needs. Returns what that was.
    pub fn switch_with_needs(
        &self,
        config: &mut Config,
        id: &str,
        on: bool,
    ) -> Result<Vec<&'static str>, Refusal> {
        let f = self.switch(config, id, on)?;
        let mut also = Vec::new();
        if on {
            for need in f.needs {
                if !*(find(need)?.switch)(config) {
                    also.push(*need);
                }
                also.extend(self.switch_with_needs(config, need, true)?);
            }
        }
        Ok(also)
    }

    /// The packet types of every feature that can be turned on, on or not: a peer learns them only
    /// when a link starts. KDE Connect ignores empty lists, so ping is always there.
    pub fn capabilities(&self) -> packet::Capabilities {
        let types = |list: fn(&Feature) -> &'static [&'static str]| {
            let available = FEATURES.iter().filter(|f| self.check(f.id).is_ok());
            let types = available.flat_map(|f| list(f).iter().copied());
            std::iter::once(packet::TYPE_PING).chain(types).collect()
        };
        packet::Capabilities {
            incoming: types(|f| f.incoming),
            outgoing: types(|f| f.outgoing),
        }
    }

    /// The answer of the control command `features`.
    pub fn list(&self) -> Value {
        let features: Vec<Value> = FEATURES
            .iter()
            .map(|f| {
                let on = self.is_switched_on(f);
                let state = if !f.built {
                    "not-built"
                } else if self.is_locked(f) {
                    "locked"
                } else if !on {
                    "off"
                } else if self.runs(f.id) {
                    "on"
                } else {
                    "needs"
                };
                json!({ "id": f.id, "on": on, "state": state, "needs": f.needs })
            })
            .collect();
        json!({ "features": features })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn features(ids: &[&str], locked: &[&str]) -> Features {
        let mut config = Config {
            mdns: false,
            ..Config::default()
        };
        for id in ids {
            *(find(id).expect("feature").switch)(&mut config) = true;
        }
        let locked = locked.iter().map(|id| (*id).to_owned()).collect();
        Features::new(config, Policy::Off(locked))
    }

    fn state(f: &Features, id: &str) -> String {
        let list = f.list();
        let all = list["features"].as_array().expect("list");
        let entry = all.iter().find(|e| e["id"] == id).expect("entry");
        entry["state"].as_str().expect("state").to_owned()
    }

    #[test]
    fn the_table_is_consistent() {
        let mut defaults = Config::default();
        for f in FEATURES {
            assert_eq!(
                *(f.switch)(&mut defaults),
                f.id == MDNS,
                "default of {}",
                f.id
            );
            for need in f.needs {
                assert_eq!(find(need).expect("known").section, f.section);
            }
        }
    }

    #[test]
    fn unknown_features_are_not_found() {
        let err = Features::default().check("nope").err().expect("error");
        assert_eq!(err.0, ErrorCode::NotFound);
    }

    #[test]
    #[cfg(not(feature = "clipboard"))]
    fn a_feature_that_is_not_built_never_runs() {
        let f = features(&[CLIPBOARD], &[]);
        assert!(!f.runs(CLIPBOARD) && !f.config().clipboard.sync);
        assert_eq!(state(&f, CLIPBOARD), "not-built");
        let err = f
            .switch(&mut f.stored(), CLIPBOARD, true)
            .err()
            .expect("error");
        assert_eq!(err.1, "feature 'clipboard' is not built into this program");
    }

    #[test]
    #[cfg(feature = "clipboard")]
    fn the_gate() {
        // switched on, locked: runs clipboard, runs images, states
        let both = &[CLIPBOARD, CLIPBOARD_IMAGES][..];
        for (on, locked, runs, states) in [
            (&[][..], &[][..], (false, false), ("off", "off")),
            (&[CLIPBOARD], &[], (true, false), ("on", "off")),
            (&[CLIPBOARD_IMAGES], &[], (false, false), ("off", "needs")),
            (both, &[], (true, true), ("on", "on")),
            (both, &[CLIPBOARD], (false, false), ("locked", "needs")),
            (both, &[CLIPBOARD_IMAGES], (true, false), ("on", "locked")),
            (both, &["other"], (true, true), ("on", "on")),
        ] {
            let f = features(on, locked);
            let case = format!("on {on:?}, locked {locked:?}");
            assert_eq!(
                (f.runs(CLIPBOARD), f.runs(CLIPBOARD_IMAGES)),
                runs,
                "{case}"
            );
            let got = (state(&f, CLIPBOARD), state(&f, CLIPBOARD_IMAGES));
            assert_eq!((got.0.as_str(), got.1.as_str()), states, "{case}");
            // A policy never changes what is saved.
            assert_eq!(f.stored().clipboard.sync, on.contains(&CLIPBOARD));
            let locked_off = locked.contains(&CLIPBOARD);
            assert_eq!(
                f.config().clipboard.sync,
                on.contains(&CLIPBOARD) && !locked_off
            );
        }
        let all_off = Features::new(features(both, &[]).stored(), Policy::AllOff);
        assert!(FEATURES.iter().all(|f| !all_off.runs(f.id)));
    }

    #[test]
    #[cfg(feature = "clipboard")]
    fn turning_on_brings_what_is_needed_or_changes_nothing() {
        let f = features(&[], &[]);
        let mut config = f.stored();
        let also = f.switch_with_needs(&mut config, CLIPBOARD_IMAGES, true);
        assert_eq!(also, Ok(vec![CLIPBOARD]));
        assert!(config.clipboard.sync && config.clipboard.images);
        let again = f.switch_with_needs(&mut config, CLIPBOARD_IMAGES, true);
        assert_eq!(again, Ok(vec![]));
        // Off leaves the others alone, so the images come back with the clipboard.
        assert_eq!(
            f.switch_with_needs(&mut config, CLIPBOARD, false),
            Ok(vec![])
        );
        assert!(!config.clipboard.sync && config.clipboard.images);

        let f = features(&[], &[CLIPBOARD]);
        let mut config = f.stored();
        let Refusal(code, msg) = f
            .switch_with_needs(&mut config, CLIPBOARD_IMAGES, true)
            .expect_err("locked need");
        assert_eq!(code, ErrorCode::BadState);
        assert_eq!(
            msg,
            "feature 'clipboard' is turned off by your administrator"
        );
        assert!(config == f.stored());
        assert!(f.switch(&mut config, CLIPBOARD, false).is_ok());
    }

    #[test]
    fn capabilities_hold_what_can_be_turned_on() {
        let none = Features::new(Config::default(), Policy::AllOff).capabilities();
        assert_eq!(none.incoming, ["kdeconnect.ping"]);
        assert_eq!(none.outgoing, ["kdeconnect.ping"]);

        let mut incoming = vec!["kdeconnect.ping"];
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
            outgoing.push(share);
            incoming.extend([share, "kdeconnect.share.request.update"]);
        }
        let drive = [
            "deskweave.kvm.enter",
            "deskweave.kvm.leave",
            "deskweave.kvm.events",
            "deskweave.kvm.move",
            "deskweave.kvm.lock",
            "deskweave.kvm.ping",
        ];
        let driven = [
            "deskweave.kvm.lane",
            "deskweave.kvm.return",
            "deskweave.kvm.pong",
        ];
        if find(KVM_RECEIVE).expect("feature").built {
            incoming.extend(drive);
            outgoing.extend(driven);
        }
        if find(KVM_SEND).expect("feature").built {
            incoming.extend(driven);
            outgoing.extend(drive);
        }
        if cfg!(feature = "notifications") {
            incoming.push("kdeconnect.notification");
            outgoing.extend([
                "kdeconnect.notification.request",
                "kdeconnect.notification.reply",
                "kdeconnect.notification.action",
            ]);
        }
        let all = features(&[], &[]).capabilities();
        assert_eq!(all.outgoing, outgoing);
        assert_eq!(all.incoming, incoming);

        // Without the clipboard there are no images either.
        let caps = features(&[], &[CLIPBOARD]).capabilities();
        assert!(!caps.incoming.iter().any(|t| t.contains("clipboard")));
    }
}
