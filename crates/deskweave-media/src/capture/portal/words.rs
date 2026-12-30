// SPDX-License-Identifier: GPL-3.0-only

//! What the two processes say to each other. The one with the pictures says what is wanted, and later one byte when the
//! desktop may ask. All words go the other way: a head of a fixed length, and then a text. By hand, as they are few, and
//! the messages of the bus would need 36 KB more.

use std::fs::File;
use std::io::{self, Read, Write as _};
use std::os::fd::{AsFd as _, OwnedFd};

use deskweave_core::portal::text;
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use zbus::connection::socket::{ReadHalf as _, WriteHalf as _};

use super::Logical;
use crate::capture::{End, NotOpen, Told};

/// What it is, three numbers, and how long the text is.
const HEAD: usize = 15;
/// More is no token.
pub const LONGEST_TOKEN: usize = 4096;

/// What the process with the pictures hears.
pub enum Word {
    Told(Told),
    /// The number of the pictures at PipeWire. The way there comes with it.
    Begun(u32, Logical),
    Refused(NotOpen),
}

impl Word {
    fn write(self) -> Vec<u8> {
        let mut numbers = [0; 3];
        let (kind, text) = match self {
            Self::Told(Told::Asks(asks)) => (u8::from(asks), String::new()),
            Self::Told(Told::Token(token)) => (2, token),
            Self::Told(Told::Ended(End::Stopped)) => (3, String::new()),
            Self::Told(Told::Ended(End::Locked)) => (4, String::new()),
            Self::Told(Told::Ended(End::Gone)) => (5, String::new()),
            Self::Told(Told::Ended(End::Broken(why))) => (6, why),
            Self::Refused(NotOpen::SaidNo) => (7, String::new()),
            Self::Refused(NotOpen::Locked) => (8, String::new()),
            Self::Refused(NotOpen::NotThere(why)) => (9, why),
            Self::Begun(node, logical) => {
                let (width, height) = logical.unwrap_or_default();
                numbers = [node, width as u32, height as u32];
                (10, String::new())
            }
        };
        // Nothing here is longer: a token has its own limit, and the rest is for the log.
        let text = &text.as_bytes()[..text.len().min(usize::from(u16::MAX))];
        let mut all = vec![kind];
        all.extend(numbers.iter().flat_map(|number| number.to_le_bytes()));
        all.extend((text.len() as u16).to_le_bytes());
        all.extend(text);
        all
    }

    /// The first word in it, and how long that is. `None`: it is not here as a whole.
    fn read(all: &[u8]) -> Option<Result<(Self, usize), String>> {
        let (head, rest) = all.split_first_chunk::<HEAD>()?;
        let long = usize::from(u16::from_le_bytes([head[13], head[14]]));
        let text = rest.get(..long)?;
        let number = |at: usize| u32::from_le_bytes([0, 1, 2, 3].map(|i| head[at + i]));
        let text = || String::from_utf8_lossy(text).into_owned();
        let word = match head[0] {
            asks @ 0..=1 => Self::Told(Told::Asks(asks == 1)),
            2 => Self::Told(Told::Token(text())),
            3 => Self::Told(Told::Ended(End::Stopped)),
            4 => Self::Told(Told::Ended(End::Locked)),
            5 => Self::Told(Told::Ended(End::Gone)),
            6 => Self::Told(Told::Ended(End::Broken(text()))),
            7 => Self::Refused(NotOpen::SaidNo),
            8 => Self::Refused(NotOpen::Locked),
            9 => Self::Refused(NotOpen::NotThere(text())),
            10 => {
                let logical = (number(5) as i32, number(9) as i32);
                Self::Begun(number(1), (logical != (0, 0)).then_some(logical))
            }
            _ => return Some(Err("a word that nobody knows".into())),
        };
        Some(Ok((word, HEAD + long)))
    }
}

/// For the process that asks. It never waits: the words are few and short, and the socket has room for all of them.
pub fn say(mut to: &File, word: Word) {
    // If nobody hears it, the end of the socket says so, too.
    let _ = to.write_all(&word.write());
}

/// The word that has the way to PipeWire with it.
pub async fn hand_over(to: &mut OwnedWriteHalf, word: Word, file: &OwnedFd) -> io::Result<()> {
    let all = word.write();
    let n = to.sendmsg(&all, &[file.as_fd()]).await?;
    if n == all.len() {
        Ok(())
    } else {
        Err(io::ErrorKind::WriteZero.into())
    }
}

/// What the process that asks has to know: whether a yes counts from now on, and the token of an earlier one.
pub fn wish(always: bool, token: Option<&str>) -> Vec<u8> {
    let token = token.filter(|token| token.len() <= LONGEST_TOKEN);
    let token = token.unwrap_or_default().as_bytes();
    let mut all = vec![u8::from(always)];
    all.extend((token.len() as u16).to_le_bytes());
    all.extend(token);
    all
}

/// Refuses everything else.
pub fn read_wish(from: &mut impl Read) -> io::Result<(bool, Option<String>)> {
    let bad = || io::Error::from(io::ErrorKind::InvalidData);
    let mut head = [0; 3];
    from.read_exact(&mut head)?;
    let long = usize::from(u16::from_le_bytes([head[1], head[2]]));
    if head[0] > 1 || long > LONGEST_TOKEN {
        return Err(bad());
    }
    let mut token = vec![0; long];
    from.read_exact(&mut token)?;
    let token = String::from_utf8(token).map_err(|_| bad())?;
    Ok((head[0] == 1, (long > 0).then_some(token)))
}

/// The other end, for the process with the pictures.
pub struct Asks {
    from: OwnedReadHalf,
    pub to: OwnedWriteHalf,
    /// What has come of the next words. Who waits for one may stop to wait.
    part: Vec<u8>,
    file: Option<OwnedFd>,
}

impl Asks {
    pub fn over(socket: UnixStream) -> Self {
        let (from, to) = socket.into_split();
        Self {
            from,
            to,
            part: Vec::new(),
            file: None,
        }
    }

    pub async fn hear(&mut self) -> Result<Word, String> {
        loop {
            if let Some(word) = Word::read(&self.part) {
                let (word, long) = word?;
                self.part.drain(..long);
                return Ok(word);
            }
            let mut new = [0; 1024];
            let (n, files) = self.from.recvmsg(&mut new).await.map_err(text)?;
            if n == 0 {
                return Err("the part that asks has gone".into());
            }
            self.part.extend(&new[..n]);
            self.file = files.into_iter().next().or(self.file.take());
        }
    }

    /// The way to PipeWire, once [`Word::Begun`] is here.
    pub fn file(&mut self) -> Result<OwnedFd, String> {
        self.file.take().ok_or_else(|| "no way to PipeWire".into())
    }
}
