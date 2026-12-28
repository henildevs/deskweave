// SPDX-License-Identifier: GPL-3.0-only

//! What holds for the whole process.

use crate::end::End;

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

/// When everything is open, and before anything of the other computer is read. Without it there is no picture.
#[cfg(target_os = "linux")]
pub fn fence() -> Result<(), End> {
    crate::fence::close().map_err(|e| {
        log(&format!("no fence: {e}"));
        End::Broken
    })
}

/// Here there is none yet.
#[cfg(not(target_os = "linux"))]
#[expect(clippy::unnecessary_wraps, reason = "elsewhere it can fail")]
pub fn fence() -> Result<(), End> {
    Ok(())
}

/// To the log of the service, which hears it if somebody asked for that.
#[cfg(target_os = "linux")]
pub fn log(why: &str) {
    use std::io::Write as _;
    // `eprintln` would end the program if nobody can hear it.
    let _ = writeln!(std::io::stderr(), "screen: {why}");
}
