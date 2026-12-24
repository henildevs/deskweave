// SPDX-License-Identifier: GPL-3.0-only

//! Where the daemon writes when nobody listens. The window starts it without a console, and nothing on
//! Windows collects what it says then.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::time::Duration;

use deskweave_core::{paths, pipe};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_SHARE_READ, FILE_TYPE_DISK, FILE_TYPE_PIPE, GetFileType,
};

/// Then it begins again at the top: other devices cause some of the lines, and must not fill the disk.
const MAX: usize = 4 << 20;
const TRIES: usize = 25;
const PAUSE: Duration = Duration::from_millis(50);

pub struct Log {
    file: File,
    left: usize,
}

/// New at each start; the one before is kept. `None`: somebody listens, or it cannot be written. That is no reason to stop.
pub fn open() -> Option<Log> {
    // SAFETY: It only asks what kind of thing this is, also if there is none.
    let kind = unsafe { GetFileType(io::stderr().as_raw_handle()) };
    // Raised rights would make a folder that an ordinary daemon does not trust.
    if [FILE_TYPE_DISK, FILE_TYPE_PIPE].contains(&kind) || pipe::is_raised().ok()? {
        return None;
    }
    let folder = paths::data_dir().ok()?;
    crate::fsutil::ensure_private_dir(&folder).ok()?;
    let file = new_file(&folder)?;
    Some(Log { file, left: MAX })
}

fn new_file(folder: &Path) -> Option<File> {
    let mut options = OpenOptions::new();
    // A second daemon, which ends at once, cannot open it and leaves it as it is.
    options.write(true).create(true).truncate(true);
    options.share_mode(FILE_SHARE_READ);
    let log = folder.join("deskweaved.log");
    // A virus scanner looks at it, or the last daemon is about to end: both take a moment.
    for _ in 0..TRIES {
        // Why the last one crashed stands there. While that one still runs, this fails.
        let _ = fs::rename(&log, folder.join("deskweaved.old.log"));
        if let Ok(file) = options.open(&log) {
            return Some(file);
        }
        std::thread::sleep(PAUSE);
    }
    None
}

impl Write for Log {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        if line.len() > self.left {
            self.file.set_len(0)?;
            self.file.rewind()?;
            self.left = MAX;
        }
        let length = self.file.write(line)?;
        self.left = self.left.saturating_sub(length);
        Ok(length)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_looks_at_the_log_for_a_moment_does_no_harm() {
        let folder = std::env::temp_dir().join(format!("dw-logs-{}", std::process::id()));
        fs::create_dir_all(&folder).expect("a folder");
        let log = folder.join("deskweaved.log");
        fs::write(&log, "why it crashed").expect("written");
        let mut alone = OpenOptions::new();
        let held = alone.read(true).share_mode(0).open(&log).expect("held");
        let lets_go = std::thread::spawn(move || {
            std::thread::sleep(6 * PAUSE);
            drop(held);
        });
        let file = new_file(&folder);
        lets_go.join().expect("let go");
        let kept = fs::read_to_string(folder.join("deskweaved.old.log"));
        assert!(file.is_some());
        assert_eq!(kept.expect("kept"), "why it crashed");
        drop(file);
        fs::remove_dir_all(&folder).expect("removed");
    }

    #[test]
    fn a_full_log_begins_again() {
        let path = std::env::temp_dir().join(format!("dw-log-{}", std::process::id()));
        let file = File::create(&path).expect("a file");
        let mut log = Log { file, left: 8 };
        for line in ["first\n", "second\n", "third\n"] {
            log.write_all(line.as_bytes()).expect("written");
        }
        let said = fs::read_to_string(&path).expect("read");
        fs::remove_file(&path).expect("removed");
        assert_eq!(said, "second\nthird\n");
    }
}
