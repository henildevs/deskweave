// SPDX-License-Identifier: GPL-3.0-only
//! The window of Deskweave. It decides nothing: it shows a [`state::View`] and says what was pressed.
slint::include_modules!();
pub mod state;
pub mod words;

use slint::{ComponentHandle, Model, ModelRc, VecModel};

/// A window with the words that never change.
pub fn window() -> Result<App, slint::PlatformError> {
    let app = App::new()?;
    // By this name a desktop finds the icon of the window.
    slint::set_xdg_app_id("deskweave")?;
    let say = app.global::<Say>();
    say.set_program(words::PROGRAM.into());
    say.set_desk(words::DESK.into());
    say.set_back(words::BACK.into());
    say.set_add(words::ADD.into());
    say.set_settings(words::SETTINGS.into());
    say.set_edit(words::EDIT.into());
    say.set_close(words::CLOSE.into());
    say.set_undo(words::UNDO.into());
    say.set_places(list(words::PLACES));
    say.set_looks(list(words::LOOKS));
    say.set_spots(list(words::SPOTS));
    Ok(app)
}

fn list(words: &[&str]) -> ModelRc<slint::SharedString> {
    ModelRc::new(words.iter().map(|w| (*w).into()).collect::<VecModel<_>>())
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
    app.set_page(view.page);
    app.set_devices(filled(app.get_devices(), view.devices));
    app.set_shelf(filled(app.get_shelf(), view.shelf));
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
        files: filled(old.files, new.files),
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
