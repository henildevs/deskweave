// SPDX-License-Identifier: GPL-3.0-only

//! The connection of the app to the session bus: each on a thread of its own, which sleeps until something comes. The one of
//! the service needs tokio, and the one of `zbus` brings two threads and its server for objects along.

use std::io::{self, IoSlice, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use rustix::net::{
    AddressFamily, SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketAddrUnix,
    SocketFlags, SocketType, connect, sendmsg, socket_with, sockopt,
};
use zbus::Message;

use crate::bus::{
    Address, BUS_NAME, Incoming, LONGEST, LONGEST_LINE, LOST, NO_BUS, Problem, TIMEOUT, reply_to,
    serial, this_user, to_bus,
};

/// For each question that needs no answer of a person. The bus itself gives a program 25 s to start.
pub const CALL: Duration = Duration::from_secs(30);
/// The bus or the desktop has not answered in time.
pub const SILENT: Problem = "the desktop does not answer";

/// Handles that somebody sends us are closed by the system, as we read without asking for them.
pub struct Connection {
    socket: UnixStream,
    /// Who we are on the bus.
    pub name: String,
    incoming: Incoming,
}

impl Connection {
    pub fn open(address: &Address) -> Result<Self, Problem> {
        Self::with(address, LONGEST)
    }

    /// `longest`: messages above this are thrown away.
    pub fn with(address: &Address, longest: usize) -> Result<Self, Problem> {
        let end = Instant::now() + TIMEOUT;
        let socket = open(address.path()).map_err(|_| NO_BUS)?;
        let mut bus = Self {
            socket,
            name: String::new(),
            incoming: Incoming::new(longest),
        };
        bus.introduce(address.greeting(), end).map_err(|_| NO_BUS)?;
        let hello = to_bus("Hello", &()).map_err(|_| NO_BUS)?;
        let name = bus.ask(&hello, end).map_err(|_| NO_BUS)?;
        bus.name = name.body().deserialize().map_err(|_| NO_BUS)?;
        Ok(bus)
    }

    fn introduce(&mut self, greeting: &[u8], end: Instant) -> io::Result<()> {
        // The number of the user as text, and that in hexadecimal digits.
        let user = this_user()?.to_string();
        let user: String = user.bytes().map(|b| format!("{b:x}")).collect();
        self.say(&format!("\0AUTH EXTERNAL {user}\r\n"), greeting, end)?;
        // It may refuse that. Then only a file cannot be shown in its folder.
        self.say("NEGOTIATE_UNIX_FD\r\n", b"", end)?;
        self.socket.write_all(b"BEGIN\r\n")
    }

    /// One line to the bus, and its answer, before the messages begin.
    fn say(&mut self, line: &str, wanted: &[u8], end: Instant) -> io::Result<()> {
        self.socket.write_all(line.as_bytes())?;
        let mut answer = Vec::new();
        // It says nothing more until we answer.
        while !answer.ends_with(b"\r\n") {
            self.until(Some(end))?;
            let mut part = [0; 64];
            let n = self.socket.read(&mut part)?;
            answer.extend_from_slice(&part[..n]);
            if n == 0 || answer.len() > LONGEST_LINE {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        match answer.starts_with(wanted) {
            true => Ok(()),
            false => Err(io::ErrorKind::PermissionDenied.into()),
        }
    }

    /// The next read ends then.
    fn until(&self, end: Option<Instant>) -> io::Result<()> {
        let left = end.map(|end| end.saturating_duration_since(Instant::now()));
        if left == Some(Duration::ZERO) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.socket.set_read_timeout(left)
    }

    /// The next message. Without an end it sleeps until there is one.
    pub fn next(&mut self, end: Option<Instant>) -> Result<Message, Problem> {
        loop {
            if let Some(message) = self.incoming.take()? {
                return Ok(message);
            }
            // Each time: whoever talks without a pause must not make the wait longer.
            self.until(end).map_err(|_| SILENT)?;
            match self.socket.read(self.incoming.room()?) {
                Ok(0) => return Err(LOST),
                Ok(n) => self.incoming.came(n, Vec::new()),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Err(SILENT),
                Err(_) => return Err(LOST),
            }
        }
    }

    /// With the handles that belong to it.
    pub fn send(&mut self, message: &Message) -> Result<(), Problem> {
        let data = message.data();
        let handles: Vec<_> = data.fds().iter().map(AsFd::as_fd).collect();
        let mut sent = 0;
        if !handles.is_empty() {
            // We send one at most.
            let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
            let mut control = SendAncillaryBuffer::new(&mut space);
            if !control.push(SendAncillaryMessage::ScmRights(&handles)) {
                return Err(LOST);
            }
            let first = [IoSlice::new(data)];
            sent = sendmsg(&self.socket, &first, &mut control, SendFlags::NOSIGNAL)
                .map_err(|_| LOST)?;
        }
        self.socket.write_all(&data[sent..]).map_err(|_| LOST)
    }

    /// The reply to a call, or the name of its error. What else comes meanwhile is not kept.
    pub fn ask(&mut self, call: &Message, end: Instant) -> Result<Message, String> {
        self.send(call)?;
        let header = call.header();
        let to = header.destination().map(|to| to.as_str());
        let to = to.filter(|to| *to == BUS_NAME || to.starts_with(':'));
        loop {
            let reply = self.next(Some(end))?;
            if let Some(said) = reply_to(serial(call), to, &reply) {
                return said.map(|()| reply);
            }
        }
    }

    /// The bus says from now on who has this name, see [`crate::bus::new_owner`].
    pub fn watch_name(&mut self, name: &str) -> Result<(), String> {
        self.watch(&format!(
            "type='signal',sender='{BUS_NAME}',member='NameOwnerChanged',arg0='{name}'"
        ))
    }

    pub fn watch(&mut self, rule: &str) -> Result<(), String> {
        let watch = to_bus("AddMatch", &rule).map_err(|e| e.to_string())?;
        self.ask(&watch, Instant::now() + CALL).map(drop)
    }

    /// Who has this name.
    pub fn owner(&mut self, name: &str) -> Result<String, String> {
        let owner = to_bus("GetNameOwner", &name).map_err(|e| e.to_string())?;
        let owner = self.ask(&owner, Instant::now() + CALL)?;
        owner.body().deserialize().map_err(|e| e.to_string())
    }

    /// The same, and starts it if it does not run.
    pub fn start(&mut self, name: &str) -> Result<String, String> {
        // First: a program that runs, but that the bus could not start, is there, too.
        if let Ok(owner) = self.owner(name) {
            return Ok(owner);
        }
        let start = to_bus("StartServiceByName", &(name, 0_u32)).map_err(|e| e.to_string())?;
        self.ask(&start, Instant::now() + CALL)?;
        self.owner(name)
    }
}

/// Not with `UnixStream::connect`: that waits for as long as a bus takes that hangs.
fn open(path: &Path) -> io::Result<UnixStream> {
    let bytes = path.as_os_str().as_bytes();
    let address = match bytes.strip_prefix(b"\0") {
        Some(name) => SocketAddrUnix::new_abstract_name(name)?,
        None => SocketAddrUnix::new(path)?,
    };
    let (unix, stream) = (AddressFamily::UNIX, SocketType::STREAM);
    let socket = socket_with(unix, stream, SocketFlags::CLOEXEC, None)?;
    // For the connection, and for everything that is written.
    sockopt::set_socket_timeout(&socket, sockopt::Timeout::Send, Some(TIMEOUT))?;
    connect(&socket, &address)?;
    Ok(socket.into())
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::thread::{sleep, spawn};

    use super::*;

    /// A bus that reads what we say, and answers the lines and the first message with this.
    fn bus(lines: [&'static str; 2], then: impl FnOnce(UnixStream) + Send + 'static) -> Problem {
        let folder = tempfile::tempdir().expect("folder");
        let path = folder.path().join("bus");
        let listener = UnixListener::bind(&path).expect("bind");
        let bus = spawn(move || {
            let (mut bus, _) = listener.accept().expect("accept");
            for line in lines {
                let _ = bus.read(&mut [0; 256]);
                let _ = bus.write_all(line.as_bytes());
            }
            then(bus);
        });
        let start = Instant::now();
        let end = Connection::open(&path.into()).map(drop);
        assert!(start.elapsed() < TIMEOUT + Duration::from_secs(2));
        bus.join().expect("the bus");
        end.expect_err("it greeted us")
    }

    #[test]
    fn a_bus_that_does_not_greet_us_is_none() {
        // So long that our time is over.
        let stays = |bus: UnixStream| {
            sleep(TIMEOUT + Duration::from_millis(500));
            drop(bus);
        };
        let good = ["OK 12ab\r\n", "AGREE_UNIX_FD\r\n"];
        let long = ["OK it says far too much. ".repeat(40).leak(), ""];
        for lines in [["", ""], ["OK 12ab", ""], good] {
            assert_eq!(bus(lines, stays), NO_BUS, "{lines:?}");
        }
        for lines in [["REJECTED EXTERNAL\r\n", ""], long, good] {
            assert_eq!(bus(lines, drop), NO_BUS, "{lines:?}");
        }
        for path in ["/nobody/is/here", "\0nobody is here either"] {
            assert_eq!(
                Connection::open(&PathBuf::from(path).into()).map(drop),
                Err(NO_BUS)
            );
        }
    }

    #[test]
    fn the_number_of_the_bus_is_the_one_in_its_address() {
        for (number, is_it) in crate::bus::tests::NUMBERS {
            let folder = tempfile::tempdir().expect("folder");
            let path = folder
                .path()
                .join("bus")
                .into_os_string()
                .into_encoded_bytes();
            let address = Address::new(path, number);
            let listener = UnixListener::bind(address.path()).expect("bind");
            let bus = spawn(move || {
                let (mut bus, _) = listener.accept().expect("accept");
                bus.write_all(b"OK 12ab\r\n").expect("write");
                bus.shutdown(std::net::Shutdown::Write).expect("no more");
                let mut heard = String::new();
                bus.read_to_string(&mut heard).expect("read");
                heard
            });
            let _ = Connection::open(&address);
            let heard = bus.join().expect("the bus");
            assert_eq!(heard.contains("NEGOTIATE"), is_it, "{number:?}");
        }
    }

    fn pair(longest: usize) -> (Connection, UnixStream) {
        let (socket, bus) = UnixStream::pair().expect("a pair");
        let (name, incoming) = (String::new(), Incoming::new(longest));
        let connection = Connection {
            socket,
            name,
            incoming,
        };
        (connection, bus)
    }

    fn signal(text: &str) -> Message {
        let signal = Message::signal("/a", "a.b", "C").expect("a signal");
        signal.build(&text).expect("build")
    }

    #[test]
    fn who_talks_without_a_pause_does_not_make_the_wait_longer() {
        let (mut connection, mut bus) = pair(LONGEST);
        let talks = spawn(move || while bus.write_all(signal("x").data()).is_ok() {});
        let start = Instant::now();
        let call = to_bus("GetId", &()).expect("a call");
        // Nobody reads the call, and it is short.
        let said = connection.ask(&call, start + Duration::from_millis(300));
        assert_eq!(said.map(drop), Err(SILENT.to_owned()));
        assert!(start.elapsed() < Duration::from_secs(3));
        drop(connection);
        talks.join().expect("it stops");
    }

    #[test]
    fn a_message_above_the_limit_is_thrown_away_and_the_next_one_arrives() {
        for (longest, arrives) in [(LONGEST, false), (4 * LONGEST, true)] {
            let (mut connection, mut bus) = pair(longest);
            let long = "x".repeat(2 * LONGEST);
            let (one, two) = (signal(&long), signal("after"));
            let talks = spawn(move || {
                bus.write_all(one.data()).expect("write");
                bus.write_all(two.data()).expect("write");
            });
            let end = Some(Instant::now() + TIMEOUT);
            let mut heard = || -> String {
                let message = connection.next(end).expect("a message");
                message.body().deserialize().expect("a text")
            };
            if arrives {
                assert_eq!(heard().len(), long.len());
            }
            assert_eq!(heard(), "after");
            talks.join().expect("sent");
            assert_eq!(connection.next(end).map(drop), Err(LOST));
        }
    }

    /// The system closes it, and the message counts.
    #[test]
    fn a_handle_that_somebody_sends_is_not_kept() {
        let (mut connection, bus) = pair(LONGEST);
        let (ours, theirs) = UnixStream::pair().expect("a pair");
        let (mut from, _bus) = pair(LONGEST);
        from.socket = bus;
        let with = Message::signal("/a", "a.b", "C").expect("a signal");
        let with = with.build(&zbus::zvariant::Fd::from(ours.as_fd()));
        from.send(&with.expect("build")).expect("sent");
        from.send(&signal("after")).expect("sent");
        drop((ours, from));
        let end = Some(Instant::now() + TIMEOUT);
        let first = connection.next(end).expect("a message");
        assert!(
            first
                .body()
                .deserialize::<zbus::zvariant::OwnedFd>()
                .is_err()
        );
        let after = connection.next(end).expect("a message");
        assert_eq!(
            after.body().deserialize::<String>().expect("a text"),
            "after"
        );
        theirs.set_read_timeout(Some(TIMEOUT)).expect("set");
        assert_eq!((&theirs).read(&mut [0]).expect("nobody holds it"), 0);
    }
}
