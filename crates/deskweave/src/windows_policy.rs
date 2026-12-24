// SPDX-License-Identifier: GPL-3.0-only

//! The administrator's policy on Windows: the list `Off` in a key of the registry that only
//! administrators can write to. It fails closed, like the file of the other systems: anything in the
//! key that is not understood locks every feature.

use std::ptr::{null, null_mut};

use deskweave_core::pipe::wide;
use log::error;
use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_MULTI_SZ, RegCloseKey, RegGetValueW,
    RegOpenKeyExW, RegQueryInfoKeyW,
};

use crate::features::Policy;

// Large and small letters are the same there.
const KEY: &str = r"SOFTWARE\Policies\deskweave";
const MAX_LEN: usize = 32 * 1024;

pub fn load() -> Policy {
    read(HKEY_LOCAL_MACHINE, KEY).unwrap_or_else(|reason| {
        error!(r"every feature is off: the policy HKLM\{KEY} {reason}");
        Policy::AllOff
    })
}

fn read(root: HKEY, name: &str) -> Result<Policy, String> {
    let mut key = null_mut();
    // SAFETY: The name ends with a zero, and `key` takes the new handle.
    match unsafe { RegOpenKeyExW(root, wide(name).as_ptr(), 0, KEY_READ, &raw mut key) } {
        ERROR_SUCCESS => {}
        ERROR_FILE_NOT_FOUND => return Ok(Policy::None),
        code => return Err(format!("cannot be opened: error {code}")),
    }
    let policy = read_open(key);
    // SAFETY: The handle is ours and closed once.
    unsafe { RegCloseKey(key) };
    policy
}

fn read_open(key: HKEY) -> Result<Policy, String> {
    let (mut keys, mut values) = (0, 0);
    // SAFETY: The key is open; Windows leaves out what is null.
    #[rustfmt::skip]
    let code = unsafe {
        RegQueryInfoKeyW(
            key, null_mut(), null_mut(), null(), &raw mut keys, null_mut(), null_mut(),
            &raw mut values, null_mut(), null_mut(), null_mut(), null_mut(),
        )
    };
    match (code, keys, values) {
        (ERROR_SUCCESS, 1.., _) => return Err("has a key in it".to_owned()), // `Off` made as a key?
        (ERROR_SUCCESS, 0, 0) => return Ok(Policy::None), // what an administrator's tool leaves behind
        (ERROR_SUCCESS, 0, 1) => {}
        (ERROR_SUCCESS, 0, _) => return Err("has more values than Off".to_owned()),
        (code, ..) => return Err(format!("cannot be read: error {code}")),
    }
    let mut text = vec![0u16; MAX_LEN];
    let mut length = size_of_val(&text[..]) as u32;
    // SAFETY: The name ends with a zero; `length` is the size of the buffer in bytes.
    let code = unsafe {
        RegGetValueW(
            key,
            null(),
            wide("Off").as_ptr(),
            RRF_RT_REG_MULTI_SZ,
            null_mut(),
            text.as_mut_ptr().cast(),
            &raw mut length,
        )
    };
    if code != ERROR_SUCCESS {
        return Err(format!("has no list Off that can be read: error {code}"));
    }
    text.truncate(length as usize / 2);
    let text = String::from_utf16(&text).map_err(|_| "is not text")?;
    let ids = text.split('\0').filter(|id| !id.is_empty());
    Ok(Policy::Off(ids.map(str::to_owned).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use windows_sys::Win32::System::Registry::HKEY_CURRENT_USER;

    #[test]
    fn only_what_is_understood_counts() {
        let key = format!(r"Software\deskweave-test-{}", std::process::id());
        let reg = |args: &[&str]| {
            let mut command = Command::new("reg");
            command.args(args).args(["/f"]);
            assert!(command.status().expect("reg").success(), "{args:?}");
        };
        let full = format!(r"HKCU\{key}");
        let look = || read(HKEY_CURRENT_USER, &key);
        assert!(matches!(look(), Ok(Policy::None)), "no key");

        let list = [
            "add",
            &full,
            "/v",
            "Off",
            "/t",
            "REG_MULTI_SZ",
            "/d",
            r"kvm-send\0clipboard",
        ];
        reg(&list);
        let Ok(Policy::Off(ids)) = look() else {
            panic!("a list")
        };
        assert_eq!(ids, ["kvm-send", "clipboard"]);

        reg(&["add", &full, "/v", "Of", "/t", "REG_SZ", "/d", "x"]);
        assert!(look().is_err(), "a value more");
        reg(&["delete", &full, "/v", "Off"]);
        assert!(look().is_err(), "a typing mistake");
        reg(&["delete", &full, "/v", "Of"]);
        assert!(matches!(look(), Ok(Policy::None)), "an empty key");
        let below = format!(r"{full}\Off");
        reg(&["add", &below]);
        assert!(look().is_err(), "a key and no list");
        reg(&["delete", &below]);
        reg(&["add", &full, "/v", "Off", "/t", "REG_SZ", "/d", "clipboard"]);
        assert!(look().is_err(), "text and no list");
        let long = "x".repeat(8000);
        reg(&["add", &full, "/v", "Off", "/t", "REG_MULTI_SZ", "/d", &long]);
        assert!(look().is_ok(), "long");
        reg(&["delete", &full]);
        assert!(matches!(look(), Ok(Policy::None)), "gone again");
    }
}
