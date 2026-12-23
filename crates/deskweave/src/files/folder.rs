// SPDX-License-Identifier: GPL-3.0-only

//! The payload of a whole folder: a row of records (`docs/protocol.md`). Only the format, no disk and
//! no network. What is read comes from another computer, so nothing in it is trusted.

use std::error::Error;
use std::fmt;
use std::io::{self, ErrorKind};

/// Folders in each other, below the chosen one.
pub const MAX_DEPTH: usize = 32;
pub const MAX_ENTRIES: u64 = 1_000_000;
/// All files together.
pub const MAX_BYTES: u64 = 16 << 40;
const MAX_NAME: usize = 1024;
/// Kind, length of the name, name, size, time.
pub const MAX_RECORD: usize = 1 + 2 + MAX_NAME + 8 + 8;

/// One of the limits above, or a path that is too long. On both sides.
#[derive(Debug)]
pub struct TooBig;

impl TooBig {
    pub fn is(e: &io::Error) -> bool {
        e.get_ref().is_some_and(|e| e.is::<Self>())
    }
}

impl fmt::Display for TooBig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the folder is too big. There may be {MAX_ENTRIES} items, {MAX_DEPTH} folders in each \
             other and 16 TiB, and no path may be too long"
        )
    }
}

impl Error for TooBig {}

pub fn too_big() -> io::Error {
    io::Error::other(TooBig)
}

fn broken() -> io::Error {
    io::Error::new(ErrorKind::InvalidData, "what came is not a folder")
}

fn put_name(to: &mut Vec<u8>, kind: u8, name: &str) {
    // Longer only on a strange disk, and the other side cuts it further.
    let name = &name[..name.floor_char_boundary(MAX_NAME)];
    to.push(kind);
    to.extend((name.len() as u16).to_le_bytes());
    to.extend(name.as_bytes());
}

/// `size` bytes have to follow. `time` is in ms, 0 if it is not known.
pub fn put_file(to: &mut Vec<u8>, name: &str, size: u64, time: i64) {
    put_name(to, b'F', name);
    to.extend(size.to_le_bytes());
    to.extend(time.to_le_bytes());
}

/// What follows is in this folder.
pub fn put_folder(to: &mut Vec<u8>, name: &str) {
    put_name(to, b'D', name);
}

pub fn put_up(to: &mut Vec<u8>) {
    to.push(b'U');
}

pub fn put_end(to: &mut Vec<u8>) {
    to.push(b'E');
}

#[derive(Debug, PartialEq, Eq)]
pub enum Record<'a> {
    File { name: String, size: u64, time: i64 },
    Bytes(&'a [u8]),
    Folder(String),
    Up,
    End,
}

/// Takes the stream apart, in pieces of any length.
#[derive(Default)]
pub struct Reader {
    /// The beginning of a record whose rest did not come yet.
    head: Vec<u8>,
    /// Of the file that comes now.
    left: u64,
    depth: usize,
    has_ended: bool,
}

impl Reader {
    /// The next record, which is taken away from `input`. `None`: its rest is not there yet.
    pub fn next<'a>(&mut self, input: &mut &'a [u8]) -> io::Result<Option<Record<'a>>> {
        if input.is_empty() {
            return Ok(None);
        }
        if self.has_ended {
            return Err(broken());
        }
        if self.left > 0 {
            let len = usize::try_from(self.left).map_or(input.len(), |left| left.min(input.len()));
            let bytes = input.split_off(..len).unwrap_or_default();
            self.left -= len as u64;
            return Ok(Some(Record::Bytes(bytes)));
        }
        loop {
            let missing = record_len(&self.head)? - self.head.len();
            if missing == 0 {
                break;
            }
            if input.is_empty() {
                return Ok(None);
            }
            let some = input.split_off(..missing.min(input.len()));
            self.head.extend(some.unwrap_or_default());
        }
        let record = self.record()?;
        self.head.clear();
        Ok(Some(record))
    }

    /// The complete one in `head`.
    fn record(&mut self) -> io::Result<Record<'static>> {
        let name = |bytes: Option<&[u8]>| {
            let name = std::str::from_utf8(bytes.unwrap_or_default()).map_err(|_| broken())?;
            let is_bad = matches!(name, "" | "." | "..") || name.contains(['/', '\0']);
            if is_bad {
                return Err(broken());
            }
            Ok(name.to_owned())
        };
        match self.head[0] {
            b'F' => {
                let (rest, time) = self.head.split_last_chunk().ok_or_else(broken)?;
                let (rest, size) = rest.split_last_chunk().ok_or_else(broken)?;
                let name = name(rest.get(3..))?;
                self.left = u64::from_le_bytes(*size);
                Ok(Record::File {
                    name,
                    size: self.left,
                    time: i64::from_le_bytes(*time),
                })
            }
            b'D' => {
                let name = name(self.head.get(3..))?;
                if self.depth == MAX_DEPTH {
                    return Err(too_big());
                }
                self.depth += 1;
                Ok(Record::Folder(name))
            }
            b'U' if self.depth > 0 => {
                self.depth -= 1;
                Ok(Record::Up)
            }
            b'E' if self.depth == 0 => {
                self.has_ended = true;
                Ok(Record::End)
            }
            _ => Err(broken()),
        }
    }

    /// Whether more bytes of a file have to come.
    pub fn is_in_file(&self) -> bool {
        self.left > 0
    }

    pub fn has_ended(&self) -> bool {
        self.has_ended
    }
}

/// How long the record is, as far as its beginning says that. More than `head` has, if that is not
/// all of it.
fn record_len(head: &[u8]) -> io::Result<usize> {
    let numbers = match head {
        [] | [b'U' | b'E', ..] => return Ok(1),
        [b'F', ..] => 16,
        [b'D', ..] => 0,
        _ => return Err(broken()),
    };
    let [_, low, high, ..] = *head else {
        return Ok(3);
    };
    match usize::from(u16::from_le_bytes([low, high])) {
        name @ 1..=MAX_NAME => Ok(3 + name + numbers),
        _ => Err(broken()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All records in pieces of this length, those of a file's content put together.
    fn read(stream: &[u8], piece: usize) -> io::Result<(Vec<String>, bool)> {
        let (mut reader, mut all) = (Reader::default(), Vec::<String>::new());
        for mut input in stream.chunks(piece) {
            while let Some(record) = reader.next(&mut input)? {
                match (record, all.last_mut()) {
                    (Record::Bytes(bytes), Some(last)) => {
                        last.push_str(&String::from_utf8_lossy(bytes))
                    }
                    (record, _) => all.push(format!("{record:?} ")),
                }
            }
            assert!(input.is_empty());
        }
        Ok((all, reader.has_ended() && !reader.is_in_file()))
    }

    fn a_folder() -> Vec<u8> {
        let mut stream = Vec::new();
        put_file(&mut stream, ".git", 5, -7);
        stream.extend(b"UEUE\0");
        put_folder(&mut stream, "\u{fc}ber");
        put_file(&mut stream, "empty", 0, i64::MAX);
        put_folder(&mut stream, "x");
        put_up(&mut stream);
        put_up(&mut stream);
        put_file(&mut stream, &"n".repeat(MAX_NAME), 3, 0);
        stream.extend(b"abc");
        put_end(&mut stream);
        stream
    }

    #[test]
    fn a_folder_there_and_back() {
        let long = "n".repeat(MAX_NAME);
        let expected = [
            "File { name: \".git\", size: 5, time: -7 } UEUE\0",
            "Folder(\"\u{fc}ber\") ",
            &format!("File {{ name: \"empty\", size: 0, time: {} }} ", i64::MAX),
            "Folder(\"x\") ",
            "Up ",
            "Up ",
            &format!("File {{ name: {long:?}, size: 3, time: 0 }} abc"),
            "End ",
        ];
        let stream = a_folder();
        for piece in [1, 2, 7, 1000, 256 * 1024] {
            let (all, is_whole) = read(&stream, piece).expect("a folder");
            assert_eq!(all, expected, "{piece}");
            assert!(is_whole);
        }
        for cut in 0..stream.len() {
            let (_, is_whole) = read(&stream[..cut], 100).expect("no error, only not complete");
            assert!(!is_whole, "{cut}");
        }
        let after = [&stream[..], b"U"].concat();
        assert!(read(&after, after.len()).is_err() && read(&after, 1).is_err());
    }

    #[test]
    fn what_is_not_allowed() {
        let folder = |name: &[u8]| [b"D", &(name.len() as u16).to_le_bytes()[..], name].concat();
        let long = "x".repeat(MAX_NAME);
        for good in ["a", "...", " ", "a\\b", &long] {
            assert!(read(&folder(good.as_bytes()), 1).is_ok(), "{good}");
        }
        for bad in ["", ".", "..", "/", "a/b", "../a", "a\0", &(long + "x")] {
            let mut file = folder(bad.as_bytes());
            file[0] = b'F';
            file.extend([0; 16]);
            assert!(read(&folder(bad.as_bytes()), 1).is_err(), "{bad}");
            assert!(read(&file, 1).is_err(), "{bad}");
        }
        for bad in [&folder(b"\xff")[..], b"U", b"X", b"\0", b"f", b"D\x01\0aE"] {
            let e = read(bad, 1).expect_err("not allowed");
            assert_eq!(e.kind(), ErrorKind::InvalidData, "{bad:?}");
        }
    }

    #[test]
    fn folders_in_each_other_have_a_limit() {
        let deep = |depth: usize| b"D\x01\0a".repeat(depth);
        assert!(read(&deep(MAX_DEPTH), 100).is_ok());
        assert!(TooBig::is(
            &read(&deep(MAX_DEPTH + 1), 100).expect_err("too deep")
        ));
        // Beside each other they are fine.
        assert!(read(&b"D\x01\0aU".repeat(100), 100).is_ok());
    }

    #[test]
    fn a_name_that_is_too_long_is_cut_between_letters() {
        let mut stream = Vec::new();
        put_folder(&mut stream, &format!("x{}", "\u{fc}".repeat(MAX_NAME)));
        let (all, _) = read(&stream, 1000).expect("a name");
        assert_eq!(all[0].matches('\u{fc}').count(), (MAX_NAME - 1) / 2);
    }

    /// Random bytes, and a good stream with random changes. It ends, and never panics.
    #[test]
    fn nonsense_does_no_harm() {
        let mut number = 1_u64;
        let mut random = || {
            number = number
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            (number >> 33) as usize
        };
        for _ in 0..20_000 {
            let mut stream = a_folder();
            for _ in 0..random() % 4 {
                let at = random() % stream.len();
                stream[at] = random() as u8;
            }
            let _ = read(&stream, 1 + random() % 50);
            let kinds = *b"FDUE\x01\0\xff";
            let nonsense: Vec<u8> = (0..60).map(|_| kinds[random() % 7]).collect();
            let _ = read(&nonsense, 1 + random() % 50);
        }
    }
}
