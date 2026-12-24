// SPDX-License-Identifier: GPL-3.0-only
//! The window of Deskweave. It decides nothing: it shows a [`state::View`] and says what was pressed.
#![cfg_attr(not(test), warn(clippy::too_many_lines))]
slint::include_modules!();
#[cfg(test)]
#[path = "../../deskweave-core/src/name_test.rs"]
mod name_test;
pub mod picture;
pub mod state;
pub mod words;

use slint::{
    Color, ComponentHandle, Image, Model, ModelRc, Rgb8Pixel, SharedPixelBuffer, VecModel,
};
use std::cell::RefCell;
use zeno::{Mask, Stroke, Transform};

/// By this name a desktop finds `packaging/deskweave.desktop`, and in it the icon of the window.
const APP_ID: &str = "deskweave";

/// A window with the words that never change.
pub fn window() -> Result<App, slint::PlatformError> {
    let app = App::new()?;
    slint::set_xdg_app_id(APP_ID)?;
    let say = app.global::<Say>();
    say.set_program(words::PROGRAM.into());
    say.set_desk(words::DESK.into());
    say.set_back(words::BACK.into());
    say.set_add(words::ADD.into());
    say.set_settings(words::SETTINGS.into());
    say.set_edit(words::EDIT.into());
    say.set_close(words::CLOSE.into());
    say.set_undo(words::UNDO.into());
    say.set_or_drop(words::OR_DROP.into());
    say.set_let_go(words::LET_GO.into());
    say.set_example(words::EXAMPLE.into());
    say.set_messages(words::MESSAGES.into());
    say.set_copied(words::COPIED.into());
    say.set_received(words::CAME.into());
    say.set_places(list(words::PLACES));
    say.set_looks(list(words::LOOKS));
    say.set_spots(list(words::SPOTS));
    // The last pictures: all computers of the map, or both halves, in one size and the one before.
    // Of large ones only the one before, which is the other half: at 4K each takes megabytes.
    let made = RefCell::new(Vec::<((Shades, i32, i32, [f32; 4]), Image)>::new());
    app.global::<Pictures>()
        .on_ribbon(move |shades, width, height, x, y, wide, high| {
            let key = (shades, width, height, [x, y, wide, high]);
            let mut made = made.borrow_mut();
            if let Some(there) = made.iter().find(|m| m.0 == key) {
                return there.1.clone();
            }
            let image = ribbon(&key.0, width, height, key.3);
            made.truncate(if width * height > 250_000 { 1 } else { 11 });
            made.insert(0, (key, image.clone()));
            image
        });
    Ok(app)
}

/// Five bands, each with a darker edge. The renderer of the window would draw them anew at every change.
fn ribbon(shades: &Shades, width: i32, height: i32, [x, y, wide, high]: [f32; 4]) -> Image {
    let (width, height) = (width.max(1) as u32, height.max(1) as u32);
    let place =
        Transform::translation(-x, -y).then_scale(width as f32 / wide, height as f32 / high);
    let mut picture = SharedPixelBuffer::<Rgb8Pixel>::new(width, height);
    let rgb = |c: Color| [c.red(), c.green(), c.blue()];
    let edge = rgb(shades.darkest);
    let pixels = picture.make_mut_slice();
    pixels.fill(edge.into());
    let mut cover = vec![0; pixels.len()];
    for (way, thick, tone) in [
        (
            "M-80 400C120 250 300 500 520 350S860 150 1100 290",
            118.0,
            shades.dark,
        ),
        (
            "M-80 250C160 430 330 140 540 290S840 470 1100 350",
            84.0,
            shades.light,
        ),
        (
            "M330-80C470 90 380 250 500 320S640 520 560 720",
            96.0,
            shades.dark,
        ),
        (
            "M640-80C520 120 640 220 520 330S380 520 470 720",
            60.0,
            shades.lightest,
        ),
        (
            "M-80 330C200 330 300 330 520 320S800 300 1100 320",
            34.0,
            shades.lightest,
        ),
    ] {
        for (thick, tone, share) in [(thick + 9.0, edge, 89), (thick, rgb(tone), 255)] {
            cover.fill(0);
            Mask::new(way)
                .style(Stroke::new(thick))
                .transform(Some(place))
                .size(width, height)
                .render_into(&mut cover, None);
            for (pixel, cover) in pixels.iter_mut().zip(&cover) {
                let new = u32::from(*cover) * share / 255;
                let mix = |old: u8, tone: u8| {
                    ((u32::from(old) * (255 - new) + u32::from(tone) * new) / 255) as u8
                };
                *pixel = [
                    mix(pixel.r, tone[0]),
                    mix(pixel.g, tone[1]),
                    mix(pixel.b, tone[2]),
                ]
                .into();
            }
        }
    }
    Image::from_rgb8(picture)
}

fn list(words: &[&str]) -> ModelRc<slint::SharedString> {
    ModelRc::new(words.iter().map(|w| (*w).into()).collect::<VecModel<_>>())
}

/// Those on the map say it as soon as the loop goes on. Until then: nobody.
pub fn ask_who_is_under(app: &App) {
    let drag = app.global::<Drag>();
    drag.set_on(Default::default());
    // Never one that they may still have: this may come twice before they answer.
    drag.set_turn(drag.get_turn().wrapping_add(1) & i32::MAX);
}

/// The window is about to close: a name that is still being typed counts, as after a press on Close.
pub fn end_typing(app: &App) {
    let window = app.global::<Do>();
    window.set_downs(window.get_downs().wrapping_add(1));
    slint::platform::update_timers_and_animations(); // lets the field hear of it
}

pub fn show(app: &App, view: state::View) {
    let turned = app.get_turn() != view.turn;
    app.set_turn(view.turn.into());
    let ids = |rows: ModelRc<Device>| rows.iter().map(|d| d.id).collect::<Vec<_>>();
    let there = |rows: &[Device]| rows.iter().map(|d| d.id.clone()).collect::<Vec<_>>();
    if ids(app.get_devices()) != there(&view.devices) || ids(app.get_shelf()) != there(&view.shelf)
    {
        app.global::<Do>().set_held(Default::default());
    }
    app.global::<Do>().set_can_place(view.can_place);
    app.global::<Do>().set_can_add(view.can_add);
    let drag = app.global::<Drag>();
    ask_who_is_under(app);
    drag.set_over(view.drag.is_some());
    drag.set_other(view.drag.unwrap_or_default().into());
    let now = app.global::<Now>();
    now.set_part(view.sent);
    now.set_left(view.remains.into());
    app.set_page(view.page);
    app.set_devices(filled(app.get_devices(), view.devices));
    app.set_shelf(filled(app.get_shelf(), view.shelf));
    app.set_leans_x(view.leans.0);
    app.set_leans_y(view.leans.1);
    app.set_said(view.said.into());
    app.set_bar(view.bar);
    app.set_can_edit(view.can_edit);
    app.set_left(part(app.get_left(), view.left));
    app.set_right(part(app.get_right(), view.right));
    if turned {
        app.invoke_turned();
    }
}

fn part(old: Part, new: state::Part) -> Part {
    Part {
        lines: filled(old.lines, new.lines),
        messages: filled(old.messages, new.messages),
        copied: filled(old.copied, new.copied),
        received: filled(old.received, new.received),
        files: filled(old.files, new.files),
        theirs: filled(old.theirs, new.theirs),
        presses: filled(old.presses, new.presses),
        ..new.said
    }
}

/// Changes only the rows that differ, so that a button stays the same button under the finger, and
/// a transfer costs only its own rows.
fn filled<T: Clone + PartialEq + 'static>(old: ModelRc<T>, new: Vec<T>) -> ModelRc<T> {
    let Some(rows) = old.as_any().downcast_ref::<VecModel<T>>() else {
        return ModelRc::new(VecModel::from(new));
    };
    while rows.row_count() > new.len() {
        rows.remove(rows.row_count() - 1);
    }
    for (i, row) in new.into_iter().enumerate() {
        match rows.row_data(i) {
            None => rows.push(row),
            Some(was) if was != row => rows.set_row_data(i, row),
            Some(_) => {}
        }
    }
    old
}

#[cfg(test)]
mod tests {
    use super::APP_ID;

    #[test]
    fn a_desktop_finds_the_icon_of_the_window() {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../packaging");
        let entry = std::fs::read_to_string(format!("{folder}/{APP_ID}.desktop"));
        let entry = entry.expect("a desktop file that is called like the ID of the window");
        for key in ["Icon", "StartupWMClass"] {
            let line = format!("{key}={APP_ID}");
            assert!(entry.lines().any(|l| l == line), "no line {line}");
        }
    }
}
