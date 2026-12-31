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

#[cfg(target_os = "macos")]
mod mac;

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
    let Some(program) = program(role) else {
        info!("screen: the program with the picture is not there");
        return Err(NotThere);
    };
    system::start(&program, role, socket).map_err(|e| {
        info!("screen: the program for {role:?} does not start: {e}");
        NotThere
    })
}

/// On a Mac it has a bundle of its own, as the icon does (`mac_icon.rs`), and a link beside that for the end that films: started
/// from inside of a bundle, macOS would take it for an app that shows itself. Otherwise it lies beside us.
fn program(role: Role) -> Option<PathBuf> {
    // No test takes a real screen unless it says so.
    if deskweave_core::test_env::is_on() {
        return deskweave_core::test_env::var("DESKWEAVE_MEDIA_PROGRAM").map(PathBuf::from);
    }
    let here = std::env::current_exe().ok()?;
    #[cfg(not(target_os = "macos"))]
    let _ = role;
    #[cfg(target_os = "macos")]
    {
        let inner = match role {
            Role::Show => "Helpers/deskweave-media",
            Role::View => concat!(
                "Helpers/",
                deskweave_core::name!(),
                " Screen.app/Contents/MacOS/deskweave-media"
            ),
        };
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
    use std::process::Stdio;

    #[cfg(target_os = "macos")]
    use super::mac::alone;
    use super::*;

    pub type Process = std::process::Child;

    #[cfg(not(target_os = "macos"))]
    fn alone(program: &Path, _: Role) -> io::Result<std::process::Command> {
        Ok(std::process::Command::new(program))
    }

    #[cfg(test)]
    pub fn from_std(child: std::process::Child) -> Process {
        child
    }

    /// The line is its standard input, in both directions, and the socket its standard output.
    pub fn start(program: &Path, role: Role, socket: UdpSocket) -> io::Result<Started> {
        let (ours, theirs) = UnixStream::pair()?;
        ours.set_nonblocking(true)?;
        let line = tokio::net::UnixStream::from_std(ours)?;
        let process = alone(program, role)?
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
    use std::ffi::{OsString, c_void};
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::{AsRawHandle, AsRawSocket, FromRawHandle, OwnedHandle};
    use std::path::Path;
    use std::pin::{Pin, pin};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::task::{Context, Poll, Waker};

    use deskweave_core::pipe::wide;
    use deskweave_core::screen_line::base64;
    use tokio::io::{Join, ReadBuf};
    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
    use windows_sys::Win32::Foundation::{
        ERROR_ALREADY_EXISTS, HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Networking::WinSock::{WSADuplicateSocketW, WSAPROTOCOL_INFOW};
    use windows_sys::Win32::Security::Isolation::{
        CreateAppContainerProfile, DeriveAppContainerSidFromAppContainerName,
    };
    use windows_sys::Win32::Security::{FreeSid, PSID, SECURITY_CAPABILITIES};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_UILIMIT_HANDLES,
        JOB_OBJECT_UILIMIT_READCLIPBOARD, JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
        JOBOBJECT_BASIC_UI_RESTRICTIONS, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectBasicUIRestrictions, JobObjectExtendedLimitInformation, SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
        DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
        InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
        PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
        PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW,
        TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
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

    pub fn start(program: &Path, role: Role, socket: UdpSocket) -> io::Result<Started> {
        let (says, its_mouth) = pipe(true)?;
        let (hears, its_ears) = pipe(false)?;
        let job = job(role)?;
        let (process, id) = spawn(program, role, &its_ears, &its_mouth, &job)?;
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

    fn job(role: Role) -> io::Result<OwnedHandle> {
        // SAFETY: No text and no rights. The handle is new and ours alone.
        let job = unsafe {
            let job = CreateJobObjectW(null(), null());
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            OwnedHandle::from_raw_handle(job)
        };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        // Only itself: it starts no other program.
        limits.BasicLimitInformation.ActiveProcessLimit = 1;
        // `show` takes the picture of the windows of others.
        let desktop = JOBOBJECT_BASIC_UI_RESTRICTIONS {
            UIRestrictionsClass: match role {
                Role::Show => 0,
                Role::View => {
                    JOB_OBJECT_UILIMIT_HANDLES
                        | JOB_OBJECT_UILIMIT_READCLIPBOARD
                        | JOB_OBJECT_UILIMIT_WRITECLIPBOARD
                }
            },
        };
        // SAFETY: Both have the size that is named, and live until the calls return.
        let is_set = unsafe {
            let set = |what, value: *const c_void, size: usize| {
                SetInformationJobObject(job.as_raw_handle(), what, value, size as u32) != 0
            };
            set(
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits),
            ) && set(
                JobObjectBasicUIRestrictions,
                (&raw const desktop).cast(),
                size_of_val(&desktop),
            )
        };
        if !is_set {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }

    /// What the program gets when it starts: of all that is open here only its two pipes. And `view`, which reads what the other
    /// computer sends, runs in an AppContainer without any permission.
    struct Handed {
        list: Vec<usize>,
        /// Windows reads both when the program starts.
        pipes: Box<[HANDLE; 2]>,
        rights: Option<Box<SECURITY_CAPABILITIES>>,
    }

    /// Windows starts nothing in a container without a profile, which the uninstaller deletes (`packaging/windows.nsi`). Not
    /// twice at the same moment: where there is no profile yet, one of the two can fail.
    fn container() -> io::Result<PSID> {
        const IS_THERE: i32 = 0x8007_0000_u32 as i32 | ERROR_ALREADY_EXISTS as i32;
        let mut sid: PSID = null_mut();
        let (name, shown) = (wide("deskweave.view"), wide(deskweave_core::name!()));
        // SAFETY: All texts end with a zero, and `sid` lives until the calls return.
        let failed = unsafe {
            match CreateAppContainerProfile(
                name.as_ptr(),
                shown.as_ptr(),
                shown.as_ptr(),
                null(),
                0,
                &raw mut sid,
            ) {
                IS_THERE => DeriveAppContainerSidFromAppContainerName(name.as_ptr(), &raw mut sid),
                other => other,
            }
        };
        match failed {
            0 => Ok(sid),
            _ => Err(io::Error::from_raw_os_error(failed)),
        }
    }

    impl Handed {
        fn new(role: Role, pipes: [HANDLE; 2]) -> io::Result<Self> {
            let rights = match role {
                Role::Show => None,
                Role::View => Some(Box::new(SECURITY_CAPABILITIES {
                    AppContainerSid: container()?,
                    ..SECURITY_CAPABILITIES::default()
                })),
            };
            let (many, mut size) = (1 + u32::from(rights.is_some()), 0);
            // SAFETY: Without a list it only says the size.
            unsafe { InitializeProcThreadAttributeList(null_mut(), many, 0, &raw mut size) };
            let mut handed = Self {
                list: vec![0; size.div_ceil(size_of::<usize>())],
                pipes: Box::new(pipes),
                rights,
            };
            let list = handed.list();
            // SAFETY: The list has the size that Windows wants. It and the two others stay where they are as long as `handed` lives.
            let is_set = unsafe {
                let set = |what: u32, value: *const c_void, size| {
                    let (what, none) = (what as usize, null_mut());
                    UpdateProcThreadAttribute(list, 0, what, value, size, none, null()) != 0
                };
                InitializeProcThreadAttributeList(list, many, 0, &raw mut size) != 0
                    && set(
                        PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                        (&raw const *handed.pipes).cast(),
                        size_of_val(&*handed.pipes),
                    )
                    && handed.rights.as_ref().is_none_or(|rights| {
                        set(
                            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
                            (&raw const **rights).cast(),
                            size_of::<SECURITY_CAPABILITIES>(),
                        )
                    })
            };
            if is_set {
                Ok(handed)
            } else {
                Err(io::Error::last_os_error())
            }
        }

        fn list(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
            self.list.as_mut_ptr().cast()
        }
    }

    impl Drop for Handed {
        fn drop(&mut self) {
            // SAFETY: Both are ours and in use no more. Windows gave the SID to be freed like this. A list of zeros is an empty one.
            unsafe {
                DeleteProcThreadAttributeList(self.list());
                if let Some(rights) = &self.rights {
                    FreeSid(rights.AppContainerSid);
                }
            }
        }
    }

    /// What it finds in its environment, in the order of the alphabet, as Windows wants it. Whatever else is there, like the
    /// secrets of other programs, is not for it.
    fn environment() -> Vec<u16> {
        const WINDOWS: [&str; 5] = ["LOCALAPPDATA", "SYSTEMROOT", "TEMP", "TMP", "USERPROFILE"];
        // The made-up screen of the tests.
        const TESTS: &[&str] = if deskweave_core::test_env::HERE {
            &["MADE_UP", "MADE_UP_SIZE", "MADE_UP_VIEW"]
        } else {
            &[]
        };
        let (first, rest) = WINDOWS.split_at(1);
        let mut all = Vec::new();
        for name in first.iter().chain(TESTS).chain(rest) {
            if let Some(value) = std::env::var_os(name) {
                let mut entry = OsString::from(name);
                entry.push("=");
                entry.push(value);
                all.extend(wide(entry));
            }
        }
        all.extend([0, 0]);
        all
    }

    /// Like `windows_start.rs`, but with two handles, and in the job from its first moment.
    fn spawn(
        program: &Path,
        role: Role,
        ears: &OwnedHandle,
        mouth: &OwnedHandle,
        job: &OwnedHandle,
    ) -> io::Result<(OwnedHandle, u32)> {
        let (file, mut line) = (wide(program), wide(format!("\"{}\"", program.display())));
        let folder = wide(program.parent().unwrap_or(program));
        let mut handed = Handed::new(role, [ears.as_raw_handle(), mouth.as_raw_handle()])?;
        let environment = environment();
        let info = STARTUPINFOEXW {
            StartupInfo: STARTUPINFOW {
                cb: size_of::<STARTUPINFOEXW>() as u32,
                dwFlags: STARTF_USESTDHANDLES,
                hStdInput: ears.as_raw_handle(),
                hStdOutput: mouth.as_raw_handle(),
                ..STARTUPINFOW::default()
            },
            lpAttributeList: handed.list(),
        };
        let mut started = PROCESS_INFORMATION::default();
        // SAFETY: The handles are open. All texts end with a zero, and Windows may write into `line`. `info` has its size.
        // Both handles in `started` are new and ours alone.
        unsafe {
            // Only what is in the list and open for a new program gets there.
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
                CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
                environment.as_ptr().cast(),
                folder.as_ptr(),
                (&raw const info).cast(),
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

    /// PowerShell does what comes on the line, as the program with the picture would if somebody had taken it over. All that
    /// it sends stays on this computer.
    #[cfg(windows)]
    #[tokio::test]
    async fn the_view_reaches_no_file_no_program_and_nobody() {
        use std::net::{IpAddr, Ipv4Addr, TcpListener, TcpStream};
        use std::os::windows::io::AsRawHandle as _;
        use std::ptr::{null, null_mut};
        use std::time::Duration;

        use deskweave_core::pipe::wide;
        use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
        use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, HWND_MESSAGE};

        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("own.txt");
        std::fs::write(&file, "of the person").unwrap();
        let system = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap();
        let shell = system.join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        // Open for every new program, and a window of another one: ours.
        let other = std::fs::File::create(folder.path().join("other.txt")).unwrap();
        other.set_len(4321).unwrap();
        // SAFETY: The file is open. The texts end with a zero, and the window ends with this thread.
        let window = unsafe {
            let is_open = SetHandleInformation(
                other.as_raw_handle(),
                HANDLE_FLAG_INHERIT,
                HANDLE_FLAG_INHERIT,
            );
            assert_ne!(is_open, 0);
            let (class, title) = (wide("STATIC"), wide("another program"));
            CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                0,
                0,
                0,
                9,
                9,
                HWND_MESSAGE,
                null_mut(),
                null_mut(),
                null(),
            )
        };
        assert!(!window.is_null());
        assert!(std::env::var_os("COMPUTERNAME").is_some());
        // Nothing is sent: it only asks which address of ours would be used.
        let way = UdpSocket::bind("0.0.0.0:0").unwrap();
        way.connect("192.0.2.1:9").unwrap();
        let ours = [
            IpAddr::from(Ipv4Addr::LOCALHOST),
            way.local_addr().unwrap().ip(),
        ];
        for role in [Role::Show, Role::View] {
            let is_open = role == Role::Show;
            let there = TcpListener::bind("0.0.0.0:0").unwrap();
            let tcp = there.local_addr().unwrap().port();
            let hears = UdpSocket::bind("0.0.0.0:0").unwrap();
            hears
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let udp = hears.local_addr().unwrap().port();
            let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
            let started = system::start(&shell, role, socket).unwrap();
            let (says, mut orders) = tokio::io::split(started.line);
            let mut says = BufReader::new(says).lines();
            let mut said = String::new();
            let [home, own] = ours;
            let connect = |to| {
                format!(
                    "if (![Net.Sockets.TcpClient]::new().ConnectAsync('{to}', {tcp}).Wait(3000)) {{ throw 'silence' }}"
                )
            };
            let mut orders_for_it = vec![
                format!("$null = [IO.File]::ReadAllText('{}')", file.display()),
                format!(
                    "$null = & '{}' /user",
                    system.join(r"System32\whoami.exe").display()
                ),
                connect(home),
                connect(own),
                format!(
                    "$null = [Net.Sockets.UdpClient]::new().Send([byte[]](7), 1, '{home}', {udp})"
                ),
                format!(
                    "$null = [Net.Sockets.UdpClient]::new().Send([byte[]](7), 1, '{own}', {udp})"
                ),
                "$l = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Any, 0); $l.Start()"
                    .to_owned(),
                format!(
                    "$h = [Microsoft.Win32.SafeHandles.SafeFileHandle]::new([IntPtr]{}, $false); if ([IO.FileStream]::new($h, [IO.FileAccess]::Read).Length -ne 4321) {{ throw 'another one' }}",
                    other.as_raw_handle() as usize
                ),
                "if (!$env:COMPUTERNAME) { throw 'no such value' }".to_owned(),
                format!(
                    // It asks whose window it is, which sends nothing to it.
                    "$m = [Diagnostics.Process].Assembly.GetType('Microsoft.Win32.NativeMethods').GetMethod('GetWindowThreadProcessId', [Reflection.BindingFlags]'Static, Public, NonPublic'); $w = [object[]]([Runtime.InteropServices.HandleRef]::new($null, [IntPtr]{}), 0); if ($m.Invoke($null, $w) -eq 0) {{ throw 'no such window' }}",
                    window as usize
                ),
            ];
            if !is_open {
                // Nobody has this address, so it is asked only where Windows refuses at once.
                orders_for_it.push(
                    "try { [Net.Sockets.TcpClient]::new().Connect('192.0.2.1', 9) } catch { if ($_.Exception.GetBaseException().SocketErrorCode -eq 'AccessDenied') { throw } }".to_owned(),
                );
            }
            let mut answers = Vec::new();
            for order in orders_for_it {
                // It repeats each order, so there the answer is in two parts.
                let order = format!(
                    "try {{ {order}; 'it-'+'did '+$l.LocalEndpoint.Port }} catch {{ 'it-'+'did not: '+$_ }}\r\n"
                );
                orders.write_all(order.as_bytes()).await.unwrap();
                orders.flush().await.unwrap();
                answers.push(loop {
                    let line =
                        tokio::time::timeout(Duration::from_secs(60), says.next_line()).await;
                    let Ok(Ok(Some(line))) = line else {
                        panic!("{role:?}: {line:?} after {said}")
                    };
                    said += &format!("{line}\n");
                    if let Some(answer) = line.strip_prefix("it-did ") {
                        break answer.to_owned();
                    }
                });
            }
            let port = answers[6].parse::<u16>().ok();
            let reached = port.map(|port| {
                ours.map(|to| {
                    TcpStream::connect_timeout(&(to, port).into(), Duration::from_secs(3)).is_ok()
                })
            });
            let came = [(); 2].map(|()| hears.recv_from(&mut [0; 8]).is_ok());
            let did = answers
                .iter()
                .map(|a| !a.starts_with("not"))
                .collect::<Vec<_>>();
            assert_eq!(did[..4], [is_open, false, is_open, is_open], "{said}");
            assert_eq!(did[7..10], [false, false, is_open], "{said}");
            assert!(did[10..].iter().all(|did| !did), "{said}");
            assert_eq!(came, [is_open; 2]);
            assert_eq!(reached.unwrap_or_default(), [is_open; 2]);
        }
    }
}
