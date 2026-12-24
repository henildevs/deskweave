// SPDX-License-Identifier: GPL-3.0-only

//! What the files feature needs of Windows itself. Folders come with plan 19f2.

use std::convert::Infallible;
use std::fs;
use std::io::{self, ErrorKind};
use std::mem::transmute;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::Weak;
use std::time::{Duration, Instant};

use deskweave_core::pipe::{check, wide};
use log::debug;
use tokio::runtime::Handle;
use tokio::sync::mpsc::Sender;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_OPEN_REPARSE_POINT, GetDiskFreeSpaceExW, MoveFileExW,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::Win32::UI::Shell::{FOLDERID_Downloads, KF_FLAG_DONT_VERIFY};
use windows_sys::core::{GUID, HRESULT, PCSTR, PCWSTR, PWSTR, s, w};

use crate::fsutil::when_free;

/// Opens a link itself, and not what it leads to.
pub const NO_LINK: u32 = FILE_FLAG_OPEN_REPARSE_POINT;

/// A virus scanner can hold a long file that is complete for some seconds. Losing it then would be worse than
/// waiting.
pub const HELD: Duration = Duration::from_secs(5);

/// How Windows gives away a function whose type it does not know.
type Late = unsafe extern "system" fn() -> isize;

/// A function of a library that is loaded only now, and stays: the shell needs 2 MB of memory, and nothing
/// else here needs the shell.
fn late(library: PCWSTR, name: PCSTR) -> io::Result<Late> {
    // SAFETY: Every caller gives two texts that end with a zero. Only the folder of Windows is searched.
    let library = unsafe { LoadLibraryExW(library, null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
    if library.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: As above, and the library is loaded.
    unsafe { GetProcAddress(library, name) }.ok_or_else(io::Error::last_os_error)
}

/// Where this user keeps downloads, also if that was moved. It need not be there.
pub fn downloads() -> io::Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    type Ask = unsafe extern "system" fn(*const GUID, u32, HANDLE, *mut PWSTR) -> HRESULT;
    type Free = unsafe extern "system" fn(PWSTR);
    let ask = late(w!("shell32.dll"), s!("SHGetKnownFolderPath"))?;
    let free = late(w!("ole32.dll"), s!("CoTaskMemFree"))?;
    // SAFETY: These are their types in Microsoft's documentation.
    let (ask, free) = unsafe { (transmute::<Late, Ask>(ask), transmute::<Late, Free>(free)) };
    let mut text = null_mut();
    // SAFETY: `text` takes the address of the answer. No user is given, which means: this one.
    let code = unsafe {
        ask(
            &FOLDERID_Downloads,
            KF_FLAG_DONT_VERIFY as u32,
            null_mut(),
            &raw mut text,
        )
    };
    let path = if code < 0 || text.is_null() {
        Err(io::Error::other(format!(
            "no Downloads folder ({code:#010x})"
        )))
    } else {
        // SAFETY: On success it is a text that ends with a zero, and nothing changes it.
        let text = unsafe {
            let len = (0..).take_while(|n| *text.add(*n) != 0).count();
            std::slice::from_raw_parts(text, len)
        };
        Ok(std::ffi::OsString::from_wide(text).into())
    };
    // SAFETY: Windows made it with this allocator, or it is null, which is fine. It is not used after this.
    unsafe { free(text) };
    path
}

/// The long form, `\\?\...`, for the calls below: without it they take only 260 characters. Some disks do not
/// know it, and there the path stays as it is.
fn long(folder: &Path) -> PathBuf {
    folder.canonicalize().unwrap_or_else(|_| folder.to_owned())
}

/// What this user may still write there.
pub fn free_bytes(folder: &Path) -> io::Result<u64> {
    let folder = wide(long(folder).join("")); // with a `\` at its end, as shares need it
    let mut free = 0;
    // SAFETY: The path ends with a zero, and `free` takes the number. Nobody asks for the other two.
    check(unsafe { GetDiskFreeSpaceExW(folder.as_ptr(), &raw mut free, null_mut(), null_mut()) })?;
    Ok(free)
}

/// Gives a file of ours another name in its folder. Never replaces anything: a taken name is an error.
/// It waits for somebody else until `end`, and only as long as `wanted` still has an owner.
pub fn rename(from: &Path, to: &Path, end: Instant, wanted: &Weak<()>) -> io::Result<()> {
    let folder = long(from.parent().unwrap_or(from));
    let at = |path: &Path| wide(folder.join(path.file_name().unwrap_or_default()));
    let (from, to) = (at(from), at(to));
    when_free(end.saturating_duration_since(Instant::now()), || {
        if wanted.strong_count() == 0 {
            return Err(io::Error::other("cancelled"));
        }
        // SAFETY: Both end with a zero. Without a flag it replaces nothing and copies nothing.
        check(unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) })
    })
}

pub fn remove_file(path: &Path) -> io::Result<()> {
    when_free(HELD, || fs::remove_file(path))
}

/// Says that it comes from the internet, as a browser does: Windows then checks a program before it runs, and
/// Office opens a document protected.
pub fn mark_as_received(path: &Path) {
    let mut mark = path.as_os_str().to_owned();
    mark.push(":Zone.Identifier");
    if let Err(e) = fs::write(mark, "[ZoneTransfer]\r\nZoneId=3\r\n") {
        debug!("files: this disk takes no mark for received files: {e}");
    }
}

fn no_folders<T>() -> io::Result<T> {
    Err(ErrorKind::Unsupported.into()) // nobody asks: `send.rs` and `features.rs` refuse them before
}

/// A folder that is being sent. There is none yet: `Infallible` has no value.
pub struct Walk {
    pub at: PathBuf,
    pub entries: u64,
    pub bytes: u64,
    pub skipped: u64,
    none: Infallible,
}

impl Walk {
    pub fn open(_: &Path, _: &str, _: Handle, _: Sender<()>) -> io::Result<Self> {
        no_folders()
    }

    pub fn count(&mut self) -> io::Result<bool> {
        match self.none {}
    }

    pub fn read(&mut self, _: &mut Vec<u8>) -> io::Result<(u64, bool)> {
        match self.none {}
    }
}

/// A folder that is still arriving. As above.
pub struct Tree(Infallible);

impl Tree {
    pub fn create(
        _: PathBuf,
        _: String,
        _: (u64, u64),
        _: Handle,
        _: Sender<()>,
    ) -> io::Result<Self> {
        no_folders()
    }

    pub fn write(&mut self, _: &mut Vec<u8>) -> io::Result<u64> {
        match self.0 {}
    }

    pub fn is_complete(&self) -> bool {
        match self.0 {}
    }

    pub fn finish(self) -> io::Result<PathBuf> {
        match self.0 {}
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::os::windows::fs::{OpenOptionsExt, symlink_file};
    use std::process::Command;
    use std::sync::Arc;

    use super::super::disk::{self, Partial};
    use super::super::name::clean_name;
    use super::*;

    /// Others may read and write the file meanwhile, but not delete or rename it.
    const NOT_DELETE: u32 = 1 | 2;

    struct Try {
        pool: tokio::runtime::Runtime,
        tmp: tempfile::TempDir,
    }

    impl Try {
        fn new() -> Self {
            let pool = tokio::runtime::Builder::new_current_thread().build();
            Self {
                pool: pool.expect("a pool"),
                tmp: tempfile::tempdir().expect("tempdir"),
            }
        }

        fn at(&self, name: &str) -> PathBuf {
            self.tmp.path().join(name)
        }

        fn partial(&self, folder: &Path) -> Partial {
            let (pool, guard) = (self.pool.handle().clone(), tokio::sync::mpsc::channel(1).0);
            Partial::create(folder.to_owned(), 3, pool, guard).expect("create")
        }

        fn receive(&self, folder: &Path, name: &str) -> io::Result<PathBuf> {
            let mut partial = self.partial(folder);
            partial.write(b"new")?;
            finish(partial, &clean_name(name, false))
        }
    }

    fn finish(partial: Partial, name: &str) -> io::Result<PathBuf> {
        let wanted = Arc::new(());
        partial.finish(name, None, &Arc::downgrade(&wanted))
    }

    fn names(folder: &Path) -> Vec<String> {
        let all = fs::read_dir(folder).expect("read").flatten();
        let mut all: Vec<_> = all
            .map(|e| e.file_name().into_string().expect("unicode"))
            .collect();
        all.sort();
        all
    }

    /// Whatever Windows makes of a name: afterwards it is one more real file in this folder, and complete.
    #[test]
    fn hostile_names_become_files_in_the_folder() {
        let t = Try::new();
        let folder = t.at("in");
        let long = format!("NUL{}x", " ".repeat(300));
        let names_of_devices = "CON con.txt PRN AUX nul NUL.tar.gz COM1 com9.log LPT1 COM\u{b9} \
            LPT\u{b3}.txt CONIN$ conout$";
        let mut hostile: Vec<&str> = names_of_devices.split_whitespace().collect();
        hostile.extend([
            "CON .txt",
            "NUL. .",
            " AUX ",
            "\u{200b}CON",
            "NUL:",
            "a:b",
            "a::$DATA",
            r"..\..\up",
            r"C:\Windows\x",
            r"\\.\COM1",
            r"\\server\share\x",
            "end.",
            "end ",
            "end. . ",
            "a<b>c|d\"e?f*g",
            "tab\tline\n\0",
            "Report\u{202e}fdp.exe",
            "~1",
            "invoice.pdf.lnk",
            "Desktop.INI",
            "...",
            &long,
        ]);
        for (n, name) in hostile.iter().enumerate() {
            let path = t.receive(&folder, name).expect(name);
            assert_eq!(path.parent(), Some(&*folder), "{name:?}");
            let shown = path.file_name().and_then(|name| name.to_str());
            // The system knows it by this very name, so nothing was cut away or made into a device.
            let all = names(&folder);
            assert!(
                all.iter().any(|name| Some(&**name) == shown),
                "{name:?}: {all:?}"
            );
            assert_eq!(all.len(), n + 1, "{name:?}: {all:?}");
            assert_eq!(fs::read(&path).expect(name), b"new");
        }
        assert_eq!(names(t.tmp.path()), ["in"]);
    }

    /// For Windows `A.txt` and `a.TXT` are one name.
    #[test]
    fn nothing_is_replaced_and_no_link_is_followed() {
        let t = Try::new();
        let (folder, outside) = (t.at("in"), t.at("outside"));
        fs::create_dir(&folder).expect("mkdir");
        fs::write(&outside, "theirs").expect("write");
        fs::write(folder.join("Photo.JPG"), "theirs").expect("write");
        fs::write(folder.join("locked"), "theirs").expect("write");
        fs::create_dir(folder.join("folder")).expect("mkdir");
        // For an administrator, as in CI.
        symlink_file(&outside, folder.join("link")).expect("link");
        symlink_file(t.at("nowhere"), folder.join("dangling")).expect("link");
        let mut alone = File::options();
        let locked = alone.read(true).share_mode(0).open(folder.join("locked"));
        for (name, second) in [
            ("photo.jpg", "photo 2.jpg"),
            ("folder", "folder 2"),
            ("link", "link 2"),
            ("dangling", "dangling 2"),
            ("locked", "locked 2"),
        ] {
            assert_eq!(t.receive(&folder, name).expect(name), folder.join(second));
            let empty = disk::create_empty(&folder, name, None).expect(name);
            assert_eq!(empty, folder.join(second.replace(" 2", " 3")));
        }
        drop(locked);
        for kept in [outside, folder.join("Photo.JPG"), folder.join("locked")] {
            assert_eq!(fs::read(&kept).expect("read"), b"theirs", "{kept:?}");
        }
        assert_eq!(names(t.tmp.path()), ["in", "outside"]);
    }

    #[test]
    fn a_long_path_is_no_problem() {
        let t = Try::new();
        let folder = ["f"; 6]
            .map(|part| part.repeat(80))
            .iter()
            .collect::<PathBuf>();
        let folder = t.tmp.path().join(folder);
        let path = t.receive(&folder, &"n".repeat(300)).expect("receive");
        assert!(path.as_os_str().len() > 700);
        assert_eq!(fs::read(&path).expect("read"), b"new");
        let again = t.receive(&folder, &"n".repeat(300)).expect("receive");
        assert!(again != path && names(&folder).len() == 2);
        assert_eq!(fs::read(mark_of(&again)).expect("the mark").len(), 26);
    }

    fn mark_of(path: &Path) -> String {
        format!("{}:Zone.Identifier", path.display())
    }

    /// As a virus scanner or a backup does.
    #[test]
    fn a_file_that_somebody_holds() {
        let t = Try::new();
        let folder = t.at("in");
        let hold = || {
            let name = names(&folder).into_iter().find(|n| n.ends_with(".part"));
            let mut options = File::options();
            options.read(true).share_mode(NOT_DELETE);
            let part = folder.join(name.expect("a partial file"));
            options.open(part).expect("open")
        };
        let partial = t.partial(&folder);
        let held = hold();
        std::thread::scope(|scope| {
            let finish = scope.spawn(|| finish(partial, "a"));
            std::thread::sleep(Duration::from_millis(100));
            drop(held);
            let path = finish.join().expect("no panic").expect("it waits for that");
            assert_eq!(path, folder.join("a"));
        });

        // Once for all names, and not for ever: then it is an error, and what is left is deleted at the next
        // start.
        for taken in ["a 2", "a 3"] {
            fs::write(folder.join(taken), "theirs").expect("write");
        }
        let partial = t.partial(&folder);
        let held = hold();
        let start = Instant::now();
        let e = finish(partial, "a").expect_err("still held");
        assert!(e.to_string().contains("used by another process"), "{e}");
        // Deleting it waits as long again.
        assert!(start.elapsed() < HELD * 3, "{:?}", start.elapsed());
        assert_eq!(names(&folder).len(), 4, "three and what is held");
        drop(held);
        let part = File::options()
            .write(true)
            .open(folder.join(&names(&folder)[0]));
        part.expect("open").set_len(1).expect("not just made");
        disk::sweep(&folder).expect("sweep");
        assert_eq!(names(&folder), ["a", "a 2", "a 3"]);

        // Nobody wants it any more.
        let partial = t.partial(&folder);
        partial
            .finish("b", None, &Weak::new())
            .expect_err("cancelled");
        assert_eq!(names(&folder), ["a", "a 2", "a 3"]);
    }

    /// Something else in the place of the folder would lead the file to somewhere else.
    #[test]
    fn the_folder_cannot_be_swapped_while_a_file_arrives() {
        let t = Try::new();
        let (folder, outside) = (t.at("up").join("in"), t.at("outside"));
        fs::create_dir(&outside).expect("mkdir");
        let partial = t.partial(&folder);
        for (from, to) in [(&folder, t.at("up/away")), (&t.at("up"), t.at("away"))] {
            fs::rename(from, to).expect_err("the folder is in use");
        }
        let mut link = Command::new("cmd");
        let link = link.args(["/c", "mklink", "/J"]).arg(&folder).arg(&outside);
        assert!(!link.output().expect("mklink").status.success());
        assert_eq!(finish(partial, "a").expect("finish"), folder.join("a"));
        assert!(names(&outside).is_empty() && names(&folder) == ["a"]);
        fs::rename(&folder, t.at("up/away")).expect("free again");
    }

    #[test]
    fn a_folder_that_is_gone_is_an_error() {
        let t = Try::new();
        assert!(free_bytes(t.tmp.path()).expect("some") > 0);
        let e = free_bytes(&t.at("gone")).expect_err("gone");
        assert_eq!(e.kind(), ErrorKind::NotFound);
        let mut partial = t.partial(&t.at("in"));
        partial.write(b"new").expect("write");
        // Windows deletes only the name while it is open.
        fs::remove_dir_all(t.at("in")).expect("remove");
        finish(partial, "a").expect_err("gone");
        assert!(names(t.tmp.path()).is_empty());
    }
}
