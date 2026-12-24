// SPDX-License-Identifier: GPL-3.0-only

use std::error::Error;
use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathError {
    NoRuntimeDir,
    NoHome,
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            #[cfg(windows)]
            _ => f.write_str("no folder for the data of programs: LOCALAPPDATA is not set"),
            #[cfg(not(windows))]
            PathError::NoRuntimeDir => f.write_str(
                "no runtime folder: set XDG_RUNTIME_DIR (Linux) or TMPDIR (macOS), or DESKWEAVE_RUNTIME_DIR",
            ),
            #[cfg(not(windows))]
            PathError::NoHome => f.write_str(
                "no home folder: set HOME, or DESKWEAVE_CONFIG_DIR and DESKWEAVE_DATA_DIR",
            ),
        }
    }
}

impl Error for PathError {}

fn non_empty_env(name: &str) -> Option<PathBuf> {
    let val = std::env::var_os(name)?;
    if val.is_empty() {
        return None;
    }
    Some(PathBuf::from(val))
}

/// The one folder on Windows, for keys and settings.
#[cfg(windows)]
fn local_folder() -> Option<PathBuf> {
    Some(non_empty_env("LOCALAPPDATA")?.join("deskweave"))
}

pub fn runtime_dir() -> Result<PathBuf, PathError> {
    if let Some(dir) = non_empty_env("DESKWEAVE_RUNTIME_DIR") {
        return Ok(dir);
    }

    #[cfg(target_os = "linux")]
    if let Some(xdg) = non_empty_env("XDG_RUNTIME_DIR") {
        return Ok(xdg.join("deskweave"));
    }

    #[cfg(target_os = "macos")]
    if let Some(tmp) = non_empty_env("TMPDIR") {
        return Ok(tmp.join("deskweave"));
    }

    #[cfg(windows)]
    if let Some(folder) = local_folder() {
        return Ok(folder);
    }

    Err(PathError::NoRuntimeDir)
}

pub fn config_dir() -> Result<PathBuf, PathError> {
    if let Some(dir) = non_empty_env("DESKWEAVE_CONFIG_DIR") {
        return Ok(dir);
    }

    #[cfg(target_os = "linux")]
    if let Some(xdg) = non_empty_env("XDG_CONFIG_HOME") {
        return Ok(xdg.join("deskweave"));
    }

    #[cfg(target_os = "linux")]
    if let Some(home) = non_empty_env("HOME") {
        return Ok(home.join(".config").join("deskweave"));
    }

    #[cfg(target_os = "macos")]
    if let Some(home) = non_empty_env("HOME") {
        return Ok(home
            .join("Library")
            .join("Application Support")
            .join("deskweave"));
    }

    #[cfg(windows)]
    if let Some(folder) = local_folder() {
        return Ok(folder);
    }

    Err(PathError::NoHome)
}

pub fn data_dir() -> Result<PathBuf, PathError> {
    if let Some(dir) = non_empty_env("DESKWEAVE_DATA_DIR") {
        return Ok(dir);
    }

    #[cfg(target_os = "linux")]
    if let Some(xdg) = non_empty_env("XDG_DATA_HOME") {
        return Ok(xdg.join("deskweave"));
    }

    #[cfg(target_os = "linux")]
    if let Some(home) = non_empty_env("HOME") {
        return Ok(home.join(".local").join("share").join("deskweave"));
    }

    #[cfg(target_os = "macos")]
    if let Some(home) = non_empty_env("HOME") {
        return Ok(home
            .join("Library")
            .join("Application Support")
            .join("deskweave"));
    }

    #[cfg(windows)]
    if let Some(folder) = local_folder() {
        return Ok(folder);
    }

    Err(PathError::NoHome)
}

pub fn socket_path() -> Result<PathBuf, PathError> {
    Ok(socket_in(&runtime_dir()?))
}

#[cfg(not(windows))]
pub fn socket_in(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("ctl.sock")
}

/// No file: the pipes have a place of their own.
#[cfg(windows)]
pub fn socket_in(runtime_dir: &Path) -> PathBuf {
    let usual = local_folder();
    // A program always may ask who runs it. Without an answer there is no pipe with this name.
    crate::pipe::path(runtime_dir, usual.as_deref()).unwrap_or_default()
}

/// On a Mac: a disk image or another disk, which may be missing at the next login, or the place where macOS
/// runs a program that was only downloaded.
pub fn mac_place_will_be_gone(program: &str) -> bool {
    program.starts_with("/Volumes/") || program.contains("/AppTranslocation/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn restore_env(name: &str, orig: Option<std::ffi::OsString>) {
        // SAFETY: Called only inside the single env-mutating test below.
        unsafe {
            match orig {
                Some(v) => std::env::set_var(name, v),
                None => std::env::remove_var(name),
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn one_folder_and_a_pipe_for_each_user() {
        let names = ["DESKWEAVE_RUNTIME_DIR", "LOCALAPPDATA"];
        let before = names.map(std::env::var_os);
        let pipe = format!(r"\\.\pipe\deskweave-{}", crate::pipe::user().expect("user"));
        // SAFETY: On Windows no other unit test in deskweave-core reads or changes these.
        unsafe {
            std::env::remove_var(names[0]);
            std::env::set_var(names[1], r"C:\Local");
            let folder = Ok(PathBuf::from(r"C:\Local\deskweave"));
            assert_eq!(runtime_dir(), folder);
            assert_eq!((config_dir(), data_dir()), (folder.clone(), folder));
            assert_eq!(socket_path(), Ok(PathBuf::from(&pipe)));

            std::env::set_var(names[0], r"C:\one test");
            let own = PathBuf::from(format!("{pipe}-C__one_test"));
            assert_eq!(socket_path(), Ok(own));

            std::env::remove_var(names[0]);
            std::env::set_var(names[1], "");
            let error = socket_path().expect_err("no folder").to_string();
            assert!(error.contains("LOCALAPPDATA"), "{error}");
        }
        for (name, value) in names.into_iter().zip(before) {
            restore_env(name, value);
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn runtime_dir_respects_env() {
        let orig_dw = std::env::var_os("DESKWEAVE_RUNTIME_DIR");
        let orig_xdg = std::env::var_os("XDG_RUNTIME_DIR");
        let orig_tmp = std::env::var_os("TMPDIR");
        let orig_cfg = std::env::var_os("DESKWEAVE_CONFIG_DIR");
        let orig_data = std::env::var_os("DESKWEAVE_DATA_DIR");
        let orig_xdg_cfg = std::env::var_os("XDG_CONFIG_HOME");
        let orig_xdg_data = std::env::var_os("XDG_DATA_HOME");
        let orig_home = std::env::var_os("HOME");

        // SAFETY: All environment-mutating assertions live in this single test
        // function, and no other unit test in deskweave-core reads these vars.
        unsafe {
            std::env::set_var("DESKWEAVE_RUNTIME_DIR", "/tmp/dw-test-override");
            assert_eq!(runtime_dir(), Ok(PathBuf::from("/tmp/dw-test-override")));
            assert_eq!(
                socket_path(),
                Ok(PathBuf::from("/tmp/dw-test-override/ctl.sock"))
            );

            // Empty override falls through to platform default.
            std::env::set_var("DESKWEAVE_RUNTIME_DIR", "");
            #[cfg(target_os = "linux")]
            {
                std::env::set_var("XDG_RUNTIME_DIR", "/tmp/dw-xdg");
                assert_eq!(runtime_dir(), Ok(PathBuf::from("/tmp/dw-xdg/deskweave")));
                std::env::remove_var("XDG_RUNTIME_DIR");
                assert_eq!(runtime_dir(), Err(PathError::NoRuntimeDir));
            }
            #[cfg(target_os = "macos")]
            {
                std::env::set_var("TMPDIR", "/tmp/dw-tmp");
                assert_eq!(runtime_dir(), Ok(PathBuf::from("/tmp/dw-tmp/deskweave")));
                std::env::remove_var("TMPDIR");
                assert_eq!(runtime_dir(), Err(PathError::NoRuntimeDir));
            }

            // config_dir and data_dir overrides and defaults.
            std::env::set_var("DESKWEAVE_CONFIG_DIR", "/tmp/dw-cfg-override");
            std::env::set_var("DESKWEAVE_DATA_DIR", "/tmp/dw-data-override");
            assert_eq!(config_dir(), Ok(PathBuf::from("/tmp/dw-cfg-override")));
            assert_eq!(data_dir(), Ok(PathBuf::from("/tmp/dw-data-override")));

            std::env::set_var("DESKWEAVE_CONFIG_DIR", "");
            std::env::set_var("DESKWEAVE_DATA_DIR", "");
            std::env::set_var("HOME", "/tmp/dw-home");
            #[cfg(target_os = "linux")]
            {
                std::env::set_var("XDG_CONFIG_HOME", "/tmp/dw-xdg-cfg");
                std::env::set_var("XDG_DATA_HOME", "/tmp/dw-xdg-data");
                assert_eq!(config_dir(), Ok(PathBuf::from("/tmp/dw-xdg-cfg/deskweave")));
                assert_eq!(data_dir(), Ok(PathBuf::from("/tmp/dw-xdg-data/deskweave")));

                std::env::remove_var("XDG_CONFIG_HOME");
                std::env::remove_var("XDG_DATA_HOME");
                assert_eq!(
                    config_dir(),
                    Ok(PathBuf::from("/tmp/dw-home/.config/deskweave"))
                );
                assert_eq!(
                    data_dir(),
                    Ok(PathBuf::from("/tmp/dw-home/.local/share/deskweave"))
                );
            }
            #[cfg(target_os = "macos")]
            {
                assert_eq!(
                    config_dir(),
                    Ok(PathBuf::from(
                        "/tmp/dw-home/Library/Application Support/deskweave"
                    ))
                );
                assert_eq!(
                    data_dir(),
                    Ok(PathBuf::from(
                        "/tmp/dw-home/Library/Application Support/deskweave"
                    ))
                );
            }

            std::env::remove_var("HOME");
            assert_eq!(config_dir(), Err(PathError::NoHome));
            assert_eq!(data_dir(), Err(PathError::NoHome));
            assert_eq!(
                PathError::NoHome.to_string(),
                "no home folder: set HOME, or DESKWEAVE_CONFIG_DIR and DESKWEAVE_DATA_DIR"
            );
        }

        restore_env("DESKWEAVE_RUNTIME_DIR", orig_dw);
        restore_env("XDG_RUNTIME_DIR", orig_xdg);
        restore_env("TMPDIR", orig_tmp);
        restore_env("DESKWEAVE_CONFIG_DIR", orig_cfg);
        restore_env("DESKWEAVE_DATA_DIR", orig_data);
        restore_env("XDG_CONFIG_HOME", orig_xdg_cfg);
        restore_env("XDG_DATA_HOME", orig_xdg_data);
        restore_env("HOME", orig_home);
    }
}
