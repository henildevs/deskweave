// SPDX-License-Identifier: GPL-3.0-only

#![cfg_attr(not(test), warn(clippy::too_many_lines))]

pub mod ipc;
pub mod name;
#[cfg(test)]
mod name_test;
pub mod paths;
#[cfg(windows)]
pub mod pipe;
pub mod screen_line;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The first call of each program. What the linker is told counts only for the libraries that a program names, and this
/// for all that come later.
#[cfg(windows)]
pub fn load_only_from_windows() {
    use windows_sys::Win32::System::LibraryLoader::{
        LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
    };
    // SAFETY: only a number goes in. It cannot fail with this one since Windows 8.
    unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
}
