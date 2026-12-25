// SPDX-License-Identifier: GPL-3.0-only

//! The bitmap in the clipboard of Windows, as PNG and back. The picture comes from another program or
//! another device, so nothing here trusts its numbers. No call of Windows, so every system tests it.

use std::io::{self, Cursor, Write};

use log::debug;
use png::{BitDepth, ColorType, Compression, Decoder, Encoder, Transformations};

/// Three screens with 4K have 25 million. A PNG of a few KB could ask for gigabytes.
pub const MAX_PIXELS: usize = 40_000_000;
/// The longest side of a PNG that is made into a bitmap.
const MAX_SIDE: usize = 65_535;
/// The largest bitmap that is looked at: more than any header, and four bytes for each pixel.
pub const MAX_BYTES: usize = MAX_PIXELS * 4 + 4096;

/// The short header, and the newest one, which can say what is transparent (`BITMAPV5HEADER`).
const SHORT: usize = 40;
const NEWEST: usize = 124;
/// Its colours have masks.
const BITFIELDS: u32 = 3;
/// Red, green, blue and transparency, as nearly every bitmap has them.
const MASKS: [u32; 4] = [0x00ff_0000, 0x0000_ff00, 0x0000_00ff, 0xff00_0000];

/// None if it is too large, broken, or of a kind that nobody copies any more: with a palette or 16 bits.
/// Also if the PNG would be larger than `limit`.
pub fn to_png(dib: &[u8], limit: usize) -> Option<Vec<u8>> {
    let bitmap = Bitmap::new(dib)?;
    // Many programs say that the fourth byte is unused, and have the transparency there; others leave it at 0
    // and mean an opaque picture. So is one that nobody could see.
    let has_alpha = bitmap
        .rows()
        .any(|row| bitmap.pixels(row).any(|pixel| pixel & bitmap.masks[3] != 0));
    let mut out = Limited(Vec::new(), limit);
    let (width, height) = (bitmap.width as u32, bitmap.height as u32);
    let mut encoder = Encoder::new(&mut out, width, height);
    let (colours, kind) = match has_alpha {
        true => (4, ColorType::Rgba),
        false => (3, ColorType::Rgb),
    };
    encoder.set_color(kind);
    encoder.set_depth(BitDepth::Eight);
    encoder.set_compression(Compression::Fast);
    let written = || -> Result<(), png::EncodingError> {
        let mut png = encoder.write_header()?;
        let mut writer = png.stream_writer()?;
        let mut line = Vec::with_capacity(bitmap.width * colours);
        for row in bitmap.rows() {
            line.clear();
            for pixel in bitmap.pixels(row) {
                line.extend(bitmap.masks[..colours].iter().map(|&mask| {
                    // Between 0 and 255, wherever the mask is and however many bits it has.
                    let part = u64::from(pixel & mask) * 255;
                    part.checked_div(mask.into()).unwrap_or(0) as u8
                }));
            }
            writer.write_all(&line)?;
        }
        writer.finish()?;
        png.finish()
    };
    match written() {
        Ok(()) => Some(out.0),
        Err(e) => {
            debug!("clipboard: no PNG from a bitmap of {width} x {height}: {e}");
            None
        }
    }
}

struct Bitmap<'a> {
    width: usize,
    height: usize,
    /// The rows, each filled up to four bytes.
    bits: &'a [u8],
    row: usize,
    bytes_a_pixel: usize,
    is_from_below: bool,
    masks: [u32; 4],
}

impl<'a> Bitmap<'a> {
    fn new(dib: &'a [u8]) -> Option<Self> {
        let number = |at: usize| Some(u32::from_le_bytes(dib.get(at..at + 4)?.try_into().ok()?));
        let header = number(0)? as usize;
        if header < SHORT {
            return None;
        }
        let (width, height) = (number(4)?.cast_signed(), number(8)?.cast_signed());
        let is_from_below = height > 0;
        let width = usize::try_from(width).ok().filter(|width| *width > 0)?;
        let height = height.unsigned_abs() as usize;
        if height == 0 || width.checked_mul(height)? > MAX_PIXELS {
            return None;
        }
        let bytes_a_pixel = match number(12)? >> 16 {
            24 => 3,
            32 => 4,
            _ => return None,
        };
        let row = (width * bytes_a_pixel).next_multiple_of(4);
        let mut start = header;
        let mut masks = MASKS;
        match (number(16)?, bytes_a_pixel) {
            (0, _) => {}
            (BITFIELDS, 4) => {
                masks = [number(40)?, number(44)?, number(48)?, 0];
                // They stand behind the short header, and inside of the longer ones.
                start = start.max(SHORT + 12);
                if header >= SHORT + 16 {
                    masks[3] = number(52)?;
                }
                if masks[3] == 0 {
                    masks[3] = !(masks[0] | masks[1] | masks[2]);
                }
                // Windows puts them behind the longer header a second time, when it makes this kind from another
                // one. The first pixels of a picture can look the same, and a program can leave bytes at the end:
                // only both together say it.
                let has_twice = header >= SHORT + 12
                    && dib.get(header..)?.starts_with(&dib[40..52])
                    && dib.len() - header >= 12 + row * height;
                if has_twice {
                    start += 12;
                }
            }
            _ => return None,
        }
        // A list of colours for old screens can be there, although nothing here needs one.
        start = start.checked_add((number(32)? as usize).checked_mul(4)?)?;
        let bits = dib.get(start..)?.get(..row * height)?;
        Some(Self {
            width,
            height,
            bits,
            row,
            bytes_a_pixel,
            is_from_below,
            masks,
        })
    }

    /// From above.
    fn rows(&self) -> impl Iterator<Item = &'a [u8]> {
        let (bits, row, last) = (self.bits, self.row, self.height - 1);
        let is_from_below = self.is_from_below;
        (0..self.height).map(move |n| {
            let n = if is_from_below { last - n } else { n };
            &bits[n * row..][..row]
        })
    }

    fn pixels(&self, row: &'a [u8]) -> impl Iterator<Item = u32> {
        let pixels = row.chunks_exact(self.bytes_a_pixel).take(self.width);
        pixels.map(|bytes| {
            let mut pixel = [0; 4];
            pixel[..bytes.len()].copy_from_slice(bytes);
            u32::from_le_bytes(pixel)
        })
    }
}

/// The size in pixels, if a bitmap can be made of it.
fn size(png: &[u8]) -> Option<(usize, usize)> {
    let size = super::image_pixels(png)?;
    let number = |at: usize| u32::from_be_bytes([0, 1, 2, 3].map(|n| size[at + n])) as usize;
    let (width, height) = (number(0), number(4));
    // One column of 40 million pixels would take seconds to unpack.
    let is_small = width.max(height) <= MAX_SIDE && width * height <= MAX_PIXELS;
    (width > 0 && height > 0 && is_small).then_some((width, height))
}

pub fn has_bitmap(png: &[u8]) -> bool {
    size(png).is_some()
}

/// With the newest header and 32 bits, from below: what most programs can read. Windows makes the older kinds
/// from it. None also if there is not enough memory.
pub fn from_png(png: &[u8]) -> Option<Vec<u8>> {
    let (width, height) = size(png)?;
    let mut dib = Vec::new();
    dib.try_reserve_exact(NEWEST + width * height * 4).ok()?;
    dib.resize(NEWEST + width * height * 4, 0);
    let mut set = |at: usize, number: u32| dib[at..at + 4].copy_from_slice(&number.to_le_bytes());
    set(0, NEWEST as u32);
    set(4, width as u32);
    set(8, height as u32);
    set(12, 1 | 32 << 16); // one plane, 32 bits
    set(16, BITFIELDS);
    set(20, (width * height * 4) as u32);
    for (n, mask) in MASKS.into_iter().enumerate() {
        set(40 + n * 4, mask);
    }
    set(56, u32::from_be_bytes(*b"sRGB"));
    set(108, 4); // for pictures: `LCS_GM_IMAGES`

    let mut decoder = Decoder::new(Cursor::new(png));
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_transformations(Transformations::normalize_to_color8() | Transformations::ALPHA);
    let bits = &mut dib[NEWEST..];
    let read = decoder.read_info().and_then(|mut all| {
        // `png` 0.18.1 panics at a palette that ends in the middle of a colour.
        let palette = all.info().palette.as_ref();
        if palette.is_some_and(|p| p.len() % 3 != 0) {
            return Err(io::Error::from(io::ErrorKind::InvalidData).into());
        }
        all.next_frame(bits)
    });
    let frame = read
        .inspect_err(|e| debug!("clipboard: no bitmap from a PNG: {e}"))
        .ok()?;
    if (frame.width as usize, frame.height as usize) != (width, height) {
        return None;
    }
    // In the same memory: a grey picture has two bytes for each pixel, so it is spread out from its end.
    let bytes = frame.color_type.samples();
    for n in (0..width * height).rev() {
        let pixel = &bits[n * bytes..][..bytes];
        let pixel = match *pixel {
            [grey, alpha] => [grey, grey, grey, alpha],
            [red, green, blue, alpha] => [blue, green, red, alpha],
            _ => return None,
        };
        bits[n * 4..][..4].copy_from_slice(&pixel);
    }
    let (above, below) = bits.split_at_mut(height / 2 * width * 4);
    let below = below.rchunks_exact_mut(width * 4);
    for (one, other) in above.chunks_exact_mut(width * 4).zip(below) {
        one.swap_with_slice(other);
    }
    Some(dib)
}

/// Ends the work as soon as the PNG is too large.
struct Limited(Vec<u8>, usize);

impl Write for Limited {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.0.len() + bytes.len() > self.1 {
            return Err(io::Error::other("it is too large"));
        }
        self.0.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two by two, from above: red, green, then blue, white.
    const COLOURS: [[u8; 3]; 4] = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]];

    /// A header with these numbers, and the rest of it 0.
    fn header(size: usize, width: i32, height: i32, bits: u32, kind: u32) -> Vec<u8> {
        let numbers = [
            size as u32,
            width.cast_unsigned(),
            height.cast_unsigned(),
            1 | bits << 16,
            kind,
        ];
        let mut dib: Vec<u8> = numbers.into_iter().flat_map(u32::to_le_bytes).collect();
        dib.resize(size, 0);
        dib
    }

    /// The pixels of a PNG, each with its transparency.
    fn pixels(png: &[u8]) -> Vec<[u8; 4]> {
        let mut all = Decoder::new(Cursor::new(png)).read_info().expect("a PNG");
        let mut bytes = vec![0; all.output_buffer_size().expect("small")];
        let kind = all.next_frame(&mut bytes).expect("pixels").color_type;
        let pixels = bytes.chunks(kind.samples());
        let pixel = |p: &[u8]| [p[0], p[1], p[2], p.get(3).copied().unwrap_or(255)];
        pixels.map(pixel).collect()
    }

    fn read(dib: &[u8]) -> Option<Vec<[u8; 4]>> {
        to_png(dib, usize::MAX).map(|png| pixels(&png))
    }

    fn opaque() -> Option<Vec<[u8; 4]>> {
        Some(COLOURS.map(|[r, g, b]| [r, g, b, 255]).to_vec())
    }

    fn png_of(
        kind: ColorType,
        depth: BitDepth,
        (width, height): (u32, u32),
        data: &[u8],
    ) -> Vec<u8> {
        let mut png = Vec::new();
        let mut encoder = Encoder::new(&mut png, width, height);
        encoder.set_color(kind);
        encoder.set_depth(depth);
        if kind == ColorType::Indexed {
            encoder.set_palette(COLOURS.concat());
        }
        let mut writer = encoder.write_header().expect("header");
        writer.write_image_data(data).expect("pixels");
        writer.finish().expect("written");
        png
    }

    /// With 24 bits, each row of two pixels has two more bytes.
    #[test]
    fn every_kind_of_bitmap_has_the_right_colours_the_right_way_up() {
        for size in [SHORT, 108, NEWEST] {
            for is_from_below in [true, false] {
                let height = if is_from_below { 2 } else { -2 };
                let rows = match is_from_below {
                    true => [2, 3, 0, 1],
                    false => [0, 1, 2, 3],
                };
                let colours = rows.map(|n: usize| COLOURS[n]);
                let mut dib = header(size, 2, height, 24, 0);
                for row in colours.chunks(2) {
                    dib.extend(row.iter().flat_map(|[r, g, b]| [*b, *g, *r]).chain([9, 9]));
                }
                assert_eq!(read(&dib), opaque(), "24 bits, {size}, {height}");
                let mut dib = header(size, 2, height, 32, 0);
                dib.extend(colours.iter().flat_map(|[r, g, b]| [*b, *g, *r, 0]));
                assert_eq!(read(&dib), opaque(), "32 bits, {size}, {height}");
            }
        }
    }

    #[test]
    fn the_fourth_byte_is_transparency_if_it_is_anything() {
        for (alpha, expected) in [([0; 4], [255; 4]), ([0, 128, 255, 0], [0, 128, 255, 0])] {
            let mut dib = header(SHORT, 2, -2, 32, 0);
            for ([r, g, b], alpha) in COLOURS.into_iter().zip(alpha) {
                dib.extend([b, g, r, alpha]);
            }
            let read = read(&dib).expect("a picture");
            assert_eq!(read.into_iter().map(|p| p[3]).collect::<Vec<_>>(), expected);
        }
    }

    #[test]
    fn masks_say_where_the_colours_are() {
        // Red first; then ten bits for each colour.
        let ten = [0x3ff0_0000, 0x000f_fc00, 0x0000_03ff];
        for masks in [[0xff, 0xff00, 0x00ff_0000], ten] {
            for size in [SHORT, NEWEST] {
                let mut dib = header(size, 2, -2, 32, BITFIELDS);
                dib.resize(size.max(SHORT + 12), 0);
                for (n, mask) in masks.into_iter().enumerate() {
                    dib[40 + n * 4..][..4].copy_from_slice(&u32::to_le_bytes(mask));
                }
                for colour in COLOURS {
                    let parts = colour.iter().zip(masks);
                    let pixel = parts.map(|(part, mask)| if *part == 0 { 0 } else { mask });
                    dib.extend(pixel.sum::<u32>().to_le_bytes());
                }
                assert_eq!(read(&dib), opaque(), "{masks:x?}, {size}");
            }
        }
    }

    /// As Windows makes it from a bitmap of the screen. Without the second masks, their place has pixels that look
    /// like them, or there are only spare bytes at the end.
    #[test]
    fn the_masks_can_stand_there_twice() {
        let mut head = header(NEWEST, 4, -1, 32, BITFIELDS);
        let masks: Vec<u8> = MASKS[..3].iter().flat_map(|m| m.to_le_bytes()).collect();
        head[40..52].copy_from_slice(&masks);
        let white = [255, 255, 255, 0];
        let colours = COLOURS.map(|[r, g, b]| [b, g, r, 0]).concat();
        let like_masks = [&masks[..], &white].concat();
        assert_eq!(colours, like_masks, "red, green and blue are the masks");
        for (twice, rest, expected) in [
            (true, &colours[..], opaque()),
            (false, &colours, opaque()),
            (
                false,
                &[white.repeat(4), vec![7; 12]].concat(),
                Some(vec![[255; 4]; 4]),
            ),
        ] {
            let second = if twice { &masks[..] } else { &[] };
            let dib = [&head, second, rest].concat();
            assert_eq!(read(&dib), expected, "{twice}, {}", rest.len());
        }
    }

    #[test]
    fn numbers_that_lie_are_refused() {
        let good = || {
            let mut dib = header(SHORT, 2, 2, 32, 0);
            dib.resize(SHORT + 16, 1);
            dib
        };
        assert!(read(&good()).is_some());
        let with = |at: usize, number: u32| {
            let mut dib = good();
            dib[at..at + 4].copy_from_slice(&number.to_le_bytes());
            to_png(&dib, usize::MAX)
        };
        for (at, name) in [(4, "width"), (8, "height")] {
            for number in [0, 3, 1 << 31, i32::MAX.cast_unsigned(), 40_000_001] {
                assert_eq!(with(at, number), None, "{name} {number}");
            }
        }
        assert_eq!(with(4, u32::MAX), None, "a width below 0");
        for size in [0, 12, 39, 57, u32::MAX] {
            assert_eq!(with(0, size), None, "header {size}");
        }
        for bits in [0, 1, 8, 16, 48] {
            assert_eq!(with(12, 1 | bits << 16), None, "{bits} bits");
        }
        for kind in [1, 2, 3, 5] {
            assert_eq!(with(16, kind), None, "kind {kind}");
        }
        for colours in [1, u32::MAX] {
            assert_eq!(with(32, colours), None, "{colours} colours");
        }
        for length in 0..good().len() {
            assert_eq!(to_png(&good()[..length], usize::MAX), None, "{length}");
        }
        let png = to_png(&good(), usize::MAX).expect("a picture");
        assert_eq!(to_png(&good(), png.len()), Some(png.clone()));
        assert_eq!(to_png(&good(), png.len() - 1), None);
    }

    #[test]
    fn forty_million_pixels_and_no_more() {
        let mut dib = header(SHORT, 8000, 5000, 24, 0);
        dib.resize(SHORT + MAX_PIXELS * 3, 0);
        assert!(dib.len() < MAX_BYTES);
        let png = to_png(&dib, usize::MAX).expect("a picture");
        assert_eq!(size(&png), Some((8000, 5000)));
        assert_eq!(
            from_png(&png).expect("a bitmap").len(),
            NEWEST + MAX_PIXELS * 4
        );
        // One row more, and enough bytes for it.
        dib[8..12].copy_from_slice(&5001_u32.to_le_bytes());
        dib.resize(SHORT + 8000 * 5001 * 3, 0);
        assert_eq!(to_png(&dib, usize::MAX), None);
        let mut png = png;
        for (height, is_small) in [(5000_u32, true), (5001, false), (0, false)] {
            png[20..24].copy_from_slice(&height.to_be_bytes());
            assert_eq!(has_bitmap(&png), is_small);
        }
        for (width, height) in [(1, 65_535), (65_535, 1), (1, 65_536), (65_536, 1)] {
            png[16..20].copy_from_slice(&u32::to_be_bytes(width));
            png[20..24].copy_from_slice(&u32::to_be_bytes(height));
            assert_eq!(has_bitmap(&png), width.max(height) == 65_535);
        }
        png[16..24].fill(255);
        assert!(!has_bitmap(&png) && from_png(&png).is_none());
    }

    #[test]
    fn a_png_of_each_kind_becomes_a_bitmap_and_the_same_picture_again() {
        let with_alpha = [10, 20, 30, 0, 40, 50, 60, 128, 70, 80, 90, 255, 1, 2, 3, 4];
        let wide: Vec<u8> = with_alpha.into_iter().flat_map(|part| [part, 99]).collect();
        let transparent: Vec<[u8; 4]> = with_alpha
            .chunks(4)
            .map(|p| [p[0], p[1], p[2], p[3]])
            .collect();
        let grey = |parts: &[[u8; 2]]| {
            parts
                .iter()
                .map(|[g, a]| [*g, *g, *g, *a])
                .collect::<Vec<_>>()
        };
        let (eight, sixteen) = (BitDepth::Eight, BitDepth::Sixteen);
        for (kind, depth, data, expected) in [
            (ColorType::Rgba, eight, &with_alpha[..], transparent.clone()),
            (ColorType::Rgba, sixteen, &wide, transparent),
            (
                ColorType::Rgb,
                eight,
                &COLOURS.concat(),
                opaque().expect("four"),
            ),
            (
                ColorType::Indexed,
                eight,
                &[0, 1, 2, 3],
                opaque().expect("four"),
            ),
            (
                ColorType::Grayscale,
                eight,
                &[0, 1, 2, 3],
                grey(&[[0, 255], [1, 255], [2, 255], [3, 255]]),
            ),
            (
                ColorType::Grayscale,
                BitDepth::One,
                &[0x40, 0x80],
                grey(&[[0, 255], [255, 255], [255, 255], [0, 255]]),
            ),
            (
                ColorType::GrayscaleAlpha,
                eight,
                &[1, 0, 2, 128, 3, 255, 4, 9],
                grey(&[[1, 0], [2, 128], [3, 255], [4, 9]]),
            ),
        ] {
            let dib = from_png(&png_of(kind, depth, (2, 2), data)).expect("a bitmap");
            assert_eq!(read(&dib), Some(expected), "{kind:?} {depth:?}");
        }
        // The row in the middle stays where it is.
        let png = png_of(ColorType::Grayscale, eight, (1, 3), &[1, 2, 3]);
        let expected = grey(&[[1, 255], [2, 255], [3, 255]]);
        assert_eq!(read(&from_png(&png).expect("a bitmap")), Some(expected));
    }

    /// It ended the service when a program asked for the picture as a bitmap.
    #[test]
    fn a_palette_that_ends_in_the_middle_of_a_colour_makes_no_bitmap() {
        let with = |bytes: usize| {
            let mut png = Vec::new();
            let mut encoder = Encoder::new(&mut png, 1, 1);
            encoder.set_color(ColorType::Indexed);
            encoder.set_palette(vec![9; bytes]);
            let mut writer = encoder.write_header().expect("a header");
            writer.write_image_data(&[0]).expect("written");
            writer.finish().expect("written");
            png
        };
        assert!(from_png(&with(3)).is_some());
        for bytes in [1, 2, 4, 5, 299] {
            assert!(from_png(&with(bytes)).is_none(), "{bytes}");
        }
    }

    #[test]
    fn a_broken_png_makes_no_bitmap() {
        let png = png_of(ColorType::Rgb, BitDepth::Eight, (2, 2), &COLOURS.concat());
        for length in 0..png.len() - 12 {
            assert_eq!(from_png(&png[..length]), None, "{length}");
        }
        for at in 0..png.len() {
            let mut broken = png.clone();
            broken[at] ^= 0x55;
            let _ = from_png(&broken); // it may still be one, but nothing ends us
        }
    }
}
