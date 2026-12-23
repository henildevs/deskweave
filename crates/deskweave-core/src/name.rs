// SPDX-License-Identifier: GPL-3.0-only
//! The name that people see. It stands only here, and `scripts/mac-app.sh` reads it here, too.
//! Technical names (commands, packages, folders, the ID of the app, packets) stay `deskweave`.

/// A macro, so that `concat!` can build sentences with it.
#[macro_export]
macro_rules! name {
    () => {
        "Weave"
    };
}

/// What people saw before. Older versions on other computers still say it.
pub const OLD_NAME: &str = "Deskweave";
