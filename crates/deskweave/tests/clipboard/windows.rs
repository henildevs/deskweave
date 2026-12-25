// SPDX-License-Identifier: GPL-3.0-only

//! The clipboard as other programs of Windows use it, and what only Windows does in its own way.

use std::os::windows::io::AsRawHandle;
use std::ptr::{null, null_mut};
use std::sync::MutexGuard;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::SeqCst;

use png::{ColorType, Decoder};
use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation};
use windows_sys::Win32::Foundation::{GlobalFree, HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CBM_INIT, CreateDIBitmap, DIB_RGB_COLORS, GetDC, ReleaseDC,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::Threading::GetProcessHandleCount;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowExW, GWLP_WNDPROC,
    GetMessageW, GetWindowThreadProcessId, HWND_MESSAGE, MSG, PostMessageW, SetWindowLongPtrW,
    WM_CLOSE, WM_QUIT, WM_RENDERFORMAT,
};
use windows_sys::core::w;

use super::*;

pub const TEXT: u32 = 13;
/// Bitmaps with the short header. Windows makes them from those with the newest.
const BITMAP: u32 = 8;
/// Those that the daemon reads.
const NEWEST: u32 = 17;
/// A bitmap that only the screen of this computer knows.
const OF_THE_SCREEN: u32 = 2;
/// So much longer than `GetClipboardData` waits for a program that hangs.
const HANGS: Duration = Duration::from_secs(60);

pub fn format(name: &str) -> u32 {
    let name = deskweave_core::pipe::wide(name);
    // SAFETY: The name ends with a zero.
    unsafe { RegisterClipboardFormatW(name.as_ptr()) }
}

/// As Windows keeps a text.
pub fn wide(text: &str) -> Vec<u8> {
    let letters = text.encode_utf16().chain([0]);
    letters.flat_map(u16::to_le_bytes).collect()
}

/// Another program with a window. It lives in the thread that makes it, and hears nothing there.
struct Program(HWND);

impl Program {
    fn new() -> Self {
        // SAFETY: The class is of Windows itself, and ends with a zero.
        let window = unsafe {
            let (class, no) = (w!("STATIC"), null_mut());
            CreateWindowExW(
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
            )
        };
        assert!(!window.is_null());
        Self(window)
    }

    fn try_open(&self) -> Option<Open> {
        // SAFETY: The window is ours.
        (unsafe { OpenClipboard(self.0) } != 0).then_some(Open)
    }

    fn open(&self) -> Open {
        let mut open = None;
        wait_until("the clipboard is free", || {
            open = self.try_open();
            open.is_some()
        });
        open.expect("just opened")
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        // SAFETY: It is ours, and of this thread.
        unsafe { DestroyWindow(self.0) };
    }
}

/// Nobody else can use the clipboard meanwhile.
struct Open;

impl Open {
    /// Null in place of the content is a promise.
    fn copy(&self, items: &[(u32, Option<&[u8]>)]) {
        // SAFETY: The clipboard is open. It takes the memory over, which has room for all bytes.
        unsafe {
            assert_ne!(EmptyClipboard(), 0);
            for (format, bytes) in items {
                let mut memory = null_mut();
                if let Some(bytes) = bytes {
                    memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
                    let start = GlobalLock(memory).cast::<u8>();
                    start.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
                    GlobalUnlock(memory);
                }
                if SetClipboardData(*format, memory).is_null() && !memory.is_null() {
                    GlobalFree(memory);
                    panic!("format {format}");
                }
            }
        }
    }

    fn paste(&self, format: u32) -> Option<Vec<u8>> {
        // SAFETY: The clipboard is open, so the memory stays, and it has so many bytes.
        unsafe {
            let memory = GetClipboardData(format);
            let start = GlobalLock(memory).cast::<u8>();
            let bytes = !start.is_null() && GlobalSize(memory) > 0;
            let bytes =
                bytes.then(|| std::slice::from_raw_parts(start, GlobalSize(memory)).to_vec());
            GlobalUnlock(memory);
            bytes
        }
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: Nothing goes in.
        unsafe { CloseClipboard() };
    }
}

pub fn copy(items: &[(u32, &[u8])]) {
    let items: Vec<_> = items
        .iter()
        .map(|(format, bytes)| (*format, Some(*bytes)))
        .collect();
    let program = Program::new();
    program.open().copy(&items);
}

pub fn copy_a_secret(text: &str) {
    let mark = format("ExcludeClipboardContentFromMonitorProcessing");
    copy(&[(TEXT, &wide(text)), (mark, &[1])]);
}

pub fn paste(format: u32) -> Option<Vec<u8>> {
    Program::new().open().paste(format)
}

pub fn text() -> String {
    let bytes = paste(TEXT).unwrap_or_default();
    let letters = bytes.as_chunks().0.iter().map(|b| u16::from_le_bytes(*b));
    let letters: Vec<u16> = letters.take_while(|letter| *letter != 0).collect();
    String::from_utf16(&letters).expect("letters")
}

/// The windows for the clipboard that this daemon has.
fn windows(daemon: &DaemonGuard) -> Vec<HWND> {
    let (mut last, mut all) = (null_mut(), Vec::new());
    loop {
        let mut process = 0;
        // SAFETY: The name ends with a zero, and `process` takes a number.
        unsafe {
            last = FindWindowExW(HWND_MESSAGE, last, w!("deskweaved clipboard"), null());
            GetWindowThreadProcessId(last, &raw mut process);
        }
        if last.is_null() {
            return all;
        }
        if Some(process) == daemon.pid() {
            all.push(last);
        }
    }
}

/// From then on it notices each copy.
pub fn wait_for_its_window(daemon: &DaemonGuard) {
    wait_until("a window for the clipboard", || windows(daemon).len() == 1);
}

/// Only the daemon writes it, together with each content. This asks no other program.
fn has_the_mark_of_the_daemon() -> bool {
    let mark = format("CanUploadToCloudClipboard");
    // SAFETY: Only a number goes in.
    unsafe { IsClipboardFormatAvailable(mark) != 0 }
}

fn number() -> u32 {
    // SAFETY: Nothing goes in.
    unsafe { GetClipboardSequenceNumber() }
}

struct Test {
    daemon: DaemonGuard,
    peer: RawPeer,
    ports: (u16, u16),
    _alone: MutexGuard<'static, ()>,
}

impl Test {
    fn start(name: &str) -> Option<Self> {
        require_mode(name)?;
        let alone = CLIP_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let ports = free_payload_port_range();
        let daemon = DaemonGuard::start(DaemonOptions {
            payload_port_min: Some(ports.0),
            payload_port_max: Some(ports.1),
            allow: &["clipboard"],
            ..Default::default()
        });
        let addr = SocketAddr::from(([127, 0, 0, 1], daemon.tcp_port));
        let mut peer = RawPeer::connect(addr, &"8".repeat(32), "WinPeer");
        peer.pair_with(&daemon);
        Some(Self {
            daemon,
            peer,
            ports,
            _alone: alone,
        })
    }

    /// The next thing that comes over, text or not.
    fn gets(&self) -> String {
        let packet = self
            .peer
            .recv_clipboard(common::WAIT_TIMEOUT)
            .expect("something copied");
        packet.body_str("content").unwrap_or("no text").to_owned()
    }

    fn gets_nothing(&self) {
        let packet = self.peer.recv_clipboard(Duration::from_millis(700));
        assert!(packet.is_none(), "{:?}", packet.map(|p| p.packet_type));
    }

    fn sends(&self, text: &str) {
        self.peer.send(&Packet::clipboard(text));
    }

    fn sends_a_picture(&self, png: &[u8]) {
        let sent = self.peer.offer_payload("1.png", png.to_vec(), self.ports.0);
        sent.join().expect("fetched");
        let is_there = || paste(format("PNG")).as_deref() == Some(png);
        wait_until("the picture", is_there);
    }

    /// The next one, which was copied here.
    fn gets_a_picture(&mut self) -> Vec<u8> {
        let is_picture = |p: &Packet| p.packet_type == packet::TYPE_CLIPBOARD_FILE;
        let packet = self.peer.recv_matching(common::WAIT_TIMEOUT, is_picture);
        let limits = deskweave::payload::PayloadLimits {
            port_min: self.ports.0,
            port_max: self.ports.1,
            timeout: Duration::from_secs(5),
        };
        self.peer
            .fetch_payload(&packet.expect("a picture"), &limits)
    }

    /// The daemon has this text of a device. It may not be in the clipboard yet.
    fn shows(&self, text: &str) {
        let args = || Map::from_iter([("show".to_owned(), json!(true))]);
        let status = || self.daemon.ipc_call("clipboard", args()).result;
        wait_until("the daemon has it", || {
            status().expect("status")["text"] == text
        });
    }

    fn last(&self) -> String {
        let status = self.daemon.ipc_call("clipboard", Map::new()).result;
        status.expect("status")["last"]["kind"]
            .as_str()
            .expect("a kind")
            .to_owned()
    }

    fn last_is(&self, kind: &str) {
        wait_until(kind, || self.last() == kind);
    }

    /// Something else is what was copied last. So the next one is noticed, whatever it is.
    fn copies_text(&self, text: &str) {
        copy(&[(TEXT, &wide(text))]);
        assert_eq!(self.gets(), text);
    }

    /// So often it tried and could not.
    fn tries(&self) -> usize {
        let log = self.daemon.stderr_text();
        log.matches("another program keeps it, so we try again")
            .count()
    }

    fn sends_while_it_is_open(&self, text: &str) {
        let before = self.tries();
        self.sends(text);
        wait_until("it waits", || self.tries() > before);
    }

    /// The daemon has not read it yet.
    fn copies_and_keeps_it_open(&self, program: &Program, text: &str) -> Open {
        loop {
            let before = self.tries();
            copy(&[(TEXT, &wide(text))]);
            let open = program.open();
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(1) {
                if self.tries() > before {
                    return open;
                }
                thread::sleep(Duration::from_millis(5));
            }
            // This computer was too slow, so the daemon came first.
            drop(open);
            assert_eq!(self.gets(), text);
            self.copies_text("once more");
        }
    }
}

#[test]
fn text_keeps_its_lines_and_all_letters() {
    let Some(test) = Test::start("text_keeps_its_lines_and_all_letters") else {
        return;
    };
    copy(&[(TEXT, &wide("one\r\ntwo\n\r\n\u{e9}\u{1f600}\0rest"))]);
    assert_eq!(test.gets(), "one\ntwo\n\n\u{e9}\u{1f600}");

    // The other device may be one with Windows, too.
    test.sends("a\nb\r\n\u{e9}\u{1f600}");
    let here = "a\r\nb\r\n\u{e9}\u{1f600}";
    wait_until("the text", || text() == here);
    let to_cloud = paste(format("CanUploadToCloudClipboard"));
    assert_eq!(to_cloud.expect("a mark"), [0; 4]);
    copy(&[(TEXT, &wide(here))]);
    test.gets_nothing();
    let before = number();
    test.sends("a\nb\r\n\u{e9}\u{1f600}");
    test.gets_nothing();
    assert_eq!(number(), before, "the same is not written again");
}

#[test]
fn each_mark_of_a_secret_counts() {
    let Some(test) = Test::start("each_mark_of_a_secret_counts") else {
        return;
    };
    for (mark, value, is_secret) in [
        ("ExcludeClipboardContentFromMonitorProcessing", 1_u32, true),
        ("Clipboard Viewer Ignore", 1, true),
        ("CanIncludeInClipboardHistory", 0, true),
        ("CanUploadToCloudClipboard", 0, true),
        ("CanIncludeInClipboardHistory", 1, false),
        ("CanUploadToCloudClipboard", 1, false),
    ] {
        let value = value.to_le_bytes();
        copy(&[(TEXT, &wide("a password")), (format(mark), &value)]);
        if is_secret {
            test.last_is("hidden");
        } else {
            assert_eq!(test.gets(), "a password", "{mark}");
        }
        test.copies_text(mark); // and nothing before it
    }
    // Who does not say what the mark says gives nothing else either.
    let mark = (format("CanIncludeInClipboardHistory"), None);
    copied_by_one_that_answers(vec![(TEXT, Some(wide("a password"))), mark], None);
    test.last_is("hidden");
    test.copies_text("end");
}

#[test]
fn the_largest_and_one_more() {
    let Some(test) = Test::start("the_largest_and_one_more") else {
        return;
    };
    let largest = "\n".repeat(262_144);
    copy(&[(TEXT, &wide(&largest.replace('\n', "\r\n")))]);
    assert!(test.gets() == largest);
    for bytes in [wide(&"x".repeat(262_145)), vec![1; 5_000_000]] {
        copy(&[(TEXT, &bytes)]);
        test.last_is("other");
        test.copies_text(&format!("after {} bytes", bytes.len()));
    }

    let png = |size| {
        let mut png = TINY_PNG.to_vec();
        png.resize(size, 7);
        png
    };
    copy(&[(format("PNG"), &png(10 << 20))]);
    test.last_is("image");
    assert_eq!(test.gets(), "no text");
    test.copies_text("between");
    copy(&[(format("PNG"), &png((10 << 20) + 1))]);
    test.last_is("other");
    test.copies_text("after it");
    copy(&[]);
    test.last_is("none");
}

#[test]
fn of_fifty_copies_the_last_one_arrives() {
    let Some(test) = Test::start("of_fifty_copies_the_last_one_arrives") else {
        return;
    };
    for n in 1..=50 {
        copy(&[(TEXT, &wide(&n.to_string()))]);
    }
    while test.gets() != "50" {}
    test.gets_nothing();
    // A program that copies all the time does not put it off for ever.
    let start = Instant::now();
    while test.peer.recv_clipboard(Duration::from_millis(5)).is_none() {
        assert!(start.elapsed() < common::WAIT_TIMEOUT, "nothing comes");
        copy(&[(TEXT, &wide(&format!("{:?}", start.elapsed())))]);
    }
}

#[test]
fn what_was_there_before_goes_to_nobody() {
    if require_mode("what_was_there_before_goes_to_nobody").is_none() {
        return;
    }
    copy(&[(TEXT, &wide("old"))]);
    let test = Test::start("").expect("the mode");
    copy(&[(TEXT, &wide("new"))]);
    assert_eq!(test.gets(), "new");
}

/// The pixels of a bitmap with 32 bits and the short header, from above.
fn pixels(bitmap: &[u8], width: usize) -> Vec<[u8; 3]> {
    let start = 40 + if bitmap[16] == 3 { 12 } else { 0 };
    let rows = bitmap[start..].chunks(width * 4).rev();
    let pixel = |p: &[u8]| [p[2], p[1], p[0]];
    rows.flat_map(|row| row.chunks(4).map(pixel)).collect()
}

fn decoded(png: &[u8]) -> Vec<[u8; 3]> {
    let mut reader = Decoder::new(std::io::Cursor::new(png))
        .read_info()
        .expect("a PNG");
    let mut bytes = vec![0; reader.output_buffer_size().expect("small")];
    let info = reader.next_frame(&mut bytes).expect("pixels");
    assert!(matches!(info.color_type, ColorType::Rgb | ColorType::Rgba));
    let pixels = bytes.chunks(info.color_type.samples());
    pixels.map(|p| [p[0], p[1], p[2]]).collect()
}

/// A header with 32 bits, and the pixels.
fn bitmap(width: u32, height: u32) -> Vec<u8> {
    let numbers = [40, width, height, 1 | 32 << 16, 0, 0, 0, 0, 0, 0];
    let mut bitmap: Vec<u8> = numbers.into_iter().flat_map(u32::to_le_bytes).collect();
    let count = width as usize * height as usize;
    bitmap.resize(40 + count * 4, 0);
    for (n, pixel) in bitmap[40..].as_chunks_mut().0.iter_mut().enumerate() {
        *pixel = u32::to_le_bytes((n as u32).wrapping_mul(0x04_2f11) & 0xff_ffff);
    }
    bitmap
}

#[test]
fn a_bitmap_goes_out_as_png_and_a_png_can_be_pasted_as_bitmap() {
    let Some(mut test) = Test::start("a_bitmap_goes_out_as_png") else {
        return;
    };
    let sent = bitmap(3, 2);
    copy(&[(BITMAP, &sent)]);
    assert_eq!(decoded(&test.gets_a_picture()), pixels(&sent, 3));

    // More pixels than allowed.
    copy(&[(BITMAP, &bitmap(1, 40_000_001))]);
    test.last_is("other");

    test.sends_a_picture(TINY_PNG);
    let pasted = paste(BITMAP).expect("a bitmap");
    assert_eq!(pixels(&pasted, 4), decoded(TINY_PNG));
    test.gets_nothing();

    // Now the promise is open when the daemon ends. The same bytes would not be written again.
    let other = [TINY_PNG, b"other"].concat();
    test.sends_a_picture(&other);
    test.daemon.stop();
    let pasted = paste(BITMAP).expect("a bitmap without the daemon");
    assert_eq!(pixels(&pasted, 4), decoded(TINY_PNG));
    assert_eq!(paste(format("PNG")), Some(other));
}

/// Windows makes the kind that the daemon reads from these, and then the masks stand there twice.
#[test]
fn a_bitmap_of_the_screen_and_one_with_masks_have_the_right_pixels() {
    let Some(mut test) = Test::start("a_bitmap_of_the_screen") else {
        return;
    };
    let sent = bitmap(5, 3);
    {
        let program = Program::new();
        let open = program.open();
        open.copy(&[]);
        // SAFETY: The header says how many pixels follow it. The clipboard is open and takes the bitmap over.
        unsafe {
            let screen = GetDC(null_mut());
            let (header, pixels) = (sent.as_ptr(), sent[40..].as_ptr());
            let bitmap = CreateDIBitmap(
                screen,
                header.cast(),
                CBM_INIT as u32,
                pixels.cast(),
                header.cast(),
                DIB_RGB_COLORS,
            );
            ReleaseDC(null_mut(), screen);
            assert!(!SetClipboardData(OF_THE_SCREEN, bitmap).is_null());
        }
    }
    assert_eq!(decoded(&test.gets_a_picture()), pixels(&sent, 5));

    for (width, is_from_below) in [(6, true), (7, false)] {
        let mut sent = bitmap(width, 3);
        sent[16] = 3;
        let masks = [0x00ff_0000_u32, 0xff00, 0xff].map(u32::to_le_bytes);
        sent.splice(40..40, masks.concat());
        let mut expected = pixels(&sent, width as usize);
        if !is_from_below {
            sent[8..12].copy_from_slice(&(-3_i32).to_le_bytes());
            let rows = expected.chunks(width as usize).rev();
            expected = rows.flatten().copied().collect();
        }
        copy(&[(BITMAP, &sent)]);
        assert_eq!(decoded(&test.gets_a_picture()), expected, "{width}");
    }
}

/// As a program can do it that goes around `SetClipboardData`. The clipboard is open.
fn give_a_number(format: u32, number: usize) {
    /// The last one: whether it is memory, and whether the clipboard gets a new number.
    type Give = unsafe extern "system" fn(u32, HANDLE, *const [i32; 2]) -> HANDLE;
    // SAFETY: The names end with a zero, and the function takes these arguments. Nobody uses the number as memory.
    unsafe {
        let library = GetModuleHandleW(w!("win32u.dll"));
        let give = GetProcAddress(library, c"NtUserSetClipboardData".as_ptr().cast());
        let give: Give = std::mem::transmute(give.expect("Windows has it"));
        let number = std::ptr::without_provenance_mut(number);
        assert!(!give(format, number, &[0, 1]).is_null());
    }
}

/// Which of its two kinds of heap Windows has given to the daemon. No call tells that of another process, so this looks
/// at the places where debuggers find it, too.
fn heap(daemon: &DaemonGuard) -> &'static str {
    let process = daemon.child.as_ref().expect("a daemon").as_raw_handle();
    let read = |from: usize| {
        let mut number = 0_usize;
        let (from, to) = (std::ptr::without_provenance(from), (&raw mut number).cast());
        // SAFETY: The process is ours, `number` has this size, and Windows checks where it comes from.
        assert_ne!(
            unsafe { ReadProcessMemory(process, from, to, 8, null_mut()) },
            0
        );
        number
    };
    // The second of these numbers is where Windows keeps what it knows of the process.
    let mut facts = [0_usize; 6];
    // SAFETY: The process is ours, and `facts` has this size.
    let answer = unsafe {
        let (to, size) = (facts.as_mut_ptr().cast(), size_of_val(&facts) as u32);
        NtQueryInformationProcess(process, ProcessBasicInformation, to, size, null_mut())
    };
    assert_eq!(answer, 0);
    match read(read(facts[1] + 0x30) + 0x10) as u32 {
        0xddee_ddee => "segment",
        0xffee_ffee => "older",
        other => panic!("no kind that we know: {other:x}"),
    }
}

#[test]
fn what_other_programs_do_to_it_does_not_end_the_daemon() {
    let Some(test) = Test::start("what_other_programs_do_to_it") else {
        return;
    };
    // `windows-tests.ps1` looks for this line.
    println!("heap of the daemon: {}", heap(&test.daemon));
    // In place of memory, a number: an address that every program can read, one that looks like memory that can be
    // moved, some that nobody can read, and one in a library that lies at the same place in all programs.
    // SAFETY: The name ends with a zero.
    let library = unsafe { GetModuleHandleW(w!("ntdll.dll")) }.addr();
    let numbers = [
        0x7ffe_0100,
        0x7ffe_0108,
        0x7ffe_0030, // no zeros: as a mark it would say "yes"
        0x10,
        0x18,
        library,
        usize::MAX,
    ];
    let (mark, png) = (format("CanUploadToCloudClipboard"), format("PNG"));
    for number in numbers {
        for (name, kind) in [
            (mark, "hidden"),
            (png, "other"),
            (TEXT, "other"),
            (NEWEST, "other"),
        ] {
            let program = Program::new();
            let open = program.open();
            if kind == "hidden" {
                open.copy(&[(TEXT, Some(&wide("a password")))]);
            } else {
                open.copy(&[]);
            }
            give_a_number(name, number);
            drop(open);
            drop(program); // it would not answer
            test.last_is(kind);
            test.copies_text(&format!("after {name} {number}"));
        }
    }
    // Memory, but no picture.
    copy(&[(png, b"a password")]);
    test.last_is("other");
    test.copies_text("after no picture");
    for window in windows(&test.daemon) {
        for message in [WM_CLOSE, WM_QUIT] {
            // SAFETY: Only numbers go over.
            assert_ne!(unsafe { PostMessageW(window, message, 0, 0) }, 0);
        }
    }
    test.copies_text("it still has its window");
}

fn memory(daemon: &DaemonGuard) -> usize {
    let process = daemon.child.as_ref().expect("a daemon").as_raw_handle();
    let mut memory = PROCESS_MEMORY_COUNTERS::default();
    let size = size_of_val(&memory) as u32;
    // SAFETY: The process is ours, and `memory` has this size.
    unsafe { K32GetProcessMemoryInfo(process, &raw mut memory, size) };
    memory.PagefileUsage / 1024
}

#[test]
fn after_a_large_picture_the_daemon_is_small_again() {
    let Some(mut test) = Test::start("after_a_large_picture_the_daemon_is_small_again") else {
        return;
    };
    test.copies_text("first");
    let before = memory(&test.daemon);
    // Up to 800 KiB more were seen, however many pictures came. A picture that stays is over 9000.
    let small = before + 4096;
    let start = Instant::now();
    let mut picture = bitmap(3840, 2160);
    picture[40..].fill(0x7f); // its PNG stays for those who fetch it, so it should be small
    copy(&[(BITMAP, &picture)]);
    let mut most = 0;
    let deadline = Instant::now() + HANGS;
    while test.last() == "text" {
        assert!(Instant::now() < deadline, "never done");
        most = most.max(memory(&test.daemon));
    }
    let took = start.elapsed();
    let start = Instant::now();
    // Ours, and the one that Windows makes for whoever reads it.
    wait_until("all copies are gone", || memory(&test.daemon) < small);
    println!(
        "4K: {took:?}; {before} KiB, at most {most}, then {} after {:?}",
        memory(&test.daemon),
        start.elapsed()
    );
    test.gets_a_picture();
    let settled = number();
    test.gets_nothing();
    assert_eq!(number(), settled, "it reads it again and again");

    // One from a device is kept, in case somebody wants it as a bitmap, but only as long as it is there.
    let mut png = TINY_PNG.to_vec();
    png.resize(9 << 20, 7);
    test.sends_a_picture(&png);
    assert!(memory(&test.daemon) > before + 9000, "this tests nothing");
    test.copies_text("something else");
    wait_until("small again", || memory(&test.daemon) < small);
}

#[test]
fn a_program_that_keeps_it_open_stops_nothing() {
    let Some(test) = Test::start("a_program_that_keeps_it_open_stops_nothing") else {
        return;
    };
    let program = Program::new();
    // For a moment, right after a copy.
    drop(test.copies_and_keeps_it_open(&program, "first"));
    assert_eq!(test.gets(), "first");

    // For ever.
    let open = test.copies_and_keeps_it_open(&program, "second");
    let start = Instant::now();
    let given_up = "another program keeps it for itself";
    while !test.daemon.stderr_text().contains(given_up) {
        assert!(start.elapsed() < HANGS, "it tries for ever");
        assert_eq!(test.last(), "text", "the daemon answers");
        thread::sleep(Duration::from_millis(100));
    }
    let tried = start.elapsed();
    assert!(tried > Duration::from_secs(8), "only {tried:?}");
    drop(open);
    copy(&[(TEXT, &wide("third"))]);
    assert_eq!(test.gets(), "third");
}

#[test]
fn a_text_that_waits_does_not_replace_something_newer() {
    let Some(test) = Test::start("a_text_that_waits_does_not_replace_something_newer") else {
        return;
    };
    let program = Program::new();
    let open = program.open();
    test.sends_while_it_is_open("from the device");
    open.copy(&[(TEXT, Some(&wide("newer")))]);
    drop(open);
    drop(program); // it would not answer
    assert_eq!(test.gets(), "newer");
    assert_eq!(text(), "newer");

    let program = Program::new();
    let open = program.open();
    test.sends_while_it_is_open("another one");
    drop(open);
    wait_until("the text", || text() == "another one");

    // One that was copied here and one from the device: both hold the same at the end.
    let open = test.copies_and_keeps_it_open(&program, "mine");
    test.sends("theirs");
    test.shows("theirs");
    drop(open);
    wait_until("the text", || text() == "theirs");
    test.gets_nothing();
}

/// Another device keeps the clipboard on meanwhile.
#[test]
fn what_waits_goes_with_the_right_of_its_device() {
    let Some(mut test) = Test::start("what_waits_goes_with_the_right") else {
        return;
    };
    let addr = SocketAddr::from(([127, 0, 0, 1], test.daemon.tcp_port));
    let mut other = RawPeer::connect(addr, &"9".repeat(32), "Other");
    other.pair_with(&test.daemon);
    let program = Program::new();
    for right in ["clipboard-images", "clipboard"] {
        copy(&[(TEXT, &wide(right))]);
        let sent = other.recv_clipboard(common::WAIT_TIMEOUT);
        assert_eq!(sent.expect("a copy").body_str("content"), Some(right));
        let open = program.open();
        if right == "clipboard" {
            test.sends_while_it_is_open("from the device");
        } else {
            let before = test.tries();
            let sent = (test.peer).offer_payload("1.png", TINY_PNG.to_vec(), test.ports.0);
            sent.join().expect("fetched");
            wait_until("it waits", || test.tries() > before);
        }
        test.daemon.choose("deny", &test.peer.id, &[right]);
        drop(open);
        // It tries again each second.
        thread::sleep(Duration::from_millis(1500));
        assert_eq!(text(), right);
        test.peer.connect_again(&test.daemon);
    }
}

/// Promises a text in a thread that does not listen. It goes on when the sender is dropped.
fn promised_by_one_that_hangs() -> (std::sync::mpsc::Sender<()>, thread::JoinHandle<()>) {
    let (go_on, wait) = std::sync::mpsc::channel::<()>();
    let (copied, is_copied) = std::sync::mpsc::channel();
    let thread = thread::spawn(move || {
        let program = Program::new();
        program.open().copy(&[(TEXT, None)]);
        copied.send(()).expect("the test waits");
        let _ = wait.recv();
    });
    is_copied.recv().expect("copied");
    (go_on, thread)
}

#[test]
fn an_owner_that_never_answers_blocks_nobody() {
    let Some(test) = Test::start("an_owner_that_never_answers_blocks_nobody") else {
        return;
    };
    let (go_on, hangs) = promised_by_one_that_hangs();
    let program = Program::new();
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        assert!(program.try_open().is_some(), "the daemon keeps it open");
        thread::sleep(Duration::from_millis(5));
    }
    let start = Instant::now();
    test.sends("from the device");
    // Whoever asks for the text before that hangs, too.
    wait_until("the text", has_the_mark_of_the_daemon);
    assert_eq!(text(), "from the device");
    println!("written over one that hangs after {:?}", start.elapsed());
    drop(go_on);
    hangs.join().expect("it ends");
    test.copies_text("next");
}

static IS_ASKED: AtomicBool = AtomicBool::new(false);
static GOES_ON: AtomicBool = AtomicBool::new(false);

/// Answers to all, but not when somebody wants what it has promised.
unsafe extern "system" fn hangs_when_asked(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_RENDERFORMAT {
        IS_ASKED.store(true, SeqCst);
        while !GOES_ON.load(SeqCst) {
            thread::sleep(Duration::from_millis(50));
        }
    }
    // SAFETY: These are the arguments that Windows gave us.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

/// The program stays, and answers to messages. Without a function of its own it keeps no promise.
fn copied_by_one_that_answers(items: Vec<(u32, Option<Vec<u8>>)>, function: Option<isize>) {
    thread::spawn(move || {
        let program = Program::new();
        if let Some(function) = function {
            // SAFETY: The window is ours, and the function of a window is always there.
            unsafe { SetWindowLongPtrW(program.0, GWLP_WNDPROC, function) };
        }
        let items: Vec<_> = items
            .iter()
            .map(|(f, bytes)| (*f, bytes.as_deref()))
            .collect();
        program.open().copy(&items);
        let mut message = MSG::default();
        // SAFETY: `message` takes the next one.
        while unsafe { GetMessageW(&raw mut message, null_mut(), 0, 0) } > 0 {
            // SAFETY: It is from `GetMessageW`.
            unsafe { DispatchMessageW(&raw const message) };
        }
    });
}

/// Windows lets the daemon wait up to 30 s for it. Meanwhile it is turned off and on, twice.
#[test]
fn one_that_hangs_when_it_is_asked_holds_up_only_the_clipboard() {
    let Some(mut test) = Test::start("one_that_hangs_when_it_is_asked") else {
        return;
    };
    let function = hangs_when_asked as *const () as isize;
    copied_by_one_that_answers(vec![(TEXT, None)], Some(function));
    wait_until("the daemon asks", || IS_ASKED.load(SeqCst));
    let start = Instant::now();
    test.sends("before it is off");
    test.shows("before it is off");
    let id = test.peer.id.clone();
    for verb in ["deny", "allow", "deny", "allow"] {
        test.daemon.choose(verb, &id, &["clipboard"]);
    }
    test.peer.connect_again(&test.daemon);
    test.sends("from the device");
    println!("off and on while it hangs: {:?}", start.elapsed());
    while !has_the_mark_of_the_daemon() {
        assert!(start.elapsed() < HANGS, "it never goes on");
        thread::sleep(Duration::from_millis(100));
    }
    println!("it goes on after {:?}", start.elapsed());
    assert_eq!(text(), "from the device");
    wait_for_its_window(&test.daemon);
    GOES_ON.store(true, SeqCst);
    test.copies_text("next");
}

#[test]
fn off_and_on_leaks_nothing() {
    let Some(test) = Test::start("off_and_on_leaks_nothing") else {
        return;
    };
    let handles = || {
        let process = test
            .daemon
            .child
            .as_ref()
            .expect("a daemon")
            .as_raw_handle();
        let mut count = 0;
        // SAFETY: The process is ours, and `count` takes a number.
        unsafe { GetProcessHandleCount(process, &raw mut count) };
        count
    };
    let round = |n: usize| {
        test.daemon.choose("deny", &test.peer.id, &["clipboard"]);
        wait_until("no window", || windows(&test.daemon).is_empty());
        test.daemon.choose("allow", &test.peer.id, &["clipboard"]);
        wait_for_its_window(&test.daemon);
        copy(&[(TEXT, &wide(&n.to_string()))]);
        test.last_is("text");
    };
    (0..5).for_each(round);
    let before = handles();
    (5..105).for_each(round);
    wait_until("as many handles as before", || handles() <= before);
}
