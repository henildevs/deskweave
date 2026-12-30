// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: native/tdfast/src/lane.rs, linux-helper/src/inject.c

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::drive::SILENCE;
use super::lane::{EventKind, InputEvent, ScrollAxis};
use crate::few::FewMap;

pub const SILENCE_RELEASE_TIMEOUT: Duration = Duration::from_secs(3);
pub const MAX_HELD_EVENTS: u32 = 256;
/// Most one scroll event may ask for: 100 wheel clicks. A hostile value would otherwise turn into
/// billions of injected clicks.
const MAX_SCROLL_V120: i32 = 100 * 120;
const MAX_SCROLL_SMOOTH: f64 = 100.0 * 40.0;
/// `KEY_MAX` of evdev. No keyboard sends more, and each key that is held takes room and time.
const KEY_MAX: u16 = 0x2ff;
/// Largest believable running motion total, in pixels.
const MAX_MOTION_TOTAL: f64 = 1e9;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

pub const EDGES: [Edge; 4] = [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom];

impl Edge {
    pub fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Top => "top",
            Self::Bottom => "bottom",
        }
    }

    pub fn opposite(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
            Self::Top => Self::Bottom,
            Self::Bottom => Self::Top,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Operations emitted by [`Receiver`] for a platform input backend to execute.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InjectOp {
    Warp {
        edge: Edge,
        position: f64,
    },
    Move {
        dx: f64,
        dy: f64,
    },
    Button {
        code: u16,
        pressed: bool,
    },
    Key {
        code: u16,
        pressed: bool,
    },
    /// The key is still held. Only for a system that does not repeat it itself.
    KeyRepeat {
        code: u16,
    },
    Scroll {
        axis: ScrollAxis,
        v120: i32,
    },
    ScrollSmooth {
        axis: ScrollAxis,
        value: f64,
    },
    /// So it is at the computer with the keyboard. Capitals shall come out as there.
    CapsLock {
        on: bool,
    },
}

impl InjectOp {
    pub fn lets_go(self) -> bool {
        matches!(
            self,
            Self::Key { pressed: false, .. } | Self::Button { pressed: false, .. }
        )
    }
}

/// Control and Command (Super) change places, left and right each.
fn swapped(code: u16) -> u16 {
    match code {
        29 => 125,
        125 => 29,
        97 => 126,
        126 => 97,
        other => other,
    }
}

/// Maps a Linux evdev button code (272..=276) to its X11 button number (1, 3, 2, 8, 9).
pub fn evdev_button_to_x11(code: u16) -> Option<u8> {
    match code {
        272 => Some(1), // BTN_LEFT
        273 => Some(3), // BTN_RIGHT
        274 => Some(2), // BTN_MIDDLE
        275 => Some(8), // BTN_SIDE / BTN_BACK
        276 => Some(9), // BTN_EXTRA / BTN_FORWARD
        _ => None,
    }
}

/// Maps a Linux evdev keycode to an X11 keycode (`evdev + 8`).
pub fn evdev_key_to_x11(code: u16) -> Option<u8> {
    let xk = u32::from(code).checked_add(8)?;
    u8::try_from(xk).ok()
}

/// Accumulates scroll deltas into discrete X11 wheel button clicks (4/5/6/7).
///
/// One click per 120 units (or per 40.0 pixels for smooth scroll, matching TwinDesk `inject.c`).
#[derive(Debug, Default, Clone)]
pub struct ScrollAccum {
    v_rem: i64,
    h_rem: i64,
    v_smooth_rem: f64,
    h_smooth_rem: f64,
}

impl ScrollAccum {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.v_rem = 0;
        self.h_rem = 0;
        self.v_smooth_rem = 0.0;
        self.h_smooth_rem = 0.0;
    }

    /// Adds discrete `v120` units and returns the X11 wheel button numbers to click (4/5/6/7).
    pub fn add_v120(&mut self, axis: ScrollAxis, v120: i32) -> Vec<u8> {
        let mut clicks = Vec::new();
        let (rem, pos_btn, neg_btn) = match axis {
            ScrollAxis::Vertical => (&mut self.v_rem, 5u8, 4u8),
            ScrollAxis::Horizontal => (&mut self.h_rem, 7u8, 6u8),
        };
        *rem = rem.saturating_add(i64::from(v120));
        while *rem >= 120 {
            clicks.push(pos_btn);
            *rem -= 120;
        }
        while *rem <= -120 {
            clicks.push(neg_btn);
            *rem += 120;
        }
        clicks
    }

    /// Adds smooth scroll units (40.0 per click) and returns the X11 wheel button numbers to click.
    pub fn add_smooth(&mut self, axis: ScrollAxis, value: f64) -> Vec<u8> {
        if !value.is_finite() {
            return Vec::new();
        }
        let mut clicks = Vec::new();
        let (rem, pos_btn, neg_btn) = match axis {
            ScrollAxis::Vertical => (&mut self.v_smooth_rem, 5u8, 4u8),
            ScrollAxis::Horizontal => (&mut self.h_smooth_rem, 7u8, 6u8),
        };
        *rem += value / 40.0;
        while *rem >= 1.0 {
            clicks.push(pos_btn);
            *rem -= 1.0;
        }
        while *rem <= -1.0 {
            clicks.push(neg_btn);
            *rem += 1.0;
        }
        clicks
    }
}

/// How a packet reached us. TLS delivers in order and carries every event, so an event arriving
/// there proves that nothing numbered before it is still on its way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    Lane,
    Tls,
}

/// Running motion totals, numbered from 1 within a route.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MoveTotals {
    pub move_seq: u32,
    pub dx: f64,
    pub dy: f64,
}

/// Per-sender receiving state machine (pure, no display or I/O).
#[derive(Debug)]
pub struct Receiver {
    route: Option<u32>,
    /// Highest route entered on this link. Routes only go up, so a late datagram from an earlier
    /// session can never match the current one.
    last_route: u32,
    applied: MoveTotals,
    /// The newest move that has to wait for an event sent before it: `(event_seq, totals)`.
    waiting_move: Option<(u32, MoveTotals)>,
    next_event_seq: u32,
    held_events: FewMap<u32, InputEvent>,
    pressed_buttons: FewMap<u16, ()>,
    pressed_keys: FewMap<u16, ()>,
    last_heard: Option<Instant>,
    /// How long this computer had slept in all by then.
    slept: Duration,
    /// Control and Command change places in what this computer types here. What is held was pressed as another key, so
    /// all is let go before this changes.
    pub swaps: bool,
}

const NO_MOTION: MoveTotals = MoveTotals {
    move_seq: 0,
    dx: 0.0,
    dy: 0.0,
};

impl Default for Receiver {
    fn default() -> Self {
        Self::new()
    }
}

impl Receiver {
    pub fn new() -> Self {
        Self {
            route: None,
            last_route: 0,
            applied: NO_MOTION,
            waiting_move: None,
            next_event_seq: 1,
            held_events: FewMap::default(),
            pressed_buttons: FewMap::default(),
            pressed_keys: FewMap::default(),
            last_heard: None,
            slept: Duration::ZERO,
            swaps: false,
        }
    }

    pub fn active_route(&self) -> Option<u32> {
        self.route
    }

    pub fn pressed_count(&self) -> usize {
        self.pressed_buttons.len() + self.pressed_keys.len()
    }

    pub fn has_pressed(&self) -> bool {
        self.pressed_count() > 0
    }

    pub fn holds(&self, op: InjectOp) -> bool {
        match op {
            InjectOp::Key { code, .. } => self.pressed_keys.has(&code),
            InjectOp::Button { code, .. } => self.pressed_buttons.has(&code),
            _ => false,
        }
    }

    pub fn holds_button(&self) -> bool {
        !self.pressed_buttons.is_empty()
    }

    /// Deadline for the 3 s silence release, if any keys or buttons are held.
    pub fn next_silence_deadline(&self) -> Option<Instant> {
        if !self.has_pressed() {
            return None;
        }
        self.last_heard.map(|at| at + SILENCE_RELEASE_TIMEOUT)
    }

    /// Records that the sender is alive. Any authenticated packet counts, PING included: a key
    /// held down, or a drag held still, sends nothing else.
    /// Returns whether it came too late for this session: the sender got no answer for so long that it has gone home.
    #[must_use]
    pub fn heard(&mut self, now: Instant, slept: Duration) -> bool {
        let slept_since = slept.saturating_sub(std::mem::replace(&mut self.slept, slept));
        if self.route.is_none() {
            return false;
        }
        let last = self.last_heard.replace(now);
        last.is_some_and(|at| now.saturating_duration_since(at) + slept_since >= SILENCE)
    }

    #[cfg(test)]
    pub fn was_heard_earlier(&mut self, by: Duration) {
        self.last_heard = self.last_heard.map(|at| at - by);
    }

    /// Starts a new route for this sender, releasing any previously pressed keys and buttons first.
    /// `None` if `route` is not newer than every earlier one on this link.
    pub fn on_enter(
        &mut self,
        route: u32,
        edge: Edge,
        position: f64,
        now: Instant,
    ) -> Option<Vec<InjectOp>> {
        if route <= self.last_route {
            return None;
        }
        let mut ops = self.end_session();
        self.route = Some(route);
        self.last_route = route;
        self.last_heard = Some(now);
        ops.push(InjectOp::Warp { edge, position });
        Some(ops)
    }

    /// On this link it has controlled this computer, now or before.
    pub fn has_come_in(&self) -> bool {
        self.last_route > 0
    }

    /// Ends the session for `route` (if it matches the active route) and releases everything.
    pub fn on_leave(&mut self, route: u32) -> Vec<InjectOp> {
        if self.route != Some(route) {
            return Vec::new();
        }
        self.end_session()
    }

    /// Ends the session, whatever its route, and releases every pressed key and button.
    pub fn end_session(&mut self) -> Vec<InjectOp> {
        self.route = None;
        self.applied = NO_MOTION;
        self.waiting_move = None;
        self.next_event_seq = 1;
        self.held_events.clear();
        self.last_heard = None;
        self.release_all()
    }

    /// Releases every pressed key and button, exactly once each.
    pub fn release_all(&mut self) -> Vec<InjectOp> {
        let keys = std::mem::take(&mut self.pressed_keys);
        let buttons = std::mem::take(&mut self.pressed_buttons);
        let release_key = |code| InjectOp::Key {
            code,
            pressed: false,
        };
        let release_button = |code| InjectOp::Button {
            code,
            pressed: false,
        };
        let buttons = buttons.keys().copied().map(release_button);
        keys.keys()
            .copied()
            .map(release_key)
            .chain(buttons)
            .collect()
    }

    /// Applies running motion totals for `route`. A move never overtakes a click: one sent after
    /// event number `after_event` waits until that event has been applied. TLS keeps the order by
    /// itself and passes `None`.
    pub fn on_move(
        &mut self,
        route: u32,
        after_event: Option<u32>,
        totals: MoveTotals,
    ) -> Vec<InjectOp> {
        let mut ops = Vec::new();
        if self.route != Some(route) {
            return ops;
        }
        if let Some(event_seq) = after_event
            && event_seq >= self.next_event_seq
        {
            if self
                .waiting_move
                .is_none_or(|(_, w)| totals.move_seq > w.move_seq)
            {
                self.waiting_move = Some((event_seq, totals));
            }
            return ops;
        }
        self.apply_totals(totals, &mut ops);
        ops
    }

    /// Applies a batch of numbered, fenced events for `route`: each once, in order.
    pub fn on_events(&mut self, route: u32, events: &[InputEvent], via: Via) -> Vec<InjectOp> {
        let mut ops = Vec::new();
        if self.route != Some(route) {
            return ops;
        }
        for &ev in events {
            if ev.seq < self.next_event_seq {
                continue;
            }
            match via {
                // Too far ahead to hold: its TLS copy still comes.
                Via::Lane if ev.seq - self.next_event_seq >= MAX_HELD_EVENTS => continue,
                Via::Lane => {}
                // Whatever is missing before it was never sent: go on without it.
                Via::Tls => {
                    while let Some(&(seq, held)) = self.held_events.first()
                        && seq < ev.seq
                    {
                        self.held_events.remove(&seq);
                        self.apply_event(held, &mut ops);
                    }
                    self.next_event_seq = ev.seq;
                }
            }
            self.held_events.get_or_insert_with(ev.seq, || ev);
            while let Some(next) = self.held_events.remove(&self.next_event_seq) {
                self.next_event_seq = self.next_event_seq.saturating_add(1);
                self.apply_event(next, &mut ops);
            }
        }
        if let Some((event_seq, totals)) = self.waiting_move
            && event_seq < self.next_event_seq
        {
            self.waiting_move = None;
            self.apply_totals(totals, &mut ops);
        }
        ops
    }

    /// Releases all pressed keys and buttons after 3 s without a word from the sender.
    pub fn on_tick(&mut self, now: Instant) -> Vec<InjectOp> {
        if self.next_silence_deadline().is_some_and(|at| now >= at) {
            self.held_events.clear();
            return self.release_all();
        }
        Vec::new()
    }

    /// Moves the pointer to `totals`, unless a newer move has already been applied.
    fn apply_totals(&mut self, totals: MoveTotals, ops: &mut Vec<InjectOp>) {
        let believable = |v: f64| v.is_finite() && v.abs() <= MAX_MOTION_TOTAL;
        if totals.move_seq <= self.applied.move_seq
            || !believable(totals.dx)
            || !believable(totals.dy)
        {
            return;
        }
        let dx = totals.dx - self.applied.dx;
        let dy = totals.dy - self.applied.dy;
        self.applied = totals;
        if dx != 0.0 || dy != 0.0 {
            ops.push(InjectOp::Move { dx, dy });
        }
    }

    fn apply_event(&mut self, ev: InputEvent, ops: &mut Vec<InjectOp>) {
        // Its fence first, so that a click lands where the pointer was when it was made.
        self.apply_totals(
            MoveTotals {
                move_seq: ev.fence_move,
                dx: ev.fence_dx,
                dy: ev.fence_dy,
            },
            ops,
        );

        match ev.kind {
            EventKind::Button { code, .. } | EventKind::Key { code, .. } if code > KEY_MAX => {}
            EventKind::Button { code, pressed } => {
                if self.pressed_buttons.set(code, pressed) {
                    ops.push(InjectOp::Button { code, pressed });
                }
            }
            EventKind::Key { code, pressed } => {
                let code = if self.swaps { swapped(code) } else { code };
                if self.pressed_keys.set(code, pressed) {
                    ops.push(InjectOp::Key { code, pressed });
                } else if pressed {
                    ops.push(InjectOp::KeyRepeat { code });
                }
            }
            EventKind::Scroll { axis, v120 } => {
                let v120 = v120.clamp(-MAX_SCROLL_V120, MAX_SCROLL_V120);
                if v120 != 0 {
                    ops.push(InjectOp::Scroll { axis, v120 });
                }
            }
            EventKind::ScrollSmooth { axis, value } => {
                if value.is_finite() && value != 0.0 {
                    let value = value.clamp(-MAX_SCROLL_SMOOTH, MAX_SCROLL_SMOOTH);
                    ops.push(InjectOp::ScrollSmooth { axis, value });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(move_seq: u32, dx: f64, dy: f64) -> MoveTotals {
        MoveTotals { move_seq, dx, dy }
    }

    fn mv(dx: f64, dy: f64) -> InjectOp {
        InjectOp::Move { dx, dy }
    }

    fn key(code: u16, pressed: bool) -> InjectOp {
        InjectOp::Key { code, pressed }
    }

    fn button(code: u16, pressed: bool) -> InjectOp {
        InjectOp::Button { code, pressed }
    }

    fn enter(r: &mut Receiver, route: u32, now: Instant) -> Vec<InjectOp> {
        r.on_enter(route, Edge::Left, 0.5, now).expect("new route")
    }

    fn key_ev(seq: u32, fence: MoveTotals, code: u16, pressed: bool) -> InputEvent {
        InputEvent {
            seq,
            fence_move: fence.move_seq,
            fence_dx: fence.dx,
            fence_dy: fence.dy,
            kind: EventKind::Key { code, pressed },
        }
    }

    fn btn_ev(seq: u32, fence: MoveTotals, code: u16, pressed: bool) -> InputEvent {
        InputEvent {
            kind: EventKind::Button { code, pressed },
            ..key_ev(seq, fence, code, pressed)
        }
    }

    #[test]
    fn a_held_key_is_pressed_once_and_then_repeats() {
        let now = Instant::now();
        let mut r = Receiver::new();
        enter(&mut r, 1, now);
        let events: Vec<_> = (1..)
            .zip([true, true, true, false, false])
            .map(|(seq, pressed)| key_ev(seq, at(0, 0.0, 0.0), 14, pressed))
            .collect();
        let again = InjectOp::KeyRepeat { code: 14 };
        assert_eq!(
            r.on_events(1, &events, Via::Lane),
            [key(14, true), again, again, key(14, false)]
        );
    }

    #[test]
    fn motion_totals_handle_loss_duplicates_and_new_route() {
        let now = Instant::now();
        let mut r = Receiver::new();
        assert_eq!(
            enter(&mut r, 1, now),
            vec![InjectOp::Warp {
                edge: Edge::Left,
                position: 0.5
            }]
        );

        // Move 1 is lost; move 2 brings the pointer to the right place on its own.
        let second = at(2, 10.0, -4.0);
        assert_eq!(r.on_move(1, Some(0), second), vec![mv(10.0, -4.0)]);
        // A duplicate and a late older move do nothing.
        assert!(r.on_move(1, Some(0), second).is_empty());
        assert!(
            r.on_move(1, Some(0), at(1, 4.0, -2.0)).is_empty(),
            "late move"
        );
        assert_eq!(r.on_move(1, Some(0), at(3, 15.5, -1.5)), vec![mv(5.5, 2.5)]);
        // Another route is ignored.
        assert!(r.on_move(2, Some(0), at(4, 100.0, 100.0)).is_empty());

        // The TLS fallback continues the same numbers; an older TLS copy never rewinds.
        assert_eq!(r.on_move(1, None, at(4, 16.5, -1.5)), vec![mv(1.0, 0.0)]);
        assert!(r.on_move(1, None, at(3, 15.5, -1.5)).is_empty());

        // A new route starts again from zero.
        enter(&mut r, 2, now);
        assert_eq!(r.on_move(2, Some(0), at(1, 3.0, 7.0)), vec![mv(3.0, 7.0)]);
    }

    #[test]
    fn events_run_once_in_order_after_their_fence() {
        let now = Instant::now();
        let mut r = Receiver::new();
        enter(&mut r, 7, now);
        let press_key = key_ev(1, at(1, 12.5, -3.25), 30, true);
        let press_button = btn_ev(2, at(2, 20.0, 0.0), 272, true);

        // Event 2 arrives first: held back until event 1 is there.
        assert!(r.on_events(7, &[press_button], Via::Lane).is_empty());
        assert_eq!(
            r.on_events(7, &[press_key], Via::Lane),
            vec![
                mv(12.5, -3.25),
                key(30, true),
                mv(7.5, 3.25),
                button(272, true)
            ]
        );
        // The TLS copies change nothing.
        assert!(
            r.on_events(7, &[press_key, press_button], Via::Tls)
                .is_empty()
        );
    }

    // A lost lane datagram whose TLS copy is slow (a TCP resend takes 200 ms or more) must not cost
    // the event: skipping a key release would leave the key stuck.
    #[test]
    fn a_late_release_is_still_applied() {
        let t0 = Instant::now();
        let mut r = Receiver::new();
        enter(&mut r, 1, t0);
        let release = key_ev(2, NO_MOTION, 30, false);
        let next_press = key_ev(3, NO_MOTION, 31, true);
        r.on_events(1, &[key_ev(1, NO_MOTION, 30, true)], Via::Lane);
        assert!(r.on_events(1, &[next_press], Via::Lane).is_empty());
        assert!(r.on_tick(t0 + Duration::from_millis(900)).is_empty());
        assert_eq!(
            r.on_events(1, &[release], Via::Tls),
            vec![key(30, false), key(31, true)]
        );
    }

    #[test]
    fn a_gap_on_tls_is_skipped_at_once() {
        let mut r = Receiver::new();
        enter(&mut r, 1, Instant::now());
        // The lane brought event 3; TLS goes from nothing to event 5: 1, 2 and 4 never existed.
        assert!(
            r.on_events(1, &[key_ev(3, NO_MOTION, 30, true)], Via::Lane)
                .is_empty()
        );
        assert_eq!(
            r.on_events(1, &[key_ev(5, NO_MOTION, 31, true)], Via::Tls),
            vec![key(30, true), key(31, true)]
        );
    }

    #[test]
    fn far_ahead_lane_events_are_dropped_not_held() {
        let mut r = Receiver::new();
        enter(&mut r, 1, Instant::now());
        let far = key_ev(1 + MAX_HELD_EVENTS, NO_MOTION, 30, true);
        assert!(r.on_events(1, &[far], Via::Lane).is_empty());
        assert!(r.held_events.is_empty(), "not held");
        // The last one inside the bound is held.
        let near = key_ev(MAX_HELD_EVENTS, NO_MOTION, 30, true);
        r.on_events(1, &[near], Via::Lane);
        assert_eq!(r.held_events.len(), 1);
        // A dropped event is not lost: its TLS copy applies it.
        assert_eq!(
            r.on_events(
                1,
                &[key_ev(1 + MAX_HELD_EVENTS, NO_MOTION, 31, true)],
                Via::Tls
            ),
            vec![key(30, true), key(31, true)]
        );
    }

    #[test]
    fn held_events_come_in_the_order_they_were_sent() {
        let mut r = Receiver::new();
        enter(&mut r, 1, Instant::now());
        let late = [(5, false), (3, true)].map(|(seq, on)| key_ev(seq, NO_MOTION, 30, on));
        assert!(r.on_events(1, &late, Via::Lane).is_empty());
        assert_eq!(
            r.on_events(1, &[key_ev(7, NO_MOTION, 31, true)], Via::Tls),
            [key(30, true), key(30, false), key(31, true)]
        );
    }

    // TwinDesk inputlane.js: "a click never overtakes a move, and a move never overtakes a click".
    #[test]
    fn a_move_waits_for_the_click_before_it_and_never_rewinds() {
        let mut r = Receiver::new();
        enter(&mut r, 1, Instant::now());

        // Move 2 was sent after event 1, but arrives first: it waits, and the newest one wins.
        assert!(r.on_move(1, Some(1), at(2, 30.0, 0.0)).is_empty());
        assert!(r.on_move(1, Some(1), at(3, 40.0, 0.0)).is_empty());
        assert!(r.on_move(1, Some(1), at(2, 30.0, 0.0)).is_empty());
        assert_eq!(
            r.on_events(1, &[btn_ev(1, at(1, 10.0, 0.0), 272, true)], Via::Lane),
            vec![mv(10.0, 0.0), button(272, true), mv(30.0, 0.0)],
            "to the click, the click, then on"
        );

        // An older move after a newer fence does not pull the pointer back.
        assert_eq!(
            r.on_events(1, &[btn_ev(2, at(5, 60.0, 0.0), 272, false)], Via::Lane),
            vec![mv(20.0, 0.0), button(272, false)]
        );
        assert!(r.on_move(1, Some(1), at(4, 50.0, 0.0)).is_empty());

        // An event whose fence is older than the last move clicks without moving.
        r.on_move(1, Some(2), at(6, 90.0, 0.0));
        assert_eq!(
            r.on_events(1, &[btn_ev(3, at(5, 60.0, 0.0), 273, true)], Via::Tls),
            vec![button(273, true)]
        );
    }

    #[test]
    fn routes_only_go_up_so_old_sessions_stay_dead() {
        let now = Instant::now();
        let mut r = Receiver::new();
        enter(&mut r, 7, now);
        r.on_leave(7);
        assert!(r.on_enter(7, Edge::Left, 0.5, now).is_none(), "reused");
        assert!(r.on_enter(6, Edge::Left, 0.5, now).is_none(), "older");
        assert_eq!(r.active_route(), None);
        enter(&mut r, 8, now);
        // A late press from session 7 must not leave a key down in session 8.
        let stale = key_ev(1, NO_MOTION, 30, true);
        assert!(r.on_events(7, &[stale], Via::Lane).is_empty());
        // Refusing an enter leaves the running session alone.
        r.on_events(8, &[stale], Via::Lane);
        assert!(r.on_enter(8, Edge::Left, 0.5, now).is_none());
        assert_eq!((r.active_route(), r.pressed_count()), (Some(8), 1));
    }

    #[test]
    fn release_all_in_every_required_case() {
        let t0 = Instant::now();
        let mut r = Receiver::new();
        let press_pair = |r: &mut Receiver, route: u32| {
            enter(r, route, t0);
            let events = [
                key_ev(1, NO_MOTION, 30, true),
                btn_ev(2, NO_MOTION, 272, true),
            ];
            assert_eq!(r.on_events(route, &events, Via::Lane).len(), 2);
            assert_eq!(r.pressed_count(), 2);
        };
        let released = vec![key(30, false), button(272, false)];

        // 1. Leave; for another route it is ignored.
        press_pair(&mut r, 1);
        assert!(r.on_leave(99).is_empty());
        assert_eq!(r.pressed_count(), 2);
        assert_eq!(r.on_leave(1), released);
        assert!(r.on_leave(1).is_empty(), "once");

        // 2. A new enter releases before it moves the pointer.
        press_pair(&mut r, 2);
        let ops = enter(&mut r, 3, t0);
        assert_eq!(ops[..2], released[..]);
        assert_eq!(ops.len(), 3);

        // 3. The link is lost, the device is unpaired, or receiving is turned off.
        press_pair(&mut r, 4);
        assert_eq!(r.end_session(), released);
        assert!(r.end_session().is_empty(), "once");

        // 4. 3 s of silence.
        press_pair(&mut r, 5);
        assert!(r.on_tick(t0 + Duration::from_millis(2999)).is_empty());
        assert_eq!(r.on_tick(t0 + Duration::from_secs(3)), released);
        assert!(r.next_silence_deadline().is_none());
    }

    // Holding Shift, or a drag held still, sends nothing but PINGs.
    #[test]
    fn a_held_key_stays_down_while_the_sender_is_heard() {
        let t0 = Instant::now();
        let mut r = Receiver::new();
        enter(&mut r, 1, t0);
        r.on_events(1, &[key_ev(1, NO_MOTION, 42, true)], Via::Lane);
        for s in 1..=10 {
            let now = t0 + Duration::from_secs(s);
            assert!(!r.heard(now, Duration::ZERO));
            assert!(r.on_tick(now).is_empty(), "released after {s} s");
        }
        assert_eq!(
            r.on_tick(t0 + Duration::from_secs(13)),
            vec![key(42, false)]
        );
    }

    #[test]
    fn after_the_silence_of_the_sender_it_is_too_late() {
        let (t0, ms) = (Instant::now(), Duration::from_millis);
        let slept = ms(9_000_000);
        // How long nothing came, and how long of it the clock stood still because this computer slept.
        for (awake, asleep, is_late) in [
            (1999, 0, false),
            (2000, 0, true),
            (0, 1999, false),
            (0, 2000, true),
            (1000, 1000, true),
        ] {
            let mut r = Receiver::new();
            assert!(!r.heard(t0, slept), "nobody drives");
            enter(&mut r, 1, t0);
            let (now, slept) = (t0 + ms(awake), slept + ms(asleep));
            assert_eq!(r.heard(now, slept), is_late, "{awake} {asleep}");
            // Each one counts from the one before.
            assert!(!r.heard(now + ms(1999), slept));
        }
    }

    #[test]
    fn wrong_route_and_inactive_receiver_ignored() {
        let mut r = Receiver::new();
        let press = [key_ev(1, NO_MOTION, 30, true)];
        assert!(r.on_move(1, Some(0), at(1, 5.0, 5.0)).is_empty());
        assert!(r.on_events(1, &press, Via::Tls).is_empty());

        enter(&mut r, 1, Instant::now());
        assert!(r.on_events(2, &press, Via::Tls).is_empty());
        assert_eq!(r.pressed_count(), 0);
    }

    // One packet must never cost more than a moment, whatever a paired device puts in it.
    #[test]
    fn absurd_values_are_bounded() {
        let mut r = Receiver::new();
        enter(&mut r, 1, Instant::now());
        let mut acc = ScrollAccum::new();
        let kinds = [
            EventKind::ScrollSmooth {
                axis: ScrollAxis::Vertical,
                value: 1e300,
            },
            EventKind::ScrollSmooth {
                axis: ScrollAxis::Vertical,
                value: f64::MIN,
            },
            EventKind::Scroll {
                axis: ScrollAxis::Horizontal,
                v120: i32::MAX,
            },
            EventKind::Scroll {
                axis: ScrollAxis::Horizontal,
                v120: i32::MIN,
            },
        ];
        for (seq, kind) in (1..).zip(kinds) {
            let ev = InputEvent {
                kind,
                ..key_ev(seq, NO_MOTION, 0, false)
            };
            let clicks = match r.on_events(1, &[ev], Via::Lane)[..] {
                [InjectOp::Scroll { axis, v120 }] => acc.add_v120(axis, v120),
                [InjectOp::ScrollSmooth { axis, value }] => acc.add_smooth(axis, value),
                ref other => panic!("{other:?}"),
            };
            assert!((1..=101).contains(&clicks.len()), "{}", clicks.len());
        }

        // Codes that no keyboard has.
        for (seq, code) in (5..).zip([767, 768, u16::MAX]) {
            let events = [key_ev(seq, NO_MOTION, code, true)];
            let want: &[InjectOp] = if code == 767 { &[key(767, true)] } else { &[] };
            assert_eq!(r.on_events(1, &events, Via::Lane), want, "{code}");
        }

        // Totals no screen could reach are ignored, and later sane ones still work.
        for (n, dx) in [(1, 1e308), (2, -1e308), (3, f64::INFINITY), (4, f64::NAN)] {
            assert!(r.on_move(1, None, at(n, dx, 0.0)).is_empty());
        }
        assert_eq!(r.on_move(1, Some(0), at(5, 3.0, 0.0)), vec![mv(3.0, 0.0)]);
    }

    #[test]
    fn scroll_accumulation_matches_wheelscale() {
        let mut acc = ScrollAccum::new();
        assert!(acc.add_v120(ScrollAxis::Vertical, 60).is_empty());
        assert_eq!(acc.add_v120(ScrollAxis::Vertical, 60), vec![5]);
        assert_eq!(acc.add_v120(ScrollAxis::Vertical, -120), vec![4]);
        assert_eq!(acc.add_v120(ScrollAxis::Vertical, 240), vec![5, 5]);
        assert!(acc.add_v120(ScrollAxis::Horizontal, 60).is_empty());
        assert_eq!(acc.add_v120(ScrollAxis::Horizontal, 60), vec![7]);
        assert_eq!(acc.add_v120(ScrollAxis::Horizontal, -120), vec![6]);

        // Smooth scroll: 40 px per click.
        assert!(acc.add_smooth(ScrollAxis::Vertical, 20.0).is_empty());
        assert_eq!(acc.add_smooth(ScrollAxis::Vertical, 20.0), vec![5]);
        assert_eq!(acc.add_smooth(ScrollAxis::Vertical, -40.0), vec![4]);
    }

    #[test]
    fn code_mappings() {
        assert_eq!(evdev_button_to_x11(272), Some(1));
        assert_eq!(evdev_button_to_x11(273), Some(3));
        assert_eq!(evdev_button_to_x11(274), Some(2));
        assert_eq!(evdev_button_to_x11(275), Some(8));
        assert_eq!(evdev_button_to_x11(276), Some(9));
        assert_eq!(evdev_button_to_x11(277), None);

        assert_eq!(evdev_key_to_x11(30), Some(38)); // KEY_A
        assert_eq!(evdev_key_to_x11(247), Some(255));
        assert_eq!(evdev_key_to_x11(248), None);
    }

    #[test]
    fn motion_totals_under_loss_and_reordering() {
        let t0 = Instant::now();
        let mut r = Receiver::new();
        enter(&mut r, 5, t0);

        let mut sent = Vec::new();
        let mut tx = 0.0;
        let mut ty = 0.0;
        for i in 0..1000u32 {
            let dx = f64::from(i).sin() * 3.3;
            let dy = (f64::from(i) * 0.7).cos() * 2.1;
            tx += dx;
            ty += dy;
            sent.push((i + 1, tx, ty));
        }
        // Keep ~70%, swap some neighbors, then append the final total.
        let mut seed = 42u64;
        let mut next_rnd = || {
            seed = seed.wrapping_mul(1103515245).wrapping_add(12345) % (1u64 << 31);
            seed as f64 / (1u64 << 31) as f64
        };
        let mut got: Vec<_> = sent.iter().copied().filter(|_| next_rnd() > 0.3).collect();
        for i in 0..got.len().saturating_sub(1) {
            if next_rnd() < 0.2 {
                got.swap(i, i + 1);
            }
        }
        got.push(*sent.last().expect("non-empty"));

        let mut ax = 0.0;
        let mut ay = 0.0;
        for (seq, x, y) in got {
            for op in r.on_move(5, Some(0), at(seq, x, y)) {
                if let InjectOp::Move { dx, dy } = op {
                    ax += dx;
                    ay += dy;
                }
            }
        }
        assert!((ax - tx).abs() < 1e-9, "ax={ax} vs tx={tx}");
        assert!((ay - ty).abs() < 1e-9, "ay={ay} vs ty={ty}");
    }
}
