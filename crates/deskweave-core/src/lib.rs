// SPDX-License-Identifier: GPL-3.0-only

#![cfg_attr(not(test), warn(clippy::too_many_lines))]

#[cfg(all(target_os = "linux", feature = "dbus"))]
pub mod dbus;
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

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
