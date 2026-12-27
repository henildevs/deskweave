// SPDX-License-Identifier: GPL-3.0-only

//! What each connection to the session bus needs.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::Duration;

use tokio::net::UnixStream;
use zbus::address::transport::{Transport, UnixSocket};
use zbus::connection::Builder;
use zbus::export::futures_core::Stream;
use zbus::export::serde::Serialize;
use zbus::zvariant::DynamicType;
use zbus::{Address, Message, MessageStream};

/// What our packages call the icon and the entry of the app. A desktop finds both by it.
pub const ENTRY: &str = env!("CARGO_PKG_NAME");
pub const BUS_NAME: &str = "org.freedesktop.DBus";
pub const TIMEOUT: Duration = Duration::from_secs(3);

/// A text for the user. It never holds a text of D-Bus, which can quote what we sent.
pub type Problem = &'static str;
pub const NO_BUS: Problem = "there is no session bus";
pub const LOST: Problem = "the connection to the session bus was lost";

/// Where the session bus is, if it is a Unix socket. The way of `zbus` to find out and to connect
/// needs a second thread.
pub fn bus_path() -> Result<PathBuf, Problem> {
    let address = Address::session().map_err(|_| NO_BUS)?;
    match address.transport() {
        Transport::Unix(unix) => match unix.path() {
            UnixSocket::File(path) => Ok(path.clone()),
            UnixSocket::Abstract(name) => {
                let mut path = OsString::from("\0");
                path.push(name);
                Ok(path.into())
            }
            _ => Err(NO_BUS),
        },
        _ => Err(NO_BUS),
    }
}

pub async fn connect(path: &Path) -> Result<MessageStream, Problem> {
    let socket = UnixStream::connect(path).await.map_err(|_| NO_BUS)?;
    let connection = Builder::unix_stream(socket).max_queued(8).build();
    Ok(connection.await.map_err(|_| NO_BUS)?.into())
}

pub async fn next(stream: &mut MessageStream) -> Result<Message, Problem> {
    let next = std::future::poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx)).await;
    next.and_then(Result::ok).ok_or(LOST)
}

pub async fn send(stream: &MessageStream, message: &Message) -> Result<(), Problem> {
    let connection = zbus::Connection::from(stream);
    let send = tokio::time::timeout(TIMEOUT, connection.send(message)).await;
    // Half a message may be out.
    send.ok().and_then(Result::ok).ok_or(LOST)
}

pub fn to_bus(method: &str, body: &(impl Serialize + DynamicType)) -> zbus::Result<Message> {
    let message = Message::method_call("/org/freedesktop/DBus", method)?;
    message.destination(BUS_NAME)?.build(body)
}
