// SPDX-License-Identifier: GPL-3.0-only
// Derived from TwinDesk (GPL-3.0-only) @ 1004343: linux/clip.js

use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::time::{Duration, Instant};

use log::debug;
#[cfg(not(windows))]
use log::warn;
use ring::digest;
use serde_json::Value;
use tokio::sync::{oneshot, watch};
use tokio::task::{AbortHandle, JoinSet};

use crate::changes::{self, Changes};
use crate::few::FewMap;
use crate::identity::DEFAULT_MAX_IMAGE_MB;
use crate::json::json;
use crate::packet::{self, Packet};
#[cfg(target_os = "linux")]
use crate::task::Boxed;

pub mod controller;
#[cfg(any(windows, test))]
mod dib;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "linux")]
pub mod wayland;
#[cfg(windows)]
pub mod windows;
#[cfg(target_os = "linux")]
pub mod x11;

pub const MAX_TEXT_BYTES: usize = 262_144;
/// How much of a text the window can show.
const MAX_SHOWN_CHARS: usize = 500;
/// What a device sent is reported here again within this time: by Wayland, or because a clipboard
/// manager saves it.
const SAVED_AGAIN: Duration = Duration::from_secs(2);
pub const PNG_SIGNATURE: &[u8; 8] = &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];

/// The largest image that the backends read, in bytes, and 0 for none. On Windows another thread reads this.
pub type SharedImageConfig = Arc<AtomicUsize>;

/// Running tasks that end together when the feature is turned off. The set keeps the ones that
/// are done, small as they are then, until the next one starts.
#[derive(Clone, Default)]
pub struct Tasks(Rc<RefCell<JoinSet<()>>>);

impl Tasks {
    pub fn spawn(&self, task: impl Future<Output = ()> + 'static) -> AbortHandle {
        let mut set = self.0.borrow_mut();
        while set.try_join_next().is_some() {} // forget the ones that are done
        set.spawn_local(crate::task::boxed(task))
    }

    /// Waits until all of them have ended by themselves. Dropping the future loses nothing.
    pub async fn done(&self) {
        while std::future::poll_fn(|cx| self.0.borrow_mut().poll_join_next(cx))
            .await
            .is_some()
        {}
    }

    /// Ends all of them, and returns when their memory and files are free.
    pub async fn stop(&self) {
        let mut set = std::mem::take(&mut *self.0.borrow_mut());
        set.shutdown().await;
    }
}

pub fn max_image_bytes_from_mb(mb: u32) -> usize {
    usize::try_from(mb)
        .unwrap_or(usize::MAX)
        .saturating_mul(1024 * 1024)
}

pub fn default_max_image_bytes() -> usize {
    max_image_bytes_from_mb(DEFAULT_MAX_IMAGE_MB)
}

/// Checks whether `bytes` begins with the 8-byte PNG signature.
pub fn is_png(bytes: &[u8]) -> bool {
    bytes.starts_with(PNG_SIGNATURE)
}

/// Width and height, as they are in the file.
fn image_pixels(png: &[u8]) -> Option<[u8; 8]> {
    png.get(16..24)?.try_into().ok()
}

/// Checks whether `filename` ends with `.png` (case-insensitive).
pub fn is_png_filename(filename: &str) -> bool {
    let bytes = filename.as_bytes();
    bytes.len() >= 4 && bytes[bytes.len() - 4..].eq_ignore_ascii_case(b".png")
}

/// Returns the SHA-256 digest of `bytes`.
pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    let sum = digest::digest(&digest::SHA256, bytes);
    let mut out = [0u8; 32];
    out.copy_from_slice(sum.as_ref());
    out
}

/// Formats the KDE Connect filename for an outgoing clipboard PNG image.
pub fn image_filename(now_ms: i64) -> String {
    format!("{now_ms}.png")
}

/// A change reported by the platform clipboard backend. With neither text nor image it is something
/// else, or too large. An empty clipboard is an empty text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Change {
    pub text: Option<String>,
    pub image_png: Option<Vec<u8>>,
    pub concealed: bool,
    /// Not new: it was read once more, see [`Backend::read_again`].
    pub again: bool,
}

/// Who gets a picture that is read once more. Dropped, it says that there is none.
pub type Asked = oneshot::Sender<Vec<u8>>;

impl Change {
    pub fn empty() -> Self {
        Self {
            text: Some(String::new()),
            ..Self::default()
        }
    }
}

/// What was copied last, for the window. Never the content.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Current {
    /// `text`, `image`, `hidden` (marked by a password manager), `other` or `none`.
    kind: &'static str,
    /// `None`: it was copied here.
    device: Option<String>,
    at: i64,
    pixels: Option<[u8; 8]>,
    /// Another one each time that a device sends something. Two pictures of one size can come in the same second.
    number: u32,
}

const NOTHING: Current = Current {
    kind: "none",
    device: None,
    at: 0,
    pixels: None,
    number: 0,
};

/// Pure clipboard sync state machine (no display or I/O).
#[derive(Debug, Clone)]
pub struct Sync {
    sync: bool,
    send_concealed: bool,
    images: bool,
    max_image_bytes: usize,
    /// The text that was sent or came last.
    last: Option<String>,
    /// A password manager has marked it.
    is_secret: bool,
    /// When it came from a device.
    remote_text: Option<Instant>,
    /// The image that was sent or came after that text. The next text takes it away.
    last_image: Option<[u8; 32]>,
    /// Size in pixels of the image that last came from a device, and when.
    remote_image: Option<([u8; 8], Instant)>,
    last_change_ms: i64,
    /// The same when `last` was set. An image after it must not make the text look newer than it is.
    last_text_ms: i64,
    /// Counts what was copied here and what came from a device, an image when it is offered.
    copies: watch::Sender<u32>,
    current: Current,
    /// The picture of a device, for as long as the backend offers it. Only the backend keeps it.
    picture: Weak<Vec<u8>>,
    /// How often a device has sent something.
    came: u32,
    /// Why the last image from or to a device did not arrive, for `deskweave clipboard`.
    pub notes: FewMap<String, String>,
    pub changes: Changes,
}

impl Default for Sync {
    fn default() -> Self {
        Self::new(false, false)
    }
}

impl Sync {
    pub fn new(sync: bool, send_concealed: bool) -> Self {
        Self::new_with_images(sync, send_concealed, false, default_max_image_bytes())
    }

    pub fn new_with_images(
        sync: bool,
        send_concealed: bool,
        images: bool,
        max_image_bytes: usize,
    ) -> Self {
        Self {
            sync,
            send_concealed,
            images,
            max_image_bytes,
            last: None,
            remote_text: None,
            last_image: None,
            is_secret: false,
            remote_image: None,
            last_change_ms: 0,
            last_text_ms: 0,
            copies: watch::Sender::default(),
            current: NOTHING,
            picture: Weak::new(),
            came: 0,
            notes: FewMap::default(),
            changes: Changes::default(),
        }
    }

    /// Sets the note of a device or takes it away. Returns whether it had one.
    pub fn note(&mut self, device: &str, note: Option<String>) -> bool {
        let old = self.notes.remove(device);
        if old != note {
            self.changes.mark(changes::CLIPBOARD);
        }
        if let Some(note) = note {
            self.notes.insert(device.to_owned(), note);
        }
        old.is_some()
    }

    /// Something new was copied here, so nobody waits for the old image any more.
    pub fn forget_notes(&mut self) {
        if !std::mem::take(&mut self.notes).is_empty() {
            self.changes.mark(changes::CLIPBOARD);
        }
    }

    pub fn send_concealed(&self) -> bool {
        self.send_concealed
    }

    pub fn max_image_bytes(&self) -> usize {
        self.max_image_bytes
    }

    pub fn set_sync(&mut self, enabled: bool) {
        self.sync = enabled;
        if !enabled {
            self.forget();
        }
    }

    /// What was copied until now goes to nobody any more. An older text of a device still does not replace it.
    pub fn forget(&mut self) {
        self.last = None;
        self.last_image = None;
        self.forget_current();
    }

    /// Something was copied here that goes to nobody. It is newer than what a device copied before.
    #[cfg(target_os = "macos")]
    pub fn skipped(&mut self, now_ms: i64) {
        self.last_change_ms = now_ms;
        self.forget_current();
    }

    /// Nobody looks at the clipboard from here on.
    pub fn forget_current(&mut self) {
        self.set_current(NOTHING);
    }

    fn set_current(&mut self, current: Current) {
        if self.current != current {
            self.changes.mark(changes::CLIPBOARD);
            self.current = current;
        }
    }

    /// Every change of the clipboard, before any filter: also what is not sent.
    pub fn saw(&mut self, change: &Change) {
        let kind = match (&change.text, &change.image_png) {
            _ if change.concealed => "hidden",
            (Some(text), _) if text.is_empty() => {
                self.forget_secret(); // The password manager has cleared it.
                return self.forget_current();
            }
            (Some(text), _) if text.len() <= MAX_TEXT_BYTES => "text",
            (None, Some(_)) => "image",
            _ => "other",
        };
        // Wayland reports what we put there ourselves, and clipboard managers copy it again.
        let is_same = || match (kind, &change.image_png) {
            ("text", _) => self.last == change.text,
            ("image", Some(png)) => {
                self.current.pixels == image_pixels(png) && self.knows_image(png)
            }
            _ => false,
        };
        if self.current.kind == kind && is_same() {
            return;
        }
        self.set_current(Current {
            kind,
            device: None,
            at: packet::now_secs(),
            pixels: change.image_png.as_deref().and_then(image_pixels),
            number: self.came,
        });
    }

    /// The clipboard has this text or image of a device now.
    pub fn is_from(&mut self, device: String, text: Option<String>, png: Option<&[u8]>) {
        self.came = self.came.wrapping_add(1);
        self.set_current(Current {
            kind: if text.is_some() { "text" } else { "image" },
            device: Some(device),
            at: packet::now_secs(),
            pixels: png.and_then(image_pixels),
            number: self.came,
        });
        // Something else may have been copied while it waited.
        if let Some(text) = text {
            self.set_last_text(text, Some(Instant::now()));
        } else {
            self.last_image = png.map(sha256);
            self.remote_image = self.current.pixels.map(|pixels| (pixels, Instant::now()));
        }
    }

    fn set_last_text(&mut self, text: String, from_device: Option<Instant>) {
        self.last = Some(text);
        self.is_secret = false;
        self.last_text_ms = self.last_change_ms;
        self.remote_text = from_device;
        self.last_image = None;
    }

    /// The start of the text that a device sent, while it is what was copied last. `may`: whether that
    /// device still has the right.
    pub fn text_from_device(&self, may: impl FnOnce(&str) -> bool) -> Option<String> {
        let is_it = self.current.kind == "text" && self.current.device.as_deref().is_some_and(may);
        let text = self.last.as_ref().filter(|_| is_it)?;
        Some(text.chars().take(MAX_SHOWN_CHARS).collect())
    }

    /// Whether a picture of a device is what was copied last. `may`: as for a text.
    fn has_picture_from_device(&self, may: impl FnOnce(&str) -> bool) -> bool {
        self.current.kind == "image" && self.current.device.as_deref().is_some_and(may)
    }

    pub fn current_json(&self) -> Value {
        let current = &self.current;
        let pixels = |at: usize| {
            let bytes = current.pixels?[at..at + 4].try_into().ok()?;
            Some(u32::from_be_bytes(bytes))
        };
        json!({
            "kind": current.kind,
            "device": current.device,
            "at": (current.at != 0).then_some(current.at),
            "width": pixels(0),
            "height": pixels(4),
            "number": current.number,
        })
    }

    pub fn set_send_concealed(&mut self, allowed: bool) {
        // Nobody knows any more whether the picture that waits for its turn is a concealed one.
        if self.send_concealed && !allowed {
            self.copied();
            self.forget_secret();
            self.forget_image(); // Its transfer ends, so it goes out when it is copied again.
        }
        self.send_concealed = allowed;
    }

    pub fn set_images(&mut self, enabled: bool) {
        // The same image goes out again after that.
        if enabled && !self.images {
            self.forget_image();
        }
        self.images = enabled;
    }

    /// The text before it does not become the newest.
    fn forget_image(&mut self) {
        if self.last_image.take().is_some() {
            self.last = None;
        }
    }

    fn forget_secret(&mut self) {
        if std::mem::take(&mut self.is_secret) {
            self.last = None;
        }
    }

    pub fn set_max_image_bytes(&mut self, max_bytes: usize) {
        self.max_image_bytes = max_bytes;
    }

    /// While it stays the same, nothing newer was copied, here or there.
    pub fn copies(&self) -> u32 {
        *self.copies.borrow()
    }

    fn copied(&self) {
        self.copies.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// Ends when something newer is copied, here or there.
    pub fn newer(&self) -> impl Future<Output = ()> + use<> {
        let mut copies = self.copies.subscribe();
        async move { drop(copies.changed().await) }
    }

    pub fn last_change_ms(&self) -> i64 {
        self.last_change_ms
    }

    /// Process a local clipboard change.
    ///
    /// Returns a `kdeconnect.clipboard` packet if the change should be broadcast
    /// to capable paired peers.
    pub fn on_local_change(&mut self, text: &str, concealed: bool, now_ms: i64) -> Option<Packet> {
        if !self.sync {
            return None;
        }
        if text.is_empty() {
            return None;
        }
        if text.len() > MAX_TEXT_BYTES {
            debug!(
                "clipboard: skipped {} bytes (over {MAX_TEXT_BYTES})",
                text.len()
            );
            return None;
        }
        // Our own text can be reported when the image after it is already here. Sent back, it would
        // replace that image over there.
        let came_just_now = self
            .remote_text
            .is_some_and(|at| at.elapsed() < SAVED_AGAIN);
        let is_known = self.last.as_deref() == Some(text);
        self.is_secret |= concealed && is_known;
        if is_known && (self.last_image.is_none() || came_just_now) {
            return None;
        }
        if concealed && !self.send_concealed {
            debug!("clipboard: skipped concealed item");
            return None;
        }
        self.last_change_ms = now_ms;
        self.set_last_text(text.to_owned(), None);
        self.is_secret = concealed;
        self.remote_image = None; // our own image is not reported after what is newer here
        self.copied();
        Some(Packet::clipboard(text))
    }

    /// Process a local clipboard PNG image.
    ///
    /// Returns a `kdeconnect.clipboard.file` packet and shared PNG bytes if the
    /// image should be offered to eligible paired peers.
    pub fn on_local_image(
        &mut self,
        png: &[u8],
        concealed: bool,
        now_ms: i64,
    ) -> Option<(Packet, Rc<[u8]>)> {
        if !self.sync || !self.images {
            return None;
        }
        if !is_png(png) {
            debug!(
                "clipboard: skipped non-PNG local image ({} bytes)",
                png.len()
            );
            return None;
        }
        if png.len() > self.max_image_bytes {
            debug!(
                "clipboard: skipped image {} bytes (over {})",
                png.len(),
                self.max_image_bytes
            );
            return None;
        }
        let hash = sha256(png);
        if self.last_image == Some(hash) {
            return None;
        }
        if concealed && !self.send_concealed {
            debug!("clipboard: skipped concealed image");
            return None;
        }
        if self.is_saved_again(png) {
            return None;
        }
        self.last_image = Some(hash);
        self.remote_text = None; // our own text is not reported after what is newer here
        self.copied();
        self.last_change_ms = now_ms;
        Some((
            Packet::clipboard_file(&image_filename(now_ms)),
            Rc::from(png),
        ))
    }

    /// A clipboard manager saved the received image again: same picture, other bytes.
    fn is_saved_again(&self, png: &[u8]) -> bool {
        self.remote_image.is_some_and(|(pixels, at)| {
            Some(pixels) == image_pixels(png) && at.elapsed() < SAVED_AGAIN
        })
    }

    fn knows_image(&self, png: &[u8]) -> bool {
        self.is_saved_again(png) || self.is_last_image(png)
    }

    pub fn is_last_image(&self, png: &[u8]) -> bool {
        self.last_image == Some(sha256(png))
    }

    /// Checks whether an incoming `kdeconnect.clipboard.file` packet should be fetched.
    ///
    /// Never logs the filename.
    pub fn should_fetch_image(&self, filename: &str) -> bool {
        if !self.sync || !self.images {
            debug!("clipboard: ignoring incoming file packet (images off)");
            return false;
        }
        if !is_png_filename(filename) {
            debug!("clipboard: ignored non-image clipboard file");
            return false;
        }
        true
    }

    /// Validates a fetched remote PNG payload and records its SHA-256 echo guard.
    pub fn on_remote_image(&mut self, bytes: Vec<u8>) -> Option<Vec<u8>> {
        if !self.sync || !self.images {
            return None;
        }
        if bytes.len() > self.max_image_bytes {
            debug!(
                "clipboard: ignored incoming image {} bytes (over {})",
                bytes.len(),
                self.max_image_bytes
            );
            return None;
        }
        if !is_png(&bytes) {
            debug!(
                "clipboard: ignored incoming payload without PNG signature ({} bytes)",
                bytes.len()
            );
            return None;
        }
        let hash = sha256(&bytes);
        if self.last_image == Some(hash) {
            return None;
        }
        self.last_image = Some(hash);
        self.copied();
        self.remote_image = image_pixels(&bytes).map(|pixels| (pixels, Instant::now()));
        Some(bytes)
    }

    /// Process an incoming `kdeconnect.clipboard` packet.
    ///
    /// Returns the text to place on the local clipboard if it should be applied.
    pub fn on_remote(&mut self, content: &str) -> Option<String> {
        if !self.sync {
            debug!("clipboard: ignoring incoming packet (sync off)");
            return None;
        }
        let content = one_letter_ends_a_line(content);
        self.copied(); // also a known text: it is newer than an image on its way
        if self.last.as_deref() == Some(&*content) && self.last_image.is_none() {
            return None;
        }
        self.set_last_text(content.to_string(), Some(Instant::now()));
        Some(content.into_owned())
    }

    /// Process an incoming `kdeconnect.clipboard.connect` packet.
    ///
    /// Ignored when `timestamp` is 0 or older than the last local change timestamp.
    pub fn on_remote_connect(&mut self, content: &str, timestamp: i64) -> Option<String> {
        if !self.sync {
            debug!("clipboard: ignoring incoming connect packet (sync off)");
            return None;
        }
        if timestamp <= 0 || timestamp < self.last_change_ms {
            debug!("clipboard: ignoring connect packet with stale or zero timestamp");
            return None;
        }
        // Weave 0.1.0 sends its last text at each new link, also after an image, and with its time.
        if self.last.as_deref() == Some(&*one_letter_ends_a_line(content)) {
            return None;
        }
        self.on_remote(content)
    }

    /// Packet to send to a single peer when its link becomes ready (or it pairs). After an
    /// image nothing for a device that takes images: the text is older, and could replace the image there.
    pub fn on_link(&self, takes_images: bool) -> Option<Packet> {
        if !self.sync || (takes_images && self.last_image.is_some()) {
            return None;
        }
        self.last
            .as_ref()
            .map(|text| Packet::clipboard_connect(text, self.last_text_ms))
    }
}

/// Another Windows computer may send two letters for the end of a line. What is copied here again has
/// one, and would go back as something new.
fn one_letter_ends_a_line(content: &str) -> Cow<'_, str> {
    match cfg!(windows) {
        true => content.replace("\r\n", "\n").into(),
        false => content.into(),
    }
}

/// When to look at the clipboard of a Mac, which does not say that something was copied.
#[cfg(any(target_os = "macos", test))]
#[derive(Default)]
struct Checks {
    driven: bool,
    /// The next check is soon: something has changed.
    soon: bool,
    last: Option<tokio::time::Instant>,
    /// Since when it has been changed but empty.
    empty_since: Option<tokio::time::Instant>,
}

#[cfg(any(target_os = "macos", test))]
impl Checks {
    /// Whoever drives this computer from another one copies here and pastes there a moment later. The
    /// next check is soon, also when the pointer has just gone back.
    fn set_driven(&mut self, driven: bool) {
        (self.driven, self.soon) = (driven, true);
    }

    /// Never more often than every 100 ms, however often the other computer comes and goes.
    async fn next(&mut self) {
        let wait = if self.driven || self.soon { 100 } else { 500 };
        if let Some(last) = self.last {
            tokio::time::sleep_until(last + Duration::from_millis(wait)).await;
        }
        self.soon = false;
        self.last = Some(tokio::time::Instant::now());
    }

    /// Whether the text may still come: some programs clear the clipboard first, and fill it a moment
    /// later. After 2 s it is just empty.
    fn may_fill(&mut self, is_empty: bool) -> bool {
        if !is_empty {
            self.empty_since = None;
            return false;
        }
        let since = *self
            .empty_since
            .get_or_insert_with(tokio::time::Instant::now);
        since.elapsed() < Duration::from_secs(2)
    }
}

/// Trait-free platform clipboard backend.
pub enum Backend {
    #[cfg(target_os = "linux")]
    X11(Box<x11::X11Backend>),
    #[cfg(target_os = "linux")]
    Wayland(Box<wayland::WaylandBackend>),
    #[cfg(target_os = "macos")]
    Macos(macos::MacosBackend),
    #[cfg(windows)]
    Windows(windows::WindowsBackend),
    None {
        reason: String,
        /// It comes when the display answers.
        #[cfg(target_os = "linux")]
        opening: Option<Boxed<Self>>,
    },
}

impl Backend {
    pub fn none(reason: impl Into<String>) -> Self {
        Self::None {
            reason: reason.into(),
            #[cfg(target_os = "linux")]
            opening: None,
        }
    }

    pub fn is_there_or_comes(&self) -> bool {
        match self {
            #[cfg(target_os = "linux")]
            Self::None { opening, .. } => opening.is_some(),
            #[cfg(not(target_os = "linux"))]
            Self::None { .. } => false,
            _ => true,
        }
    }

    /// Who does not wait to the end can go on later.
    #[cfg(target_os = "linux")]
    pub async fn opened(&mut self) {
        if let Self::None {
            opening: Some(opening),
            ..
        } = self
        {
            *self = opening.await;
        }
    }

    #[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
    pub fn open(image_cfg: SharedImageConfig, writes: Tasks) -> Self {
        // On Linux the tests take away the display. A Mac and Windows have only one clipboard, and it belongs
        // to whoever runs them.
        #[cfg(not(target_os = "linux"))]
        if deskweave_core::test_env::var("DESKWEAVE_TEST_NO_CLIPBOARD").is_some() {
            return Self::none("in a test");
        }

        #[cfg(target_os = "macos")]
        {
            match macos::MacosBackend::open(image_cfg) {
                Ok(b) => Self::Macos(b),
                Err(reason) => {
                    warn!("clipboard: backend unavailable: {reason}");
                    Self::none(reason)
                }
            }
        }

        #[cfg(target_os = "linux")]
        {
            let has_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
            if has_wayland {
                match wayland::WaylandBackend::open(Arc::clone(&image_cfg), writes) {
                    Ok(b) => return Self::Wayland(Box::new(b)),
                    Err(e) => {
                        debug!("clipboard: Wayland data-control unavailable ({e}); trying X11");
                    }
                }
            }

            let has_x11 = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
            if has_x11 {
                let opening = crate::task::boxed(async {
                    match x11::X11Backend::open(image_cfg).await {
                        Ok(b) => Self::X11(Box::new(b)),
                        Err(e) => {
                            let reason = format!("X11 clipboard unavailable: {e}");
                            warn!("clipboard: {reason}");
                            Self::none(reason)
                        }
                    }
                });
                return Self::None {
                    reason: "the X11 display has not answered yet".to_owned(),
                    opening: Some(opening),
                };
            }

            let reason = if has_wayland {
                "no clipboard protocol on this desktop and no X11 display".to_owned()
            } else {
                "no display".to_owned()
            };
            warn!("clipboard: {reason}");
            Self::none(reason)
        }

        #[cfg(windows)]
        Self::Windows(windows::WindowsBackend::open(image_cfg))
    }

    pub async fn close(self) {
        #[cfg(target_os = "linux")]
        if let Self::X11(backend) = self {
            backend.close().await;
        }
        #[cfg(windows)]
        if let Self::Windows(backend) = self {
            backend.close().await;
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            #[cfg(target_os = "linux")]
            Self::X11(_) => "x11",
            #[cfg(target_os = "linux")]
            Self::Wayland(b) => b.backend_name(),
            #[cfg(target_os = "macos")]
            Self::Macos(_) => "macos",
            #[cfg(windows)]
            Self::Windows(_) => "windows",
            Self::None { .. } => "none",
        }
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::None { reason, .. } => Some(reason.as_str()),
            _ => None,
        }
    }

    pub async fn next_change(&mut self) -> Change {
        match self {
            #[cfg(target_os = "linux")]
            Self::X11(b) => b.next_change().await,
            #[cfg(target_os = "linux")]
            Self::Wayland(b) => b.next_change().await,
            #[cfg(target_os = "macos")]
            Self::Macos(b) => b.next_change().await,
            #[cfg(windows)]
            Self::Windows(b) => b.next_change().await,
            Self::None { .. } => std::future::pending().await,
        }
    }

    /// The connection to the desktop is gone: nothing can be copied any more.
    pub fn has_ended(&self) -> bool {
        match self {
            #[cfg(target_os = "linux")]
            Self::X11(b) => b.closed,
            #[cfg(target_os = "linux")]
            Self::Wayland(b) => b.has_ended(),
            #[cfg(target_os = "macos")]
            Self::Macos(_) => false,
            #[cfg(windows)]
            Self::Windows(b) => b.has_ended,
            Self::None { .. } => false,
        }
    }

    pub fn set_text(&mut self, text: &str) {
        match self {
            #[cfg(target_os = "linux")]
            Self::X11(b) => b.set_text(text),
            #[cfg(target_os = "linux")]
            Self::Wayland(b) => b.set_text(text),
            #[cfg(target_os = "macos")]
            Self::Macos(b) => b.set_text(text),
            #[cfg(windows)]
            Self::Windows(b) => b.set_text(text),
            Self::None { .. } => {}
        }
    }

    pub fn set_image(&mut self, png: &Rc<Vec<u8>>) {
        match self {
            #[cfg(target_os = "linux")]
            Self::X11(b) => b.set_image(Rc::clone(png)),
            #[cfg(target_os = "linux")]
            Self::Wayland(b) => b.set_image(Rc::clone(png)),
            #[cfg(target_os = "macos")]
            Self::Macos(b) => b.set_image(png),
            #[cfg(windows)]
            Self::Windows(b) => b.set_image(png),
            Self::None { .. } => {}
        }
    }

    /// Reads what is there once more, because we do not keep the picture of a device ourselves. Whoever is given
    /// back gets it with the next change.
    pub fn read_again(&mut self, asked: Asked) -> Option<Asked> {
        match self {
            #[cfg(target_os = "linux")]
            Self::X11(b) => b.read_again().then_some(asked),
            // There we always have it, also when a clipboard manager has taken it over.
            #[cfg(target_os = "linux")]
            Self::Wayland(_) => None,
            #[cfg(target_os = "macos")]
            Self::Macos(b) => {
                if let Some(png) = b.read_again() {
                    let _ = asked.send(png);
                }
                None
            }
            #[cfg(windows)]
            Self::Windows(b) => {
                b.read_again();
                Some(asked)
            }
            Self::None { .. } => None,
        }
    }

    /// Windows sometimes does not tell of a copy. Whoever goes to another computer wants to paste it there.
    #[cfg(not(target_os = "macos"))]
    pub fn look_again(&self) {
        #[cfg(windows)]
        if let Self::Windows(backend) = self {
            backend.look_again();
        }
    }

    #[cfg(target_os = "macos")]
    pub fn reset_poll_interval(&mut self) {
        if let Self::Macos(b) = self {
            b.checks.soon = true;
        }
    }

    #[cfg(target_os = "macos")]
    pub fn set_driven(&mut self, driven: bool) {
        if let Self::Macos(b) = self {
            b.checks.set_driven(driven);
        }
    }
}

/// Returns whether a list of MIME types or pasteboard types indicates the KDE secret hint.
pub fn is_kde_password_hint_value(bytes: &[u8]) -> bool {
    let trimmed = std::str::from_utf8(bytes).map(str::trim).unwrap_or("");
    trimmed.eq_ignore_ascii_case("secret")
}

/// Helper used by backends to log packet sends without ever logging clipboard contents.
pub fn log_sent(byte_len: usize, peer_ids: &[String]) {
    for id in peer_ids {
        debug!("clipboard: sent {byte_len} bytes to {id}");
    }
}

/// Logs an outgoing clipboard image send without logging image bytes or filename.
pub fn log_sent_image(byte_len: usize, peer_ids: &[String]) {
    for id in peer_ids {
        debug!("clipboard: sent image {byte_len} bytes to {id}");
    }
}

/// Logs an incoming clipboard image without logging image bytes or filename.
pub fn log_received_image(byte_len: usize, peer_id: &str) {
    debug!("clipboard: received image {byte_len} bytes from {peer_id}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_sends_and_applies_nothing() {
        let mut s = Sync::new(false, false);
        assert!(s.on_local_change("hello", false, 1000).is_none());
        assert!(s.on_remote("hello").is_none());
        assert!(s.on_remote_connect("hello", 2000).is_none());
        assert!(s.on_link(true).is_none());
    }

    #[test]
    fn equal_to_last_is_not_sent() {
        let mut s = Sync::new(true, false);
        let first = s.on_local_change("hello", false, 1000);
        assert!(first.is_some());
        assert_eq!(first.expect("pkt").body_str("content"), Some("hello"));
        assert!(s.on_local_change("hello", false, 2000).is_none());
        assert!(s.on_local_change("world", false, 3000).is_some());
    }

    #[test]
    fn remote_write_does_not_echo_and_allows_repeat_after_other_copy() {
        let mut s = Sync::new(true, false);
        assert_eq!(s.on_remote("from-peer").as_deref(), Some("from-peer"));
        // Echo from writing "from-peer" to local clipboard is suppressed.
        assert!(s.on_local_change("from-peer", false, 1000).is_none());
        // Duplicate remote copy is also suppressed.
        assert!(s.on_remote("from-peer").is_none());

        // TwinDesk repeat rule: A sent, B received, A copied again -> A is sent again.
        assert!(s.on_local_change("A", false, 2000).is_some());
        assert_eq!(s.on_remote("B").as_deref(), Some("B"));
        assert!(s.on_local_change("A", false, 3000).is_some());
    }

    #[test]
    fn a_password_is_forgotten_when_it_may_not_go_any_more_and_when_it_is_cleared() {
        let off = |s: &mut Sync| s.set_send_concealed(false);
        let cleared = |s: &mut Sync| s.saw(&Change::empty());
        for end in [off, cleared] {
            for (copied, goes_later) in [
                (&[("password", true)][..], None),
                (&[("text", false)], Some("text")),
                (&[("password", true), ("text", false)], Some("text")),
                // The password manager copies what was a normal text until now.
                (&[("both", false), ("both", true)], None),
            ] {
                let mut s = Sync::new(true, true);
                for (text, concealed) in copied {
                    s.on_local_change(text, *concealed, 1);
                }
                assert!(s.on_link(false).is_some());
                end(&mut s);
                let later = s.on_link(false);
                let text = later.as_ref().and_then(|pkt| pkt.body_str("content"));
                assert_eq!(text, goes_later, "{copied:?}");
            }
        }
    }

    #[test]
    fn a_picture_that_was_cut_goes_out_when_it_is_copied_again() {
        let mut s = Sync::new_with_images(true, true, true, default_max_image_bytes());
        s.on_local_change("older", false, 1);
        assert!(s.on_local_image(PNG, false, 2).is_some());
        assert!(s.on_local_image(PNG, false, 3).is_none());
        s.set_send_concealed(false);
        assert!(s.on_link(true).is_none(), "the text is older");
        assert!(s.on_local_image(PNG, false, 4).is_some());
    }

    #[test]
    fn concealed_skipped_unless_allowed() {
        let mut s = Sync::new(true, false);
        assert!(s.on_local_change("s3cr3t", true, 1000).is_none());
        assert!(s.on_link(true).is_none());

        s.set_send_concealed(true);
        let pkt = s.on_local_change("s3cr3t", true, 2000);
        assert!(pkt.is_some());
        assert_eq!(pkt.expect("pkt").body_str("content"), Some("s3cr3t"));
    }

    #[test]
    fn size_cap_is_measured_in_utf8_bytes() {
        let mut s = Sync::new(true, false);
        let exact = "a".repeat(MAX_TEXT_BYTES);
        assert!(s.on_local_change(&exact, false, 1000).is_some());

        let over_one = "a".repeat(MAX_TEXT_BYTES + 1);
        assert!(s.on_local_change(&over_one, false, 2000).is_none());

        // Multi-byte UTF-8: 'é' is 2 bytes; 131_072 * 2 = 262_144 bytes (allowed).
        let exact_mb = "é".repeat(MAX_TEXT_BYTES / 2);
        assert_eq!(exact_mb.len(), MAX_TEXT_BYTES);
        assert!(s.on_local_change(&exact_mb, false, 3000).is_some());

        // 131_072 'é' + 'a' = 262_145 bytes (rejected even though chars < 262_144).
        let mut over_mb = "é".repeat(MAX_TEXT_BYTES / 2);
        over_mb.push('a');
        assert_eq!(over_mb.len(), MAX_TEXT_BYTES + 1);
        assert!(over_mb.chars().count() < MAX_TEXT_BYTES);
        assert!(s.on_local_change(&over_mb, false, 4000).is_none());
    }

    #[test]
    fn empty_text_is_not_sent() {
        let mut s = Sync::new(true, false);
        assert!(s.on_local_change("", false, 1000).is_none());
        assert!(s.on_link(true).is_none());
    }

    #[test]
    fn connect_packet_timestamp_rules() {
        let mut s = Sync::new(true, false);
        // Timestamp 0 is always ignored (KDE Connect rule).
        assert!(s.on_remote_connect("old", 0).is_none());
        assert!(s.on_remote_connect("neg", -5).is_none());

        assert!(s.on_local_change("mine", false, 5000).is_some());
        // Older than last local change is ignored.
        assert!(s.on_remote_connect("stale", 4999).is_none());
        // Equal or newer is accepted.
        assert_eq!(
            s.on_remote_connect("same-ms", 5000).as_deref(),
            Some("same-ms")
        );
        assert_eq!(s.on_remote_connect("newer", 6000).as_deref(), Some("newer"));
        // Echo from applying connect packet is suppressed.
        assert!(s.on_local_change("newer", false, 6001).is_none());
    }

    #[test]
    fn a_text_with_other_line_ends_is_the_same_on_windows() {
        let mut s = Sync::new(true, false);
        s.set_images(true);
        s.on_local_change("one\ntwo", false, 1000).expect("new");
        let (sent, at_a_link) = (
            s.on_remote("one\r\ntwo"),
            s.on_remote_connect("one\r\ntwo", 3000),
        );
        // Elsewhere it is another text, once.
        let expected = (!cfg!(windows)).then(|| "one\r\ntwo".to_owned());
        assert_eq!((sent, at_a_link), (expected, None));
        // An image was copied since: the old text at a new link stays old.
        s.on_local_image(PNG, false, 2000).expect("new");
        assert!(s.on_remote_connect("one\r\ntwo", 3000).is_none());
    }

    #[test]
    fn on_link_sends_connect_only_when_sync_on_and_last_set() {
        let mut s = Sync::new(false, false);
        assert!(s.on_link(true).is_none());

        s.set_sync(true);
        assert!(s.on_link(true).is_none());

        assert!(s.on_local_change("clip-text", false, 12345).is_some());
        let pkt = s.on_link(true).expect("connect packet");
        assert_eq!(pkt.packet_type, packet::TYPE_CLIPBOARD_CONNECT);
        assert_eq!(pkt.body_str("content"), Some("clip-text"));
        assert_eq!(pkt.body_i64("timestamp"), Some(12345));

        s.forget();
        assert!(s.on_link(true).is_none());
        assert!(s.on_local_change("clip-text", false, 12346).is_some());
        s.set_sync(false);
        assert!(s.on_link(true).is_none());
    }

    #[test]
    fn kde_password_hint_detection() {
        assert!(is_kde_password_hint_value(b"secret"));
        assert!(is_kde_password_hint_value(b"secret\n"));
        assert!(is_kde_password_hint_value(b"SECRET"));
        assert!(!is_kde_password_hint_value(b""));
        assert!(!is_kde_password_hint_value(b"public"));
        assert!(!is_kde_password_hint_value(&[0xff, 0xfe]));
    }

    #[test]
    fn png_signature_and_filename_checks() {
        let mut png = PNG_SIGNATURE.to_vec();
        png.push(0);
        assert!(is_png(&png));
        assert!(is_png(PNG_SIGNATURE));
        assert!(!is_png(&[0x89, 0x50, 0x4E, 0x47]));
        assert!(!is_png(&[0u8; 16]));

        assert!(is_png_filename("12345.png"));
        assert!(is_png_filename("12345.PNG"));
        assert!(is_png_filename("shot.PnG"));
        assert!(!is_png_filename("photo.jpg"));
        assert!(!is_png_filename("notes.txt"));
        assert!(!is_png_filename("png"));
        assert!(!is_png_filename("a.png.txt"));
        assert!(!is_png_filename(""));
    }

    #[test]
    fn images_off_and_sync_off_send_and_fetch_nothing() {
        let png = include_bytes!("../../tests/fixtures/tiny.png");
        let mut sync_on_imgs_off = Sync::new_with_images(true, false, false, 1024);
        assert!(sync_on_imgs_off.on_local_image(png, false, 1000).is_none());
        assert!(!sync_on_imgs_off.should_fetch_image("123.png"));
        assert!(sync_on_imgs_off.on_remote_image(png.to_vec()).is_none());

        let mut sync_off_imgs_on = Sync::new_with_images(false, false, true, 1024);
        assert!(sync_off_imgs_on.on_local_image(png, false, 1000).is_none());
        assert!(!sync_off_imgs_on.should_fetch_image("123.png"));
        assert!(sync_off_imgs_on.on_remote_image(png.to_vec()).is_none());
    }

    #[test]
    fn image_send_receive_loop_guard_size_and_concealed() {
        let png = include_bytes!("../../tests/fixtures/tiny.png");
        let mut s = Sync::new_with_images(true, false, true, png.len());

        // Non-PNG refused.
        assert!(s.on_local_image(b"not a png image", false, 1000).is_none());
        assert!(s.on_remote_image(b"not a png image".to_vec()).is_none());

        // Concealed skipped unless sendConcealed is on.
        assert!(s.on_local_image(png, true, 1000).is_none());

        // Valid image sent once with <ms>.png filename.
        let (pkt, bytes) = s
            .on_local_image(png, false, 1_700_000_000_123)
            .expect("send");
        assert_eq!(pkt.packet_type, packet::TYPE_CLIPBOARD_FILE);
        assert_eq!(pkt.body_str("filename"), Some("1700000000123.png"));
        assert_eq!(bytes.as_ref(), png);

        // Echo/duplicate blocked by SHA-256 guard.
        assert!(s.on_local_image(png, false, 2000).is_none());
        assert!(s.on_remote_image(png.to_vec()).is_none());

        // Another image passes, then the first image can be sent again.
        let mut other = png.to_vec();
        other.push(0x42);
        other[19] ^= 1; // another width
        s.set_max_image_bytes(other.len());
        let got = s.on_remote_image(other.clone()).expect("accept other");
        assert_eq!(got, other);
        // Echo of received image is suppressed.
        assert!(s.on_local_image(&other, false, 3000).is_none());
        // Original image differs now and is sent again.
        assert!(s.on_local_image(png, false, 4000).is_some());

        // A received image that a clipboard manager saves again is no new image.
        let mut again = other.clone();
        *again.last_mut().expect("bytes") = 0x43;
        assert!(s.on_remote_image(other.clone()).is_some());
        assert!(s.on_local_image(&again, false, 4000).is_none());
        s.remote_image = Some((
            image_pixels(&other).expect("size"),
            Instant::now().checked_sub(SAVED_AGAIN).expect("time"),
        ));
        assert!(s.on_local_image(&again, false, 4000).is_some());

        // Over limit refused.
        let mut too_big = png.to_vec();
        too_big.extend_from_slice(&[0u8; 16]);
        assert!(s.on_local_image(&too_big, false, 5000).is_none());
        assert!(s.on_remote_image(too_big).is_none());

        // Turning images off clears the image guard.
        s.set_images(false);
        s.set_images(true);
        assert!(s.on_local_image(png, false, 6000).is_some());

        // Non-PNG filenames are refused before fetching.
        assert!(s.should_fetch_image("123.png"));
        assert!(s.should_fetch_image("123.PNG"));
        assert!(!s.should_fetch_image("123.jpg"));
    }

    const PNG: &[u8] = include_bytes!("../../tests/fixtures/tiny.png");

    fn with_images() -> Sync {
        Sync::new_with_images(true, false, true, 1024)
    }

    #[test]
    fn the_same_again_after_something_else_is_sent() {
        let mut s = with_images();
        for ms in [1000, 3000, 5000] {
            assert!(s.on_local_change("same", false, ms).is_some(), "{ms}");
            assert!(s.on_local_change("same", false, ms).is_none(), "{ms}");
            assert!(s.on_local_image(PNG, false, ms + 1000).is_some(), "{ms}");
            assert!(s.on_local_image(PNG, false, ms + 1000).is_none(), "{ms}");
        }
        // An image that is not sent leaves the text with the others: too large, secret, none.
        assert!(s.on_local_change("same", false, 7000).is_some());
        s.set_max_image_bytes(PNG.len() - 1);
        assert!(s.on_local_image(PNG, false, 7000).is_none());
        s.set_max_image_bytes(PNG.len());
        assert!(s.on_local_image(PNG, true, 7000).is_none());
        assert!(s.on_local_image(b"no image", false, 7000).is_none());
        assert!(s.on_local_change("same", false, 7000).is_none());
    }

    #[test]
    fn the_same_again_after_something_else_is_taken_from_a_device() {
        let mut s = with_images();
        for _ in 0..3 {
            assert!(s.on_remote("same").is_some());
            let copies = s.copies();
            assert!(s.on_remote("same").is_none());
            assert_ne!(s.copies(), copies, "newer than an image on its way");
            assert!(s.on_remote_image(PNG.to_vec()).is_some());
            assert!(s.on_remote_image(PNG.to_vec()).is_none());
        }
        // One of the two came from here.
        assert!(
            s.on_local_change("same", false, 1000).is_none(),
            "just came"
        );
        assert!(s.on_local_change("mine", false, 1000).is_some());
        assert!(s.on_remote_image(PNG.to_vec()).is_some());
        assert!(s.on_remote("mine").is_some());
    }

    /// Else two computers could send it to each other for ever.
    #[test]
    fn what_a_device_sent_does_not_go_back_when_it_is_reported_late() {
        let mut s = with_images();
        let phone = || "phone".to_owned();
        s.on_remote("text").expect("new");
        s.is_from(phone(), Some("text".to_owned()), None);
        s.on_remote_image(PNG.to_vec()).expect("new");
        assert!(s.on_local_change("text", false, 1000).is_none());
        assert!(s.on_link(true).is_none(), "the image is still the newest");
        assert!(s.on_local_image(PNG, false, 1000).is_none());

        s.on_remote("text").expect("after the image");
        assert!(s.on_local_image(PNG, false, 1000).is_none());
        assert!(s.on_local_change("text", false, 1000).is_none());

        // Something is copied here just before the image is written, which a clipboard manager saves again.
        s.on_remote_image(PNG.to_vec()).expect("new");
        s.on_local_change("mine", false, 1000).expect("new");
        s.is_from(phone(), None, Some(PNG));
        let again = [PNG, b"again"].concat();
        assert!(s.on_local_image(&again, false, 1000).is_none());
        s.on_remote("text").expect("new");

        // Later somebody has copied it here.
        s.on_remote_image(PNG.to_vec()).expect("new");
        s.remote_text = Instant::now().checked_sub(SAVED_AGAIN);
        assert!(s.on_local_change("text", false, 2000).is_some());
        // And what was copied here has no such wait.
        assert!(s.on_remote_image(PNG.to_vec()).is_some());
        assert!(s.on_local_change("text", false, 3000).is_some());
    }

    /// What came from a device is the newest no more, so this is no late report.
    #[test]
    fn what_a_person_copies_here_after_another_copy_does_not_wait() {
        let mut s = with_images();
        s.on_remote("text").expect("new");
        s.on_local_image(PNG, false, 1000).expect("new");
        assert!(s.on_local_change("text", false, 1001).is_some());

        let theirs = [PNG, b"theirs"].concat();
        s.on_remote_image(theirs.clone()).expect("new");
        s.on_local_change("mine", false, 1002).expect("new");
        assert!(s.on_local_image(&theirs, false, 1003).is_some());
    }

    #[test]
    fn a_new_link_does_not_bring_the_text_before_an_image() {
        let mut s = with_images();
        s.on_local_change("text", false, 1000).expect("new");
        s.on_local_image(PNG, false, 2000).expect("new");
        assert!(s.on_link(true).is_none());
        // With its own time: a device without images may have copied something at 1500.
        let to_text_only = s.on_link(false).expect("sent");
        assert_eq!(to_text_only.body_i64("timestamp"), Some(1000));
        // Weave 0.1.0 sends the text all the same.
        assert!(s.on_remote_connect("text", 3000).is_none());
        assert!(s.on_link(true).is_none(), "the image is still the newest");
        assert!(s.on_remote_connect("another", 3000).is_some());
        assert_eq!(
            s.on_link(true).expect("sent").body_str("content"),
            Some("another")
        );

        // A device that takes no images has nothing newer than the text.
        s.on_remote_image(PNG.to_vec()).expect("new");
        let to_text_only = s.on_link(false).expect("sent");
        assert_eq!(to_text_only.body_str("content"), Some("another"));

        // Turning images off or on does not make the older text the newest.
        s.set_images(false);
        assert!(s.on_link(false).is_some(), "now nobody takes images");
        s.remote_text = None; // a while later
        assert!(s.on_local_change("another", false, 4000).is_some());
        assert!(s.on_local_change("another", false, 4000).is_none());
        s.set_images(true);
        assert!(s.on_link(true).is_some());
        s.on_remote_image(PNG.to_vec()).expect("new");
        s.set_images(true); // each change of the settings says it again
        assert!(s.on_remote_image(PNG.to_vec()).is_none());
        s.set_images(false);
        s.set_images(true);
        assert!(s.on_link(true).is_none());
    }

    /// Something is copied here between the arrival and the writing: what is written last counts.
    #[test]
    fn what_a_device_sent_is_the_last_once_it_is_written() {
        let mut s = with_images();
        s.on_remote("theirs").expect("new");
        s.on_local_image(PNG, false, 1000).expect("new");
        s.is_from("phone".to_owned(), Some("theirs".to_owned()), None);
        assert!(s.on_link(true).is_some());
        assert!(s.on_local_image(PNG, false, 2000).is_some());

        s.on_remote_image([PNG, b"theirs"].concat()).expect("new");
        s.on_local_change("mine", false, 3000).expect("new");
        s.is_from("phone".to_owned(), None, Some(&[PNG, b"theirs"].concat()));
        assert!(s.on_link(true).is_none());
        assert!(s.on_local_change("mine", false, 4000).is_some());
    }

    fn copied(text: &str) -> Change {
        Change {
            text: Some(text.to_owned()),
            ..Change::default()
        }
    }

    fn kind(sync: &Sync) -> (String, bool) {
        let current = sync.current_json();
        let kind = current["kind"].as_str().expect("a kind");
        (kind.to_owned(), current["device"] == "phone")
    }

    #[test]
    fn a_text_is_shown_only_while_it_is_the_last_and_came_from_a_device() {
        let png = [&PNG_SIGNATURE[..], &[0; 8], &[0, 0, 1, 0, 0, 0, 0, 9]].concat();
        let image = |concealed| Change {
            image_png: Some(png.clone()),
            concealed,
            ..Change::default()
        };
        let secret = Change {
            concealed: true,
            ..copied("secret")
        };
        let unknown = Change::default();
        let mut sync = Sync::new_with_images(true, true, true, 1000);
        assert_eq!(kind(&sync), ("none".to_owned(), false));
        let mut told = sync.changes.subscribe();
        for (change, expected) in [
            (secret.clone(), "hidden"),
            (image(true), "hidden"),
            (image(false), "image"),
            (unknown, "other"),
            (copied(&"x".repeat(MAX_TEXT_BYTES + 1)), "other"),
            (Change::empty(), "none"),
            (copied("other"), "text"),
        ] {
            let text = sync.on_remote("from the phone").unwrap_or_default();
            sync.is_from("phone".to_owned(), Some(text), None);
            assert_eq!(kind(&sync), ("text".to_owned(), true));
            assert_eq!(
                sync.text_from_device(|_| true).as_deref(),
                Some("from the phone")
            );
            assert_eq!(sync.text_from_device(|_| false), None, "it lost the right");
            told.mark_unchanged();
            sync.saw(&change);
            assert!(told.has_changed().expect("open"), "a window is told");
            // As the daemon does next: also a marked text is known then, and must not be shown.
            if let Some(text) = &change.text {
                sync.on_local_change(text, change.concealed, 1);
            }
            assert_eq!(kind(&sync), (expected.to_owned(), false));
            assert_eq!(sync.text_from_device(|_| true), None, "after {expected}");
            sync.last = None;
        }

        // What was copied here ends every note about an image that did not arrive.
        sync.note("phone", Some("it did not arrive".to_owned()));
        told.mark_unchanged();
        sync.forget_notes();
        assert!(sync.notes.is_empty() && told.has_changed().expect("open"));

        // The same again is no news: Wayland and clipboard managers report what we put there.
        sync.is_from("phone".to_owned(), Some("a".to_owned()), None);
        sync.saw(&copied("a"));
        assert_eq!(kind(&sync), ("text".to_owned(), true));
        sync.saw(&secret);
        sync.saw(&copied("a"));
        assert_eq!(kind(&sync), ("text".to_owned(), false), "copied here since");
        sync.on_remote_image(png.clone()).expect("new");
        sync.is_from("phone".to_owned(), None, Some(&png));
        assert_eq!(sync.text_from_device(|_| true), None, "not the text before");
        for bytes in [png.clone(), [&png[..], b"saved again"].concat()] {
            sync.saw(&Change {
                image_png: Some(bytes),
                ..Change::default()
            });
            assert_eq!(kind(&sync), ("image".to_owned(), true));
        }
        let current = sync.current_json();
        assert_eq!(
            (&current["width"], &current["height"]),
            (&json!(256), &json!(9))
        );

        // Something was copied while the text of a device waited for its turn.
        sync.on_remote("late").expect("new");
        sync.on_local_change("meanwhile", false, 2);
        sync.is_from("phone".to_owned(), Some("late".to_owned()), None);
        assert_eq!(sync.text_from_device(|_| true).as_deref(), Some("late"));
        sync.is_from("phone".to_owned(), Some("\u{e4}".repeat(600)), None);
        assert_eq!(sync.text_from_device(|_| true), Some("\u{e4}".repeat(500)));
        sync.set_sync(false);
        assert_eq!(kind(&sync), ("none".to_owned(), false));
        assert_eq!(sync.text_from_device(|_| true), None);
    }

    /// Issue 54. At rest nothing may run more often than every 500 ms.
    #[tokio::test(start_paused = true)]
    async fn a_mac_is_looked_at_more_often_while_it_is_driven() {
        let mut checks = Checks::default();
        let mut took = async |driven: Option<bool>| {
            let start = tokio::time::Instant::now();
            driven.into_iter().for_each(|on| checks.set_driven(on));
            checks.next().await;
            start.elapsed().as_millis()
        };
        assert_eq!(took(None).await, 0, "the first one is at once");
        assert_eq!(took(None).await, 500);
        // Also if another computer comes and goes all the time.
        assert_eq!(took(Some(true)).await, 100, "driven: soon");
        assert_eq!(took(None).await, 100);
        assert_eq!(took(Some(false)).await, 100, "back again: soon");
        assert_eq!(took(None).await, 500, "and then as before");
    }

    #[tokio::test(start_paused = true)]
    async fn a_cleared_clipboard_has_two_seconds_to_be_filled() {
        let mut checks = Checks::default();
        for _ in 0..2 {
            assert!(checks.may_fill(true));
            tokio::time::advance(Duration::from_millis(1900)).await;
            assert!(checks.may_fill(true));
            tokio::time::advance(Duration::from_millis(200)).await;
            assert!(!checks.may_fill(true), "it is just empty");
            assert!(!checks.may_fill(false), "the next one starts anew");
        }
    }
}
