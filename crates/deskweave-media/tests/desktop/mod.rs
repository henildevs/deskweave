// SPDX-License-Identifier: GPL-3.0-only

//! What a person sees and does on the desktop of a Mac.

use std::ffi::c_void;
use std::path::Path;
use std::ptr::null;
use std::time::Duration;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{class, msg_send};
use objc2_foundation::NSString;

/// Left, top, width and height in points.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Area(pub f64, pub f64, pub f64, pub f64);

#[repr(C)]
#[derive(Clone, Copy)]
struct Place(f64, f64);

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventCreateMouseEvent(
        from: *const c_void,
        what: u32,
        at: Place,
        one: u32,
    ) -> *const c_void;
    fn CGEventCreateKeyboardEvent(from: *const c_void, key: u16, down: bool) -> *const c_void;
    fn CGEventSetFlags(event: *const c_void, are: u64);
    fn CGEventPost(to: u32, event: *const c_void);
    fn CGWindowListCopyWindowInfo(which: u32, but: u32) -> *const c_void;
    fn CGRectMakeWithDictionaryRepresentation(from: *const c_void, area: *mut Area) -> bool;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(display: u32) -> Area;
    static kCGWindowOwnerPID: *const c_void;
    static kCGWindowLayer: *const c_void;
    static kCGWindowBounds: *const c_void;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFArrayGetCount(all: *const c_void) -> isize;
    fn CFArrayGetValueAtIndex(all: *const c_void, at: isize) -> *const c_void;
    fn CFDictionaryGetValue(all: *const c_void, key: *const c_void) -> *const c_void;
    fn CFNumberGetValue(number: *const c_void, kind: isize, to: *mut i32) -> bool;
}

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}

/// Whether macOS has an app for such addresses.
pub fn opens(address: &str) -> bool {
    let address = NSString::from_str(address);
    // SAFETY: plain calls of AppKit.
    unsafe {
        let address: Retained<AnyObject> = msg_send![class!(NSURL), URLWithString: &*address];
        let all: Retained<AnyObject> = msg_send![class!(NSWorkspace), sharedWorkspace];
        let app: Option<Retained<AnyObject>> =
            msg_send![&*all, URLForApplicationToOpenURL: &*address];
        app.is_some()
    }
}

/// Whether macOS knows an app of this name.
pub fn knows(id: &str) -> bool {
    let id = NSString::from_str(id);
    // SAFETY: plain calls of AppKit.
    unsafe {
        let all: Retained<AnyObject> = msg_send![class!(NSWorkspace), sharedWorkspace];
        let app: Option<Retained<AnyObject>> =
            msg_send![&*all, URLForApplicationWithBundleIdentifier: &*id];
        app.is_some()
    }
}

/// The app that is in front, also if it shows nothing.
pub fn first() -> Option<u32> {
    let asks = |words: &[&str]| {
        let said = std::process::Command::new("/usr/bin/lsappinfo")
            .args(words)
            .output();
        String::from_utf8(said.expect("it runs").stdout).expect("text")
    };
    let said = asks(&["info", "-only", "pid", asks(&["front"]).trim()]);
    said.trim().rsplit('=').next()?.parse().ok()
}

pub fn screen() -> Area {
    // SAFETY: plain calls.
    unsafe { CGDisplayBounds(CGMainDisplayID()) }
}

/// The app that is in front, and the place of what it shows: macOS lists from the front to the back.
pub fn in_front() -> Option<(u32, Area)> {
    // SAFETY: the list is never freed, so all in it lives, and what is written into is ours.
    unsafe {
        // Without the desktop itself.
        let all = CGWindowListCopyWindowInfo(1 | 16, 0);
        (0..CFArrayGetCount(all)).find_map(|at| {
            let one = CFArrayGetValueAtIndex(all, at);
            let number = |key| {
                let mut is = 0;
                // 3: a whole number with 32 bits.
                CFNumberGetValue(CFDictionaryGetValue(one, key), 3, &raw mut is).then_some(is)
            };
            // The bar of menus and the Dock lie in others.
            let owner = number(kCGWindowOwnerPID).filter(|_| number(kCGWindowLayer) == Some(0))?;
            let (place, mut area) = (CFDictionaryGetValue(one, kCGWindowBounds), Area::default());
            CGRectMakeWithDictionaryRepresentation(place, &raw mut area)
                .then_some((owner.cast_unsigned(), area))
        })
    }
}

pub fn click(x: f64, y: f64) {
    // It moves there, presses and lets go.
    for what in [5, 1, 2] {
        // SAFETY: plain calls. What they make is never freed.
        unsafe { CGEventPost(0, CGEventCreateMouseEvent(null(), what, Place(x, y), 0)) };
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub fn escape() {
    press(53, 0);
}

/// "Quit" as the Dock says it, and macOS when the person logs out.
pub fn quit_from_outside(id: u32) -> bool {
    let id = i32::try_from(id).expect("a number");
    // SAFETY: plain calls of AppKit.
    unsafe {
        let app: Option<Retained<AnyObject>> = msg_send![
            class!(NSRunningApplication),
            runningApplicationWithProcessIdentifier: id
        ];
        app.is_some_and(|app| msg_send![&*app, terminate])
    }
}

/// Tells the Dock this, in the words of AppleScript, and gives the answer.
pub fn dock(what: &str) -> String {
    let tells = format!(
        "tell application \"System Events\"\ntell process \"Dock\"\n{what}\nend tell\nend tell"
    );
    let mut asks = std::process::Command::new("/usr/bin/osascript");
    let said = asks.args(["-e", &tells]).output().expect("it runs");
    let said = [said.stdout, said.stderr].concat();
    String::from_utf8_lossy(&said).trim().to_owned()
}

/// Command and H.
pub fn hide() {
    press(4, 1 << 20);
}

/// Command and Q.
pub fn quit() {
    press(12, 1 << 20);
}

fn press(key: u16, with: u64) {
    for down in [true, false] {
        // SAFETY: as above.
        unsafe {
            let event = CGEventCreateKeyboardEvent(null(), key, down);
            CGEventSetFlags(event, with);
            CGEventPost(0, event);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The colours in this part of the screen, each once: blue, green, red.
pub fn colours(area: Area, folder: &Path) -> Vec<[u8; 3]> {
    let file = folder.join("desktop.bmp");
    let Area(x, y, width, height) = area;
    let mut takes = std::process::Command::new("/usr/sbin/screencapture");
    takes.args([
        "-x",
        "-t",
        "bmp",
        "-R",
        &format!("{x},{y},{width},{height}"),
    ]);
    assert!(takes.arg(&file).status().expect("it runs").success());
    let bytes = std::fs::read(file).expect("a picture");
    let number = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four"));
    let (from, bits) = (
        number(10) as usize,
        u16::from_le_bytes([bytes[28], bytes[29]]),
    );
    let mut all: Vec<_> = (bytes[from..].chunks_exact(usize::from(bits / 8)))
        .map(|dot| [dot[0], dot[1], dot[2]])
        .collect();
    all.sort_unstable();
    all.dedup();
    all
}
