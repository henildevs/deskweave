// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: linux-helper/src/capture.c, linux-helper/src/crossing.c, linux-helper/src/screens.c

//! When a push against a screen edge moves the pointer to the other computer, and the edge
//! geometry that goes with it. Pure: no display, no clock, no I/O.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::receiver::{Edge, ScreenRect};

/// Default outward motion, in pixels, before a push crosses. TwinDesk uses 120, and 300 ms for
/// [`PUSH_GAP`]. On a touchpad that took seconds: a slow push needs several strokes, and each one
/// started it again when the finger was lifted. [`DWELL`] is what stops a flick, not the distance.
pub const RESISTANCE_PX: f64 = 60.0;
/// A push must last this long. The end of a quick flick that hits the edge is over by then.
pub const DWELL: Duration = Duration::from_millis(150);
/// The same in a top corner, where a hand that throws the pointer at the button that closes a program does not mean to cross.
/// More distance would not help: it stops few throws, and a touchpad with short strokes needs far longer for it.
pub const CORNER_DWELL: Duration = Duration::from_millis(400);
/// So many pixels at the end of an edge are a corner: the bar of GNOME and the title of a program below it have 80.
const CORNER_PX: u32 = 80;
/// Or this part of the height of the screen, if that is more: some systems count the pixels of a screen with a scale of 200 %
/// singly, and do not tell the scale.
const CORNER_PART: u32 = 14;
/// A pause between two motions counts as pushing only this long. Else a flick, a pause and one
/// more pixel would cross. TwinDesk counts the whole pause.
const PAUSE_COUNTS: Duration = Duration::from_millis(50);
/// A longer pause than this starts the push again.
pub const PUSH_GAP: Duration = Duration::from_millis(600);
/// No new crossing this soon after the last one, in either direction.
pub const COOLDOWN: Duration = Duration::from_millis(250);
/// After arriving, the edge the pointer came through is ignored for this long, or until the
/// pointer has moved [`ARRIVAL_INWARD_PX`] away from it. Else the end of a flick bounces back.
pub const ARRIVAL_GUARD: Duration = Duration::from_millis(500);
pub const ARRIVAL_INWARD_PX: f64 = 8.0;

/// The key that must be held to cross (`crossModifier` in the config).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CrossModifier {
    #[default]
    None,
    Control,
    Alt,
    Shift,
    Super,
}

/// What is held down or switched on at the moment of a motion. A modifier counts on either side
/// of the keyboard.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Held {
    /// Any mouse button.
    pub button: bool,
    pub control: bool,
    pub alt: bool,
    /// Right Alt, or AltGr, where the system tells the side. GNOME tells neither.
    pub right_alt: bool,
    pub shift: bool,
    pub super_key: bool,
    /// Scroll Lock is on: the cursor lock.
    pub scroll_lock: bool,
    /// Whether Caps Lock is on, if the system tells it.
    pub caps_lock: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The pointer goes to the other computer now.
    Cross,
    /// The push counts so far, but is not enough yet. If the caller holds the pointer meanwhile, it
    /// must let go when no motion comes for [`PUSH_GAP`]: nothing here runs without a motion.
    Pushing,
    /// There is no push: it ended, or nothing may cross at the moment.
    Idle,
}

#[derive(Debug, Clone, Copy)]
struct Push {
    px: f64,
    dwelt: Duration,
    last: Instant,
}

/// The crossing rules of one computer, for all its edges, at home and while driven.
#[derive(Debug)]
pub struct Crossing {
    modifier: CrossModifier,
    /// How long a push must be, see [`RESISTANCE_PX`].
    pub resistance: f64,
    /// Indexed by [`Edge`]. Each edge adds up its own push, so that a push into a corner counts
    /// for both edges.
    pushes: [Option<Push>; 4],
    last_cross: Option<Instant>,
    /// The edge the pointer arrived through at `last_cross`, and how far inward it moved since.
    arrival: Option<(Edge, f64)>,
}

impl Crossing {
    pub fn new(modifier: CrossModifier) -> Self {
        Self {
            modifier,
            resistance: RESISTANCE_PX,
            pushes: [None; 4],
            last_cross: None,
            arrival: None,
        }
    }

    pub fn needs_key(&self) -> bool {
        self.modifier != CrossModifier::None
    }

    /// The pointer came to this computer: back home, or driven here from the other one. `edge` is
    /// the edge it came through, `None` if it did not use one (a hotkey, a lost link).
    pub fn arrived(&mut self, edge: Option<Edge>, now: Instant) {
        self.pushes = [None; 4];
        self.last_cross = Some(now);
        self.arrival = edge.map(|edge| (edge, 0.0));
    }

    /// The pointer is not at `edge`: a push there has ended.
    pub fn left(&mut self, edge: Edge) {
        self.pushes[edge as usize] = None;
    }

    /// Feeds one motion. `outward` is its part through `edge` (see [`outward`]), negative when it
    /// moves inward. Outward motion counts as a push, so feed it only while the pointer is at the
    /// edge; inward motion may be fed from anywhere. Motion along the edge (0) keeps a push, but
    /// adds nothing. TwinDesk ends the push there, and then a slightly slanted push with a fast
    /// mouse, which reports many motions of (0, 1), never crosses.
    pub fn motion(&mut self, edge: Edge, outward: f64, held: Held, now: Instant) -> Step {
        self.push(edge, outward, DWELL, held, now)
    }

    /// The same for a push that has to last for `dwell`.
    pub fn push(
        &mut self,
        edge: Edge,
        outward: f64,
        dwell: Duration,
        held: Held,
        now: Instant,
    ) -> Step {
        let previous = self.pushes[edge as usize].take();
        // Ask always: it also counts the inward motion that ends the arrival guard.
        let may_cross = self.may_cross(edge, outward, now);
        if !may_cross || !self.allowed(held) || outward.is_nan() || outward < 0.0 {
            return Step::Idle;
        }
        let previous = previous.filter(|p| now.saturating_duration_since(p.last) <= PUSH_GAP);
        if outward == 0.0 {
            self.pushes[edge as usize] = previous;
            return previous.map_or(Step::Idle, |_| Step::Pushing);
        }
        let mut push = previous.unwrap_or(Push {
            px: 0.0,
            dwelt: Duration::ZERO,
            last: now,
        });
        push.px += outward;
        push.dwelt += now.saturating_duration_since(push.last).min(PAUSE_COUNTS);
        push.last = now;
        if push.px < self.resistance || push.dwelt < dwell {
            self.pushes[edge as usize] = Some(push);
            return Step::Pushing;
        }
        // Leaving starts the cooldown, and there is no edge to guard on this side any more.
        self.arrived(None, now);
        Step::Cross
    }

    /// The cooldown and the arrival guard.
    fn may_cross(&mut self, edge: Edge, outward: f64, now: Instant) -> bool {
        let Some(last_cross) = self.last_cross else {
            return true;
        };
        let since = now.saturating_duration_since(last_cross);
        let mut guarded = false;
        if let Some((arrival, inward)) = &mut self.arrival
            && *arrival == edge
        {
            *inward += (-outward).max(0.0);
            guarded = since < ARRIVAL_GUARD && *inward < ARRIVAL_INWARD_PX;
        }
        since >= COOLDOWN && !guarded
    }

    fn allowed(&self, held: Held) -> bool {
        let modifier = match self.modifier {
            CrossModifier::None => true,
            CrossModifier::Control => held.control,
            CrossModifier::Alt => held.alt,
            CrossModifier::Shift => held.shift,
            CrossModifier::Super => held.super_key,
        };
        modifier && !held.button && !held.scroll_lock
    }
}

/// The part of a motion that goes out through `edge`; negative is inward.
pub fn outward(edge: Edge, dx: f64, dy: f64) -> f64 {
    match edge {
        Edge::Left => -dx,
        Edge::Right => dx,
        Edge::Top => -dy,
        Edge::Bottom => dy,
    }
}

/// The smallest rectangle around all monitors.
pub fn desktop(monitors: &[ScreenRect]) -> ScreenRect {
    let real = || monitors.iter().filter(|m| m.width > 0 && m.height > 0);
    let x = real().map(|m| m.x).min().unwrap_or(0);
    let y = real().map(|m| m.y).min().unwrap_or(0);
    let end = |at: i32, len: u32| i64::from(at) + i64::from(len);
    let right = real().map(|m| end(m.x, m.width)).max().unwrap_or(0);
    let bottom = real().map(|m| end(m.y, m.height)).max().unwrap_or(0);
    ScreenRect {
        x,
        y,
        width: u32::try_from(right - i64::from(x)).unwrap_or(0),
        height: u32::try_from(bottom - i64::from(y)).unwrap_or(0),
    }
}

/// Where the pointer appears when it comes in through `edge` at `position`: on the monitor there,
/// or on the nearest one if the desktop has a hole at that place, and always at an outer edge, so
/// that the way back is open. `None` without monitors. The inverse of [`position`].
pub fn entry_point(monitors: &[ScreenRect], edge: Edge, position: f64) -> Option<(i32, i32)> {
    let vertical = matches!(edge, Edge::Left | Edge::Right);
    let all = desktop(monitors);
    let (start, len) = if vertical {
        (all.y, all.height)
    } else {
        (all.x, all.width)
    };
    let position = if position.is_finite() {
        position.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let want = start.saturating_add((position * f64::from(len.saturating_sub(1))).round() as i32);
    let nearest = |s: &ScreenRect| {
        let (start, len) = if vertical {
            (s.y, s.height)
        } else {
            (s.x, s.width)
        };
        want.clamp(start, start.saturating_add_unsigned(len - 1))
    };
    outer_edges(monitors, edge)
        .iter()
        .map(|strip| {
            let along = nearest(strip);
            // Of two monitors at the same place, the outermost.
            let depth = match edge {
                Edge::Left => i64::from(strip.x),
                Edge::Right => -i64::from(strip.x),
                Edge::Top => i64::from(strip.y),
                Edge::Bottom => -i64::from(strip.y),
            };
            let point = if vertical {
                (strip.x, along)
            } else {
                (along, strip.y)
            };
            ((want.abs_diff(along), depth), point)
        })
        .min()
        .map(|(_, point)| point)
}

/// Where the pointer goes when it comes in at `position` of `edge`: 1 pixel inside, so that
/// nothing that lies in wait at the edge itself notices it.
pub(super) fn landing_point(
    monitors: &[ScreenRect],
    edge: Edge,
    position: f64,
) -> Option<(i32, i32)> {
    let (x, y) = entry_point(monitors, edge, position)?;
    Some(match edge {
        Edge::Left => (x.saturating_add(1), y),
        Edge::Right => (x.saturating_sub(1), y),
        Edge::Top => (x, y.saturating_add(1)),
        Edge::Bottom => (x, y.saturating_sub(1)),
    })
}

/// Where a pointer that is `from` here gets to: `to`, if there is a display. Else it stays on its own.
#[cfg(any(target_os = "macos", windows, test))]
pub(super) fn walk(displays: &[ScreenRect], from: (f64, f64), to: (f64, f64)) -> (f64, f64) {
    let ends = |d: &ScreenRect| {
        let (x, y) = (f64::from(d.x), f64::from(d.y));
        (x, y, x + f64::from(d.width), y + f64::from(d.height))
    };
    let on = |p: (f64, f64)| {
        displays.iter().find(|d| {
            let (left, top, right, bottom) = ends(d);
            p.0 >= left && p.0 < right && p.1 >= top && p.1 < bottom
        })
    };
    if on(to).is_some() {
        return to;
    }
    // Not on any display, for example just after one was unplugged: the system moves it to one.
    let Some(display) = on(from).or(displays.first()) else {
        return from;
    };
    let (left, top, right, bottom) = ends(display);
    // The last point is just inside: `right` itself is not on the display any more.
    let inside = |at: f64, start: f64, end: f64| at.min(end - 0.01).max(start);
    (inside(to.0, left, right), inside(to.1, top, bottom))
}

/// Where a point is along `edge` of the whole [`desktop`], from 0 (left or top end) to 1.
pub fn position(desktop: ScreenRect, edge: Edge, x: i32, y: i32) -> f64 {
    let (at, start, len) = match edge {
        Edge::Left | Edge::Right => (y, desktop.y, desktop.height),
        Edge::Top | Edge::Bottom => (x, desktop.x, desktop.width),
    };
    let last = f64::from(len.saturating_sub(1).max(1));
    ((f64::from(at) - f64::from(start)) / last).clamp(0.0, 1.0)
}

/// Whether a point at `edge` is in a top corner of its monitor: at the upper end of the left or right edge, or at one of the
/// ends of the top edge.
pub fn in_top_corner(monitors: &[ScreenRect], edge: Edge, x: f64, y: f64) -> bool {
    let (x, y) = (x.floor() as i64, y.floor() as i64);
    monitors.iter().any(|m| {
        let (left, top) = (i64::from(m.x), i64::from(m.y));
        let (right, bottom) = (left + i64::from(m.width), top + i64::from(m.height));
        let reach = i64::from(CORNER_PX.max(m.height / CORNER_PART));
        (left..right).contains(&x)
            && (top..bottom).contains(&y)
            && match edge {
                Edge::Left => x == left && y < top + reach,
                Edge::Right => x == right - 1 && y < top + reach,
                Edge::Top => y == top && (x < left + reach || x >= right - reach),
                Edge::Bottom => false,
            }
    })
}

/// Where along `edge` a point is, as in [`position`], if the desktop ends there. A fraction of a
/// pixel counts as the pixel it is in.
pub fn at_outer_edge(monitors: &[ScreenRect], edge: Edge, x: f64, y: f64) -> Option<f64> {
    let (x, y) = (x.floor() as i32, y.floor() as i32);
    let inside = |at: i32, start: i32, len: u32| {
        (0..i64::from(len)).contains(&(i64::from(at) - i64::from(start)))
    };
    outer_edges(monitors, edge)
        .iter()
        .any(|s| inside(x, s.x, s.width) && inside(y, s.y, s.height))
        .then(|| position(desktop(monitors), edge, x, y))
}

/// The parts of `edge` where the desktop ends: one strip, 1 pixel thick and just inside its
/// monitor, for each stretch with no other monitor right beyond it. An inner edge between two
/// monitors gives none. Mirrored monitors do not give the same stretch twice.
pub fn outer_edges(monitors: &[ScreenRect], edge: Edge) -> Vec<ScreenRect> {
    let vertical = matches!(edge, Edge::Left | Edge::Right);
    // (start, end) along the edge, and across it; the end is exclusive.
    let spans = |m: &ScreenRect| {
        let x = (i64::from(m.x), i64::from(m.x) + i64::from(m.width));
        let y = (i64::from(m.y), i64::from(m.y) + i64::from(m.height));
        if vertical { (y, x) } else { (x, y) }
    };
    // The pixel row or column of a monitor at the edge, and the one beyond it.
    let border = |across: (i64, i64)| match edge {
        Edge::Left | Edge::Top => (across.0, across.0 - 1),
        Edge::Right | Edge::Bottom => (across.1 - 1, across.1),
    };

    let monitors: Vec<&ScreenRect> = monitors
        .iter()
        .filter(|m| m.width > 0 && m.height > 0)
        .collect();
    let mut strips = Vec::new();
    for (i, monitor) in monitors.iter().enumerate() {
        let (along, across) = spans(monitor);
        let (inside, beyond) = border(across);
        let mut covered: Vec<(i64, i64)> = monitors
            .iter()
            .enumerate()
            .filter(|(j, other)| {
                let (_, other) = spans(other);
                let mirrored = *j < i && border(other).0 == inside;
                mirrored || (other.0..other.1).contains(&beyond)
            })
            .map(|(_, other)| spans(other).0)
            .collect();
        covered.sort_unstable();
        covered.push((along.1, along.1));

        let mut from = along.0;
        for (start, end) in covered {
            let to = start.min(along.1);
            if from < to {
                let (x, y) = if vertical {
                    (inside, from)
                } else {
                    (from, inside)
                };
                let len = (to - from) as u32;
                let (width, height) = if vertical { (1, len) } else { (len, 1) };
                strips.push(ScreenRect {
                    x: x as i32,
                    y: y as i32,
                    width,
                    height,
                });
            }
            from = from.max(end);
        }
    }
    strips
}

#[cfg(test)]
mod tests {
    use super::*;

    use super::super::receiver::EDGES;
    const FREE: Held = Held {
        button: false,
        control: false,
        alt: false,
        right_alt: false,
        shift: false,
        super_key: false,
        scroll_lock: false,
        caps_lock: None,
    };

    /// A [`Crossing`] with a clock that starts at 0 ms.
    struct Rig {
        crossing: Crossing,
        start: Instant,
    }

    impl Rig {
        fn new(modifier: CrossModifier) -> Self {
            Self {
                crossing: Crossing::new(modifier),
                start: Instant::now(),
            }
        }

        fn at(&self, ms: u64) -> Instant {
            self.start + Duration::from_millis(ms)
        }

        fn arrived(&mut self, ms: u64, edge: Option<Edge>) {
            self.crossing.arrived(edge, self.at(ms));
        }

        fn held(&mut self, ms: u64, px: f64, held: Held) -> Step {
            self.crossing.motion(Edge::Right, px, held, self.at(ms))
        }

        fn push(&mut self, ms: u64, px: f64) -> Step {
            self.held(ms, px, FREE)
        }

        /// Pushes 1 px every 50 ms, from `from` up to and without `to`: all that time counts.
        fn dwell(&mut self, from: u64, to: u64) {
            for ms in (from..to).step_by(50) {
                assert_eq!(self.push(ms, 1.0), Step::Pushing, "{ms} ms");
            }
        }

        /// Pushes 100 px every 50 ms from `from`; the time of the crossing, if one comes by `to`.
        fn crosses(&mut self, from: u64, to: u64, held: Held) -> Option<u64> {
            (from..=to)
                .step_by(50)
                .find(|ms| self.held(*ms, 100.0, held) == Step::Cross)
        }
    }

    fn rig() -> Rig {
        Rig::new(CrossModifier::None)
    }

    fn rect(x: i32, y: i32, width: u32, height: u32) -> ScreenRect {
        ScreenRect {
            x,
            y,
            width,
            height,
        }
    }

    // capture.c on_motion: `push < resistancePx`.
    #[test]
    fn resistance_needs_the_full_distance() {
        let mut r = rig();
        r.dwell(0, 200);
        assert_eq!(r.push(200, 55.0), Step::Pushing, "59 px, long enough");
        assert_eq!(r.push(210, 1.0), Step::Cross, "60 px");
    }

    // capture.c dwelt().
    #[test]
    fn dwell_stops_a_quick_flick() {
        let mut r = rig();
        r.dwell(0, 150);
        assert_eq!(r.push(149, 500.0), Step::Pushing, "far enough, too soon");
        assert_eq!(r.push(150, 1.0), Step::Cross);

        let mut r = rig();
        for ms in [0, 10, 20] {
            assert_eq!(r.push(ms, 100.0), Step::Pushing);
        }
        assert_eq!(r.push(500, 1.0), Step::Pushing, "a pause is no push");
        r.dwell(550, 600);
        assert_eq!(r.push(600, 1.0), Step::Cross, "but this is one");
    }

    // capture.c on_motion: `now - lastPush > 300`, 600 here.
    #[test]
    fn a_pause_over_600_ms_starts_the_push_again() {
        let mut r = rig();
        r.dwell(0, 150);
        assert_eq!(r.push(700, 57.0), Step::Cross, "600 ms is still one push");

        let mut r = rig();
        for ms in [0, 590, 1180] {
            assert_eq!(r.push(ms, 20.0), Step::Pushing);
        }
        let step = r.push(1770, 1.0);
        assert_eq!(step, Step::Cross, "the pause counts from the last motion");

        let mut r = rig();
        r.dwell(0, 200);
        assert_eq!(r.push(751, 59.0), Step::Pushing, "distance starts again");
        r.dwell(801, 900);
        assert_eq!(r.push(900, 1.0), Step::Pushing, "so does the dwell");
        assert_eq!(r.push(901, 1.0), Step::Cross);
    }

    // capture.c on_motion: `outward <= 0`; for 0 we differ, see the next test.
    #[test]
    fn a_push_ends_when_it_goes_back() {
        for px in [-0.5, f64::NAN] {
            let mut r = rig();
            r.dwell(0, 200);
            assert_eq!(r.push(200, px), Step::Idle, "{px}");
            assert_eq!(r.push(210, 59.0), Step::Pushing, "{px}: starts again");
        }
    }

    // A slightly slanted push with a 1000 Hz mouse: most reports are (0, 1), few are (1, 0).
    #[test]
    fn motion_along_the_edge_keeps_the_push() {
        let mut r = rig();
        assert_eq!(r.push(0, 0.0), Step::Idle, "but is no push by itself");
        let crossed = (1..1000).find(|ms| {
            let outward = if ms % 5 == 0 { 1.0 } else { 0.0 };
            r.push(*ms, outward) == Step::Cross
        });
        assert_eq!(crossed, Some(300), "60 reports of 1 px");

        let mut r = rig();
        r.dwell(0, 200);
        assert_eq!(r.push(750, 0.0), Step::Pushing);
        assert_eq!(r.push(751, 0.0), Step::Idle, "it does not extend the push");
        assert_eq!(r.push(752, 57.0), Step::Pushing, "which starts again");
    }

    // capture.c on_motion, rule 6.
    #[test]
    fn a_held_button_never_crosses() {
        let button = Held {
            button: true,
            ..FREE
        };
        let mut r = rig();
        assert_eq!(r.crosses(0, 1000, button), None);
        assert_eq!(r.held(1050, 100.0, button), Step::Idle);

        r.dwell(1100, 1300);
        assert_eq!(r.held(1300, 59.0, button), Step::Idle);
        assert_eq!(r.push(1310, 59.0), Step::Pushing, "the push starts again");
    }

    // capture.c may_cross(): `now - lastCross < cooldownMs`, set by leaving and by arriving.
    #[test]
    fn cooldown_after_any_crossing() {
        let mut r = rig();
        assert_eq!(r.crosses(0, 1000, FREE), Some(150));
        assert_eq!(r.push(399, 500.0), Step::Idle, "249 ms after leaving");
        assert_eq!(r.push(400, 500.0), Step::Pushing);

        // Back by a hotkey: no edge to guard, the cooldown only.
        r.arrived(1000, None);
        assert_eq!(r.push(1249, 500.0), Step::Idle);
        r.dwell(1250, 1400);
        assert_eq!(r.push(1400, 57.0), Step::Cross);
    }

    #[test]
    fn arriving_forgets_the_push_before_it() {
        let mut r = rig();
        r.dwell(0, 200);
        r.arrived(151, None);
        assert_eq!(r.push(401, 59.0), Step::Pushing, "else 63 px and 200 ms");
    }

    // capture.c may_cross(): GUARD_MS. The same on both sides: at home after a return, and on the
    // driven computer after an enter.
    #[test]
    fn arrival_guard_ends_after_500_ms() {
        let mut r = rig();
        r.arrived(0, Some(Edge::Right));
        assert_eq!(r.push(499, 500.0), Step::Idle);
        r.dwell(500, 650);
        assert_eq!(r.push(650, 57.0), Step::Cross);
    }

    // capture.c may_cross(): `arrivalInward < 8`.
    #[test]
    fn arrival_guard_ends_after_8_px_inward() {
        let mut r = rig();
        r.arrived(0, Some(Edge::Right));
        assert_eq!(r.push(260, -5.0), Step::Idle);
        assert_eq!(r.push(270, 1.0), Step::Idle, "5 px is not enough");
        assert_eq!(r.push(280, -3.0), Step::Idle);
        assert_eq!(r.push(290, 1.0), Step::Pushing, "8 px in two moves");

        // Moving away early counts, also with a button held, but does not end the cooldown.
        let button = Held {
            button: true,
            ..FREE
        };
        r.arrived(1000, Some(Edge::Right));
        r.held(1010, -8.0, button);
        assert_eq!(r.push(1249, 1.0), Step::Idle);
        assert_eq!(r.push(1250, 1.0), Step::Pushing);
    }

    #[test]
    fn arrival_guard_covers_only_its_own_edge() {
        let mut r = rig();
        r.arrived(0, Some(Edge::Left));
        assert_eq!(r.push(250, 1.0), Step::Pushing, "the right edge is free");
        let (left, now) = (Edge::Left, r.at(260));
        assert_eq!(r.crossing.motion(left, 1.0, FREE, now), Step::Idle);
    }

    // capture.c multi_edge_push(): `pushBy`, one per side.
    #[test]
    fn each_edge_adds_up_its_own_push() {
        let mut r = rig();
        let mut both = |ms, px| {
            let now = r.at(ms);
            [Edge::Right, Edge::Top].map(|e| r.crossing.motion(e, px, FREE, now))
        };
        for ms in [0, 50, 100] {
            assert_eq!(both(ms, 10.0), [Step::Pushing; 2], "into a corner");
        }
        assert_eq!(both(150, 20.0), [Step::Pushing; 2], "50 px each, not 100");
        assert_eq!(
            both(160, 10.0),
            [Step::Cross, Step::Idle],
            "only one crosses"
        );
    }

    // crossing.c allows(); crossing-modifier-settings.js: "automatic crossing remains the default".
    #[test]
    fn cross_modifier_gates_the_edge() {
        assert_eq!(CrossModifier::default(), CrossModifier::None);
        assert_eq!(rig().crosses(0, 1000, FREE), Some(150));

        let keys = [
            (
                CrossModifier::Control,
                Held {
                    control: true,
                    ..FREE
                },
            ),
            (CrossModifier::Alt, Held { alt: true, ..FREE }),
            (
                CrossModifier::Shift,
                Held {
                    shift: true,
                    ..FREE
                },
            ),
            (
                CrossModifier::Super,
                Held {
                    super_key: true,
                    ..FREE
                },
            ),
        ];
        for (modifier, _) in keys {
            assert_eq!(
                Rig::new(modifier).crosses(0, 1000, FREE),
                None,
                "{modifier:?} not held"
            );
            for (other, held) in keys {
                let want = (modifier == other).then_some(150);
                assert_eq!(
                    Rig::new(modifier).crosses(0, 1000, held),
                    want,
                    "{modifier:?} wanted, {other:?} held"
                );
            }
        }

        // Letting go of the key ends the push.
        let (modifier, held) = keys[0];
        let mut r = Rig::new(modifier);
        for ms in [0, 50, 100, 150] {
            assert_eq!(r.held(ms, 1.0, held), Step::Pushing);
        }
        assert_eq!(r.push(200, 1.0), Step::Idle);
        assert_eq!(r.held(210, 59.0, held), Step::Pushing);
    }

    // crossing-all-platforms.js C.modifier(): the names that are allowed. The config names are ours.
    #[test]
    fn cross_modifier_config_names() {
        let parse = |s: &str| serde_json::from_value::<CrossModifier>(s.into()).ok();
        assert_eq!(parse("none"), Some(CrossModifier::None));
        assert_eq!(parse("control"), Some(CrossModifier::Control));
        assert_eq!(parse("alt"), Some(CrossModifier::Alt));
        assert_eq!(parse("shift"), Some(CrossModifier::Shift));
        assert_eq!(parse("super"), Some(CrossModifier::Super));
        assert_eq!(parse("hyper"), None);
    }

    // Capture.swift push(): away from the outer edge, `push = 0`.
    #[test]
    fn leaving_the_edge_ends_the_push() {
        let mut r = rig();
        r.dwell(0, 200);
        r.crossing.left(Edge::Top);
        assert_eq!(r.push(160, 0.0), Step::Pushing, "another edge");
        r.crossing.left(Edge::Right);
        assert_eq!(r.push(200, 59.0), Step::Pushing, "starts again");
    }

    #[test]
    fn in_a_top_corner_a_push_has_to_last_longer() {
        // The hand slides into the corner, or out of it: what counts is where the pointer is then.
        for (corner_from, corner_to, crosses) in [(0, 9999, 400), (100, 9999, 400), (0, 300, 300)] {
            let mut r = rig();
            let crossed = (0..=1000).step_by(50).find(|ms| {
                let is_corner = (corner_from..corner_to).contains(ms);
                let dwell = if is_corner { CORNER_DWELL } else { DWELL };
                let now = r.start + Duration::from_millis(*ms);
                r.crossing.push(Edge::Right, 20.0, dwell, FREE, now) == Step::Cross
            });
            assert_eq!(crossed, Some(crosses));
        }
    }

    #[test]
    fn the_top_corners_of_each_screen() {
        let all = [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom];
        // A small one, and below it a big one that goes further to the right.
        let screens = [rect(0, 0, 1000, 700), rect(0, 700, 3840, 2160)];
        for (x, y, corners) in [
            (0.0, 0.0, &[Edge::Left, Edge::Top][..]),
            (0.0, 79.9, &[Edge::Left]),
            (0.0, 80.0, &[]),
            (79.9, 0.0, &[Edge::Top]),
            (80.0, 0.0, &[]),
            (919.9, 0.0, &[]),
            (920.0, 0.0, &[Edge::Top]),
            (999.5, 79.0, &[Edge::Right]),
            (1000.0, 79.0, &[]),
            (998.9, 79.0, &[]),
            (1001.0, 79.0, &[]),
            // The big one: a fourteenth of its height.
            (0.0, 853.0, &[Edge::Left]),
            (0.0, 854.0, &[]),
            (3839.0, 853.0, &[Edge::Right]),
            (3839.0, 699.0, &[]),
            (3839.0, 2859.0, &[]),
            (f64::NAN, f64::INFINITY, &[]),
        ] {
            let mut got = all.to_vec();
            got.retain(|edge| in_top_corner(&screens, *edge, x, y));
            assert_eq!(got, corners, "{x}, {y}");
        }
    }

    // cursorlock.js; linux/mesh/test/kvm-lock.test.js "at home: locked, no side is watched" and
    // "driven: locked, the edges are not watched".
    #[test]
    fn cursor_lock_keeps_the_pointer_here() {
        let locked = Held {
            scroll_lock: true,
            ..FREE
        };
        let mut r = rig();
        assert_eq!(r.crosses(0, 1000, locked), None, "at home");
        assert_eq!(r.crosses(1050, 2000, FREE), Some(1200), "unlocked again");
        r.arrived(3000, Some(Edge::Right));
        assert_eq!(r.crosses(3000, 5000, locked), None, "driven");
        assert_eq!(
            r.crosses(5050, 6000, FREE),
            Some(5200),
            "the way back works"
        );
    }

    // screens.c screens_outward().
    #[test]
    fn outward_is_positive_through_the_edge() {
        let through = |dx, dy| EDGES.map(|e| outward(e, dx, dy));
        assert_eq!(through(3.0, 5.0), [-3.0, 3.0, -5.0, 5.0]);
        assert_eq!(through(-3.0, -5.0), [3.0, -3.0, 5.0, -5.0]);
    }

    // screens.c screens_offset(); kvm-geom.js exitPoint and entryPoint (42 % along, clamped before
    // and after).
    #[test]
    fn position_is_a_fraction_on_every_edge() {
        let desktop = rect(100, -50, 1001, 501);
        for (edge, x, y) in [
            (Edge::Left, 100, 160),
            (Edge::Right, 1100, 160),
            (Edge::Top, 520, -50),
            (Edge::Bottom, 520, 450),
        ] {
            assert_eq!(position(desktop, edge, x, y), 0.42, "{edge:?}");
        }
        for edge in EDGES {
            assert_eq!(position(desktop, edge, 100, -50), 0.0, "{edge:?}: first");
            assert_eq!(position(desktop, edge, 1100, 450), 1.0, "{edge:?}: last");
            assert_eq!(position(desktop, edge, -999, -999), 0.0, "{edge:?}: before");
            assert_eq!(position(desktop, edge, 9999, 9999), 1.0, "{edge:?}: after");
            assert_eq!(
                position(rect(0, 0, 1, 1), edge, 0, 0),
                0.0,
                "{edge:?}: 1 px"
            );
            assert_eq!(
                position(rect(0, 0, 0, 0), edge, 0, 0),
                0.0,
                "{edge:?}: empty"
            );
        }
    }

    // kvm-geom.js mapOffset and layout-world.js "Crossing keeps the place along the edge": there
    // and back is the same point.
    #[test]
    fn position_is_the_inverse_of_the_entry_point() {
        let row = [-1920, 0, 1920].map(|x| rect(x, 0, 1920, 1080));
        assert_eq!(desktop(&row), rect(-1920, 0, 5760, 1080));
        for edge in EDGES {
            for want in [0.0, 0.1, 0.42, 0.5, 1.0] {
                let (x, y) = entry_point(&row, edge, want).expect("a point");
                let got = position(desktop(&row), edge, x, y);
                assert!((got - want).abs() < 0.001, "{edge:?} {want}: {got}");
            }
        }
    }

    // screens.c screens_edge_point(): the monitor at that place, else the nearest, the outermost
    // first. Always on an outer edge, else the pointer could not go back.
    #[test]
    fn the_entry_point_is_on_a_monitor() {
        let mac = [rect(0, 0, 1512, 982), rect(1512, 0, 2560, 1440)];
        assert_eq!(entry_point(&mac, Edge::Left, 0.5), Some((0, 720)));
        assert_eq!(entry_point(&mac, Edge::Left, 0.9), Some((1512, 1295)));
        let gap = [rect(0, 0, 100, 100), rect(500, 300, 100, 100)];
        assert_eq!(entry_point(&gap, Edge::Left, 0.3), Some((0, 99)));
        assert_eq!(entry_point(&gap, Edge::Left, 0.7), Some((500, 300)));
        let apart = [rect(0, 0, 100, 100), rect(500, 0, 100, 100)];
        assert_eq!(entry_point(&apart, Edge::Left, 0.0), Some((0, 0)));
        assert_eq!(entry_point(&apart, Edge::Right, 0.0), Some((599, 0)));
        assert_eq!(entry_point(&[], Edge::Left, 0.5), None);
        // What a desktop says is not always true.
        for edge in EDGES {
            for at in [i32::MIN, i32::MAX] {
                let far = [rect(at, 0, 1, 1), rect(0, at, 1, 1)];
                assert!(
                    far.iter()
                        .all(|r| landing_point(&[*r], edge, 0.0).is_some())
                );
            }
        }

        for monitors in [&mac, &gap, &apart] {
            for edge in EDGES {
                for i in 0..=20 {
                    let (x, y) = entry_point(monitors, edge, f64::from(i) / 20.0).expect("point");
                    let on = |r: &ScreenRect| {
                        (r.x..r.x + r.width as i32).contains(&x)
                            && (r.y..r.y + r.height as i32).contains(&y)
                    };
                    assert!(monitors.iter().any(on), "{edge:?} {i}: ({x}, {y})");
                    assert!(outer_edges(monitors, edge).iter().any(on), "{edge:?} {i}");
                }
            }
        }
    }

    // helper-test.js uses one 1920x1080 monitor; kvm-geom.js `pc`.
    #[test]
    fn a_single_monitor_is_outer_all_around() {
        let pc = [rect(0, 0, 1920, 1080)];
        assert_eq!(
            EDGES.map(|e| outer_edges(&pc, e)),
            [
                vec![rect(0, 0, 1, 1080)],
                vec![rect(1919, 0, 1, 1080)],
                vec![rect(0, 0, 1920, 1)],
                vec![rect(0, 1079, 1920, 1)],
            ]
        );
        assert!(outer_edges(&[], Edge::Left).is_empty());
        assert!(outer_edges(&[rect(0, 0, 0, 1080)], Edge::Left).is_empty());
    }

    // layout-world.js: the desk of #225 (three monitors in a row), and "Inner edges don't cross"
    // (two monitors on top of each other).
    #[test]
    fn inner_edges_are_not_outer() {
        let row = [0, 1920, 3840].map(|x| rect(x, 0, 1920, 1080));
        assert_eq!(outer_edges(&row, Edge::Left), [rect(0, 0, 1, 1080)]);
        assert_eq!(outer_edges(&row, Edge::Right), [rect(5759, 0, 1, 1080)]);
        let tops = [0, 1920, 3840].map(|x| rect(x, 0, 1920, 1));
        assert_eq!(outer_edges(&row, Edge::Top), tops);

        let stacked = [rect(0, 0, 1000, 500), rect(0, 500, 1000, 500)];
        assert_eq!(outer_edges(&stacked, Edge::Bottom), [rect(0, 999, 1000, 1)]);
        assert_eq!(outer_edges(&stacked, Edge::Top), [rect(0, 0, 1000, 1)]);
        let sides = [rect(999, 0, 1, 500), rect(999, 500, 1, 500)];
        assert_eq!(outer_edges(&stacked, Edge::Right), sides);
    }

    // kvm-geom.js `mac` (a laptop and a taller monitor to its right, tops aligned): "under the
    // laptop: the monitor", "beside the laptop".
    #[test]
    fn only_the_uncovered_part_of_a_monitor_is_outer() {
        let mac = [rect(0, 0, 1512, 982), rect(1512, 0, 2560, 1440)];
        assert_eq!(
            outer_edges(&mac, Edge::Left),
            [rect(0, 0, 1, 982), rect(1512, 982, 1, 458)]
        );
        assert_eq!(outer_edges(&mac, Edge::Right), [rect(4071, 0, 1, 1440)]);
        assert_eq!(
            outer_edges(&mac, Edge::Bottom),
            [rect(0, 981, 1512, 1), rect(1512, 1439, 2560, 1)]
        );

        // Covered twice: the second neighbour ends inside the first.
        let twice = [
            rect(0, 0, 1000, 500),
            rect(0, 500, 1000, 100),
            rect(200, 500, 100, 50),
        ];
        let below = outer_edges(&twice, Edge::Bottom);
        assert!(below.iter().all(|s| s.y > 499), "{below:?}");

        // Covered in the middle, from a list that is not in order: a piece on each side.
        let tee = [
            rect(0, 0, 1000, 500),
            rect(600, 500, 100, 100),
            rect(300, 500, 200, 100),
        ];
        assert_eq!(
            outer_edges(&tee, Edge::Bottom),
            [
                rect(0, 499, 300, 1),
                rect(500, 499, 100, 1),
                rect(700, 499, 300, 1),
                rect(600, 599, 100, 1),
                rect(300, 599, 200, 1),
            ]
        );
    }

    // screens.c monitor_at() takes the first monitor at a point, so a mirrored one counts once.
    #[test]
    fn mirrored_monitors_count_once() {
        let same = [rect(0, 0, 1920, 1080); 2];
        for edge in EDGES {
            assert_eq!(outer_edges(&same, edge).len(), 1, "{edge:?}");
        }
        let taller = [rect(0, 0, 1920, 1080), rect(0, 0, 1920, 1200)];
        assert_eq!(
            outer_edges(&taller, Edge::Right),
            [rect(1919, 0, 1, 1080), rect(1919, 1080, 1, 120)]
        );
        let smaller = [rect(0, 0, 1280, 720), rect(0, 0, 1920, 1080)];
        assert_eq!(
            outer_edges(&smaller, Edge::Right),
            [rect(1919, 0, 1, 1080)],
            "the smaller picture ends inside the larger one"
        );
    }

    // Screens.swift isOuterEdge().
    #[test]
    fn a_point_is_at_an_edge_only_where_the_desktop_ends() {
        // A large display, and a small one to its left that begins 200 lower.
        let two = [rect(0, 0, 1440, 900), rect(-1000, 200, 1000, 600)];
        let at = |edge, x, y| at_outer_edge(&two, edge, x, y);
        assert_eq!(at(Edge::Left, -1000.0, 200.0), Some(200.0 / 899.0));
        assert_eq!(at(Edge::Left, -999.5, 200.0), Some(200.0 / 899.0));
        assert_eq!(at(Edge::Left, -999.0, 200.0), None, "1 inside");
        assert_eq!(at(Edge::Left, 0.0, 200.0), None, "the small one goes on");
        assert_eq!(at(Edge::Left, 0.0, 799.9), None);
        assert_eq!(at(Edge::Left, 0.0, 199.9), Some(199.0 / 899.0), "above it");
        assert_eq!(at(Edge::Left, 0.0, 800.0), Some(800.0 / 899.0), "below it");
        assert_eq!(at(Edge::Right, 1439.0, 899.0), Some(1.0));
        assert_eq!(at(Edge::Right, -1.0, 500.0), None, "the large one goes on");
        assert_eq!(at(Edge::Top, 0.0, 0.0), Some(1000.0 / 2439.0));
        assert_eq!(at(Edge::Bottom, -1000.0, 799.0), Some(0.0));

        // The small one is unplugged.
        let one = [two[0]];
        let half = Some(500.0 / 899.0);
        assert_eq!(at_outer_edge(&one, Edge::Left, 0.0, 500.0), half);
        assert_eq!(at_outer_edge(&one, Edge::Left, -1000.0, 500.0), None);

        // A gap between two displays ends the desktop, too.
        let gap = [rect(0, 0, 100, 100), rect(150, 0, 100, 100)];
        assert_eq!(at_outer_edge(&gap, Edge::Left, 150.0, 0.0), Some(0.0));

        assert_eq!(at_outer_edge(&[], Edge::Left, 0.0, 0.0), None);
    }
}
