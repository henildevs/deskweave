// SPDX-License-Identifier: GPL-3.0-only

//! Where the daemon writes when nobody listens. The window starts it without a console, and nothing on
//! Windows collects what it says then.

use std::fs::{File, OpenOptions};
use std::io::{self, Seek, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;

use deskweave_core::{paths, pipe};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_SHARE_READ, FILE_TYPE_DISK, FILE_TYPE_PIPE, GetFileType,
};

/// Then it begins again at the top: other devices cause some of the lines, and must not fill the disk.
const MAX: usize = 4 << 20;

pub struct Log {
    file: File,
    left: usize,
}

/// New at each start. `None`: somebody listens, or it cannot be written. That is no reason to stop.
pub fn open() -> Option<Log> {
    // SAFETY: It only asks what kind of thing this is, also if there is none.
    let kind = unsafe { GetFileType(io::stderr().as_raw_handle()) };
    // Raised rights would make a folder that an ordinary daemon does not trust.
    if [FILE_TYPE_DISK, FILE_TYPE_PIPE].contains(&kind) || pipe::is_raised().ok()? {
        return None;
    }
    let folder = paths::data_dir().ok()?;
    crate::fsutil::ensure_private_dir(&folder).ok()?;
    let mut options = OpenOptions::new();
    // A second daemon, which ends at once, cannot open it and leaves it as it is.
    options.write(true).create(true).truncate(true);
    options.share_mode(FILE_SHARE_READ);
    let file = options.open(folder.join("deskweaved.log")).ok()?;
    Some(Log { file, left: MAX })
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
    fn a_full_log_begins_again() {
        let path = std::env::temp_dir().join(format!("dw-log-{}", std::process::id()));
        let file = File::create(&path).expect("a file");
        let mut log = Log { file, left: 8 };
        for line in ["first\n", "second\n", "third\n"] {
            log.write_all(line.as_bytes()).expect("written");
        }
        let said = std::fs::read_to_string(&path).expect("read");
        std::fs::remove_file(&path).expect("removed");
        assert_eq!(said, "second\nthird\n");
    }
}
