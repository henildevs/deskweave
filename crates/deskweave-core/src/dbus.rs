// SPDX-License-Identifier: GPL-3.0-only

//! The connection of the service to the session bus, beside all else on its one thread.

use std::io::{self, ErrorKind};
use std::rc::Rc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::Mutex;
use tokio::time::timeout;
use zbus::Message;
use zbus::connection::socket::{ReadHalf, WriteHalf};
use zbus::message::Type;

pub use crate::bus::{Address, BUS_NAME, LOST, NO_BUS, Problem, TIMEOUT, bus_address, to_bus};
use crate::bus::{Incoming, LONGEST, LONGEST_LINE, this_user};

/// So many pieces are read without a pause. A short message is two: its start and the rest. The socket never makes us wait
/// while something is in it, and any program can send us more than we can read: all else on this thread would stand still.
/// Not after each one: an answer that is here already must count, also if its time is over because we stood still ourselves.
const IN_A_ROW: u8 = 16;

/// Messages to the bus and from it, one after the other. That is all we need. The connection of `zbus` brings its server for
/// objects along, 400 KB, and reads on a task of its own.
pub struct Connection {
    from: OwnedReadHalf,
    pub to: Sender,
    /// Who we are on the bus.
    pub name: String,
    incoming: Incoming,
    /// How many pieces were read since the others had their turn.
    in_a_row: u8,
}

pub type Sender = Rc<Mutex<OwnedWriteHalf>>;

pub async fn connect(address: &Address) -> Result<Connection, Problem> {
    let socket = timeout(TIMEOUT, UnixStream::connect(address.path())).await;
    let mut socket = socket.map_err(|_| NO_BUS)?.map_err(|_| NO_BUS)?;
    let user = this_user().map_err(|_| NO_BUS)?.to_string();
    // The number of the user as text, and that in hexadecimal digits.
    let user: String = user.bytes().map(|b| format!("{b:x}")).collect();
    let who = format!("\0AUTH EXTERNAL {user}\r\n");
    say(&mut socket, &who, address.greeting()).await?;
    // It may refuse that. Then only the input of a portal does not come.
    say(&mut socket, "NEGOTIATE_UNIX_FD\r\n", b"").await?;
    socket.write_all(b"BEGIN\r\n").await.map_err(|_| NO_BUS)?;
    let (from, to) = socket.into_split();
    let mut connection = Connection {
        from,
        to: Rc::new(Mutex::new(to)),
        name: String::new(),
        incoming: Incoming::new(LONGEST),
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
async fn say(socket: &mut UnixStream, line: &str, wanted: &[u8]) -> Result<(), Problem> {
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
        io::Result::Ok(answer.starts_with(wanted))
    };
    match timeout(TIMEOUT, answer).await {
        Ok(Ok(true)) => Ok(()),
        _ => Err(NO_BUS),
    }
}

/// If nobody waits for it any more, nothing is lost.
pub async fn next(connection: &mut Connection) -> Result<Message, Problem> {
    let Connection {
        from,
        incoming,
        in_a_row,
        ..
    } = connection;
    loop {
        if let Some(message) = incoming.take()? {
            return Ok(message);
        }
        if *in_a_row == IN_A_ROW {
            *in_a_row = 0;
            tokio::task::yield_now().await;
        }
        let (n, more) = from.recvmsg(incoming.room()?).await.map_err(|_| LOST)?;
        *in_a_row += 1;
        incoming.came(n, more);
        if n == 0 {
            return Err(LOST);
        }
    }
}

pub async fn send(to: &Sender, message: &Message) -> Result<(), Problem> {
    let send = async { to.lock().await.send_message(message).await };
    // Half a message may be out.
    let sent = timeout(TIMEOUT, send).await;
    sent.ok().and_then(Result::ok).ok_or(LOST)
}

#[cfg(test)]
pub mod tests {
    use std::os::fd::{AsFd, OwnedFd};
    use std::path::PathBuf;
    use std::time::Duration;

    use tokio::net::UnixListener;
    use zbus::zvariant::{Endian, Fd, OwnedFd as TheirFd};

    use super::*;
    use crate::bus::{MOST_HANDLES, PIECE, START, Whole};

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
        let address = path.into();
        tokio::join!(connect(&address), bus)
    }

    /// The next one, if nothing else comes with it.
    pub async fn message(bus: &mut UnixStream) -> Message {
        let mut heard = [0; 1024];
        let n = bus.read(&mut heard).await.expect("read");
        let heard = Whole(heard[..n].to_vec(), Vec::new()).read();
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
            assert!(
                connection.incoming.has < sent,
                "{length} {}",
                connection.incoming.has
            );
            assert!(length < LONGEST || connection.incoming.keeps() < 2 * PIECE);
        }
    }

    #[tokio::test]
    async fn the_number_of_the_bus_is_the_one_in_its_address() {
        for (number, is_it) in crate::bus::tests::NUMBERS {
            let folder = tempfile::tempdir().expect("folder");
            let path = folder
                .path()
                .join("bus")
                .into_os_string()
                .into_encoded_bytes();
            let address = Address::new(path, number);
            let listener = UnixListener::bind(address.path()).expect("bind");
            let bus = async {
                let (mut bus, _) = listener.accept().await.expect("accept");
                bus.write_all(b"OK 12ab\r\n").await.expect("write");
                bus.shutdown().await.expect("no more");
                let mut heard = String::new();
                bus.read_to_string(&mut heard).await.expect("read");
                heard
            };
            let (_, heard) = tokio::join!(connect(&address), bus);
            assert_eq!(heard.contains("NEGOTIATE"), is_it, "{number:?}");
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
                let address = path.into();
                let both = async { tokio::join!(connect(&address), bus) };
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
        let nobody = connect(&PathBuf::from("/nobody/is/here").into()).await;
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
