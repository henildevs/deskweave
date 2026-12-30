// SPDX-License-Identifier: GPL-3.0-only

//! What sharing the screen costs: `measure <seconds> <pictures a second> [view]`. It takes pictures of the main display, makes
//! parts of them and throws them away. With `view` it also puts them together again. `measure.sh`, `measure-mac.sh` and
//! `measure.ps1` draw something for it.

fn main() {
    // On GNOME and KDE this program starts itself once more, for the question.
    #[cfg(target_os = "linux")]
    if deskweave_media::asks() {
        return;
    }
    common::run();
}

#[cfg(target_os = "linux")]
mod system {
    use std::os::fd::{AsFd as _, AsRawFd as _};
    use std::time::Duration;

    use deskweave_media::capture::{Ask, Screen};

    pub fn open() -> Screen {
        let ask = Ask {
            always: false,
            token: None,
            tell: Box::new(|_| {}),
        };
        Screen::open(ask).expect("a display")
    }

    /// The processor time of this program so far.
    pub fn used() -> Duration {
        let mut time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: it only writes into `time`.
        unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &raw mut time) };
        Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
    }

    pub fn memory() -> String {
        let status = std::fs::read_to_string("/proc/self/status").expect("status");
        let of = |what: &str| {
            let line = status.lines().find(|line| line.starts_with(what));
            let kib = line.and_then(|line| line.split_whitespace().nth(1));
            kib.expect("a number").parse::<f64>().expect("a number") / 1000.0
        };
        format!(
            "{:.1} MB, its own {:.1}, shared {:.1}, most {:.1}",
            of("VmRSS"),
            of("RssAnon"),
            of("RssShmem"),
            of("VmHWM"),
        )
    }

    pub fn wait(screen: &Screen, time: Duration) {
        let mut socket = libc::pollfd {
            fd: screen.as_fd().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let time = time.as_nanos().div_ceil(1_000_000) as i32;
        // SAFETY: it is one entry, and it lives until the call is over.
        unsafe { libc::poll(&raw mut socket, 1, time) };
    }
}

#[cfg(target_os = "macos")]
mod system {
    use std::time::Duration;

    use deskweave_media::capture::{Ask, Screen};

    pub fn open() -> Screen {
        let tell = Box::new(|_| {});
        Screen::open(Ask {
            always: true,
            token: None,
            tell,
        })
        .expect("a display")
    }

    /// The processor time of this program so far.
    pub fn used() -> Duration {
        let mut time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: it only writes into `time`.
        unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &raw mut time) };
        Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
    }

    pub fn memory() -> String {
        // SAFETY: numbers only, and exactly this structure is written.
        let is = unsafe {
            let mut is: libc::rusage_info_v4 = std::mem::zeroed();
            let place = (&raw mut is).cast();
            let failed = libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V4, place);
            assert_eq!(failed, 0);
            is
        };
        let mb = |bytes: u64| bytes as f64 / 1e6;
        format!(
            "{:.1} MB, its own {:.1}, most {:.1}",
            mb(is.ri_resident_size),
            mb(is.ri_phys_footprint),
            mb(is.ri_lifetime_max_phys_footprint),
        )
    }

    pub fn wait(screen: &Screen, time: Duration) {
        screen.wait(Some(time));
    }
}

#[cfg(windows)]
mod system {
    use std::time::Duration;

    use deskweave_media::capture::Screen;
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

    pub fn open() -> Screen {
        Screen::open(Box::new(|| {}), Box::new(|| {})).expect("a display")
    }

    pub fn used() -> Duration {
        let mut all = [FILETIME::default(); 4];
        let [begin, end, system, user] = &mut all;
        // SAFETY: it only writes the four times.
        unsafe { GetProcessTimes(GetCurrentProcess(), begin, end, system, user) }.expect("times");
        let steps = all[2..].iter().map(|t| {
            Duration::from_nanos(
                (u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)) * 100,
            )
        });
        steps.sum()
    }

    pub fn memory() -> String {
        let mut is = PROCESS_MEMORY_COUNTERS_EX::default();
        let (place, size) = (&raw mut is, size_of_val(&is) as u32);
        let place = place.cast::<PROCESS_MEMORY_COUNTERS>();
        // SAFETY: `size` says how much there is to write into.
        let done = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), place, size) };
        assert!(done.as_bool());
        let mb = |bytes: usize| bytes as f64 / 1e6;
        format!(
            "{:.1} MB, its own {:.1}, most {:.1}",
            mb(is.WorkingSetSize),
            mb(is.PrivateUsage),
            mb(is.PeakWorkingSetSize),
        )
    }

    pub fn wait(screen: &Screen, time: Duration) {
        screen.wait(Some(time));
    }
}

mod common {
    use std::time::{Duration, Instant};

    use deskweave_media::tiles::{Coder, Decoder, Offer};

    use super::system::{memory, open, used, wait};

    fn ms(time: Duration) -> f64 {
        time.as_secs_f64() * 1000.0
    }

    pub fn run() {
        let mut words = std::env::args().skip(1);
        let mut number = || -> u32 { words.next().and_then(|n| n.parse().ok()).expect("a number") };
        let (seconds, rate) = (number(), number());
        let views = words.next().as_deref() == Some("view");
        let turn = Duration::from_secs(1) / rate;
        let mut screen = open();
        let (mut coder, mut decoder) = (Coder::new(), Decoder::new());
        let mut first = 0;
        // For each picture after the first one: time until all parts are there, and its bytes.
        let mut pictures: Vec<(Duration, usize)> = Vec::new();
        let (mut fetching, mut comparing, mut packing, mut drawing) = Default::default();
        let (mut wakes, mut start, mut start_used) = (0u32, Instant::now(), used());
        while first == 0 || start.elapsed() < Duration::from_secs(seconds.into()) {
            let begun = Instant::now();
            screen.want_picture();
            let news = screen.news().expect("news");
            if news.pointer {
                screen.pointer().expect("the pointer");
            }
            if !news.picture {
                let left = Duration::from_secs(seconds.into()).saturating_sub(start.elapsed());
                wait(&screen, left.min(news.again.unwrap_or(left)));
                wakes += 1;
                continue;
            }
            let mut last = used();
            let mut since = |sum: &mut Duration| {
                let now = used();
                *sum += now - std::mem::replace(&mut last, now);
            };
            let (frame, changes) = screen.grab().expect("a picture");
            since(&mut fetching);
            let offer = coder.offer(begun, frame, changes);
            since(&mut comparing);
            let mut bytes = 0;
            let mut parts = Vec::new();
            while let Some(part) = coder.part(64 * 1024) {
                bytes += part.bytes.len();
                if views {
                    parts.push(part.bytes);
                }
            }
            since(&mut packing);
            let took = begun.elapsed();
            for part in parts {
                decoder.take(begun, part).expect("a good part");
            }
            since(&mut drawing);
            if first == 0 {
                first = bytes;
                (fetching, comparing, packing, drawing) = Default::default();
                (start, start_used) = (Instant::now(), used());
            } else if offer == Offer::Begun {
                pictures.push((took, bytes));
            }
            std::thread::sleep(turn.saturating_sub(begun.elapsed()));
        }
        let (time, used) = (start.elapsed().as_secs_f64(), used() - start_used);
        let count = pictures.len().max(1) as u32;
        pictures.sort_unstable();
        let at = |part: usize| {
            pictures
                .get(pictures.len() * part / 100)
                .map_or(0.0, |p| ms(p.0))
        };
        let sum: usize = pictures.iter().map(|p| p.1).sum();
        print!(
            "{} pictures, {wakes} waits, first {} KB, {:.0} KB/s | {:.2} ms of processor a picture ({:.1} %)",
            pictures.len(),
            first / 1000,
            sum as f64 / 1000.0 / time,
            ms(used) / f64::from(count),
            used.as_secs_f64() / time * 100.0,
        );
        println!(
            " = fetch {:.2} + compare {:.2} + pack {:.2} + view {:.2} | done after {:.1} ms, 95 %: {:.1} | {}",
            ms(fetching) / f64::from(count),
            ms(comparing) / f64::from(count),
            ms(packing) / f64::from(count),
            ms(drawing) / f64::from(count),
            at(50),
            at(95),
            memory(),
        );
    }
}
