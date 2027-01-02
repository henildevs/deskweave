// SPDX-License-Identifier: GPL-3.0-only

//! A stream of pictures from PipeWire. Its library is opened only here and only then, so this program also starts without it.
//! What stands here in C is a small part of its public interface, which has kept its shape since version 0.3.
//!
//! All of it belongs to one thread. The library calls us only within [`Stream::open`] and [`Stream::turn`].

use std::cell::{Cell, RefCell};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::io;
use std::ops::Range;
use std::os::fd::{BorrowedFd, IntoRawFd as _, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::ptr::null_mut;
use std::sync::Arc;

use super::memory::Anonymous;
use super::pod::{self, Choice};
use super::ring::Ring;
use super::{LARGEST_POINTER, Shape, small};
use crate::tiles::{LARGEST, Rect, fits};

/// One is with who packs the picture, one waits for him, and the desktop draws into the others.
const BUFFERS: [u32; 3] = [5, 3, 5];
/// No more pictures a second.
const RATE: u32 = 60;
/// The most places where something changed. GNOME and KDE send up to 16.
const DAMAGES: u32 = 16;
/// A description is never so long.
const LONGEST: u32 = 64 * 1024;

const FORMAT: u32 = 0x40003;
const PARAM_BUFFERS: u32 = 0x40004;
const PARAM_META: u32 = 0x40005;
const ID_ENUM_FORMAT: u32 = 3;
const ID_FORMAT: u32 = 4;
const ID_BUFFERS: u32 = 5;
const ID_META: u32 = 6;
const META_DAMAGE: u32 = 3;
const META_CURSOR: u32 = 5;
const MEMFD: u32 = 2;
const IS_CORRUPTED: i32 = 1;
const FAILED: c_int = -1;
const UNCONNECTED: c_int = 0;
const PAUSED: c_int = 2;
const VERSION_OF_EVENTS: u32 = 2;
/// Connect it, and never to another one by itself.
const FLAGS: c_int = 1 | 0x80;

const FORMAT_MEDIA: u32 = 1;
const FORMAT_KIND: u32 = 2;
const FORMAT_PIXELS: u32 = 0x20001;
const FORMAT_SIZE: u32 = 0x20003;
/// The most pictures in a second.
const FORMAT_MOST: u32 = 0x20005;
const VIDEO: u32 = 2;
const RAW: u32 = 1;

/// Blue, green, red, and one that means nothing.
const BGRX: u32 = 8;
const BGRA: u32 = 12;
const RGBA: u32 = 11;
const ARGB: u32 = 13;
const ABGR: u32 = 14;

const REGION: usize = 16;
const CURSOR: usize = 28;
const BITMAP: usize = 20;
/// Of the pointer: its place and its picture.
const CURSOR_MOST: u32 = (CURSOR + BITMAP) as u32 + (LARGEST_POINTER as u32).pow(2) * 4;

#[repr(C)]
struct Buffer {
    buffer: *mut Parts,
}

#[repr(C)]
struct Parts {
    metas_count: u32,
    datas_count: u32,
    metas: *mut Meta,
    datas: *mut Data,
}

#[repr(C)]
struct Meta {
    kind: u32,
    size: u32,
    data: *mut u8,
}

#[repr(C)]
struct Data {
    kind: u32,
    flags: u32,
    file: i64,
    offset: u32,
    length: u32,
    data: *mut c_void,
    chunk: *mut Chunk,
}

/// It lies in memory of the desktop, too.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct Chunk {
    offset: u32,
    size: u32,
    stride: i32,
    flags: i32,
}

#[repr(C)]
struct Events {
    version: u32,
    destroy: Option<extern "C" fn()>,
    state: extern "C" fn(*const Heard, c_int, c_int, *const c_char),
    control: Option<extern "C" fn()>,
    io: Option<extern "C" fn()>,
    param: unsafe extern "C" fn(*const Heard, u32, *const u32),
    add: unsafe extern "C" fn(*const Heard, *mut Buffer),
    remove: extern "C" fn(*const Heard, *mut Buffer),
    process: extern "C" fn(*const Heard),
    others: [Option<extern "C" fn()>; 3],
}

#[repr(C)]
struct Loop {
    system: *mut c_void,
    inner: *mut c_void,
    control: *mut Control,
}

/// What the library calls an interface: its functions, and what they want first.
#[repr(C)]
struct Control {
    kind: *const c_char,
    version: u32,
    functions: *const ControlFunctions,
    this: *mut c_void,
}

#[repr(C)]
struct ControlFunctions {
    version: u32,
    file: unsafe extern "C" fn(*mut c_void) -> c_int,
    hook: *const c_void,
    enter: unsafe extern "C" fn(*mut c_void),
    leave: unsafe extern "C" fn(*mut c_void),
    iterate: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
}

type Any = *mut c_void;

/// The functions of the library, and a macro that finds each by its name.
macro_rules! library {
    ($($name:ident: fn($($argument:ty),*) $(-> $result:ty)?;)*) => {
        struct Library { $($name: unsafe extern "C" fn($($argument),*) $(-> $result)?,)* }

        impl Library {
            /// It stays until the program ends.
            fn open() -> Result<Self, String> {
                // SAFETY: the name ends with a zero. What the library does when it is loaded is its own matter.
                let library = unsafe { libc::dlopen(c"libpipewire-0.3.so.0".as_ptr(), libc::RTLD_NOW) };
                if library.is_null() {
                    return Err("PipeWire is not installed".into());
                }
                Ok(Self { $($name: {
                    let name = concat!(stringify!($name), "\0");
                    // SAFETY: the name ends with a zero.
                    let at = unsafe { libc::dlsym(library, name.as_ptr().cast()) };
                    if at.is_null() {
                        return Err(concat!("this PipeWire has no ", stringify!($name)).into());
                    }
                    // SAFETY: that is how the library declares it.
                    unsafe { std::mem::transmute::<Any, unsafe extern "C" fn($($argument),*) $(-> $result)?>(at) }
                },)* })
            }
        }
    };
}

library! {
    pw_init: fn(Any, Any);
    pw_loop_new: fn(Any) -> *mut Loop;
    pw_loop_destroy: fn(*mut Loop);
    pw_properties_new_string: fn(*const c_char) -> Any;
    pw_context_new: fn(*mut Loop, Any, usize) -> Any;
    pw_context_destroy: fn(Any);
    pw_context_connect_fd: fn(Any, c_int, Any, usize) -> Any;
    pw_stream_new: fn(Any, *const c_char, Any) -> Any;
    pw_stream_destroy: fn(Any);
    pw_stream_add_listener: fn(Any, Any, *const Events, *const Heard);
    pw_stream_connect: fn(Any, c_int, u32, c_int, *const *const u64, u32) -> c_int;
    pw_stream_update_params: fn(Any, *const *const u64, u32) -> c_int;
    pw_stream_set_active: fn(Any, bool) -> c_int;
    pw_stream_dequeue_buffer: fn(Any) -> *mut Buffer;
    pw_stream_queue_buffer: fn(Any, *mut Buffer) -> c_int;
}

/// The size of the pictures that come.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Size {
    pub width: u16,
    pub height: u16,
}

/// What the library has told us.
#[derive(Default)]
struct Known {
    state: c_int,
    error: Option<String>,
    size: Option<Size>,
    buffers: Vec<Slot>,
    ring: Ring,
    /// How many buffers there have been.
    count: u64,
}

/// A buffer that is there.
struct Slot {
    /// The library uses the same places again for new buffers, so the place alone does not say which one it is.
    number: Number,
    buffer: *mut Buffer,
    memory: Arc<Anonymous>,
    /// It belongs to this size, also while the next one is told already.
    size: Size,
}

struct Heard {
    known: RefCell<Known>,
    library: Library,
    /// Null until it is there.
    stream: Cell<Any>,
}

impl Heard {
    fn fail(&self, error: String) {
        self.known.borrow_mut().error.get_or_insert(error);
    }
}

extern "C" fn on_state(heard: *const Heard, old: c_int, state: c_int, error: *const c_char) {
    // SAFETY: it lives longer than the stream, and nobody has borrowed what is in it while the library runs.
    let heard = unsafe { &*heard };
    heard.known.borrow_mut().state = state;
    if state == FAILED && !error.is_null() {
        // SAFETY: a text of the library, with a zero at its end.
        let error = unsafe { CStr::from_ptr(error) }.to_string_lossy();
        heard.fail(format!("PipeWire: {error}"));
    } else if state == FAILED || (state == UNCONNECTED && old != UNCONNECTED) {
        heard.fail("PipeWire has ended the pictures".into());
    }
}

/// The size of the pictures is known, or they end.
///
/// # Safety
/// `param` is a pod of the library, or null.
unsafe extern "C" fn on_param(heard: *const Heard, id: u32, param: *const u32) {
    if id != ID_FORMAT || param.is_null() {
        return;
    }
    // SAFETY: as in `on_state`.
    let heard = unsafe { &*heard };
    // SAFETY: it begins with its length.
    let length = unsafe { *param }.min(LONGEST);
    // SAFETY: so many bytes follow the first two words.
    let size = size_in(unsafe { std::slice::from_raw_parts(param, 2 + length as usize / 4) });
    heard.known.borrow_mut().size = size;
    if size.is_none() {
        return heard.fail("the desktop gives pictures that we cannot read".into());
    }
    let wanted = what_buffers();
    let wanted: Vec<_> = wanted.iter().map(Vec::as_ptr).collect();
    let (stream, count) = (heard.stream.get(), wanted.len() as u32);
    // SAFETY: the stream is there, as it calls us, and the library copies what it is given.
    unsafe { (heard.library.pw_stream_update_params)(stream, wanted.as_ptr(), count) };
}

/// # Safety
/// `buffer` is a new one of the library.
unsafe extern "C" fn on_add(heard: *const Heard, buffer: *mut Buffer) {
    // SAFETY: as in `on_state`.
    let heard = unsafe { &*heard };
    // SAFETY: it is there until `on_remove`, and nobody else uses it now.
    let memory = unsafe { memory_of(buffer) };
    let mut known = heard.known.borrow_mut();
    match (memory, known.size) {
        (Ok(memory), Some(size)) => {
            known.count += 1;
            let number = Number(known.count);
            known.ring.add(number.0);
            known.buffers.push(Slot {
                number,
                buffer,
                memory,
                size,
            });
        }
        (Err(e), _) => known.error = Some(e.to_string()),
        (_, None) => known.error = Some("the desktop does not say how large it is".into()),
    }
}

extern "C" fn on_remove(heard: *const Heard, buffer: *mut Buffer) {
    // SAFETY: as in `on_state`. Who still has a picture in that memory keeps it.
    let heard = unsafe { &*heard };
    let mut known = heard.known.borrow_mut();
    let at = known.buffers.iter().position(|slot| slot.buffer == buffer);
    if let Some(at) = at {
        let slot = known.buffers.remove(at);
        known.ring.remove(slot.number.0);
    }
}

/// We look for a new picture after each turn. That one is there is all that this could say.
extern "C" fn on_process(_heard: *const Heard) {}

static EVENTS: Events = Events {
    version: VERSION_OF_EVENTS,
    destroy: None,
    state: on_state,
    control: None,
    io: None,
    param: on_param,
    add: on_add,
    remove: on_remove,
    process: on_process,
    others: [None; 3],
};

/// # Safety
/// `buffer` is one of the library that is there.
unsafe fn memory_of(buffer: *mut Buffer) -> io::Result<Arc<Anonymous>> {
    // SAFETY: see above. The library made the list, and it has as many as it says.
    let data = unsafe {
        let parts = &*(*buffer).buffer;
        (parts.datas_count > 0).then(|| &*parts.datas)
    };
    let data = data.filter(|data| data.kind == MEMFD);
    let data = data.ok_or_else(|| io::Error::other("the desktop gives no shared memory"))?;
    let file = RawFd::try_from(data.file).ok().filter(|file| *file >= 0);
    let file = file.ok_or(io::ErrorKind::InvalidData)?;
    // SAFETY: the library holds it open as long as the buffer is there.
    let file = unsafe { BorrowedFd::borrow_raw(file) };
    Anonymous::of(file, data.offset as usize + data.length as usize).map(Arc::new)
}

/// What we can read: any size that is allowed, and 60 pictures a second at most.
fn what_pictures() -> Vec<u64> {
    let most = u32::from(LARGEST);
    let sizes = [[1920, 1080], [1, 1], [most, most]];
    let rates = [[RATE, 1], [1, 1], [RATE, 1]];
    pod::object(
        FORMAT,
        ID_ENUM_FORMAT,
        &[
            (FORMAT_MEDIA, pod::id(VIDEO)),
            (FORMAT_KIND, pod::id(RAW)),
            (FORMAT_PIXELS, pod::ids(&[BGRX, BGRX, BGRA])),
            (FORMAT_SIZE, pod::pairs(pod::RECTANGLE, &sizes)),
            (FORMAT_MOST, pod::pairs(pod::FRACTION, &rates)),
        ],
    )
}

/// How many of them, in which memory, and what is to come along.
fn what_buffers() -> [Vec<u64>; 3] {
    let meta = |kind, most: u32, least: u32| {
        let size = pod::ints(Choice::Range, &[most, least, most]);
        pod::object(PARAM_META, ID_META, &[(1, pod::id(kind)), (2, size)])
    };
    let region = REGION as u32;
    let buffers = [
        (1, pod::ints(Choice::Range, &BUFFERS)),
        (6, pod::ints(Choice::Flags, &[1 << MEMFD])),
    ];
    [
        pod::object(PARAM_BUFFERS, ID_BUFFERS, &buffers),
        meta(META_DAMAGE, region * DAMAGES, region),
        meta(META_CURSOR, CURSOR_MOST, (CURSOR + BITMAP) as u32 + 4),
    ]
}

fn size_in(format: &[u32]) -> Option<Size> {
    let pixels = pod::find(format, FORMAT_PIXELS)?;
    let [width, height] = *pod::find(format, FORMAT_SIZE)? else {
        return None;
    };
    let is_good = matches!(pixels, [BGRX | BGRA]) && fits(width, height);
    is_good.then_some(Size {
        width: width as u16,
        height: height as u16,
    })
}

/// A picture in the memory of the desktop. It stays as it is until it is given back.
pub struct Picture {
    memory: Arc<Anonymous>,
    pub size: Size,
    pub stride: usize,
    at: Range<usize>,
}

impl Picture {
    pub fn bytes(&self) -> &[u8] {
        // SAFETY: the desktop draws there again only when we have given it back. If it does it all the same, the picture is
        // wrong, and nothing worse: what goes out comes from the copy of the coder.
        let all = unsafe { self.memory.bytes() };
        &all[self.at.clone()]
    }
}

/// To give it back. It means nothing to any other stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Number(u64);

/// One buffer: a picture, or only news about the pointer.
pub struct New {
    pub number: Number,
    pub picture: Option<Picture>,
    /// Where it is another one than before. `None`: the desktop does not say.
    pub changes: Option<Vec<Rect>>,
    pub pointer: Option<PointerNow>,
    /// The one before it was lost.
    pub is_one_lost: bool,
    pub is_next_lost: bool,
}

#[cfg(test)]
impl New {
    /// A picture that is all black.
    pub fn black(number: u64, size: Size, changes: Option<Vec<Rect>>) -> Self {
        let stride = usize::from(size.width) * 4;
        let length = stride * usize::from(size.height);
        let (_, memory) = Anonymous::new(length).expect("memory");
        let picture = Picture {
            memory: Arc::new(memory),
            size,
            stride,
            at: 0..length,
        };
        Self {
            number: Number(number),
            picture: Some(picture),
            changes,
            pointer: None,
            is_one_lost: false,
            is_next_lost: false,
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct PointerNow {
    /// `None`: it is not on this display, or hidden.
    pub place: Option<(i32, i32)>,
    pub shape: Option<Shape>,
}

/// Where the picture lies, and how far it is from one row to the next. `None`: there is none in it.
fn place(size: Size, chunk: Chunk, length: u32) -> Result<Option<(Range<usize>, usize)>, String> {
    if chunk.size == 0 || chunk.flags & IS_CORRUPTED != 0 {
        return Ok(None);
    }
    let row = u64::from(size.width) * 4;
    let stride = u64::try_from(chunk.stride).ok().filter(|s| *s >= row);
    let place = stride.and_then(|stride| {
        let start = u64::from(chunk.offset);
        let end = start + stride * (u64::from(size.height) - 1) + row;
        (end <= u64::from(length)).then_some((start as usize..end as usize, stride as usize))
    });
    let wrong = || format!("a picture of {size:?} does not fit into {length} bytes: {chunk:?}");
    place.map(Some).ok_or_else(wrong)
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    let bytes = bytes.get(at..)?.first_chunk()?;
    Some(u32::from_ne_bytes(*bytes))
}

/// `None`: nothing is said, so it can be everywhere.
fn changes_in(meta: &[u8], size: Size) -> Option<Vec<Rect>> {
    let mut changes = Vec::new();
    for region in meta.as_chunks::<REGION>().0 {
        let word = |at: usize| word(region, at * 4).map_or(0, i64::from);
        let signed = |at| i64::from(word(at) as i32);
        let cut = |at: i64, length: i64, all: u16| {
            let end = (at + length).clamp(0, all.into());
            let at = at.clamp(0, all.into());
            (at as u16, (end - at) as u16)
        };
        // The list ends with an empty one.
        if word(2) == 0 || word(3) == 0 {
            break;
        }
        let (x, width) = cut(signed(0), word(2), size.width);
        let (y, height) = cut(signed(1), word(3), size.height);
        changes.push(Rect {
            x,
            y,
            width,
            height,
        });
    }
    (!changes.is_empty()).then_some(changes)
}

fn pointer_in(meta: &[u8]) -> Option<PointerNow> {
    if meta.len() < CURSOR || word(meta, 0)? == 0 {
        return Some(PointerNow::default());
    }
    let signed = |at| word(meta, at).map(|n| n as i32);
    let place = Some((signed(8)?, signed(12)?));
    let hot = |at| signed(at).map(|n| n.clamp(0, i32::from(u16::MAX)) as u16);
    let hot = (hot(16)?, hot(20)?);
    let shape = match word(meta, 24)? as usize {
        0 => None,
        at => meta.get(at..).and_then(|bitmap| shape_in(bitmap, hot)),
    };
    Some(PointerNow { place, shape })
}

/// `None` also if it is one that we cannot read: then the one before stays.
fn shape_in(bitmap: &[u8], hot: (u16, u16)) -> Option<Shape> {
    let [format, width, height, stride, offset] = [0, 4, 8, 12, 16].map(|at| word(bitmap, at));
    let (width, height) = (width?, height?);
    // An invisible one.
    if width == 0 || height == 0 || offset? == 0 {
        return Some(small((0, 0), hot, &[]));
    }
    let (row, stride) = (width.checked_mul(4)? as usize, stride? as usize);
    // Where alpha, red, green and blue are in the 4 bytes of a pixel.
    let order: [usize; 4] = match format? {
        BGRA => [3, 2, 1, 0],
        RGBA => [3, 0, 1, 2],
        ARGB => [0, 1, 2, 3],
        ABGR => [0, 3, 2, 1],
        _ => return None,
    };
    if stride < row {
        return None;
    }
    let mut pixels = Vec::new();
    for y in 0..height as usize {
        let start = y.checked_mul(stride)?.checked_add(offset? as usize)?;
        let row = bitmap.get(start..start.checked_add(row)?)?;
        let pixel = |bytes: &[u8; 4]| u32::from_be_bytes(order.map(|at| bytes[at]));
        pixels.extend(row.as_chunks().0.iter().map(pixel));
    }
    let size = (width.try_into().ok()?, height.try_into().ok()?);
    Some(small(size, hot, &pixels))
}

/// The library with all that it loads itself, before anybody is asked for a picture.
pub struct PipeWire {
    new: Stream,
    /// Newer versions load a part only with the first stream, and let go of it with the last one. So this is one for
    /// practice, to nobody. It goes when there is the real one.
    _tried: Stream,
}

impl PipeWire {
    pub fn find() -> Result<Self, String> {
        let (nobody, _) = UnixStream::pair().map_err(|e| format!("PipeWire: {e}"))?;
        Ok(Self {
            new: Stream::none()?,
            _tried: Stream::none()?.to(nobody.into(), 0)?,
        })
    }

    /// The pictures of this node. `file` is the way to PipeWire that the portal has given. Opens nothing any more.
    pub fn stream(self, file: OwnedFd, node: u32) -> Result<Stream, String> {
        self.new.to(file, node)
    }
}

pub struct Stream {
    heard: Box<Heard>,
    /// Where the library keeps its listener.
    hook: Box<[u64; 6]>,
    inner: *mut Loop,
    context: Any,
}

impl Stream {
    fn none() -> Result<Self, String> {
        let heard = Box::new(Heard {
            known: RefCell::default(),
            library: Library::open()?,
            stream: Cell::new(null_mut()),
        });
        let mut new = Self {
            heard,
            hook: Box::new([0; 6]),
            inner: null_mut(),
            context: null_mut(),
        };
        let here = |what: &str| Err(format!("PipeWire: no {what}"));
        let library = &new.heard.library;
        // SAFETY: in the order that the library wants, with null where it allows that. What was made is taken away by
        // `Stream::drop`, also if the next step fails. `heard` and `hook` have a place of their own and live as long.
        unsafe {
            (library.pw_init)(null_mut(), null_mut());
            new.inner = (library.pw_loop_new)(null_mut());
            if new.inner.is_null() {
                return here("loop");
            }
            let control = &*(*new.inner).control;
            ((*control.functions).enter)(control.this);
            // Newer versions would ask for a higher priority, which nobody needs here. The context takes the settings.
            let settings = (library.pw_properties_new_string)(c"module.rt = false".as_ptr());
            new.context = (library.pw_context_new)(new.inner, settings, 0);
            if new.context.is_null() {
                return here("context");
            }
        }
        Ok(new)
    }

    fn to(mut self, file: OwnedFd, node: u32) -> Result<Self, String> {
        let here = |what: &str| Err(format!("PipeWire: no {what}"));
        let library = &self.heard.library;
        // SAFETY: as in `none`, which has made what is needed here.
        unsafe {
            // It takes the file, also when it fails.
            let core =
                (library.pw_context_connect_fd)(self.context, file.into_raw_fd(), null_mut(), 0);
            if core.is_null() {
                return here("connection");
            }
            let stream = (library.pw_stream_new)(core, c"screen".as_ptr(), null_mut());
            if stream.is_null() {
                return here("stream");
            }
            self.heard.stream.set(stream);
            let hook = self.hook.as_mut_ptr().cast();
            (library.pw_stream_add_listener)(
                stream,
                hook,
                &raw const EVENTS,
                &raw const *self.heard,
            );
            let wanted = what_pictures();
            let connected =
                (library.pw_stream_connect)(stream, 0, node, FLAGS, &wanted.as_ptr(), 1);
            if connected < 0 {
                let why = std::io::Error::from_raw_os_error(-connected);
                return here(&format!("way to the pictures: {why}"));
            }
        }
        Ok(self)
    }
}

impl Stream {
    fn control(&self) -> (&ControlFunctions, Any) {
        // SAFETY: the loop is there as long as the stream.
        let control = unsafe { &*(*self.inner).control };
        // SAFETY: and so are its functions.
        (unsafe { &*control.functions }, control.this)
    }

    /// Readable: [`Stream::turn`] has something to do.
    pub fn file(&self) -> io::Result<OwnedFd> {
        let (functions, this) = self.control();
        // SAFETY: that is how it is declared, and the loop has it open.
        unsafe { BorrowedFd::borrow_raw((functions.file)(this)) }.try_clone_to_owned()
    }

    /// Does what there is to do, and waits for nothing. `false`: there may be more.
    pub fn turn(&mut self) -> Result<bool, String> {
        let mut is_done = false;
        for _ in 0..16 {
            let (functions, this) = self.control();
            // SAFETY: the loop was entered in this thread, which is the only one that has it.
            let done = unsafe { (functions.iterate)(this, 0) };
            if done == 0 {
                is_done = true;
                break;
            }
            if done < 0 && done != -libc::EINTR {
                return Err(format!("PipeWire: {}", io::Error::from_raw_os_error(-done)));
            }
        }
        match self.heard.known.borrow_mut().error.take() {
            Some(e) => Err(e),
            None => Ok(is_done),
        }
    }

    /// The next buffer that has come. It has to be given back.
    pub fn next(&mut self) -> Result<Option<New>, String> {
        // SAFETY: the stream is there, and this is its thread.
        let buffer =
            unsafe { (self.heard.library.pw_stream_dequeue_buffer)(self.heard.stream.get()) };
        if buffer.is_null() {
            return Ok(None);
        }
        let ((number, memory, size), is_one_lost, is_next_lost) = {
            let mut known = self.heard.known.borrow_mut();
            let slot = known.buffers.iter().find(|slot| slot.buffer == buffer);
            let slot = slot.ok_or("PipeWire: a picture that was not announced")?;
            let slot = (slot.number, Arc::clone(&slot.memory), slot.size);
            let is_one_lost = known.ring.came(slot.0.0);
            (slot, is_one_lost, known.ring.is_next_lost())
        };
        // SAFETY: it is there, as `on_remove` did not come. The library made the lists, and they are as long as it says. What
        // lies in the memory of the desktop is copied before anybody looks at it.
        let (chunk, data, metas) = unsafe {
            let parts = &*(*buffer).buffer;
            let data = &*parts.datas;
            let metas = match parts.metas_count {
                0 => &[],
                count => std::slice::from_raw_parts(parts.metas, count as usize),
            };
            (data.chunk.read_volatile(), data, metas)
        };
        let meta = |kind| metas.iter().find(|meta| meta.kind == kind);
        let mut picture = None;
        if let Some((at, stride)) = place(size, chunk, data.length)? {
            let base = data.offset as usize;
            picture = Some(Picture {
                memory,
                size,
                stride,
                at: base + at.start..base + at.end,
            });
        }
        let damage = meta(META_DAMAGE).map(|meta| copy(meta, REGION * DAMAGES as usize));
        let pointer = meta(META_CURSOR).and_then(|meta| {
            let head = copy(meta, CURSOR);
            // The picture of the pointer is large, and mostly there is none.
            match word(&head, CURSOR - 4)? {
                0 => pointer_in(&head),
                _ => pointer_in(&copy(meta, CURSOR_MOST as usize)),
            }
        });
        Ok(Some(New {
            number,
            picture,
            changes: damage.and_then(|damage| changes_in(&damage, size)),
            pointer,
            is_one_lost,
            is_next_lost,
        }))
    }

    /// The desktop may draw there again.
    pub fn give_back(&mut self, number: Number) {
        let buffer = {
            let mut known = self.heard.known.borrow_mut();
            let is_here = known.ring.give_back(number.0);
            let mut all = known.buffers.iter();
            all.find(|slot| is_here && slot.number == number)
                .map(|slot| slot.buffer)
        };
        if let Some(buffer) = buffer {
            let stream = self.heard.stream.get();
            // SAFETY: it is there, and this is the thread of the stream.
            unsafe { (self.heard.library.pw_stream_queue_buffer)(stream, buffer) };
        }
    }

    /// It has heard that it shall draw nothing.
    pub fn is_paused(&self) -> bool {
        self.heard.known.borrow().state == PAUSED
    }

    /// Without it the desktop draws nothing for us.
    pub fn set_active(&mut self, is_active: bool) {
        // SAFETY: the stream is there, and this is its thread.
        unsafe { (self.heard.library.pw_stream_set_active)(self.heard.stream.get(), is_active) };
    }
}

fn copy(meta: &Meta, most: usize) -> Vec<u8> {
    let length = most.min(meta.size as usize);
    let mut bytes = vec![0; length];
    if !meta.data.is_null() {
        // SAFETY: the library says that so much is there. It is no reference, as the desktop can write there.
        unsafe { std::ptr::copy_nonoverlapping(meta.data, bytes.as_mut_ptr(), length) };
    }
    bytes
}

impl Drop for Stream {
    fn drop(&mut self) {
        let library = &self.heard.library;
        // SAFETY: each one once, and the last one first. Null is what was not made.
        unsafe {
            if !self.heard.stream.get().is_null() {
                (library.pw_stream_destroy)(self.heard.stream.get());
            }
            if !self.context.is_null() {
                (library.pw_context_destroy)(self.context);
            }
            if !self.inner.is_null() {
                let (functions, this) = self.control();
                (functions.leave)(this);
                (library.pw_loop_destroy)(self.inner);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: Size = Size {
        width: 4,
        height: 3,
    };

    fn chunk(offset: u32, size: u32, stride: i32) -> Chunk {
        Chunk {
            offset,
            size,
            stride,
            flags: 0,
        }
    }

    #[test]
    fn a_picture_lies_within_the_memory_or_there_is_none() {
        // The last row may end with its last pixel.
        assert_eq!(place(SIZE, chunk(0, 48, 16), 48), Ok(Some((0..48, 16))));
        assert_eq!(place(SIZE, chunk(8, 60, 20), 64), Ok(Some((8..64, 20))));
        assert_eq!(place(SIZE, chunk(0, 0, 0), 48), Ok(None));
        let broken = Chunk {
            flags: IS_CORRUPTED,
            ..chunk(0, 48, 16)
        };
        assert_eq!(place(SIZE, broken, 48), Ok(None));
        for (chunk, length) in [
            (chunk(0, 48, 16), 47),
            (chunk(1, 48, 16), 48),
            (chunk(0, 48, 15), 48),
            (chunk(0, 48, 0), 48),
            (chunk(0, 48, -16), 48),
            (chunk(0, 48, i32::MAX), u32::MAX),
            (chunk(u32::MAX, 48, 16), 48),
            (chunk(u32::MAX, u32::MAX, i32::MIN), u32::MAX),
        ] {
            assert!(place(SIZE, chunk, length).is_err(), "{chunk:?} {length}");
        }
    }

    fn bytes(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|word| word.to_ne_bytes()).collect()
    }

    #[test]
    fn changes_are_cut_at_the_edges() {
        let minus = |n: i32| (-n) as u32;
        let at = |x, y, width, height| Rect {
            x,
            y,
            width,
            height,
        };
        let meta = [
            [1, 1, 2, 1],
            [minus(2), minus(1), 3, 9],
            [3, 0, u32::MAX, u32::MAX],
            [9, 9, 1, 1],
            [minus(i32::MAX), 0, 1, 1],
            [0, 0, 0, 5],
            [0, 0, 4, 3],
        ];
        let changes = changes_in(&bytes(meta.as_flattened()), SIZE);
        let wanted = [
            at(1, 1, 2, 1),
            at(0, 0, 1, 3),
            at(3, 0, 1, 3),
            at(4, 3, 0, 0),
            at(0, 0, 0, 1),
        ];
        assert_eq!(changes, Some(wanted.to_vec()));
        // Nothing is said, or not enough for one place.
        for meta in [&meta[5..], &[]] {
            assert_eq!(changes_in(&bytes(meta.as_flattened()), SIZE), None);
        }
        assert_eq!(changes_in(&[1; 15], SIZE), None);
    }

    /// 2 x 2 pixels, with 4 bytes between the rows.
    fn pointer(format: u32, change: impl Fn(&mut [u32])) -> Option<PointerNow> {
        let (x, y) = ((-3_i32) as u32, 7);
        let pixels = [0x0403_0201, 0x0807_0605, 0, 0x0c0b_0a09, 0x100f_0e0d];
        let mut meta = vec![
            1, 0, x, y, 1, 1, 28, // the pointer
            format, 2, 2, 12, 20, // its picture
        ];
        meta.extend(pixels.map(u32::to_le).map(u32::from_le));
        change(&mut meta);
        pointer_in(&bytes(&meta))
    }

    #[test]
    fn a_pointer_is_read_in_each_order_of_the_colours() {
        for (format, first, last) in [
            (BGRA, 0x0403_0201, 0x100f_0e0d),
            (RGBA, 0x0401_0203, 0x100d_0e0f),
            (ARGB, 0x0102_0304, 0x0d0e_0f10),
            (ABGR, 0x0104_0302, 0x0d10_0f0e),
        ] {
            let now = pointer(format, |_| {}).expect("a pointer");
            assert_eq!(now.place, Some((-3, 7)));
            let shape = now.shape.expect("its picture");
            assert_eq!((shape.width, shape.height), (2, 2));
            assert_eq!((shape.hot_x, shape.hot_y), (1, 1));
            assert_eq!((shape.pixels[0], shape.pixels[3]), (first, last));
        }
    }

    #[test]
    fn a_false_pointer_reads_nothing_beyond_its_end() {
        let shape = |at: usize, value: u32| {
            let now = pointer(BGRA, |meta| meta[at] = value).expect("a pointer");
            assert_eq!(now.place, Some((-3, 7)), "{at} {value}");
            now.shape
        };
        // The place, format, width, height, way to the next row, and where the pixels begin.
        for (at, value) in [
            (6, 68),
            (6, u32::MAX),
            (7, 99),
            (8, 4),
            (8, u32::MAX),
            (9, 3),
            (9, u32::MAX),
            (10, 7),
            (10, u32::MAX),
            (11, 21),
            (11, u32::MAX),
        ] {
            assert_eq!(shape(at, value), None, "{at} {value}");
        }
        assert_eq!(shape(6, 0), None, "it is the same one as before");
        // Hidden, but there.
        for at in [8, 9, 11] {
            assert_eq!(shape(at, 0).expect("an empty one").pixels, [0]);
        }
        let gone = pointer(BGRA, |meta| meta[0] = 0);
        assert_eq!(gone, Some(PointerNow::default()));
        assert_eq!(pointer_in(&[1; CURSOR - 1]), Some(PointerNow::default()));
    }

    #[test]
    fn only_sizes_and_colours_that_we_can_read() {
        let format = |pixels, width, height| {
            let size = [[width, height]; 3];
            let parts = [
                (FORMAT_PIXELS, pod::id(pixels)),
                (FORMAT_SIZE, pod::pairs(pod::RECTANGLE, &size)),
            ];
            let words = pod::object(FORMAT, ID_FORMAT, &parts);
            let words: Vec<u8> = words.iter().flat_map(|w| w.to_ne_bytes()).collect();
            let words = words.as_chunks().0.iter().map(|w| u32::from_ne_bytes(*w));
            size_in(&words.collect::<Vec<_>>())
        };
        let hd = Size {
            width: 1920,
            height: 1080,
        };
        let largest = u32::from(LARGEST);
        assert_eq!(format(BGRX, 1920, 1080), Some(hd));
        assert_eq!(format(BGRA, 1920, 1080), Some(hd));
        for (pixels, width, height) in [
            (RGBA, 1920, 1080),
            (BGRX, 0, 1080),
            (BGRX, 1920, 0),
            (BGRX, largest + 1, 1),
            (BGRX, 65536 + 1920, 1080),
        ] {
            assert_eq!(format(pixels, width, height), None);
        }
    }

    /// Everything that the library loads has to be there before. In a process of its own, as nobody can take the fence away
    /// again, and only where the library is. With `DESKWEAVE_TEST_PIPEWIRE` it has to be there.
    #[test]
    fn the_pictures_are_opened_behind_the_whole_fence() {
        const INSIDE: &str = "DESKWEAVE_TEST_PIPEWIRE_INSIDE";
        if std::env::var_os(INSIDE).is_some() {
            let sockets = || {
                let open = std::fs::read_dir("/proc/self/fd").expect("our files");
                let to = open.filter_map(|file| std::fs::read_link(file.ok()?.path()).ok());
                to.filter(|to| to.to_string_lossy().starts_with("socket:"))
                    .count()
            };
            let before = sockets();
            let found = match PipeWire::find() {
                Ok(found) => found,
                Err(why) => return println!("no PipeWire here: {why}"),
            };
            assert_eq!(sockets(), before + 1, "only the one for practice");
            let (here, _there) = UnixStream::pair().expect("a pair");
            crate::process::fence(false).expect("a fence");
            let stream = found.stream(here.into(), 1).expect("a stream");
            let file = std::fs::File::open("/dev/null").map_err(|e| e.raw_os_error());
            assert_eq!(file.err(), Some(Some(libc::EPERM)), "nothing else opens");
            drop(stream);
            return println!("opened");
        }
        let name = "capture::pipewire::tests::the_pictures_are_opened_behind_the_whole_fence";
        let done = std::process::Command::new(std::env::current_exe().expect("this program"))
            .args(["--exact", name, "--nocapture"])
            .env(INSIDE, "1")
            .output()
            .expect("it runs");
        let said = String::from_utf8_lossy(&done.stdout);
        let is_missing = said.contains("no PipeWire here");
        assert!(
            done.status.success() && (is_missing || said.contains("opened")),
            "{said}{}",
            String::from_utf8_lossy(&done.stderr)
        );
        if is_missing {
            let must = std::env::var_os("DESKWEAVE_TEST_PIPEWIRE").is_some();
            assert!(!must, "{said}");
            println!("not tried: no PipeWire here");
        }
    }
}
