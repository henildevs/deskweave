// SPDX-License-Identifier: GPL-3.0-only

//! The icon in the menu bar of a Mac. Only the daemon starts it (`mac_icon.rs`). On other systems it does nothing, and
//! is in none of their packages.

#[cfg(all(target_os = "macos", feature = "icon"))]
use deskweave::mac_panel::run;
#[cfg(not(all(target_os = "macos", feature = "icon")))]
fn run() {}

fn main() {
    deskweave_core::starts();
    // After an update the old daemon still runs, and must not talk to a new icon.
    if std::env::args().nth(1).as_deref() == Some(deskweave_core::VERSION) {
        run();
    } else {
        eprintln!("only deskweaved starts this program, one of the same version");
    }
}
