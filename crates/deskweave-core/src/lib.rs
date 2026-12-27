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
