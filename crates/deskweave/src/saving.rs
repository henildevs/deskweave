// SPDX-License-Identifier: GPL-3.0-only

//! What goes to the disk while the daemon runs. A disk can need seconds for one small file, and the daemon has only one
//! thread: it would answer nobody and move no pointer meanwhile. So another thread writes, one file after the other, and it
//! is there only as long as something waits. Who has to know that a file is written waits for its [`Saving`].

use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use log::warn;
use tokio::sync::oneshot;

/// At the end of the daemon. `deskweave stop` waits 5 s for that end. Windows gives us 2 s when the session ends, see
/// `windows_thread.rs`: then it may end us before this. What is under way is whole or not there, see [`crate::fsutil`].
const LAST_WAIT: Duration = Duration::from_secs(3);

/// What goes first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Turn {
    /// What the user did.
    First,
    /// What we only want to remember.
    Later,
}

type Act = Box<dyn FnOnce() -> io::Result<()> + Send>;

struct Job {
    /// `None`: nothing is written, and somebody waits for what comes before.
    file: Option<PathBuf>,
    turn: Turn,
    act: Act,
    tell: Vec<oneshot::Sender<io::Result<()>>>,
}

struct Disk {
    jobs: Vec<Job>,
    /// The thread is there.
    is_busy: bool,
}

/// One for the whole program: the order of all writes is what makes it safe.
static DISK: Mutex<Disk> = Mutex::new(Disk {
    jobs: Vec::new(),
    is_busy: false,
});

fn disk() -> MutexGuard<'static, Disk> {
    DISK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How a write ended. It goes on without this; then only the log hears of an error.
pub struct Saving {
    told: oneshot::Receiver<io::Result<()>>,
    file: Option<PathBuf>,
}

/// An error can come before the one who does not wait for it has dropped this.
impl Drop for Saving {
    fn drop(&mut self) {
        // From now on `work` finds that nobody hears it.
        self.told.close();
        if let (Ok(Err(e)), Some(file)) = (self.told.try_recv(), &self.file) {
            tell_the_log(file, &e);
        }
    }
}

fn tell_the_log(file: &Path, e: &io::Error) {
    let file = file.display();
    warn!("cannot change {file}: {e}; after a restart it is as before");
    #[cfg(test)]
    tests::LOG.lock().expect("lock").push(file.to_string());
}

impl Future for Saving {
    type Output = io::Result<()>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let told = Pin::new(&mut self.told).poll(cx);
        told.map(|told| told.unwrap_or_else(|e| Err(io::Error::other(e))))
    }
}

impl Saving {
    /// Only before the daemon serves anybody, and in tests: nothing else goes on meanwhile.
    pub fn wait(mut self) -> io::Result<()> {
        loop {
            match self.told.try_recv() {
                Ok(told) => return told,
                Err(oneshot::error::TryRecvError::Empty) => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(e) => return Err(io::Error::other(e)),
            }
        }
    }
}

/// For what ends with a write, but is not over with it.
pub fn told_later() -> (oneshot::Sender<io::Result<()>>, Saving) {
    let (tell, told) = oneshot::channel();
    (tell, Saving { told, file: None })
}

/// Lets `act` write or remove `file`. It takes the place of what still waits for this file, so what is older can never
/// come after it, and it keeps the better turn of the two.
pub fn save(
    file: &Path,
    turn: Turn,
    act: impl FnOnce() -> io::Result<()> + Send + 'static,
) -> Saving {
    add(Some(file.to_owned()), turn, Box::new(act))
}

/// The turn of what still waits to write or remove `file`.
pub fn waits(file: &Path) -> Option<Turn> {
    let disk = disk();
    let job = (disk.jobs.iter()).find(|job| job.file.as_deref() == Some(file));
    job.map(|job| job.turn)
}

/// Nothing waits or is under way: what is on the disk is the newest, and who finds nothing to do there needs no thread.
pub fn rests() -> bool {
    !disk().is_busy
}

/// Ends when all that waits now with this turn, or a better one, is done.
pub fn all_until(turn: Turn) -> Saving {
    if rests() {
        let (tell, all) = told_later();
        let _ = tell.send(Ok(()));
        return all;
    }
    add(None, turn, Box::new(|| Ok(())))
}

/// At the end of the daemon.
pub async fn finish() {
    let done = tokio::time::timeout(LAST_WAIT, all_until(Turn::Later)).await;
    if done.is_err() {
        warn!("the disk is too slow: the last changes may be lost");
    }
}

fn add(file: Option<PathBuf>, turn: Turn, act: Act) -> Saving {
    let (tell, told) = oneshot::channel();
    let saving = Saving {
        told,
        file: file.clone(),
    };
    let mut disk = disk();
    let same = |job: &&mut Job| file.is_some() && job.file == file;
    if let Some(job) = disk.jobs.iter_mut().find(same) {
        job.act = act;
        job.turn = job.turn.min(turn);
        job.tell.push(tell);
    } else {
        let tell = vec![tell];
        disk.jobs.push(Job {
            file,
            turn,
            act,
            tell,
        });
    }
    let is_busy = std::mem::replace(&mut disk.is_busy, true);
    drop(disk);
    if !is_busy {
        let thread = std::thread::Builder::new().name("disk".to_owned());
        if let Err(e) = thread.spawn(work) {
            // Late is better than never.
            warn!("no thread for the disk: {e}");
            work();
        }
    }
    // Many tests turn a clock of their own, which runs on by itself while a task waits for another thread.
    #[cfg(test)]
    if tokio::runtime::Handle::try_current().is_ok() && !IS_SLOW.get() {
        while saving.told.is_empty() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    saving
}

#[cfg(test)]
thread_local! {
    static IS_SLOW: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Until it is dropped, nothing gets to the disk, and this test does not wait for that.
#[cfg(test)]
pub struct Slow(
    #[expect(dead_code, reason = "its end is what counts")] std::sync::mpsc::Sender<()>,
);

/// `file`: a name of its own, which is not written.
#[cfg(test)]
pub fn slow(file: &Path) -> Slow {
    let (go, wait) = std::sync::mpsc::channel();
    IS_SLOW.set(true);
    drop(save(file, Turn::First, move || {
        let _ = wait.recv();
        Ok(())
    }));
    Slow(go)
}

#[cfg(test)]
impl Drop for Slow {
    fn drop(&mut self) {
        IS_SLOW.set(false);
    }
}

fn next() -> Option<Job> {
    let mut disk = disk();
    let first = (disk.jobs.iter().enumerate()).min_by_key(|(at, job)| (job.turn, *at));
    let first = first.map(|(at, _)| at);
    disk.is_busy = first.is_some();
    first.map(|at| disk.jobs.remove(at))
}

fn work() {
    while let Some(job) = next() {
        let result = (job.act)();
        let mut heard = false;
        for tell in job.tell {
            let result = match &result {
                Ok(()) => Ok(()),
                Err(e) => Err(io::Error::new(e.kind(), e.to_string())),
            };
            heard |= tell.send(result).is_ok();
        }
        if let (Err(e), Some(file), false) = (result, job.file, heard) {
            tell_the_log(&file, &e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, mpsc};

    /// The files of which [`tell_the_log`] was told.
    pub static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());

    /// What is written, in order, while a first job holds the disk until all others wait.
    fn order(add: impl FnOnce(&dyn Fn(&str, Turn, &'static str) -> Saving)) -> Vec<&'static str> {
        // The disk is one for all tests of this program: names of our own, and no look at the thread.
        static ONE: Mutex<()> = Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        let done = Arc::new(Mutex::new(Vec::new()));
        let (go, wait) = mpsc::channel::<()>();
        let held = save(Path::new("order/held"), Turn::First, move || {
            wait.recv().map_err(io::Error::other)
        });
        while waits(Path::new("order/held")).is_some() {
            std::thread::sleep(Duration::from_millis(1));
        }
        add(&|file, turn, what| {
            let done = Arc::clone(&done);
            save(&Path::new("order").join(file), turn, move || {
                done.lock().expect("lock").push(what);
                Ok(())
            })
        });
        let all = all_until(Turn::Later);
        go.send(()).expect("it waits");
        held.wait().expect("held");
        all.wait().expect("all");
        std::mem::take(&mut done.lock().expect("lock"))
    }

    #[test]
    fn what_the_user_did_goes_first_and_the_newest_counts() {
        let done = order(|save| {
            save("a", Turn::Later, "colour of a");
            save("b", Turn::First, "b may");
            save("c", Turn::First, "c");
            save("a", Turn::First, "a is gone");
            save("b", Turn::Later, "b may not");
        });
        assert_eq!(done, ["a is gone", "b may not", "c"]);
    }

    #[test]
    fn everybody_who_waits_hears_how_it_ended() {
        order(|_| {
            let file = Path::new("order/refused");
            let refuse = || Err(io::Error::other("no room"));
            let both = [Turn::Later, Turn::First].map(|turn| save(file, turn, refuse));
            // Here nobody can wait: the first job goes on only after this.
            std::thread::spawn(move || {
                for one in both {
                    assert_eq!(one.wait().expect_err("refused").to_string(), "no room");
                }
            });
        });
    }

    #[test]
    fn an_error_that_nobody_reads_is_in_the_log_once() {
        for n in 0..600 {
            let file = format!("unread/{n}");
            let saving = save(Path::new(&file), Turn::First, || {
                Err(io::Error::other("no room"))
            });
            // It is dropped before, while and after the error comes.
            std::thread::sleep(Duration::from_micros(n % 300));
            drop(saving);
            all_until(Turn::Later).wait().expect("all");
            let log = LOG.lock().expect("lock");
            assert_eq!(log.iter().filter(|f| **f == file).count(), 1, "{file}");
        }
        // And one that was read is not.
        let read = save(Path::new("read"), Turn::First, || {
            Err(io::Error::other("no room"))
        });
        read.wait().expect_err("refused");
        let log = LOG.lock().expect("lock");
        assert!(!log.contains(&"read".to_owned()));
    }
}
