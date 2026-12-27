// SPDX-License-Identifier: GPL-3.0-only

// No console on Windows.
#![windows_subsystem = "windows"]

use deskweave_media::{End, View};

/// Only in builds for tests.
#[cfg(debug_assertions)]
mod made_up;

fn main() {
    #[cfg(debug_assertions)]
    if std::env::var_os("MADE_UP").is_some() {
        return made_up::main();
    }
    // From 11c on: the screen. The view comes next.
    deskweave_media::run(|| Err(End::NothingToShow), no_view);
}

fn no_view(view: View) {
    view.mouth.say_end(End::DisplayGone);
}
