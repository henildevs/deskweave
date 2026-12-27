// SPDX-License-Identifier: GPL-3.0-only

//! Starts `deskweave-media`, the program that takes or shows the picture. It does not exist yet, so nothing starts.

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
    Err(NotThere)
}
