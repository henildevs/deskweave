// SPDX-License-Identifier: GPL-3.0-only

//! Starting at login on Windows: one value in the registry of this user. It is in the list of Settings,
//! Apps, Startup, and of the Task Manager.

use std::fs;
use std::io;
use std::path::Path;
use std::ptr::null_mut;

use deskweave_core::{name, pipe::wide};
use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows_sys::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
    RegSetKeyValueW,
};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// What the user has turned off in one of these lists. Microsoft does not describe it, so it is only read,
/// and something unknown in it counts as "on".
const SWITCHES: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
/// Windows starts nothing with a longer line.
const MAX_LINE: usize = 260;

#[derive(Clone)]
pub struct Login {
    /// Below which key all this is: "", except in tests.
    root: String,
    /// The line that starts this program, or why it cannot be started at login.
    line: Result<String, &'static str>,
}

impl Login {
    /// `is_test`: never the registry of whoever runs the tests, and the program can be in a temporary folder.
    pub fn new(is_test: bool) -> Self {
        let program = std::env::current_exe().unwrap_or_default();
        let mut root = String::new();
        if is_test {
            let key = deskweave_core::test_env::var("DESKWEAVE_TEST_REGISTRY");
            root = key.unwrap_or_else(|| r"Software\deskweave-test".to_owned()) + r"\";
        }
        Self {
            root,
            line: check(&program, is_test),
        }
    }

    /// Whether the next login starts this copy of the program.
    pub fn is_on(&self) -> bool {
        self.line.as_ref().is_ok_and(|line| self.has(line)) && !self.is_blocked()
    }

    /// The word for the window when it cannot be changed.
    pub fn why(&self) -> &'static str {
        match self.line {
            Err(_) => "bad_place",
            Ok(_) if self.is_blocked() => "login_blocked",
            Ok(_) => "not_saved",
        }
    }

    /// Writes or removes the value. The error is a text for the user.
    pub fn set(&self, on: bool) -> Result<(), String> {
        let key = wide(format!("{}{RUN}", self.root));
        let name = wide(name!());
        let error = if on {
            let line = wide(self.line.as_ref().map_err(|e| (*e).to_owned())?);
            let length = size_of_val(&line[..]) as u32;
            let line = line.as_ptr().cast();
            // SAFETY: Both names and the text end with a zero, and `length` is the size of the text.
            unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    name.as_ptr(),
                    REG_SZ,
                    line,
                    length,
                )
            }
        } else {
            // SAFETY: Both names end with a zero.
            unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) }
        };
        match error {
            0 => {}
            ERROR_FILE_NOT_FOUND if !on => {}
            error => {
                let error = io::Error::from_raw_os_error(error as i32);
                return Err(format!("cannot change the registry: {error}"));
            }
        }
        // The value is needed for the switch there. That one belongs to the user alone.
        if on && self.is_blocked() {
            let text = "it is turned off in Windows; turn it on in Settings, Apps, Startup";
            return Err(text.to_owned());
        }
        Ok(())
    }

    fn has(&self, line: &str) -> bool {
        let mut text = [0u16; MAX_LINE + 2];
        let length = self.read(RUN, RRF_RT_REG_SZ, &mut text);
        // It counts the zero at the end.
        let (Some(length), line) = (length, wide(line)) else {
            return false;
        };
        let text = &text[..length / 2];
        // For Windows a path is the same in capitals.
        // SAFETY: It reads as many letters as each of the two has.
        let order = unsafe {
            CompareStringOrdinal(
                text.as_ptr(),
                text.len() as i32,
                line.as_ptr(),
                line.len() as i32,
                1,
            )
        };
        order == CSTR_EQUAL
    }

    fn is_blocked(&self) -> bool {
        // The first byte is 2 or 6 for "on", 3 or 7 for "off". A time follows.
        let mut value = [0u16; 32];
        let length = self.read(SWITCHES, RRF_RT_REG_BINARY, &mut value);
        length.is_some_and(|length| length > 0) && value[0] & 1 == 1
    }

    /// The number of bytes. `None`: no such value, or it is of another kind or too long.
    fn read(&self, key: &str, kind: u32, value: &mut [u16]) -> Option<usize> {
        let key = wide(format!("{}{key}", self.root));
        let mut length = size_of_val(value) as u32;
        // SAFETY: Both names end with a zero, and Windows writes at most `length` bytes into `value`.
        let error = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                wide(name!()).as_ptr(),
                kind,
                null_mut(),
                value.as_mut_ptr().cast(),
                &raw mut length,
            )
        };
        (error == 0).then_some(length as usize)
    }
}

fn check(program: &Path, is_test: bool) -> Result<String, &'static str> {
    let text = program.to_str().filter(|text| !text.is_empty());
    let text = text.ok_or("the path of deskweaved has a character that does not work at login")?;
    // Both in the same long form.
    let place = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let folder = place(program.parent().unwrap_or(program));
    if !is_test && folder.starts_with(place(&std::env::temp_dir())) {
        return Err("this copy runs from a temporary folder; move it to another");
    }
    // A path has no quotation marks on Windows.
    let line = format!("\"{text}\"");
    if line.encode_utf16().count() > MAX_LINE {
        return Err("the path of deskweaved is too long to start it at login");
    }
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn login(root: &str, program: &str) -> Login {
        Login {
            root: format!(r"{root}\"),
            line: check(Path::new(program), false),
        }
    }

    fn reg(args: &[&str]) {
        let mut command = Command::new("reg");
        command.args(args).arg("/f");
        assert!(command.status().expect("reg").success(), "{args:?}");
    }

    #[test]
    fn it_is_on_only_if_windows_will_start_this_copy() {
        let root = r"Software\deskweave-login-test";
        // Of a run that failed.
        let old = ["delete", &format!(r"HKCU\{root}"), "/f"];
        let _ = Command::new("reg").args(old).output();
        let here = login(root, "C:\\Program Files\\K\u{fc}che & Co\\deskweaved.exe");
        assert!(!here.is_on());
        here.set(false).expect("nothing to remove");
        here.set(true).expect("on");
        assert!(here.is_on());
        let capitals = login(root, "C:\\PROGRAM FILES\\K\u{dc}CHE & CO\\DESKWEAVED.EXE");
        assert!(capitals.is_on(), "the same");
        let moved = login(root, r"D:\Weave\deskweaved.exe");
        assert!(!moved.is_on());
        moved.set(true).expect("on");
        assert!(moved.is_on() && !here.is_on(), "the older one is replaced");
        assert!(login(root, r"d:\weave\DeskWeaved.exe").is_on(), "the same");

        // The Task Manager turns it off, and only the user turns it on again there.
        let switches = format!(r"HKCU\{root}\{SWITCHES}");
        let switch = |value: &str| {
            reg(&[
                "add",
                &switches,
                "/v",
                "Weave",
                "/t",
                "REG_BINARY",
                "/d",
                value,
            ]);
        };
        switch("030000001122334455667788");
        assert!(!moved.is_on());
        let error = moved.set(true).expect_err("blocked");
        assert!(error.contains("Settings, Apps, Startup"), "{error}");
        assert_eq!(moved.why(), "login_blocked");
        assert!(!moved.is_on());
        for on in ["020000000000000000000000", "06"] {
            switch(on);
            assert!(moved.is_on(), "{on}");
        }
        // Not ours to understand.
        reg(&["add", &switches, "/v", "Weave", "/t", "REG_SZ", "/d", "x"]);
        assert!(moved.is_on());

        moved.set(false).expect("off");
        assert!(!moved.is_on());
        let long = r"D:\".to_owned() + &"x".repeat(300);
        let text = "REG_EXPAND_SZ";
        let run = format!(r"HKCU\{root}\{RUN}");
        reg(&["add", &run, "/v", "Weave", "/t", text, "/d", &long]);
        assert!(!moved.is_on(), "of another program");
        reg(&["delete", &format!(r"HKCU\{root}")]);
    }

    #[test]
    fn a_place_that_does_not_last_is_refused() {
        let root = r"Software\deskweave-place-test";
        let gone = std::env::temp_dir().join("deskweaved.exe");
        let long = format!(r"C:\{}\deskweaved.exe", "x".repeat(MAX_LINE));
        for program in [gone.to_str().expect("text"), &long, ""] {
            let login = login(root, program);
            login.set(true).expect_err("refused");
            assert!(!login.is_on() && login.why() == "bad_place", "{program}");
        }
        assert!(check(&gone, true).is_ok(), "for tests");
    }
}
