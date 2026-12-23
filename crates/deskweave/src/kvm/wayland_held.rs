// SPDX-License-Identifier: GPL-3.0-only

//! Whether something is dragged at home, on GNOME. The portal says nothing about a button that was
//! pressed before the pointer came to the edge. Two things can be asked through XWayland:
//! it knows the buttons that are held in X11 programs, and GNOME offers what is dragged out of any
//! other program as `XdndSelection`, and refuses it when nothing is dragged.
//! What stays unknown: a window that is moved, and marking text, in Wayland programs.

use std::os::fd::{AsRawFd, RawFd};
use std::time::Duration;

use tokio::io::unix::AsyncFd;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::sync::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt, CreateWindowAux, KeyButMask, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;

/// A held button counts only if XWayland got input in this time. After a drag that ended outside of
/// every X11 window it goes on to say "held", until the pointer is over one again. During a real
/// drag it gets each motion, until the pointer is at the edge.
const FRESH: Duration = Duration::from_secs(2);

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub struct HeldAtHome {
    async_fd: AsyncFd<RawFd>,
    conn: RustConnection,
    root: Window,
    /// Never shown. Answers come to it.
    window: Window,
    selection: Atom,
    targets: Atom,
    wm_check: Atom,
    /// Counts the milliseconds since the last input.
    idle: sync::Counter,
    /// Questions without an answer. Only the answer to the last one counts.
    open: u32,
}

impl HeldAtHome {
    /// `None` where nobody can be asked.
    pub fn open() -> Option<Self> {
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        if !desktop.split(':').any(|name| name == "GNOME") {
            return None;
        }
        Self::connect()
            .inspect_err(|e| log::warn!("kvm: a drag at the edge cannot be seen: {e}"))
            .ok()
    }

    fn connect() -> Result<Self, String> {
        let (conn, screen) = RustConnection::connect(None).map_err(text)?;
        let root = conn.setup().roots.get(screen).ok_or("no screen")?.root;
        let atom = |name: &str| -> Result<Atom, String> {
            let cookie = conn.intern_atom(false, name.as_bytes()).map_err(text)?;
            Ok(cookie.reply().map_err(text)?.atom)
        };
        let (selection, targets) = (atom("XdndSelection")?, atom("TARGETS")?);
        let wm_check = atom("_NET_SUPPORTING_WM_CHECK")?;
        let version = sync::initialize(&conn, 3, 1).map_err(text)?;
        version.reply().map_err(text)?;
        let counters = conn.sync_list_system_counters().map_err(text)?;
        let mut counters = counters.reply().map_err(text)?.counters.into_iter();
        let idle = counters
            .find(|c| c.name == b"IDLETIME")
            .ok_or("no idle time")?;
        let window = conn.generate_id().map_err(text)?;
        let (class, aux) = (WindowClass::INPUT_ONLY, CreateWindowAux::new());
        conn.create_window(0, window, root, 0, 0, 1, 1, 0, class, 0, &aux)
            .map_err(text)?;
        conn.flush().map_err(text)?;
        // SAFETY: `conn` owns the descriptor and outlives `async_fd`, which is declared first in
        // the struct.
        let async_fd = unsafe { AsyncFd::register(conn.stream().as_raw_fd()) }.map_err(text)?;
        Ok(Self {
            async_fd,
            conn,
            root,
            window,
            selection,
            targets,
            wm_check,
            idle: idle.counter,
            open: 0,
        })
    }

    /// `None`: the answer comes from [`Self::answer`].
    pub fn ask(&mut self) -> Result<Option<bool>, String> {
        let pointer = self.conn.query_pointer(self.root).map_err(text)?;
        let owner = self.conn.get_selection_owner(self.selection);
        let owner = owner.map_err(text)?;
        let idle = self.conn.sync_query_counter(self.idle).map_err(text)?;
        // These come from XWayland itself, in well under a millisecond.
        let mask = u16::from(pointer.reply().map_err(text)?.mask);
        let idle = idle.reply().map_err(text)?.counter_value;
        if is_held(mask, (i64::from(idle.hi) << 32) | i64::from(idle.lo)) {
            return Ok(Some(true));
        }
        let owner = owner.reply().map_err(text)?.owner;
        // A program that owns it has the button, if it drags: that was the first question. Some may
        // keep it for long after.
        if owner == x11rb::NONE || !self.is_desktop(owner)? {
            return Ok(Some(false));
        }
        let (window, target) = (self.window, self.targets);
        self.conn
            .convert_selection(window, self.selection, target, target, x11rb::CURRENT_TIME)
            .map_err(text)?;
        self.conn.flush().map_err(text)?;
        self.open += 1;
        Ok(None)
    }

    /// Whether the desktop itself made this window.
    fn is_desktop(&self, window: Window) -> Result<bool, String> {
        let check = self
            .conn
            .get_property(false, self.root, self.wm_check, AtomEnum::WINDOW, 0, 1)
            .map_err(text)?
            .reply()
            .map_err(text)?;
        let check = check.value32().and_then(|mut v| v.next());
        let mask = self.conn.setup().resource_id_mask;
        Ok(check.is_some_and(|check| same_client(check, window, mask)))
    }

    /// Waits for the answer to the last question. Dropping the future loses nothing.
    pub async fn answer(&mut self) -> Result<bool, String> {
        loop {
            while let Some(event) = self.conn.poll_for_event().map_err(text)? {
                if let Event::SelectionNotify(e) = event {
                    self.open = self.open.saturating_sub(1);
                    if self.open == 0 {
                        return Ok(e.property != x11rb::NONE);
                    }
                }
            }
            self.async_fd.readable().await.map_err(text)?.clear_ready();
        }
    }
}

fn is_held(mask: u16, idle_ms: i64) -> bool {
    mask & buttons() != 0 && u128::try_from(idle_ms).is_ok_and(|ms| ms < FRESH.as_millis())
}

fn buttons() -> u16 {
    [
        KeyButMask::BUTTON1,
        KeyButMask::BUTTON2,
        KeyButMask::BUTTON3,
    ]
    .into_iter()
    .fold(0, |all, one| all | u16::from(one))
}

/// The upper bits of an ID name the program that made it.
fn same_client(a: Window, b: Window, mask: u32) -> bool {
    a & !mask == b & !mask
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_of_one_program_are_known_by_their_ids() {
        let mask = 0x1f_ffff;
        assert!(same_client(0x20_0004, 0x20_0011, mask));
        assert!(!same_client(0x20_0004, 0x80_0004, mask));
    }

    #[test]
    fn an_old_answer_about_a_held_button_does_not_count() {
        let left = u16::from(KeyButMask::BUTTON1);
        assert!(is_held(left, 70), "the hand pushes");
        assert!(!is_held(left, 2000), "XWayland did not see the release");
        assert!(!is_held(0, 0));
    }

    #[test]
    fn the_wheel_and_the_modifiers_are_no_held_button() {
        let wheel = u16::from(KeyButMask::BUTTON4) | u16::from(KeyButMask::BUTTON5);
        let keys = u16::from(KeyButMask::SHIFT) | u16::from(KeyButMask::LOCK);
        assert_eq!(buttons() & (wheel | keys), 0);
        assert_eq!(buttons(), 0x700);
    }
}
