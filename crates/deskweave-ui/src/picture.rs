// SPDX-License-Identifier: GPL-3.0-only
//! A picture that another device has copied, made small. It can be broken, or made to do harm.
use png::{Decoder, Limits, Transformations};
use slint::{Rgb8Pixel, SharedPixelBuffer};
use std::io::{self, BufRead, Read, Seek, SeekFrom};

/// 40 million pixels, as for the clipboard of Windows, and no longer row or column than this. A file of a few
/// bytes can say that it is far larger.
const MAX_PIXELS: u64 = 40_000_000;
const MAX_SIDE: u32 = 32_768;
/// For what the decoder keeps beside the rows.
const MAX_BYTES: usize = 4 * 1024 * 1024;
/// Behind what is see-through: a pattern of these two greys, in squares of so many pixels.
const BEHIND: [u32; 2] = [0xff, 0xd4];
const SQUARE: u32 = 8;

/// It never goes back in the file. `png` asks for this only because of its types.
struct Forward<R>(R);

impl<R: Read> Read for Forward<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl<R: BufRead> BufRead for Forward<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        self.0.fill_buf()
    }

    fn consume(&mut self, amount: usize) {
        self.0.consume(amount);
    }
}

impl<R> Seek for Forward<R> {
    fn seek(&mut self, _: SeekFrom) -> io::Result<u64> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// Not larger than `fit`, and never larger than it is. Reads and unpacks one row after the other, so that neither the
/// file nor all its pixels are ever in memory. `None`: it is broken, too large, or of another kind.
pub fn small(file: impl BufRead, fit: (u32, u32)) -> Option<SharedPixelBuffer<Rgb8Pixel>> {
    let mut decoder = Decoder::new_with_limits(Forward(file), Limits { bytes: MAX_BYTES });
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_transformations(Transformations::normalize_to_color8());
    let size = decoder.read_header_info().ok()?;
    let (width, height) = (size.width, size.height);
    // ponytail: one whose rows come in seven rounds is not shown; hardly any program copies such a picture.
    if size.interlaced
        || width.max(height) > MAX_SIDE
        || u64::from(width) * u64::from(height) > MAX_PIXELS
    {
        return None;
    }
    let mut reader = decoder.read_info().ok()?;
    // `png` 0.18.1 panics at a palette that ends in the middle of a colour.
    let palette = reader.info().palette.as_ref();
    if palette.is_some_and(|p| p.len() % 3 != 0) {
        return None;
    }
    let colours = reader.output_color_type().0.samples();
    let scale = [(fit.0, width), (fit.1, height)].map(|(fit, side)| fit as f32 / side as f32);
    let scale = scale[0].min(scale[1]).min(1.0);
    let [wide, high] = [width, height].map(|side| ((side as f32 * scale).round() as u32).max(1));

    // Each new pixel is the middle of those that it stands for: red, green and blue, by how solid they are, then that
    // itself, and their number.
    let mut sums = vec![[0_u64; 5]; wide as usize];
    let mut small = SharedPixelBuffer::<Rgb8Pixel>::new(wide, high);
    let mut rows = small.make_mut_slice().chunks_exact_mut(wide as usize);
    let to =
        |at: u32, side: u32, new: u32| (u64::from(at) * u64::from(new) / u64::from(side)) as u32;
    for y in 0..height {
        let row = reader.next_row().ok()??;
        for (x, pixel) in (0..width).zip(row.data().chunks_exact(colours)) {
            let (rgb, solid) = match *pixel {
                [grey] => ([grey; 3], 255),
                [grey, solid] => ([grey; 3], solid),
                [r, g, b] => ([r, g, b], 255),
                [r, g, b, solid] => ([r, g, b], solid),
                _ => return None,
            };
            let sum = &mut sums[to(x, width, wide) as usize];
            for (sum, colour) in sum.iter_mut().zip(rgb) {
                *sum += u64::from(colour) * u64::from(solid);
            }
            sum[3] += u64::from(solid);
            sum[4] += 1;
        }
        let new = to(y, height, high);
        if y + 1 == height || to(y + 1, height, high) != new {
            for ((x, pixel), sum) in (0..).zip(rows.next()?).zip(&mut sums) {
                let behind = u64::from(BEHIND[((x / SQUARE + new / SQUARE) % 2) as usize]);
                let all = 255 * sum[4];
                let mix = |colour: u64| ((colour + behind * (all - sum[3]) + all / 2) / all) as u8;
                *pixel = [mix(sum[0]), mix(sum[1]), mix(sum[2])].into();
                *sum = [0; 5];
            }
        }
    }
    Some(small)
}

#[cfg(test)]
mod tests {
    use super::*;
    use png::{BitDepth, ColorType, Encoder};

    const FIT: (u32, u32) = (294, 165);

    fn file(size: (u32, u32), color: ColorType, depth: BitDepth, rows: &[u8]) -> Vec<u8> {
        let mut file = Vec::new();
        let mut png = Encoder::new(&mut file, size.0, size.1);
        png.set_color(color);
        png.set_depth(depth);
        if color == ColorType::Indexed {
            png.set_palette(vec![9, 9, 9, 200, 100, 50]);
            png.set_trns(vec![0, 255]);
        }
        let mut writer = png.write_header().expect("a header");
        writer.write_image_data(rows).expect("written");
        writer.finish().expect("written");
        file
    }

    fn with_palette(bytes: usize) -> Vec<u8> {
        let mut file = Vec::new();
        let mut png = Encoder::new(&mut file, 1, 1);
        png.set_color(ColorType::Indexed);
        png.set_palette(vec![9; bytes]);
        let mut writer = png.write_header().expect("a header");
        writer.write_image_data(&[0]).expect("written");
        writer.finish().expect("written");
        file
    }

    /// One of 85 bytes ended the app each time that the page of its computer was open.
    #[test]
    fn a_palette_that_ends_in_the_middle_of_a_colour() {
        assert!(small(&with_palette(3)[..], FIT).is_some());
        for bytes in [1, 2, 4, 5, 299] {
            assert!(small(&with_palette(bytes)[..], FIT).is_none(), "{bytes}");
        }
    }

    fn grey(width: u32, height: u32, of: impl Fn(u32, u32) -> u8) -> Vec<u8> {
        let of = &of;
        let rows: Vec<u8> = (0..height)
            .flat_map(|y| (0..width).map(move |x| of(x, y)))
            .collect();
        file(
            (width, height),
            ColorType::Grayscale,
            BitDepth::Eight,
            &rows,
        )
    }

    fn pixels(file: &[u8], fit: (u32, u32)) -> Vec<[u8; 3]> {
        let small = small(file, fit).expect("a picture");
        small.as_slice().iter().map(|p| [p.r, p.g, p.b]).collect()
    }

    #[test]
    fn it_keeps_its_proportions_and_is_never_larger() {
        for (size, expected) in [
            ((1008, 480), (294, 140)),
            ((294, 165), (294, 165)),
            ((588, 330), (294, 165)),
            ((100, 3000), (6, 165)),
            ((3000, 100), (294, 10)),
            ((1, 30_000), (1, 165)),
            ((30_000, 1), (294, 1)),
            ((16, 9), (16, 9)),
            ((1, 1), (1, 1)),
        ] {
            let small = small(&grey(size.0, size.1, |_, _| 7)[..], FIT).expect("a picture");
            assert_eq!((small.width(), small.height()), expected, "{size:?}");
            let is_even = small.as_slice().iter().all(|p| [p.r, p.g, p.b] == [7; 3]);
            assert!(is_even, "{size:?}");
        }
        // No room at all, as while a window opens.
        assert!(small(&grey(9, 9, |_, _| 7)[..], (0, 0)).is_some());
    }

    #[test]
    fn each_pixel_is_the_middle_of_those_it_stands_for() {
        // Every second column is white: nearest neighbours would make it all black or all white.
        let stripes = grey(8, 2, |x, _| if x % 2 == 0 { 255 } else { 0 });
        assert_eq!(pixels(&stripes, (4, 9)), [[128; 3]; 4]);
        let halves = grey(
            4,
            4,
            |x, y| if x < 2 { 10 } else { 20 } + if y < 2 { 0 } else { 100 },
        );
        let small = pixels(&halves, (2, 2));
        assert_eq!(small, [[10; 3], [20; 3], [110; 3], [120; 3]]);
    }

    #[test]
    fn every_kind_of_colour_is_read() {
        use BitDepth::{Eight, One, Sixteen};
        use ColorType::{Grayscale, GrayscaleAlpha, Indexed, Rgb, Rgba};
        let light = BEHIND[0] as u8;
        for (color, depth, rows, expected) in [
            (Grayscale, One, vec![0b0100_0000], [[0; 3], [255; 3]]),
            (Grayscale, Sixteen, vec![7, 0, 9, 0], [[7; 3], [9; 3]]),
            (
                GrayscaleAlpha,
                Eight,
                vec![7, 255, 9, 0],
                [[7; 3], [light; 3]],
            ),
            (Rgb, Eight, vec![1, 2, 3, 4, 5, 6], [[1, 2, 3], [4, 5, 6]]),
            (
                Rgba,
                Eight,
                vec![1, 2, 3, 255, 4, 5, 6, 0],
                [[1, 2, 3], [light; 3]],
            ),
            (
                Indexed,
                One,
                vec![0b0100_0000],
                [[light; 3], [200, 100, 50]],
            ),
        ] {
            let file = file((2, 1), color, depth, &rows);
            assert_eq!(pixels(&file, FIT), expected, "{color:?} {depth:?}");
        }
    }

    #[test]
    fn a_pattern_stands_behind_what_is_see_through() {
        let rows = [0; 16 * 16 * 2];
        let clear = file((16, 16), ColorType::GrayscaleAlpha, BitDepth::Eight, &rows);
        let small = pixels(&clear, FIT);
        let [light, dark] = BEHIND.map(|grey| [grey as u8; 3]);
        assert_eq!(
            [small[0], small[7], small[8], small[15]],
            [light, light, dark, dark]
        );
        assert_eq!(
            [small[7 * 16], small[8 * 16], small[8 * 16 + 8]],
            [light, dark, light]
        );
        // Half of a black one, and what is clear gives no colour to its neighbours.
        let half = file(
            (2, 1),
            ColorType::GrayscaleAlpha,
            BitDepth::Eight,
            &[0, 128, 255, 0],
        );
        assert_eq!(pixels(&half, FIT)[0], [127; 3]);
        let seam = file(
            (2, 1),
            ColorType::Rgba,
            BitDepth::Eight,
            &[200, 0, 0, 255, 0, 255, 0, 0],
        );
        assert_eq!(pixels(&seam, (1, 1)), [[228, 128, 128]]);
    }

    /// The first bytes of a file that says so of itself. The sum over them is right.
    fn says(width: u32, height: u32, rounds: u8) -> Vec<u8> {
        let mut file = grey(1, 1, |_, _| 0);
        file[16..20].copy_from_slice(&width.to_be_bytes());
        file[20..24].copy_from_slice(&height.to_be_bytes());
        file[28] = rounds;
        let mut sum = u32::MAX;
        for byte in &file[12..29] {
            sum ^= u32::from(*byte);
            for _ in 0..8 {
                sum = sum >> 1 ^ if sum & 1 == 1 { 0xedb8_8320 } else { 0 };
            }
        }
        file[29..33].copy_from_slice(&(!sum).to_be_bytes());
        file
    }

    #[test]
    fn one_that_says_it_is_huge_is_not_unpacked() {
        assert!(small(&says(1, 1, 0)[..], FIT).is_some());
        for (width, height) in [
            (0, 1),
            (1, 0),
            (1, 32_769),
            (32_769, 1),
            (7000, 7000),
            (i32::MAX as u32, i32::MAX as u32),
            (u32::MAX, u32::MAX),
        ] {
            // It stops at the size, and reads nothing after it.
            let mut file = &says(width, height, 0)[..];
            let whole = file.len();
            assert!(small(&mut file, FIT).is_none(), "{width} {height}");
            assert!(file.len() + 41 >= whole, "{} of {whole} left", file.len());
        }
        // It may be so large, but the pixels never come.
        assert!(small(&says(32_768, 1000, 0)[..], FIT).is_none());
        assert!(small(&says(1, 1, 1)[..], FIT).is_none(), "in rounds");
    }

    #[test]
    fn a_broken_one_is_none() {
        let whole = grey(40, 30, |x, y| (x * y) as u8);
        assert!(small(&whole[..], FIT).is_some());
        // The last bytes are only sums and the end of the file.
        for end in 0..whole.len() - 32 {
            assert!(small(&whole[..end], FIT).is_none(), "{end} bytes");
        }
        // Whatever comes out, nothing panics.
        for at in 0..whole.len() {
            for new in [0, 0x7f, 0xff] {
                let mut broken = whole.clone();
                broken[at] = new;
                let _ = small(&broken[..], FIT);
            }
        }
        assert!(small(&b"\xff\xd8\xff\xe0 a JPEG"[..], FIT).is_none());
    }
}
