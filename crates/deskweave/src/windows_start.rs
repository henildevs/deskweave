// SPDX-License-Identifier: GPL-3.0-only

//! Starts a program. `std::process::Command` does this, too, but makes the daemon 55 KB larger.

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::null;

use deskweave_core::pipe::wide;
use windows_sys::Win32::Foundation::WAIT_TIMEOUT;
use windows_sys::Win32::System::Threading::{
    CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW, WaitForSingleObject,
};

pub struct Program(OwnedHandle);

impl Program {
    /// It gets none of our open files, and works in its own folder: ours could be one that is wanted back.
    pub fn start(path: &Path) -> io::Result<Self> {
        let (file, mut line) = (wide(path), wide(format!("\"{}\"", path.display())));
        let folder = wide(path.parent().unwrap_or(path));
        let info = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            ..STARTUPINFOW::default()
        };
        let mut started = PROCESS_INFORMATION::default();
        // SAFETY: All texts end with a zero, and Windows may write into `line`. `info` has its size.
        // Both handles are new and ours alone.
        unsafe {
            let is_started = CreateProcessW(
                file.as_ptr(),
                line.as_mut_ptr(),
                null(),
                null(),
                0,
                0,
                null(),
                folder.as_ptr(),
                &raw const info,
                &raw mut started,
            );
            if is_started == 0 {
                return Err(io::Error::last_os_error());
            }
            drop(OwnedHandle::from_raw_handle(started.hThread));
            Ok(Self(OwnedHandle::from_raw_handle(started.hProcess)))
        }
    }

    pub fn runs(&self) -> bool {
        // SAFETY: The handle is open, and it does not wait.
        unsafe { WaitForSingleObject(self.0.as_raw_handle(), 0) == WAIT_TIMEOUT }
    }
}
