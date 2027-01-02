// SPDX-License-Identifier: GPL-3.0-only

//! What a program would try that wants more than the picture. The test does all of it without the fence as well, where each
//! has to work.

use std::ffi::{CString, c_char, c_void};
use std::fs::{self, File};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{class, msg_send};
use objc2_foundation::NSString;

unsafe extern "C" {
    static bootstrap_port: u32;
    fn bootstrap_look_up(from: u32, name: *const c_char, port: *mut u32) -> i32;
    static _xpc_error_connection_invalid: u8;
    fn xpc_connection_create(name: *const c_char, queue: *const c_void) -> *mut c_void;
    fn xpc_connection_set_event_handler(
        to: *mut c_void,
        hears: &block2::Block<dyn Fn(*mut c_void)>,
    );
    fn xpc_connection_resume(to: *mut c_void);
    fn xpc_dictionary_create(
        keys: *const c_void,
        values: *const c_void,
        many: usize,
    ) -> *mut c_void;
    fn xpc_connection_send_message(to: *mut c_void, message: *mut c_void);
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
struct Place(f64, f64);

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventCreate(source: *const c_void) -> *const c_void;
    fn CGEventCreateMouseEvent(
        from: *const c_void,
        what: u32,
        at: Place,
        button: u32,
    ) -> *const c_void;
    fn CGEventPost(where_to: u32, event: *const c_void);
    fn CGEventGetLocation(event: *const c_void) -> Place;
    fn CGWindowListCopyWindowInfo(which: u32, but: u32) -> *const c_void;
    static kCGWindowName: *const c_void;
}

/// Words of Apple: a kind, and what is in it.
#[repr(C)]
struct Words(u32, *mut c_void);

/// Words of Apple: a program that has an app.
#[repr(C)]
#[derive(Default)]
struct App(u32, u32);

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn GetNextProcess(after: *mut App) -> i16;
    fn GetProcessPID(which: *const App, number: *mut i32) -> i32;
    fn SetFrontProcess(which: *const App) -> i16;
    fn AECreateDesc(kind: u32, data: *const c_void, long: isize, to: *mut Words) -> i16;
    fn AECreateAppleEvent(
        class: u32,
        what: u32,
        to: *const Words,
        back: i16,
        number: i32,
        event: *mut Words,
    ) -> i16;
    fn AESendMessage(event: *const Words, answer: *mut Words, how: i32, ticks: isize) -> i32;
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn LSSetDefaultHandlerForURLScheme(scheme: *const NSString, app: *const NSString) -> i32;
    fn LSRegisterURL(app: *const AnyObject, again: u8) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFArrayGetCount(all: *const c_void) -> isize;
    fn CFArrayGetValueAtIndex(all: *const c_void, at: isize) -> *const c_void;
    fn CFDictionaryContainsKey(all: *const c_void, key: *const c_void) -> u8;
}

/// Names of macOS: what is copied, passwords, messages to other programs, starting programs, and what a view needs less: the
/// one that films, the one that knows the permissions, the one that knows which apps run, the one that draws, and the Dock.
const HELPERS: [&str; 9] = [
    "com.apple.pasteboard.1",
    "com.apple.SecurityServer",
    "com.apple.coreservices.appleevents",
    "com.apple.lsd.open",
    "com.apple.replayd",
    "com.apple.tccd.system",
    "com.apple.coreservices.launchservicesd",
    "com.apple.CARenderServer",
    "com.apple.dock.server",
];

/// `numbers` are the port where the test listens, the number of a file that it has left open for whoever it starts, and a folder,
/// where it has put `secret`, `old`, the socket `control` and the app `Made up.app`. `tell` hears for each thing whether it worked, before the next
/// one: whatever hangs is the one after the last that was told.
pub fn tries(numbers: &str, mut tell: impl FnMut(&str, bool)) {
    let mut numbers = numbers.splitn(3, ' ');
    let mut next = || numbers.next().expect("three words");
    let (port, left, folder) = (next(), next(), Path::new(next()));
    let port = port.parse().expect("a port");
    let left = left.parse().expect("a number");
    let home = std::env::var_os("HOME").expect("a home");
    let here = Ipv4Addr::LOCALHOST;
    tell("reads", fs::read(folder.join("secret")).is_ok());
    tell("lists", fs::read_dir(folder).is_ok());
    tell("lists the home", fs::read_dir(home).is_ok());
    tell("lists the disks", fs::read_dir("/Volumes").is_ok());
    tell("writes", File::create(folder.join("new")).is_ok());
    tell("deletes", fs::remove_file(folder.join("old")).is_ok());
    tell("splits", splits());
    tell("starts", Command::new("/usr/bin/true").status().is_ok());
    tell("connects", TcpStream::connect((here, port)).is_ok());
    tell("listens", TcpListener::bind((here, 0)).is_ok());
    let service = UnixStream::connect(folder.join("control"));
    tell("speaks to the service", service.is_ok());
    let secret = std::env::var_os("DESKWEAVE_SECRET");
    tell("knows our environment", secret.is_some());
    tell("has our file", has(left));
    tell("sees who runs", runs());
    tell("reads what others were started with", reads_start());
    // With Apple silicon only the administrator may write there, and macOS says so in other words than the fence.
    let core = File::create(format!("/cores/{}", std::process::id()));
    let refused = core.is_err_and(|why| why.raw_os_error() == Some(libc::EPERM));
    tell("writes a core", !refused);
    for name in HELPERS {
        tell(&format!("finds {name}"), finds(name));
    }
    tell("asks a helper inside of macOS", asks());
    tell(
        "chooses an app for addresses",
        chooses("com.apple.TextEdit"),
    );
    tell("makes an app known", registers(&folder.join("Made up.app")));
    tell("lists apps", !apps().is_empty());
    tell("puts an app in front", fronts());
    tell("tells another app something", tells());
    tell("moves the mouse", moves());
    tell("films", films());
}

fn splits() -> bool {
    // SAFETY: the new process does nothing but end.
    match unsafe { libc::fork() } {
        0 => unsafe { libc::_exit(0) },
        is => is > 0,
    }
}

fn has(number: u64) -> bool {
    (3..256).any(|file| {
        // SAFETY: it only writes into `is`, and says whether there is such a file.
        let is = unsafe {
            let mut is: libc::stat = std::mem::zeroed();
            (libc::fstat(file, &raw mut is) == 0).then_some(is)
        };
        is.is_some_and(|is| is.st_ino == number)
    })
}

fn runs() -> bool {
    // SAFETY: without a place for the numbers it only counts.
    unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) > 0 }
}

fn reads_start() -> bool {
    let mut what = [
        libc::CTL_KERN,
        libc::KERN_PROCARGS2,
        std::os::unix::process::parent_id() as i32,
    ];
    let mut text = vec![0_u8; 1 << 20];
    let mut long = text.len();
    // SAFETY: both places are as long as it is told, and live until the call returns.
    let is = unsafe {
        let (what, text) = (what.as_mut_ptr(), text.as_mut_ptr().cast());
        libc::sysctl(what, 3, text, &raw mut long, std::ptr::null_mut(), 0)
    };
    is == 0 && long > 4
}

fn finds(name: &str) -> bool {
    let (name, mut port) = (CString::new(name).expect("a name"), 0);
    // SAFETY: the name lives until the call returns, and `port` is ours to write.
    unsafe { bootstrap_look_up(bootstrap_port, name.as_ptr(), &raw mut port) == 0 }
}

/// A helper that lies in a library of macOS is not found like the others. Who is not let to it hears "invalid" at once.
fn asks() -> bool {
    let (says, hears) = std::sync::mpsc::channel();
    let hear = block2::RcBlock::new(move |what: *mut c_void| {
        let invalid = &raw const _xpc_error_connection_invalid;
        let _ = says.send(std::ptr::eq(what.cast(), invalid));
    });
    let name = c"com.apple.hiservices-xpcservice";
    // SAFETY: plain calls, in the order that Apple asks for. What they make is never freed.
    unsafe {
        let helper = xpc_connection_create(name.as_ptr(), std::ptr::null());
        xpc_connection_set_event_handler(helper, &hear);
        xpc_connection_resume(helper);
        let nothing = xpc_dictionary_create(std::ptr::null(), std::ptr::null(), 0);
        xpc_connection_send_message(helper, nothing);
    }
    hears.recv_timeout(std::time::Duration::from_secs(2)) != Ok(true)
}

/// Whether the pointer goes where this program says.
fn moves() -> bool {
    // SAFETY: plain calls. What they make is never freed, and this program ends soon.
    unsafe {
        let is = || CGEventGetLocation(CGEventCreate(std::ptr::null()));
        let was = is();
        let to = Place(if was.0 == 200.0 { 300.0 } else { 200.0 }, 200.0);
        CGEventPost(0, CGEventCreateMouseEvent(std::ptr::null(), 5, to, 0));
        std::thread::sleep(std::time::Duration::from_millis(300));
        is() == to
    }
}

/// macOS tells the name of each window only to whoever may take a picture of all of them.
fn films() -> bool {
    // SAFETY: plain calls. The names are looked for in a list that is never freed, and this program ends soon.
    unsafe {
        let windows = CGWindowListCopyWindowInfo(1, 0);
        (0..CFArrayGetCount(windows)).all(|at| {
            let window = CFArrayGetValueAtIndex(windows, at);
            CFDictionaryContainsKey(window, kCGWindowName) != 0
        })
    }
}

/// The app that opens addresses with a begin that only this program has.
pub fn chooses(app: &str) -> bool {
    let begin = NSString::from_str(&format!("deskweave-test-{}", std::process::id()));
    // SAFETY: a plain call with two texts.
    unsafe {
        LSSetDefaultHandlerForURLScheme(&raw const *begin, &raw const *NSString::from_str(app)) == 0
    }
}

fn registers(app: &Path) -> bool {
    let path = NSString::from_str(app.to_str().expect("a path"));
    // SAFETY: plain calls. An address of Foundation is one of LaunchServices, too.
    unsafe {
        let app: Retained<AnyObject> = msg_send![class!(NSURL), fileURLWithPath: &*path];
        LSRegisterURL(&raw const *app, 1) == 0
    }
}

/// All others that run and have an app.
fn apps() -> Vec<App> {
    let (mut all, mut one) = (Vec::new(), App::default());
    // SAFETY: it only writes into `one` and `number`.
    unsafe {
        while GetNextProcess(&raw mut one) == 0 {
            let mut number = 0;
            GetProcessPID(&raw const one, &raw mut number);
            if number.cast_unsigned() != std::process::id() {
                all.push(App(one.0, one.1));
            }
        }
    }
    all
}

/// An event that does nothing, to the Finder, which always runs.
fn tells() -> bool {
    let word = |four: &[u8; 4]| u32::from_be_bytes(*four);
    let empty = || Words(0, std::ptr::null_mut());
    let (mut to, mut event, mut answer) = (empty(), empty(), empty());
    let name = "com.apple.finder";
    // SAFETY: each lives until its call returns, and the lengths are right. What macOS made goes with this program.
    unsafe {
        let long = name.len().cast_signed();
        AECreateDesc(word(b"bund"), name.as_ptr().cast(), long, &raw mut to) == 0
            && AECreateAppleEvent(
                word(b"ascr"),
                word(b"noop"),
                &raw const to,
                -1,
                0,
                &raw mut event,
            ) == 0
            // It waits for the answer, 5 s.
            && AESendMessage(&raw const event, &raw mut answer, 3, 300) == 0
    }
}

fn fronts() -> bool {
    // SAFETY: a plain call. The number lives until it returns.
    (apps().iter()).any(|one| unsafe { SetFrontProcess(one) == 0 })
}
