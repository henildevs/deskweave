// SPDX-License-Identifier: GPL-3.0-only

//! What sharing the screen costs: `measure <seconds> <pictures a second> [view]`. It takes pictures of `$DISPLAY`, makes
//! parts of them and throws them away. With `view` it also puts them together again. `measure.sh` draws something for it.

#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
fn main() {
    linux::run();
}

#[cfg(target_os = "linux")]
mod linux {
    use std::os::fd::{AsFd as _, AsRawFd as _};
    use std::time::{Duration, Instant};

    use deskweave_media::capture::{Ask, Screen};
    use deskweave_media::tiles::{Coder, Decoder, Offer};

    /// The processor time of this program so far.
    fn used() -> Duration {
        let mut time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: it only writes into `time`.
        unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &raw mut time) };
        Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
    }

    fn memory(what: &str) -> f64 {
        let status = std::fs::read_to_string("/proc/self/status").expect("status");
        let line = status.lines().find(|line| line.starts_with(what));
        let kib = line.and_then(|line| line.split_whitespace().nth(1));
        kib.expect("a number").parse::<f64>().expect("a number") / 1000.0
    }

    fn wait(screen: &Screen, time: Duration) {
        let mut socket = libc::pollfd {
            fd: screen.as_fd().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let time = time.as_nanos().div_ceil(1_000_000) as i32;
        // SAFETY: it is one entry, and it lives until the call is over.
        unsafe { libc::poll(&raw mut socket, 1, time) };
    }

    fn ms(time: Duration) -> f64 {
        time.as_secs_f64() * 1000.0
    }

    pub fn run() {
        let mut words = std::env::args().skip(1);
        let mut number = || -> u32 { words.next().and_then(|n| n.parse().ok()).expect("a number") };
        let (seconds, rate) = (number(), number());
        let views = words.next().as_deref() == Some("view");
        let turn = Duration::from_secs(1) / rate;
        let ask = Ask {
            always: false,
            token: None,
            tell: Box::new(|_| {}),
        };
        let mut screen = Screen::open(ask).expect("a display");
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
            " = fetch {:.2} + compare {:.2} + pack {:.2} + view {:.2} | done after {:.1} ms, 95 %: {:.1} | {:.1} MB, its own {:.1}, shared {:.1}, most {:.1}",
            ms(fetching) / f64::from(count),
            ms(comparing) / f64::from(count),
            ms(packing) / f64::from(count),
            ms(drawing) / f64::from(count),
            at(50),
            at(95),
            memory("VmRSS"),
            memory("RssAnon"),
            memory("RssShmem"),
            memory("VmHWM"),
        );
    }
}
