// SPDX-License-Identifier: GPL-3.0-only

//! Starts `deskweave-media`, the program that takes or shows the picture. It does not exist yet, so nothing starts.

use std::net::UdpSocket;
use std::process::Child;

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

/// It runs, and waits for the first line.
pub struct Started {
    pub line: Box<dyn Line>,
    /// What the first line says for the socket. It goes there as it is.
    pub socket: Value,
    pub process: Child,
}

/// This Weave has no such program, or it does not start. The log says why.
#[derive(Debug)]
pub struct NotThere;

pub fn start(_role: Role, _socket: UdpSocket) -> Result<Started, NotThere> {
    Err(NotThere)
}
