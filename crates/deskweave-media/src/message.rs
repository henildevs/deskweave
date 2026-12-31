// SPDX-License-Identifier: GPL-3.0-only

//! The messages between the two ends: length (4 bytes), kind (1 byte), content, in network order. The length is that of
//! the content. A part of a picture has a stream of its own, all others of one side share one lasting stream.

use lz4_flex::block::{compress, decompress, get_maximum_output_size};

use crate::capture::{LARGEST_POINTER, Shape};
use crate::tiles::LARGEST_PART;

pub const HEAD: usize = 5;

const PART: u8 = 1;
const PLACE: u8 = 2;
const NOTE: u8 = 3;
const GOT: u8 = 4;
const DRAWN: u8 = 5;
const SEEN: u8 = 6;
const SHAPE: u8 = 7;
const SCREENS: u8 = 8;
const CHOOSE: u8 = 9;

/// More have no room in the bar of the view.
pub const MOST_SCREENS: u8 = 9;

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
    /// Switched off to save power. No picture comes until it is on again.
    ScreenOff,
    ScreenOn,
    /// Neither slow nor weak any more: everything is sharp.
    Sharp,
}

/// From the side whose screen is seen: what comes after the first bytes of a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FromShow {
    /// So many bytes, for the decoder.
    Part(usize),
    /// One byte.
    Note,
    /// Four bytes, or none: then the pointer is not on this screen.
    Place(usize),
    /// So many bytes.
    Shape(usize),
    /// Six bytes.
    Screens,
}

impl FromShow {
    pub fn read(head: [u8; HEAD]) -> Result<Self, Strange> {
        match split(head) {
            (PART, length @ 1..=LARGEST_PART) => Ok(Self::Part(length)),
            (NOTE, 1) => Ok(Self::Note),
            (PLACE, length @ (0 | 4)) => Ok(Self::Place(length)),
            (SHAPE, length) if length <= longest_shape() => Ok(Self::Shape(length)),
            (SCREENS, Screens::LENGTH) => Ok(Self::Screens),
            _ => Err(Strange),
        }
    }

    pub fn pointer(self, content: &[u8]) -> Result<Pointer, Strange> {
        match self {
            Self::Place(_) => read_place(content).map(Pointer::Place),
            Self::Shape(_) => read_shape(content).map(Pointer::Shape),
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
            4 => Ok(Self::ScreenOff),
            5 => Ok(Self::ScreenOn),
            6 => Ok(Self::Sharp),
            _ => Err(Strange),
        }
    }

    pub fn write(self) -> Vec<u8> {
        [&head(NOTE, 1)[..], &[self as u8 + 1]].concat()
    }
}

/// Which of several screens is shown. Both count from 1. With one screen it is never sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Screens {
    /// From this picture on.
    pub picture: u32,
    pub shown: u8,
    pub of: u8,
}

impl Screens {
    pub const LENGTH: usize = 6;

    pub fn read(content: &[u8]) -> Result<Self, Strange> {
        let [a, b, c, d, shown, of] = *content else {
            return Err(Strange);
        };
        if !(2..=MOST_SCREENS).contains(&of) || !(1..=of).contains(&shown) {
            return Err(Strange);
        }
        let picture = u32::from_be_bytes([a, b, c, d]);
        Ok(Self { picture, shown, of })
    }

    pub fn write(self) -> Vec<u8> {
        let head = head(SCREENS, Self::LENGTH as u32);
        [
            &head[..],
            &self.picture.to_be_bytes(),
            &[self.shown, self.of],
        ]
        .concat()
    }
}

/// What is new about the pointer of the other screen.
#[derive(Debug, PartialEq, Eq)]
pub enum Pointer {
    /// On the picture. `None`: it is not there.
    Place(Option<(u16, u16)>),
    Shape(Shape),
}

impl Pointer {
    pub fn write(&self) -> Vec<u8> {
        match self {
            Self::Place(at) => place(*at),
            Self::Shape(new) => shape(new),
        }
    }
}

fn place(at: Option<(u16, u16)>) -> Vec<u8> {
    let at = at.map(|(x, y)| [x.to_be_bytes(), y.to_be_bytes()].concat());
    let at = at.unwrap_or_default();
    [&head(PLACE, at.len() as u32), &at[..]].concat()
}

fn read_place(content: &[u8]) -> Result<Option<(u16, u16)>, Strange> {
    match *content {
        [] => Ok(None),
        [a, b, c, d] => Ok(Some((
            u16::from_be_bytes([a, b]),
            u16::from_be_bytes([c, d]),
        ))),
        _ => Err(Strange),
    }
}

/// Width, height and the point that points, two bytes each, then the pixels in LZ4.
const SHAPE_HEAD: usize = 8;

fn longest_shape() -> usize {
    let side = usize::from(LARGEST_POINTER);
    SHAPE_HEAD + get_maximum_output_size(side * side * 4)
}

fn shape(shape: &Shape) -> Vec<u8> {
    let Shape {
        width,
        height,
        hot_x,
        hot_y,
        pixels,
    } = shape;
    let first = [width, height, hot_x, hot_y].map(|n| n.to_be_bytes());
    let pixels: Vec<u8> = pixels.iter().flat_map(|p| p.to_be_bytes()).collect();
    let pixels = compress(&pixels);
    let length = SHAPE_HEAD + pixels.len();
    [&head(SHAPE, length as u32), first.as_flattened(), &pixels].concat()
}

fn read_shape(content: &[u8]) -> Result<Shape, Strange> {
    let (first, packed) = content.split_first_chunk::<SHAPE_HEAD>().ok_or(Strange)?;
    let [a, b, c, d, e, f, g, h] = *first;
    let [width, height, hot_x, hot_y] = [[a, b], [c, d], [e, f], [g, h]].map(u16::from_be_bytes);
    let sides = 1..=LARGEST_POINTER;
    if !sides.contains(&width) || !sides.contains(&height) || hot_x >= width || hot_y >= height {
        return Err(Strange);
    }
    let size = usize::from(width) * usize::from(height) * 4;
    let bytes = decompress(packed, size).map_err(|_| Strange)?;
    if bytes.len() != size {
        return Err(Strange);
    }
    let pixels = bytes.as_chunks().0.iter().map(|p| u32::from_be_bytes(*p));
    Ok(Shape {
        width,
        height,
        hot_x,
        hot_y,
        pixels: pixels.collect(),
    })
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
    /// It wants to see this screen of [`Screens`]. Another [`Screens`] is the answer, also if the old one stays.
    Choose(u8),
}

impl FromView {
    /// The longest content.
    pub const LONGEST: usize = 4;

    pub fn write(self) -> Vec<u8> {
        let (kind, content) = match self {
            Self::Got(number) => (GOT, number.to_be_bytes().to_vec()),
            Self::Drawn(number) => (DRAWN, number.to_be_bytes().to_vec()),
            Self::Seen(is) => (SEEN, vec![is.into()]),
            Self::Choose(number) => (CHOOSE, vec![number]),
        };
        [&head(kind, content.len() as u32), &content[..]].concat()
    }

    /// How long the content is, from the first bytes.
    pub fn length(head: [u8; HEAD]) -> Result<usize, Strange> {
        match split(head) {
            (GOT | DRAWN, 4) => Ok(4),
            (SEEN | CHOOSE, 1) => Ok(1),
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
            (CHOOSE, [number @ 1..=MOST_SCREENS]) => Ok(Self::Choose(*number)),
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
            (FromView::Choose(9), &[0, 0, 0, 1, 9, 9]),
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
            [0, 0, 0, 2, CHOOSE],
            [0, 0, 0, 4, SEEN],
        ] {
            assert_eq!(FromView::length(head), Err(Strange), "{head:?}");
        }
        assert_eq!(FromView::read([0, 0, 0, 1, SEEN], &[2]), Err(Strange));
        for number in [0, 10, 255] {
            let head = [0, 0, 0, 1, CHOOSE];
            assert_eq!(FromView::read(head, &[number]), Err(Strange));
        }
        for head in [
            part_head(0),
            part_head(LARGEST_PART + 1),
            [0, 0, 0, 2, NOTE],
            [0, 0, 0, 4, GOT],
            [0, 0, 0, 1, 99],
            [0, 0, 0, 3, PLACE],
            [0, 0x10, 0, 0, SHAPE],
        ] {
            assert_eq!(FromShow::read(head), Err(Strange), "{head:?}");
        }
        let longest = FromShow::read(part_head(LARGEST_PART));
        assert_eq!(longest, Ok(FromShow::Part(LARGEST_PART)));
    }

    fn arrow() -> Shape {
        Shape {
            width: 3,
            height: 2,
            hot_x: 2,
            hot_y: 1,
            pixels: (0..6).map(|n| 0xff01_0203 + n).collect(),
        }
    }

    #[test]
    fn every_note_comes_back() {
        use Note::*;
        for note in [DesktopAsks, Slow, Weak, ScreenOff, ScreenOn, Sharp] {
            let bytes = note.write();
            let (head, content) = bytes.split_first_chunk().expect("a head");
            assert_eq!(FromShow::read(*head), Ok(FromShow::Note));
            assert_eq!(Note::read(content[0]), Ok(note));
        }
        assert_eq!((Note::read(0), Note::read(7)), (Err(Strange), Err(Strange)));
    }

    #[test]
    fn the_pointer_comes_back() {
        for at in [None, Some((0, 0)), Some((258, 65535))] {
            let bytes = place(at);
            let (head, content) = bytes.split_first_chunk().expect("a head");
            assert_eq!(FromShow::read(*head), Ok(FromShow::Place(content.len())));
            let what = FromShow::Place(content.len());
            assert_eq!(what.pointer(content), Ok(Pointer::Place(at)));
        }
        let bytes = shape(&arrow());
        let (head, content) = bytes.split_first_chunk().expect("a head");
        assert_eq!(FromShow::read(*head), Ok(FromShow::Shape(content.len())));
        let what = FromShow::Shape(content.len());
        assert_eq!(what.pointer(content), Ok(Pointer::Shape(arrow())));
    }

    #[test]
    fn a_strange_pointer_is_refused() {
        let good = shape(&arrow())[HEAD..].to_vec();
        assert_eq!(read_shape(&good[..7]), Err(Strange));
        assert_eq!(read_shape(&good[..good.len() - 1]), Err(Strange));
        // Width, height, and the point: each of them wrong.
        for (at, wrong) in [
            (0, 0),
            (0, 385),
            (1, 0),
            (1, 385),
            (2, 3),
            (3, 2),
            (0, 2),
            (1, 3),
        ] {
            let mut bad = good.clone();
            bad[at * 2..at * 2 + 2].copy_from_slice(&u16::to_be_bytes(wrong));
            assert_eq!(read_shape(&bad), Err(Strange), "{at} {wrong}");
        }
        // Few bytes that would become many.
        let bomb = compress(&vec![0; 1 << 20]);
        let bomb = [&good[..SHAPE_HEAD], &bomb].concat();
        assert_eq!(read_shape(&bomb), Err(Strange));
    }

    #[test]
    fn several_screens_are_at_least_two_and_one_of_them_is_shown() {
        let (picture, shown, of) = (0x0102_0304, 2, 9);
        let screens = Screens { picture, shown, of };
        let bytes = screens.write();
        assert_eq!(bytes, [0, 0, 0, 6, 8, 1, 2, 3, 4, 2, 9]);
        let head = |length| FromShow::read([0, 0, 0, length, SCREENS]);
        assert_eq!(head(6), Ok(FromShow::Screens));
        assert!(head(5).is_err() && head(7).is_err());
        assert_eq!(Screens::read(&bytes[HEAD..]), Ok(screens));
        for (shown, of) in [(0, 2), (3, 2), (1, 1), (1, 0), (1, 10), (255, 255)] {
            assert_eq!(
                Screens::read(&[0, 0, 0, 1, shown, of]),
                Err(Strange),
                "{shown} of {of}"
            );
        }
        assert!(Screens::read(&[0; 5]).is_err());
    }
}
