// SPDX-License-Identifier: GPL-3.0-only

use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
use std::ptr::NonNull;

/// Memory that the desktop writes into. It has no name, so nothing stays behind, however this ends.
pub struct Anonymous {
    at: NonNull<libc::c_void>,
    length: usize,
}

impl Anonymous {
    /// With the descriptor for the desktop.
    pub fn new(length: usize) -> io::Result<(OwnedFd, Self)> {
        // SAFETY: the name is a string with a zero at its end.
        let file = unsafe { libc::memfd_create(c"weave".as_ptr(), libc::MFD_CLOEXEC) };
        if file < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: it is new, and nobody else has it.
        let file = File::from(unsafe { OwnedFd::from_raw_fd(file) });
        file.set_len(length as u64)?;
        // SAFETY: a new place for all of the file. We only read there.
        let at = unsafe {
            let (null, read) = (std::ptr::null_mut(), libc::PROT_READ);
            libc::mmap(null, length, read, libc::MAP_SHARED, file.as_raw_fd(), 0)
        };
        let at = NonNull::new(at)
            .filter(|at| at.as_ptr() != libc::MAP_FAILED)
            .ok_or_else(io::Error::last_os_error)?;
        Ok((file.into(), Self { at, length }))
    }

    /// # Safety
    /// The desktop must not be asked to write there while somebody has these bytes.
    pub unsafe fn bytes(&self) -> &[u8] {
        // SAFETY: the memory is there as long as `self`, and the caller takes care of the rest.
        unsafe { std::slice::from_raw_parts(self.at.as_ptr().cast(), self.length) }
    }
}

impl Drop for Anonymous {
    fn drop(&mut self) {
        // SAFETY: it was made in `new`, and nobody has a part of it any more.
        unsafe { libc::munmap(self.at.as_ptr(), self.length) };
    }
}

// SAFETY: it is plain memory, which belongs to no thread.
unsafe impl Send for Anonymous {}
