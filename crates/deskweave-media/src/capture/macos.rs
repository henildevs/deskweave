// SPDX-License-Identifier: GPL-3.0-only

//! A display on macOS 13 and later, the main one first. ScreenCaptureKit makes a picture when something changed, and says where. It comes
//! through ordinary memory, with the pointer in it. The sign of macOS stays in the menu bar meanwhile: it says "this is
//! seen", too, and a person can stop it there.
//!
//! **macOS goes on filming behind the lock, and lets somebody begin there.** So nothing leaves here without a look at the
//! session ([`front`]). While nothing changes macOS says nothing at all after 10 to 20 s, so that look has a clock.
//!
//! **In the dark nobody can say whether it is locked.** macOS stops the capture when the display goes dark, and says
//! "locked" each time, also when no password will be wanted. So nothing leaves then, and when it is lit again the lock is
//! asked first ([`Hidden`]).
//!
//! **What macOS has stopped never begins anew by itself**, except after the dark. Else a Stop in its sign could be undone
//! here.

use std::ffi::{CStr, c_char, c_int};
use std::slice;
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use block2::{DynBlock, RcBlock};
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, Message, define_class, msg_send};
use objc2_core_foundation::{CFBoolean, CFDictionary, CFRetained, CFString, CFType, CGRect};
use objc2_core_graphics::{
    CGDirectDisplayID, CGDisplayCopyDisplayMode, CGDisplayIsAsleep, CGDisplayMode, CGMainDisplayID,
    CGPreflightScreenCaptureAccess, CGRectMakeWithDictionaryRepresentation,
    CGRequestScreenCaptureAccess, CGSessionCopyCurrentDictionary, kCGColorSpaceSRGB,
};
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetHeight, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress, kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSNumber, ns_string};
use objc2_screen_capture_kit::{
    SCContentFilter, SCContentSharingPicker, SCContentSharingPickerConfiguration,
    SCContentSharingPickerMode, SCContentSharingPickerObserver, SCFrameStatus, SCShareableContent,
    SCShareableContentStyle, SCStream, SCStreamConfiguration, SCStreamDelegate, SCStreamErrorCode,
    SCStreamFrameInfo, SCStreamFrameInfoDirtyRects, SCStreamFrameInfoScaleFactor,
    SCStreamFrameInfoStatus, SCStreamOutput, SCStreamOutputType,
};

pub use super::{Ask, End, News, NotOpen, Pointer, Told};
use super::{clock, in_order};
use crate::tiles::{Frame, Rect, fits};

/// One is read here, one waits, and macOS draws into the others.
const BUFFERS: isize = 4;
/// So many places are remembered while nobody fetches the picture.
const MANY: usize = 1000;
/// macOS always makes a first picture, also of a display on which nothing changes. Mostly it is there after 0.15 s, but while
/// macOS rearranges its displays it says nothing for up to 3 s. And one start in some thousand goes wrong: the picture comes
/// after 15 s or not at all. After so long it begins again, once. With more a Mac that is only slow would never get there.
const NO_FIRST: Duration = Duration::from_secs(5);
/// Until then the first picture of another display is there, and macOS knows whether that display has gone: on an Intel Mac it
/// needs up to 150 ms for it, and films it meanwhile without an error and without a picture.
const SOON: Duration = Duration::from_millis(500);
/// For an answer of macOS. The first one after a start takes a third of a second.
const ANSWER: Duration = Duration::from_secs(10);
/// Of a display that does not say its size. Its first picture does.
const UNKNOWN: (u16, u16) = (1920, 1080);
/// For the person in front of the chooser.
const CHOICE: Duration = Duration::from_secs(60);

/// While nothing changes macOS says nothing after 10 to 20 s, so somebody has to look at the lock.
const BEAT: Duration = Duration::from_millis(500);
/// macOS needs up to a millisecond to say whether it is locked, so with 60 pictures a second it is not asked for each of them.
const LOOK: Duration = Duration::from_millis(250);
/// macOS says "locked" up to 40 ms before a display goes dark, also when nobody will be asked for a password.
const GOES_DARK: Duration = Duration::from_millis(300);
/// And up to 0.15 s after it is lit again. If it still says so after this time, it is.
const IS_LIT: Duration = Duration::from_secs(2);

/// What the person at this Mac has in front.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Front {
    /// This desktop, unlocked and lit.
    Here,
    /// macOS says that it is locked.
    Locked,
    /// The display is switched off to save power. macOS says "locked" then in any case, so it cannot be known.
    Dark,
    /// Nobody is logged in at the screen, or another person, or this program was started without a screen.
    Away,
}

fn front() -> Front {
    // If macOS does not know it, this says yes, and nothing leaves.
    let is_dark = CGDisplayIsAsleep(CGMainDisplayID());
    let Some(session) = CGSessionCopyCurrentDictionary() else {
        return Front::Away;
    };
    // SAFETY: its keys are strings, and a value is only taken for what it says it is.
    let session: &CFDictionary<CFString, CFType> = unsafe { session.cast_unchecked() };
    let says = |key: &'static str| {
        let value = session.get(&CFString::from_static_str(key))?;
        value.downcast_ref::<CFBoolean>().map(CFBoolean::as_bool)
    };
    let locked = session.get(&CFString::from_static_str("CGSSessionScreenIsLocked"));
    if says("kCGSSessionOnConsoleKey") != Some(true) {
        Front::Away
    } else if is_dark {
        Front::Dark
    } else if is_locked(locked.as_deref()) {
        Front::Locked
    } else {
        Front::Here
    }
}

/// macOS says something only while it is locked. In a form that is not known it counts, too.
fn is_locked(said: Option<&CFType>) -> bool {
    said.is_some_and(|said| said.downcast_ref().is_none_or(CFBoolean::as_bool))
}

/// The desktop is dark, or macOS says that it is locked. As long as this is there, no picture leaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Hidden {
    was_dark: bool,
    /// Since when it is lit and locked.
    since: Instant,
}

impl Hidden {
    /// An error: it is locked for certain. `None`: nothing is hidden.
    fn next(before: Option<Self>, front: Front, now: Instant) -> Result<Option<Self>, End> {
        let is = match front {
            Front::Here => return Ok(None),
            Front::Away => return Err(End::Locked),
            Front::Dark => Self {
                was_dark: true,
                since: now,
            },
            Front::Locked => before.unwrap_or(Self {
                was_dark: false,
                since: now,
            }),
        };
        let limit = if is.was_dark { IS_LIT } else { GOES_DARK };
        if now.duration_since(is.since) > limit {
            return Err(End::Locked);
        }
        Ok(Some(is))
    }
}

/// How long this Mac has slept since it was started: one of the two clocks stands still meanwhile.
fn slept() -> Duration {
    let awake = clock(libc::CLOCK_UPTIME_RAW);
    clock(libc::CLOCK_MONOTONIC_RAW).saturating_sub(awake)
}

/// A picture in memory that we share with macOS. As long as it is held, macOS draws into others.
struct Picture {
    buffer: CFRetained<CVPixelBuffer>,
    width: u16,
    height: u16,
    /// In 120ths, as the parts want it.
    scale: u16,
}

// SAFETY: macOS hands it to a thread of its own, and we use it in only one at a time.
unsafe impl Send for Picture {}

/// While the processor reads there.
struct Shown(Picture);

impl Shown {
    fn new(picture: Picture) -> Result<Self, End> {
        // SAFETY: `drop` gives it back.
        let done = unsafe {
            CVPixelBufferLockBaseAddress(&picture.buffer, CVPixelBufferLockFlags::ReadOnly)
        };
        if done != 0 {
            return Err(End::Broken(format!("the picture cannot be read: {done}")));
        }
        Ok(Self(picture))
    }

    /// All rows of the picture, and how many bytes lie from one to the next.
    fn bytes(&self) -> (usize, &[u8]) {
        let Picture {
            buffer,
            width,
            height,
            ..
        } = &self.0;
        let start = CVPixelBufferGetBaseAddress(buffer)
            .cast::<u8>()
            .cast_const();
        let (stride, row) = (CVPixelBufferGetBytesPerRow(buffer), usize::from(*width) * 4);
        if start.is_null() || stride < row {
            return (0, &[]);
        }
        let length = stride * (usize::from(*height) - 1) + row;
        // SAFETY: the memory has this many rows, `stride` bytes apart, and nobody writes there as long as `self` holds it.
        (stride, unsafe { slice::from_raw_parts(start, length) })
    }
}

impl Drop for Shown {
    fn drop(&mut self) {
        // SAFETY: it is locked, in the same way, and whoever had the bytes borrowed `self`.
        unsafe { CVPixelBufferUnlockBaseAddress(&self.0.buffer, CVPixelBufferLockFlags::ReadOnly) };
    }
}

/// Which one it is. Nobody looks there.
type Address = usize;

fn address(stream: &SCStream) -> Address {
    std::ptr::from_ref(stream).addr()
}

#[derive(Debug, PartialEq)]
enum Need {
    Nothing,
    /// macOS has to begin again.
    Again,
    /// Nothing will come of this display any more.
    Over(End),
}

#[derive(Default)]
struct State {
    /// The newest picture that was not fetched yet, and what is different in it.
    newest: Option<Picture>,
    changes: Vec<Rect>,
    /// The size of the last one that came.
    came: (u16, u16),
    /// The one that macOS was asked for.
    asked: (u16, u16),
    /// Since when the first picture is awaited.
    awaited: Option<Instant>,
    /// It has begun again for that.
    tried: bool,
    /// The display was wished for, and nothing of it has come yet. If nothing will, another one is shown.
    is_wished: bool,
    /// Why nothing will, as macOS has said it.
    lost: Option<End>,
    /// The capture whose messages count.
    stream: Option<Address>,
    /// Something is new for who waits.
    woken: bool,
    /// Somebody wishes for another display.
    rung: bool,
    /// When it was seen last that it is not locked.
    looked: Option<Instant>,
    hidden: Option<Hidden>,
    /// It was dark, and no picture has come since then.
    is_dark: bool,
    /// It was hidden: macOS has to begin again, as the capture ends in the dark, or something was missed.
    again: bool,
    over: Option<End>,
}

impl State {
    /// Keeps where a new picture differs from the one before, until somebody fetches it. `None`: nobody knows.
    fn note(&mut self, size: (u16, u16), changes: Option<Vec<Rect>>) {
        let is_same = std::mem::replace(&mut self.came, size) == size;
        (self.awaited, self.tried, self.is_wished) = (None, false, false);
        self.changes.extend(changes.iter().flatten());
        // Nobody has fetched for long: comparing all is cheaper than a long list.
        if !is_same || changes.is_none() || self.changes.len() > MANY {
            self.changes = vec![Rect {
                x: 0,
                y: 0,
                width: size.0,
                height: size.1,
            }];
        }
    }

    /// It has begun. The first picture may have come already.
    fn awaits(&mut self, now: Instant) {
        self.awaited = (self.came == (0, 0)).then_some(now);
    }

    /// What has to be done for a picture.
    fn needs(&self, now: Instant, is_active: impl FnOnce() -> bool) -> Need {
        // It was hidden.
        if self.again {
            return Need::Again;
        }
        if let Some(end) = &self.lost {
            return Need::Over(end.clone());
        }
        let Some(since) = self.awaited else {
            return Need::Nothing;
        };
        let soon = if self.is_wished { SOON } else { NO_FIRST };
        if now >= since + soon && !is_active() {
            Need::Over(End::Gone)
        } else if now < since + NO_FIRST {
            Need::Nothing
        } else if self.tried {
            Need::Over(End::Broken("no picture comes".into()))
        } else {
            Need::Again
        }
    }

    /// Before it begins again.
    fn starts_over(&mut self) {
        self.tried = self.awaited.take().is_some() && !self.again;
        // The next picture is compared as a whole.
        (self.again, self.lost, self.came) = (false, None, (0, 0));
        // What the old one still says does not count any more.
        self.stream = None;
    }

    /// Another display is shown from now on: nothing of the one before counts.
    fn changes_to(&mut self, size: (u16, u16)) {
        self.starts_over();
        (self.tried, self.asked, self.newest) = (false, size, None);
        self.is_wished = true;
        self.changes.clear();
    }

    /// Whether the display has another size than the pictures that macOS was asked for.
    fn is_resized(&mut self, size: (u16, u16), now: Instant) -> bool {
        if size == self.asked {
            return false;
        }
        (self.asked, self.came) = (size, (0, 0));
        self.awaits(now);
        true
    }
}

/// What macOS says in threads of its own, for the thread that takes the pictures.
struct Shared {
    state: Mutex<State>,
    woke: Condvar,
    tell: Mutex<Box<dyn FnMut(Told) + Send>>,
    slept: Duration,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn tell(&self, what: Told) {
        (self.tell.lock().unwrap_or_else(PoisonError::into_inner))(what);
    }

    /// Only the first reason counts.
    fn end(&self, end: End) {
        let mut state = self.lock();
        if state.over.is_some() {
            return;
        }
        state.over = Some(end.clone());
        state.newest = None;
        state.woken = true;
        drop(state);
        self.woke.notify_all();
        self.tell(Told::Ended(end));
    }

    /// Nothing leaves without it, and nothing while it says `true`. What it finds is good for [`LOOK`].
    fn look(&self) -> Result<bool, End> {
        let looked = self.lock().looked;
        if self.has_slept() || looked.is_none_or(|at| at.elapsed() > LOOK) {
            return self.look_now();
        }
        self.is_hidden()
    }

    fn look_now(&self) -> Result<bool, End> {
        // Asked while nobody else can: an older "not locked" must not follow a newer "locked".
        let mut state = self.lock();
        let front = if self.has_slept() {
            Front::Away
        } else {
            front()
        };
        let now = Instant::now();
        let hidden = match Hidden::next(state.hidden, front, now) {
            Ok(hidden) => hidden,
            Err(end) => {
                drop(state);
                self.end(end);
                return self.is_hidden();
            }
        };
        let goes_dark = front == Front::Dark && !state.is_dark;
        if hidden.is_some() != state.hidden.is_some() || goes_dark {
            self.wake(&mut state);
        }
        state.hidden = hidden;
        state.is_dark |= goes_dark;
        if hidden.is_some() {
            (state.looked, state.newest, state.again) = (None, None, true);
        } else {
            state.looked = Some(now);
        }
        drop(state);
        self.is_hidden()
    }

    fn is_hidden(&self) -> Result<bool, End> {
        let state = self.lock();
        match &state.over {
            Some(end) => Err(end.clone()),
            None => Ok(state.hidden.is_some()),
        }
    }

    fn has_slept(&self) -> bool {
        // The two clocks are not read in the same moment.
        slept().saturating_sub(self.slept) > Duration::from_millis(500)
    }

    fn failed(&self, stream: &SCStream, error: &NSError) {
        let end = why(error);
        // If it is locked, that is the reason. A Stop of the person counts for all of it, also for one that was before.
        if self.look_now().is_err() || end != End::Stopped && !self.is_ours(stream) {
            return;
        }
        // A display that goes dark is gone for macOS, too. `news` begins again when it is lit.
        if end != End::Gone || !self.lock().again {
            self.ends_with(end);
        }
    }

    /// The capture is over, and with it all, unless another display can be shown.
    fn ends_with(&self, end: End) {
        let mut state = self.lock();
        // Of a display that has just gone macOS also says other things.
        if state.is_wished && matches!(end, End::Gone | End::Broken(_)) {
            state.lost = Some(end);
            return self.wake(&mut state);
        }
        drop(state);
        self.end(end);
    }

    /// Not one that was before.
    fn is_ours(&self, stream: &SCStream) -> bool {
        self.lock().stream == Some(address(stream))
    }

    /// Takes the picture in it, if there is one. `Some`: macOS has to make them in this size from now on.
    fn take(&self, stream: &SCStream, sample: &CMSampleBuffer) -> Option<(u16, u16)> {
        if self.look().ok()? {
            return None;
        }
        let mut state = self.lock();
        // It waits for a new beginning, or this is of one that was before: asked here, as another display can be chosen until now.
        if state.again || state.stream != Some(address(stream)) {
            return None;
        }
        let info = Info::of(sample)?;
        if info.status() != Some(SCFrameStatus::Complete) {
            return None;
        }
        // SAFETY: it only looks into the sample.
        let buffer = unsafe { sample.image_buffer() }?;
        let is = (
            CVPixelBufferGetWidth(&buffer),
            CVPixelBufferGetHeight(&buffer),
        );
        let (display, scale) = info.display().unwrap_or((is, 1.0));
        let Some(size) = ours(display) else {
            drop(state);
            self.end(End::Broken(format!("a display of {display:?}")));
            return None;
        };
        if state.is_resized(size, Instant::now()) {
            // macOS squeezes it into the old one.
            return Some(size);
        }
        // One in the old size, which was on its way.
        let (width, height) = ours(is).filter(|is| *is == size)?;
        state.note(size, info.changes(size));
        state.newest = Some(Picture {
            buffer,
            width,
            height,
            scale: (scale * 120.0) as u16,
        });
        state.is_dark = false;
        self.wake(&mut state);
        None
    }

    fn wake(&self, state: &mut State) {
        state.woken = true;
        self.woke.notify_all();
    }
}

/// The size, if we can send a picture of it.
fn ours((width, height): (usize, usize)) -> Option<(u16, u16)> {
    let (width, height) = (u16::try_from(width).ok()?, u16::try_from(height).ok()?);
    fits(width.into(), height.into()).then_some((width, height))
}

/// The part of a length that lies between 0 and `all`, in whole pixels.
fn inside(start: f64, length: f64, all: u16) -> Option<(u16, u16)> {
    let end = (start + length).ceil().clamp(0.0, all.into()) as u16;
    let start = start.floor().clamp(0.0, all.into()) as u16;
    (start < end).then(|| (start, end - start))
}

/// What macOS says about a picture.
struct Info(Retained<NSDictionary<SCStreamFrameInfo, AnyObject>>);

impl Info {
    fn of(sample: &CMSampleBuffer) -> Option<Self> {
        // SAFETY: it only looks into the sample, and ScreenCaptureKit puts one such list there for each picture.
        let all = unsafe { sample.sample_attachments_array(false)? };
        // SAFETY: the two kinds of lists are the same thing.
        let all: &NSArray<NSDictionary<SCStreamFrameInfo, AnyObject>> =
            unsafe { CFRetained::as_ptr(&all).cast().as_ref() };
        all.firstObject().map(Self)
    }

    fn number(&self, key: &SCStreamFrameInfo) -> Option<Retained<NSNumber>> {
        self.0.objectForKey(key)?.downcast().ok()
    }

    /// `Complete`: there is a new picture.
    fn status(&self) -> Option<SCFrameStatus> {
        // SAFETY: a name that is there since macOS 12.3.
        let status = self.number(unsafe { SCStreamFrameInfoStatus })?;
        Some(SCFrameStatus(status.as_isize()))
    }

    /// The size of the display in pixels, whatever the picture has, and how many of them are one point.
    fn display(&self) -> Option<((usize, usize), f64)> {
        // SAFETY: a name that is there since macOS 12.3.
        let scale = self
            .number(unsafe { SCStreamFrameInfoScaleFactor })?
            .as_f64();
        // `SCStreamFrameInfoScreenRect` by its text: macOS 13.0 does not have the name, and would not start this program then.
        let area = area(
            &*self
                .0
                .objectForKey(ns_string!("SCStreamUpdateFrameScreenRect"))?,
        )?;
        let pixels = |points: f64| (points * scale).round() as usize;
        Some(((pixels(area.size.width), pixels(area.size.height)), scale))
    }

    /// Where it differs from the picture before. `None`: nobody knows.
    fn changes(&self, (width, height): (u16, u16)) -> Option<Vec<Rect>> {
        // SAFETY: a name that is there since macOS 12.3.
        let parts = self
            .0
            .objectForKey(unsafe { SCStreamFrameInfoDirtyRects })?;
        let parts = parts.downcast::<NSArray>().ok()?;
        let mut all = Vec::new();
        for part in parts.iter() {
            let part = area(&part)?;
            let across = inside(part.origin.x, part.size.width, width);
            let down = inside(part.origin.y, part.size.height, height);
            if let (Some((x, width)), Some((y, height))) = (across, down) {
                all.push(Rect {
                    x,
                    y,
                    width,
                    height,
                });
            }
        }
        // A new picture without a change: better compare than believe.
        (!all.is_empty()).then_some(all)
    }
}

/// macOS writes a rectangle as a small dictionary.
fn area(is: &AnyObject) -> Option<CGRect> {
    let is = is.downcast_ref::<NSDictionary>()?;
    let mut area = CGRect::default();
    // SAFETY: the two kinds of dictionaries are the same thing, and it only writes the rectangle.
    let done = unsafe {
        let is: &CFDictionary = &*std::ptr::from_ref(is).cast();
        CGRectMakeWithDictionaryRepresentation(Some(is), &raw mut area)
    };
    done.then_some(area)
}

fn why(error: &NSError) -> End {
    match SCStreamErrorCode(error.code()) {
        SCStreamErrorCode::UserStopped => End::Stopped,
        SCStreamErrorCode::UserDeclined => End::Forbidden,
        SCStreamErrorCode::NoCaptureSource | SCStreamErrorCode::NoDisplayList => End::Gone,
        _ => End::Broken(text(error)),
    }
}

fn text(error: &NSError) -> String {
    format!("{} ({})", error.localizedDescription(), error.code())
}

define_class!(
    // SAFETY: NSObject asks nothing of who comes after it, and this has no `Drop`.
    #[unsafe(super(NSObject))]
    #[ivars = Arc<Shared>]
    struct Hears;

    unsafe impl NSObjectProtocol for Hears {}

    unsafe impl SCStreamOutput for Hears {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn came(&self, stream: &SCStream, sample: &CMSampleBuffer, _: SCStreamOutputType) {
            let Some(size) = self.ivars().take(stream, sample) else {
                return;
            };
            let (shared, of) = (self.ivars().clone(), Handed(stream.retain()));
            let done = RcBlock::new(move |error: *mut NSError| {
                // SAFETY: it is there or null, as long as the call lasts.
                if let Some(error) = unsafe { error.as_ref() } {
                    shared.failed(&of.0, error);
                }
            });
            // SAFETY: macOS copies both.
            unsafe {
                stream.updateConfiguration_completionHandler(&configuration(size), Some(&done));
            }
        }
    }

    unsafe impl SCStreamDelegate for Hears {
        #[unsafe(method(stream:didStopWithError:))]
        fn stopped(&self, stream: &SCStream, error: &NSError) {
            self.ivars().failed(stream, error);
        }
    }
);

impl Hears {
    fn new(shared: Arc<Shared>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(shared);
        // SAFETY: the `init` of NSObject.
        unsafe { msg_send![super(this), init] }
    }
}

fn configuration((width, height): (u16, u16)) -> Retained<SCStreamConfiguration> {
    // SAFETY: plain values, all of them there since macOS 12.3.
    unsafe {
        let is = SCStreamConfiguration::new();
        is.setWidth(width.into());
        is.setHeight(height.into());
        is.setPixelFormat(kCVPixelFormatType_32BGRA);
        // The numbers that a page or a program meant, and not those that this display needs for them. On a display with
        // another profile than sRGB each colour is then right to one or two steps of 256. Without it a red button of a
        // modern Mac would look dull on the other computer.
        is.setColorSpaceName(kCGColorSpaceSRGB);
        is.setShowsCursor(true);
        is.setMinimumFrameInterval(CMTime::new(1, 60));
        is.setQueueDepth(BUFFERS);
        is
    }
}

/// Something of macOS that may go to another thread, as Apple says of all of ScreenCaptureKit.
struct Handed<T>(T);
// SAFETY: see above.
unsafe impl<T> Send for Handed<T> {}

fn why_not(error: &NSError) -> NotOpen {
    match SCStreamErrorCode(error.code()) {
        SCStreamErrorCode::UserDeclined | SCStreamErrorCode::UserStopped => NotOpen::SaidNo,
        _ => NotOpen::NotThere(text(error)),
    }
}

const SILENT: &str = "macOS does not answer";

/// Asks for the list of displays. `then` is called in another thread.
fn displays(then: impl Fn(Result<Handed<Retained<SCShareableContent>>, NotOpen>) + 'static) {
    let block = RcBlock::new(move |is: *mut SCShareableContent, error: *mut NSError| {
        // SAFETY: each is there or null, as long as the call lasts.
        let (is, error) = unsafe { (Retained::retain(is), error.as_ref()) };
        then(match (is, error) {
            (_, Some(error)) => Err(why_not(error)),
            (Some(is), None) => Ok(Handed(is)),
            (None, None) => Err(NotOpen::NotThere("no list of displays".into())),
        });
    });
    // SAFETY: macOS copies the block.
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&block) };
}

/// Whether there is still something to film. Of one that has gone an Apple silicon Mac says -1, and the binding makes a yes of
/// all that is not 0.
fn is_active(display: CGDirectDisplayID) -> bool {
    unsafe extern "C" {
        safe fn CGDisplayIsActive(display: CGDirectDisplayID) -> i32;
    }
    CGDisplayIsActive(display) == 1
}

/// The size of a display in pixels, if we can send a picture of it.
fn size(display: CGDirectDisplayID) -> Option<(u16, u16)> {
    let mode = CGDisplayCopyDisplayMode(display)?;
    let mode = Some(&*mode);
    ours((
        CGDisplayMode::pixel_width(mode),
        CGDisplayMode::pixel_height(mode),
    ))
}

/// What can be filmed.
struct Display {
    /// macOS's own number.
    number: CGDirectDisplayID,
    /// The whole of it. Also when it begins again it is this and nothing else.
    filter: Retained<SCContentFilter>,
    /// Nothing came of it since the last wish, so it is not its turn again.
    is_lost: bool,
}

impl Display {
    fn new(number: CGDirectDisplayID, filter: Retained<SCContentFilter>) -> Self {
        Self {
            number,
            filter,
            is_lost: false,
        }
    }
}

/// All displays as somebody can choose them, and which one is the main one. It needs the permission "Screen & System Audio
/// Recording".
fn all_displays() -> Result<(Vec<Display>, usize), NotOpen> {
    // The second call lets macOS say it to the person, and answers without waiting for them.
    if !CGPreflightScreenCaptureAccess() && !CGRequestScreenCaptureAccess() {
        return Err(NotOpen::SaidNo);
    }
    let (tell, told) = channel::<Result<Handed<_>, _>>();
    displays(move |all| {
        let _ = tell.send(all);
    });
    let silent = |_| NotOpen::NotThere(SILENT.into());
    let Handed(all) = told.recv_timeout(ANSWER).map_err(silent)??;
    let main = CGMainDisplayID();
    // SAFETY: plain calls.
    let all = unsafe { all.displays() };
    let (mut places, mut filters) = (Vec::new(), Vec::new());
    for display in &all {
        // SAFETY: plain calls.
        let (number, area, filter) = unsafe {
            let filter = SCContentFilter::initWithDisplay_excludingWindows(
                SCContentFilter::alloc(),
                &display,
                &NSArray::new(),
            );
            (display.displayID(), display.frame(), filter)
        };
        // Of a new one macOS may not know the size yet. The first picture says it.
        let fits = || size(number).is_some() || CGDisplayCopyDisplayMode(number).is_none();
        if number == main || fits() {
            let CGRect { origin, size } = area;
            let place = [origin.x, origin.y, size.width, size.height].map(|is| is as i32);
            places.push((place.into(), number));
            filters.push(Display::new(number, filter));
        }
    }
    let mut screens = Vec::new();
    for number in in_order(&places, main) {
        let at = filters.iter().position(|one| one.number == number);
        screens.extend(at.map(|at| filters.swap_remove(at)));
    }
    let shown = screens.iter().position(|one| one.number == main);
    let shown = shown.ok_or(NotOpen::NotThere("no display".into()))?;
    Ok((screens, shown))
}

type Choice = Result<Handed<Retained<SCContentFilter>>, NotOpen>;

define_class!(
    // SAFETY: NSObject asks nothing of who comes after it, and this has no `Drop`.
    #[unsafe(super(NSObject))]
    #[ivars = Sender<Choice>]
    struct Chosen;

    unsafe impl NSObjectProtocol for Chosen {}

    unsafe impl SCContentSharingPickerObserver for Chosen {
        #[unsafe(method(contentSharingPicker:didCancelForStream:))]
        fn cancelled(&self, _: &SCContentSharingPicker, _: Option<&SCStream>) {
            self.say(Err(NotOpen::SaidNo));
        }

        #[unsafe(method(contentSharingPicker:didUpdateWithFilter:forStream:))]
        fn chosen(&self, _: &SCContentSharingPicker, is: &SCContentFilter, _: Option<&SCStream>) {
            self.say(Ok(Handed(is.retain())));
        }

        #[unsafe(method(contentSharingPickerStartDidFailWithError:))]
        fn failed(&self, error: &NSError) {
            self.say(Err(why_not(error)));
        }
    }
);

impl Chosen {
    fn say(&self, choice: Choice) {
        // Nobody listens any more after the first answer.
        let _ = self.ivars().send(choice);
    }
}

/// The chooser of macOS 14 and later. Only what a person takes there is shown, and it needs no permission.
struct Chooser {
    is: Retained<SCContentSharingPicker>,
    chosen: Retained<Chosen>,
}

impl Chooser {
    /// Waits for the person. A lock ends the question.
    fn ask() -> Result<(Self, Retained<SCContentFilter>), NotOpen> {
        let (tell, told) = channel();
        let chosen = Chosen::alloc().set_ivars(tell);
        // SAFETY: the `init` of NSObject, and then plain calls. macOS copies the settings, and `drop` takes `chosen` away.
        let this = unsafe {
            let this = Self {
                is: SCContentSharingPicker::sharedPicker(),
                chosen: msg_send![super(chosen), init],
            };
            let how = SCContentSharingPickerConfiguration::new();
            how.setAllowedPickerModes(SCContentSharingPickerMode::SingleDisplay);
            how.setAllowsChangingSelectedContent(false);
            this.is.setDefaultConfiguration(&how);
            // Not earlier: then macOS says nothing to it.
            this.is.addObserver(ProtocolObject::from_ref(&*this.chosen));
            this.is.setActive(true);
            this.is
                .presentPickerUsingContentStyle(SCShareableContentStyle::Display);
            this
        };
        let begin = Instant::now();
        loop {
            // Now and then a look at the lock, as long as the question is there.
            match told.recv_timeout(BEAT) {
                Ok(choice) => return choice.map(|Handed(filter)| (this, filter)),
                Err(RecvTimeoutError::Timeout) if front() != Front::Here => {
                    return Err(NotOpen::Locked);
                }
                Err(RecvTimeoutError::Timeout) if begin.elapsed() < CHOICE => {}
                Err(_) => return Err(NotOpen::SaidNo),
            }
        }
    }
}

impl Drop for Chooser {
    fn drop(&mut self) {
        // SAFETY: plain calls.
        unsafe {
            self.is
                .removeObserver(ProtocolObject::from_ref(&*self.chosen));
            self.is.setActive(false);
        }
    }
}

unsafe extern "C" {
    fn notify_register_dispatch(
        name: *const c_char,
        token: *mut c_int,
        queue: &DispatchQueue,
        then: &DynBlock<dyn Fn(c_int)>,
    ) -> u32;
    fn notify_cancel(token: c_int) -> u32;
}

/// Hears something that macOS tells every program, until it is dropped.
struct Ear(c_int);

impl Ear {
    fn new(name: &CStr, queue: &DispatchQueue, then: impl Fn() + 'static) -> Option<Self> {
        let (mut token, then) = (0, RcBlock::new(move |_: c_int| then()));
        // SAFETY: the types are those of `notify.h`. macOS copies the name and the block, and keeps the queue.
        let failed =
            unsafe { notify_register_dispatch(name.as_ptr(), &raw mut token, queue, &then) };
        (failed == 0).then_some(Self(token))
    }
}

impl Drop for Ear {
    fn drop(&mut self) {
        // SAFETY: it is ours, and nobody cancelled it before.
        unsafe { notify_cancel(self.0) };
    }
}

/// Starts to film, and waits until macOS says that it does.
fn begin(
    filter: &SCContentFilter,
    hears: &Retained<Hears>,
    queue: &DispatchQueue,
) -> Result<Retained<SCStream>, End> {
    let size = hears.ivars().lock().asked;
    let (tell, told) = channel();
    let started = RcBlock::new(move |error: *mut NSError| {
        // SAFETY: it is there or null, as long as the call lasts.
        let error = unsafe { error.as_ref() };
        let _ = tell.send(error.map_or(Ok(()), |error| Err(why(error))));
    });
    // SAFETY: the calls take what the ones before them gave, and macOS keeps the queue.
    let stream = unsafe {
        let stream = SCStream::initWithFilter_configuration_delegate(
            SCStream::alloc(),
            filter,
            &configuration(size),
            Some(ProtocolObject::from_ref(&**hears)),
        );
        stream
            .addStreamOutput_type_sampleHandlerQueue_error(
                ProtocolObject::from_ref(&**hears),
                SCStreamOutputType::Screen,
                Some(queue),
            )
            .map_err(|error| why(&error))?;
        hears.ivars().lock().stream = Some(address(&stream));
        stream.startCaptureWithCompletionHandler(Some(&started));
        stream
    };
    let silent = |_| End::Broken(SILENT.into());
    told.recv_timeout(ANSWER).map_err(silent)??;
    Ok(stream)
}

/// Ends it when the permission is taken away: macOS lets a capture that runs go on then.
fn permission(shared: &Arc<Shared>, queue: &DispatchQueue) -> Result<Ear, NotOpen> {
    let shared = shared.clone();
    Ear::new(c"com.apple.tcc.access.changed", queue, move || {
        let shared = shared.clone();
        // Only a new question gets a new answer.
        displays(move |all| {
            if matches!(all, Err(NotOpen::SaidNo)) {
                shared.end(End::Forbidden);
            }
        });
    })
    .ok_or_else(|| NotOpen::NotThere("macOS does not tell of permissions".into()))
}

pub struct Mac {
    stream: Retained<SCStream>,
    /// Only these, and the one that is shown. If a person has picked one, there is only that.
    screens: Vec<Display>,
    at: usize,
    /// macOS does not hold it.
    hears: Retained<Hears>,
    queue: DispatchRetained<DispatchQueue>,
    _ear: Option<Ear>,
    _chooser: Option<Chooser>,
    shared: Arc<Shared>,
    shown: Option<Shown>,
    handed_out: Vec<Rect>,
}

impl Mac {
    /// Waits as long as the person takes to answer, where macOS asks.
    pub fn open(mut ask: Ask) -> Result<Self, NotOpen> {
        // Also in the dark: nobody can say then whether it is locked.
        if front() != Front::Here {
            return Err(NotOpen::Locked);
        }
        // macOS 13 has no chooser.
        if ask.always || AnyClass::get(c"SCContentSharingPicker").is_none() {
            return Self::of(all_displays()?, None, ask.tell);
        }
        (ask.tell)(Told::Asks(true));
        let chosen = Chooser::ask();
        (ask.tell)(Told::Asks(false));
        let (chooser, filter) = chosen?;
        // If it is not the main one, the first picture says how large it is.
        let number = CGMainDisplayID();
        let only = vec![Display::new(number, filter)];
        Self::of((only, 0), Some(chooser), ask.tell)
    }

    fn of(
        (screens, at): (Vec<Display>, usize),
        chooser: Option<Chooser>,
        tell: Box<dyn FnMut(Told) + Send>,
    ) -> Result<Self, NotOpen> {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                asked: size(screens[at].number).unwrap_or(UNKNOWN),
                ..State::default()
            }),
            woke: Condvar::new(),
            tell: Mutex::new(tell),
            slept: slept(),
        });
        let hears = Hears::new(shared.clone());
        let queue = DispatchQueue::new("screen", None);
        let not_open = |end| match end {
            End::Locked => NotOpen::Locked,
            End::Stopped | End::Forbidden => NotOpen::SaidNo,
            end => NotOpen::NotThere(format!("{end:?}")),
        };
        // What the person chose needs no permission. With one nothing begins that could not hear of its end.
        let ear = match chooser {
            None => Some(permission(&shared, &queue)?),
            Some(_) => None,
        };
        let stream = begin(&screens[at].filter, &hears, &queue).map_err(not_open)?;
        shared.lock().awaits(Instant::now());
        let mac = Self {
            stream,
            _ear: ear,
            _chooser: chooser,
            screens,
            at,
            hears,
            queue,
            shared,
            shown: None,
            handed_out: Vec::new(),
        };
        // It may have been locked meanwhile.
        match mac.shared.look_now().map_err(not_open)? {
            false => Ok(mac),
            true => Err(NotOpen::Locked),
        }
    }

    /// Which one is shown, and how many there are, both from 1.
    pub fn screens(&self) -> (u8, u8) {
        (self.at as u8 + 1, self.screens.len() as u8)
    }

    /// Shows this one from now on, or the next one that can be shown. If there is none, the old one begins anew. `false`: it
    /// just stays, also in the dark, when macOS films none.
    pub fn choose(&mut self, number: u8) -> Result<bool, End> {
        let first = usize::from(number).wrapping_sub(1);
        if first >= self.screens.len() || self.shared.look()? {
            return Ok(false);
        }
        for one in &mut self.screens {
            one.is_lost = false;
        }
        if self.show_from(first)? {
            return Ok(true);
        }
        let is_over = !self.shared.is_ours(&self.stream);
        if is_over {
            let size = size(self.screens[self.at].number).unwrap_or(UNKNOWN);
            self.shared.lock().changes_to(size);
            self.begin_again()?;
        }
        Ok(is_over)
    }

    /// Shows the first one from there on that can be shown, until it is the turn of the one that is shown already.
    fn show_from(&mut self, first: usize) -> Result<bool, End> {
        let all = self.screens.len();
        for at in (first..first + all).map(|at| at % all) {
            if at == self.at {
                break;
            }
            let Display {
                number,
                filter,
                is_lost,
            } = &self.screens[at];
            if *is_lost || !is_active(*number) {
                continue;
            }
            let size = size(*number).unwrap_or(UNKNOWN);
            self.shared.lock().changes_to(size);
            // The old one ends after the new one has begun, so the sign of macOS stays.
            match begin(filter, &self.hears, &self.queue) {
                Ok(stream) => {
                    let old = std::mem::replace(&mut self.stream, stream);
                    // SAFETY: a plain call.
                    unsafe { old.stopCaptureWithCompletionHandler(None) };
                    self.at = at;
                    self.shared.lock().awaits(Instant::now());
                    return Ok(true);
                }
                Err(end @ (End::Stopped | End::Forbidden)) => {
                    self.shared.end(end.clone());
                    return Err(end);
                }
                Err(_) => {}
            }
        }
        Ok(false)
    }

    /// Ends a `wait`, from any thread. [`Self::was_rung`] then says so once.
    pub fn bell(&self) -> Box<dyn Fn() + Send> {
        let shared = self.shared.clone();
        Box::new(move || {
            let mut state = shared.lock();
            state.rung = true;
            shared.wake(&mut state);
        })
    }

    pub fn was_rung(&self) -> bool {
        std::mem::take(&mut self.shared.lock().rung)
    }

    /// macOS makes the pictures by itself, so there is nothing to ask for.
    pub fn want_picture(&mut self) {}

    /// Waits until `news` may have something to say, at most so long. `news` is the last call before it.
    pub fn wait(&self, limit: Option<Duration>) {
        let limit = limit.unwrap_or(Duration::MAX);
        let (waiting, state) = (|state: &mut State| !state.woken, self.shared.lock());
        let done = self.shared.woke.wait_timeout_while(state, limit, waiting);
        done.unwrap_or_else(PoisonError::into_inner).0.woken = false;
    }

    pub fn news(&mut self) -> Result<News, End> {
        if !self.shared.look()? {
            self.sees_to_it()?;
        }
        let mut state = self.shared.lock();
        state.woken = false;
        if let Some(end) = &state.over {
            return Err(end.clone());
        }
        // Locked, or on the way into the dark: that is soon known.
        let is_open = state.hidden.is_some_and(|hidden| !hidden.was_dark);
        Ok(News {
            picture: state.newest.is_some(),
            is_dark: state.is_dark,
            again: Some(if is_open { GOES_DARK / 6 } else { BEAT }),
            ..News::default()
        })
    }

    /// The desktop is dark or locked, so also nothing may leave that was taken before.
    pub fn is_hidden(&self) -> Result<bool, End> {
        self.shared.look()
    }

    /// That a picture comes, or an end.
    fn sees_to_it(&mut self) -> Result<(), End> {
        let (need, is_wished) = {
            let (state, number) = (self.shared.lock(), self.screens[self.at].number);
            let need = state.needs(Instant::now(), || is_active(number));
            (need, state.is_wished)
        };
        match need {
            Need::Nothing => {}
            Need::Again => self.begin_again()?,
            Need::Over(end) => {
                self.screens[self.at].is_lost = true;
                // The one before the wish is among them.
                if !is_wished || !self.show_from(self.at + 1)? {
                    self.shared.end(end);
                }
            }
        }
        Ok(())
    }

    /// The same as before, without a new question. That it was hidden only means that nobody saw it for a while.
    fn begin_again(&mut self) -> Result<(), End> {
        self.shared.lock().starts_over();
        // SAFETY: a plain call. If it does not run any more, macOS only says so to nobody.
        unsafe { self.stream.stopCaptureWithCompletionHandler(None) };
        match begin(&self.screens[self.at].filter, &self.hears, &self.queue) {
            Ok(stream) => {
                self.stream = stream;
                self.shared.lock().awaits(Instant::now());
            }
            Err(end) => {
                // It may have gone dark again meanwhile.
                if !self.shared.look_now()? {
                    self.shared.ends_with(end);
                }
            }
        }
        Ok(())
    }

    /// The picture as it is now, and where it may be different from the last time. The size can be another one. The first time
    /// only after [`Mac::news`] told of one.
    pub fn grab(&mut self) -> Result<(Frame<'_>, &[Rect]), End> {
        self.handed_out.clear();
        let newest = {
            let mut state = self.shared.lock();
            if state.newest.is_some() {
                self.handed_out.append(&mut state.changes);
            }
            state.newest.take()
        };
        // After the picture was taken: if it is not locked now, it was not then. Else the one before stays.
        let is_hidden = self.shared.look()?;
        if let Some(newest) = newest.filter(|_| !is_hidden) {
            self.shown = Some(Shown::new(newest)?);
        }
        let Some(shown) = &self.shown else {
            return Err(match is_hidden {
                true => End::Locked,
                false => End::Broken("macOS makes no picture".into()),
            });
        };
        let (stride, bytes) = shown.bytes();
        let Picture {
            width,
            height,
            scale,
            ..
        } = shown.0;
        let frame = Frame::new(width, height, scale, stride, bytes)
            .ok_or_else(|| End::Broken(format!("a picture of {width} x {height}")))?;
        Ok((frame, &self.handed_out))
    }

    /// It is in the picture: macOS draws it there, whatever it is, and hides it when it is hidden.
    pub fn pointer(&mut self) -> Result<Pointer, End> {
        Ok(Pointer {
            place: None,
            shape: None,
        })
    }
}

/// Then the sign of macOS goes, too.
impl Drop for Mac {
    fn drop(&mut self) {
        // SAFETY: if it does not run any more, macOS only says so to nobody.
        unsafe { self.stream.stopCaptureWithCompletionHandler(None) };
    }
}

#[cfg(test)]
mod tests;
