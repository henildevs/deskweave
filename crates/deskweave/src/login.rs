// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: linux/autostart.js, mac/login.js

//! Starting at login: one file of ours, which the system reads when the user logs in.

use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;

use crate::fsutil;

pub struct Login {
    file: Option<PathBuf>,
    /// This program, or why it cannot be started at login. Worked out at the start: after an
    /// upgrade, Linux adds " (deleted)" to the path.
    program: Result<String, &'static str>,
}

impl Login {
    /// `anywhere`: only for tests, whose programs can be in a temporary folder.
    pub fn new(anywhere: bool) -> Self {
        if cfg!(windows) {
            // Without a path there is nothing to read or to remove, and turning it on says why.
            return Self {
                file: Some(PathBuf::new()),
                program: Err("starting at login does not work on Windows yet"),
            };
        }
        let program = std::env::current_exe().ok();
        let program = program.and_then(|path| path.into_os_string().into_string().ok());
        Self {
            file: file(),
            program: check(program.unwrap_or_default(), anywhere),
        }
    }

    /// Whether the next login starts this copy of the program.
    pub fn is_on(&self) -> bool {
        let text = self.file.as_ref().map(fs::read_to_string);
        match (text, &self.program) {
            (Some(Ok(text)), Ok(program)) => starts(&text, program),
            _ => false,
        }
    }

    /// Whether this program lies where it can be started from at login.
    pub fn has_program(&self) -> bool {
        self.program.is_ok()
    }

    /// Writes or removes the file. The error is a text for the user.
    pub fn set(&self, on: bool) -> Result<(), String> {
        let file = self.file.as_ref().ok_or("there is no home folder")?;
        let result = if on {
            let program = self.program.as_ref().map_err(|e| (*e).to_owned())?;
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

fn check(program: String, anywhere: bool) -> Result<String, &'static str> {
    if program.is_empty() || program.chars().any(char::is_control) || program.contains(NOT_IN_PATH)
    {
        return Err("the path of deskweaved has a character that does not work at login");
    }
    if will_be_gone(&program) && !anywhere {
        return Err(WILL_BE_GONE);
    }
    Ok(program)
}

#[cfg(not(target_os = "macos"))]
use desktop_entry::{NOT_IN_PATH, WILL_BE_GONE, entry, file, starts, will_be_gone};
#[cfg(target_os = "macos")]
use launch_agent::{NOT_IN_PATH, WILL_BE_GONE, entry, file, starts, will_be_gone};

/// `~/.config/autostart/deskweave.desktop`.
#[cfg(not(target_os = "macos"))]
mod desktop_entry {
    use std::path::PathBuf;

    /// Where systemd starts the entry (Plasma, newer GNOME), it does not undo what the
    /// specification asks for with these.
    pub const NOT_IN_PATH: &[char] = &['%', '\\', '$', '"', '`'];
    pub const WILL_BE_GONE: &str = "this copy runs from a temporary folder; move it to another";

    pub fn file() -> Option<PathBuf> {
        let folder = |name| std::env::var_os(name).map(PathBuf::from);
        let config = folder("XDG_CONFIG_HOME").filter(|dir| dir.is_absolute());
        let home = || folder("HOME").filter(|dir| dir.is_absolute());
        let config = config.or_else(|| Some(home()?.join(".config")))?;
        Some(config.join("autostart/deskweave.desktop"))
    }

    pub fn entry(program: &str) -> String {
        format!(
            "[Desktop Entry]\nType=Application\nName={}\nExec=\"{program}\"\n",
            deskweave_core::name!()
        )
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
        is("Exec", &format!("\"{program}\""))
            && !is("Hidden", "true")
            && !is("X-GNOME-Autostart-enabled", "false")
    }

    /// After a restart anybody could put another program there.
    pub fn will_be_gone(program: &str) -> bool {
        let folders = ["/tmp/", "/var/tmp/", "/dev/shm/", "/run/"];
        folders.iter().any(|folder| program.starts_with(folder))
    }
}

/// `~/Library/LaunchAgents`. Without `launchctl`: that would start a second daemon now, or end
/// this one.
#[cfg(any(target_os = "macos", test))]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))] // there only the tests use it
mod launch_agent {
    pub use deskweave_core::paths::mac_place_will_be_gone as will_be_gone;
    use std::path::PathBuf;

    pub const NOT_IN_PATH: &[char] = &[];
    pub const WILL_BE_GONE: &str =
        "this copy runs from a place that will be gone; move it to Applications";
    const LABEL: &str = "io.github.henildevs.deskweave";

    pub fn file() -> Option<PathBuf> {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        let name = format!("Library/LaunchAgents/{LABEL}.plist");
        home.is_absolute().then(|| home.join(name))
    }

    /// Without `KeepAlive`, so that Quit is the end. With the ID of the app, macOS counts the daemon to
    /// it: one permission for the local network, whoever started it, and one name in the login items.
    pub fn entry(program: &str) -> String {
        let program = program.replace('&', "&amp;").replace('<', "&lt;");
        let program = program.replace('>', "&gt;");
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>{LABEL}</string>
  <key>AssociatedBundleIdentifiers</key><string>{LABEL}</string>
  <key>ProgramArguments</key><array><string>{program}</string></array>
  <key>RunAtLoad</key><true/>
  <key>ProcessType</key><string>Interactive</string>
</dict></plist>
"#
        )
    }

    /// The entry of an earlier build has no line with the ID of the app. It starts this program, too, and
    /// becomes a new one when it is turned on again.
    pub fn starts(text: &str, program: &str) -> bool {
        let new = entry(program);
        let is_old = |line: &&str| !line.contains("<key>AssociatedBundleIdentifiers</key>");
        text == new || text.lines().eq(new.lines().filter(is_old))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn login(folder: &std::path::Path, program: &str) -> Login {
        Login {
            file: Some(folder.join("new/folder/entry")),
            program: check(program.to_owned(), false),
        }
    }

    /// From mac-login.js and linux-autostart.js.
    #[test]
    fn it_is_on_only_if_the_file_starts_this_copy() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let here = login(tmp.path(), "/Applications/Weave.app/deskweaved");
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
            program: check(String::new(), false),
        };
        nowhere.set(true).expect_err("no program");
        assert!(!nowhere.is_on());
    }

    /// The older version had another name in the entry, and on a Mac another path.
    #[test]
    fn an_entry_of_an_older_version_can_be_changed() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let here = login(tmp.path(), "/opt/deskweave/deskweaved");
        let file = here.file.clone().expect("a file");
        let read = || fs::read_to_string(&file).expect("read");
        fs::create_dir_all(file.parent().expect("a folder")).expect("mkdir");
        let old = "[Desktop Entry]\nType=Application\nName=Deskweave\nExec=\"/opt/deskweave/deskweaved\"\n";
        if !cfg!(target_os = "macos") {
            fs::write(&file, old).expect("write");
            assert!(here.is_on(), "it starts this copy");
            here.set(true).expect("on");
            assert!(here.is_on() && read().contains("\nName=Weave\n"));
        }
        let old = login(tmp.path(), "/Applications/Deskweave.app/deskweaved");
        old.set(true).expect("on");
        let new = login(tmp.path(), "/Applications/Weave.app/deskweaved");
        assert!(!new.is_on(), "it starts the old copy");
        new.set(true).expect("on");
        assert!(new.is_on() && !old.is_on() && !read().contains("Deskweave.app"));
        old.set(true).expect("on");
        new.set(false).expect("off");
        assert!(!file.exists());
    }

    #[cfg(unix)]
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
        let id = "  <key>AssociatedBundleIdentifiers</key><string>io.github.henildevs.deskweave</string>\n";
        let old = text.replace(id, "");
        assert!(old != text && starts(&old, "/Users/x/R&D <1>/deskweaved"));
        assert!(!starts(&old, "/Users/x/deskweaved"));
        let other = old.replace("<true/>", "<false/>");
        assert!(!starts(&other, "/Users/x/R&D <1>/deskweaved"));
        let translocated = "/private/var/folders/ab/AppTranslocation/1/d/Weave.app/deskweaved";
        assert!(will_be_gone(translocated) && will_be_gone("/Volumes/Weave/deskweaved"));
        assert!(!will_be_gone("/Applications/Weave.app/deskweaved"));
    }

    /// From mac-login.js.
    #[test]
    fn a_copy_that_will_be_gone_leaves_the_file_as_it_is() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let here = login(tmp.path(), "/Applications/Weave.app/deskweaved");
        here.set(true).expect("on");
        let gone: &[&str] = if cfg!(target_os = "macos") {
            &["/Volumes/Weave/deskweaved"]
        } else {
            &["/tmp/x/d", "/var/tmp/d", "/dev/shm/d", "/run/user/1000/d"]
        };
        for program in gone {
            let error = login(tmp.path(), program).set(true).expect_err(program);
            assert_eq!(error, WILL_BE_GONE);
            assert!(!login(tmp.path(), program).is_on());
        }
        assert!(here.is_on());
    }

    #[test]
    fn a_path_that_does_not_work_everywhere_is_refused() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let on_linux = if cfg!(target_os = "macos") {
            ""
        } else {
            "%$\"`\\"
        };
        for c in "\n\u{7f}".chars().chain(on_linux.chars()) {
            let login = login(tmp.path(), &format!("/opt/a{c}b/deskweaved"));
            let error = login.set(true).expect_err("refused");
            assert!(error.contains("a character"), "{error}");
            assert!(!login.is_on() && !tmp.path().join("new").exists());
        }
    }

    /// From linux-autostart.js: the line is read as the specification says.
    #[test]
    #[cfg(target_os = "linux")]
    fn every_path_is_started() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().expect("tempdir");
        for name in [
            "Applications",
            "My Apps",
            "it's; touch pwned & (Küche) #1 ~",
        ] {
            let folder = tmp.path().join(name);
            fs::create_dir(&folder).expect("mkdir");
            let program = folder.join("deskweaved");
            fs::write(&program, "#!/bin/sh\necho \"$#\" >> \"$0.ran\"\n").expect("write");
            let mode = fs::Permissions::from_mode(0o755);
            fs::set_permissions(&program, mode).expect("chmod");
            let program = program.to_str().expect("utf-8").to_owned();
            let login = Login {
                file: Some(folder.join("entry")),
                program: check(program, true),
            };
            login.set(true).expect("on");
            assert!(login.is_on());

            let text = fs::read_to_string(login.file.expect("a file")).expect("read");
            let exec = text.lines().find_map(|line| line.strip_prefix("Exec="));
            let exec = exec.expect("Exec");
            let mut command = std::process::Command::new("sh");
            let status = command.args(["-c", exec]).current_dir(tmp.path()).status();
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
