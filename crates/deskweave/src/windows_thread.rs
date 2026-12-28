// SPDX-License-Identifier: GPL-3.0-only

//! A hidden window on a thread of its own. Windows talks only to windows: about the icon, its menu, and
//! the end of the session. The daemon sleeps in another call of Windows, and cannot wait in both. This
//! thread sleeps, shows what it is told, and passes on what happens. `windows_icon.rs` decides.

use std::cell::{Cell, RefCell};
use std::ffi::CStr;
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use deskweave_core::{name, pipe::wide};
use log::debug;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{BITMAPINFOHEADER, COLOR_WINDOWTEXT, GetSysColor};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows_sys::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, GetSystemMetricsForDpi,
    SetThreadDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::Ime::ImmDisableIME;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_LARGE_ICON, NIIF_NOSOUND,
    NIIF_USER, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETFOCUS, NIM_SETVERSION, NIN_BALLOONUSERCLICK,
    NIN_SELECT, NINF_KEY, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu,
    CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW,
    EndMenu, GetForegroundWindow, GetMessageW, GetSystemMetrics, HICON, LR_DEFAULTCOLOR, MF_GRAYED,
    MF_SEPARATOR, MF_STRING, MSG, PBT_APMRESUMEAUTOMATIC, PostMessageW, PostQuitMessage,
    RegisterClassW, RegisterWindowMessageW, SM_CXICON, SM_CXSMICON, SM_MENUDROPALIGNMENT,
    SPI_GETHIGHCONTRAST, SYSTEM_METRICS_INDEX, SetForegroundWindow, SystemParametersInfoW,
    TPM_BOTTOMALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTALIGN, TPM_RIGHTBUTTON,
    TrackPopupMenuEx, WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_ENDSESSION, WM_POWERBROADCAST,
    WM_SETTINGCHANGE, WM_SYSCOLORCHANGE, WNDCLASSW,
};

use crate::icon_view::{Item, OPEN, State, draw};
use crate::netwatch::woken;
use crate::packet::is_harmful;
use crate::windows_library::has_all;

/// From the daemon: there is a new [`Look`].
const LOOK: u32 = WM_APP;
/// From the daemon: the end of this thread.
const LEAVE: u32 = WM_APP + 1;
/// From the panel, about our icon.
const ICON: u32 = WM_APP + 2;
/// Of our icon. There is only one.
const ID: u32 = 1;
/// The panel says this for Enter or Space on the icon.
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;
/// When the session ends, Windows gives a program 5 s, and may end it as soon as its window has
/// answered. So the window answers late: the end of the daemon comes before.
const TIME_TO_END: Duration = Duration::from_secs(2);
/// Of the lines, and quieter while nobody is here or all is off: on a dark panel and on a light one.
const ON_DARK: [u32; 2] = [0xfff3_f3f3, 0xffa8_acb0];
const ON_LIGHT: [u32; 2] = [0xff1b_1b1b, 0xff5c_6064];
/// More than any label of ours, except for a list of many devices.
const MAX_LABEL: usize = 200;

/// What there is to see.
#[derive(Clone, Default)]
pub struct Look {
    pub state: State,
    pub items: Vec<Item>,
    pub pop_up: Option<PopUp>,
}

#[derive(Clone)]
pub struct PopUp {
    /// Each one has its own, from 1 on.
    pub number: u64,
    /// Without one there is no sound.
    pub title: &'static str,
    pub body: String,
}

/// What happens there.
pub enum News {
    /// The window is there.
    Ready(isize),
    /// The panel has our icon, or refuses it. It comes after each [`Look`], and when a new panel starts.
    Shown(bool),
    /// This entry of the menu was chosen.
    Chosen(i32),
    /// The icon was clicked.
    Icon,
    /// The pop-up was clicked.
    PopUp,
    /// Somebody asks this program to end, such as an installer.
    Close,
    /// The session ends. The thread waits for our end, so nobody may wait for the thread.
    End,
}

/// The daemon's side. The thread ends when this is dropped.
pub struct Window {
    window: isize,
    look: Arc<Mutex<Look>>,
}

impl Window {
    pub async fn open(limit: Duration) -> Result<(Self, UnboundedReceiver<News>), &'static str> {
        let (tell, mut news) = mpsc::unbounded_channel();
        let look = Arc::<Mutex<Look>>::default();
        let theirs = Arc::clone(&look);
        let run = move || run(theirs, tell);
        let started = thread::Builder::new().name("windows".to_owned()).spawn(run);
        started.map_err(|_| "Windows gives us no thread for it")?;
        match tokio::time::timeout(limit, news.recv()).await {
            Ok(Some(News::Ready(window))) => Ok((Self { window, look }, news)),
            Ok(_) => Err("Windows gives us no window for it, or lacks a library"),
            // If it comes later, it finds nobody and ends.
            Err(_) => Err("its thread does not answer"),
        }
    }

    pub fn show(&self, look: Look) {
        *self.look.lock().unwrap_or_else(PoisonError::into_inner) = look;
        self.post(LOOK);
    }

    fn post(&self, message: u32) {
        // SAFETY: Only numbers go over. If the window is gone, Windows refuses it.
        unsafe { PostMessageW(self.window as HWND, message, 0, 0) };
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.post(LEAVE);
    }
}

/// The libraries that come with the first use, see `build.rs`, and what is newest in the first of them: from
/// Windows 10, version 1607.
const LIBRARIES: [&str; 3] = ["user32.dll", "shell32.dll", "imm32.dll"];
const NEWEST: [&CStr; 3] = [
    c"GetDpiForWindow",
    c"GetSystemMetricsForDpi",
    c"SetThreadDpiAwarenessContext",
];

/// What the thread knows. No borrow and no lock is held during a call of Windows: some of them call
/// `on_message` again.
struct Here {
    look: Arc<Mutex<Look>>,
    tell: UnboundedSender<News>,
    /// The number of the message that each new panel sends to all windows.
    new_panel: u32,
    is_added: Cell<bool>,
    /// Those of the picture in the panel.
    colours: Cell<[u32; 2]>,
    /// The number of the pop-up on the screen, or 0.
    pop_up: Cell<u64>,
}

/// Our menu is open. The mouse is needed here then.
pub static HAS_MENU: AtomicBool = AtomicBool::new(false);

thread_local! {
    static HERE: RefCell<Option<Rc<Here>>> = const { RefCell::new(None) };
}

fn run(look: Arc<Mutex<Look>>, tell: UnboundedSender<News>) {
    if !has_all(&LIBRARIES, &NEWEST) {
        return;
    }
    let (class, title) = (wide("deskweaved"), wide(name!()));
    // SAFETY: All texts end with a zero and live until the end of this function, and so does the window.
    // Everything here belongs to this thread, as Windows wants it.
    unsafe {
        // So that the size of the icon is in real pixels.
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // Nobody types here, so Windows need not load what helps with that.
        ImmDisableIME(0);
        let program = GetModuleHandleW(null());
        // The second time it is there already, and Windows refuses it.
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(on_message),
            hInstance: program,
            lpszClassName: class.as_ptr(),
            ..WNDCLASSW::default()
        });
        let here = Here {
            look,
            tell: tell.clone(),
            new_panel: RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
            is_added: Cell::new(false),
            colours: Cell::default(),
            pop_up: Cell::new(0),
        };
        HERE.set(Some(Rc::new(here)));
        // Never shown, but a real one: others do not hear of a new panel or the end of the session.
        let window = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            program,
            null(),
        );
        if !window.is_null() && tell.send(News::Ready(window as isize)).is_ok() {
            let mut message = MSG::default();
            while GetMessageW(&raw mut message, null_mut(), 0, 0) > 0 {
                DispatchMessageW(&raw const message);
            }
        }
        Shell_NotifyIconW(NIM_DELETE, &data(window));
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
    let is_ours = here.and_then(|here| here.on_message(window, message, wparam, lparam));
    match is_ours {
        Some(()) => 0,
        // SAFETY: These are the arguments that Windows gave us.
        None => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}

impl Here {
    /// `None`: Windows itself knows what to do.
    fn on_message(&self, window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<()> {
        match message {
            LOOK => self.show(window),
            // SAFETY: Both are only for this thread. The menu can be open now.
            LEAVE => unsafe {
                EndMenu();
                PostQuitMessage(0);
            },
            ICON => {
                // Two numbers of 16 bits, which can be negative.
                let place = (wparam as i16, (wparam >> 16) as i16);
                self.on_icon(window, lparam as u32 & 0xffff, place);
            }
            WM_CLOSE => self.tell(News::Close),
            WM_ENDSESSION if wparam != 0 => {
                if self.tell.send(News::End).is_ok() {
                    thread::sleep(TIME_TO_END);
                }
            }
            // One more way to hear of the end of sleep. Twice does no harm.
            WM_POWERBROADCAST if wparam as u32 == PBT_APMRESUMEAUTOMATIC => woken(),
            // The user has chosen another look. All windows hear it, also of many other settings.
            WM_SETTINGCHANGE | WM_SYSCOLORCHANGE
                if self.is_added.get() && self.colours.get() != colours() =>
            {
                self.show(window);
            }
            new if new == self.new_panel => {
                self.is_added.set(false);
                self.show(window);
            }
            _ => return None,
        }
        Some(())
    }

    fn tell(&self, news: News) {
        // Without the daemon this thread ends soon, too.
        let _ = self.tell.send(news);
    }

    fn look(&self) -> Look {
        let look = self.look.lock();
        look.unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Brings the panel to the last look. This can take seconds if the panel is busy.
    fn show(&self, window: HWND) {
        let look = self.look();
        let colours = colours();
        if self.colours.replace(colours) != colours {
            debug!("the colours of the icon: {colours:x?}");
        }
        let mut icon = data(window);
        icon.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        icon.uCallbackMessage = ICON;
        icon.hIcon = picture(window, look.state, SM_CXSMICON, colours);
        fill(
            &mut icon.szTip,
            &format!(concat!(name!(), ": {}"), look.state.hint()),
        );
        let mut is_there = self.is_added.get() && say(NIM_MODIFY, &icon);
        if !is_there {
            // A busy panel can say no, and add it a moment later. Then it can be changed.
            is_there = say(NIM_ADD, &icon) || say(NIM_MODIFY, &icon);
            if is_there {
                icon.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                say(NIM_SETVERSION, &icon);
            }
        }
        // SAFETY: It is ours, and the panel has made a copy.
        unsafe { DestroyIcon(icon.hIcon) };
        self.is_added.set(is_there);
        // If it refuses only the pop-up, there is another try later, too.
        self.tell(News::Shown(is_there && self.show_pop_up(window, &look)));
    }

    /// Whether the panel has taken it.
    fn show_pop_up(&self, window: HWND, look: &Look) -> bool {
        let number = look.pop_up.as_ref().map_or(0, |pop_up| pop_up.number);
        if self.pop_up.get() == number {
            return true;
        }
        let mut data = data(window);
        // Without a text it takes the last one away.
        data.uFlags = NIF_INFO;
        if let Some(pop_up) = &look.pop_up {
            fill(&mut data.szInfoTitle, pop_up.title);
            fill(&mut data.szInfo, &pop_up.body);
            data.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON;
            if pop_up.title.is_empty() {
                data.dwInfoFlags |= NIIF_NOSOUND;
            }
            data.hBalloonIcon = picture(window, look.state, SM_CXICON, self.colours.get());
        }
        let is_taken = say(NIM_MODIFY, &data);
        if is_taken {
            self.pop_up.set(number);
        }
        // SAFETY: It is ours, or there is none. The panel has made a copy.
        unsafe { DestroyIcon(data.hBalloonIcon) };
        is_taken
    }

    fn on_icon(&self, window: HWND, event: u32, place: (i16, i16)) {
        let has_window = || self.look().items.iter().any(|item| item.id == OPEN);
        match event {
            NIN_SELECT | NIN_KEYSELECT if has_window() => self.tell_front(News::Icon),
            NIN_SELECT | NIN_KEYSELECT | WM_CONTEXTMENU => self.show_menu(window, place),
            NIN_BALLOONUSERCLICK => self.tell_front(News::PopUp),
            _ => {}
        }
    }

    /// The click was for us, so only we may let another program come to the front: the window.
    fn tell_front(&self, news: News) {
        // SAFETY: Only a number goes in.
        unsafe { AllowSetForegroundWindow(ASFW_ANY) };
        self.tell(news);
    }

    /// Until something is chosen, or it is closed. Meanwhile `on_message` still hears everything.
    fn show_menu(&self, window: HWND, (x, y): (i16, i16)) {
        // Windows says Enter twice. It refuses a second menu, but then the panel would be told to take the keyboard
        // back, although the first is still open.
        if HAS_MENU.swap(true, SeqCst) {
            return;
        }
        // SAFETY: The menu is ours until `DestroyMenu`, and the texts live longer than their calls.
        let id = unsafe {
            let menu = CreatePopupMenu();
            for item in self.look().items {
                let kind = match (item.label.is_empty(), item.enabled) {
                    (true, _) => MF_SEPARATOR,
                    (_, true) => MF_STRING,
                    (_, false) => MF_GRAYED,
                };
                let label = fit(&item.label, MAX_LABEL);
                AppendMenuW(menu, kind, item.id as usize, label.as_ptr());
            }
            // Else it stays open when somebody clicks elsewhere.
            SetForegroundWindow(window);
            // On the side that the user has chosen for all menus.
            let side = match GetSystemMetrics(SM_MENUDROPALIGNMENT) {
                0 => 0,
                _ => TPM_RIGHTALIGN,
            };
            let how = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | side;
            let id = TrackPopupMenuEx(menu, how, x.into(), y.into(), window, null());
            DestroyMenu(menu);
            // Else the keyboard would belong to a window that nobody sees.
            if id != OPEN && GetForegroundWindow() == window {
                say(NIM_SETFOCUS, &data(window));
            }
            id
        };
        HAS_MENU.store(false, SeqCst);
        if id != 0 {
            self.tell_front(News::Chosen(id));
        }
    }
}

fn data(window: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: ID,
        ..NOTIFYICONDATAW::default()
    }
}

fn say(what: u32, data: &NOTIFYICONDATAW) -> bool {
    // SAFETY: `data` has the right size and only texts that end with a zero.
    unsafe { Shell_NotifyIconW(what, data) != 0 }
}

/// What can be read on the panel now.
fn colours() -> [u32; 2] {
    let mut contrast = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..HIGHCONTRASTW::default()
    };
    // SAFETY: Windows writes one structure, which has its size in it.
    let has_answer = unsafe {
        let place = (&raw mut contrast).cast();
        SystemParametersInfoW(SPI_GETHIGHCONTRAST, contrast.cbSize, place, 0) != 0
    };
    if has_answer && contrast.dwFlags & HCF_HIGHCONTRASTON != 0 {
        // SAFETY: Only a number goes in.
        let text = unsafe { GetSysColor(COLOR_WINDOWTEXT) };
        // Windows has the red in the last byte, a picture in the second.
        return [0xff00_0000 | text.swap_bytes() >> 8; 2];
    }
    let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let (mut is_light, mut length) = (0u32, 4);
    // SAFETY: Both names end with a zero, and Windows writes at most the four bytes of a number.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            wide("SystemUsesLightTheme").as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&raw mut is_light).cast(),
            &raw mut length,
        )
    };
    // Without an answer it is an old Windows 10, where the panel was always dark.
    if is_light == 0 { ON_DARK } else { ON_LIGHT }
}

/// A picture of the size that the first screen wants now. The caller destroys it.
fn picture(window: HWND, state: State, size: SYSTEM_METRICS_INDEX, colours: [u32; 2]) -> HICON {
    // SAFETY: Only numbers go in, and a window of this thread.
    let side = unsafe { GetSystemMetricsForDpi(size, GetDpiForWindow(window)) };
    // Never less than 16, and even: half of a pixel would be blurred.
    let side = (side & !1).max(16);
    let bits = bits(state, side as usize, colours);
    let length = size_of_val(&bits[..]) as u32;
    // SAFETY: The picture lies in `bits` in the form that an icon in a program has, with its length.
    unsafe {
        CreateIconFromResourceEx(
            bits.as_ptr().cast(),
            length,
            1,
            0x0003_0000, // the only version there is
            side,
            side,
            LR_DEFAULTCOLOR,
        )
    }
}

/// As in a file of icons: a header, the pixels from the last row to the first, and a mask that counts only
/// where there is no transparency.
fn bits(state: State, side: usize, [strong, quiet]: [u32; 2]) -> Vec<u32> {
    let mut bits = vec![0; size_of::<BITMAPINFOHEADER>() / 4];
    bits[0] = size_of::<BITMAPINFOHEADER>() as u32;
    bits[1] = side as u32;
    // The mask counts, too.
    bits[2] = 2 * side as u32;
    // One plane, 32 bits for each pixel.
    bits[3] = 1 | 32 << 16;
    let colour = match state {
        State::Nobody | State::Off => quiet,
        _ => strong,
    };
    for row in draw(state, side).chunks(side).rev() {
        // The full colour also where a pixel is partly covered: Windows multiplies by itself.
        let pixel = |&covered: &u8| match covered {
            0 => 0,
            _ => u32::from(covered) << 24 | colour & 0xff_ffff,
        };
        bits.extend(row.iter().map(pixel));
    }
    bits.resize(bits.len() + side.div_ceil(32) * side, 0);
    bits
}

fn fill<const N: usize>(field: &mut [u16; N], text: &str) {
    let text = fit(text, N);
    field[..text.len()].copy_from_slice(&text);
}

/// Text for Windows with at most `room` units, and the zero is one of them. A name in it can come from
/// another device: it is cut at a character, and has nothing that turns text around or hides in it.
fn fit(text: &str, room: usize) -> Vec<u16> {
    let mut fits = Vec::new();
    for c in text.chars().filter(|&c| !is_harmful(c)) {
        // With room for the dots and the zero.
        if fits.len() + c.len_utf16() + 2 > room {
            fits.push(0x2026);
            break;
        }
        fits.extend_from_slice(c.encode_utf16(&mut [0; 2]));
    }
    fits.push(0);
    fits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_library_or_function_that_is_missing_is_found_out_in_time() {
        assert!(has_all(&LIBRARIES, &NEWEST));
        assert!(!has_all(&["user32.dll", "deskweave-none.dll"], &NEWEST));
        assert!(!has_all(&LIBRARIES, &[c"DeskweaveNone"]));
    }

    #[test]
    fn foreign_text_fits_and_is_harmless() {
        let read = |text: &str, room| {
            let fits = fit(text, room);
            assert!(fits.len() <= room && fits.last() == Some(&0));
            String::from_utf16(&fits[..fits.len() - 1]).expect("whole characters")
        };
        assert_eq!(read("Desk", 64), "Desk");
        assert_eq!(read("", 64), "");
        assert_eq!(read("a\0b\n\tc\u{202e}d\u{2066}e", 64), "abcde");
        assert_eq!(read("abcdef", 5), "abc\u{2026}");
        // Two units each: never half of one.
        assert_eq!(
            read("\u{1f600}\u{1f600}\u{1f600}", 6),
            "\u{1f600}\u{1f600}\u{2026}"
        );
        assert_eq!(read(&"\u{1f600}".repeat(1000), 64).chars().count(), 32);
        let mut field = [7; 8];
        fill(&mut field, &"x".repeat(100));
        assert_eq!((field[5], field[6], field[7]), (0x78, 0x2026, 0));
    }

    /// 3 to 1 is what the rules for people who see badly want of pictures.
    #[test]
    fn the_icon_can_be_read_on_both_panels() {
        let light = |colour: u32| {
            let parts = colour
                .to_be_bytes()
                .map(|part| (f64::from(part) / 255.0).powf(2.2));
            0.2126 * parts[1] + 0.7152 * parts[2] + 0.0722 * parts[3] + 0.05
        };
        for (colours, panel) in [(ON_DARK, 0xff1c_1c1c), (ON_LIGHT, 0xffee_eeee)] {
            for colour in colours {
                let (one, other) = (light(colour), light(panel));
                assert!(one.max(other) / one.min(other) > 4.5, "{colour:x}");
            }
        }
    }

    /// Windows itself says what it understood.
    #[test]
    fn windows_takes_a_picture_of_each_size() {
        for side in [16, 20, 24, 28, 32, 48, 64] {
            let bits = bits(State::Off, side, ON_DARK);
            assert_eq!(bits.len(), 10 + side * side + side.div_ceil(32) * side);
            assert!(bits[10..].contains(&ON_DARK[1]));
            let soft = super::bits(State::Nobody, side, ON_DARK);
            let covered = draw(State::Nobody, side);
            let lines = soft[10..].chunks(side).zip(covered.chunks(side).rev());
            for (pixel, &part) in lines.flat_map(|(pixels, parts)| pixels.iter().zip(parts)) {
                let meant = u32::from(part) << 24 | ON_DARK[1] & 0xff_ffff;
                assert_eq!(*pixel, if part == 0 { 0 } else { meant });
            }
            // SAFETY: As in `picture`; the icon is destroyed once.
            unsafe {
                let length = size_of_val(&bits[..]) as u32;
                let bits = bits.as_ptr().cast();
                let icon = CreateIconFromResourceEx(bits, length, 1, 0x0003_0000, 0, 0, 0);
                assert!(!icon.is_null(), "{side}");
                DestroyIcon(icon);
            }
        }
    }

    /// "Stop showing it" has a number above 16 bits. Here the real menu opens, and the keys choose in it.
    #[cfg(feature = "screen")]
    #[tokio::test]
    async fn the_menu_gives_back_a_large_number() {
        use crate::icon_view::{Looker, View, stop_showing};
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_RETURN};
        use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, WM_KEYDOWN};

        const LIMIT: Duration = Duration::from_secs(20);
        let view = View {
            seen_by: Some(Looker {
                device: "b".repeat(32),
                name: "MacBook".to_owned(),
                since: None,
            }),
            ..View::default()
        };
        let items = view.menu();
        let id = stop_showing(&"b".repeat(32));
        assert!(id > 0xffff);
        let can = items.iter().filter(|item| !item.label.is_empty());
        let steps = can.take_while(|item| item.id != id).count() + 1;
        let (window, mut news) = Window::open(LIMIT).await.expect("a window");
        window.show(Look {
            items,
            ..Look::default()
        });
        let post = |message, wparam: usize, lparam: u32| {
            // SAFETY: Only numbers go over.
            unsafe { PostMessageW(window.window as HWND, message, wparam, lparam as LPARAM) };
        };
        let chosen = async {
            post(ICON, 300 | 300 << 16, WM_CONTEXTMENU);
            let class = wide("#32768");
            // SAFETY: The name of the class ends with a zero.
            while unsafe { FindWindowW(class.as_ptr(), null()) }.is_null() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            for _ in 0..steps {
                post(WM_KEYDOWN, VK_DOWN.into(), 0);
            }
            post(WM_KEYDOWN, VK_RETURN.into(), 0);
            loop {
                match news.recv().await {
                    Some(News::Chosen(id)) => return Some(id),
                    None => return None,
                    _ => {}
                }
            }
        };
        let chosen = tokio::time::timeout(LIMIT, chosen).await;
        assert_eq!(chosen, Ok(Some(id)));
    }
}
