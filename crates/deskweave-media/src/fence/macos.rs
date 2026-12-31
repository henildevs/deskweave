// SPDX-License-Identifier: GPL-3.0-only

//! A fence around the whole process, for the time in which it reads what the other computer sends. From then on it can do only
//! what `macos/both.sb` and the list of its own end name, and nothing takes that back.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

unsafe extern "C" {
    fn sandbox_init(rules: *const c_char, flags: u64, error: *mut *mut c_char) -> c_int;
    fn sandbox_free_error(error: *mut c_char);
    fn sandbox_extension_issue_mach(
        class: *const c_char,
        name: *const c_char,
        flags: u32,
    ) -> *mut c_char;
    fn sandbox_extension_consume(token: *const c_char) -> i64;
    fn sandbox_extension_release(key: i64) -> c_int;
    fn memset_s(to: *mut c_void, long: usize, with: c_int, many: usize) -> c_int;
    static bootstrap_port: u32;
    static mach_task_self_: u32;
    fn bootstrap_look_up(from: u32, name: *const c_char, line: *mut u32) -> c_int;
    fn mach_port_get_refs(task: u32, line: u32, kind: u32, many: *mut u32) -> c_int;
    fn mach_port_mod_refs(task: u32, line: u32, kind: u32, by: c_int) -> c_int;
    fn mach_port_allocate_name(task: u32, kind: u32, number: u32) -> c_int;
}

const DOCK: &CStr = c"com.apple.dock.server";
/// To the Dock, for as long as the view begins. None is less than 0.
static KEY: AtomicI64 = AtomicI64::new(-1);
/// For the tests: the number of the line that AppKit had to the Dock.
#[cfg(debug_assertions)]
pub static LINE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub fn close(is_view: bool) -> io::Result<()> {
    let (both, its) = (
        include_str!("macos/both.sb"),
        if is_view {
            include_str!("macos/view.sb")
        } else {
            include_str!("macos/show.sb")
        },
    );
    let rules = CString::new(format!("{both}{its}{}", own()?))?;
    // Without a key the Dock says of the view that it does not respond, and everything else is as always.
    let token = if is_view {
        // SAFETY: both texts end with a zero. The class is the one in `macos/view.sb`.
        unsafe { sandbox_extension_issue_mach(c"deskweave.begins".as_ptr(), DOCK.as_ptr(), 0) }
    } else {
        std::ptr::null_mut()
    };
    let mut error = std::ptr::null_mut();
    // SAFETY: the text ends with a zero and lives until the call returns, and `error` is ours to write.
    if unsafe { sandbox_init(rules.as_ptr(), 0, &raw mut error) } == 0 {
        if !token.is_null() {
            // SAFETY: macOS made this text, and it ends with a zero. Whoever has it can use it once more, so nothing of it stays.
            unsafe {
                KEY.store(sandbox_extension_consume(token), Ordering::Relaxed);
                memset_s(token.cast(), libc::strlen(token), 0, libc::strlen(token));
                libc::free(token.cast());
            }
        }
        return Ok(());
    }
    if error.is_null() {
        return Err(io::Error::other("macOS does not say why"));
    }
    // SAFETY: macOS made this text, and it is freed once, after its last use.
    let why = unsafe {
        let why = CStr::from_ptr(error).to_string_lossy().into_owned();
        sandbox_free_error(error);
        why
    };
    Err(io::Error::other(why))
}

/// Whether `leave_the_dock` was there.
pub fn has_left_the_dock() -> bool {
    KEY.load(Ordering::Relaxed) < 0
}

/// AppKit has told the Dock that the app is there. Gives back the key, and the line that AppKit still has. First the key:
/// other threads run already, and with it one of them could fetch the line once more.
pub fn leave_the_dock() -> io::Result<()> {
    const NO_SUCH_SERVICE: c_int = 1102;
    let key = KEY.swap(-1, Ordering::Relaxed);
    if key < 0 {
        return Ok(());
    }
    let look_up = |line: &mut u32| {
        // SAFETY: the text ends with a zero, and `line` lives until the call returns.
        unsafe { bootstrap_look_up(bootstrap_port, DOCK.as_ptr(), line) }
    };
    let mut line = 0;
    let answer = look_up(&mut line);
    // SAFETY: a plain call with a number.
    let is_back = unsafe { sandbox_extension_release(key) == 0 };
    let had = match answer {
        0 => let_go(line),
        NO_SUCH_SERVICE => Some(0),
        _ => None,
    };
    #[cfg(debug_assertions)]
    if had > Some(1) {
        // One is ours.
        LINE.store(line, Ordering::Relaxed);
    }
    if is_back && had.is_some() && look_up(&mut line) != 0 {
        return Ok(());
    }
    Err(io::Error::other("the Dock is still there"))
}

/// Drops the line and says how often we had it. A program has one number for each line, so this is that of AppKit, too, which
/// goes on using it. So nothing else may ever get it: see `hold`.
fn let_go(line: u32) -> Option<u32> {
    const SEND: u32 = 0;
    let mut many = 0;
    // SAFETY: plain calls with numbers, and `many` lives until they return.
    let is_gone = unsafe {
        mach_port_get_refs(mach_task_self_, line, SEND, &raw mut many) == 0
            && mach_port_mod_refs(mach_task_self_, line, SEND, -many.cast_signed()) == 0
    };
    (is_gone && hold(line)).then_some(many)
}

/// The number of a line that is gone becomes a line of our own that nobody writes to.
///
/// macOS cannot swap them in one step. What another thread opens in between gets the same place, but another number. Until
/// that is closed ours stands for nothing, and we cannot have it. Mostly it is soon; if not, the answer is no.
fn hold(line: u32) -> bool {
    const RECEIVE: u32 = 1;
    const PLACE_IS_TAKEN: c_int = 5;
    let begin = Instant::now();
    loop {
        // SAFETY: a plain call with numbers.
        match unsafe { mach_port_allocate_name(mach_task_self_, RECEIVE, line) } {
            PLACE_IS_TAKEN if begin.elapsed() < Duration::from_secs(1) => {
                thread::sleep(Duration::from_micros(200));
            }
            answer => return answer == 0,
        }
    }
}

/// macOS wants to know who we are, and reads it from our app. It begins where we were started, which may be a link. If either is
/// missing here, macOS 15 ends the program. macOS 26 does not, and CI has only that one: there no test is red.
fn own() -> io::Result<String> {
    let started = std::env::current_exe()?;
    let program = started.canonicalize()?;
    let beside = |program: &Path| {
        let folder = program.parent().ok_or(io::ErrorKind::NotFound)?;
        let (program, folder) = (quoted(program)?, quoted(folder)?);
        io::Result::Ok(format!(
            "(allow file-read* (literal {program}) (literal {folder}))"
        ))
    };
    let app = (program.parent()).filter(|folder| folder.ends_with("Contents/MacOS"));
    let Some(app) = app.and_then(|folder| folder.ancestors().nth(2)) else {
        return beside(&program);
    };
    let link = if started == program {
        String::new()
    } else {
        // A folder on the way may be a link, too.
        let folder = started.parent().ok_or(io::ErrorKind::NotFound)?;
        let name = started.file_name().ok_or(io::ErrorKind::NotFound)?;
        beside(&folder.canonicalize()?.join(name))?
    };
    Ok(format!(
        "{link}(allow file-read* (subpath {}))",
        quoted(app)?
    ))
}

fn quoted(path: &Path) -> io::Result<String> {
    let path = path.to_str().ok_or(io::ErrorKind::InvalidFilename)?;
    let path = path.replace('\\', "\\\\").replace('"', "\\\"");
    Ok(format!("\"{path}\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" {
        fn mach_port_allocate(task: u32, kind: u32, line: *mut u32) -> c_int;
        fn semaphore_create(task: u32, line: *mut u32, order: c_int, value: c_int) -> c_int;
    }

    /// A line of our own that we can send to, as that to the Dock.
    fn line() -> u32 {
        let mut line = 0;
        // SAFETY: `line` lives until the call returns.
        assert_eq!(
            unsafe { semaphore_create(mach_task_self_, &raw mut line, 0, 0) },
            0
        );
        line
    }

    /// Something else that is opened.
    fn opens() -> u32 {
        let mut new = 0;
        // SAFETY: `new` lives until the call returns.
        assert_eq!(
            unsafe { mach_port_allocate(mach_task_self_, 1, &raw mut new) },
            0
        );
        new
    }

    fn drops(line: u32, kind: u32) {
        // SAFETY: a plain call with numbers, for what only this test has.
        assert_eq!(
            unsafe { mach_port_mod_refs(mach_task_self_, line, kind, -1) },
            0
        );
    }

    /// The other tests open things all the time, and some keep them. Then the program ends, and here another line is tried.
    #[test]
    fn nothing_else_gets_the_number() {
        let held = (0..20).map(|_| line()).find(|&line| let_go(line).is_some());
        let held = held.expect("one of them is held");
        let mut many = 0;
        // SAFETY: a plain call with numbers, and `many` lives until it returns.
        let answer = unsafe { mach_port_get_refs(mach_task_self_, held, 1, &raw mut many) };
        assert_eq!((answer, many), (0, 1), "it is a line of ours");
        for _ in 0..10_000 {
            let new = opens();
            assert_ne!(new, held);
            drops(new, 1);
        }
    }

    #[test]
    fn a_place_that_is_taken_is_waited_for() {
        let place = |number: u32| number >> 8;
        for _ in 0..200 {
            let line = line();
            drops(line, 0);
            let new = opens();
            if place(new) != place(line) {
                // Another test was faster.
                drops(new, 1);
                continue;
            }
            assert_ne!(new, line);
            // SAFETY: a plain call with numbers.
            assert_eq!(
                unsafe { mach_port_allocate_name(mach_task_self_, 1, line) },
                5
            );
            let closes = thread::spawn(move || {
                thread::sleep(Duration::from_millis(50));
                drops(new, 1);
            });
            let is_held = hold(line);
            closes.join().expect("it closes");
            if is_held {
                return;
            }
        }
        panic!("it was never held");
    }
}
