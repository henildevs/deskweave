// SPDX-License-Identifier: GPL-3.0-only

//! What every connection to a bus of D-Bus needs, and nothing that waits: where the bus is, and how messages are cut out of
//! what arrives. `dbus` waits for it as the service does, `dbus_thread` as the app does.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io::{self, Cursor};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use zbus::Message;
use zbus::connection::socket::ReadHalf;
use zbus::export::async_trait::async_trait;
use zbus::export::serde::Serialize;
use zbus::message::Builder;
use zbus::zvariant::serialized::Context as Order;
use zbus::zvariant::{DynamicType, NATIVE_ENDIAN, OwnedValue, Value, to_writer};

pub const BUS_NAME: &str = "org.freedesktop.DBus";
pub const TIMEOUT: Duration = Duration::from_secs(3);

/// A text for the user. It never holds a text of D-Bus, which can quote what we sent.
pub type Problem = &'static str;
pub const NO_BUS: Problem = "there is no session bus";
pub const LOST: Problem = "the connection to the session bus was lost";
pub(crate) const NOT_OURS: Problem = concat!(
    "the session bus is at an address that ",
    crate::name!(),
    " cannot use"
);

/// The part of each message that says how long it is.
pub(crate) const START: usize = 16;
/// Far more than anything that we ask for. Any program can send us a longer one. We throw it away: without the connection the
/// input of a portal would end.
pub(crate) const LONGEST: usize = 1024 * 1024;
/// The bus allows no longer one.
pub const LONGEST_OF_ALL: usize = 128 * 1024 * 1024;
/// A desktop sends one, for the input. A message with more is thrown away, too.
pub(crate) const MOST_HANDLES: usize = 16;
/// The most that is read at once.
pub(crate) const PIECE: usize = 8 * 1024;
/// An answer while we introduce ourselves.
pub(crate) const LONGEST_LINE: usize = 512;

/// Where a bus is, and how it greets us: the start of its first line. That has the number of the bus, if the address has one.
#[derive(Debug, PartialEq)]
pub struct Address {
    /// The path, and then the greeting. One piece of memory keeps the service small.
    text: Vec<u8>,
    path: usize,
}

impl Address {
    pub(crate) fn new(mut text: Vec<u8>, number: Option<&[u8]>) -> Self {
        let path = text.len();
        text.extend(b"OK ");
        if let Some(number) = number {
            text.extend(number);
            text.extend(b"\r\n");
        }
        Self { text, path }
    }

    pub(crate) fn path(&self) -> &Path {
        OsStr::from_bytes(&self.text[..self.path]).as_ref()
    }

    pub(crate) fn greeting(&self) -> &[u8] {
        &self.text[self.path..]
    }
}

/// Without a number.
impl From<PathBuf> for Address {
    fn from(path: PathBuf) -> Self {
        Self::new(path.into_os_string().into_vec(), None)
    }
}

/// The session bus, if it is a Unix socket.
pub fn bus_address() -> Result<Address, Problem> {
    address_in(|name| std::env::var_os(name))
}

fn address_in(environment: impl Fn(&str) -> Option<OsString>) -> Result<Address, Problem> {
    if let Some(addresses) = environment("DBUS_SESSION_BUS_ADDRESS") {
        return match addresses.is_empty() {
            true => Err(NO_BUS),
            false => find(addresses.as_bytes()),
        };
    }
    let folder = environment("XDG_RUNTIME_DIR").map(PathBuf::from);
    let folder = folder.or_else(|| Some(format!("/run/user/{}", this_user().ok()?).into()));
    Ok(folder.ok_or(NO_BUS)?.join("bus").into())
}

/// The first of these addresses that is there.
fn find(addresses: &[u8]) -> Result<Address, Problem> {
    let mut known = addresses.split(|b| *b == b';').filter_map(socket);
    let first = known.next().ok_or(NOT_OURS)?;
    let is_there = |it: &Address| it.text[0] == 0 || it.path().exists();
    if is_there(&first) {
        return Ok(first);
    }
    Ok(known.find(is_there).unwrap_or(first))
}

/// `unix:path=...` or `unix:abstract=...`, and `guid=...` is the number.
fn socket(address: &[u8]) -> Option<Address> {
    let parts = address.strip_prefix(b"unix:")?.split(|b| *b == b',');
    let path = parts.clone().find_map(|part| {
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
    let number = parts.clone().find_map(|part| part.strip_prefix(b"guid="));
    (!path.is_empty()).then(|| Address::new(path, number))
}

pub(crate) fn this_user() -> io::Result<u32> {
    Ok(std::fs::metadata("/proc/self")?.uid())
}

pub const PORTAL: &str = "org.freedesktop.portal.Desktop";
pub const PATH: &str = "/org/freedesktop/portal/desktop";
pub type Options<'a> = HashMap<&'a str, Value<'a>>;
pub type Results = HashMap<String, OwnedValue>;

/// What has arrived of the next message. Who waits for the rest may stop to wait.
pub(crate) struct Incoming {
    /// A longer one is thrown away.
    longest: usize,
    part: Vec<u8>,
    /// How much of it has arrived. That can be more than we keep.
    pub(crate) has: usize,
    handles: Vec<OwnedFd>,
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

impl Incoming {
    pub(crate) fn new(longest: usize) -> Self {
        Self {
            longest,
            part: Vec::new(),
            has: 0,
            handles: Vec::new(),
        }
    }

    /// The next message, if it is here as a whole.
    pub(crate) fn take(&mut self) -> Result<Option<Message>, Problem> {
        let (head, whole) = self.lengths()?;
        if self.has < START || self.has != whole {
            return Ok(None);
        }
        let is_too_much = self.is_too_much(whole);
        self.has = 0;
        let mut message = Whole(
            std::mem::take(&mut self.part),
            std::mem::take(&mut self.handles),
        );
        let message = match is_too_much {
            // Its head alone is longer than anything we wait for.
            true if head > self.longest => None,
            true => {
                message.0.truncate(head);
                // No body.
                message.0[4..8].fill(0);
                message.read().ok().as_ref().and_then(refusal)
            }
            false => message.read().ok(),
        };
        if message.is_none() {
            log::debug!("a message from the session bus was thrown away");
        }
        Ok(message)
    }

    /// Where the next piece goes. Only after [`Self::take`].
    pub(crate) fn room(&mut self) -> Result<&mut [u8], Problem> {
        let (head, whole) = self.lengths()?;
        // What is too much goes over itself behind the head, and that says whose answer it is.
        let kept = match self.is_too_much(whole) {
            true if head > self.longest => START,
            true => head,
            false => whole,
        };
        let at = kept.min(self.has);
        let left = if at < kept { kept } else { whole } - self.has;
        self.part.resize(at + left.min(PIECE), 0);
        Ok(&mut self.part[at..])
    }

    /// So much of it was filled.
    pub(crate) fn came(&mut self, n: usize, handles: Vec<OwnedFd>) {
        self.has += n;
        self.handles.extend(handles);
        self.handles.truncate(MOST_HANDLES + 1);
    }

    #[cfg(all(test, feature = "dbus"))]
    pub(crate) fn keeps(&self) -> usize {
        self.part.len()
    }

    fn lengths(&self) -> Result<(usize, usize), Problem> {
        let start = self.part.first_chunk().filter(|_| self.has >= START);
        start.map_or(Some((START, START)), length).ok_or(LOST)
    }

    fn is_too_much(&self, whole: usize) -> bool {
        whole > self.longest || self.handles.len() > MOST_HANDLES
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
pub(crate) struct Whole(pub(crate) Vec<u8>, pub(crate) Vec<OwnedFd>);

impl Whole {
    /// All of it is here, so nothing waits.
    pub(crate) fn read(mut self) -> zbus::Result<Message> {
        let nothing = (&mut Vec::new(), &mut Vec::new());
        let mut read = pin!(self.receive_message(0, nothing.0, nothing.1));
        match read.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(message) => message,
            Poll::Pending => Err(zbus::Error::InvalidReply),
        }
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

pub fn to_bus(method: &str, body: &(impl Serialize + DynamicType)) -> zbus::Result<Message> {
    // The bus of the system refuses a call without the interface.
    build(
        start(BUS_NAME, "/org/freedesktop/DBus", BUS_NAME, method),
        body,
    )
}

pub fn call(
    to: &str,
    path: &str,
    interface: &str,
    method: &str,
    body: &(impl Serialize + DynamicType),
) -> Message {
    let call = build(start(to, path, interface, method), body);
    call.expect("the names are right, and it is short")
}

pub fn start<'a>(
    to: &'a str,
    path: &'a str,
    interface: &'a str,
    method: &'a str,
) -> zbus::Result<Builder<'a>> {
    let message = Message::method_call(path, method)?;
    message.destination(to)?.interface(interface)
}

/// The same message as of [`Builder::build`], with less program: only what packs the body is there for each type of body.
/// A message is always in the order of this computer.
pub fn build(
    message: zbus::Result<Builder<'_>>,
    body: &(impl Serialize + DynamicType),
) -> zbus::Result<Message> {
    let (message, mut bytes) = (message?.endian(NATIVE_ENDIAN), Vec::new());
    let order = Order::new_dbus(NATIVE_ENDIAN, 0);
    // SAFETY: The handles go into the same message as the bytes.
    let written = unsafe { to_writer(&mut Cursor::new(&mut bytes), order, body) }?;
    // SAFETY: These are the bytes of a body with this signature, in the order of the message, and its handles.
    unsafe { message.build_raw_body(&bytes, body.signature(), written.into_fds()) }
}

pub fn serial(message: &Message) -> u32 {
    message.primary_header().serial_num().get()
}

pub fn is_from(message: &Message, name: &str) -> bool {
    message
        .header()
        .sender()
        .is_some_and(|s| s.as_str() == name)
}

/// Whether this is the reply to the call with this number, and the name of the error if it is one. `to`: who was called. If that is the bus or one
/// program, nobody else can answer, and the bus itself answers for a program that is gone.
pub fn reply_to(call: u32, to: Option<&str>, reply: &Message) -> Option<Result<(), String>> {
    if to.is_some_and(|to| !is_from(reply, to) && !is_from(reply, BUS_NAME)) {
        return None;
    }
    let header = reply.header();
    (header.reply_serial().map(std::num::NonZero::get) == Some(call)).then(|| {
        let error = header.error_name().map(ToString::to_string);
        error.map_or(Ok(()), Err)
    })
}

/// If this says that `name` has gone to another program, or to none: who has it now.
pub fn new_owner(message: &Message, name: &str) -> Option<Option<String>> {
    let header = message.header();
    if !is_from(message, BUS_NAME) || header.member()? != "NameOwnerChanged" {
        return None;
    }
    let body = message.body();
    let (of, _, new) = body.deserialize::<(&str, &str, &str)>().ok()?;
    (of == name).then(|| Some(new.to_owned()).filter(|new| !new.is_empty()))
}

/// What a request has brought, if this is the answer to it. `Err`: 1 when the user said no, 2 when it ended in another way.
pub fn response(message: &Message, request: &str) -> Option<Result<Results, u32>> {
    let header = message.header();
    let ours = header.path().is_some_and(|p| p.ends_with(request));
    if !ours || header.member().is_none_or(|m| m != "Response") {
        return None;
    }
    Some(match message.body().deserialize::<(u32, Results)>() {
        Ok((0, results)) => Ok(results),
        Ok((code, _)) => Err(code),
        // It is over, whatever it was.
        Err(_) => Err(2),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Serial apart: each message has its own. The same words for the place of each message.
    fn is_as_the_builder_says(body: &(impl Serialize + DynamicType)) {
        let bytes = |message: zbus::Result<Message>| {
            let message = message.expect("a message");
            let mut bytes = message.data().to_vec();
            bytes[8..12].fill(0);
            (bytes, message.data().fds().len())
        };
        let new = || start("org.a.B", "/a/b", "org.a.C", "Do");
        let theirs = bytes(new().and_then(|message| message.build(body)));
        assert_eq!(bytes(build(new(), body)), theirs, "{}", body.signature());
    }

    #[test]
    fn a_message_is_the_one_of_the_builder() {
        let path = zbus::zvariant::ObjectPath::from_static_str_unchecked("/a/session");
        let inner = Options::from([("most", 7_u32.into()), ("text", "x".into())]);
        let options = Options::from([
            ("handle_token", "weave1".into()),
            ("position", (1_i32, -2_i32, 3_i32, 4_i32).into()),
            ("nested", inner.into()),
        ]);
        let none = Options::new();
        is_as_the_builder_says(&());
        is_as_the_builder_says(&"type='signal'");
        is_as_the_builder_says(&"a rule".to_owned());
        is_as_the_builder_says(&9_u32);
        is_as_the_builder_says(&("org.a.B", 0_u32));
        is_as_the_builder_says(&("org.a.B", "version"));
        is_as_the_builder_says(&(&none,));
        is_as_the_builder_says(&(&options,));
        is_as_the_builder_says(&("", &options));
        is_as_the_builder_says(&(&path, &options));
        is_as_the_builder_says(&(&path, "", &options));
        for barriers in [vec![], vec![&none, &options]] {
            is_as_the_builder_says(&(&path, &options, barriers, 3_u32));
        }
        is_as_the_builder_says(&(vec!["org.a.look", ""],));
        is_as_the_builder_says(&(Vec::<&str>::new(),));
        // A pop-up.
        let (title, actions) = ("Mine".to_owned(), vec!["a0", "Open"]);
        is_as_the_builder_says(&(
            "org.a.B", 7_u32, "", &title, &title, actions, &options, -1_i32,
        ));
        let body = zbus::zvariant::StructureBuilder::new();
        let body = body.add_field("parent").add_field(options);
        is_as_the_builder_says(&body.build().expect("fields"));
        // One with a handle has it, too.
        let file = std::fs::File::open("/dev/null").expect("open");
        is_as_the_builder_says(&(1_u32, zbus::zvariant::Fd::from(&file)));
    }

    #[test]
    fn a_message_is_always_in_the_order_of_this_computer() {
        for order in [zbus::zvariant::LE, zbus::zvariant::BE] {
            let ask = start("org.a.B", "/a/b", "org.a.C", "Do").expect("a call");
            let ask = ask.endian(order).build(&()).expect("a call");
            let answer = build(Message::method_return(&ask.header()), &(7_u32, "x"));
            let body = answer.expect("an answer").body();
            let (number, text) = body.deserialize::<(u32, &str)>().expect("readable");
            assert_eq!((number, text), (7, "x"), "{order:?}");
        }
    }

    /// What an address may say of a bus that says `OK 12ab`, and whether it is that one.
    pub(crate) const NUMBERS: [(Option<&[u8]>, bool); 5] = [
        (None, true),
        (Some(b"12ab"), true),
        (Some(b"12"), false),
        (Some(b"12abc"), false),
        (Some(b""), false),
    ];

    #[test]
    fn the_address_is_read_as_the_specification_says() {
        for (address, path, number) in [
            ("unix:path=/run/user/1/bus", "/run/user/1/bus", ""),
            ("unix:path=/a%20b%2c%3B/bus,guid=12ab", "/a b,;/bus", "12ab"),
            ("unix:guid=12ab,path=/bus", "/bus", "12ab"),
            (
                "unix:abstract=/tmp/dbus-1,guid=12ab",
                "\0/tmp/dbus-1",
                "12ab",
            ),
            (
                "tcp:host=localhost,port=1,guid=1;unix:path=/bus",
                "/bus",
                "",
            ),
            // The first one that is there, or else the first one.
            (
                "unix:path=/none,guid=1;unix:path=/,guid=2;unix:path=/tmp",
                "/",
                "2",
            ),
            ("unix:path=/none,guid=1;unix:abstract=x", "\0x", ""),
            ("unix:path=/none,guid=1;unix:path=/none2", "/none", "1"),
        ] {
            let found = find(address.as_bytes()).expect(address);
            assert_eq!(found.path(), Path::new(path), "{address}");
            let greeting = match number {
                "" => "OK ".to_owned(),
                number => format!("OK {number}\r\n"),
            };
            assert_eq!(found.greeting(), greeting.as_bytes(), "{address}");
        }
        for address in [
            "",
            "autolaunch:",
            "tcp:host=localhost,port=1",
            "unixexec:path=/bin/false",
            "unix:tmpdir=/tmp",
            "unix:path=",
            "unix:guid=12ab",
            "unix:path=/a%2",
            "unix:path=/a%zz",
            "unix:path=/a%\u{e4}",
        ] {
            assert_eq!(find(address.as_bytes()), Err(NOT_OURS), "{address}");
        }
    }

    #[test]
    fn without_an_address_the_bus_is_in_the_folder_of_the_user() {
        let path = |given: &[(&str, &str)]| {
            let found = address_in(|name| {
                let value = given.iter().find(|(known, _)| *known == name);
                value.map(|(_, value)| value.into())
            });
            found.map(|it| it.path().to_owned())
        };
        let address = "DBUS_SESSION_BUS_ADDRESS";
        let folder = ("XDG_RUNTIME_DIR", "/folder");
        assert_eq!(path(&[(address, "unix:path=/a"), folder]), Ok("/a".into()));
        assert_eq!(path(&[(address, ""), folder]), Err(NO_BUS));
        assert_eq!(path(&[folder]), Ok("/folder/bus".into()));
        let user = this_user().expect("user");
        assert_eq!(path(&[]), Ok(format!("/run/user/{user}/bus").into()));
    }
}
