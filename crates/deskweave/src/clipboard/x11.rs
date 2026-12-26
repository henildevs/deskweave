// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: linux/x11clip.js

use std::collections::HashMap;
use std::os::fd::{AsRawFd, RawFd};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use log::{debug, warn};
use tokio::io::unix::AsyncFd;
use tokio::time::{Instant, timeout, timeout_at};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::Event;
use x11rb::protocol::xfixes::{self, SelectionEventMask};
use x11rb::protocol::xproto::{
    self, Atom, AtomEnum, ChangeWindowAttributesAux, CloseDown, ConnectionExt as _,
    CreateWindowAux, EventMask, PropMode, Property, SELECTION_NOTIFY_EVENT, SelectionNotifyEvent,
    Window, WindowClass,
};

use super::{Change, MAX_TEXT_BYTES, SharedImageConfig, is_kde_password_hint_value};
use crate::x_display::{self, Display};

const INCR_CHUNK_MAX: usize = 64 * 1024;
const HINT_MAX_BYTES: u32 = 64;
const REQUEST_HEADER_MARGIN: usize = 64;
/// At the end, an answer is waited for until this long after the last question.
const LAST_ANSWER: Duration = Duration::from_secs(1);
/// See [`X11Backend::readers`].
const READERS: usize = 8;
/// And this long until the X server has done what it was told last.
const LAST_REQUEST: Duration = Duration::from_millis(500);

struct Atoms {
    clipboard: Atom,
    targets: Atom,
    incr: Atom,
    utf8_string: Atom,
    string: Atom,
    text: Atom,
    text_plain_utf8: Atom,
    text_plain: Atom,
    image_png: Atom,
    kde_password_hint: Atom,
    prop_data: Atom,
    prop_targets: Atom,
    prop_hint: Atom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextFormat {
    Utf8,
    Latin1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadKind {
    Text(TextFormat),
    ImagePng,
}

struct IncomingRead {
    tried_latin1_fallback: bool,
    hint_pending: bool,
    hint_concealed: bool,
    in_incr: bool,
    data_done: bool,
    oversized: bool,
    /// Neither text nor an image that we want, or its owner does not give it.
    is_other: bool,
    /// We know it already, see `read_again`.
    again: bool,
    max_bytes: usize,
    buf: Vec<u8>,
    kind: ReadKind,
}

impl IncomingRead {
    fn new() -> Self {
        Self {
            tried_latin1_fallback: false,
            hint_pending: false,
            hint_concealed: false,
            in_incr: false,
            data_done: false,
            oversized: false,
            is_other: false,
            again: false,
            max_bytes: MAX_TEXT_BYTES,
            buf: Vec::new(),
            kind: ReadKind::Text(TextFormat::Utf8),
        }
    }

    fn max_longs(&self) -> u32 {
        let longs = self
            .max_bytes
            .saturating_add(1)
            .div_ceil(4)
            .saturating_add(1);
        u32::try_from(longs).unwrap_or(u32::MAX)
    }

    fn push_bytes(&mut self, bytes: &[u8]) {
        if self.oversized {
            return;
        }
        if self.buf.len().saturating_add(bytes.len()) > self.max_bytes {
            self.oversized = true;
            self.buf.clear();
            return;
        }
        self.buf.extend_from_slice(bytes);
    }

    fn into_change(self) -> Change {
        if self.is_other {
            return Change {
                concealed: self.hint_concealed,
                ..Change::default()
            };
        }
        match self.kind {
            ReadKind::Text(fmt) => {
                let text = if self.oversized {
                    debug!(
                        "clipboard: skipped oversized X11 selection (over {} bytes)",
                        self.max_bytes
                    );
                    None
                } else {
                    match fmt {
                        TextFormat::Utf8 => String::from_utf8(self.buf).ok(),
                        TextFormat::Latin1 => Some(decode_latin1(&self.buf)),
                    }
                };
                Change {
                    text,
                    image_png: None,
                    concealed: self.hint_concealed,
                    ..Change::default()
                }
            }
            ReadKind::ImagePng => {
                let image_png = if self.oversized {
                    debug!(
                        "clipboard: skipped oversized X11 image selection (over {} bytes)",
                        self.max_bytes
                    );
                    None
                } else {
                    Some(self.buf)
                };
                Change {
                    text: None,
                    image_png,
                    concealed: self.hint_concealed,
                    ..Change::default()
                }
            }
        }
    }
}

enum OwnedSelection {
    Text(String),
    ImagePng(Rc<Vec<u8>>),
}

struct OutgoingIncr {
    data: Vec<u8>,
    offset: usize,
    target_type: Atom,
}

type Opening = Pin<Box<dyn Future<Output = Result<X11Backend, String>>>>;

pub struct X11Backend {
    // Declared before `conn` so epoll deregisters before `conn` closes the socket.
    async_fd: AsyncFd<RawFd>,
    conn: Display,
    window: Window,
    atoms: Atoms,
    max_prop_bytes: usize,
    image_cfg: SharedImageConfig,
    owned: Option<OwnedSelection>,
    incoming: Option<IncomingRead>,
    /// Each copy is asked for with the next of these windows. An answer names its window, so it says
    /// to which copy it belongs, also if it is a no.
    // ponytail: a program that answers when all others have had their turn, and just while the same
    // window reads again, is taken for the new one. More windows make it rarer.
    readers: [Window; READERS],
    /// The one of the newest copy.
    reader: usize,
    /// Questions to the owners of the clipboard, for each reader, and when the last one was asked.
    unanswered: [u32; READERS],
    asked: Instant,
    outgoing_incr: HashMap<(Window, Atom), OutgoingIncr>,
    pub closed: bool,
    /// The next one, after the display stood still.
    opening: Option<Opening>,
}

impl X11Backend {
    pub fn open(image_cfg: SharedImageConfig) -> Result<Self, String> {
        let connected = x_display::connect_now();
        let connected = connected.map_err(|e| format!("X11 connect failed: {e}"))?;
        Self::with(connected, image_cfg)
    }

    fn with(
        (conn, screen_num): (Display, usize),
        image_cfg: SharedImageConfig,
    ) -> Result<Self, String> {
        let screen = conn
            .setup()
            .roots
            .get(screen_num)
            .ok_or_else(|| "X11 screen not found".to_owned())?;
        let root = screen.root;

        xfixes::query_version(&conn, 5, 0)
            .map_err(|e| format!("XFixes query failed: {e}"))?
            .reply()
            .map_err(|e| format!("XFixes unavailable: {e}"))?;

        let intern = |name: &[u8]| -> Result<Atom, String> {
            conn.intern_atom(false, name)
                .map_err(|e| format!("intern_atom failed: {e}"))?
                .reply()
                .map(|r| r.atom)
                .map_err(|e| format!("intern_atom reply failed: {e}"))
        };

        let atoms = Atoms {
            clipboard: intern(b"CLIPBOARD")?,
            targets: intern(b"TARGETS")?,
            incr: intern(b"INCR")?,
            utf8_string: intern(b"UTF8_STRING")?,
            string: Atom::from(AtomEnum::STRING),
            text: intern(b"TEXT")?,
            text_plain_utf8: intern(b"text/plain;charset=utf-8")?,
            text_plain: intern(b"text/plain")?,
            image_png: intern(b"image/png")?,
            kde_password_hint: intern(b"x-kde-passwordManagerHint")?,
            prop_data: intern(b"DESKWEAVE_CLIP_DATA")?,
            prop_targets: intern(b"DESKWEAVE_CLIP_TARGETS")?,
            prop_hint: intern(b"DESKWEAVE_CLIP_HINT")?,
        };

        let new_window = || {
            let window = conn
                .generate_id()
                .map_err(|e| format!("generate_id failed: {e}"))?;
            let win_aux = CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE);
            let kind = WindowClass::INPUT_ONLY;
            conn.create_window(0, window, root, 0, 0, 1, 1, 0, kind, 0, &win_aux)
                .map_err(|e| format!("create_window failed: {e}"))?;
            Ok::<_, String>(window)
        };
        let window = new_window()?;
        let mut readers = [window; READERS];
        for reader in &mut readers {
            *reader = new_window()?;
        }

        xfixes::select_selection_input(
            &conn,
            window,
            atoms.clipboard,
            SelectionEventMask::SET_SELECTION_OWNER
                | SelectionEventMask::SELECTION_WINDOW_DESTROY
                | SelectionEventMask::SELECTION_CLIENT_CLOSE,
        )
        .map_err(|e| format!("xfixes select_selection_input failed: {e}"))?;

        // What a killed run left, see [`Self::ask`]. Only the content: GNOME may still have a question
        // of such a window, so the window itself must stay. All others have nothing of this name.
        // ponytail: an owner that answers even later, or in pieces, writes again. That stays until
        // the next start.
        let windows = conn.query_tree(root).map_err(|e| e.to_string())?;
        for old in windows.reply().map_or_else(|_| Vec::new(), |r| r.children) {
            let _ = conn.delete_property(old, atoms.prop_data);
        }

        conn.flush().map_err(|e| format!("X11 flush failed: {e}"))?;

        let max_prop_bytes = conn
            .maximum_request_bytes()
            .saturating_sub(REQUEST_HEADER_MARGIN);
        let raw_fd = conn.stream().as_raw_fd();
        // SAFETY: it borrows the X11 socket owned by `conn`, and `async_fd` is declared
        // before `conn` in `X11Backend` so epoll deregisters before `conn` closes it.
        let async_fd =
            unsafe { AsyncFd::register_with_interest(raw_fd, tokio::io::Interest::READABLE) }
                .map_err(|e| format!("AsyncFd registration failed: {e}"))?;

        Ok(Self {
            async_fd,
            conn,
            window,
            atoms,
            max_prop_bytes,
            image_cfg,
            owned: None,
            incoming: None,
            readers,
            reader: 0,
            unanswered: [0; READERS],
            asked: Instant::now(),
            outgoing_incr: HashMap::new(),
            closed: false,
            opening: None,
        })
    }

    /// What was asked is answered first, or an answer could stay in the X server, for every program
    /// to read: see [`Self::ask`].
    pub async fn close(mut self) {
        self.incoming = None;
        let _ = timeout_at(self.asked + LAST_ANSWER, self.answers()).await;
        for window in self.readers {
            self.forget(window);
        }
        // The server skips what it has not read when the connection ends. An event tells how far it
        // has come, and the last request causes one.
        let (hint, string) = (self.atoms.prop_hint, self.atoms.string);
        let _ = self
            .conn
            .change_property(PropMode::REPLACE, self.window, hint, string, 8, 0, &[]);
        let last = self.conn.delete_property(self.window, hint);
        if let Ok(last) = last.map(|cookie| cookie.sequence_number()) {
            let _ = timeout(LAST_REQUEST, self.done(last)).await;
        }
    }

    /// Waits until nothing is open any more.
    async fn answers(&mut self) {
        while self.is_open() {
            match self.conn.poll_for_event() {
                Ok(Some(Event::SelectionNotify(ev))) => {
                    self.handle_selection_notify(ev);
                }
                // Who wants what we own does not have to wait for this.
                Ok(Some(Event::SelectionRequest(ev))) => self.handle_selection_request(ev),
                Ok(Some(_)) => {}
                Ok(None) if self.readable().await => {}
                _ => return,
            }
        }
    }

    /// Waits until the server has done the request with this number.
    async fn done(&mut self, last: u64) {
        let _ = self.conn.flush();
        loop {
            match self.conn.poll_for_event_with_sequence() {
                Ok(Some((_, at))) if at >= last => return,
                Ok(Some(_)) => {}
                Ok(None) if self.readable().await => {}
                _ => return,
            }
        }
    }

    async fn readable(&self) -> bool {
        let guard = self.async_fd.readable().await;
        guard.map(|mut guard| guard.clear_ready()).is_ok()
    }

    /// If the connection ends, the last change is an empty clipboard.
    pub async fn next_change(&mut self) -> Change {
        if self.closed {
            if !self.conn.stream().gave_up() {
                return std::future::pending().await;
            }
            // The display stood still. This waits until it goes on. Who sends something meanwhile ends the wait, and the
            // next one goes on with the same connection: a display that stands still has room for about 128.
            let image_cfg = &self.image_cfg;
            let opening = self.opening.get_or_insert_with(|| {
                let image_cfg = Arc::clone(image_cfg);
                Box::pin(x_display::open(move |connected| {
                    Self::with(connected, Arc::clone(&image_cfg))
                }))
            });
            match opening.await {
                Ok(opened) => *self = opened,
                Err(e) => {
                    self.opening = None;
                    warn!("clipboard: X11 display is gone: {e}");
                    return std::future::pending().await;
                }
            }
        }
        loop {
            if let Some(change) = self.drain_events() {
                return change;
            }
            if self.closed {
                return Change::empty();
            }
            let wait_res = self.async_fd.readable().await;
            match wait_res {
                Ok(mut guard) => {
                    guard.clear_ready();
                }
                Err(e) => {
                    warn!("clipboard: X11 fd wait failed: {e}");
                    self.closed = true;
                    return Change::empty();
                }
            }
        }
    }

    pub fn set_text(&mut self, text: &str) {
        self.own(OwnedSelection::Text(text.to_owned()));
    }

    pub fn set_image(&mut self, png: Rc<Vec<u8>>) {
        self.own(OwnedSelection::ImagePng(png));
    }

    /// A clipboard manager has taken over what we put there, so we ask it. What is being read just now is what comes
    /// next anyway.
    pub fn read_again(&mut self) -> bool {
        if !self.closed && self.incoming.is_none() {
            self.start_read();
            self.incoming.iter_mut().for_each(|read| read.again = true);
        }
        !self.closed
    }

    fn own(&mut self, content: OwnedSelection) {
        self.owned = Some(content);
        self.outgoing_incr.clear();
        self.incoming = None; // what was copied before this is old now
        if let Err(e) =
            self.conn
                .set_selection_owner(self.window, self.atoms.clipboard, x11rb::CURRENT_TIME)
        {
            debug!("clipboard: X11 set_selection_owner failed: {e}");
            return;
        }
        let _ = self.conn.flush();
    }

    fn drain_events(&mut self) -> Option<Change> {
        loop {
            let ev = match self.conn.poll_for_event() {
                Ok(Some(ev)) => ev,
                Ok(None) => return None,
                Err(e) => {
                    warn!("clipboard: X11 connection lost: {e}");
                    self.closed = true;
                    return None;
                }
            };
            if let Some(change) = self.handle_event(ev) {
                return Some(change);
            }
        }
    }

    fn handle_event(&mut self, ev: Event) -> Option<Change> {
        match ev {
            Event::XfixesSelectionNotify(ev) => {
                if ev.selection != self.atoms.clipboard {
                    return None;
                }
                self.incoming = None;
                if ev.owner == self.window {
                    return None;
                }
                if ev.owner == x11rb::NONE {
                    return Some(Change::empty());
                }
                self.start_read();
                None
            }
            Event::SelectionNotify(ev) => self.handle_selection_notify(ev),
            Event::PropertyNotify(ev) => self.handle_property_notify(ev),
            Event::SelectionRequest(ev) => {
                self.handle_selection_request(ev);
                None
            }
            Event::SelectionClear(ev) => {
                if ev.selection == self.atoms.clipboard && ev.owner == self.window {
                    self.owned = None;
                    self.outgoing_incr.clear();
                }
                None
            }
            Event::Error(e) => {
                debug!("clipboard: ignoring X11 error code={}", e.error_code);
                None
            }
            _ => None,
        }
    }

    /// GNOME Shell before 49.3 crashes, and the session ends, if it refuses this and our window is
    /// gone by then. So until all is answered the X server keeps the window, even if this program is
    /// killed. Then the answer can still be written into it: what was copied, for every X11 program
    /// to read, until Deskweave starts again or XWayland ends.
    fn ask(&mut self, target: Atom, property: Atom) {
        self.unanswered[self.reader] += 1;
        self.asked = Instant::now();
        let (window, clipboard) = (self.readers[self.reader], self.atoms.clipboard);
        let now = x11rb::CURRENT_TIME;
        let _ = self.conn.set_close_down_mode(CloseDown::RETAIN_TEMPORARY);
        let _ = self
            .conn
            .convert_selection(window, clipboard, target, property, now);
    }

    fn is_open(&self) -> bool {
        self.unanswered.iter().any(|open| *open > 0)
    }

    fn forget(&self, window: Window) {
        let atoms = &self.atoms;
        for property in [atoms.prop_data, atoms.prop_targets, atoms.prop_hint] {
            let _ = self.conn.delete_property(window, property);
        }
    }

    fn start_read(&mut self) {
        // A program can write its text there and never say so.
        self.forget(self.readers[self.reader]);
        self.reader = (self.reader + 1) % READERS;
        // Whoever has not answered by now has ended.
        self.unanswered[self.reader] = 0;

        self.incoming = Some(IncomingRead::new());
        self.ask(self.atoms.targets, self.atoms.prop_targets);
        let _ = self.conn.flush();
    }

    fn read_property_full(
        &self,
        window: Window,
        property: Atom,
        long_length: u32,
    ) -> Result<Option<xproto::GetPropertyReply>, String> {
        let reply = self
            .conn
            .get_property(true, window, property, AtomEnum::ANY, 0, long_length)
            .map_err(|e| format!("get_property failed: {e}"))?
            .reply()
            .map_err(|e| format!("get_property reply failed: {e}"))?;
        if reply.bytes_after > 0 {
            // The server only takes away what was read to its end.
            let _ = self.conn.delete_property(window, property);
            let _ = self.conn.flush();
        }
        if reply.type_ == x11rb::NONE {
            return Ok(None);
        }
        Ok(Some(reply))
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one block for each kind of answer; can be split there"
    )]
    fn handle_selection_notify(&mut self, ev: SelectionNotifyEvent) -> Option<Change> {
        let reader = self.readers.iter().position(|w| *w == ev.requestor)?;
        if ev.selection != self.atoms.clipboard {
            return None;
        }
        self.unanswered[reader] = self.unanswered[reader].saturating_sub(1);
        if !self.is_open() {
            let _ = self.conn.set_close_down_mode(CloseDown::DESTROY_ALL);
            let _ = self.conn.flush();
        }
        if reader != self.reader || self.incoming.is_none() {
            // Too late: something else was copied, or we are about to end.
            if ev.property != x11rb::NONE {
                let _ = self.conn.delete_property(ev.requestor, ev.property);
                let _ = self.conn.flush();
            }
            return None;
        }

        let window = ev.requestor;
        if ev.target == self.atoms.targets {
            let mut has_utf8 = false;
            let mut has_string = false;
            let mut has_other_text = false;
            let mut has_image_png = false;
            let mut has_hint = false;
            let mut got_targets = false;

            if ev.property != x11rb::NONE
                && let Ok(Some(reply)) =
                    self.read_property_full(window, self.atoms.prop_targets, 1024)
                && reply.format == 32
            {
                got_targets = true;
                for &chunk in reply.value.as_chunks::<4>().0 {
                    let atom = u32::from_ne_bytes(chunk);
                    if atom == self.atoms.utf8_string {
                        has_utf8 = true;
                    } else if atom == self.atoms.string {
                        has_string = true;
                    } else if atom == self.atoms.text
                        || atom == self.atoms.text_plain_utf8
                        || atom == self.atoms.text_plain
                    {
                        has_other_text = true;
                    } else if atom == self.atoms.image_png {
                        has_image_png = true;
                    } else if atom == self.atoms.kde_password_hint {
                        has_hint = true;
                    }
                }
            }

            if has_hint {
                if let Some(ref mut read) = self.incoming {
                    read.hint_pending = true;
                }
                self.ask(self.atoms.kde_password_hint, self.atoms.prop_hint);
            }

            let has_text_target = has_utf8 || has_string || has_other_text;
            let max_image_bytes = self.image_cfg.load(Relaxed);
            let next_target = if has_utf8 || !got_targets {
                Some((
                    self.atoms.utf8_string,
                    ReadKind::Text(TextFormat::Utf8),
                    MAX_TEXT_BYTES,
                ))
            } else if has_string {
                if let Some(ref mut read) = self.incoming {
                    read.tried_latin1_fallback = true;
                }
                Some((
                    self.atoms.string,
                    ReadKind::Text(TextFormat::Latin1),
                    MAX_TEXT_BYTES,
                ))
            } else if !has_text_target && has_image_png && max_image_bytes > 0 {
                Some((self.atoms.image_png, ReadKind::ImagePng, max_image_bytes))
            } else {
                None
            };

            match next_target {
                Some((atom, kind, max_bytes)) => {
                    if let Some(ref mut read) = self.incoming {
                        read.kind = kind;
                        read.max_bytes = max_bytes;
                    }
                    self.ask(atom, self.atoms.prop_data);
                    let _ = self.conn.flush();
                }
                None => {
                    if let Some(ref mut read) = self.incoming {
                        (read.data_done, read.is_other) = (true, true);
                    }
                    let _ = self.conn.flush();
                    return self.maybe_finish_read();
                }
            }
            return None;
        }

        if ev.target == self.atoms.kde_password_hint {
            // Who has the mark, and does not say what is in it, may have a secret.
            let mark = self.read_property_full(window, self.atoms.prop_hint, HINT_MAX_BYTES);
            let mark = mark.ok().flatten().filter(|_| ev.property != x11rb::NONE);
            let concealed = mark.is_none_or(|mark| is_kde_password_hint_value(&mark.value));
            if let Some(ref mut read) = self.incoming {
                read.hint_concealed = concealed;
                read.hint_pending = false;
            }
            return self.maybe_finish_read();
        }

        if ev.target == self.atoms.utf8_string
            || ev.target == self.atoms.string
            || ev.target == self.atoms.image_png
        {
            if ev.property == x11rb::NONE {
                let try_fallback = ev.target == self.atoms.utf8_string
                    && self
                        .incoming
                        .as_ref()
                        .is_some_and(|r| !r.tried_latin1_fallback);
                if try_fallback {
                    if let Some(ref mut read) = self.incoming {
                        read.tried_latin1_fallback = true;
                        read.kind = ReadKind::Text(TextFormat::Latin1);
                        read.max_bytes = MAX_TEXT_BYTES;
                    }
                    self.ask(self.atoms.string, self.atoms.prop_data);
                    let _ = self.conn.flush();
                    return None;
                }
                if let Some(ref mut read) = self.incoming {
                    (read.data_done, read.is_other) = (true, true);
                }
                return self.maybe_finish_read();
            }

            let max_longs = self.incoming.as_ref().map_or(1, IncomingRead::max_longs);
            let prop_res = self.read_property_full(window, self.atoms.prop_data, max_longs);
            if let Some(ref mut read) = self.incoming {
                if let Ok(Some(reply)) = prop_res {
                    if reply.type_ == self.atoms.incr {
                        read.in_incr = true;
                        return None;
                    }
                    if ev.target != self.atoms.image_png && reply.type_ == self.atoms.string {
                        read.kind = ReadKind::Text(TextFormat::Latin1);
                    }
                    if reply.bytes_after > 0 {
                        read.oversized = true;
                    } else {
                        read.push_bytes(&reply.value);
                    }
                } else {
                    read.is_other = true;
                }
                read.data_done = true;
            }
            return self.maybe_finish_read();
        }

        None
    }

    fn handle_property_notify(&mut self, ev: xproto::PropertyNotifyEvent) -> Option<Change> {
        let window = self.readers[self.reader];
        if (self.incoming.is_none() || ev.window != window)
            && self.readers.contains(&ev.window)
            && ev.atom == self.atoms.prop_data
            && ev.state == Property::NEW_VALUE
        {
            // The next piece of something that nobody wants any more.
            let _ = self.conn.delete_property(ev.window, ev.atom);
            let _ = self.conn.flush();
            return None;
        }
        if ev.window == window
            && ev.atom == self.atoms.prop_data
            && ev.state == Property::NEW_VALUE
            && self.incoming.as_ref().is_some_and(|r| r.in_incr)
        {
            let max_longs = self.incoming.as_ref().map_or(1, IncomingRead::max_longs);
            let done = match self.read_property_full(window, self.atoms.prop_data, max_longs) {
                Ok(Some(reply)) => {
                    if let Some(ref mut read) = self.incoming {
                        if reply.value.is_empty() && reply.bytes_after == 0 {
                            read.in_incr = false;
                            read.data_done = true;
                            true
                        } else {
                            if reply.bytes_after > 0 {
                                read.oversized = true;
                            } else {
                                read.push_bytes(&reply.value);
                            }
                            false
                        }
                    } else {
                        true
                    }
                }
                Ok(None) | Err(_) => {
                    // This piece is lost, and the rest alone would pass for all of it.
                    if let Some(ref mut read) = self.incoming {
                        read.is_other = true;
                    }
                    true
                }
            };
            if done {
                if let Some(ref mut read) = self.incoming {
                    read.in_incr = false;
                    read.data_done = true;
                }
                return self.maybe_finish_read();
            }
            return None;
        }

        if ev.state == Property::DELETE {
            let key = (ev.window, ev.atom);
            if let Some(incr) = self.outgoing_incr.get_mut(&key) {
                let chunk_limit = self.max_prop_bytes.min(INCR_CHUNK_MAX);
                let end = incr.offset.saturating_add(chunk_limit).min(incr.data.len());
                let slice = &incr.data[incr.offset..end];
                let finished = slice.is_empty();
                let target_type = incr.target_type;
                let _ = self.conn.change_property(
                    PropMode::REPLACE,
                    ev.window,
                    ev.atom,
                    target_type,
                    8,
                    slice.len() as u32,
                    slice,
                );
                let _ = self.conn.flush();
                incr.offset = end;
                if finished {
                    self.outgoing_incr.remove(&key);
                }
            }
        }

        None
    }

    fn maybe_finish_read(&mut self) -> Option<Change> {
        let ready = self
            .incoming
            .as_ref()
            .is_some_and(|r| r.data_done && !r.hint_pending);
        if ready {
            let read = self.incoming.take()?;
            Some(Change {
                again: read.again,
                ..read.into_change()
            })
        } else {
            None
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "first the list of formats, then the content; can be split there"
    )]
    fn handle_selection_request(&mut self, ev: xproto::SelectionRequestEvent) {
        let property = if ev.property == x11rb::NONE {
            ev.target
        } else {
            ev.property
        };

        let Some(ref owned) = self.owned else {
            self.send_selection_notify(&ev, x11rb::NONE);
            return;
        };
        if ev.selection != self.atoms.clipboard {
            self.send_selection_notify(&ev, x11rb::NONE);
            return;
        }

        if ev.target == self.atoms.targets {
            let mut bytes = Vec::with_capacity(20);
            let count = match owned {
                OwnedSelection::Text(_) => {
                    let list: [Atom; 5] = [
                        self.atoms.targets,
                        self.atoms.utf8_string,
                        self.atoms.string,
                        self.atoms.text_plain_utf8,
                        self.atoms.text,
                    ];
                    for atom in list {
                        bytes.extend_from_slice(&atom.to_ne_bytes());
                    }
                    list.len() as u32
                }
                OwnedSelection::ImagePng(_) => {
                    let list: [Atom; 2] = [self.atoms.targets, self.atoms.image_png];
                    for atom in list {
                        bytes.extend_from_slice(&atom.to_ne_bytes());
                    }
                    list.len() as u32
                }
            };
            let _ = self.conn.change_property(
                PropMode::REPLACE,
                ev.requestor,
                property,
                AtomEnum::ATOM,
                32,
                count,
                &bytes,
            );
            self.send_selection_notify(&ev, property);
            return;
        }

        let (reply_type, data) = match owned {
            OwnedSelection::Text(text) => {
                if ev.target == self.atoms.utf8_string
                    || ev.target == self.atoms.text_plain_utf8
                    || ev.target == self.atoms.text
                {
                    let ty = if ev.target == self.atoms.text {
                        self.atoms.utf8_string
                    } else {
                        ev.target
                    };
                    (ty, text.as_bytes().to_vec())
                } else if ev.target == self.atoms.string {
                    (self.atoms.string, encode_latin1(text))
                } else {
                    self.send_selection_notify(&ev, x11rb::NONE);
                    return;
                }
            }
            OwnedSelection::ImagePng(png) => {
                if ev.target == self.atoms.image_png {
                    (self.atoms.image_png, png.to_vec())
                } else {
                    self.send_selection_notify(&ev, x11rb::NONE);
                    return;
                }
            }
        };

        if data.len() <= self.max_prop_bytes {
            let _ = self.conn.change_property(
                PropMode::REPLACE,
                ev.requestor,
                property,
                reply_type,
                8,
                data.len() as u32,
                &data,
            );
        } else {
            let aux = ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
            let _ = self.conn.change_window_attributes(ev.requestor, &aux);
            let size_bytes = (data.len() as u32).to_ne_bytes();
            let _ = self.conn.change_property(
                PropMode::REPLACE,
                ev.requestor,
                property,
                self.atoms.incr,
                32,
                1,
                &size_bytes,
            );
            self.outgoing_incr.insert(
                (ev.requestor, property),
                OutgoingIncr {
                    data,
                    offset: 0,
                    target_type: reply_type,
                },
            );
        }

        self.send_selection_notify(&ev, property);
    }

    fn send_selection_notify(&self, ev: &xproto::SelectionRequestEvent, property: Atom) {
        let notify = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: ev.time,
            requestor: ev.requestor,
            selection: ev.selection,
            target: ev.target,
            property,
        };
        let _ = self
            .conn
            .send_event(false, ev.requestor, EventMask::NO_EVENT, notify);
        let _ = self.conn.flush();
    }
}

/// Decodes X11 `STRING` (ISO-8859-1 / Latin-1) bytes into UTF-8.
pub fn decode_latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

/// Encodes a UTF-8 string into X11 `STRING` (ISO-8859-1 / Latin-1), replacing
/// unrepresentable characters with `?`.
pub fn encode_latin1(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| u8::try_from(c as u32).unwrap_or(b'?'))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latin1_decode_and_encode() {
        assert_eq!(decode_latin1(b"hello"), "hello");
        assert_eq!(decode_latin1(&[0x68, 0xe9, 0x6c, 0x6c, 0x6f]), "héllo");
        assert_eq!(decode_latin1(&[0xa3, 0xff]), "£ÿ");
        assert_eq!(encode_latin1("héllo"), vec![0x68, 0xe9, 0x6c, 0x6c, 0x6f]);
        assert_eq!(encode_latin1("a✓b"), b"a?b");
    }

    #[test]
    fn incoming_read_respects_size_cap() {
        let mut r = IncomingRead::new();
        r.push_bytes(&vec![b'a'; MAX_TEXT_BYTES]);
        assert!(!r.oversized);
        r.push_bytes(b"b");
        assert!(r.oversized);
        assert!(r.into_change().text.is_none());

        let mut img = IncomingRead::new();
        img.kind = ReadKind::ImagePng;
        img.max_bytes = 128;
        img.push_bytes(&[1u8; 128]);
        assert!(!img.oversized);
        img.push_bytes(&[2u8]);
        assert!(img.oversized);
        let ch = img.into_change();
        assert!(ch.text.is_none());
        assert!(ch.image_png.is_none());
    }
}
