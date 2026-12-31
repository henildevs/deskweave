// SPDX-License-Identifier: GPL-3.0-only

//! Files, links and texts from and to paired devices (`kdeconnect.share.request`), and whole folders
//! (`deskweave.files.folder`). Nothing that arrives is ever opened. This is the list of transfers, and
//! receiving; `send.rs` is sending, and `rest.rs` goes on after a break.

mod ask;
#[cfg_attr(windows, path = "windows_dir.rs")]
mod dir;
pub mod disk;
mod folder;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "linux")]
mod menus;
pub mod name;
mod rest;
mod send;
#[cfg(windows)]
mod windows;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io;
use std::net::IpAddr;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use deskweave_core::ipc::ErrorCode;
use log::{debug, info, warn};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::runtime::Handle;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_rustls::client::TlsStream;

use crate::changes::{self, Changes};
use crate::devices::FilesEvent;
use crate::features::{self, Reason, Refusal};
use crate::few::FewMap;
use crate::identity::FilesConfig;
use crate::json::json;
use crate::link::{HANDSHAKE_TIMEOUT, LinkContext};
use crate::memory::release_memory;
use crate::packet::{self, Packet};
use crate::payload::{self, PayloadError, PayloadLimits};
#[cfg(target_os = "linux")]
use crate::trust::TrustedDevice;
use deskweave_core::test_env;
use disk::{Partial, Tree};
use folder::is_too_big;
use rest::{LastJob, Place};

/// What the receiver says while it still writes. The other bytes are in `rest.rs`.
const BUSY: u8 = 0;
/// So long the rest of a job waits for a device that is away.
const REST_WAIT: Duration = Duration::from_secs(24 * 60 * 60);
/// The shortest one between two questions whether that rest may come.
const PAUSE: Duration = Duration::from_secs(2);
const BUFFER_BYTES: usize = 256 * 1024;
/// TwinDesk's `FILE_MAX_BYTES`.
const MAX_FILE_BYTES: u64 = 16 << 40;
const MAX_WAITING: usize = 1024;
/// The list keeps this many finished transfers, and each transfer this many of its files.
const MAX_FINISHED: usize = 20;
const MAX_LISTED_FILES: usize = 20;
const MAX_BATCH: i64 = 1_000_000;
const MAX_TEXT_BYTES: usize = 256 * 1024;
const MAX_URL_BYTES: usize = 8 * 1024;
/// A batch ends when its next file does not come for this long.
const BATCH_GAP: Duration = Duration::from_secs(10);
/// So long the next file of a batch waits for a device whose link has ended. After sleep it is back in about 2 s.
/// Shorter than `BATCH_GAP`, or the batch ends on the other side.
const LINK_WAIT: Duration = Duration::from_secs(8);
/// How long a device may take nothing while a folder is sent, and until it has saved it. A slow stick
/// there needs long for many small files, and until then nothing more fits into the connection.
const FOLDER_WAIT: Duration = Duration::from_secs(5 * 60);
/// While a device works on a folder, it says so this many times in that time: every 10 s.
const BUSY_PER_WAIT: u32 = 30;
/// Its next file can also be in a cloud drive, and then it needs minutes. So many times the limit for a silent
/// connection a job is remembered that has not ended for its sender: 10 min.
const SLOW_FILE: u32 = 20;
/// So long after files were let go here, they can still begin to come. What comes later is something else.
#[cfg(all(target_os = "linux", feature = "icon", feature = "drag"))]
pub const DROP_WAIT: Duration = Duration::from_secs(10);
/// How long turning off, or the end of the program, waits for the disk.
const OFF_WAIT: Duration = Duration::from_secs(2);
const EXIT_WAIT: Duration = Duration::from_secs(1);

/// Gives freed memory back when a batch ends, also when it is broken off. Has to be declared first.
struct ReleaseMemory;

impl Drop for ReleaseMemory {
    fn drop(&mut self) {
        release_memory();
    }
}

/// A task that ends when this is dropped.
struct Task<T>(JoinHandle<T>);

impl<T: 'static> Task<T> {
    fn spawn(future: impl Future<Output = T> + 'static) -> Self {
        Self(crate::task::spawn(future))
    }
}

impl<T> Drop for Task<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

type Connection = Task<Result<TlsStream<TcpStream>, PayloadError>>;

/// An announced file or folder that waits for its turn.
struct Entry {
    /// That of its packet.
    id: i64,
    /// 0 for a question: it has none before its answer.
    transfer: u64,
    /// Only if the sender says it.
    place: Option<Place>,
    name: String,
    /// `None`: unknown, always so for a folder.
    size: Option<u64>,
    /// It is a folder. How many files and folders are in it, and their bytes, says the sender.
    folder: Option<(u64, u64)>,
    /// The sender waits until it is saved.
    is_awaited: bool,
    port: Option<u16>,
    peer_ip: IpAddr,
    modified: Option<SystemTime>,
    /// Only the first waiting entry with content has one.
    connection: Option<Connection>,
    /// The connection could not be made. That the task has ended can also mean the opposite.
    has_failed: Rc<Cell<bool>>,
}

impl Entry {
    /// An empty file, unless its sender waits for the answer.
    fn has_no_connection(&self) -> bool {
        has_no_connection(self.size, self.is_awaited, self.port)
    }
}

fn has_no_connection(size: Option<u64>, is_awaited: bool, port: Option<u16>) -> bool {
    size == Some(0) && !(is_awaited && port.is_some())
}

struct Device {
    waiting: VecDeque<Entry>,
    /// Receives the files one after the other.
    _worker: Task<()>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    Waiting,
    Running,
    Done,
    Failed,
    Cancelled,
}

impl Progress {
    fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    fn is_active(self) -> bool {
        matches!(self, Self::Waiting | Self::Running)
    }
}

/// A file or folder that is written to the disk.
enum Arriving {
    File(Partial),
    Folder(Box<Tree>),
}

struct Received {
    path: PathBuf,
    bytes: u64,
    /// The sender did not know the size, so nobody can say whether the file is complete.
    size_unknown: bool,
    is_folder: bool,
}

/// What became of files, for the words of a pop-up.
#[cfg(all(not(target_os = "macos"), feature = "icon"))]
#[cfg_attr(test, derive(Clone))]
pub struct Dropped {
    /// The number of the transfer: the first one, if others are counted with it.
    pub id: u64,
    pub progress: Progress,
    pub error: Option<Reason>,
    /// How many the sender has said, and how many are here.
    pub files: u64,
    pub done: u64,
    /// As far as it is known.
    pub bytes: Option<u64>,
    pub bytes_done: u64,
    /// Those that are here, or the last ones of many, and how many of them are folders.
    pub paths: Vec<PathBuf>,
    pub folders: u64,
    /// The other side has said that those of ours are saved there.
    pub is_confirmed: bool,
    /// So many more of ours may be there, and nobody has said so: at most one of each job.
    pub unsure: u64,
}

#[cfg(all(not(target_os = "macos"), feature = "icon"))]
impl Dropped {
    fn of(t: &Transfer) -> Option<Self> {
        let What::Files(batch) = &t.what else {
            return None;
        };
        Some(Self {
            id: t.id,
            progress: t.progress,
            error: t.error.clone(),
            files: batch.files,
            done: batch.files_done,
            bytes: batch.bytes,
            bytes_done: batch.bytes_done,
            paths: batch.received.iter().map(|r| r.path.clone()).collect(),
            folders: match t.direction {
                In => batch.received.iter().map(|r| u64::from(r.is_folder)).sum(),
                Out => batch.sent_folders,
            },
            is_confirmed: batch.is_confirmed,
            unsure: batch.is_unanswered.into(),
        })
    }

    /// Together with these. `is_rest`: they are counted already.
    fn add(&mut self, next: Self, is_rest: bool) {
        self.files += if is_rest { 0 } else { next.files };
        self.done += next.done;
        self.bytes_done += next.bytes_done;
        self.folders += next.folders;
        self.is_confirmed &= next.is_confirmed;
        self.unsure += next.unsure;
        self.error = next.error.or(self.error.take());
        self.paths.extend(next.paths);
        let old = self.paths.len().saturating_sub(MAX_LISTED_FILES);
        self.paths.drain(..old);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    In,
    Out,
}
use Direction::{In, Out};

/// What all files of one job of a device say, and which one came first. So its next one is known, and is not mixed
/// up with the same files sent once more: they begin with the first one again.
struct Job {
    files: u64,
    bytes: Option<u64>,
    first: String,
}

impl Job {
    /// Whether what a device announces is a later file of this job. Without the bytes nobody can say.
    fn goes_on(&self, files: u64, bytes: Option<u64>, name: &str) -> bool {
        let is_same = (self.files, self.bytes) == (files, bytes) && bytes.is_some();
        is_same && self.first != name
    }
}

/// A job that was cancelled here before all of its files were announced. During a break of the link the sender
/// does not hear of that, and goes on with the next file.
struct Stopped {
    job: Job,
    /// Until then it can go on.
    until: Instant,
}

/// The last file that a device announced.
struct Offer {
    device: String,
    /// The number of its packet, and the port, as an empty one can have the same number.
    id: (i64, Option<u16>),
    /// It was cancelled here. The sender may not have heard of that.
    is_cancelled: bool,
    /// Tells the sender. One at a time.
    _refusal: Option<Task<()>>,
}

impl Offer {
    fn refuse(&mut self, ip: IpAddr) {
        self.is_cancelled = true;
        let port = self.id.1;
        self._refusal = port.map(|port| Task::spawn(payload::refuse(ip, port)));
    }
}

/// Files that are sent together.
struct Batch {
    /// Only if a device sends it.
    job: Option<Job>,
    files: u64,
    files_done: u64,
    waiting: u64,
    bytes: Option<u64>,
    bytes_done: u64,
    /// The file that moves now.
    name: Option<String>,
    /// How much of it is not here yet. More than that of a folder, whose sender waits until it is saved.
    rest: u64,
    received: VecDeque<Received>,
    /// Files that found no room in the queue.
    left_out: u64,
    /// What is in a sent folder, but cannot be sent: links, pipes, what went away meanwhile.
    skipped: u64,
    /// The bytes in each folder that is sent, in their order, as soon as they are counted.
    folders: Vec<u64>,
    /// How many of them there were, also when it has ended.
    sent_folders: u64,
    /// All of a folder or of the last file is on the way, and the other side still saves it.
    is_saving: bool,
    /// All of a file has left, and nobody knows yet whether it is there. Of a folder only when its answer is lost, or when it
    /// is stopped before that: the stop may come too late.
    is_unanswered: bool,
    /// The other side has said of each sent one that it is saved there.
    is_confirmed: bool,
    /// When the last file ended, or the batch itself, or when it began.
    last_end: Instant,
}

impl Batch {
    fn expects_more(&self) -> bool {
        self.files_done + self.waiting + u64::from(self.name.is_some()) < self.files
    }

    fn is_idle(&self) -> bool {
        self.waiting == 0 && self.name.is_none()
    }
}

enum What {
    Files(Batch),
    Link(String),
    /// The text itself is kept only for the newest one.
    Text {
        bytes: usize,
        text: Option<String>,
    },
}

struct Transfer {
    id: u64,
    device: String,
    direction: Direction,
    /// Unix time in ms. What is left of a job that failed has that of the job, so the app knows that both are one.
    at: i64,
    /// The same moment, for a clock that nobody sets.
    begin: Instant,
    progress: Progress,
    error: Option<Reason>,
    /// Nobody has to say how it ended: somebody did, or sees it, or it needs no word.
    is_told: bool,
    /// Somebody has said that it waits for its device, or sees it. Once for a job.
    is_wait_told: bool,
    /// A pop-up has said it. So one says the end, too, whoever else would have.
    is_wait_said: bool,
    what: What,
    /// Only while files are sent. It ends with this.
    sending: Option<send::Sending>,
}

impl Transfer {
    /// Whether it still goes on, from or to this device.
    fn is_active(&self, device: &str, direction: Direction) -> bool {
        self.progress.is_active() && self.is_with(device, direction)
    }

    fn is_with(&self, device: &str, direction: Direction) -> bool {
        self.direction == direction && self.device == device
    }

    /// Ours, for a device that has to come back first.
    fn is_away(&self) -> bool {
        self.direction == Out && self.progress == Progress::Waiting && self.error.is_some()
    }

    /// Not while it waits for its device, or behind one that does: that can last a day, and nothing else has to wait
    /// for it. Behind one that runs, that one goes on.
    #[cfg(all(feature = "icon", not(target_os = "macos")))]
    fn goes_on(&self) -> bool {
        match self.progress {
            Progress::Waiting => self.direction == In,
            progress => progress.is_active(),
        }
    }

    /// Files that have ended, and nobody has said how.
    #[cfg(all(feature = "icon", not(target_os = "macos")))]
    fn is_news(&self) -> bool {
        let is_file = matches!(self.what, What::Files(_));
        is_file && !self.is_told && !self.progress.is_active()
    }
}

#[derive(Default)]
struct State {
    last_id: u64,
    /// The oldest first.
    transfers: VecDeque<Transfer>,
    /// Those that send to us now.
    devices: FewMap<String, Device>,
    /// The one of each device, unless we could not fetch it. It may be announced again.
    last_offers: Vec<Offer>,
    /// The last one of each device, until its next job.
    stopped: FewMap<String, Stopped>,
    /// Of each device that can go on after a break.
    last_jobs: Vec<LastJob>,
    /// What left the list before anybody was told, for each device and direction, and when its last job began.
    #[cfg(all(not(target_os = "macos"), feature = "icon"))]
    forgotten: Vec<(String, Direction, Instant, Dropped)>,
    changes: Changes,
}

impl State {
    fn add(&mut self, device: &str, direction: Direction, progress: Progress, what: What) -> u64 {
        self.changes.mark(changes::FILES);
        self.last_id += 1;
        self.transfers.push_back(Transfer {
            id: self.last_id,
            device: device.to_owned(),
            direction,
            at: packet::now_millis(),
            begin: Instant::now(),
            progress,
            error: None,
            is_told: false,
            is_wait_told: false,
            is_wait_said: false,
            what,
            sending: None,
        });
        self.forget_old();
        self.last_id
    }

    fn forget_old(&mut self) {
        let finished = |t: &Transfer| !t.progress.is_active();
        let count = self.transfers.iter().filter(|t| finished(t)).count();
        for _ in MAX_FINISHED..count {
            if let Some(oldest) = self.transfers.iter().position(finished) {
                let _old = self.transfers.remove(oldest);
                #[cfg(all(not(target_os = "macos"), feature = "icon"))]
                self.keep_for_later(_old);
            }
        }
    }

    #[cfg(all(not(target_os = "macos"), feature = "icon"))]
    fn keep_for_later(&mut self, old: Option<Transfer>) {
        let Some(t) = old.filter(|t| !t.is_told) else {
            return;
        };
        let Some(files) = Dropped::of(&t) else {
            return;
        };
        let mut all = self.forgotten.iter_mut();
        match all.find(|all| t.is_with(&all.0, all.1)) {
            Some(all) => {
                all.3.add(files, all.2 == t.begin);
                all.2 = t.begin;
            }
            None => (self.forgotten).push((t.device, t.direction, t.begin, files)),
        }
    }

    /// To change it: a watcher is told.
    fn batch(&mut self, id: u64) -> Option<&mut Batch> {
        self.changes.mark(changes::FILES);
        let transfer = self.transfers.iter_mut().rev().find(|t| t.id == id)?;
        match &mut transfer.what {
            What::Files(batch) => Some(batch),
            _ => None,
        }
    }

    /// The batch of this device that still expects files.
    fn open_batch(&mut self, device: &str) -> Option<(u64, &mut Batch)> {
        self.transfers.iter_mut().rev().find_map(|t| {
            let (id, is_active) = (t.id, t.is_active(device, In));
            match &mut t.what {
                What::Files(b) if is_active && b.expects_more() => Some((id, b)),
                _ => None,
            }
        })
    }

    /// The last job of this device goes on, although its batch has ended: the sender needed long for this file.
    fn late_batch(
        &mut self,
        device: &str,
        slow: Duration,
        goes_on: impl Fn(&Job) -> bool,
    ) -> Option<u64> {
        let of_files = |t: &&mut Transfer| {
            t.device == device && t.direction == In && matches!(t.what, What::Files(_))
        };
        let last = self.transfers.iter_mut().rev().find(of_files)?;
        let is_it = match &last.what {
            What::Files(batch)
                if last
                    .error
                    .as_ref()
                    .is_some_and(|e| e.why == Some("incomplete")) =>
            {
                batch.last_end.elapsed() < slow && batch.job.as_ref().is_some_and(&goes_on)
            }
            _ => false,
        };
        is_it.then(|| {
            (last.progress, last.error) = (Progress::Waiting, None);
            last.is_told = false;
            last.id
        })
    }

    /// A file of this job failed, and its sender goes on with the next one. How many are still to come, their bytes, since
    /// when the job runs, and which file was the first of all: with that one the same files come once more.
    fn rest_after_failure(
        &self,
        device: &str,
        slow: Duration,
        goes_on: impl Fn(&Job) -> bool,
    ) -> Option<(u64, Option<u64>, Instant, String)> {
        let mut last = self.transfers.iter().rev();
        let last = last.find(|t| t.is_with(device, In) && matches!(t.what, What::Files(_)))?;
        let What::Files(batch) = &last.what else {
            return None;
        };
        let is_it = last.progress == Progress::Failed && batch.last_end.elapsed() < slow;
        let job = batch.job.as_ref().filter(|job| is_it && goes_on(job))?;
        let rest = batch.files.saturating_sub(batch.files_done + 1);
        (rest > 0).then(|| (rest, None, last.begin, job.first.clone()))
    }

    /// The batch for one more file. `files` and `bytes` are what the sender says of its job, `all` are the bytes if
    /// it begins with this file.
    fn batch_for(
        &mut self,
        device: &str,
        name: &str,
        (files, bytes, all): (u64, Option<u64>, Option<u64>),
        at: Instant,
        slow: Duration,
        begins: bool,
    ) -> u64 {
        let is_late = |job: &Job| job.goes_on(files, bytes, name);
        let mut rest = None;
        // Its sender says so. Else that is only a guess, and an older job could still be open.
        if !begins {
            let open = self.open_batch(device).map(|(id, _)| id);
            if let Some(id) = open.or_else(|| self.late_batch(device, slow, is_late)) {
                return id;
            }
            rest = self.rest_after_failure(device, slow, is_late);
        }
        let (count, all, at, first) = rest.unwrap_or_else(|| (files, all, at, name.to_owned()));
        let mut batch = new_batch(count, all);
        batch.job = Some(Job {
            files,
            bytes,
            first,
        });
        let id = self.add(device, In, Progress::Waiting, What::Files(batch));
        self.belongs_to(at);
        id
    }

    /// The newest one is of the job that began then. If something of that is in the list, both say the same time.
    fn belongs_to(&mut self, begin: Instant) {
        let at = self.transfers.iter().find(|t| t.begin == begin);
        let at = at.map(|t| t.at);
        if let Some(t) = self.transfers.back_mut() {
            (t.begin, t.at) = (begin, at.unwrap_or(t.at));
        }
    }

    #[cfg(all(feature = "icon", not(target_os = "macos")))]
    fn has_news(&self, device: &str) -> bool {
        let mut its = self.transfers.iter().filter(|t| t.device == device);
        its.any(|t| t.goes_on() || t.is_news() || (t.is_away() && !t.is_wait_told))
            || self.forgotten.iter().any(|old| old.0 == device)
    }

    fn end(&mut self, id: u64, progress: Progress, error: Option<Reason>) {
        self.changes.mark(changes::FILES);
        let at = self.transfers.iter().position(|t| t.id == id);
        if let Some(mut t) = at.and_then(|at| self.transfers.remove(at)) {
            t.progress = progress;
            t.error = error;
            t.sending = None;
            // Who sends sees that it goes, and who stops it knows it.
            t.is_told = match progress {
                Progress::Cancelled => true,
                _ if t.is_wait_said => false,
                Progress::Done if t.direction == Out => true,
                _ => t.is_told,
            };
            if let What::Files(batch) = &mut t.what {
                batch.name = None;
                batch.waiting = 0;
                batch.last_end = Instant::now();
                // A stop of a folder that has left as a whole can come too late.
                batch.is_unanswered |= batch.is_saving;
                (batch.folders, batch.is_saving) = (Vec::new(), false);
            }
            // The last one that ended is the last one that is forgotten.
            self.transfers.push_back(t);
        }
        self.forget_old();
    }

    /// Ends the batches whose next file did not come. Called when somebody could notice. How many files there are
    /// is what the sender said for its whole job: it was stopped, or it is gone. It can still go on later.
    fn end_overdue(&mut self, gap: Duration) {
        let overdue = |t: &Transfer| match &t.what {
            What::Files(b)
                if t.is_active(&t.device, In) && b.is_idle() && b.last_end.elapsed() >= gap =>
            {
                Some((t.id, b.left_out))
            }
            _ => None,
        };
        let overdue: Vec<_> = self.transfers.iter().filter_map(overdue).collect();
        for (id, left_out) in overdue {
            let error = match left_out {
                0 => Reason::new("incomplete", "the other files did not come"),
                _ => {
                    let text = format!("too many files at once: {left_out} left out");
                    Reason::new("left_out", text)
                }
            };
            self.end(id, Progress::Failed, Some(error));
        }
    }

    /// The device lets files go here. A job that stopped between two files would take them in, until its time
    /// is over. One that goes on is idle between two files, too, but not for long. `end_overdue` ends none that
    /// has a file.
    #[cfg(feature = "drag")]
    fn end_stopped(&mut self, device: &str, gap: Duration) {
        if let Some((_, batch)) = self.open_batch(device)
            && batch.last_end.elapsed() > Duration::from_secs(1)
            && let Some(over) = batch.last_end.checked_sub(gap)
        {
            batch.last_end = over;
            self.end_overdue(gap);
        }
        // What comes now is no late file of a job that has ended, whenever that was.
        for t in &mut self.transfers {
            if let What::Files(batch) = &mut t.what
                && t.device == device
                && !t.progress.is_active()
            {
                batch.job = None;
            }
        }
    }

    /// Ends everything that a device sends us now, or we it.
    fn end_device(
        &mut self,
        device: &str,
        direction: Direction,
        progress: Progress,
        error: Option<&str>,
    ) {
        if direction == In {
            self.devices.remove(device);
        }
        let active = |t: &&Transfer| t.is_active(device, direction);
        let ids: Vec<u64> = self.transfers.iter().filter(active).map(|t| t.id).collect();
        for id in ids {
            let error = error.map(|text| Reason::new("broken_off", text));
            self.end(id, progress, error);
        }
    }

    /// See [`Files::dropped`].
    #[cfg(all(target_os = "linux", feature = "icon", feature = "drag"))]
    fn dropped(
        &self,
        device: &str,
        direction: Direction,
        let_go: Instant,
        after: u64,
    ) -> Result<Dropped, Option<Instant>> {
        // The device sends one job after the other: the time runs only while no other one goes on.
        let mut until = Some(let_go + DROP_WAIT);
        let mut first: Option<&Transfer> = None;
        for t in &self.transfers {
            let What::Files(batch) = &t.what else {
                continue;
            };
            if t.direction != direction || t.device != device {
                continue;
            }
            if t.begin < let_go || t.id <= after {
                until = match t.progress.is_active() {
                    true => None,
                    false => until.map(|until| until.max(batch.last_end + DROP_WAIT)),
                };
            } else if first.is_none_or(|first| t.id < first.id) {
                // Those that have ended are behind the others.
                first = Some(t);
            }
        }
        let in_time = |t: &&Transfer| until.is_none_or(|until| t.begin < until);
        let first = first.filter(in_time);
        first.and_then(|first| self.whole(first)).ok_or(until)
    }

    /// What became of a job as a whole: its rest after a file that failed goes on as a transfer of its own, and for
    /// people they are one. `first`: the one that has all of its files.
    #[cfg(all(target_os = "linux", feature = "icon", feature = "drag"))]
    fn whole(&self, first: &Transfer) -> Option<Dropped> {
        let mut job = Dropped::of(first)?;
        for t in &self.transfers {
            let is_same = t.begin == first.begin && t.is_with(&first.device, first.direction);
            if let Some(rest) = Dropped::of(t).filter(|_| is_same && t.id != first.id) {
                if rest.progress.is_active() {
                    job.progress = rest.progress;
                }
                job.add(rest, true);
            }
        }
        Some(job)
    }

    /// The first word that is due: about a job that waits, or files that have ended. The other one stays for the next look.
    #[cfg(all(not(target_os = "macos"), feature = "icon"))]
    fn untold_any(
        &mut self,
        waits: &dyn Fn(&str, bool) -> bool,
        (quiet, away): (Duration, Duration),
        from: Option<Instant>,
    ) -> Result<Option<(String, bool, Dropped)>, Instant> {
        let waiting = self.untold_wait(away, from);
        if let Ok(Some(_)) = waiting {
            return waiting;
        }
        match (waiting, self.untold(waits, quiet, from)) {
            (Err(at), Err(other)) => Err(other.min(at)),
            (Err(at), Ok(None)) => Err(at),
            (_, ended) => ended,
        }
    }

    /// A job that waits for its device, once.
    #[cfg(all(not(target_os = "macos"), feature = "icon"))]
    fn untold_wait(
        &mut self,
        away: Duration,
        from: Option<Instant>,
    ) -> Result<Option<(String, bool, Dropped)>, Instant> {
        let mut next: Option<Instant> = None;
        for t in &mut self.transfers {
            let What::Files(batch) = &t.what else {
                continue;
            };
            if t.is_wait_told || !t.is_away() {
                continue;
            }
            let at = Some(batch.last_end + away).max(from);
            if at <= Some(Instant::now()) {
                (t.is_wait_told, t.is_wait_said) = (true, true);
                return Ok(Dropped::of(t).map(|files| (t.device.clone(), false, files)));
            }
            next = next.into_iter().chain(at).min();
        }
        next.map_or(Ok(None), Err)
    }

    /// Takes what has ended without a word: all that one device sent, or all that did not get to it. One that sends
    /// many jobs after each other is waited for until it has been quiet for `quiet`.
    /// `Err`: when it can be told. That is not before `from`. `None`: there is nothing, or something still goes on.
    /// `waits`: nothing yet about what comes from this device, or (`false`) goes there.
    #[cfg(all(not(target_os = "macos"), feature = "icon"))]
    fn untold(
        &mut self,
        waits: &dyn Fn(&str, bool) -> bool,
        quiet: Duration,
        from: Option<Instant>,
    ) -> Result<Option<(String, bool, Dropped)>, Instant> {
        let new = self.transfers.iter().filter(|t| t.is_news());
        let new = new.map(|t| (&*t.device, t.direction));
        let old = self.forgotten.iter().map(|old| (&*old.0, old.1));
        let mut next: Option<(Instant, String, Direction)> = None;
        for (device, direction) in new.chain(old) {
            let with = |t: &&Transfer| t.is_with(device, direction);
            let mut others = self.transfers.iter().filter(with);
            if waits(device, direction == In) || others.any(Transfer::goes_on) {
                continue;
            }
            let ends = self.transfers.iter().filter(with);
            let ends = ends.filter_map(|t| match &t.what {
                What::Files(batch) => Some(batch.last_end + quiet),
                _ => None,
            });
            let at = ends.chain(from).max().unwrap_or_else(Instant::now);
            if next.as_ref().is_none_or(|next| at < next.0) {
                next = Some((at, device.to_owned(), direction));
            }
        }
        let Some((at, device, direction)) = next else {
            return Ok(None);
        };
        if Instant::now() < at {
            return Err(at);
        }
        let (mut all, mut job) = (None, None);
        let mut old = self.forgotten.iter();
        if let Some(old) = old.position(|old| (&old.0, old.1) == (&device, direction)) {
            let old = self.forgotten.swap_remove(old);
            (job, all) = (Some(old.2), Some(old.3));
        }
        let waiting = self
            .transfers
            .iter()
            .find(|t| self.waits(t) && t.device == device);
        let waiting = waiting.map(|t| t.id);
        for t in &mut self.transfers {
            if !t.is_news() || !t.is_with(&device, direction) {
                continue;
            }
            let is_rest = job.replace(t.begin) == Some(t.begin);
            let mut next = Dropped::of(t);
            if let Some(e) = next.as_mut().and_then(|next| next.error.as_mut())
                && waiting == Some(t.id)
            {
                e.why = Some("away");
            }
            match (&mut all, next) {
                (Some(all), Some(next)) => all.add(next, is_rest),
                (all, next) => *all = next,
            }
            t.is_told = true;
        }
        Ok(all.map(|all| (device, direction == In, all)))
    }

    /// All of its files are here.
    #[cfg(any(
        target_os = "macos",
        all(test, target_os = "linux", feature = "icon", feature = "drag")
    ))]
    fn is_done(&self, id: u64) -> bool {
        let is_it = |t: &Transfer| t.id == id && t.progress == Progress::Done;
        self.transfers.iter().any(is_it)
    }

    /// What waits for its turn goes on in another transfer. Returns how many these are.
    fn move_waiting(&mut self, device: &str, from: u64, to: u64) -> u64 {
        let mut count = 0;
        let entries = self.devices.get_mut(device);
        for entry in entries.into_iter().flat_map(|d| &mut d.waiting) {
            if entry.transfer == from {
                entry.transfer = to;
                count += 1;
            }
        }
        count
    }

    /// One file of a batch has ended.
    fn file_ended(&mut self, id: u64, result: Result<Received, Reason>) {
        let Some(batch) = self.batch(id) else {
            return;
        };
        (batch.name, batch.rest) = (None, 0);
        batch.last_end = Instant::now();
        match result {
            Ok(received) => {
                batch.files_done += 1;
                batch.received.push_back(received);
                if batch.received.len() > MAX_LISTED_FILES {
                    batch.received.pop_front();
                }
                if batch.files_done >= batch.files {
                    self.end(id, Progress::Done, None);
                }
            }
            Err(error) => {
                // Its files that already wait go on in a batch of their own.
                let missing = (batch.files - batch.files_done).saturating_sub(1);
                let waiting = batch.waiting;
                let job = batch.job.take_if(|_| waiting > 0);
                let failed = self.transfers.iter().find(|t| t.id == id);
                let device = failed.map(|t| t.device.clone()).unwrap_or_default();
                let begin = failed.map_or_else(Instant::now, |t| t.begin);
                let is_told = failed.is_some_and(|t| t.is_told);
                self.end(id, Progress::Failed, Some(error));
                if waiting > 0 {
                    let mut rest = new_batch(missing, None);
                    (rest.waiting, rest.job) = (waiting, job);
                    let rest = self.add(&device, In, Progress::Waiting, What::Files(rest));
                    self.belongs_to(begin);
                    if let Some(t) = self.transfers.back_mut() {
                        t.is_told = is_told;
                    }
                    if let Some(last) = self.last_job(&device).filter(|last| last.transfer == id) {
                        last.transfer = rest;
                    }
                    self.move_waiting(&device, id, rest);
                }
            }
        }
    }
}

fn new_batch(files: u64, bytes: Option<u64>) -> Batch {
    Batch {
        job: None,
        files,
        files_done: 0,
        waiting: 0,
        bytes,
        bytes_done: 0,
        name: None,
        rest: 0,
        received: VecDeque::new(),
        left_out: 0,
        skipped: 0,
        folders: Vec::new(),
        sent_folders: 0,
        is_saving: false,
        is_unanswered: false,
        is_confirmed: true,
        last_end: Instant::now(),
    }
}

/// What exists only while receiving is on, or sending.
struct Running {
    /// Each task and each disk job has a copy. When the last one is gone, all have ended.
    guard: mpsc::Sender<()>,
    all_ended: mpsc::Receiver<()>,
}

pub struct Files {
    ctx: Rc<LinkContext>,
    limits: PayloadLimits,
    /// Where the next file to send looks for a free port.
    first_port: Cell<u16>,
    batch_gap: Duration,
    folder_wait: Duration,
    link_wait: Duration,
    rest_wait: Duration,
    pause: Duration,
    folder: RefCell<String>,
    state: RefCell<State>,
    /// So that a watcher hears of a batch that ends because its next file does not come.
    batch_ends: RefCell<FewMap<String, Task<()>>>,
    /// One for each direction.
    running: RefCell<[Option<Running>; 2]>,
    /// Listens to the devices while one of the two runs.
    events: RefCell<Option<Task<()>>>,
    #[cfg(target_os = "linux")]
    menus: menus::Menus,
}

impl Files {
    pub fn start(cfg: FilesConfig, limits: PayloadLimits, ctx: &Rc<LinkContext>) -> Rc<Self> {
        let (mut batch_gap, mut folder_wait) = (BATCH_GAP, FOLDER_WAIT);
        let (mut link_wait, mut rest_wait, mut pause) = (LINK_WAIT, REST_WAIT, PAUSE);
        if ctx.is_test() {
            disk::Fake::install_from_env();
            for (name, time) in [
                ("DESKWEAVE_FILES_BATCH_GAP_MS", &mut batch_gap),
                ("DESKWEAVE_FILES_FOLDER_WAIT_MS", &mut folder_wait),
                ("DESKWEAVE_FILES_LINK_WAIT_MS", &mut link_wait),
                ("DESKWEAVE_FILES_REST_WAIT_MS", &mut rest_wait),
                ("DESKWEAVE_FILES_REST_PAUSE_MS", &mut pause),
            ] {
                let ms = test_env::var(name).and_then(|ms| ms.parse().ok());
                *time = ms.map_or(*time, Duration::from_millis);
            }
        }
        let files = Rc::new(Self {
            ctx: Rc::clone(ctx),
            limits,
            first_port: Cell::new(limits.port_min),
            batch_gap,
            folder_wait,
            link_wait,
            rest_wait,
            pause,
            folder: RefCell::new(cfg.folder),
            state: RefCell::new(State {
                changes: ctx.registry.borrow().changes.clone(),
                ..State::default()
            }),
            batch_ends: RefCell::default(),
            running: RefCell::default(),
            events: RefCell::default(),
            #[cfg(target_os = "linux")]
            menus: menus::Menus::new(),
        });
        for (direction, on) in [(In, cfg.receive), (Out, cfg.send)] {
            if on {
                files.turn_on(direction);
            }
        }
        files.update_menus();
        files
    }

    /// Applies these settings. Returns a warning if the disk did not let go in time.
    pub async fn apply(self: &Rc<Self>, cfg: FilesConfig) -> Option<String> {
        *self.folder.borrow_mut() = cfg.folder;
        if !cfg.send {
            self.update_menus(); // turning it off waits for this
        }
        let mut warning = None;
        for (direction, on, slow) in [
            (In, cfg.receive, "a partial file is deleted"),
            (Out, cfg.send, "a file is closed"),
        ] {
            if on {
                self.turn_on(direction);
            } else if !self.turn_off(direction, OFF_WAIT).await {
                warning = Some(format!("the disk is slow; {slow} when it answers"));
            }
        }
        self.update_menus(); // sending may be on only now
        warning
    }

    /// Whether files are on their way from or to this device.
    pub fn is_busy(&self, device: &str) -> bool {
        let mut state = self.state.borrow_mut();
        state.end_overdue(self.batch_gap);
        let active = |t: &Transfer| t.is_active(device, t.direction);
        state.transfers.iter().any(active)
    }

    pub async fn check_folder(path: &str) -> io::Result<()> {
        let path = PathBuf::from(path);
        disk::run(None, move || disk::check_folder(&path)).await
    }

    pub async fn stop(&self) {
        tokio::join!(self.turn_off(In, EXIT_WAIT), self.turn_off(Out, EXIT_WAIT));
    }

    /// For a new task or disk job. `None`: this direction is off.
    fn guard(&self, direction: Direction) -> Option<mpsc::Sender<()>> {
        let running = &self.running.borrow()[direction as usize];
        running.as_ref().map(|r| r.guard.clone())
    }

    fn turn_on(self: &Rc<Self>, direction: Direction) {
        if self.guard(direction).is_some() {
            return;
        }
        let (guard, all_ended) = mpsc::channel(1);
        if direction == In {
            self.sweep(guard.clone());
        }
        self.running.borrow_mut()[direction as usize] = Some(Running { guard, all_ended });
        let mut events = self.events.borrow_mut();
        if events.is_none() {
            let (tx, mut rx) = mpsc::unbounded_channel();
            self.ctx.registry.borrow_mut().set_files_tx(Some(tx));
            let this = Rc::clone(self);
            *events = Some(Task::spawn(async move {
                while let Some(event) = rx.recv().await {
                    this.on_event(event);
                }
            }));
        }
    }

    /// The entries in the file managers: one for each device that may get files. Does nothing while
    /// sending is off.
    fn update_menus(&self) {
        #[cfg(target_os = "linux")]
        if let Some(guard) = self.guard(Out) {
            let registry = self.ctx.registry.borrow();
            // The oldest first: a new device with the same name does not take over the entry.
            let mut devices: Vec<&TrustedDevice> = Vec::new();
            for device in registry.trust.iter() {
                if registry.allows(&device.device_id, features::FILES_SEND) {
                    let at = devices.partition_point(|d| d.paired_at <= device.paired_at);
                    devices.insert(at, device);
                }
            }
            let devices = devices.into_iter();
            let devices = devices.map(|d| (d.device_id.clone(), d.shown_name().to_owned()));
            self.menus.update(devices.collect(), guard);
        }
    }

    fn sweep(&self, guard: mpsc::Sender<()>) {
        let chosen = self.folder.borrow().clone();
        let clean_up = move || {
            if let Err(e) = disk::folder(&chosen).and_then(|folder| disk::sweep(&folder)) {
                debug!("files: no look for old partial files: {}", e.kind());
            }
            drop(guard);
        };
        disk::spawn(&Handle::current(), Box::new(clean_up));
    }

    /// Ends every transfer in this direction and forgets them. `false`: the disk did not answer in
    /// time.
    async fn turn_off(&self, direction: Direction, wait: Duration) -> bool {
        let running = self.running.borrow_mut()[direction as usize].take();
        if self.running.borrow().iter().all(Option::is_none) {
            self.ctx.registry.borrow_mut().set_files_tx(None);
            self.events.take();
        }
        let Some(mut running) = running else {
            return true;
        };
        {
            let mut state = self.state.borrow_mut();
            state.transfers.retain(|t| t.direction != direction);
            state.transfers.shrink_to_fit();
            #[cfg(all(not(target_os = "macos"), feature = "icon"))]
            state.forgotten.retain(|old| old.1 != direction);
            if direction == In {
                state.devices = FewMap::default();
                state.last_offers = Vec::new();
                state.stopped = FewMap::default();
                state.last_jobs = Vec::new();
            }
        }
        drop(running.guard);
        let ended = tokio::time::timeout(wait, running.all_ended.recv());
        ended.await.is_ok()
    }

    fn on_event(self: &Rc<Self>, event: FilesEvent) {
        self.state.borrow_mut().end_overdue(self.batch_gap);
        match event {
            FilesEvent::Packet { device_id, .. } if self.guard(In).is_none() => {
                debug!("files: ignoring a packet from {device_id}, receiving is off");
            }
            FilesEvent::Packet {
                device_id,
                peer_ip,
                packet,
                at,
                is_awaited,
                has_job,
            } => {
                let body = &packet.body;
                if packet.packet_type == packet::TYPE_REST {
                    self.state.borrow_mut().is_over(&device_id);
                } else if packet.packet_type == packet::TYPE_SHARE_UPDATE {
                    self.update_batch(&device_id, &packet);
                } else if packet.packet_type == packet::TYPE_FOLDER
                    || packet.payload_size.is_some()
                    || packet.payload_transfer_info.is_some()
                    || body.contains_key("filename")
                {
                    self.add_file(&device_id, peer_ip, &packet, at, is_awaited, has_job);
                } else if let Some(text) = packet.body_str("text") {
                    self.add_text(&device_id, text);
                } else if let Some(url) = packet.body_str("url") {
                    self.add_link(&device_id, url);
                }
            }
            FilesEvent::NotAllowed { device_id, feature } => {
                let direction = if feature == features::FILES_SEND {
                    Out
                } else {
                    In
                };
                let why = Some("no longer allowed");
                let mut state = self.state.borrow_mut();
                state.end_device(&device_id, direction, Progress::Failed, why);
                if direction == In {
                    // Allowed again, it may come again. Not so after a cancel.
                    state.last_offers.retain(|last| last.device != device_id);
                    state.last_jobs.retain(|last| last.device != device_id);
                }
                self.update_menus();
            }
            FilesEvent::Renamed => self.update_menus(),
            #[cfg(feature = "drag")]
            FilesEvent::Dropped(device_id) => {
                let mut state = self.state.borrow_mut();
                state.end_stopped(&device_id, self.batch_gap);
            }
        }
    }

    fn add_text(&self, device: &str, text: &str) {
        if text.len() > MAX_TEXT_BYTES {
            warn!(
                "files: a text of {} bytes from {device} is too long",
                text.len()
            );
            return;
        }
        info!(
            "files: received a text of {} bytes from {device}",
            text.len()
        );
        let mut state = self.state.borrow_mut();
        for old in &mut state.transfers {
            if let What::Text { text, .. } = &mut old.what {
                *text = None;
            }
        }
        let what = What::Text {
            bytes: text.len(),
            text: Some(text.to_owned()),
        };
        state.add(device, In, Progress::Done, what);
        let registry = self.ctx.registry.borrow();
        registry.put_on_clipboard(device, text);
    }

    fn add_link(&self, device: &str, url: &str) {
        if !is_link(url) {
            warn!("files: a link from {device} is not a web address");
            return;
        }
        info!("files: received a link from {device}");
        let mut state = self.state.borrow_mut();
        state.add(device, In, Progress::Done, What::Link(url.to_owned()));
        self.ctx.registry.borrow().put_on_clipboard(device, url);
    }

    fn update_batch(&self, device: &str, packet: &Packet) {
        let mut state = self.state.borrow_mut();
        let (files, bytes) = (number_of_files(packet), total_bytes(packet));
        let active = |t: &&mut Transfer| t.is_active(device, In);
        let Some(t) = state.transfers.iter_mut().rev().find(active) else {
            if let Some(stopped) = state.stopped.get_mut(device) {
                (stopped.job.files, stopped.job.bytes) = (files, bytes);
            }
            return;
        };
        let id = t.id;
        let Some(batch) = state.batch(id) else {
            return;
        };
        let known = batch.files_done + batch.waiting + u64::from(batch.name.is_some());
        (batch.files, batch.bytes) = (files.max(known), bytes);
        if let Some(job) = &mut batch.job {
            (job.files, job.bytes) = (files, bytes);
        }
        if batch.is_idle() && !batch.expects_more() {
            state.end(id, Progress::Done, None);
        }
    }

    /// The link was replaced, and the sender cannot know that we have this one, or that it was cancelled.
    fn is_known(&self, state: &mut State, offer: &Offer, peer_ip: IpAddr) -> bool {
        let device = &offer.device;
        let is_it = |last: &&mut Offer| last.device == *device && last.id == offer.id;
        let Some(last) = state.last_offers.iter_mut().find(is_it) else {
            return false;
        };
        debug!("files: {device} announced a file again");
        if last.is_cancelled {
            last.refuse(peer_ip);
        }
        // It still waits its turn, and the first call was in vain.
        if let Some(device_state) = state.devices.get_mut(device)
            && let Some(entry) = device_state.waiting.back_mut()
            && entry.has_failed.take()
        {
            (entry.peer_ip, entry.connection) = (peer_ip, None);
            self.connect_first(device, device_state);
        }
        true
    }

    fn add_file(
        self: &Rc<Self>,
        device: &str,
        peer_ip: IpAddr,
        packet: &Packet,
        at: Instant,
        is_awaited: bool,
        has_job: bool,
    ) {
        let Some(guard) = self.guard(In) else {
            return;
        };
        let port = payload::port_in_range(packet, &self.limits).ok();
        let mut state = self.state.borrow_mut();
        let state = &mut *state;
        let offer = Offer {
            device: device.to_owned(),
            id: (packet.id, port),
            is_cancelled: false,
            _refusal: None,
        };
        if packet.body_bool("again") == Some(true) && self.is_known(state, &offer, peer_ip) {
            return;
        }
        let is_folder = packet.packet_type == packet::TYPE_FOLDER;
        let size = announced_size(packet).filter(|_| !is_folder);
        let name = packet.body_str(if is_folder { "name" } else { "filename" });
        let name = name.map(|name| name::clean_name(name, false));
        let name = name.unwrap_or_else(|| packet::now_millis().to_string());
        let (files, bytes) = (number_of_files(packet), total_bytes(packet));
        let is_awaited = is_folder || is_awaited;
        // Without a connection its sender would never hear that it was refused, and call it sent.
        let is_empty = has_no_connection(size, is_awaited, port);
        let has_answer = is_awaited && port.is_some();
        let Ok(place) = Place::of(packet, has_job && has_answer) else {
            debug!("files: {device} asks for the rest of nothing");
            return;
        };
        if place.is_some_and(|place| !state.takes(device, place, files)) {
            Self::refuse(state, offer, peer_ip);
            return;
        }
        let goes_on = |s: &&mut Stopped| {
            let is_it = !is_empty && place.is_none() && s.job.goes_on(files, bytes, &name);
            is_it && Instant::now() < s.until
        };
        if let Some(stopped) = state.stopped.get_mut(device).filter(goes_on) {
            debug!("files: {device} goes on with what was cancelled here");
            // So the sender hears of it. After this moment nothing of that job is on the way any more.
            stopped.until = stopped.until.min(Instant::now() + self.batch_gap / 5);
            Self::refuse(state, offer, peer_ip);
            return;
        }
        let waiting = state.devices.get(device).map_or(0, |d| d.waiting.len());
        if waiting >= MAX_WAITING {
            warn!("files: too many files wait from {device}; one is left out");
            if let Some((_, batch)) = state.open_batch(device) {
                batch.left_out += 1;
            }
            return;
        }
        let number = |key| u64::try_from(packet.body_i64(key).unwrap_or(0)).unwrap_or(0);
        let folder = is_folder.then(|| (number("entries"), number("bytes")));
        let transfer = match place {
            Some(place) if place.is_question() => 0,
            _ => {
                let slow = self.limits.timeout * SLOW_FILE;
                let all = bytes.or(size.filter(|_| files == 1));
                let begins = place.is_some_and(|place| place.is_first());
                state.batch_for(device, &name, (files, bytes, all), at, slow, begins)
            }
        };
        if let Some(batch) = state.batch(transfer) {
            batch.waiting += 1;
            if let Some(last) = state
                .last_job(device)
                .filter(|last| place.is_some_and(|place| last.number == place.job))
            {
                last.transfer = transfer;
            }
        }
        // An empty one can be of either job, except the first of it: then the same files are sent once more.
        let is_first = |s: &Stopped| s.job.first == name;
        if !is_empty || state.stopped.get(device).is_some_and(is_first) {
            state.stopped.remove(device);
        }
        state.last_offers.retain(|last| last.device != device);
        state.last_offers.push(offer);
        let entry = Entry {
            id: packet.id,
            transfer,
            place,
            name,
            size,
            folder,
            is_awaited,
            port,
            peer_ip,
            modified: modified_time(packet),
            connection: None,
            has_failed: Rc::default(),
        };
        let device_state = state.devices.get_or_insert_with(device.to_owned(), || {
            let worker = Rc::clone(self).work(device.to_owned(), guard);
            Device {
                waiting: VecDeque::new(),
                _worker: Task::spawn(worker),
            }
        });
        device_state.waiting.push_back(entry);
        self.connect_first(device, device_state);
    }

    /// Connects for the first waiting file, before its turn: the sender gives up after some seconds
    /// without a connection.
    fn connect_first(&self, device: &str, state: &mut Device) {
        let first = state.waiting.iter_mut().find(|e| !e.has_no_connection());
        let Some(entry) = first else {
            return;
        };
        let (Some(port), None) = (entry.port, &entry.connection) else {
            return;
        };
        let registry = self.ctx.registry.borrow();
        let Some(cert) = registry.devices.get(device).map(|d| d.cert_der.clone()) else {
            return;
        };
        let (cfg, ip) = (Arc::clone(&self.ctx.client_cfg), entry.peer_ip);
        let has_failed = Rc::clone(&entry.has_failed);
        entry.connection = Some(Task::spawn(async move {
            // The sender may answer only when the file before this one is done.
            let connection = payload::dial(cfg, ip, port, &cert, Duration::MAX).await;
            has_failed.set(connection.is_err());
            connection
        }));
    }

    /// Receives the files of one device until none waits.
    async fn work(self: Rc<Self>, device: String, guard: mpsc::Sender<()>) {
        let _release = ReleaseMemory;
        while let Some(mut entry) = self.next_file(&device) {
            let result = self.receive(&device, &mut entry, &guard).await;
            let Some(result) = result.transpose() else {
                continue;
            };
            let id = entry.transfer;
            match &result {
                Ok(file) => info!("files: received {} bytes from {device}", file.bytes),
                Err(e) => warn!("files: a file or folder from {device} failed: {}", e.text),
            }
            #[cfg(target_os = "macos")]
            let path = result.as_ref().ok().map(|file| file.path.clone());
            let mut state = self.state.borrow_mut();
            if let Some(place) = entry.place {
                state.place_ended(&device, place, result.as_ref().err());
            }
            state.file_ended(id, result);
            #[cfg(target_os = "macos")]
            if let (Some(path), true) = (path, state.is_done(id)) {
                let job = move || macos::say_arrived(&path);
                disk::spawn(&Handle::current(), Box::new(job));
            }
            if state.open_batch(&device).is_some_and(|(_, b)| b.is_idle()) {
                let (changes, gap) = (state.changes.clone(), self.batch_gap);
                let end = Task::spawn(async move {
                    tokio::time::sleep(gap).await;
                    changes.mark(changes::FILES);
                });
                self.batch_ends.borrow_mut().insert(device.clone(), end);
            }
        }
    }

    fn next_file(&self, device: &str) -> Option<Entry> {
        let mut state = self.state.borrow_mut();
        let device_state = state.devices.get_mut(device)?;
        let Some(entry) = device_state.waiting.pop_front() else {
            state.devices.remove(device);
            return None;
        };
        self.connect_first(device, device_state);
        if let Some(t) = state.transfers.iter_mut().find(|t| t.id == entry.transfer) {
            t.progress = Progress::Running;
        }
        if let Some(batch) = state.batch(entry.transfer) {
            batch.waiting = batch.waiting.saturating_sub(1);
            batch.name = Some(entry.name.clone());
            batch.rest = entry.size.unwrap_or(u64::MAX);
        }
        Some(entry)
    }

    /// After a short break the link comes back. The transfers of a device that is unpaired end meanwhile.
    async fn wait_for_link(&self, device: &str, limit: Duration) {
        let is_away = || {
            let registry = self.ctx.registry.borrow();
            let device = registry.devices.get(device);
            device.is_some_and(|d| d.link.is_none())
        };
        let mut changes = self.ctx.registry.borrow().changes.subscribe();
        let back = async { while is_away() && changes.changed().await.is_ok() {} };
        let _ = tokio::time::timeout(limit, back).await;
    }

    /// The connection for this file, `None` for an empty one.
    async fn connect(
        &self,
        device: &str,
        entry: &mut Entry,
    ) -> Result<Option<TlsStream<TcpStream>>, Reason> {
        // Only a file behind another one waits. If that is in vain, the rest becomes a new batch, and its first
        // file does not wait: else each of a thousand would.
        let done = self
            .state
            .borrow_mut()
            .batch(entry.transfer)
            .map(|b| b.files_done);
        if done > Some(0) {
            self.wait_for_link(device, self.link_wait).await;
        }
        if !self.ctx.registry.borrow().has_link(device) {
            return Err(Reason::new("broken_off", "the device is not connected"));
        }
        if entry.has_no_connection() {
            return Ok(None);
        }
        let mut connection = entry.connection.take().ok_or("no usable port")?;
        let connected = tokio::time::timeout(HANDSHAKE_TIMEOUT, &mut connection.0).await;
        let connected = connected.unwrap_or(Ok(Err(PayloadError::NoAnswer)));
        match connected.map_err(|e| e.to_string())? {
            Ok(stream) => Ok(Some(stream)),
            Err(PayloadError::NoAnswer) => {
                let msg = "could not connect to fetch the file. A firewall on the sending computer \
                           may block deskweaved.";
                Err(Reason::new("no_answer", msg))
            }
            Err(e) => Err(Reason::new("broken_off", e.to_string())),
        }
    }

    /// `None`: it was only a question, and its file does not come.
    async fn receive(
        &self,
        device: &str,
        entry: &mut Entry,
        guard: &mpsc::Sender<()>,
    ) -> Result<Option<Received>, Reason> {
        let connected = self.connect(device, entry).await;
        if connected.is_err() {
            // If it is announced again, that is a new try.
            let offers = &mut self.state.borrow_mut().last_offers;
            offers.retain(|last| last.device != device || last.id != (entry.id, entry.port));
        }
        let mut stream = connected?;
        if let (Some(place), Some(stream)) = (entry.place, &mut stream)
            && place.is_question()
            && !self.goes_on(device, entry, place, stream).await
        {
            return Ok(None);
        }
        let (name, modified) = (std::mem::take(&mut entry.name), entry.modified);
        let chosen = self.folder.borrow().clone();
        let Some(mut stream) = stream else {
            let job = move || disk::create_empty(&disk::folder(&chosen)?, &name, modified);
            let path = disk::run(Some(guard.clone()), job).await;
            return Ok(Some(Received {
                path: path?,
                bytes: 0,
                size_unknown: false,
                is_folder: false,
            }));
        };
        // Only now: a sender whose connection closes stops at once, one without waits.
        if entry.size.is_some_and(|size| size > MAX_FILE_BYTES) {
            return Err("the file is too big".into());
        }
        let (size, pool, held) = (entry.size.unwrap_or(0), Handle::current(), guard.clone());
        let (folder, title) = (entry.folder, name.clone());
        let is_folder = folder.is_some();
        let create = move || {
            let to = disk::folder(&chosen)?;
            Ok(match folder {
                None => Arriving::File(Partial::create(to, size, pool, held)?),
                Some(size) => Arriving::Folder(Tree::create(to, title, size, pool, held)?.into()),
            })
        };
        let created = disk::run(Some(guard.clone()), create).await;
        let created = created.map_err(why_not_saved)?;
        let is_awaited = entry.is_awaited;
        let copied = self.copy(entry.transfer, &mut stream, created, is_awaited, guard);
        let (arrived, bytes, closed) = copied.await.map_err(why_not_saved)?;
        let complete = match (entry.size, &arrived) {
            // However it ends, and whoever sends it. Who stops it now cannot be told from who is only gone, and a whole
            // file that is thrown away is worse than one that comes after all. More is kept, too: a phone announces
            // what its media library says, and sends the real file.
            (Some(size), _) => bytes >= size,
            (None, Arriving::File(_)) => closed,
            (None, Arriving::Folder(tree)) => closed && tree.is_complete() && !is_reset(&stream),
        };
        if !complete {
            let what = if is_folder { "folder" } else { "file" };
            let text = format!("the {what} is incomplete after {bytes} bytes");
            return Err(Reason::new("broken_off", text));
        }
        // A cancel drops this, and then no file appears any more.
        let wanted = Arc::new(());
        let still = Arc::downgrade(&wanted);
        let finish = move || match arrived {
            Arriving::File(partial) => partial.finish(&name, modified, &still),
            Arriving::Folder(tree) => tree.finish(&still),
        };
        let path = disk::run(Some(guard.clone()), finish).await?;
        drop(wanted);
        if is_awaited {
            // The sender waits for this. Without it, it hears that something went wrong here.
            self.close(&mut stream).await;
        }
        Ok(Some(Received {
            path,
            bytes,
            size_unknown: entry.size.is_none() && !is_folder,
            is_folder,
        }))
    }

    /// Copies until the stream ends. Returns the file or folder, how many bytes its files have, and
    /// whether the end was proper.
    async fn copy(
        &self,
        transfer: u64,
        stream: &mut TlsStream<TcpStream>,
        mut arriving: Arriving,
        is_awaited: bool,
        guard: &mpsc::Sender<()>,
    ) -> io::Result<(Arriving, u64, bool)> {
        let mut buffer: Vec<u8> = Vec::with_capacity(BUFFER_BYTES);
        let (mut bytes, mut end) = (0, None);
        let is_file = matches!(arriving, Arriving::File(_));
        let mut said_busy = Instant::now();
        let mut wait = self.limits.timeout;
        if !is_file {
            // After a break the sender counts a folder once more, and only behind our answer: it must not send what
            // somebody has put there meanwhile. It waits as long for our disk.
            wait = wait.max(self.folder_wait);
        }
        let mut arrived = |n: u64| {
            bytes += n;
            if let Some(batch) = self.state.borrow_mut().batch(transfer) {
                batch.bytes_done += n;
                batch.rest = batch.rest.saturating_sub(n);
            }
        };
        loop {
            while end.is_none() && buffer.len() < buffer.capacity() {
                let read = stream.read_buf(&mut buffer);
                match tokio::time::timeout(wait, read).await {
                    Ok(Ok(0)) => end = Some(true),
                    Ok(Ok(n)) if is_file => arrived(n as u64),
                    Ok(Ok(_)) => {}
                    // An error, or silence.
                    Ok(Err(_)) | Err(_) => end = Some(false),
                }
                wait = self.limits.timeout;
            }
            if !buffer.is_empty() {
                let content;
                let write = move || {
                    let content = match &mut arriving {
                        Arriving::File(partial) => {
                            partial.write(&buffer)?;
                            buffer.clear();
                            0 // counted already
                        }
                        // It may leave something for the next time.
                        Arriving::Folder(tree) => tree.write(&mut buffer)?,
                    };
                    // If nobody waits for it any more, the buffer goes first: the other one gives the
                    // freed memory back.
                    Ok((buffer, arriving, content))
                };
                (buffer, arriving, content) = disk::run(Some(guard.clone()), write).await?;
                arrived(content);
                if !is_file {
                    // The end may be here already, and the sender has stopped it after that.
                    if is_reset(stream) || !self.say_busy(stream, &mut said_busy).await {
                        return Ok((arriving, bytes, false));
                    }
                } else if is_awaited {
                    self.say_busy(stream, &mut said_busy).await; // if it has gone, the next read says so
                }
            }
            if let (Some(closed), true) = (end, buffer.is_empty()) {
                return Ok((arriving, bytes, closed));
            }
        }
    }

    /// Every trip to the disk was some progress. The sender hears of it now and then, because it waits
    /// until all is saved, and a slow disk can need long for what is on the way. `false`: it has
    /// gone.
    async fn say_busy(&self, stream: &mut TlsStream<TcpStream>, last: &mut Instant) -> bool {
        if last.elapsed() < self.folder_wait / BUSY_PER_WAIT {
            return true;
        }
        *last = Instant::now();
        self.say(stream, BUSY).await
    }

    /// `false`: it has gone.
    async fn say(&self, stream: &mut TlsStream<TcpStream>, byte: u8) -> bool {
        let say = async {
            stream.write_all(&[byte]).await?;
            stream.flush().await
        };
        let said = tokio::time::timeout(self.limits.timeout, say).await;
        matches!(said, Ok(Ok(())))
    }

    /// Ends properly, and lets the other side end first: if something of it is still unread, Windows takes back
    /// what we have said.
    async fn close(&self, stream: &mut TlsStream<TcpStream>) {
        let close = async {
            stream.shutdown().await?;
            // Not one that goes on and on.
            for _ in 0..64 {
                if stream.read(&mut [0; 64]).await? == 0 {
                    break;
                }
            }
            io::Result::Ok(())
        };
        let _ = tokio::time::timeout(self.limits.timeout, close).await;
    }

    /// Stops a transfer that has not ended. If it comes from a device, all else that the device
    /// sends us now is stopped too.
    pub fn cancel(&self, id: u64) -> Result<(), Refusal> {
        let mut state = self.state.borrow_mut();
        if state.stop_rest(id) {
            return Ok(());
        }
        let active = |t: &&Transfer| t.id == id && t.progress.is_active();
        let device = state
            .transfers
            .iter()
            .find(active)
            .map(|t| (t.device.clone(), t.direction));
        let (device, direction) = device
            .ok_or_else(|| format!("no transfer {id} is running"))
            .map_err(|msg| Refusal(ErrorCode::NotFound, msg, None))?;
        match direction {
            In => {
                if let Some(last) = state.last_job(&device) {
                    last.is_stopped = true;
                }
                let open = state.open_batch(&device);
                if let Some((_, batch)) = open
                    && let Some(job) = batch.job.take()
                {
                    // A connection that closes ends the job there, but not surely: all of a small file can be
                    // on its way already, and the network gone for a moment.
                    let times = if batch.rest > 0 { 1 } else { SLOW_FILE };
                    let until = Instant::now() + self.limits.timeout * times;
                    state.stopped.insert(device.clone(), Stopped { job, until });
                }
                // While something waits or moves, the last file is not here yet.
                if state.devices.has(&device) {
                    let mut last = state.last_offers.iter_mut();
                    if let Some(last) = last.find(|last| last.device == device) {
                        last.is_cancelled = true;
                    }
                }
                state.end_device(&device, In, Progress::Cancelled, None);
            }
            Out => {
                // Not one that still stands behind another: that one goes on.
                let has_begun = |t: &Transfer| t.progress == Progress::Running || t.error.is_some();
                if state.transfers.iter().any(|t| t.id == id && has_begun(t)) {
                    self.say_over(&device);
                }
                let is_unsure = state
                    .batch(id)
                    .is_some_and(|batch| batch.is_unanswered || batch.is_saving);
                let text = "it was stopped, but one file may have arrived";
                let unsure = is_unsure.then(|| Reason::new("unanswered", text));
                state.end(id, Progress::Cancelled, unsure);
            }
        }
        Ok(())
    }

    /// What has not ended: its number, the device, and whether it comes from there.
    pub fn moving(&self) -> Vec<(u64, String, bool)> {
        let mut state = self.state.borrow_mut();
        state.end_overdue(self.batch_gap);
        let active = state.transfers.iter().filter(|t| t.progress.is_active());
        let about = |t: &Transfer| (t.id, t.device.clone(), t.direction == In);
        active.map(about).collect()
    }

    /// Whether files from or to this device still go on, or nobody has said yet how they ended.
    #[cfg(all(feature = "icon", not(target_os = "macos")))]
    pub fn has_news(&self, device: &str) -> bool {
        self.state.borrow().has_news(device)
    }

    /// See [`State::untold`], and the same for a job that waits for its device: after `away`, as nobody hears of a
    /// computer that is gone for a shorter time.
    #[cfg(all(not(target_os = "macos"), feature = "icon"))]
    pub fn untold(
        &self,
        waits: &dyn Fn(&str, bool) -> bool,
        (quiet, away): (Duration, Duration),
        from: Option<Instant>,
    ) -> Result<Option<(String, bool, Dropped)>, Instant> {
        let mut state = self.state.borrow_mut();
        state.untold_any(waits, (quiet, away), from)
    }

    /// The jobs that wait for a device that has to come back.
    #[cfg(all(target_os = "linux", feature = "icon"))]
    pub fn waiting(&self) -> Vec<u64> {
        let state = self.state.borrow();
        let away = state.transfers.iter().filter(|t| t.is_away());
        away.map(|t| t.id).collect()
    }

    /// The terminal says how this one ends, and also that it waits.
    pub fn is_watched(&self, id: u64) {
        self.told(Some(id));
        let mut state = self.state.borrow_mut();
        let it = state.transfers.iter_mut().find(|t| t.id == id);
        if let Some(t) = it {
            t.is_wait_told = true;
        }
    }

    /// Somebody else says how this one ends, or has said it, together with what is left of its job after a file that
    /// failed. `None`: that of all that have ended.
    pub fn told(&self, id: Option<u64>) {
        let mut state = self.state.borrow_mut();
        #[cfg(all(not(target_os = "macos"), feature = "icon"))]
        if id.is_none() {
            state.forgotten = Vec::new();
        }
        let it = state.transfers.iter().find(|t| Some(t.id) == id);
        let job = it.map(|t| (t.begin, t.device.clone(), t.direction));
        for t in &mut state.transfers {
            t.is_told |= match &job {
                Some((begin, device, direction)) => {
                    t.begin == *begin && t.is_with(device, *direction)
                }
                None => id.is_none() && !t.progress.is_active(),
            };
            t.is_wait_told |= id.is_none() && t.is_away();
        }
    }

    /// Nothing of this was sent, and who wanted it does not look: it came from the menu of the file manager.
    #[cfg(all(target_os = "linux", feature = "icon"))]
    pub fn refused(&self, device: &str, (files, folders): (u64, u64), why: Refusal) {
        let mut state = self.state.borrow_mut();
        let mut batch = new_batch(files, None);
        batch.sent_folders = folders;
        let id = state.add(device, Out, Progress::Failed, What::Files(batch));
        let is_it = |t: &&mut Transfer| t.id == id;
        if let Some(t) = state.transfers.iter_mut().rev().find(is_it) {
            t.error = Some(Reason {
                text: why.1,
                why: why.2,
            });
        }
    }

    /// The files that were let go at `let_go`, here if they come `from_there`, or else on this device: what began
    /// first after that. The drag before it has the transfer `after`.
    /// `Err`: nothing yet, and until when it can still come. `None`: that is open, because the device still sends
    /// something else. Asked only until it is found: the answer needs what the device sent before, and the list
    /// may forget that.
    #[cfg(all(target_os = "linux", feature = "icon", feature = "drag"))]
    pub fn dropped(
        &self,
        device: &str,
        from_there: bool,
        let_go: Instant,
        after: u64,
    ) -> Result<Dropped, Option<Instant>> {
        let mut state = self.state.borrow_mut();
        state.end_overdue(self.batch_gap);
        state.dropped(device, if from_there { In } else { Out }, let_go, after)
    }

    /// What [`Files::dropped`] has found, by its number. `None`: it has ended, and so many others after it that
    /// the list has forgotten it. What still goes on is never forgotten. Or a pop-up has said that it waits, which then says
    /// its end, too.
    #[cfg(all(target_os = "linux", feature = "icon", feature = "drag"))]
    pub fn found(&self, id: u64) -> Option<Dropped> {
        let mut state = self.state.borrow_mut();
        state.end_overdue(self.batch_gap);
        let mut all = state.transfers.iter();
        let transfer = all.find(|t| t.id == id && !t.is_wait_said)?;
        state.whole(transfer)
    }

    /// Where received files go now. It asks the disk.
    #[cfg(all(target_os = "linux", feature = "icon", feature = "drag"))]
    pub async fn receive_folder(&self) -> Option<PathBuf> {
        let chosen = self.folder.borrow().clone();
        disk::run(None, move || disk::folder(&chosen)).await.ok()
    }

    /// The newest received text, if it is still in the list.
    pub fn text(&self) -> Option<String> {
        let state = self.state.borrow();
        state.transfers.iter().rev().find_map(|t| match &t.what {
            What::Text { text, .. } => text.clone(),
            _ => None,
        })
    }

    /// The answer of the control command `files`.
    pub async fn status(&self) -> Value {
        let chosen = self.folder.borrow().clone();
        let wanted = PathBuf::from(&chosen);
        let folder = disk::run(None, move || disk::folder(&chosen)).await.ok();
        let is_missing = !wanted.as_os_str().is_empty() && folder.as_ref() != Some(&wanted);
        let mut state = self.state.borrow_mut();
        state.end_overdue(self.batch_gap);
        let to_json = |t: &Transfer| {
            let mut entry = to_json(t);
            entry["restMayCome"] = json!(state.waits(t));
            entry
        };
        let transfers: Vec<Value> = state.transfers.iter().rev().map(to_json).collect();
        json!({
            "receive": self.guard(In).is_some(),
            "send": self.guard(Out).is_some(),
            "folder": folder,
            "why": is_missing.then_some("folder_missing"),
            "transfers": transfers,
        })
    }
}

fn to_json(t: &Transfer) -> Value {
    let mut entry = json!({
        "id": t.id,
        "direction": if t.direction == In { "in" } else { "out" },
        "device": t.device,
        "at": t.at,
        "state": t.progress.as_str(),
    });
    match &t.what {
        What::Link(url) => {
            entry["kind"] = json!("link");
            entry["url"] = json!(url);
        }
        What::Text { bytes, .. } => {
            entry["kind"] = json!("text");
            entry["bytes"] = json!(bytes);
        }
        What::Files(batch) => {
            let received = batch.received.iter().map(|file| {
                json!({
                    "path": file.path,
                    "bytes": file.bytes,
                    "sizeUnknown": file.size_unknown,
                    "isFolder": file.is_folder,
                })
            });
            entry["kind"] = json!("file");
            entry["name"] = json!(batch.name);
            entry["files"] = json!(batch.files);
            entry["filesDone"] = json!(batch.files_done);
            entry["bytes"] = json!(batch.bytes);
            entry["bytesDone"] = json!(batch.bytes_done);
            entry["skipped"] = json!(batch.skipped);
            entry["folders"] = json!(batch.folders);
            entry["saving"] = json!(batch.is_saving);
            let is_confirmed = batch.is_confirmed && batch.files_done > 0;
            entry["confirmed"] = json!(t.direction == Out && is_confirmed);
            entry["unsure"] = json!(batch.is_unanswered);
            entry["received"] = received.collect();
            entry["error"] = json!(t.error.as_ref().map(|e| &e.text));
            entry["why"] = json!(t.error.as_ref().and_then(|e| e.why));
        }
    }
    entry
}

/// The sender stopped it. After its end nothing else tells: what came before can still be read.
fn is_reset(stream: &TlsStream<TcpStream>) -> bool {
    let stream = stream.get_ref().0;
    // Windows knows it, but says so only to somebody who reads.
    #[cfg(windows)]
    let is_reset = {
        let read = socket2::SockRef::from(stream).peek(&mut [std::mem::MaybeUninit::uninit()]);
        read.is_err_and(|e| e.kind() != io::ErrorKind::WouldBlock)
    };
    #[cfg(unix)]
    let is_reset = !matches!(stream.take_error(), Ok(None));
    is_reset
}

fn why_not_saved(e: io::Error) -> Reason {
    match e.kind() {
        _ if is_too_big(&e) => Reason::new("folder_too_big", e.to_string()),
        io::ErrorKind::InvalidData => Reason::new("broken_off", e.to_string()),
        _ => e.into(),
    }
}

fn is_link(url: &str) -> bool {
    (url.starts_with("http://") || url.starts_with("https://"))
        && url.len() <= MAX_URL_BYTES
        && !url.chars().any(|c| c.is_control() || name::hides_text(c))
}

/// The announced size of a file: 0 if there is none, `None` if the sender does not know it.
fn announced_size(packet: &Packet) -> Option<u64> {
    match packet.payload_size.unwrap_or(0) {
        -1 => None,
        // Refused as too big when its turn comes.
        size => Some(u64::try_from(size).unwrap_or(u64::MAX)),
    }
}

fn number_of_files(packet: &Packet) -> u64 {
    let files = packet.body_i64("numberOfFiles").unwrap_or(1);
    files.clamp(1, MAX_BATCH).unsigned_abs()
}

fn total_bytes(packet: &Packet) -> Option<u64> {
    u64::try_from(packet.body_i64("totalPayloadSize")?).ok()
}

/// A time that this system can hold; the other device can send any number.
fn modified_time(packet: &Packet) -> Option<SystemTime> {
    let ms = u64::try_from(packet.body_i64("lastModified")?).ok()?;
    let time = SystemTime::UNIX_EPOCH.checked_add(Duration::from_millis(ms))?;
    (ms > 0).then_some(time)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(size: Option<i64>, body: Value) -> Packet {
        let mut packet = Packet::ping(None);
        packet.payload_size = size;
        packet.body = body.as_object().cloned().expect("a body");
        packet
    }

    #[test]
    fn numbers_from_the_network_are_taken_only_if_they_make_sense() {
        for (size, announced) in [
            (None, Some(0)),
            (Some(0), Some(0)),
            (Some(7), Some(7)),
            (Some(-1), None),
            (Some(-2), Some(u64::MAX)),
            (Some(i64::MIN), Some(u64::MAX)),
            (Some(i64::MAX), Some(i64::MAX.unsigned_abs())),
        ] {
            assert_eq!(announced_size(&packet(size, json!({}))), announced);
        }
        for (files, number) in [
            (json!(0), 1),
            (json!(-5), 1),
            (json!(7), 7),
            (json!(i64::MAX), 1_000_000),
            (json!("7"), 1),
        ] {
            let packet = packet(None, json!({ "numberOfFiles": files }));
            assert_eq!(number_of_files(&packet), number);
        }
        let time = |ms: Value| modified_time(&packet(None, json!({ "lastModified": ms })));
        let one = SystemTime::UNIX_EPOCH + Duration::from_millis(1);
        assert_eq!(time(json!(1)), Some(one));
        for wrong in [json!(0), json!(-1), json!("1"), json!(1.5), Value::Null] {
            assert_eq!(time(wrong), None);
        }
        let _ = time(json!(i64::MAX)); // no panic
        let total = |bytes: i64| total_bytes(&packet(None, json!({ "totalPayloadSize": bytes })));
        assert_eq!((total(5), total(-1)), (Some(5), None));
    }

    #[test]
    #[cfg(all(target_os = "linux", feature = "icon", feature = "drag"))]
    fn only_the_first_files_after_the_button_was_let_go_are_the_drop() {
        /// The device, the direction, when it began and ended, in seconds after that, and its number of files.
        type Job = (&'static str, Direction, i64, Option<i64>, u64);
        let let_go = Instant::now() + Duration::from_secs(100);
        let begin = let_go - Duration::from_secs(10);
        let at = |s: i64| begin + Duration::from_secs((10 + s).unsigned_abs());
        // The number of files of the drop, or until when it can still come.
        let drop = |jobs: &[Job]| {
            let mut state = State::default();
            for &(device, direction, .., files) in jobs {
                let batch = What::Files(new_batch(files, None));
                state.add(device, direction, Progress::Waiting, batch);
            }
            for (id, &(_, _, began, ended, _)) in (1..).zip(jobs) {
                if ended.is_some() {
                    state.end(id, Progress::Done, None);
                }
                let job = state.transfers.iter_mut().find(|t| t.id == id);
                let job = job.expect("it is there");
                job.begin = at(began);
                if let (What::Files(batch), Some(ended)) = (&mut job.what, ended) {
                    batch.last_end = at(ended);
                }
            }
            state.add("a", In, Progress::Done, What::Link(String::new()));
            let dropped = state.dropped("a", In, let_go, 0);
            dropped
                .map(|dropped| dropped.files)
                .map_err(|until| until.map(|until| until.duration_since(let_go).as_secs()))
        };
        let nothing_yet = Err(Some(10));
        assert_eq!(drop(&[]), nothing_yet);
        assert_eq!(drop(&[("a", In, 0, None, 3)]), Ok(3));
        assert_eq!(drop(&[("a", In, 9, Some(11), 3)]), Ok(3));
        // Too late, from another device, to it, or older.
        assert_eq!(drop(&[("a", In, 10, None, 3)]), nothing_yet);
        assert_eq!(drop(&[("b", In, 1, None, 3)]), nothing_yet);
        assert_eq!(drop(&[("a", Out, 1, None, 3)]), nothing_yet);
        assert_eq!(drop(&[("a", In, -9, Some(-5), 3)]), nothing_yet);
        // The first one, also when the second has not ended.
        let first = ("a", In, 1, Some(2), 3);
        assert_eq!(drop(&[first, ("a", In, 2, None, 4)]), Ok(3));
        // Of two drags each has its own, also if both were let go before the first one began.
        let mut state = State::default();
        let now = Instant::now();
        for files in [3, 4] {
            let batch = What::Files(new_batch(files, None));
            state.add("a", In, Progress::Waiting, batch);
        }
        let files = |after| {
            let dropped = state.dropped("a", In, now, after);
            dropped.map(|d| (d.id, d.files)).map_err(|_| ())
        };
        assert_eq!([0, 1, 2].map(files), [Ok((1, 3)), Ok((2, 4)), Err(())]);
        // Behind something else the time begins when that has ended.
        let large = ("a", In, -9, Some(60), 1);
        assert_eq!(drop(&[("a", In, -9, None, 1)]), Err(None));
        assert_eq!(drop(&[large]), Err(Some(70)));
        assert_eq!(drop(&[large, ("a", In, 69, None, 3)]), Ok(3));
        assert_eq!(drop(&[large, ("a", In, 70, None, 3)]), Err(Some(70)));
        // Two behind it.
        let second = ("a", In, -8, None, 2);
        assert_eq!(drop(&[large, second]), Err(None));
        // What goes on from another device, or to it, does not count.
        for other in [("b", In, -9, None, 1), ("a", Out, -9, None, 1)] {
            assert_eq!(drop(&[other]), nothing_yet);
        }
        // What is left of an older job, whose first file fails now, is no drop.
        let let_go = Instant::now();
        let mut state = State::default();
        let mut older = new_batch(3, None);
        older.waiting = 1;
        let id = state.add("a", In, Progress::Running, What::Files(older));
        state.transfers[0].begin -= Duration::from_secs(1);
        state.file_ended(id, Err("a test".into()));
        assert_eq!(state.transfers.len(), 2);
        assert_eq!(state.dropped("a", In, let_go, 0).err(), Some(None));
        // It ends long after its last file did, and only then the time begins.
        for t in &mut state.transfers {
            if let What::Files(batch) = &mut t.what {
                batch.last_end -= Duration::from_secs(1);
            }
        }
        state.end(id + 1, Progress::Done, None);
        let until = state.dropped("a", In, let_go, 0).err().flatten();
        assert!(until > Some(let_go + DROP_WAIT));
    }

    #[test]
    #[cfg(all(target_os = "linux", feature = "icon", feature = "drag"))]
    fn a_drop_ends_only_a_job_that_has_stopped() {
        let received = || Received {
            path: PathBuf::new(),
            bytes: 0,
            size_unknown: false,
            is_folder: false,
        };
        // Idle for so many seconds, and how many files wait. Three of five are here.
        for (idle, waiting, goes_on) in [(0, 0, true), (5, 1, true), (5, 0, false)] {
            let mut state = State::default();
            let mut batch = new_batch(5, None);
            let first = String::new();
            batch.job = Some(Job {
                files: 5,
                bytes: None,
                first,
            });
            let id = state.add("a", In, Progress::Running, What::Files(batch));
            for _ in 0..3 {
                state.file_ended(id, Ok(received()));
            }
            let batch = state.batch(id).expect("a batch");
            batch.waiting = waiting;
            batch.last_end -= Duration::from_secs(idle);
            let let_go = Instant::now();
            state.end_stopped("a", BATCH_GAP);
            let open = state.open_batch("a").map(|(id, _)| id);
            assert_eq!(open, goes_on.then_some(id), "{idle} {waiting}");
            assert!(!goes_on || !state.is_done(id));
            if goes_on {
                // The last two, and then the one that was dropped.
                for _ in 0..2 {
                    state.file_ended(id, Ok(received()));
                }
                assert!(state.open_batch("a").is_none());
                assert!(state.is_done(id));
            }
            // And it does not take it in later.
            assert!(state.late_batch("a", BATCH_GAP, |_| true).is_none());
            let batch = What::Files(new_batch(1, None));
            state.add("a", In, Progress::Waiting, batch);
            let dropped = state.dropped("a", In, let_go, 0).ok();
            assert_eq!(dropped.map(|dropped| dropped.files), Some(1));
        }
    }

    #[test]
    #[cfg(feature = "drag")]
    fn a_drop_does_not_join_a_job_that_ended_before() {
        let job = || {
            Some(Job {
                files: 3,
                bytes: None,
                first: String::new(),
            })
        };
        let mut state = State::default();
        for device in ["a", "b"] {
            let mut batch = new_batch(3, None);
            batch.job = job();
            let id = state.add(device, In, Progress::Running, What::Files(batch));
            let why = Some(Reason::new("incomplete", "x"));
            state.end(id, Progress::Failed, why);
        }
        state.end_stopped("a", BATCH_GAP);
        let late = ["a", "b"].map(|device| state.late_batch(device, BATCH_GAP, |_| true));
        assert_eq!(late, [None, Some(2)], "only that of the device");
        // One that still moves keeps its job.
        let mut batch = new_batch(3, None);
        batch.job = job();
        state.add("a", In, Progress::Running, What::Files(batch));
        state.end_stopped("a", BATCH_GAP);
        let open = state.open_batch("a").expect("it goes on");
        assert!(open.1.job.is_some());
    }

    #[test]
    #[cfg(all(feature = "icon", not(target_os = "macos")))]
    fn a_device_has_news_until_somebody_has_said_how_its_files_ended() {
        let mut state = State::default();
        for (device, direction, end, has_news) in [
            ("a", In, None, true),
            ("b", In, Some(Progress::Done), true),
            ("c", Out, Some(Progress::Failed), true),
            ("d", Out, Some(Progress::Done), false),
            ("e", In, Some(Progress::Cancelled), false),
        ] {
            let batch = What::Files(new_batch(2, None));
            let id = state.add(device, direction, Progress::Running, batch);
            if let Some(end) = end {
                state.end(id, end, None);
            }
            assert_eq!(state.has_news(device), has_news, "{device}");
        }
        assert!(!state.has_news("f"));
    }

    #[test]
    #[cfg(all(not(target_os = "macos"), feature = "icon"))]
    fn each_end_is_told_once_and_a_job_as_a_whole() {
        let received = |name: &str| Received {
            path: name.into(),
            bytes: 0,
            size_unknown: false,
            is_folder: false,
        };
        let full = || Reason::new("disk_full", "x");
        let nobody = |_: &str, _: bool| false;
        let mut state = State::default();
        let said = |state: &mut State| {
            let next = state.untold(&nobody, Duration::ZERO, None);
            let (device, comes, files) = next.expect("now")?;
            let why = files.error.and_then(|error| error.why);
            Some((device, comes, files.done, files.files, why))
        };
        // Of four files the second one fails, and two wait.
        let id = state.add("a", In, Progress::Running, What::Files(new_batch(4, None)));
        state.file_ended(id, Ok(received("1")));
        state.batch(id).expect("a batch").waiting = 2;
        state.file_ended(id, Err(full()));
        assert_eq!(said(&mut state), None, "the others are on their way");
        let rest = state.last_id;
        assert_ne!(rest, id);
        for name in ["3", "4"] {
            state.file_ended(rest, Ok(received(name)));
        }
        // Another job of this device, and one of ours that did not get there.
        let next = state.add("a", In, Progress::Running, What::Files(new_batch(1, None)));
        state.file_ended(next, Ok(received("5")));
        let ours = state.add("a", Out, Progress::Running, What::Files(new_batch(2, None)));
        state.end(ours, Progress::Failed, Some(full()));
        assert!(state.has_news("a") && !state.has_news("b"));
        // Not while more can come soon, or before its turn, and what is waited for holds up nothing else.
        let quiet = Duration::from_secs(2);
        assert!(state.untold(&nobody, quiet, None).is_err());
        let turn = Instant::now() + quiet;
        assert_eq!(
            state.untold(&nobody, Duration::ZERO, Some(turn)).err(),
            Some(turn)
        );
        let ours = state.untold(&|_, comes| comes, Duration::ZERO, None);
        let (device, comes, ours) = ours.expect("now").expect("ours");
        let why = Some("disk_full");
        let error = ours.error.and_then(|error| error.why);
        assert_eq!(
            (&*device, comes, ours.done, ours.files, error),
            ("a", false, 0, 2, why)
        );
        // Of a device that sends one after the other, there is one word at the end.
        let next = state.add("a", In, Progress::Running, What::Files(new_batch(1, None)));
        assert_eq!(said(&mut state), None);
        state.file_ended(next, Ok(received("6")));
        assert_eq!(said(&mut state), Some(("a".into(), true, 5, 6, why)));
        assert_eq!(said(&mut state), None);
        assert!(!state.has_news("a"), "that was said");
        // What needs no word: it was sent, or somebody stopped it, or the terminal says it.
        for (direction, end, told) in [
            (Out, Progress::Done, false),
            (In, Progress::Cancelled, false),
            (Out, Progress::Failed, true),
        ] {
            let id = state.add(
                "a",
                direction,
                Progress::Running,
                What::Files(new_batch(1, None)),
            );
            state.transfers.back_mut().expect("it").is_told = told;
            state.end(id, end, None);
            assert_eq!(said(&mut state), None);
        }
        // Together they are confirmed only if each one is. The doubts are counted.
        for (one, other) in [(true, true), (true, false), (false, true), (false, false)] {
            let of = |is_confirmed| Dropped {
                is_confirmed,
                unsure: u64::from(!is_confirmed),
                ..crate::files_say::tests::dropped(1, 1, Progress::Done)
            };
            let mut both = of(one);
            both.add(of(other), false);
            assert_eq!(both.is_confirmed, one && other);
            assert_eq!(both.unsure, u64::from(!one) + u64::from(!other));
        }
        let files = What::Files(new_batch(1, None));
        let id = state.add("a", Out, Progress::Running, files);
        state.batch(id).expect("it").is_unanswered = true;
        state.end(id, Progress::Failed, None);
        let it = state.transfers.back().and_then(Dropped::of);
        assert_eq!(it.expect("files").unsure, 1);
    }

    #[test]
    #[cfg(all(not(target_os = "macos"), feature = "icon"))]
    fn a_job_that_waits_is_told_once_and_its_computer_does_not_wait_for_it() {
        let mut state = State::default();
        let waiting = |state: &mut State, is_away: bool| {
            let id = state.add("a", Out, Progress::Waiting, What::Files(new_batch(3, None)));
            let error = is_away.then(|| Reason::new("away", "x"));
            state.transfers.back_mut().expect("it").error = error;
            id
        };
        let id = waiting(&mut state, true);
        let _behind_it = waiting(&mut state, false);
        let (now, away) = (Duration::ZERO, Duration::from_secs(9));
        assert!(
            state.untold_wait(away, None).is_err(),
            "not for a short gap"
        );
        assert!(
            state.has_news("a"),
            "that comes before its computer is gone"
        );
        let told = state
            .untold_wait(now, None)
            .expect("now")
            .expect("it waits");
        assert_eq!((&*told.0, told.1, told.2.id), ("a", false, id));
        assert!(matches!(state.untold_wait(now, None), Ok(None)), "once");
        assert!(!state.has_news("a"));
        // Who heard that it waits also hears that it arrived, also if the pop-up of a drag wanted to say that. Who only
        // saw it in the app does not.
        for (is_said, end, told) in [
            (true, Progress::Done, true),
            (true, Progress::Failed, true),
            (true, Progress::Cancelled, false),
            (false, Progress::Done, false),
            (false, Progress::Failed, false),
        ] {
            let mut state = State::default();
            let id = waiting(&mut state, true);
            let it = state.transfers.back_mut().expect("it");
            (it.is_told, it.is_wait_told, it.is_wait_said) = (true, true, is_said);
            state.end(id, end, None);
            assert_eq!(state.has_news("a"), told, "{is_said} {end:?}");
        }
    }

    /// Both are due at the same moment, and files to the same device had failed before.
    #[test]
    #[cfg(all(not(target_os = "macos"), feature = "icon"))]
    fn no_word_is_lost_beside_one_about_a_job_that_waits() {
        let mut state = State::default();
        for device in ["b", "a"] {
            let failed = What::Files(new_batch(2, None));
            let id = state.add(device, Out, Progress::Running, failed);
            state.end(id, Progress::Failed, Some(Reason::new("not_taken", "x")));
        }
        let waiting = What::Files(new_batch(3, None));
        let id = state.add("a", Out, Progress::Waiting, waiting);
        state.transfers.back_mut().expect("it").error = Some(Reason::new("away", "x"));
        let _behind_it = state.add("a", Out, Progress::Waiting, What::Files(new_batch(1, None)));
        let mut word = || {
            let now = (Duration::ZERO, Duration::ZERO);
            let said = state.untold_any(&|_, _| false, now, None).expect("now");
            said.map(|(device, _, files)| (device, files.files, files.id == id))
        };
        let mut words = [word(), word(), word()].map(|word| word.expect("three words"));
        assert_eq!(word(), None);
        words.sort();
        let [a, b] = ["a", "b"].map(str::to_owned);
        assert_eq!(words, [(a.clone(), 2, false), (a, 3, true), (b, 2, false)]);
        assert!(!state.has_news("a") && !state.has_news("b"));
    }

    #[test]
    fn only_a_job_without_a_failure_goes_on_later() {
        for is_open in [true, false] {
            let mut state = State::default();
            let mut batch = new_batch(2, None);
            batch.job = Some(Job {
                files: 2,
                bytes: None,
                first: String::new(),
            });
            let id = state.add("a", In, Progress::Running, What::Files(batch));
            let why = is_open.then(|| Reason::new("incomplete", "x"));
            state.end(id, Progress::Failed, why);
            assert!(state.late_batch("b", BATCH_GAP, |_| true).is_none());
            let too_late = state.late_batch("a", Duration::ZERO, |_| true);
            assert!(too_late.is_none());
            let late = state.late_batch("a", BATCH_GAP, |_| true);
            assert_eq!(late, is_open.then_some(id));
        }
    }

    #[test]
    #[cfg(feature = "drag")]
    fn a_look_whether_it_can_be_read_waits_for_nobody() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let at = |name| tmp.path().join(name);
        std::fs::write(at("file"), "a").expect("write");
        let pipe = std::process::Command::new("mkfifo")
            .arg(at("pipe"))
            .status();
        assert!(pipe.expect("mkfifo").success());
        // Nobody writes into the pipe.
        for path in [at("file"), at("pipe"), tmp.path().to_owned()] {
            assert!(disk::try_open(&path).is_ok(), "{path:?}");
        }
        assert!(disk::try_open(&at("gone")).is_err());
    }
}
