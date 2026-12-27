// SPDX-License-Identifier: GPL-3.0-only
//! The sentences of the view of another screen as small pictures. The program that shows it has no letters of its own.
use crate::{Letters, words};
use deskweave_core::screen_line::{MAX_HEIGHT, MAX_WIDTH, Word, Words, base64};
use slint::{ComponentHandle, PhysicalSize, PlatformError};
use std::{cell::RefCell, collections::HashMap};

/// All of them. `it`: the name of the other computer. `scale`: that of the screen where the view opens.
pub fn drawn(it: &str, scale: f32) -> Result<Words, PlatformError> {
    let sheet = Letters::new()?;
    let sentences = words::of_the_view(it).into_iter();
    let drawn = sentences.map(|(name, title, line)| {
        sheet.set_name(title.into());
        sheet.set_line(line.into());
        Ok((name.to_owned(), draw(&sheet, scale)?))
    });
    drawn.collect()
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
