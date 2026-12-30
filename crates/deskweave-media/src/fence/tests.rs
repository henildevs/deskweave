// SPDX-License-Identifier: GPL-3.0-only

use std::fs::{self, File};
use std::io::{self, Read as _, Write as _};
use std::net::{TcpListener, UdpSocket};
use std::os::unix::net::UnixStream;
use std::process::Command;
use std::sync::mpsc::channel;
use std::thread;

use libc::c_long;

use crate::End;
use crate::process;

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
    // The first one: files and connections, but no other programs.
    let halves = || {
        let all = fs::read_to_string("/proc/self/status").expect("who we are");
        let said = all.lines().find_map(|l| l.strip_prefix("Seccomp_filters:"));
        said.expect("since Linux 5.9")
            .trim()
            .parse::<u32>()
            .expect("a number")
    };
    let before = halves();
    super::close(true).expect("a fence");
    super::close(true).expect("it is there");
    assert_eq!(halves(), before + 1, "the first half, once");
    File::open(folder.path().join("open")).expect("it still opens");
    UdpSocket::bind("127.0.0.1:0").expect_err("nobody can come in");
    let new = UnixStream::pair().expect("a pair");
    drop(new);
    no_other_program();

    // Reading a file is over after the second one.
    let mut status = File::open("/proc/self/status").expect("who we are");
    super::close(false).expect("a fence");
    let mut said = String::new();
    status.read_to_string(&mut said).expect("it is open");
    let both = format!("Seccomp_filters:\t{}\n", before + 2);
    assert!(said.contains(&both), "both halves");
    nothing_goes(folder.path());
    order.send(()).expect("it waits");
    older.join().expect("nothing goes there, too");
    let path = folder.path().to_owned();
    let newer = thread::spawn(move || nothing_goes(&path));
    newer.join().expect("nor in a new one");

    // Whatever was open goes on.
    open.write_all(b"more").expect("it is open");
    open.try_clone().expect("another handle");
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
    // The system does not take any number of them. Then it is over.
    let ends = (0..1000).any(|_| process::fence(false) == Err(End::Broken));
    assert!(ends, "it goes on without a fence");
    println!("all tried");
}

fn refused<T>(what: io::Result<T>) {
    let error = what.err().and_then(|e| e.raw_os_error());
    assert!(
        matches!(error, Some(libc::EPERM | libc::ENOSYS)),
        "{error:?}"
    );
}

fn call(what: c_long) -> io::Result<c_long> {
    match what {
        -1 => Err(io::Error::last_os_error()),
        done => Ok(done),
    }
}

/// Each one alone, with what makes no sense: without the fence it is another error, or nothing happens.
fn refuses_each(numbers: &[c_long]) {
    for number in numbers {
        // SAFETY: plain calls with numbers. No address in it can be read or written.
        refused(call(unsafe { libc::syscall(*number, -1, 0, 0, 0, 0, 0) }));
    }
}

fn no_other_program() {
    refused(Command::new("/bin/true").status());
    refuses_each(&[
        libc::SYS_execve,
        libc::SYS_execveat,
        libc::SYS_kill,
        libc::SYS_tkill,
        libc::SYS_process_vm_readv,
        libc::SYS_process_vm_writev,
    ]);
    // SAFETY: plain calls with numbers, and none of them does anything if it is refused. A child would end at once.
    unsafe {
        refused(call(match libc::fork() {
            0 => libc::_exit(0),
            other => other.into(),
        }));
        refused(call(libc::kill(libc::getppid(), 0).into()));
        refused(call(libc::syscall(
            libc::SYS_tgkill,
            libc::getppid(),
            libc::getppid(),
            0,
        )));
        refused(call(libc::ptrace(libc::PTRACE_TRACEME)));
        for what in [libc::F_SETOWN, 15, 10] {
            refused(call(libc::fcntl(0, what, 0).into()));
        }
        for what in [0x8901, 0x8902] {
            refused(call(libc::ioctl(0, what, 0).into()));
        }
    }
    // The way of 32 bits. There 20 asks for the own number, and that cannot fail.
    #[cfg(target_arch = "x86_64")]
    {
        let mut answer = 20_i32;
        // SAFETY: it only asks. The system gives everything back but the answer.
        unsafe { std::arch::asm!("int 0x80", inlateout("eax") answer) };
        assert_eq!(answer, -libc::EPERM);
    }
}

fn nothing_goes(folder: &std::path::Path) {
    let file = folder.join("open");
    refused(File::open(&file));
    refused(File::create(folder.join("new")));
    refused(fs::remove_file(&file));
    refused(fs::rename(&file, folder.join("other")));
    refused(fs::create_dir(folder.join("folder")));
    refused(UdpSocket::bind("127.0.0.1:0"));
    refused(TcpListener::bind("127.0.0.1:0"));
    refuses_each(&[
        libc::SYS_socket,
        libc::SYS_socketpair,
        libc::SYS_connect,
        libc::SYS_bind,
        libc::SYS_listen,
        libc::SYS_shmget,
        libc::SYS_shmat,
        libc::SYS_shmctl,
        libc::SYS_msgget,
        libc::SYS_semget,
        libc::SYS_inotify_add_watch,
        libc::SYS_setpriority,
        libc::SYS_io_uring_setup,
        libc::SYS_openat2,
        libc::SYS_pidfd_open,
        470,
    ]);
    no_other_program();
}
