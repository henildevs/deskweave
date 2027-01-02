// SPDX-License-Identifier: GPL-3.0-only
//! The three round buttons of a Mac stand in the middle of our line. macOS draws them over our picture and hears what is
//! pressed there; we only give them their place. Should it refuse a part of that, they stand a little higher.
use block2::RcBlock;
use deskweave_ui::frame::MAC;
use deskweave_ui::{App, Look, Page, Theme, Tone};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, Imp, Sel};
use objc2::{available, ffi, sel};
use objc2_app_kit::*;
use objc2_foundation::{NSNotificationCenter, NSPoint, NSRect, NSSize, NSString, NSUserDefaults};
use slint::ComponentHandle;
use slint::winit_030::WinitWindowAccessor;
use slint::winit_030::winit::platform::macos::WindowAttributesExtMacOS;
use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::winit_030::winit::window::{Window, WindowAttributes};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

/// From the left edge to the first of them, as in programs of macOS with such a line.
const FIRST: f64 = 19.0;

/// Our picture lies below the whole title bar, which has no title and no colour of its own.
pub fn frame(window: WindowAttributes) -> WindowAttributes {
    window
        .with_titlebar_transparent(true)
        .with_title_hidden(true)
        .with_fullsize_content_view(true)
}

/// What lies there. `bar` is the whole title bar.
struct Bar {
    window: Retained<NSWindow>,
    bar: Retained<NSView>,
    /// Each with its distance from the left edge. Later it cannot be asked: macOS moves one after the other.
    buttons: [(Retained<NSView>, f64); 3],
}

fn view(window: &Window) -> Option<&NSView> {
    let RawWindowHandle::AppKit(handle) = window.window_handle().ok()?.as_raw() else {
        return None;
    };
    // SAFETY: winit gives its view, which lives as long as `window`, and only the main thread has one.
    Some(unsafe { handle.ns_view.cast().as_ref() })
}

/// While another program is in front macOS draws them in a grey that fits a light or a dark ground. It has to know which one
/// lies there: whoever chose another look for the app than for macOS, or opened a dark page, would hardly see them.
/// Not for the whole window: then the app would no longer hear of a new look of macOS.
/// In the function that draws, this would make the program 16 KB larger.
#[inline(never)]
pub fn look(app: &App) {
    thread_local!(static LOOK: Cell<Theme> = const { Cell::new(Theme::System) });
    // As `narrow` in app.slint: there the page of a device reaches to the left edge.
    let is_narrow = |window: &Window| {
        let size = window.inner_size().to_logical::<f64>(window.scale_factor());
        size.width <= 740.0
    };
    // Connecting and slate are dark in both looks.
    let on_dark = match app.get_page() {
        Page::Pair => true,
        Page::Side if app.get_right().tone == Tone::Slate => {
            app.window().with_winit_window(is_narrow) == Some(true)
        }
        _ => false,
    };
    // Before macOS 26 the grey for a light ground is the one that can be seen better on these.
    let theme = if on_dark && available!(macos = 26.0) {
        Theme::Dark
    } else {
        app.global::<Look>().get_theme()
    };
    if LOOK.get() == theme {
        return;
    }
    let look = match theme {
        Theme::System => None,
        // SAFETY: the names are those of macOS.
        Theme::Light => NSAppearance::appearanceNamed(unsafe { NSAppearanceNameAqua }),
        // SAFETY: see above.
        Theme::Dark => NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }),
    };
    app.window().with_winit_window(|window| {
        if let Some(bar) = view(window).and_then(NSView::window).and_then(Bar::of) {
            bar.bar.setAppearance(look.as_deref());
            LOOK.set(theme);
        }
    });
}

/// Call it once, when there is a window. From then on they keep their place.
pub fn take(window: &Window) {
    let Some((view, bar)) = view(window).and_then(|view| Some((view, Bar::of(view.window()?)?)))
    else {
        return;
    };
    keep_still(view);
    // macOS would keep one with a title bar, to open it again after a restart. That takes 1 MB of memory.
    bar.window.setRestorable(false);
    bar.lay();
    let bar = Rc::new(bar);
    let (this, later) = (bar.clone(), bar.clone());
    let now = RcBlock::new(move |_| this.lay());
    // Here macOS is in the middle of it: what we move now, it moves back.
    let soon = RcBlock::new(move |_| {
        let bar = later.clone();
        slint::Timer::single_shot(Duration::ZERO, move || bar.lay());
    });
    bar.bar.setPostsFrameChangedNotifications(true);
    // SAFETY: the names are those of macOS, and it calls the blocks where it moves them: in the main thread. It keeps
    // both, and the app has this one window until it ends.
    unsafe {
        let center = NSNotificationCenter::defaultCenter();
        let hear = |name, of: &AnyObject, does| {
            center.addObserverForName_object_queue_usingBlock(Some(name), Some(of), None, does);
        };
        hear(NSWindowDidResizeNotification, &bar.window, &now);
        hear(NSWindowDidExitFullScreenNotification, &bar.window, &now);
        hear(NSViewFrameDidChangeNotification, &bar.bar, &soon);
    }
}

impl Bar {
    fn of(window: Retained<NSWindow>) -> Option<Self> {
        let button = |it| {
            let it = window.standardWindowButton(it)?;
            let x = it.frame().origin.x;
            Some((Retained::into_super(Retained::into_super(it)), x))
        };
        let mut buttons = [
            button(NSWindowButton::CloseButton)?,
            button(NSWindowButton::MiniaturizeButton)?,
            button(NSWindowButton::ZoomButton)?,
        ];
        // SAFETY: what comes back is kept. macOS does not promise what lies around a button, so nothing else is done
        // with it if it is the whole window.
        let bar = unsafe { buttons[0].0.superview()?.superview()? };
        let first = buttons[0].1;
        buttons.iter_mut().for_each(|it| it.1 += FIRST - first);
        let is_all = window
            .contentView()
            .is_some_and(|ours| ours.isDescendantOf(&bar));
        (!is_all).then_some(Self {
            window,
            bar,
            buttons,
        })
    }

    /// macOS puts them back at each new size, after full screen, and when it likes to.
    fn lay(&self) {
        // There they lie in a bar of its own, which comes when the pointer is at the top.
        if (self.window.styleMask()).contains(NSWindowStyleMask::FullScreen) {
            return;
        }
        let line = f64::from(MAC.line);
        let was = self.bar.frame();
        let top = self.window.frame().size.height - line;
        let size = NSSize::new(was.size.width, line);
        let all = NSRect::new(NSPoint::new(was.origin.x, top), size);
        // Only what is elsewhere, or this would never end: each change is told.
        if was != all {
            self.bar.setFrame(all);
        }
        for (button, x) in &self.buttons {
            let was = button.frame();
            let at = NSPoint::new(*x, (line - was.size.height) / 2.0);
            if was.origin != at {
                button.setFrameOrigin(at);
            }
        }
    }
}

/// Else macOS moves the app, too, when somebody pulls at one of our own buttons in the line. Our line still moves it.
fn keep_still(view: &NSView) {
    extern "C-unwind" fn no(_: &NSView, _: Sel) -> Bool {
        Bool::NO
    }
    let class = std::ptr::from_ref(view.class()).cast_mut();
    // SAFETY: the class is that of winit's view alone, which does not answer this itself. What is added takes and gives
    // what macOS expects. Without it all goes on as before.
    unsafe {
        let does: Imp = std::mem::transmute(no as extern "C-unwind" fn(_, _) -> _);
        ffi::class_addMethod(class, sel!(mouseDownCanMoveWindow), does, c"B@:".as_ptr());
    }
}

/// What a double click on a title bar does, as the person has set it for all programs.
pub fn minimizes() -> bool {
    double_click("Minimize")
}

pub fn stays() -> bool {
    double_click("None")
}

fn double_click(is: &str) -> bool {
    let name = NSString::from_str("AppleActionOnDoubleClick");
    let set = NSUserDefaults::standardUserDefaults().stringForKey(&name);
    set.is_some_and(|set| set.to_string() == is)
}
