// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: linux-helper/src/inject.c

use log::{debug, warn};
use x11rb::connection::Connection;
use x11rb::protocol::randr;
use x11rb::protocol::xproto::{
    BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, KEY_PRESS_EVENT, KEY_RELEASE_EVENT,
    MOTION_NOTIFY_EVENT, Window,
};
use x11rb::protocol::xtest;
use x11rb::rust_connection::RustConnection;

use super::receiver::{
    Edge, InjectOp, ScreenRect, ScrollAccum, edge_warp_point, evdev_button_to_x11,
    evdev_key_to_x11,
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

    fn warp(&mut self, edge: Edge, position: f64) {
        let rect = self.screen_union();
        let (x, y) = edge_warp_point(rect, edge, position);
        self.rem_x = 0.0;
        self.rem_y = 0.0;
        let rx = i16::try_from(x).unwrap_or(if x < 0 { i16::MIN } else { i16::MAX });
        let ry = i16::try_from(y).unwrap_or(if y < 0 { i16::MIN } else { i16::MAX });
        if let Err(e) = xtest::fake_input(
            &self.conn,
            MOTION_NOTIFY_EVENT,
            0,
            x11rb::CURRENT_TIME,
            self.root,
            rx,
            ry,
            0,
        ) {
            warn!("kvm: X11 warp failed: {e}");
            return;
        }
        let _ = self.conn.flush();
    }

    fn move_rel(&mut self, dx: f64, dy: f64) {
        self.rem_x += dx;
        self.rem_y += dy;
        let ix = self
            .rem_x
            .round()
            .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16;
        let iy = self
            .rem_y
            .round()
            .clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16;
        self.rem_x -= f64::from(ix);
        self.rem_y -= f64::from(iy);
        if ix == 0 && iy == 0 {
            return;
        }
        if let Err(e) = xtest::fake_input(
            &self.conn,
            MOTION_NOTIFY_EVENT,
            1,
            x11rb::CURRENT_TIME,
            x11rb::NONE,
            ix,
            iy,
            0,
        ) {
            warn!("kvm: X11 relative motion failed: {e}");
            return;
        }
        let _ = self.conn.flush();
    }

    fn button(&self, code: u16, pressed: bool) {
        let Some(xbtn) = evdev_button_to_x11(code) else {
            debug!("kvm: ignoring unmapped evdev button {code}");
            return;
        };
        let ev_type = if pressed {
            BUTTON_PRESS_EVENT
        } else {
            BUTTON_RELEASE_EVENT
        };
        if let Err(e) = xtest::fake_input(
            &self.conn,
            ev_type,
            xbtn,
            x11rb::CURRENT_TIME,
            x11rb::NONE,
            0,
            0,
            0,
        ) {
            warn!("kvm: X11 button inject failed: {e}");
            return;
        }
        let _ = self.conn.flush();
    }

    fn key(&self, code: u16, pressed: bool) {
        let Some(xkey) = evdev_key_to_x11(code) else {
            debug!("kvm: ignoring out-of-range evdev key {code}");
            return;
        };
        let ev_type = if pressed {
            KEY_PRESS_EVENT
        } else {
            KEY_RELEASE_EVENT
        };
        if let Err(e) = xtest::fake_input(
            &self.conn,
            ev_type,
            xkey,
            x11rb::CURRENT_TIME,
            x11rb::NONE,
            0,
            0,
            0,
        ) {
            warn!("kvm: X11 key inject failed: {e}");
            return;
        }
        let _ = self.conn.flush();
    }

    fn wheel_clicks(&self, clicks: &[u8]) {
        if clicks.is_empty() {
            return;
        }
        for &btn in clicks {
            let _ = xtest::fake_input(
                &self.conn,
                BUTTON_PRESS_EVENT,
                btn,
                x11rb::CURRENT_TIME,
                x11rb::NONE,
                0,
                0,
                0,
            );
            let _ = xtest::fake_input(
                &self.conn,
                BUTTON_RELEASE_EVENT,
                btn,
                x11rb::CURRENT_TIME,
                x11rb::NONE,
                0,
                0,
                0,
            );
        }
        let _ = self.conn.flush();
    }

    pub fn apply(&mut self, op: InjectOp) {
        match op {
            InjectOp::Warp { edge, position } => self.warp(edge, position),
            InjectOp::Move { dx, dy } => self.move_rel(dx, dy),
            InjectOp::Button { code, pressed } => self.button(code, pressed),
            InjectOp::Key { code, pressed } => self.key(code, pressed),
            InjectOp::Scroll { axis, v120 } => {
                let clicks = self.scroll.add_v120(axis, v120);
                self.wheel_clicks(&clicks);
            }
            InjectOp::ScrollSmooth { axis, value } => {
                let clicks = self.scroll.add_smooth(axis, value);
                self.wheel_clicks(&clicks);
            }
        }
    }

    pub fn clear_scroll(&mut self) {
        self.scroll.clear();
        self.rem_x = 0.0;
        self.rem_y = 0.0;
    }
}
