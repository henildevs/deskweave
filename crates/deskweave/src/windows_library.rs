// SPDX-License-Identifier: GPL-3.0-only

//! The libraries of Windows that come with the first use, see `build.rs`: only the icon, the
//! clipboard and being driven need them, and they cost memory.

use std::ffi::CStr;
use std::ptr::null_mut;

use deskweave_core::pipe::wide;
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW, SetDefaultDllDirectories,
};

/// Loads them, before any call into them: a call that finds nothing would end the whole daemon. The flag of
/// the linker that keeps libraries to the folder of Windows does not count for these, so both calls say it.
/// `newest`: functions of the first library that an old Windows lacks.
pub fn has_all(libraries: &[&str], newest: &[&CStr]) -> bool {
    // SAFETY: All texts end with a zero. The libraries are of Windows itself, and stay loaded.
    unsafe {
        // Also for what these load later.
        if SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) == 0 {
            return false;
        }
        let load = |name: &&str| {
            LoadLibraryExW(
                wide(name).as_ptr(),
                null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        let loaded: Vec<_> = libraries.iter().map(load).collect();
        let has = |name: &&CStr| GetProcAddress(loaded[0], name.as_ptr().cast()).is_some();
        loaded.iter().all(|library| !library.is_null()) && newest.iter().all(has)
    }
}
