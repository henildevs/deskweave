// SPDX-License-Identifier: GPL-3.0-only
//! The sentences of the view of another screen as small pictures. The program that shows it has no letters of its own.
use crate::{Letters, words};
use deskweave_core::screen_line::{MAX_HEIGHT, MAX_WIDTH, Word, Words, base64};
use slint::{ComponentHandle, PhysicalSize, PlatformError};
use std::{cell::RefCell, collections::HashMap};

/// What stands on a card. All else stands in the bar.
const CARDS: [&str; 4] = ["silent", "desktop_asks", "waiting", "screen_off"];
/// The most that a sentence takes on a screen at 100 %: two large lines and two small ones, or one line of the bar.
/// So it has room in a picture up to 200 %.
const ROOM: [f32; 2] = [1000.0, 108.0];
/// How wide the large line of a card gets: as the card.
const MOST: f32 = 352.0;
/// How large it is. A name of 15 capital letters, as Windows gives them, only has room if it is a little smaller.
const LARGE: [f32; 3] = [1.0, 0.93, 0.86];

/// For a screen above 200 % the view makes the words larger itself. Drawn here, a card would have no room in its picture,
/// and all words together none on the line.
pub const LARGEST: f32 = 2.0;

/// All of them. `it`: the name of the other computer. `scale`: that of the screen where the view opens.
pub fn drawn(it: &str, scale: f32) -> Result<Words, PlatformError> {
    drawn_of(words::of_the_view, it, scale)
}

/// A name that is too long for a sentence makes its large line a little smaller. If that is not enough it ends with "…", so
/// that the sentence itself is always there.
pub fn drawn_of<const N: usize>(
    sentences: impl Fn(&str) -> [(&'static str, String, String); N],
    it: &str,
    scale: f32,
) -> Result<Words, PlatformError> {
    let sheet = Letters::new()?;
    let it = words::shown(readable(it));
    let letters: Vec<char> = it.chars().collect();
    let shorter = (1..letters.len()).rev();
    let shorter = shorter.map(|n| (letters[..n].iter().collect::<String>() + "…", 1.0));
    let whole = LARGE.map(|large| (it.clone(), large));
    let tries: Vec<(String, f32)> = whole.into_iter().chain(shorter).collect();
    let mut left: Vec<_> = sentences("").into_iter().map(|(name, ..)| name).collect();
    let mut drawn = Words::new();
    for (n, (it, large)) in tries.iter().enumerate() {
        if left.is_empty() {
            break;
        }
        sheet.set_large(*large);
        for (name, title, line) in sentences(it) {
            if !left.contains(&name) {
                continue;
            }
            // No line ends after the "-" of a name.
            let [title, line] = [title, line].map(|text| text.replace('-', "-\u{2060}"));
            sheet.set_card(CARDS.contains(&name));
            sheet.set_weight(match name {
                "name" => 700,
                "close" => 600,
                _ => 400,
            });
            // A word that is wider than its line would be broken anywhere.
            let widest = widest(&sheet, &title);
            sheet.set_most(MOST);
            sheet.set_name(title.into());
            sheet.set_line(line.into());
            let [width, height] = size(&sheet, scale);
            let has_room = width <= ROOM[0] * scale
                && height <= ROOM[1] * scale
                && (widest <= MOST || !sheet.get_card());
            if has_room || n + 1 == tries.len() {
                // Lines of about the same length, as the page titles of the sketches have them, and no word alone.
                let mut most = MOST;
                while most - 10.0 >= widest.max(100.0) {
                    sheet.set_most(most - 10.0);
                    if size(&sheet, scale)[1] > height {
                        break;
                    }
                    most -= 10.0;
                }
                sheet.set_most(most);
                drawn.insert(name.to_owned(), draw(&sheet, scale)?);
                left.retain(|other| *other != name);
            }
        }
    }
    Ok(drawn)
}

/// How wide the widest word of a large line is, at 100 %.
fn widest(sheet: &Letters, title: &str) -> f32 {
    sheet.set_zoom(1.0);
    let wide = |word: &str| {
        sheet.set_name(word.into());
        sheet.get_title_wide()
    };
    // One dot more, as letters at another scale are not exactly as wide.
    unbroken(title).map(wide).fold(0.0, f32::max) + 1.0
}

/// The parts of a title that stay on one line: its words, and each Chinese, Japanese or Korean sign.
fn unbroken(title: &str) -> impl Iterator<Item = &str> {
    let is_sign = |c: char| matches!(u32::from(c), 0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0x20000..=0x3FFFF);
    title
        .split_inclusive(move |c| c == ' ' || is_sign(c))
        .map(str::trim_end)
}

/// In pixels. Nobody shows the sheet, so its own scale is 1, or that of the system: either way it counts in pixels here.
fn size(sheet: &Letters, scale: f32) -> [f32; 2] {
    let own = sheet.window().scale_factor();
    sheet.set_zoom(scale / own);
    [sheet.get_wide(), sheet.get_high()].map(|side| (side * own).ceil().max(1.0))
}

/// This name, or "" if no font here has a letter of it: nobody would see anything of it, not even a box.
pub fn readable(it: &str) -> &str {
    thread_local!(static KNOWN: RefCell<HashMap<String, bool>> = RefCell::default());
    // Our own font has these, so most names need no drawing.
    if it.is_empty() || it.contains(|c: char| c.is_ascii_alphanumeric()) {
        return it;
    }
    let known = KNOWN.with_borrow(|known| known.get(it).copied());
    let draws = known.map_or_else(|| draws(it), Ok);
    if let Ok(draws) = draws {
        KNOWN.with_borrow_mut(|known| known.insert(it.to_owned(), draws));
    }
    // If it cannot be tried, the name stays.
    if draws.unwrap_or(true) { it } else { "" }
}

fn draws(it: &str) -> Result<bool, PlatformError> {
    let sheet = Letters::new()?;
    sheet.set_name(words::shown(it).into());
    let word = draw(&sheet, 1.0)?;
    Ok(word.dots.contains(|dot| dot != 'A' && dot != '='))
}

fn draw(sheet: &Letters, scale: f32) -> Result<Word, PlatformError> {
    // Above 200 % a card may be too large. Then it is a little smaller.
    let [width, height] = size(sheet, scale);
    let fits = (MAX_WIDTH as f32 / width).min(MAX_HEIGHT as f32 / height);
    let [width, height] = if fits < 1.0 {
        size(sheet, scale * fits * 0.98)
    } else {
        [width, height]
    };
    let (width, height) = (
        (width as u32).min(MAX_WIDTH),
        (height as u32).min(MAX_HEIGHT),
    );
    sheet.window().set_size(PhysicalSize::new(width, height));
    let picture = sheet.window().take_snapshot()?;
    let row = picture.width() as usize;
    let dots = |row: &[slint::Rgba8Pixel]| {
        let dot = |at: usize| {
            row.get(at)
                .map_or(0, |dot| (u16::from(dot.a) * 15 + 127) / 255) as u8
        };
        (0..row.len())
            .step_by(2)
            .map(|at| dot(at) << 4 | dot(at + 1))
            .collect::<Vec<_>>()
    };
    let dots: Vec<u8> = picture.as_slice().chunks(row).flat_map(dots).collect();
    Ok(Word {
        width: picture.width(),
        height: picture.height(),
        dots: base64(&dots),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_may_end_between_chinese_signs() {
        let parts = |title| unbroken(title).collect::<Vec<_>>();
        assert_eq!(
            parts("PC of Anna-B is off"),
            ["PC", "of", "Anna-B", "is", "off"]
        );
        assert_eq!(
            parts("客厅 한국 is off"),
            ["客", "厅", "", "한", "국", "", "is", "off"]
        );
    }
}
