// SPDX-License-Identifier: GPL-3.0-only

//! The control socket on Windows: a named pipe that belongs to one user.

use std::cell::Cell;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_OPERATION_ABORTED, ERROR_PIPE_BUSY, HANDLE,
    LocalFree, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    GetNamedSecurityInfoW, GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT, SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    GetAce, GetSidSubAuthority, GetTokenInformation, LABEL_SECURITY_INFORMATION,
    OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SYSTEM_MANDATORY_LABEL_ACE,
    TOKEN_INFORMATION_CLASS, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_USER, TokenElevationType,
    TokenElevationTypeFull, TokenIntegrityLevel, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_OVERLAPPED, ReadFile, SECURITY_IDENTIFICATION, WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::WaitNamedPipeW;
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, INFINITE, OpenProcessToken, SetEvent, WaitForMultipleObjects,
    WaitForSingleObject,
};

/// How long [`Pipe::connect`] waits while the daemon talks to others.
const BUSY: Duration = Duration::from_secs(2);

/// The integrity level of an ordinary program.
const MEDIUM: u32 = 0x2000;

/// Text for a call of Windows.
pub fn wide(text: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

/// Who may open something, written in Microsoft's language for it (SDDL).
pub struct Rights(PSECURITY_DESCRIPTOR);

impl Rights {
    pub fn new(sddl: &str) -> io::Result<Self> {
        let (sddl, mut rights) = (wide(sddl), null_mut());
        // SAFETY: `sddl` ends with a zero, and `rights` takes the new descriptor, which `drop` frees.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &raw mut rights,
                null_mut(),
            )
        };
        check(ok)?;
        Ok(Self(rights))
    }

    pub fn as_ptr(&self) -> PSECURITY_DESCRIPTOR {
        self.0
    }
}

impl Drop for Rights {
    fn drop(&mut self) {
        // SAFETY: Windows made it for us with `LocalAlloc`, and nobody else frees it.
        unsafe { LocalFree(self.0) };
    }
}

pub fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// It stays as it is until somebody changes it.
fn event() -> io::Result<OwnedHandle> {
    // SAFETY: Without a name and with the usual rights, an event has no other requirements.
    let event = unsafe { CreateEventW(null(), 1, 0, null()) };
    if event.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(owned(event))
}

fn owned(handle: HANDLE) -> OwnedHandle {
    // SAFETY: Every caller has just got this open handle from Windows, and gives it away here.
    unsafe { OwnedHandle::from_raw_handle(handle) }
}

/// What Windows knows of a program. A `TOKEN_USER` and the longest SID have 84 bytes; `u64` for the
/// alignment. The caller owns the buffer, because an answer can hold pointers into it.
fn about(process: HANDLE, what: TOKEN_INFORMATION_CLASS, buffer: &mut [u64; 16]) -> io::Result<()> {
    let mut token = null_mut();
    // SAFETY: Windows refuses a handle that is not valid; `token` takes the new one.
    check(unsafe { OpenProcessToken(process, TOKEN_QUERY, &raw mut token) })?;
    let token = owned(token);
    let mut length = 0;
    // SAFETY: The buffer can be written, and its size is right.
    check(unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            what,
            buffer.as_mut_ptr().cast(),
            size_of_val(buffer) as u32,
            &raw mut length,
        )
    })
}

fn about_us(what: TOKEN_INFORMATION_CLASS, buffer: &mut [u64; 16]) -> io::Result<()> {
    // SAFETY: Takes nothing.
    about(unsafe { GetCurrentProcess() }, what, buffer)
}

/// How many rights a program has: the number of its label. No program can send input to one with a higher number.
pub fn level(process: HANDLE) -> io::Result<u32> {
    let mut buffer = [0; 16];
    about(process, TokenIntegrityLevel, &mut buffer)?;
    // SAFETY: On success the buffer starts with a `TOKEN_MANDATORY_LABEL`, whose SID lies in the same buffer. The SID of a
    // label always has one number.
    unsafe {
        let label = buffer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>();
        Ok(*GetSidSubAuthority((*label).Label.Sid, 0))
    }
}

/// Whether it runs "as administrator", while the other programs of this user do not. Where all of them
/// are administrators, Windows has no such difference.
pub fn is_raised() -> io::Result<bool> {
    let mut buffer = [0; 16];
    about_us(TokenElevationType, &mut buffer)?;
    Ok(buffer[0] as i32 == TokenElevationTypeFull)
}

/// The user who runs this program, as Windows writes it: `S-1-5-21-...`.
pub fn user() -> io::Result<String> {
    let mut buffer = [0; 16];
    about_us(TokenUser, &mut buffer)?;
    // SAFETY: On success the buffer starts with a `TOKEN_USER`, whose SID lies in the same buffer. That
    // stays where it is until the end.
    unsafe { sid_text((*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid) }
}

/// The owner of a file or folder, written like [`user`].
pub fn owner(path: &Path) -> io::Result<String> {
    let (mut sid, mut rights) = (null_mut(), null_mut());
    // SAFETY: The name ends with a zero; `sid` points into `rights`, which `Rights` frees after its use.
    unsafe {
        let error = GetNamedSecurityInfoW(
            wide(path).as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &raw mut sid,
            null_mut(),
            null_mut(),
            null_mut(),
            &raw mut rights,
        );
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error as i32));
        }
        let _rights = Rights(rights);
        sid_text(sid)
    }
}

/// # Safety
/// `sid` must point to a valid SID.
unsafe fn sid_text(sid: PSID) -> io::Result<String> {
    let mut text = null_mut();
    // SAFETY: The caller vouches for `sid`; `text` takes a new string.
    check(unsafe { ConvertSidToStringSidW(sid, &raw mut text) })?;
    // SAFETY: The string ends with a zero, is not changed meanwhile, and is freed once.
    unsafe {
        let length = (0..).take_while(|&i| *text.add(i) != 0).count();
        let copy = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
        LocalFree(text.cast());
        Ok(copy)
    }
}

/// The pipe of this user. Another folder than the usual one gets a pipe of its own, for tests.
pub fn path(runtime_dir: &Path, usual: Option<&Path>) -> io::Result<PathBuf> {
    let mut name = format!(r"\\.\pipe\deskweave-{}", user()?);
    if usual != Some(runtime_dir) {
        // What differs between two folders stands at their end.
        let folder: Vec<char> = runtime_dir.to_string_lossy().chars().collect();
        let end = folder.iter().skip(folder.len().saturating_sub(100));
        let end = end.map(|c| if c.is_alphanumeric() { *c } else { '_' });
        name.push('-');
        name.extend(end);
    }
    Ok(name.into())
}

/// A connection to the daemon, used like a `UnixStream`: blocking, with limits.
pub struct Pipe {
    file: File,
    done: OwnedHandle,
    /// `shutdown` was called, here or on a clone.
    over: Arc<OwnedHandle>,
    read_limit: Cell<Option<Duration>>,
    write_limit: Cell<Option<Duration>>,
}

impl Pipe {
    /// Only to a pipe that is ours: another program could have taken the name first. The other side
    /// learns who we are, but cannot act as us.
    pub fn connect(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        let end = Instant::now() + BUSY;
        let file = loop {
            let mut options = OpenOptions::new();
            options.read(true).write(true);
            options.custom_flags(FILE_FLAG_OVERLAPPED);
            options.security_qos_flags(SECURITY_IDENTIFICATION);
            match options.open(path) {
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                    let left = end.saturating_duration_since(Instant::now()).as_millis();
                    // Zero would mean the time that the daemon chose.
                    let left = u32::try_from(left).unwrap_or(0).max(1);
                    // SAFETY: The name ends with a zero.
                    check(unsafe { WaitNamedPipeW(wide(path).as_ptr(), left) })?;
                    if Instant::now() >= end {
                        return Err(late());
                    }
                }
                other => break other?,
            }
        };
        if !is_ours(&file)? {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "another program has taken the control pipe",
            ));
        }
        Self::new(file, Arc::new(event()?), None, None)
    }

    fn new(
        file: File,
        over: Arc<OwnedHandle>,
        read_limit: Option<Duration>,
        write_limit: Option<Duration>,
    ) -> io::Result<Self> {
        Ok(Self {
            file,
            done: event()?,
            over,
            read_limit: read_limit.into(),
            write_limit: write_limit.into(),
        })
    }

    /// For one side that reads and one that writes. Limits set later count for one of them only.
    pub fn try_clone(&self) -> io::Result<Self> {
        let file = self.file.try_clone()?;
        let over = Arc::clone(&self.over);
        Self::new(file, over, self.read_limit.get(), self.write_limit.get())
    }

    /// Whoever reads or writes on it, in any thread, stops with an error, now and later. The other side
    /// sees the end when all clones are gone. There are no halves: it is always `Both`.
    pub fn shutdown(&self, _: Shutdown) -> io::Result<()> {
        // SAFETY: The handle is open.
        check(unsafe { SetEvent(self.over.as_raw_handle()) })
    }

    pub fn set_read_timeout(&self, limit: Option<Duration>) -> io::Result<()> {
        self.read_limit.set(limit);
        Ok(())
    }

    pub fn set_write_timeout(&self, limit: Option<Duration>) -> io::Result<()> {
        self.write_limit.set(limit);
        Ok(())
    }

    /// Starts one read or write and waits for its end, but not longer than `limit`.
    fn run(
        &self,
        limit: Option<Duration>,
        start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> i32,
    ) -> io::Result<usize> {
        // SAFETY: The handle is open.
        if unsafe { WaitForSingleObject(self.over.as_raw_handle(), 0) } == WAIT_OBJECT_0 {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        let pipe = self.file.as_raw_handle();
        let mut state = OVERLAPPED {
            hEvent: self.done.as_raw_handle(),
            ..OVERLAPPED::default()
        };
        if let Err(e) = check(start(pipe, &raw mut state))
            && e.raw_os_error() != Some(ERROR_IO_PENDING as i32)
        {
            return Err(e);
        }
        let limit = limit.map_or(INFINITE, |l| {
            u32::try_from(l.as_millis()).unwrap_or(INFINITE)
        });
        let mut length = 0;
        // SAFETY: Both handles are open. Windows uses `state` and the buffer of the caller until the
        // end; so the last call waits for that, which is at once after `CancelIoEx`.
        let (why, ended) = unsafe {
            let both = [self.over.as_raw_handle(), self.done.as_raw_handle()];
            let why = WaitForMultipleObjects(2, both.as_ptr(), 0, limit);
            if why != WAIT_OBJECT_0 + 1 {
                CancelIoEx(pipe, &raw const state);
            }
            let ended = check(GetOverlappedResult(
                pipe,
                &raw const state,
                &raw mut length,
                1,
            ));
            (why, ended)
        };
        match ended {
            Err(e) if e.raw_os_error() == Some(ERROR_OPERATION_ABORTED as i32) => match why {
                WAIT_OBJECT_0 => Err(io::ErrorKind::ConnectionAborted.into()),
                _ => Err(late()),
            },
            ended => ended.map(|()| length as usize),
        }
    }
}

impl Read for Pipe {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let length = u32::try_from(buffer.len()).unwrap_or(u32::MAX);
        let got = self.run(self.read_limit.get(), |pipe, state| {
            // SAFETY: `run` keeps the buffer and `state` until Windows is done with them.
            unsafe { ReadFile(pipe, buffer.as_mut_ptr(), length, null_mut(), state) }
        });
        match got {
            // The other side has closed it.
            Err(e) if e.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) => Ok(0),
            got => got,
        }
    }
}

impl Write for Pipe {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let length = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
        self.run(self.write_limit.get(), |pipe, state| {
            // SAFETY: `run` keeps the bytes and `state` until Windows is done with them.
            unsafe { WriteFile(pipe, bytes.as_ptr(), length, null_mut(), state) }
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn late() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "no answer in time")
}

/// Whether this user made it, with a program that has the usual rights. One with "low integrity", such
/// as a part of a browser that reads foreign pages, belongs to the same user but must not be trusted.
fn is_ours(pipe: &File) -> io::Result<bool> {
    let (mut sid, mut labels, mut rights) = (null_mut(), null_mut(), null_mut());
    // SAFETY: The handle is open; `sid` and `labels` point into `rights`, which `Rights` frees after
    // their use. A label is a `SYSTEM_MANDATORY_LABEL_ACE`, and its SID starts at `SidStart`.
    unsafe {
        let error = GetSecurityInfo(
            pipe.as_raw_handle(),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION,
            &raw mut sid,
            null_mut(),
            null_mut(),
            &raw mut labels,
            &raw mut rights,
        );
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error as i32));
        }
        let _rights = Rights(rights);
        if sid_text(sid)? != user()? {
            return Ok(false);
        }
        if labels.is_null() || (*labels).AceCount == 0 {
            return Ok(true); // the usual level, medium
        }
        let mut label = null_mut();
        check(GetAce(labels, 0, &raw mut label))?;
        let label = label.cast::<SYSTEM_MANDATORY_LABEL_ACE>();
        let level = sid_text((&raw mut (*label).SidStart).cast())?;
        let level = level.strip_prefix("S-1-16-").and_then(|l| l.parse().ok());
        Ok(level.is_some_and(|level: u32| level >= MEDIUM))
    }
}
