// SPDX-License-Identifier: GPL-3.0-only

//! What AppKit does by itself with a view, and what ours does not need.
//!
//! The green button moves it to a desktop of its own, with the help of a program that the fence keeps away. Here it does the same
//! as our own button. And for a view that takes text macOS shows help with typing beside the cursor, and offers to fill in names
//! and passwords. From macOS 26 on other programs draw that; the fence keeps them away, and AppKit asks for them again without a
//! pause, which costs a whole core. `winit` says of each view that it takes text. Ours takes only keys.
//!
//! And what macOS does better than we could: it makes a picture larger, with the graphics card.

use std::ffi::CStr;
use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ClassBuilder, Imp, NSObject, Sel};
use objc2::{class, define_class, ffi, msg_send, sel};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGColorSpace};
use objc2_quartz_core::{CALayer, CATransaction, kCAGravityResizeAspect};
use softbuffer::{Context, SoftBufferError, Surface};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

use super::Dots;
use super::face::{Area, Face, GROUND, Scene};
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

/// The picture in its own size, in a layer below the one that has all else. macOS stretches it over the room that it has, and
/// it keeps its shape. The bar above it keeps the dots of the screen.
pub struct Below {
    dots: Dots,
    view: Retained<CALayer>,
    layer: Retained<CALayer>,
    above: Retained<CALayer>,
    is_shown: bool,
}

impl Below {
    /// `None`: then the view makes it larger itself.
    pub fn new(window: &Rc<Window>) -> Result<Option<Self>, SoftBufferError> {
        let Some(view) = view(window) else {
            return Ok(None);
        };
        // The newest one that `softbuffer` has put there.
        let newest = |view: &CALayer| {
            // SAFETY: nobody changes them meanwhile, as this is the main thread.
            unsafe { view.sublayers() }.and_then(|all| all.lastObject())
        };
        // SAFETY: a plain call of AppKit.
        let view: Option<Retained<CALayer>> = unsafe { msg_send![view, layer] };
        let Some((view, above)) = view.and_then(|view| newest(&view).map(|above| (view, above)))
        else {
            return Ok(None);
        };
        let dots = Surface::new(&Context::new(window.clone())?, window.clone())?;
        let Some(layer) = newest(&view).filter(|layer| *layer != above) else {
            return Ok(None);
        };
        layer.setZPosition(-1.0);
        // SAFETY: a word of the system.
        layer.setContentsGravity(unsafe { kCAGravityResizeAspect });
        Ok(Some(Self {
            dots,
            view,
            layer,
            above,
            is_shown: false,
        }))
    }

    /// `new` are the areas of the view that look different.
    pub fn draw(
        &mut self,
        face: &Face,
        scene: &Scene,
        picture: &Picture,
        above: &mut Dots,
        new: &[Area],
    ) -> Result<(), SoftBufferError> {
        let bar = face.bar_area(scene);
        let is_all = !self.is_shown || new.contains(&scene.all());
        if is_all || new.iter().any(|area| *area != bar) {
            let alone = Scene {
                width: picture.width.into(),
                height: picture.height.into(),
                is_full: true,
                has_bar: false,
                from: (0, 0),
                ..scene.clone()
            };
            show(&mut self.dots, face, &alone, Some(picture))?;
        }
        if is_all {
            let ground = GROUND[usize::from(scene.is_dark)];
            quietly(|| self.fits(face.room(scene), scene, ground));
            self.is_shown = true;
        }
        if is_all || new.contains(&bar) {
            if scene.has_bar {
                let alone = Scene {
                    height: bar.height,
                    ..scene.clone()
                };
                show(above, face, &alone, None)?;
            } else {
                clear(&self.above);
            }
        }
        Ok(())
    }

    /// `softbuffer` gives it the size of the whole view each time that one gets another.
    fn fits(&self, room: Area, scene: &Scene, ground: u32) {
        let all = self.view.bounds().size;
        // Its measures are not in dots.
        let one = |dots: i32| f64::from(dots) * all.height / f64::from(scene.height.max(1));
        let bar = one(room.y);
        let y = if self.view.contentsAreFlipped() {
            bar
        } else {
            0.0
        };
        self.layer.setFrame(CGRect::new(
            CGPoint::new(0.0, y),
            CGSize::new(all.width, all.height - bar),
        ));
        let share = |shift: u32| CGFloat::from((ground >> shift) as u8) / 255.0;
        let colour = [share(16), share(8), share(0), 1.0];
        // SAFETY: four numbers, as this space has three colours.
        let colour =
            unsafe { CGColor::new(CGColorSpace::new_device_rgb().as_deref(), colour.as_ptr()) };
        self.layer.setBackgroundColor(colour.as_deref());
    }

    /// The view draws all of it again, and this one keeps no memory.
    pub fn clear(&mut self) {
        if std::mem::take(&mut self.is_shown) {
            clear(&self.layer);
            quietly(|| self.layer.setBackgroundColor(None));
        }
    }
}

fn show(
    to: &mut Dots,
    face: &Face,
    scene: &Scene,
    picture: Option<&Picture>,
) -> Result<(), SoftBufferError> {
    let side = |length: i32| NonZeroU32::new(length.max(1) as u32).unwrap_or(NonZeroU32::MIN);
    to.resize(side(scene.width), side(scene.height))?;
    let mut dots = to.buffer_mut()?;
    face.draw(scene, picture, &mut dots, scene.all());
    dots.present()
}

fn clear(layer: &CALayer) {
    // SAFETY: nothing is always good.
    quietly(|| unsafe { layer.setContents(None) });
}

/// Otherwise macOS lets each change of a layer take a quarter of a second.
fn quietly(does: impl FnOnce()) {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    does();
    CATransaction::commit();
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
