// SPDX-License-Identifier: GPL-3.0-only

//! Two machines, A with the greater ID and B, and every order of what goes between them.

use std::collections::VecDeque;

use super::*;

const A: &str = "bbbb";
const B: &str = "aaaa";
const C: &str = "0000";
const KEY_A: &[u8] = b"the key of a";
const KEY_B: &[u8] = b"the key of b";

/// What happened on one side.
#[derive(Debug, Default)]
struct Heard {
    paired: Vec<(String, bool)>,
    answers: Vec<Result<(), &'static str>>,
}

struct Net {
    a: Number,
    b: Number,
    now: Instant,
    heard_a: Heard,
    heard_b: Heard,
    /// Packets that were held back, for the tests that change their order.
    held: Vec<(&'static str, Packet)>,
    /// Holds back the packet of this type instead of passing it on, once.
    hold: Option<&'static str>,
    /// The keys that each side sees of the other one: somebody in between has its own.
    seen_by_a: &'static [u8],
    seen_by_b: &'static [u8],
    /// How often each side heard `pair: false`.
    no_to_a: usize,
    no_to_b: usize,
}

impl Net {
    /// Both pages open and linked: A shows, B types.
    fn new() -> Self {
        let mut net = Self {
            a: Number::new(A, KEY_A),
            b: Number::new(B, KEY_B),
            now: Instant::now(),
            heard_a: Heard::default(),
            heard_b: Heard::default(),
            held: Vec::new(),
            hold: None,
            seen_by_a: KEY_B,
            seen_by_b: KEY_A,
            no_to_a: 0,
            no_to_b: 0,
        };
        let fx = net.a.linked(B, false);
        net.by_a(fx);
        let fx = net.b.linked(A, false);
        net.by_b(fx);
        let fx = net.a.open(false);
        net.by_a(fx);
        let fx = net.b.open(false);
        net.by_b(fx);
        net
    }

    fn shown(&self) -> u16 {
        let shows = self.a.view()["shows"].as_str().map(str::to_owned);
        shows.expect("A shows a number").parse().expect("digits")
    }

    fn by_a(&mut self, fx: Vec<Do>) {
        self.carry(true, fx);
    }

    fn by_b(&mut self, fx: Vec<Do>) {
        self.carry(false, fx);
    }

    /// Passes on all that one side sends to the other one, until nothing more comes.
    fn carry(&mut self, from_a: bool, fx: Vec<Do>) {
        for effect in fx {
            let packet = match effect {
                Do::Send(to, packet) => {
                    assert_eq!(to, if from_a { B } else { A }, "{packet:?}");
                    packet
                }
                Do::Paired {
                    id,
                    typed_here,
                    end,
                } => {
                    let heard = if from_a {
                        &mut self.heard_a
                    } else {
                        &mut self.heard_b
                    };
                    heard.paired.push((id, typed_here));
                    match end {
                        Some(end) => end,
                        None => continue,
                    }
                }
                Do::Answer(answer) => {
                    let heard = if from_a {
                        &mut self.heard_a
                    } else {
                        &mut self.heard_b
                    };
                    heard.answers.push(answer);
                    continue;
                }
            };
            self.pass(from_a, packet);
        }
    }

    fn pass(&mut self, from_a: bool, packet: Packet) {
        if packet.packet_type == crate::packet::TYPE_PAIR {
            assert_eq!(packet.body_bool("pair"), Some(false));
            *if from_a {
                &mut self.no_to_b
            } else {
                &mut self.no_to_a
            } += 1;
            return;
        }
        let mut kinds = [READY, TRY, GO, ANSWER, END].into_iter();
        let kind = kinds.find(|k| *k == packet.packet_type).expect("ours");
        if self.hold == Some(kind) {
            self.hold = None;
            self.held.push((kind, packet));
            return;
        }
        let now = self.now;
        if from_a {
            let fx = self.b.packet(A, &packet, self.seen_by_b, now);
            self.by_b(fx);
        } else {
            let fx = self.a.packet(B, &packet, self.seen_by_a, now);
            self.by_a(fx);
        }
    }

    /// B types this number.
    fn types(&mut self, number: u16) -> Result<(), &'static str> {
        let fx = self.b.type_number(A, number, self.seen_by_b, self.now)?;
        self.by_b(fx);
        Ok(())
    }

    fn is_paired(&self) -> (bool, bool) {
        (
            !self.heard_a.paired.is_empty(),
            !self.heard_b.paired.is_empty(),
        )
    }
}

#[test]
fn the_greatest_id_shows_and_the_right_number_pairs_both() {
    let mut net = Net::new();
    assert_eq!(net.a.told, State::Shows);
    assert_eq!(net.b.told, State::Types);
    assert_eq!(net.b.view()["from"], json!([A]));
    assert_eq!(net.b.view()["shows"], Value::Null);
    let number = net.shown();
    net.types(number).expect("a try");
    assert_eq!(net.heard_a.paired, [(B.to_owned(), false)]);
    assert_eq!(net.heard_b.paired, [(A.to_owned(), true)]);
    assert_eq!(net.heard_b.answers, [Ok(())]);
    assert!(net.a.running.is_none() && net.b.running.is_none());
    // Paired, they take part no more.
    assert!(net.a.is_ready(B).is_none() && net.b.is_ready(A).is_none());
}

#[test]
fn a_wrong_number_pairs_none_and_uses_the_number_up() {
    let mut net = Net::new();
    let number = net.shown();
    net.types((number + 1) % 10_000).expect("a try");
    assert_eq!(net.is_paired(), (false, false));
    assert_eq!(net.heard_b.answers, [Err("wrong")]);
    assert_eq!(net.a.view()["wrong"], 1);
    assert_eq!(net.b.peers[0].typed_wrong, 1);
    assert!(net.a.shown.is_some(), "a new one");
    assert!(net.a.running.is_none() && net.b.running.is_none());
}

#[test]
fn three_wrong_ones_stop_it_and_then_each_press_is_good_for_one() {
    let mut net = Net::new();
    for _ in 0..3 {
        let number = net.shown();
        net.types((number + 1) % 10_000).expect("a try");
    }
    assert_eq!(net.a.told, State::Stopped);
    assert_eq!(
        net.b.told,
        State::Types,
        "a stopped one counts as the one that shows"
    );
    assert_eq!(net.a.view()["stopped"], "here");
    assert_eq!(net.a.view()["shows"], Value::Null);
    // The one that typed stops, too, and names the other one.
    assert_eq!(net.b.view()["stopped"], A);
    assert_eq!(net.types(1234), Err("stopped"));
    // A stopped one takes none: a `try` that comes anyway hears `closed`, and counts for nobody.
    net.b.peers[0].typed_wrong = 0;
    net.b.peers[0].state = State::Shows;
    net.types(1234).expect("a try");
    assert_eq!(net.heard_b.answers.last(), Some(&Err("closed")));
    assert_eq!(net.a.wrong, 3);

    // Within ten minutes, one try for each press.
    let fx = net.a.new_number(net.now);
    net.by_a(fx);
    assert_eq!(net.b.peers[0].typed_wrong, 0, "a new number after the stop");
    let number = net.shown();
    net.types((number + 1) % 10_000).expect("a try");
    assert_eq!(net.a.told, State::Stopped);
    // Later, three again.
    net.now += STOP_TIME;
    let fx = net.a.new_number(net.now);
    net.by_a(fx);
    for _ in 0..2 {
        let number = net.shown();
        net.types((number + 1) % 10_000).expect("a try");
    }
    assert_eq!(net.a.told, State::Shows);
    // A pairing starts it anew.
    let number = net.shown();
    net.types(number).expect("a try");
    assert_eq!(net.is_paired(), (true, true));
    assert_eq!(
        (net.a.wrong, net.a.may, net.b.peers[0].typed_wrong),
        (0, TRIES, 0)
    );
}

#[test]
fn the_typing_side_starts_anew_with_its_page() {
    let mut net = Net::new();
    net.b.peers[0].typed_wrong = TRIES;
    let fx = net.b.close(net.now);
    net.by_b(fx);
    let fx = net.b.open(false);
    net.by_b(fx);
    assert_eq!(net.b.peers[0].typed_wrong, 0);
}

/// Every end after `go` counts as a wrong one, and makes a new number.
#[test]
fn every_kind_of_end_counts() {
    type End = fn(&mut Net);
    let ends: [(&str, End); 10] = [
        ("end closed", |net| net.pass(false, end("closed", None))),
        ("end busy", |net| net.pass(false, end("busy", None))),
        ("end not_saved", |net| {
            net.pass(false, end("not_saved", None))
        }),
        ("end wrong", |net| net.pass(false, end("wrong", None))),
        ("time", |net| {
            let fx = net.a.timeout(net.now + TRY_TIME);
            net.by_a(fx);
        }),
        ("broken connection", |net| {
            let fx = net.a.unlinked(B, net.now);
            net.by_a(fx);
        }),
        ("page closed there", |net| {
            let fx = net.b.close(net.now);
            net.by_b(fx);
        }),
        ("page closed here", |net| {
            let fx = net.a.close(net.now);
            net.by_a(fx);
        }),
        ("put aside", |net| {
            let fx = net.a.aside(B, net.now);
            net.by_a(fx);
        }),
        ("away", |net| net.pass(false, ready(State::Away))),
    ];
    for (what, ends) in ends {
        let mut net = Net::new();
        let number = net.shown();
        // B's answer is held back: A's `go` went out.
        net.hold = Some(ANSWER);
        net.types(number).expect("a try");
        assert!(net.a.running.is_some(), "{what}");
        // The new number may be the old one by chance, but never this one.
        net.a.shown = Some(10_000);
        ends(&mut net);
        assert!(net.a.running.is_none(), "{what}");
        assert_eq!(net.a.wrong, 1, "{what}");
        assert_ne!(net.a.shown, Some(10_000), "{what}: a new number");
        // What comes late changes nothing.
        let (_, late) = net.held.pop().expect("the answer");
        net.hold = None;
        let fx = net.a.packet(B, &late, KEY_B, net.now);
        net.by_a(fx);
        assert_eq!(net.is_paired(), (false, false), "{what}");
    }
}

#[test]
fn the_time_ends_it_on_both_sides() {
    let mut net = Net::new();
    let number = net.shown();
    net.hold = Some(GO);
    net.types(number).expect("a try");
    assert_eq!(net.b.ends(), Some(net.now + TRY_TIME));
    assert!(
        net.b
            .timeout(net.now + TRY_TIME - Duration::from_millis(1))
            .is_empty()
    );
    let fx = net.b.timeout(net.now + TRY_TIME);
    net.by_b(fx);
    assert_eq!(net.heard_b.answers, [Err("gone")]);
    assert_eq!((net.a.ends(), net.b.ends()), (None, None));
    assert_eq!(net.a.wrong, 1);
}

/// Each packet twice, a packet that comes too early, one that is not expected, and one that is too long.
#[test]
fn what_is_not_expected_ends_the_try() {
    for kind in [GO, ANSWER, END] {
        for change in ["twice", "empty", "other type", "early"] {
            let mut net = Net::new();
            let number = net.shown();
            net.hold = Some(kind);
            net.types(number).expect("a try");
            let (_, held) = net.held.pop().expect("held");
            let to_a = kind == ANSWER;
            let what = format!("{kind} {change}");
            if change == "twice" {
                // Both come before anything that the first one brings.
                let (to, from, key) = if to_a {
                    (&mut net.a, B, KEY_B)
                } else {
                    (&mut net.b, A, KEY_A)
                };
                let mut fx = to.packet(from, &held, key, net.now);
                fx.extend(to.packet(from, &held, key, net.now));
                net.carry(to_a, fx);
                assert!(net.a.running.is_none() && net.b.running.is_none(), "{what}");
                // The first one completes an answer or an end. A second `go` ends the try of the one that types, after its
                // answer went out: the one that shows is paired alone then, and hears `pair: false` as today.
                let both = kind != GO;
                assert_eq!(net.is_paired(), (true, both), "{what}");
                assert_eq!(net.no_to_a, usize::from(!both), "{what}");
                continue;
            }
            let wrong = match change {
                // A body that was too long is not read: it arrives empty.
                "empty" => Packet::new(held.packet_type.clone(), serde_json::Map::new()),
                "other type" => Packet::new(TRY, held.body.clone()),
                _ => {
                    // The packet of another step, in its place.
                    let other = if to_a { END } else { ANSWER };
                    Packet::new(other, held.body.clone())
                }
            };
            net.pass(!to_a, wrong);
            assert!(!net.is_paired().1, "{what}");
            assert!(net.a.running.is_none() && net.b.running.is_none(), "{what}");
            if kind != END {
                assert!(!net.is_paired().0, "{what}");
                assert_eq!(net.a.wrong, 1, "{what}");
            }
        }
    }
}

#[test]
fn the_one_that_shows_sends_no_proof_for_a_wrong_answer() {
    let mut net = Net::new();
    let number = net.shown();
    net.hold = Some(ANSWER);
    net.types((number + 1) % 10_000).expect("a try");
    let (_, answer) = net.held.pop().expect("held");
    let fx = net.a.packet(B, &answer, KEY_B, net.now);
    let sent = fx.iter().filter_map(|fx| match fx {
        Do::Send(_, p) if p.packet_type == END => p.body_str("why").map(str::to_owned),
        Do::Paired { .. } => Some("paired".to_owned()),
        _ => None,
    });
    assert_eq!(sent.collect::<Vec<_>>(), ["wrong"]);
}

#[test]
fn a_point_that_is_none_or_neutral_ends_it_before_the_typing_one_proves_anything() {
    for point in ["0".repeat(64), "f".repeat(64)] {
        let mut net = Net::new();
        let number = net.shown();
        net.hold = Some(GO);
        net.types(number).expect("a try");
        let (_, go) = net.held.pop().expect("held");
        let mut body = go.body.clone();
        body.insert("point".to_owned(), json!(point));
        let fx = net.b.packet(A, &Packet::new(GO, body), KEY_A, net.now);
        assert!(
            fx.iter()
                .all(|fx| !matches!(fx, Do::Send(_, p) if p.packet_type == ANSWER))
        );
        assert!(net.b.running.is_none());
        // It proved nothing, so it does not count here.
        assert_eq!(net.b.peers[0].typed_wrong, 0);
    }
}

#[test]
fn somebody_in_between_with_own_keys_is_never_paired() {
    for (by_a, by_b) in [
        (b"another key".as_slice(), KEY_A),
        (KEY_B, b"another key".as_slice()),
    ] {
        let mut net = Net::new();
        (net.seen_by_a, net.seen_by_b) = (by_a, by_b);
        let number = net.shown();
        net.types(number).expect("a try");
        assert_eq!(net.is_paired(), (false, false));
        assert_eq!(net.a.wrong, 1);
    }
    // Two equal keys end it before it begins.
    let mut net = Net::new();
    net.seen_by_b = KEY_B;
    assert_eq!(net.types(net.shown()), Err("closed"));
}

#[test]
fn a_second_try_hears_busy_and_changes_nothing_for_the_first() {
    let mut net = Net::new();
    let fx = net.a.linked(C, false);
    assert!(fx.iter().any(
        |fx| matches!(fx, Do::Send(id, p) if id == C && p.body_str("state") == Some("shows"))
    ));
    let mut c = Number::new(C, b"the key of c");
    let fx = net
        .a
        .packet(C, &ready(State::Types), b"the key of c", net.now);
    assert!(fx.is_empty());
    let number = net.shown();
    net.hold = Some(ANSWER);
    net.types(number).expect("a try");
    // C tries now.
    c.peers.push(Peer {
        id: A.to_owned(),
        state: State::Shows,
        hidden: false,
        paired: false,
        typed_wrong: 0,
    });
    c.holders = 1;
    let fx = c.type_number(A, number, KEY_A, net.now).expect("a try");
    let Some(Do::Send(_, try_c)) = fx.into_iter().next() else {
        panic!("a try")
    };
    let fx = net.a.packet(C, &try_c, b"the key of c", net.now);
    assert!(matches!(&fx[..], [Do::Send(id, p)] if id == C && p.body_str("why") == Some("busy")));
    // Also what C sends of a try that it does not have changes nothing.
    let fx = net
        .a
        .packet(C, &end("wrong", None), b"the key of c", net.now);
    assert!(fx.is_empty());
    let (_, answer) = net.held.pop().expect("held");
    net.hold = None;
    net.pass(false, answer);
    assert_eq!(net.is_paired(), (true, true));
}

/// Else both would show a number, and nobody could type one.
#[test]
fn of_two_that_press_show_it_here_the_last_one_shows() {
    let mut net = Net::new();
    let states = |net: &Net| (net.a.told, net.b.told);
    let fx = net.b.show();
    net.by_b(fx);
    assert_eq!(states(&net), (State::Types, State::Shows));
    let fx = net.a.show();
    net.by_a(fx);
    assert_eq!(states(&net), (State::Shows, State::Types));
    let fx = net.b.show();
    net.by_b(fx);
    assert_eq!(states(&net), (State::Types, State::Shows));

    // Both at the same moment, as links carry it: in order, and each on its way while the other one is.
    let mut both = [Number::new(A, KEY_A), Number::new(B, KEY_B)];
    let ids = [A, B];
    let mut way: VecDeque<_> = [0, 1]
        .into_iter()
        .flat_map(|i| {
            both[i].linked(ids[1 - i], false);
            both[i].open(true).into_iter().map(move |fx| (i, fx))
        })
        .collect();
    let mut sent = 0;
    while let Some((from, fx)) = way.pop_front() {
        let Do::Send(_, packet) = fx else { continue };
        sent += 1;
        assert!(sent < 20, "it comes to an end");
        let key = [KEY_A, KEY_B][from];
        let fx = both[1 - from].packet(ids[from], &packet, key, Instant::now());
        way.extend(fx.into_iter().map(|fx| (1 - from, fx)));
    }
    let told = both.each_ref().map(|it| it.told);
    assert_eq!(
        told,
        [State::Shows, State::Types],
        "then the greatest ID shows"
    );
}

/// Only one that begins to show and that was not put aside takes the press away.
#[test]
fn one_put_aside_or_stopped_takes_no_press_away() {
    let now = Instant::now();
    let mut a = Number::new(A, KEY_A);
    a.linked(B, false);
    a.open(true);
    a.packet(B, &ready(State::Stopped), KEY_B, now);
    assert!(a.pressed, "a stopped one shows nothing");
    a.aside(B, now);
    a.packet(B, &ready(State::Shows), KEY_B, now);
    assert!(a.pressed, "it was put aside");
    a.linked(B, true);
    a.linked(B, false);
    assert!(a.pressed, "also when a pairing with it ends");
}

#[test]
fn show_it_here_and_not_this_one() {
    // B shows when it is pressed, and A types then.
    let mut net = Net::new();
    let fx = net.b.show();
    net.by_b(fx);
    assert_eq!((net.a.told, net.b.told), (State::Types, State::Shows));
    assert_eq!(net.a.view()["from"], json!([B]));

    // Opened with "Show it here" at once: A never shows.
    let mut a = Number::new(A, KEY_A);
    let mut b = Number::new(B, KEY_B);
    a.linked(B, false);
    b.linked(A, false);
    for fx in b.open(true) {
        let Do::Send(_, p) = fx else { continue };
        a.packet(B, &p, KEY_B, Instant::now());
    }
    let fx = a.open(false);
    assert!(matches!(&fx[..], [Do::Send(_, p)] if p.body_str("state") == Some("types")));

    // "Not this one": B hears away, is not offered, and is not there for A until A's page closes.
    let fx = net.a.aside(B, net.now);
    net.by_a(fx);
    assert_eq!(net.b.peers[0].state, State::Away);
    assert_eq!(net.a.is_ready(B), Some(false));
    assert_eq!(net.a.told, State::Looks);
    let fx = net.a.close(net.now);
    net.by_a(fx);
    assert_eq!(net.a.is_ready(B), Some(false), "still not offered");
    let fx = net.b.close(net.now);
    net.by_b(fx);
    let fx = net.b.open(false);
    net.by_b(fx);
    assert_eq!(net.a.is_ready(B), Some(true), "after its away");
}

#[test]
fn a_closed_page_tells_away_and_a_try_for_it_hears_closed() {
    let mut net = Net::new();
    let number = net.shown();
    let fx = net.a.close(net.now);
    net.by_a(fx);
    assert_eq!(net.b.peers[0].state, State::Away);
    assert_eq!(net.a.view(), Value::Null);
    // The ready of the others is known also while the page is closed.
    assert_eq!(net.a.is_ready(B), Some(true));
    net.b.peers[0].state = State::Shows;
    net.types(number).expect("a try");
    assert_eq!(net.heard_b.answers, [Err("closed")]);
    assert_eq!(net.a.wrong, 0, "no `go`, no count");
    // Two holders: the page stays open until both let it go.
    let fx = net.a.open(false);
    net.by_a(fx);
    let fx = net.a.open(false);
    net.by_a(fx);
    let fx = net.a.close(net.now);
    net.by_a(fx);
    assert_ne!(net.a.view(), Value::Null);
}

#[test]
fn numbers_are_four_digits_each_as_likely() {
    let mut seen = [0u32; 10];
    for _ in 0..20_000 {
        let n = new_number();
        assert!(n < 10_000);
        seen[usize::from(n / 1000)] += 1;
    }
    assert!(seen.iter().all(|&n| (1500..2500).contains(&n)), "{seen:?}");
    assert_eq!(bytes(&ready(State::Looks), "state"), None);
    let upper = made(TRY, &[("random", &"A".repeat(64))]);
    assert_eq!(bytes(&upper, "random"), None);
    let short = made(TRY, &[("random", &"a".repeat(62))]);
    assert_eq!(bytes(&short, "random"), None);
    let good = made(TRY, &[("random", &"0a".repeat(32))]);
    assert_eq!(bytes(&good, "random"), Some([10; 32]));
}

/// One that only says that it shows a number cannot end a try as paired: its proof has to fit.
#[test]
fn an_end_with_a_proof_that_does_not_fit_pairs_nobody() {
    let mut net = Net::new();
    let number = net.shown();
    net.hold = Some(END);
    net.types(number).expect("a try");
    let (_, end) = net.held.pop().expect("its end");
    for proof in ["ab".repeat(32), "0".repeat(64)] {
        let mut body = end.body.clone();
        body.insert("proof".to_owned(), json!(proof));
        let fx = net.b.packet(A, &Packet::new(END, body), KEY_A, net.now);
        assert!(fx.iter().all(|fx| !matches!(fx, Do::Paired { .. })));
        assert!(net.b.running.is_none());
    }
    // The right one comes too late: whoever believes alone that both are paired hears no.
    let fx = net.b.packet(A, &end, KEY_A, net.now);
    assert!(matches!(&fx[..], [Do::Send(_, p)] if p.body_bool("pair") == Some(false)));
}

/// "Not this one" holds until the page here closes, also when the device links anew. At most 42 are kept.
#[test]
fn not_this_one_holds_over_a_new_link_until_the_page_closes() {
    let mut net = Net::new();
    let fx = net.a.aside(B, net.now);
    net.by_a(fx);
    let fx = net.a.unlinked(B, net.now);
    net.by_a(fx);
    let fx = net.a.linked(B, false);
    let tells = |fx: &[Do]| {
        let told = fx.iter().filter_map(|fx| match fx {
            Do::Send(_, p) => p.body_str("state").map(str::to_owned),
            _ => None,
        });
        told.collect::<Vec<_>>()
    };
    assert!(tells(&fx).iter().all(|state| state == "away"), "{fx:?}");
    let fx = net.a.packet(B, &ready(State::Types), KEY_B, net.now);
    net.by_a(fx);
    assert_eq!(net.a.told, State::Looks, "B does not count");
    // It believes that A shows, but its try hears `closed` and counts for nobody.
    net.b.peers[0].state = State::Shows;
    net.types(1234).expect("a try");
    assert_eq!(net.heard_b.answers, [Err("closed")]);
    assert_eq!(net.a.wrong, 0);

    let fx = net.a.close(net.now);
    net.by_a(fx);
    let fx = net.a.open(false);
    net.by_a(fx);
    assert_eq!(net.a.told, State::Shows, "B counts again");

    for i in 0..50 {
        let id = format!("{i:04}");
        net.a.linked(&id, false);
        net.a.aside(&id, net.now);
    }
    assert_eq!(net.a.aside.len(), MAX_ASIDE);
    assert_eq!(net.a.aside.last().map(String::as_str), Some("0049"));
}

/// "Not this one" was a mistake: both are as before, whatever happened in between, and all that was counted stays.
#[test]
fn who_was_put_aside_comes_back_when_somebody_wants_it() {
    let other_shows = |net: &mut Net| {
        let fx = net.b.show();
        net.by_b(fx);
    };
    let link_anew = |net: &mut Net| {
        let fx = net.a.unlinked(B, net.now);
        net.by_a(fx);
        let fx = net.b.unlinked(A, net.now);
        net.by_b(fx);
        let fx = net.a.linked(B, false);
        net.by_a(fx);
        let fx = net.b.linked(A, false);
        net.by_b(fx);
    };
    let nothing = |_: &mut Net| {};
    let between: [&dyn Fn(&mut Net); 3] = [&nothing, &other_shows, &link_anew];
    for (i, between) in between.iter().enumerate() {
        for pressed in [false, true] {
            let mut net = Net::new();
            if pressed {
                let fx = net.a.show();
                net.by_a(fx);
            }
            let wrong = (net.shown() + 1) % 10_000;
            net.types(wrong).expect("a try");
            let fx = net.a.aside(B, net.now);
            net.by_a(fx);
            assert_eq!(net.a.view()["aside"], json!([B]));
            between(&mut net);
            assert_eq!(net.b.is_ready(A), Some(false), "not by itself");

            assert!(net.a.back("somebody").is_empty());
            let before = (net.a.shown, net.a.pressed);
            let fx = net.a.back(B);
            net.by_a(fx);
            if i != 1 {
                assert_eq!((net.a.shown, net.a.pressed), before, "{i} {pressed}");
            }
            assert!(net.a.back(B).is_empty(), "once");
            assert_eq!(net.a.view()["aside"].as_array().map(Vec::len), Some(0));
            assert_eq!(
                (net.a.is_ready(B), net.b.is_ready(A)),
                (Some(true), Some(true))
            );
            let told = [net.a.told, net.b.told];
            let one_shows = [State::Shows, State::Types];
            assert!(
                told == one_shows || told == [State::Types, State::Shows],
                "{i} {pressed}: {told:?}"
            );
            assert_eq!(net.a.wrong, 1);
            assert_eq!(net.b.peers[0].typed_wrong, u8::from(i != 2), "{i}");
        }
    }
}

/// Also while it is away: then it is there with its next link.
#[test]
fn who_comes_back_while_it_is_away_is_there_with_its_next_link() {
    let mut net = Net::new();
    let fx = net.a.aside(B, net.now);
    net.by_a(fx);
    let fx = net.a.unlinked(B, net.now);
    net.by_a(fx);
    let fx = net.b.unlinked(A, net.now);
    net.by_b(fx);
    assert!(net.a.back(B).is_empty());
    let fx = net.a.linked(B, false);
    net.by_a(fx);
    let fx = net.b.linked(A, false);
    net.by_b(fx);
    assert_eq!(
        (net.a.is_ready(B), net.b.is_ready(A)),
        (Some(true), Some(true))
    );
}

/// Three wrong ones here, or typed here: "Not this one" and back is no way round it, nor round the 10 minutes.
#[test]
fn who_comes_back_brings_no_new_tries() {
    let mut net = Net::new();
    for _ in 0..3 {
        let wrong = (net.shown() + 1) % 10_000;
        net.types(wrong).expect("a try");
    }
    let there_and_back = |net: &mut Net| {
        let fx = net.a.aside(B, net.now);
        net.by_a(fx);
        let fx = net.a.back(B);
        net.by_a(fx);
        let fx = net.b.aside(A, net.now);
        net.by_b(fx);
        let fx = net.b.back(A);
        net.by_b(fx);
    };
    there_and_back(&mut net);
    assert_eq!(
        (net.a.told, net.a.view()["stopped"].as_str()),
        (State::Stopped, Some("here"))
    );
    assert_eq!(net.b.view()["stopped"], json!(A));
    assert_eq!(
        net.b.type_number(A, 1234, KEY_A, net.now).err(),
        Some("stopped")
    );
    let fx = net.a.new_number(net.now);
    net.by_a(fx);
    there_and_back(&mut net);
    assert_eq!(net.a.may, 1, "one try only");
}

/// Who was put aside is not offered when the page here closes. When it opens anew, all begins again.
#[test]
fn who_was_put_aside_is_ready_again_when_the_page_opens_anew() {
    let mut net = Net::new();
    let fx = net.a.aside(B, net.now);
    net.by_a(fx);
    assert_eq!(net.a.is_ready(B), Some(false));
    let fx = net.a.close(net.now);
    net.by_a(fx);
    assert_eq!(net.a.is_ready(B), Some(false), "not by itself");
    let fx = net.a.open(false);
    net.by_a(fx);
    assert_eq!(net.a.is_ready(B), Some(true));
    assert!(net.a.view()["shows"].is_string());
    assert_eq!(net.b.view()["from"], json!([A]));
}

/// The one that was put aside hears nothing until then: also when the link breaks and comes back, and while a number is
/// shown to somebody else.
#[test]
fn who_was_put_aside_hears_nothing_until_the_page_opens_anew() {
    let mut net = Net::new();
    let fx = net.a.aside(B, net.now);
    net.by_a(fx);
    let is_aside = |net: &Net| {
        assert_eq!(net.b.is_ready(A), Some(false));
        assert_eq!(net.b.view()["from"].as_array().map(Vec::len), Some(0));
    };
    is_aside(&net);

    let fx = net.a.unlinked(B, net.now);
    net.by_a(fx);
    let fx = net.b.unlinked(A, net.now);
    net.by_b(fx);
    let fx = net.a.linked(B, false);
    net.by_a(fx);
    let fx = net.b.linked(A, false);
    net.by_b(fx);
    is_aside(&net);

    let mut out = net.a.linked(C, false);
    let key = b"the key of c";
    out.extend(net.a.packet(C, &ready(State::Looks), key, net.now));
    assert!(net.a.view()["shows"].is_string());
    let is_for_c = |fx: &Do| matches!(fx, Do::Send(to, _) if to == C);
    assert!(!out.is_empty() && out.iter().all(is_for_c), "{out:?}");
    is_aside(&net);
}

/// A computer that sees its own key in the one that types, or that has put it aside, takes no try.
#[test]
fn its_own_key_or_one_put_aside_hears_closed() {
    let mut net = Net::new();
    net.seen_by_a = KEY_A;
    let number = net.shown();
    net.types(number).expect("a try");
    assert_eq!(net.heard_b.answers, [Err("closed")]);
    assert_eq!(net.a.wrong, 0);

    let mut net = Net::new();
    // It shows also without B, so that only "Not this one" keeps the try out.
    let fx = net.a.show();
    net.by_a(fx);
    let number = net.shown();
    let fx = net.a.aside(B, net.now);
    net.by_a(fx);
    net.b.peers[0].state = State::Shows;
    net.types(number).expect("a try");
    assert_eq!(net.heard_b.answers, [Err("closed")]);
    assert_eq!(net.a.wrong, 0);
}

/// One that says `stopped` hides nobody that shows a number.
#[test]
fn a_stopped_one_counts_only_while_nobody_shows() {
    let mut net = Net::new();
    // What B tells C goes nowhere here.
    drop(net.b.linked(C, false));
    let fx = net
        .b
        .packet(C, &ready(State::Stopped), b"the key of c", net.now);
    assert!(fx.is_empty());
    assert_eq!(net.b.view()["stopped"], Value::Null);
    assert_eq!(net.b.view()["from"], json!([A]));
    let fx = net.b.packet(A, &ready(State::Away), KEY_A, net.now);
    drop(fx);
    assert_eq!(net.b.view()["stopped"], C);
}

/// The order of the values on the wire, held against CPace with the roles of protocol.md: the random bytes of the one that types
/// first in the session, the key of the one that shows first in the channel.
#[test]
fn a_try_against_fixed_bytes_on_the_wire() {
    let (theirs, ours) = ([0x11; 32], [0x22; 32]);
    let channel = cpace::channel(KEY_A, KEY_B);

    // A shows: the test types.
    let mut a = Number::new(A, KEY_A);
    drop(a.linked(B, false));
    drop(a.packet(B, &ready(State::Types), KEY_B, Instant::now()));
    drop(a.open(true));
    let number = a.shown.expect("a number");
    let asked = made(TRY, &[("random", &hex(&theirs))]);
    let fx = a.packet(B, &asked, KEY_B, Instant::now());
    let [Do::Send(_, go)] = &fx[..] else {
        panic!("{fx:?}")
    };
    let (rs, ya) = (
        bytes(go, "random").expect("random"),
        bytes(go, "point").expect("point"),
    );
    let sid_a: [u8; 64] = [theirs, rs].concat().try_into().expect("64");
    let typer = Party::new(number, Role::Types, sid_a, &channel, [0x44; 32]);
    let keys = typer.finish(&ya).expect("keys");
    let answer = made(
        ANSWER,
        &[
            ("point", &hex(&typer.point())),
            ("proof", &hex(&keys.proof(Role::Types))),
        ],
    );
    let fx = a.packet(B, &answer, KEY_B, Instant::now());
    let end = fx.iter().find_map(|fx| match fx {
        Do::Paired { end, .. } => end.clone(),
        _ => None,
    });
    let proof = bytes(&end.expect("paired"), "proof").expect("its proof");
    assert!(keys.check(Role::Shows, &proof));

    // B types: the test shows.
    let mut b = Number::new(B, KEY_B);
    drop(b.linked(A, false));
    drop(b.packet(A, &ready(State::Shows), KEY_A, Instant::now()));
    drop(b.open(false));
    let fx = b
        .type_number(A, 4827, KEY_A, Instant::now())
        .expect("a try");
    let [Do::Send(_, asked)] = &fx[..] else {
        panic!("{fx:?}")
    };
    let rt = bytes(asked, "random").expect("random");
    let sid_b: [u8; 64] = [rt, ours].concat().try_into().expect("64");
    let shower = Party::new(4827, Role::Shows, sid_b, &channel, [0x33; 32]);
    let go = made(
        GO,
        &[("random", &hex(&ours)), ("point", &hex(&shower.point()))],
    );
    let fx = b.packet(A, &go, KEY_A, Instant::now());
    let [Do::Send(_, answer)] = &fx[..] else {
        panic!("{fx:?}")
    };
    let keys = shower
        .finish(&bytes(answer, "point").expect("point"))
        .expect("keys");
    assert!(keys.check(Role::Types, &bytes(answer, "proof").expect("proof")));
    let end = end_paired(&keys.proof(Role::Shows));
    let fx = b.packet(A, &end, KEY_A, Instant::now());
    assert!(fx.iter().any(|fx| matches!(
        fx,
        Do::Paired {
            typed_here: true,
            ..
        }
    )));
}

fn end_paired(proof: &[u8]) -> Packet {
    end("paired", Some(proof))
}

/// A pairing that ends while the link lives: both take part again at once, and the number pairs them anew.
#[test]
fn after_a_pairing_has_ended_on_the_link_the_number_pairs_again() {
    let mut net = Net::new();
    let number = net.shown();
    net.types(number).expect("a try");
    assert_eq!(net.is_paired(), (true, true));
    assert_eq!(net.a.view()["shows"], Value::Null, "nobody to show it to");
    // What a paired one tells is kept.
    let fx = net.b.close(net.now);
    net.by_b(fx);
    let fx = net.b.open(false);
    net.by_b(fx);
    // Unpaired: the registry tells both.
    let fx = net.a.linked(B, false);
    net.by_a(fx);
    let fx = net.b.linked(A, false);
    net.by_b(fx);
    assert_eq!((net.a.told, net.b.told), (State::Shows, State::Types));
    net.heard_a = Heard::default();
    net.heard_b = Heard::default();
    let number = net.shown();
    net.types(number).expect("a try");
    assert_eq!(net.is_paired(), (true, true));
}

/// Wrong ones typed here count for the one that showed them only.
#[test]
fn wrong_ones_typed_here_count_for_each_device() {
    let mut net = Net::new();
    drop(net.b.linked(C, false));
    drop(
        net.b
            .packet(C, &ready(State::Shows), b"the key of c", net.now),
    );
    for _ in 0..3 {
        let number = net.shown();
        net.types((number + 1) % 10_000).expect("a try");
    }
    assert_eq!(net.types(1234), Err("stopped"));
    assert_eq!(net.b.view()["stopped"], A);
    let fx = net.b.type_number(C, 1234, b"the key of c", net.now);
    assert!(fx.is_ok(), "C is another one");
}

/// Both show and both type at the same moment: both hear `busy`, and nothing counts.
#[test]
fn two_that_type_at_the_same_moment_hear_busy() {
    let mut net = Net::new();
    let fx = net.b.show();
    net.by_b(fx);
    let fx = net.a.show();
    net.by_a(fx);
    // That it types now is still on its way to A.
    net.a.peers[0].state = State::Shows;
    let (number_a, number_b) = (net.a.shown.expect("A"), net.b.shown.expect("B"));
    let sent = |fx: Vec<Do>| match &fx[..] {
        [Do::Send(_, p)] => p.clone(),
        _ => panic!("{fx:?}"),
    };
    let try_a = sent(
        net.a
            .type_number(B, number_b, KEY_B, net.now)
            .expect("a try"),
    );
    let try_b = sent(
        net.b
            .type_number(A, number_a, KEY_A, net.now)
            .expect("a try"),
    );
    // They cross on the wire.
    let to_a = net.b.packet(A, &try_a, KEY_A, net.now);
    let to_b = net.a.packet(B, &try_b, KEY_B, net.now);
    net.by_b(to_a);
    net.by_a(to_b);
    assert_eq!(net.heard_a.answers, [Err("busy")]);
    assert_eq!(net.heard_b.answers, [Err("busy")]);
    assert_eq!((net.a.wrong, net.b.wrong), (0, 0));
}

/// "Show it here" and the number do not outlive the page.
#[test]
fn show_it_here_and_the_number_end_with_the_page() {
    let mut net = Net::new();
    let fx = net.b.show();
    net.by_b(fx);
    assert_eq!(net.b.told, State::Shows);
    let fx = net.b.close(net.now);
    net.by_b(fx);
    assert_eq!(net.b.shown, None);
    let fx = net.b.open(false);
    net.by_b(fx);
    assert_eq!(net.b.told, State::Types, "A has the greater ID");
    let fx = net.a.close(net.now);
    net.by_a(fx);
    assert_eq!(net.a.shown, None);
    let fx = net.a.open(false);
    net.by_a(fx);
    assert!(net.a.shown.is_some());
}

/// After our proof every end counts, and `busy` or `closed` from the other one is told as `wrong`: else the app would type again
/// by itself, and one typed number would be more than one guess.
#[test]
fn after_our_proof_busy_or_closed_is_told_as_wrong() {
    let ends = || [end("busy", None), end("closed", None), ready(State::Away)];
    for packet in ends() {
        let mut net = Net::new();
        let number = net.shown();
        net.hold = Some(ANSWER);
        net.types(number).expect("a try");
        let fx = net.b.packet(A, &packet, KEY_A, net.now);
        net.by_b(fx);
        assert_eq!(net.heard_b.answers, [Err("wrong")], "{packet:?}");
        assert_eq!(net.b.peers[0].typed_wrong, 1, "{packet:?}");
    }
    // While nothing came back, they are told as they are, and nothing counts.
    for (packet, word) in ends().into_iter().zip(["busy", "closed", "closed"]) {
        let mut net = Net::new();
        let number = net.shown();
        net.hold = Some(TRY);
        net.types(number).expect("a try");
        let fx = net.b.packet(A, &packet, KEY_A, net.now);
        net.by_b(fx);
        assert_eq!(net.heard_b.answers, [Err(word)], "{packet:?}");
        assert_eq!(net.b.peers[0].typed_wrong, 0, "{packet:?}");
    }
}

/// `busy` costs nothing only while nothing that depends on the number has gone out: after a `go` or a proof, a crossing `try`
/// counts as every other end.
#[test]
fn a_crossing_try_after_go_or_a_proof_counts() {
    // A has sent its `go`; B's answer stays here, and a `try` comes from B instead.
    let mut net = Net::new();
    let number = net.shown();
    net.hold = Some(ANSWER);
    net.types(number).expect("a try");
    let asked = made(TRY, &[("random", &"1".repeat(64))]);
    let fx = net.a.packet(B, &asked, KEY_B, net.now);
    net.by_a(fx);
    assert_eq!(net.a.wrong, 1, "A's number is used up");
    // B has sent its proof; a `try` comes from A instead of the end.
    let mut net = Net::new();
    let number = net.shown();
    net.hold = Some(END);
    net.types(number).expect("a try");
    let fx = net.b.packet(A, &asked, KEY_A, net.now);
    net.by_b(fx);
    assert_eq!(net.heard_b.answers, [Err("wrong")]);
    assert_eq!(net.b.peers[0].typed_wrong, 1, "it counts here, too");
}

/// Both pages close while the two are paired, and the pairing ends after that: each knows that the other's page is closed. What
/// a paired device tells is kept for that.
#[test]
fn pages_closed_while_paired_are_known_when_the_pairing_ends() {
    let mut net = Net::new();
    let number = net.shown();
    net.types(number).expect("a try");
    assert_eq!(net.is_paired(), (true, true));
    let fx = net.a.close(net.now);
    net.by_a(fx);
    let fx = net.b.close(net.now);
    net.by_b(fx);
    // B's pairing ends first: A, still paired, hears it and keeps it.
    let fx = net.b.linked(A, false);
    net.by_b(fx);
    let fx = net.a.linked(B, false);
    net.by_a(fx);
    assert_eq!(net.a.is_ready(B), Some(false));
    assert_eq!(net.b.is_ready(A), Some(false));
}

/// Three that are all linked. What one tells another comes in order, and what several tell in any order.
struct Room {
    all: [Number; 3],
    ways: [[VecDeque<Packet>; 3]; 3],
    now: Instant,
    /// Who counts whom as paired.
    paired: Vec<(usize, usize)>,
    /// On their way to the disk, each with the `end` that waits for it.
    saves: Vec<(usize, usize, Option<Packet>)>,
    /// Whether that works is up to the dice.
    may_fail: bool,
    dice: u64,
}

impl Room {
    /// The last one has the greatest ID.
    const IDS: [&str; 3] = [C, B, A];
    const KEYS: [&[u8]; 3] = [b"the key of c", KEY_B, KEY_A];

    fn new(dice: u64) -> Self {
        let mut room = Self {
            all: [0, 1, 2].map(|i| Number::new(Self::IDS[i], Self::KEYS[i])),
            ways: Default::default(),
            now: Instant::now(),
            paired: Vec::new(),
            saves: Vec::new(),
            may_fail: false,
            // Small seeds alone begin alike.
            dice: dice.wrapping_mul(0x9e37_79b9_7f4a_7c15),
        };
        for (i, j) in [(0, 1), (1, 2), (2, 0)] {
            room.link(i, j);
        }
        room
    }

    fn dice(&mut self, sides: usize) -> usize {
        self.dice ^= self.dice << 13;
        self.dice ^= self.dice >> 7;
        self.dice ^= self.dice << 17;
        usize::try_from(self.dice >> 40).expect("small") % sides
    }

    /// A new link: what was on its way is gone. A pairing of the two has ended meanwhile.
    fn link(&mut self, i: usize, j: usize) {
        self.paired
            .retain(|pair| *pair != (i, j) && *pair != (j, i));
        self.saves
            .retain(|(a, b, _)| (*a, *b) != (i, j) && (*a, *b) != (j, i));
        for (i, j) in [(i, j), (j, i)] {
            self.ways[i][j].clear();
            let fx = self.all[i].unlinked(Self::IDS[j], self.now);
            self.sends(i, fx);
        }
        for (i, j) in [(i, j), (j, i)] {
            self.ways[i][j].clear();
            let fx = self.all[i].linked(Self::IDS[j], false);
            self.sends(i, fx);
        }
    }

    fn sends(&mut self, from: usize, fx: Vec<Do>) {
        for effect in fx {
            match effect {
                Do::Send(to, packet) => self.ways[from][Self::at(&to)].push_back(packet),
                Do::Paired { id, end, .. } => {
                    self.paired.push((from, Self::at(&id)));
                    self.saves.push((from, Self::at(&id), end));
                }
                Do::Answer(_) => {}
            }
        }
    }

    fn at(id: &str) -> usize {
        Self::IDS.iter().position(|it| *it == id).expect("known")
    }

    /// As the registry does it: the machine hears it, and the other one gets `pair: false`.
    fn unpair(&mut self, i: usize, j: usize) {
        if self.paired.contains(&(i, j)) {
            self.ways[i][j].push_back(Packet::pair_reject());
            self.is_unpaired(i, j);
        }
    }

    fn is_unpaired(&mut self, i: usize, j: usize) {
        self.paired.retain(|pair| *pair != (i, j));
        self.saves.retain(|(a, b, _)| (*a, *b) != (i, j));
        self.by(i, |it| it.linked(Self::IDS[j], false));
    }

    fn is_saved(&mut self) {
        let (i, j, end) = self.saves.remove(0);
        let works = !self.may_fail || self.dice(3) > 0;
        let end = end.map(|end| match works {
            true => end,
            false => super::end("not_saved", None),
        });
        self.ways[i][j].extend(end);
        if !works {
            self.unpair(i, j);
        }
    }

    /// One packet arrives, or a pairing is saved or not, if there is one.
    fn step(&mut self) -> bool {
        let is_quiet = self.ways.iter().flatten().all(VecDeque::is_empty);
        if !self.saves.is_empty() && (is_quiet || self.dice(4) == 0) {
            self.is_saved();
            return true;
        }
        let first = self.dice(9);
        let mut ways = (0..9).map(|n| ((first + n) % 9 / 3, (first + n) % 9 % 3));
        let Some((from, to)) = ways.find(|(i, j)| !self.ways[*i][*j].is_empty()) else {
            return false;
        };
        let packet = self.ways[from][to].pop_front().expect("one");
        if packet.packet_type == crate::packet::TYPE_PAIR {
            if self.paired.contains(&(to, from)) {
                self.is_unpaired(to, from);
            }
            return true;
        }
        let (id, key) = (Self::IDS[from], Self::KEYS[from]);
        let fx = self.all[to].packet(id, &packet, key, self.now);
        self.sends(to, fx);
        true
    }

    fn quiet(&mut self) {
        let mut steps = 0;
        while self.step() {
            steps += 1;
            assert!(steps < 1000, "it comes to an end");
        }
    }

    fn by(&mut self, i: usize, what: impl FnOnce(&mut Number) -> Vec<Do>) {
        let fx = what(&mut self.all[i]);
        self.sends(i, fx);
    }

    fn types(&mut self, i: usize, whose: usize, number: u16) -> Result<(), &'static str> {
        let (id, key) = (Self::IDS[whose], Self::KEYS[whose]);
        let fx = self.all[i].type_number(id, number, key, self.now)?;
        self.sends(i, fx);
        Ok(())
    }

    fn told(&self) -> [State; 3] {
        self.all.each_ref().map(|it| it.told)
    }

    /// Two that have their pages open, and that have not put each other aside there, know it of each other. How many.
    fn pairs_that_are_ready(&self) -> usize {
        let has_aside = |i: usize, j: usize| self.all[i].aside.iter().any(|id| *id == Self::IDS[j]);
        let mut count = 0;
        for (i, j) in [(0, 1), (1, 2), (2, 0)] {
            let are_open = self.all[i].is_open() && self.all[j].is_open();
            let is_paired = self.paired.contains(&(i, j)) || self.paired.contains(&(j, i));
            if are_open && !is_paired && !has_aside(i, j) && !has_aside(j, i) {
                let knows = |i: usize, j: usize| self.all[i].is_ready(Self::IDS[j]);
                assert_eq!(
                    (knows(i, j), knows(j, i)),
                    (Some(true), Some(true)),
                    "{i} {j}"
                );
                count += 1;
            }
        }
        count
    }
}

/// Whatever they press, and in whatever order it arrives: when all is quiet, one shows a number and the others can type it.
#[test]
fn whatever_is_pressed_one_shows_and_the_others_type() {
    let (mut asked, mut ended, mut ready) = (0, 0, 0);
    for seed in 1..=200 {
        let mut room = Room::new(seed);
        room.may_fail = true;
        for _ in 0..20 {
            for _ in 0..=room.dice(4) {
                // Half of the walks have "Not this one" and its way back, too.
                let (i, what) = (room.dice(3), room.dice(11 + 2 * usize::from(seed % 2 == 0)));
                let other = (i + 1 + room.dice(2)) % 3;
                let now = room.now;
                match (what, room.all[i].is_open()) {
                    (0..=3, false) => room.by(i, |it| it.open(what == 0)),
                    (0, true) => room.by(i, |it| it.close(now)),
                    (1..=3, true) => room.by(i, Number::show),
                    (4, _) => room.by(i, |it| it.new_number(now)),
                    (5, _) => room.link(i, other),
                    (6, _) => room.unpair(i, other),
                    (11, _) => room.by(i, |it| it.aside(Room::IDS[other], now)),
                    (12, _) => room.by(i, |it| it.back(Room::IDS[other])),
                    _ => {
                        let right = room.all[other].shown.unwrap_or(0);
                        let is_right = room.dice(2) == 0;
                        let number = if is_right {
                            right
                        } else {
                            (right + 1) % 10_000
                        };
                        let _ = room.types(i, other, number);
                    }
                }
                for _ in 0..room.dice(6) {
                    room.step();
                }
            }
            room.quiet();
            room.now += TRY_TIME;
            for i in 0..3 {
                let now = room.now;
                room.by(i, |it| it.timeout(now));
            }
            room.quiet();
            // A pairing that is still there ends, too.
            while let Some(&(i, j)) = room.paired.first() {
                ended += 1;
                room.unpair(i, j);
                room.quiet();
            }
            ready += room.pairs_that_are_ready();
            let mut told = room.told().to_vec();
            told.retain(|state| *state != State::Away);
            let is_aside = room.all.iter().any(|it| !it.aside.is_empty());
            if is_aside || told.len() < 2 || told.contains(&State::Stopped) {
                continue;
            }
            asked += 1;
            let count = |state| told.iter().filter(|it| **it == state).count();
            let is_good = count(State::Shows) == 1 && count(State::Types) == told.len() - 1;
            assert!(is_good, "seed {seed}: {told:?}");
        }
    }
    let counts = [asked, ended, ready];
    assert!(asked > 1000 && ended > 100 && ready > 1000, "{counts:?}");
}

/// The last press takes the number from the one that shows it, and not the try that runs with it.
#[test]
fn a_try_goes_on_when_another_one_begins_to_show() {
    // The third one presses, or the one that types.
    for (presses, right) in [(0, true), (0, false), (1, true), (1, false)] {
        let mut room = Room::new(1);
        for i in 0..3 {
            room.by(i, |it| it.open(i == 2));
            room.quiet();
        }
        assert_eq!(room.told(), [State::Types, State::Types, State::Shows]);
        let number = room.all[2].shown.expect("a number");
        let typed = if right { number } else { (number + 1) % 10_000 };
        room.types(1, 2, typed).expect("a try");
        while !matches!(&room.all[2].running, Some(t) if matches!(t.step, Step::Went(_))) {
            assert!(room.step());
        }
        room.by(presses, Number::show);
        room.quiet();
        assert!(room.all.iter().all(|it| it.running.is_none()));
        let pairs = [(2, 1), (1, 2)];
        assert_eq!(room.paired, if right { &pairs[..] } else { &[] });
        assert_eq!(room.all[2].wrong, u8::from(!right), "it counts as before");
        // After a pairing the greatest ID of the others may have begun by itself at the same moment.
        let shows = room.told().iter().position(|it| *it == State::Shows);
        assert!(shows == Some(presses) || right && shows.is_some());
    }
}

#[test]
fn a_third_one_with_the_greatest_id_does_not_take_the_number_when_it_opens() {
    let mut room = Room::new(1);
    room.by(0, |it| it.open(false));
    room.by(1, |it| it.open(false));
    room.quiet();
    assert_eq!(room.told(), [State::Types, State::Shows, State::Away]);
    room.by(0, Number::show);
    room.quiet();
    let number = room.all[0].shown;
    room.by(2, |it| it.open(false));
    room.quiet();
    assert_eq!(room.told(), [State::Shows, State::Types, State::Types]);
    assert_eq!(room.all[0].shown, number);
    // Without its link the greatest one began to show for the other one. With a new link that is the later one.
    room.link(0, 2);
    room.quiet();
    assert_eq!(room.told(), [State::Types, State::Types, State::Shows]);
}

/// When another one begins to show, a stopped one stays stopped: no new number and no try without "New number".
#[test]
fn a_stopped_one_stays_stopped_when_another_one_shows() {
    let mut room = Room::new(1);
    room.by(0, |it| it.open(true));
    room.by(1, |it| it.open(false));
    room.quiet();
    for _ in 0..3 {
        let number = room.all[0].shown.expect("a number");
        room.types(1, 0, (number + 1) % 10_000).expect("a try");
        room.quiet();
    }
    assert_eq!(room.told()[0], State::Stopped);
    room.by(1, Number::show);
    room.quiet();
    assert!(!room.all[0].pressed);
    let is_stopped = |room: &mut Room| {
        assert_eq!((room.told()[0], room.all[0].shown), (State::Stopped, None));
        let packet = made(TRY, &[("random", &"1".repeat(64))]);
        let fx = room.all[0].packet(B, &packet, KEY_B, room.now);
        assert!(
            matches!(&fx[..], [Do::Send(_, p)] if p.body_str("why") == Some("closed")),
            "{fx:?}"
        );
        assert!(room.all[0].running.is_none());
    };
    is_stopped(&mut room);
    let now = room.now;
    room.by(1, |it| it.close(now));
    room.quiet();
    room.by(1, |it| it.open(false));
    room.quiet();
    is_stopped(&mut room);
    // "New number" while the other one shows: it types, and after that one has gone it has one try, as before.
    room.by(1, Number::show);
    room.quiet();
    room.by(0, |it| it.new_number(now));
    room.quiet();
    assert_eq!(room.told()[..2], [State::Types, State::Shows]);
    assert_eq!((room.all[0].shown, room.all[0].may), (None, 1));
}
