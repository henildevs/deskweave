// SPDX-License-Identifier: GPL-3.0-only

//! The connection to an X11 display. When the display stands still, nobody waits for it longer than [`LONGEST`].

use std::fmt::Display as Text;
use std::io::{self, ErrorKind, IoSlice};
use std::os::fd::{AsFd, AsRawFd, RawFd};
use std::os::unix::net::UnixStream as StdStream;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpStream, UnixStream};
use tokio::sync::oneshot;
use tokio::time::Instant;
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
///
/// GNOME lets only two connections wait, those of other programs, too, and one that is closed keeps its place until the
/// display goes on. So all of Weave has one that waits. Who does not want it any more leaves it to its task, and the
/// next one waits for that.
async fn connect() -> Result<(Display, usize), String> {
    static ALONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let alone = ALONE.lock().await;
    let (tell, told) = oneshot::channel();
    crate::task::spawn(async move {
        let done = connect_alone(|| !tell.is_closed()).await;
        let _ = tell.send(done);
        drop(alone);
    });
    told.await.map_err(text)?
}

/// The longest pause before the next try to get a place.
const NO_PLACE: Duration = Duration::from_secs(4);

/// Waits for a place in the queue of the display. If there is no display, that is said at once.
async fn connect_unix(path: &str, is_wanted: impl Fn() -> bool) -> io::Result<UnixStream> {
    let mut pause = Duration::from_millis(250);
    loop {
        match UnixStream::connect(path).await {
            Err(e) if e.kind() == ErrorKind::WouldBlock && is_wanted() => {
                tokio::time::sleep(pause).await;
                pause = (pause * 2).min(NO_PLACE);
            }
            done => return done,
        }
    }
}

async fn connect_alone(is_wanted: impl Fn() -> bool) -> Result<(Display, usize), String> {
    let display = parse_display(None).map_err(text)?;
    let number = display.display;
    let mut why = "no address".to_owned();
    for address in display.connect_instruction() {
        let done = match address {
            ConnectAddress::Socket(path) => match connect_unix(&path, &is_wanted).await {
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

/// The longest pause of [`open`].
const LONGEST_PAUSE: Duration = Duration::from_secs(60);

/// Nobody opens a connection before this time, and the pause that led to it. One for all, else the pause of one would
/// be filled with the wait of another. No lock is held while somebody waits: who holds it may not get a turn.
static PAUSE: Mutex<(Option<Instant>, Duration)> = Mutex::new((None, Duration::ZERO));

fn pause() -> MutexGuard<'static, (Option<Instant>, Duration)> {
    PAUSE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn longer(pause: Duration) -> Duration {
    (pause * 2).clamp(LONGEST, LONGEST_PAUSE)
}

/// Connects, and does the first things there. If the display stands still again meanwhile, this begins again, each time
/// after a longer pause.
pub async fn open<T>(with: impl FnMut((Display, usize)) -> Result<T, String>) -> Result<T, String> {
    let gave_up = |(conn, _): &(Display, usize)| Arc::clone(&conn.stream().gave_up);
    open_with(connect, gave_up, with).await
}

async fn open_with<C, T>(
    mut connect: impl AsyncFnMut() -> Result<C, String>,
    gave_up: impl Fn(&C) -> Arc<AtomicBool>,
    mut with: impl FnMut(C) -> Result<T, String>,
) -> Result<T, String> {
    loop {
        let until = pause().0;
        if let Some(until) = until.filter(|until| *until > Instant::now()) {
            tokio::time::sleep_until(until).await;
            continue; // somebody else may have tried meanwhile
        }
        let connected = connect().await?;
        if pause().0 != until {
            continue; // it stood still again for somebody else
        }
        let gave_up = gave_up(&connected);
        match with(connected) {
            Err(e) if gave_up.load(Relaxed) => log::warn!("the display stands still again: {e}"),
            done => {
                *pause() = (None, Duration::ZERO);
                return done;
            }
        }
        // The service stood still for this. Now the rest of it has its turn.
        let mut pause = pause();
        pause.1 = longer(pause.1);
        pause.0 = Some(Instant::now() + pause.1);
    }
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

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn the_pause_grows_up_to_a_minute() {
        let mut pause = Duration::ZERO;
        let mut next = || {
            pause = longer(pause);
            pause.as_secs()
        };
        assert_eq!([(); 6].map(|()| next()), [5, 10, 20, 40, 60, 60]);
    }

    /// One test, because the pause is one for all.
    #[tokio::test(start_paused = true)]
    async fn it_begins_again_after_the_pause_of_all() {
        let (connected, tried) = (Cell::new(0), Cell::new(0));
        let start = Instant::now();
        let connect = async || {
            connected.set(connected.get() + 1);
            if connected.get() == 1 {
                // Meanwhile it stands still for somebody else.
                *pause() = (Some(Instant::now() + LONGEST), LONGEST);
            }
            Ok(Arc::new(AtomicBool::new(false)))
        };
        let with = |gave_up: Arc<AtomicBool>| {
            tried.set(tried.get() + 1);
            gave_up.store(tried.get() == 1, Relaxed);
            if tried.get() == 1 {
                Err("no answer".to_owned())
            } else {
                Ok(())
            }
        };
        assert_eq!(open_with(connect, Arc::clone, with).await, Ok(()));
        assert_eq!(
            (connected.get(), tried.get()),
            (3, 2),
            "one connection is not used"
        );
        assert_eq!(start.elapsed().as_secs(), 5 + 10);
        assert_eq!(*pause(), (None, Duration::ZERO), "it works again");
    }
}
