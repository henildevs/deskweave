// SPDX-License-Identifier: GPL-3.0-only

//! The libraries of Windows that come with the first use, see `build.rs`: only the icon, the clipboard and being
//! driven need them, and they cost memory. And the window that each of these has.

use std::ffi::CStr;
use std::ptr::{null, null_mut};

use deskweave_core::pipe::wide;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, RegisterClassW, WNDCLASSW, WNDPROC,
};
use windows_sys::core::PCWSTR;

/// Loads them, before any call into them: a call that finds nothing would end the whole daemon. The flag of
/// the linker that keeps libraries to the folder of Windows does not count for these, so the call says it.
/// `newest`: functions of the first library that an old Windows lacks.
pub fn has_all(libraries: &[&str], newest: &[&CStr]) -> bool {
    // SAFETY: All texts end with a zero. The libraries are of Windows itself, and stay loaded.
    unsafe {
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

/// A window of this thread that nobody sees, for the messages to `on_message`. Null if Windows makes none.
/// `parent`: `HWND_MESSAGE` for one that gets only what is sent to it.
///
/// # Safety
/// Both texts end with a zero, if they are not null, and `on_message` is right for each message to a window of this class.
pub unsafe fn hidden_window(
    class: PCWSTR,
    title: PCWSTR,
    parent: HWND,
    on_message: WNDPROC,
) -> HWND {
    // SAFETY: The caller says so, and Windows copies the texts.
    unsafe {
        let program = GetModuleHandleW(null());
        // The second time it is there already, and Windows refuses it.
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: on_message,
            hInstance: program,
            lpszClassName: class,
            ..WNDCLASSW::default()
        });
        CreateWindowExW(
            0,
            class,
            title,
            0,
            0,
            0,
            0,
            0,
            parent,
            null_mut(),
            program,
            null(),
        )
    }
}
