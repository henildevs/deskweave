// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: linux-helper/src/capture.c, linux-helper/src/screens.c

//! Input capture on X11: pointer barriers at the edges, and all input while driving. It has its
//! own connection, which is silent while nothing is at an edge.

use std::collections::VecDeque;
use std::os::fd::{AsRawFd, RawFd};
use std::pin::Pin;
use std::time::{Duration, Instant};

use log::debug;
use tokio::io::unix::AsyncFd;
use x11rb::connection::{Connection, SequenceNumber};
use x11rb::cookie::Cookie;
use x11rb::errors::ReplyError;
use x11rb::protocol::shape::{ConnectionExt as _, SK};
use x11rb::protocol::xfixes::{self, BarrierDirections};
use x11rb::protocol::xinput::{self, DeviceClassData, Fp3232, ValuatorMode, XIEventMask};
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConnectionExt as _, CreateNotifyEvent,
    CreateWindowAux, DestroyNotifyEvent, EventMask, GetGeometryReply, GetInputFocusReply, GrabMode,
    GrabStatus, KeyButMask, MapNotifyEvent, MapState, ModMask, NotifyDetail, NotifyMode,
    UnmapNotifyEvent, Window, WindowClass,
};
use x11rb::protocol::{Event, randr};

use super::capture::{Captured, Watch};
use super::crossing::{Held, desktop, in_top_corner, landing_point, outer_edges, position};
use super::lane::{EventKind, ScrollAxis};
use super::receiver::{Edge, ScreenRect};
use super::x11::{self, monitors, whole_screen};
use crate::features::Reason;
use crate::few::FewMap;
use crate::x_display::{self, Display};

const GRAB_RETRIES: u32 = 5;
const GRAB_RETRY_GAP: Duration = Duration::from_millis(10);
/// The longest wait for the user to let go of the keys and buttons held when control returns.
const RELEASE_WAIT: Duration = Duration::from_secs(3);
/// When a window closes, no window may have the focus until the window manager gives it to another one. That takes some ms.
const FOCUS_MOVES: Duration = Duration::from_millis(100);
/// So long the pointer stays at home for a lock screen: those that try again for the input do so within a second.
const MAKES_WAY: Duration = Duration::from_secs(2);
/// evdev code + 8.
const SCROLL_LOCK: u8 = 78;
const RIGHT_ALT: usize = 108;
const X11_KEYCODE_OFFSET: u32 = 8;
const ALL_DEVICES: u16 = 0;
const ALL_MASTERS: u16 = 1;

/// All input is ours, from [`X11Capture::start`] until everything held is let go.
struct Grab {
    /// Not the root window, so that losing the grab shows as a focus change of this one.
    window: Window,
    /// Set by [`X11Capture::stop`]: when to stop waiting for held keys and buttons.
    release_by: Option<Instant>,
}

#[derive(Clone, Copy, Default)]
struct Device {
    /// Its motion is a place, not a distance: a tablet, or the pointer of a virtual machine.
    absolute: bool,
    /// It carries injected input (XTest), also our own.
    injected: bool,
}

pub struct X11Capture {
    // Declared before `conn`, so that epoll lets go of the descriptor before `conn` closes it.
    async_fd: AsyncFd<RawFd>,
    conn: Display,
    root: Window,
    screen: ScreenRect,
    monitors: Vec<ScreenRect>,
    /// That of the desktop when the pointer went over.
    scale: f64,
    watch: Watch,
    barriers: Vec<(xfixes::Barrier, Edge)>,
    lock_key: bool,
    /// Time of the last release of Scroll Lock: a press at the same moment is a repeat.
    lock_released: u32,
    grab: Option<Grab>,
    /// Who the window manager is, see [`Self::maker`].
    manager: Option<u32>,
    /// No window had the focus. When to find out why.
    no_focus: Option<Instant>,
    /// When the last window went away.
    closed: Option<Instant>,
    /// When the pointer came home for a lock screen.
    made_way: Option<Instant>,
    /// The window that kept the pointer here the last time. It says when it goes.
    covered_by: Option<Window>,
    /// While the input is ours.
    locks: Option<Announcement>,
    /// What is asked for, and the number of the question.
    asked: VecDeque<(Question, SequenceNumber)>,
    raw: bool,
    devices: FewMap<u16, Device>,
    queue: VecDeque<Captured>,
}

enum Question {
    Size(Window),
    Focus,
}

type Announcement = Pin<Box<dyn Future<Output = ()>>>;

/// Ends when the lock screen of KDE is about to come. It tries only for a short time to get the input, and has no window
/// before that. On another desktop, or without a bus, this never ends.
#[cfg(feature = "kvm-portal")]
async fn kde_locks() {
    use crate::dbus::{bus_address, connect, next, send, to_bus};
    let listen = async {
        let mut bus = connect(&bus_address()?).await?;
        let rule = "type='signal',interface='org.kde.screensaver',member='AboutToLock'";
        let rule = to_bus("AddMatch", &rule).map_err(|_| "no message")?;
        send(&bus.to, &rule).await?;
        while next(&mut bus)
            .await?
            .header()
            .member()
            .is_none_or(|m| m != "AboutToLock")
        {}
        Ok::<_, &str>(())
    };
    if let Err(e) = listen.await {
        debug!("kvm: nobody says when the screen locks: {e}");
        std::future::pending().await
    }
}

/// The number of a question whose answer is read later. A cookie that is dropped throws the answer away.
fn keep<R: x11rb::x11_utils::TryParse>(cookie: Cookie<'_, Display, R>) -> SequenceNumber {
    let number = cookie.sequence_number();
    std::mem::forget(cookie);
    number
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

impl X11Capture {
    pub async fn open() -> Result<Self, String> {
        x_display::open(Self::with).await
    }

    fn with((conn, screen_num): (Display, usize)) -> Result<Self, String> {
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
            scale: 1.0,
            conn,
            root,
            screen,
            watch: Watch::default(),
            barriers: Vec::new(),
            lock_key: false,
            lock_released: 0,
            grab: None,
            manager: None,
            no_focus: None,
            closed: None,
            made_way: None,
            covered_by: None,
            locks: None,
            asked: VecDeque::new(),
            raw: false,
            devices: FewMap::default(),
            queue: VecDeque::new(),
        };
        capture.select_events().map_err(text)?;
        Ok(capture)
    }

    pub fn scale(&self) -> f64 {
        self.scale
    }

    /// Somebody else has seen that the display stands still.
    pub fn give_up(&self) {
        self.conn.stream().give_up();
    }

    /// The display stood still for too long, and nothing works here any more.
    pub fn gave_up(&self) -> bool {
        self.conn.stream().gave_up()
    }

    pub fn watch(&mut self, watch: &Watch) -> Result<(), String> {
        self.watch = watch.clone();
        // While driving they are known, see `start`.
        if self.grab.is_none() {
            self.devices.clear();
        }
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
        self.watch_windows(self.grab.is_some())?;
        self.conn.flush()
    }

    fn watch_windows(&self, yes: bool) -> Result<(), x11rb::errors::ConnectionError> {
        let events = match yes {
            true => EventMask::SUBSTRUCTURE_NOTIFY | EventMask::FOCUS_CHANGE,
            false => EventMask::NO_EVENT,
        };
        let aux = ChangeWindowAttributesAux::new().event_mask(events);
        self.conn.change_window_attributes(self.root, &aux)?;
        Ok(())
    }

    /// Between two of its windows a lock screen does not have the input, but one of them covers the screen all the time.
    fn cover(&self) -> Result<Option<Window>, ReplyError> {
        let mut asked = Vec::new();
        for window in self.conn.query_tree(self.root)?.reply()?.children {
            let about = self.conn.get_window_attributes(window)?;
            let it = self.conn.get_geometry(window)?;
            let input = self.conn.shape_get_rectangles(window, SK::INPUT)?;
            asked.push((window, about, it, input));
        }
        Ok(asked.into_iter().find_map(|(window, about, it, input)| {
            // An error: the window is gone already.
            let (about, it) = (about.reply().ok()?, it.reply().ok()?);
            // Every click goes through it, as where a program draws on the screen. No lock screen lets that happen.
            let is_open = input.reply().ok()?.rectangles.is_empty();
            let is_cover = about.override_redirect
                && about.map_state == MapState::VIEWABLE
                && !is_open
                && self.covers_a_screen(window, (it.x, it.y), (it.width, it.height));
            is_cover.then_some(window)
        }))
    }

    /// From now on this one says when it goes, and the one before it does not any more.
    fn is_covered_by(&mut self, window: Option<Window>) -> Result<(), ReplyError> {
        let old = std::mem::replace(&mut self.covered_by, window);
        let old = old.map(|old| (old, EventMask::NO_EVENT));
        let new = window.map(|new| (new, EventMask::STRUCTURE_NOTIFY));
        for (window, events) in old.into_iter().chain(new) {
            let aux = ChangeWindowAttributesAux::new().event_mask(events);
            self.conn.change_window_attributes(window, &aux)?;
        }
        Ok(())
    }

    pub async fn start(&mut self) -> Result<(), Reason> {
        self.end_grab();
        if self.made_way.is_some_and(|at| at.elapsed() < MAKES_WAY) {
            return Err("the screen is about to lock".into());
        }
        let started = self.begin().await;
        if started.is_err() {
            self.end_grab();
            let _ = self.select_events();
        }
        started
    }

    /// Takes the pointer and the keyboard, hides the cursor and parks it in the middle.
    async fn begin(&mut self) -> Result<(), Reason> {
        // While driving nothing may wait for the server: a program can hold it. So all that is needed is asked now.
        self.manager = self.manager().unwrap_or_default();
        self.scale = x11::scale(&self.conn, self.root);
        self.devices.clear();
        self.ask_devices(ALL_DEVICES)?;
        // First to hear of new windows, then to look at those that are there: so none is missed.
        self.watch_windows(true).map_err(text)?;
        let cover = self.cover().map_err(text)?;
        self.is_covered_by(cover).map_err(text)?;
        if let Some(window) = cover {
            let text_of_it = "a window covers the whole screen";
            // One that went before it was asked to say so never will.
            let about = self.conn.get_window_attributes(window).map_err(text)?;
            let is_there = about
                .reply()
                .is_ok_and(|it| it.map_state == MapState::VIEWABLE);
            return Err(match is_there {
                true => Reason::new("covered", text_of_it),
                false => text_of_it.into(),
            });
        }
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
            return Err(result
                .err()
                .map_or("another program has it".into(), Reason::from));
        }
        self.grab = Some(Grab {
            window,
            release_by: None,
        });
        self.queue.clear();
        #[cfg(feature = "kvm-portal")]
        {
            self.locks = Some(Box::pin(kde_locks()));
        }
        let hidden = xfixes::hide_cursor(&self.conn, self.root).map(drop);
        Ok(hidden.and_then(|()| self.select_events()).map_err(text)?)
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

    pub async fn stop(&mut self, edge: Edge, position: f64) {
        if self.driving() {
            // The other computer hears meanwhile that the pointer is home.
            x_display::answers(&self.conn, x_display::LONGEST).await;
        }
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
        self.no_focus = None;
        self.locks = None;
        for (_, asked) in self.asked.drain(..) {
            // Dropped: nobody reads the answer.
            drop(Cookie::<_, GetGeometryReply>::new(&self.conn, asked));
        }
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
            // First of all: what it could not ask about looks like something else, for example like a hand here.
            if self.gave_up() {
                return Captured::Closed("the display stands still".into());
            }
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
        let no_focus = self.no_focus;
        let locks = async {
            match &mut self.locks {
                Some(locks) => locks.await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = locks => self.make_way("the screen is about to lock"),
            ready = self.async_fd.readable() => ready.map_err(text)?.clear_ready(),
            () = crate::task::wait_deadline(release_by) => self.end_grab(),
            () = crate::task::wait_deadline(no_focus) => {
                self.no_focus = None;
                if self.closed.is_some_and(|at| at.elapsed() < 2 * FOCUS_MOVES) {
                    let number = keep(self.conn.get_input_focus().map_err(text)?);
                    self.ask(Question::Focus, number)?;
                } else {
                    self.make_way("a program took the focus away");
                }
            }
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
                // By a grab: that is our own, which has just begun. A lock screen may leave the focus where it moves then.
                if e.mode != NotifyMode::WHILE_GRABBED
                    && e.mode != NotifyMode::GRAB
                    && self.driving()
                    && self.grab.as_ref().is_some_and(|g| g.window == e.event) =>
            {
                self.queue
                    .push_back(Captured::Lost("another program took the input".into()));
            }
            // Some lock screens show their window only when they have the input, others make it long before.
            Event::CreateNotify(CreateNotifyEvent {
                window,
                override_redirect: true,
                x,
                y,
                width,
                height,
                ..
            }) if self.grab.is_some()
                && self.covers_a_screen(window, (x, y), (width, height)) =>
            {
                self.make_way("a window came up over the whole screen");
            }
            Event::MapNotify(MapNotifyEvent {
                window,
                override_redirect: true,
                ..
            }) if self.grab.is_some() => {
                let number = keep(self.conn.get_geometry(window).map_err(text)?);
                self.ask(Question::Size(window), number)?;
            },
            Event::ClientMessage(e)
                if self.grab.as_ref().is_some_and(|g| g.window == e.window) =>
            {
                self.read_answer()?;
            }
            // Lock screens that do not get the input take the focus from every window, some for 2 ms only, and try again. It is
            // the same when a window closes. So if one does, what counts is whether the focus is still gone a moment later.
            Event::FocusIn(e) if self.driving() && e.detail == NotifyDetail::NONE => {
                self.no_focus = Some(Instant::now() + FOCUS_MOVES);
            }
            Event::UnmapNotify(UnmapNotifyEvent { window, .. })
            | Event::DestroyNotify(DestroyNotifyEvent { window, .. }) => {
                self.closed = Some(Instant::now());
                if self.covered_by == Some(window) {
                    self.is_covered_by(None).map_err(text)?;
                    self.queue.push_back(Captured::Uncovered);
                }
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

    /// For a lock screen, most likely. It needs the input now, so a key that is held does not count.
    fn make_way(&mut self, why: &str) {
        if self.driving() {
            self.queue.push_back(Captured::Lost(why.into()));
        }
        self.made_way = Some(Instant::now());
        self.end_grab();
    }

    /// While a program holds the server there is no answer, so nothing waits for one while driving. After the question comes a
    /// message to our own window: when that is here, the answer is, too.
    fn ask(&mut self, question: Question, number: SequenceNumber) -> Result<(), String> {
        self.asked.push_back((question, number));
        let Some(grab) = &self.grab else {
            return Ok(());
        };
        let message = ClientMessageEvent::new(32, grab.window, AtomEnum::INTEGER, [0; 5]);
        let none = EventMask::NO_EVENT;
        let sent = self.conn.send_event(false, grab.window, none, message);
        sent.map(drop).map_err(text)
    }

    fn read_answer(&mut self) -> Result<(), String> {
        match self.asked.pop_front() {
            Some((Question::Size(window), number)) => {
                let answer = Cookie::<_, GetGeometryReply>::new(&self.conn, number);
                // `None`: the window is gone already.
                if let Some(it) = answer.reply_unchecked().map_err(text)?
                    && self.covers_a_screen(window, (it.x, it.y), (it.width, it.height))
                {
                    self.make_way("a window came up over the whole screen");
                }
            }
            Some((Question::Focus, number)) => {
                let answer = Cookie::<_, GetInputFocusReply>::new(&self.conn, number);
                let answer = answer.reply_unchecked().map_err(text)?;
                if answer.is_some_and(|it| it.focus == x11rb::NONE) {
                    self.make_way("a program took the focus away");
                }
            }
            None => {}
        }
        Ok(())
    }

    /// As that of a lock screen does. Only for windows that the window manager leaves alone, so not for a film. Menus and
    /// hints are smaller, and the frames of a window manager and what the server makes for its effects do not count.
    fn covers_a_screen(&self, window: Window, at: (i16, i16), size: (u16, u16)) -> bool {
        let (x, y) = (i32::from(at.0), i32::from(at.1));
        let (right, bottom) = (x + i32::from(size.0), y + i32::from(size.1));
        let maker = self.maker(window);
        maker != self.maker(self.root)
            && Some(maker) != self.manager
            && self.monitors.iter().any(|screen| {
                let ends = |at: i32, len: u32| at.saturating_add_unsigned(len);
                // xsecurelock leaves one pixel on each side.
                x <= screen.x + 1
                    && y <= screen.y + 1
                    && right >= ends(screen.x, screen.width) - 1
                    && bottom >= ends(screen.y, screen.height) - 1
            })
    }

    /// The first bits of the number of a window say who made it.
    fn maker(&self, window: Window) -> u32 {
        window & !self.conn.setup().resource_id_mask
    }

    /// Who the window manager is.
    fn manager(&self) -> Result<Option<u32>, ReplyError> {
        let name = self.conn.intern_atom(false, b"_NET_SUPPORTING_WM_CHECK")?;
        let (name, kind) = (name.reply()?.atom, AtomEnum::WINDOW);
        let own = self.conn.get_property(false, self.root, name, kind, 0, 1)?;
        let own = own.reply()?.value32().and_then(|mut id| id.next());
        Ok(own.map(|window| self.maker(window)))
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
            corner: in_top_corner(&self.monitors, edge, pointer.x.into(), pointer.y.into()),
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
        if !self.devices.has(&id) {
            self.ask_devices(id)?;
        }
        // Not there: it was unplugged a moment ago.
        Ok(*self.devices.get_or_insert_with(id, Device::default))
    }

    fn ask_devices(&mut self, id: u16) -> Result<(), String> {
        let cookie = xinput::xi_query_device(&self.conn, id).map_err(text)?;
        for info in cookie.reply().map(|r| r.infos).unwrap_or_default() {
            let device = Device {
                injected: info.name.windows(5).any(|part| part == b"XTEST"),
                absolute: info.classes.iter().any(|class| {
                    matches!(&class.data, DeviceClassData::Valuator(v)
                        if v.number == 0 && v.mode == ValuatorMode::ABSOLUTE)
                }),
            };
            self.devices.insert(info.deviceid, device);
        }
        Ok(())
    }

    fn pointer(&self) -> Result<Pointer, String> {
        let reply = self.conn.query_pointer(self.root).map_err(text)?;
        let reply = reply.reply().map_err(text)?;
        let has = |mask: KeyButMask| reply.mask.contains(mask);
        // AltGr is one of the two, as the layout has it.
        let right_alt = (has(KeyButMask::MOD1) || has(KeyButMask::MOD5)) && {
            let keys = self.conn.query_keymap().map_err(text)?;
            keys.reply().map_err(text)?.keys[RIGHT_ALT / 8] & 1 << (RIGHT_ALT % 8) != 0
        };
        Ok(Pointer {
            x: i32::from(reply.root_x),
            y: i32::from(reply.root_y),
            held: Held {
                button: u16::from(reply.mask) & 0x1f00 != 0,
                control: has(KeyButMask::CONTROL),
                alt: has(KeyButMask::MOD1),
                right_alt,
                shift: has(KeyButMask::SHIFT),
                super_key: has(KeyButMask::MOD4),
                scroll_lock: false,
                caps_lock: Some(has(KeyButMask::LOCK)),
            },
        })
    }

    /// Gives everything back, but what is still held only when it is let go (see [`Self::stop`]).
    /// The server does the rest when the connection closes.
    pub async fn close(mut self) {
        if self.driving() {
            self.end_grab();
        }
        let _ = self.watch(&Watch::default());
        if self.grab.is_some() {
            crate::task::spawn(async move {
                while self.grab.is_some() && self.step().await.is_ok() {}
                x_display::answers(&self.conn, x_display::LONGEST).await;
            });
        } else {
            x_display::answers(&self.conn, x_display::LONGEST).await;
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
