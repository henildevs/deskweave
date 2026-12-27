// SPDX-License-Identifier: GPL-3.0-only

use std::fs::{self, File};
use std::io::{self, Write as _};
use std::net::{TcpListener, UdpSocket};
use std::process::Command;
use std::sync::mpsc::channel;
use std::thread;

const INSIDE: &str = "DESKWEAVE_TEST_FENCE";

/// In a process of its own, as nobody can take it away again.
#[test]
fn nobody_gets_out() {
    if std::env::var_os(INSIDE).is_some() {
        return inside();
    }
    let mut again = Command::new(std::env::current_exe().expect("this program"));
    let name = "fence::tests::nobody_gets_out";
    let again = again
        .args(["--exact", name, "--nocapture"])
        .env(INSIDE, "1");
    let done = again.output().expect("it runs");
    let said = String::from_utf8_lossy(&done.stdout);
    let more = String::from_utf8_lossy(&done.stderr);
    assert!(
        done.status.success() && said.contains("all tried"),
        "{said}{more}"
    );
}

fn inside() {
    let folder = tempfile::tempdir().expect("a folder");
    let mut open = File::create(folder.path().join("open")).expect("a file");
    let there = UdpSocket::bind("127.0.0.1:0").expect("a socket");
    let here = UdpSocket::bind("127.0.0.1:0").expect("a socket");
    // As those of PipeWire: it is there before the fence.
    let (order, orders) = channel::<()>();
    let path = folder.path().to_owned();
    let older = thread::spawn(move || {
        orders.recv().expect("an order");
        nothing_goes(&path);
    });
    super::close().expect("a fence");
    nothing_goes(folder.path());
    order.send(()).expect("it waits");
    older.join().expect("nothing goes there, too");
    let path = folder.path().to_owned();
    let newer = thread::spawn(move || nothing_goes(&path));
    newer.join().expect("nor in a new one");

    // Whatever was open goes on.
    open.write_all(b"more").expect("it is open");
    let to = there.local_addr().expect("an address");
    here.send_to(b"hello", to).expect("it is open");
    // SAFETY: plain calls with numbers. The first one gives new memory without a name.
    unsafe {
        assert!(libc::memfd_create(c"x".as_ptr(), 0) >= 0);
        assert_eq!(
            libc::syscall(libc::SYS_tgkill, libc::getpid(), libc::gettid(), 0),
            0
        );
    }
    println!("all tried");
}

fn nothing_goes(folder: &std::path::Path) {
    fn refused<T>(what: io::Result<T>) {
        let error = what.err().and_then(|e| e.raw_os_error());
        assert!(
            matches!(error, Some(libc::EPERM | libc::ENOSYS)),
            "{error:?}"
        );
    }
    let file = folder.join("open");
    refused(File::open(&file));
    refused(File::create(folder.join("new")));
    refused(fs::remove_file(&file));
    refused(fs::rename(&file, folder.join("other")));
    refused(fs::create_dir(folder.join("folder")));
    refused(Command::new("/bin/true").status());
    refused(UdpSocket::bind("127.0.0.1:0"));
    refused(TcpListener::bind("127.0.0.1:0"));
    let call = |what: libc::c_int| match what {
        -1 => Err(io::Error::last_os_error()),
        done => Ok(done),
    };
    // SAFETY: plain calls with numbers, and none of them does anything if it is refused. A child would end at once.
    unsafe {
        refused(call(match libc::fork() {
            0 => libc::_exit(0),
            other => other,
        }));
        refused(call(libc::kill(libc::getppid(), 0)));
        refused(call(libc::ptrace(libc::PTRACE_TRACEME) as libc::c_int));
        let new = [
            libc::SYS_io_uring_setup,
            libc::SYS_openat2,
            libc::SYS_pidfd_open,
            470,
        ];
        for number in new {
            refused(call(libc::syscall(number, 0, 0, 0, 0, 0) as libc::c_int));
        }
    }
}
