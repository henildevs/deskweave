// SPDX-License-Identifier: GPL-3.0-only

//! The clipboard of Windows, on a thread of its own: the program that has copied something is asked for it, and
//! it may hang. The thread has a window that only gets messages. It hears of each change, reads and writes, and
//! sleeps in between. The daemon never waits for it without a limit.

use std::cell::{Cell, RefCell};
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::atomic::Ordering::{Relaxed, SeqCst};
use std::sync::atomic::{AtomicBool, AtomicIsize};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use log::{debug, warn};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::time::timeout;
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, GetLastError, GlobalFree, HANDLE, HWND, LPARAM, LRESULT, SetLastError,
    WPARAM,
};
use windows_sys::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, CountClipboardFormats, EmptyClipboard,
    GetClipboardData, GetClipboardOwner, GetClipboardSequenceNumber, IsClipboardFormatAvailable,
    OpenClipboard, RegisterClipboardFormatW, RemoveClipboardFormatListener, SetClipboardData,
};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GetProcessHeap, GlobalAlloc, GlobalLock, GlobalUnlock, HeapLock, HeapUnlock,
    HeapWalk, PROCESS_HEAP_ENTRY,
};
use windows_sys::Win32::System::SystemServices::{
    PROCESS_HEAP_ENTRY_BUSY, PROCESS_HEAP_ENTRY_MOVEABLE,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, HWND_MESSAGE,
    KillTimer, MSG, PostMessageW, RegisterClassW, SMTO_ABORTIFHUNG, SendMessageTimeoutW, SetTimer,
    WM_APP, WM_CLIPBOARDUPDATE, WM_CLOSE, WM_DESTROYCLIPBOARD, WM_NULL, WM_RENDERALLFORMATS,
    WM_RENDERFORMAT, WM_TIMER, WNDCLASSW,
};
use windows_sys::core::w;

use super::{Change, MAX_TEXT_BYTES, SharedImageConfig, dib};
use crate::windows_library::has_all;

/// From the daemon: something lies in the slot, or it is the end.
const LOOK: u32 = WM_APP;
/// From the daemon: what still waits for the clipboard must not come any more.
const FORGET: u32 = WM_APP + 1;
/// From the daemon: the picture that is there, once more.
const AGAIN: u32 = WM_APP + 2;
/// Our only timer.
const TIMER: usize = 1;
/// The numbers of Windows for text, and for a bitmap with the newest header.
const TEXT: u32 = 13;
const BITMAP: u32 = 17;
/// Letters have two bytes here and line ends two letters. Windows rounds up, too.
const MAX_WIDE_BYTES: usize = 4 * MAX_TEXT_BYTES + 4096;
/// One copy brings several messages, and right after the first one Windows sometimes lets nobody in.
const SETTLES_MS: u32 = 100;
/// Another program has the clipboard open, mostly for a moment: so often, with this time in between, ...
const SOON: u32 = 5;
const SOON_MS: u32 = 25;
/// ... and then so many times more.
const LATER: u32 = 10;
const LATER_MS: u32 = 1000;
/// Who has copied something and does not answer in this time would not give it to us either.
const ANSWER_MS: u32 = 200;
/// The daemon waits so long for the end of the thread.
const LAST_WAIT: Duration = Duration::from_millis(1500);

enum Content {
    Text(String),
    Png(Vec<u8>),
}

/// What the daemon and the thread both use.
struct Shared {
    /// For the clipboard. Something newer replaces what still lies here.
    slot: Mutex<Option<Content>>,
    /// 0: there is none now.
    window: AtomicIsize,
    is_off: AtomicBool,
    images: SharedImageConfig,
}

impl Shared {
    fn slot(&self) -> MutexGuard<'_, Option<Content>> {
        self.slot.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn post(&self, message: u32) {
        let window = self.window.load(SeqCst);
        if window != 0 {
            // SAFETY: Only numbers go over. If the window is gone, Windows refuses it.
            unsafe { PostMessageW(window as HWND, message, 0, 0) };
        }
    }
}

pub struct WindowsBackend {
    shared: Arc<Shared>,
    changes: UnboundedReceiver<Change>,
    pub has_ended: bool,
}

impl WindowsBackend {
    /// Does not wait for the thread. If that cannot work, `has_ended` says so.
    pub fn open(images: SharedImageConfig) -> Self {
        let (tell, changes) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared {
            slot: Mutex::default(),
            window: AtomicIsize::new(0),
            is_off: AtomicBool::new(false),
            images,
        });
        let theirs = Arc::clone(&shared);
        let run = move || run(theirs, tell);
        let started = thread::Builder::new()
            .name("clipboard".to_owned())
            .spawn(run);
        if let Err(e) = started {
            warn!("clipboard: no thread for it: {e}");
        }
        Self {
            shared,
            changes,
            has_ended: false,
        }
    }

    /// Dropping the future loses nothing. If the thread ends, the last change is an empty clipboard.
    pub async fn next_change(&mut self) -> Change {
        if self.has_ended {
            return std::future::pending().await;
        }
        let change = self.changes.recv().await;
        self.has_ended = change.is_none();
        change.unwrap_or_else(Change::empty)
    }

    pub fn set_text(&mut self, text: &str) {
        self.set(Content::Text(text.to_owned()));
    }

    pub fn set_image(&mut self, png: &[u8]) {
        self.set(Content::Png(png.to_vec()));
    }

    fn set(&mut self, content: Content) {
        *self.shared.slot() = Some(content);
        // What was copied before this is old now. While the slot is full, the thread sends nothing more.
        while self.changes.try_recv().is_ok() {}
        self.shared.post(LOOK);
    }

    /// Nothing that still waits for the clipboard gets there.
    pub fn drop_waiting(&self) {
        self.shared.slot().take();
        self.shared.post(FORGET);
    }

    /// The next change is the picture that is there now, or that there is none that we know.
    pub fn read_again(&self) {
        self.shared.post(AGAIN);
    }

    /// In case Windows did not tell of a change.
    pub fn look_again(&self) {
        self.shared.post(WM_CLIPBOARDUPDATE);
    }

    /// A thread that hangs is left alone. When it goes on, it sees that it is off.
    pub async fn close(mut self) {
        self.shared.is_off.store(true, SeqCst);
        self.shared.post(LOOK);
        let end = async { while self.changes.recv().await.is_some() {} };
        if timeout(LAST_WAIT, end).await.is_err() {
            debug!("clipboard: its thread hangs");
        }
    }
}

/// What the thread knows. No borrow and no lock is held during a call of Windows: some of them call
/// `on_message` again.
struct Here {
    window: HWND,
    shared: Arc<Shared>,
    tell: UnboundedSender<Change>,
    formats: Formats,
    /// The number of the clipboard when we looked last. Each change gives it a new one.
    number: Cell<u32>,
    to_read: Cell<bool>,
    /// With the number of the clipboard when it came.
    to_write: RefCell<Option<(Content, u32)>>,
    tries: Cell<u32>,
    /// The timer runs for something new.
    settles: Cell<bool>,
    /// Our picture in the clipboard, until somebody wants it as a bitmap.
    promised: RefCell<Option<Vec<u8>>>,
}

/// Those with a name, which Windows gives a number until the next start.
struct Formats {
    png: u32,
    /// Marks of secrets that only have to be there.
    marks: [u32; 2],
    /// Marks that say yes or no.
    history: u32,
    cloud: u32,
}

impl Formats {
    fn new() -> Self {
        // SAFETY: These names end with a zero.
        unsafe {
            Self {
                png: RegisterClipboardFormatW(w!("PNG")),
                marks: [
                    RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")),
                    RegisterClipboardFormatW(w!("Clipboard Viewer Ignore")),
                ],
                history: RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory")),
                cloud: RegisterClipboardFormatW(w!("CanUploadToCloudClipboard")),
            }
        }
    }
}

thread_local! {
    static HERE: RefCell<Option<Rc<Here>>> = const { RefCell::new(None) };
}

fn run(shared: Arc<Shared>, tell: UnboundedSender<Change>) {
    // One that hangs still has its window, and may still write. So the next one waits for its end.
    static ONLY_ONE: Mutex<()> = Mutex::new(());
    let _only_one = ONLY_ONE.lock().unwrap_or_else(PoisonError::into_inner);
    if shared.is_off.load(SeqCst) || !has_all(&["user32.dll"], &[]) {
        return;
    }
    let class = w!("deskweaved clipboard");
    // SAFETY: The name ends with a zero. The window belongs to this thread and lives until `DestroyWindow`.
    unsafe {
        let program = GetModuleHandleW(null());
        // The second time it is there already, and Windows refuses it.
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(on_message),
            hInstance: program,
            lpszClassName: class,
            ..WNDCLASSW::default()
        });
        // What is there now is not read: it may be an old password.
        let number = Cell::new(GetClipboardSequenceNumber());
        let parent = HWND_MESSAGE;
        let window = CreateWindowExW(
            0,
            class,
            null(),
            0,
            0,
            0,
            0,
            0,
            parent,
            null_mut(),
            program,
            null(),
        );
        let here = Rc::new(Here {
            window,
            shared,
            tell,
            formats: Formats::new(),
            number,
            to_read: Cell::new(false),
            to_write: RefCell::default(),
            tries: Cell::new(0),
            settles: Cell::new(false),
            promised: RefCell::default(),
        });
        HERE.set(Some(Rc::clone(&here)));
        if AddClipboardFormatListener(window) == 0 {
            warn!("clipboard: Windows gives us no window that hears of changes");
        } else {
            here.shared.window.store(window as isize, SeqCst);
            // Both can have come before this: something for us, and a copy that nobody told us of.
            here.take();
            here.has_news();
            let mut message = MSG::default();
            // It gives 0 for WM_QUIT, which any program can send. Only `is_off` ends this.
            while !here.shared.is_off.load(SeqCst)
                && GetMessageW(&raw mut message, null_mut(), 0, 0) != -1
            {
                DispatchMessageW(&raw const message);
            }
            here.shared.window.store(0, SeqCst);
            RemoveClipboardFormatListener(window);
        }
        // Now Windows asks for the bitmap that we have promised.
        DestroyWindow(window);
    }
    // Not with the thread itself: this wakes the daemon, and its waker needs what the thread keeps for it.
    HERE.set(None);
}

unsafe extern "system" fn on_message(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let here = HERE.with_borrow(Option::clone);
    match (message, here) {
        (LOOK, Some(here)) => here.take(),
        (FORGET, Some(here)) => drop(here.to_write.take()),
        (AGAIN, Some(here)) => here.read_again(),
        (WM_CLIPBOARDUPDATE, Some(here)) => here.has_news(),
        (WM_TIMER, Some(here)) => {
            // SAFETY: It is ours, and would come again and again.
            unsafe { KillTimer(window, TIMER) };
            here.settles.set(false);
            here.work();
        }
        // The clipboard is open, for the program that wants it.
        (WM_RENDERFORMAT, Some(here)) => here.render(),
        (WM_RENDERALLFORMATS, Some(here)) => here.render_at_the_end(),
        // Something else is there now. This also comes while we empty it ourselves.
        (WM_DESTROYCLIPBOARD, Some(here)) => drop(here.promised.take()),
        // Any program can send this one, and Windows would take our window away.
        (WM_CLOSE, _) => {}
        // SAFETY: These are the arguments that Windows gave us.
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
    0
}

impl Here {
    /// Takes what lies in the slot, and tries at once.
    fn take(&self) {
        let content = self.shared.slot().take();
        if let Some(content) = content {
            // SAFETY: Nothing goes in.
            let number = unsafe { GetClipboardSequenceNumber() };
            self.to_write.replace(Some((content, number)));
            self.tries.set(0);
            self.work();
        }
    }

    fn has_news(&self) {
        self.to_read.set(true);
        // A program that copies all the time does not put it off again and again.
        if !self.settles.replace(true) {
            self.tries.set(0);
            self.wait(SETTLES_MS);
        }
    }

    fn wait(&self, ms: u32) {
        // SAFETY: The window is ours. It replaces a timer that still runs.
        unsafe { SetTimer(self.window, TIMER, ms, None) };
    }

    /// Writing goes first. Else two computers could swap what they hold.
    fn work(&self) {
        if self.shared.is_off.load(SeqCst) || self.write() && self.read() {
            return;
        }
        let tries = self.tries.get() + 1;
        self.tries.set(tries);
        if tries < SOON {
            debug!("clipboard: another program keeps it, so we try again");
            self.wait(SOON_MS);
        } else if tries < SOON + LATER {
            self.wait(LATER_MS);
        } else {
            warn!("clipboard: another program keeps it for itself, so one copy is left out");
            self.to_write.take();
            self.to_read.set(false);
        }
    }

    fn open(&self) -> bool {
        // SAFETY: The window is ours. Without one, Windows would refuse what we put there.
        unsafe { OpenClipboard(self.window) != 0 }
    }

    fn is_ours(&self) -> bool {
        // SAFETY: Nothing goes in.
        unsafe { GetClipboardOwner() == self.window }
    }

    /// False: not now.
    fn write(&self) -> bool {
        let Some((content, number)) = self.to_write.take() else {
            return true;
        };
        if !self.open() {
            self.to_write.replace(Some((content, number)));
            return false;
        }
        // SAFETY: Nothing goes in, and we have opened it.
        unsafe {
            // While this waited, somebody has copied something here. That is newer.
            if GetClipboardSequenceNumber() == number || self.is_ours() {
                self.put(content);
            }
            CloseClipboard();
        }
        true
    }

    /// The clipboard is open. Without enough memory what is there stays.
    fn put(&self, content: Content) {
        let (format, main) = match &content {
            Content::Text(text) => {
                // In the daemon every line ends with one letter, see `Sync::on_remote`.
                let text = text.replace('\n', "\r\n");
                let wide = text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes);
                (TEXT, memory(&wide.collect::<Vec<u8>>()))
            }
            Content::Png(png) => (self.formats.png, memory(png)),
        };
        if main.is_null() {
            return;
        }
        // SAFETY: We have opened it. This can come back to `on_message`.
        unsafe { EmptyClipboard() };
        give(format, main);
        // Windows must not send to Microsoft what another device has copied.
        give(self.formats.cloud, memory(&[0; 4]));
        if let Content::Png(png) = content
            && dib::has_bitmap(&png)
        {
            // SAFETY: Nothing in place of the bitmap is a promise. Windows makes all other kinds from it.
            unsafe { SetClipboardData(BITMAP, null_mut()) };
            self.promised.replace(Some(png));
        }
    }

    /// The clipboard is open, by whoever wants the bitmap or by us.
    fn render(&self) {
        let png = self.promised.take();
        if let Some(bitmap) = png.and_then(|png| dib::from_png(&png)) {
            give(BITMAP, memory(&bitmap));
        }
    }

    fn render_at_the_end(&self) {
        for _ in 0..SOON {
            if self.open() {
                if self.is_ours() {
                    self.render();
                }
                // SAFETY: We have opened it.
                unsafe { CloseClipboard() };
                return;
            }
            thread::sleep(Duration::from_millis(SOON_MS.into()));
        }
    }

    /// False: not now.
    fn read(&self) -> bool {
        // SAFETY: Nothing goes in.
        let (number, owner) = unsafe { (GetClipboardSequenceNumber(), GetClipboardOwner()) };
        if !self.to_read.get() || number == self.number.get() || owner == self.window {
            self.to_read.set(false);
            return true;
        }
        if !lives(owner) || !self.open() {
            return false;
        }
        let (concealed, found) = self.copy();
        // SAFETY: We have opened it, each time.
        unsafe {
            // Our reading can have changed it, too.
            self.number.set(GetClipboardSequenceNumber());
            CloseClipboard();
            // Windows keeps a copy of what we have read in our memory, up to 160 MB, or a password. It lets go of
            // it when somebody who does not own the clipboard opens it once more. Microsoft does not promise
            // that; without it, the copy goes with the next change.
            if (concealed || !matches!(found, Found::Text(_))) && self.open() {
                CloseClipboard();
            }
        }
        self.to_read.set(false);
        let change = Change {
            concealed,
            ..found.into_change(self.shared.images.load(Relaxed))
        };
        // The clipboard gets something newer in a moment.
        let slot = self.shared.slot();
        if slot.is_none() {
            let _ = self.tell.send(change);
        }
        true
    }

    /// Somebody wants to see it. If another program keeps the clipboard just now, there is nothing to see.
    fn read_again(&self) {
        // SAFETY: Nothing goes in.
        let is_last =
            self.is_ours() || unsafe { GetClipboardSequenceNumber() } == self.number.get();
        // Else what is there is older than what a device has sent.
        let is_known = is_last && self.to_write.borrow().is_none();
        let mut change = Change {
            again: true,
            ..Change::default()
        };
        if is_known && self.open() {
            if has(self.formats.png) {
                change.image_png = data(self.formats.png, self.shared.images.load(Relaxed));
            }
            // SAFETY: We have opened it, each time. The second time is for Windows' own copy, see `read`.
            unsafe {
                CloseClipboard();
                if OpenClipboard(null_mut()) != 0 {
                    CloseClipboard();
                }
            }
        }
        // What a device has sent meanwhile is newer, and nobody waits for this any more.
        let slot = self.shared.slot();
        if slot.is_none() {
            let _ = self.tell.send(change);
        }
    }

    /// The clipboard is open. Only copies, because everybody else waits. Whether it is a secret, and the first of
    /// what we can use. Who does not give one thing is asked for no other: each can take 30 s.
    fn copy(&self) -> (bool, Found) {
        let mut concealed = self.formats.marks.into_iter().any(has);
        for mark in [self.formats.history, self.formats.cloud] {
            if has(mark) {
                match data(mark, MAX_WIDE_BYTES) {
                    Some(yes) => concealed |= yes.iter().take(4).all(|byte| *byte == 0),
                    None => return (true, Found::Other),
                }
            }
        }
        let largest = self.shared.images.load(Relaxed);
        // SAFETY: Nothing goes in.
        let found = if unsafe { CountClipboardFormats() } == 0 {
            Some(Found::Text(Vec::new()))
        } else if has(TEXT) {
            data(TEXT, MAX_WIDE_BYTES).map(Found::Text)
        } else if largest > 0 && has(self.formats.png) {
            // A number in place of a picture can also be the address of something that is ours.
            data(self.formats.png, largest)
                .filter(|png| {
                    let is_png = png.starts_with(b"\x89PNG\r\n\x1a\n");
                    is_png || {
                        debug!("clipboard: skipped a PNG that is none");
                        false
                    }
                })
                .map(Found::Png)
        } else if largest > 0 && has(BITMAP) {
            data(BITMAP, dib::MAX_BYTES).map(Found::Bitmap)
        } else {
            None
        };
        (concealed, found.unwrap_or(Found::Other))
    }
}

/// As it was in the clipboard.
enum Found {
    Text(Vec<u8>),
    Png(Vec<u8>),
    Bitmap(Vec<u8>),
    Other,
}

impl Found {
    fn into_change(self, largest: usize) -> Change {
        let (text, image_png) = match self {
            Self::Text(bytes) => {
                let letters = bytes
                    .as_chunks()
                    .0
                    .iter()
                    .map(|letter| u16::from_le_bytes(*letter));
                let letters: Vec<u16> = letters.take_while(|letter| *letter != 0).collect();
                let text = String::from_utf16_lossy(&letters);
                (Some(text.replace("\r\n", "\n")), None)
            }
            Self::Png(png) => (None, Some(png)),
            Self::Bitmap(bitmap) => (None, dib::to_png(&bitmap, largest)),
            Self::Other => (None, None),
        };
        Change {
            text,
            image_png,
            concealed: false,
            ..Change::default()
        }
    }
}

/// Whether the program that has copied something still answers. Nobody owns what a program without a window or
/// one that has ended left there.
fn lives(owner: HWND) -> bool {
    let mut answer = 0;
    // SAFETY: Only numbers go over, and `answer` takes one. Windows says no if the other program has more
    // rights than we do. It may live. An old error must not say that.
    owner.is_null()
        || unsafe {
            SetLastError(0);
            SendMessageTimeoutW(
                owner,
                WM_NULL,
                0,
                0,
                SMTO_ABORTIFHUNG,
                ANSWER_MS,
                &raw mut answer,
            ) != 0
                || GetLastError() == ERROR_ACCESS_DENIED
        }
}

fn has(format: u32) -> bool {
    // SAFETY: Only a number goes in.
    unsafe { IsClipboardFormatAvailable(format) != 0 }
}

/// The clipboard is open. None if its owner does not give it, if it is no memory, or larger than `most` or than
/// what we can get.
fn data(format: u32, most: usize) -> Option<Vec<u8>> {
    // SAFETY: Only a number goes in.
    copy_of(unsafe { GetClipboardData(format) }, most)
}

/// For a format with a name, Windows gives us whatever number its owner has put there. What takes such a number
/// (`HeapValidate`, `GlobalSize`) ends the process for a wrong one. So it is only compared: Windows makes its copy for
/// us in our heap, and tells us of each block in there. All other threads wait for the lock, so only the list is read
/// under it. A number can be a block of another thread, which is gone a moment later: so Windows copies, and says no if
/// it cannot. What we gave to the clipboard ourselves comes back as it was, see `memory`: such a block has a number of
/// its own, which the list names, too.
fn copy_of(number: HANDLE, most: usize) -> Option<Vec<u8>> {
    // SAFETY: The list is read under the lock. Windows checks where it copies from. `bytes` has room for `size`, and
    // gets its length when all of them are written.
    unsafe {
        let heap = GetProcessHeap();
        if HeapLock(heap) == 0 {
            return None;
        }
        let (mut block, mut is_there) = (PROCESS_HEAP_ENTRY::default(), false);
        while !is_there && HeapWalk(heap, &raw mut block) != 0 {
            let is = |flag| u32::from(block.wFlags) & flag != 0;
            // The number is filled in for those only.
            let is_ours = is(PROCESS_HEAP_ENTRY_MOVEABLE) && block.Anonymous.Block.hMem == number;
            is_there = is(PROCESS_HEAP_ENTRY_BUSY) && (block.lpData == number || is_ours);
        }
        HeapUnlock(heap);
        let size = if is_there { block.cbData as usize } else { 0 };
        let (mut bytes, mut copied) = (Vec::<u8>::new(), 0);
        let fits = (1..=most).contains(&size) && bytes.try_reserve_exact(size).is_ok();
        let to = bytes.as_mut_ptr().cast();
        if !fits
            || ReadProcessMemory(GetCurrentProcess(), block.lpData, to, size, &raw mut copied) == 0
            || copied != size
        {
            debug!("clipboard: skipped {size} bytes (0: no memory; allowed: {most})");
            return None;
        }
        bytes.set_len(size);
        Some(bytes)
    }
}

/// A copy in the kind of memory that the clipboard wants. Null if there is not enough.
fn memory(bytes: &[u8]) -> HANDLE {
    // SAFETY: The new memory has room for all bytes, and nobody else knows it yet.
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
        let start = GlobalLock(memory).cast::<u8>();
        if start.is_null() {
            GlobalFree(memory);
            return null_mut();
        }
        start.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
        GlobalUnlock(memory);
        memory
    }
}

/// Gives the memory to the clipboard, which is open.
fn give(format: u32, memory: HANDLE) {
    // SAFETY: It is from `memory`, or null, and nobody uses it after this. When the clipboard takes it, it
    // belongs to Windows.
    unsafe {
        if !memory.is_null() && SetClipboardData(format, memory).is_null() {
            GlobalFree(memory);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use windows_sys::Win32::System::Memory::{
        HeapAlloc, HeapCreate, PAGE_NOACCESS, VirtualProtect,
    };

    use super::*;

    /// As another program does it.
    fn copy(text: &str) {
        let wide: Vec<u8> = text
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .chain([0; 2])
            .collect();
        let start = Instant::now();
        // SAFETY: The window is of a class of Windows, lives until the end, and `memory` makes the right kind.
        unsafe {
            let (class, no) = (w!("STATIC"), null_mut());
            let window = CreateWindowExW(
                0,
                class,
                null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                no,
                no,
                null(),
            );
            while OpenClipboard(window) == 0 {
                assert!(start.elapsed() < Duration::from_secs(10), "never free");
                thread::sleep(Duration::from_millis(10));
            }
            EmptyClipboard();
            give(TEXT, memory(&wide));
            CloseClipboard();
            DestroyWindow(window);
        }
    }

    fn has_a_clipboard(test: &str) -> bool {
        let is_there = std::env::var("DESKWEAVE_TEST_CLIPBOARD").as_deref() == Ok("windows");
        if !is_there {
            println!("{test}: skipped (set DESKWEAVE_TEST_CLIPBOARD=windows)");
        }
        is_there
    }

    async fn wait_until(is_so: impl Fn() -> bool) {
        let so = async {
            while !is_so() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        assert!(timeout(Duration::from_secs(10), so).await.is_ok());
    }

    #[test]
    fn only_a_block_of_our_heap_that_is_in_use_is_read() {
        let block = vec![7_u8; 1001];
        let start = block.as_ptr();
        assert_eq!(copy_of(start as HANDLE, 1001).as_ref(), Some(&block));
        assert_eq!(copy_of(start as HANDLE, 1000), None, "too large");
        // SAFETY: The lock keeps all as it is, and nothing is read here.
        let (unused, other) = unsafe {
            let heap = GetProcessHeap();
            HeapLock(heap);
            let mut part = PROCESS_HEAP_ENTRY::default();
            while HeapWalk(heap, &raw mut part) != 0
                && u32::from(part.wFlags) & PROCESS_HEAP_ENTRY_BUSY != 0
            {}
            // The list also names what is free, and larger areas of which not all can be read.
            assert!(part.cbData > 0, "all is in use, so this tests nothing");
            let read = copy_of(part.lpData, usize::MAX);
            HeapUnlock(heap);
            (read, HeapAlloc(HeapCreate(0, 0, 0), 0, 1000))
        };
        assert_eq!(unused, None, "not in use");
        let ours = copy_of as *const () as usize & !15;
        let stack = (&raw const block).addr() & !15;
        for number in [
            0,
            0x10,
            0x18,
            0x7ffe_0100,
            0x7ffe_0108,
            usize::MAX,
            other.addr(),
            ours,
            stack,
            start.addr() + 1,
            start.addr() + 16,
            start.addr() - 16,
        ] {
            let number = std::ptr::without_provenance_mut(number);
            assert_eq!(copy_of(number, 9_999_999), None, "{number:p}");
        }
    }

    #[test]
    fn what_we_gave_to_the_clipboard_ourselves_is_read() {
        let bytes = vec![7_u8; 3_000_001];
        let ours = memory(&bytes);
        assert!(copy_of(ours, bytes.len()).as_ref() == Some(&bytes));
        assert_eq!(copy_of(ours, 3_000_000), None, "too large");
        // SAFETY: It is from `memory`, and nobody else has it. After this only its number is compared.
        unsafe { GlobalFree(ours) };
        assert_eq!(copy_of(ours, bytes.len()), None, "not in use");
    }

    /// As when another thread frees it: it is in the list, and a moment later it cannot be read.
    #[test]
    fn a_block_that_cannot_be_read_any_more_does_no_harm() {
        let block = vec![7_u8; 5_000_000];
        let middle = block.as_ptr().wrapping_add(2_500_000).cast();
        let (mut before, mut none) = (0, 0);
        // SAFETY: The page is in the middle of our block, and nobody else reads it until it is as before.
        let read = unsafe {
            assert_ne!(VirtualProtect(middle, 1, PAGE_NOACCESS, &raw mut before), 0);
            let read = copy_of(block.as_ptr() as HANDLE, block.len());
            assert_ne!(VirtualProtect(middle, 1, before, &raw mut none), 0);
            read
        };
        assert_eq!(read, None);
        assert!(copy_of(block.as_ptr() as HANDLE, block.len()) == Some(block));
    }

    #[tokio::test]
    async fn what_is_old_or_too_late_goes_nowhere() {
        if !has_a_clipboard("old_or_late") {
            return;
        }
        let quiet = Duration::from_millis(700);
        let mut backend = WindowsBackend::open(SharedImageConfig::default());
        wait_until(|| backend.shared.window.load(SeqCst) != 0).await;
        // A device sends something while an older copy waits for the daemon.
        copy("waits for the daemon");
        wait_until(|| !backend.changes.is_empty()).await;
        backend.set_text("from a device");
        let next = timeout(quiet, backend.next_change()).await;
        assert!(next.is_err(), "{next:?}");
        // And while the thread reads one.
        *backend.shared.slot() = Some(Content::Text("newer".to_owned()));
        copy("is read now");
        let next = timeout(quiet, backend.next_change()).await;
        assert!(next.is_err(), "{next:?}");

        // SAFETY: Nothing goes in.
        let number = || unsafe { GetClipboardSequenceNumber() };
        let before = number();
        backend.shared.is_off.store(true, SeqCst);
        backend.set_text("too late");
        backend.close().await;
        assert_eq!(number(), before, "written after it was turned off");
    }

    #[tokio::test]
    async fn a_change_that_windows_does_not_tell_is_found_when_we_look_again() {
        if !has_a_clipboard("look_again") {
            return;
        }
        let long = Duration::from_secs(10);
        let mut backend = WindowsBackend::open(SharedImageConfig::default());
        copy("before");
        // The thread listens as soon as it hears of a copy. The first ones may come too early.
        let first = async {
            loop {
                if let Ok(change) = timeout(Duration::from_millis(500), backend.next_change()).await
                {
                    break change;
                }
                copy("listens");
            }
        };
        assert!(timeout(long, first).await.is_ok());
        let quiet = Duration::from_millis(700);
        while timeout(quiet, backend.next_change()).await.is_ok() {}
        let window = backend.shared.window.load(SeqCst) as HWND;
        // SAFETY: Only a number goes in.
        assert_ne!(unsafe { RemoveClipboardFormatListener(window) }, 0);
        copy("untold");
        let next = timeout(quiet, backend.next_change()).await;
        assert!(next.is_err(), "Windows told it, so this tests nothing");
        for text in [Some("untold"), None] {
            backend.look_again();
            let next = timeout(
                if text.is_some() { long } else { quiet },
                backend.next_change(),
            )
            .await;
            assert_eq!(next.ok().and_then(|change| change.text).as_deref(), text);
        }
        backend.close().await;
    }
}
