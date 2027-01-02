// SPDX-License-Identifier: GPL-3.0-only

//! The number between two real services, and with a peer that runs its own machine of the number, so that it can stop at
//! each step, say something twice, or use other keys.

mod common;

use std::time::{Duration, Instant};

use common::peer::{RawLinkPeer, make_cert_with_cn};
use common::{DaemonGuard, DaemonOptions, Page, pair_by_number, until_some, wait_until};
use deskweave::number::{self, Do, Number};
use deskweave::packet::{self, Packet};
use deskweave::tls;
use deskweave_core::ipc::Response;
use serde_json::{Value, json};

fn start(name: &str) -> DaemonGuard {
    DaemonGuard::start(DaemonOptions {
        device_name: Some(name.to_owned()),
        ..DaemonOptions::default()
    })
}

fn connect(a: &DaemonGuard, b: &DaemonGuard) {
    assert!(
        a.run_cli(&["connect", &format!("127.0.0.1:{}", b.tcp_port)])
            .status
            .success()
    );
    a.wait_for_link(&b.device_id);
    b.wait_for_link(&a.device_id);
}

fn type_on(d: &DaemonGuard, id: &str, number: &str) -> Response {
    d.ipc_call(
        "number",
        json!({ "do": "type", "id": id, "number": number }),
    )
}

fn why(answer: &Response) -> Option<String> {
    answer.error.as_ref().and_then(|e| e.why.clone())
}

fn shown(d: &DaemonGuard) -> String {
    until_some("a number", || {
        d.number()["shows"].as_str().map(str::to_owned)
    })
}

fn other(number: &str) -> String {
    let number: u16 = number.parse().expect("digits");
    format!("{:04}", (number + 1) % 10_000)
}

fn is_paired(d: &DaemonGuard, id: &str) -> bool {
    d.find_device(id).is_some_and(|d| d["paired"] == true)
}

#[test]
fn the_right_number_pairs_both_and_a_wrong_one_none() {
    let (a, b) = (start("Alpha"), start("Beta"));
    connect(&a, &b);
    // The ready of the other one is known also while the page here is closed.
    assert_eq!(a.find_device(&b.device_id).expect("listed")["ready"], false);
    let _page_b = b.number_page(true);
    wait_until("B is ready", || {
        a.find_device(&b.device_id).expect("listed")["ready"] == true
    });
    assert_eq!(a.number(), Value::Null);
    let _page_a = a.number_page(false);
    let number = shown(&b);
    wait_until("A knows who shows", || {
        a.number()["from"] == json!([b.device_id])
    });

    let answer = type_on(&a, &b.device_id, &other(&number));
    assert_eq!(why(&answer).as_deref(), Some("wrong"), "{answer:?}");
    assert!(!is_paired(&a, &b.device_id) && !is_paired(&b, &a.device_id));
    assert_eq!(b.number()["wrong"], 1);
    let number = shown(&b);

    let answer = type_on(&a, &b.device_id, &number);
    assert!(answer.ok, "{answer:?}");
    assert!(is_paired(&a, &b.device_id) && is_paired(&b, &a.device_id));
    assert!(a.trusted_path(&b.device_id).exists());
    wait_until("B saved it", || b.trusted_path(&a.device_id).exists());
    a.wait_for_log("by the number");
    // Paired, they take part no more.
    assert!(b.number()["from"].as_array().is_some_and(Vec::is_empty));
    assert!(
        a.find_device(&b.device_id)
            .expect("listed")
            .get("ready")
            .is_none()
    );
    // Not four digits: refused before a try.
    for bad in ["123", "12345", "12a4", " 123"] {
        let answer = type_on(&b, &a.device_id, bad);
        assert!(!answer.ok && why(&answer).is_none(), "{bad}");
    }
}

/// "Not this one" by mistake, with nothing connected: it does not come back by itself, its address is refused because it is
/// there already, and one word brings it back.
#[test]
fn who_was_put_aside_by_mistake_comes_back() {
    let (a, b) = (start("Alpha"), start("Beta"));
    connect(&a, &b);
    let _pages = (a.number_page(true), b.number_page(false));
    let number = shown(&a);
    let knows = |who: &DaemonGuard, of: &DaemonGuard| who.number()["from"] == json!([of.device_id]);
    wait_until("B knows who shows", || knows(&b, &a));
    assert_eq!(
        why(&type_on(&b, &a.device_id, &other(&number))).as_deref(),
        Some("wrong")
    );

    let to_a = |what: &str| a.ipc_call("number", json!({ "do": what, "id": b.device_id }));
    assert!(to_a("aside").ok);
    assert_eq!(a.number()["aside"], json!([b.device_id]));
    wait_until("B hears it", || b.number()["from"] == json!([]));
    let address = format!("127.0.0.1:{}", b.tcp_port);
    let answer = a.ipc_call("connect", json!({ "address": address }));
    assert!(!answer.ok, "it is linked");
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(b.number()["from"], json!([]), "not by itself");
    assert_eq!(a.find_device(&b.device_id).expect("listed")["ready"], false);

    assert!(to_a("back").ok);
    assert_eq!(a.number()["aside"], json!([]));
    assert_eq!(a.number()["wrong"], 1);
    wait_until("B knows who shows", || knows(&b, &a));
    assert!(type_on(&b, &a.device_id, &shown(&a)).ok);
    assert!(is_paired(&a, &b.device_id) && is_paired(&b, &a.device_id));
    assert!(
        !a.ipc_call("number", json!({ "do": "back" })).ok,
        "without an id"
    );
}

#[test]
fn three_wrong_ones_stop_it_and_then_each_press_is_good_for_one() {
    let (a, b) = (start("Alpha"), start("Beta"));
    connect(&a, &b);
    let _pages = (a.number_page(false), b.number_page(true));
    for _ in 0..3 {
        let number = shown(&b);
        wait_until("A knows who shows", || {
            a.number()["from"] == json!([b.device_id])
        });
        let answer = type_on(&a, &b.device_id, &other(&number));
        assert_eq!(why(&answer).as_deref(), Some("wrong"));
    }
    let on_b = b.number();
    assert_eq!(
        (&on_b["stopped"], &on_b["shows"]),
        (&json!("here"), &Value::Null)
    );
    // The one that typed stops too, and names the other one.
    assert_eq!(a.number()["stopped"], json!(b.device_id));
    assert_eq!(
        why(&type_on(&a, &b.device_id, "1234")).as_deref(),
        Some("stopped")
    );

    // One press, one try.
    assert!(b.ipc_call("number", json!({ "do": "new" })).ok);
    let number = shown(&b);
    wait_until("A may type again", || a.number()["stopped"].is_null());
    let answer = type_on(&a, &b.device_id, &other(&number));
    assert_eq!(why(&answer).as_deref(), Some("wrong"));
    assert_eq!(b.number()["stopped"], "here");
    assert!(b.ipc_call("number", json!({ "do": "new" })).ok);
    let number = shown(&b);
    wait_until("A may type again", || a.number()["stopped"].is_null());
    assert!(type_on(&a, &b.device_id, &number).ok);
}

#[test]
fn the_old_way_is_closed_between_two_that_know_the_number() {
    let (a, b) = (start("Alpha"), start("Beta"));
    connect(&a, &b);
    let out = a.run_cli(&["pair", &b.device_id]);
    assert!(!out.status.success());
    assert_eq!(
        b.find_device(&a.device_id).expect("listed")["pair_state"],
        "not_paired"
    );

    // A peer that names the number and asks the old way hears no.
    let peer = knowing(&a, "k");
    peer.peer.send(&Packet::pair_request(packet::now_secs()));
    until_some("its no", || {
        let packets = peer.peer.packets.lock().expect("packets");
        packets
            .iter()
            .find(|p| p.packet_type == packet::TYPE_PAIR && p.body_bool("pair") == Some(false))
            .map(drop)
    });
    assert_eq!(
        a.find_device(&peer.peer.id).expect("listed")["pair_state"],
        "not_paired"
    );
    // One that hides it asks as an older program does.
    let older = "e".repeat(32);
    let cert = make_cert_with_cn(&older);
    let old = RawLinkPeer::connect(&a, &older, "Old", common::capabilities(), cert);
    a.wait_for_link(&older);
    old.send(&Packet::pair_request(packet::now_secs()));
    wait_until("its request", || {
        a.find_device(&older)
            .is_some_and(|d| d["pair_state"] == "requested_by_peer")
    });
}

/// A peer that knows the number, with a machine of its own, and the page of the service open with "Show it here".
struct Knowing {
    peer: RawLinkPeer,
    machine: Number,
    daemon: String,
    /// The key of the service that it uses: somebody in between would have its own.
    theirs: Vec<u8>,
    answers: Vec<Result<(), &'static str>>,
    paired: bool,
}

fn knowing(daemon: &DaemonGuard, start_of_id: &str) -> Knowing {
    let id = start_of_id.repeat(32);
    let mut lists = common::capabilities();
    lists.incoming.push(number::CAPABILITY);
    lists.outgoing.push(number::CAPABILITY);
    let peer = RawLinkPeer::connect(daemon, &id, "Studio", lists, make_cert_with_cn(&id));
    daemon.wait_for_link(&id);
    let ours = tls::cert_spki_der(&peer.cert_der);
    let theirs = tls::cert_spki_der(&peer.daemon_cert);
    let mut knowing = Knowing {
        peer,
        daemon: daemon.device_id.clone(),
        theirs,
        answers: Vec::new(),
        paired: false,
        machine: Number::new(&id, &ours),
    };
    knowing.anew();
    knowing
}

impl Knowing {
    /// A machine as after a start, with its page open.
    fn anew(&mut self) {
        let ours = tls::cert_spki_der(&self.peer.cert_der);
        self.machine = Number::new(&self.peer.id, &ours);
        let fx = self.machine.linked(&self.daemon, false);
        self.carry(fx);
        let fx = self.machine.open(false);
        self.carry(fx);
    }

    /// The same, and it knows already that the service shows.
    fn anew_with_it_showing(&mut self) {
        self.anew();
        let shows = number::ready(number::State::Shows);
        let fx = self
            .machine
            .packet(&self.daemon, &shows, &self.theirs, Instant::now());
        self.carry(fx);
    }

    fn carry(&mut self, fx: Vec<Do>) {
        for effect in fx {
            match effect {
                Do::Send(_, packet) => self.peer.send(&packet),
                Do::Paired { end, .. } => {
                    self.paired = true;
                    if let Some(end) = end {
                        self.peer.send(&end);
                    }
                }
                Do::Answer(answer) => self.answers.push(answer),
            }
        }
    }

    /// Takes in what came of the number, and answers it. Returns the types that came.
    fn take(&mut self) -> Vec<String> {
        let came: Vec<Packet> = {
            let mut packets = self.peer.packets.lock().expect("packets");
            let ours = |p: &Packet| p.packet_type.starts_with(number::PREFIX);
            let (ours, rest) = packets.drain(..).partition(ours);
            *packets = rest;
            ours
        };
        let mut kinds = Vec::new();
        for packet in came {
            kinds.push(packet.packet_type.clone());
            let fx = self
                .machine
                .packet(&self.daemon, &packet, &self.theirs, Instant::now());
            self.carry(fx);
        }
        kinds
    }

    /// Knows only that the service types. With a greater ID the service may have shown before the peer did, and the machine
    /// would hear that only now, as if it were the later one.
    fn hears_only_types(&mut self) {
        self.peer.packets.lock().expect("packets").clear();
        let types = number::ready(number::State::Types);
        let fx = self
            .machine
            .packet(&self.daemon, &types, &self.theirs, Instant::now());
        self.carry(fx);
    }

    /// Until a packet of this type came from the service, answered as it comes.
    fn until(&mut self, kind: &str) {
        until_some(kind, || self.take().iter().any(|k| k == kind).then_some(()));
    }

    /// Takes in what came, but answers nothing: its answers are given back.
    fn hold(&mut self, kind: &str) -> Vec<Packet> {
        let packet = until_some(kind, || {
            let mut packets = self.peer.packets.lock().expect("packets");
            let at = packets.iter().position(|p| p.packet_type == kind)?;
            Some(packets.remove(at))
        });
        let fx = self
            .machine
            .packet(&self.daemon, &packet, &self.theirs, Instant::now());
        let mut sent = Vec::new();
        for effect in fx {
            match effect {
                Do::Send(_, packet) => sent.push(packet),
                other => self.carry(vec![other]),
            }
        }
        sent
    }

    fn type_number(&mut self, number: &str) {
        let number = number.parse().expect("digits");
        let fx = self
            .machine
            .type_number(&self.daemon, number, &self.theirs, Instant::now());
        self.carry(fx.expect("a try"));
    }
}

/// The page of the service is open and shows, and a peer that knows the number is there and types.
fn showing() -> (DaemonGuard, Page, Knowing) {
    let daemon = start("Alpha");
    let page = daemon.number_page(true);
    let mut peer = knowing(&daemon, "c");
    peer.until(number::READY);
    wait_until("it is ready there", || {
        daemon
            .find_device(&peer.peer.id)
            .is_some_and(|d| d["ready"] == true)
    });
    (daemon, page, peer)
}

fn wrong_ones(daemon: &DaemonGuard) -> u64 {
    daemon.number()["wrong"].as_u64().expect("a count")
}

#[test]
fn a_peer_with_the_right_number_is_paired() {
    let (daemon, _page, mut peer) = showing();
    let number = shown(&daemon);
    peer.type_number(&number);
    peer.until(number::GO);
    peer.until(number::END);
    assert!(peer.paired && peer.answers == [Ok(())]);
    wait_until("paired there", || is_paired(&daemon, &peer.peer.id));
    assert!(daemon.trusted_path(&peer.peer.id).exists());
}

fn packet(kind: &str, body: Value) -> Packet {
    let Value::Object(body) = body else {
        panic!("an object")
    };
    Packet::new(kind, body)
}

#[test]
fn every_kind_of_end_after_go_counts() {
    let (daemon, _page, mut peer) = showing();
    // Its answer stays here, then each kind of end.
    let ends: [(&str, Packet); 6] = [
        ("closed", number::end("closed", None)),
        ("busy", number::end("busy", None)),
        ("not_saved", number::end("not_saved", None)),
        (
            "a second try",
            packet(number::TRY, json!({ "random": "1".repeat(64) })),
        ),
        ("an end without a reason", packet(number::END, json!({}))),
        // The right answer, but longer than 512 bytes: its body is not read.
        ("too long", packet(number::ANSWER, json!({}))),
    ];
    let mut expected = 0;
    for (what, end) in ends {
        let number = shown(&daemon);
        peer.type_number(&number);
        let answer = peer.hold(number::GO);
        assert_eq!(answer.len(), 1, "{what}");
        let end = if what == "too long" {
            let mut long = answer[0].clone();
            long.body.insert("more".to_owned(), json!("x".repeat(600)));
            long
        } else {
            end
        };
        peer.peer.send(&end);
        expected += 1;
        wait_until(what, || wrong_ones(&daemon) == expected);
        // The answer that comes late pairs nothing.
        peer.peer.send(&answer[0]);
        peer.take();
        peer.anew_with_it_showing();
        assert!(!is_paired(&daemon, &peer.peer.id), "{what}");
        if daemon.number()["stopped"] == "here" {
            assert!(daemon.ipc_call("number", json!({ "do": "new" })).ok);
            expected = 0;
        }
    }
}

#[test]
fn the_page_closed_or_the_connection_lost_in_the_middle_counts() {
    for lost in [false, true] {
        let (daemon, page, mut peer) = showing();
        let number = shown(&daemon);
        peer.type_number(&number);
        let _answer = peer.hold(number::GO);
        if lost {
            peer.peer.hang_up();
            wait_until("the link ends", || {
                daemon.find_device(&peer.peer.id).is_none()
            });
            assert_eq!(wrong_ones(&daemon), 1, "lost");
        } else {
            drop(page);
            peer.until(number::END);
            // Its proof was made: after that an end is told as `wrong`.
            assert_eq!(peer.answers, [Err("wrong")]);
            let _page = daemon.number_page(false);
            assert_eq!(wrong_ones(&daemon), 1, "closed");
        }
    }
}

#[test]
fn a_try_without_an_answer_ends_after_ten_seconds() {
    let (daemon, _page, mut peer) = showing();
    let number = shown(&daemon);
    peer.type_number(&number);
    let started = Instant::now();
    let _answer = peer.hold(number::GO);
    let has_end = || {
        let packets = peer.peer.packets.lock().expect("packets");
        packets.iter().any(|p| p.packet_type == number::END)
    };
    while !has_end() && started.elapsed() < Duration::from_secs(15) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let took = started.elapsed();
    assert!(
        took >= Duration::from_secs(9) && took < Duration::from_secs(15),
        "{took:?}"
    );
    assert_eq!(wrong_ones(&daemon), 1);
}

#[test]
fn somebody_in_between_with_own_keys_is_never_paired() {
    let (daemon, _page, mut peer) = showing();
    // It sees another key for the service: the one of somebody in between.
    let (other, _) = make_cert_with_cn(&"d".repeat(32));
    peer.theirs = tls::cert_spki_der(&other);
    let number = shown(&daemon);
    peer.type_number(&number);
    peer.until(number::GO);
    peer.until(number::END);
    assert!(!peer.paired);
    assert_eq!(peer.answers, [Err("wrong")]);
    assert!(!is_paired(&daemon, &peer.peer.id));
    assert_eq!(wrong_ones(&daemon), 1);
}

#[test]
fn a_try_for_a_closed_page_hears_closed_and_counts_for_nobody() {
    let daemon = start("Alpha");
    let page = daemon.number_page(true);
    let mut peer = knowing(&daemon, "c");
    peer.until(number::READY);
    drop(page);
    wait_until("the page is closed", || daemon.number().is_null());
    // It did not take in the `away` yet.
    let fx = peer
        .machine
        .type_number(&daemon.device_id, 0, &peer.theirs, Instant::now());
    peer.carry(fx.expect("a try"));
    until_some("its end", || {
        let packets = peer.peer.packets.lock().expect("packets");
        let end = packets.iter().find(|p| p.packet_type == number::END);
        end.map(|p| p.body_str("why").map(str::to_owned))
    })
    .filter(|why| why == "closed")
    .expect("closed");
    let _page = daemon.number_page(false);
    assert_eq!(wrong_ones(&daemon), 0);
}

#[test]
fn two_services_pair_with_the_helper_of_the_tests() {
    let (a, b) = (start("Alpha"), start("Beta"));
    connect(&a, &b);
    pair_by_number(&a, &b);
    assert!(is_paired(&a, &b.device_id) && is_paired(&b, &a.device_id));
}

#[test]
fn a_second_type_hears_busy_and_the_first_one_still_gets_its_answer() {
    let daemon = start("Alpha");
    let _page = daemon.number_page(false);
    let mut peer = knowing(&daemon, "c");
    let fx = peer.machine.show();
    peer.carry(fx);
    let number = peer.machine.view()["shows"]
        .as_str()
        .expect("shown")
        .to_owned();
    wait_until("it shows there", || {
        daemon.number()["from"] == json!([peer.peer.id])
    });
    until_some("the service types", || {
        let packets = peer.peer.packets.lock().expect("packets");
        let types =
            |p: &Packet| p.packet_type == number::READY && p.body_str("state") == Some("types");
        packets.iter().any(types).then_some(())
    });
    peer.hears_only_types();
    let first = daemon.ipc_ask(
        "number",
        json!({ "do": "type", "id": peer.peer.id, "number": number }),
    );
    let go = peer.hold(number::TRY);
    let second = type_on(&daemon, &peer.peer.id, &number);
    assert_eq!(why(&second).as_deref(), Some("busy"), "{second:?}");
    for packet in go {
        peer.peer.send(&packet);
    }
    peer.until(number::ANSWER);
    assert!(peer.paired);
    let mut line = Vec::new();
    std::io::BufRead::read_until(&mut std::io::BufReader::new(first), b'\n', &mut line)
        .expect("its answer");
    let first = deskweave_core::ipc::decode_response(&line).expect("decode");
    assert!(first.ok, "{first:?}");
    assert!(is_paired(&daemon, &peer.peer.id));
}

/// A device that is not paired and does not read its answers is disconnected: what waits for it takes no room.
#[cfg(target_os = "linux")]
#[test]
fn one_that_does_not_read_its_answers_is_disconnected() {
    let daemon = start("Alpha");
    let memory = |name| {
        let status =
            std::fs::read_to_string(format!("/proc/{}/status", daemon.pid().expect("pid")));
        let status = status.expect("status");
        let line = status.lines().find_map(|l| l.strip_prefix(name));
        let number = line.and_then(|l| l.split_whitespace().next()?.parse::<u64>().ok());
        number.expect("a number")
    };
    let peer = knowing(&daemon, "c");
    let before = memory("VmRSS:");
    let asks = [
        packet(number::TRY, json!({ "random": "1".repeat(64) })),
        Packet::pair_request(packet::now_secs()),
    ];
    // While it writes them, it reads nothing. Each one gets an answer.
    let many: Vec<Packet> = asks.iter().cycle().take(100_000).cloned().collect();
    peer.peer.send_together(&many);
    wait_until("its link ends", || {
        daemon.find_device(&peer.peer.id).is_none()
    });
    let more = memory("VmHWM:").saturating_sub(before);
    assert!(more < 8_000, "{more} KB more");
}

/// After an unpairing on the same link the two pair by the number again, and the next link does not end that.
#[cfg(feature = "clipboard")]
#[test]
fn after_an_unpairing_the_number_pairs_again_and_it_holds() {
    let (a, b) = (start("Alpha"), start("Beta"));
    connect(&a, &b);
    pair_by_number(&a, &b);
    assert!(a.run_cli(&["unpair", &b.device_id]).status.success());
    wait_until("both unpaired", || {
        !is_paired(&a, &b.device_id) && !is_paired(&b, &a.device_id)
    });
    pair_by_number(&a, &b);
    // Each change ends the link. An old no must not end the new pairing at the next one.
    a.choose("allow", &b.device_id, &["clipboard"]);
    let address = format!("127.0.0.1:{}", b.tcp_port);
    wait_until("the next link", || {
        a.run_cli(&["connect", &address]);
        common::are_connected(&a, &b)
    });
    // The old no would come at once with the link.
    std::thread::sleep(Duration::from_secs(1));
    assert!(is_paired(&a, &b.device_id) && is_paired(&b, &a.device_id));
    assert!(
        a.find_device(&b.device_id)
            .expect("listed")
            .get("why")
            .is_none()
    );
}

/// Saving fails on the one that shows, then on the one that types: each time the pairing ends on both, and on the same link the
/// number pairs them once the disk is good again.
#[test]
fn a_pairing_that_cannot_be_saved_ends_on_both_and_the_number_works_again() {
    let (a, b) = (start("Alpha"), start("Beta"));
    connect(&a, &b);
    let _pages = (a.number_page(true), b.number_page(false));
    let mend = |d: &DaemonGuard| {
        let trusted = d.data_dir.join("trusted");
        std::fs::remove_file(&trusted).expect("the file in its place");
        std::fs::rename(d.data_dir.join("away"), &trusted).expect("back");
    };
    let shows_on_a = || {
        let number = shown(&a);
        wait_until("B knows that A shows", || {
            b.number()["from"] == json!([a.device_id])
        });
        number
    };
    for broken in [&a, &b] {
        common::break_trust(broken);
        let answer = type_on(&b, &a.device_id, &shows_on_a());
        assert_eq!(why(&answer).as_deref(), Some("not_saved"), "{answer:?}");
        wait_until("both unpaired", || {
            !is_paired(&a, &b.device_id) && !is_paired(&b, &a.device_id)
        });
        mend(broken);
    }
    let answer = type_on(&b, &a.device_id, &shows_on_a());
    assert!(answer.ok, "{answer:?}");
    wait_until("both paired", || {
        a.trusted_path(&b.device_id).exists() && b.trusted_path(&a.device_id).exists()
    });
}

/// The disk of the one that shows stands still: its `end` waits for the save, and the one that types gives up first. The end that
/// comes later pairs nobody, also the second time on the same link.
#[test]
fn an_end_after_a_slow_save_pairs_nobody_also_twice_on_one_link() {
    let disk = common::Gate::new();
    let a = DaemonGuard::start(DaemonOptions {
        device_name: Some("Alpha".to_owned()),
        env: vec![(
            "DESKWEAVE_TEST_SYNC_GATE",
            disk.path().to_string_lossy().into_owned(),
        )],
        ..DaemonOptions::default()
    });
    let b = start("Beta");
    connect(&a, &b);
    let _pages = (a.number_page(true), b.number_page(false));
    for round in 0..2 {
        let number = shown(&a);
        wait_until("B knows that A shows", || {
            b.number()["from"] == json!([a.device_id])
        });
        disk.close();
        // It waits for the end of its try: 10 s.
        let typed = b.run_cli(&["number", &a.device_id, &number]);
        assert!(!typed.status.success(), "{round}: {typed:?}");
        assert!(
            !is_paired(&b, &a.device_id),
            "{round}: no end before the save"
        );
        disk.open();
        wait_until("nobody is paired", || {
            !is_paired(&a, &b.device_id)
                && !a.trusted_path(&b.device_id).exists()
                && !is_paired(&b, &a.device_id)
        });
    }
}

/// The app hears each change: a number that is shown, a wrong one, the end by time.
#[test]
fn each_change_of_the_number_is_told() {
    let daemon = start("Alpha");
    let mut watcher = common::watcher::Watcher::start(&daemon, json!({})).expect("watch");
    watcher.lines();
    let _page = daemon.number_page(true);
    watcher.hears("devices");
    let mut peer = knowing(&daemon, "c");
    peer.until(number::READY);
    watcher.lines();
    let number = shown(&daemon);
    peer.type_number(&other(&number));
    peer.until(number::END);
    watcher.hears("devices");
    assert_eq!(wrong_ones(&daemon), 1);

    peer.anew_with_it_showing();
    let number = shown(&daemon);
    watcher.lines();
    peer.type_number(&number);
    let _answer = peer.hold(number::GO);
    // The end comes after 10 s; a line waits at most that long.
    std::thread::sleep(Duration::from_secs(8));
    watcher.lines();
    watcher.hears("devices");
    assert_eq!(wrong_ones(&daemon), 2);
}

/// The connection that holds the page may be silent for longer than others.
#[test]
fn a_page_that_is_held_needs_no_words() {
    let daemon = start("Alpha");
    let _page = daemon.number_page(false);
    // Longer than a silent connection may stay.
    std::thread::sleep(Duration::from_secs(31));
    assert!(!daemon.number().is_null());
}

/// One that only says that it shows has our proof, and then answers `busy`, or a `try` of its own: the service says `wrong`, so that
/// the app does not type again by itself.
#[test]
fn after_our_proof_the_service_says_wrong_whatever_comes() {
    let daemon = start("Alpha");
    let _page = daemon.number_page(false);
    let mut peer = knowing(&daemon, "c");
    let fx = peer.machine.show();
    peer.carry(fx);
    let id = peer.peer.id.clone();
    wait_until("it shows there", || daemon.number()["from"] == json!([id]));
    until_some("the service types", || {
        let packets = peer.peer.packets.lock().expect("packets");
        let types =
            |p: &Packet| p.packet_type == number::READY && p.body_str("state") == Some("types");
        packets.iter().any(types).then_some(())
    });
    peer.hears_only_types();
    let instead = [
        number::end("busy", None),
        number::end("closed", None),
        packet(number::TRY, json!({ "random": "1".repeat(64) })),
    ];
    for instead in instead {
        let typed = daemon.ipc_ask(
            "number",
            json!({ "do": "type", "id": id, "number": "1234" }),
        );
        for go in peer.hold(number::TRY) {
            peer.peer.send(&go);
        }
        // Its machine would answer; this one checks its guess and says something else.
        let _guess = peer.hold(number::ANSWER);
        peer.peer.send(&instead);
        let mut line = Vec::new();
        std::io::BufRead::read_until(&mut std::io::BufReader::new(typed), b'\n', &mut line)
            .expect("its answer");
        let answer = deskweave_core::ipc::decode_response(&line).expect("decode");
        assert_eq!(why(&answer).as_deref(), Some("wrong"), "{instead:?}");
        peer.take();
        // It says that it looks before it shows, and who types between the two hears "gone". It is away first, so that we see when
        // it shows again.
        peer.peer.send(&number::ready(number::State::Away));
        wait_until("it is away", || daemon.number()["from"] == json!([]));
        // A fresh machine, which knows already that the service types.
        peer.anew();
        peer.hears_only_types();
        let fx = peer.machine.show();
        peer.carry(fx);
        wait_until("it shows there", || daemon.number()["from"] == json!([id]));
    }
    // Three typed wrong: the service stops for it.
    assert_eq!(daemon.number()["stopped"], json!(id));
}
