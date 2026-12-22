// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: linux/autostart.js, mac/login.js

//! Starting at login: one file of ours, which the system reads when the user logs in.

use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;

use crate::fsutil;

pub struct Login {
    file: Option<PathBuf>,
    /// This program. Worked out at the start: after an upgrade, Linux adds " (deleted)" to it.
    program: Option<String>,
}

impl Login {
    pub fn new() -> Self {
        let program = std::env::current_exe().ok();
        let program = program.and_then(|path| path.into_os_string().into_string().ok());
        Self {
            file: file(),
            program: program.filter(|path| !path.chars().any(char::is_control)),
        }
    }

    /// Whether the next login starts this copy of the program.
    pub fn is_on(&self) -> bool {
        let text = self.file.as_ref().map(fs::read_to_string);
        match (text, &self.program) {
            (Some(Ok(text)), Some(program)) => starts(&text, program),
            _ => false,
        }
    }

    /// Writes or removes the file. The error is a text for the user.
    pub fn set(&self, on: bool) -> Result<(), String> {
        let file = self.file.as_ref().ok_or("there is no home folder")?;
        let result = if on {
            let program = self.program.as_ref();
            let program =
                program.ok_or("the path of deskweaved has characters that do not work")?;
            if will_be_gone(program) {
                let msg = "this copy runs from a place that will be gone; move it to Applications";
                return Err(msg.to_owned());
            }
            let folder = file.parent().map_or(Ok(()), fs::create_dir_all);
            folder.and_then(|()| fsutil::replace(file, entry(program).as_bytes()))
        } else {
            fs::remove_file(file)
        };
        match result {
            Err(e) if on || e.kind() != ErrorKind::NotFound => {
                Err(format!("cannot change {}: {e}", file.display()))
            }
            _ => Ok(()),
        }
    }
}

#[cfg(not(target_os = "macos"))]
use desktop_entry::{entry, file, starts, will_be_gone};
#[cfg(target_os = "macos")]
use launch_agent::{entry, file, starts, will_be_gone};

/// `~/.config/autostart/deskweave.desktop`.
#[cfg(not(target_os = "macos"))]
mod desktop_entry {
    use std::path::PathBuf;

    use super::in_exec;

    pub fn file() -> Option<PathBuf> {
        let folder = |name| std::env::var_os(name).map(PathBuf::from);
        let config = folder("XDG_CONFIG_HOME").filter(|dir| dir.is_absolute());
        let home = || folder("HOME").filter(|dir| dir.is_absolute());
        let config = config.or_else(|| Some(home()?.join(".config")))?;
        Some(config.join("autostart/deskweave.desktop"))
    }

    pub fn entry(program: &str) -> String {
        let exec = in_exec(program);
        format!("[Desktop Entry]\nType=Application\nName=Deskweave\nExec={exec}\n")
    }

    /// The desktops turn an entry off by a line in it.
    pub fn starts(text: &str, program: &str) -> bool {
        let lines = text.lines().map(str::trim);
        let lines = lines.skip_while(|line| *line != "[Desktop Entry]").skip(1);
        let lines = lines.take_while(|line| !line.starts_with('['));
        let values: Vec<_> = lines.filter_map(|line| line.split_once('=')).collect();
        let is = |key: &str, value: &str| {
            let line = values.iter().find(|(k, _)| k.trim_end() == key);
            line.is_some_and(|(_, v)| v.trim_start() == value)
        };
        is("Exec", &in_exec(program))
            && !is("Hidden", "true")
            && !is("X-GNOME-Autostart-enabled", "false")
    }

    pub fn will_be_gone(_program: &str) -> bool {
        false
    }
}

/// A program's path in `Exec`: first quoted, then every backslash again for the file itself.
/// An ordinary path keeps no `$` and no backslash: KDE's generator for systemd does not undo them.
#[cfg(not(target_os = "macos"))]
pub fn in_exec(path: &str) -> String {
    let mut quoted = String::from("\"");
    for c in path.chars() {
        match c {
            '\\' => quoted += r"\\\\",
            '"' | '$' | '`' => quoted.extend([r"\\", c.encode_utf8(&mut [0; 4])]),
            '%' => quoted += "%%",
            c => quoted.push(c),
        }
    }
    quoted + "\""
}

/// `~/Library/LaunchAgents`. Without `launchctl`: that would start a second daemon now, or end
/// this one.
#[cfg(any(target_os = "macos", test))]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))] // there only the tests use it
mod launch_agent {
    use std::path::PathBuf;

    const LABEL: &str = "io.github.henildevs.deskweave";

    pub fn file() -> Option<PathBuf> {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        let name = format!("Library/LaunchAgents/{LABEL}.plist");
        home.is_absolute().then(|| home.join(name))
    }

    /// Without `KeepAlive`, so that Quit is the end.
    pub fn entry(program: &str) -> String {
        let program = program.replace('&', "&amp;").replace('<', "&lt;");
        let program = program.replace('>', "&gt;");
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key><array><string>{program}</string></array>
  <key>RunAtLoad</key><true/>
  <key>ProcessType</key><string>Interactive</string>
</dict></plist>
"#
        )
    }

    pub fn starts(text: &str, program: &str) -> bool {
        text == entry(program)
    }

    /// A disk image, or the place where macOS runs a program that was only downloaded.
    pub fn will_be_gone(program: &str) -> bool {
        program.starts_with("/Volumes/") || program.contains("/AppTranslocation/")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn login(folder: &std::path::Path, program: &str) -> Login {
        Login {
            file: Some(folder.join("new/folder/entry")),
            program: Some(program.to_owned()),
        }
    }

    /// From mac-login.js and linux-autostart.js.
    #[test]
    fn it_is_on_only_if_the_file_starts_this_copy() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let here = login(tmp.path(), "/Applications/Deskweave.app/deskweaved");
        assert!(!here.is_on());
        here.set(false).expect("nothing to remove");
        here.set(true).expect("on");
        assert!(here.is_on());
        let moved = login(tmp.path(), "/home/x/deskweaved");
        assert!(!moved.is_on());
        moved.set(true).expect("on");
        assert!(
            moved.is_on() && !here.is_on(),
            "the older entry is replaced"
        );
        moved.set(false).expect("off");
        assert!(!moved.is_on() && !moved.file.expect("a file").exists());

        let nowhere = Login {
            file: here.file,
            program: None,
        };
        nowhere.set(true).expect_err("no program");
        assert!(!nowhere.is_on());
    }

    #[test]
    fn a_refusal_is_told() {
        let tmp = tempfile::tempdir().expect("tempdir");
        fs::write(tmp.path().join("new"), "in the way").expect("write");
        let login = login(tmp.path(), "/usr/bin/deskweaved");
        let error = login.set(true).expect_err("no folder");
        assert!(error.starts_with("cannot change /"), "{error}");
        assert!(!login.is_on());
    }

    /// From mac-login.js.
    #[test]
    fn the_launch_agent_starts_this_program_once() {
        use launch_agent::{entry, starts, will_be_gone};
        let text = entry("/Users/x/R&D <1>/deskweaved");
        assert!(
            text.contains("<array><string>/Users/x/R&amp;D &lt;1&gt;/deskweaved</string></array>")
        );
        assert!(text.contains("<key>RunAtLoad</key><true/>") && !text.contains("KeepAlive"));
        assert!(starts(&text, "/Users/x/R&D <1>/deskweaved"));
        assert!(!starts(&text, "/Users/x/deskweaved"));
        let translocated = "/private/var/folders/ab/AppTranslocation/1/d/Deskweave.app/deskweaved";
        assert!(will_be_gone(translocated) && will_be_gone("/Volumes/Deskweave/deskweaved"));
        assert!(!will_be_gone("/Applications/Deskweave.app/deskweaved"));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_copy_that_will_be_gone_leaves_the_file_as_it_is() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let here = login(tmp.path(), "/Applications/Deskweave.app/deskweaved");
        here.set(true).expect("on");
        let error = login(tmp.path(), "/Volumes/Deskweave/deskweaved").set(true);
        assert!(error.expect_err("no").contains("move it to Applications"));
        assert!(here.is_on());
    }

    /// From linux-autostart.js: the line is read as the specification says.
    #[test]
    #[cfg(not(target_os = "macos"))]
    fn every_path_is_started() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().expect("tempdir");
        for (name, is_ordinary) in [
            ("Applications", true),
            ("My Apps", true),
            ("it's \"$HOME\" 100% `touch pwned` a\\b\\\\c %F", false),
        ] {
            let folder = tmp.path().join(name);
            fs::create_dir(&folder).expect("mkdir");
            let program = folder.join("deskweaved");
            fs::write(&program, "#!/bin/sh\necho \"$#\" >> \"$0.ran\"\n").expect("write");
            let mode = fs::Permissions::from_mode(0o755);
            fs::set_permissions(&program, mode).expect("chmod");
            let login = login(&folder, program.to_str().expect("utf-8"));
            login.set(true).expect("on");
            assert!(login.is_on());

            let text = fs::read_to_string(login.file.expect("a file")).expect("read");
            let exec = text.lines().find_map(|line| line.strip_prefix("Exec="));
            let exec = exec.expect("Exec");
            assert_eq!(!exec.contains(['$', '\\']), is_ordinary, "{exec}");
            let line = exec.replace(r"\\", "\\").replace("%%", "%");
            let mut command = std::process::Command::new("sh");
            let status = command.args(["-c", &line]).current_dir(tmp.path()).status();
            assert!(status.expect("run").success(), "{exec}");
            let ran = fs::read_to_string(folder.join("deskweaved.ran"));
            assert_eq!(ran.expect("it ran"), "0\n", "{exec}");
        }
        assert!(!tmp.path().join("pwned").exists());
    }

    #[test]
    #[cfg(not(target_os = "macos"))]
    fn what_the_desktops_write_counts() {
        let on = entry("/usr/bin/deskweaved");
        let cases = [
            ("", true),
            ("X-GNOME-Autostart-enabled=true\nHidden=false\n", true),
            ("Hidden=true\n", false),
            ("Hidden = true\n", false),
            ("X-GNOME-Autostart-enabled=false\n", false),
            // Another part of the file says nothing about it.
            ("\n[Desktop Action x]\nHidden=true\n", true),
        ];
        for (more, expected) in cases {
            let text = format!("{on}{more}");
            assert_eq!(starts(&text, "/usr/bin/deskweaved"), expected, "{more}");
        }
        assert!(!starts(
            "Exec=\"/usr/bin/deskweaved\"\n",
            "/usr/bin/deskweaved"
        ));
    }
}
