// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: shared/received.js

//! Every use of the disk by the files feature. A disk can take seconds to answer, so all of it runs
//! in tokio's blocking pool, and never on the daemon's own thread.

use std::ffi::{CStr, CString};
#[cfg(unix)]
use std::fs::DirBuilder;
use std::fs::{self, File, FileTimes, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, Write};
#[cfg(unix)]
use std::os::unix::{
    ffi::OsStrExt,
    fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
};
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime};

use log::debug;
use ring::rand::{SecureRandom, SystemRandom};
use tokio::runtime::Handle;
use tokio::sync::{mpsc::Sender, oneshot};

use super::dir::{self, Dir};
use super::folder::{self, MAX_BYTES, MAX_DEPTH, MAX_ENTRIES, MAX_RECORD, Reader, Record, too_big};
use super::name::{clean_name, numbered};
#[cfg(windows)]
use super::windows;
use crate::fsutil::wait_at;
#[cfg(windows)]
use crate::fsutil::when_free;
use crate::memory::release_memory;
use deskweave_core::test_env;

/// This much of the disk stays free, whatever another device sends.
const RESERVE_BYTES: u64 = 100 * 1024 * 1024;
const RESERVE_FILES: u64 = 10_000;
/// The free space is checked again each time this much was written.
const CHECK_EVERY: u64 = 16 * 1024 * 1024;
/// And after so many files and folders of one folder.
const CHECK_EVERY_ENTRIES: u64 = 1000;
/// So many files and folders of one folder are handled in one job. So a cancel, or turning off, never
/// waits long for a slow disk.
const TRIP: usize = 256;
/// Or for so long, if the disk is even slower. The other side gives up after 30 s without a byte, and
/// turning the feature off waits only 2 s.
const TRIP_TIME: Duration = Duration::from_millis(500);
const MAX_NUMBER: u32 = 999;
/// The longest path, in bytes.
#[cfg(unix)]
const MAX_PATH: usize = libc::PATH_MAX as usize;
/// Windows counts numbers of 16 bits, never more than there are bytes.
/// <https://learn.microsoft.com/en-us/windows/win32/fileio/maximum-file-path-limitation>
#[cfg(windows)]
const MAX_PATH: usize = 32_767;
const PART_PREFIX: &str = ".deskweave-";
const PART_SUFFIX: &str = ".part";
const PART_RANDOM_BYTES: usize = 8;
const PART_MAX_AGE: Duration = Duration::from_secs(24 * 3600);
/// An empty file in each hidden folder. Outside of Windows only this user can put one into a folder with the
/// mode 0700, so [`sweep`] knows it from a private folder that somebody else gave our kind of name.
const MARKER: &CStr = c".deskweave-partial";

/// What a test can change about the disk.
#[derive(Debug, Default)]
pub struct Fake {
    pub delay: Duration,
    /// Gets smaller with every write.
    pub free_bytes: Option<AtomicU64>,
    /// Gets smaller with every file and folder in a folder.
    pub free_files: Option<AtomicU64>,
    /// Until a file is there that has "cloud" in its name.
    pub fetching: Duration,
    /// See [`wait_at`].
    pub gate: Option<PathBuf>,
}

static FAKE: OnceLock<Fake> = OnceLock::new();

fn fake() -> Option<&'static Fake> {
    if test_env::HERE { FAKE.get() } else { None }
}

impl Fake {
    /// Only for test mode.
    pub fn install_from_env() {
        let number = |name| test_env::var(name)?.parse::<u64>().ok();
        let _ = FAKE.set(Self {
            delay: Duration::from_millis(number("DESKWEAVE_DISK_DELAY_MS").unwrap_or(0)),
            free_bytes: number("DESKWEAVE_DISK_FREE_BYTES").map(AtomicU64::new),
            free_files: number("DESKWEAVE_DISK_FREE_FILES").map(AtomicU64::new),
            fetching: Duration::from_millis(number("DESKWEAVE_DISK_CLOUD_MS").unwrap_or(0)),
            gate: test_env::var("DESKWEAVE_DISK_GATE").map(PathBuf::from),
        });
    }
}

fn on_daemon_thread() -> bool {
    std::thread::current().name() == Some("main")
}

/// Every function here that uses the disk starts with this, and so does each entry of a folder.
pub(super) fn enter() {
    debug_assert!(!on_daemon_thread(), "disk work on the daemon's thread");
    if let Some(fake) = fake() {
        if let Some(gate) = &fake.gate {
            wait_at(gate);
        }
        std::thread::sleep(fake.delay);
    }
}

/// Before a file is read that a test calls so.
fn fetch(path: &Path) {
    if let Some(fake) = fake()
        && path.to_string_lossy().contains("cloud")
    {
        std::thread::sleep(fake.fetching);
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
    #[cfg(windows)]
    if fake().is_none() {
        return windows::downloads();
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

/// The free bytes, and how many files there is room for, if there is a limit.
#[cfg(unix)]
fn free_space(folder: &Path) -> io::Result<(u64, Option<u64>)> {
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
    // Some file systems (btrfs) have no limit, and say 0.
    let free_files = (files != 0).then_some(free_files);
    Ok((blocks.saturating_mul(block_size), free_files))
}

/// Checks that `size` more bytes, and so many more files, leave the reserve free.
fn check_space(folder: &Path, size: u64, more_files: u64) -> io::Result<()> {
    #[cfg(windows)]
    let (free, free_files) = (windows::free_bytes(folder)?, None);
    #[cfg(unix)]
    let (free, free_files) = free_space(folder)?;
    let fake = fake();
    let fake_bytes = fake.and_then(|f| f.free_bytes.as_ref());
    let free = fake_bytes.map_or(free, |bytes| bytes.load(Ordering::Relaxed));
    let fake_files = fake.and_then(|f| f.free_files.as_ref());
    let fake_files = fake_files.map(|files| files.load(Ordering::Relaxed));
    let free_files = fake_files.or(free_files);
    if has_room(free, free_files, size, more_files) {
        Ok(())
    } else {
        Err(io::Error::new(
            ErrorKind::StorageFull,
            "not enough free disk space",
        ))
    }
}

fn has_room(free: u64, free_files: Option<u64>, size: u64, more_files: u64) -> bool {
    let fits = |free: u64, reserve, more| free.checked_sub(reserve).is_some_and(|r| r >= more);
    fits(free, RESERVE_BYTES, size)
        && free_files.is_none_or(|files| fits(files, RESERVE_FILES, more_files))
}

/// Counts bytes that are about to be written, and checks the free space now and then.
fn count_bytes(written: &mut u64, len: usize, folder: &Path) -> io::Result<()> {
    let checks = *written / CHECK_EVERY;
    *written += len as u64;
    if let Some(free) = fake().and_then(|f| f.free_bytes.as_ref()) {
        free.fetch_sub(len as u64, Ordering::Relaxed);
    }
    if *written / CHECK_EVERY == checks {
        return Ok(());
    }
    check_space(folder, 0, 0)
}

fn part_path(folder: &Path) -> io::Result<PathBuf> {
    let mut random = [0u8; PART_RANDOM_BYTES];
    let failed = |_| io::Error::other("no random numbers");
    SystemRandom::new().fill(&mut random).map_err(failed)?;
    let random = u64::from_ne_bytes(random);
    Ok(folder.join(format!("{PART_PREFIX}{random:016x}{PART_SUFFIX}")))
}

/// Makes a file with our hidden name. It is locked as long as it is open, so that [`sweep`] knows a
/// running transfer from what a crash left behind.
fn create_part(folder: &Path) -> io::Result<(File, PathBuf)> {
    let path = part_path(folder)?;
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
        check_space(&folder, size, 0)?;
        let (file, path) = create_part(&folder)?;
        mark_as_received(&file, &path);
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
        count_bytes(&mut self.written, bytes.len(), &self.folder)?;
        match &mut self.file {
            Some(file) => file.write_all(bytes),
            None => Err(io::Error::other("already finished")),
        }
    }

    /// Gives the complete file its name, or the next free one. Never replaces anything.
    /// `wanted`: on Windows this can wait for somebody else, and stops when that has no owner any more.
    pub fn finish(
        mut self,
        name: &str,
        modified: Option<SystemTime>,
        #[cfg_attr(unix, expect(unused_variables))] wanted: &Weak<()>,
    ) -> io::Result<PathBuf> {
        enter();
        #[cfg(windows)]
        let end = Instant::now() + windows::HELD; // for all names together
        #[cfg(windows)]
        let (dest, ()) = first_free(&self.folder, name, false, |to| {
            windows::rename(&self.path, to, end, wanted)
        })?;
        #[cfg(unix)]
        let (dest, _) = claim_name(&self.folder, name)?;
        // The system made `dest` for us, so this replaces only our own empty file.
        #[cfg(unix)]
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
            if let Err(e) = remove_file(&path) {
                debug!("files: a partial file could not be deleted: {}", e.kind());
            }
            drop(guard);
        });
    }
}

#[cfg(unix)]
use std::fs::remove_file;
#[cfg(windows)]
use windows::remove_file;

/// Something that the user chose.
pub struct Item {
    pub path: PathBuf,
    /// For a folder: how many files and folders are in it, and their bytes. 0 until that is counted.
    pub folder: Option<(u64, u64)>,
    /// Its size and its time when it was chosen, as in [`Source`].
    pub seen: (u64, Option<u64>),
}

/// How many are in these files and folders.
pub fn bytes_of(items: &[Item]) -> u64 {
    let bytes = |item: &Item| item.folder.map_or(item.seen.0, |folder| folder.1);
    items.iter().map(bytes).fold(0, u64::saturating_add)
}

/// Unix time in ms.
fn modified(meta: &fs::Metadata) -> Option<u64> {
    let time = meta.modified().ok()?;
    let time = time.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    u64::try_from(time.as_millis()).ok()
}

impl Item {
    pub fn name(&self) -> String {
        shown_name(&self.path)
    }
}

/// The last part of the path, or all of it if there is none.
fn shown_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

/// Checks that all of them are files, and returns them with the sum of their sizes. Folders are fine,
/// too, unless there is a device that cannot take them. Nobody looks into them here.
pub fn check_files(
    paths: Vec<PathBuf>,
    takes_no_folders: Option<&str>,
) -> io::Result<(Vec<Item>, u64)> {
    enter();
    let (mut items, mut bytes) = (Vec::with_capacity(paths.len()), 0_u64);
    for path in paths {
        // `..` has no name of its own.
        let path = match path.file_name() {
            Some(_) => path,
            #[cfg(unix)]
            None => path.canonicalize().unwrap_or(path),
            // The other one would write `C:\` in the long form, and Windows goes by the names here, too.
            #[cfg(windows)]
            None => std::path::absolute(&path).unwrap_or(path),
        };
        let (kind, problem) = match (fs::metadata(&path), takes_no_folders) {
            (Ok(meta), _) if meta.is_file() => {
                bytes = bytes.saturating_add(meta.len());
                let seen = (meta.len(), modified(&meta));
                items.push(Item {
                    path,
                    folder: None,
                    seen,
                });
                continue;
            }
            (Ok(meta), Some(device)) if meta.is_dir() => {
                let problem = format!(" is a folder, and {device} cannot take folders");
                (ErrorKind::IsADirectory, problem)
            }
            (Ok(meta), None) if meta.is_dir() => {
                if path.file_name().is_some() {
                    let folder = Some((0, 0));
                    let seen = (0, None);
                    items.push(Item { path, folder, seen });
                    continue;
                }
                let problem = " is the whole disk. Choose a folder in it".to_owned();
                (ErrorKind::Other, problem)
            }
            (Ok(_), _) => (ErrorKind::Other, " is not a file".to_owned()),
            (Err(e), _) => (ErrorKind::Other, format!(": {e}")),
        };
        let name = shown_name(&path);
        return Err(io::Error::new(kind, format!("'{name}'{problem}")));
    }
    Ok((items, bytes))
}

/// Whether a file or folder can be read.
pub fn try_open(path: &Path) -> io::Result<()> {
    enter();
    open_to_read(path).map(drop)
}

fn open_to_read(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    // Does not wait, should there be a named pipe by now. On Windows that is no path in a folder.
    #[cfg(unix)]
    options.custom_flags(libc::O_NONBLOCK);
    options.open(path)
}

/// A file that is being sent.
pub struct Source {
    file: Option<File>,
    pub size: u64,
    left: u64,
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
        let mut file = open_to_read(path)?;
        let meta = only_file(file.metadata()?)?;
        // A file that is only in a cloud drive is fetched when somebody reads it, and that can take minutes. So
        // that comes before the other side hears of it: it gives up after 30 s without a byte. A whole block, see
        // `read_exactly`.
        let _some = file.read(&mut vec![0; 4096])?;
        fetch(path);
        file.rewind()?;
        Ok(Self {
            file: Some(file),
            size: meta.len(),
            left: meta.len(),
            modified: modified(&meta),
            pool,
            guard,
        })
    }

    /// Fills `buffer` with the next bytes. Returns how many there are, and whether those were the last.
    pub fn read(&mut self, buffer: &mut Vec<u8>) -> io::Result<(u64, bool)> {
        enter();
        buffer.clear();
        let len = match &self.file {
            Some(file) => read_exactly(file, &mut self.left, buffer)?,
            None => 0,
        };
        Ok((len, self.left == 0))
    }
}

/// Reads until the buffer is full or nothing of `left` is left. Exactly what was announced is sent: a
/// longer file is cut, and a shorter one is an error.
/// On Windows into whole blocks of the buffer, and so also in whole blocks until the last one: with other lengths, or at an
/// odd address, it often fails to fetch a file that is only in a cloud drive.
fn read_exactly(file: &File, left: &mut u64, buffer: &mut Vec<u8>) -> io::Result<u64> {
    let end = buffer.len();
    let start = if cfg!(windows) {
        end.next_multiple_of(4096)
    } else {
        end
    };
    let room = buffer.capacity().saturating_sub(start) as u64;
    let wanted = room.min(*left);
    if wanted == 0 {
        return Ok(0);
    }
    buffer.resize(start, 0);
    let len = file.take(wanted).read_to_end(buffer)? as u64;
    if len < wanted {
        return Err(io::Error::other("it became shorter while it was sent"));
    }
    buffer.drain(end..start);
    *left -= len;
    Ok(len)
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

/// What a name in a folder is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// With its size.
    File(u64),
    Folder,
    /// A link, a pipe, a device ...
    Other,
}

/// A folder that is being sent, or only counted: everything in it, one after the other.
pub struct Walk {
    /// The open folders. Each one is in the one before it.
    dirs: Vec<Dir>,
    /// The file that is read now, and how much of it is left.
    file: Option<(File, u64)>,
    /// The first record of a file has been given out.
    has_begun: bool,
    /// What it looks at, beginning with the name of the chosen folder. For the message if that fails.
    pub at: PathBuf,
    pub entries: u64,
    pub bytes: u64,
    /// What cannot be sent: links, pipes, and what went away meanwhile.
    pub skipped: u64,
    pool: Handle,
    guard: Sender<()>,
}

impl Walk {
    pub fn open(path: &Path, name: &str, pool: Handle, guard: Sender<()>) -> io::Result<Self> {
        enter();
        Ok(Self {
            dirs: vec![Dir::open(path)?],
            file: None,
            has_begun: false,
            at: name.into(),
            entries: 0,
            bytes: 0,
            skipped: 0,
            pool,
            guard,
        })
    }

    /// Only counts, for one trip. `true`: that was all.
    pub fn count(&mut self) -> io::Result<bool> {
        let start = Instant::now();
        for _ in 0..TRIP {
            if self.next(None)? {
                return Ok(true);
            }
            if start.elapsed() > TRIP_TIME {
                break;
            }
        }
        Ok(false)
    }

    /// Fills `buffer` with records, for one trip. It can stay empty. Returns how much of it is the
    /// content of files, and whether that was all.
    pub fn read(&mut self, buffer: &mut Vec<u8>) -> io::Result<(u64, bool)> {
        enter();
        buffer.clear();
        let (mut content, start) = (0, Instant::now());
        for _ in 0..TRIP {
            if let Some((file, left)) = &mut self.file {
                fetch(&self.at);
                content += read_exactly(file, left, buffer)?;
                if *left == 0 {
                    self.file = None;
                    self.at.pop();
                }
            }
            if self.file.is_some() || buffer.capacity() - buffer.len() < MAX_RECORD {
                break;
            }
            if self.next(Some(buffer))? {
                return Ok((content, true));
            }
            // To read the first file can take minutes, as in `Source::open`. Its record is what the sender gives a sign of
            // life with meanwhile.
            let is_first = self.file.is_some() && !std::mem::replace(&mut self.has_begun, true);
            if is_first || start.elapsed() > TRIP_TIME {
                break;
            }
        }
        Ok((content, false))
    }

    /// Looks at the next entry, and writes its record. `true`: there is none. Without a buffer it only
    /// counts, and opens no file.
    fn next(&mut self, to: Option<&mut Vec<u8>>) -> io::Result<bool> {
        enter();
        let Some(dir) = self.dirs.last_mut() else {
            return Ok(true);
        };
        let Some(name) = dir.next()? else {
            self.dirs.pop();
            let is_end = self.dirs.is_empty();
            if !is_end {
                self.at.pop();
            }
            if let Some(to) = to {
                to.push(if is_end { b'E' } else { b'U' });
            }
            return Ok(is_end);
        };
        self.at.push(&*name.to_string_lossy());
        let kind = dir.kind(&name);
        let depth = self.dirs.len();
        match kind.and_then(|kind| self.add(&name, kind, to)) {
            Ok(true) => {}
            Ok(false) => self.skipped += 1,
            Err(e) if has_gone(&e) => self.skipped += 1,
            Err(e) => return Err(e),
        }
        if self.file.is_none() && self.dirs.len() == depth {
            self.at.pop(); // done with it already
        }
        Ok(false)
    }

    /// The record comes only after the opening: what cannot be opened any more is not announced.
    /// `false`: this is nothing to send.
    fn add(&mut self, name: &CStr, kind: Kind, to: Option<&mut Vec<u8>>) -> io::Result<bool> {
        let shown = name.to_string_lossy();
        let Some(dir) = self.dirs.last().filter(|_| !is_part_name(&shown)) else {
            return Ok(false);
        };
        let size = match (kind, to) {
            (Kind::Other, _) => return Ok(false),
            (Kind::Folder, to) => {
                if self.dirs.len() > MAX_DEPTH {
                    return Err(too_big());
                }
                let child = dir.child(name)?;
                self.dirs.push(child);
                if let Some(to) = to {
                    folder::put_folder(to, &shown);
                }
                0
            }
            (Kind::File(size), None) => size,
            (Kind::File(_), Some(to)) => {
                let file = dir.file(name)?;
                let meta = file.metadata()?;
                if !meta.is_file() {
                    return Ok(false);
                }
                folder::put_file(to, &shown, meta.len(), time_in_ms(&meta));
                self.file = Some((file, meta.len()));
                meta.len()
            }
        };
        self.entries += 1;
        self.bytes = self.bytes.saturating_add(size);
        if self.entries > MAX_ENTRIES || self.bytes > MAX_BYTES {
            return Err(too_big());
        }
        Ok(true)
    }
}

/// Unix time, 0 if it is not known.
fn time_in_ms(meta: &fs::Metadata) -> i64 {
    let ms = |time: Duration| i64::try_from(time.as_millis()).unwrap_or(0);
    match meta
        .modified()
        .map(|time| time.duration_since(SystemTime::UNIX_EPOCH))
    {
        Ok(Ok(after)) => ms(after),
        Ok(Err(before)) => -ms(before.duration()),
        Err(_) => 0,
    }
}

#[cfg(windows)]
use dir::has_gone;

/// It went away, or something else has its name now.
#[cfg(unix)]
fn has_gone(e: &io::Error) -> bool {
    let code = e.raw_os_error();
    matches!(code, Some(libc::ENOENT | libc::ELOOP | libc::ENOTDIR))
}

impl Drop for Walk {
    fn drop(&mut self) {
        let open = (std::mem::take(&mut self.dirs), self.file.take());
        let guard = self.guard.clone();
        run_off_daemon_thread(&self.pool, move || {
            enter();
            drop(open);
            // Its listings are up to 1 MiB. The next walk can run on another thread, and would take as
            // much again there.
            release_memory();
            drop(guard);
        });
    }
}

/// A folder that is still arriving, under a hidden name. Unless it is finished, all of it is deleted
/// when dropped.
///
/// Other users may be allowed to write into the folder for received files, and so to rename the hidden
/// one and to put something else in its place. So everything goes through the open folders, and nothing
/// that our path leads to by now is changed or deleted.
pub struct Tree {
    reader: Reader,
    /// The open folders, each in the one before it. The first one is the hidden folder. It is locked, so
    /// that [`sweep`] leaves it alone. Empty: it has its name.
    dirs: Vec<File>,
    path: PathBuf,
    folder: PathBuf,
    name: String,
    /// The final path can be so much longer than the hidden one, both without links: a Mac counts what
    /// they lead to.
    longer: usize,
    /// The path of the last one of `dirs`. Only its length counts.
    at: PathBuf,
    /// What has to be made next. A trip can end before its name was free.
    new: Option<New>,
    /// The file that comes now, and its time.
    file: Option<(File, i64)>,
    /// Files, folders, and names that were taken.
    entries: u64,
    /// Of all files, as their records say.
    announced: u64,
    written: u64,
    pool: Handle,
    guard: Sender<()>,
}

struct New {
    name: String,
    /// The number that is tried next.
    n: u32,
    /// `None`: a folder.
    time: Option<i64>,
}

impl Tree {
    /// `size`: how many files and folders the sender announced, and their bytes. Only for a first look
    /// at the free space, it can be a lie.
    pub fn create(
        folder: PathBuf,
        name: String,
        size: (u64, u64),
        pool: Handle,
        guard: Sender<()>,
    ) -> io::Result<Self> {
        enter();
        let (entries, bytes) = size;
        if entries > MAX_ENTRIES || bytes > MAX_BYTES {
            return Err(too_big());
        }
        fs::create_dir_all(&folder)?;
        check_space(&folder, bytes, entries)?;
        let path = part_path(&folder)?;
        let hidden_folder = make_hidden(&path)?;
        let hidden = path.as_os_str().len() - folder.as_os_str().len();
        let longest = 1 + numbered(&name, MAX_NUMBER, true).len();
        // If the system cannot tell (some disks on Windows), it still refuses what is too long itself.
        let real = folder
            .canonicalize()
            .map_or(0, |real| real.as_os_str().len());
        let by_links = real.saturating_sub(folder.as_os_str().len());
        Ok(Self {
            reader: Reader::default(),
            dirs: vec![hidden_folder],
            at: path.clone(),
            path,
            folder,
            name,
            longer: longest.saturating_sub(hidden) + by_links,
            new: None,
            file: None,
            entries: 0,
            announced: 0,
            written: 0,
            pool,
            guard,
        })
    }

    /// Handles as much of `buffer` as one trip may, and takes it out. Returns how much of that was the
    /// content of files.
    pub fn write(&mut self, buffer: &mut Vec<u8>) -> io::Result<u64> {
        enter();
        let (mut rest, mut tries, before) = (&buffer[..], 0, self.written);
        let start = Instant::now();
        loop {
            if self.new.is_some() {
                if tries == TRIP || tries > 0 && start.elapsed() > TRIP_TIME {
                    break;
                }
                tries += 1;
                self.make()?;
                continue;
            }
            let mut new = |name: &str, time| {
                let name = clean_name(name, true);
                self.new = Some(New { name, n: 1, time });
            };
            match self.reader.next(&mut rest)? {
                None => break,
                Some(Record::File { name, size, time }) => {
                    new(&name, Some(time));
                    self.announced = self.announced.saturating_add(size);
                    if self.announced > MAX_BYTES {
                        return Err(too_big());
                    }
                }
                Some(Record::Folder(name)) => new(&name, None),
                Some(Record::Bytes(bytes)) => {
                    count_bytes(&mut self.written, bytes.len(), &self.folder)?;
                    if let Some((file, _)) = &mut self.file {
                        file.write_all(bytes)?;
                    }
                    self.close_complete_file();
                }
                Some(Record::Up) => {
                    self.at.pop();
                    self.dirs.pop();
                }
                Some(Record::End) => {}
            }
        }
        let used = buffer.len() - rest.len();
        buffer.drain(..used);
        Ok(self.written - before)
    }

    /// Tries one name for the new file or folder. The system decides what is free, so nothing is
    /// replaced, and nothing is written through a link.
    fn make(&mut self) -> io::Result<()> {
        enter();
        let Some(new) = &mut self.new else {
            return Ok(());
        };
        self.entries += 1;
        if self.entries > MAX_ENTRIES {
            return Err(too_big());
        }
        if let Some(free) = fake().and_then(|f| f.free_files.as_ref()) {
            free.fetch_sub(1, Ordering::Relaxed);
        }
        if self.entries.is_multiple_of(CHECK_EVERY_ENTRIES) {
            check_space(&self.folder, 0, 0)?;
        }
        let name = numbered(&new.name, new.n, new.time.is_none());
        self.at.push(&name);
        // With the zero byte at its end, also after it got its name.
        if self.at.as_os_str().len() + self.longer + 1 > MAX_PATH {
            return Err(too_big());
        }
        let (name, dir) = (CString::new(name)?, self.dirs.last().ok_or_else(finished)?);
        let made = match new.time {
            None => dir::make_folder(dir, &name),
            Some(_) => dir::make_file(dir, &name),
        };
        match made {
            Ok(made) => {
                #[cfg(unix)]
                mark_as_received(&made, &self.at);
                // Not by the path. A folder needs none.
                #[cfg(windows)]
                if new.time.is_some()
                    && let Err(e) = dir::mark_as_received(dir, &name)
                {
                    debug!("files: this disk takes no mark for received files: {e}");
                }
                if let Some(time) = new.time {
                    self.file = Some((made, time));
                    self.at.pop();
                } else {
                    self.dirs.push(made);
                }
                self.new = None;
                self.close_complete_file(); // an empty one
                Ok(())
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                self.at.pop();
                new.n += 1;
                if new.n > MAX_NUMBER {
                    return Err(name_is_taken());
                }
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    fn close_complete_file(&mut self) {
        if self.reader.is_in_file() {
            return;
        }
        if let Some((file, ms)) = self.file.take() {
            let time = Duration::from_millis(ms.unsigned_abs());
            let time = match ms {
                0 => None,
                1.. => SystemTime::UNIX_EPOCH.checked_add(time),
                _ => SystemTime::UNIX_EPOCH.checked_sub(time),
            };
            set_modified(&file, time);
        }
    }

    /// Whether the sender said that this is all.
    pub fn is_complete(&self) -> bool {
        self.reader.has_ended()
    }

    /// Gives the complete folder its name, or the next free one. Never replaces anything. `wanted`: as for a file.
    #[cfg(windows)]
    pub fn finish(mut self, wanted: &Weak<()>) -> io::Result<PathBuf> {
        enter();
        let hidden = self.dirs.first().ok_or_else(finished)?;
        dir::remove(hidden, MARKER, false)?;
        let end = Instant::now() + windows::HELD; // for all names together
        let named = first_free(&self.folder, &self.name, true, |to| {
            let name = to.file_name().unwrap_or_default().to_string_lossy();
            windows::while_wanted(end, wanted, || dir::rename(hidden, &name))
        });
        let (dest, ()) = named.inspect_err(|_| {
            // Should somebody hold a file in it even longer, `sweep` can take what stays.
            let _ = dir::make_file(hidden, MARKER);
        })?;
        self.dirs.clear();
        Ok(dest)
    }

    /// Gives the complete folder its name, or the next free one. Never replaces anything.
    #[cfg(unix)]
    pub fn finish(mut self, _wanted: &Weak<()>) -> io::Result<PathBuf> {
        enter();
        let hidden = self.dirs.first().ok_or_else(finished)?;
        dir::remove(hidden, MARKER, false)?;
        // It shall get the mode of every other new folder. Not that of the one that is claimed below:
        // somebody else can put another one in its place.
        let mode = dir::make_folder(hidden, MARKER)?.metadata()?.permissions();
        dir::remove(hidden, MARKER, true)?;
        for n in 1..=MAX_NUMBER {
            let dest = self.folder.join(numbered(&self.name, n, true));
            // `rename` alone would replace an empty folder of the user.
            match fs::create_dir(&dest) {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
            #[cfg(test)]
            if self.name == "somebody fills it" && n == 1 {
                fs::write(dest.join("theirs"), b"1")?;
            }
            match self.replace(&dest) {
                Ok(()) => {
                    // Between the look in `replace` and its `rename`, another user can have swapped
                    // them. Then theirs has the name now. It stays, and ours is deleted.
                    if !is_at(&dest, hidden) {
                        return Err(somebody_else());
                    }
                    // Only now, or others could move something into what we may still have to delete.
                    if let Err(e) = hidden.set_permissions(mode) {
                        debug!("files: a folder keeps its mode: {}", e.kind());
                    }
                    self.dirs.clear();
                    return Ok(dest);
                }
                Err(e) => {
                    let _ = fs::remove_dir(&dest);
                    // Somebody put something into it at once.
                    if !matches!(
                        e.kind(),
                        ErrorKind::DirectoryNotEmpty | ErrorKind::AlreadyExists
                    ) {
                        return Err(e);
                    }
                }
            }
        }
        Err(name_is_taken())
    }

    /// Puts the folder in the place of `claimed`, which is ours and empty.
    #[cfg(unix)]
    fn replace(&self, claimed: &Path) -> io::Result<()> {
        if !self.dirs.first().is_some_and(|dir| is_at(&self.path, dir)) {
            return Err(somebody_else());
        }
        #[cfg(test)]
        if self.name == "somebody swaps it" {
            fs::rename(&self.path, self.folder.join("ours"))?;
            fs::create_dir(&self.path)?;
        }
        fs::rename(&self.path, claimed)
    }
}

fn finished() -> io::Error {
    io::Error::other("already finished")
}

#[cfg(unix)]
fn somebody_else() -> io::Error {
    io::Error::other("somebody else changes the folder for received files")
}

/// Whether this path is this very folder, and not something else that has its name by now.
#[cfg(unix)]
fn is_at(path: &Path, dir: &File) -> bool {
    let same = |a: fs::Metadata, b: fs::Metadata| (a.dev(), a.ino()) == (b.dev(), b.ino());
    let there = fs::symlink_metadata(path);
    there.is_ok_and(|there| dir.metadata().is_ok_and(|dir| same(there, dir)))
}

/// Makes the hidden folder and opens it. Nobody can rename or delete it while it is open, and that also is how
/// [`sweep`] knows that somebody fills it.
#[cfg(windows)]
fn make_hidden(path: &Path) -> io::Result<File> {
    let (folder, name) = (path.parent(), path.file_name());
    let folder = dir::open_folder(folder.unwrap_or(path))?;
    let name = name.unwrap_or_default().to_string_lossy();
    let hidden = dir::make_folder(&folder, &CString::new(&*name)?)?;
    dir::make_file(&hidden, MARKER).inspect_err(|_| {
        let _ = dir::delete(&hidden);
    })?;
    Ok(hidden)
}

#[cfg(unix)]
fn make_hidden(path: &Path) -> io::Result<File> {
    DirBuilder::new().mode(0o700).create(path)?;
    take_hidden(path).inspect_err(|_| {
        let _ = fs::remove_dir(path); // only if it is empty
    })
}

/// Opens the hidden folder that we just made, and locks it. Between the two, another user can have put
/// something else in its place: then this is an error, and what is there stays as it is.
#[cfg(unix)]
fn take_hidden(path: &Path) -> io::Result<File> {
    let hidden = dir::open_folder(path)?;
    // Not every file system can. There `sweep` leaves it alone for ever.
    let _ = hidden.try_lock();
    let check_empty = || match Dir::of(&hidden)?.next()? {
        None => Ok(()),
        Some(_) => Err(somebody_else()),
    };
    check_empty()?;
    let meta = hidden.metadata()?;
    if meta.mode() & 0o777 != 0o700 {
        // This does nothing on a disk without rights, where everybody may do everything anyway.
        let _ = hidden.set_permissions(fs::Permissions::from_mode(0o700));
    }
    // Some disks of a network give all that is new to one user of theirs. So this does not ask for our
    // user, but for the one that something of ours belongs to.
    let ours = dir::make_folder(&hidden, MARKER)?.metadata()?;
    dir::remove(&hidden, MARKER, true)?;
    if ours.uid() != meta.uid() {
        return Err(somebody_else());
    }
    check_empty()?; // from here on nobody else can put anything into it
    dir::make_file(&hidden, MARKER)?;
    mark_as_received(&hidden, path);
    Ok(hidden)
}

/// Deletes all that is in our hidden folder, wherever it is by now, and the folder itself if it still has
/// its name.
fn delete_hidden(
    hidden: &File,
    #[cfg_attr(windows, expect(unused_variables))] path: &Path,
) -> io::Result<()> {
    let is_ours = clear(&mut Dir::of(hidden)?, MAX_DEPTH)?;
    // The last one, or `sweep` would not take what is left if this breaks off. It can be gone already.
    let _ = dir::remove(hidden, MARKER, false);
    if !is_ours {
        return Err(too_big()); // without the marker, nobody tries this again
    }
    #[cfg(windows)]
    let deleted = when_free(windows::HELD, || dir::delete(hidden));
    #[cfg(unix)]
    let deleted = match is_at(path, hidden) {
        true => fs::remove_dir(path), // never more than an empty folder
        false => Ok(()),
    };
    deleted.inspect_err(|_| {
        let _ = dir::make_file(hidden, MARKER);
    })
}

/// Deletes all that is in our hidden folder, but not the marker, and follows no link. `deeper`: so many folders
/// can still be in each other. `false`: there are more, so somebody else made them, and the rest stays.
fn clear(dir: &mut Dir, deeper: usize) -> io::Result<bool> {
    while let Some(name) = dir.next()? {
        if deeper == MAX_DEPTH && *name == *MARKER {
            continue;
        }
        let is_folder = dir.kind(&name)? == Kind::Folder;
        if is_folder && (deeper == 0 || !clear(&mut dir.child(&name)?, deeper - 1)?) {
            return Ok(false);
        }
        dir.remove(&name, is_folder)?;
    }
    Ok(true)
}

/// Whether this open folder is a hidden one of ours that nobody has filled for a day.
fn is_left_over(folder: &File) -> io::Result<bool> {
    let meta = folder.metadata()?;
    #[cfg(unix)]
    if meta.uid() != dir::this_user() || meta.mode() & 0o777 != 0o700 {
        return Ok(false);
    }
    let marker = Dir::of(folder)?.file(MARKER)?.metadata()?;
    Ok(is_old(&meta) && marker.is_file() && marker.len() == 0)
}

fn is_old(meta: &fs::Metadata) -> bool {
    let age = meta
        .modified()
        .map(|time| SystemTime::now().duration_since(time));
    age.is_ok_and(|age| age.unwrap_or_default() >= PART_MAX_AGE)
}

impl Drop for Tree {
    fn drop(&mut self) {
        if self.dirs.is_empty() {
            return;
        }
        let mut dirs = std::mem::take(&mut self.dirs);
        let (path, guard) = (std::mem::take(&mut self.path), self.guard.clone());
        let file = self.file.take();
        run_off_daemon_thread(&self.pool, move || {
            enter();
            drop(file);
            dirs.truncate(1);
            if let Err(e) = delete_hidden(&dirs[0], &path) {
                debug!("files: a partial folder could not be deleted: {}", e.kind());
            }
            drop(dirs); // locked until here
            release_memory(); // up to 33 listings were open, on this thread
            drop(guard);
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
    check_space(folder, 0, 0)?;
    let (path, file) = claim_name(folder, name)?;
    mark_as_received(&file, &path);
    set_modified(&file, modified);
    Ok(path)
}

/// Creates an empty file with the first free name.
fn claim_name(folder: &Path, name: &str) -> io::Result<(PathBuf, File)> {
    first_free(folder, name, false, |path| {
        OpenOptions::new().write(true).create_new(true).open(path)
    })
}

/// The first name that `make` does not find taken: `a.txt`, `a 2.txt`, ... The system decides what is free.
/// A link counts as taken, wherever it leads.
fn first_free<T>(
    folder: &Path,
    name: &str,
    is_folder: bool,
    make: impl Fn(&Path) -> io::Result<T>,
) -> io::Result<(PathBuf, T)> {
    for n in 1..=MAX_NUMBER {
        let path = folder.join(numbered(name, n, is_folder));
        match make(&path) {
            Ok(made) => return Ok((path, made)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            // What Windows says about a folder with this name is "access denied".
            #[cfg(windows)]
            Err(_) if fs::symlink_metadata(&path).is_ok() => {}
            Err(e) => return Err(e),
        }
    }
    Err(name_is_taken())
}

fn name_is_taken() -> io::Error {
    io::Error::new(ErrorKind::AlreadyExists, "too many files with this name")
}

fn set_modified(file: &File, modified: Option<SystemTime>) {
    if let Some(time) = modified
        && let Err(e) = file.set_times(FileTimes::new().set_modified(time))
    {
        debug!("files: the time of a file could not be set: {e}");
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn mark_as_received(_file: &File, _path: &Path) {}

#[cfg(windows)]
fn mark_as_received(_file: &File, path: &Path) {
    windows::mark_as_received(path);
}

/// Lets macOS check a received program before it runs, like one from a browser.
#[cfg(target_os = "macos")]
fn mark_as_received(file: &File, _path: &Path) {
    use std::os::fd::AsRawFd;
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    let value = format!(
        "0081;{:08x};{};",
        now.unwrap_or_default().as_secs(),
        deskweave_core::name!()
    );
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

/// Deletes what a crash left behind: our own names only, no links. A partial file goes if nobody has
/// it open or if it is a day old. A partial folder only if both is true: its time does not move while
/// files arrive deep in it.
pub fn sweep(folder: &Path) -> io::Result<()> {
    enter();
    for entry in fs::read_dir(folder)?.flatten() {
        if !entry.file_name().to_str().is_some_and(is_part_name) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue; // of a link, not of its target
        };
        let path = entry.path();
        if meta.is_dir() {
            #[cfg(unix)]
            let folder = take(&path);
            #[cfg(windows)]
            let folder = dir::take_folder(&path).ok();
            if let Some(folder) = folder.filter(|folder| is_left_over(folder).unwrap_or(false)) {
                let _ = delete_hidden(&folder, &path);
            }
        // An empty file may have been made just now, and is not locked yet.
        } else if meta.is_file() && (is_old(&meta) || meta.len() > 0 && take(&path).is_some()) {
            let _ = fs::remove_file(path);
        }
    }
    Ok(())
}

/// Opens it, unless somebody else holds it. Others may write into the folder, too: no link by now, and no waiting
/// for a pipe.
fn take(path: &Path) -> Option<File> {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(windows)]
    options.custom_flags(windows::NO_LINK);
    let file = options.read(true).open(path).ok()?;
    file.try_lock().is_ok().then_some(file)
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

#[cfg(all(test, windows))]
#[path = "windows_tests.rs"]
mod windows_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// On Windows only an administrator may do that, as in CI.
    pub fn link(to: impl AsRef<Path>, at: PathBuf) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(to, at).expect("link");
        #[cfg(windows)]
        if to.as_ref().is_dir() {
            std::os::windows::fs::symlink_dir(to, at).expect("link");
        } else {
            std::os::windows::fs::symlink_file(to, at).expect("link");
        }
    }

    /// Nobody has filled this folder for a day.
    pub fn make_old(folder: &Path) {
        let mut options = File::options();
        #[cfg(unix)]
        let options = options.read(true);
        #[cfg(windows)]
        let options = options
            .write(true)
            .custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS);
        let folder = options.open(folder).expect("open");
        folder
            .set_modified(SystemTime::now() - PART_MAX_AGE)
            .expect("set time");
    }

    /// A cloud drive may need minutes to fetch it, and the other side waits 30 s for the first byte.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_file_is_read_before_it_is_announced() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("a");
        let content = [b"begin", &[b'x'; 9000][..]].concat();
        fs::write(&path, &content).expect("write");
        // What this thread has read so far.
        let read = || {
            let all = fs::read_to_string("/proc/thread-self/io").expect("read");
            let bytes = all.lines().find_map(|line| line.strip_prefix("rchar: "));
            bytes.expect("a line").parse::<u64>().expect("a number")
        };
        let runtime = tokio::runtime::Builder::new_current_thread().build();
        let runtime = runtime.expect("a runtime");
        let (guard, _ended) = tokio::sync::mpsc::channel(1);
        let before = read();
        let source = Source::open(&path, runtime.handle().clone(), guard);
        assert!(read() - before > 4000, "it may still be in the cloud");
        // And nothing of it is missing.
        let mut buffer = Vec::with_capacity(16 * 1024);
        let (len, is_last) = source.expect("open").read(&mut buffer).expect("read");
        assert_eq!((len, is_last), (content.len() as u64, true));
        assert!(buffer == content);
    }

    #[test]
    fn an_arriving_file_is_not_swept() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (mut file, path) = create_part(tmp.path()).expect("create");
        file.write_all(b"a part").expect("write");
        sweep(tmp.path()).expect("sweep");
        assert!(path.exists());
        drop(file);
        sweep_until_gone(&path);
    }

    /// A program that another test starts holds our locks until it runs.
    pub fn sweep_until_gone(path: &Path) {
        sweep_until_it_is_gone(path.parent().expect("a parent"), path);
    }

    fn sweep_until_it_is_gone(folder: &Path, path: &Path) {
        for _ in 0..200 {
            sweep(folder).expect("sweep");
            if !path.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("it stays");
    }

    #[test]
    fn the_reserve_stays_free() {
        let room = RESERVE_BYTES + 10;
        for (free, files, size, more, ok) in [
            (room, None, 10, 0, true),
            (room, None, 11, 0, false),
            (RESERVE_BYTES, None, 0, 1000, true),
            (RESERVE_BYTES - 1, None, 0, 0, false),
            (0, None, 0, 0, false),
            (u64::MAX, None, u64::MAX, 0, false),
            (room, Some(RESERVE_FILES), 0, 0, true),
            (room, Some(RESERVE_FILES - 1), 0, 0, false),
            (room, Some(RESERVE_FILES + 5), 0, 5, true),
            (room, Some(RESERVE_FILES + 5), 0, 6, false),
        ] {
            let got = has_room(free, files, size, more);
            assert_eq!(got, ok, "{free} {files:?} {size} {more}");
        }
    }

    /// A pool for disk jobs, a folder to send and one to receive into.
    pub struct Try {
        pub pool: tokio::runtime::Runtime,
        pub guard: Sender<()>,
        pub tmp: tempfile::TempDir,
    }

    impl Try {
        pub fn new() -> Self {
            let pool = tokio::runtime::Builder::new_current_thread().build();
            let new = Self {
                pool: pool.expect("a pool"),
                guard: tokio::sync::mpsc::channel(1).0,
                tmp: tempfile::tempdir().expect("tempdir"),
            };
            for name in ["out", "in"] {
                fs::create_dir(new.at(name)).expect("mkdir");
            }
            new
        }

        pub fn at(&self, path: &str) -> PathBuf {
            self.tmp.path().join(path)
        }

        pub fn write(&self, path: &str, content: impl AsRef<[u8]>) {
            let path = self.at(path);
            fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
            fs::write(path, content).expect("write");
        }

        pub fn walk(&self) -> Walk {
            let (pool, guard) = (self.pool.handle().clone(), self.guard.clone());
            Walk::open(&self.at("out"), "out", pool, guard).expect("open")
        }

        pub fn tree(&self, name: &str) -> Tree {
            let (pool, guard) = (self.pool.handle().clone(), self.guard.clone());
            Tree::create(self.at("in"), name.to_owned(), (0, 0), pool, guard).expect("create")
        }

        /// Receives this stream, and says what came.
        pub fn receive(&self, name: &str, mut stream: Vec<u8>) -> io::Result<PathBuf> {
            let mut tree = self.tree(name);
            while !stream.is_empty() {
                tree.write(&mut stream)?;
            }
            assert!(tree.is_complete());
            let wanted = std::sync::Arc::new(());
            tree.finish(&std::sync::Arc::downgrade(&wanted))
        }

        pub fn received(&self) -> Vec<String> {
            list(&self.at("in"))
        }
    }

    /// Everything below this folder, a folder with a slash at its end.
    pub fn list(dir: &Path) -> Vec<String> {
        let mut all = Vec::new();
        for entry in fs::read_dir(dir).expect("read").flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.file_type().expect("type").is_dir() {
                let below = list(&entry.path()).into_iter();
                all.extend(below.map(|below| format!("{name}/{below}")));
                all.push(name + "/");
            } else {
                all.push(name);
            }
        }
        all.sort();
        all
    }

    /// The whole stream, how much of it is content, and the number of trips.
    pub fn read_all(walk: &mut Walk) -> io::Result<(Vec<u8>, u64, usize)> {
        let mut buffer = Vec::with_capacity(256 * 1024);
        let (mut stream, mut content, mut trips) = (Vec::new(), 0, 0);
        loop {
            let (more, is_last) = walk.read(&mut buffer)?;
            assert!(buffer.capacity() == 256 * 1024);
            stream.extend(&buffer);
            content += more;
            trips += 1;
            if is_last {
                return Ok((stream, content, trips));
            }
        }
    }

    pub fn count_all(walk: &mut Walk) -> io::Result<(u64, u64)> {
        while !walk.count()? {}
        Ok((walk.entries, walk.bytes))
    }

    pub fn put(names: &[&str]) -> Vec<u8> {
        let mut stream = Vec::new();
        for name in names {
            match name.strip_suffix('/') {
                Some("..") => stream.push(b'U'),
                Some(name) => folder::put_folder(&mut stream, name),
                None => folder::put_file(&mut stream, name, 0, 0),
            }
        }
        stream.push(b'E');
        stream
    }

    #[test]
    fn a_folder_goes_through_complete() {
        let t = Try::new();
        let long: Vec<u8> = (0..700_000).map(|i| (i * 31 + i / 251) as u8).collect();
        for (path, content) in [
            ("out/.git/config", &b"[core]"[..]),
            ("out/empty", b""),
            ("out/\u{fc}ber/x y.txt", b"1"),
            ("out/a/b/c/long", &long),
        ] {
            t.write(path, content);
        }
        fs::create_dir(t.at("out/empty folder")).expect("mkdir");
        let epoch = SystemTime::UNIX_EPOCH;
        let times = [
            (
                "out/empty",
                epoch + Duration::from_millis(1_600_000_000_123),
            ),
            ("out/a/b/c/long", epoch - Duration::from_millis(1500)),
        ];
        for (path, time) in times {
            let file = File::options().write(true).open(t.at(path)).expect("open");
            file.set_modified(time).expect("set time");
        }
        let expected = list(&t.at("out"));

        // Not sent: two links that lead out, one into it, a pipe, and a part of ours.
        link(std::env::temp_dir(), t.at("out/etc"));
        link("..", t.at("out/a/up"));
        link("empty", t.at("out/also empty"));
        #[cfg(unix)]
        dir::make_pipe(&t.at("out/pipe"));
        t.write("out/.deskweave-0123456789abcdef.part/x", b"1");

        let counted = count_all(&mut t.walk()).expect("count");
        let bytes = 6 + 1 + long.len() as u64;
        assert_eq!(counted, (expected.len() as u64, bytes));
        let mut walk = t.walk();
        let (stream, content, _) = read_all(&mut walk).expect("read");
        assert_eq!((walk.entries, walk.bytes), counted);
        assert_eq!((content, walk.skipped), (bytes, 4 + u64::from(cfg!(unix))));
        assert_eq!(walk.at, Path::new("out"), "back where it began");

        let arrived = t.receive("Photos", stream).expect("receive");
        assert_eq!(arrived, t.at("in/Photos"));
        assert_eq!(list(&arrived), expected);
        assert!(fs::read(arrived.join("a/b/c/long")).expect("read") == long);
        let time = |path: &str| fs::metadata(t.at(path)).and_then(|meta| meta.modified());
        let time = |path: &str| time(path).expect("a time");
        for (path, set) in times {
            assert_eq!(time(&path.replace("out", "in/Photos")), set, "{path}");
        }
        let cut = time("out/.git/config").duration_since(time("in/Photos/.git/config"));
        assert!(cut.expect("not later") < Duration::from_millis(1));
    }

    #[cfg(target_os = "linux")] // a Mac takes only UTF-8
    #[test]
    fn a_name_that_is_not_utf_8() {
        let t = Try::new();
        let name = std::ffi::OsStr::from_bytes(b"a\xff");
        fs::write(t.at("out").join(name), b"1").expect("write");
        let (stream, ..) = read_all(&mut t.walk()).expect("read");
        t.receive("x", stream).expect("receive");
        assert_eq!(t.received(), ["x/", "x/a\u{fffd}"]);
    }

    #[cfg(unix)]
    #[test]
    fn what_may_not_be_read_ends_it_and_is_named() {
        for (locked, named) in [("out/sub/file", "out/sub/file"), ("out/sub", "out/sub")] {
            let t = Try::new();
            t.write("out/sub/file", b"1");
            let none = fs::Permissions::from_mode(0o000);
            fs::set_permissions(t.at(locked), none).expect("chmod");
            if File::open(t.at(locked)).is_ok() {
                eprintln!("skipped: root may read everything");
                return;
            }
            let mut walk = t.walk();
            let e = read_all(&mut walk).expect_err("locked");
            assert_eq!(e.kind(), ErrorKind::PermissionDenied);
            assert_eq!(walk.at, Path::new(named));
            // The count finds only the folder: it opens no file.
            assert_eq!(count_all(&mut t.walk()).is_err(), locked == "out/sub");
            let all = fs::Permissions::from_mode(0o700);
            fs::set_permissions(t.at(locked), all).expect("chmod");
        }
    }

    #[test]
    fn a_folder_that_changes_while_it_is_sent() {
        let t = Try::new();
        t.write("out/long", vec![1; 400_000]);
        let mut buffer = Vec::with_capacity(256 * 1024);
        for (len, whole) in [(500_000, true), (300_000, false)] {
            let mut walk = t.walk();
            // The record goes ahead of the content, so that there is something to send while that is fetched.
            assert_eq!(walk.read(&mut buffer).expect("the record"), (0, false));
            assert!(!buffer.is_empty());
            let first = walk.read(&mut buffer).expect("read").0;
            let file = File::options().write(true).open(t.at("out/long"));
            file.expect("open").set_len(len).expect("set length");
            let rest = walk.read(&mut buffer);
            if whole {
                assert_eq!(first + rest.expect("the rest").0, 400_000, "no more");
                t.write("out/long", vec![1; 400_000]);
            } else {
                assert!(rest.expect_err("shorter").to_string().contains("shorter"));
                assert_eq!(walk.at, Path::new("out/long"));
            }
        }

        // They are in the listing already when they go away.
        t.write("out/a", b"1");
        t.write("out/b", b"1");
        let mut walk = t.walk();
        assert!(!walk.next(Some(&mut buffer)).expect("the first"));
        walk.file = None;
        for name in ["a", "b", "long"] {
            fs::remove_file(t.at("out").join(name)).expect("remove");
        }
        read_all(&mut walk).expect("read");
        assert_eq!((walk.entries, walk.skipped), (1, 2));
    }

    /// Something else takes the place of a name after it was looked at: nothing from outside is sent.
    #[test]
    fn a_link_that_takes_a_place_is_not_followed() {
        let t = Try::new();
        t.write("secret/file", b"secret");
        link(t.at("secret"), t.at("out/sub"));
        link(t.at("secret/file"), t.at("out/file"));
        let (mut walk, mut buffer) = (t.walk(), Vec::new());
        for (name, kind) in [(c"sub", Kind::Folder), (c"file", Kind::File(6))] {
            let e = walk.add(name, kind, Some(&mut buffer)).expect_err("a link");
            assert!(has_gone(&e), "{e}");
        }
        #[cfg(unix)]
        {
            // Which of them it is depends on the system. All are left out, and nothing else is.
            let error = io::Error::from_raw_os_error;
            for gone in [libc::ENOENT, libc::ELOOP, libc::ENOTDIR] {
                assert!(has_gone(&error(gone)));
            }
            assert!(!has_gone(&error(libc::EACCES)) && !has_gone(&error(libc::EIO)));
            dir::make_pipe(&t.at("out/pipe"));
            let pipe = walk.add(c"pipe", Kind::File(0), Some(&mut buffer));
            assert!(!pipe.expect("does not wait"));
        }
        t.write("out/folder/x", b"1");
        let folder = walk.add(c"folder", Kind::File(0), Some(&mut buffer));
        assert!(!folder.expect("no file"));
        assert!(buffer.is_empty() && walk.file.is_none() && walk.dirs.len() == 1);
    }

    #[test]
    fn limits_of_a_folder() {
        let t = Try::new();
        let deep = |depth: usize| ["d"].repeat(depth).join("/");
        fs::create_dir_all(t.at("out").join(deep(MAX_DEPTH))).expect("mkdir");
        assert_eq!(count_all(&mut t.walk()).expect("fits"), (32, 0));
        let (stream, ..) = read_all(&mut t.walk()).expect("fits");
        t.receive("deep", stream).expect("fits");
        fs::create_dir(t.at("out").join(deep(MAX_DEPTH + 1))).expect("mkdir");
        let is_too_big = |e: io::Error| folder::is_too_big(&e);
        assert!(is_too_big(count_all(&mut t.walk()).expect_err("too deep")));

        fs::remove_dir_all(t.at("out/d")).expect("remove");
        t.write("out/a", b"12");
        for (entries, bytes, fits) in [
            (MAX_ENTRIES - 1, MAX_BYTES - 2, true),
            (MAX_ENTRIES, 0, false),
            (0, MAX_BYTES - 1, false),
        ] {
            let mut walk = t.walk();
            (walk.entries, walk.bytes) = (entries, bytes);
            assert_eq!(count_all(&mut walk).is_ok(), fits, "{entries} {bytes}");
            // The receiver believes nothing, and counts for itself.
            let mut tree = t.tree("x");
            (tree.entries, tree.announced) = (entries, bytes);
            let mut stream = Vec::new();
            folder::put_file(&mut stream, "a", 2, 0);
            stream.extend(b"12");
            let written = tree.write(&mut stream);
            assert_eq!(written.as_ref().is_ok_and(|n| *n == 2), fits);
            assert!(written.map_or_else(is_too_big, |_| fits));
        }
        for size in [(MAX_ENTRIES + 1, 0), (0, MAX_BYTES + 1)] {
            let (pool, guard) = (t.pool.handle().clone(), t.guard.clone());
            let tree = Tree::create(t.at("in"), "x".to_owned(), size, pool, guard);
            assert!(tree.is_err_and(is_too_big));
        }
        assert_eq!(fs::read_dir(t.at("in")).expect("read").count(), 1);
    }

    /// What was made stays in reach under its final name, with a number, too.
    #[cfg(unix)]
    #[test]
    fn a_path_that_is_too_long() {
        let t = Try::new();
        let (short, long) = ("x", "x".repeat(200));
        let max = libc::PATH_MAX as usize;
        // The path is longer than it looks, like that of everything below `/tmp` on a Mac.
        fs::rename(t.at("in"), t.at("the real folder")).expect("rename");
        std::os::unix::fs::symlink("the real folder", t.at("in")).expect("link");
        let real = t.at("in").canonicalize().expect("a path").join("");
        let hidden = real.as_os_str().len() + ".deskweave-.part".len() + 16;
        // Folders of 240 bytes, and one that fills the rest up to `len`, all under the hidden name.
        let stream = |len: usize| {
            let rest = len - hidden;
            let last = "l".repeat(rest % 241 + 1);
            let mut names = vec!["d".repeat(240) + "/"; rest / 241 - 1];
            names.push("e".repeat(241 - 3) + "/");
            names.push(last.clone() + "/");
            let sum: usize = names.iter().map(String::len).sum();
            assert_eq!(hidden + sum, len);
            let ups = vec!["../"; names.len()];
            let names = names.iter().map(String::as_str);
            put(&names.chain(ups).collect::<Vec<_>>())
        };
        let longer = "/".len() + long.len() + " 999".len() - ("/.deskweave-.part".len() + 16);
        for (name, len, fits) in [
            (short, max - 1, true),
            (short, max, false),
            (&long, max - 1 - longer, true),
            (&long, max - longer, false),
        ] {
            let arrived = t.receive(name, stream(len));
            assert_eq!(arrived.is_ok(), fits, "{len}");
            match arrived {
                Ok(arrived) => {
                    let deepest = list(&arrived).into_iter().max_by_key(String::len);
                    let deepest = arrived.join(deepest.expect("folders"));
                    assert!(fs::metadata(deepest).is_ok());
                }
                Err(e) => assert!(folder::is_too_big(&e), "{e}"),
            }
        }
    }

    #[test]
    fn names_in_a_received_folder() {
        let t = Try::new();
        let long = "n".repeat(300);
        let stream = put(&[
            "a:b", "a_b", "v1.2/", "../", "v1.2/", "in it", "../", "x.txt", "x.txt", ".git/",
            "../", ".git", &long, &long, "a\\b", "..a",
        ]);
        t.receive("got", stream).expect("receive");
        let (cut, cut_2) = ("n".repeat(240), "n".repeat(240) + " 2");
        let mut expected = [
            "..a",
            ".git 2",
            ".git/",
            "a_b",
            "a_b 2",
            "a_b 3",
            &cut,
            &cut_2,
            "v1.2 2/",
            "v1.2 2/in it",
            "v1.2/",
            "x 2.txt",
            "x.txt",
        ];
        expected.sort_unstable();
        assert_eq!(list(&t.at("in/got")), expected);

        // On some disks these two are the same name.
        t.receive("case", put(&["a", "A"])).expect("receive");
        assert_eq!(list(&t.at("in/case")).len(), 2);
    }

    /// So a cancel never waits long. Without it, one job would do everything.
    #[test]
    fn one_trip_does_not_do_everything() {
        let t = Try::new();
        // Windows needs ten times as long for each.
        let less = [1, 10][usize::from(cfg!(windows))];
        let files: Vec<String> = (0..13_000 / less).map(|n| n.to_string()).collect();
        let files: Vec<&str> = files.iter().map(String::as_str).collect();
        let folders: Vec<String> = (0..25_000 / less).map(|n| format!("{n}/")).collect();
        let folders: Vec<&str> = folders.iter().flat_map(|n| [n.as_str(), "../"]).collect();
        // Each one tries all numbers before its own.
        let same = vec!["same"; 999];
        for (names, made, tries) in [
            (&files, files.len(), files.len() as u64),
            (&folders, folders.len() / 2, folders.len() as u64 / 2),
            (&same, 999, 999 * 1000 / 2),
        ] {
            let (mut tree, mut stream) = (t.tree("x"), put(names));
            tree.write(&mut stream).expect("write");
            assert!(tree.entries <= TRIP as u64);
            let mut trips = 1;
            while !stream.is_empty() {
                let before = tree.entries;
                tree.write(&mut stream).expect("write");
                assert!(tree.entries - before <= TRIP as u64);
                trips += 1;
            }
            assert!(tree.is_complete());
            // More of them if this computer is busy: they end after a second, too.
            assert!(tree.entries == tries && trips >= tries.div_ceil(TRIP as u64));
            let all = fs::read_dir(&tree.path).expect("read").count();
            assert_eq!(all, made + 1, "and the marker");
        }
        let e = t.receive("x", put(&["same"; 1000])).expect_err("one more");
        assert_eq!(e.to_string(), name_is_taken().to_string());
        assert!(t.received().is_empty(), "nothing is left");

        for n in 0..600 {
            t.write(&format!("out/{n}"), b"1");
        }
        let (mut count, mut walk) = (t.walk(), t.walk());
        assert!(!count.count().expect("count"));
        assert!(count.entries <= TRIP as u64);
        let (.., trips) = read_all(&mut walk).expect("read");
        assert!(walk.entries == 600 && trips >= 3);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_never_replaces_anything() {
        let t = Try::new();
        t.write("in/file", b"1");
        t.write("in/full/x", b"1");
        fs::create_dir(t.at("in/empty")).expect("mkdir");
        std::os::unix::fs::symlink("nowhere", t.at("in/link")).expect("link");
        fs::create_dir(t.at("ordinary")).expect("mkdir");
        let meta = |path: &str| fs::symlink_metadata(t.at(path)).expect("metadata");
        for name in ["file", "full", "empty", "link", "free.d"] {
            let before = (name != "free.d").then(|| meta(&format!("in/{name}")).ino());
            let arrived = t.receive(name, put(&["new"])).expect("receive");
            let number = if before.is_some() { " 2" } else { "" };
            assert_eq!(arrived, t.at(&format!("in/{name}{number}")));
            assert_eq!(list(&arrived), ["new"]);
            let mode = |meta: fs::Metadata| meta.permissions().mode() & 0o777;
            let new = mode(fs::metadata(&arrived).expect("metadata"));
            assert_eq!(new, mode(meta("ordinary")));
            if let Some(before) = before {
                assert_eq!(meta(&format!("in/{name}")).ino(), before, "{name}");
            }
        }
        assert!(list(&t.at("in/empty")).is_empty());
        let again = t.receive("free.d", put(&[])).expect("receive");
        assert_eq!(again, t.at("in/free.d 2"));

        // Somebody fills the folder that was just claimed.
        let tree = t.tree("x");
        let e = tree.replace(&t.at("in/full")).expect_err("not empty");
        let next = [ErrorKind::DirectoryNotEmpty, ErrorKind::AlreadyExists];
        assert!(next.contains(&e.kind()), "{e}");
        assert_eq!(list(&t.at("in/full")), ["x"]);
        let filled = t.receive("somebody fills it", put(&["new"]));
        let filled = filled.expect("the next name");
        assert_eq!(filled, t.at("in/somebody fills it 2"));
        assert_eq!(list(&filled), ["new"]);
        assert_eq!(list(&t.at("in/somebody fills it")), ["theirs"]);
        // Another error: the claimed folder does not stay.
        fs::rename(&tree.path, t.at("moved")).expect("rename");
        assert!(tree.finish(&Weak::new()).is_err());
        assert!(!t.at("in/x").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_partial_folder_is_only_for_this_user_and_goes_away() {
        let t = Try::new();
        let mut tree = t.tree("x");
        tree.write(&mut b"D\x01\0aF\x01\0b".to_vec())
            .expect("write");
        let meta = fs::metadata(&tree.path).expect("metadata");
        assert_eq!(meta.permissions().mode() & 0o777, 0o700);
        assert!(!tree.is_complete());
        drop(tree);
        assert!(t.received().is_empty());
    }

    /// `sweep` takes only what has the marker, so that goes last.
    #[cfg(unix)]
    #[test]
    fn what_could_not_be_deleted_keeps_its_marker() {
        let t = Try::new();
        let mut tree = t.tree("x");
        tree.write(&mut b"D\x01\0a".to_vec()).expect("write");
        let (hidden, a) = (tree.path.clone(), tree.path.join("a"));
        fs::write(a.join("file"), b"1").expect("write");
        let mode = |mode| fs::set_permissions(&a, fs::Permissions::from_mode(mode));
        mode(0o000).expect("chmod");
        if fs::read_dir(&a).is_ok() {
            eprintln!("skipped: root may read everything");
            return;
        }
        drop(tree);
        mode(0o700).expect("chmod");
        assert_eq!(list(&hidden), [".deskweave-partial", "a/", "a/file"]);
    }

    #[test]
    fn an_old_partial_folder_is_swept_if_nobody_fills_it() {
        let t = Try::new();
        let trees = ["running", "crashed"].map(|name| t.tree(name));
        let [running, crashed] = trees.each_ref().map(|tree| tree.path.clone());
        for path in [&running, &crashed] {
            fs::create_dir(path.join("deep")).expect("mkdir");
        }
        let [_running, mut tree] = trees;
        tree.dirs.clear(); // like a program that is gone
        drop(tree);
        sweep(&t.at("in")).expect("sweep");
        assert!(running.exists() && crashed.exists(), "both are new");
        for path in [&running, &crashed] {
            make_old(path);
        }
        sweep_until_gone(&crashed);
        assert!(running.exists());
    }

    /// Without a limit, a folder that is deep enough ended the whole program, at each start.
    #[test]
    fn a_folder_that_is_deeper_than_ours_stays() {
        let t = Try::new();
        let make = |n: u8, depth: usize| {
            let hidden = t.at(&format!("in/.deskweave-{n:016x}.part"));
            let deepest = hidden.join(["d"].repeat(depth).join("/"));
            fs::create_dir_all(&deepest).expect("mkdir");
            fs::write(deepest.join("last"), b"1").expect("write");
            fs::write(hidden.join(".deskweave-partial"), b"").expect("write");
            #[cfg(unix)]
            fs::set_permissions(&hidden, fs::Permissions::from_mode(0o700)).expect("chmod");
            make_old(&hidden);
            (hidden, deepest)
        };
        for depth in [MAX_DEPTH + 1, 40] {
            let (hidden, deepest) = make(1, depth);
            // Without the marker it is not tried again.
            sweep_until_it_is_gone(&t.at("in"), &hidden.join(".deskweave-partial"));
            assert!(deepest.join("last").exists(), "{depth}");
        }
        sweep_until_gone(&make(2, MAX_DEPTH).0);
    }

    /// A link that came between the look at a name and opening it.
    #[test]
    fn the_sweep_opens_no_link() {
        let t = Try::new();
        t.write("theirs/.deskweave-partial", b"");
        link(t.at("theirs"), t.at("in/folder"));
        link(t.at("theirs/.deskweave-partial"), t.at("in/file"));
        #[cfg(unix)]
        for name in ["in/folder", "in/file"] {
            assert!(take(&t.at(name)).is_none(), "{name}");
        }
        // Windows opens the link itself, and nothing behind it.
        #[cfg(windows)]
        {
            assert!(dir::take_folder(&t.at("in/folder")).is_err());
            let file = take(&t.at("in/file")).expect("the link");
            assert!(file.metadata().expect("metadata").is_symlink());
        }
    }

    /// Another user may write into the receive folder: moves our hidden folder away, and puts something
    /// else in its place. Played with renames.
    #[cfg(unix)]
    #[test]
    fn what_somebody_puts_in_our_place_stays_as_it_is() {
        let mode = |path: &Path| fs::metadata(path).expect("metadata").mode() & 0o777;
        for theirs in ["a link", "a folder", "an empty folder"] {
            let t = Try::new();
            t.write("mine/sub/letter", b"1");
            if theirs == "an empty folder" {
                fs::remove_dir_all(t.at("mine/sub")).expect("empty it");
            }
            let content = list(&t.at("mine"));
            let private = fs::Permissions::from_mode(0o700);
            fs::set_permissions(t.at("mine"), private).expect("chmod");
            let mut tree = t.tree("x");
            tree.write(&mut b"D\x01\0d".to_vec()).expect("write");
            let hidden = tree.path.clone();
            fs::rename(&hidden, t.at("moved")).expect("rename");
            if theirs == "a link" {
                std::os::unix::fs::symlink(t.at("mine"), &hidden).expect("link");
            } else {
                fs::rename(t.at("mine"), &hidden).expect("rename");
            }
            let mut rest = put(&["keys", "../", "e/", "../", "last"]);
            while !rest.is_empty() {
                tree.write(&mut rest).expect("write");
            }
            assert_eq!(list(&hidden), content, "nothing went there");
            let came = [".deskweave-partial", "d/", "d/keys", "e/", "last"];
            assert_eq!(list(&t.at("moved")), came);
            assert!(tree.finish(&Weak::new()).is_err());
            assert_eq!(mode(&hidden), 0o700);
            assert_eq!(list(&hidden), content, "nothing was deleted");
            assert!(list(&t.at("moved")).is_empty(), "ours was");
            assert_eq!(mode(&t.at("moved")), 0o700, "never open for others");
            assert!(!t.at("in/x").exists());
        }
        // In the last moment: theirs gets the name, but it stays, and this is not "saved".
        let t = Try::new();
        assert!(t.receive("somebody swaps it", put(&["new"])).is_err());
        assert_eq!(list(&t.at("in/somebody swaps it")), [""; 0]);
        assert_eq!(t.received(), ["ours/", "somebody swaps it/"]);
        assert!(list(&t.at("in/ours")).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn the_claimed_folder_says_nothing_about_the_mode() {
        let t = Try::new();
        fs::create_dir(t.at("ordinary")).expect("mkdir");
        let mode = |path: &str| fs::metadata(t.at(path)).expect("metadata").mode() & 0o777;
        let tree = t.tree("x");
        let all = fs::Permissions::from_mode(0o777);
        fs::create_dir(t.at("in/open")).expect("mkdir");
        fs::set_permissions(t.at("in/open"), all).expect("chmod");
        tree.replace(&t.at("in/open"))
            .expect("empty, so it is replaced");
        assert_eq!(mode("in/open"), 0o700, "still only for this user");
        drop(tree);
        t.receive("y", put(&[])).expect("receive");
        assert_eq!(mode("in/y"), mode("ordinary"));
    }

    /// The same between making the hidden folder and opening it.
    #[cfg(unix)]
    #[test]
    fn only_a_new_folder_is_taken() {
        let t = Try::new();
        t.write("mine/letter", b"1");
        fs::create_dir(t.at("empty")).expect("mkdir");
        std::os::unix::fs::symlink(t.at("empty"), t.at("link")).expect("link");
        crate::files::dir::make_pipe(&t.at("pipe"));
        let old = fs::Permissions::from_mode(0o750);
        fs::set_permissions(t.at("mine"), old).expect("chmod");
        for wrong in ["mine", "link", "pipe", "gone"] {
            assert!(take_hidden(&t.at(wrong)).is_err(), "{wrong}");
        }
        assert_eq!(list(&t.at("mine")), ["letter"]);
        assert_eq!(
            fs::metadata(t.at("mine")).expect("meta").mode() & 0o777,
            0o750
        );
        assert!(list(&t.at("empty")).is_empty());
        assert!(take_hidden(&t.at("empty")).is_ok());
        assert_eq!(list(&t.at("empty")), [".deskweave-partial"]);
    }

    #[test]
    fn a_folder_of_the_user_with_our_kind_of_name_is_not_swept() {
        let t = Try::new();
        let make =
            |n: u8, #[cfg_attr(windows, expect(unused_variables))] mode, marker: Option<&str>| {
                let name = format!("in/.deskweave-{n:016x}.part");
                t.write(&format!("{name}/letter"), b"1");
                if let Some(content) = marker {
                    t.write(&format!("{name}/.deskweave-partial"), content);
                }
                #[cfg(unix)]
                fs::set_permissions(t.at(&name), fs::Permissions::from_mode(mode)).expect("chmod");
                make_old(&t.at(&name));
                t.at(&name)
            };
        let theirs = [
            make(1, 0o700, None),
            #[cfg(unix)]
            make(2, 0o755, Some("")),
            make(3, 0o700, Some("something")),
        ];
        let marker = make(5, 0o700, None).join(".deskweave-partial");
        fs::create_dir(&marker).expect("mkdir");
        make_old(marker.parent().expect("a parent"));
        sweep_until_gone(&make(4, 0o700, Some("")));
        assert!(marker.with_file_name("letter").exists());
        for path in theirs {
            assert!(path.join("letter").exists(), "{path:?}");
        }
    }

    #[test]
    fn what_can_be_sent() {
        let t = Try::new();
        t.write("out/v1.2/sub/x", b"12345");
        t.write("file", b"123");
        link(t.at("out/v1.2"), t.at("link"));
        let check = |path: &Path, no_folders| {
            let checked = check_files(vec![t.at("file"), path.to_owned()], no_folders);
            checked.map(|(items, bytes)| {
                let item = &items[1];
                assert_eq!((bytes, items.len()), (3, 2), "a folder is counted later");
                assert_eq!(item.folder, Some((0, 0)));
                item.name()
            })
        };
        for (path, name) in [
            ("out/v1.2", "v1.2"),
            ("out/v1.2/", "v1.2"),
            ("out/v1.2/.", "v1.2"),
            ("out/v1.2/sub/..", "v1.2"),
            ("link", "link"),
        ] {
            assert_eq!(check(&t.at(path), None).expect("a folder"), name, "{path}");
        }
        let e = check(&t.at("out"), Some("Phone")).expect_err("no folders");
        assert_eq!(e.kind(), ErrorKind::IsADirectory);
        assert_eq!(
            e.to_string(),
            "'out' is a folder, and Phone cannot take folders"
        );
        for all in [["/", "/usr/.."], [r"C:\", r"C:\Windows\.."]][usize::from(cfg!(windows))] {
            let e = check(Path::new(all), None).expect_err("the whole disk");
            assert!(e.to_string().contains("whole disk"), "{e}");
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
