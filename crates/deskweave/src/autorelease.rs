// SPDX-License-Identifier: GPL-3.0-only

//! macOS puts what it makes for a call, such as the data of an event, into a pool of the thread. A
//! program with a window empties it after each turn of its loop. Nobody does that for a daemon, so
//! the loop of `daemon.rs` does it each time before it sleeps. Measured on macOS 26: without it each
//! posted event leaves two objects behind, 570 bytes.

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::null_mut;

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

thread_local!(static POOL: Cell<*mut c_void> = const { Cell::new(null_mut()) });

/// Runs `f` with a pool of its own, for a thread that is not the daemon's.
#[cfg(feature = "kvm")]
pub fn within<T>(f: impl FnOnce() -> T) -> T {
    // SAFETY: begun and ended here. `f` cannot unwind past it: a panic ends the program.
    unsafe {
        let pool = objc_autoreleasePoolPush();
        let result = f();
        objc_autoreleasePoolPop(pool);
        result
    }
}

/// Ends the pool of this thread and begins the next one. Not for use inside another pool, and nothing
/// may keep an object that it does not own: all our bindings take a share of what they return. It
/// must not run inside a call that uses such an object.
pub fn drain() {
    let pool = POOL.replace(null_mut());
    // SAFETY: the pool was begun by this function on this thread and is ended once. Whoever began one
    // in between has ended it: a task does not sleep with a pool of its own.
    unsafe {
        if !pool.is_null() {
            objc_autoreleasePoolPop(pool);
        }
        POOL.set(objc_autoreleasePoolPush());
    }
}
