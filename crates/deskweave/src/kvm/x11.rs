// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: linux-helper/src/inject.c

use log::debug;
use x11rb::connection::Connection;
use x11rb::protocol::randr;
use x11rb::protocol::xproto::{
    BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, KEY_PRESS_EVENT, KEY_RELEASE_EVENT,
    MOTION_NOTIFY_EVENT, Window,
};
use x11rb::protocol::xtest;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use super::receiver::{
    Edge, InjectOp, ScreenRect, ScrollAccum, edge_warp_point, evdev_button_to_x11, evdev_key_to_x11,
};

pub struct X11Backend {
    conn: RustConnection,
    root: Window,
    fallback_screen: ScreenRect,
    has_randr: bool,
    rem_x: f64,
    rem_y: f64,
    scroll: ScrollAccum,
}

impl X11Backend {
    pub fn open() -> Result<Self, String> {
        let (conn, screen_num) =
            RustConnection::connect(None).map_err(|e| format!("X11 connect failed: {e}"))?;
        let screen = conn
            .setup()
            .roots
            .get(screen_num)
            .ok_or_else(|| "X11 screen not found".to_owned())?;
        let root = screen.root;
        let fallback_screen = ScreenRect {
            x: 0,
            y: 0,
            width: u32::from(screen.width_in_pixels),
            height: u32::from(screen.height_in_pixels),
        };

        let xt = xtest::get_version(&conn, 2, 1)
            .map_err(|e| format!("XTest query failed: {e}"))?
            .reply()
            .map_err(|e| format!("XTest unavailable: {e}"))?;
        debug!(
            "kvm: X11 XTest {}.{} ready",
            xt.major_version, xt.minor_version
        );

        let has_randr = randr::query_version(&conn, 1, 5)
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some();

        Ok(Self {
            conn,
            root,
            fallback_screen,
            has_randr,
            rem_x: 0.0,
            rem_y: 0.0,
            scroll: ScrollAccum::new(),
        })
    }

    fn screen_union(&self) -> ScreenRect {
        if !self.has_randr {
            return self.fallback_screen;
        }
        let Ok(cookie) = randr::get_monitors(&self.conn, self.root, true) else {
            return self.fallback_screen;
        };
        let Ok(reply) = cookie.reply() else {
            return self.fallback_screen;
        };
        if reply.monitors.is_empty() {
            return self.fallback_screen;
        }
        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;
        for m in &reply.monitors {
            let mx = i32::from(m.x);
            let my = i32::from(m.y);
            let mw = i32::from(m.width);
            let mh = i32::from(m.height);
            if mw == 0 || mh == 0 {
                continue;
            }
            min_x = min_x.min(mx);
            min_y = min_y.min(my);
            max_x = max_x.max(mx.saturating_add(mw));
            max_y = max_y.max(my.saturating_add(mh));
        }
        if min_x >= max_x || min_y >= max_y {
            return self.fallback_screen;
        }
        ScreenRect {
            x: min_x,
            y: min_y,
            width: u32::try_from(max_x.saturating_sub(min_x)).unwrap_or(self.fallback_screen.width),
            height: u32::try_from(max_y.saturating_sub(min_y))
                .unwrap_or(self.fallback_screen.height),
        }
    }

    /// Queues one XTest event; [`Self::flush`] sends it.
    fn fake(&self, event: u8, detail: u8, root: Window, x: i16, y: i16) -> Result<(), String> {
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

    fn flush(&self) -> Result<(), String> {
        self.conn.flush().map_err(|e| e.to_string())
    }

    fn warp(&mut self, edge: Edge, position: f64) -> Result<(), String> {
        // Nothing else reads this connection; keyboard changes and errors would pile up in it.
        while self
            .conn
            .poll_for_event()
            .map_err(|e| e.to_string())?
            .is_some()
        {}
        let (x, y) = edge_warp_point(self.screen_union(), edge, position);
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

    fn wheel_clicks(&self, clicks: &[u8]) -> Result<(), String> {
        for &btn in clicks {
            self.fake(BUTTON_PRESS_EVENT, btn, x11rb::NONE, 0, 0)?;
            self.fake(BUTTON_RELEASE_EVENT, btn, x11rb::NONE, 0, 0)?;
        }
        Ok(())
    }

    /// Injects one operation. An error means the X connection is gone.
    pub fn apply(&mut self, op: InjectOp) -> Result<(), String> {
        match op {
            InjectOp::Warp { edge, position } => self.warp(edge, position)?,
            InjectOp::Move { dx, dy } => self.move_rel(dx, dy)?,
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
            InjectOp::Scroll { axis, v120 } => {
                let clicks = self.scroll.add_v120(axis, v120);
                self.wheel_clicks(&clicks)?;
            }
            InjectOp::ScrollSmooth { axis, value } => {
                let clicks = self.scroll.add_smooth(axis, value);
                self.wheel_clicks(&clicks)?;
            }
        }
        self.flush()
    }

    /// Waits until the server has read everything. It can drop what it has not read when we
    /// disconnect, and then a key whose release was in there stays down.
    pub fn shutdown(self) {
        if let Err(e) = self.conn.sync() {
            debug!("kvm x11: the last input may be lost: {e}");
        }
    }

    pub fn clear_scroll(&mut self) {
        self.scroll.clear();
        self.rem_x = 0.0;
        self.rem_y = 0.0;
    }
}
