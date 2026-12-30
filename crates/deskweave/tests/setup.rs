// SPDX-License-Identifier: GPL-3.0-only
//! One of two computers chooses for both, right after the number: "Setup packets" in `docs/protocol.md`. The rules are
//! tested in `src/setup.rs`; here two services do what they say.
#![cfg(all(feature = "kvm", feature = "clipboard", feature = "files", unix))]

mod common;

use common::peer::RawLinkPeer;
use common::{DaemonGuard, DaemonOptions, Gate, pair_by_number, wait_until};
use deskweave::packet::Packet;
use serde_json::{Value, json};

const ID: &str = "5123456789abcdef0123456789abcdef";

fn packet(what: &str, body: &Value) -> Packet {
    let body = body.as_object().expect("an object").clone();
    Packet::new(format!("deskweave.setup.{what}"), body)
}

fn setup(d: &DaemonGuard, id: &str) -> Value {
    d.find_device(id)
        .map_or(Value::Null, |d| d["setup"].clone())
}

fn does(d: &DaemonGuard, id: &str, what: &str, more: Value) -> Result<Value, Option<String>> {
    let mut args = more;
    (args["id"], args["do"]) = (json!(id), json!(what));
    let answer = d.ipc_call("setup", args);
    answer
        .result
        .ok_or_else(|| answer.error.expect("an error").why)
}

/// The features that this device may use, as they are saved.
fn rights(d: &DaemonGuard, id: &str) -> Vec<String> {
    let saved = d.saved_choice(id);
    let mut rights: Vec<String> = serde_json::from_value(saved).expect("a list");
    rights.sort();
    rights
}

#[test]
fn a_choice_without_a_number_changes_nothing() {
    let daemon = DaemonGuard::start(DaemonOptions::default());
    let peer = RawLinkPeer::connect_and_pair(&daemon, ID, "Laptop");
    let hears_the_end = || {
        let packets = peer.packets.lock().expect("lock");
        packets
            .iter()
            .any(|p| p.packet_type == "deskweave.setup.end" && p.body_str("why") == Some("over"))
    };
    assert!(!hears_the_end());
    peer.send(&packet(
        "choice",
        &json!({ "things": ["control", "files"], "way": "both" }),
    ));
    wait_until("the answer", hears_the_end);
    assert!(rights(&daemon, ID).is_empty());
    assert_eq!(setup(&daemon, ID), Value::Null);
    let refused = does(
        &daemon,
        ID,
        "choose",
        json!({ "things": ["files"], "way": "both" }),
    );
    assert_eq!(refused, Err(Some("over".to_owned())));
}

/// Two services that were connected with the number. The first one chooses.
struct Two(DaemonGuard, DaemonGuard);

impl Two {
    fn new(asks: DaemonOptions, other: DaemonOptions) -> Self {
        let two = Self(DaemonGuard::start(asks), DaemonGuard::start(other));
        two.link();
        pair_by_number(&two.0, &two.1);
        two.until("both know each other", || {
            two.setups()
                .iter()
                .all(|setup| setup["there"]["desktop"].is_string())
        });
        // The one where the number was typed.
        let asks = two.setups().map(|setup| setup["asks_here"] == true);
        assert!(asks[0] != asks[1], "{asks:?}");
        if !asks[0] {
            does(&two.0, &two.1.device_id, "take", json!({})).expect("taken");
            two.until("it moved", || two.setups()[1]["asks_here"] == false);
        }
        two
    }

    /// A right that changes ends the link. No test hears the calls that bring it back, so it is made here.
    fn link(&self) {
        let is_linked = |a: &DaemonGuard, b: &DaemonGuard| {
            let device = a.find_device(&b.device_id);
            device.is_some_and(|d| d["connected"] == true)
        };
        if !is_linked(&self.0, &self.1) || !is_linked(&self.1, &self.0) {
            let address = format!("127.0.0.1:{}", self.1.tcp_port);
            self.0.run_cli(&["connect", &address]);
        }
    }

    fn until(&self, what: &str, is_so: impl Fn() -> bool) {
        wait_until(what, || {
            self.link();
            is_so()
        });
    }

    fn setups(&self) -> [Value; 2] {
        [
            setup(&self.0, &self.1.device_id),
            setup(&self.1, &self.0.device_id),
        ]
    }

    fn rights(&self) -> [Vec<String>; 2] {
        [
            rights(&self.0, &self.1.device_id),
            rights(&self.1, &self.0.device_id),
        ]
    }

    fn choose(&self, things: &[&str], way: &str) {
        let args = json!({ "things": things, "way": way });
        does(&self.0, &self.1.device_id, "choose", args).expect("chosen");
    }

    fn until_on(&self, things: &[&str]) {
        self.until("the same at both", || {
            self.setups()
                .iter()
                .all(|setup| setup["on"] == json!(things))
        });
    }
}

const COPIES: [&str; 4] = [
    "clipboard-images-receive",
    "clipboard-images-send",
    "clipboard-receive",
    "clipboard-send",
];
const ALL: [&str; 8] = [
    "clipboard-images-receive",
    "clipboard-images-send",
    "clipboard-receive",
    "clipboard-send",
    "files-receive",
    "files-send",
    "kvm-receive",
    "kvm-send",
];

#[test]
fn one_choice_counts_on_both_and_stays_after_done() {
    let mut two = Two::new(DaemonOptions::default(), DaemonOptions::default());
    let [here, there] = two.setups();
    assert_eq!(
        (&here["asks_here"], &there["asks_here"]),
        (&json!(true), &json!(false))
    );
    assert!(
        here["seconds"]
            .as_u64()
            .is_some_and(|left| (500..=600).contains(&left))
    );
    assert_eq!(
        two.rights(),
        [Vec::<String>::new(), Vec::new()],
        "nothing is on before"
    );
    // Only one of them chooses.
    let args = json!({ "things": ["files"], "way": "both" });
    let refused = does(&two.1, &two.0.device_id, "choose", args);
    assert_eq!(refused, Err(Some("not_here".to_owned())));

    two.choose(&["control", "clipboard", "files"], "both");
    two.until_on(&["control", "clipboard", "files"]);
    assert_eq!(
        two.rights(),
        [ALL.map(str::to_owned), ALL.map(str::to_owned)]
    );
    does(&two.0, &two.1.device_id, "page", json!({ "page": "place" })).expect("told");
    two.until("the page", || two.setups()[1]["page"] == "place");

    // Only from the first to the second, with the pictures.
    two.choose(&["clipboard"], "from");
    two.until("the clipboard goes one way", || {
        two.rights()
            == [
                ["clipboard-images-receive", "clipboard-receive"],
                ["clipboard-images-send", "clipboard-send"],
            ]
    });
    two.until_on(&["clipboard"]);

    // "Choose here" on the other one, and only one way.
    does(&two.1, &two.0.device_id, "take", json!({})).expect("taken");
    two.until("it moved", || two.setups()[0]["asks_here"] == false);
    let args = json!({ "things": ["files"], "way": "to" });
    does(&two.1, &two.0.device_id, "choose", args).expect("chosen");
    two.until("one way", || {
        two.rights() == [["files-receive"], ["files-send"]]
    });
    two.until_on(&["files"]);

    does(&two.0, &two.1.device_id, "done", json!({})).expect("done");
    two.until("the end", || two.setups()[1]["ended"] == "done");
    assert_eq!(two.setups()[0], Value::Null, "it was seen here");
    does(&two.1, &two.0.device_id, "done", json!({})).expect("seen");
    two.until("nothing is left", || two.setups()[1].is_null());
    assert_eq!(two.rights(), [["files-receive"], ["files-send"]]);
    // After a restart, too.
    two.1.stop();
    let again = two.1.again(DaemonOptions::default());
    two.1 = again;
    assert_eq!(two.rights()[1], ["files-send"]);
    assert_eq!(two.setups()[1], Value::Null);
}

#[test]
fn a_restart_ends_it() {
    let mut two = Two::new(DaemonOptions::default(), DaemonOptions::default());
    two.choose(&["files"], "both");
    two.until_on(&["files"]);
    two.1.stop();
    let again = two.1.again(DaemonOptions::default());
    two.1 = again;
    two.until("the end", || two.setups()[0]["ended"] == "over");
    assert_eq!(two.setups()[1], Value::Null);
    assert_eq!(two.rights(), [["files-receive", "files-send"]; 2]);
}

#[test]
fn a_hand_on_one_side_ends_it_for_both() {
    let two = Two::new(DaemonOptions::default(), DaemonOptions::default());
    two.choose(&["clipboard", "files"], "both");
    two.until_on(&["clipboard", "files"]);
    two.1.choose("deny", &two.0.device_id, &["files"]);
    two.until("the end", || {
        two.setups().iter().all(|setup| setup["ended"] == "changed")
    });
    let refused = does(
        &two.0,
        &two.1.device_id,
        "choose",
        json!({ "things": ["files"], "way": "both" }),
    );
    assert_eq!(refused, Err(Some("over".to_owned())));
    assert_eq!(two.rights()[1], COPIES);
    assert_eq!(two.setups()[1]["on"], json!(["clipboard"]));
}

#[test]
fn turning_everything_off_ends_it() {
    let two = Two::new(DaemonOptions::default(), DaemonOptions::default());
    two.choose(&["files"], "both");
    two.until_on(&["files"]);
    assert!(two.1.run_cli(&["pause", "on"]).status.success());
    two.until("the end", || {
        two.setups().iter().all(|setup| setup["ended"] == "changed")
    });
    let more = json!({ "things": ["control", "files"], "way": "both" });
    let refused = does(&two.0, &two.1.device_id, "choose", more);
    assert_eq!(refused, Err(Some("over".to_owned())));
    assert!(two.1.run_cli(&["pause", "off"]).status.success());
    assert_eq!(two.rights()[1], ["files-receive", "files-send"]);
}

/// The disk holds what was chosen, and meanwhile somebody here ends it.
#[test]
fn what_is_still_being_saved_at_the_end_does_not_come_on() {
    for by_hand in [false, true] {
        let gate = Gate::new();
        let slow = DaemonOptions {
            env: vec![(
                "DESKWEAVE_TEST_SYNC_GATE",
                gate.path().display().to_string(),
            )],
            ..DaemonOptions::default()
        };
        let two = Two::new(DaemonOptions::default(), slow);
        gate.close();
        two.choose(&["control"], "both");
        gate.wait();
        let id = &two.0.device_id;
        std::thread::scope(|scope| {
            scope.spawn(|| match by_hand {
                true => two.1.choose("allow", id, &["files-receive"]),
                false => assert!(two.1.run_cli(&["pause", "on"]).status.success()),
            });
            // It is over before the disk goes on.
            wait_until("the end", || setup(&two.1, id)["ended"] == "changed");
            gate.open();
        });
        // Whatever waited for the disk was there before this one.
        two.1.choose("allow", id, &["notifications-receive"]);
        let left: &[&str] = match by_hand {
            true => &["files-receive", "notifications-receive"],
            false => &["notifications-receive"],
        };
        two.until("it is saved so", || two.rights()[1] == left);
        assert!(two.rights()[0].is_empty());
    }
}

fn locks(what: &str) -> (tempfile::TempDir, DaemonOptions) {
    let tmp = DaemonGuard::new_temp();
    let options = DaemonOptions {
        policy: Some(common::policy(&tmp, &[what])),
        ..DaemonOptions::default()
    };
    (tmp, options)
}

#[test]
fn a_lock_on_either_side_wins() {
    for i in [0, 1] {
        let (_tmp, locked) = locks("kvm-receive");
        let two = match i {
            0 => Two::new(locked, DaemonOptions::default()),
            _ => Two::new(DaemonOptions::default(), locked),
        };
        assert!(
            two.setups()
                .iter()
                .all(|setup| setup["locked"] == json!(["control"]))
        );
        two.choose(&["control", "files"], "both");
        two.until_on(&["files"]);
        let is = ["files-receive".to_owned(), "files-send".to_owned()];
        assert_eq!(two.rights(), [is.clone(), is]);
    }
}

#[test]
fn the_place_is_chosen_before_the_mouse_may_go_there() {
    let two = Two::new(DaemonOptions::default(), DaemonOptions::default());
    let (typed, shown) = (&two.0.device_id, &two.1.device_id);
    let place = json!({ "place": { "device": shown, "edge": "right" } });
    assert!(two.0.ipc_call("kvm", place).ok);
    two.choose(&["control"], "to");
    two.until_on(&["control"]);
    two.until("the opposite place", || {
        let kvm = two.1.ipc_call("kvm", json!({})).result.expect("kvm");
        kvm["neighbours"] == json!({ "left": typed })
    });
}

/// Both do it in the same moment.
#[test]
fn who_takes_it_while_the_other_one_chooses_counts() {
    let two = Two::new(DaemonOptions::default(), DaemonOptions::default());
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let args = json!({ "things": ["control", "files"], "way": "both" });
            let chosen = does(&two.0, &two.1.device_id, "choose", args);
            // Or the other one was quicker, and it is known here already.
            assert!(
                matches!(
                    chosen.as_ref().map_err(Option::as_deref),
                    Ok(_) | Err(Some("not_here"))
                ),
                "{chosen:?}"
            );
        });
        scope.spawn(|| does(&two.1, &two.0.device_id, "take", json!({})).expect("taken"));
    });
    // Whichever came first, both have the same.
    two.until("both are quiet", || {
        let setups = two.setups();
        setups[0]["asks_here"] == false
            && setups[1]["asks_here"] == true
            && setups.iter().all(|setup| setup["waits"] == false)
    });
    let setups = two.setups();
    assert_eq!(setups[0]["on"], setups[1]["on"]);
    let rights = two.rights();
    assert_eq!(rights[0], rights[1]);
    let is_on = setups[0]["on"] == json!(["control", "files"]);
    assert_eq!(rights[0].is_empty(), !is_on, "{setups:?}");
}

/// The side that somebody chose is taken by a third computer on the other side. Whoever chooses then, it is so on both.
#[test]
fn a_side_that_is_taken_there_is_chosen_anew_from_either_side() {
    let two = Two::new(DaemonOptions::default(), DaemonOptions::default());
    let ids = [&two.0, &two.1].map(|d| d.device_id.clone());
    let kvm = |i: usize, args| {
        let answer = [&two.0, &two.1][i].ipc_call("kvm", args);
        answer.result.expect("the places")
    };
    let place = |i, id: &str, edge| {
        kvm(i, json!({ "place": { "device": id, "edge": edge } }));
    };
    // Where the other one stands, and where it says that it stands.
    let places = |i: usize| {
        let (all, it) = (kvm(i, json!({})), &ids[1 - i]);
        let edge = ["left", "right", "top", "bottom"].map(Value::from);
        let mut edge = edge
            .into_iter()
            .filter(|edge| all["neighbours"][edge.as_str().expect("a word")] == json!(it));
        (edge.next().unwrap_or_default(), all["told"][it].clone())
    };
    let takes = |i: usize| {
        does([&two.0, &two.1][i], &ids[1 - i], "take", json!({})).expect("taken");
        two.until("it has moved", || {
            let asks = two.setups().map(|setup| setup["asks_here"] == true);
            asks[i] && !asks[1 - i]
        });
    };
    let agree = |here: &str, there: &str| {
        two.until("both agree", || {
            let is = |edge: &str| (json!(edge), json!(edge));
            places(0) == is(here) && places(1) == is(there)
        });
    };
    two.choose(&["control"], "both");
    two.until_on(&["control"]);
    let _third = [0, 1].map(|i| {
        let peer = RawLinkPeer::connect_and_pair([&two.0, &two.1][i], ID, "Laptop");
        place(i, ID, "right");
        peer
    });

    // The second one chooses, and there the right side is taken.
    takes(1);
    place(1, &ids[0], "left");
    two.until("the first one says that they differ", || {
        places(0) == (json!(null), json!("right"))
    });
    takes(0);
    assert_eq!(places(1).0, "left", "the button alone moves nothing");
    place(0, &ids[1], "top");
    agree("top", "bottom");

    // Now the other way round: the first one chooses the left side, and on the second one the right side is taken. However
    // often it is pressed, that uses up no move.
    place(0, &ids[1], "left");
    let differ = || places(0).0 == "left" && places(1) == (json!("bottom"), json!("right"));
    two.until("the second one says that they differ", differ);
    for _ in 0..10 {
        takes(0);
    }
    assert!(differ());
    takes(1);
    agree("top", "bottom");
    place(1, &ids[0], "top");
    agree("bottom", "top");

    // Both choose a side that is taken there. It does not come later either, when all is over and the third one goes.
    kvm(0, json!({ "unplace": ids[1] }));
    two.until("it stands nowhere", || {
        [0, 1].iter().all(|i| places(*i).0.is_null())
    });
    takes(1);
    place(1, &ids[0], "left");
    takes(0);
    place(0, &ids[1], "left");
    let differ = || places(1) == (json!("left"), json!("right"));
    two.until("the second one says that they differ", differ);
    does(&two.0, &ids[1], "done", json!({})).expect("done");
    kvm(1, json!({ "unplace": ID }));
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(differ(), "{:?}", places(1));
}

/// Both have chosen a side while there was no link. Whoever presses "Choose the side" ends that, also without another side, and
/// also the one that chooses for both already.
#[test]
fn both_chose_before_the_link_and_the_button_ends_it() {
    for i in [0, 1] {
        let two = Two::new(DaemonOptions::default(), DaemonOptions::default());
        let both = [&two.0, &two.1];
        let it = [1, 0].map(|other: usize| both[other].device_id.clone());
        let kvm = |i: usize, args| both[i].ipc_call("kvm", args).result.expect("the places");
        let differs = |i: usize, edge: &str| kvm(i, json!({}))["told"][&it[i]] == json!(edge);
        two.choose(&["control"], "both");
        two.until_on(&["control"]);
        // A right that changes ends the link.
        two.choose(&["control", "files"], "both");
        wait_until("the link has ended", || {
            both.iter()
                .zip(&it)
                .all(|(d, id)| d.find_device(id).is_some_and(|d| d["connected"] == false))
        });
        for (i, edge) in ["top", "left"].into_iter().enumerate() {
            kvm(i, json!({ "place": { "device": it[i], "edge": edge } }));
        }
        two.until_on(&["control", "files"]);
        two.until("both say that they differ", || {
            differs(0, "right") && differs(1, "bottom")
        });
        assert_eq!(two.setups()[0]["asks_here"], true);
        does(both[i], &it[i], "take", json!({})).expect("taken");
        let [here, there] = [["top", "bottom"], ["right", "left"]][i];
        two.until("both agree", || {
            let is = |i: usize, edge: &str| kvm(i, json!({}))["neighbours"][edge] == json!(it[i]);
            is(0, here) && is(1, there) && differs(0, here) && differs(1, there)
        });
    }
}

#[test]
fn done_right_after_the_choice_is_no_loss() {
    let two = Two::new(DaemonOptions::default(), DaemonOptions::default());
    two.choose(&["files"], "both");
    let done = does(&two.0, &two.1.device_id, "done", json!({}));
    assert_eq!(done.expect("done")["setup"], Value::Null);
    two.until("the end", || two.setups()[1]["ended"] == "done");
    let is = ["files-receive".to_owned(), "files-send".to_owned()];
    two.until("the files at both", || {
        two.rights() == [is.clone(), is.clone()]
    });
}

/// A Mac is not tried here: the one that runs the tests has given the permission already.
#[cfg(all(target_os = "linux", feature = "kvm-portal"))]
#[test]
fn a_desktop_that_asks_waits_for_its_page_and_may_be_unable_to() {
    // No such desktop is there, but the service believes that it would ask.
    let asks = DaemonOptions {
        env: vec![
            ("XDG_CURRENT_DESKTOP", "GNOME".to_owned()),
            ("XDG_SESSION_TYPE", "wayland".to_owned()),
        ],
        ..DaemonOptions::default()
    };
    let two = Two::new(DaemonOptions::default(), asks);
    two.choose(&["control", "files"], "to");
    two.until_on(&["files"]);
    two.until("the question", || {
        two.setups()[0]["there"]["asks"] == "controlled"
    });
    assert_eq!(
        two.setups()[1]["here"],
        json!({ "asks": "controlled", "desktop": "gnome", "refused": false })
    );
    assert_eq!(two.rights(), [["files-send"], ["files-receive"]]);
    does(&two.1, &two.0.device_id, "ask", json!({})).expect("asked");
    // There is nothing that could ask, and that is no question for ever.
    two.until("it cannot", || {
        two.setups().iter().all(|setup| {
            let cannot = setup["cannot"].as_array().expect("a list");
            cannot.contains(&json!("control")) && setup["waits"] == false
        })
    });
    let setups = two.setups();
    assert_eq!(setups[0]["there"]["asks"], Value::Null);
    assert_eq!(setups[0]["on"], json!(["files"]));
    two.until("the right is off again", || {
        two.rights() == [["files-send"], ["files-receive"]]
    });
    // Chosen again, it is tried again.
    two.choose(&["files"], "to");
    two.until_on(&["files"]);
    two.choose(&["control", "files"], "to");
    two.until("the question once more", || {
        two.setups()[0]["there"]["asks"] == "controlled"
    });
}
