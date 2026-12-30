// SPDX-License-Identifier: GPL-3.0-only

// No console on Windows.
#![windows_subsystem = "windows"]

/// Only in builds for tests.
#[cfg(debug_assertions)]
mod made_up;

fn main() {
    deskweave_core::starts();
    #[cfg(target_os = "linux")]
    if deskweave_media::asks() {
        return;
    }
    #[cfg(debug_assertions)]
    if deskweave_core::test_env::var("MADE_UP").is_some() {
        return made_up::main();
    }
    deskweave_media::run(deskweave_media::prepare, deskweave_media::view);
}
