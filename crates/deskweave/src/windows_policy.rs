// SPDX-License-Identifier: GPL-3.0-only

//! The administrator's policy on Windows: the list `Off` in a key of the registry that only
//! administrators can write to. It fails closed, like the file of the other systems.

use std::ptr::null_mut;

use deskweave_core::pipe::wide;
use log::error;
use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, RRF_RT_REG_MULTI_SZ, RegGetValueW,
};

use crate::features::Policy;

const KEY: &str = r"SOFTWARE\Policies\Deskweave";
const MAX_LEN: usize = 32 * 1024;

pub fn load() -> Policy {
    read(HKEY_LOCAL_MACHINE, KEY).unwrap_or_else(|code| {
        error!(r"every feature is off: the policy HKLM\{KEY} cannot be read, error {code}");
        Policy::AllOff
    })
}

/// The error is the number that Windows gives.
fn read(root: HKEY, key: &str) -> Result<Policy, u32> {
    let mut text = vec![0u16; MAX_LEN];
    let mut length = size_of_val(&text[..]) as u32;
    // SAFETY: Both names end with a zero; `length` is the size of the buffer in bytes.
    let code = unsafe {
        RegGetValueW(
            root,
            wide(key).as_ptr(),
            wide("Off").as_ptr(),
            RRF_RT_REG_MULTI_SZ,
            null_mut(),
            text.as_mut_ptr().cast(),
            &raw mut length,
        )
    };
    match code {
        ERROR_SUCCESS => {}
        ERROR_FILE_NOT_FOUND => return Ok(Policy::None),
        code => return Err(code),
    }
    text.truncate(length as usize / 2);
    let text = String::from_utf16(&text).map_err(|_| code)?;
    let ids = text.split('\0').filter(|id| !id.is_empty());
    Ok(Policy::Off(ids.map(str::to_owned).collect()))
}
