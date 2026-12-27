// SPDX-License-Identifier: GPL-3.0-only
//! The sentences of the view of another screen as small pictures. The program that shows it has no letters of its own.
use crate::{Letters, words};
use deskweave_core::screen_line::{MAX_HEIGHT, MAX_WIDTH, Word, Words, base64};
use slint::{ComponentHandle, PhysicalSize, PlatformError};

/// All of them. `it`: the name of the other computer. `scale`: that of the screen where the view opens.
pub fn drawn(it: &str, scale: f32) -> Result<Words, PlatformError> {
    let words = drawn_with(it, scale)?;
    // No font here has a letter of the name. Better "without a name" than nothing.
    let draws = |word: &Word| word.dots.contains(|dot| dot != 'A' && dot != '=');
    if words.get("name").is_none_or(draws) {
        return Ok(words);
    }
    drawn_with("", scale)
}

fn drawn_with(it: &str, scale: f32) -> Result<Words, PlatformError> {
    let sheet = Letters::new()?;
    let sentences = words::of_the_view(it).into_iter();
    let drawn = sentences.map(|(name, title, line)| {
        sheet.set_name(title.into());
        sheet.set_line(line.into());
        Ok((name.to_owned(), draw(&sheet, scale)?))
    });
    drawn.collect()
}

fn draw(sheet: &Letters, scale: f32) -> Result<Word, PlatformError> {
    // Nobody shows it, so its own scale is 1, or that of the system: either way it counts in pixels here.
    let own = sheet.window().scale_factor();
    let size = |zoom: f32| {
        sheet.set_zoom(zoom / own);
        [sheet.get_wide(), sheet.get_high()].map(|side| (side * own).ceil().max(1.0))
    };
    // A long name on a sharp screen may be too large. Then it is a little less sharp.
    let [width, height] = size(scale);
    let fits = (MAX_WIDTH as f32 / width).min(MAX_HEIGHT as f32 / height);
    let [width, height] = if fits < 1.0 {
        size(scale * fits * 0.98)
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
