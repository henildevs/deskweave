// SPDX-License-Identifier: GPL-3.0-only

//! The pointers over the view, for a Wayland desktop that does not draw them for us, as GNOME before 47. `winit` reads
//! their files only when the pointer comes in, and behind the fence it may read none: there would be no pointer at all.

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, QueueHandle};
use winit::event_loop::ActiveEventLoop;
use winit::window::{CursorIcon, CustomCursor, CustomCursorSource};
use xcursor::CursorTheme;
use xcursor::parser::{Image, parse_xcursor};

/// All that the view uses.
const ICONS: [CursorIcon; 10] = [
    CursorIcon::Default,
    CursorIcon::Pointer,
    CursorIcon::NResize,
    CursorIcon::EResize,
    CursorIcon::SResize,
    CursorIcon::WResize,
    CursorIcon::NeResize,
    CursorIcon::NwResize,
    CursorIcon::SeResize,
    CursorIcon::SwResize,
];

/// Both sides are a multiple of it: on a display with a scale of 2, 3 or 4 another size would end the connection.
const STEP: u32 = 12;

/// Empty where the desktop draws them itself. One that has no file is left out.
pub fn load(events: &ActiveEventLoop, scale: f64) -> Vec<(CursorIcon, CustomCursor)> {
    if desktop_draws_them() {
        return Vec::new();
    }
    // The same two names, and the same sizes without them, as in `winit`.
    let theme = std::env::var("XCURSOR_THEME").unwrap_or_else(|_| "default".into());
    let size = std::env::var("XCURSOR_SIZE").ok();
    let size = size.and_then(|s| s.parse().ok()).unwrap_or(24.0);
    let theme = CursorTheme::load(&theme);
    let read = |icon: &CursorIcon| {
        let mut names = std::iter::once(icon.name()).chain(icon.alt_names().iter().copied());
        let file = std::fs::read(names.find_map(|name| theme.load_icon(name))?).ok()?;
        let images = parse_xcursor(&file)?;
        let away = |image: &&Image| (f64::from(image.size) - size * scale).abs();
        let best = images.iter().min_by(|a, b| away(a).total_cmp(&away(b)))?;
        Some((*icon, events.create_custom_cursor(source(best)?)))
    };
    ICONS.iter().filter_map(read).collect()
}

/// In the file it is blue, green, red, already multiplied with how much of it is there. `winit` wants the opposite.
fn source(image: &Image) -> Option<CustomCursorSource> {
    let (pixels, width, height) = pixels(image)?;
    let at = |place: u32| place.try_into().ok();
    CustomCursor::from_rgba(pixels, width, height, at(image.xhot)?, at(image.yhot)?).ok()
}

fn pixels(image: &Image) -> Option<(Vec<u8>, u16, u16)> {
    let row = image.width as usize * 4;
    let wide = image.width.next_multiple_of(STEP);
    let high = image.height.next_multiple_of(STEP);
    let (width, height) = (wide.try_into().ok()?, high.try_into().ok()?);
    let mut all = vec![0; wide as usize * high as usize * 4];
    let rows = all.chunks_exact_mut(wide as usize * 4);
    for (to, from) in rows.zip(image.pixels_rgba.chunks_exact(row.max(4))) {
        for (to, from) in to
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(from.as_chunks::<4>().0)
        {
            let much = u32::from(from[3]);
            let whole = |part: u8| (u32::from(part) * 255).div_ceil(much.max(1)).min(255) as u8;
            to.copy_from_slice(&[whole(from[2]), whole(from[1]), whole(from[0]), from[3]]);
        }
    }
    Some((all, width, height))
}

fn desktop_draws_them() -> bool {
    let Ok(desktop) = Connection::connect_to_env() else {
        return false;
    };
    registry_queue_init::<Nothing>(&desktop).is_ok_and(|(globals, _)| {
        let is_it =
            |g: &wayland_client::globals::Global| g.interface == "wp_cursor_shape_manager_v1";
        globals.contents().with_list(|all| all.iter().any(is_it))
    })
}

struct Nothing;

impl Dispatch<WlRegistry, GlobalListContents> for Nothing {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pointer_keeps_its_colours_and_its_place() {
        let image = Image {
            size: 24,
            width: 1,
            height: 2,
            xhot: 0,
            yhot: 1,
            delay: 0,
            pixels_rgba: vec![10, 20, 30, 255, 0, 64, 128, 128],
            pixels_argb: Vec::new(),
        };
        let (pixels, width, height) = pixels(&image).unwrap();
        assert_eq!((width, height), (12, 12));
        assert_eq!(pixels[..8], [30, 20, 10, 255, 0, 0, 0, 0]);
        assert_eq!(pixels[48..56], [255, 128, 0, 128, 0, 0, 0, 0]);
        assert!(pixels[96..].iter().all(|&part| part == 0));
        assert!(source(&image).is_some());
    }
}
