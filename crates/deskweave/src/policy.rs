// SPDX-License-Identifier: GPL-3.0-only

//! The administrator's policy file, which locks features off. It fails closed: a policy that is
//! there but cannot be trusted or read locks every feature.

use std::fs::{self, Metadata, OpenOptions};
use std::io::{ErrorKind, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use log::error;
use serde::Deserialize;

use crate::features::Policy;

const MAX_LEN: u64 = 64 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicyFile {
    off: Vec<String>,
}

pub fn load() -> Policy {
    let (path, owner) = location();
    read(&path, owner).unwrap_or_else(|reason| {
        error!(
            "every feature is off: the policy {} {reason}",
            path.display()
        );
        Policy::AllOff
    })
}

/// The policy file, and the user who must own it.
fn location() -> (PathBuf, u32) {
    // Any user can set a variable, so this is not in the released program.
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("DESKWEAVE_POLICY_FILE") {
        // SAFETY: `geteuid` has no arguments and cannot fail.
        return (PathBuf::from(path), unsafe { libc::geteuid() });
    }
    let path = if cfg!(target_os = "macos") {
        "/Library/Application Support/Deskweave/policy.json"
    } else {
        "/etc/deskweave/policy.json"
    };
    (PathBuf::from(path), 0)
}

fn read(path: &Path, owner: u32) -> Result<Policy, String> {
    let folder = path.parent().ok_or("has no folder")?;
    if is_absent(folder)? {
        return Ok(Policy::None);
    }
    // Who can write to the folder can replace the file.
    let meta = fs::metadata(folder).map_err(|e| format!("has an unreadable folder: {e}"))?;
    if !meta.is_dir() || !is_trusted(&meta, owner) {
        return Err("is in a folder that others can change".to_owned());
    }
    if is_absent(path)? {
        return Ok(Policy::None);
    }

    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK) // a named pipe must not wait for a writer
        .open(path)
        .map_err(|e| format!("cannot be opened: {e}"))?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || !is_trusted(&meta, owner) {
        return Err("is not a file that only the administrator can change".to_owned());
    }
    let mut content = String::new();
    file.take(MAX_LEN + 1)
        .read_to_string(&mut content)
        .map_err(|e| format!("cannot be read: {e}"))?;
    if content.len() as u64 > MAX_LEN {
        return Err("is too large".to_owned());
    }
    // serde also takes a list for a struct.
    if !content.trim_start().starts_with('{') {
        return Err("is not a JSON object".to_owned());
    }
    // `{e:?}`: the message repeats parts of the file.
    let parsed: PolicyFile =
        serde_json::from_slice(content.as_bytes()).map_err(|e| format!("is not valid: {e:?}"))?;
    Ok(Policy::Off(parsed.off))
}

/// Whether there is no entry at all. A dangling link is an entry.
fn is_absent(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(true),
        Err(e) => Err(format!("cannot be checked: {e}")),
    }
}

/// Owned by `owner`, and not writable by group or others. macOS ACLs are not checked.
fn is_trusted(meta: &Metadata, owner: u32) -> bool {
    meta.uid() == owner && meta.mode() & 0o022 == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn chmod(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod");
    }

    /// A trusted folder in a temporary one, the policy path in it, and this user.
    fn setup() -> (tempfile::TempDir, PathBuf, u32) {
        let tmp = tempfile::tempdir().expect("temp dir");
        let folder = tmp.path().join("deskweave");
        fs::create_dir(&folder).expect("mkdir");
        chmod(&folder, 0o755);
        let me = fs::metadata(&folder).expect("stat").uid();
        let path = folder.join("policy.json");
        (tmp, path, me)
    }

    fn write(path: &Path, content: impl AsRef<[u8]>) {
        fs::write(path, content).expect("write");
        chmod(path, 0o644);
    }

    #[test]
    fn the_real_policy_belongs_to_root() {
        let (path, owner) = location();
        assert!(path.is_absolute() && path.ends_with("policy.json"));
        assert_eq!(owner, 0);
    }

    #[test]
    fn nothing_there_allows_everything() {
        let (tmp, path, me) = setup();
        assert_eq!(read(&path, me), Ok(Policy::None));
        let missing = tmp.path().join("missing/policy.json");
        assert_eq!(read(&missing, me), Ok(Policy::None));
    }

    #[test]
    fn a_trusted_file_counts_as_written() {
        let (tmp, path, me) = setup();
        write(&path, r#"{"off": ["clipboard", "from-the-future"]}"#);
        let off = Policy::Off(vec!["clipboard".to_owned(), "from-the-future".to_owned()]);
        assert_eq!(read(&path, me), Ok(off));
        write(&path, r#"{"off": []}"#);
        assert_eq!(read(&path, me), Ok(Policy::Off(vec![])));

        // Links are fine if what they lead to is trusted.
        let target = tmp.path().join("target.json");
        write(&target, r#"{"off": ["mdns"]}"#);
        fs::remove_file(&path).expect("remove");
        symlink(&target, &path).expect("link");
        assert_eq!(read(&path, me), Ok(Policy::Off(vec!["mdns".to_owned()])));
        chmod(&target, 0o666);
        assert!(read(&path, me).is_err(), "a link to an untrusted file");
    }

    #[test]
    fn an_untrusted_file_or_folder_fails_closed() {
        let (_tmp, path, me) = setup();
        let folder = path.parent().expect("folder");
        write(&path, r#"{"off": []}"#);
        assert!(read(&path, me).is_ok());
        assert!(read(&path, me + 1).is_err(), "another owner");
        for mode in [0o664, 0o646] {
            chmod(&path, mode);
            assert!(read(&path, me).is_err(), "file mode {mode:o}");
        }
        chmod(&path, 0o644);
        for mode in [0o775, 0o757] {
            chmod(folder, mode);
            assert!(read(&path, me).is_err(), "folder mode {mode:o}");
        }
        // Also when the file is gone: somebody may have moved it away.
        fs::remove_file(&path).expect("remove");
        assert!(
            read(&path, me).is_err(),
            "an untrusted folder without a file"
        );
    }

    #[test]
    fn anything_else_fails_closed() {
        let (_tmp, path, me) = setup();
        let long = format!(r#"{{"off": ["{}"]}}"#, "x".repeat(MAX_LEN as usize));
        for content in [
            "",
            "{",
            "[]",
            "[[]]",
            r#"[["clipboard"]]"#,
            "{}",
            r#"{"off": "clipboard"}"#,
            r#"{"off": [1]}"#,
            r#"{"off": [], "on": []}"#,
            &long,
        ] {
            write(&path, content);
            let shown: String = content.chars().take(40).collect();
            assert!(read(&path, me).is_err(), "content {shown}");
        }
        write(&path, b"{\"off\": [\"\xff\"]}");
        let error = read(&path, me).expect_err("no text");
        assert_eq!(error, "cannot be read: stream did not contain valid UTF-8");
        fs::remove_file(&path).expect("remove");
        symlink("nowhere", &path).expect("link");
        assert!(read(&path, me).is_err(), "a dangling link");
        fs::remove_file(&path).expect("remove");
        fs::create_dir(&path).expect("mkdir");
        assert!(read(&path, me).is_err(), "a folder");
        fs::remove_dir(&path).expect("rmdir");
        let fifo = std::ffi::CString::new(path.to_str().expect("utf-8")).expect("path");
        // SAFETY: `fifo` is a valid C string that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o644) }, 0);
        assert!(read(&path, me).is_err(), "a named pipe");
    }
}
