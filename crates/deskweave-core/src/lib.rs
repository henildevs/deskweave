// SPDX-License-Identifier: GPL-3.0-only

pub mod ipc;
pub mod name;
#[cfg(test)]
mod name_test;
pub mod paths;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
