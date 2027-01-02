// SPDX-License-Identifier: GPL-3.0-only
//! The line on top of the app and its buttons, for each desktop that has more than the one for closing.
//! What does nothing there is left out.
use crate::{App, Frame, Shape, state::Act};
use slint::ComponentHandle;
#[cfg(target_os = "linux")]
use slint::{LogicalSize, PhysicalSize, WindowSize, winit_030::WinitWindowAccessor};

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
    framed: false,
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
    framed: true,
    close: 0,
    maximize: 0,
    minimize: 0,
    ..THREE
};
/// KDE has a bar of its own above our line.
pub const KDE: Shape = Shape {
    line: 40.0,
    wide: 32.0,
    gap: 4.0,
    ..MAC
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

/// While the app is open.
#[cfg(target_os = "linux")]
pub fn change(app: &App, shape: Shape) {
    if app.global::<Frame>().get_shape() != shape {
        put(app, shape);
        // Another button may lie under the pointer now.
        app.invoke_shifted();
    }
}

/// As large as the app opens elsewhere, in `app.slint`. With the bar of KDE it is not larger. KDE does not say how high that is: 36 is that
/// of its own look.
#[cfg(target_os = "linux")]
const WIDE: f32 = 1060.0;
#[cfg(target_os = "linux")]
const HIGH: f32 = 672.0;
#[cfg(target_os = "linux")]
const UNDER_A_BAR: f32 = HIGH - 36.0;

/// Puts on what fits this desktop. On KDE it gives what [`of_kde`] has to know.
#[cfg(target_os = "linux")]
pub fn start(app: &App) -> Option<Shape> {
    let ours = app.global::<Frame>().get_shape();
    let shape = of_this_desktop()?;
    put(app, shape.clone());
    (shape == KDE).then(|| {
        app.window().set_size(LogicalSize::new(WIDE, UNDER_A_BAR));
        ours
    })
}

/// `None`: only closing works.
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
        () if is("KDE") && has("WAYLAND_DISPLAY") => Some(KDE),
        () if is("niri") => Some(TWO),
        () => Some(THREE),
    }
}

/// KDE answers before the first picture, and again when it changes its mind. `ours`: for where it draws no bar.
#[cfg(target_os = "linux")]
pub fn of_kde(app: &App, ours: &Shape) {
    let told = app.window().with_winit_window(|window| {
        // If the library had to draw a bar, the app is larger than its picture.
        let whole = window.outer_size();
        let has_room = whole != window.inner_size();
        let has_bar = window.is_decorated() && !has_room;
        let shape = kde(has_bar, window.fullscreen().is_some(), ours);
        if !shape.framed {
            // Slint would say it later, and the library would have asked KDE for room for a bar of its own.
            window.set_decorations(false);
        }
        // The app gets that room, or it would be less high each time.
        let inner = window.inner_size().to_logical::<f32>(window.scale_factor());
        let size = (!shape.framed && has_room)
            .then(|| with_room((inner.width, inner.height), (whole.width, whole.height)));
        if size.is_some() && window.is_maximized() {
            // There only KDE gives a size, and it does when it is asked again.
            window.set_maximized(false);
            window.set_maximized(true);
        }
        (shape, size)
    });
    let Some((shape, size)) = told else { return };
    if let Some(size) = size {
        app.window().set_size(size);
    }
    change(app, shape);
}

/// At the start KDE has said no size yet: then the usual one. Else `whole`, which KDE or a person chose.
#[cfg(target_os = "linux")]
fn with_room(inner: (f32, f32), whole: (u32, u32)) -> WindowSize {
    match (inner.0 - WIDE).abs() < 1.0 && (inner.1 - UNDER_A_BAR).abs() < 1.0 {
        true => WindowSize::Logical(LogicalSize::new(WIDE, HIGH)),
        false => WindowSize::Physical(PhysicalSize::new(whole.0, whole.1)),
    }
}

/// In full screen there is no bar, but it comes back after that: the app must not ask KDE to leave it out.
#[cfg(target_os = "linux")]
fn kde(has_bar: bool, is_full: bool, ours: &Shape) -> Shape {
    match (has_bar, is_full) {
        (true, false) => KDE,
        (framed, _) => Shape {
            framed,
            ..ours.clone()
        },
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn where_kde_draws_no_bar_the_app_has_its_own_button() {
        let ours = TWO;
        assert_eq!(kde(true, false, &ours), KDE);
        for is_full in [false, true] {
            assert_eq!(kde(false, is_full, &ours), ours);
        }
        let full = kde(true, true, &ours);
        assert!(full.framed, "the bar would not come back");
        assert_eq!((full.line, full.close), (ours.line, ours.close));
    }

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
            ("KDE", "WAYLAND_DISPLAY", Some(KDE)),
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
    fn without_a_bar_of_kde_only_a_new_app_gets_the_usual_size() {
        // The library would put 4 around it, and 24 above that.
        let usual = WindowSize::Logical(LogicalSize::new(WIDE, HIGH));
        assert_eq!(with_room((1060.0, 636.0), (1068, 668)), usual);
        // At 125 percent.
        assert_eq!(with_room((1060.0, 636.0), (1335, 835)), usual);
        // Pulled by a person, half a screen, all of it.
        for (inner, whole) in [
            ((892.0, 568.0), (900, 600)),
            ((632.0, 688.0), (640, 720)),
            ((1060.0, 688.0), (1068, 720)),
            ((1272.0, 636.0), (1280, 668)),
        ] {
            let chosen = WindowSize::Physical(PhysicalSize::new(whole.0, whole.1));
            assert_eq!(with_room(inner, whole), chosen, "{inner:?}");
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
