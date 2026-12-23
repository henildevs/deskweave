// SPDX-License-Identifier: GPL-3.0-only

//! Open folders. Everything in them is reached through the open folder and not by its path: a link that
//! takes the place of a folder meanwhile would lead a path to somewhere else.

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

    /// The listing of an open folder, from its beginning.
    pub fn of(folder: &File) -> io::Result<Self> {
        Self::list(open_at(folder.as_raw_fd(), c".", libc::O_DIRECTORY)?)
    }

    /// A folder in this one, never through a link.
    pub fn child(&self, name: &CStr) -> io::Result<Self> {
        Self::list(open_at(self.fd(), name, libc::O_DIRECTORY)?)
    }

    /// A file in this folder, never through a link. Whether it is one has to be asked then. Does not
    /// wait, should it be a pipe by now.
    pub fn file(&self, name: &CStr) -> io::Result<File> {
        Ok(open_at(self.fd(), name, libc::O_NONBLOCK)?.into())
    }

    /// Deletes all that is in it, but not what has the name `keep`, and follows no link.
    pub fn clear(&mut self, keep: &CStr) -> io::Result<()> {
        while let Some(name) = self.next()? {
            if *name == *keep {
                continue;
            }
            let is_folder = self.kind(&name)? == Kind::Folder;
            if is_folder {
                self.child(&name)?.clear(c"")?;
            }
            remove_at(self.fd(), &name, is_folder)?;
        }
        Ok(())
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
                    // A Mac may say the second one if the folder was deleted meanwhile.
                    Some(0 | libc::ENOENT) => Ok(None),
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

/// Opens a folder, but not if the name is a link.
pub fn open_folder(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    let options = options.read(true);
    options
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
}

/// Makes a new folder in this one, and opens it.
pub fn make_folder(folder: &File, name: &CStr) -> io::Result<File> {
    let fd = folder.as_raw_fd();
    // SAFETY: the folder is open, and `name` ends with a zero byte.
    if unsafe { libc::mkdirat(fd, name.as_ptr(), 0o777) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(open_at(fd, name, libc::O_DIRECTORY)?.into())
}

/// Makes a new file in this folder. A link is not followed, wherever it leads: the name is taken.
pub fn make_file(folder: &File, name: &CStr) -> io::Result<File> {
    let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL;
    Ok(open_at(folder.as_raw_fd(), name, flags)?.into())
}

/// Deletes a file, or an empty folder, in this folder.
pub fn remove(folder: &File, name: &CStr, is_folder: bool) -> io::Result<()> {
    remove_at(folder.as_raw_fd(), name, is_folder)
}

fn remove_at(folder: c_int, name: &CStr, is_folder: bool) -> io::Result<()> {
    let flags = if is_folder { libc::AT_REMOVEDIR } else { 0 };
    // SAFETY: the folder is open, and `name` ends with a zero byte.
    if unsafe { libc::unlinkat(folder, name.as_ptr(), flags) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Without a flag for writing it is opened for reading.
fn open_at(folder: c_int, name: &CStr, flags: c_int) -> io::Result<OwnedFd> {
    let flags = flags | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: the folder is open, and `name` ends with a zero byte. The mode counts only for a new file.
    let fd = unsafe { libc::openat(folder, name.as_ptr(), flags, 0o666 as libc::c_uint) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the system just gave it to us, and to nobody else.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// The user that this program runs as.
pub fn this_user() -> u32 {
    // SAFETY: it has no arguments and cannot fail.
    unsafe { libc::geteuid() }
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

        // An error in the middle is not the end: the folder would arrive short.
        #[cfg(target_os = "linux")]
        {
            let broken = File::open(at(".file")).expect("open");
            let mut dir = Dir::open(tmp.path()).expect("open");
            // SAFETY: both are open, and the listing goes on owning its number.
            assert!(unsafe { libc::dup2(broken.as_raw_fd(), dir.fd()) } >= 0);
            assert_eq!(raw(dir.next().expect_err("no folder")), Some(libc::ENOTDIR));
        }

        // The chosen one may be a link.
        symlink(at("sub"), at("chosen")).expect("link");
        assert!(Dir::open(&at("chosen")).is_ok());
        assert!(Dir::open(&at(".file")).is_err());
    }
}
