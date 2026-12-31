// SPDX-License-Identifier: GPL-3.0-only

//! A moment on the clock and in the calendar of this computer, and how the person here writes times.

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Clock {
    pub year: i32,
    /// From 1, as the day.
    pub month: i32,
    pub day: i32,
    pub hour: i32,
    pub minute: i32,
    /// The days since 1970, counted here: two moments of one day here have the same.
    pub number: i64,
}

impl Clock {
    /// `None`: the zone of this computer cannot be read, and that of London is wrong in most places.
    /// `seconds`: since 1970.
    pub fn at(seconds: i64) -> Option<Self> {
        here(seconds)
    }

    /// From 0, a Sunday.
    pub fn weekday(&self) -> usize {
        // 1 January 1970 was a Thursday.
        (self.number + 4).rem_euclid(7) as usize
    }

    /// Such as "22:38", or "10:38 PM" where times are written so.
    pub fn time(&self) -> String {
        self.written(has_12_hours())
    }

    fn written(&self, has_12_hours: bool) -> String {
        let (hour, minute) = (self.hour, self.minute);
        if !has_12_hours {
            return format!("{hour:02}:{minute:02}");
        }
        let half = if hour < 12 { "AM" } else { "PM" };
        format!("{}:{minute:02} {half}", (hour + 11) % 12 + 1)
    }
}

#[cfg(unix)]
fn here(seconds: i64) -> Option<Clock> {
    // Without a zone the system takes that of London, and says nothing.
    // ponytail: a wrong word in `TZ` is not found out. Who sets it by hand sees the wrong time everywhere.
    if std::env::var_os("TZ").is_none() && std::fs::File::open("/etc/localtime").is_err() {
        return None;
    }
    // SAFETY: `tzset` takes nothing, and `localtime_r` gets two that live here. Zeros are a valid `tm`.
    let (tm, is_filled) = unsafe {
        // `localtime_r` alone keeps the zone of the first time, also after a journey.
        libc::tzset();
        let mut tm = std::mem::zeroed::<libc::tm>();
        let filled = libc::localtime_r(&raw const seconds, &raw mut tm);
        (tm, !filled.is_null())
    };
    is_filled.then(|| Clock {
        year: tm.tm_year + 1900,
        month: tm.tm_mon + 1,
        day: tm.tm_mday,
        hour: tm.tm_hour,
        minute: tm.tm_min,
        number: seconds.saturating_add(tm.tm_gmtoff).div_euclid(86400),
    })
}

#[cfg(windows)]
fn here(seconds: i64) -> Option<Clock> {
    here_in(seconds, std::ptr::null())
}

/// `zone`: null for the one that is set.
#[cfg(windows)]
fn here_in(
    seconds: i64,
    zone: *const windows_sys::Win32::System::Time::DYNAMIC_TIME_ZONE_INFORMATION,
) -> Option<Clock> {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{
        FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTimeEx,
    };
    /// Windows counts from 1601, ten million in a second.
    const TO_1970: i64 = 11_644_473_600;
    const SECOND: i64 = 10_000_000;
    let ticks = seconds.checked_add(TO_1970)?.checked_mul(SECOND)?;
    let from = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    // SAFETY: Each reads one structure and fills another one, and all live here. Zeros are valid ones. A zone is
    // null or a whole one of the caller.
    let (time, back) = unsafe {
        let (mut utc, mut time): (SYSTEMTIME, SYSTEMTIME) = std::mem::zeroed();
        let mut back = std::mem::zeroed::<FILETIME>();
        let is_done = FileTimeToSystemTime(&raw const from, &raw mut utc) != 0
            && SystemTimeToTzSpecificLocalTimeEx(zone, &raw const utc, &raw mut time) != 0
            && SystemTimeToFileTime(&raw const time, &raw mut back) != 0;
        is_done.then_some((time, back))?
    };
    let ticks = i64::from(back.dwHighDateTime) << 32 | i64::from(back.dwLowDateTime);
    Some(Clock {
        year: time.wYear.into(),
        month: time.wMonth.into(),
        day: time.wDay.into(),
        hour: time.wHour.into(),
        minute: time.wMinute.into(),
        number: (ticks / SECOND - TO_1970).div_euclid(86400),
    })
}

/// What `LC_TIME` says. Desktops have a switch of their own for their clock, which counts only there.
#[cfg(target_os = "linux")]
fn has_12_hours() -> bool {
    // SAFETY: Both texts end with a zero. That of the locale lives as long as the locale, and is read before that is freed.
    unsafe {
        let locale = libc::newlocale(libc::LC_TIME_MASK, c"".as_ptr(), std::ptr::null_mut());
        if locale.is_null() {
            return false;
        }
        let format = libc::nl_langinfo_l(libc::T_FMT, locale);
        let has_12 = is_of_12_hours(std::ffi::CStr::from_ptr(format).to_bytes());
        libc::freelocale(locale);
        has_12
    }
}

/// `format`: of `strftime`, such as "%r" or "%H:%M:%S".
#[cfg(target_os = "linux")]
fn is_of_12_hours(format: &[u8]) -> bool {
    // Only the letter that a "%" begins counts, behind its flags.
    let mut letters = format.iter();
    while letters.any(|letter| *letter == b'%') {
        let letter = letters.find(|letter| !b"-_0^#EO".contains(letter));
        if letter.is_some_and(|letter| b"rIlpP".contains(letter)) {
            return true;
        }
    }
    false
}

#[cfg(windows)]
fn has_12_hours() -> bool {
    has_12_hours_in(std::ptr::null())
}

/// `locale`: a name that ends with a zero, or null for what the person here has set.
#[cfg(windows)]
fn has_12_hours_in(locale: *const u16) -> bool {
    use windows_sys::Win32::Globalization::{GetLocaleInfoEx, LOCALE_ITIME, LOCALE_RETURN_NUMBER};
    let mut has_24 = 1_u32;
    // SAFETY: Asked for a number it fills one of 4 bytes, which is the room of two letters. It has that here.
    unsafe {
        let what = LOCALE_ITIME | LOCALE_RETURN_NUMBER;
        GetLocaleInfoEx(locale, what, (&raw mut has_24).cast(), 2);
    }
    has_24 == 0
}

#[cfg(target_os = "macos")]
fn has_12_hours() -> bool {
    // SAFETY: It gives a new one, which `has_12_hours_in` frees.
    has_12_hours_in(unsafe { mac::CFLocaleCopyCurrent() })
}

/// Takes a locale, and frees it. The one of now also knows the switch "24-hour time".
#[cfg(target_os = "macos")]
fn has_12_hours_in(locale: *const std::ffi::c_void) -> bool {
    use mac::{CFDateFormatterCreateDateFormatFromTemplate, CFRelease, CFStringGetCString};
    if locale.is_null() {
        return false;
    }
    let mut text = [0_u8; 64];
    // SAFETY: `text` has one letter more than is said, so it ends with a zero. What is made here is freed here, once, and so
    // is `locale`, which is ours.
    unsafe {
        // "j" stands for the hour as it is written there.
        let hour = mac::text(c"j");
        let format = CFDateFormatterCreateDateFormatFromTemplate(std::ptr::null(), hour, 0, locale);
        if !format.is_null() {
            CFStringGetCString(format, text.as_mut_ptr().cast(), 63, mac::UTF8);
            CFRelease(format);
        }
        CFRelease(hour);
        CFRelease(locale);
    }
    // "h a", but "HH" or "HH 'Uhr'".
    (text.contains(&b'h') || text.contains(&b'K')) && !text.contains(&b'H')
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::{CStr, c_char, c_void};

    pub const UTF8: u32 = 0x0800_0100;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        pub fn CFLocaleCopyCurrent() -> *const c_void;
        pub fn CFDateFormatterCreateDateFormatFromTemplate(
            allocator: *const c_void,
            template: *const c_void,
            options: usize,
            locale: *const c_void,
        ) -> *const c_void;
        pub fn CFStringCreateWithCString(
            allocator: *const c_void,
            text: *const c_char,
            encoding: u32,
        ) -> *const c_void;
        pub fn CFStringGetCString(
            text: *const c_void,
            to: *mut c_char,
            size: isize,
            encoding: u32,
        ) -> u8;
        pub fn CFRelease(it: *const c_void);
        #[cfg(test)]
        pub fn CFLocaleCreate(allocator: *const c_void, name: *const c_void) -> *const c_void;
    }

    /// Whoever gets it frees it.
    pub fn text(text: &CStr) -> *const c_void {
        // SAFETY: It ends with a zero, and is copied.
        unsafe { CFStringCreateWithCString(std::ptr::null(), text.as_ptr(), UTF8) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_is_written_in_both_ways() {
        for (hour, minute, plain, halves) in [
            (0, 5, "00:05", "12:05 AM"),
            (9, 38, "09:38", "9:38 AM"),
            (11, 59, "11:59", "11:59 AM"),
            (12, 0, "12:00", "12:00 PM"),
            (22, 38, "22:38", "10:38 PM"),
        ] {
            let clock = Clock {
                hour,
                minute,
                ..Clock::default()
            };
            let both = [false, true].map(|has_12| clock.written(has_12));
            assert_eq!(both, [plain, halves]);
        }
    }

    /// The year, the month and the day of a number.
    fn date(number: i64) -> (i64, i64, i64) {
        // From 1 March of the year 0 on, so that the day of a leap year is the last one of its year.
        let number = number + 719_468;
        let (era, day) = (number.div_euclid(146_097), number.rem_euclid(146_097));
        let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
        let day = day - (365 * year + year / 4 - year / 100);
        let month = (5 * day + 2) / 153;
        let day = day - (153 * month + 2) / 5 + 1;
        let month = if month < 10 { month + 3 } else { month - 9 };
        (year + era * 400 + i64::from(month <= 2), month, day)
    }

    /// In whatever zone this runs.
    #[test]
    fn a_day_has_one_number() {
        // From a clock that was never set to the last second that a file may name.
        let last = i64::from(u32::MAX);
        for seconds in (0..=last).step_by(86400 * 13 + 3601).chain([last]) {
            let Some(clock) = Clock::at(seconds) else {
                // Some containers have none.
                let is_there = std::path::Path::new("/etc/localtime").exists();
                return assert!(cfg!(target_os = "linux") && !is_there, "{seconds}");
            };
            let said = (clock.year.into(), clock.month.into(), clock.day.into());
            assert_eq!(date(clock.number), said, "{seconds}");
            let minutes = clock.hour * 60 + clock.minute;
            let off = clock.number * 86400 + i64::from(minutes) * 60 - seconds;
            assert!((-13 * 3600..=15 * 3600).contains(&off), "{seconds}: {off}");
        }
    }

    #[test]
    fn a_number_has_its_weekday() {
        // 14 December 2026.
        let monday = Clock {
            number: 20_801,
            ..Clock::default()
        };
        assert_eq!((date(20_801), monday.weekday()), ((2026, 12, 14), 1));
    }

    /// A program has the zone of its environment, so each zone needs a program of its own.
    #[cfg(unix)]
    #[test]
    fn midnight_is_that_of_the_zone() {
        const NAME: &str = "clock::tests::midnight_is_that_of_the_zone";
        let said = |seconds: i64| {
            let it = Clock::at(seconds).expect("a zone");
            let (year, month, day, number) = (it.year, it.month, it.day, it.number);
            format!("{year}-{month}-{day} {} {number}", it.written(false))
        };
        if let Ok(expected) = std::env::var("CLOCK_TEST") {
            // 31 December 2026 and 8 July, each at 20:00 in London without summer time.
            let both = [1_798_747_200, 1_783_540_800].map(said);
            assert_eq!(both.join(", "), expected);
            return;
        }
        for (zone, expected) in [
            ("UTC0", "2026-12-31 20:00 20818, 2026-7-8 20:00 20642"),
            ("IST-5:30", "2027-1-1 01:30 20819, 2026-7-9 01:30 20643"),
            (
                "CET-1CEST,M3.5.0,M10.5.0/3",
                "2026-12-31 21:00 20818, 2026-7-8 22:00 20642",
            ),
            ("PST8", "2026-12-31 12:00 20818, 2026-7-8 12:00 20642"),
        ] {
            let mut test = std::process::Command::new(std::env::current_exe().expect("a test"));
            let test = test.args(["--exact", NAME]).env("CLOCK_TEST", expected);
            let test = test.env("TZ", zone).env("LC_ALL", "C");
            let ended = test.output().expect("it runs");
            let said = String::from_utf8_lossy(&ended.stdout);
            let is_right = ended.status.success() && said.contains("1 passed");
            assert!(is_right, "{zone}: {said}");
        }
    }

    /// Without a year in them, the days of a change are "the last Sunday of".
    #[cfg(windows)]
    #[test]
    fn midnight_is_that_of_the_zone_of_windows() {
        use windows_sys::Win32::Foundation::SYSTEMTIME;
        use windows_sys::Win32::System::Time::DYNAMIC_TIME_ZONE_INFORMATION;
        let last_sunday = |month, hour| SYSTEMTIME {
            wMonth: month,
            wDay: 5,
            wHour: hour,
            ..Default::default()
        };
        // Windows looks up by its name when the summer time of that year is.
        let key = |name: &str| {
            let mut key = [0; 128];
            for (to, from) in key.iter_mut().zip(name.encode_utf16()) {
                *to = from;
            }
            key
        };
        let india = DYNAMIC_TIME_ZONE_INFORMATION {
            Bias: -330,
            TimeZoneKeyName: key("India Standard Time"),
            ..Default::default()
        };
        let berlin = DYNAMIC_TIME_ZONE_INFORMATION {
            Bias: -60,
            StandardDate: last_sunday(10, 3),
            DaylightDate: last_sunday(3, 2),
            DaylightBias: -60,
            TimeZoneKeyName: key("W. Europe Standard Time"),
            ..Default::default()
        };
        // As in the test above.
        for (zone, winter, summer) in [
            (&india, (1, "01:30", 20_819), (9, "01:30", 20_643)),
            (&berlin, (31, "21:00", 20_818), (8, "22:00", 20_642)),
        ] {
            for (seconds, (day, time, number)) in [(1_798_747_200, winter), (1_783_540_800, summer)]
            {
                let it = here_in(seconds, zone).expect("a time");
                let said = (it.day, &*it.written(false), it.number);
                assert_eq!(said, (day, time, number), "{}", zone.Bias);
            }
        }
    }

    /// The environment counts, so each needs a program of its own.
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_says_whether_it_counts_to_12() {
        const NAME: &str = "clock::tests::linux_says_whether_it_counts_to_12";
        if let Ok(expected) = std::env::var("CLOCK_TEST") {
            assert_eq!(has_12_hours().to_string(), expected);
            return;
        }
        // SAFETY: The name ends with a zero, and only what is there is freed.
        let is_there = unsafe {
            let name = c"en_US.UTF-8".as_ptr();
            let english = libc::newlocale(libc::LC_TIME_MASK, name, std::ptr::null_mut());
            let is_there = !english.is_null();
            if is_there {
                libc::freelocale(english);
            }
            is_there
        };
        // Containers have only "C".
        for (name, has_12) in [("C", false), ("en_US.UTF-8", is_there)] {
            let mut test = std::process::Command::new(std::env::current_exe().expect("a test"));
            let test = test.args(["--exact", NAME]).env_remove("LC_ALL");
            let test = test.env("LANG", "C").env("LC_TIME", name);
            let test = test.env("CLOCK_TEST", has_12.to_string());
            let ended = test.output().expect("it runs");
            let said = String::from_utf8_lossy(&ended.stdout);
            let is_right = ended.status.success() && said.contains("1 passed");
            assert!(is_right, "{name}: {said}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_format_says_whether_it_counts_to_12() {
        // Of en_US, en_IN, C, de_DE and nb_NO. No system has the others.
        let formats = [
            ("%r", true),
            ("%I:%M:%S  %p", true),
            ("%H:%M:%S", false),
            ("%T", false),
            ("kl. %H.%M %z", false),
            ("%-I.%M", true),
            ("%OI:%M", true),
            ("%_H Ip %%p", false),
            ("%", false),
        ];
        for (format, has_12) in formats {
            assert_eq!(is_of_12_hours(format.as_bytes()), has_12, "{format}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_says_whether_it_counts_to_12() {
        for (name, has_12) in [("en-US", true), ("de-DE", false)] {
            let text: Vec<u16> = name.encode_utf16().chain([0]).collect();
            assert_eq!(has_12_hours_in(text.as_ptr()), has_12, "{name}");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_says_whether_it_counts_to_12() {
        // The last one writes "14 h 05".
        for (name, has_12) in [(c"en_US", true), (c"de_DE", false), (c"fr_CA", false)] {
            let id = mac::text(name);
            // SAFETY: `id` is freed once, after its use, and `has_12_hours_in` frees the locale.
            let locale = unsafe {
                let locale = mac::CFLocaleCreate(std::ptr::null(), id);
                mac::CFRelease(id);
                locale
            };
            assert_eq!(has_12_hours_in(locale), has_12, "{name:?}");
        }
        has_12_hours();
    }
}
