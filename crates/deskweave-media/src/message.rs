// SPDX-License-Identifier: GPL-3.0-only

//! The messages between the two ends: length (4 bytes), kind (1 byte), content, in network order. The length is that of
//! the content. A part of a picture has a stream of its own, all others of one side share one lasting stream.

use crate::tiles::LARGEST_PART;

pub const HEAD: usize = 5;

const PART: u8 = 1;
// 2 is the pointer, from 11c on.
const NOTE: u8 = 3;
const GOT: u8 = 4;
const DRAWN: u8 = 5;
const SEEN: u8 = 6;

/// It breaks a rule, so the session ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Strange;

/// A sentence for the bar of the view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Note {
    /// The desktop or macOS asks the person whose screen it is.
    DesktopAsks,
    /// The network is slow.
    Slow,
    /// The computer is slow.
    Weak,
}

/// From the side whose screen is seen: what comes after the first bytes of a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FromShow {
    /// So many bytes, for the decoder.
    Part(usize),
    /// One byte.
    Note,
}

impl FromShow {
    pub fn read(head: [u8; HEAD]) -> Result<Self, Strange> {
        match split(head) {
            (PART, length @ 1..=LARGEST_PART) => Ok(Self::Part(length)),
            (NOTE, 1) => Ok(Self::Note),
            _ => Err(Strange),
        }
    }
}

impl Note {
    pub fn read(byte: u8) -> Result<Self, Strange> {
        match byte {
            1 => Ok(Self::DesktopAsks),
            2 => Ok(Self::Slow),
            3 => Ok(Self::Weak),
            _ => Err(Strange),
        }
    }
}

/// Before the bytes of a part.
pub fn part_head(length: usize) -> [u8; HEAD] {
    head(PART, length as u32)
}

/// From the side that looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FromView {
    /// This part is here, whole.
    Got(u32),
    /// The view shows this picture.
    Drawn(u32),
    /// Whether anybody can see the view.
    Seen(bool),
}

impl FromView {
    /// The longest content.
    pub const LONGEST: usize = 4;

    pub fn write(self) -> Vec<u8> {
        let (kind, content) = match self {
            Self::Got(number) => (GOT, number.to_be_bytes().to_vec()),
            Self::Drawn(number) => (DRAWN, number.to_be_bytes().to_vec()),
            Self::Seen(is) => (SEEN, vec![is.into()]),
        };
        [&head(kind, content.len() as u32), &content[..]].concat()
    }

    /// How long the content is, from the first bytes.
    pub fn length(head: [u8; HEAD]) -> Result<usize, Strange> {
        match split(head) {
            (GOT | DRAWN, 4) => Ok(4),
            (SEEN, 1) => Ok(1),
            _ => Err(Strange),
        }
    }

    pub fn read(head: [u8; HEAD], content: &[u8]) -> Result<Self, Strange> {
        let number = || {
            let bytes = content.try_into().map_err(|_| Strange)?;
            Ok(u32::from_be_bytes(bytes))
        };
        match (split(head).0, content) {
            (GOT, _) => number().map(Self::Got),
            (DRAWN, _) => number().map(Self::Drawn),
            (SEEN, [is @ 0..=1]) => Ok(Self::Seen(*is == 1)),
            _ => Err(Strange),
        }
    }
}

fn head(kind: u8, length: u32) -> [u8; HEAD] {
    let [a, b, c, d] = length.to_be_bytes();
    [a, b, c, d, kind]
}

fn split([a, b, c, d, kind]: [u8; HEAD]) -> (u8, usize) {
    (kind, u32::from_be_bytes([a, b, c, d]) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_view_says_comes_back() {
        for (said, bytes) in [
            (FromView::Got(258), &[0, 0, 0, 4, 4, 0, 0, 1, 2][..]),
            (FromView::Drawn(7), &[0, 0, 0, 4, 5, 0, 0, 0, 7]),
            (FromView::Seen(true), &[0, 0, 0, 1, 6, 1]),
        ] {
            assert_eq!(said.write(), bytes);
            let (head, content) = bytes.split_first_chunk().expect("a head");
            assert_eq!(FromView::length(*head), Ok(content.len()));
            assert_eq!(FromView::read(*head, content), Ok(said));
        }
    }

    #[test]
    fn everything_else_is_strange() {
        for head in [
            [0, 0, 0, 4, 0],
            [0, 0, 0, 4, PART],
            [0, 0, 0, 3, GOT],
            [0xff, 0xff, 0xff, 0xff, DRAWN],
            [0, 0, 0, 4, SEEN],
        ] {
            assert_eq!(FromView::length(head), Err(Strange), "{head:?}");
        }
        assert_eq!(FromView::read([0, 0, 0, 1, SEEN], &[2]), Err(Strange));
        for head in [
            part_head(0),
            part_head(LARGEST_PART + 1),
            [0, 0, 0, 2, NOTE],
            [0, 0, 0, 4, GOT],
            [0, 0, 0, 1, 99],
        ] {
            assert_eq!(FromShow::read(head), Err(Strange), "{head:?}");
        }
        let longest = FromShow::read(part_head(LARGEST_PART));
        assert_eq!(longest, Ok(FromShow::Part(LARGEST_PART)));
        assert_eq!((Note::read(0), Note::read(4)), (Err(Strange), Err(Strange)));
    }
}
