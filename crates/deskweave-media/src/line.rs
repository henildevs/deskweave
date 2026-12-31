// SPDX-License-Identifier: GPL-3.0-only

//! The private line to the service: our standard input, and on Windows the standard output for what we say. One line of
//! JSON for each message (`deskweave_core::screen_line`). The UDP socket comes the same way.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, UdpSocket};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use deskweave_core::screen_line::{FromMedia, MAX_LINE, TIME_TO_LEAVE, ToMedia};
use serde_json::Value;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use crate::end::End;

/// So long the session has for its goodbye.
const LEAVES: Duration = Duration::from_millis(500);
/// And so long the word may take that says the end in its place. Nobody may read the line any more.
const LAST_WORD: Duration = Duration::from_millis(100);
/// So long the desktop has to answer, once it has the token of an earlier yes, also when the look is over meanwhile. From
/// then until its answer, which may bring a new one, that token is worth nothing: if the session ended before, the desktop would
/// ask again the next time. It takes about 10 ms, and up to 0.2 s on a computer that is far too busy.
pub const ANSWERS: Duration = Duration::from_millis(400);
// The token of the answer has to be on the line before we leave, and we leave before the service kills us.
const _: () = assert!(ANSWERS.as_millis() < LEAVES.as_millis());
const _: () = assert!(LEAVES.as_millis() + LAST_WORD.as_millis() < TIME_TO_LEAVE.as_millis());

/// The other end, as the services told each other.
#[derive(Debug)]
pub struct Peer {
    pub address: SocketAddr,
    pub key: Vec<u8>,
}

/// What the service says after its first line.
pub type Orders = UnboundedReceiver<Result<Peer, End>>;

pub struct Ears(BufReader<File>);

/// Every thread may speak, until one of them has said the end.
pub struct Mouth(Mutex<Option<File>>);

#[cfg(unix)]
pub fn open() -> io::Result<(Ears, Mouth)> {
    use std::os::fd::AsFd;
    let line = io::stdin().as_fd().try_clone_to_owned()?;
    let mouth = Mouth(Mutex::new(Some(line.try_clone()?.into())));
    Ok((Ears(BufReader::new(line.into())), mouth))
}

#[cfg(windows)]
pub fn open() -> io::Result<(Ears, Mouth)> {
    use std::os::windows::io::AsHandle;
    let from = io::stdin().as_handle().try_clone_to_owned()?;
    let to = io::stdout().as_handle().try_clone_to_owned()?;
    Ok((
        Ears(BufReader::new(from.into())),
        Mouth(Mutex::new(Some(to.into()))),
    ))
}

impl Mouth {
    /// If nobody listens any more, our ears know it, too.
    pub fn say(&self, what: &FromMedia) {
        let mut line = serde_json::to_vec(what).expect("only text");
        line.push(b'\n');
        let mut to = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(to) = to.as_mut() {
            let _ = to.write_all(&line);
        }
        if matches!(what, FromMedia::Ended { .. }) {
            *to = None;
        }
    }

    pub fn say_end(&self, end: End) {
        let why = end.word().to_owned();
        self.say(&FromMedia::Ended { why });
    }
}

#[cfg(test)]
impl Mouth {
    /// Says it to a file.
    pub fn to(file: File) -> Self {
        Self(Mutex::new(Some(file)))
    }
}

impl Ears {
    pub fn next(&mut self) -> Result<ToMedia, End> {
        let mut line = Vec::new();
        let mut limited = (&mut self.0).take(MAX_LINE as u64 + 1);
        match limited.read_until(b'\n', &mut line) {
            Ok(1..) if line.ends_with(b"\n") => {
                serde_json::from_slice(&line).map_err(|_| End::Broken)
            }
            Ok(1..) if line.len() > MAX_LINE => Err(End::Broken),
            // The service is gone.
            _ => Err(End::Stopped),
        }
    }

    fn order(&mut self) -> Result<Peer, End> {
        match self.next()? {
            ToMedia::Peer {
                address,
                port,
                key,
                version,
            } => Ok(Peer {
                address: SocketAddr::new(address, port),
                key: from_base64(&key).ok_or(End::Broken)?,
            })
            // There is only version 1, so nobody can know less.
            .and_then(|peer| (version > 0).then_some(peer).ok_or(End::Version)),
            ToMedia::Stop => Err(End::Stopped),
            ToMedia::Show { .. } | ToMedia::View { .. } => Err(End::Broken),
        }
    }

    /// In a thread of its own, so that it still hears the service when everything else here hangs. After the last order
    /// the whole program ends, whatever it does. If it has not even begun, nobody has said why, so that is done here.
    pub fn listen(mut self, mouth: &'static Mouth) -> Orders {
        let (tell, orders) = unbounded_channel();
        thread::spawn(move || {
            let end = loop {
                let order = self.order();
                let end = order.as_ref().err().copied();
                if tell.send(order).is_err() || end.is_some() {
                    break end.unwrap_or(End::Broken);
                }
            };
            // Not before: what the session still has to say counts, too, and after the end nothing is said.
            thread::sleep(LEAVES);
            thread::spawn(move || {
                mouth.say_end(end);
                std::process::exit(0);
            });
            thread::sleep(LAST_WORD);
            std::process::exit(0);
        });
        orders
    }
}

/// The socket that the service opened for us. A firewall asks for the program that opened it, so only once.
#[cfg(unix)]
pub fn socket(place: &Value) -> io::Result<UdpSocket> {
    use std::os::fd::AsFd;
    if *place != 1 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(io::stdout().as_fd().try_clone_to_owned()?.into())
}

/// Windows gave the service a description of the socket that counts for our process only.
#[cfg(windows)]
pub fn socket(place: &Value) -> io::Result<UdpSocket> {
    use std::os::windows::io::FromRawSocket;
    use windows_sys::Win32::Networking::WinSock::{
        FROM_PROTOCOL_INFO, INVALID_SOCKET, WSA_FLAG_NO_HANDLE_INHERIT, WSA_FLAG_OVERLAPPED,
        WSAPROTOCOL_INFOW, WSASocketW,
    };
    let bytes = place.as_str().and_then(from_base64);
    let bytes = bytes.filter(|bytes| bytes.len() == size_of::<WSAPROTOCOL_INFOW>());
    let bytes = bytes.ok_or(io::ErrorKind::InvalidInput)?;
    // The first use of the network in a process has to go through the standard library, which starts it.
    drop(UdpSocket::bind("127.0.0.1:0"));
    // SAFETY: It has the size, and every pattern of bits is one of its values.
    let info: WSAPROTOCOL_INFOW =
        unsafe { bytes.as_ptr().cast::<WSAPROTOCOL_INFOW>().read_unaligned() };
    let any = FROM_PROTOCOL_INFO;
    let flags = WSA_FLAG_OVERLAPPED | WSA_FLAG_NO_HANDLE_INHERIT;
    // SAFETY: `info` lives until the call returns, and the new socket is ours alone.
    unsafe {
        match WSASocketW(any, any, any, &raw const info, 0, flags) {
            INVALID_SOCKET => Err(io::Error::last_os_error()),
            socket => Ok(UdpSocket::from_raw_socket(socket as _)),
        }
    }
}

pub fn from_base64(text: &str) -> Option<Vec<u8>> {
    let digits = text.trim_end_matches('=');
    if !text.len().is_multiple_of(4) || text.len() - digits.len() > 2 {
        return None;
    }
    let mut bytes = Vec::with_capacity(text.len() / 4 * 3);
    let (mut bits, mut count) = (0u32, 0);
    for digit in digits.bytes() {
        let value = match digit {
            b'A'..=b'Z' => digit - b'A',
            b'a'..=b'z' => digit - b'a' + 26,
            b'0'..=b'9' => digit - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = bits << 6 | u32::from(value);
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
        }
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use std::io::Seek;

    use deskweave_core::screen_line::base64;

    use super::*;

    #[test]
    fn the_end_is_the_last_word() {
        let mut file = tempfile::tempfile().expect("a file");
        let mouth = Mouth::to(file.try_clone().expect("the same file"));
        mouth.say(&FromMedia::Connected);
        mouth.say_end(End::Broken);
        mouth.say_end(End::Stopped);
        mouth.say(&FromMedia::Steady);
        file.rewind().expect("a file");
        let said = io::read_to_string(file).expect("text");
        let said: Vec<_> = said
            .lines()
            .map(|line| FromMedia::read(line.as_bytes()))
            .collect();
        let why = End::Broken.word().to_owned();
        assert_eq!(
            said,
            [Some(FromMedia::Connected), Some(FromMedia::Ended { why })]
        );
    }

    #[test]
    fn base64_comes_back() {
        for length in 0..20u8 {
            let bytes: Vec<_> = (0..length).map(|n| n.wrapping_mul(77) ^ 0xf3).collect();
            assert_eq!(from_base64(&base64(&bytes)), Some(bytes));
        }
        for wrong in ["A", "AAA", "A===", "AA?=", "=AAA", "AA=A"] {
            assert_eq!(from_base64(wrong), None, "{wrong}");
        }
    }
}
