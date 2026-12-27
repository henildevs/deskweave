// SPDX-License-Identifier: GPL-3.0-only

//! Starts `deskweave-media`, the program that takes or shows the picture. It does not exist yet, so only a test
//! has one.

use std::net::UdpSocket;

use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Takes the picture of this screen.
    Show,
    /// Shows that of the other one.
    View,
}

pub trait Line: AsyncRead + AsyncWrite + Unpin {}

impl<T: AsyncRead + AsyncWrite + Unpin> Line for T {}

/// It can be killed, and `try_wait` tells whether it is gone.
pub type Process = std::process::Child;

/// It runs, and waits for the first line.
pub struct Started {
    /// Stays until the program is gone: on Windows the end of the program can hang on it.
    pub line: Box<dyn Line>,
    /// What the first line says for the socket. It goes there as it is.
    pub socket: Value,
    pub process: Process,
}

/// This Weave has no such program, or it does not start. The log says why.
#[derive(Debug)]
pub struct NotThere;

pub fn start(_role: Role, _socket: UdpSocket) -> Result<Started, NotThere> {
    #[cfg(all(unix, debug_assertions))]
    if std::env::var_os("DESKWEAVE_TEST_MODE").is_some_and(|on| on == "1")
        && let Some(program) = std::env::var_os("DESKWEAVE_MEDIA_PROGRAM")
    {
        return made_up(&program).map_err(|_| NotThere);
    }
    Err(NotThere)
}

/// The line is its standard input, in both directions.
#[cfg(all(unix, debug_assertions))]
fn made_up(program: &std::ffi::OsStr) -> std::io::Result<Started> {
    let (ours, theirs) = std::os::unix::net::UnixStream::pair()?;
    ours.set_nonblocking(true)?;
    let mut command = std::process::Command::new(program);
    command.stdin(std::os::fd::OwnedFd::from(theirs));
    Ok(Started {
        line: Box::new(tokio::net::UnixStream::from_std(ours)?),
        socket: Value::Null,
        process: command.spawn()?,
    })
}
