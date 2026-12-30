// SPDX-License-Identifier: GPL-3.0-only

//! The part that asks the desktop, as the process that it is. This test is the process with the pictures and a bus that never
//! answers. With a real desktop: `scripts/look_test.py`.
#![cfg(target_os = "linux")]

use std::fs;
use std::io::{ErrorKind, Write as _};
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::Command;
use std::thread::sleep;
use std::time::{Duration, Instant};

const SOON: Duration = Duration::from_secs(10);

fn comes(what: &str, mut is: impl FnMut() -> bool) {
    let since = Instant::now();
    while !is() {
        assert!(since.elapsed() < SOON, "not in time: {what}");
        sleep(Duration::from_millis(5));
    }
}

/// How many halves of the fence there are, and those that a container has.
fn halves(of: u32) -> u32 {
    let all = fs::read_to_string(format!("/proc/{of}/status")).expect("it runs");
    let said = all
        .lines()
        .find_map(|line| line.strip_prefix("Seccomp_filters:"));
    said.expect("since Linux 5.9")
        .trim()
        .parse()
        .expect("a number")
}

#[test]
fn it_asks_nobody_before_its_byte_and_goes_with_the_other_one() {
    let folder = tempfile::tempdir().expect("a folder");
    let path = folder.path().join("bus");
    let bus = UnixListener::bind(&path).expect("a bus");
    bus.set_nonblocking(true).expect("a bus that does not wait");
    let (mut ours, its) = UnixStream::pair().expect("a pair");
    let mut ask = Command::new(env!("CARGO_BIN_EXE_deskweave-media"))
        .arg("ask")
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={}", path.display()),
        )
        .env_remove("WAYLAND_DISPLAY")
        .stdin(OwnedFd::from(its))
        .spawn()
        .expect("started");
    let before = halves(std::process::id());

    // Not "always", and a token without a letter.
    ours.write_all(&[0, 0, 0]).expect("a wish");
    comes("the first half of the fence", || {
        halves(ask.id()) == before + 1
    });
    let about = |what| format!("/proc/{}/{what}", ask.id());
    let limits = fs::read_to_string(about("limits")).expect("its limits");
    let core = limits.lines().find(|line| line.starts_with("Max core"));
    let core: Vec<_> = core.expect("a limit").split_whitespace().collect();
    assert_eq!(core[4..6], ["0", "0"], "a crash leaves nothing");
    // Its files belong to root then. For root itself there is no difference.
    let owner = fs::metadata(about("limits")).expect("its files").uid();
    assert_eq!(owner, 0, "nobody looks into it");

    sleep(Duration::from_millis(500));
    let early = bus.accept().map(drop).expect_err("nobody has said yes");
    assert_eq!(early.kind(), ErrorKind::WouldBlock);
    ours.write_all(b"\n").expect("the byte");
    let mut line = None;
    comes("the bus", || {
        line = bus.accept().ok();
        line.is_some()
    });

    // It waits for the bus now, for 3 s, and hears all the same that nobody wants it any more.
    let since = Instant::now();
    drop(ours);
    comes("the end", || ask.try_wait().expect("its end").is_some());
    let took = since.elapsed();
    assert!(
        took < Duration::from_secs(2),
        "it did not hear it: {took:?}"
    );
}
