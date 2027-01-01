// SPDX-License-Identifier: GPL-3.0-only

#![cfg_attr(not(test), warn(clippy::too_many_lines))]

#[cfg(all(target_os = "linux", feature = "bus"))]
pub mod bus;
pub mod clock;
#[cfg(all(target_os = "linux", feature = "dbus"))]
pub mod dbus;
// The tests of the service run those of this, too.
#[cfg(all(
    target_os = "linux",
    any(feature = "dbus-thread", all(test, feature = "bus"))
))]
pub mod dbus_thread;
pub mod ipc;
pub mod name;
#[cfg(test)]
mod name_test;
pub mod paths;
#[cfg(windows)]
pub mod pipe;
#[cfg(all(target_os = "linux", feature = "dbus"))]
pub mod portal;
pub mod screen_line;
pub mod test_env;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The first call of each program.
pub fn starts() {
    test_env::sign();
    #[cfg(windows)]
    load_only_from_windows();
}

/// What the linker is told counts only for the libraries that a program names, and this for all that come later.
#[cfg(windows)]
fn load_only_from_windows() {
    use windows_sys::Win32::System::LibraryLoader::{
        LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
    };
    // SAFETY: only a number goes in. It cannot fail with this one since Windows 8.
    unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
}
