// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: linux-helper/src/capture.c, linux-helper/src/screens.c

//! Input capture on X11: pointer barriers at the edges, and all input while driving. It has its
//! own connection, which is silent while nothing is at an edge.

use std::collections::{HashMap, VecDeque};
use std::os::fd::{AsRawFd, RawFd};
use std::time::{Duration, Instant};

use log::debug;
use tokio::io::unix::AsyncFd;
use x11rb::connection::Connection;
use x11rb::protocol::xfixes::{self, BarrierDirections};
use x11rb::protocol::xinput::{self, DeviceClassData, Fp3232, ValuatorMode, XIEventMask};
use x11rb::protocol::xproto::{
    ConnectionExt as _, CreateWindowAux, EventMask, GrabMode, GrabStatus, KeyButMask, ModMask,
    NotifyMode, Window, WindowClass,
};
use x11rb::protocol::{Event, randr};
use x11rb::rust_connection::RustConnection;

use super::capture::{Captured, Watch};
use super::crossing::{Held, desktop, landing_point, outer_edges, position};
use super::lane::{EventKind, ScrollAxis};
use super::receiver::{Edge, ScreenRect};
use super::x11::{monitors, whole_screen};

const GRAB_RETRIES: u32 = 5;
const GRAB_RETRY_GAP: Duration = Duration::from_millis(10);
/// The longest wait for the user to let go of the keys and buttons held when control returns.
const RELEASE_WAIT: Duration = Duration::from_secs(3);
/// evdev code + 8.
const SCROLL_LOCK: u8 = 78;
const X11_KEYCODE_OFFSET: u32 = 8;
const ALL_MASTERS: u16 = 1;

/// All input is ours, from [`X11Capture::start`] until everything held is let go.
struct Grab {
    /// Not the root window, so that losing the grab shows as a focus change of this one.
    window: Window,
    /// Set by [`X11Capture::stop`]: when to stop waiting for held keys and buttons.
    release_by: Option<Instant>,
}

#[derive(Clone, Copy)]
struct Device {
    /// Its motion is a place, not a distance: a tablet, or the pointer of a virtual machine.
    absolute: bool,
    /// It carries injected input (XTest), also our own.
    injected: bool,
}

pub struct X11Capture {
    // Declared before `conn`, so that epoll lets go of the descriptor before `conn` closes it.
    async_fd: AsyncFd<RawFd>,
    conn: RustConnection,
    root: Window,
    screen: ScreenRect,
    monitors: Vec<ScreenRect>,
    watch: Watch,
    barriers: Vec<(xfixes::Barrier, Edge)>,
    lock_key: bool,
    /// Time of the last release of Scroll Lock: a press at the same moment is a repeat.
    lock_released: u32,
    grab: Option<Grab>,
    raw: bool,
    devices: HashMap<u16, Device>,
    queue: VecDeque<Captured>,
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

impl X11Capture {
    pub fn open() -> Result<Self, String> {
        let (conn, screen_num) = RustConnection::connect(None).map_err(text)?;
        let screen = conn.setup().roots.get(screen_num).ok_or("no screen")?;
        let (root, screen) = (screen.root, whole_screen(screen));

        let xfixes = xfixes::query_version(&conn, 5, 0).map_err(text)?;
        xfixes.reply().map_err(|e| format!("no XFixes: {e}"))?;
        let xi = xinput::xi_query_version(&conn, 2, 3).map_err(text)?;
        let xi = xi.reply().map_err(|e| format!("no XInput 2: {e}"))?;
        if (xi.major_version, xi.minor_version) < (2, 3) {
            return Err("XInput older than 2.3".to_owned());
        }
        let events = randr::NotifyMask::SCREEN_CHANGE | randr::NotifyMask::CRTC_CHANGE;
        if let Ok(cookie) = randr::query_version(&conn, 1, 5)
            && cookie.reply().is_ok()
        {
            randr::select_input(&conn, root, events).map_err(text)?;
        }

        // SAFETY: `conn` owns the descriptor and outlives `async_fd`, which is declared first in
        // the struct.
        let async_fd = unsafe { AsyncFd::register(conn.stream().as_raw_fd()) }.map_err(text)?;
        let mut capture = Self {
            async_fd,
            monitors: monitors(&conn, root, screen),
            conn,
            root,
            screen,
            watch: Watch::default(),
            barriers: Vec::new(),
            lock_key: false,
            lock_released: 0,
            grab: None,
            raw: false,
            devices: HashMap::new(),
            queue: VecDeque::new(),
        };
        capture.select_events().map_err(text)?;
        Ok(capture)
    }

    pub fn watch(&mut self, watch: &Watch) -> Result<(), String> {
        self.watch = watch.clone();
        self.devices.clear();
        self.update().map_err(text)
    }

    /// Sets the barriers, the Scroll Lock key and the events for the present state.
    fn update(&mut self) -> Result<(), x11rb::errors::ReplyOrIdError> {
        for (barrier, _) in self.barriers.drain(..) {
            xfixes::delete_pointer_barrier(&self.conn, barrier)?;
        }
        let edges = match self.watch.driven {
            true => self.watch.back.as_slice(),
            false => &self.watch.open,
        };
        for &edge in edges {
            for strip in outer_edges(&self.monitors, edge) {
                let barrier = self.conn.generate_id()?;
                let (x1, y1, x2, y2, inward) = barrier_line(edge, strip);
                let at = |v: i32| u16::try_from(v).unwrap_or(0);
                let (x1, y1, x2, y2) = (at(x1), at(y1), at(x2), at(y2));
                let (conn, root) = (&self.conn, self.root);
                xfixes::create_pointer_barrier(conn, barrier, root, x1, y1, x2, y2, inward, &[])?;
                self.barriers.push((barrier, edge));
            }
        }

        let lock_key = !self.watch.driven && !self.watch.open.is_empty();
        if lock_key != self.lock_key {
            self.lock_key = lock_key;
            // Also with Caps Lock and Num Lock on.
            for locks in [
                ModMask::default(),
                ModMask::LOCK,
                ModMask::M2,
                ModMask::LOCK | ModMask::M2,
            ] {
                if lock_key {
                    let mode = GrabMode::ASYNC;
                    self.conn
                        .grab_key(false, self.root, locks, SCROLL_LOCK, mode, mode)?;
                } else {
                    self.conn.ungrab_key(SCROLL_LOCK, self.root, locks)?;
                }
            }
        }
        self.select_events()?;
        Ok(())
    }

    fn select_events(&mut self) -> Result<(), x11rb::errors::ConnectionError> {
        self.raw = self.grab.is_some() || self.watch.driven;
        let mut mask = XIEventMask::BARRIER_HIT | XIEventMask::BARRIER_LEAVE;
        if self.raw {
            mask |= XIEventMask::RAW_MOTION
                | XIEventMask::RAW_BUTTON_PRESS
                | XIEventMask::RAW_BUTTON_RELEASE
                | XIEventMask::RAW_KEY_PRESS
                | XIEventMask::RAW_KEY_RELEASE;
        }
        let masks = [xinput::EventMask {
            deviceid: ALL_MASTERS,
            mask: vec![mask],
        }];
        xinput::xi_select_events(&self.conn, self.root, &masks)?;
        self.conn.flush()
    }

    /// Takes the pointer and the keyboard, hides the cursor and parks it in the middle.
    pub async fn start(&mut self) -> Result<(), String> {
        self.end_grab();
        let window = self.conn.generate_id().map_err(text)?;
        let aux = CreateWindowAux::new()
            .override_redirect(1)
            .event_mask(EventMask::FOCUS_CHANGE);
        let all = desktop(&self.monitors);
        let middle = |at: i32, len: u32| i16::try_from(at.saturating_add_unsigned(len / 2));
        let x = middle(all.x, all.width).unwrap_or(0);
        let y = middle(all.y, all.height).unwrap_or(0);
        let class = WindowClass::INPUT_ONLY;
        self.conn
            .create_window(0, window, self.root, x, y, 1, 1, 0, class, 0, &aux)
            .and_then(|_| self.conn.map_window(window))
            .map_err(text)?;

        let mut result = self.take_input(window);
        for _ in 0..GRAB_RETRIES {
            if !matches!(result, Ok(false)) {
                break;
            }
            tokio::time::sleep(GRAB_RETRY_GAP).await;
            result = self.take_input(window);
        }
        if !matches!(result, Ok(true)) {
            let _ = self.conn.destroy_window(window);
            let _ = self.conn.flush();
            return Err(result.err().unwrap_or("another program has it".to_owned()));
        }
        self.grab = Some(Grab {
            window,
            release_by: None,
        });
        self.devices.clear();
        self.queue.clear();
        let hidden = xfixes::hide_cursor(&self.conn, self.root).map(drop);
        let ready = hidden.and_then(|()| self.select_events());
        if ready.is_err() {
            self.end_grab();
        }
        ready.map_err(text)
    }

    /// Grabs both the pointer and the keyboard, or neither.
    fn take_input(&self, window: Window) -> Result<bool, String> {
        // Confined to the 1 pixel of the window: nothing on this screen notices the motion.
        if !self.grab_pointer(window, window)? {
            return Ok(false);
        }
        let (now, mode) = (x11rb::CURRENT_TIME, GrabMode::ASYNC);
        let keyboard = self.conn.grab_keyboard(false, window, now, mode, mode);
        let keyboard = keyboard.map_err(text)?.reply().map_err(text)?;
        let taken = keyboard.status == GrabStatus::SUCCESS;
        if !taken {
            self.conn.ungrab_pointer(now).map_err(text)?;
        }
        Ok(taken)
    }

    fn grab_pointer(&self, window: Window, confine_to: Window) -> Result<bool, String> {
        let events = EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE;
        let (now, mode) = (x11rb::CURRENT_TIME, GrabMode::ASYNC);
        let grab = self
            .conn
            .grab_pointer(
                false,
                window,
                events,
                mode,
                mode,
                confine_to,
                x11rb::NONE,
                now,
            )
            .map_err(text)?;
        Ok(grab.reply().map_err(text)?.status == GrabStatus::SUCCESS)
    }

    pub fn stop(&mut self, edge: Edge, position: f64) {
        if let Some(grab) = &mut self.grab
            && grab.release_by.is_none()
        {
            grab.release_by = Some(Instant::now() + RELEASE_WAIT);
            self.queue.clear();
            if let Err(e) = self.give_back(edge, position) {
                debug!("kvm: X11: {e}");
            }
        }
    }

    fn give_back(&mut self, edge: Edge, position: f64) -> Result<(), String> {
        let Some(grab) = &self.grab else {
            return Ok(());
        };
        // Still grabbed for a held button, but free to move.
        self.grab_pointer(grab.window, x11rb::NONE)?;
        if let Some((x, y)) = landing_point(&self.monitors, edge, position) {
            let at = |v: i32| i16::try_from(v).unwrap_or(0);
            let (root, none) = (self.root, x11rb::NONE);
            self.conn
                .warp_pointer(none, root, 0, 0, 0, 0, at(x), at(y))
                .map_err(text)?;
        }
        xfixes::show_cursor(&self.conn, self.root).map_err(text)?;
        self.release_what_is_free()
    }

    /// Lets go of the pointer if no button is held, and of the keyboard if no key is: nothing
    /// that was pressed for the other computer may arrive here.
    fn release_what_is_free(&mut self) -> Result<(), String> {
        let buttons = self.pointer()?.held.button;
        let keys = self.conn.query_keymap().map_err(text)?;
        let keys = keys.reply().map_err(text)?.keys.iter().any(|k| *k != 0);
        let now = x11rb::CURRENT_TIME;
        if !buttons {
            self.conn.ungrab_pointer(now).map_err(text)?;
        }
        if !keys {
            self.conn.ungrab_keyboard(now).map_err(text)?;
        }
        if !buttons && !keys {
            self.end_grab();
        }
        self.conn.flush().map_err(text)
    }

    fn end_grab(&mut self) {
        let Some(grab) = self.grab.take() else {
            return;
        };
        let conn = &self.conn;
        let _ = conn.ungrab_pointer(x11rb::CURRENT_TIME);
        let _ = conn.ungrab_keyboard(x11rb::CURRENT_TIME);
        let _ = conn.destroy_window(grab.window);
        if grab.release_by.is_none() {
            let _ = xfixes::show_cursor(conn, self.root);
        }
        let _ = self.select_events();
    }

    /// Everything is ours, and to be sent.
    fn driving(&self) -> bool {
        self.grab.as_ref().is_some_and(|g| g.release_by.is_none())
    }

    pub async fn next(&mut self) -> Captured {
        loop {
            if let Some(captured) = self.queue.pop_front() {
                return captured;
            }
            if let Err(e) = self.step().await {
                return Captured::Closed(e.into());
            }
        }
    }

    /// Handles one event, or waits for more.
    async fn step(&mut self) -> Result<(), String> {
        if let Some(event) = self.conn.poll_for_event().map_err(text)? {
            return self.on_event(event);
        }
        self.conn.flush().map_err(text)?;
        let release_by = self.grab.as_ref().and_then(|g| g.release_by);
        tokio::select! {
            ready = self.async_fd.readable() => ready.map_err(text)?.clear_ready(),
            () = super::service::wait_deadline(release_by) => self.end_grab(),
        }
        Ok(())
    }

    fn on_event(&mut self, event: Event) -> Result<(), String> {
        match event {
            Event::XinputBarrierHit(e) if !self.driving() => {
                self.at_barrier(e.barrier, Some((e.dx, e.dy)))?;
            }
            Event::XinputBarrierLeave(e) if !self.driving() => self.at_barrier(e.barrier, None)?,
            Event::XinputRawMotion(e) if self.driving() || self.watch.driven => {
                let device = self.device(e.sourceid)?;
                let axes = e.valuator_mask.first().copied().unwrap_or(0);
                let mut values = e.axisvalues.iter().copied().map(from_fp3232);
                let mut axis = |bit: u32| {
                    let moved = axes & (1 << bit) != 0;
                    moved.then(|| values.next()).flatten().unwrap_or(0.0)
                };
                let (dx, dy) = (axis(0), axis(1));
                if !device.absolute && (dx, dy) != (0.0, 0.0) {
                    self.report(device, Captured::Motion { dx, dy });
                }
            }
            Event::XinputRawButtonPress(e) => self.on_button(e.sourceid, e.detail, true)?,
            Event::XinputRawButtonRelease(e) => self.on_button(e.sourceid, e.detail, false)?,
            Event::XinputRawKeyPress(e) => self.on_key(e.sourceid, e.detail, true)?,
            Event::XinputRawKeyRelease(e) => self.on_key(e.sourceid, e.detail, false)?,
            // Only Scroll Lock, at home: with a grab all keys come as raw events.
            Event::KeyPress(e) if self.grab.is_none() && e.detail == SCROLL_LOCK => {
                if e.time != self.lock_released {
                    let kind = key_event(u32::from(SCROLL_LOCK), true);
                    self.queue.extend(kind.map(Captured::Event));
                }
            }
            Event::KeyRelease(e) if e.detail == SCROLL_LOCK => self.lock_released = e.time,
            Event::FocusOut(e)
                // While grabbed: the focus moved between other windows, and the input is still ours.
                if e.mode != NotifyMode::WHILE_GRABBED
                    && self.driving()
                    && self.grab.as_ref().is_some_and(|g| g.window == e.event) =>
            {
                self.queue
                    .push_back(Captured::Lost("another program took the input".into()));
            }
            Event::RandrScreenChangeNotify(_) | Event::RandrNotify(_) => {
                self.monitors = monitors(&self.conn, self.root, self.screen);
                self.update().map_err(text)?;
            }
            Event::Error(e) => debug!("kvm: X11 refused a request: {:?}", e.error_kind),
            _ => {}
        }
        Ok(())
    }

    fn at_barrier(
        &mut self,
        barrier: xfixes::Barrier,
        moved: Option<(Fp3232, Fp3232)>,
    ) -> Result<(), String> {
        let Some(&(_, edge)) = self.barriers.iter().find(|(id, _)| *id == barrier) else {
            return Ok(());
        };
        let outward = match moved {
            Some((dx, dy)) => super::crossing::outward(edge, from_fp3232(dx), from_fp3232(dy)),
            None => -1.0,
        };
        let pointer = self.pointer()?;
        self.queue.push_back(Captured::Push {
            edge,
            outward,
            position: Some(position(
                desktop(&self.monitors),
                edge,
                pointer.x,
                pointer.y,
            )),
            held: pointer.held,
        });
        Ok(())
    }

    fn on_button(&mut self, source: u16, button: u32, pressed: bool) -> Result<(), String> {
        let wheel = |axis, v120| pressed.then_some(EventKind::Scroll { axis, v120 });
        let click = |code| Some(EventKind::Button { code, pressed });
        // `evdev_button_to_x11` the other way round, and the wheel.
        let kind = match button {
            1 => click(272),
            2 => click(274),
            3 => click(273),
            4 => wheel(ScrollAxis::Vertical, -120),
            5 => wheel(ScrollAxis::Vertical, 120),
            6 => wheel(ScrollAxis::Horizontal, -120),
            7 => wheel(ScrollAxis::Horizontal, 120),
            8 => click(275),
            9 => click(276),
            _ => None,
        };
        self.on_input(source, kind, pressed)
    }

    fn on_key(&mut self, source: u16, keycode: u32, pressed: bool) -> Result<(), String> {
        self.on_input(source, key_event(keycode, pressed), pressed)
    }

    fn on_input(
        &mut self,
        source: u16,
        kind: Option<EventKind>,
        pressed: bool,
    ) -> Result<(), String> {
        if self.grab.is_some() && !self.driving() {
            // Waiting for what is held.
            return if pressed {
                Ok(())
            } else {
                self.release_what_is_free()
            };
        }
        let device = self.device(source)?;
        if let Some(kind) = kind {
            self.report(device, Captured::Event(kind));
        }
        Ok(())
    }

    /// While driving every device counts, while driven only the real ones.
    fn report(&mut self, device: Device, captured: Captured) {
        if self.driving() || (self.watch.driven && !device.injected) {
            self.queue.push_back(captured);
        }
    }

    fn device(&mut self, id: u16) -> Result<Device, String> {
        if let Some(device) = self.devices.get(&id) {
            return Ok(*device);
        }
        let mut device = Device {
            absolute: false,
            injected: false,
        };
        let cookie = xinput::xi_query_device(&self.conn, id).map_err(text)?;
        // An error: it was unplugged a moment ago.
        for info in cookie.reply().map(|r| r.infos).unwrap_or_default() {
            device.injected = info.name.windows(5).any(|part| part == b"XTEST");
            device.absolute = info.classes.iter().any(|class| {
                matches!(&class.data, DeviceClassData::Valuator(v)
                    if v.number == 0 && v.mode == ValuatorMode::ABSOLUTE)
            });
        }
        self.devices.insert(id, device);
        Ok(device)
    }

    fn pointer(&self) -> Result<Pointer, String> {
        let reply = self.conn.query_pointer(self.root).map_err(text)?;
        let reply = reply.reply().map_err(text)?;
        let has = |mask: KeyButMask| reply.mask.contains(mask);
        Ok(Pointer {
            x: i32::from(reply.root_x),
            y: i32::from(reply.root_y),
            held: Held {
                button: u16::from(reply.mask) & 0x1f00 != 0,
                control: has(KeyButMask::CONTROL),
                alt: has(KeyButMask::MOD1),
                shift: has(KeyButMask::SHIFT),
                super_key: has(KeyButMask::MOD4),
                scroll_lock: false,
                caps_lock: Some(has(KeyButMask::LOCK)),
            },
        })
    }

    /// Gives everything back, but what is still held only when it is let go (see [`Self::stop`]).
    /// The server does the rest when the connection closes.
    pub fn close(mut self) {
        if self.driving() {
            self.end_grab();
        }
        let _ = self.watch(&Watch::default());
        if self.grab.is_some() {
            tokio::task::spawn_local(async move {
                while self.grab.is_some() && self.step().await.is_ok() {}
                self.sync();
            });
        } else {
            self.sync();
        }
    }

    fn sync(&self) {
        if let Err(e) = x11rb::wrapper::ConnectionExt::sync(&self.conn) {
            debug!("kvm: X11: {e}");
        }
    }
}

struct Pointer {
    x: i32,
    y: i32,
    held: Held,
}

fn from_fp3232(v: Fp3232) -> f64 {
    f64::from(v.integral) + f64::from(v.frac) / 4_294_967_296.0
}

fn key_event(keycode: u32, pressed: bool) -> Option<EventKind> {
    let code = u16::try_from(keycode.checked_sub(X11_KEYCODE_OFFSET)?).ok()?;
    Some(EventKind::Key { code, pressed })
}

/// The barrier for one strip of an outer edge, and the way it lets the pointer through. A barrier
/// lies before the pixel it is named after, so at the right and the bottom it is the next one.
fn barrier_line(edge: Edge, strip: ScreenRect) -> (i32, i32, i32, i32, BarrierDirections) {
    let last = |at: i32, len: u32| at.saturating_add_unsigned(len.saturating_sub(1));
    let (x, y) = (strip.x, strip.y);
    let (end_x, end_y) = (last(x, strip.width), last(y, strip.height));
    match edge {
        Edge::Left => (x, y, x, end_y, BarrierDirections::POSITIVE_X),
        Edge::Right => (x + 1, y, x + 1, end_y, BarrierDirections::NEGATIVE_X),
        Edge::Top => (x, y, end_x, y, BarrierDirections::POSITIVE_Y),
        Edge::Bottom => (x, y + 1, end_x, y + 1, BarrierDirections::NEGATIVE_Y),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // screens.c screens_barriers().
    #[test]
    fn barriers_lie_just_outside_the_last_pixel() {
        let monitors = [ScreenRect {
            x: 0,
            y: 100,
            width: 800,
            height: 600,
        }];
        for (edge, line) in [
            (Edge::Left, (0, 100, 0, 699, BarrierDirections::POSITIVE_X)),
            (
                Edge::Right,
                (800, 100, 800, 699, BarrierDirections::NEGATIVE_X),
            ),
            (Edge::Top, (0, 100, 799, 100, BarrierDirections::POSITIVE_Y)),
            (
                Edge::Bottom,
                (0, 700, 799, 700, BarrierDirections::NEGATIVE_Y),
            ),
        ] {
            let strips = outer_edges(&monitors, edge);
            assert_eq!(barrier_line(edge, strips[0]), line, "{edge:?}");
        }
    }

    #[test]
    fn fixed_point_numbers() {
        let fp = |integral, frac| from_fp3232(Fp3232 { integral, frac });
        assert_eq!(fp(3, 1 << 31), 3.5);
        assert_eq!(fp(-1, 1 << 30), -0.75);
    }
}
