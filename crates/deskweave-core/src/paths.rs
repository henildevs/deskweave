// SPDX-License-Identifier: GPL-3.0-only

use std::error::Error;
use std::fmt;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathError {
    NoRuntimeDir,
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PathError::NoRuntimeDir => f.write_str(
                "no runtime folder: set XDG_RUNTIME_DIR (Linux) or TMPDIR (macOS), or DESKWEAVE_RUNTIME_DIR",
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

    Err(PathError::NoRuntimeDir)
}

pub fn socket_path() -> Result<PathBuf, PathError> {
    Ok(runtime_dir()?.join("ctl.sock"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_dir_respects_env() {
        let orig_dw = std::env::var_os("DESKWEAVE_RUNTIME_DIR");
        let orig_xdg = std::env::var_os("XDG_RUNTIME_DIR");
        let orig_tmp = std::env::var_os("TMPDIR");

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

            // Restore original environment.
            match orig_dw {
                Some(v) => std::env::set_var("DESKWEAVE_RUNTIME_DIR", v),
                None => std::env::remove_var("DESKWEAVE_RUNTIME_DIR"),
            }
            match orig_xdg {
                Some(v) => std::env::set_var("XDG_RUNTIME_DIR", v),
                None => std::env::remove_var("XDG_RUNTIME_DIR"),
            }
            match orig_tmp {
                Some(v) => std::env::set_var("TMPDIR", v),
                None => std::env::remove_var("TMPDIR"),
            }
        }
    }
}
