// SPDX-License-Identifier: GPL-3.0-only

//! An open folder. Everything in it is reached through the open folder and not by its path: a link
//! that takes the place of a subfolder meanwhile would lead a path out of what the user chose.

use std::ffi::{CStr, CString};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::ptr::NonNull;

use libc::c_int;

#[derive(Debug, PartialEq, Eq)]
pub enum Kind {
    /// With its size.
    File(u64),
    Folder,
    /// A link, a pipe, a device ...
    Other,
}

#[derive(Debug)]
pub struct Dir(NonNull<libc::DIR>);

// SAFETY: nothing else has the pointer, and a listing belongs to no thread. Each trip to the pool can
// run on another one, but only one at a time.
unsafe impl Send for Dir {}

impl Dir {
    /// The folder that the user chose. It may be a link.
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut options = OpenOptions::new();
        let options = options.read(true).custom_flags(libc::O_DIRECTORY);
        Self::list(options.open(path)?.into())
    }

    /// A folder in this one, never through a link.
    pub fn child(&self, name: &CStr) -> io::Result<Self> {
        Self::list(self.open_at(name, libc::O_DIRECTORY)?)
    }

    /// A file in this folder, never through a link. Whether it is one has to be asked then. Does not
    /// wait, should it be a pipe by now.
    pub fn file(&self, name: &CStr) -> io::Result<File> {
        Ok(self.open_at(name, libc::O_NONBLOCK)?.into())
    }

    fn open_at(&self, name: &CStr, flags: c_int) -> io::Result<OwnedFd> {
        let flags = flags | libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        // SAFETY: the folder is open, and `name` ends with a zero byte.
        let fd = unsafe { libc::openat(self.fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the system just gave it to us, and to nobody else.
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    fn list(folder: OwnedFd) -> io::Result<Self> {
        // SAFETY: `folder` is open. If this fails it stays ours, and is closed at the end of here.
        let listing = unsafe { libc::fdopendir(folder.as_raw_fd()) };
        let listing = NonNull::new(listing).ok_or_else(io::Error::last_os_error)?;
        let _ = folder.into_raw_fd(); // the listing closes it
        Ok(Self(listing))
    }

    fn fd(&self) -> c_int {
        // SAFETY: the listing is open until this is dropped.
        unsafe { libc::dirfd(self.0.as_ptr()) }
    }

    /// The next name in the listing, without `.` and `..`. `None`: that was all.
    pub fn next(&mut self) -> io::Result<Option<CString>> {
        loop {
            // The end and an error look the same, but only an error sets this.
            // SAFETY: the number belongs to this thread and is always there.
            unsafe { *errno() = 0 };
            // SAFETY: the listing is open, and nobody else reads from it.
            let entry = unsafe { libc::readdir(self.0.as_ptr()) };
            if entry.is_null() {
                let e = io::Error::last_os_error();
                return match e.raw_os_error() {
                    Some(0) => Ok(None),
                    _ => Err(e),
                };
            }
            // SAFETY: the entry stays until the next call, and its name ends with a zero byte. Only
            // the name itself is touched: an entry can be shorter than its type says.
            let name = unsafe { CStr::from_ptr((&raw const (*entry).d_name).cast()) };
            if name != c"." && name != c".." {
                return Ok(Some(name.to_owned()));
            }
        }
    }

    /// What this name is, without opening it. Of a link, not of its target.
    pub fn kind(&self, name: &CStr) -> io::Result<Kind> {
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        let (out, no_link) = (stat.as_mut_ptr(), libc::AT_SYMLINK_NOFOLLOW);
        // SAFETY: the folder is open, `name` ends with a zero byte, and `stat` has room for the result.
        if unsafe { libc::fstatat(self.fd(), name.as_ptr(), out, no_link) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `fstatat` returned 0, so it filled `stat`.
        let stat = unsafe { stat.assume_init() };
        Ok(match stat.st_mode & libc::S_IFMT {
            libc::S_IFREG => Kind::File(u64::try_from(stat.st_size).unwrap_or(0)),
            libc::S_IFDIR => Kind::Folder,
            _ => Kind::Other,
        })
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        // SAFETY: it is open, and nobody can use it after this.
        unsafe { libc::closedir(self.0.as_ptr()) };
    }
}

fn errno() -> *mut c_int {
    // SAFETY: it needs nothing.
    #[cfg(target_os = "linux")]
    return unsafe { libc::__errno_location() };
    // SAFETY: it needs nothing.
    #[cfg(target_os = "macos")]
    return unsafe { libc::__error() };
}

/// Not with the program `mkfifo`: until a new program runs, it holds the locks of all other tests.
#[cfg(test)]
pub fn make_pipe(path: &Path) {
    let path = CString::new(path.as_os_str().as_encoded_bytes()).expect("no zero byte");
    // SAFETY: `path` ends with a zero byte.
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_folder_and_what_is_in_it() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let at = |name: &str| tmp.path().join(name);
        fs::create_dir(at("sub")).expect("mkdir");
        fs::write(at("sub/deep"), b"1").expect("write");
        fs::write(at(".file"), b"123").expect("write");
        symlink("/etc", at("link")).expect("link");
        symlink(at(".file"), at("link to a file")).expect("link");
        make_pipe(&at("pipe"));

        let mut dir = Dir::open(tmp.path()).expect("open");
        let mut all = Vec::new();
        while let Some(name) = dir.next().expect("next") {
            let kind = dir.kind(&name).expect("kind");
            all.push((name.into_string().expect("utf-8"), kind));
        }
        all.sort_by(|a, b| a.0.cmp(&b.0));
        let expected = [
            (".file", Kind::File(3)),
            ("link", Kind::Other),
            ("link to a file", Kind::Other),
            ("pipe", Kind::Other),
            ("sub", Kind::Folder),
        ];
        assert_eq!(all, expected.map(|(name, kind)| (name.to_owned(), kind)));

        let mut sub = dir.child(c"sub").expect("open");
        assert_eq!(sub.next().expect("next").as_deref(), Some(c"deep"));
        assert_eq!(sub.next().expect("the end"), None);
        for link in [c"link", c"link to a file"] {
            assert!(dir.child(link).is_err() && dir.file(link).is_err());
        }
        let raw = |e: io::Error| e.raw_os_error();
        let not_a_folder = dir.child(c".file").expect_err("a file");
        assert_eq!(raw(not_a_folder), Some(libc::ENOTDIR));
        let gone = dir.file(c"gone").expect_err("gone");
        assert_eq!(raw(gone), Some(libc::ENOENT));
        let pipe = dir.file(c"pipe").expect("does not wait");
        assert!(!pipe.metadata().expect("metadata").is_file());

        // The chosen one may be a link.
        symlink(at("sub"), at("chosen")).expect("link");
        assert!(Dir::open(&at("chosen")).is_ok());
        assert!(Dir::open(&at(".file")).is_err());
    }
}
