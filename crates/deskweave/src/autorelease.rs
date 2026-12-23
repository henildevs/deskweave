// SPDX-License-Identifier: GPL-3.0-only

//! macOS puts what it makes for a call, such as the data of an event, into a pool of the thread. A
//! program with a window empties it after each turn of its loop. Nobody does that for a daemon, so
//! the loop of `daemon.rs` does it each time before it sleeps.

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::null_mut;

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

thread_local!(static POOL: Cell<*mut c_void> = const { Cell::new(null_mut()) });

/// Ends the pool of this thread and begins the next one. Not for use inside another pool, and nothing
/// may keep an object that it does not own: all our bindings take a share of what they return.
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

#[cfg(test)]
mod tests {
    use crate::kvm::receiver::InjectOp;
    use std::time::Duration;

    #[repr(C)]
    #[derive(Default)]
    struct Stats {
        blocks: u32,
        size: usize,
        max: usize,
        allocated: usize,
    }
    unsafe extern "C" {
        fn malloc_zone_statistics(zone: *mut std::ffi::c_void, stats: *mut Stats);
    }
    fn stats() -> (u32, usize) {
        let mut s = Stats::default();
        unsafe { malloc_zone_statistics(std::ptr::null_mut(), &mut s) };
        (s.blocks, s.size)
    }

    fn measure(name: &str, pool: bool, n: u32, mut each: impl FnMut()) {
        let mut rt = tokio::runtime::Builder::new_current_thread();
        if pool {
            rt.on_thread_park(super::drain);
        }
        let rt = rt.enable_time().build().unwrap();
        rt.block_on(async {
            let mut before = (0, 0);
            for i in 0..n + 50 {
                if i == 50 {
                    before = stats();
                }
                each();
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            let now = stats();
            println!(
                "TRY {name} pool={pool} n={n}: blocks {:+} bytes {:+}",
                i64::from(now.0) - i64::from(before.0),
                now.1 as i64 - before.1 as i64
            );
        });
    }

    #[test]
    fn growth() {
        use objc2_app_kit::NSPasteboard;
        for pool in [false, true] {
            // On threads of their own: the pool of a thread ends with it.
            std::thread::scope(|s| {
                s.spawn(|| {
                    let mut mac =
                        crate::kvm::macos::MacosBackend::open().map_err(|e| e.text).unwrap();
                    measure("move", pool, 2000, || {
                        mac.apply(InjectOp::Move { dx: 1.0, dy: 0.0 }).unwrap();
                    })
                }).join().unwrap();
                s.spawn(|| measure("may_control", pool, 2000, || {
                    crate::kvm::macos::may_control();
                })).join().unwrap();
                s.spawn(|| measure("pasteboard count", pool, 2000, || {
                    NSPasteboard::generalPasteboard().changeCount();
                })).join().unwrap();
                s.spawn(|| measure("pasteboard types", pool, 500, || {
                    let pb = NSPasteboard::generalPasteboard();
                    let _ = pb.types().map(|t| t.count());
                    let _ = pb.stringForType(unsafe { objc2_app_kit::NSPasteboardTypeString });
                })).join().unwrap();
            });
        }
    }
}
