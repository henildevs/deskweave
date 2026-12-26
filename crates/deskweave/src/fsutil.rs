// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: shared/atomicfile.js

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
#[cfg(unix)]
use std::fs::{DirBuilder, File, Permissions};
use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Creates `dir` (and parents). Only the user, the system and administrators can open it and what is
/// made in it: the last two could take what they want anyway. Programs with "low integrity", such as a
/// part of a browser that reads foreign pages, cannot, though they belong to the user.
#[cfg(windows)]
pub fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    use deskweave_core::pipe::{Rights, check, owner, user, wide};
    use std::ptr::null_mut;
    use windows_sys::Win32::Security::Authorization::{SE_FILE_OBJECT, SetNamedSecurityInfoW};
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, GetSecurityDescriptorSacl,
        LABEL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
    };
    const SYSTEM: &str = "S-1-5-18";
    const ADMINISTRATORS: &str = "S-1-5-32-544";
    fs::create_dir_all(dir)?;
    let user = user()?;
    if ![&user, SYSTEM, ADMINISTRATORS].contains(&owner(dir)?.as_str()) {
        // Who owns it can change its rights again at any time.
        let why = format!("{} belongs to somebody else", dir.display());
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, why));
    }
    let rights = Rights::new(&format!(
        "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{user})S:(ML;OICI;NWNR;;;ME)"
    ))?;
    let (mut there, mut default) = (0, 0);
    let (mut list, mut label) = (null_mut(), null_mut());
    // SAFETY: `list` and `label` point into `rights`, which lives until the end.
    unsafe {
        let from = rights.as_ptr();
        check(GetSecurityDescriptorDacl(
            from,
            &raw mut there,
            &raw mut list,
            &raw mut default,
        ))?;
        check(GetSecurityDescriptorSacl(
            from,
            &raw mut there,
            &raw mut label,
            &raw mut default,
        ))?;
    }
    if list.is_null() || label.is_null() {
        return Err(io::Error::other("no rights")); // an empty `list` would mean "everybody"
    }
    // First the list: it gives us the right to set the label.
    let all = DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
    for (what, list, label) in [
        (all, list, null_mut()),
        (LABEL_SECURITY_INFORMATION, null_mut(), label),
    ] {
        let (name, none) = (wide(dir), null_mut());
        // SAFETY: As above; the name ends with a zero. What inherits from the folder gets the same.
        let code = unsafe {
            SetNamedSecurityInfoW(name.as_ptr(), SE_FILE_OBJECT, what, none, none, list, label)
        };
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code as i32));
        }
    }
    Ok(())
}

/// Creates `dir` (and parents) with mode `0700`.
#[cfg(unix)]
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
    // Before it serves anybody it may.
    debug_assert!(
        std::thread::current().name() != Some("main")
            || tokio::runtime::Handle::try_current().is_err(),
        "a file is written on the thread that moves the pointer"
    );
    let tmp_path = temp_path(path);
    let write_res = (|| -> io::Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options.open(&tmp_path)?;
        #[cfg(unix)]
        file.set_permissions(Permissions::from_mode(0o600))?;
        file.write_all(bytes)?;
        #[cfg(debug_assertions)]
        slow_disk();
        file.sync_all()?;
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }

    if let Err(e) = rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }

    // Windows cannot write a folder out.
    #[cfg(windows)]
    let _ = parent;
    #[cfg(unix)]
    let dir_path = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    #[cfg(unix)]
    {
        #[cfg(debug_assertions)]
        slow_disk();
        File::open(dir_path)?.sync_all()?;
    }
    Ok(())
}

/// For tests: while this folder is there, the disk waits, and puts the file `waits` into it.
pub fn wait_at(gate: &Path) {
    while gate.exists() {
        // Each time: it may have closed, or opened and closed again, only now.
        let _ = fs::write(gate.join("waits"), "");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// For tests: a disk that needs so long for each sync, or waits at a gate. Never in the released program.
#[cfg(debug_assertions)]
fn slow_disk() {
    if let Some(gate) = std::env::var_os("DESKWEAVE_TEST_SYNC_GATE") {
        wait_at(Path::new(&gate));
    }
    let ms = std::env::var("DESKWEAVE_TEST_SYNC_MS");
    if let Some(ms) = ms.ok().and_then(|ms| ms.parse().ok()) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}

#[cfg(not(windows))]
use std::fs::rename;

#[cfg(windows)]
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    const WAIT: std::time::Duration = std::time::Duration::from_millis(200);
    when_free(WAIT, || fs::rename(from, to))
}

/// Tries again for so long while somebody else holds the file. A virus scanner may just look at it: it is
/// done in a moment. A folder is "not empty" as long as somebody holds a file that was deleted from it.
#[cfg(windows)]
pub fn when_free(
    wait: std::time::Duration,
    mut act: impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    const PAUSE: std::time::Duration = std::time::Duration::from_millis(20);
    let start = std::time::Instant::now();
    loop {
        match act() {
            Err(e) if is_in_use(&e) && start.elapsed() < wait => std::thread::sleep(PAUSE),
            done => return done,
        }
    }
}

#[cfg(windows)]
fn is_in_use(error: &io::Error) -> bool {
    use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_DIR_NOT_EMPTY, ERROR_SHARING_VIOLATION,
    };
    let code = error.raw_os_error().map(|code| code as u32);
    matches!(
        code,
        Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION | ERROR_DIR_NOT_EMPTY)
    )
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
        #[cfg(unix)]
        let mode = fs::metadata(&file).expect("stat").permissions().mode() & 0o777;
        #[cfg(unix)]
        assert_eq!(mode, 0o600);

        #[cfg(unix)]
        let dir_mode = fs::metadata(&dir).expect("stat dir").permissions().mode() & 0o777;
        #[cfg(unix)]
        assert_eq!(dir_mode, 0o700);

        let entries: Vec<_> = fs::read_dir(&dir)
            .expect("read_dir")
            .map(|e| e.expect("entry").file_name())
            .collect();
        assert_eq!(entries, vec!["state.json"]);

        let _ = fs::remove_dir_all(&dir);
    }

    /// As a virus scanner does.
    #[cfg(windows)]
    #[test]
    fn a_file_that_somebody_holds_for_a_moment_is_replaced() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = make_temp_dir("held");
        let file = dir.join("state.json");
        write_private(&file, b"old").expect("first write");
        let mut alone = OpenOptions::new();
        let held = alone.read(true).share_mode(0).open(&file).expect("open");
        assert!(is_in_use(
            &fs::rename(&file, dir.join("x")).expect_err("held")
        ));
        let holder = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(30));
            drop(held);
        });
        write_private(&file, b"new").expect("second write");
        holder.join().expect("holder");
        assert_eq!(fs::read(&file).expect("read"), b"new");
        let _ = fs::remove_dir_all(&dir);
    }

    /// Only an administrator can give a folder away, so only CI does: `DESKWEAVE_TEST_ADMIN=1`.
    #[cfg(windows)]
    #[test]
    fn a_folder_of_somebody_else_is_refused() {
        if std::env::var_os("DESKWEAVE_TEST_ADMIN").is_none() {
            eprintln!("no administrator, nothing tested");
            return;
        }
        let dir = make_temp_dir("foreign");
        ensure_private_dir(&dir).expect("ours");
        let mut icacls = std::process::Command::new("icacls");
        let guests = icacls.arg(&dir).args(["/setowner", "*S-1-5-32-546"]);
        assert!(guests.output().expect("icacls").status.success());
        let refused = ensure_private_dir(&dir).expect_err("refused");
        let _ = fs::remove_dir_all(&dir);
        assert!(refused.to_string().contains("somebody else"), "{refused}");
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
