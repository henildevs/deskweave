// SPDX-License-Identifier: GPL-3.0-only

//! The connection to an X11 display. When the display stands still, nobody waits for it longer than [`LONGEST`].

use std::fmt::Display as Text;
use std::io::{self, ErrorKind, IoSlice};
use std::os::fd::{AsFd, AsRawFd, RawFd};
use std::os::unix::net::UnixStream as StdStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpStream, UnixStream};
use x11rb::protocol::xproto::Setup;
use x11rb::reexports::x11rb_protocol::connect::Connect;
use x11rb::reexports::x11rb_protocol::parse_display::{ConnectAddress, parse_display};
use x11rb::reexports::x11rb_protocol::xauth::{Family, get_auth};
use x11rb::rust_connection::{DefaultStream, PollMode, RustConnection, Stream};
use x11rb::utils::RawFdContainer;

/// The whole service stands still so long. A busy display takes a moment, too, so it is not shorter.
pub const LONGEST: Duration = Duration::from_secs(5);

pub type Display = RustConnection<Impatient>;

/// The socket of a display. `x11rb` waits in [`Stream::poll`] and nowhere else.
#[derive(Debug)]
pub struct Impatient {
    socket: DefaultStream,
    gave_up: Arc<AtomicBool>,
}

impl Impatient {
    pub fn new(socket: DefaultStream) -> Self {
        let gave_up = Arc::default();
        Self { socket, gave_up }
    }

    /// Ends the connection. Half a request may be written, so nothing can follow it. Whoever waits for the socket hears
    /// of the end, too.
    pub fn give_up(&self) {
        self.gave_up.store(true, Relaxed);
        // SAFETY: it only takes the number of a socket that is ours.
        unsafe { libc::shutdown(self.as_raw_fd(), libc::SHUT_RDWR) };
    }

    /// The display stood still for too long, and this connection has ended.
    pub fn gave_up(&self) -> bool {
        self.gave_up.load(Relaxed)
    }
}

impl AsRawFd for Impatient {
    fn as_raw_fd(&self) -> RawFd {
        self.socket.as_raw_fd()
    }
}

impl Stream for Impatient {
    fn poll(&self, mode: PollMode) -> io::Result<()> {
        let mut events = 0;
        if mode.readable() {
            events |= libc::POLLIN;
        }
        if mode.writable() {
            events |= libc::POLLOUT;
        }
        let mut socket = libc::pollfd {
            fd: self.as_raw_fd(),
            events,
            revents: 0,
        };
        let until = Instant::now() + LONGEST;
        loop {
            let left = until.saturating_duration_since(Instant::now()).as_millis();
            // SAFETY: it is one entry, and it lives until the call is over.
            match unsafe { libc::poll(&raw mut socket, 1, left as libc::c_int) } {
                0 => break,
                1.. => return Ok(()),
                _ => {
                    let e = io::Error::last_os_error();
                    if e.kind() != ErrorKind::Interrupted {
                        return Err(e);
                    }
                }
            }
        }
        self.give_up();
        Err(io::Error::new(
            ErrorKind::TimedOut,
            "the display stands still",
        ))
    }

    fn read(&self, buf: &mut [u8], fds: &mut Vec<RawFdContainer>) -> io::Result<usize> {
        self.socket.read(buf, fds)
    }

    fn write(&self, buf: &[u8], fds: &mut Vec<RawFdContainer>) -> io::Result<usize> {
        self.socket.write(buf, fds)
    }

    fn write_vectored(
        &self,
        bufs: &[IoSlice<'_>],
        fds: &mut Vec<RawFdContainer>,
    ) -> io::Result<usize> {
        self.socket.write_vectored(bufs, fds)
    }
}

fn text(e: impl Text) -> String {
    e.to_string()
}

/// Connects to the display of `$DISPLAY`, and gives the number of its screen, too. One that stands still is waited for
/// until it goes on, but nothing blocks.
async fn connect() -> Result<(Display, usize), String> {
    let display = parse_display(None).map_err(text)?;
    let number = display.display;
    let mut why = "no address".to_owned();
    for address in display.connect_instruction() {
        let done = match address {
            ConnectAddress::Socket(path) => match UnixStream::connect(path).await {
                Ok(mut socket) => {
                    let same = StdStream::from(socket.as_fd().try_clone_to_owned().map_err(text)?);
                    let (stream, peer) = DefaultStream::from_unix_stream(same).map_err(text)?;
                    Ok((stream, greet(&mut socket, peer, number).await?))
                }
                Err(e) => Err(e),
            },
            ConnectAddress::Hostname(host, port) => match TcpStream::connect((host, port)).await {
                Ok(mut socket) => {
                    let same = socket.as_fd().try_clone_to_owned().map_err(text)?;
                    let (stream, peer) =
                        DefaultStream::from_tcp_stream(same.into()).map_err(text)?;
                    Ok((stream, greet(&mut socket, peer, number).await?))
                }
                Err(e) => Err(e),
            },
            _ => continue,
        };
        match done {
            Ok((socket, setup)) => {
                let conn = Display::for_connected_stream(Impatient::new(socket), setup);
                return Ok((conn.map_err(text)?, display.screen.into()));
            }
            Err(e) => why = e.to_string(),
        }
    }
    Err(why)
}

/// Connects, and does the first things there. If the display stands still again meanwhile, this begins again.
pub async fn open<T>(
    mut with: impl FnMut((Display, usize)) -> Result<T, String>,
) -> Result<T, String> {
    loop {
        let connected = connect().await?;
        let gave_up = Arc::clone(&connected.0.stream().gave_up);
        match with(connected) {
            Err(e) if gave_up.load(Relaxed) => log::warn!("the display stands still again: {e}"),
            done => return done,
        }
        // The service stood still for this. Now the others have their turn.
        tokio::time::sleep(LONGEST).await;
    }
}

/// Like [`connect`], for who has to know it at once. A display that stands still is given up.
#[cfg(feature = "clipboard")]
pub fn connect_now() -> Result<(Display, usize), String> {
    let display = parse_display(None).map_err(text)?;
    let (number, screen) = (display.display, display.screen.into());
    let mut why = "no address".to_owned();
    for address in display.connect_instruction() {
        match DefaultStream::connect(&address) {
            Ok((socket, (family, address))) => {
                let auth = get_auth(family, &address, number).ok().flatten();
                let (name, data) = auth.unwrap_or_default();
                let socket = Impatient::new(socket);
                let conn = Display::connect_to_stream_with_auth_info(socket, screen, name, data);
                return Ok((conn.map_err(text)?, screen));
            }
            Err(e) => why = e.to_string(),
        }
    }
    Err(why)
}

/// The first words on a connection. Nothing in it blocks.
pub async fn greet(
    socket: &mut (impl AsyncRead + AsyncWrite + Unpin),
    (family, address): (Family, Vec<u8>),
    number: u16,
) -> Result<Setup, String> {
    let auth = get_auth(family, &address, number).ok().flatten();
    let (name, data) = auth.unwrap_or_default();
    let (mut connect, request) = Connect::with_authorization(name, data);
    socket.write_all(&request).await.map_err(text)?;
    loop {
        match socket.read(connect.buffer()).await.map_err(text)? {
            0 => return Err("the X server ended the connection".to_owned()),
            n if connect.advance(n) => break,
            _ => {}
        }
    }
    connect.into_setup().map_err(text)
}
