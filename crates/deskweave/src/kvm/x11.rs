// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: linux-helper/src/inject.c

use std::time::Duration;

use log::debug;
use x11rb::connection::Connection;
use x11rb::errors::ReplyError;
use x11rb::protocol::randr;
use x11rb::protocol::xproto::{
    AtomEnum, BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, ConnectionExt as _, KEY_PRESS_EVENT,
    KEY_RELEASE_EVENT, KeyButMask, MOTION_NOTIFY_EVENT, Screen, Window,
};
use x11rb::protocol::xtest;

use super::crossing::landing_point;
use super::receiver::{
    Edge, InjectOp, ScreenRect, ScrollAccum, evdev_button_to_x11, evdev_key_to_x11,
};
use crate::x_display::{self, Display};

/// The keysym `Caps_Lock`.
const CAPS_LOCK: u32 = 0xFFE5;

/// After so many events the server is asked something, and what it said before is read.
const ASK_AFTER: u32 = 1_000;

pub(super) fn whole_screen(screen: &Screen) -> ScreenRect {
    ScreenRect {
        x: 0,
        y: 0,
        width: u32::from(screen.width_in_pixels),
        height: u32::from(screen.height_in_pixels),
    }
}

/// X11 itself knows no scale. Its desktops tell theirs here, for the size of letters.
pub(super) fn scale(conn: &Display, root: Window) -> f64 {
    let (name, kind) = (AtomEnum::RESOURCE_MANAGER, AtomEnum::STRING);
    let settings = conn.get_property(false, root, name, kind, 0, 1 << 14);
    let settings = settings.ok().and_then(|settings| settings.reply().ok());
    settings.map_or(1.0, |settings| scale_in(&settings.value))
}

fn scale_in(settings: &[u8]) -> f64 {
    let mut lines = settings.split(|byte| *byte == b'\n');
    let dpi = lines.find_map(|line| line.strip_prefix(b"Xft.dpi:"));
    let digits = dpi.unwrap_or_default().trim_ascii_start();
    let digits = digits.iter().take_while(|byte| byte.is_ascii_digit());
    // The whole part is enough. To read a decimal number costs 10 KB.
    let dpi = digits.fold(0_u32, |dpi, digit| {
        dpi.saturating_mul(10).saturating_add((digit - b'0').into())
    });
    (f64::from(dpi) / 96.0).clamp(1.0, 5.0)
}

/// All monitors, or the whole `screen` as one where the server does not tell them.
pub(super) fn monitors(conn: &Display, root: Window, screen: ScreenRect) -> Vec<ScreenRect> {
    let reply = randr::get_monitors(conn, root, true).ok();
    let mut monitors: Vec<ScreenRect> = reply
        .and_then(|cookie| cookie.reply().ok())
        .into_iter()
        .flat_map(|reply| reply.monitors)
        .filter(|m| m.width > 0 && m.height > 0)
        .map(|m| ScreenRect {
            x: i32::from(m.x),
            y: i32::from(m.y),
            width: u32::from(m.width),
            height: u32::from(m.height),
        })
        .collect();
    if monitors.is_empty() {
        monitors.push(screen);
    }
    monitors
}

#[derive(Debug)]
pub struct X11Backend {
    conn: Display,
    /// So many events since the server was asked.
    unasked: u32,
    /// What lets go of each key and button that was ever pressed.
    lets_go: Vec<(u8, u8)>,
    root: Window,
    screen: ScreenRect,
    /// So many pixels for each that comes in.
    scale: f64,
    rem_x: f64,
    rem_y: f64,
    scroll: ScrollAccum,
    /// A tap of Caps Lock did not switch it, and it was so then. There is no second try before it has changed.
    caps_failed: Option<bool>,
}

impl X11Backend {
    pub async fn open() -> Result<Self, String> {
        x_display::open(|connected| Self::with(connected, &[])).await
    }

    /// `lets_go`: what may still be down from before.
    fn with((conn, screen_num): (Display, usize), lets_go: &[(u8, u8)]) -> Result<Self, String> {
        let screen = conn
            .setup()
            .roots
            .get(screen_num)
            .ok_or_else(|| "X11 screen not found".to_owned())?;
        let root = screen.root;
        let screen_rect = whole_screen(screen);

        let xt = xtest::get_version(&conn, 2, 1)
            .map_err(|e| format!("XTest query failed: {e}"))?
            .reply()
            .map_err(|e| format!("XTest unavailable: {e}"))?;
        debug!(
            "kvm: X11 XTest {}.{} ready",
            xt.major_version, xt.minor_version
        );
        // Some window managers hold the whole display while a window is dragged, and nobody else is heard. But the
        // button that ends this comes from us.
        xtest::grab_control(&conn, true).map_err(|e| format!("XTest failed: {e}"))?;

        let mut opened = Self {
            conn,
            unasked: 0,
            lets_go: lets_go.to_vec(),
            root,
            screen: screen_rect,
            scale: 1.0,
            rem_x: 0.0,
            rem_y: 0.0,
            scroll: ScrollAccum::new(),
            caps_failed: None,
        };
        for &(event, detail) in lets_go {
            opened.fake(event, detail, x11rb::NONE, 0, 0)?;
        }
        opened.flush()?;
        Ok(opened)
    }

    /// Somebody else has seen that the display stands still.
    pub fn give_up(&self) {
        self.conn.stream().give_up();
    }

    /// The display stood still for too long. Nothing works here any more, see [`Self::open_again`].
    pub fn gave_up(&self) -> bool {
        self.conn.stream().gave_up()
    }

    /// Waits until the display goes on, without blocking. It keeps down what we have pressed, and may never have read
    /// that it was let go. For what is not down this does nothing. A key that a hand here holds is let go, too, if we
    /// ever pressed it; a mouse button is not.
    pub async fn open_again(self) -> Result<Self, String> {
        let lets_go = self.lets_go;
        drop(self.conn);
        x_display::open(|connected| Self::with(connected, &lets_go)).await
    }

    /// See [`super::Backend::count_scaled`].
    pub fn count_scaled(&mut self, is_scaled: bool) {
        self.scale = match is_scaled {
            true => scale(&self.conn, self.root),
            false => 1.0,
        };
    }

    pub fn scale(&self) -> f64 {
        self.scale
    }

    /// Queues one XTest event; [`Self::flush`] sends it.
    fn fake(&mut self, event: u8, detail: u8, root: Window, x: i16, y: i16) -> Result<(), String> {
        self.unasked += 1;
        let lets_go = match event {
            KEY_PRESS_EVENT => Some((KEY_RELEASE_EVENT, detail)),
            BUTTON_PRESS_EVENT => Some((BUTTON_RELEASE_EVENT, detail)),
            _ => None,
        };
        if let Some(it) = lets_go.filter(|it| !self.lets_go.contains(it)) {
            self.lets_go.push(it);
        }
        xtest::fake_input(
            &self.conn,
            event,
            detail,
            x11rb::CURRENT_TIME,
            root,
            x,
            y,
            0,
        )
        .map(drop)
        .map_err(|e| e.to_string())
    }

    fn flush(&mut self) -> Result<(), String> {
        // The library remembers each event until it reads the answer to something later, and events have no answer.
        if self.unasked >= ASK_AFTER {
            self.unasked = 0;
            self.read()?;
            // Nobody waits for this one: it is read the next time.
            self.conn.get_input_focus().map_err(|e| e.to_string())?;
        }
        self.conn.flush().map_err(|e| e.to_string())
    }

    /// Reads what has come, without waiting. Nothing else reads this connection; keyboard changes and errors would pile
    /// up in it.
    fn read(&self) -> Result<(), String> {
        while self
            .conn
            .poll_for_event()
            .map_err(|e| e.to_string())?
            .is_some()
        {}
        Ok(())
    }

    fn warp(&mut self, edge: Edge, position: f64) -> Result<(), String> {
        self.read()?;
        let monitors = monitors(&self.conn, self.root, self.screen);
        let Some((x, y)) = landing_point(&monitors, edge, position) else {
            return Ok(());
        };
        self.rem_x = 0.0;
        self.rem_y = 0.0;
        let to_i16 = |v: i32| i16::try_from(v).unwrap_or(if v < 0 { i16::MIN } else { i16::MAX });
        self.fake(MOTION_NOTIFY_EVENT, 0, self.root, to_i16(x), to_i16(y))
    }

    fn move_rel(&mut self, dx: f64, dy: f64) -> Result<(), String> {
        // Whole pixels now, the fraction with the next move.
        let step = |rem: &mut f64, d: f64| {
            let whole = (*rem + d).round();
            *rem = *rem + d - whole;
            whole.clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16
        };
        let (x, y) = (step(&mut self.rem_x, dx), step(&mut self.rem_y, dy));
        if (x, y) == (0, 0) {
            return Ok(());
        }
        self.fake(MOTION_NOTIFY_EVENT, 1, x11rb::NONE, x, y)
    }

    fn wheel_clicks(&mut self, clicks: &[u8]) -> Result<(), String> {
        for &btn in clicks {
            self.fake(BUTTON_PRESS_EVENT, btn, x11rb::NONE, 0, 0)?;
            self.fake(BUTTON_RELEASE_EVENT, btn, x11rb::NONE, 0, 0)?;
        }
        Ok(())
    }

    /// Taps Caps Lock if it is not `on` as it should be.
    fn caps_lock(&mut self, on: bool) -> Result<(), String> {
        let text = |e: ReplyError| e.to_string();
        let was = self.caps_is_on().map_err(text)?;
        self.caps_failed = self.caps_failed.filter(|at| *at == was);
        if was == on || self.caps_failed.is_some() {
            return Ok(());
        }
        if let Some(key) = self.caps_lock_key().map_err(text)? {
            self.fake(KEY_PRESS_EVENT, key, x11rb::NONE, 0, 0)?;
            self.fake(KEY_RELEASE_EVENT, key, x11rb::NONE, 0, 0)?;
            self.caps_failed = (self.caps_is_on().map_err(text)? == was).then_some(was);
        }
        Ok(())
    }

    fn caps_is_on(&self) -> Result<bool, ReplyError> {
        let pointer = self.conn.query_pointer(self.root)?.reply()?;
        Ok(pointer.mask.contains(KeyButMask::LOCK))
    }

    /// The key that switches Caps Lock when it is pressed alone. The user may have made Ctrl or Escape of the usual
    /// one, and Caps Lock of another. `None` also while somebody here holds it.
    fn caps_lock_key(&self) -> Result<Option<u8>, ReplyError> {
        // As many keys for each modifier: first those of Shift, then those of Lock. 0: no key.
        let modifiers = self.conn.get_modifier_mapping()?.reply()?;
        let count = usize::from(modifiers.keycodes_per_modifier());
        let held = self.conn.query_keymap()?.reply()?.keys;
        for &key in modifiers.keycodes.iter().skip(count).take(count) {
            if key == 0 || held[usize::from(key / 8)] & (1 << (key % 8)) != 0 {
                continue;
            }
            let means = self.conn.get_keyboard_mapping(key, 1)?.reply()?.keysyms;
            if means.first() == Some(&CAPS_LOCK) {
                return Ok(Some(key));
            }
        }
        Ok(None)
    }

    /// Before [`Self::apply`]: waits for a display that stands still, without blocking. After too long that one fails.
    pub async fn is_ready_for(&self, op: InjectOp) {
        x_display::room(&self.conn).await;
        if matches!(op, InjectOp::Warp { .. } | InjectOp::CapsLock { .. }) {
            x_display::answers(&self.conn, x_display::LONGEST).await;
        }
    }

    /// Injects one operation. An error means the X connection is gone.
    pub fn apply(&mut self, op: InjectOp) -> Result<(), String> {
        match op {
            InjectOp::Warp { edge, position } => self.warp(edge, position)?,
            InjectOp::Move { dx, dy } => self.move_rel(dx * self.scale, dy * self.scale)?,
            InjectOp::Button { code, pressed } => {
                let Some(btn) = evdev_button_to_x11(code) else {
                    debug!("kvm: ignoring an unmapped button");
                    return Ok(());
                };
                let event = if pressed {
                    BUTTON_PRESS_EVENT
                } else {
                    BUTTON_RELEASE_EVENT
                };
                self.fake(event, btn, x11rb::NONE, 0, 0)?;
            }
            InjectOp::Key { code, pressed } => {
                let Some(key) = evdev_key_to_x11(code) else {
                    debug!("kvm: ignoring an out-of-range key");
                    return Ok(());
                };
                let event = if pressed {
                    KEY_PRESS_EVENT
                } else {
                    KEY_RELEASE_EVENT
                };
                self.fake(event, key, x11rb::NONE, 0, 0)?;
            }
            // The X server repeats a held key itself.
            InjectOp::KeyRepeat { .. } => {}
            InjectOp::Scroll { axis, v120 } => {
                let clicks = self.scroll.add_v120(axis, v120);
                self.wheel_clicks(&clicks)?;
            }
            InjectOp::ScrollSmooth { axis, value } => {
                let clicks = self.scroll.add_smooth(axis, value);
                self.wheel_clicks(&clicks)?;
            }
            InjectOp::CapsLock { on } => self.caps_lock(on)?,
        }
        self.flush()
    }

    /// Waits until the server has read everything. It can drop what it has not read when we
    /// disconnect, and then a key whose release was in there stays down.
    pub async fn shutdown(self) {
        // The task goes on when nobody waits for it any longer.
        let read = crate::task::spawn(async move {
            x_display::answers(&self.conn, Duration::MAX).await;
        });
        if tokio::time::timeout(x_display::LONGEST, read)
            .await
            .is_err()
        {
            debug!("kvm x11: the display has not read the last input yet");
        }
    }

    pub fn clear_scroll(&mut self) {
        self.scroll.clear();
        self.rem_x = 0.0;
        self.rem_y = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::scale_in;

    #[test]
    fn the_scale_of_a_desktop_is_that_of_its_letters() {
        for (settings, scale) in [
            ("Xft.antialias:\t1\nXft.dpi:\t192\nXcursor.size:\t48\n", 2.0),
            ("Xft.dpi: 144", 1.5),
            ("Xft.dpi:\t96\n", 1.0),
            // Nobody makes everything smaller than that, and nobody else's number makes the pointer leap.
            ("Xft.dpi:\t72\n", 1.0),
            ("Xft.dpi:\t99999\n", 5.0),
            ("Xft.dpi:\tmany\n", 1.0),
            ("Xft.dpi:\t144.5\n", 1.5),
            ("Xft.dpi:\t-192\n", 1.0),
            ("Xft.dpi:", 1.0),
            ("*Xft.dpi:\t192\n", 1.0),
            ("", 1.0),
        ] {
            let got = scale_in(settings.as_bytes());
            assert_eq!(got.to_bits(), f64::to_bits(scale), "{settings:?}");
        }
    }
}
