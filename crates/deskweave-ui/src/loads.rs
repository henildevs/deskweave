// SPDX-License-Identifier: GPL-3.0-only
//! Files on their way: how far they are, as it is drawn. The service says it four times a second, and the edge
//! follows softly. A timer runs only while there is a step to draw.

use crate::{App, Loom, Now};
use slint::winit_030::{WinitWindowAccessor, winit::window::Window};
use slint::{ComponentHandle, Timer, TimerMode};
use std::cell::Cell;
use std::time::Duration;

/// At most five steps a second. Each one wakes the app three times on Linux, and a Mac draws the whole app for it.
const PACE: Duration = Duration::from_millis(200);
/// Of what is missing, this part comes with each step.
const FOLLOWS: f32 = 0.5;
/// So many steps are there in all: about one for each pixel of a screen on the map.
const STEPS: f32 = 160.0;
/// The same where the system says that nothing should move.
const CALM: f32 = 10.0;

thread_local! {
    static TIMER: Timer = Timer::default();
    /// Where the files are, and where the edge is. `None`: nothing is on its way.
    static AT: Cell<Option<(f32, f32)>> = const { Cell::new(None) };
    static IS_COVERED: Cell<bool> = const { Cell::new(false) };
}

fn draw(app: &App, part: f32, steps: f32) {
    // The same once more draws nothing.
    app.global::<Now>().set_part((part * steps).floor() / steps);
}

/// `part`: so much is there. `alone`: nothing else in the app moves.
pub fn go(app: &App, part: Option<f32>, alone: bool) {
    let was = AT.get();
    AT.set(part.map(|part| (part, was.map_or(part, |was| was.1))));
    let Some(part) = part else {
        return TIMER.with(Timer::stop);
    };
    if IS_COVERED.get() || is_minimized(app) {
        // Nothing of it is drawn, so the next one is drawn at once.
        AT.set(Some((part, f32::MAX)));
        return TIMER.with(Timer::stop);
    }
    let is_calm = app.global::<Loom>().get_calm();
    // Backwards: these are others.
    if is_calm || !alone || was.is_none_or(|was| part < was.1) {
        TIMER.with(Timer::stop);
        AT.set(Some((part, part)));
        return draw(app, part, if is_calm { CALM } else { STEPS });
    }
    let app = app.as_weak();
    TIMER.with(|timer| {
        if !timer.running() && is_behind() {
            timer.start(TimerMode::Repeated, PACE, move || {
                // Not whether it is minimized: that is asked four times a second with what the service says.
                if !app.upgrade().is_some_and(|app| step(&app)) {
                    TIMER.with(Timer::stop);
                }
            });
        }
    });
}

/// Slint itself knows only what the app has asked for, not what the desktop did.
fn is_minimized(app: &App) -> bool {
    let is = |window: &Window| window.is_minimized() == Some(true);
    let window = app.window();
    // The tests have no desktop to ask.
    window
        .with_winit_window(is)
        .unwrap_or_else(|| window.is_minimized())
}

/// Whether there is a step to draw.
fn is_behind() -> bool {
    let step = |part: f32| (part * STEPS).floor();
    AT.get().is_some_and(|(to, at)| step(to) > step(at))
}

/// Whether one more follows.
fn step(app: &App) -> bool {
    let Some((to, at)) = AT.get() else {
        return false;
    };
    let mut next = at + (to - at) * FOLLOWS;
    if to - next < 0.5 / STEPS {
        next = to;
    }
    AT.set(Some((to, next)));
    draw(app, next, STEPS);
    is_behind()
}

/// The system says that nobody can see the app, or can again.
pub fn cover(app: &App, is_covered: bool) {
    IS_COVERED.set(is_covered);
    if is_covered {
        TIMER.with(Timer::stop);
    } else if let Some((to, _)) = AT.take() {
        go(app, Some(to), true); // at once, not from where it was
    }
}
