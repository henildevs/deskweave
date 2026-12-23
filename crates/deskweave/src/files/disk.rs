// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: shared/received.js

//! Every use of the disk by the files feature. A disk can take seconds to answer, so all of it runs
//! in tokio's blocking pool, and never on the daemon's own thread.

use std::ffi::CString;
use std::fs::{self, File, FileTimes, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use log::debug;
use ring::rand::{SecureRandom, SystemRandom};
use tokio::runtime::Handle;
use tokio::sync::{mpsc::Sender, oneshot};

use super::name::numbered;

/// This much of the disk stays free, whatever another device sends.
const RESERVE_BYTES: u64 = 100 * 1024 * 1024;
const RESERVE_FILES: u64 = 10_000;
/// The free space is checked again each time this much was written.
const CHECK_EVERY: u64 = 16 * 1024 * 1024;
const MAX_NUMBER: u32 = 999;
const PART_PREFIX: &str = ".deskweave-";
const PART_SUFFIX: &str = ".part";
const PART_RANDOM_BYTES: usize = 8;
const PART_MAX_AGE: Duration = Duration::from_secs(24 * 3600);

/// What a test can change about the disk.
#[derive(Debug, Default)]
pub struct Fake {
    pub delay: Duration,
    /// Gets smaller with every write.
    pub free_bytes: Option<AtomicU64>,
    pub free_files: Option<u64>,
}

static FAKE: OnceLock<Fake> = OnceLock::new();

impl Fake {
    /// Only for test mode.
    pub fn install_from_env() {
        let number = |name| std::env::var(name).ok()?.parse::<u64>().ok();
        let _ = FAKE.set(Self {
            delay: Duration::from_millis(number("DESKWEAVE_DISK_DELAY_MS").unwrap_or(0)),
            free_bytes: number("DESKWEAVE_DISK_FREE_BYTES").map(AtomicU64::new),
            free_files: number("DESKWEAVE_DISK_FREE_FILES"),
        });
    }
}

fn on_daemon_thread() -> bool {
    std::thread::current().name() == Some("main")
}

/// Every function here that uses the disk starts with this.
pub(super) fn enter() {
    debug_assert!(!on_daemon_thread(), "disk work on the daemon's thread");
    if let Some(fake) = FAKE.get() {
        std::thread::sleep(fake.delay);
    }
}

/// Runs a disk job in the blocking pool. `guard` lives until the job has ended.
pub async fn run<T: Send + 'static>(
    guard: Option<Sender<()>>,
    job: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    let (tx, rx) = oneshot::channel();
    let job = move || {
        let result = job();
        drop(guard);
        let _ = tx.send(result);
    };
    spawn(&Handle::current(), Box::new(job));
    rx.await.unwrap_or_else(|e| Err(io::Error::other(e)))
}

/// Boxed, so that tokio's code is in the program once and not once per kind of job (28 KiB).
pub fn spawn(pool: &Handle, job: Box<dyn FnOnce() + Send>) {
    pool.spawn_blocking(job);
}

/// For drops: they can come from a cancelled task on the daemon's thread, which may not wait for a
/// disk.
fn run_off_daemon_thread(pool: &Handle, job: impl FnOnce() + Send + 'static) {
    if on_daemon_thread() {
        spawn(pool, Box::new(job));
    } else {
        job();
    }
}

/// The folder for received files: the chosen one, or Downloads while that is not there.
pub fn folder(chosen: &str) -> io::Result<PathBuf> {
    enter();
    let path = Path::new(chosen);
    if path.is_absolute() && path.is_dir() {
        return Ok(path.to_owned());
    }
    let home = std::env::var_os("HOME").filter(|home| !home.is_empty());
    let home = PathBuf::from(home.ok_or_else(|| io::Error::other("no home folder"))?);
    Ok(downloads(&home))
}

/// Whether files can be received into `path`: makes one and takes it away again.
pub fn check_folder(path: &Path) -> io::Result<()> {
    enter();
    if !fs::metadata(path)?.is_dir() {
        return Err(ErrorKind::NotADirectory.into());
    }
    let (_file, part) = create_part(path).map_err(|e| match e.kind() {
        // The folder is there, but takes no files: `/proc`.
        ErrorKind::NotFound => ErrorKind::PermissionDenied.into(),
        _ => e,
    })?;
    fs::remove_file(part)
}

#[cfg(target_os = "linux")]
fn downloads(home: &Path) -> PathBuf {
    let config = std::env::var_os("XDG_CONFIG_HOME").filter(|dir| !dir.is_empty());
    let config = config.map_or_else(|| home.join(".config"), PathBuf::from);
    let text = fs::read_to_string(config.join("user-dirs.dirs")).unwrap_or_default();
    xdg_downloads(&text, home).unwrap_or_else(|| home.join("Downloads"))
}

#[cfg(not(target_os = "linux"))]
fn downloads(home: &Path) -> PathBuf {
    home.join("Downloads")
}

/// `XDG_DOWNLOAD_DIR` of a `user-dirs.dirs` file. Its value is absolute or starts with `$HOME/`.
#[cfg(target_os = "linux")]
fn xdg_downloads(text: &str, home: &Path) -> Option<PathBuf> {
    let value = text
        .lines()
        .filter_map(|line| line.trim().strip_prefix("XDG_DOWNLOAD_DIR="))
        .next_back()?;
    let value = value.strip_prefix('"')?.strip_suffix('"')?;
    let dir = match value.strip_prefix("$HOME/") {
        Some(rest) => home.join(rest.trim_start_matches('/')),
        None => PathBuf::from(value),
    };
    // The home folder itself is how the file says "none".
    (dir.is_absolute() && dir.components().ne(home.components())).then_some(dir)
}

/// Checks that `size` more bytes, and one more file, leave the reserve free.
fn check_space(folder: &Path, size: u64) -> io::Result<()> {
    let path = CString::new(folder.as_os_str().as_bytes())?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` ends with a zero byte, and `stat` has room for the result.
    if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `statvfs` returned 0, so it filled `stat`.
    let stat = unsafe { stat.assume_init() };
    // The types differ between systems.
    #[allow(clippy::useless_conversion, clippy::unnecessary_cast)]
    let (blocks, block_size, files, free_files) = (
        stat.f_bavail as u64,
        stat.f_frsize as u64,
        stat.f_files as u64,
        stat.f_favail as u64,
    );
    let fake = FAKE.get();
    let free = fake.and_then(|f| f.free_bytes.as_ref());
    let free = free.map(|bytes| bytes.load(Ordering::Relaxed));
    let free = free.unwrap_or_else(|| blocks.saturating_mul(block_size));
    let fake_files = fake.and_then(|f| f.free_files);
    // Some file systems (btrfs) have no limit, and say 0.
    let free_files = fake_files.or((files != 0).then_some(free_files));
    if has_room(free, free_files, size) {
        Ok(())
    } else {
        Err(io::Error::new(
            ErrorKind::StorageFull,
            "not enough free disk space",
        ))
    }
}

fn has_room(free: u64, free_files: Option<u64>, size: u64) -> bool {
    free.checked_sub(RESERVE_BYTES)
        .is_some_and(|room| room >= size)
        && free_files.is_none_or(|files| files >= RESERVE_FILES)
}

/// Makes a file with our hidden name. It is locked as long as it is open, so that [`sweep`] knows a
/// running transfer from what a crash left behind.
fn create_part(folder: &Path) -> io::Result<(File, PathBuf)> {
    let mut random = [0u8; PART_RANDOM_BYTES];
    let failed = |_| io::Error::other("no random numbers");
    SystemRandom::new().fill(&mut random).map_err(failed)?;
    let random = u64::from_ne_bytes(random);
    let path = folder.join(format!("{PART_PREFIX}{random:016x}{PART_SUFFIX}"));
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    // Not every file system can. There only the age counts.
    let _ = file.try_lock();
    Ok((file, path))
}

/// A file that is still arriving, under a hidden name. Unless it is finished, it is deleted when
/// dropped, by whichever thread that happens on.
pub struct Partial {
    file: Option<File>,
    path: PathBuf,
    folder: PathBuf,
    written: u64,
    pool: Handle,
    guard: Sender<()>,
}

impl Partial {
    /// Checks the free space for `size` bytes and creates the file.
    pub fn create(folder: PathBuf, size: u64, pool: Handle, guard: Sender<()>) -> io::Result<Self> {
        enter();
        fs::create_dir_all(&folder)?; // Downloads may not be there yet
        check_space(&folder, size)?;
        let (file, path) = create_part(&folder)?;
        mark_as_received(&file);
        Ok(Self {
            file: Some(file),
            path,
            folder,
            written: 0,
            pool,
            guard,
        })
    }

    pub fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        enter();
        let checks = self.written / CHECK_EVERY;
        self.written += bytes.len() as u64;
        if let Some(free) = FAKE.get().and_then(|f| f.free_bytes.as_ref()) {
            free.fetch_sub(bytes.len() as u64, Ordering::Relaxed);
        }
        if self.written / CHECK_EVERY != checks {
            check_space(&self.folder, 0)?;
        }
        match &mut self.file {
            Some(file) => file.write_all(bytes),
            None => Err(io::Error::other("already finished")),
        }
    }

    /// Gives the complete file its name, or the next free one. Never replaces anything.
    pub fn finish(mut self, name: &str, modified: Option<SystemTime>) -> io::Result<PathBuf> {
        enter();
        let (dest, _) = claim_name(&self.folder, name)?;
        // The system made `dest` for us, so this replaces only our own empty file.
        if let Err(e) = fs::rename(&self.path, &dest) {
            let _ = fs::remove_file(&dest);
            return Err(e);
        }
        // Not earlier: an old partial file is what the clean-up deletes.
        if let Some(file) = self.file.take() {
            set_modified(&file, modified);
        }
        Ok(dest)
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        let Some(file) = self.file.take() else {
            return;
        };
        let (path, guard) = (std::mem::take(&mut self.path), self.guard.clone());
        run_off_daemon_thread(&self.pool, move || {
            enter();
            drop(file);
            if let Err(e) = fs::remove_file(&path) {
                debug!("files: a partial file could not be deleted: {}", e.kind());
            }
            drop(guard);
        });
    }
}

/// Checks that all of them are files, and returns the sum of their sizes.
pub fn check_files(paths: &[PathBuf]) -> io::Result<u64> {
    enter();
    let mut bytes = 0_u64;
    for path in paths {
        let (kind, problem) = match fs::metadata(path) {
            Ok(meta) if meta.is_file() => {
                bytes = bytes.saturating_add(meta.len());
                continue;
            }
            Ok(meta) if meta.is_dir() => (
                ErrorKind::IsADirectory,
                " is a folder; folders cannot be sent yet".to_owned(),
            ),
            Ok(_) => (ErrorKind::Other, " is not a file".to_owned()),
            Err(e) => (ErrorKind::Other, format!(": {e}")),
        };
        let name = path.file_name().unwrap_or(path.as_os_str());
        let name = name.to_string_lossy();
        return Err(io::Error::new(kind, format!("'{name}'{problem}")));
    }
    Ok(bytes)
}

/// A file that is being sent.
pub struct Source {
    file: Option<File>,
    pub size: u64,
    /// Unix time in ms.
    pub modified: Option<u64>,
    pool: Handle,
    guard: Sender<()>,
}

impl Source {
    pub fn open(path: &Path, pool: Handle, guard: Sender<()>) -> io::Result<Self> {
        enter();
        let only_file = |meta: fs::Metadata| {
            let is_file = meta.is_file().then_some(meta);
            is_file.ok_or_else(|| io::Error::other("this is not a file"))
        };
        // Before opening it, too: that alone can start something, if it is a device.
        only_file(fs::metadata(path)?)?;
        // Does not wait, should there be a named pipe by now.
        let mut options = OpenOptions::new();
        let options = options.read(true).custom_flags(libc::O_NONBLOCK);
        let file = options.open(path)?;
        let meta = only_file(file.metadata()?)?;
        let modified = meta.modified().ok();
        let modified = modified.and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok());
        Ok(Self {
            file: Some(file),
            size: meta.len(),
            modified: modified.and_then(|t| u64::try_from(t.as_millis()).ok()),
            pool,
            guard,
        })
    }

    /// Fills `buffer` with the next bytes, at most `limit`. It is empty at the end of the file.
    pub fn read(&self, buffer: &mut Vec<u8>, limit: u64) -> io::Result<()> {
        enter();
        buffer.clear();
        let limit = limit.min(buffer.capacity() as u64);
        if let Some(file) = &self.file {
            file.take(limit).read_to_end(buffer)?;
        }
        Ok(())
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        let (file, guard) = (self.file.take(), self.guard.clone());
        run_off_daemon_thread(&self.pool, move || {
            enter();
            drop((file, guard));
        });
    }
}

/// Creates an empty file named `name`.
pub fn create_empty(
    folder: &Path,
    name: &str,
    modified: Option<SystemTime>,
) -> io::Result<PathBuf> {
    enter();
    fs::create_dir_all(folder)?;
    check_space(folder, 0)?;
    let (path, file) = claim_name(folder, name)?;
    mark_as_received(&file);
    set_modified(&file, modified);
    Ok(path)
}

/// Creates an empty file with the first free name: `a.txt`, `a 2.txt`, ... The system decides what is
/// free. A link counts as taken, wherever it leads.
fn claim_name(folder: &Path, name: &str) -> io::Result<(PathBuf, File)> {
    for n in 1..=MAX_NUMBER {
        let path = folder.join(numbered(name, n));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        ErrorKind::AlreadyExists,
        "too many files with this name",
    ))
}

fn set_modified(file: &File, modified: Option<SystemTime>) {
    if let Some(time) = modified
        && let Err(e) = file.set_times(FileTimes::new().set_modified(time))
    {
        debug!("files: the time of a file could not be set: {e}");
    }
}

#[cfg(not(target_os = "macos"))]
fn mark_as_received(_file: &File) {}

/// Lets macOS check a received program before it runs, like one from a browser.
#[cfg(target_os = "macos")]
fn mark_as_received(file: &File) {
    use std::os::fd::AsRawFd;
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let value = format!("0081;{:08x};Deskweave;", now.unwrap_or_default().as_secs());
    // SAFETY: the name ends with a zero byte, and `value` lives and has its length during the call.
    let result = unsafe {
        libc::fsetxattr(
            file.as_raw_fd(),
            c"com.apple.quarantine".as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
            0,
        )
    };
    if result != 0 {
        let e = io::Error::last_os_error();
        debug!("files: the quarantine mark could not be set: {e}");
    }
}

/// Deletes partial files that a crash left behind: our own names only, no links, and nobody has them
/// open, or they are a day old.
pub fn sweep(folder: &Path) -> io::Result<()> {
    enter();
    for entry in fs::read_dir(folder)?.flatten() {
        let is_part = entry.file_name().to_str().is_some_and(is_part_name);
        let is_left = |entry: &fs::DirEntry| {
            let meta = entry.metadata().ok()?; // of a link, not of its target
            let age = SystemTime::now().duration_since(meta.modified().ok()?);
            // An empty one may have been made just now, and is not locked yet.
            let is_free = || {
                // Others may write into the folder too: no link by now, and no waiting for a pipe.
                let mut options = OpenOptions::new();
                let options = options
                    .read(true)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
                let file = options.open(entry.path());
                meta.len() > 0 && file.is_ok_and(|file| file.try_lock().is_ok())
            };
            let is_old = age.unwrap_or_default() >= PART_MAX_AGE;
            Some(meta.is_file() && (is_old || is_free()))
        };
        if is_part && is_left(&entry) == Some(true) {
            let _ = fs::remove_file(entry.path());
        }
    }
    Ok(())
}

fn is_part_name(name: &str) -> bool {
    name.strip_prefix(PART_PREFIX)
        .and_then(|rest| rest.strip_suffix(PART_SUFFIX))
        .is_some_and(|random| {
            random.len() == 2 * PART_RANDOM_BYTES
                && random
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_arriving_file_is_not_swept() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (mut file, path) = create_part(tmp.path()).expect("create");
        file.write_all(b"a part").expect("write");
        sweep(tmp.path()).expect("sweep");
        assert!(path.exists());
        drop(file);
        sweep(tmp.path()).expect("sweep");
        assert!(!path.exists());
    }

    #[test]
    fn the_reserve_stays_free() {
        let room = RESERVE_BYTES + 10;
        for (free, files, size, ok) in [
            (room, None, 10, true),
            (room, None, 11, false),
            (RESERVE_BYTES, None, 0, true),
            (RESERVE_BYTES - 1, None, 0, false),
            (0, None, 0, false),
            (u64::MAX, None, u64::MAX, false),
            (room, Some(RESERVE_FILES), 0, true),
            (room, Some(RESERVE_FILES - 1), 0, false),
        ] {
            assert_eq!(has_room(free, files, size), ok, "{free} {files:?} {size}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_downloads_folder_of_the_desktop() {
        let home = Path::new("/home/u");
        for (text, folder) in [
            ("XDG_DOWNLOAD_DIR=\"$HOME/x y\"\n", Some("/home/u/x y")),
            ("# c\n  XDG_DOWNLOAD_DIR=\"/data/in\"", Some("/data/in")),
            ("XDG_DOWNLOAD_DIR=\"$HOME//x\"", Some("/home/u/x")),
            ("XDG_DOWNLOAD_DIR=\"$HOME/\"", None),
            ("XDG_DOWNLOAD_DIR=\"/home/u\"", None),
            ("XDG_DOWNLOAD_DIR=\"$XDG_DATA_HOME/x\"", None),
            ("XDG_DOWNLOAD_DIR=x", None),
            ("#XDG_DOWNLOAD_DIR=\"/data/in\"", None),
            ("XDG_MUSIC_DIR=\"$HOME/m\"", None),
            ("", None),
        ] {
            let folder = folder.map(PathBuf::from);
            assert_eq!(xdg_downloads(text, home), folder, "{text}");
        }
    }

    #[test]
    fn only_our_own_names_are_partial_files() {
        assert!(is_part_name(".deskweave-0123456789abcdef.part"));
        for other in [
            ".deskweave-0123456789ABCDEF.part",
            ".deskweave-0123456789abcde.part",
            ".deskweave-0123456789abcdef0.part",
            "deskweave-0123456789abcdef.part",
            ".deskweave-0123456789abcdef.part.txt",
            ".deskweave-.part",
        ] {
            assert!(!is_part_name(other), "{other}");
        }
    }
}
