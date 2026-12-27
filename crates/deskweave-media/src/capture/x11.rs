// SPDX-License-Identifier: GPL-3.0-only

//! The main display on X11. DAMAGE tells what changed, MIT-SHM brings it, and XFixes has the pointer, which is not in the
//! picture. While nothing changes the display sends nothing, so there is nothing to do.
//!
//! It is for a thread of its own: a display that stands still holds it up. The rest of the program must not wait for it.
//! After [`X11::open`] it opens no file and no socket.

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, FromRawFd as _, OwnedFd};
use std::ptr::NonNull;
use std::thread::sleep;
use std::time::Duration;

use x11rb::connection::{Connection as _, RequestConnection as _};
use x11rb::errors::{ConnectionError, ReplyError};
use x11rb::protocol::Event;
use x11rb::protocol::damage::{self, ConnectionExt as _, ReportLevel};
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::shm::{self, ConnectionExt as _};
use x11rb::protocol::xfixes::{self, ConnectionExt as _, CursorNotifyMask};
use x11rb::protocol::xinput::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    Atom, ChangeWindowAttributesAux, ConnectionExt as _, EventMask, ImageFormat, ImageOrder,
    Rectangle, Screen, VisualClass, Window,
};
use x11rb::rust_connection::RustConnection;

use crate::tiles::{Frame, LARGEST, MOST_PIXELS, Rect};

/// 100 %: X11 itself knows no other scale.
const SCALE: u16 = 120;
const EVERY_PLANE: u32 = !0;
/// The longest side of the pointer's picture. A larger one is made smaller.
const LARGEST_POINTER: u16 = 384;
/// Changes with at most so many rows between them are fetched together.
const SAME_BAND: usize = 32;
/// Without shared memory, so many rows with one request: the answers stay small.
const ROWS_AT_ONCE: usize = 128;
/// So often a picture is fetched again because the displays changed meanwhile.
const TRIES: usize = 10;
/// While the desktop sets up its displays, one can be missing for a moment.
const LOOK_AGAIN: [Duration; 3] = [
    Duration::ZERO,
    Duration::from_millis(100),
    Duration::from_millis(200),
];

/// There is no picture to be had here. The text is for the log.
#[derive(Debug)]
pub struct NotThere(pub String);

/// The capture is over.
#[derive(Debug)]
pub enum End {
    /// The display that is shown was switched off or taken away.
    Gone,
    /// The connection ended. The text is for the log.
    Broken(String),
}

impl From<ConnectionError> for End {
    fn from(e: ConnectionError) -> Self {
        Self::Broken(e.to_string())
    }
}

impl From<ReplyError> for End {
    fn from(e: ReplyError) -> Self {
        Self::Broken(e.to_string())
    }
}

/// What is there to be fetched. It stays so until it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct News {
    pub picture: bool,
    pub pointer: bool,
}

#[derive(Debug)]
pub struct Pointer {
    /// On the display that is shown. `None` while it is on another one.
    pub place: Option<(u16, u16)>,
    /// Only if it is another one than the last time.
    pub shape: Option<Shape>,
}

/// Each pixel is `0xAARRGGBB`, the colours already multiplied by A.
#[derive(Debug, PartialEq, Eq)]
pub struct Shape {
    pub width: u16,
    pub height: u16,
    pub hot_x: u16,
    pub hot_y: u16,
    pub pixels: Vec<u32>,
}

/// Memory that the display writes into. It has no name, so nothing stays behind, however this ends.
struct Shared {
    segment: shm::Seg,
    at: NonNull<libc::c_void>,
    length: usize,
}

impl Shared {
    fn new(conn: &RustConnection, length: usize) -> Result<Self, String> {
        let flags = libc::MFD_CLOEXEC;
        // SAFETY: the name is a string with a zero at its end.
        let file = unsafe { libc::memfd_create(c"weave".as_ptr(), flags) };
        if file < 0 {
            return Err(io::Error::last_os_error().to_string());
        }
        // SAFETY: it is new, and nobody else has it.
        let file = File::from(unsafe { OwnedFd::from_raw_fd(file) });
        file.set_len(length as u64).map_err(|e| e.to_string())?;
        // SAFETY: a new place for all of the file. Only the display writes there.
        let at = unsafe {
            let (null, read) = (std::ptr::null_mut(), libc::PROT_READ);
            let file = std::os::fd::AsRawFd::as_raw_fd(&file);
            libc::mmap(null, length, read, libc::MAP_SHARED, file, 0)
        };
        let at = NonNull::new(at)
            .filter(|at| at.as_ptr() != libc::MAP_FAILED)
            .ok_or_else(|| io::Error::last_os_error().to_string())?;
        let segment = conn.generate_id().map_err(|e| e.to_string())?;
        // From here on it is given back also if the display does not want it.
        let shared = Self {
            segment,
            at,
            length,
        };
        conn.shm_attach_fd(segment, OwnedFd::from(file), false)
            .map_err(|e| e.to_string())?
            .check()
            .map_err(|e| e.to_string())?;
        Ok(shared)
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: the memory is there as long as `self`. The display writes for us only between a request and its answer, and
        // `X11::fetch` waits for that, with `X11` borrowed so that nobody has these bytes. Another program of the same
        // display could have it write there at any time, by the number of the segment. It gains nothing: it can draw on the
        // screen anyway, and whoever reads here takes any byte and never counts on finding the same one again.
        unsafe { std::slice::from_raw_parts(self.at.as_ptr().cast(), self.length) }
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        // SAFETY: it was made in `new`, and nobody has a part of it any more.
        unsafe { libc::munmap(self.at.as_ptr(), self.length) };
    }
}

// SAFETY: it is plain memory, which belongs to no thread.
unsafe impl Send for Shared {}

enum Memory {
    Shared(Shared),
    /// The display cannot share memory with us.
    Own(Vec<u8>),
}

pub struct X11 {
    conn: RustConnection,
    root: Window,
    /// The display that is shown, and where it lies.
    name: Atom,
    area: Rectangle,
    memory: Memory,
    /// Until the display refuses: it has no MIT-SHM, or it is far away and the descriptor got lost.
    can_share: bool,
    damage: damage::Damage,
    region: xfixes::Region,
    /// Everything has to be fetched.
    all: bool,
    /// Something changed since the last time.
    changed: bool,
    moved: bool,
    /// The displays were set up anew.
    layout: bool,
    shape: Option<u32>,
    new_shape: bool,
    changes: Vec<Rect>,
}

impl X11 {
    /// Connects to the display of `$DISPLAY`.
    pub fn open() -> Result<Self, NotThere> {
        let (conn, screen) = RustConnection::connect(None).map_err(|e| NotThere(e.to_string()))?;
        Self::with(conn, screen).map_err(NotThere)
    }

    fn with(conn: RustConnection, screen: usize) -> Result<Self, String> {
        let text = |e: ReplyError| e.to_string();
        // It would show windows of old programs on black, and nothing else.
        if conn
            .extension_information("XWAYLAND")
            .map_err(|e| text(e.into()))?
            .is_some()
        {
            return Err("this is Xwayland".into());
        }
        let screen = &conn.setup().roots[screen];
        if !is_usual(&conn, screen) {
            return Err(format!("a screen with {} bits", screen.root_depth));
        }
        let root = screen.root;
        // Each of them wants to know what we know before it answers anything else.
        let ask = || -> Result<(), ReplyError> {
            conn.damage_query_version(1, 1)?.reply()?;
            conn.xfixes_query_version(5, 0)?.reply()?;
            conn.randr_query_version(1, 5)?.reply()?;
            conn.xinput_xi_query_version(2, 2)?.reply()?;
            Ok(())
        };
        ask().map_err(text)?;
        let monitors = monitors(&conn, root).map_err(text)?;
        let main = monitors
            .iter()
            .find(|m| m.primary)
            .or(monitors.first())
            .ok_or("no display")?;
        let (name, area) = (main.name, place(main));
        // An older Xwayland has no such extension.
        let words = conn.get_atom_name(name).map_err(|e| text(e.into()))?;
        if words.reply().map_err(text)?.name.starts_with(b"XWAYLAND") {
            return Err("this is Xwayland".into());
        }
        let (damage, region) = (
            conn.generate_id().map_err(|e| e.to_string())?,
            conn.generate_id().map_err(|e| e.to_string())?,
        );
        let watch = || -> Result<(), ReplyError> {
            use randr::NotifyMask;
            let layout =
                NotifyMask::SCREEN_CHANGE | NotifyMask::CRTC_CHANGE | NotifyMask::OUTPUT_CHANGE;
            conn.randr_select_input(root, layout)?.check()?;
            // Of `xrandr --setmonitor` only this tells.
            let aux = ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY);
            conn.change_window_attributes(root, &aux)?.check()?;
            conn.xfixes_create_region(region, &[])?.check()?;
            conn.damage_create(damage, root, ReportLevel::NON_EMPTY)?
                .check()?;
            conn.xfixes_select_cursor_input(root, CursorNotifyMask::DISPLAY_CURSOR)?
                .check()?;
            // Raw, because nothing else tells of the pointer over the windows of others.
            let mask = xinput::EventMask {
                deviceid: xinput::Device::ALL_MASTER.into(),
                mask: vec![xinput::XIEventMask::RAW_MOTION],
            };
            conn.xinput_xi_select_events(root, &[mask])?.check()
        };
        watch().map_err(text)?;
        let mut x11 = Self {
            conn,
            root,
            name,
            area,
            memory: Memory::Own(Vec::new()),
            can_share: true,
            damage,
            region,
            all: true,
            changed: true,
            moved: true,
            layout: false,
            shape: None,
            new_shape: true,
            changes: Vec::new(),
        };
        if !x11.fits() {
            return Err(format!("a display of {} x {}", area.width, area.height));
        }
        x11.make_room().map_err(|e| e.to_string())?;
        Ok(x11)
    }

    fn fits(&self) -> bool {
        let (width, height) = (self.area.width, self.area.height);
        (1..=LARGEST).contains(&width)
            && (1..=LARGEST).contains(&height)
            && usize::from(width) * usize::from(height) <= MOST_PIXELS
    }

    fn stride(&self) -> usize {
        usize::from(self.area.width) * 4
    }

    /// Memory for a picture of the display as it is now.
    fn make_room(&mut self) -> Result<(), ConnectionError> {
        let length = self.stride() * usize::from(self.area.height);
        // The old one goes first, so that there are never two.
        if let Memory::Shared(old) = std::mem::replace(&mut self.memory, Memory::Own(Vec::new())) {
            self.conn.shm_detach(old.segment)?;
        }
        if self.can_share {
            match Shared::new(&self.conn, length) {
                Ok(shared) => {
                    self.memory = Memory::Shared(shared);
                    return Ok(());
                }
                Err(_) => self.can_share = false,
            }
        }
        self.memory = Memory::Own(vec![0; length]);
        Ok(())
    }

    /// Reads what came. It does not wait for something to happen, but after a change of the displays it asks what they are now.
    ///
    /// To be called before each wait for the descriptor: an answer brings along what came before it, and then the descriptor
    /// stays silent.
    pub fn news(&mut self) -> Result<News, End> {
        self.read()?;
        if self.layout {
            self.look_at_displays()?;
        }
        Ok(News {
            picture: self.changed || self.all,
            pointer: self.moved || self.new_shape,
        })
    }

    fn read(&mut self) -> Result<(), ConnectionError> {
        while let Some(event) = self.conn.poll_for_event()? {
            match event {
                Event::DamageNotify(_) => self.changed = true,
                Event::XinputRawMotion(_) => self.moved = true,
                Event::XfixesCursorNotify(_) => self.new_shape = true,
                Event::RandrScreenChangeNotify(_)
                | Event::RandrNotify(_)
                | Event::ConfigureNotify(_) => self.layout = true,
                _ => {}
            }
        }
        Ok(())
    }

    fn look_at_displays(&mut self) -> Result<(), End> {
        self.layout = false;
        for pause in LOOK_AGAIN {
            sleep(pause);
            let monitors = monitors(&self.conn, self.root)?;
            let Some(ours) = monitors.iter().find(|m| m.name == self.name) else {
                continue;
            };
            let area = place(ours);
            let resized = (area.width, area.height) != (self.area.width, self.area.height);
            if resized || (area.x, area.y) != (self.area.x, self.area.y) {
                self.area = area;
                // The pointer has another place on it now.
                (self.all, self.moved) = (true, true);
            }
            if !self.fits() {
                return Err(End::Broken(format!("now {} x {}", area.width, area.height)));
            }
            if resized {
                self.make_room()?;
            }
            return Ok(());
        }
        Err(End::Gone)
    }

    /// The picture as it is now, and where it may have changed since the last time. It can have another size than before.
    pub fn grab(&mut self) -> Result<(Frame<'_>, &[Rect]), End> {
        // The displays can change in between: then once more. The answer brings along the news of it, or it is a refusal.
        let mut tries = 0;
        loop {
            tries += 1;
            match self.fetch() {
                Ok(()) => {}
                Err(ReplyError::X11Error(_)) if tries < TRIES => {
                    (self.all, self.layout) = (true, true)
                }
                Err(e) => return Err(e.into()),
            }
            self.read()?;
            if self.layout {
                self.look_at_displays()?;
            }
            if !self.all {
                break;
            }
            if tries >= TRIES {
                return Err(End::Broken("the displays keep changing".into()));
            }
        }
        let bytes = match &self.memory {
            Memory::Shared(shared) => shared.bytes(),
            Memory::Own(bytes) => bytes,
        };
        let (width, height) = (self.area.width, self.area.height);
        let frame = Frame::new(width, height, SCALE, self.stride(), bytes)
            .ok_or_else(|| End::Broken("no room for the picture".into()))?;
        Ok((frame, &self.changes))
    }

    fn fetch(&mut self) -> Result<(), ReplyError> {
        self.changed = false;
        // First it forgets, then we fetch: so what changes in between counts for the next time.
        self.conn
            .damage_subtract(self.damage, x11rb::NONE, self.region)?;
        let region = self.conn.xfixes_fetch_region(self.region)?.reply()?;
        self.changes = if self.all {
            inside(self.area, self.area).into_iter().collect()
        } else {
            let parts = region.rectangles.into_iter();
            parts.filter_map(|part| inside(part, self.area)).collect()
        };
        let bands = bands(&self.changes);
        let stride = self.stride();
        let (x, width) = (self.area.x, self.area.width);
        let top = |row: usize| (i32::from(self.area.y) + row as i32) as i16;
        match &mut self.memory {
            Memory::Shared(shared) => {
                let mut answers = Vec::new();
                for (start, end) in bands {
                    let (y, height) = (top(start), (end - start) as u16);
                    let format = ImageFormat::Z_PIXMAP.into();
                    // At most 8192 x 8192 x 4.
                    let offset = (start * stride) as u32;
                    let answer = self.conn.shm_get_image(
                        self.root,
                        x,
                        y,
                        width,
                        height,
                        EVERY_PLANE,
                        format,
                        shared.segment,
                        offset,
                    )?;
                    answers.push(answer);
                }
                // All of them, also after an error: until then the display writes.
                let done: Vec<_> = answers.into_iter().map(|answer| answer.reply()).collect();
                for one in done {
                    one?;
                }
            }
            Memory::Own(bytes) => {
                for (start, end) in bands {
                    for start in (start..end).step_by(ROWS_AT_ONCE) {
                        let rows = (end - start).min(ROWS_AT_ONCE);
                        let format = ImageFormat::Z_PIXMAP;
                        let y = top(start);
                        let answer = self
                            .conn
                            .get_image(format, self.root, x, y, width, rows as u16, EVERY_PLANE)?
                            .reply()?;
                        let place = &mut bytes[start * stride..(start + rows) * stride];
                        if answer.data.len() != place.len() {
                            return Err(ConnectionError::UnknownError.into());
                        }
                        place.copy_from_slice(&answer.data);
                    }
                }
            }
        }
        self.all = false;
        Ok(())
    }

    /// Where the pointer is now, and how it looks.
    pub fn pointer(&mut self) -> Result<Pointer, End> {
        self.moved = false;
        let at = self.conn.query_pointer(self.root)?.reply()?;
        let area = Rectangle {
            x: at.root_x,
            y: at.root_y,
            width: 1,
            height: 1,
        };
        let place = inside(area, self.area).map(|at| (at.x, at.y));
        let mut shape = None;
        if std::mem::take(&mut self.new_shape) {
            let image = self.conn.xfixes_get_cursor_image()?.reply()?;
            // One that only gets other colours keeps its number, and is not told again.
            if self.shape.replace(image.cursor_serial) != Some(image.cursor_serial) {
                shape = Some(small(
                    (image.width, image.height),
                    (image.xhot, image.yhot),
                    &image.cursor_image,
                ));
            }
        }
        Ok(Pointer { place, shape })
    }
}

/// It can be read as soon as something came.
impl AsFd for X11 {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.conn.stream().as_fd()
    }
}

/// Whether pixels are what everybody has today: 4 bytes, blue, green, red, and one that means nothing.
fn is_usual(conn: &RustConnection, screen: &Screen) -> bool {
    let setup = conn.setup();
    let mut formats = setup.pixmap_formats.iter();
    let mut visuals = screen.allowed_depths.iter().flat_map(|d| &d.visuals);
    setup.image_byte_order == ImageOrder::LSB_FIRST
        && formats.any(|f| f.depth == screen.root_depth && f.bits_per_pixel == 32)
        && visuals.any(|v| {
            v.visual_id == screen.root_visual
                && v.class == VisualClass::TRUE_COLOR
                && (v.red_mask, v.green_mask, v.blue_mask) == (0xff_0000, 0xff00, 0xff)
        })
}

fn monitors(conn: &RustConnection, root: Window) -> Result<Vec<randr::MonitorInfo>, ReplyError> {
    Ok(conn.randr_get_monitors(root, true)?.reply()?.monitors)
}

fn place(monitor: &randr::MonitorInfo) -> Rectangle {
    Rectangle {
        x: monitor.x,
        y: monitor.y,
        width: monitor.width,
        height: monitor.height,
    }
}

/// The part of `what` that lies on the display, as seen from its corner.
fn inside(what: Rectangle, display: Rectangle) -> Option<Rect> {
    let cut = |at: i16, length: u16, start: i16, all: u16| {
        let at = i32::from(at) - i32::from(start);
        let (from, to) = (at.max(0), (at + i32::from(length)).min(all.into()));
        // Between 0 and the length of the display.
        (from < to).then(|| (from as u16, (to - from) as u16))
    };
    let (x, width) = cut(what.x, what.width, display.x, display.width)?;
    let (y, height) = cut(what.y, what.height, display.y, display.height)?;
    Some(Rect {
        x,
        y,
        width,
        height,
    })
}

/// The rows to fetch. Always whole ones: so each lies at its own place in the memory, and nothing has to be moved.
fn bands(changes: &[Rect]) -> Vec<(usize, usize)> {
    let mut rows: Vec<(usize, usize)> = changes
        .iter()
        .map(|c| (c.y.into(), usize::from(c.y) + usize::from(c.height)))
        .collect();
    rows.sort_unstable();
    let mut bands: Vec<(usize, usize)> = Vec::new();
    for (start, end) in rows {
        match bands.last_mut() {
            Some(last) if start <= last.1 + SAME_BAND => last.1 = last.1.max(end),
            _ => bands.push((start, end)),
        }
    }
    bands
}

/// The pointer's picture, with every second, third, ... pixel if it is too large.
fn small((width, height): (u16, u16), hot: (u16, u16), pixels: &[u32]) -> Shape {
    if width == 0 || height == 0 || pixels.len() < usize::from(width) * usize::from(height) {
        return Shape {
            width: 1,
            height: 1,
            hot_x: 0,
            hot_y: 0,
            pixels: vec![0],
        };
    }
    let step = width.max(height).div_ceil(LARGEST_POINTER);
    let rows = pixels.chunks_exact(width.into()).take(height.into());
    let pixels = rows
        .step_by(step.into())
        .flat_map(|row| row.iter().copied().step_by(step.into()))
        .collect();
    let (width, height) = (width.div_ceil(step), height.div_ceil(step));
    Shape {
        width,
        height,
        hot_x: (hot.0 / step).min(width - 1),
        hot_y: (hot.1 / step).min(height - 1),
        pixels,
    }
}

#[cfg(test)]
mod tests;
