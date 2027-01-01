// SPDX-License-Identifier: GPL-3.0-only
//! The line on top of the app and its buttons, for each desktop that has more than the one for closing.
//! What does nothing there is left out.
use crate::{App, Frame, Shape, state::Act};
use slint::ComponentHandle;

/// As the one for closing everywhere, with both others beside it.
pub const THREE: Shape = Shape {
    line: 56.0,
    wide: 32.0,
    high: 32.0,
    gap: 4.0,
    icon: 24.0,
    thick: 1.4,
    corner: false,
    drawn: false,
    round: false,
    close: 1,
    maximize: 2,
    minimize: 3,
    maximizes: true,
};
/// Nothing can be put away there.
pub const TWO: Shape = Shape {
    minimize: 0,
    ..THREE
};
/// On Windows 10, which cannot draw them into our line.
pub const WINDOWS: Shape = Shape {
    line: 48.0,
    wide: 46.0,
    high: 48.0,
    gap: 0.0,
    thick: 1.0,
    corner: true,
    ..THREE
};
/// Windows 11 draws them there itself. Our line only leaves them their room, which is about 146 wide.
pub const WINDOWS_ITSELF: Shape = Shape {
    wide: 49.0,
    drawn: true,
    ..WINDOWS
};
/// A Mac draws three round ones at the left end of our line.
pub const MAC: Shape = Shape {
    line: 52.0,
    wide: 0.0,
    gap: 0.0,
    drawn: true,
    close: 0,
    maximize: 0,
    minimize: 0,
    ..THREE
};
/// As long as it has not said which ones it wants. [`gnome`] has them then.
pub const GNOME: Shape = Shape {
    line: 46.0,
    wide: 24.0,
    high: 24.0,
    gap: 13.0,
    icon: 20.0,
    thick: 2.0,
    round: true,
    maximize: 0,
    minimize: 0,
    ..THREE
};

/// `layout`: which buttons GNOME wants at the left, and after a colon those at the right. It has other words, too, that
/// mean nothing for us. The one for closing is always there.
pub fn gnome(layout: &str) -> Shape {
    let (left, right) = layout.split_once(':').unwrap_or((layout, ""));
    let mut shape = Shape { close: 0, ..GNOME };
    let sides: [(&mut dyn Iterator<Item = &str>, i32); 2] =
        [(&mut left.split(','), -1), (&mut right.rsplit(','), 1)];
    for (names, step) in sides {
        let mut next = step;
        for name in names {
            let place = match name {
                "close" => &mut shape.close,
                "minimize" => &mut shape.minimize,
                "maximize" => &mut shape.maximize,
                _ => continue,
            };
            if *place == 0 {
                *place = next;
                next += step;
            }
        }
    }
    if shape.close == 0 {
        shape.close = 1;
        for other in [&mut shape.minimize, &mut shape.maximize] {
            *other += i32::from(*other > 0);
        }
    }
    shape
}

/// What a double click on the line does there. The rest of what GNOME knows no app can do by itself.
pub fn twice(action: &str) -> Act {
    match action {
        "minimize" => Act::Minimize,
        // There are two more, for the height and the width alone. GNOME's own apps fill the screen with them, too.
        _ if action.starts_with("toggle-maximize") => Act::Maximize,
        _ => Act::None,
    }
}

/// Call it before the app is shown. Without it there is only the button for closing.
pub fn put(app: &App, shape: Shape) {
    app.global::<Frame>().set_shape(shape);
}

/// `None`: only closing works, or it is not known yet what fits there.
#[cfg(target_os = "linux")]
pub fn of_this_desktop() -> Option<Shape> {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    on(&desktop, |name| {
        std::env::var_os(name).is_some_and(|it| !it.is_empty())
    })
}

/// `has`: is this variable set?
#[cfg(target_os = "linux")]
fn on(desktop: &str, has: impl Fn(&str) -> bool) -> Option<Shape> {
    // Started from a console, sway and others do not say their name.
    let of = |socket, name| if has(socket) { name } else { "" };
    let known = [
        of("SWAYSOCK", "sway"),
        of("I3SOCK", "i3"),
        of("HYPRLAND_INSTANCE_SIGNATURE", "Hyprland"),
        of("NIRI_SOCKET", "niri"),
    ];
    let names: Vec<&str> = match desktop {
        "" => known.into(),
        _ => desktop.split(':').collect(),
    };
    let is = |name| names.contains(&name);
    match () {
        // They do neither. Hyprland offers to maximize, also where its settings refuse it.
        () if is("sway") || is("i3") || is("Hyprland") => None,
        () if is("GNOME") => Some(GNOME),
        () if is("KDE") && has("WAYLAND_DISPLAY") => None,
        () if is("niri") => Some(TWO),
        () => Some(THREE),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn a_desktop_has_only_the_buttons_that_work() {
        for (desktop, set, expected) in [
            ("sway", "", None),
            ("sway:wlroots", "", None),
            ("", "SWAYSOCK", None),
            ("i3", "", None),
            ("", "I3SOCK", None),
            ("Hyprland", "WAYLAND_DISPLAY", None),
            ("", "HYPRLAND_INSTANCE_SIGNATURE", None),
            ("niri", "WAYLAND_DISPLAY", Some(TWO)),
            ("", "NIRI_SOCKET", Some(TWO)),
            ("GNOME", "", Some(GNOME)),
            ("ubuntu:GNOME", "WAYLAND_DISPLAY", Some(GNOME)),
            ("KDE", "WAYLAND_DISPLAY", None),
            ("KDE", "", Some(THREE)),
            ("XFCE", "", Some(THREE)),
            // The name counts: this one was only started from sway.
            ("XFCE", "SWAYSOCK", Some(THREE)),
            ("", "", Some(THREE)),
        ] {
            assert_eq!(on(desktop, |it| it == set), expected, "{desktop} {set}");
        }
    }
    #[test]
    fn the_buttons_stand_where_gnome_wants_them() {
        // From the left: what it says, and where the ones for closing, minimizing and maximizing are.
        for (layout, places) in [
            // GNOME itself, and Ubuntu.
            ("appmenu:close", (1, 0, 0)),
            (":minimize,maximize,close", (1, 3, 2)),
            // As on a Mac, and one at each side.
            ("close,minimize,maximize:", (-1, -2, -3)),
            ("close:maximize", (-1, 0, 1)),
            ("icon,minimize:menu,maximize,spacer,close", (1, -1, 2)),
            // Without a colon all are at the left.
            ("close,maximize", (-1, 0, -2)),
            // The one for closing is always there.
            ("", (1, 0, 0)),
            (":", (1, 0, 0)),
            ("minimize:maximize", (1, -1, 2)),
            ("minimize,maximize:", (1, -1, -2)),
            // Nobody means this.
            ("close,close:close,close", (-1, 0, 0)),
            ("::close", (1, 0, 0)),
            ("Close; drop table,\n\u{1f600}:,,,", (1, 0, 0)),
        ] {
            let it = gnome(layout);
            assert_eq!((it.close, it.minimize, it.maximize), places, "{layout}");
        }
    }

    #[test]
    fn a_double_click_does_what_gnome_has_set() {
        for (action, does) in [
            ("toggle-maximize", Act::Maximize),
            ("toggle-maximize-vertically", Act::Maximize),
            ("minimize", Act::Minimize),
            ("none", Act::None),
            ("lower", Act::None),
            ("", Act::None),
        ] {
            assert_eq!(twice(action), does, "{action}");
        }
    }
}
