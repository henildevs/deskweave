// SPDX-License-Identifier: GPL-3.0-only

//! A display on sway, labwc and others like them: with `ext-image-copy-capture`, and where that is missing with
//! `wlr-screencopy`. Both answer only when something changed, so there is nothing to do while the screen stands still.
//!
//! Wayland knows no main display. We begin with the one at the upper left corner of the desk, and else with the first one.
//!
//! Only on sway, with the newer protocol, the pointer comes beside the picture. All others draw it into the picture.
//!
//! It is for a thread of its own: a desktop that stands still holds it up in [`Wayland::open`], and [`Wayland::grab`] waits
//! for a picture that is asked for. [`Wayland::choose`] waits for a few answers. After `open` it opens no file and no socket.
//!
//! A display that is dark to save power is still there, but there is no picture of it. With the older protocol the desktop
//! refuses a new request, and we ask again now and then. One that waits already just goes on waiting, so at rest we do not
//! notice it. With the newer one it is always silent until the display is back. There we only know what it was in the
//! beginning: only one program at a time may listen to that, and the others could switch nothing.

use std::io::ErrorKind;
use std::os::fd::{AsFd, AsRawFd as _, BorrowedFd};
use std::time::{Duration, Instant};

use wayland_client::backend::WaylandError;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_pointer::WlPointer;
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, Capability, WlSeat};
use wayland_client::protocol::wl_shm::{Format, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::{
    Connection, Dispatch, DispatchError, EventQueue, Proxy as _, QueueHandle, WEnum, delegate_noop,
};
use wayland_protocols::ext::image_capture_source::v1::client::ext_image_capture_source_v1::ExtImageCaptureSourceV1;
use wayland_protocols::ext::image_capture_source::v1::client::ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1;
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_cursor_session_v1::{
    self, ExtImageCopyCaptureCursorSessionV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_frame_v1::{
    self, ExtImageCopyCaptureFrameV1, FailureReason,
};
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_manager_v1::{
    ExtImageCopyCaptureManagerV1, Options,
};
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_session_v1::{
    self, ExtImageCopyCaptureSessionV1,
};
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1;
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_v1::{self, ZxdgOutputV1};
use wayland_protocols_wlr::output_power_management::v1::client::zwlr_output_power_manager_v1::ZwlrOutputPowerManagerV1;
use wayland_protocols_wlr::output_power_management::v1::client::zwlr_output_power_v1::{
    self, Mode, ZwlrOutputPowerV1,
};
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_frame_v1::{
    self, Flags, ZwlrScreencopyFrameV1,
};
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1;

use super::memory::Anonymous;
pub use super::{End, News, NotThere, Pointer, Shape};
use super::{in_order, small};
use crate::tiles::{Frame, LARGEST, Rect, fits};

/// Then there is still the portal.
pub const LETS_NOBODY: &str = "the desktop lets nobody take its picture";
/// So many refusals in a row, and the display is taken for dark. A few come when its size changes.
const REFUSALS: u8 = 10;
/// Then it is asked for a picture only so often.
const ASK_AGAIN: Duration = Duration::from_secs(2);
/// A pointer with a longer side is not asked for.
const LARGEST_IMAGE: u32 = 2048;

/// The two things that are taken again and again.
#[derive(Clone, Copy)]
enum What {
    Screen,
    Pointer,
}

struct Output {
    /// Its number in the list of the desktop.
    number: u32,
    output: WlOutput,
    xdg: Option<ZxdgOutputV1>,
    /// As soon as it is known.
    place: Option<(i32, i32)>,
    /// Its size as programs see it.
    logical: (i32, i32),
    scale: i32,
    is_turned: bool,
    is_gone: bool,
}

/// One size and one kind of pixels.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Kind {
    width: u32,
    height: u32,
    stride: u32,
    format: Format,
}

impl Kind {
    /// Red and blue lie the other way round.
    fn is_swapped(self) -> bool {
        matches!(self.format, Format::Abgr8888 | Format::Xbgr8888)
    }

    fn length(self) -> usize {
        self.stride as usize * self.height as usize
    }
}

/// Memory that the desktop writes into.
struct Room {
    kind: Kind,
    buffer: WlBuffer,
    memory: Anonymous,
    /// There was a picture in it once, so the desktop only has to write what is new.
    is_filled: bool,
}

impl Drop for Room {
    fn drop(&mut self) {
        self.buffer.destroy();
    }
}

enum Asked {
    Ext(ExtImageCopyCaptureFrameV1),
    /// Whether the memory is handed over: before that it says what it needs.
    Wlr(ZwlrScreencopyFrameV1, bool),
}

#[derive(Default)]
struct Stream {
    session: Option<ExtImageCopyCaptureSessionV1>,
    size: (u32, u32),
    stride: u32,
    format: Option<Format>,
    /// Size and format are told completely.
    is_told: bool,
    room: Option<Room>,
    is_wanted: bool,
    asked: Option<Asked>,
    /// A new picture lies in `room`.
    is_ready: bool,
    has_stopped: bool,
    refusals: u8,
    is_dark: bool,
    /// After too many refusals.
    again: Option<Instant>,
    changes: Vec<Rect>,
}

impl Stream {
    /// The best of all formats is that of the tiles.
    fn offer(&mut self, format: WEnum<Format>) {
        let rank = |format| match format {
            Format::Argb8888 => 1,
            Format::Xrgb8888 => 2,
            Format::Abgr8888 => 3,
            Format::Xbgr8888 => 4,
            _ => 0,
        };
        if let WEnum::Value(new) = format
            && rank(new) > 0
            && self.format.is_none_or(|old| rank(new) < rank(old))
        {
            self.format = Some(new);
        }
    }

    /// Nothing if we do not know the format, or if a row does not fit into its bytes.
    fn kind(&self) -> Option<Kind> {
        let ((width, height), stride) = (self.size, self.stride);
        let rows = width.saturating_mul(4)..=u32::from(LARGEST) * 4;
        let format = self.format.filter(|_| rows.contains(&stride));
        format.map(|format| Kind {
            width,
            height,
            stride,
            format,
        })
    }

    /// The size of the picture that is asked for. What is told already can be that of the next one.
    fn sides(&self) -> (u32, u32) {
        let room = self.room.as_ref();
        room.map_or(self.size, |room| (room.kind.width, room.kind.height))
    }

    fn change(&mut self, x: i64, y: i64, width: i64, height: i64) {
        let cut = |at: i64, length: i64, all: u32| {
            let all = i64::from(all.min(LARGEST.into()));
            let (from, to) = (at.clamp(0, all), (at + length).clamp(0, all));
            (from as u16, (to - from).max(0) as u16)
        };
        let sides = self.sides();
        let ((x, width), (y, height)) = (cut(x, width, sides.0), cut(y, height, sides.1));
        if width > 0 && height > 0 {
            self.changes.push(Rect {
                x,
                y,
                width,
                height,
            });
        }
    }

    fn whole(&mut self) {
        self.changes.clear();
        let (width, height) = self.sides();
        self.change(0, 0, width.into(), height.into());
    }

    fn end_frame(&mut self) {
        match self.asked.take() {
            Some(Asked::Ext(frame)) => frame.destroy(),
            Some(Asked::Wlr(frame, _)) => frame.destroy(),
            None => {}
        }
    }

    fn end(&mut self) {
        self.end_frame();
        if let Some(session) = self.session.take() {
            session.destroy();
        }
    }

    fn got(&mut self) {
        self.end_frame();
        (self.is_wanted, self.is_ready) = (false, true);
        (self.refusals, self.again, self.is_dark) = (0, None, false);
        if let Some(room) = &mut self.room
            && !std::mem::replace(&mut room.is_filled, true)
        {
            self.whole();
        }
    }

    fn refused(&mut self) {
        self.end_frame();
        self.refusals = self.refusals.saturating_add(1);
        if self.refusals >= REFUSALS {
            (self.again, self.is_dark) = (Some(Instant::now() + ASK_AGAIN), true);
        }
    }

    fn may_ask(&self) -> bool {
        self.again.is_none_or(|at| at <= Instant::now())
    }

    /// Memory that fits what is told.
    fn make_room(&mut self, shm: &WlShm, qh: &QueueHandle<State>) -> Result<&Room, String> {
        let kind = self.kind().ok_or("no format and rows that we know")?;
        if self.room.as_ref().is_none_or(|room| room.kind != kind) {
            // The old one goes first, so that there are never two.
            self.room = None;
            let (width, height) = (kind.width as i32, kind.height as i32);
            let length = kind.length();
            let (file, memory) = Anonymous::new(length).map_err(|e| e.to_string())?;
            let pool = shm.create_pool(file.as_fd(), length as i32, qh, ());
            let stride = kind.stride as i32;
            let buffer = pool.create_buffer(0, width, height, stride, kind.format, qh, ());
            pool.destroy();
            self.room = Some(Room {
                kind,
                buffer,
                memory,
                is_filled: false,
            });
        }
        self.room.as_ref().ok_or_else(|| "no memory".into())
    }

    /// Asks a session for the next picture.
    fn ask(&mut self, shm: &WlShm, qh: &QueueHandle<State>, what: What) -> Result<(), String> {
        let Some(session) = self.session.clone() else {
            return Ok(());
        };
        if !self.is_wanted
            || !self.is_told
            || self.is_ready
            || self.asked.is_some()
            || !self.may_ask()
        {
            return Ok(());
        }
        let (width, height) = (self.size.0 as i32, self.size.1 as i32);
        let room = self.make_room(shm, qh)?;
        let frame = session.create_frame(qh, what);
        frame.attach_buffer(&room.buffer);
        if !room.is_filled {
            frame.damage_buffer(0, 0, width, height);
        }
        frame.capture();
        self.asked = Some(Asked::Ext(frame));
        Ok(())
    }
}

#[derive(Default)]
struct State {
    shm: Option<WlShm>,
    seat: Option<WlSeat>,
    places: Option<ZxdgOutputManagerV1>,
    copies: Option<ExtImageCopyCaptureManagerV1>,
    sources: Option<ExtOutputImageCaptureSourceManagerV1>,
    wlr: Option<ZwlrScreencopyManagerV1>,
    powers: Option<ZwlrOutputPowerManagerV1>,
    outputs: Vec<Output>,
    screen: Stream,
    pointer: Stream,
    has_pointer: bool,
    /// Where it is on the display that is shown, while it is there.
    is_inside: bool,
    place: (i32, i32),
    hot: (i32, i32),
    moved: bool,
    new_hot: bool,
    /// The display draws from below, which nobody does any more.
    is_upside_down: bool,
}

impl State {
    fn stream(&mut self, what: What) -> &mut Stream {
        match what {
            What::Screen => &mut self.screen,
            What::Pointer => &mut self.pointer,
        }
    }
}

struct Watched {
    source: ExtImageCaptureSourceV1,
    copies: ExtImageCopyCaptureManagerV1,
    /// While there is a mouse.
    pointer: Option<(WlPointer, ExtImageCopyCaptureCursorSessionV1)>,
}

enum Way {
    Ext(Watched),
    Wlr(ZwlrScreencopyManagerV1),
}

pub struct Wayland {
    // Before `conn`, which closes the socket.
    queue: EventQueue<State>,
    conn: Connection,
    state: State,
    /// Not yet, or not any more, while it begins with a display.
    way: Option<Way>,
    shm: WlShm,
    /// The number of the display that is shown.
    output: u32,
    /// The numbers of all that there were at the beginning, from left to right, and the upper one first.
    screens: Vec<u32>,
    /// The pointer comes beside the picture, and is not in it.
    is_beside: bool,
    changes: Vec<Rect>,
    /// The picture with red and blue at their places, only if the desktop has them the other way round.
    swapped: Vec<u8>,
    /// The pointer as it came: its hot spot can change alone.
    image: Option<((u16, u16), Vec<u32>)>,
}

fn broken(e: impl std::fmt::Display) -> End {
    End::Broken(e.to_string())
}

fn lost(e: impl Into<DispatchError>) -> End {
    match e.into() {
        // The desktop is gone, as after a logout.
        DispatchError::Backend(WaylandError::Io(_)) => End::Gone,
        e => broken(e),
    }
}

impl Wayland {
    /// Connects to the desktop of `$WAYLAND_DISPLAY`.
    pub fn open() -> Result<Self, NotThere> {
        let conn = Connection::connect_to_env().map_err(|e| NotThere(e.to_string()))?;
        Self::with(conn).map_err(NotThere)
    }

    fn with(conn: Connection) -> Result<Self, String> {
        let text = |e: DispatchError| e.to_string();
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let mut state = State::default();
        conn.display().get_registry(&qh, ());
        queue.roundtrip(&mut state).map_err(text)?;
        let is_let = state.copies.is_some() && state.sources.is_some() || state.wlr.is_some();
        // Before anything about the display: there the portal has rules of its own.
        if !is_let {
            return Err(LETS_NOBODY.into());
        }
        if let Some(places) = &state.places {
            for one in &mut state.outputs {
                one.xdg = Some(places.get_xdg_output(&one.output, &qh, one.number));
                one.place = None;
            }
        }
        queue.roundtrip(&mut state).map_err(text)?;
        let shm = state.shm.clone().ok_or("no shared memory")?;
        let mut outputs = state.outputs.iter();
        let main = outputs
            .find(|one| one.place == Some((0, 0)))
            .or(state.outputs.first())
            .ok_or("no display")?;
        if main.is_turned {
            return Err("a display that is turned".into());
        }
        let main = main.number;
        // One that is turned cannot be shown yet.
        let there = state.outputs.iter().filter(|one| !one.is_turned);
        let there = there.map(|one| {
            let ((x, y), (width, height)) = (one.place.unwrap_or_default(), one.logical);
            ((x, y, width, height), one.number)
        });
        let screens = in_order(&there.collect::<Vec<_>>(), main);
        let is_beside = desktop(&conn).is_some_and(|name| name == "sway");
        let mut new = Self {
            queue,
            conn,
            state,
            way: None,
            shm,
            output: main,
            screens,
            is_beside,
            changes: Vec::new(),
            swapped: Vec::new(),
            image: None,
        };
        new.begin(main).map_err(|e| format!("{e:?}"))?;
        Ok(new)
    }

    /// Leaves the display that is shown, and begins with this one. What cannot be is said now, but nobody waits for the
    /// picture: it does not come while the display is dark.
    fn begin(&mut self, number: u32) -> Result<(), End> {
        self.output = number;
        let (qh, state) = (self.queue.handle(), &mut self.state);
        state.screen.end();
        if let Some(Way::Ext(mut watched)) = self.way.take() {
            watched.end_pointer(state);
            watched.source.destroy();
        }
        (state.screen, state.pointer) = Default::default();
        (state.is_inside, state.moved, state.is_upside_down) = (false, true, false);
        let mut outputs = state.outputs.iter();
        let output = outputs.find(|one| one.number == number && !one.is_gone);
        let output = output.ok_or(End::Gone)?.output.clone();
        if let Some(powers) = &state.powers {
            powers.get_output_power(&output, &qh, ());
        }
        if let (Some(copies), Some(sources)) = (&state.copies, &state.sources) {
            let source = sources.create_source(&output, &qh, ());
            let options = match self.is_beside {
                true => Options::empty(),
                false => Options::PaintCursors,
            };
            let session = copies.create_session(&source, options, &qh, What::Screen);
            let copies = copies.clone();
            state.screen.session = Some(session);
            self.queue.roundtrip(state).map_err(lost)?;
            // A display that was always dark has no size here, on labwc 0.9.3 not even when it is back.
            if state.wlr.is_some() && state.screen.is_told && state.screen.size == (0, 0) {
                state.screen.end();
                source.destroy();
                state.screen = Stream {
                    is_dark: true,
                    ..Stream::default()
                };
            } else {
                self.way = Some(Way::Ext(Watched {
                    source,
                    copies,
                    pointer: None,
                }));
            }
        }
        if self.way.is_none() {
            self.way = state.wlr.clone().map(Way::Wlr);
        }
        self.want_picture();
        for _ in 0..2 {
            self.go_on()?;
            self.queue.roundtrip(&mut self.state).map_err(lost)?;
        }
        self.go_on()
    }

    /// Which one is shown, and how many there are to choose from, both from 1.
    pub fn screens(&self) -> (u8, u8) {
        let shown = self.screens.iter().position(|one| *one == self.output);
        (shown.map_or(1, |at| at as u8 + 1), self.screens.len() as u8)
    }

    /// Shows this one from now on, or the next one that can be shown. If there is none, the old one begins anew. `false`: it
    /// just stays.
    pub fn choose(&mut self, number: u8) -> Result<bool, End> {
        let (first, all) = (usize::from(number).wrapping_sub(1), self.screens.len());
        if first >= all {
            return Ok(false);
        }
        let mut why = End::Gone;
        for at in 0..all {
            let next = self.screens[(first + at) % all];
            if next == self.output {
                return Ok(false);
            }
            match self.begin(next) {
                Ok(()) => return Ok(true),
                Err(e) => why = e,
            }
        }
        Err(why)
    }

    /// The next picture could go out now, so the desktop is asked for one. It answers when something is new, with
    /// everything since the last one. To be called just then and not earlier: else the picture is old when it goes out.
    pub fn want_picture(&mut self) {
        self.state.screen.is_wanted |= !self.state.screen.is_ready;
    }

    /// Reads what came, and asks for what is wanted. It waits for nothing.
    ///
    /// The last call before each wait for the descriptor, also after [`Wayland::want_picture`]: only here things go out.
    pub fn news(&mut self) -> Result<News, End> {
        loop {
            self.queue.dispatch_pending(&mut self.state).map_err(lost)?;
            let Some(guard) = self.conn.prepare_read() else {
                continue;
            };
            match guard.read() {
                // The library of the system says it like this when nothing is there. `winit` chooses it for the program.
                Ok(0) => break,
                Ok(_) => {}
                Err(WaylandError::Io(e)) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) => return Err(lost(e)),
            }
        }
        self.go_on()?;
        let state = &self.state;
        let again = state.screen.again;
        let again = again.map(|at| at.saturating_duration_since(Instant::now()));
        Ok(News {
            picture: state.screen.is_ready,
            pointer: state.moved || state.new_hot || state.pointer.is_ready,
            is_dark: state.screen.is_dark,
            // If it is over, the desktop is asked already. A bit more: who waits for whole milliseconds never comes too early.
            again: again
                .filter(|left| !left.is_zero())
                .map(|left| left + Duration::from_millis(1)),
        })
    }

    fn go_on(&mut self) -> Result<(), End> {
        let qh = self.queue.handle();
        let state = &mut self.state;
        let output = state.outputs.iter().find(|one| one.number == self.output);
        let Some(output) = output.filter(|one| !one.is_gone) else {
            return Err(End::Gone);
        };
        if state.screen.has_stopped {
            return Err(End::Gone);
        }
        if output.is_turned || state.is_upside_down {
            return Err(broken("the display was turned"));
        }
        let (width, height) = state.screen.size;
        if state.screen.is_told && (width, height) == (0, 0) {
            return Err(broken(
                "the display is dark, and the desktop does not tell its size",
            ));
        }
        if state.screen.is_told && !fits(width, height) {
            return Err(broken(format!("a display of {width} x {height}")));
        }
        match &mut self.way {
            Some(Way::Ext(watched)) => {
                if self.is_beside {
                    watched.look_for_pointer(state, &qh);
                }
                let screen = &mut state.screen;
                screen.ask(&self.shm, &qh, What::Screen).map_err(broken)?;
                let pointer = &mut state.pointer;
                let sides = 1..=LARGEST_IMAGE;
                // While it is on another display, all is refused.
                pointer.is_wanted = state.is_inside
                    && sides.contains(&pointer.size.0)
                    && sides.contains(&pointer.size.1);
                // Without its shape the picture is still good.
                if pointer.ask(&self.shm, &qh, What::Pointer).is_err() {
                    pointer.is_told = false;
                }
            }
            Some(Way::Wlr(wlr)) => {
                let screen = &mut state.screen;
                match screen.asked.take() {
                    None if screen.is_wanted && screen.may_ask() => {
                        (screen.is_told, screen.format) = (false, None);
                        // With the pointer in it: there is no other way to it.
                        let frame = wlr.capture_output(1, &output.output, &qh, ());
                        screen.asked = Some(Asked::Wlr(frame, false));
                    }
                    Some(Asked::Wlr(frame, false)) if screen.is_told => {
                        let room = screen.make_room(&self.shm, &qh).map_err(broken)?;
                        if room.is_filled {
                            frame.copy_with_damage(&room.buffer);
                        } else {
                            frame.copy(&room.buffer);
                        }
                        screen.asked = Some(Asked::Wlr(frame, true));
                    }
                    other => screen.asked = other,
                }
            }
            None => {}
        }
        match self.conn.flush() {
            // The desktop is busy. The rest goes out the next time.
            Err(WaylandError::Io(e)) if e.kind() == ErrorKind::WouldBlock => Ok(()),
            done => done.map_err(lost),
        }
    }

    /// The picture that [`Wayland::news`] told of, and where it is new. Without such news it waits for the one that is asked
    /// for, and if there is none, it gives the last one again, with nothing new.
    pub fn grab(&mut self) -> Result<(Frame<'_>, &[Rect]), End> {
        // While it is asked for, the desktop may write there.
        while self.state.screen.asked.is_some() && !self.state.screen.is_ready {
            self.go_on()?;
            self.queue
                .blocking_dispatch(&mut self.state)
                .map_err(lost)?;
        }
        let screen = &mut self.state.screen;
        screen.is_ready = false;
        self.changes = std::mem::take(&mut screen.changes);
        let room = screen.room.as_ref().ok_or_else(|| broken("no picture"))?;
        let kind = room.kind;
        // SAFETY: the desktop writes only while it is asked for a picture. That was looked at above, and to ask again needs
        // `self`, which is borrowed as long as somebody has these bytes.
        let mut bytes = unsafe { room.memory.bytes() };
        if kind.is_swapped() {
            if self.swapped.len() != bytes.len() {
                self.swapped = Vec::new();
                self.swapped = vec![0; bytes.len()];
            }
            for part in &self.changes {
                swap(*part, kind.stride as usize, bytes, &mut self.swapped);
            }
            bytes = &self.swapped;
        }
        let outputs = &self.state.outputs;
        let output = outputs.iter().find(|one| one.number == self.output);
        let scale = output.map_or(120, |one| scale(kind.width, one.logical.0, one.scale));
        // Both were looked at in `go_on`.
        let (width, height) = (kind.width as u16, kind.height as u16);
        let frame = Frame::new(width, height, scale, kind.stride as usize, bytes)
            .ok_or_else(|| broken("no room for the picture"))?;
        Ok((frame, &self.changes))
    }

    /// Where the pointer is now, and how it looks. Nothing if it is in the picture.
    pub fn pointer(&mut self) -> Result<Pointer, End> {
        let state = &mut self.state;
        state.moved = false;
        let mut is_new = std::mem::take(&mut state.new_hot);
        let stream = &mut state.pointer;
        if stream.is_ready
            && let Some(room) = &stream.room
        {
            let kind = room.kind;
            // SAFETY: the desktop writes only while it is asked for a picture. It has just given one, and the next time it is
            // asked is in `go_on`.
            let bytes = unsafe { room.memory.bytes() };
            let pixels = bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|p| {
                    let [first, green, third, alpha] = *p;
                    let (blue, red) = match kind.is_swapped() {
                        true => (third, first),
                        false => (first, third),
                    };
                    u32::from_be_bytes([alpha, red, green, blue])
                })
                .collect();
            // At most `LARGEST_IMAGE`.
            self.image = Some(((kind.width as u16, kind.height as u16), pixels));
            stream.is_ready = false;
            stream.changes.clear();
            is_new = true;
        }
        let hot = |at: i32| at.clamp(0, u16::MAX.into()) as u16;
        let shape = match &self.image {
            Some((size, pixels)) if is_new => {
                Some(small(*size, (hot(state.hot.0), hot(state.hot.1)), pixels))
            }
            _ => None,
        };
        let on = |at: i32, all: u32| u16::try_from(at).ok().filter(|at| u32::from(*at) < all);
        let (x, y) = (
            on(state.place.0, state.screen.size.0),
            on(state.place.1, state.screen.size.1),
        );
        let place = x.zip(y).filter(|_| state.is_inside);
        Ok(Pointer { place, shape })
    }
}

/// It can be read as soon as something came.
impl AsFd for Wayland {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.conn.as_fd()
    }
}

impl Watched {
    /// The desktop tells of the pointer only while there is a mouse.
    fn look_for_pointer(&mut self, state: &mut State, qh: &QueueHandle<State>) {
        if state.has_pointer == self.pointer.is_some() {
            return;
        }
        if self.pointer.is_some() {
            self.end_pointer(state);
        } else if let Some(seat) = &state.seat {
            let pointer = seat.get_pointer(qh, ());
            let copies = &self.copies;
            let session = copies.create_pointer_cursor_session(&self.source, &pointer, qh, ());
            let shapes = session.get_capture_session(qh, What::Pointer);
            state.pointer.session = Some(shapes);
            self.pointer = Some((pointer, session));
        }
    }

    fn end_pointer(&mut self, state: &mut State) {
        let Some((pointer, session)) = self.pointer.take() else {
            return;
        };
        std::mem::take(&mut state.pointer).end();
        session.destroy();
        if pointer.version() >= 3 {
            pointer.release();
        }
        (state.is_inside, state.moved) = (false, true);
    }
}

/// The name of the program at the other end.
fn desktop(conn: &Connection) -> Option<String> {
    let mut other = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut length = size_of_val(&other) as libc::socklen_t;
    let (socket, what) = (conn.as_fd().as_raw_fd(), libc::SO_PEERCRED);
    // SAFETY: there is room for the answer, and its length is told.
    let done = unsafe {
        let other = (&raw mut other).cast();
        libc::getsockopt(socket, libc::SOL_SOCKET, what, other, &raw mut length)
    };
    let name = std::fs::read_to_string(format!("/proc/{}/comm", other.pid)).ok()?;
    (done == 0).then(|| name.trim().to_owned())
}

/// In 120ths. The desktop says how large programs see the display; an old one knows only whole numbers.
fn scale(width: u32, logical: i32, whole: i32) -> u16 {
    let scale = match u32::try_from(logical) {
        Ok(logical) if logical > 0 => (width * 120 + logical / 2) / logical,
        _ => whole.unsigned_abs().saturating_mul(120),
    };
    scale.clamp(1, 1200) as u16
}

/// Copies a part, with red and blue the other way round.
fn swap(part: Rect, stride: usize, from: &[u8], to: &mut [u8]) {
    let (x, width) = (usize::from(part.x) * 4, usize::from(part.width) * 4);
    for y in usize::from(part.y)..usize::from(part.y) + usize::from(part.height) {
        let row = y * stride + x..y * stride + x + width;
        let from = from[row.clone()].as_chunks::<4>().0;
        for (to, [r, g, b, a]) in to[row].as_chunks_mut::<4>().0.iter_mut().zip(from) {
            *to = [*b, *g, *r, *a];
        }
    }
}

impl Dispatch<WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name: number,
                interface,
                version,
            } => match interface.as_str() {
                "wl_shm" => state.shm = Some(registry.bind(number, 1, qh, ())),
                "wl_seat" if state.seat.is_none() => {
                    state.seat = Some(registry.bind(number, version.min(5), qh, ()));
                }
                // Those that come later are never shown.
                "wl_output" => state.outputs.push(Output {
                    number,
                    output: registry.bind(number, version.min(3), qh, number),
                    xdg: None,
                    place: None,
                    logical: (0, 0),
                    scale: 1,
                    is_turned: false,
                    is_gone: false,
                }),
                "zxdg_output_manager_v1" => {
                    state.places = Some(registry.bind(number, version.min(3), qh, ()));
                }
                "ext_image_copy_capture_manager_v1" => {
                    state.copies = Some(registry.bind(number, 1, qh, ()));
                }
                "ext_output_image_capture_source_manager_v1" => {
                    state.sources = Some(registry.bind(number, 1, qh, ()));
                }
                "zwlr_output_power_manager_v1" => {
                    state.powers = Some(registry.bind(number, 1, qh, ()));
                }
                // The third version says when it has told everything.
                "zwlr_screencopy_manager_v1" if version >= 3 => {
                    state.wlr = Some(registry.bind(number, 3, qh, ()));
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(output) = state.outputs.iter_mut().find(|one| one.number == name) {
                    output.is_gone = true;
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, u32> for State {
    fn event(
        state: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        number: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(output) = state.outputs.iter_mut().find(|one| one.number == *number) else {
            return;
        };
        match event {
            wl_output::Event::Geometry {
                x, y, transform, ..
            } => {
                if output.xdg.is_none() {
                    output.place = Some((x, y));
                }
                output.is_turned = transform != WEnum::Value(wl_output::Transform::Normal);
            }
            wl_output::Event::Scale { factor } => output.scale = factor,
            _ => {}
        }
    }
}

impl Dispatch<ZxdgOutputV1, u32> for State {
    fn event(
        state: &mut Self,
        _: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        number: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(output) = state.outputs.iter_mut().find(|one| one.number == *number) else {
            return;
        };
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => output.place = Some((x, y)),
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                output.logical = (width, height);
            }
            _ => {}
        }
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        state: &mut Self,
        _: &WlSeat,
        event: wl_seat::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(can),
        } = event
        {
            state.has_pointer = can.contains(Capability::Pointer);
        }
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, What> for State {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        what: &What,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_image_copy_capture_session_v1::Event;
        let stream = state.stream(*what);
        // After `done` a new list begins.
        if matches!(event, Event::BufferSize { .. } | Event::ShmFormat { .. }) && stream.is_told {
            (stream.is_told, stream.format) = (false, None);
        }
        match event {
            Event::BufferSize { width, height } => {
                (stream.size, stream.stride) = ((width, height), width.saturating_mul(4));
            }
            Event::ShmFormat { format } => stream.offer(format),
            Event::Done => stream.is_told = true,
            Event::Stopped => stream.has_stopped = true,
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, What> for State {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        what: &What,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_image_copy_capture_frame_v1::Event;
        let stream = state.stream(*what);
        match event {
            Event::Damage {
                x,
                y,
                width,
                height,
            } => stream.change(x.into(), y.into(), width.into(), height.into()),
            Event::Ready => stream.got(),
            Event::Failed { reason } => {
                stream.has_stopped |= reason == WEnum::Value(FailureReason::Stopped);
                stream.refused();
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureCursorSessionV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureCursorSessionV1,
        event: ext_image_copy_capture_cursor_session_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_image_copy_capture_cursor_session_v1::Event;
        match event {
            Event::Enter => state.is_inside = true,
            Event::Leave => state.is_inside = false,
            Event::Position { x, y } => state.place = (x, y),
            Event::Hotspot { x, y } => {
                state.new_hot |= state.hot != (x, y);
                state.hot = (x, y);
                return;
            }
            _ => return,
        }
        state.moved = true;
    }
}

/// The first answer is how it is now. That is enough: while we listen, nobody else can switch the display. If another program
/// listens already, we are told nothing, and take it for dark until there is a picture.
impl Dispatch<ZwlrOutputPowerV1, ()> for State {
    fn event(
        state: &mut Self,
        power: &ZwlrOutputPowerV1,
        event: zwlr_output_power_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_output_power_v1::Event;
        let on = WEnum::Value(Mode::On);
        state.screen.is_dark |= !matches!(event, Event::Mode { mode } if mode == on);
        power.destroy();
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_screencopy_frame_v1::Event;
        let screen = &mut state.screen;
        match event {
            Event::Buffer {
                format,
                width,
                height,
                stride,
            } => {
                screen.offer(format);
                (screen.size, screen.stride) = ((width, height), stride);
            }
            // While the display is dark it does not come so far. The picture may still wait until something is drawn.
            Event::BufferDone => (screen.is_told, screen.is_dark) = (true, false),
            Event::Flags {
                flags: WEnum::Value(flags),
            } => state.is_upside_down = flags.contains(Flags::YInvert),
            Event::Damage {
                x,
                y,
                width,
                height,
            } => screen.change(x.into(), y.into(), width.into(), height.into()),
            Event::Ready { .. } => screen.got(),
            Event::Failed => screen.refused(),
            _ => {}
        }
    }
}

delegate_noop!(State: ignore WlShm);
delegate_noop!(State: ignore WlBuffer);
delegate_noop!(State: ignore WlPointer);
delegate_noop!(State: WlShmPool);
delegate_noop!(State: ZxdgOutputManagerV1);
delegate_noop!(State: ExtImageCaptureSourceV1);
delegate_noop!(State: ExtOutputImageCaptureSourceManagerV1);
delegate_noop!(State: ExtImageCopyCaptureManagerV1);
delegate_noop!(State: ZwlrScreencopyManagerV1);
delegate_noop!(State: ZwlrOutputPowerManagerV1);

#[cfg(test)]
mod tests;
