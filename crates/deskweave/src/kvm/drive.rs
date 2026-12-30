// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: shared/inputlane.js, linux-helper/src/capture.c, linux/kvm.js

//! The sending side while it drives another computer: what goes out, on which path and when, and
//! when to give up. Pure: no display, no clock, no I/O.

use std::time::{Duration, Instant};

use serde_json::Value;

use super::crossing::Held;
use super::keys::{Hotkey, Keys, repeats};
use super::lane::{EventKind, InputEvent, LaneBody, MAX_EVENTS_PER_PACKET};
use super::receiver::MoveTotals;
use crate::few::FewMap;
use crate::json::json;
use crate::packet::{self, Packet};

/// Moves go out at most this often, the first at once.
const MOVE_GAP: Duration = Duration::from_millis(2);
/// The last move and the last events are sent again so long after them, in case they were lost. The move also goes with
/// each PING for a while.
const RESEND_AT: [Duration; 2] = [Duration::from_millis(8), Duration::from_millis(24)];
const RESEND_WITH_PING: Duration = Duration::from_secs(3);
const PING_EVERY: Duration = Duration::from_millis(250);
/// The lane is down after this many PINGs without an answer.
const PINGS_LOST: u32 = 3;
/// How often to ask over TLS while the lane is down.
const TLS_PING_EVERY: Duration = Duration::from_millis(500);
const ACCEPT_WAIT: Duration = Duration::from_secs(1);
/// The receiver takes the same time: from then on the pointer is at home here, so there nothing may be typed any more.
pub(super) const SILENCE: Duration = Duration::from_secs(2);
/// X's own defaults. Raw events carry no repeats.
const REPEAT_DELAY: Duration = Duration::from_millis(500);
const REPEAT_EVERY: Duration = Duration::from_millis(33);

#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    Lane(LaneBody),
    Tls(Packet),
    /// Give up driving, for this reason.
    Home(&'static str),
}

/// When something was sent on the lane, and how often again since then.
#[derive(Debug, Clone, Copy, Default)]
struct Sent {
    at: Option<Instant>,
    again: usize,
}

impl Sent {
    fn now(now: Instant) -> Self {
        let at = Some(now);
        Self { at, again: 0 }
    }

    fn due(&self) -> Option<Instant> {
        Some(self.at? + *RESEND_AT.get(self.again)?)
    }
}

/// One session of driving, from `enter` until the pointer comes home.
#[derive(Debug)]
pub struct Drive {
    route: u32,
    start: Instant,
    accepted: bool,
    last_heard: Instant,

    /// The next PING, once the other side has told its lane port.
    ping_at: Option<Instant>,
    unanswered: u32,
    lane_up: bool,
    tls_ping_at: Instant,

    /// Where the pointer is by now, and the last move that was sent.
    at: (f64, f64),
    sent: MoveTotals,
    /// The last event sent before that move.
    sent_after: u32,
    move_sent: Sent,

    last_event: u32,
    /// The last events of this route, the oldest first. Each packet of events on the lane carries them all: whoever lost
    /// one gets it with the next, and what is there already is dropped by its number.
    events: Vec<InputEvent>,
    /// Not the same as `move_sent`: a mouse that moves would put the events off each time.
    events_sent: Sent,
    keys: Keys,
    held: FewMap<u16, ()>,
    repeat: Option<(u16, Instant)>,
}

impl Drive {
    pub fn new(route: u32, held: Held, now: Instant) -> Self {
        Self {
            route,
            start: now,
            accepted: false,
            last_heard: now,
            ping_at: None,
            unanswered: 0,
            lane_up: false,
            tls_ping_at: now + TLS_PING_EVERY,
            at: (0.0, 0.0),
            sent: MoveTotals {
                move_seq: 0,
                dx: 0.0,
                dy: 0.0,
            },
            sent_after: 0,
            move_sent: Sent::default(),
            last_event: 0,
            events: Vec::new(),
            events_sent: Sent::default(),
            keys: Keys::new(held),
            held: FewMap::default(),
            repeat: None,
        }
    }

    pub fn route(&self) -> u32 {
        self.route
    }

    pub fn lane_up(&self) -> bool {
        self.lane_up
    }

    /// The other computer took the input. `has_lane`: its lane can be reached.
    pub fn accepted(&mut self, has_lane: bool, now: Instant) {
        self.accepted = true;
        self.last_heard = now;
        if has_lane && self.ping_at.is_none() {
            self.ping_at = Some(now);
        }
    }

    #[cfg(feature = "drag")]
    pub fn is_accepted(&self) -> bool {
        self.accepted
    }

    /// See [`Keys::keep_escape`].
    #[cfg(feature = "drag")]
    pub fn keep_escape(&mut self) -> bool {
        self.keys.keep_escape()
    }

    /// A packet of the other computer came over TLS.
    pub fn heard(&mut self, now: Instant) {
        self.last_heard = now;
    }

    pub fn pong(&mut self, now: Instant) {
        self.last_heard = now;
        self.unanswered = 0;
        self.lane_up = self.ping_at.is_some();
    }

    pub fn motion(&mut self, dx: f64, dy: f64, now: Instant) -> Vec<Out> {
        let mut out = Vec::new();
        self.at.0 += dx;
        self.at.1 += dy;
        if self.move_due().is_some_and(|due| now >= due) {
            self.send_move(now, &mut out);
        }
        out
    }

    pub fn button(&mut self, code: u16, pressed: bool, now: Instant) -> Vec<Out> {
        let mut out = Vec::new();
        if pressed {
            for (code, pressed) in self.keys.before_press() {
                self.send_key(code, pressed, now, &mut out);
            }
        }
        self.send_event(EventKind::Button { code, pressed }, now, &mut out);
        out
    }

    /// A scroll event.
    pub fn scroll(&mut self, kind: EventKind, now: Instant) -> Vec<Out> {
        let mut out = Vec::new();
        // No packet can carry it, nor the events beside it.
        if !matches!(kind, EventKind::ScrollSmooth { value, .. } if !value.is_finite()) {
            self.send_event(kind, now, &mut out);
        }
        out
    }

    pub fn key(&mut self, code: u16, pressed: bool, now: Instant) -> (Vec<Out>, Option<Hotkey>) {
        let mut out = Vec::new();
        let (send, hotkey) = self.keys.key(code, pressed, now);
        for (code, pressed) in send {
            self.send_key(code, pressed, now, &mut out);
        }
        (out, hotkey)
    }

    fn send_key(&mut self, code: u16, pressed: bool, now: Instant, out: &mut Vec<Out>) {
        // Nor a key that was already down before the pointer crossed.
        if !self.held.set(code, pressed) {
            return;
        }
        if pressed {
            self.repeat = repeats(code).then_some((code, now + REPEAT_DELAY));
        } else if self.repeat.is_some_and(|(key, _)| key == code) {
            self.repeat = None;
        }
        self.send_event(EventKind::Key { code, pressed }, now, out);
    }

    /// Sends one event on both paths, after the moves made before it.
    fn send_event(&mut self, kind: EventKind, now: Instant, out: &mut Vec<Out>) {
        if self.move_due().is_some() {
            self.send_move(now, out);
        }
        self.last_event += 1;
        let event = InputEvent {
            seq: self.last_event,
            fence_move: self.sent.move_seq,
            fence_dx: self.sent.dx,
            fence_dy: self.sent.dy,
            kind,
        };
        if self.events.len() == MAX_EVENTS_PER_PACKET {
            self.events.remove(0);
        }
        self.events.push(event);
        self.events_sent = Sent::now(now);
        if self.lane_up {
            out.push(self.last_events());
        }
        let body = json!({ "events": [event_json(&event)] });
        let packet = Packet::kvm(packet::TYPE_KVM_EVENTS, self.route, body);
        out.push(Out::Tls(packet));
    }

    fn last_events(&self) -> Out {
        let (route, events) = (self.route, self.events.clone());
        Out::Lane(LaneBody::Events { route, events })
    }

    /// When the motion that was not sent yet may go.
    fn move_due(&self) -> Option<Instant> {
        let moved = self.at != (self.sent.dx, self.sent.dy);
        moved.then(|| self.move_sent.at.map_or(self.start, |at| at + MOVE_GAP))
    }

    fn send_move(&mut self, now: Instant, out: &mut Vec<Out>) {
        self.sent = MoveTotals {
            move_seq: self.sent.move_seq + 1,
            dx: self.at.0,
            dy: self.at.1,
        };
        self.sent_after = self.last_event;
        self.move_sent = Sent::now(now);
        out.push(self.last_move());
    }

    fn last_move(&self) -> Out {
        let MoveTotals { move_seq, dx, dy } = self.sent;
        let route = self.route;
        if self.lane_up {
            return Out::Lane(LaneBody::Move {
                route,
                move_seq,
                event_seq: self.sent_after,
                dx,
                dy,
            });
        }
        let body = json!({ "moveSeq": move_seq, "dx": dx, "dy": dy });
        Out::Tls(Packet::kvm(packet::TYPE_KVM_MOVE, route, body))
    }

    /// When this is sent again on the lane. TLS loses nothing.
    fn resend_due(&self, sent: Sent) -> Option<Instant> {
        sent.due().filter(|_| self.lane_up)
    }

    /// When [`Self::tick`] has something to do next.
    pub fn deadline(&self) -> Instant {
        let give_up = if self.accepted {
            self.last_heard + SILENCE
        } else {
            self.start + ACCEPT_WAIT
        };
        [
            self.move_due(),
            self.resend_due(self.move_sent),
            self.resend_due(self.events_sent),
            self.ping_at,
            (!self.lane_up).then_some(self.tls_ping_at),
            self.repeat.map(|(_, at)| at),
            self.keys.tap_due(),
        ]
        .into_iter()
        .flatten()
        .fold(give_up, Instant::min)
    }

    pub fn tick(&mut self, now: Instant) -> Vec<Out> {
        if !self.accepted && now >= self.start + ACCEPT_WAIT {
            return vec![Out::Home("the other computer does not take the input")];
        }
        if now >= self.last_heard + SILENCE {
            return vec![Out::Home("the other computer stopped answering")];
        }
        let mut out = Vec::new();
        if self.ping_at.is_some_and(|at| now >= at) {
            if self.lane_up && self.unanswered >= PINGS_LOST {
                self.lane_up = false;
                self.tls_ping_at = now;
                // The last ones may have been lost with it.
                if self.sent.move_seq > 0 {
                    out.push(self.last_move());
                }
            }
            self.unanswered += 1;
            self.ping_at = Some(now + PING_EVERY);
            let t_us = now.saturating_duration_since(self.start).as_micros();
            out.push(Out::Lane(LaneBody::Ping {
                t_us: u64::try_from(t_us).unwrap_or(u64::MAX),
            }));
            let recent = |at: Instant| now.saturating_duration_since(at) < RESEND_WITH_PING;
            if self.lane_up && self.move_sent.at.is_some_and(recent) {
                out.push(self.last_move());
            }
        }
        if !self.lane_up && now >= self.tls_ping_at {
            self.tls_ping_at = now + TLS_PING_EVERY;
            let ping = Packet::kvm(packet::TYPE_KVM_PING, self.route, json!({}));
            out.push(Out::Tls(ping));
        }
        for (code, pressed) in self.keys.late_tap(now) {
            self.send_key(code, pressed, now, &mut out);
        }
        if let Some((code, at)) = self.repeat
            && now >= at
        {
            self.repeat = Some((code, now + REPEAT_EVERY));
            let (pressed, sent) = (true, self.events_sent);
            self.send_event(EventKind::Key { code, pressed }, now, &mut out);
            // The next repeat, or the release, carries it soon enough.
            self.events_sent = sent;
        }
        if self.move_due().is_some_and(|due| now >= due) {
            self.send_move(now, &mut out);
        } else if (self.resend_due(self.move_sent)).is_some_and(|due| now >= due) {
            self.move_sent.again += 1;
            out.push(self.last_move());
        }
        if (self.resend_due(self.events_sent)).is_some_and(|due| now >= due) {
            self.events_sent.again += 1;
            out.push(self.last_events());
        }
        out
    }
}

/// The JSON form of an event; the opposite of [`super::parse_json_event`].
fn event_json(event: &InputEvent) -> Value {
    let (name, value) = match event.kind {
        EventKind::Button { code, pressed } => {
            ("button", json!({ "code": code, "pressed": pressed }))
        }
        EventKind::Key { code, pressed } => ("key", json!({ "code": code, "pressed": pressed })),
        EventKind::Scroll { axis, v120 } => ("scroll", json!({ "axis": axis, "v120": v120 })),
        EventKind::ScrollSmooth { axis, value } => {
            ("scrollSmooth", json!({ "axis": axis, "value": value }))
        }
    };
    json!({
        "seq": event.seq,
        "moveSeq": event.fence_move,
        "fence": [event.fence_dx, event.fence_dy],
        name: value,
    })
}

#[cfg(test)]
mod tests {
    use super::super::lane::ScrollAxis;
    use super::super::parse_json_event;
    use super::super::receiver::{Edge, InjectOp, Receiver, Via};
    use super::*;

    const A: u16 = 30;
    const SHIFT: u16 = 42;

    /// A [`Drive`] with a clock that starts at 0 ms, and the other computer's [`Receiver`].
    struct Rig {
        drive: Drive,
        start: Instant,
        now: Instant,
        answers: bool,
        log: Vec<(u64, Out)>,
    }

    impl Rig {
        fn new() -> Self {
            let start = Instant::now();
            Self {
                drive: Drive::new(1, Held::default(), start),
                start,
                now: start,
                answers: true,
                log: Vec::new(),
            }
        }

        /// Accepted at 0 ms, with the lane up.
        fn driving() -> Self {
            let mut rig = Self::new();
            rig.drive.accepted(true, rig.start);
            rig.until(0);
            assert!(rig.drive.lane_up());
            rig.log.clear();
            rig
        }

        fn note(&mut self, out: Vec<Out>) {
            let ms = self.now.duration_since(self.start).as_millis() as u64;
            for out in out {
                if self.answers && matches!(out, Out::Lane(LaneBody::Ping { .. })) {
                    self.drive.pong(self.now);
                }
                self.log.push((ms, out));
            }
        }

        /// Lets the clock run to `ms`, waking up at each deadline like the daemon does.
        fn until(&mut self, ms: u64) {
            let end = self.start + Duration::from_millis(ms);
            while self.drive.deadline() <= end {
                self.now = self.now.max(self.drive.deadline());
                let out = self.drive.tick(self.now);
                let home = matches!(out.as_slice(), [Out::Home(_)]);
                assert!(!out.is_empty(), "woken for nothing");
                self.note(out);
                if home {
                    return;
                }
            }
            self.now = end;
        }

        fn motion(&mut self, dx: f64, dy: f64) {
            let out = self.drive.motion(dx, dy, self.now);
            self.note(out);
        }

        fn key(&mut self, code: u16, pressed: bool) -> Option<Hotkey> {
            let (out, hotkey) = self.drive.key(code, pressed, self.now);
            self.note(out);
            hotkey
        }

        fn click(&mut self, pressed: bool) {
            let out = self.drive.button(272, pressed, self.now);
            self.note(out);
        }

        /// Lane moves: `(ms, number, totals, after event)`.
        fn lane_moves(&self) -> Vec<(u64, u32, f64, u32)> {
            let pick = |(ms, out): &(u64, Out)| match out {
                Out::Lane(LaneBody::Move {
                    move_seq,
                    dx,
                    event_seq,
                    ..
                }) => Some((*ms, *move_seq, *dx, *event_seq)),
                _ => None,
            };
            self.log.iter().filter_map(pick).collect()
        }

        fn tls(&self, packet_type: &str) -> Vec<(u64, Packet)> {
            let pick = |(ms, out): &(u64, Out)| match out {
                Out::Tls(p) if p.packet_type == packet_type => Some((*ms, p.clone())),
                _ => None,
            };
            self.log.iter().filter_map(pick).collect()
        }

        fn events(&self, lane: bool) -> Vec<InputEvent> {
            let mut events = Vec::new();
            for (_, out) in &self.log {
                match out {
                    // Each once: it also carries earlier ones.
                    Out::Lane(LaneBody::Events { events: some, .. }) if lane => {
                        let had = events.last().map_or(0, |e: &InputEvent| e.seq);
                        events.extend(some.iter().filter(|e| e.seq > had));
                    }
                    Out::Tls(p) if !lane && p.packet_type == packet::TYPE_KVM_EVENTS => {
                        let list = p.body["events"].as_array().expect("events");
                        events.extend(list.iter().map(|e| parse_json_event(e).expect("event")));
                    }
                    _ => {}
                }
            }
            events
        }

        /// The packets of events on the lane: when, and which numbers.
        fn lane_events(&self) -> Vec<(u64, Vec<u32>)> {
            let pick = |(ms, out): &(u64, Out)| match out {
                Out::Lane(LaneBody::Events { route, events }) => {
                    assert_eq!(*route, self.drive.route);
                    Some((*ms, events.iter().map(|e| e.seq).collect()))
                }
                _ => None,
            };
            self.log.iter().filter_map(pick).collect()
        }

        fn wheel(&mut self) {
            let (axis, v120) = (ScrollAxis::Vertical, -120);
            let out = self
                .drive
                .scroll(EventKind::Scroll { axis, v120 }, self.now);
            self.note(out);
        }

        fn home(&self) -> Option<(u64, &'static str)> {
            self.log.iter().find_map(|(ms, out)| match out {
                Out::Home(why) => Some((*ms, *why)),
                _ => None,
            })
        }
    }

    // inputlane.js sendMove(), MOVE_GAP_MS; movebench.js "a burst of moves is paced".
    #[test]
    fn moves_are_running_totals_at_most_every_2_ms() {
        let mut r = Rig::driving();
        for _ in 0..3 {
            r.motion(5.0, 1.0);
        }
        assert_eq!(r.lane_moves(), [(0, 1, 5.0, 0)], "the first at once");
        r.until(2);
        assert_eq!(r.lane_moves()[1..], [(2, 2, 15.0, 0)], "the rest as one");
        r.until(7);
        r.motion(1.0, 0.0);
        assert_eq!(r.lane_moves()[2..], [(7, 3, 16.0, 0)], "at once again");
    }

    // inputlane.js TAIL_MS and RESEND_FOR_MS.
    #[test]
    fn the_last_move_is_sent_again() {
        let mut r = Rig::driving();
        r.motion(5.0, 0.0);
        r.until(3600);
        let mut times = vec![0, 8, 24];
        times.extend((1..12).map(|n| n * 250));
        let expected: Vec<_> = times.into_iter().map(|ms| (ms, 1, 5.0, 0)).collect();
        assert_eq!(r.lane_moves(), expected);
    }

    #[test]
    fn the_last_events_are_sent_again_with_those_before() {
        let mut r = Rig::driving();
        r.drive.route = 2;
        r.key(A, true);
        r.until(10);
        r.key(A, false);
        r.until(3600);
        let both = || vec![1, 2];
        let expected = [
            (0, vec![1]),
            (8, vec![1]),
            (10, both()),
            (18, both()),
            (34, both()),
        ];
        assert_eq!(r.lane_events(), expected, "and then nothing more");
        assert_eq!(r.tls(packet::TYPE_KVM_EVENTS).len(), 2, "each once");
        r.click(true);
        let last = r.lane_events().pop();
        assert_eq!(last, Some((3600, vec![1, 2, 3])), "TLS may still wait");
    }

    /// Else a click that was lost holds the pointer there until TLS brings it.
    #[test]
    fn a_mouse_that_moves_does_not_put_the_events_off() {
        let mut r = Rig::driving();
        r.click(true);
        for ms in 1..60 {
            r.until(ms);
            r.motion(1.0, 0.0);
        }
        let times: Vec<_> = r.lane_events().iter().map(|e| e.0).collect();
        assert_eq!(times, [0, 8, 24]);
        assert!(r.lane_moves().len() > 25);
    }

    #[test]
    fn many_events_need_no_more_packets_and_none_waits_for_ever() {
        let mut r = Rig::driving();
        for ms in 0..20 {
            r.until(ms * 2);
            r.wheel();
        }
        r.until(1000);
        let packets = r.lane_events();
        let times: Vec<_> = packets.iter().map(|p| p.0).collect();
        let expected: Vec<_> = (0..20).map(|n| n * 2).chain([46, 62]).collect();
        assert_eq!(
            times, expected,
            "two more after the last one, not after each"
        );
        for seq in 1..=20 {
            let times = packets.iter().filter(|p| p.1.contains(&seq)).count();
            assert!((3..=10).contains(&times), "{seq}: {times}");
        }

        assert_eq!(packets[19].1.len(), MAX_EVENTS_PER_PACKET);

        // The lane alone brings them all, each once and in order.
        r.log.retain(|(_, out)| matches!(out, Out::Lane(_)));
        for lose in [2, 3] {
            assert_eq!(story(&r.log, lose).0.len(), 20, "1 in {lose} lost");
        }
    }

    #[test]
    fn a_held_key_costs_no_more_packets() {
        let mut r = Rig::driving();
        r.key(A, true);
        r.until(550);
        // Its own times go on while the key repeats.
        r.click(true);
        r.until(600);
        let times: Vec<_> = r.lane_events().iter().map(|e| e.0).collect();
        assert_eq!(times, [0, 8, 24, 500, 533, 550, 558, 566, 574, 599]);
    }

    #[test]
    fn copies_that_come_late_press_nothing() {
        let mut r = Rig::driving();
        r.key(A, true);
        r.click(true);
        r.until(30);
        r.key(A, false);
        r.click(false);
        r.until(100);
        let mut receiver = Receiver::new();
        receiver.on_enter(1, Edge::Left, 0.5, Instant::now());
        let packets = || {
            r.log.iter().filter_map(|(_, out)| match out {
                Out::Lane(LaneBody::Events { events, .. }) => Some(events),
                _ => None,
            })
        };
        let ops: Vec<_> = packets()
            .flat_map(|events| receiver.on_events(1, events, Via::Lane))
            .collect();
        assert_eq!(ops.len(), 4, "each once: {ops:?}");
        for route in [1, 2] {
            // Still there, gone, and there again with another route.
            for events in packets() {
                assert_eq!(receiver.on_events(1, events, Via::Lane), []);
            }
            receiver.on_leave(route);
            for events in packets() {
                assert_eq!(receiver.on_events(1, events, Via::Lane), []);
            }
            receiver.on_enter(route + 1, Edge::Left, 0.5, Instant::now());
        }
        assert!(!receiver.has_pressed());
    }

    #[test]
    fn a_step_that_is_no_number_goes_nowhere() {
        let mut r = Rig::driving();
        let axis = ScrollAxis::Vertical;
        for value in [f64::NAN, f64::INFINITY] {
            let out = r
                .drive
                .scroll(EventKind::ScrollSmooth { axis, value }, r.now);
            assert_eq!(out, [], "it would keep the next eight off the lane");
        }
    }

    // inputlane.js LaneDrive.event().
    #[test]
    fn events_are_numbered_fenced_and_sent_on_both_paths() {
        let mut r = Rig::driving();
        r.motion(5.0, 0.0);
        r.motion(2.0, 1.0);
        r.click(true);
        r.click(false);
        let scroll = EventKind::Scroll {
            axis: ScrollAxis::Vertical,
            v120: -120,
        };
        let out = r.drive.scroll(scroll, r.now);
        r.note(out);
        let events = r.events(true);
        assert_eq!(events, r.events(false), "the same on TLS");
        let numbers: Vec<_> = events.iter().map(|e| (e.seq, e.fence_move)).collect();
        assert_eq!(numbers, [(1, 2), (2, 2), (3, 2)]);
        assert_eq!((events[0].fence_dx, events[0].fence_dy), (7.0, 1.0));
        assert_eq!(events[2].kind, scroll);
        assert_eq!(
            r.lane_moves(),
            [(0, 1, 5.0, 0), (0, 2, 7.0, 0)],
            "the motion before a click goes first, and does not wait"
        );
        r.until(2);
        r.motion(1.0, 0.0);
        assert_eq!(r.lane_moves()[2..], [(2, 3, 8.0, 3)], "after event 3");
    }

    // capture.c repeat_tick(), is_modifier().
    #[test]
    fn a_held_key_repeats_but_a_modifier_does_not() {
        let mut r = Rig::driving();
        r.key(A, true);
        r.until(566);
        let expected = |pressed| EventKind::Key { code: A, pressed };
        let kinds: Vec<_> = r.events(false).iter().map(|e| e.kind).collect();
        assert_eq!(kinds, [expected(true); 4], "at 0, 500, 533 and 566 ms");
        r.key(A, false);
        r.until(1500);
        assert_eq!(r.events(false).len(), 5, "nothing after the release");

        r.log.clear();
        r.key(A, true);
        r.key(SHIFT, true);
        r.until(3000);
        assert_eq!(
            r.events(false).len(),
            2,
            "Shift ends it: only the last key repeats"
        );
        r.key(97, false);
        assert_eq!(r.events(false).len(), 2, "a key from before the crossing");
    }

    // inputlane.js: the lane-down rule; inputlane-kvm.js "lane down (the other side went quiet)".
    #[test]
    fn a_lane_without_answers_is_given_up_for_tls() {
        let mut r = Rig::driving();
        r.until(100);
        r.motion(5.0, 0.0);
        r.answers = false;
        r.until(999);
        assert!(r.drive.lane_up(), "3 PINGs since the last answer");
        assert_eq!(r.tls(packet::TYPE_KVM_MOVE), []);
        r.until(1000);
        assert!(!r.drive.lane_up());
        let lost = r.tls(packet::TYPE_KVM_MOVE);
        assert_eq!(lost.len(), 1, "the last move, once more");
        assert_eq!(lost[0].1.body["dx"], 5.0);
        assert_eq!(r.tls(packet::TYPE_KVM_PING).len(), 1, "at once");

        r.log.clear();
        r.motion(1.0, 0.0);
        r.click(true);
        assert_eq!(r.lane_moves(), []);
        assert_eq!(r.lane_events(), []);
        assert_eq!(r.events(false).len(), 1);
        let moved = &r.tls(packet::TYPE_KVM_MOVE)[0].1;
        assert_eq!(
            (
                &moved.body["moveSeq"],
                &moved.body["dx"],
                &moved.body["route"]
            ),
            (&json!(2), &json!(6.0), &json!(1))
        );
        r.drive.heard(r.now);
        r.until(1500);
        let pings: Vec<u64> = r.tls(packet::TYPE_KVM_PING).iter().map(|p| p.0).collect();
        assert_eq!(pings, [1500], "every 500 ms");

        // It still sends PINGs there, and comes back with the first answer.
        r.answers = true;
        r.until(1750);
        assert!(r.drive.lane_up());
        let late = r.lane_events();
        assert!(late.iter().all(|e| *e == (1750, vec![1])), "{late:?}");
        assert_eq!(late.len(), 2, "TLS may still wait with it");
        r.log.clear();
        r.motion(1.0, 0.0);
        assert_eq!(r.lane_moves(), [(1750, 3, 7.0, 1)]);
        r.until(2400);
        assert_eq!(r.tls(packet::TYPE_KVM_PING), []);
    }

    #[test]
    fn without_a_lane_everything_goes_over_tls() {
        let mut r = Rig::new();
        r.drive.accepted(false, r.start);
        r.motion(3.0, 0.0);
        r.until(400);
        assert!(!r.log.iter().any(|(_, out)| matches!(out, Out::Lane(_))));
        assert_eq!(r.tls(packet::TYPE_KVM_MOVE).len(), 1, "TLS loses nothing");
    }

    // kvm.js KVM_SILENCE_MS; kvm-silence-home.js.
    #[test]
    fn silence_for_2_s_goes_home() {
        let mut r = Rig::driving();
        r.until(100);
        r.answers = false;
        r.until(5000);
        assert_eq!(
            r.home(),
            Some((2000, "the other computer stopped answering")),
            "counted from the last answer, at 0 ms"
        );

        // The lane is blocked, but TLS works: no reason to go.
        let mut r = Rig::driving();
        r.answers = false;
        for ms in (0..5000).step_by(500) {
            r.until(ms);
            r.drive.heard(r.now);
        }
        assert_eq!(r.home(), None);
    }

    // kvm.js KVM_TAKE_TIMEOUT_MS.
    #[test]
    fn no_answer_to_enter_within_1_s_goes_home() {
        let mut r = Rig::new();
        r.drive.heard(r.start + Duration::from_millis(900));
        r.until(5000);
        let why = "the other computer does not take the input";
        assert_eq!(r.home(), Some((1000, why)));
        assert_eq!(r.tls(packet::TYPE_KVM_PING).len(), 1);
    }

    // Right Alt, the chord and Scroll Lock (keys.rs) through the whole way.
    #[test]
    fn hotkeys_are_never_sent() {
        let mut r = Rig::driving();
        for _ in 0..2 {
            assert_eq!(r.key(100, true), None);
            r.until(r.now.duration_since(r.start).as_millis() as u64 + 50);
            if r.key(100, false) == Some(Hotkey::Home) {
                break;
            }
        }
        assert_eq!(r.key(70, true), Some(Hotkey::Lock));
        assert_eq!(r.events(false), []);

        r.key(70, false);
        r.key(100, true);
        r.click(true);
        let kinds: Vec<_> = r.events(false).iter().map(|e| e.kind).collect();
        let right_alt = EventKind::Key {
            code: 100,
            pressed: true,
        };
        assert_eq!(kinds[0], right_alt, "held for a click: sent first");
        assert_eq!(kinds.len(), 2);

        for code in [29, 56, 125] {
            r.key(code, true);
        }
        r.log.clear();
        assert_eq!(r.key(1, true), Some(Hotkey::Emergency));
        assert_eq!(r.log, []);
    }

    /// Compose, another layout: nothing else has to happen for it.
    #[test]
    fn right_alt_alone_arrives_by_itself() {
        let mut r = Rig::driving();
        r.key(100, true);
        r.key(100, false);
        r.until(400);
        assert_eq!(r.events(false), []);
        r.until(402);
        let kinds: Vec<_> = r.events(false).iter().map(|e| e.kind).collect();
        let key = |pressed| EventKind::Key { code: 100, pressed };
        assert_eq!(kinds, [key(true), key(false)]);
        r.until(2000);
        assert_eq!(r.events(false).len(), 2);
    }

    /// Feeds what was sent to a [`Receiver`], losing every `lose`-th pair of datagrams (a move and events that go again
    /// take turns: every second one would always be the move), and tells where the
    /// pointer was at each event, and at the end.
    fn story(log: &[(u64, Out)], lose: usize) -> (Vec<(f64, f64)>, (f64, f64)) {
        let mut receiver = Receiver::new();
        receiver.on_enter(1, Edge::Left, 0.5, Instant::now());
        let (mut at, mut events, mut datagrams) = ((0.0, 0.0), Vec::new(), 0);
        for (_, out) in log {
            let ops = match out {
                Out::Lane(body) => {
                    datagrams += 1;
                    if datagrams / 2 % lose == lose - 1 {
                        continue;
                    }
                    match body {
                        LaneBody::Move {
                            move_seq,
                            event_seq,
                            dx,
                            dy,
                            ..
                        } => {
                            let (move_seq, dx, dy) = (*move_seq, *dx, *dy);
                            let totals = MoveTotals { move_seq, dx, dy };
                            receiver.on_move(1, Some(*event_seq), totals)
                        }
                        LaneBody::Events { events, .. } => receiver.on_events(1, events, Via::Lane),
                        _ => continue,
                    }
                }
                Out::Tls(p) if p.packet_type == packet::TYPE_KVM_EVENTS => {
                    let list = p.body["events"].as_array().expect("events");
                    let events: Vec<_> = list.iter().filter_map(parse_json_event).collect();
                    receiver.on_events(1, &events, Via::Tls)
                }
                _ => continue,
            };
            for op in ops {
                match op {
                    InjectOp::Move { dx, dy } => at = (at.0 + dx, at.1 + dy),
                    _ => events.push(at),
                }
            }
        }
        (events, at)
    }

    // inputlane-kvm.js: `play()` and EXPECTED, with 1 in 3 datagrams lost.
    #[test]
    fn every_event_lands_where_the_pointer_was() {
        let mut r = Rig::driving();
        let mut ms = 0;
        let mut moves = |r: &mut Rig, n: u32, dx: f64, dy: f64| {
            for _ in 0..n {
                r.motion(dx, dy);
                ms += 1;
                r.until(ms);
            }
        };
        moves(&mut r, 20, 1.0, 0.0);
        r.click(true);
        moves(&mut r, 10, 2.0, 1.0);
        r.click(false);
        moves(&mut r, 5, -1.0, 0.0);
        r.key(A, true);
        r.key(A, false);
        moves(&mut r, 3, 0.0, 2.0);
        r.until(1000);
        let expected = [(20.0, 0.0), (40.0, 10.0), (35.0, 10.0), (35.0, 10.0)];
        for lose in [2, 3, 1000] {
            let (events, end) = story(&r.log, lose);
            assert_eq!(events, expected, "1 in {lose} lost");
            assert_eq!(end, (35.0, 16.0), "1 in {lose} lost");
        }
        // Nor may a copy on the lane tell a newer place.
        r.log.retain(|(_, out)| matches!(out, Out::Lane(_)));
        for lose in [2, 3] {
            assert_eq!(story(&r.log, lose).0, expected, "1 in {lose} lost");
        }
    }

    #[test]
    fn events_survive_the_json_form() {
        for kind in [
            EventKind::Button {
                code: 272,
                pressed: true,
            },
            EventKind::Key {
                code: A,
                pressed: false,
            },
            EventKind::Scroll {
                axis: ScrollAxis::Horizontal,
                v120: -240,
            },
            EventKind::ScrollSmooth {
                axis: ScrollAxis::Vertical,
                value: 12.5,
            },
        ] {
            let event = InputEvent {
                seq: 7,
                fence_move: 3,
                fence_dx: -1.5,
                fence_dy: 2.0,
                kind,
            };
            assert_eq!(parse_json_event(&event_json(&event)), Some(event));
        }
    }
}
