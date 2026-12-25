// SPDX-License-Identifier: GPL-3.0-only

//! The icon in the menu bar of a Mac and its menu: all of the program `deskweave-icon`. It shows what the
//! daemon tells it (`mac_icon.rs`) and says what was chosen. It decides nothing, and ends with the daemon.

use std::cell::{Cell, OnceCell, RefCell};
use std::ffi::c_void;
use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::ptr::null_mut;
use std::time::Duration;

use deskweave_core::name;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, class, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBitmapImageRep, NSDeviceRGBColorSpace, NSImage,
    NSMenu, NSMenuItem, NSScreen, NSSquareStatusItemLength, NSStatusBar, NSStatusItem,
    NSWindowDidChangeOcclusionStateNotification, NSWindowOcclusionState,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

use crate::icon::{Look, Word};
use crate::icon_view::{Item, State, draw};
use crate::mac_session::Session;

/// In points, like the icons of macOS. On a sharp display each has two pixels.
const SIDE: usize = 18;
/// macOS needs about a second to find a place for the icon, and says yes and no until then.
const SETTLED: Duration = Duration::from_secs(2);

// The main queue is served by the loop of the program, also while a menu is open.
unsafe extern "C" {
    static _dispatch_main_q: c_void;
    static _dispatch_source_type_read: c_void;
    fn dispatch_source_create(
        kind: *const c_void,
        handle: usize,
        mask: usize,
        queue: *const c_void,
    ) -> *mut c_void;
    fn dispatch_source_set_event_handler_f(source: *mut c_void, f: extern "C" fn(*mut c_void));
    fn dispatch_resume(source: *mut c_void);
    fn dispatch_time(from: u64, nanoseconds: i64) -> u64;
    fn dispatch_after_f(
        when: u64,
        queue: *const c_void,
        context: *mut c_void,
        f: extern "C" fn(*mut c_void),
    );
}

struct Panel {
    item: Retained<NSStatusItem>,
    look: RefCell<Look>,
    line: RefCell<File>,
    /// Of a line that has not come completely.
    rest: RefCell<Vec<u8>>,
    /// Whether the icon is seen, as the daemon knows it.
    said: Cell<Option<bool>>,
    /// Counts the changes of that, so that only the last one is looked at.
    change: Cell<usize>,
}

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and this has no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Panel]
    #[name = "MenuBarOwner"]
    struct Owner;

    impl Owner {
        #[unsafe(method(press:))]
        fn press(&self, entry: &NSMenuItem) {
            if let Ok(id) = i32::try_from(entry.tag()) {
                self.say(&Word::Chosen(id));
            }
        }

        #[unsafe(method(seen:))]
        fn seen(&self, _note: *mut AnyObject) {
            self.look_later();
        }
    }
);

thread_local!(static OWNER: OnceCell<Retained<Owner>> = const { OnceCell::new() });

/// The daemon has connected input and output with itself. Never returns.
pub fn run() -> ! {
    let session = Session::current();
    let session = session.as_ref().map(Session::user);
    // SAFETY: a plain call.
    if !may_show(session, unsafe { libc::getuid() }) {
        eprintln!("nobody uses the screen, or somebody else");
        std::process::exit(0);
    }
    let mtm = MainThreadMarker::new().expect("called by main");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    // SAFETY: 0 is the input, and nothing else in this program reads it.
    let line = unsafe { OwnedFd::from_raw_fd(0) };
    let owner = Owner::new(mtm, line.into());
    let handle = owner.ivars().line.borrow().as_raw_fd();
    // SAFETY: a plain call for our own handle.
    unsafe { libc::fcntl(handle, libc::F_SETFL, libc::O_NONBLOCK) };
    let handle = usize::try_from(handle).expect("it is 0");
    owner.show_state(State::default());
    // Without waiting to be called: macOS 15 never calls if the bar is hidden from the start.
    owner.look_later();
    // SAFETY: the method is there and takes one object, and the owner lives as long as the program.
    unsafe {
        let center: Retained<AnyObject> = msg_send![class!(NSNotificationCenter), defaultCenter];
        let _: () = msg_send![
            &center,
            addObserver: &*owner,
            selector: sel!(seen:),
            name: NSWindowDidChangeOcclusionStateNotification,
            object: None::<&AnyObject>,
        ];
    }
    OWNER.with(|cell| _ = cell.set(owner));
    // SAFETY: as the documents of Dispatch say. The source is never freed, like the program's loop.
    unsafe {
        let kind = &raw const _dispatch_source_type_read;
        let source = dispatch_source_create(kind, handle, 0, &raw const _dispatch_main_q);
        dispatch_source_set_event_handler_f(source, readable);
        dispatch_resume(source);
    }
    app.run();
    std::process::exit(0)
}

/// `session`: `None` if there is no screen, else the user there, if macOS says who. In the session of somebody
/// else macOS ends a program that shows something, and writes a report of a crash.
fn may_show(session: Option<Option<i64>>, us: u32) -> bool {
    session.is_some_and(|user| user.is_none_or(|user| user == i64::from(us)))
}

extern "C" fn readable(_: *mut c_void) {
    OWNER.with(|owner| owner.get().into_iter().for_each(|owner| owner.read()));
}

extern "C" fn settled(change: *mut c_void) {
    OWNER.with(|owner| {
        let owner = owner.get().into_iter();
        let mut last = owner.filter(|owner| owner.ivars().change.get() == change.addr());
        last.by_ref().for_each(|owner| owner.say_whether_seen());
    });
}

impl Owner {
    fn new(mtm: MainThreadMarker, line: File) -> Retained<Self> {
        let bar = NSStatusBar::systemStatusBar();
        let this = Self::alloc(mtm).set_ivars(Panel {
            item: bar.statusItemWithLength(NSSquareStatusItemLength),
            look: RefCell::default(),
            line: RefCell::new(line),
            rest: RefCell::default(),
            said: Cell::default(),
            change: Cell::default(),
        });
        // SAFETY: the usual init of NSObject.
        unsafe { msg_send![super(this), init] }
    }

    fn say(&self, word: &Word) {
        let mut line = serde_json::to_vec(word).expect("only a word and a number");
        line.push(b'\n');
        // If the daemon hangs for so long that the line is full, a click is lost. If it has ended, so do we.
        let _ = self.ivars().line.borrow_mut().write_all(&line);
    }

    fn read(&self) {
        let panel = self.ivars();
        let mut part = [0; 4096];
        let count = match panel.line.borrow_mut().read(&mut part) {
            Err(e) if [ErrorKind::Interrupted, ErrorKind::WouldBlock].contains(&e.kind()) => return,
            Err(_) | Ok(0) => std::process::exit(0),
            Ok(count) => count,
        };
        let mut rest = panel.rest.borrow_mut();
        rest.extend_from_slice(&part[..count]);
        let Some(end) = rest.iter().rposition(|&byte| byte == b'\n') else {
            return;
        };
        let lines: Vec<u8> = rest.drain(..=end).collect();
        drop(rest);
        // Each line has all there is to see, so only the newest one counts.
        let last = lines[..end].rsplit(|&byte| byte == b'\n').next();
        if let Some(Ok(look)) = last.map(serde_json::from_slice::<Look>) {
            self.show(look);
        }
    }

    fn show(&self, look: Look) {
        let old = self.ivars().look.replace(look.clone());
        if old.state != look.state {
            self.show_state(look.state);
        }
        if old.items != look.items {
            self.show_menu(&look.items);
        }
    }

    fn show_state(&self, state: State) {
        let Some(button) = self.ivars().item.button(self.mtm()) else {
            return;
        };
        let words = NSString::from_str(&format!(concat!(name!(), ": {}"), state.hint()));
        button.setImage(Some(&picture(state)));
        button.setToolTip(Some(&words));
        // SAFETY: every view has this method, and it takes a text. It is what VoiceOver reads.
        let _: () = unsafe { msg_send![&button, setAccessibilityLabel: &*words] };
    }

    /// Also while it is open.
    fn show_menu(&self, items: &[Item]) {
        let mtm = self.mtm();
        let item = &self.ivars().item;
        let menu = item.menu(mtm).unwrap_or_else(|| {
            let menu = NSMenu::new(mtm);
            menu.setAutoenablesItems(false);
            item.setMenu(Some(&menu));
            menu
        });
        menu.removeAllItems();
        for item in items {
            if item.label.is_empty() {
                menu.addItem(&NSMenuItem::separatorItem(mtm));
                continue;
            }
            let entry = NSMenuItem::new(mtm);
            entry.setTitle(&NSString::from_str(&item.label));
            entry.setEnabled(item.enabled);
            entry.setTag(isize::try_from(item.id).expect("a Mac has 64 bits"));
            // SAFETY: the owner lives as long as the program, and the method is its own.
            unsafe {
                entry.setTarget(Some(self));
                entry.setAction(Some(sel!(press:)));
            }
            menu.addItem(&entry);
        }
    }

    /// When nothing has changed for a while.
    fn look_later(&self) {
        let change = &self.ivars().change;
        change.set(change.get().wrapping_add(1));
        let change = std::ptr::without_provenance_mut(change.get());
        let time = i64::try_from(SETTLED.as_nanos()).expect("two seconds");
        // SAFETY: the context is only a number.
        unsafe {
            let when = dispatch_time(0, time);
            dispatch_after_f(when, &raw const _dispatch_main_q, change, settled);
        }
    }

    /// If the bar itself hides, because it is set so or an app fills the screen, nothing is wrong.
    fn say_whether_seen(&self) {
        let mtm = self.mtm();
        let window = self.ivars().item.button(mtm).and_then(|b| b.window());
        let seen = window.is_some_and(|window| {
            let state = window.occlusionState();
            let screens = NSScreen::screens(mtm);
            state.contains(NSWindowOcclusionState::Visible)
                || is_above_a_screen(window.frame().origin, screens.iter().map(|s| s.frame()))
        });
        if self.ivars().said.replace(Some(seen)) != Some(seen) {
            self.say(&Word::Shown(seen));
        }
    }
}

/// The bar slides out over the upper edge, and the icon with it, still in its place. `icon`: its left lower corner. An
/// icon without room is far to the left, and one that macOS does not allow at the bottom. The same on macOS 15 and 26.
fn is_above_a_screen(icon: NSPoint, screens: impl IntoIterator<Item = NSRect>) -> bool {
    screens.into_iter().any(|screen| {
        let (left, top) = (screen.origin.x, screen.origin.y + screen.size.height);
        icon.y >= top && (left..left + screen.size.width).contains(&icon.x)
    })
}

/// Only a shape: macOS gives it the colour that fits the bar.
fn picture(state: State) -> Retained<NSImage> {
    let points = NSSize::new(SIDE as f64, SIDE as f64);
    let image = NSImage::initWithSize(NSImage::alloc(), points);
    for side in [SIDE, 2 * SIDE] {
        let wide = isize::try_from(side).expect("18 or 36");
        // SAFETY: no memory is given, so it makes its own: `side` rows of `side` pixels of 4 bytes.
        let pixels = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(), null_mut(), wide, wide, 8, 4, true, false,
                NSDeviceRGBColorSpace, 4 * wide, 32,
            )
        };
        let Some(pixels) = pixels.filter(|pixels| !pixels.bitmapData().is_null()) else {
            continue;
        };
        // SAFETY: as above, and nobody else has it.
        let bytes = unsafe { std::slice::from_raw_parts_mut(pixels.bitmapData(), 4 * side * side) };
        for (pixel, part) in bytes.as_chunks_mut().0.iter_mut().zip(draw(state, side)) {
            *pixel = [0, 0, 0, part];
        }
        pixels.setSize(points);
        image.addRepresentation(&pixels);
    }
    image.setTemplate(true);
    image
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As measured on macOS 15 and 26.
    #[test]
    fn a_bar_that_hides_is_told_from_no_room_and_from_not_allowed() {
        let screen = |x, y| NSRect::new(NSPoint::new(x, y), NSSize::new(1920., 1080.));
        let away = |x, y| is_above_a_screen(NSPoint::new(x, y), [screen(0., 0.)]);
        assert!(away(1661., 1080.), "the bar is out");
        assert!(!away(1661., 1056.), "the bar is there");
        assert!(!away(-1379., 1056.), "no room");
        assert!(!away(-1379., 1080.), "no room, and the bar is out");
        assert!(!away(0., -22.), "not allowed");
        let two = [screen(0., 0.), screen(1920., 200.)];
        assert!(!is_above_a_screen(NSPoint::new(3000., 1256.), two));
        assert!(is_above_a_screen(NSPoint::new(3000., 1280.), two));
    }

    #[test]
    fn only_our_own_screen_gets_the_icon() {
        assert!(may_show(Some(Some(501)), 501));
        assert!(!may_show(Some(Some(501)), 502), "somebody else is there");
        // `nobody`, as macOS says it.
        assert!(!may_show(Some(Some(501)), 4_294_967_294));
        assert!(!may_show(None, 501), "no screen");
        assert!(may_show(Some(None), 501), "macOS no longer says who");
    }
}
