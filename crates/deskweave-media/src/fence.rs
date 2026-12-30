// SPDX-License-Identifier: GPL-3.0-only

//! A fence around the whole process, for the time in which it reads what the other computer sends. If somebody takes over
//! this program with a hostile picture, they find no files, no other programs and no new connections. Linux only so far.
//!
//! It has two halves. The first one comes before the call, when the libraries and the desktop still have to be opened: it is
//! against other programs, and against waiting for connections. The second one is against opening anything, once everything is
//! open. For the end that is seen on GNOME and KDE that is before the call, so both come at once.
//!
//! Each half is a filter of its own, and none comes twice. So the system tells how much of the fence is there
//! (`Seccomp_filters` in `/proc`), and the tests look there.
//!
//! It is seccomp alone and not Landlock with it: Landlock counts only for the thread that asks for it, unless the kernel is
//! very new, and the threads of PipeWire are there before. This one counts for all of them at once, also for those that
//! come later. Nothing in here can take it away again.
//!
//! What it does not do: it is only for what this program does itself. Whatever is open stays open, so it can still send
//! through its own socket, also elsewhere, and talk to the display. It can ask whether a file is there, and how large it is.
//! On GNOME and KDE the line to the desktop lies in another process: `capture/portal/ask.rs`.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

use libc::{c_long, seccomp_data, sock_filter};

const NUMBER: u32 = std::mem::offset_of!(seccomp_data, nr) as u32;
const SYSTEM: u32 = std::mem::offset_of!(seccomp_data, arch) as u32;
/// The lower half, as both systems have it first.
const FIRST: u32 = std::mem::offset_of!(seccomp_data, args) as u32;
const SECOND: u32 = FIRST + 8;

/// Who hears of a file or a socket: the signal for that could go to any program. `libc` does not have all of them.
const F_SETSIG: u32 = 10;
const F_SETOWN_EX: u32 = 15;
const FIOSETOWN: u32 = 0x8901;
const SIOCSPGRP: u32 = 0x8902;

/// `AUDIT_ARCH_X86_64`. Behind another number are the calls of 32 bits, which have other numbers.
#[cfg(target_arch = "x86_64")]
const OURS: u32 = 0xc000_003e;
#[cfg(target_arch = "aarch64")]
const OURS: u32 = 0xc000_00b7;

/// Those that only the older system has. All others are the same with another beginning.
#[cfg(target_arch = "x86_64")]
const OLD: &[c_long] = &[
    libc::SYS_open,
    libc::SYS_creat,
    libc::SYS_link,
    libc::SYS_unlink,
    libc::SYS_symlink,
    libc::SYS_rename,
    libc::SYS_mkdir,
    libc::SYS_rmdir,
    libc::SYS_mknod,
    libc::SYS_chmod,
    libc::SYS_chown,
    libc::SYS_lchown,
    libc::SYS_utime,
    libc::SYS_utimes,
    libc::SYS_futimesat,
    libc::SYS_renameat,
    libc::SYS_uselib,
];
#[cfg(target_arch = "aarch64")]
const OLD: &[c_long] = &[libc::SYS_renameat];

#[cfg(target_arch = "x86_64")]
const OLD_PROGRAMS: &[c_long] = &[libc::SYS_fork, libc::SYS_vfork];
#[cfg(target_arch = "aarch64")]
const OLD_PROGRAMS: &[c_long] = &[];

const FORBIDDEN: &[c_long] = &[
    // Files
    libc::SYS_openat,
    libc::SYS_open_by_handle_at,
    libc::SYS_name_to_handle_at,
    libc::SYS_mq_open,
    libc::SYS_mq_unlink,
    libc::SYS_linkat,
    libc::SYS_unlinkat,
    libc::SYS_symlinkat,
    libc::SYS_renameat2,
    libc::SYS_mkdirat,
    libc::SYS_mknodat,
    libc::SYS_truncate,
    libc::SYS_fchmodat,
    libc::SYS_fchownat,
    libc::SYS_utimensat,
    libc::SYS_setxattr,
    libc::SYS_lsetxattr,
    libc::SYS_removexattr,
    libc::SYS_lremovexattr,
    libc::SYS_mount,
    libc::SYS_umount2,
    libc::SYS_pivot_root,
    libc::SYS_chroot,
    libc::SYS_unshare,
    libc::SYS_setns,
    libc::SYS_inotify_add_watch,
    // Connections, and memory and messages of other programs
    libc::SYS_socket,
    libc::SYS_socketpair,
    libc::SYS_connect,
    libc::SYS_shmget,
    libc::SYS_shmat,
    libc::SYS_shmctl,
    libc::SYS_msgget,
    libc::SYS_semget,
    // Limits, also of other programs. PipeWire asks for some when it begins.
    libc::SYS_prlimit64,
    libc::SYS_setpriority,
];

/// Those that nobody needs even while everything is opened.
const PROGRAMS: &[c_long] = &[
    libc::SYS_bind,
    libc::SYS_listen,
    libc::SYS_execve,
    libc::SYS_execveat,
    libc::SYS_ptrace,
    libc::SYS_process_vm_readv,
    libc::SYS_process_vm_writev,
    libc::SYS_kcmp,
    libc::SYS_kill,
    libc::SYS_tkill,
    libc::SYS_rt_sigqueueinfo,
    libc::SYS_rt_tgsigqueueinfo,
    // Parts of the kernel that nobody here needs, and that had faults
    libc::SYS_bpf,
    libc::SYS_perf_event_open,
    libc::SYS_userfaultfd,
    libc::SYS_add_key,
    libc::SYS_request_key,
    libc::SYS_keyctl,
];

/// From here on the numbers are the same everywhere, and only these are allowed. Whatever else there is, or comes with a
/// newer kernel, is unknown, as on an old one: then the libraries take another way. `clone3` is one of those.
const NEW: c_long = 424;
const NEW_AND_ALLOWED: &[c_long] = &[
    libc::SYS_close_range,
    libc::SYS_faccessat2,
    libc::SYS_epoll_pwait2,
    libc::SYS_futex_waitv,
];

/// Holds for all threads, and for ever. `may_open`: only the first half, as not everything is open.
pub fn close(may_open: bool) -> io::Result<()> {
    static HAS_FIRST: AtomicBool = AtomicBool::new(false);
    if !HAS_FIRST.load(Ordering::Relaxed) {
        add(rules(Some(std::process::id())))?;
        HAS_FIRST.store(true, Ordering::Relaxed);
    }
    if may_open { Ok(()) } else { add(rules(None)) }
}

fn add(mut rules: Vec<sock_filter>) -> io::Result<()> {
    let program = libc::sock_fprog {
        len: rules.len() as u16,
        filter: rules.as_mut_ptr(),
    };
    // SAFETY: `program` and its rules live until the calls return. Nothing else is read or written.
    let done = unsafe {
        libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
        let (what, all) = (
            libc::SECCOMP_SET_MODE_FILTER,
            libc::SECCOMP_FILTER_FLAG_TSYNC,
        );
        libc::syscall(libc::SYS_seccomp, what, all, &raw const program)
    };
    match done {
        0 => Ok(()),
        // The number of a thread that could not have it.
        1.. => Err(io::Error::other("one thread has another fence")),
        _ => Err(io::Error::last_os_error()),
    }
}

/// `own`: the number of this process, for the first half. `None`: the second one.
fn rules(own: Option<u32>) -> Vec<sock_filter> {
    let rule = |code, jt, jf, k| sock_filter { code, jt, jf, k };
    let load = |from| {
        rule(
            (libc::BPF_LD | libc::BPF_W | libc::BPF_ABS) as u16,
            0,
            0,
            from,
        )
    };
    let give = |what| rule((libc::BPF_RET | libc::BPF_K) as u16, 0, 0, what);
    // Both skip the next rule unless it is so.
    let jump = |how, k| rule((libc::BPF_JMP | libc::BPF_K | how) as u16, 0, 1, k);
    let is = |k: u32| jump(libc::BPF_JEQ, k);
    let has = |k: u32| jump(libc::BPF_JSET, k);
    let error = |number| libc::SECCOMP_RET_ERRNO | number as u32;
    let (allow, forbid) = (give(libc::SECCOMP_RET_ALLOW), give(error(libc::EPERM)));

    let mut all = vec![
        load(SYSTEM),
        rule(is(OURS).code, 1, 0, OURS),
        forbid,
        load(NUMBER),
    ];
    let lists = match own {
        Some(_) => [OLD_PROGRAMS, PROGRAMS],
        None => [OLD, FORBIDDEN],
    };
    for &number in lists.into_iter().flatten() {
        all.extend([is(number as u32), forbid]);
    }
    let Some(own) = own else {
        all.push(allow);
        return all;
    };
    // Numbers of x32 are above all others, too.
    let unknown = NEW_AND_ALLOWED.iter().flat_map(|&n| [is(n as u32), allow]);
    let mut unknown: Vec<_> = unknown.collect();
    unknown.push(give(error(libc::ENOSYS)));
    let skip = unknown.len() as u8;
    all.push(rule(
        (libc::BPF_JMP | libc::BPF_K | libc::BPF_JGE) as u16,
        0,
        skip,
        NEW as u32,
    ));
    all.extend(unknown);
    // A thread is fine, another process is not.
    let is_clone = is(libc::SYS_clone as u32);
    all.extend([rule(is_clone.code, 0, 4, is_clone.k), load(FIRST)]);
    all.extend([has(libc::CLONE_THREAD as u32), allow, forbid]);
    // `abort` sends a signal to its own process.
    let is_signal = is(libc::SYS_tgkill as u32);
    all.extend([rule(is_signal.code, 0, 4, is_signal.k), load(FIRST)]);
    all.extend([is(own), allow, forbid]);
    for (call, whats) in [
        (
            libc::SYS_fcntl,
            [libc::F_SETOWN as u32, F_SETOWN_EX, F_SETSIG].as_slice(),
        ),
        (libc::SYS_ioctl, &[FIOSETOWN, SIOCSPGRP]),
    ] {
        let is_it = is(call as u32);
        let skip = 1 + 2 * whats.len() as u8;
        all.extend([rule(is_it.code, 0, skip, is_it.k), load(SECOND)]);
        all.extend(whats.iter().flat_map(|&what| [is(what), forbid]));
        all.push(load(NUMBER));
    }
    all.push(allow);
    all
}

#[cfg(test)]
mod tests;
