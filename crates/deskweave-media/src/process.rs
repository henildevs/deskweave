// SPDX-License-Identifier: GPL-3.0-only

//! What holds for the whole process, before it does anything else.

/// Ends us with the service, and leaves nothing of the screen in a file if we crash.
#[cfg(target_os = "linux")]
pub fn protect() {
    // SAFETY: plain calls with numbers. The signal comes when the thread ends that started us, and in the service that
    // is the main one.
    unsafe {
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
        libc::prctl(libc::PR_SET_DUMPABLE, 0);
    }
    no_core_dump();
}

#[cfg(target_os = "macos")]
pub fn protect() {
    no_core_dump();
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
