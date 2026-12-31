// SPDX-License-Identifier: GPL-3.0-only

//! What starting a program on macOS needs, and what `std` does not do.

use std::ffi::{CStr, CString, OsStr, c_char};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::ptr::{null, null_mut};

use super::Role;

/// Tells macOS that the new program is not a part of ours. Apple does not describe it. Browsers and debuggers use it for
/// the programs that they start.
///
/// So it is looked up only here, and a macOS without it does not keep the service from starting. There the view does not
/// start: there is none that counts as a part of Weave.
const NOT_OURS: &CStr = c"responsibility_spawnattrs_setdisclaim";

/// The new program gets its input, its output and the log, but nothing else that is open here, and of our environment only
/// what macOS looks for. For macOS the view is not a part of Weave.
pub fn alone(program: &Path, role: Role) -> io::Result<Command> {
    let start = Start::new(program, role)?;
    let mut command = Command::new(program);
    // SAFETY: this runs between the new process and its program. It takes no memory and no lock, all is ready before.
    unsafe { command.pre_exec(move || Err(start.now())) };
    Ok(command)
}

fn is_needed(name: &OsStr) -> bool {
    let name = name.as_bytes();
    let ours: [&[u8]; 4] = [b"HOME", b"TMPDIR", b"USER", b"__CF_USER_TEXT_ENCODING"];
    // The tests tell it what to play.
    ours.contains(&name) || cfg!(debug_assertions) && name.starts_with(b"MADE_UP")
}

struct Start {
    program: CString,
    environment: Vec<CString>,
    /// Into `environment`, with an empty one at the end.
    pointers: Vec<*const c_char>,
    how: libc::posix_spawnattr_t,
    files: libc::posix_spawn_file_actions_t,
}

// SAFETY: its pointers lead only to what is its own, and nobody changes that.
unsafe impl Send for Start {}
// SAFETY: as above.
unsafe impl Sync for Start {}

impl Start {
    fn new(program: &Path, role: Role) -> io::Result<Self> {
        let mut environment = Vec::new();
        for (name, value) in std::env::vars_os().filter(|(name, _)| is_needed(name)) {
            let mut text = name.into_vec();
            text.push(b'=');
            text.extend(value.into_vec());
            environment.push(CString::new(text)?);
        }
        let mut new = Self {
            program: CString::new(program.as_os_str().as_bytes())?,
            environment,
            pointers: Vec::new(),
            how: null_mut(),
            files: null_mut(),
        };
        new.pointers = new.environment.iter().map(|text| text.as_ptr()).collect();
        new.pointers.push(null());
        // It takes the place of this process, and only the files named here stay open.
        let flags = (libc::POSIX_SPAWN_SETEXEC | libc::POSIX_SPAWN_CLOEXEC_DEFAULT) as i16;
        // SAFETY: plain calls that write into `new`, which lives until they return.
        unsafe {
            done(libc::posix_spawnattr_init(&raw mut new.how))?;
            done(libc::posix_spawn_file_actions_init(&raw mut new.files))?;
            done(libc::posix_spawnattr_setflags(&raw mut new.how, flags))?;
            if role == Role::View {
                done(not_ours()?(&raw mut new.how, 1))?;
            }
            for file in 0..3 {
                let files = &raw mut new.files;
                done(libc::posix_spawn_file_actions_adddup2(files, file, file))?;
            }
        }
        Ok(new)
    }

    /// It returns only if that fails.
    fn now(&self) -> io::Error {
        let arguments = [self.program.as_ptr(), null()];
        // SAFETY: both lists end with an empty one, and all of it lives until the call returns.
        let error = unsafe {
            libc::posix_spawn(
                null_mut(),
                self.program.as_ptr(),
                &raw const self.files,
                &raw const self.how,
                arguments.as_ptr().cast(),
                self.pointers.as_ptr().cast(),
            )
        };
        io::Error::from_raw_os_error(error)
    }
}

impl Drop for Start {
    fn drop(&mut self) {
        // SAFETY: each is made once and freed once. One that was never made is empty, which both calls refuse.
        unsafe {
            libc::posix_spawnattr_destroy(&raw mut self.how);
            libc::posix_spawn_file_actions_destroy(&raw mut self.files);
        }
    }
}

type NotOurs = unsafe extern "C" fn(*mut libc::posix_spawnattr_t, i32) -> i32;

fn not_ours() -> io::Result<NotOurs> {
    // SAFETY: the name ends with a zero. What macOS has under it is a function of this form, or nothing.
    let found = unsafe {
        let found = libc::dlsym(libc::RTLD_DEFAULT, NOT_OURS.as_ptr());
        std::mem::transmute::<*mut libc::c_void, Option<NotOurs>>(found)
    };
    found.ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "macOS cannot set it apart"))
}

fn done(error: i32) -> io::Result<()> {
    match error {
        0 => Ok(()),
        error => Err(io::Error::from_raw_os_error(error)),
    }
}
