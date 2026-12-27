// SPDX-License-Identifier: GPL-3.0-only

//! `json!` as in `serde_json`, which writes the whole way into a map into the program for each field. Here that is one
//! function for all. What is in an object is a value: an object in an object needs a `json!` of its own.

use serde::Serialize;
use serde_json::Value;

#[inline(never)]
pub fn value<T: Serialize>(from: &T) -> Value {
    // An empty `{}` in a `json!` is a block for Rust, and would be null.
    const { assert!(size_of::<T>() > 0, "nothing is in it") };
    serde_json::to_value(from).expect("each key is text")
}

#[inline(never)]
pub fn object(fields: &mut [(&str, Value)]) -> Value {
    let fields = fields.iter_mut();
    fields
        .map(|(key, value)| ((*key).to_owned(), value.take()))
        .collect()
}

macro_rules! json {
    ({ $($key:tt : $value:expr),* $(,)? }) => {
        $crate::json::object(&mut [$(($key, $crate::json::value(&$value))),*])
    };
    ($value:expr) => { $crate::json::value(&$value) };
}
pub(crate) use json;
