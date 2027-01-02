// SPDX-License-Identifier: GPL-3.0-only
//! The line on top of the app and its buttons, for each desktop that has more than the one for closing.
//! What does nothing there is left out.
use crate::{App, Frame, Shape};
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
    minimizes: true,
    maximizes: true,
};
/// Nothing can be put away there.
pub const TWO: Shape = Shape {
    minimizes: false,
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
    minimizes: false,
    drawn: true,
    ..THREE
};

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
        () if is("GNOME") || is("KDE") && has("WAYLAND_DISPLAY") => None,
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
            ("GNOME", "", None),
            ("ubuntu:GNOME", "WAYLAND_DISPLAY", None),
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
}
