// SPDX-License-Identifier: GPL-3.0-only

#![cfg_attr(not(test), warn(clippy::too_many_lines))]

mod app;
#[cfg(all(feature = "icon", not(target_os = "macos")))]
mod arrivals;
#[cfg(target_os = "macos")]
mod autorelease;
pub mod calls;
pub mod changes;
#[cfg(feature = "clipboard")]
pub mod clipboard;
pub mod colour;
mod control;
pub mod cpace;
pub mod daemon;
#[cfg(all(
    target_os = "linux",
    any(feature = "notifications", feature = "icon", feature = "kvm-portal")
))]
mod dbus {
    pub use deskweave_core::dbus::*;

    /// What our packages call the icon and the entry of the app. A desktop finds both by it.
    #[cfg(any(feature = "notifications", feature = "icon"))]
    pub const ENTRY: &str = env!("CARGO_PKG_NAME");

    #[cfg(all(test, feature = "kvm-portal"))]
    pub mod tests {
        /// For a test that plays the bus.
        pub async fn heard(stream: &mut zbus::MessageStream) -> Option<zbus::Message> {
            use zbus::export::futures_core::Stream;
            let next = std::future::poll_fn(|cx| std::pin::Pin::new(&mut *stream).poll_next(cx));
            next.await?.ok()
        }
    }
}
pub mod devices;
pub mod discovery;
#[cfg(all(target_os = "linux", feature = "icon", feature = "drag"))]
mod dropped;
pub mod features;
mod few;
#[cfg(feature = "files")]
pub mod files;
#[cfg(all(not(target_os = "macos"), feature = "icon", feature = "files"))]
mod files_say;
pub mod fsutil;
#[cfg(all(target_os = "linux", feature = "icon"))]
mod icon;
#[cfg(all(windows, feature = "icon"))]
#[path = "windows_icon.rs"]
mod icon;
#[cfg(all(target_os = "macos", feature = "icon"))]
#[path = "mac_icon.rs"]
mod icon;
#[cfg(feature = "icon")]
#[cfg_attr(target_os = "macos", allow(dead_code, reason = "no pop-ups there yet"))]
mod icon_view;
pub mod identity;
mod json;
#[cfg(feature = "kvm")]
pub mod kvm;
pub mod limits;
pub mod link;
pub mod logger;
#[cfg(not(windows))]
mod login;
#[cfg(windows)]
#[path = "windows_login.rs"]
mod login;
/// It calls nothing of macOS, so its tests run on Linux, too.
#[cfg(all(test, target_os = "linux", feature = "icon"))]
#[allow(dead_code, reason = "only a Mac looks for the program")]
mod mac_icon;
#[cfg(all(target_os = "macos", feature = "icon"))]
pub mod mac_panel;
#[cfg(all(target_os = "macos", any(feature = "icon", feature = "kvm")))]
mod mac_session;
#[cfg(feature = "mdns")]
pub mod mdns;
mod memory;
pub mod missing;
pub mod netif;
pub mod netwatch;
#[cfg(feature = "notifications")]
pub mod notify;
pub mod number;
pub mod packet;
pub mod pairing;
#[cfg(any(feature = "clipboard", feature = "files", feature = "notifications"))]
pub mod payload;
pub mod place;
#[cfg(not(windows))]
pub mod policy;
#[cfg(windows)]
#[path = "windows_policy.rs"]
pub mod policy;
#[cfg(all(test, target_os = "linux"))]
#[path = "../tests/common/put_program.rs"]
mod put_program;
pub mod saving;
#[cfg(feature = "screen")]
pub mod screen;
mod setup;
mod task;
pub mod tls;
mod tray;
pub mod trust;
#[cfg(all(windows, any(feature = "icon", feature = "clipboard", feature = "kvm")))]
mod windows_library;
#[cfg(windows)]
pub mod windows_log;
#[cfg(windows)]
mod windows_pipe;
#[cfg(all(windows, feature = "icon"))]
pub mod windows_start;
#[cfg(all(windows, feature = "icon"))]
mod windows_thread;
#[cfg(all(target_os = "linux", any(feature = "clipboard", feature = "kvm")))]
mod x_display;
