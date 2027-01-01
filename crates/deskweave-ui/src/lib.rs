// SPDX-License-Identifier: GPL-3.0-only
//! The window of Deskweave. It decides nothing: it shows a [`state::View`] and says what was pressed.
#![cfg_attr(not(test), warn(clippy::too_many_lines))]
slint::include_modules!();
pub mod frame;
// Only its tests: our copy of Slint uses it.
#[cfg(all(test, target_os = "macos"))]
#[path = "../../../vendor/i-slint-backend-winit/renderer/layer.rs"]
mod layer;
pub mod letters;
pub mod loads;
mod loom;
#[cfg(test)]
#[path = "../../deskweave-core/src/name_test.rs"]
mod name_test;
pub mod picture;
pub mod state;
pub mod walk;
pub mod words;

use slint::{ComponentHandle, Image, Model, ModelRc, Rgb8Pixel, SharedPixelBuffer, VecModel};
use std::cell::RefCell;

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
    say.set_add_first(words::ADD_FIRST.into());
    say.set_settings(words::SETTINGS.into());
    say.set_edit(words::EDIT.into());
    say.set_close(words::CLOSE.into());
    say.set_minimize(words::MINIMIZE.into());
    say.set_maximize(words::MAXIMIZE.into());
    say.set_restore(words::RESTORE.into());
    say.set_undo(words::UNDO.into());
    say.set_or_drop(words::OR_DROP.into());
    say.set_let_go(words::LET_GO.into());
    say.set_places(list(words::PLACES));
    say.set_looks(list(words::LOOKS));
    say.set_spots(list(words::SPOTS));
    say.set_address(words::walk::ITS_ADDRESS.into());
    loom::set_up(&app);
    app.global::<Do>().on_digit(|text, at| {
        let sign = text.chars().nth(at.max(0) as usize);
        sign.map(String::from).unwrap_or_default().into()
    });
    // The last pictures: all computers of the map, or both halves, in one size and the one before.
    // Of large ones only the one before, which is the other half: at 4K each takes megabytes.
    let made = RefCell::new(Vec::<((Shades, i32, i32, [f32; 4], Course), Image)>::new());
    app.global::<Pictures>()
        .on_ribbon(move |shades, width, height, x, y, wide, high, runs| {
            let key = (shades, width, height, [x, y, wide, high], runs);
            let mut made = made.borrow_mut();
            if let Some(there) = made.iter().find(|m| m.0 == key) {
                return there.1.clone();
            }
            let image = ribbon(&key.0, width, height, key.3, runs);
            made.truncate(if width * height > 250_000 { 1 } else { 11 });
            made.insert(0, (key, image.clone()));
            image
        });
    Ok(app)
}

/// A piece of the world of the ribbon. Its middle is the middle of this computer, whose screen is 265 by 163 there.
/// A phone has a world of its own, 150 by 300.
/// Each point is worked out by itself, from how far it is from the middle of the ribbon: so the edges are smooth
/// and the shadow is soft without drawing anything twice.
fn ribbon(
    shades: &Shades,
    width: i32,
    height: i32,
    [x, y, wide, high]: [f32; 4],
    runs: Course,
) -> Image {
    let (width, height) = (width.max(1) as u32, height.max(1) as u32);
    let (step_x, step_y) = (wide / width as f32, high / height as f32);
    let tones = [shades.darkest, shades.dark, shades.light, shades.lightest]
        .map(|c| [c.red(), c.green(), c.blue()].map(f32::from));
    // 0 is the darkest, 1 the lightest.
    let shade = |light: f32| {
        let at = light * 3.0;
        let i = (at as usize).min(2);
        mix(tones[i], tones[i + 1], at - i as f32)
    };
    let beside = |dim: f32| {
        let middle = |x: f32| {
            let x = x + 132.5;
            23.0 * (x / 92.0 + 0.5).sin() + 6.0 * (x / 41.0).sin() - 1.5
        };
        let bands = BANDS.map(|b| shade(b * dim));
        Strand::new(middle, (x, step_x, width), bands, 17.5, (2.0, 6.0))
    };
    let upright = |dim: f32| {
        let mut bands = BANDS.map(|b| shade(b * dim));
        bands.reverse();
        let along = (y, step_y, height);
        if runs == Course::Phone {
            let middle = |y: f32| 25.0 * ((y + 150.0) / 48.0 + 0.4).sin();
            Strand::new(middle, along, bands, 15.0, (6.0, 2.0))
        } else {
            let middle = |y: f32| 24.0 * (y / 58.0 + 0.35).sin();
            Strand::new(middle, along, bands, 17.5, (6.0, 2.0))
        }
    };
    // On a light ground the same shadow would look much darker. Green is most of what we see as light.
    let dark = ((255.0 - tones[0][1]) * 0.0024).min(0.32);
    // The one that passes under the other is a little darker.
    let (under, over) = match runs {
        Course::Beside => (None, Some(beside(1.0))),
        Course::Upright | Course::Phone => (Some(upright(1.0)), None),
        Course::Both => (Some(upright(0.84)), Some(beside(1.0))),
    };
    let (top, bottom) = (shade(0.24), shade(0.0));
    let mut picture = SharedPixelBuffer::<Rgb8Pixel>::new(width, height);
    let rows = picture.make_mut_slice().chunks_exact_mut(width as usize);
    for (j, row) in rows.enumerate() {
        let down = (j as f32 + 0.5) / height as f32;
        for (i, pixel) in row.iter_mut().enumerate() {
            let right = (i as f32 + 0.5) / width as f32;
            let mut colour = mix(top, bottom, (right * 0.4 + down) / 1.16);
            if let Some(under) = &under {
                under.paint(&mut colour, dark, j, x + right * wide);
            }
            if let Some(over) = &over {
                over.paint(&mut colour, dark, i, y + down * high);
            }
            *pixel = colour.map(|c| (c + 0.5) as u8).into();
        }
    }
    Image::from_rgb8(picture)
}

/// How light each band is.
const BANDS: [f32; 5] = [0.98, 0.74, 0.54, 0.82, 0.62];

fn mix(a: [f32; 3], b: [f32; 3], share: f32) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * share)
}

/// One ribbon through a picture. All lengths are those of the world.
struct Strand {
    /// For each pixel along it: where its middle is, how steep it is there, and by how much a way straight across
    /// it is shorter than one straight down.
    middle: Vec<(f32, f32, f32)>,
    step: f32,
    bands: [[f32; 3]; 5],
    band: f32,
    /// Where the shadow falls, along the ribbon and across.
    shadow: (f32, f32),
}

impl Strand {
    fn new(
        middle: impl Fn(f32) -> f32,
        (from, step, count): (f32, f32, u32),
        bands: [[f32; 3]; 5],
        band: f32,
        shadow: (f32, f32),
    ) -> Self {
        let points = (0..count).map(|i| {
            let at = from + (i as f32 + 0.5) * step;
            let steep = middle(at + 0.5) - middle(at - 0.5);
            (middle(at), steep, 1.0 / (1.0 + steep * steep).sqrt())
        });
        Self {
            middle: points.collect(),
            step,
            bands,
            band,
            shadow,
        }
    }

    /// `dark`: how much the shadow takes away. `along`: which pixel. `across`: where in the world.
    fn paint(&self, colour: &mut [f32; 3], dark: f32, along: usize, across: f32) {
        let (middle, steep, shorter) = self.middle[along];
        // As if the ribbon were straight here. That is wrong by less than a twentieth of a band.
        let off = (across - middle) * shorter;
        let half = 2.5 * self.band;
        if off.abs() > half + 17.0 {
            return;
        }
        // From here on in pixels, so that each edge is one pixel soft.
        let (at, band) = ((off + half) / self.step, self.band / self.step);
        let cover = (at + 0.5).clamp(0.0, 1.0) * (5.0 * band - at + 0.5).clamp(0.0, 1.0);
        if cover < 1.0 {
            let away = off - (self.shadow.1 - self.shadow.0 * steep) * shorter;
            let near = ((half + 11.0 - away.abs()) * 0.0825).clamp(0.0, 1.0);
            *colour = colour.map(|c| c * (1.0 - near * dark));
        }
        let edge = ((at / band + 0.5) as usize).clamp(1, 4);
        let next = (at - edge as f32 * band + 0.5).clamp(0.0, 1.0);
        let tone = mix(self.bands[edge - 1], self.bands[edge], next);
        *colour = mix(*colour, tone, cover);
    }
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

pub fn show(app: &App, mut view: state::View) {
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
    // Never two that move.
    let works = |l: &Line| matches!(l.state, Switch::Working | Switch::Stopping);
    let alone = view.page != Page::Pair && !view.right.lines.iter().any(works);
    // A page takes the place of the map in a narrow window (`narrow` in app.slint).
    let window = app.window();
    let is_narrow = window.size().width as f32 <= 740.0 * window.scale_factor();
    let is_seen = view.page == Page::Map || !is_narrow;
    loads::go(app, view.sent, alone && is_seen);
    now.set_left(view.remains.into());
    let marks = std::mem::take(&mut view.scene.marks);
    now.set_marks(filled(now.get_marks(), marks));
    app.set_page(view.page);
    app.set_devices(filled(app.get_devices(), view.devices));
    app.set_shelf(filled(app.get_shelf(), view.shelf));
    app.set_leans_x(view.leans.0);
    app.set_leans_y(view.leans.1);
    app.set_said(view.said.into());
    app.set_bar(view.bar);
    app.set_sight(view.sight);
    app.set_note(view.note.into());
    app.set_notes(filled(app.get_notes(), view.notes));
    app.set_is_under(view.is_under);
    app.set_long_above(view.is_long[0]);
    app.set_long_below(view.is_long[1]);
    app.set_offer(view.offer.into());
    app.set_offers_first(view.is_first);
    app.global::<Do>().set_asks(!view.question.title.is_empty());
    app.set_answers(filled(app.get_answers(), view.question.presses));
    app.set_question_text(view.question.text.into());
    app.set_question(view.question.title.into());
    app.set_can_edit(view.can_edit);
    app.set_right(part(app.get_right(), view.right));
    let connects = view.page == Page::Pair;
    app.set_scene(scene(app.get_scene(), view.scene));
    let loom = app.global::<Loom>();
    if connects {
        loom.invoke_turn()
    } else {
        loom.invoke_gone()
    }
    let other_row = app.get_buttons() != view.row;
    app.set_buttons(view.row.into());
    if turned {
        app.invoke_turned();
    } else if other_row {
        app.invoke_waits();
    }
}

/// So that its last word never stands alone in a line. A path on its own line stays as it is.
fn joined(text: &str) -> slint::SharedString {
    let (said, file) = text.split_at(text.find('\n').unwrap_or(text.len()));
    match said.rsplit_once(' ') {
        Some((start, last)) => slint::format!("{start}\u{a0}{last}{file}"),
        None => text.into(),
    }
}

fn scene(old: Scene, new: walk::Scene) -> Scene {
    Scene {
        title: new.title.into(),
        text: joined(&new.text),
        presses: filled(old.presses, new.presses),
        shared: new.shared.into(),
        signs: filled(old.signs, new.signs),
        waits: new.waits,
        number: new.number.into(),
        is_address: new.is_address,
        places: new.places,
        has_field: new.field.is_some(),
        field: new.field.unwrap_or_default().into(),
        ropes: filled(old.ropes, new.ropes),
        ties: filled(old.ties, new.ties),
        tiles: filled(old.tiles, new.tiles),
        arrow: new.arrow,
        left_name: new.names[0].as_str().into(),
        right_name: new.names[1].as_str().into(),
    }
}

fn part(old: Part, new: state::Part) -> Part {
    let groups = [
        ("", new.lines, Image::default()),
        (words::MESSAGES, new.messages, Image::default()),
        (words::COPIED, new.copied, new.picture),
        (words::CAME, new.received, Image::default()),
    ];
    let groups = groups.into_iter().filter(|(_, lines, _)| !lines.is_empty());
    let groups = groups.map(|(title, lines, picture)| {
        let was = old.groups.iter().find(|group| group.title == title);
        Group {
            title: title.into(),
            lines: filled(was.unwrap_or_default().lines, lines),
            picture,
        }
    });
    let groups = groups.collect();
    Part {
        groups: filled(old.groups.clone(), groups),
        arrived: filled(old.arrived, new.arrived),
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
