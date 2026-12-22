// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: native/tdfast/src/lane.rs, linux-helper/src/inject.c

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::lane::{EventKind, InputEvent, ScrollAxis};

pub const EVENT_GAP_TIMEOUT: Duration = Duration::from_millis(100);
pub const SILENCE_RELEASE_TIMEOUT: Duration = Duration::from_secs(3);
pub const MAX_HELD_EVENTS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Computes the X11 warp coordinate on `edge` at fraction `position` (`0.0..=1.0`), 1 pixel inside.
pub fn edge_warp_point(rect: ScreenRect, edge: Edge, position: f64) -> (i32, i32) {
    if rect.width == 0 || rect.height == 0 {
        return (rect.x, rect.y);
    }
    let pos = if position.is_finite() {
        position.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let w = i32::try_from(rect.width).unwrap_or(i32::MAX);
    let h = i32::try_from(rect.height).unwrap_or(i32::MAX);
    let max_x = rect.x.saturating_add(w - 1);
    let max_y = rect.y.saturating_add(h - 1);

    let along_y = rect
        .y
        .saturating_add((pos * f64::from(h - 1)).round() as i32)
        .clamp(rect.y, max_y);
    let along_x = rect
        .x
        .saturating_add((pos * f64::from(w - 1)).round() as i32)
        .clamp(rect.x, max_x);

    match edge {
        Edge::Left => (rect.x.saturating_add(1).min(max_x), along_y),
        Edge::Right => (max_x.saturating_sub(1).max(rect.x), along_y),
        Edge::Top => (along_x, rect.y.saturating_add(1).min(max_y)),
        Edge::Bottom => (along_x, max_y.saturating_sub(1).max(rect.y)),
    }
}

/// Operations emitted by [`Receiver`] for a platform input backend to execute.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InjectOp {
    Warp { edge: Edge, position: f64 },
    Move { dx: f64, dy: f64 },
    Button { code: u16, pressed: bool },
    Key { code: u16, pressed: bool },
    Scroll { axis: ScrollAxis, v120: i32 },
    ScrollSmooth { axis: ScrollAxis, value: f64 },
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

/// Per-sender receiving state machine (pure, no display or I/O).
#[derive(Debug)]
pub struct Receiver {
    route: Option<u32>,
    last_dx: f64,
    last_dy: f64,
    last_lane_move_seq: u64,
    next_event_seq: u32,
    held_events: BTreeMap<u32, (InputEvent, Instant)>,
    pressed_buttons: BTreeSet<u16>,
    pressed_keys: BTreeSet<u16>,
    last_input: Option<Instant>,
}

impl Default for Receiver {
    fn default() -> Self {
        Self::new()
    }
}

impl Receiver {
    pub fn new() -> Self {
        Self {
            route: None,
            last_dx: 0.0,
            last_dy: 0.0,
            last_lane_move_seq: 0,
            next_event_seq: 1,
            held_events: BTreeMap::new(),
            pressed_buttons: BTreeSet::new(),
            pressed_keys: BTreeSet::new(),
            last_input: None,
        }
    }

    pub fn active_route(&self) -> Option<u32> {
        self.route
    }

    pub fn pressed_count(&self) -> usize {
        self.pressed_buttons.len() + self.pressed_keys.len()
    }

    pub fn has_pressed(&self) -> bool {
        !self.pressed_buttons.is_empty() || !self.pressed_keys.is_empty()
    }

    /// Next deadline for the 100 ms event-gap timer, if any events are held back.
    pub fn next_gap_deadline(&self) -> Option<Instant> {
        self.held_events
            .values()
            .map(|(_, at)| *at)
            .min()
            .map(|earliest| earliest + EVENT_GAP_TIMEOUT)
    }

    /// Next deadline for the 3 s silence-release timer, if any keys or buttons are held.
    pub fn next_silence_deadline(&self) -> Option<Instant> {
        if !self.has_pressed() {
            return None;
        }
        self.last_input.map(|at| at + SILENCE_RELEASE_TIMEOUT)
    }

    /// Starts a new route for this sender, releasing any previously pressed keys/buttons first.
    pub fn on_enter(
        &mut self,
        route: u32,
        edge: Edge,
        position: f64,
        now: Instant,
    ) -> Vec<InjectOp> {
        let mut ops = self.release_all();
        self.route = Some(route);
        self.last_dx = 0.0;
        self.last_dy = 0.0;
        self.last_lane_move_seq = 0;
        self.next_event_seq = 1;
        self.held_events.clear();
        self.last_input = Some(now);
        ops.push(InjectOp::Warp { edge, position });
        ops
    }

    /// Ends the session for `route` (if it matches the active route) and releases everything.
    pub fn on_leave(&mut self, route: u32) -> Vec<InjectOp> {
        if self.route != Some(route) {
            return Vec::new();
        }
        self.end_session()
    }

    /// Handles link loss: ends the session and releases every pressed key and button.
    pub fn on_link_loss(&mut self) -> Vec<InjectOp> {
        self.end_session()
    }

    /// Handles receiving being turned off: ends the session and releases every pressed key and button.
    pub fn on_receive_off(&mut self) -> Vec<InjectOp> {
        self.end_session()
    }

    fn end_session(&mut self) -> Vec<InjectOp> {
        let ops = self.release_all();
        self.route = None;
        self.last_dx = 0.0;
        self.last_dy = 0.0;
        self.last_lane_move_seq = 0;
        self.next_event_seq = 1;
        self.held_events.clear();
        self.last_input = None;
        ops
    }

    /// Releases every pressed key and button, exactly once each.
    pub fn release_all(&mut self) -> Vec<InjectOp> {
        let mut ops = Vec::with_capacity(self.pressed_buttons.len() + self.pressed_keys.len());
        let buttons = std::mem::take(&mut self.pressed_buttons);
        let keys = std::mem::take(&mut self.pressed_keys);
        for code in keys {
            ops.push(InjectOp::Key {
                code,
                pressed: false,
            });
        }
        for code in buttons {
            ops.push(InjectOp::Button {
                code,
                pressed: false,
            });
        }
        ops
    }

    /// Applies running motion totals (`dx`, `dy`) for `route`.
    ///
    /// For UDP lane datagrams, pass `Some(datagram_seq)` so out-of-order older datagrams are
    /// ignored. For ordered TLS fallback `deskweave.kvm.move` packets, pass `None`.
    pub fn on_move(
        &mut self,
        route: u32,
        dx: f64,
        dy: f64,
        lane_seq: Option<u64>,
        now: Instant,
    ) -> Vec<InjectOp> {
        if self.route != Some(route) || !dx.is_finite() || !dy.is_finite() {
            return Vec::new();
        }
        self.last_input = Some(now);
        if let Some(seq) = lane_seq {
            if seq <= self.last_lane_move_seq {
                return Vec::new();
            }
            self.last_lane_move_seq = seq;
        }
        let ddx = dx - self.last_dx;
        let ddy = dy - self.last_dy;
        self.last_dx = dx;
        self.last_dy = dy;
        if ddx == 0.0 && ddy == 0.0 {
            return Vec::new();
        }
        vec![InjectOp::Move { dx: ddx, dy: ddy }]
    }

    /// Applies a batch of numbered, fenced events for `route`.
    pub fn on_events(&mut self, route: u32, events: &[InputEvent], now: Instant) -> Vec<InjectOp> {
        if self.route != Some(route) {
            return Vec::new();
        }
        self.last_input = Some(now);
        for &ev in events {
            if ev.seq < self.next_event_seq {
                continue;
            }
            if !ev.fence_dx.is_finite() || !ev.fence_dy.is_finite() {
                continue;
            }
            if ev.seq.saturating_sub(self.next_event_seq) >= MAX_HELD_EVENTS as u32 {
                continue;
            }
            self.held_events.entry(ev.seq).or_insert((ev, now));
        }
        let mut ops = Vec::new();
        self.drain_ready(&mut ops);
        ops
    }

    /// Advances timers: skips event gaps older than 100 ms and releases all pressed keys/buttons
    /// after 3 s of silence.
    pub fn on_tick(&mut self, now: Instant) -> Vec<InjectOp> {
        let mut ops = Vec::new();

        // Skip any gap that has been held for at least EVENT_GAP_TIMEOUT.
        while let Some(earliest) = self.held_events.values().map(|(_, at)| *at).min() {
            if now.duration_since(earliest) < EVENT_GAP_TIMEOUT {
                break;
            }
            if let Some(&first_seq) = self.held_events.keys().next() {
                self.next_event_seq = first_seq;
                self.drain_ready(&mut ops);
            } else {
                break;
            }
        }

        // Release all pressed keys and buttons after 3 s without lane or TLS input.
        if self.has_pressed()
            && self
                .last_input
                .is_some_and(|at| now.duration_since(at) >= SILENCE_RELEASE_TIMEOUT)
        {
            self.held_events.clear();
            ops.extend(self.release_all());
        }

        ops
    }

    fn drain_ready(&mut self, ops: &mut Vec<InjectOp>) {
        while let Some((ev, _)) = self.held_events.remove(&self.next_event_seq) {
            self.next_event_seq = self.next_event_seq.saturating_add(1);
            self.apply_event(ev, ops);
        }
    }

    fn apply_event(&mut self, ev: InputEvent, ops: &mut Vec<InjectOp>) {
        // Inject any pending motion up to this event's fence first.
        let ddx = ev.fence_dx - self.last_dx;
        let ddy = ev.fence_dy - self.last_dy;
        if ddx != 0.0 || ddy != 0.0 {
            self.last_dx = ev.fence_dx;
            self.last_dy = ev.fence_dy;
            ops.push(InjectOp::Move { dx: ddx, dy: ddy });
        }

        match ev.kind {
            EventKind::Button { code, pressed } => {
                if pressed {
                    if self.pressed_buttons.insert(code) {
                        ops.push(InjectOp::Button {
                            code,
                            pressed: true,
                        });
                    }
                } else if self.pressed_buttons.remove(&code) {
                    ops.push(InjectOp::Button {
                        code,
                        pressed: false,
                    });
                }
            }
            EventKind::Key { code, pressed } => {
                if pressed {
                    if self.pressed_keys.insert(code) {
                        ops.push(InjectOp::Key {
                            code,
                            pressed: true,
                        });
                    }
                } else if self.pressed_keys.remove(&code) {
                    ops.push(InjectOp::Key {
                        code,
                        pressed: false,
                    });
                }
            }
            EventKind::Scroll { axis, v120 } => {
                if v120 != 0 {
                    ops.push(InjectOp::Scroll { axis, v120 });
                }
            }
            EventKind::ScrollSmooth { axis, value } => {
                if value.is_finite() && value != 0.0 {
                    ops.push(InjectOp::ScrollSmooth { axis, value });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_ev(seq: u32, fx: f64, fy: f64, code: u16, pressed: bool) -> InputEvent {
        InputEvent {
            seq,
            fence_dx: fx,
            fence_dy: fy,
            kind: EventKind::Key { code, pressed },
        }
    }

    fn btn_ev(seq: u32, fx: f64, fy: f64, code: u16, pressed: bool) -> InputEvent {
        InputEvent {
            seq,
            fence_dx: fx,
            fence_dy: fy,
            kind: EventKind::Button { code, pressed },
        }
    }

    #[test]
    fn motion_totals_handle_loss_duplicates_and_new_route() {
        let now = Instant::now();
        let mut r = Receiver::new();
        assert_eq!(
            r.on_enter(1, Edge::Left, 0.5, now),
            vec![InjectOp::Warp {
                edge: Edge::Left,
                position: 0.5
            }]
        );

        // Move 1 lost; move 2 arrives with total (10, -4).
        assert_eq!(
            r.on_move(1, 10.0, -4.0, Some(2), now),
            vec![InjectOp::Move { dx: 10.0, dy: -4.0 }]
        );
        // Duplicate move 2 does nothing.
        assert!(r.on_move(1, 10.0, -4.0, Some(2), now).is_empty());
        // Late move 1 with smaller lane seq does nothing.
        assert!(r.on_move(1, 4.0, -2.0, Some(1), now).is_empty());
        // Move 3 arrives with total (15.5, -1.5).
        assert_eq!(
            r.on_move(1, 15.5, -1.5, Some(3), now),
            vec![InjectOp::Move { dx: 5.5, dy: 2.5 }]
        );
        // Another route is ignored.
        assert!(r.on_move(2, 100.0, 100.0, Some(4), now).is_empty());

        // TLS fallback move with same running total adds delta.
        assert_eq!(
            r.on_move(1, 16.5, -1.5, None, now),
            vec![InjectOp::Move { dx: 1.0, dy: 0.0 }]
        );

        // A new route starts totals from zero.
        let ops = r.on_enter(2, Edge::Right, 0.25, now);
        assert_eq!(
            ops,
            vec![InjectOp::Warp {
                edge: Edge::Right,
                position: 0.25
            }]
        );
        assert_eq!(
            r.on_move(2, 3.0, 7.0, Some(1), now),
            vec![InjectOp::Move { dx: 3.0, dy: 7.0 }]
        );
    }

    #[test]
    fn events_ordered_fenced_deduped_and_gap_skipped_after_100ms() {
        let t0 = Instant::now();
        let mut r = Receiver::new();
        r.on_enter(7, Edge::Top, 0.5, t0);

        // Event 2 arrives before event 1 -> held back.
        assert!(
            r.on_events(7, &[btn_ev(2, 20.0, 0.0, 272, true)], t0)
                .is_empty()
        );
        assert!(r.next_gap_deadline().is_some());

        // Event 1 arrives with fence (12.5, -3.25) -> both drain in order with fences first.
        let ops = r.on_events(7, &[key_ev(1, 12.5, -3.25, 30, true)], t0);
        assert_eq!(
            ops,
            vec![
                InjectOp::Move {
                    dx: 12.5,
                    dy: -3.25
                },
                InjectOp::Key {
                    code: 30,
                    pressed: true
                },
                InjectOp::Move { dx: 7.5, dy: 3.25 },
                InjectOp::Button {
                    code: 272,
                    pressed: true
                },
            ]
        );
        assert!(r.next_gap_deadline().is_none());

        // Re-sending events 1 and 2 does nothing.
        assert!(
            r.on_events(
                7,
                &[
                    key_ev(1, 12.5, -3.25, 30, true),
                    btn_ev(2, 20.0, 0.0, 272, true)
                ],
                t0
            )
            .is_empty()
        );

        // Event 4 arrives (gap at 3). Before 100 ms it stays held.
        assert!(
            r.on_events(7, &[key_ev(4, 20.0, 0.0, 30, false)], t0)
                .is_empty()
        );
        assert!(r.on_tick(t0 + Duration::from_millis(99)).is_empty());

        // At 100 ms the gap is skipped and event 4 runs.
        assert_eq!(
            r.on_tick(t0 + Duration::from_millis(100)),
            vec![InjectOp::Key {
                code: 30,
                pressed: false
            }]
        );
        assert!(r.next_gap_deadline().is_none());
    }

    #[test]
    fn release_all_in_every_required_case() {
        let t0 = Instant::now();
        let mut r = Receiver::new();

        // Helper: press key 30 and button 272 on route 1.
        let press_pair = |r: &mut Receiver, route: u32, t: Instant| {
            r.on_enter(route, Edge::Left, 0.5, t);
            let ops = r.on_events(
                route,
                &[
                    key_ev(1, 0.0, 0.0, 30, true),
                    btn_ev(2, 0.0, 0.0, 272, true),
                ],
                t,
            );
            assert_eq!(ops.len(), 2);
            assert_eq!(r.pressed_count(), 2);
        };
        let expected_releases = vec![
            InjectOp::Key {
                code: 30,
                pressed: false,
            },
            InjectOp::Button {
                code: 272,
                pressed: false,
            },
        ];

        // 1. leave
        press_pair(&mut r, 1, t0);
        // Leave for another route is ignored.
        assert!(r.on_leave(99).is_empty());
        assert_eq!(r.pressed_count(), 2);
        assert_eq!(r.on_leave(1), expected_releases);
        assert_eq!(r.pressed_count(), 0);
        assert!(r.on_leave(1).is_empty());

        // 2. new enter
        press_pair(&mut r, 2, t0);
        let ops = r.on_enter(3, Edge::Bottom, 0.5, t0);
        assert_eq!(
            ops,
            vec![
                InjectOp::Key {
                    code: 30,
                    pressed: false
                },
                InjectOp::Button {
                    code: 272,
                    pressed: false
                },
                InjectOp::Warp {
                    edge: Edge::Bottom,
                    position: 0.5
                },
            ]
        );
        assert_eq!(r.pressed_count(), 0);

        // 3. link loss
        press_pair(&mut r, 4, t0);
        assert_eq!(r.on_link_loss(), expected_releases);
        assert!(r.on_link_loss().is_empty());

        // 4. receive turned off
        press_pair(&mut r, 5, t0);
        assert_eq!(r.on_receive_off(), expected_releases);
        assert!(r.on_receive_off().is_empty());

        // 5. 3 s of silence with keys/buttons held
        press_pair(&mut r, 6, t0);
        assert!(r.next_silence_deadline().is_some());
        assert!(r.on_tick(t0 + Duration::from_millis(2999)).is_empty());
        // Input resets the silence timer.
        r.on_move(6, 1.0, 0.0, Some(1), t0 + Duration::from_millis(2000));
        assert!(r.on_tick(t0 + Duration::from_millis(4999)).is_empty());
        assert_eq!(
            r.on_tick(t0 + Duration::from_millis(5000)),
            expected_releases
        );
        assert_eq!(r.pressed_count(), 0);
        assert!(r.next_silence_deadline().is_none());
        assert!(r.on_tick(t0 + Duration::from_millis(10_000)).is_empty());
    }

    #[test]
    fn wrong_route_and_inactive_receiver_ignored() {
        let now = Instant::now();
        let mut r = Receiver::new();
        assert!(r.on_move(1, 5.0, 5.0, Some(1), now).is_empty());
        assert!(
            r.on_events(1, &[key_ev(1, 0.0, 0.0, 30, true)], now)
                .is_empty()
        );

        r.on_enter(1, Edge::Left, 0.5, now);
        assert!(
            r.on_events(2, &[key_ev(1, 0.0, 0.0, 30, true)], now)
                .is_empty()
        );
        assert_eq!(r.pressed_count(), 0);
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
    fn edge_warp_and_code_mappings() {
        let rect = ScreenRect {
            x: 0,
            y: 0,
            width: 640,
            height: 480,
        };
        assert_eq!(edge_warp_point(rect, Edge::Left, 0.5), (1, 240));
        assert_eq!(edge_warp_point(rect, Edge::Right, 0.0), (638, 0));
        assert_eq!(edge_warp_point(rect, Edge::Top, 1.0), (639, 1));
        assert_eq!(edge_warp_point(rect, Edge::Bottom, 0.5), (320, 478));

        // Offset virtual screen union.
        let multi = ScreenRect {
            x: 100,
            y: -50,
            width: 1000,
            height: 500,
        };
        assert_eq!(edge_warp_point(multi, Edge::Left, 0.5), (101, 200));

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
        r.on_enter(5, Edge::Left, 0.5, t0);

        let mut sent = Vec::new();
        let mut tx = 0.0;
        let mut ty = 0.0;
        for i in 0..1000u64 {
            let dx = (i as f64).sin() * 3.3;
            let dy = (i as f64 * 0.7).cos() * 2.1;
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
            for op in r.on_move(5, x, y, Some(seq), t0) {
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
