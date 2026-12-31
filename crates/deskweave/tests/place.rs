// SPDX-License-Identifier: GPL-3.0-only
//! Two computers stand opposite each other, whoever says so: "Place packet" in `docs/protocol.md`.
#![cfg(all(feature = "kvm", unix))]

mod common;

use std::fs;
use std::thread;
use std::time::{Duration, Instant};

use common::peer::RawLinkPeer;
use common::{DaemonGuard, DaemonOptions, Gate, WAIT_TIMEOUT, wait_until};
use deskweave::packet::{Packet, TYPE_KVM_PLACE};
use serde_json::{Value, json};

const ID: &str = "5123456789abcdef0123456789abcdef";
const THIRD: &str = "6123456789abcdef0123456789abcdef";
const BOTH: &[&str] = &["control", "be-controlled"];

fn kvm(d: &DaemonGuard, args: Value) -> Value {
    let answer = d.ipc_call("kvm", args.as_object().expect("an object").clone());
    answer
        .result
        .unwrap_or_else(|| panic!("{:?}", answer.error))
}

fn places(d: &DaemonGuard) -> Value {
    kvm(d, json!({}))["neighbours"].clone()
}

fn place(d: &DaemonGuard, id: &str, edge: &str) {
    kvm(d, json!({ "place": { "device": id, "edge": edge } }));
}

fn start() -> DaemonGuard {
    DaemonGuard::start(DaemonOptions {
        allow: BOTH,
        ..DaemonOptions::default()
    })
}

fn says(edge: impl Into<Value>, chosen: bool) -> Packet {
    let body = json!({ "edge": edge.into(), "chosen": chosen });
    Packet::new(TYPE_KVM_PLACE, body.as_object().expect("an object").clone())
}

/// What this peer was told since its link began, without the edges that are taken.
fn heard(peer: &RawLinkPeer) -> Vec<Value> {
    split(peer).0
}

/// Each list of taken edges that it was told.
fn lists(peer: &RawLinkPeer) -> Vec<Value> {
    split(peer).1
}

fn split(peer: &RawLinkPeer) -> (Vec<Value>, Vec<Value>) {
    let packets = peer.packets.lock().expect("lock");
    let ours = packets.iter().filter(|p| p.packet_type == TYPE_KVM_PLACE);
    ours.map(|p| {
        let mut body = p.body.clone();
        let taken = body.remove("taken").expect("the edges");
        (body.into(), taken)
    })
    .unzip()
}

/// Everything that the peer has sent was read.
fn is_read(d: &DaemonGuard, peer: &RawLinkPeer) {
    let pings = || d.find_device(&peer.id).expect("listed")["pings_received"].clone();
    let before = pings();
    peer.send(&Packet::ping(None));
    wait_until("the ping", || pings() != before);
}

/// Whether nobody here has chosen the place of this device.
fn follows(d: &DaemonGuard, id: &str) -> Value {
    let record = fs::read_to_string(d.trusted_path(id)).expect("a record");
    serde_json::from_str::<Value>(&record).expect("JSON")["placeFollows"].clone()
}

/// Waits until each service here has the device at this edge and nowhere else, has last heard the same from it, and has noted
/// that the next choice counts, whoever makes it. The note alone does not show that: it can still be the one from before the
/// choice. After a move there and back at once an older word may still be on its way, so there look once more a bit later.
fn until_agreed(sides: &[(&DaemonGuard, &str, &str)]) {
    let deadline = Instant::now() + WAIT_TIMEOUT;
    while let Err(why) = is_agreed(sides) {
        assert!(Instant::now() < deadline, "they do not agree: {why}");
        thread::sleep(Duration::from_millis(25));
    }
}

fn is_agreed(sides: &[(&DaemonGuard, &str, &str)]) -> Result<(), String> {
    for (d, id, edge) in sides {
        let now = kvm(d, json!({}));
        let is = json!([now["neighbours"], now["told"][id], follows(d, id)]);
        if is != json!([{ *edge: id }, edge, true]) {
            return Err(format!("{id} at {edge}, but places, told, follows: {is}"));
        }
    }
    Ok(())
}

fn connect(a: &DaemonGuard, b: &DaemonGuard) {
    let address = format!("127.0.0.1:{}", b.tcp_port);
    wait_until("a link", || {
        a.run_cli(&["connect", &address]);
        common::are_connected(a, b)
    });
}

/// Two services that know each other, and let each other do both.
fn two() -> (DaemonGuard, DaemonGuard) {
    let (a, b) = (start(), start());
    connect(&a, &b);
    common::pair_by_number(&a, &b);
    for (x, y) in [(&a, &b), (&b, &a)] {
        x.choose("allow", &y.device_id, BOTH);
    }
    connect(&a, &b);
    wait_until("both know the word", || {
        let knows =
            |x: &DaemonGuard, y: &DaemonGuard| !kvm(x, json!({}))["told"][&y.device_id].is_null();
        // It is null, too, as long as nothing was told.
        knows(&a, &b) || kvm(&a, json!({}))["told"].get(&b.device_id).is_some()
    });
    (a, b)
}

#[test]
fn the_other_one_takes_the_opposite_place_and_the_last_choice_counts() {
    let (a, b) = two();
    let (ida, idb) = (a.device_id.clone(), b.device_id.clone());
    place(&a, &idb, "right");
    wait_until("the opposite", || places(&b) == json!({ "left": ida }));
    // Both agree, so it does not matter who chooses the next time.
    until_agreed(&[(&a, &idb, "right")]);
    place(&b, &ida, "top");
    wait_until("the way back", || places(&a) == json!({ "bottom": idb }));
    until_agreed(&[(&b, &ida, "top")]);
    // Taken away: there, too.
    kvm(&a, json!({ "unplace": idb }));
    wait_until("nowhere", || places(&b) == json!({}));
    // That is no choice of B, so it follows the next one, too.
    assert_eq!(follows(&b, &ida), true);
    place(&a, &idb, "left");
    wait_until("the opposite", || places(&b) == json!({ "right": ida }));
    assert_eq!(places(&a), json!({ "left": idb }));
}

#[test]
fn two_choices_that_differ_move_nothing_until_one_gives_in() {
    let d = start();
    let peer = RawLinkPeer::connect_and_pair(&d, ID, "Laptop");
    assert_eq!(follows(&d, ID), true);
    place(&d, ID, "right");
    wait_until("it was told", || {
        heard(&peer).last() == Some(&json!({ "edge": "left", "chosen": true }))
    });
    wait_until("saved", || follows(&d, ID) == false);
    // At the same moment somebody chose there, too.
    peer.send(&says("left", true));
    is_read(&d, &peer);
    let now = kvm(&d, json!({}));
    assert_eq!(
        (&now["neighbours"], &now["told"]),
        (&json!({ "right": ID }), &json!({ ID: "left" }))
    );

    // The button of the app is a choice like any other. It is what the other one said, so they agree.
    kvm(&d, json!({ "places": { "left": ID } }));
    wait_until("it was told", || {
        heard(&peer).last() == Some(&json!({ "edge": "right", "chosen": true }))
    });
    wait_until("saved", || follows(&d, ID) == true);
    peer.send(&says("top", true));
    wait_until("it follows", || places(&d) == json!({ "top": ID }));
    // That is no choice of anybody here.
    wait_until("it was told", || {
        heard(&peer).last() == Some(&json!({ "edge": "bottom", "chosen": false }))
    });
    let told = || kvm(&d, json!({}))["told"][ID].clone();
    assert_eq!(told(), "top");
    // Both agreed on that. Now it is an old word, and no other choice.
    place(&d, ID, "bottom");
    assert_eq!(told(), "none");
    // Nobody wants it here, but it has a place for this one: the app can offer it.
    kvm(&d, json!({ "unplace": ID }));
    peer.send(&says("left", true));
    is_read(&d, &peer);
    assert_eq!((places(&d), told()), (json!({}), json!("left")));
}

/// Somebody moves it and moves it back at once. What the other one says to the first move comes late.
#[test]
fn a_place_that_is_taken_back_at_once_is_a_choice_too() {
    let d = start();
    let peer = RawLinkPeer::connect_and_pair(&d, ID, "Laptop");
    place(&d, ID, "right");
    peer.send(&says("right", false));
    until_agreed(&[(&d, ID, "right")]);
    place(&d, ID, "top");
    place(&d, ID, "right");
    let choice = |edge: &str| json!({ "edge": edge, "chosen": true });
    is_read(&d, &peer);
    assert_eq!(
        heard(&peer)[1..],
        [choice("left"), choice("bottom"), choice("left")]
    );
    for late in ["top", "right"] {
        peer.send(&says(late, false));
    }
    is_read(&d, &peer);
    assert_eq!(places(&d), json!({ "right": ID }));
    // It ends there: no word brings another one.
    assert_eq!(heard(&peer).len(), 4);
}

#[test]
fn two_real_ones_agree_however_fast_somebody_chooses() {
    let (a, b) = two();
    let (ida, idb) = (a.device_id.clone(), b.device_id.clone());
    let both = [(&a, &*idb, "right"), (&b, &*ida, "left")];
    place(&a, &idb, "right");
    until_agreed(&both);
    // In turn, as a place follows only so often.
    for (i, wait) in [1, 4, 15, 40, 100].into_iter().enumerate() {
        let (d, id, edge) = [(&b, &ida, "left"), (&a, &idb, "right")][i % 2];
        place(d, id, "top");
        thread::sleep(Duration::from_millis(wait));
        place(d, id, edge);
        until_agreed(&both);
    }
    thread::sleep(Duration::from_millis(500));
    // It stays so. The file can be later than what they say: nobody waits for the disk here.
    until_agreed(&both);
}

/// Both choose at the same moment, and both take it back: it ends, and the same on both.
#[test]
fn two_that_choose_at_once_do_not_chase_each_other() {
    let (a, b) = two();
    let (ida, idb) = (a.device_id.clone(), b.device_id.clone());
    place(&a, &idb, "right");
    until_agreed(&[(&a, &idb, "right"), (&b, &ida, "left")]);
    thread::scope(|both| {
        both.spawn(|| ["top", "right"].map(|edge| place(&a, &idb, edge)));
        both.spawn(|| ["top", "left"].map(|edge| place(&b, &ida, edge)));
    });
    let moved = || {
        let said = |d: &DaemonGuard| d.stderr_text().matches("follows what it told").count();
        said(&a) + said(&b)
    };
    wait_until("both agree", || {
        places(&a) == json!({ "right": idb }) && places(&b) == json!({ "left": ida })
    });
    thread::sleep(Duration::from_millis(500));
    assert!(moved() <= 5, "one before, and at most two on each side");
    assert_eq!(places(&a), json!({ "right": idb }));
    assert_eq!(places(&b), json!({ "left": ida }));
}

/// Each takes over what the other one had chosen, in the same moment. Then nobody follows, so both have to say it.
#[test]
fn two_that_give_in_at_once_say_that_they_differ() {
    let told = |d: &DaemonGuard, id: &str| kvm(d, json!({}))["told"][id].clone();
    let d = start();
    let peer = RawLinkPeer::connect_and_pair(&d, ID, "Laptop");
    place(&d, ID, "right");
    peer.send(&says("right", false));
    until_agreed(&[(&d, ID, "right")]);
    peer.send(&says("top", false));
    is_read(&d, &peer);
    assert_eq!(
        (told(&d, ID), places(&d)),
        (json!("top"), json!({ "right": ID }))
    );

    let (a, b) = two();
    let (ida, idb) = (a.device_id.clone(), b.device_id.clone());
    let none = json!("none");
    // Just paired: nobody has a place, and nobody says one.
    wait_until("both have told", || {
        told(&a, &idb) == none && told(&b, &ida) == none
    });
    place(&a, &idb, "right");
    until_agreed(&[(&a, &idb, "right"), (&b, &ida, "left")]);
    for edge in ["top", "bottom"] {
        thread::scope(|both| {
            both.spawn(|| place(&a, &idb, edge));
            both.spawn(|| place(&b, &ida, edge));
        });
        // Who was a moment later may have been followed. Else both know what the other one means.
        let is_said = || {
            let at = |d| places(d).as_object().and_then(|p| p.keys().next().cloned());
            let (here, there) = (at(&a), at(&b));
            let fits = [("top", "bottom"), ("bottom", "top")]
                .iter()
                .any(|pair| (here.as_deref(), there.as_deref()) == (Some(pair.0), Some(pair.1)));
            // Another place than the own one, or it says nothing to anybody.
            let differs = |told: Value, own: Option<String>| {
                told.as_str()
                    .is_some_and(|told| told != "none" && Some(told) != own.as_deref())
            };
            fits || differs(told(&a, &idb), here) && differs(told(&b, &ida), there)
        };
        wait_until("they agree, or both say it", is_said);
        thread::sleep(Duration::from_millis(300));
        assert!(is_said(), "{edge}");
    }
}

/// What was told belongs to the link: the next one starts without it, and nothing moves by an old word.
#[test]
fn a_new_link_forgets_what_was_told() {
    let d = start();
    let mut peer = RawLinkPeer::connect_and_pair(&d, ID, "Laptop");
    let told = || kvm(&d, json!({}))["told"][ID].clone();
    peer.send(&says("left", true));
    wait_until("it follows", || places(&d) == json!({ "left": ID }));
    assert_eq!(told(), "left");
    peer.connect_again(&d);
    is_read(&d, &peer);
    assert_eq!(told(), json!(null));
}

/// Nor does it count for a choice in between: its edge may be free by now, and it has to hear that this is a choice.
#[test]
fn a_choice_while_the_other_one_is_away_is_told_as_one() {
    let d = start();
    let mut peer = RawLinkPeer::connect_and_pair(&d, ID, "Laptop");
    let taken = json!({ "edge": "none", "taken": ["left"] });
    let taken = taken.as_object().expect("an object").clone();
    peer.send(&Packet::new(TYPE_KVM_PLACE, taken));
    let there = || kvm(&d, json!({}))["takenThere"][ID].clone();
    wait_until("its edge is taken", || there() == json!(["right"]));
    peer.hang_up();
    wait_until("it is away", || {
        d.find_device(ID).is_some_and(|it| it["connected"] != true)
    });
    place(&d, ID, "right");
    peer.connect_again(&d);
    is_read(&d, &peer);
    assert_eq!(heard(&peer), [json!({ "edge": "left", "chosen": true })]);
}

#[test]
fn a_follower_is_not_followed_and_a_third_one_never_moves() {
    let d = start();
    let peer = RawLinkPeer::connect_and_pair(&d, ID, "Laptop");
    let third = RawLinkPeer::connect_and_pair(&d, THIRD, "Studio");
    peer.send(&says("left", false));
    is_read(&d, &peer);
    assert_eq!(places(&d), json!({}));

    place(&d, THIRD, "left");
    peer.send(&says("left", true));
    is_read(&d, &peer);
    assert_eq!(places(&d), json!({ "left": THIRD }));
    // It hears that, once, and not who stands there. The third one hears nothing of it.
    place(&d, THIRD, "left");
    is_read(&d, &peer);
    is_read(&d, &third);
    assert_eq!(lists(&peer), [json!([]), json!(["left"])]);
    assert_eq!(lists(&third), [json!([]), json!([])]);
    drop(third);

    // What is no edge says nothing, and the link lives.
    for odd in [json!("Secret"), json!(null), json!(5), json!(["top"])] {
        peer.send(&says(odd, true));
    }
    is_read(&d, &peer);
    assert_eq!(kvm(&d, json!({}))["told"][ID], "left");
    assert!(!d.stderr_text().contains("Secret"));

    // Its edge is free again. Nobody thinks of the old choice any more, so only a new one counts.
    kvm(&d, json!({ "unplace": THIRD }));
    is_read(&d, &peer);
    is_read(&d, &peer);
    assert_eq!(places(&d), json!({}));
    assert_eq!(lists(&peer).last(), Some(&json!([])));
    peer.send(&says("left", true));
    wait_until("it follows", || places(&d) == json!({ "left": ID }));
}

/// The one that chose an edge which is taken over there does not hold on to that: the next choice counts on both.
#[test]
fn a_choice_that_is_refused_does_not_stand_in_the_way_of_the_next_one() {
    let (a, b) = two();
    let third = RawLinkPeer::connect_and_pair(&b, THIRD, "Studio");
    let there = || kvm(&a, json!({}))["takenThere"][&b.device_id].clone();
    assert_eq!(there(), json!([]));
    place(&b, THIRD, "right");
    wait_until("the edge is taken there", || there() == json!(["left"]));

    place(&a, &b.device_id, "left");
    let told = || kvm(&b, json!({}))["told"][&a.device_id].clone();
    wait_until("the word is there", || told() == "right");
    assert_eq!(places(&b), json!({ "right": THIRD }));
    assert_eq!(follows(&a, &b.device_id), true);

    kvm(
        &b,
        json!({ "places": { "right": THIRD, "top": a.device_id } }),
    );
    wait_until("it follows", || {
        places(&a) == json!({ "bottom": b.device_id })
    });

    // It is unpaired: nobody moves, and the edge is free.
    b.run_cli(&["unpair", THIRD]);
    wait_until("the edge is free", || there() == json!([]));
    assert_eq!(places(&a), json!({ "bottom": b.device_id }));
    drop(third);
}

#[test]
fn a_flood_of_places_moves_it_a_few_times() {
    let d = start();
    let peer = RawLinkPeer::connect_and_pair(&d, ID, "Laptop");
    peer.send(&says("left", true));
    let moves = || d.stderr_text().matches("follows what it told").count();
    wait_until("it follows", || moves() == 1);
    assert_eq!(places(&d), json!({ "left": ID }));
    let many: Vec<_> = (0..200)
        .map(|i| says(["top", "none", "right"][i % 3], true))
        .collect();
    peer.send_together(&many);
    is_read(&d, &peer);
    let moved = moves();
    assert!((1..=6).contains(&moved), "{moved}");
    // The first one and 29 of these counted.
    assert_eq!(kvm(&d, json!({}))["told"][ID], "none");
    assert!(!peer.is_closed());
}

#[test]
fn without_the_right_or_with_a_lock_a_word_changes_nothing() {
    let tmp = DaemonGuard::new_temp();
    for off in [vec![], vec!["kvm-send"], vec!["kvm-send", "kvm-receive"]] {
        let d = DaemonGuard::start(DaemonOptions {
            policy: Some(common::policy(&tmp, &off)),
            ..DaemonOptions::default()
        });
        let mut peer = RawLinkPeer::connect_and_pair(&d, ID, "Laptop");
        // Without a lock it may use only the clipboard.
        match off.len() {
            0 => peer.choose(&d, "allow", &["clipboard"]),
            1 => peer.choose(&d, "allow", &["be-controlled"]),
            _ => {}
        }
        peer.send(&says("left", true));
        is_read(&d, &peer);
        let config = fs::read_to_string(d.config_dir.join("config.json")).unwrap_or_default();
        assert!(!config.contains(ID), "{off:?}: {config}");
        if off.len() < 2 {
            assert_eq!(places(&d), json!({}), "{off:?}");
        }
        assert_eq!(heard(&peer).len(), usize::from(off.len() == 1), "{off:?}");
    }
}

#[test]
fn an_older_one_is_told_nothing_and_the_app_knows_that() {
    let d = start();
    let mut old = common::capabilities();
    old.incoming.retain(|t| *t != TYPE_KVM_PLACE);
    old.outgoing.retain(|t| *t != TYPE_KVM_PLACE);
    let old = RawLinkPeer::connect_and_pair_as(&d, ID, "Old", old);
    let new = RawLinkPeer::connect_and_pair(&d, THIRD, "New");
    let told = || kvm(&d, json!({}))["told"].clone();
    assert!(!told().as_object().expect("a map").contains_key(ID));
    assert!(told().as_object().expect("a map").contains_key(THIRD));
    place(&d, ID, "right");
    is_read(&d, &old);
    assert_eq!(heard(&old), Vec::<Value>::new());
    is_read(&d, &new);
    let nowhere = json!({ "edge": "none", "chosen": false });
    assert_eq!(heard(&new), [nowhere.clone(), nowhere]);
    let last = lists(&new).pop();
    assert_eq!(last, Some(json!(["right"])), "only the edge, not who");
}

#[test]
fn a_new_pairing_starts_anew_and_an_old_record_counts_as_chosen() {
    let d = start();
    let peer = RawLinkPeer::connect_and_pair(&d, ID, "Laptop");
    place(&d, ID, "right");
    kvm(&d, json!({ "unplace": ID }));
    // Somebody took it away here, so it stays away.
    peer.send(&says("left", true));
    is_read(&d, &peer);
    assert_eq!(places(&d), json!({}));
    wait_until("saved", || follows(&d, ID) == false);

    assert!(d.run_cli(&["unpair", ID]).status.success());
    drop(peer);
    let peer = RawLinkPeer::connect_and_pair(&d, ID, "Laptop");
    assert_eq!(follows(&d, ID), true);
    peer.send(&says("left", true));
    wait_until("it follows", || places(&d) == json!({ "left": ID }));
}

/// Its place was kept. So it is taken again from that moment on, and the others hear that.
#[test]
fn one_that_is_paired_again_takes_its_edge_again() {
    let d = start();
    let peer = RawLinkPeer::connect_and_pair(&d, ID, "Laptop");
    let third = RawLinkPeer::connect_and_pair(&d, THIRD, "Studio");
    let hears = |count: usize, edges: Value| {
        wait_until("the edges", || lists(&peer).len() == count);
        assert_eq!(lists(&peer)[count - 1], edges);
    };
    place(&d, THIRD, "right");
    hears(2, json!(["right"]));
    assert!(d.run_cli(&["unpair", THIRD]).status.success());
    hears(3, json!([]));
    drop(third);
    let _third = RawLinkPeer::connect_and_pair(&d, THIRD, "Studio");
    hears(4, json!(["right"]));
}

/// Both have chosen, and a third one comes to the edge that the other one wants: its choice is forgotten at once, and stays so.
#[test]
fn a_choice_is_forgotten_when_a_third_one_comes_there() {
    let d = start();
    let peer = RawLinkPeer::connect_and_pair(&d, ID, "Laptop");
    let _third = RawLinkPeer::connect_and_pair(&d, THIRD, "Studio");
    peer.send(&says("top", false));
    is_read(&d, &peer);
    place(&d, ID, "right");
    peer.send(&says("left", true));
    is_read(&d, &peer);
    let told = || kvm(&d, json!({}))["told"][ID].clone();
    assert_eq!(told(), "left");
    place(&d, THIRD, "left");
    assert_eq!(told(), "none");
    kvm(&d, json!({ "unplace": THIRD }));
    assert_eq!(told(), "none");
    assert_eq!(places(&d), json!({ "right": ID }));
}

/// Each step here has its answer while the disk stands still: the only thread does not wait for it.
#[cfg(debug_assertions)]
#[test]
fn a_place_that_follows_waits_for_the_disk_and_nobody_else_does() {
    let disk = Gate::new();
    let gate = disk.path().to_string_lossy().into_owned();
    let mut d = DaemonGuard::start(DaemonOptions {
        allow: BOTH,
        env: vec![("DESKWEAVE_TEST_SYNC_GATE", gate)],
        ..DaemonOptions::default()
    });
    let peer = RawLinkPeer::connect_and_pair(&d, ID, "Laptop");
    // Who chose the place, too.
    place(&d, ID, "right");
    wait_until("saved", || follows(&d, ID) == false);
    disk.close();
    peer.send(&says("right", true));
    disk.wait();
    is_read(&d, &peer);
    assert_eq!(follows(&d, ID), false);
    disk.open();
    wait_until("saved", || follows(&d, ID) == true);

    disk.close();
    peer.send(&says("top", true));
    disk.wait();
    is_read(&d, &peer);
    assert_eq!(places(&d), json!({ "right": ID }), "it is not saved yet");
    let told = kvm(&d, json!({}))["told"][ID].clone();
    assert_eq!(told, json!(null), "it follows, so the two do not differ");
    // By the time it is saved, it is no longer true. So it does not count, and is not there after the next start.
    peer.send(&says("right", true));
    is_read(&d, &peer);
    disk.open();
    wait_until("the end of it", || {
        d.stderr_text().contains("does not follow: it has changed")
    });
    assert_eq!(places(&d), json!({ "right": ID }));
    assert_eq!(d.stop().code(), Some(0));
    let config = fs::read_to_string(d.config_dir.join("config.json")).expect("read");
    let config: Value = serde_json::from_str(&config).expect("JSON");
    assert_eq!(config["kvm"]["neighbours"], json!({ "right": ID }));
}

/// Its desktop may take long to open the edges: this one takes the call and says nothing.
#[cfg(target_os = "linux")]
#[test]
fn who_follows_says_so_before_its_desktop_has_opened_the_edges() {
    let desktop = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = desktop.local_addr().expect("address").port();
    let d = DaemonGuard::start(DaemonOptions {
        allow: BOTH,
        // The number of a display is its port without the first 6000.
        x_display: Some(format!("127.0.0.1:{}", port - 6000)),
        ..DaemonOptions::default()
    });
    let peer = RawLinkPeer::connect_and_pair(&d, ID, "Laptop");
    peer.send(&says("left", true));
    wait_until("it follows", || places(&d) == json!({ "left": ID }));
    is_read(&d, &peer);
    let answer = json!({ "edge": "right", "chosen": false });
    assert_eq!(heard(&peer).last(), Some(&answer));
}

/// Both hear it, also when it is taken back.
#[test]
fn who_loses_its_place_to_another_one_hears_it_too() {
    let d = start();
    let first = RawLinkPeer::connect_and_pair(&d, ID, "Laptop");
    let second = RawLinkPeer::connect_and_pair(&d, THIRD, "Tablet");
    kvm(&d, json!({ "places": { "left": ID } }));
    for (now, edges) in [(THIRD, ["none", "right"]), (ID, ["right", "none"])] {
        kvm(&d, json!({ "places": { "left": now } }));
        for (peer, edge) in [&first, &second].into_iter().zip(edges) {
            is_read(&d, peer);
            let told = json!({ "edge": edge, "chosen": true });
            assert_eq!(heard(peer).last(), Some(&told));
        }
    }
}

#[test]
fn a_word_about_the_place_brings_no_file_back() {
    let mut d = start();
    let peer = RawLinkPeer::connect_and_pair(&d, ID, "Laptop");
    place(&d, ID, "right");
    wait_until("it is saved", || follows(&d, ID) == false);
    fs::remove_file(d.trusted_path(ID)).expect("remove");
    peer.send(&says("right", false));
    is_read(&d, &peer);
    assert_eq!(d.stop().code(), Some(0));
    assert!(!d.trusted_path(ID).exists());
}
