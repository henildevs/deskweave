// SPDX-License-Identifier: GPL-3.0-only

//! What the tests tell a program by its environment. It goes through here, but for the made-up screen of deskweave-media,
//! which is a file that a release does not compile. A release has none of it, not even the names: `scripts/shipped.py`
//! looks for them.

use std::str::FromStr;

/// Is this a build for tests?
pub const HERE: bool = cfg!(debug_assertions);

/// A program with this text is not for people, whatever its folder is called: `scripts/shipped.py` finds it.
#[inline(always)]
pub(crate) fn sign() {
    if HERE {
        std::hint::black_box("DESKWEAVE_BUILT_FOR_TESTS");
    }
}

#[inline(always)]
pub fn var(name: &str) -> Option<String> {
    if HERE { std::env::var(name).ok() } else { None }
}

/// An empty one is none.
#[inline(always)]
pub fn number<T: FromStr>(name: &str) -> Result<Option<T>, String> {
    let Some(value) = var(name).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let number = value
        .parse()
        .map_err(|_| format!("invalid {name}: {value}"))?;
    Ok(Some(number))
}

#[inline(always)]
pub fn is_on() -> bool {
    var("DESKWEAVE_TEST_MODE").as_deref() == Some("1")
}
