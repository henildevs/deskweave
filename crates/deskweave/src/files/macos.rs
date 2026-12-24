// SPDX-License-Identifier: GPL-3.0-only

//! What macOS shows by itself when files arrive.

use std::ffi::c_void;
use std::path::Path;
use std::ptr::null;

const UTF_8: u32 = 0x0800_0100;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithBytes(
        allocator: *const c_void,
        bytes: *const u8,
        length: isize,
        encoding: u32,
        has_mark: u8,
    ) -> *const c_void;
    fn CFNotificationCenterGetDistributedCenter() -> *const c_void;
    fn CFNotificationCenterPostNotification(
        center: *const c_void,
        name: *const c_void,
        object: *const c_void,
        more: *const c_void,
        at_once: u8,
    );
    fn CFRelease(object: *const c_void);
}

/// The folder of `path` jumps once in the Dock if it stands there, as Downloads does on a new Mac. That is
/// the only sign that needs neither a permission nor an app of ours that runs. Seen on macOS 15 and 26.
/// It talks to another program, so not on the thread of the daemon.
pub fn say_arrived(path: &Path) {
    let name = "com.apple.DownloadFileFinished";
    let [name, path] = [name.as_bytes(), path.as_os_str().as_encoded_bytes()].map(|text| {
        // SAFETY: the text lives and has its length during the call, which copies it.
        unsafe { CFStringCreateWithBytes(null(), text.as_ptr(), text.len() as isize, UTF_8, 0) }
    });
    // SAFETY: the center lives as long as the program, and may be used on any thread. Both texts are ours, and
    // given back once. There is none if the path is no UTF-8.
    unsafe {
        if !name.is_null() && !path.is_null() {
            let center = CFNotificationCenterGetDistributedCenter();
            CFNotificationCenterPostNotification(center, name, path, null(), 1);
        }
        for text in [name, path] {
            if !text.is_null() {
                CFRelease(text);
            }
        }
    }
}
