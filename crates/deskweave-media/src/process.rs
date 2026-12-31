// SPDX-License-Identifier: GPL-3.0-only

//! What holds for the whole process.

use std::io;
use std::pin::Pin;

use crate::end::End;

/// Runs all that waits, in this thread. Without the kind of the future, or the program would have a copy of this for each.
pub fn block_on(work: Pin<&mut dyn Future<Output = ()>>) -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(work);
    Ok(())
}

/// Starts this program once more, with this word and this file as its input. By hand, as `Command` needs 31 KB more. Nobody
/// waits for its end: it goes with the thread that has started it.
#[cfg(target_os = "linux")]
pub fn start_again(word: &std::ffi::CStr, input: &std::os::fd::OwnedFd) -> io::Result<()> {
    use std::os::fd::AsRawFd as _;
    use std::os::unix::ffi::OsStringExt as _;
    use std::ptr::{null, null_mut};
    unsafe extern "C" {
        static environ: *const *mut libc::c_char;
    }
    let program = std::env::current_exe()?.into_os_string().into_vec();
    let program = std::ffi::CString::new(program)?;
    let words = [
        program.as_ptr().cast_mut(),
        word.as_ptr().cast_mut(),
        null_mut(),
    ];
    let mut files = std::mem::MaybeUninit::uninit();
    let files = files.as_mut_ptr();
    let mut number = 0;
    // SAFETY: all texts and lists end with a zero and live until the call is over, and nothing in here changes the environment.
    // `files` is made before it is used, and taken away once. What we have open closes in the other one by itself, but
    // the first three files do not: it gets this input, no output, as ours is the socket of the call, and the same log.
    let error = unsafe {
        let mut error = libc::posix_spawn_file_actions_init(files);
        if error == 0 {
            error = libc::posix_spawn_file_actions_adddup2(files, input.as_raw_fd(), 0);
            if error == 0 {
                let nobody = c"/dev/null".as_ptr();
                error = libc::posix_spawn_file_actions_addopen(files, 1, nobody, libc::O_WRONLY, 0);
            }
            if error == 0 {
                let (words, all) = (words.as_ptr(), environ);
                error =
                    libc::posix_spawn(&raw mut number, program.as_ptr(), files, null(), words, all);
            }
            libc::posix_spawn_file_actions_destroy(files);
        }
        error
    };
    match error {
        0 => Ok(()),
        error => Err(io::Error::from_raw_os_error(error)),
    }
}

/// Before it does anything else. Ends us with the service, and leaves nothing of the screen in a file if we crash.
#[cfg(target_os = "linux")]
pub fn protect() {
    // SAFETY: a plain call with numbers. The signal comes when the thread ends that started us, and in the service that
    // is the main one.
    unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) };
    can_be_seen(false);
    no_core_dump();
}

/// Whether other programs of the same person may look into this one, and the system keeps its memory if it crashes. The
/// portal has to see once who it is that asks, or it refuses.
#[cfg(target_os = "linux")]
pub fn can_be_seen(on: bool) {
    // SAFETY: a plain call with numbers.
    unsafe { libc::prctl(libc::PR_SET_DUMPABLE, libc::c_ulong::from(on)) };
}

#[cfg(target_os = "macos")]
pub fn protect() {
    no_core_dump();
}

/// They hold for this whole program of tests then, which does no harm.
#[cfg(all(test, target_os = "linux"))]
#[test]
fn it_ends_with_the_service_and_shows_nobody_its_memory() {
    protect();
    let mut signal = 0;
    // SAFETY: `signal` lives until the call returns, and the other one has only a number.
    let is_dumpable = unsafe {
        libc::prctl(libc::PR_GET_PDEATHSIG, &raw mut signal);
        libc::prctl(libc::PR_GET_DUMPABLE)
    };
    assert_eq!((signal, is_dumpable), (libc::SIGKILL, 0));
}

/// What is started again here is this program of tests, and the word chooses this test.
#[cfg(all(test, target_os = "linux"))]
#[test]
fn what_is_started_again_has_no_other_file_of_ours() {
    use std::io::{Read as _, Write as _};
    use std::os::fd::{AsFd as _, AsRawFd as _, OwnedFd, RawFd};
    use std::os::unix::net::UnixStream;
    const WORD: &std::ffi::CStr = c"what_is_started_again_has";
    let is = |file: RawFd| std::fs::read_link(format!("/proc/self/fd/{file}")).expect("a file");
    if std::env::args().nth(1).as_deref() == WORD.to_str().ok() {
        let input = io::stdin().as_fd().try_clone_to_owned().expect("a file");
        let mut to = UnixStream::from(input);
        return write!(to, "{:?}", (is(0), is(1))).expect("written");
    }
    let (mut ours, its) = UnixStream::pair().expect("a pair");
    let limit = std::time::Duration::from_secs(20);
    ours.set_read_timeout(Some(limit)).expect("a limit");
    let its = OwnedFd::from(its);
    let input = is(its.as_raw_fd());
    start_again(WORD, &its).expect("started");
    drop(its);
    let mut said = String::new();
    ours.read_to_string(&mut said).expect("it says so");
    let nobody = std::path::PathBuf::from("/dev/null");
    assert_eq!(said, format!("{:?}", (input, nobody)));
}

/// The service has us in a job that ends with it.
#[cfg(windows)]
pub fn protect() {
    use windows_sys::Win32::System::ErrorReporting::{
        WER_FAULT_REPORTING_FLAG_NOHEAP, WerSetFlags,
    };
    // SAFETY: a plain call with a number.
    unsafe { WerSetFlags(WER_FAULT_REPORTING_FLAG_NOHEAP) };
}

#[cfg(unix)]
fn no_core_dump() {
    let none = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `none` lives until the call returns.
    unsafe { libc::setrlimit(libc::RLIMIT_CORE, &raw const none) };
}

/// Once before the call, with `may_open`, and once when everything is open. Without it there is no picture.
#[cfg(target_os = "linux")]
pub fn fence(may_open: bool) -> Result<(), End> {
    is_up(crate::fence::close(may_open))
}

/// Windows has none yet, and that of macOS is up already.
#[cfg(not(target_os = "linux"))]
pub fn fence(_may_open: bool) -> Result<(), End> {
    Ok(())
}

/// All of it, before anything else is opened. macOS puts it up only once, and it lets through what still has to be.
#[cfg(target_os = "macos")]
pub fn whole_fence(is_view: bool) -> Result<(), End> {
    is_up(crate::fence::close(is_view))
}

/// From here on it keeps the Dock away, too. Before anything comes over the network: until then we have only what the service says.
#[cfg(target_os = "macos")]
pub fn leave_the_dock() -> Result<(), End> {
    is_up(crate::fence::leave_the_dock())
}

#[cfg(unix)]
fn is_up(fence: io::Result<()>) -> Result<(), End> {
    fence.map_err(|e| {
        log(&format!("no fence: {e}"));
        End::Broken
    })
}

/// To the log of the service, which hears it if somebody asked for that.
pub fn log(why: &str) {
    use std::io::Write as _;
    // `eprintln` would end the program if nobody can hear it.
    let _ = writeln!(std::io::stderr(), "screen: {why}");
}
