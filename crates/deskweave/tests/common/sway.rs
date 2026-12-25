// SPDX-License-Identifier: GPL-3.0-only

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// A sway without a screen, for one test. It ends when this is dropped.
pub struct Sway {
    child: Child,
    dir: PathBuf,
    pub socket: String,
}

impl Sway {
    pub fn start(dir: &Path, config: &str) -> Self {
        let file = dir.join("sway.conf");
        fs::write(&file, format!("xwayland disable\n{config}")).expect("write");
        let child = super::spawn(
            Command::new("sway")
                .args(["--unsupported-gpu", "-c"])
                .arg(&file)
                .env("XDG_RUNTIME_DIR", dir)
                .env("HOME", dir)
                .env("WLR_BACKENDS", "headless")
                .env("WLR_RENDERER", "pixman")
                .env("WLR_LIBINPUT_NO_DEVICES", "1")
                .env_remove("WAYLAND_DISPLAY")
                .env_remove("DISPLAY")
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        );
        let mut new = Self {
            child,
            dir: dir.to_owned(),
            socket: String::new(),
        };
        new.socket = new.file("wayland-");
        new
    }

    fn file(&self, start: &str) -> String {
        let path = super::until_some(start, || {
            let files = fs::read_dir(&self.dir).expect("read").flatten();
            files.map(|e| e.path()).find(|path| {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                name.starts_with(start) && !name.ends_with(".lock")
            })
        });
        path.to_string_lossy().into_owned()
    }

    /// What `swaymsg` can say.
    pub fn msg(&self, text: &str) {
        let mut msg = Command::new("swaymsg");
        let out = super::output(msg.env("SWAYSOCK", self.file("sway-ipc.")).arg(text));
        assert!(out.status.success(), "{text}: {out:?}");
    }

    /// `STOP` or `CONT`.
    pub fn signal(&self, name: &str) {
        let mut kill = Command::new("kill");
        let out = super::output(kill.args(["-s", name, &self.child.id().to_string()]));
        assert!(out.status.success(), "{out:?}");
    }
}

impl Drop for Sway {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
