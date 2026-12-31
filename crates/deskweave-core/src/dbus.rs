// SPDX-License-Identifier: GPL-3.0-only

//! What each connection to the session bus needs.

use std::ffi::OsString;
use std::io::{self, ErrorKind};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::Mutex;
use tokio::time::timeout;
use zbus::Message;
use zbus::connection::socket::{ReadHalf, WriteHalf};
use zbus::export::async_trait::async_trait;
use zbus::export::serde::Serialize;
use zbus::message::Type;
use zbus::zvariant::DynamicType;

pub const BUS_NAME: &str = "org.freedesktop.DBus";
pub const TIMEOUT: Duration = Duration::from_secs(3);

/// A text for the user. It never holds a text of D-Bus, which can quote what we sent.
pub type Problem = &'static str;
pub const NO_BUS: Problem = "there is no session bus";
pub const LOST: Problem = "the connection to the session bus was lost";
const NOT_OURS: Problem = concat!(
    "the session bus is at an address that ",
    crate::name!(),
    " cannot use"
);

/// The part of each message that says how long it is.
const START: usize = 16;
/// Far more than anything that we ask for. Any program can send us a longer one. We throw it away: without the connection the
/// input of a portal would end.
const LONGEST: usize = 1024 * 1024;
/// The bus allows no longer one.
const LONGEST_OF_ALL: usize = 128 * 1024 * 1024;
/// A desktop sends one, for the input. A message with more is thrown away, too.
const MOST_HANDLES: usize = 16;
/// The most that is read at once.
const PIECE: usize = 8 * 1024;
/// So many pieces are read without a pause. A short message is two: its start and the rest. The socket never makes us wait
/// while something is in it, and any program can send us more than we can read: all else on this thread would stand still.
/// Not after each one: an answer that is here already must count, also if its time is over because we stood still ourselves.
const IN_A_ROW: u8 = 16;
/// An answer while we introduce ourselves.
const LONGEST_LINE: usize = 512;

/// Where the session bus is, if it is a Unix socket.
pub fn bus_path() -> Result<PathBuf, Problem> {
    path_in(|name| std::env::var_os(name))
}

fn path_in(environment: impl Fn(&str) -> Option<OsString>) -> Result<PathBuf, Problem> {
    if let Some(addresses) = environment("DBUS_SESSION_BUS_ADDRESS") {
        return match addresses.is_empty() {
            true => Err(NO_BUS),
            false => find(addresses.as_bytes()),
        };
    }
    let folder = environment("XDG_RUNTIME_DIR").map(PathBuf::from);
    let folder = folder.or_else(|| Some(format!("/run/user/{}", this_user().ok()?).into()));
    Ok(folder.ok_or(NO_BUS)?.join("bus"))
}

/// The first of these addresses that is there.
fn find(addresses: &[u8]) -> Result<PathBuf, Problem> {
    let mut known = addresses.split(|b| *b == b';').filter_map(socket);
    let first = known.next().ok_or(NOT_OURS)?;
    let is_there = |path: &PathBuf| path.as_os_str().as_bytes()[0] == 0 || path.exists();
    if is_there(&first) {
        return Ok(first);
    }
    Ok(known.find(is_there).unwrap_or(first))
}

/// `unix:path=...` or `unix:abstract=...`.
fn socket(address: &[u8]) -> Option<PathBuf> {
    let mut parts = address.strip_prefix(b"unix:")?.split(|b| *b == b',');
    let path = parts.find_map(|part| {
        let hidden = part
            .strip_prefix(b"abstract=")
            .map(|name| (&b"\0"[..], name));
        hidden.or_else(|| Some((&b""[..], part.strip_prefix(b"path=")?)))
    });
    let (mut path, mut rest) = path.map(|(start, rest)| (start.to_vec(), rest))?;
    while let [byte, after @ ..] = rest {
        rest = after;
        path.push(match byte {
            b'%' => {
                let (digits, after) = rest.split_first_chunk::<2>()?;
                rest = after;
                u8::from_str_radix(str::from_utf8(digits).ok()?, 16).ok()?
            }
            _ => *byte,
        });
    }
    (!path.is_empty()).then(|| OsString::from_vec(path).into())
}

fn this_user() -> io::Result<u32> {
    Ok(std::fs::metadata("/proc/self")?.uid())
}

/// Messages to the bus and from it, one after the other. That is all we need. The connection of `zbus` brings its server for
/// objects along, 400 KB, and reads on a task of its own.
pub struct Connection {
    from: OwnedReadHalf,
    pub to: Sender,
    /// Who we are on the bus.
    pub name: String,
    /// A message that is not here as a whole. Who waits for it may stop to wait.
    part: Vec<u8>,
    /// How much of it has arrived. That can be more than we keep.
    has: usize,
    handles: Vec<OwnedFd>,
    /// How many pieces were read since the others had their turn.
    in_a_row: u8,
}

pub type Sender = Rc<Mutex<OwnedWriteHalf>>;

pub async fn connect(path: &Path) -> Result<Connection, Problem> {
    let socket = timeout(TIMEOUT, UnixStream::connect(path)).await;
    let mut socket = socket.map_err(|_| NO_BUS)?.map_err(|_| NO_BUS)?;
    let user = this_user().map_err(|_| NO_BUS)?.to_string();
    // The number of the user as text, and that in hexadecimal digits.
    let user: String = user.bytes().map(|b| format!("{b:x}")).collect();
    say(&mut socket, &format!("\0AUTH EXTERNAL {user}\r\n"), "OK ").await?;
    // It may refuse that. Then only the input of a portal does not come.
    say(&mut socket, "NEGOTIATE_UNIX_FD\r\n", "").await?;
    socket.write_all(b"BEGIN\r\n").await.map_err(|_| NO_BUS)?;
    let (from, to) = socket.into_split();
    let mut connection = Connection {
        from,
        to: Rc::new(Mutex::new(to)),
        name: String::new(),
        part: Vec::new(),
        has: 0,
        handles: Vec::new(),
        in_a_row: 0,
    };
    let hello = to_bus("Hello", &()).map_err(|_| NO_BUS)?;
    send(&connection.to, &hello).await?;
    let serial = Some(hello.primary_header().serial_num());
    let answer = async {
        loop {
            let answer = next(&mut connection).await?;
            if answer.header().reply_serial() == serial {
                let is_yes = answer.message_type() == Type::MethodReturn;
                let name = answer.body().deserialize::<String>();
                return name.ok().filter(|_| is_yes).ok_or(NO_BUS);
            }
        }
    };
    let name = timeout(TIMEOUT, answer).await.map_err(|_| NO_BUS)??;
    connection.name = name;
    Ok(connection)
}

/// One line to the bus, and its answer, before the messages begin.
async fn say(socket: &mut UnixStream, line: &str, wanted: &str) -> Result<(), Problem> {
    let answer = async {
        socket.write_all(line.as_bytes()).await?;
        let mut answer = Vec::new();
        // It says nothing more until we answer.
        while !answer.ends_with(b"\r\n") {
            let mut part = [0; 64];
            let n = socket.read(&mut part).await?;
            answer.extend_from_slice(&part[..n]);
            if n == 0 || answer.len() > LONGEST_LINE {
                return Err(ErrorKind::InvalidData.into());
            }
        }
        io::Result::Ok(answer.starts_with(wanted.as_bytes()))
    };
    match timeout(TIMEOUT, answer).await {
        Ok(Ok(true)) => Ok(()),
        _ => Err(NO_BUS),
    }
}

/// Where the body of the message begins that begins so, and where it ends. `None`: this is not a message.
fn length(start: &[u8; START]) -> Option<(usize, usize)> {
    let number = |at: usize| {
        let bytes = start[at..at + 4].try_into().expect("four");
        match start[0] {
            b'l' => Some(u32::from_le_bytes(bytes)),
            b'B' => Some(u32::from_be_bytes(bytes)),
            _ => None,
        }
    };
    let (body, fields) = (number(4)? as usize, number(12)? as usize);
    let head = START.checked_add(fields)?.checked_next_multiple_of(8)?;
    let whole = head.checked_add(body)?;
    (whole <= LONGEST_OF_ALL).then_some((head, whole))
}

/// If nobody waits for it any more, nothing is lost.
pub async fn next(connection: &mut Connection) -> Result<Message, Problem> {
    let Connection {
        from,
        part,
        has,
        handles,
        in_a_row,
        ..
    } = connection;
    loop {
        let start = part.first_chunk().filter(|_| *has >= START);
        let lengths = start.map_or(Some((START, START)), length);
        let (head, whole) = lengths.ok_or(LOST)?;
        let is_too_much = whole > LONGEST || handles.len() > MOST_HANDLES;
        if start.is_some() && *has == whole {
            *has = 0;
            let mut message = Whole(std::mem::take(part), std::mem::take(handles));
            let message = match is_too_much {
                // Its head alone is longer than anything we wait for.
                true if head > LONGEST => None,
                true => {
                    message.0.truncate(head);
                    // No body.
                    message.0[4..8].fill(0);
                    message.read().await.ok().as_ref().and_then(refusal)
                }
                false => message.read().await.ok(),
            };
            if let Some(message) = message {
                return Ok(message);
            }
            log::debug!("a message from the session bus was thrown away");
            continue;
        }
        if *in_a_row == IN_A_ROW {
            *in_a_row = 0;
            tokio::task::yield_now().await;
        }
        // What is too much goes over itself behind the head, and that says whose answer it is.
        let kept = match is_too_much {
            true if head > LONGEST => START,
            true => head,
            false => whole,
        };
        let at = kept.min(*has);
        let left = if at < kept { kept } else { whole } - *has;
        part.resize(at + left.min(PIECE), 0);
        let (n, more) = from.recvmsg(&mut part[at..]).await.map_err(|_| LOST)?;
        *in_a_row += 1;
        *has += n;
        handles.extend(more);
        handles.truncate(MOST_HANDLES + 1);
        if n == 0 {
            return Err(LOST);
        }
    }
}

/// Who waits for an answer that we threw away need not wait until its time is over.
fn refusal(head: &Message) -> Option<Message> {
    let header = head.header();
    let (sender, to) = (header.sender()?, header.reply_serial()?);
    let refusal = Message::error(&header, "org.freedesktop.DBus.Error.LimitsExceeded").ok()?;
    let refusal = refusal.sender(sender).ok()?.reply_serial(Some(to));
    refusal.build(&()).ok()
}

/// A message that has arrived, for `zbus` to take apart.
#[derive(Debug)]
struct Whole(Vec<u8>, Vec<OwnedFd>);

impl Whole {
    async fn read(mut self) -> zbus::Result<Message> {
        let nothing = (&mut Vec::new(), &mut Vec::new());
        self.receive_message(0, nothing.0, nothing.1).await
    }
}

#[async_trait]
impl ReadHalf for Whole {
    async fn recvmsg(&mut self, to: &mut [u8]) -> io::Result<(usize, Vec<OwnedFd>)> {
        let n = to.len().min(self.0.len());
        to[..n].copy_from_slice(&self.0[..n]);
        self.0.drain(..n);
        Ok((n, std::mem::take(&mut self.1)))
    }
}

pub async fn send(to: &Sender, message: &Message) -> Result<(), Problem> {
    let send = async { to.lock().await.send_message(message).await };
    // Half a message may be out.
    let sent = timeout(TIMEOUT, send).await;
    sent.ok().and_then(Result::ok).ok_or(LOST)
}

pub fn to_bus(method: &str, body: &(impl Serialize + DynamicType)) -> zbus::Result<Message> {
    let message = Message::method_call("/org/freedesktop/DBus", method)?;
    // The bus of the system refuses a call without the interface.
    let message = message.destination(BUS_NAME)?.interface(BUS_NAME)?;
    message.build(body)
}

#[cfg(test)]
pub mod tests {
    use std::os::fd::AsFd;

    use tokio::net::UnixListener;
    use zbus::zvariant::{Endian, Fd, OwnedFd as TheirFd};

    use super::*;

    #[test]
    fn the_address_is_read_as_the_specification_says() {
        let found = |address: &str| find(address.as_bytes()).map(PathBuf::into_os_string);
        for (address, path) in [
            ("unix:path=/run/user/1/bus", "/run/user/1/bus"),
            ("unix:path=/a%20b%2c%3B/bus,guid=12ab", "/a b,;/bus"),
            ("unix:guid=12ab,path=/bus", "/bus"),
            ("unix:abstract=/tmp/dbus-1,guid=12ab", "\0/tmp/dbus-1"),
            ("tcp:host=localhost,port=1;unix:path=/bus", "/bus"),
            // The first one that is there, or else the first one.
            ("unix:path=/none;unix:path=/;unix:path=/tmp", "/"),
            ("unix:path=/none;unix:abstract=x", "\0x"),
            ("unix:path=/none;unix:path=/none2", "/none"),
        ] {
            assert_eq!(found(address), Ok(path.into()), "{address}");
        }
        for address in [
            "",
            "autolaunch:",
            "tcp:host=localhost,port=1",
            "unixexec:path=/bin/false",
            "unix:tmpdir=/tmp",
            "unix:path=",
            "unix:path=/a%2",
            "unix:path=/a%zz",
            "unix:path=/a%\u{e4}",
        ] {
            assert_eq!(found(address), Err(NOT_OURS), "{address}");
        }
    }

    #[test]
    fn without_an_address_the_bus_is_in_the_folder_of_the_user() {
        let path = |given: &[(&str, &str)]| {
            path_in(|name| {
                let value = given.iter().find(|(known, _)| *known == name);
                value.map(|(_, value)| value.into())
            })
        };
        let address = "DBUS_SESSION_BUS_ADDRESS";
        let folder = ("XDG_RUNTIME_DIR", "/folder");
        assert_eq!(path(&[(address, "unix:path=/a"), folder]), Ok("/a".into()));
        assert_eq!(path(&[(address, ""), folder]), Err(NO_BUS));
        assert_eq!(path(&[folder]), Ok("/folder/bus".into()));
        let user = this_user().expect("user");
        assert_eq!(path(&[]), Ok(format!("/run/user/{user}/bus").into()));
    }

    pub async fn greeted() -> (Connection, UnixStream) {
        let (connection, bus) = greets(Some(true)).await;
        (connection.expect("a connection"), bus)
    }

    /// A bus that greets us, or refuses only the last step, or is silent then. After that it does what the test wants.
    async fn greets(gives_name: Option<bool>) -> (Result<Connection, Problem>, UnixStream) {
        let folder = tempfile::tempdir().expect("folder");
        let path = folder.path().join("bus");
        let listener = UnixListener::bind(&path).expect("bind");
        let bus = async {
            let (mut bus, _) = listener.accept().await.expect("accept");
            let user = this_user().expect("user").to_string();
            let user: String = user.bytes().map(|b| format!("{b:x}")).collect();
            hears(&mut bus, &format!("\0AUTH EXTERNAL {user}\r\n")).await;
            bus.write_all(b"OK 12ab\r\n").await.expect("write");
            hears(&mut bus, "NEGOTIATE_UNIX_FD\r\n").await;
            // In two parts.
            bus.write_all(b"AGREE_UNIX_FD\r").await.expect("write");
            tokio::time::sleep(Duration::from_millis(10)).await;
            bus.write_all(b"\n").await.expect("write");
            hears(&mut bus, "BEGIN\r\n").await;
            let hello = message(&mut bus).await;
            let Some(gives_name) = gives_name else {
                return bus;
            };
            let answer = match gives_name {
                true => Message::method_return(&hello.header()),
                false => Message::error(&hello.header(), "a.b.LimitsExceeded"),
            };
            let answer = answer.expect("an answer").build(&":1.7").expect("build");
            bus.write_all(answer.data()).await.expect("write");
            bus
        };
        tokio::join!(connect(&path), bus)
    }

    /// The next one, if nothing else comes with it.
    pub async fn message(bus: &mut UnixStream) -> Message {
        let mut heard = [0; 1024];
        let n = bus.read(&mut heard).await.expect("read");
        let heard = Whole(heard[..n].to_vec(), Vec::new()).read().await;
        heard.expect("a message")
    }

    async fn hears(bus: &mut UnixStream, wanted: &str) {
        let mut heard = vec![0; wanted.len()];
        bus.read_exact(&mut heard).await.expect("read");
        assert_eq!(str::from_utf8(&heard), Ok(wanted));
    }

    fn signal(text: &str) -> Message {
        let signal = Message::signal("/a", "a.b", "C").expect("a signal");
        signal.build(&text).expect("build")
    }

    fn said(message: Result<Message, Problem>) -> Result<String, Problem> {
        message.map(|m| m.body().deserialize().expect("a text"))
    }

    async fn soon(connection: &mut Connection) -> Result<Message, Problem> {
        let next = timeout(TIMEOUT, next(connection)).await;
        next.expect("it still waits for a message")
    }

    #[tokio::test]
    async fn a_message_can_come_in_pieces_and_nobody_has_to_wait_for_it() {
        let (mut connection, mut bus) = greeted().await;
        assert_eq!(connection.name, ":1.7");
        let (one, two) = (signal("one"), signal("two"));
        let both = [&one.data()[..], &two.data()[..]].concat();
        let mut heard = Vec::new();
        for piece in both.chunks(7) {
            bus.write_all(piece).await.expect("write");
            let wait = Duration::from_millis(2);
            if let Ok(message) = timeout(wait, next(&mut connection)).await {
                heard.push(said(message));
            }
        }
        assert_eq!(heard, ["one", "two"].map(|text| Ok(text.to_owned())));
        // Each program may choose the order of the bytes.
        let other = Message::signal("/a", "a.b", "C").expect("a signal");
        let other = other.endian(Endian::Big).build(&"three").expect("build");
        bus.write_all(other.data()).await.expect("write");
        assert_eq!(said(soon(&mut connection).await), Ok("three".to_owned()));
        // What we say arrives, too.
        send(&connection.to, &one).await.expect("send");
        let mut heard = vec![0; one.data().len()];
        bus.read_exact(&mut heard).await.expect("read");
        assert_eq!(heard, one.data()[..]);
    }

    #[tokio::test]
    async fn one_that_cannot_be_read_is_left_out() {
        let (mut connection, mut bus) = greeted().await;
        let good = signal("good");
        // The kind, and the value of the first field.
        for at in [1, 20] {
            // One that can be read after all says so.
            let mut bad = signal("bad").data().to_vec();
            bad[at] = 0xff;
            bus.write_all(&bad).await.expect("write");
        }
        bus.write_all(good.data()).await.expect("write");
        assert_eq!(said(soon(&mut connection).await), Ok("good".to_owned()));
        // Unknown flags, and a first field with an unknown code: they do not count (RUSTSEC-2026-0724).
        for at in [2, 16] {
            let mut odd = signal("odd").data().to_vec();
            odd[at] = 0xff;
            bus.write_all(&odd).await.expect("write");
            assert_eq!(said(soon(&mut connection).await), Ok("odd".to_owned()));
        }
    }

    #[tokio::test]
    async fn a_flood_leaves_room_for_all_else() {
        for is_good in [true, false] {
            let (mut connection, mut bus) = greeted().await;
            let mut message = signal("x").data().to_vec();
            if !is_good {
                message[1] = 0xff;
            }
            let last = signal("last");
            let flood = [message.repeat(100), last.data().to_vec()].concat();
            bus.write_all(&flood).await.expect("write");
            // As the portal waits: the bus first, and the input beside it.
            let (mut hand, mut input) = tokio::io::duplex(1024);
            hand.write_all(&[0; 1024]).await.expect("write");
            let mut moves = 0;
            loop {
                tokio::select! {
                    biased;
                    message = next(&mut connection) => {
                        if said(message) == Ok("last".to_owned()) {
                            break;
                        }
                    }
                    _ = input.read_u8() => moves += 1,
                }
            }
            assert!(moves >= 100 / usize::from(IN_A_ROW), "{is_good} {moves}");
        }
    }

    #[tokio::test]
    async fn the_connection_ends_when_nobody_knows_where_the_next_message_begins() {
        let good = signal("good");
        let changed = |at: usize, to: &[u8]| {
            let mut bad = good.data().to_vec();
            bad[at..at + to.len()].copy_from_slice(to);
            bad
        };
        for bad in [
            changed(0, b"x"),
            changed(4, &(128 * 1024 * 1024_u32).to_ne_bytes()),
            changed(4, &[0xff; 4]),
            changed(12, &[0xff; 4]),
        ] {
            let (mut connection, mut bus) = greeted().await;
            bus.write_all(&bad).await.expect("write");
            assert_eq!(said(soon(&mut connection).await), Err(LOST));
        }
        let (mut connection, mut bus) = greeted().await;
        bus.write_all(&good.data()[..30]).await.expect("write");
        drop(bus);
        assert_eq!(said(soon(&mut connection).await), Err(LOST));
    }

    #[tokio::test]
    async fn a_handle_comes_with_its_message_and_not_too_many() {
        let (mut connection, bus) = greeted().await;
        let (_from, mut to) = bus.into_split();
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().expect("a pair");
        let with = |count: usize| {
            let handles: Vec<_> = (0..count).map(|_| Fd::from(ours.as_fd())).collect();
            let signal = Message::signal("/a", "a.b", "C").expect("a signal");
            signal.build(&handles).expect("build")
        };
        to.send_message(&signal("before")).await.expect("send");
        to.send_message(&with(1)).await.expect("send");
        assert_eq!(said(soon(&mut connection).await), Ok("before".to_owned()));
        let message = soon(&mut connection).await.expect("a message");
        let mut handles: Vec<TheirFd> = message.body().deserialize().expect("handles");
        let one = OwnedFd::from(handles.remove(0));
        std::io::Write::write_all(&mut std::os::unix::net::UnixStream::from(one), b"x").expect("w");
        std::io::Read::read_exact(&mut &theirs, &mut [0]).expect("it is the same socket");
        // Those of a message that is too much are closed, and the next message arrives.
        let long = (Fd::from(ours.as_fd()), "x".repeat(2 * LONGEST));
        let long = Message::signal("/a", "a.b", "C").and_then(|signal| signal.build(&long));
        let long = long.expect("build");
        let too_many = with(MOST_HANDLES + 1);
        drop((message, handles));
        let bus = async {
            for message in [&long, &too_many, &signal("after")] {
                to.send_message(message).await.expect("send");
            }
        };
        let (after, ()) = tokio::join!(soon(&mut connection), bus);
        assert_eq!(said(after), Ok("after".to_owned()));
        drop((long, too_many, ours));
        // A program that another test starts right now holds a copy until it runs.
        let wait = Some(std::time::Duration::from_secs(5));
        theirs.set_read_timeout(wait).expect("set");
        let end = std::io::Read::read(&mut &theirs, &mut [0]);
        assert_eq!(end.expect("nobody holds the other end"), 0);
    }

    #[tokio::test]
    async fn a_long_message_is_thrown_away_and_an_answer_becomes_a_refusal() {
        let (mut connection, mut bus) = greeted().await;
        let (call, long) = (to_bus("GetId", &()).expect("a call"), "x".repeat(LONGEST));
        let answer = Message::method_return(&call.header()).expect("an answer");
        let answer = answer.sender(BUS_NAME).expect("a sender").build(&long);
        // The start says that the head alone is longer than we keep.
        let mut head = vec![0; 3 * LONGEST];
        head[..4].copy_from_slice(&signal("").data()[..4]);
        let fields = u32::try_from(head.len() - START).expect("short");
        head[12..16].copy_from_slice(&fields.to_ne_bytes());
        let all = [
            signal(&long).data(),
            &head[..],
            answer.expect("build").data(),
            signal("after").data(),
        ]
        .concat();
        let hears = async {
            let refusal = soon(&mut connection).await.expect("a refusal");
            assert_eq!(refusal.message_type(), Type::Error);
            let header = refusal.header();
            let serial = call.primary_header().serial_num();
            assert_eq!(header.reply_serial(), Some(serial));
            assert_eq!(header.sender().map(|s| s.as_str()), Some(BUS_NAME));
            assert_eq!(said(soon(&mut connection).await), Ok("after".to_owned()));
        };
        let (sent, ()) = tokio::join!(bus.write_all(&all), hears);
        sent.expect("write");
    }

    #[tokio::test]
    async fn the_others_have_their_turn_within_a_long_message() {
        // A long body, and a long head.
        for (at, length) in [(4, LONGEST - 1024), (4, 100 * LONGEST), (12, 60 * LONGEST)] {
            let (mut connection, bus) = greeted().await;
            let mut message = signal("x").data().to_vec();
            let number = u32::try_from(length).expect("short").to_ne_bytes();
            message[at..at + 4].copy_from_slice(&number);
            message.resize(LONGEST / 2, 0);
            // As much as the socket takes. It never says that it is empty before all of that is read.
            bus.writable().await.expect("writable");
            let sent = bus.try_write(&message).expect("write");
            assert!(sent > PIECE * usize::from(IN_A_ROW), "{sent}");
            tokio::select! {
                biased;
                _ = next(&mut connection) => panic!("it is not here as a whole"),
                () = std::future::ready(()) => {}
            }
            assert!(connection.has < sent, "{length} {}", connection.has);
            assert!(length < LONGEST || connection.part.len() < 2 * PIECE);
        }
    }

    /// The clock of the test jumps when all wait.
    #[tokio::test(start_paused = true)]
    async fn a_bus_that_does_not_greet_us_is_none() {
        let long = "OK ".repeat(400);
        for says in ["", "REJECTED EXTERNAL\r\n", "OK 12ab", &long] {
            for stays in [true, false] {
                let folder = tempfile::tempdir().expect("folder");
                let path = folder.path().join("bus");
                let listener = UnixListener::bind(&path).expect("bind");
                let bus = async {
                    let (mut bus, _) = listener.accept().await.expect("accept");
                    bus.write_all(says.as_bytes()).await.expect("write");
                    stays.then_some(bus)
                };
                let start = tokio::time::Instant::now();
                let both = async { tokio::join!(connect(&path), bus) };
                let both = timeout(TIMEOUT * 4, both).await;
                let (connection, _bus) = both.expect("it still waits for the bus");
                assert_eq!(connection.map(|_| ()), Err(NO_BUS), "{says:.20} {stays}");
                assert!(start.elapsed() <= TIMEOUT + Duration::from_millis(5));
                // Who says too much is not heard to the end.
                let is_long = says.len() > LONGEST_LINE;
                assert!(!is_long || start.elapsed() < TIMEOUT, "{stays}");
            }
        }
        for gives_name in [Some(false), None] {
            let greets = timeout(TIMEOUT * 4, greets(gives_name)).await;
            let (connection, _bus) = greets.expect("it still waits for its name");
            assert_eq!(connection.map(|_| ()), Err(NO_BUS), "{gives_name:?}");
        }
        let nobody = connect(Path::new("/nobody/is/here")).await;
        assert_eq!(nobody.map(|_| ()), Err(NO_BUS));
    }

    #[tokio::test(start_paused = true)]
    async fn a_bus_that_does_not_read_is_lost() {
        let (connection, _bus) = greeted().await;
        let long = signal(&"x".repeat(LONGEST));
        let sent = timeout(TIMEOUT * 4, send(&connection.to, &long)).await;
        assert_eq!(sent.expect("it still waits for the bus"), Err(LOST));
    }
}
