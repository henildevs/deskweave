// SPDX-License-Identifier: GPL-3.0-only

//! What AppKit does by itself with a view, and what ours does not need.
//!
//! The green button moves it to a desktop of its own, with the help of a program that the fence keeps away. Here it does the same
//! as our own button. And for a view that takes text macOS shows help with typing beside the cursor, and offers to fill in names
//! and passwords. From macOS 26 on other programs draw that; the fence keeps them away, and AppKit asks for them again without a
//! pause, which costs a whole core. `winit` says of each view that it takes text. Ours takes only keys.
//!
//! And where the view is drawn, see `surface.rs`.

mod surface;

use std::ffi::CStr;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ClassBuilder, Imp, NSObject, Sel};
use objc2::{class, define_class, ffi, msg_send, sel};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGColor;
use objc2_quartz_core::{CALayer, kCAGravityResizeAspect};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

use surface::{Surface, quietly};

use super::face::{Area, Face, GROUND, Scene};
use crate::end::End;
use crate::tiles::Picture;

/// Words of AppKit: which button, and that there is no full screen of macOS (on, off).
const GREEN: usize = 2;
const OWN_DESKTOP: usize = 1 << 7;
const NO_OWN_DESKTOP: usize = 1 << 9;

static IS_PRESSED: AtomicBool = AtomicBool::new(false);

define_class!(
    // SAFETY: `NSObject` asks nothing of what is made from it, and there is no `Drop`.
    #[unsafe(super(NSObject))]
    pub struct Green;

    impl Green {
        #[unsafe(method(press:))]
        fn press(&self, _: Option<&AnyObject>) {
            IS_PRESSED.store(true, Ordering::Relaxed);
        }
    }
);

impl Green {
    pub fn new() -> Retained<Self> {
        // SAFETY: a plain object.
        unsafe { msg_send![<Self as objc2::ClassType>::class(), new] }
    }

    /// Again after each full screen: macOS may have made new buttons. The button does not keep this object alive.
    pub fn takes(&self, window: &Window) {
        let Some(view) = view(window) else { return };
        // SAFETY: plain calls of AppKit, in the main thread: no other has a `window` to give.
        unsafe {
            let all: Option<Retained<AnyObject>> = msg_send![view, window];
            let Some(all) = all else { return };
            let is: usize = msg_send![&*all, collectionBehavior];
            let is = is & !OWN_DESKTOP | NO_OWN_DESKTOP;
            let () = msg_send![&*all, setCollectionBehavior: is];
            let button: Option<Retained<AnyObject>> = msg_send![&*all, standardWindowButton: GREEN];
            if let Some(button) = button {
                let () = msg_send![&*button, setTarget: self];
                let () = msg_send![&*button, setAction: sel!(press:)];
            }
        }
    }
}

/// All that is seen. A picture that has to become larger is in a layer of its own, in its own size: macOS stretches it over the
/// room that it has, and it keeps its shape. Then the other one, above it, has only the bar, in the dots of the screen.
pub struct Dots {
    view: Retained<CALayer>,
    below: Surface,
    above: Surface,
}

impl Dots {
    pub fn new(window: &Window) -> Option<Self> {
        let view = view(window)?;
        // SAFETY: plain calls of AppKit.
        let view: Retained<CALayer> = unsafe {
            let () = msg_send![view, setWantsLayer: true];
            let view: Option<_> = msg_send![view, layer];
            view?
        };
        let (below, above) = (Surface::new(&view), Surface::new(&view));
        // SAFETY: a word of the system.
        below
            .layer
            .setContentsGravity(unsafe { kCAGravityResizeAspect });
        Some(Self { view, below, above })
    }

    /// `new` are the areas of the view that look different, `None` is all of it. With `stretches` the picture has the size of
    /// its own.
    pub fn draw(
        &mut self,
        face: &Face,
        scene: &Scene,
        (picture, stretches): (Option<&Picture>, bool),
        new: Option<&[Area]>,
    ) -> Result<(), End> {
        // All at once: what is new, and its place. Otherwise the bar could be seen over the whole view for a moment.
        let mut is = Ok(());
        quietly(|| is = self.draw_all(face, scene, (picture, stretches), new));
        is
    }

    fn draw_all(
        &mut self,
        face: &Face,
        scene: &Scene,
        (picture, stretches): (Option<&Picture>, bool),
        new: Option<&[Area]>,
    ) -> Result<(), End> {
        let Some(picture) = picture.filter(|_| stretches) else {
            let paints = |dots: &mut [u32], area| face.draw(scene, picture, dots, area);
            (self.above).draw((scene.width, scene.height), new, paints)?;
            if new.is_none() {
                quietly(|| self.fits(&self.above.layer, scene, scene.all()));
            }
            self.below.clear();
            return Ok(());
        };
        let bar = face.bar_area(scene);
        let alone = Scene {
            width: picture.width.into(),
            height: picture.height.into(),
            is_full: true,
            has_bar: false,
            from: (0, 0),
            ..scene.clone()
        };
        // The areas are those of a picture that is not stretched.
        let start = face.on_view(scene, picture, alone.all());
        let parts = new.map(|new| {
            let parts = new.iter().filter(|area| **area != bar).map(|area| Area {
                x: area.x - start.x,
                y: area.y - start.y,
                ..*area
            });
            parts.collect::<Vec<_>>()
        });
        if parts.as_ref().is_none_or(|parts| !parts.is_empty()) {
            let paints = |dots: &mut [u32], area| face.draw(&alone, Some(picture), dots, area);
            (self.below).draw((alone.width, alone.height), parts.as_deref(), paints)?;
        }
        if new.is_none_or(|new| new.contains(&bar)) {
            if scene.has_bar {
                let alone = Scene {
                    height: bar.height,
                    ..scene.clone()
                };
                let paints = |dots: &mut [u32], area| face.draw(&alone, None, dots, area);
                (self.above).draw((bar.width, bar.height), None, paints)?;
            } else {
                self.above.clear();
            }
        }
        if new.is_none() {
            let ground = GROUND[usize::from(scene.is_dark)];
            let share = |shift: u32| CGFloat::from((ground >> shift) as u8) / 255.0;
            let ground = CGColor::new_srgb(share(16), share(8), share(0), 1.0);
            quietly(|| {
                self.fits(&self.below.layer, scene, face.room(scene));
                self.below.layer.setBackgroundColor(Some(&ground));
                self.fits(&self.above.layer, scene, bar);
            });
        }
        Ok(())
    }

    /// Nothing was drawn for a while.
    pub fn rest(&mut self) {
        self.below.rest();
        self.above.rest();
    }

    /// Gives a layer this area of the view. Its measures are not in dots, and begin at the bottom if nobody has turned them.
    fn fits(&self, layer: &CALayer, scene: &Scene, area: Area) {
        let all = self.view.bounds().size;
        let one = |dots: i32| f64::from(dots) * all.height / f64::from(scene.height.max(1));
        let (y, height) = (one(area.y), one(area.height));
        let y = if self.view.contentsAreFlipped() {
            y
        } else {
            all.height - y - height
        };
        let (place, size) = (CGPoint::new(0.0, y), CGSize::new(all.width, height));
        layer.setFrame(CGRect::new(place, size));
    }
}

pub fn was_pressed() -> bool {
    IS_PRESSED.swap(false, Ordering::Relaxed)
}

fn view(window: &Window) -> Option<&AnyObject> {
    match window.window_handle().ok()?.as_raw() {
        // SAFETY: it lives as long as `window`.
        RawWindowHandle::AppKit(handle) => Some(unsafe { handle.ns_view.cast().as_ref() }),
        _ => None,
    }
}

fn string(text: &CStr) -> Option<Retained<AnyObject>> {
    // SAFETY: a plain call of Foundation, and the text ends with a zero.
    unsafe { msg_send![class!(NSString), stringWithUTF8String: text.as_ptr()] }
}

/// The menu of the app. That of `winit` has the name of the program, and entries for which the view would need other programs.
pub fn has_a_menu() {
    // SAFETY: plain calls of AppKit, in the main thread, where the app was made.
    unsafe {
        let bar: Retained<AnyObject> = msg_send![class!(NSMenu), new];
        let menu: Retained<AnyObject> = msg_send![class!(NSMenu), new];
        let add = |to: &AnyObject, name, does: Option<Sel>, key| -> Retained<AnyObject> {
            let (name, key) = (string(name), string(key));
            msg_send![to, addItemWithTitle: name.as_deref(), action: does, keyEquivalent: key.as_deref()]
        };
        add(&menu, c"Hide Weave Screen", Some(sel!(hide:)), c"h");
        add(&menu, c"Quit Weave Screen", Some(sel!(terminate:)), c"q");
        let first = add(&bar, c"", None, c"");
        let () = msg_send![&*first, setSubmenu: &*menu];
        let app: Retained<AnyObject> = msg_send![class!(NSApplication), sharedApplication];
        let () = msg_send![&*app, setMainMenu: &*bar];
    }
}

/// Where the view has its text from. It lives as long as the program.
static TEXT: AtomicPtr<AnyObject> = AtomicPtr::new(std::ptr::null_mut());

extern "C-unwind" fn nothing(_: &AnyObject, _: Sel) {}

extern "C-unwind" fn text(_: &AnyObject, _: Sel) -> *mut AnyObject {
    TEXT.load(Ordering::Relaxed)
}

/// Words of AppKit, only for this program and as long as it runs. `a_person_can_use_the_view` is red when they change.
const FILLS_IN: [&CStr; 2] = [
    c"_NSEnableTextInputContextBasedAutoFill",
    c"_NSAutoFillOrSystemInsertMenuEnabled",
];

/// Before it is seen for the first time. There is only one view.
pub fn takes_no_text(window: &Window) {
    // SAFETY: plain calls of Foundation, and each text ends with a zero.
    unsafe {
        let all: Retained<AnyObject> = msg_send![class!(NSMutableDictionary), new];
        let no: Retained<AnyObject> = msg_send![class!(NSNumber), numberWithBool: false];
        for name in FILLS_IN {
            let () = msg_send![&*all, setObject: &*no, forKey: string(name).as_deref()];
        }
        let ours: Retained<AnyObject> = msg_send![class!(NSUserDefaults), standardUserDefaults];
        let () = msg_send![&*ours, registerDefaults: &*all];
    }
    let (Some(view), Some(mut never)) = (
        view(window),
        ClassBuilder::new(c"DeskweaveNoText", class!(NSTextInputContext)),
    ) else {
        return;
    };
    // `winit` asks it which keyboard is chosen, so there has to be one. It only never begins.
    type Text = extern "C-unwind" fn(&AnyObject, Sel) -> *mut AnyObject;
    // SAFETY: both have the arguments and the result of the methods whose place they take, and `view` is one of AppKit.
    unsafe {
        never.add_method(sel!(activate), nothing as extern "C-unwind" fn(_, _));
        let new: objc2::rc::Allocated<AnyObject> = msg_send![never.register(), alloc];
        let new: Option<Retained<AnyObject>> = msg_send![new, initWithClient: view];
        let Some(new) = new else { return };
        TEXT.store(Retained::into_raw(new), Ordering::Relaxed);
        let class = std::ptr::from_ref(view.class()).cast_mut();
        let text = std::mem::transmute::<Text, Imp>(text);
        ffi::class_addMethod(class, sel!(inputContext), text, c"@@:".as_ptr());
    }
}

/// For `rounds.rs`: both layers without a view.
#[cfg(test)]
impl Dots {
    pub fn alone() -> Self {
        let view = CALayer::new();
        let (below, above) = (Surface::new(&view), Surface::new(&view));
        Self { view, below, above }
    }

    pub fn draws(
        &mut self,
        face: &Face,
        scene: &Scene,
        what: (Option<&Picture>, bool),
        new: Option<&[Area]>,
    ) {
        let size = CGSize::new(scene.width.into(), scene.height.into());
        self.view
            .setBounds(CGRect::new(CGPoint::new(0.0, 0.0), size));
        self.draw(face, scene, what, new).expect("it is drawn");
    }

    pub fn is_like(&self, other: &Self) -> bool {
        self.below.stands() == other.below.stands() && self.above.stands() == other.above.stands()
    }

    /// Nothing but what is seen is left.
    pub fn rests(&mut self) {
        self.rest();
        assert!(!self.below.has_others() && !self.above.has_others());
    }

    pub fn is_read(&self, toss: &mut dyn FnMut() -> bool) {
        self.below.is_read(&mut *toss);
        self.above.is_read(toss);
    }
}
