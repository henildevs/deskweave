// SPDX-License-Identifier: GPL-3.0-only

use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd as _, BorrowedFd, FromRawFd as _, OwnedFd};
use std::ptr::NonNull;

/// Memory that the desktop writes into. It has no name, so nothing stays behind, however this ends. Nobody can make it
/// shorter: who reads what is no longer there is ended by the system.
pub struct Anonymous {
    at: NonNull<libc::c_void>,
    length: usize,
}

impl Anonymous {
    /// With the descriptor for the desktop.
    pub fn new(length: usize) -> io::Result<(OwnedFd, Self)> {
        // SAFETY: the name is a string with a zero at its end.
        let file = unsafe {
            let flags = libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING;
            libc::memfd_create(c"weave".as_ptr(), flags)
        };
        if file < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: it is new, and nobody else has it.
        let file = File::from(unsafe { OwnedFd::from_raw_fd(file) });
        file.set_len(length as u64)?;
        let seals = libc::F_SEAL_SHRINK | libc::F_SEAL_SEAL;
        // SAFETY: it only marks the file, and takes no pointer.
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_ADD_SEALS, seals) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let memory = Self::map(&file, length)?;
        Ok((file.into(), memory))
    }

    /// The first `length` bytes of memory that the desktop has made.
    pub fn of(file: BorrowedFd<'_>, length: usize) -> io::Result<Self> {
        let file = File::from(file.try_clone_to_owned()?);
        // SAFETY: it only reads what is marked, and takes no pointer.
        let seals = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GET_SEALS) };
        if seals < 0 || seals & libc::F_SEAL_SHRINK == 0 {
            return Err(io::Error::other(
                "the desktop could make its memory shorter",
            ));
        }
        if length == 0 || file.metadata()?.len() < length as u64 {
            return Err(io::Error::other(
                "the memory is shorter than the desktop says",
            ));
        }
        Self::map(&file, length)
    }

    fn map(file: &File, length: usize) -> io::Result<Self> {
        // SAFETY: a new place for the file, which has this length and keeps it. We only read there.
        let at = unsafe {
            let (null, read) = (std::ptr::null_mut(), libc::PROT_READ);
            libc::mmap(null, length, read, libc::MAP_SHARED, file.as_raw_fd(), 0)
        };
        let at = NonNull::new(at)
            .filter(|at| at.as_ptr() != libc::MAP_FAILED)
            .ok_or_else(io::Error::last_os_error)?;
        Ok(Self { at, length })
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
        // SAFETY: it was made in `map`, and nobody has a part of it any more.
        unsafe { libc::munmap(self.at.as_ptr(), self.length) };
    }
}

// SAFETY: it is plain memory, which belongs to no thread.
unsafe impl Send for Anonymous {}
// SAFETY: nobody writes there through it.
unsafe impl Sync for Anonymous {}

#[cfg(test)]
mod tests {
    use std::os::fd::AsFd as _;

    use super::*;

    #[test]
    fn nobody_makes_it_shorter() {
        let (file, memory) = Anonymous::new(5000).expect("memory");
        let path = format!("/proc/self/fd/{}", file.as_raw_fd());
        let other = File::options()
            .write(true)
            .open(path)
            .expect("the same file");
        assert!(other.set_len(0).is_err());
        assert!(File::from(file).set_len(4999).is_err());
        // SAFETY: nobody writes there.
        assert_eq!(unsafe { memory.bytes() }, [0; 5000]);
    }

    #[test]
    fn memory_of_somebody_else_has_to_be_as_long_as_he_says_and_stay_so() {
        let (file, _memory) = Anonymous::new(5000).expect("memory");
        assert!(Anonymous::of(file.as_fd(), 5000).is_ok());
        for length in [0, 5001, usize::MAX] {
            assert!(Anonymous::of(file.as_fd(), length).is_err(), "{length}");
        }
        let short = tempfile::tempfile().expect("a file");
        short.set_len(5000).expect("its length");
        assert!(Anonymous::of(short.as_fd(), 5000).is_err());
    }
}
