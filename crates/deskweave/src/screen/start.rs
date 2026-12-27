// SPDX-License-Identifier: GPL-3.0-only

//! Starts `deskweave-media`, the program for the picture of a screen, and hands it the UDP socket (docs/plan/11-screen.md).
//!
//! The socket stays that of the service, also when the other program uses it. So the firewall of Windows asks only for
//! the service, once, and its yes counts here, too (tried on Windows Server 2025 and Windows 11).

use std::io;
use std::net::UdpSocket;
use std::path::{Path, PathBuf};

use log::info;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};

pub use system::Process;
#[cfg(test)]
pub(super) use system::from_std;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Takes the picture of this screen.
    Show,
    /// Shows that of the other one.
    View,
}

pub trait Line: AsyncRead + AsyncWrite + Unpin {}

impl<T: AsyncRead + AsyncWrite + Unpin> Line for T {}

/// It runs, and waits for the first line.
pub struct Started {
    /// Without it the program ends, so it stays until that is wanted.
    pub line: Box<dyn Line>,
    /// What the first line says for the socket. It goes there as it is.
    pub socket: Value,
    pub process: Process,
}

/// This Weave has no such program, or it does not start. The log says why.
#[derive(Debug)]
pub struct NotThere;

/// Has to be called in the main thread: on Linux the program ends with the thread that started it.
pub fn start(role: Role, socket: UdpSocket) -> Result<Started, NotThere> {
    let Some(program) = program() else {
        info!("screen: the program with the picture is not there");
        return Err(NotThere);
    };
    system::start(&program, socket).map_err(|e| {
        info!("screen: the program for {role:?} does not start: {e}");
        NotThere
    })
}

/// On a Mac it has a bundle of its own, as the icon does (`mac_icon.rs`). Otherwise it lies beside us.
fn program() -> Option<PathBuf> {
    // No test takes a real screen unless it says so.
    if std::env::var_os("DESKWEAVE_TEST_MODE").is_some_and(|on| on == "1") {
        let named = cfg!(debug_assertions).then(|| std::env::var_os("DESKWEAVE_MEDIA_PROGRAM"))?;
        return named.map(PathBuf::from);
    }
    let here = std::env::current_exe().ok()?;
    #[cfg(target_os = "macos")]
    {
        let inner = concat!(
            "Helpers/",
            deskweave_core::name!(),
            " Screen.app/Contents/MacOS/deskweave-media"
        );
        let bundled = here.parent()?.parent()?.join(inner);
        if bundled.is_file() {
            return Some(bundled);
        }
    }
    Some(beside(&here)).filter(|program| program.is_file())
}

fn beside(service: &Path) -> PathBuf {
    service.with_file_name(format!("deskweave-media{}", std::env::consts::EXE_SUFFIX))
}

#[cfg(unix)]
mod system {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    use std::process::{Command, Stdio};

    use super::*;

    pub type Process = std::process::Child;

    #[cfg(test)]
    pub fn from_std(child: std::process::Child) -> Process {
        child
    }

    /// The line is its standard input, in both directions, and the socket its standard output.
    pub fn start(program: &Path, socket: UdpSocket) -> io::Result<Started> {
        let (ours, theirs) = UnixStream::pair()?;
        ours.set_nonblocking(true)?;
        let line = tokio::net::UnixStream::from_std(ours)?;
        let process = Command::new(program)
            .stdin(Stdio::from(OwnedFd::from(theirs)))
            .stdout(Stdio::from(OwnedFd::from(socket)))
            .spawn()?;
        Ok(Started {
            line: Box::new(line),
            socket: 1.into(),
            process,
        })
    }
}

#[cfg(windows)]
mod system {
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::{AsRawHandle, AsRawSocket, FromRawHandle, OwnedHandle};
    use std::path::Path;
    use std::pin::{Pin, pin};
    use std::ptr::null;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::task::{Context, Poll, Waker};

    use deskweave_core::pipe::wide;
    use deskweave_core::screen_line::base64;
    use tokio::io::{Join, ReadBuf};
    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
    use windows_sys::Win32::Foundation::{
        HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Networking::WinSock::{WSADuplicateSocketW, WSAPROTOCOL_INFOW};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_SUSPENDED, CreateProcessW, PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES,
        STARTUPINFOW, TerminateProcess, WaitForSingleObject,
    };

    use super::*;

    /// With the two calls of `std::process::Child` that we need. That one would make the service 55 KB larger.
    pub struct Process(OwnedHandle);

    #[cfg(test)]
    pub fn from_std(child: std::process::Child) -> Process {
        Process(child.into())
    }

    /// What it says, and what it hears. One pipe for both would wait: the program writes while it reads.
    struct Pipes {
        both: Join<NamedPipeServer, NamedPipeServer>,
        /// Windows ends the program when this is closed, also if we crash.
        _job: OwnedHandle,
        /// Until the program has taken its own.
        _socket: UdpSocket,
    }

    pub fn start(program: &Path, socket: UdpSocket) -> io::Result<Started> {
        let (says, its_mouth) = pipe(true)?;
        let (hears, its_ears) = pipe(false)?;
        let job = job()?;
        let (process, id) = spawn(program, &its_ears, &its_mouth, &job)?;
        let mut info = WSAPROTOCOL_INFOW::default();
        // SAFETY: The socket is open, and `info` lives until the call returns.
        let failed = unsafe { WSADuplicateSocketW(socket.as_raw_socket() as _, id, &raw mut info) };
        if failed != 0 {
            return Err(io::Error::last_os_error());
        }
        let size = size_of::<WSAPROTOCOL_INFOW>();
        // SAFETY: Windows has filled all of it, and there are no gaps between its numbers.
        let bytes = unsafe { std::slice::from_raw_parts((&raw const info).cast::<u8>(), size) };
        Ok(Started {
            socket: base64(bytes).into(),
            line: Box::new(Pipes {
                both: tokio::io::join(says, hears),
                _job: job,
                _socket: socket,
            }),
            process: Process(process),
        })
    }

    impl AsyncRead for Pipes {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            into: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            Pin::new(&mut self.both).poll_read(cx, into)
        }
    }

    impl AsyncWrite for Pipes {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            bytes: &[u8],
        ) -> Poll<io::Result<usize>> {
            Pin::new(&mut self.both).poll_write(cx, bytes)
        }

        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.both).poll_flush(cx)
        }

        fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.both).poll_shutdown(cx)
        }
    }

    /// Our end, and that of the program, which is open before anybody else can come.
    fn pipe(it_speaks: bool) -> io::Result<(NamedPipeServer, OwnedHandle)> {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let name = format!(r"\\.\pipe\deskweave-media-{}-{number}", std::process::id());
        let ours = ServerOptions::new()
            .first_pipe_instance(true)
            .reject_remote_clients(true)
            .max_instances(1)
            .access_inbound(it_speaks)
            .access_outbound(!it_speaks)
            .create(&name)?;
        let theirs = OpenOptions::new()
            .read(!it_speaks)
            .write(it_speaks)
            // The other end must not be able to act as us (`SECURITY_ANONYMOUS`).
            .security_qos_flags(0)
            .open(&name)?;
        // Only after this `tokio` reads. The program's end is there already, so it never waits.
        let mut here = Context::from_waker(Waker::noop());
        let is_there = pin!(ours.connect()).poll(&mut here);
        let Poll::Ready(is_there) = is_there else {
            return Err(io::ErrorKind::NotConnected.into());
        };
        is_there?;
        Ok((ours, theirs.into()))
    }

    fn job() -> io::Result<OwnedHandle> {
        // SAFETY: No text and no rights. The handle is new and ours alone.
        let job = unsafe {
            let job = CreateJobObjectW(null(), null());
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            OwnedHandle::from_raw_handle(job)
        };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `limits` has the size that is named, and lives until the call returns.
        let is_set = unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )
        };
        if is_set == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }

    /// Like `windows_start.rs`, but with two handles, and in the job from its first moment.
    fn spawn(
        program: &Path,
        ears: &OwnedHandle,
        mouth: &OwnedHandle,
        job: &OwnedHandle,
    ) -> io::Result<(OwnedHandle, u32)> {
        let (file, mut line) = (wide(program), wide(format!("\"{}\"", program.display())));
        let folder = wide(program.parent().unwrap_or(program));
        let info = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            dwFlags: STARTF_USESTDHANDLES,
            hStdInput: ears.as_raw_handle(),
            hStdOutput: mouth.as_raw_handle(),
            ..STARTUPINFOW::default()
        };
        let mut started = PROCESS_INFORMATION::default();
        // SAFETY: The handles are open. All texts end with a zero, and Windows may write into `line`. `info` has its size.
        // Both handles in `started` are new and ours alone.
        unsafe {
            // Everything else of ours is closed for a new program, and no other one starts at the same time.
            for handle in [ears, mouth] {
                let handle: HANDLE = handle.as_raw_handle();
                if SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) == 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            let is_started = CreateProcessW(
                file.as_ptr(),
                line.as_mut_ptr(),
                null(),
                null(),
                1,
                CREATE_SUSPENDED,
                null(),
                folder.as_ptr(),
                &raw const info,
                &raw mut started,
            );
            if is_started == 0 {
                return Err(io::Error::last_os_error());
            }
            let process = OwnedHandle::from_raw_handle(started.hProcess);
            let thread = OwnedHandle::from_raw_handle(started.hThread);
            let is_ours = AssignProcessToJobObject(job.as_raw_handle(), process.as_raw_handle());
            if is_ours == 0 || ResumeThread(thread.as_raw_handle()) == u32::MAX {
                let failed = io::Error::last_os_error();
                TerminateProcess(process.as_raw_handle(), 1);
                return Err(failed);
            }
            Ok((process, started.dwProcessId))
        }
    }

    impl Process {
        /// If it has already ended, nothing happens.
        pub fn kill(&mut self) -> io::Result<()> {
            // SAFETY: The handle is open.
            match unsafe { TerminateProcess(self.0.as_raw_handle(), 1) } {
                0 => Err(io::Error::last_os_error()),
                _ => Ok(()),
            }
        }

        /// `None` while it runs.
        pub fn try_wait(&mut self) -> io::Result<Option<()>> {
            // SAFETY: The handle is open, and it does not wait.
            let state = unsafe { WaitForSingleObject(self.0.as_raw_handle(), 0) };
            Ok((state != WAIT_TIMEOUT).then_some(()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_program_lies_beside_the_service() {
        let name = if cfg!(windows) {
            "deskweave-media.exe"
        } else {
            "deskweave-media"
        };
        let folder = Path::new("some").join("folder");
        assert_eq!(beside(&folder.join("deskweaved")), folder.join(name));
    }
}
