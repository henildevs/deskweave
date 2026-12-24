// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: linux/sendto.js

//! "Send to <device>" in the menus of the Linux file managers. These files run commands, and the
//! name of a device comes from the network: it is only a label, and never part of a command.

use deskweave_core::name;
use std::cell::Cell;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use log::warn;
use tokio::runtime::Handle;
use tokio::sync::mpsc::Sender;

use super::disk;
use super::name::clean_name;
use crate::packet::is_valid_device_id;

/// Every file has this line. One without it belongs to the user.
const MARK: &str = "# Made by Deskweave";

pub struct Menus {
    /// The `deskweave` beside this program. Worked out at the start: after an upgrade, Linux adds
    /// " (deleted)" to our path.
    program: Option<String>,
    number: Cell<u64>,
}

impl Menus {
    pub fn new() -> Self {
        let path = std::env::current_exe().map(|path| path.with_file_name("deskweave"));
        let path = path
            .ok()
            .and_then(|path| path.into_os_string().into_string().ok());
        Self {
            program: path.filter(|path| !path.chars().any(char::is_control)),
            number: Cell::new(0),
        }
    }

    /// Makes the entries for these devices (ID and name), and removes all others of ours.
    pub fn update(&self, devices: Vec<(String, String)>, guard: Sender<()>) {
        static LAST: Mutex<u64> = Mutex::new(0);
        let Some(program) = self.program.clone() else {
            return;
        };
        let number = self.number.get() + 1;
        self.number.set(number);
        let job = move || {
            // Two jobs can run in the wrong order. Then the older one has nothing to do.
            let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
            if number > *last {
                *last = number;
                disk::enter();
                if let Err(e) = write_all(&program, &devices) {
                    warn!(
                        "files: cannot change the menus of the file managers: {}",
                        e.kind()
                    );
                }
            }
            drop((last, guard));
        };
        disk::spawn(&Handle::current(), Box::new(job));
    }
}

fn write_all(program: &str, devices: &[(String, String)]) -> io::Result<()> {
    // A test in this library runs with the home folder of whoever started it. `sync` has tests of its own.
    if cfg!(test) {
        return Ok(());
    }
    let variable = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    let folder = |name, default| {
        let folder = variable(name)
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute());
        folder.or_else(|| Some(Path::new(&variable("HOME")?).join(default)))
    };
    let (data, config) = (
        folder("XDG_DATA_HOME", ".local/share"),
        folder("XDG_CONFIG_HOME", ".config"),
    );
    let (Some(data), Some(config)) = (data, config) else {
        return Err(ErrorKind::NotFound.into());
    };
    let path = variable("PATH").unwrap_or_else(|| OsString::from("/usr/bin:/bin"));
    let is_installed = |manager: &str| {
        std::env::split_paths(&path).any(|dir| {
            let meta = fs::metadata(dir.join(manager));
            meta.is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
    };
    sync(&data, &config, is_installed, program, devices)
}

fn sync(
    data: &Path,
    config: &Path,
    is_installed: impl Fn(&str) -> bool,
    program: &str,
    devices: &[(String, String)],
) -> io::Result<()> {
    let [nautilus, caja, nemo, dolphin] = [
        data.join("nautilus/scripts"),
        config.join("caja/scripts"),
        data.join("nemo/actions"),
        data.join("kio/servicemenus"),
    ];
    let labels = labels(devices);
    let mut wanted = Vec::new();
    for (manager, dir) in [("nautilus", &nautilus), ("caja", &caja)] {
        if is_installed(manager) {
            wanted.extend(labels.iter().map(|(id, label)| {
                let program = program.replace('\'', "'\\''");
                let run = format!("exec '{program}' send --no-wait {id} -- \"$@\"");
                (
                    dir.join(label),
                    format!("#!/bin/sh\n{MARK}\n{run}\n"),
                    0o755,
                )
            }));
        }
    }
    let exec = |id: &str| format!("Exec={} send --no-wait {id} -- %F", in_exec(program));
    if is_installed("nemo") {
        wanted.extend(labels.iter().map(|(id, label)| {
            // Without `EscapeSpaces`, old versions of Nemo split a name at its spaces.
            let text = format!(
                "{MARK}\n[Nemo Action]\nName={}\n{}\nIcon-Name=document-send\n\
                 Selection=notnone\nExtensions=any;\nEscapeSpaces=true\n",
                label.replace('_', "__"), // a single one marks a key
                exec(id)
            );
            (
                nemo.join(format!("deskweave-send-{id}.nemo_action")),
                text,
                0o644,
            )
        }));
    }
    if is_installed("dolphin") && !labels.is_empty() {
        let (mut names, mut actions) = (String::new(), String::new());
        for (n, (id, label)) in labels.iter().enumerate() {
            names += &format!("send{n};");
            actions += &format!(
                "\n[Desktop Action send{n}]\nName={label}\nIcon=document-send\n{}\n",
                exec(id)
            );
        }
        let text = format!(
            "{MARK}\n[Desktop Entry]\nType=Service\nMimeType=all/allfiles;inode/directory;\nActions={names}\n\
             X-KDE-Priority=TopLevel\n{actions}"
        );
        wanted.push((dolphin.join("deskweave-send.desktop"), text, 0o755));
    }

    let mut result = Ok(());
    for dir in [&nautilus, &caja, &nemo, &dolphin] {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let text = ours(&path);
            let is_old = text
                .is_some_and(|text| !wanted.iter().any(|(p, new, _)| *p == path && *new == text));
            if is_old {
                result = fs::remove_file(&path).and(result);
            }
        }
    }
    for (path, text, mode) in &wanted {
        result = write_new(path, text, *mode).and(result);
    }
    result
}

/// The content of a file that we made.
fn ours(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    if !name.starts_with("Send to ") && !name.starts_with("deskweave-send") {
        return None;
    }
    let is_file = fs::symlink_metadata(path).ok()?.is_file();
    let text = is_file.then(|| fs::read_to_string(path).ok())??;
    text.lines().any(|line| line == MARK).then_some(text)
}

/// A file that is there already is right, or it is the user's.
fn write_new(path: &Path, text: &str, mode: u32) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut options = OpenOptions::new();
    match options.write(true).create_new(true).mode(mode).open(path) {
        Ok(mut file) => {
            let written = file.write_all(text.as_bytes());
            if written.is_err() {
                // Without our mark it would stay for ever.
                let _ = fs::remove_file(path);
            }
            written
        }
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e),
    }
}

/// The ID and the menu entry of each device. Devices with the same name show their whole ID: it is
/// too long for a name, so no device can take over the entry of another by its name.
fn labels(devices: &[(String, String)]) -> Vec<(&str, String)> {
    let valid = devices.iter().filter(|(id, _)| is_valid_device_id(id));
    // In an entry for Nemo, `%F` would be the selected files.
    let clean = |name: &str| clean_name(&name.replace('/', "_").replace('%', ""), false);
    let names: Vec<_> = valid.map(|(id, name)| (id, clean(name))).collect();
    let label = |(id, name): &(&String, String)| {
        let same = |(_, other): &&(_, String)| other.to_lowercase() == name.to_lowercase();
        if names.iter().filter(same).count() > 1 {
            format!("Send to {name} {id} ({})", name!())
        } else {
            format!("Send to {name} ({})", name!())
        }
    };
    names.iter().map(|n| (n.0.as_str(), label(n))).collect()
}

/// A program's path in `Exec`: first quoted, then every backslash again for the file itself.
fn in_exec(path: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::put_program::put_program;
    use std::process::Command;

    const ID: &str = "0123456789abcdef0123456789abcdef";
    const OTHER: &str = "fedcba9876543210fedcba9876543210";

    fn devices(list: &[(&str, &str)]) -> Vec<(String, String)> {
        let owned = |(id, name): &(&str, &str)| ((*id).to_owned(), (*name).to_owned());
        list.iter().map(owned).collect()
    }

    fn all_files(dir: &Path) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for entry in fs::read_dir(dir).expect("read dir").flatten() {
            if entry.path().is_dir() {
                files.extend(all_files(&entry.path()));
            } else {
                files.push(entry.path());
            }
        }
        files.sort();
        files
    }

    /// Runs what a file manager would run, with these files selected.
    fn run(entry: &Path, folder: &Path, files: &[&str]) {
        let text = fs::read_to_string(entry).expect("read");
        let command = match text.lines().find_map(|line| line.strip_prefix("Exec=")) {
            Some(exec) => {
                let exec = exec.replace(r"\\", "\\").replace("%%", "\0");
                let exec = exec.replace("%F", "\"$@\"").replace('\0', "%");
                let mut command = Command::new("sh");
                command.args(["-c", &exec, "sh"]).args(files);
                command.current_dir(folder).status()
            }
            // Not started itself: this process has just written it, see `put_program`.
            None => {
                let mode = entry.metadata().expect("there").permissions().mode();
                assert!(text.starts_with("#!/bin/sh\n") && mode & 0o100 != 0);
                let mut command = Command::new("sh");
                command.arg(entry).args(files).current_dir(folder).status()
            }
        };
        assert!(command.expect("run").success(), "{text}");
    }

    #[test]
    fn a_device_name_runs_nothing_and_every_path_arrives_whole() {
        let tmp = tempfile::tempdir().expect("tempdir");
        // Its path has all that means something to a shell or a desktop entry.
        let bin = tmp.path().join("a b'c\"d$HOME%F`touch pwned`\\\\e");
        fs::create_dir(&bin).expect("mkdir");
        let program = bin.join("deskweave");
        put_program(&program, "#!/bin/sh\nprintf '%s\\0' \"$@\" > args\n");
        let program = program.to_str().expect("utf-8");

        let hostile = "x' $(touch pwned) %F\nExec=touch pwned\n/../y";
        let entries = tmp.path().join("entries");
        let devices = devices(&[(ID, hostile), ("../../bad", "bad")]);
        sync(&entries, &entries, |_| true, program, &devices).expect("sync");
        let files = all_files(&entries);
        let label = "Send to x' $(touch pwned) F_Exec=touch pwned__.._y (Weave)";
        let action = format!("nemo/actions/deskweave-send-{ID}.nemo_action");
        let expected = [
            format!("caja/scripts/{label}"),
            "kio/servicemenus/deskweave-send.desktop".to_owned(),
            format!("nautilus/scripts/{label}"),
            action,
        ];
        assert_eq!(files, expected.map(|name| entries.join(name)));
        let nemo = fs::read_to_string(&files[3]).expect("read");
        assert!(
            nemo.contains("Name=Send to x' $(touch pwned) F__Exec="),
            "{nemo}"
        );
        // Without these the file manager shows it for files only.
        assert!(nemo.contains("\nExtensions=any;\n"), "{nemo}");
        let kio = fs::read_to_string(&files[1]).expect("read");
        assert!(kio.contains(";inode/directory;\n"), "{kio}");

        let work = tmp.path().join("work");
        fs::create_dir(&work).expect("mkdir");
        let selected = ["a\nb", "-x", "$(touch pwned)", "c 'd\" %F"];
        for file in &files {
            let text = fs::read_to_string(file).expect("read");
            assert_eq!(text.lines().filter(|l| l.contains("--no-wait")).count(), 1);
            run(file, &work, &selected);
            let args = fs::read_to_string(work.join("args")).expect("args");
            let args: Vec<_> = args.split_terminator('\0').collect();
            assert_eq!(args[..4], ["send", "--no-wait", ID, "--"], "{file:?}");
            assert_eq!(args[4..], selected, "{file:?}");
            assert_eq!(all_files(&work).len(), 1, "something else ran");
        }
    }

    #[test]
    fn only_our_own_files_are_replaced_and_removed() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (data, config) = (tmp.path().join("data"), tmp.path().join("config"));
        let scripts = data.join("nautilus/scripts");
        fs::create_dir_all(&scripts).expect("mkdir");
        for name in ["mine", "Send to Tablet (Weave)"] {
            fs::write(scripts.join(name), "#!/bin/sh\n").expect("write");
        }
        let names = || {
            let files = all_files(tmp.path()).into_iter();
            let names = files.map(|f| f.file_name().expect("name").to_string_lossy().into_owned());
            names.collect::<Vec<_>>()
        };
        let sync = |program: &str, list: &[(&str, &str)]| {
            let installed = |name: &str| name == "nautilus";
            sync(&data, &config, installed, program, &devices(list)).expect("sync");
        };
        sync("/bin/old", &[(ID, "Phone"), (OTHER, "phone")]);
        let phone = "Send to Phone (Weave)";
        let mine = "Send to Tablet (Weave)";
        let (first, second) = (
            format!("Send to Phone {ID} (Weave)"),
            format!("Send to phone {OTHER} (Weave)"),
        );
        assert_eq!(names(), [&first, mine, &second, "mine"]);

        sync("/bin/new", &[(ID, "Phone"), (OTHER, "Tablet")]);
        assert_eq!(names(), [phone, mine, "mine"]);
        let read = |name| fs::read_to_string(scripts.join(name)).expect("read");
        assert!(read(phone).contains("'/bin/new'"));
        assert_eq!(read(mine), "#!/bin/sh\n");

        sync("/bin/new", &[]);
        assert_eq!(names(), [mine, "mine"]);
    }

    #[test]
    fn entries_of_an_older_version_are_replaced() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let sync = |list: &[(&str, &str)]| {
            let (dir, list) = (tmp.path(), devices(list));
            super::sync(dir, dir, |_| true, "/bin/x", &list).expect("sync");
        };
        sync(&[(ID, "P")]);
        let new = all_files(tmp.path());
        assert_eq!(new.len(), 4);
        for path in &new {
            let text = fs::read_to_string(path).expect("read");
            assert!(
                text.contains("# Made by Deskweave\n"),
                "else an older version leaves it"
            );
            fs::remove_file(path).expect("remove");
            let old = path.to_string_lossy().replace("(Weave)", "(Deskweave)");
            fs::write(old, text.replace("(Weave)", "(Deskweave)")).expect("write");
        }
        assert_ne!(all_files(tmp.path()), new);
        sync(&[(ID, "P")]);
        assert_eq!(all_files(tmp.path()), new);
        for path in &new {
            let text = fs::read_to_string(path).expect("read");
            assert!(!text.contains("(Deskweave)"), "{text}");
        }
    }

    /// TwinDesk: linux/mesh/test/sendto-mesh.test.js, "unchanged, nothing is rewritten".
    #[test]
    fn entries_can_be_run_and_are_written_only_once() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let update = || {
            sync(
                tmp.path(),
                tmp.path(),
                |_| true,
                "/bin/x",
                &devices(&[(ID, "P")]),
            )
        };
        update().expect("sync");
        let old = std::time::SystemTime::UNIX_EPOCH;
        let files = all_files(tmp.path());
        for path in &files {
            let mode = fs::metadata(path).expect("metadata").permissions().mode();
            let is_nemo = path.ends_with(format!("nemo/actions/deskweave-send-{ID}.nemo_action"));
            assert_eq!(mode & 0o100 != 0, !is_nemo, "{path:?}");
            let file = fs::File::options().write(true).open(path).expect("open");
            file.set_modified(old).expect("set time");
        }
        // A link to one of our files is the user's own.
        let link = tmp.path().join("nautilus/scripts/Send to me");
        std::os::unix::fs::symlink(&files[0], &link).expect("link");
        update().expect("sync");
        for path in &files {
            let meta = fs::metadata(path).expect("metadata");
            assert_eq!(meta.modified().expect("time"), old, "{path:?}");
        }
        assert!(fs::symlink_metadata(&link).is_ok());
    }
}
