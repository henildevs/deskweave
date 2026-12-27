// SPDX-License-Identifier: GPL-3.0-only

/// The time on the clock of this computer, such as "10:38". `None`: its zone cannot be read, and that of London is wrong
/// in most places.
pub fn now() -> Option<String> {
    let (hour, minute) = here()?;
    Some(format!("{hour:02}:{minute:02}"))
}

#[cfg(unix)]
fn here() -> Option<(i32, i32)> {
    // Without a zone the system takes that of London, and says nothing.
    // ponytail: a wrong word in `TZ` is not found out. Who sets it by hand sees the wrong time everywhere.
    if std::env::var_os("TZ").is_none() && std::fs::File::open("/etc/localtime").is_err() {
        return None;
    }
    // SAFETY: `tzset` and `time` take no pointer that they have to fill, and `localtime_r` gets two that live here. Zeros are
    // a valid `tm`.
    let (tm, is_filled) = unsafe {
        // `localtime_r` alone keeps the zone of the first time, also after a journey.
        libc::tzset();
        let now = libc::time(std::ptr::null_mut());
        let mut tm = std::mem::zeroed::<libc::tm>();
        let filled = libc::localtime_r(&raw const now, &raw mut tm);
        (tm, !filled.is_null())
    };
    is_filled.then_some((tm.tm_hour, tm.tm_min))
}

#[cfg(windows)]
fn here() -> Option<(i32, i32)> {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    // SAFETY: It fills the one structure, which lives here. Zeros are a valid one.
    let time = unsafe {
        let mut time = std::mem::zeroed();
        GetLocalTime(&raw mut time);
        time
    };
    Some((time.wHour.into(), time.wMinute.into()))
}
