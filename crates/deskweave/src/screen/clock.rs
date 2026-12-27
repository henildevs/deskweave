// SPDX-License-Identifier: GPL-3.0-only

/// The time on the clock of this computer, such as "10:38".
pub fn now() -> String {
    let (hour, minute) = here();
    format!("{hour:02}:{minute:02}")
}

#[cfg(unix)]
fn here() -> (i32, i32) {
    // SAFETY: `time` takes no pointer that it has to fill, and `localtime_r` gets two that live here. Zeros are a valid `tm`.
    let tm = unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm = std::mem::zeroed::<libc::tm>();
        libc::localtime_r(&raw const now, &raw mut tm);
        tm
    };
    (tm.tm_hour, tm.tm_min)
}

#[cfg(windows)]
fn here() -> (i32, i32) {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    // SAFETY: It fills the one structure, which lives here. Zeros are a valid one.
    let time = unsafe {
        let mut time = std::mem::zeroed();
        GetLocalTime(&raw mut time);
        time
    };
    (time.wHour.into(), time.wMinute.into())
}
