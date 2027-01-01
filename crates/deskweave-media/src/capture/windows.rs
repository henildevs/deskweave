// SPDX-License-Identifier: GPL-3.0-only

//! One display on Windows, first the main one. Windows.Graphics.Capture makes a picture when something changed, and
//! says where. Before Windows 11 24H2 it does neither, and [`bell`] says it. The picture comes through ordinary memory,
//! with the pointer in it. The yellow border around the display stays, and is not in the picture: Windows itself says
//! "this is seen".
//!
//! **Windows goes on filming behind the lock and behind the question for administrator rights.** So nothing leaves here
//! without a look at the desktop in front ([`is_in_front`]), and [`watch`] hears of a lock while nothing else happens.
//!
//! It is for a thread of its own.

mod bell;
mod watch;

use std::slice;
use std::sync::Arc;
use std::thread::sleep;
use std::time::{Duration, Instant};

use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureDirtyRegionMode,
    GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{CO_E_NOTINITIALIZED, HANDLE, HMODULE, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11Device4, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{IDXGIAdapter, IDXGIDevice, IDXGIFactory1};
use windows::Win32::Graphics::Gdi::{
    DISPLAY_DEVICEW, EnumDisplayDevicesW, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR,
    MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MONITORINFOEXW, MonitorFromPoint,
};
use windows::Win32::System::Com::CoIncrementMTAUsage;
use windows::Win32::System::RemoteDesktop::{
    WTS_CONNECTSTATE_CLASS, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_UNLOCK, WTSActive, WTSFreeMemory,
    WTSINFOEXW, WTSQuerySessionInformationW, WTSSessionInfoEx,
};
use windows::Win32::System::StationsAndDesktops::{
    GetThreadDesktop, GetUserObjectInformationW, UOI_IO,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::RoGetActivationFactory;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
    SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::EDD_GET_DEVICE_INTERFACE_NAME;
use windows::core::{
    BOOL, Error, HSTRING, IUnknown, Interface, PCWSTR, PWSTR, Result as Answer, RuntimeName,
};

use super::in_order;
pub use super::{End, News, NotOpen, Pointer};
use crate::tiles::{Frame, Rect, fits};
use bell::Bell;
use watch::{Signal, Watch};

/// One is filled while the other one is fetched.
const BUFFERS: i32 = 2;
/// So many places are remembered while nobody fetches the picture.
const MANY: usize = 1000;
/// Windows always makes a first picture, also of a display on which nothing changes. If none comes, the look ends: else
/// the other side would go on seeing an old one.
const FIRST_PICTURE: Duration = Duration::from_secs(5);
/// Ordinary colours, also on a display with HDR: there Windows itself makes them.
const FORM: DXGI_FORMAT = DXGI_FORMAT_B8G8R8A8_UNORM;
/// After a change of the displays or a new start of the graphics driver not everything is there at once.
const LOOK_AGAIN: [Duration; 5] = [
    Duration::ZERO,
    Duration::from_millis(100),
    Duration::from_millis(400),
    Duration::from_millis(1000),
    Duration::from_millis(2000),
];

impl From<Error> for End {
    fn from(e: Error) -> Self {
        Self::Broken(e.to_string())
    }
}

/// Whether the desktop of this program is the one that the person at this computer has in front, unlocked. If Windows does
/// not say so, it is not.
///
/// Both are asked: the first page of the lock lies on the desktop of the person, where only the session knows of it. The
/// question for administrator rights has a desktop of its own, and there the session is not locked.
fn is_in_front() -> bool {
    let mut gets_input = BOOL(0);
    // SAFETY: the desktop of a thread needs no closing, and exactly the 4 bytes of the answer are written.
    let asked = unsafe {
        GetThreadDesktop(GetCurrentThreadId()).and_then(|desktop| {
            let (answer, size) = (&raw mut gets_input, size_of::<BOOL>() as u32);
            GetUserObjectInformationW(HANDLE(desktop.0), UOI_IO, Some(answer.cast()), size, None)
        })
    };
    asked.is_ok() && gets_input.as_bool() && is_unlocked()
}

fn is_unlocked() -> bool {
    let (mut answer, mut size) = (PWSTR::null(), 0);
    // SAFETY: Windows gives memory of its own, which is read only as far as it goes and then given back once.
    unsafe {
        let what = WTSSessionInfoEx;
        if WTSQuerySessionInformationW(None, WTS_CURRENT_SESSION, what, &mut answer, &mut size)
            .is_err()
        {
            return false;
        }
        let info = answer.0.cast::<WTSINFOEXW>();
        let is = size as usize >= size_of::<WTSINFOEXW>() && (*info).Level == 1 && {
            let session = (*info).Data.WTSInfoExLevel1;
            is_here(session.SessionState, session.SessionFlags as u32)
        };
        WTSFreeMemory(info.cast());
        is
    }
}

/// A session without a person at it can be unlocked.
fn is_here(state: WTS_CONNECTSTATE_CLASS, flags: u32) -> bool {
    state == WTSActive && flags == WTS_SESSIONSTATE_UNLOCK
}

/// A display, known by its monitor: `\\.\DISPLAY2` is only an output, and another monitor can be on it a moment later.
#[derive(Clone, Copy, PartialEq)]
struct Display {
    monitor: HMONITOR,
    /// The output and the path of the monitor on it.
    name: [u16; 32],
    path: Option<[u16; 128]>,
    area: RECT,
}

impl Display {
    fn main() -> Option<Self> {
        // SAFETY: it only takes a point.
        Self::of(unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) })
    }

    fn of(monitor: HMONITOR) -> Option<Self> {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        let place = (&raw mut info).cast::<MONITORINFO>();
        // SAFETY: `cbSize` says how much there is to write into.
        let is_there = unsafe { GetMonitorInfoW(monitor, place) };
        is_there.as_bool().then_some(Self {
            monitor,
            name: info.szDevice,
            path: path(&info.szDevice),
            area: info.monitorInfo.rcMonitor,
        })
    }

    /// All that belong to the desktop. Some that show the same are one.
    fn all() -> impl Iterator<Item = Self> {
        extern "system" fn one(monitor: HMONITOR, _: HDC, _: *mut RECT, all: LPARAM) -> BOOL {
            // SAFETY: it is the list below, and it is used only while the call lasts.
            unsafe { &mut *(all.0 as *mut Vec<HMONITOR>) }.push(monitor);
            true.into()
        }
        let mut all: Vec<HMONITOR> = Vec::new();
        // SAFETY: the list outlives the call, and `one` takes it for what it is.
        let _ =
            unsafe { EnumDisplayMonitors(None, None, Some(one), LPARAM(&raw mut all as isize)) };
        all.into_iter().filter_map(Self::of)
    }

    /// The same monitor on the same output, after the displays were set up anew. Never another one, and none if Windows does
    /// not tell which monitor it is.
    fn again(self) -> Option<Self> {
        Self::all().find(|now| self.is(now))
    }

    /// The ones to choose from. Without a path one could never be found again.
    fn choice(self, mut all: Vec<Self>) -> Vec<Self> {
        all.retain(|one| one.path.is_some());
        let Some(main) = all.iter().position(|one| self.is(one)) else {
            return vec![self];
        };
        let place = |at: RECT| (at.left, at.top, at.right - at.left, at.bottom - at.top);
        let places = all.iter().zip(0..).map(|(one, n)| (place(one.area), n));
        let order = in_order(&places.collect::<Vec<_>>(), main as u32);
        order.into_iter().map(|n| all[n as usize]).collect()
    }

    fn is(&self, now: &Self) -> bool {
        self.path.is_some() && (self.name, self.path) == (now.name, now.path)
    }

    /// In 120ths, as the parts want it. Windows counts in 96ths.
    fn scale(self) -> Option<u16> {
        let (mut across, mut down) = (0, 0);
        // SAFETY: it only writes the two numbers.
        let dpi =
            unsafe { GetDpiForMonitor(self.monitor, MDT_EFFECTIVE_DPI, &mut across, &mut down) };
        dpi.ok()?;
        u16::try_from(across * 5 / 4).ok()
    }
}

/// Names the monitor itself, and where it is connected.
fn path(name: &[u16; 32]) -> Option<[u16; 128]> {
    let mut monitor = DISPLAY_DEVICEW {
        cb: size_of::<DISPLAY_DEVICEW>() as u32,
        ..Default::default()
    };
    let (name, how) = (PCWSTR(name.as_ptr()), EDD_GET_DEVICE_INTERFACE_NAME);
    // SAFETY: the name ends with a 0, and `cb` says how much there is to write into.
    let is_there = unsafe { EnumDisplayDevicesW(name, 0, &raw mut monitor, how) };
    (is_there.as_bool() && monitor.DeviceID[0] != 0).then_some(monitor.DeviceID)
}

/// Windows takes pictures of a display, until this is gone.
struct Film {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    /// Where the pictures do not say what changed.
    bell: Option<Bell>,
    /// Kept until the next film has its own: with the last one Windows ends its connection to what makes the pictures, and leaves
    /// a handle behind each time.
    _item: GraphicsCaptureItem,
    /// The picture as it was last, where the processor can read it. `None`: it is over.
    memory: Option<ID3D11Texture2D>,
    /// While the processor reads there: the first byte, and how many lie from one row to the next.
    mapped: Option<(*const u8, usize)>,
    width: u16,
    height: u16,
}

impl Film {
    /// `size` if it is known better than by the display itself.
    fn start(display: Display, size: Option<SizeInt32>, signal: &Arc<Signal>) -> Answer<Self> {
        #[cfg(test)]
        if tests::FAILS.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(not_ours());
        }
        // For most it is the same. Should the other one not take it, this one does as well, only without a bell.
        let first = device(None)?;
        if let Some(own) = other_card(&first.0, display.monitor)
            && let Ok(own) = device(Some(&own))
            && let Ok(film) = Self::on(own, display, size, signal)
        {
            return Ok(film);
        }
        Self::on(first, display, size, signal)
    }

    fn on(
        (device, context): (ID3D11Device, ID3D11DeviceContext),
        display: Display,
        size: Option<SizeInt32>,
        signal: &Arc<Signal>,
    ) -> Answer<Self> {
        // SAFETY: the calls take what the ones before them gave.
        let (item, for_pool) = unsafe {
            let items: IGraphicsCaptureItemInterop = of_windows(GraphicsCaptureItem::NAME)?;
            of_windows::<IUnknown>(Direct3D11CaptureFramePool::NAME)?;
            let item: GraphicsCaptureItem = items.CreateForMonitor(display.monitor)?;
            let device = CreateDirect3D11DeviceFromDXGIDevice(&device.cast::<IDXGIDevice>()?)?;
            (item, device.cast::<IDirect3DDevice>()?)
        };
        let size = size.map_or_else(|| item.Size(), Ok)?;
        let (Ok(width), Ok(height)) = (u16::try_from(size.Width), u16::try_from(size.Height))
        else {
            return Err(not_ours());
        };
        if !fits(width.into(), height.into()) {
            return Err(not_ours());
        }
        let form = DirectXPixelFormat::B8G8R8A8UIntNormalized;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&for_pool, form, BUFFERS, size)?;
        let arrived = signal.clone();
        pool.FrameArrived(&TypedEventHandler::new(move |_, _| {
            arrived.wake();
            Ok(())
        }))?;
        let closed = signal.clone();
        item.Closed(&TypedEventHandler::new(move |_, _| {
            closed.lost();
            Ok(())
        }))?;
        let session = pool.CreateCaptureSession(&item)?;
        let says = session.SetDirtyRegionMode(GraphicsCaptureDirtyRegionMode::ReportOnly);
        #[cfg(test)]
        let says = says.and(tests::says_what_changed());
        let memory = Some(memory(&device, FORM, width, height)?);
        // Else a driver that starts anew leaves us waiting for a picture.
        if let Ok(device) = device.cast::<ID3D11Device4>() {
            // SAFETY: the event lives as long as `signal`, which `Windows` keeps longer than each film with its device.
            let _ = unsafe { device.RegisterDeviceRemovedEvent(signal.event()) };
        }
        session.StartCapture()?;
        let bell = says.is_err().then(|| Bell::new(&device, display.monitor));
        Ok(Self {
            bell,
            device,
            context,
            pool,
            session,
            _item: item,
            memory,
            mapped: None,
            width,
            height,
        })
    }

    /// The driver was started anew, or its card is gone.
    fn is_lost(&self) -> bool {
        // SAFETY: it only asks.
        unsafe { self.device.GetDeviceRemovedReason() }.is_err()
    }

    /// Where it differs from the picture before. `None`: nobody knows.
    fn changes(&mut self, frame: &Direct3D11CaptureFrame, monitor: HMONITOR) -> Option<Vec<Rect>> {
        let parts = if let Some(bell) = &mut self.bell {
            let time = frame.SystemRelativeTime().ok()?.Duration;
            let shown = (self.width.into(), self.height.into());
            bell.changes(&self.device, monitor, time, shown)?
        } else {
            let regions = frame.DirtyRegions().ok()?;
            if self.session.DirtyRegionMode().ok()? != GraphicsCaptureDirtyRegionMode::ReportOnly {
                return None;
            }
            regions.into_iter().collect()
        };
        Some(
            parts
                .into_iter()
                .filter_map(|part| {
                    let (x, width) = inside(part.X, part.Width, self.width)?;
                    let (y, height) = inside(part.Y, part.Height, self.height)?;
                    Some(Rect {
                        x,
                        y,
                        width,
                        height,
                    })
                })
                .collect(),
        )
    }

    /// Takes these parts of a picture into our memory.
    fn copy(&mut self, picture: &ID3D11Texture2D, parts: &[Rect]) -> Answer<()> {
        let mut is = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: it only writes what the picture is.
        unsafe { picture.GetDesc(&mut is) };
        // Direct3D says nothing about a copy that cannot be: it just does not happen.
        if is.Format != FORM
            || is.SampleDesc.Count != 1
            || is.Width < self.width.into()
            || is.Height < self.height.into()
        {
            return Err(not_ours());
        }
        self.give_back();
        let to = self.memory.as_ref().ok_or_else(not_ours)?;
        for part in parts {
            let (left, top) = (u32::from(part.x), u32::from(part.y));
            let area = D3D11_BOX {
                left,
                top,
                front: 0,
                right: left + u32::from(part.width),
                bottom: top + u32::from(part.height),
                back: 1,
            };
            // SAFETY: the area lies inside of both, and nobody reads our memory now: it was given back.
            unsafe {
                let area: *const D3D11_BOX = &raw const area;
                (self.context).CopySubresourceRegion(to, 0, left, top, 0, picture, 0, Some(area));
            }
        }
        Ok(())
    }

    fn give_back(&mut self) {
        if let (Some(_), Some(memory)) = (self.mapped.take(), &self.memory) {
            // SAFETY: whoever had the bytes borrowed `self`, and is done.
            unsafe { self.context.Unmap(memory, 0) };
        }
    }

    /// Waits until all is copied, and makes it ready for `bytes`.
    fn read(&mut self) -> Answer<()> {
        self.give_back();
        let memory = self.memory.as_ref().ok_or_else(not_ours)?;
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: it only writes where the bytes are.
        unsafe { (self.context).Map(memory, 0, D3D11_MAP_READ, 0, Some(&raw mut map)) }?;
        self.mapped = Some((map.pData.cast_const().cast(), map.RowPitch as usize));
        if map.pData.is_null() || (map.RowPitch as usize) < usize::from(self.width) * 4 {
            return Err(not_ours());
        }
        Ok(())
    }

    /// All rows of the picture, and how many bytes lie from one to the next. None before `read`.
    fn bytes(&self) -> (usize, &[u8]) {
        let Some((start, stride)) = self.mapped else {
            return (0, &[]);
        };
        let length = stride * (usize::from(self.height) - 1) + usize::from(self.width) * 4;
        // SAFETY: the memory was made with this many rows, `stride` bytes apart, and `read` has seen that a row fits in
        // there. It stays until it is given back, which needs `&mut self`.
        (stride, unsafe { slice::from_raw_parts(start, length) })
    }

    /// Nothing large stays, so that the next film does not need the same again beside it. The border goes at once, too.
    fn stop(&mut self) {
        self.give_back();
        let _ = self.session.Close();
        let _ = self.pool.Close();
        // Windows gives no program two bells.
        (self.bell, self.memory) = (None, None);
        // SAFETY: it takes nothing. Without it the card keeps what is given back for its next work.
        unsafe { self.context.Flush() };
    }
}

impl Drop for Film {
    fn drop(&mut self) {
        self.stop();
    }
}

/// What makes objects of this class. Only Windows is asked for it, and its answer counts.
fn of_windows<T: Interface>(class: &str) -> Answer<T> {
    let class = HSTRING::from(class);
    // SAFETY: the calls take nothing but the name.
    unsafe {
        match RoGetActivationFactory(&class) {
            Err(e) if e.code() == CO_E_NOTINITIALIZED => {
                CoIncrementMTAUsage()?; // for the whole program, until it ends
                RoGetActivationFactory(&class)
            }
            found => found,
        }
    }
}

/// Something that Windows does not say, as far as we know it.
fn not_ours() -> Error {
    Error::new(
        windows::Win32::Foundation::E_UNEXPECTED,
        "a picture of another kind",
    )
}

fn no_picture() -> End {
    End::Broken("Windows makes no picture".into())
}

/// The part of a length that lies between 0 and `all`.
fn inside(start: i32, length: i32, all: u16) -> Option<(u16, u16)> {
    let end = start.saturating_add(length).min(all.into());
    let start = start.max(0);
    // Both between 0 and `all`.
    (start < end).then(|| (start as u16, (end - start) as u16))
}

/// The graphics card that the display is connected to, if it is not the one of this device. Only there it has a bell.
fn other_card(device: &ID3D11Device, monitor: HMONITOR) -> Option<IDXGIAdapter> {
    // SAFETY: the calls take what the ones before them gave. The last card is followed by an error.
    unsafe {
        let card = device.cast::<IDXGIDevice>().ok()?.GetAdapter().ok()?;
        if bell::output(&card, monitor).is_ok() {
            return None;
        }
        let all: IDXGIFactory1 = card.GetParent().ok()?;
        (0..)
            .map_while(|n| all.EnumAdapters(n).ok())
            .find(|card| bell::output(card, monitor).is_ok())
    }
}

/// On this card, or on the first one.
fn device(card: Option<&IDXGIAdapter>) -> Answer<(ID3D11Device, ID3D11DeviceContext)> {
    let make = |kind| {
        let (mut device, mut context) = (None, None);
        // SAFETY: it only writes the two, and both are there if it says so.
        unsafe {
            D3D11CreateDevice(
                card,
                kind,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }?;
        device.zip(context).ok_or_else(Error::empty)
    };
    if card.is_some() {
        return make(D3D_DRIVER_TYPE_UNKNOWN);
    }
    // Without a graphics card Windows computes it itself.
    make(D3D_DRIVER_TYPE_HARDWARE).or_else(|_| make(D3D_DRIVER_TYPE_WARP))
}

fn memory(
    device: &ID3D11Device,
    form: DXGI_FORMAT,
    width: u16,
    height: u16,
) -> Answer<ID3D11Texture2D> {
    let what = D3D11_TEXTURE2D_DESC {
        Width: width.into(),
        Height: height.into(),
        MipLevels: 1,
        ArraySize: 1,
        Format: form,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        ..Default::default()
    };
    let mut memory = None;
    // SAFETY: it only writes the one that it makes.
    unsafe { device.CreateTexture2D(&raw const what, None, Some(&raw mut memory)) }?;
    memory.ok_or_else(Error::empty)
}

pub struct Windows {
    /// Before `watch`, as it uses the event in there.
    film: Film,
    watch: Watch,
    display: Display,
    /// To choose from, as they were at the beginning.
    screens: Vec<Display>,
    scale: u16,
    /// Our memory does not have the whole picture yet, and since when.
    all: bool,
    since: Instant,
    /// A picture came that was not handed out yet, and what is different in it.
    came: bool,
    changes: Vec<Rect>,
    handed_out: Vec<Rect>,
    /// Windows sends pictures by itself. Only then a bell is trusted, as what it says can come later than the picture.
    is_steady: bool,
    /// Once.
    says: Option<Box<dyn Fn() + Send>>,
}

impl Windows {
    /// `ended` is called in another thread as soon as the capture is over because of a lock and the like. [`Self::news`] then
    /// says so, too.
    pub fn open(
        ended: Box<dyn Fn() + Send + Sync>,
        says: Box<dyn Fn() + Send>,
    ) -> Result<Self, NotOpen> {
        // Else Windows tells of smaller displays than there are. An error: it is set already.
        // SAFETY: a number for this program.
        let _ =
            unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let text = |e: Error| NotOpen::NotThere(e.to_string());
        // First it listens, then it looks: so no lock is missed in between.
        let watch = Watch::new(ended).map_err(text)?;
        if !is_in_front() {
            return Err(NotOpen::Locked);
        }
        let display = Display::main().ok_or(NotOpen::NotThere("no display".into()))?;
        Ok(Self {
            film: Film::start(display, None, watch.signal()).map_err(text)?,
            watch,
            display,
            screens: display.choice(Display::all().collect()),
            scale: display.scale().unwrap_or(120),
            all: true,
            since: Instant::now(),
            came: false,
            changes: Vec::new(),
            handed_out: Vec::new(),
            is_steady: false,
            says: Some(says),
        })
    }

    /// Which one is shown, and how many there are, both from 1.
    pub fn screens(&self) -> (u8, u8) {
        let shown = self.screens.iter().position(|one| one.is(&self.display));
        (shown.map_or(1, |at| at as u8 + 1), self.screens.len() as u8)
    }

    /// Shows this one from now on, or the next one that can be shown. If there is none, the old one begins anew, or
    /// another one if that is gone by then. `false`: it just stays.
    pub fn choose(&mut self, number: u8) -> Result<bool, End> {
        let (first, all) = (usize::from(number).wrapping_sub(1), self.screens.len());
        if first >= all {
            return Ok(false);
        }
        let mut is_over = false;
        for at in 0..all {
            let next = self.screens[(first + at) % all];
            if next.is(&self.display) {
                break;
            }
            let Some(next) = next.again() else {
                continue;
            };
            self.stop();
            is_over = true;
            if let Ok(film) = Film::start(next, None, self.watch.signal()) {
                (self.film, self.display) = (film, next);
                return Ok(true);
            }
        }
        if is_over {
            // While a display is pulled out Windows finds none for a moment. Then the old one never comes back, another one does.
            let others = (0..all).map(|at| self.screens[(first + at) % all]);
            let ones: Vec<_> = [self.display].into_iter().chain(others).collect();
            self.start_one_of(&ones, None)?;
        }
        Ok(is_over)
    }

    /// Ends a `wait`, from any thread. [`Self::was_rung`] then says so once.
    pub fn bell(&self) -> Box<dyn Fn() + Send> {
        let signal = self.watch.signal().clone();
        Box::new(move || signal.ring())
    }

    pub fn was_rung(&self) -> bool {
        self.watch.signal().was_rung()
    }

    /// Windows makes the pictures by itself, so there is nothing to ask for.
    pub fn want_picture(&mut self) {}

    /// Waits until `news` may have something to say, at most so long. `news` is the last call before it.
    pub fn wait(&self, limit: Option<Duration>) {
        self.watch.signal().wait(limit);
    }

    /// What came. Does not wait, but after a change of the displays or a new start of the driver it begins anew.
    pub fn news(&mut self) -> Result<News, End> {
        #[cfg(test)]
        tests::TURNS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.watch.signal().is_over() {
            return Err(End::Locked);
        }
        if self.watch.signal().was_dark() {
            self.since = Instant::now();
        }
        self.fetch()?;
        let is_dark = self.watch.signal().is_dark();
        let is_late = self.all && !is_dark;
        if is_late && self.since.elapsed() > FIRST_PICTURE {
            return Err(no_picture());
        }
        Ok(News {
            picture: self.came,
            is_dark,
            again: is_late.then_some(FIRST_PICTURE),
            ..News::default()
        })
    }

    /// The picture as it is now, and where it may be different from the last time. The size can be another one.
    pub fn grab(&mut self) -> Result<(Frame<'_>, &[Rect]), End> {
        let begin = Instant::now();
        self.handed_out.clear();
        loop {
            self.fetch()?;
            if !self.all {
                self.handed_out.append(&mut self.changes);
                match self.film.read() {
                    // Windows tells us that there is another monitor only after its first picture.
                    Ok(()) if path(&self.display.name) == self.display.path => break,
                    Ok(()) => self.start_again(None)?,
                    // The next `fetch` begins anew.
                    Err(_) if self.film.is_lost() => {}
                    Err(e) => return Err(e.into()),
                }
            }
            self.look()?;
            if begin.elapsed() > FIRST_PICTURE {
                return Err(no_picture());
            }
            self.wait(Some(LOOK_AGAIN[1]));
        }
        self.came = false;
        self.scale = self.display.scale().unwrap_or(self.scale);
        // After the picture was taken: if it is not locked now, it was not then.
        self.look()?;
        let (width, height) = (self.film.width, self.film.height);
        let (stride, bytes) = self.film.bytes();
        let frame = Frame::new(width, height, self.scale, stride, bytes)
            .ok_or_else(|| End::Broken(format!("a picture of {width} x {height}")))?;
        Ok((frame, &self.handed_out))
    }

    /// It is in the picture: Windows draws it there, whatever it is, and hides it when it is hidden.
    pub fn pointer(&mut self) -> Result<Pointer, End> {
        Ok(Pointer {
            place: None,
            shape: None,
        })
    }

    /// Nothing leaves without it.
    fn look(&self) -> Result<(), End> {
        if self.watch.signal().is_over() || !is_in_front() {
            return Err(End::Locked);
        }
        Ok(())
    }

    /// Takes what came into our memory.
    fn fetch(&mut self) -> Result<(), End> {
        let signal = self.watch.signal();
        let (is_closed, is_new_layout) = (signal.was_lost(), signal.is_new_layout());
        if is_closed || self.film.is_lost() {
            self.start_again(None)?;
        } else if is_new_layout {
            let size = |area: RECT| (area.right - area.left, area.bottom - area.top);
            match self.display.again() {
                Some(now)
                    if now.monitor == self.display.monitor
                        && size(now.area) == size(self.display.area) =>
                {
                    self.display = now;
                }
                _ => self.start_again(None)?,
            }
        }
        // Without a picture this is an error as well.
        while let Ok(frame) = self.film.pool.TryGetNextFrame() {
            let taken = self.take(&frame);
            // Windows makes no new one in its place before this.
            let _ = frame.Close();
            self.check(taken)?;
        }
        Ok(())
    }

    fn check(&mut self, taken: Answer<Option<SizeInt32>>) -> Result<(), End> {
        match taken {
            Ok(None) => Ok(()),
            Ok(size) => self.start_again(size),
            Err(_) if self.film.is_lost() => self.start_again(None),
            Err(e) => Err(e.into()),
        }
    }

    /// If the picture has another size, everything has to be made anew with that.
    fn take(&mut self, frame: &Direct3D11CaptureFrame) -> Answer<Option<SizeInt32>> {
        let size = frame.ContentSize()?;
        let (width, height) = (self.film.width, self.film.height);
        if (size.Width, size.Height) != (width.into(), height.into()) {
            return Ok(Some(size));
        }
        // SAFETY: every surface of Windows can be asked for its texture.
        let picture: ID3D11Texture2D = unsafe {
            let surface = frame.Surface()?;
            (surface.cast::<IDirect3DDxgiInterfaceAccess>()?).GetInterface()?
        };
        let whole = Rect {
            x: 0,
            y: 0,
            width,
            height,
        };
        let changes = self.film.changes(frame, self.display.monitor);
        let has_bell = self.film.bell.is_some();
        if !self.is_steady && self.film.bell.as_ref().is_some_and(|bell| bell.is_steady) {
            self.is_steady = true;
            if let Some(says) = self.says.take() {
                says();
            }
        }
        let changes = match changes {
            Some(changes) if !self.all && (self.is_steady || !has_bell) => changes,
            _ => vec![whole],
        };
        // Older Windows sends the same picture again and again.
        if changes.is_empty() {
            return Ok(None);
        }
        self.film.copy(&picture, &changes)?;
        self.all = false;
        self.came |= !changes.is_empty();
        self.changes.extend(changes);
        // Nobody has fetched for long: comparing all is cheaper than a long list.
        if self.changes.len() > MANY {
            self.changes = vec![whole];
        }
        Ok(None)
    }

    /// Nothing of the old capture goes out any more.
    fn stop(&mut self) {
        self.film.stop();
        (self.all, self.came, self.since) = (true, false, Instant::now());
        self.changes.clear();
        self.handed_out.clear();
        // Another display has to earn the trust anew.
        self.is_steady = false;
    }

    fn start_again(&mut self, size: Option<SizeInt32>) -> Result<(), End> {
        self.start_one_of(&[self.display], size)
    }

    /// The first of them that is there.
    fn start_one_of(&mut self, ones: &[Display], size: Option<SizeInt32>) -> Result<(), End> {
        self.stop();
        let mut end = End::Gone;
        for pause in LOOK_AGAIN {
            sleep(pause);
            let Some(display) = ones.iter().find_map(|one| one.again()) else {
                end = End::Gone;
                continue;
            };
            match Film::start(display, size, self.watch.signal()) {
                Ok(film) => {
                    (self.film, self.display) = (film, display);
                    return Ok(());
                }
                Err(e) => end = e.into(),
            }
        }
        Err(end)
    }
}

#[cfg(test)]
mod tests;
