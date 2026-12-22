// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: shared/atomicfile.js

use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Creates `dir` (and parents) with mode `0700`.
pub fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    fs::set_permissions(dir, Permissions::from_mode(0o700))?;
    Ok(())
}

/// [`replace`] in a folder that is only ours, and private too.
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        ensure_private_dir(parent)?;
    }
    replace(path, bytes)
}

/// Atomically writes `bytes` to `path` with mode `0600`.
/// Writes `<path>.tmp`, calls `sync_all`, renames over `path`, then `sync_all`s the parent folder.
pub fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "path has no parent directory")
    })?;
    let tmp_path = temp_path(path);
    let write_res = (|| -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp_path)?;
        file.set_permissions(Permissions::from_mode(0o600))?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }

    if let Err(e) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }

    let dir_path = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let dir = File::open(dir_path)?;
    dir.sync_all()?;
    Ok(())
}

fn temp_path(path: &Path) -> PathBuf {
    let mut name = OsString::from(path.as_os_str());
    name.push(".tmp");
    PathBuf::from(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("dw-fsutil-{label}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn write_private_replaces_whole_and_sets_mode_0600() {
        let dir = make_temp_dir("atomic");
        let file = dir.join("state.json");

        write_private(&file, br#"{"a":1}"#).expect("first write");
        assert_eq!(fs::read_to_string(&file).expect("read"), r#"{"a":1}"#);

        write_private(&file, br#"{"a":2}"#).expect("second write");
        assert_eq!(fs::read_to_string(&file).expect("read"), r#"{"a":2}"#);
        let mode = fs::metadata(&file).expect("stat").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        let dir_mode = fs::metadata(&dir).expect("stat dir").permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);

        let entries: Vec<_> = fs::read_dir(&dir)
            .expect("read_dir")
            .map(|e| e.expect("entry").file_name())
            .collect();
        assert_eq!(entries, vec!["state.json"]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_rename_keeps_old_file_and_cleans_tmp() {
        let dir = make_temp_dir("fail");
        // Put a directory at the target path so rename(file, dir) fails.
        let target = dir.join("target.json");
        fs::create_dir(&target).expect("create target dir");

        let err = write_private(&target, b"new data").expect_err("rename over dir should fail");
        assert!(target.is_dir(), "original path should remain intact: {err}");

        let entries: Vec<_> = fs::read_dir(&dir)
            .expect("read_dir")
            .map(|e| e.expect("entry").file_name())
            .collect();
        assert_eq!(entries, vec!["target.json"], "no .tmp file left behind");

        let _ = fs::remove_dir_all(&dir);
    }
}
