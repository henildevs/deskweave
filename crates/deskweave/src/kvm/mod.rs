// SPDX-License-Identifier: GPL-3.0-only

#[cfg(all(target_os = "linux", feature = "kvm-portal"))]
pub mod again;
pub mod capture;
#[cfg(feature = "drag")]
pub mod carry;
pub mod crossing;
pub mod drive;
#[cfg(all(target_os = "linux", feature = "kvm-portal"))]
mod edge_portal;
#[cfg(target_os = "linux")]
mod edge_strips;
#[cfg(any(target_os = "macos", windows, test))]
mod hold_core;
#[cfg(target_os = "linux")]
mod hyprland_lock;
pub mod keys;
pub mod lane;
#[cfg(target_os = "linux")]
mod late;
#[cfg(any(target_os = "macos", test))]
mod mac_core;
#[cfg(all(feature = "drag", target_os = "macos"))]
mod mac_drag;
#[cfg(any(target_os = "macos", test))]
mod mac_events;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "macos")]
mod macos_capture;
#[cfg(feature = "drag")]
pub mod news;
pub mod receiver;
#[cfg(all(target_os = "linux", feature = "kvm-portal"))]
mod remote_desktop;
pub mod sending;
pub mod service;
#[cfg(target_os = "linux")]
mod virtual_input;
#[cfg(target_os = "linux")]
pub mod wayland;
#[cfg(target_os = "linux")]
pub mod wayland_capture;
#[cfg(target_os = "linux")]
pub mod wayland_held;
#[cfg(windows)]
pub mod windows;
#[cfg(windows)]
mod windows_capture;
#[cfg(any(windows, test))]
mod windows_core;
#[cfg(windows)]
mod windows_input;
#[cfg(any(windows, test))]
mod windows_keys;
#[cfg(windows)]
mod windows_watch;
#[cfg(target_os = "linux")]
mod wire;
#[cfg(target_os = "linux")]
pub mod x11;
#[cfg(target_os = "linux")]
pub mod x11_capture;
#[cfg(all(feature = "drag", target_os = "linux"))]
mod x_drag;

use std::cell::{Cell, RefCell};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use log::{debug, warn};
use serde_json::Value;
use tokio::net::UdpSocket;
use tokio::sync::mpsc::{UnboundedSender, WeakUnboundedSender};
use tokio::sync::{Notify, oneshot, watch};

use crate::changes::{self, Changes};
use crate::devices::{LinkMsg, Ways};
use crate::features::Reason;
use crate::few::FewMap;
use crate::identity::KvmConfig;
use crate::json::json;
use crate::packet::{self, Packet};

use self::capture::{Capture, Captured};
use self::lane::{
    EventKind, InputEvent, LaneBody, LaneKey, MAX_DATAGRAM_LEN, RawLaneKeys, ReplayWindow,
    ScrollAxis,
};
use self::receiver::{EDGES, Edge, InjectOp, MoveTotals, Receiver, Via};
use self::sending::Sending;

/// Most events in one `deskweave.kvm.events` packet. A TLS line has room for many thousands, and
/// injecting them all would hold up everything else the daemon does.
const MAX_EVENTS_PER_TLS_PACKET: usize = 256;
/// Windows waits 300 ms with each step for a program that listens to all input and hangs (plan 19, R12). A step that
/// took this long is the last one of its packet, apart from what lets something go: 256 would take over a minute.
/// A move right before the release of a button stays, too, so that what is dragged lands where it should.
const SLOW_STEP: Duration = Duration::from_millis(100);
/// What waits longer, waits for a desktop that hangs. Who sees that stops typing, and what was typed
/// before could go to another program when the desktop wakes up.
const LONGEST: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });
#[cfg(unix)]
fn clock(clock: libc::clockid_t) -> Duration {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: it only writes to `time`. It cannot fail with the clocks that we ask.
    unsafe { libc::clock_gettime(clock, &raw mut time) };
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

/// How long this computer has slept since it was started: [`Instant`] stands still meanwhile, except on Windows.
fn slept() -> Duration {
    #[cfg(unix)]
    let slept = slept_by(clock);
    #[cfg(windows)]
    let slept = Duration::ZERO;
    slept
}

#[cfg(unix)]
fn slept_by(clock: impl Fn(libc::clockid_t) -> Duration) -> Duration {
    #[cfg(target_os = "linux")]
    let (all, awake) = (libc::CLOCK_BOOTTIME, libc::CLOCK_MONOTONIC);
    #[cfg(target_os = "macos")]
    let (all, awake) = (libc::CLOCK_MONOTONIC_RAW, libc::CLOCK_UPTIME_RAW);
    clock(all).saturating_sub(clock(awake))
}

/// How long a backend may take to close. The portal is asked over D-Bus and may never answer.
const SHUTDOWN_WAIT: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 2000 });

/// What somebody has just allowed. It is also tried if it has ended or did not start, or if it was stopped.
#[derive(Debug, Clone, Copy, Default)]
pub struct Allowed {
    pub receive: bool,
    /// In both directions: a pointer that has come from another computer goes home through it.
    pub capture: bool,
    /// Nobody did anything here: a place followed the other computer. After a no the desktop is not asked again for it.
    pub follows: bool,
}

/// See [`Allowed::follows`].
pub const FOLLOWS: &str = "follows";

impl Allowed {
    /// Among these features.
    pub fn of(ids: &[&str]) -> Self {
        let receive = ids.contains(&crate::features::KVM_RECEIVE);
        let capture = receive || ids.contains(&crate::features::KVM_SEND);
        let follows = ids.contains(&FOLLOWS);
        Self {
            receive,
            capture,
            follows,
        }
    }
}

fn hangs() -> Reason {
    // The other computer has no sentence for this word, and says that it is not possible right now.
    Reason::new("hangs", "the desktop stands still")
}

/// Requests to the task that owns the [`KvmManager`].
pub enum KvmCtl {
    Status(oneshot::Sender<Value>),
    Apply {
        config: KvmConfig,
        again: Allowed,
        reply: oneshot::Sender<Value>,
    },
    /// The user wants the pointer back.
    GoHome,
    /// See [`service::KvmService::hold`].
    #[cfg(feature = "screen")]
    Hold(bool, oneshot::Sender<()>),
    /// The backend that [`KvmManager::start_receiving`] opened in the background.
    BackendOpened(Backend),
    /// The desktop ended the control, or refused it. Whether it is locked, if that can be told.
    #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
    DesktopEnded(again::End, Option<bool>),
    /// The same for the capture.
    CaptureOpened(Capture),
    /// The screen is unlocked.
    #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
    CaptureMayBegin,
    /// The portal had ended it. Nobody stopped it.
    #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
    CaptureAgain,
    CaptureFailed(Reason),
    /// What became of the drag that pushed at an edge.
    #[cfg(feature = "drag")]
    /// For this device.
    DragAnswered(String, Result<carry::Taken, Reason>),
    /// The files that were dropped cannot go to this device.
    #[cfg(feature = "drag")]
    DropRefused(String, Reason),
}

pub fn bind_lane_socket() -> std::io::Result<(Rc<UdpSocket>, u16)> {
    let std_sock = std::net::UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))?;
    std_sock.set_nonblocking(true)?;
    let port = std_sock.local_addr()?.port();
    let sock = UdpSocket::from_std(std_sock)?;
    Ok((Rc::new(sock), port))
}

pub enum Backend {
    #[cfg(target_os = "linux")]
    X11(Box<x11::X11Backend>),
    #[cfg(target_os = "linux")]
    Wayland(wayland::WaylandBackend),
    #[cfg(target_os = "macos")]
    Macos(Box<macos::MacosBackend>),
    #[cfg(windows)]
    Windows(windows::WindowsBackend),
    None {
        reason: Reason,
    },
    #[cfg(test)]
    Recording(tests::Recorder),
}

/// Which input systems to try: `(Wayland, X11)`. In a Wayland session X11 means Xwayland, where
/// injected input reaches only X11 windows, so it is not a fallback for a failed Wayland backend.
#[cfg(target_os = "linux")]
fn systems_to_try(wayland_set: bool, x11_set: bool, session: Option<&str>) -> (bool, bool) {
    let wayland = wayland_set || session == Some("wayland");
    (wayland, x11_set && (!wayland || session == Some("x11")))
}

/// Whether the desktop may ask somebody for each other set of edges.
pub fn desktop_asks() -> bool {
    #[cfg(target_os = "linux")]
    {
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        let asks = ["GNOME", "KDE"].iter().any(|name| desktop.contains(name));
        asks && systems_here().0
    }
    #[cfg(not(target_os = "linux"))]
    false
}

/// The desktop that asks, and what it has allowed for good: that this computer is controlled, and that it controls.
/// `None`: nobody is asked here.
#[cfg(all(target_os = "linux", feature = "kvm-portal"))]
pub fn allowed_for_good() -> Option<(&'static str, [bool; 2])> {
    use remote_desktop::Token;
    if !desktop_asks() {
        return None;
    }
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let is_saved = |token: Result<Token, String>| token.is_ok_and(|token| token.is_saved());
    let saved = [Token::here(), Token::of_capture()].map(is_saved);
    Some((
        if desktop.contains("KDE") {
            "kde"
        } else {
            "gnome"
        },
        saved,
    ))
}

#[cfg(target_os = "linux")]
fn systems_here() -> (bool, bool) {
    let is_set = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    let session = std::env::var("XDG_SESSION_TYPE").ok();
    systems_to_try(
        is_set("WAYLAND_DISPLAY"),
        is_set("DISPLAY"),
        session.as_deref(),
    )
}

impl Backend {
    pub fn none(reason: impl Into<Reason>) -> Self {
        Self::None {
            reason: reason.into(),
        }
    }

    pub async fn open() -> Self {
        #[cfg(target_os = "macos")]
        {
            match macos::MacosBackend::open() {
                Ok(b) => Self::Macos(Box::new(b)),
                Err(reason) => {
                    warn!("kvm: backend unavailable: {}", reason.text);
                    Self::None { reason }
                }
            }
        }

        #[cfg(target_os = "linux")]
        {
            let (try_wayland, try_x11) = systems_here();
            let mut reason = Reason::new("not_possible", "no display");
            if try_wayland {
                match wayland::WaylandBackend::open().await {
                    Ok(b) => return Self::Wayland(b),
                    Err(e) => {
                        reason.why = e.why;
                        reason.text = format!("no Wayland input emulation available ({})", e.text);
                    }
                }
            }
            if try_x11 {
                match x11::X11Backend::open().await {
                    Ok(b) => return Self::X11(Box::new(b)),
                    Err(e) => {
                        let text = format!("X11 input emulation unavailable: {e}");
                        reason = Reason::new("not_possible", text);
                    }
                }
            }
            warn!("kvm: {}", reason.text);
            Self::None { reason }
        }

        #[cfg(windows)]
        match windows::WindowsBackend::open() {
            Ok(b) => Self::Windows(b),
            Err(reason) => {
                warn!("kvm: {}", reason.text);
                Self::None { reason }
            }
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
            #[cfg(test)]
            Self::Recording(_) => "recording",
        }
    }

    pub fn reason(&self) -> Option<&Reason> {
        match self {
            Self::None { reason } => Some(reason),
            _ => None,
        }
    }

    /// Injects one operation. An error means the backend no longer works.
    pub fn apply(&mut self, op: InjectOp) -> Result<(), String> {
        match self {
            #[cfg(target_os = "linux")]
            Self::X11(b) => b.apply(op),
            #[cfg(target_os = "linux")]
            Self::Wayland(b) => b.apply(op),
            #[cfg(target_os = "macos")]
            Self::Macos(b) => b.apply(op),
            #[cfg(windows)]
            Self::Windows(b) => {
                b.apply(op);
                Ok(())
            }
            Self::None { .. } => Ok(()),
            #[cfg(test)]
            Self::Recording(r) => r.apply(op),
        }
    }

    /// Where along `edge` the pointer is now, `Some(None)` if it is not at that edge. `None` where
    /// the capture reports the edge instead, or if the system did not answer.
    pub fn at_edge(&self, edge: Edge) -> Option<Option<f64>> {
        #[cfg(target_os = "macos")]
        if let Self::Macos(b) = self {
            return b.at_edge(edge);
        }
        #[cfg(windows)]
        if let Self::Windows(b) = self {
            return b.at_edge(edge);
        }
        #[cfg(test)]
        if let Self::Recording(r) = self {
            return r.at_edge(edge);
        }
        let _ = edge;
        None
    }

    /// Why nobody can drive this computer now, although the backend works.
    fn hindrance(&self) -> Option<Reason> {
        match self {
            #[cfg(target_os = "linux")]
            Self::Wayland(b) => b.hindrance(),
            #[cfg(windows)]
            Self::Windows(_) => windows_watch::hindrance(),
            #[cfg(test)]
            Self::Recording(r) => r.hindrance.borrow().clone(),
            _ => None,
        }
    }

    fn has_mouse(&self) -> bool {
        match self {
            #[cfg(windows)]
            Self::Windows(_) => windows::has_mouse(),
            #[cfg(test)]
            Self::Recording(r) => !r.no_mouse.get(),
            _ => true,
        }
    }

    /// Listens to the mouse and the keyboard here, or not any more. Elsewhere the capture does that.
    fn listen(&mut self, on: bool) {
        #[cfg(windows)]
        if let Self::Windows(b) = self {
            b.watch = on.then(|| b.watch.take().unwrap_or_else(windows_watch::Watch::open));
        }
        #[cfg(test)]
        if let Self::Recording(r) = self {
            r.listens.set(on);
        }
        let _ = on;
    }

    /// From now on a step counts scaled pixels, or real ones. The scale that counts on X11 is the one of this moment.
    fn count_scaled(&mut self, is_scaled: bool) {
        #[cfg(target_os = "linux")]
        if let Self::X11(b) = self {
            b.count_scaled(is_scaled);
        }
        #[cfg(windows)]
        if let Self::Windows(b) = self {
            b.is_scaled = is_scaled && windows::knows_scales();
        }
        #[cfg(test)]
        if let Self::Recording(r) = self {
            r.is_scaled.set(is_scaled);
        }
        let _ = is_scaled;
    }

    /// How far a step that came in goes at an edge where the capture sees it: only on X11.
    fn scale(&self) -> f64 {
        match self {
            #[cfg(target_os = "linux")]
            Self::X11(b) => b.scale(),
            #[cfg(test)]
            Self::Recording(r) if r.is_scaled.get() => r.scale.get(),
            _ => 1.0,
        }
    }

    /// What [`Self::listen`] hears, and that the desktop ended it (Wayland).
    async fn next_here(&mut self) -> Captured {
        #[cfg(target_os = "linux")]
        if let Self::Wayland(b) = self {
            return b.next().await;
        }
        #[cfg(windows)]
        if let Self::Windows(b) = self
            && let Some(watch) = &mut b.watch
        {
            return watch.next().await;
        }
        std::future::pending().await
    }

    /// What waits for a desktop that hangs is not done any more, apart from letting go.
    fn forget_waiting(&mut self) {
        #[cfg(target_os = "linux")]
        if let Self::Wayland(b) = self {
            b.forget_waiting();
        }
        #[cfg(test)]
        if let Self::Recording(r) = self {
            r.forgot.set(true);
        }
    }

    pub fn clear_scroll(&mut self) {
        #[cfg(target_os = "linux")]
        if let Self::X11(b) = self {
            b.clear_scroll();
        }
        #[cfg(target_os = "macos")]
        if let Self::Macos(b) = self {
            b.clear_scroll();
        }
        #[cfg(windows)]
        if let Self::Windows(b) = self {
            b.clear_rests();
        }
    }

    pub async fn shutdown(self) {
        #[cfg(target_os = "linux")]
        if let Self::X11(b) = self {
            return b.shutdown().await;
        }
        let closed = async {
            match self {
                #[cfg(target_os = "linux")]
                Self::Wayland(b) => b.shutdown().await,
                #[cfg(windows)]
                Self::Windows(b) => b.shutdown().await,
                #[cfg(test)]
                Self::Recording(r) => r.shutdown().await,
                _ => {}
            }
        };
        if tokio::time::timeout(SHUTDOWN_WAIT, closed).await.is_err() {
            warn!("kvm: the input backend did not close in time; dropped it");
        }
    }
}

/// Parses a JSON-form event from `deskweave.kvm.events`.
pub fn parse_json_event(val: &Value) -> Option<InputEvent> {
    let obj = val.as_object()?;
    let seq = u32::try_from(obj.get("seq")?.as_u64()?).ok()?;
    let fence_move = u32::try_from(obj.get("moveSeq")?.as_u64()?).ok()?;
    let fence = obj.get("fence")?.as_array()?;
    if fence.len() != 2 {
        return None;
    }
    let fence_dx = fence[0].as_f64()?;
    let fence_dy = fence[1].as_f64()?;
    if !fence_dx.is_finite() || !fence_dy.is_finite() {
        return None;
    }

    let kind = if let Some(b) = obj.get("button").and_then(Value::as_object) {
        let code = u16::try_from(b.get("code")?.as_u64()?).ok()?;
        let pressed = b.get("pressed")?.as_bool()?;
        EventKind::Button { code, pressed }
    } else if let Some(k) = obj.get("key").and_then(Value::as_object) {
        let code = u16::try_from(k.get("code")?.as_u64()?).ok()?;
        let pressed = k.get("pressed")?.as_bool()?;
        EventKind::Key { code, pressed }
    } else if let Some(s) = obj.get("scroll").and_then(Value::as_object) {
        let axis = parse_axis(s.get("axis")?.as_str()?)?;
        let v120 = i32::try_from(s.get("v120")?.as_i64()?).ok()?;
        EventKind::Scroll { axis, v120 }
    } else {
        let s = obj.get("scrollSmooth").and_then(Value::as_object)?;
        let axis = parse_axis(s.get("axis")?.as_str()?)?;
        let value = s.get("value")?.as_f64()?;
        if !value.is_finite() {
            return None;
        }
        EventKind::ScrollSmooth { axis, value }
    };

    Some(InputEvent {
        seq,
        fence_move,
        fence_dx,
        fence_dy,
        kind,
    })
}

fn parse_axis(s: &str) -> Option<ScrollAxis> {
    match s {
        "vertical" => Some(ScrollAxis::Vertical),
        "horizontal" => Some(ScrollAxis::Horizontal),
        _ => None,
    }
}

pub fn parse_edge(s: &str) -> Option<Edge> {
    EDGES.into_iter().find(|edge| edge.name() == s)
}

fn body_u32(pkt: &Packet, name: &str) -> Option<u32> {
    u32::try_from(pkt.body.get(name)?.as_u64()?).ok()
}

/// A link's input lane. No other one ever follows it on the same link: the keys come from the link's
/// TLS session, so starting `tx_seq` or `replay` again under them would reuse AES-GCM nonces and
/// accept recorded input.
struct Lane {
    tx_key: LaneKey,
    rx_key: LaneKey,
    tx_seq: u64,
    replay: ReplayWindow,
}

impl Lane {
    fn new(raw: &RawLaneKeys) -> Self {
        Self {
            tx_key: LaneKey::new(&raw.tx),
            rx_key: LaneKey::new(&raw.rx),
            tx_seq: 0,
            replay: ReplayWindow::new(),
        }
    }
}

struct PeerState {
    peer_ip: IpAddr,
    /// `None`: everything goes over TLS.
    lane: Option<Lane>,
    receiver: Receiver,
    /// Weak: the link ends when the registry drops its sender.
    tx: WeakUnboundedSender<LinkMsg>,
    /// Gone: it may not drive any more, and the news of that waits behind these packets.
    may: Weak<()>,
    ways: Ways,
    /// The route of the last `enter` that we sent on this link.
    last_sent_route: u32,
}

type FirstCrossing = Box<dyn FnOnce(&str)>;

/// Everything about sharing mouse and keyboard: the paired peers, the UDP input lane socket, the
/// backend that injects, and the capture ([`sending`]).
pub struct KvmManager {
    receive: bool,
    /// Somebody here has to answer who may see this screen. Until then nobody comes in: it could be the one who asks.
    #[cfg(feature = "screen")]
    held: bool,
    /// See [`KvmConfig::swaps`].
    swaps: Vec<String>,
    backend: Backend,
    /// A backend is being opened in the background; its result comes as `BackendOpened`.
    opening: bool,
    #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
    again: again::Again,
    /// Answers to a change, held until the backend is open.
    waiting: Vec<oneshot::Sender<Value>>,
    ctl_tx: UnboundedSender<KvmCtl>,
    pub lane_socket: Option<Rc<UdpSocket>>,
    lane_port: u16,
    peers: FewMap<String, PeerState>,
    sending: Sending,
    changes: Changes,
    /// Told whether another computer drives this one.
    pub driven: watch::Sender<bool>,
    /// While a permission of the desktop is in use, which the desktop may show (GNOME, KDE), and nobody uses it: the
    /// computers that may, and are here.
    pub ready: Rc<RefCell<Option<Vec<String>>>>,
    /// The desktop did not allow the capture, and a computer is here that the pointer could go to. The app reads the same
    /// answer of the desktop in the status.
    pub stays: Rc<Cell<bool>>,
    /// Told when the emergency keys have turned sending off, so that this can be saved.
    pub emergency: Rc<Notify>,
    /// Told when no pointer is away and no guest is here: a place may wait for that.
    pub placed: Rc<Notify>,
    /// Called once, with the ID of the first device that lets this computer drive it.
    pub on_first_crossing: Option<FirstCrossing>,
    #[cfg(feature = "drag")]
    pub files: Option<carry::Files>,
    #[cfg(feature = "drag")]
    pub news: Rc<RefCell<news::News>>,
    /// The device from which the pointer came home last because the connection broke, and how often that was.
    pub lost: Rc<RefCell<(String, u64)>>,
}

impl PeerState {
    /// It may control this computer, now.
    #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
    fn may_control(&self) -> bool {
        self.ways.may_control && self.may.strong_count() > 0
    }
}

impl KvmManager {
    pub fn new(ctl_tx: UnboundedSender<KvmCtl>, changes: Changes) -> Self {
        Self {
            receive: false,
            #[cfg(feature = "screen")]
            held: false,
            swaps: Vec::new(),
            backend: Backend::none("receive off"),
            opening: false,
            #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
            again: again::Again::default(),
            waiting: Vec::new(),
            ctl_tx,
            lane_socket: None,
            lane_port: 0,
            peers: FewMap::default(),
            sending: Sending::new(),
            changes,
            driven: watch::Sender::default(),
            ready: Rc::default(),
            stays: Rc::default(),
            emergency: Rc::new(Notify::new()),
            placed: Rc::default(),
            on_first_crossing: None,
            #[cfg(feature = "drag")]
            files: None,
            #[cfg(feature = "drag")]
            news: Rc::default(),
            lost: Rc::default(),
        }
    }

    /// Something in the status is new.
    fn mark(&self) {
        self.changes.mark(changes::KVM);
    }

    /// The user may have given the permission since. macOS tells nobody.
    #[cfg(target_os = "macos")]
    async fn look_for_permission(&mut self) {
        if self.receive
            && matches!(&self.backend, Backend::None { reason } if reason.why == Some("no_permission"))
            && macos::may_control()
        {
            let backend = Backend::open().await;
            self.on_backend_opened(backend).await;
        }
        if let Capture::MacOs(capture) = &mut self.sending.capture
            && let Err(reason) = capture.look()
        {
            self.capture_failed(reason).await;
        }
        // The screen is unlocked, or the permission is there. The window asks again after each
        // change, also after a try that failed.
        if self.sending.failed
            && macos_capture::why_not().is_none()
            && self.sending.may_try(Instant::now())
        {
            self.update_capture().await;
        }
    }

    /// The thread for the mouse on Windows hung, so its hooks were taken out. When it is gone, another one can do it.
    #[cfg(any(windows, test))]
    async fn try_hung_capture(&mut self, now: Instant) {
        if self.sending.has_hung() && self.sending.may_try(now) {
            if Capture::is_hung() {
                self.sending.failed = true;
            } else {
                self.update_capture().await;
            }
        }
    }

    pub async fn handle_ctl(&mut self, ctl: KvmCtl) {
        match ctl {
            KvmCtl::Status(reply) => {
                // The window asks again and again while it says that the permission is missing.
                #[cfg(target_os = "macos")]
                self.look_for_permission().await;
                let _ = reply.send(self.status_json());
            }
            KvmCtl::Apply {
                config,
                again,
                reply,
            } => {
                if again.capture {
                    self.sending.stopped = false;
                    #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
                    self.again.counts_anew();
                }
                self.sending.follows = again.follows;
                self.apply_config(config).await;
                self.sending.follows = false;
                #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
                let again = Allowed {
                    receive: again.receive && self.may_ask_now(),
                    ..again
                };
                if again.receive && self.receive {
                    self.start_receiving();
                }
                self.waiting.push(reply);
            }
            KvmCtl::GoHome => self.go_home("the user asked for it", None).await,
            #[cfg(feature = "screen")]
            KvmCtl::Hold(on, reply) => {
                self.held = on;
                if on {
                    self.end_visits().await;
                    self.check_driven().await;
                }
                let _ = reply.send(());
            }
            KvmCtl::BackendOpened(backend) => {
                self.on_backend_opened(backend).await;
                #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
                {
                    self.forget_permissions();
                    self.after_opening().await;
                }
            }
            #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
            KvmCtl::DesktopEnded(end, locked) => self.on_desktop_ended(end, locked),
            KvmCtl::CaptureOpened(capture) => {
                #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
                self.forget_permissions();
                self.on_capture_opened(capture).await;
            }
            #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
            KvmCtl::CaptureMayBegin => {
                (self.sending.stopped, self.sending.failed) = (false, false);
                self.update_capture().await;
            }
            #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
            KvmCtl::CaptureAgain => {
                // `stopped` says that a person did not want it any more in the meantime.
                self.sending.failed = false;
                self.update_capture().await;
            }
            KvmCtl::CaptureFailed(reason) => self.capture_failed(reason).await,
            #[cfg(feature = "drag")]
            KvmCtl::DragAnswered(device, answer) => {
                self.on_drag_answered(&device, answer, Instant::now()).await;
            }
            #[cfg(feature = "drag")]
            KvmCtl::DropRefused(device, reason) => self.on_drop_refused(&device, &reason),
        }
        if !(self.opening && self.receive || self.sending.opening) {
            for reply in std::mem::take(&mut self.waiting) {
                let _ = reply.send(self.status_json());
            }
        }
    }

    pub async fn apply_config(&mut self, config: KvmConfig) {
        let mut ops = Vec::new();
        for (id, peer) in self.peers.iter_mut() {
            let swaps = config.swaps.contains(id);
            if swaps != peer.receiver.swaps {
                ops.extend(peer.receiver.release_all());
                peer.receiver.swaps = swaps;
            }
        }
        self.apply_ops(&ops).await;
        self.swaps.clone_from(&config.swaps);
        if !config.receive {
            self.stop_receiving().await;
        } else if !self.receive {
            self.receive = true;
            #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
            let waits = self.waits_for_somebody();
            #[cfg(not(all(target_os = "linux", feature = "kvm-portal")))]
            let waits = false;
            if !waits {
                self.start_receiving();
            }
        }
        self.configure_sending(config).await;
        #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
        {
            self.forget_permissions();
            self.hold_control();
        }
    }

    /// Turns receiving on. The backend opens in its own task: on GNOME and KDE that waits for the
    /// user to answer a permission dialog, and the daemon must go on meanwhile.
    pub fn start_receiving(&mut self) {
        self.receive = true;
        if self.is_active() {
            return;
        }
        self.is_starting();
        if self.opening {
            return;
        }
        self.opening = true;
        let ctl_tx = self.ctl_tx.clone();
        crate::task::spawn(async move {
            let _ = ctl_tx.send(KvmCtl::BackendOpened(Backend::open().await));
        });
    }

    fn is_starting(&mut self) {
        let text = "starting; the desktop may be asking for permission";
        self.backend = Backend::none(Reason::new("portal_asks", text));
        self.mark();
    }

    async fn on_backend_opened(&mut self, backend: Backend) {
        self.opening = false;
        if !self.receive {
            // Turned off while the dialog was open.
            backend.shutdown().await;
            return;
        }
        self.backend = backend;
        self.mark();
        if self.backend.name() == "none" {
            return;
        }
        if self.lane_socket.is_some() {
            // Driving opened it.
            return;
        }
        match bind_lane_socket() {
            Ok((sock, port)) => {
                debug!(
                    "kvm: listening on UDP lane port {port} with backend {}",
                    self.backend.name()
                );
                self.lane_socket = Some(sock);
                self.lane_port = port;
            }
            Err(e) => {
                let reason = format!("failed to bind input lane UDP socket: {e}");
                warn!("kvm: {reason}");
                self.close_backend(reason).await;
            }
        }
    }

    pub async fn stop_receiving(&mut self) {
        self.receive = false;
        #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
        self.not_again();
        self.end_visits().await;
        self.close_backend("receive off".to_owned()).await;
        self.check_driven().await;
    }

    /// Nobody uses this computer any more, and nothing stays pressed.
    async fn end_visits(&mut self) {
        // What waits for a desktop that hangs is not typed after the right was taken away.
        self.backend.forget_waiting();
        let ops = self.end_sessions();
        self.apply_ops(&ops).await;
        self.give_release().await;
        self.lets_go_at_home().await;
    }

    /// The daemon stops.
    pub async fn shutdown(&mut self) {
        self.go_home("the daemon stops", None).await;
        // No `return`, which says that all is well: the end of the link tells the other computer.
        let peers = self.peers.values_mut();
        let ops: Vec<_> = peers.flat_map(|p| p.receiver.end_session()).collect();
        self.apply_ops(&ops).await;
        // First, as it may have a button to let go here.
        self.close_capture("the daemon stops".into()).await;
        self.stop_receiving().await;
    }

    /// Ends every session from this side, and tells the other computers.
    fn end_sessions(&mut self) -> Vec<InjectOp> {
        let devices: Vec<String> = self.peers.keys().cloned().collect();
        let end = |device: &String| self.end_session(device, json!({}));
        devices.iter().flat_map(end).collect()
    }

    /// Ends the session of `device`, if there is one, and tells it with this `return`.
    fn end_session(&mut self, device: &str, body: Value) -> Vec<InjectOp> {
        let receiver = self.peers.get_mut(device).map(|peer| &mut peer.receiver);
        let Some((receiver, route)) = receiver.and_then(|r| r.active_route().map(|n| (r, n)))
        else {
            return Vec::new();
        };
        let ops = receiver.end_session();
        self.backend.clear_scroll();
        self.send_tls(device, Packet::kvm(packet::TYPE_KVM_RETURN, route, body));
        ops
    }

    async fn close_backend(&mut self, reason: impl Into<Reason>) {
        // Not for the next backend.
        self.sending.waiting.clear();
        if !self.sending.is_driving() {
            self.lane_socket = None;
            self.lane_port = 0;
        }
        std::mem::replace(&mut self.backend, Backend::none(reason.into()))
            .shutdown()
            .await;
        self.mark();
    }

    /// Receiving is on, and works.
    fn is_active(&self) -> bool {
        self.receive && self.backend.name() != "none"
    }

    /// The device has a new link, and may control this computer or be controlled by it.
    pub async fn on_peer_ready(
        &mut self,
        device_id: String,
        peer_ip: IpAddr,
        lane_keys: Option<RawLaneKeys>,
        tx: WeakUnboundedSender<LinkMsg>,
        may: Weak<()>,
        ways: Ways,
    ) {
        if self.is_driving_device(&device_id) {
            self.remember_lost();
        } else {
            self.forget_lost(&device_id);
        }
        self.on_link_lost(&device_id).await;
        let mut receiver = Receiver::new();
        receiver.swaps = self.swaps.contains(&device_id);
        let peer = PeerState {
            peer_ip,
            lane: lane_keys.as_ref().map(Lane::new),
            receiver,
            tx,
            may,
            ways,
            last_sent_route: 0,
        };
        self.peers.insert(device_id, peer);
        self.update_capture().await;
        #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
        self.hold_control();
        // Without a window nobody asks.
        #[cfg(target_os = "macos")]
        self.look_for_permission().await;
    }

    /// The device is not connected or not paired any more.
    pub async fn on_link_lost(&mut self, device_id: &str) {
        if self.is_driving_device(device_id) {
            self.go_home("the other computer is gone", None).await;
        }
        #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
        self.forget_knock(Some(device_id));
        if let Some(mut peer) = self.peers.remove(device_id) {
            let ops = peer.receiver.end_session();
            // Also what another computer typed after it: the queue does not know who sent what, and
            // nothing may arrive from a computer that was just refused.
            if peer.receiver.has_come_in() {
                self.backend.forget_waiting();
                self.sending.forget_waiting();
            }
            self.backend.clear_scroll();
            self.apply_ops(&ops).await;
        }
        self.check_driven().await;
        self.update_capture().await;
        #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
        self.hold_control();
    }

    /// `at`: when it came.
    #[expect(clippy::too_many_lines, reason = "one arm for each kind of packet")]
    pub async fn handle_packet(&mut self, device_id: &str, pkt: Packet, at: Instant) {
        if self.on_driven_packet(device_id, &pkt).await {
            return;
        }
        // Before a desktop is asked for its permission, too.
        #[cfg(feature = "screen")]
        if self.held && pkt.packet_type == packet::TYPE_KVM_ENTER {
            let (no, route) = (packet::TYPE_KVM_RETURN, body_u32(&pkt, "route"));
            let no = Packet::kvm(no, route.unwrap_or(0), json!({ "why": "not_now" }));
            self.send_tls(device_id, no);
            return;
        }
        #[cfg(target_os = "macos")]
        if pkt.packet_type == packet::TYPE_KVM_ENTER {
            self.look_for_permission().await;
        }
        if !self.is_active() {
            debug!(
                "kvm: dropping {} from {device_id} (not receiving)",
                pkt.packet_type
            );
            #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
            if self.receive {
                self.on_knock(device_id, &pkt, Instant::now());
            }
            return;
        }
        let Some(peer) = self.peers.get_mut(device_id) else {
            debug!("kvm: ignoring {} without link keys", pkt.packet_type);
            return;
        };
        if peer.may.strong_count() == 0 {
            return;
        }
        // On Windows a program that listens can make each step take up to 300 ms, see [`SLOW_STEP`]. Until what waits is
        // done the link is not read on, and old input would land in whatever is open by then.
        if cfg!(any(windows, test)) && at.elapsed() > LONGEST {
            if peer.receiver.active_route().is_some() {
                self.stop_driven(&hangs()).await;
            }
            return;
        }
        let Some(route) = body_u32(&pkt, "route") else {
            debug!("kvm: ignoring {} without a valid route", pkt.packet_type);
            return;
        };
        let now = Instant::now();
        if peer.receiver.heard(now, slept()) {
            self.end_late(device_id).await;
            // The desktop may have gone with that, so all is asked anew. Now nobody drives, so it cannot be late again.
            return Box::pin(self.handle_packet(device_id, pkt, at)).await;
        }
        let ops = match pkt.packet_type.as_str() {
            packet::TYPE_KVM_ENTER => {
                let Some(edge) = pkt.body_str("edge").and_then(parse_edge) else {
                    debug!("kvm: ignoring enter without valid edge from {device_id}");
                    return;
                };
                let position = pkt
                    .body
                    .get("position")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.5)
                    .clamp(0.0, 1.0);
                if self.sending.is_driving() {
                    debug!("kvm: ignoring enter from {device_id}: driving another computer");
                    return;
                }
                if let Some(body) = self.sending.refuses(device_id, now) {
                    debug!("kvm: refusing enter from {device_id}: this computer is in use");
                    self.send_tls(device_id, Packet::kvm(packet::TYPE_KVM_RETURN, route, body));
                    return;
                }
                if let Some(reason) = self.backend.hindrance() {
                    let body = self.say_why_not(device_id, &reason);
                    self.send_tls(device_id, Packet::kvm(packet::TYPE_KVM_RETURN, route, body));
                    return;
                }
                let Some(enter) = peer.receiver.on_enter(route, edge, position, now) else {
                    debug!("kvm: ignoring enter with used route {route} from {device_id}");
                    return;
                };
                self.backend.clear_scroll();
                #[cfg(feature = "drag")]
                {
                    let files = pkt.body.get("files").and_then(Value::as_u64);
                    self.news.borrow_mut().entered(device_id, files);
                }
                let port = peer.lane.as_ref().map_or(0, |_| self.lane_port);
                let mut body = json!({ "lanePort": port });
                if !self.backend.has_mouse() {
                    body["mouse"] = json!(false);
                }
                self.send_tls(device_id, Packet::kvm(packet::TYPE_KVM_LANE, route, body));
                debug!("kvm: entered route {route} from {device_id}");
                // One computer drives at a time: the last one to come.
                let others: Vec<String> = self.peers.keys().cloned().collect();
                let others = others.iter().filter(|other| *other != device_id);
                let mut ops: Vec<InjectOp> = others
                    .flat_map(|other| self.end_session(other, json!({})))
                    .collect();
                ops.extend(enter);
                // After the releases: one of them may be that of Caps Lock.
                let caps_lock = pkt.body_bool("capsLock");
                ops.extend(caps_lock.map(|on| InjectOp::CapsLock { on }));
                self.apply_ops(&ops).await;
                self.sending.capture.comes_in(edge, position);
                self.on_driven(device_id, edge, now).await;
                self.set_hand(pkt.body.get("scale").and_then(Value::as_f64));
                // The backend may have failed.
                self.check_driven().await;
                return;
            }
            packet::TYPE_KVM_LEAVE => {
                debug!("kvm: left route {route} from {device_id}");
                self.backend.clear_scroll();
                peer.receiver.on_leave(route)
            }
            packet::TYPE_KVM_MOVE => {
                let number = |name: &str| pkt.body.get(name).and_then(Value::as_f64);
                let (Some(move_seq), Some(dx), Some(dy)) =
                    (body_u32(&pkt, "moveSeq"), number("dx"), number("dy"))
                else {
                    return;
                };
                let totals = MoveTotals { move_seq, dx, dy };
                peer.receiver.on_move(route, None, totals)
            }
            packet::TYPE_KVM_EVENTS => {
                let Some(raw_events) = pkt.body.get("events").and_then(Value::as_array) else {
                    return;
                };
                if raw_events.len() > MAX_EVENTS_PER_TLS_PACKET {
                    warn!("kvm: ignoring {} events in one packet", raw_events.len());
                    return;
                }
                let events: Vec<InputEvent> =
                    raw_events.iter().filter_map(parse_json_event).collect();
                peer.receiver.on_events(route, &events, Via::Tls)
            }
            packet::TYPE_KVM_LOCK if peer.receiver.active_route() == Some(route) => {
                self.set_locked(device_id, pkt.body_bool("on").unwrap_or(false));
                return;
            }
            // Only while it drives us: without an answer it goes home.
            packet::TYPE_KVM_PING if peer.receiver.active_route() == Some(route) => {
                #[cfg(feature = "drag")]
                if let Some(files) = pkt.body.get("files").and_then(Value::as_u64) {
                    self.news.borrow_mut().let_go(device_id, files, at);
                    self.mark();
                }
                let pong = Packet::kvm(packet::TYPE_KVM_PONG, route, json!({}));
                self.send_tls(device_id, pong);
                self.look_here().await;
                return;
            }
            _ => return,
        };
        self.inject(ops, now).await;
    }

    /// What `device` did last came too late: its pointer is at home by now, and something else may be in front here.
    async fn end_late(&mut self, device: &str) {
        debug!("kvm: {device} was not heard for too long, its session is over");
        self.backend.forget_waiting();
        self.sending.forget_waiting();
        let ops = self.end_session(device, json!({}));
        self.apply_ops(&ops).await;
        self.check_driven().await;
    }

    pub async fn handle_datagram(&mut self, data: &[u8], from: SocketAddr) {
        if data.len() > MAX_DATAGRAM_LEN {
            return;
        }
        let src_ip = from.ip().to_canonical();
        let now = Instant::now();

        // Only try keys of connected peers matching the source IP.
        let Some((device, receiver, lane, (seq, body))) = self
            .peers
            .iter_mut()
            .filter(|(_, peer)| peer.peer_ip == src_ip && peer.may.strong_count() > 0)
            .find_map(|(device, peer)| {
                let lane = peer.lane.as_mut()?;
                let opened = lane.rx_key.open_body(data)?;
                Some((device, &mut peer.receiver, lane, opened))
            })
        else {
            return;
        };
        if !lane.replay.check_and_mark(seq) {
            return;
        }
        if receiver.heard(now, slept()) {
            // Nothing in a datagram begins a new one.
            let device = device.clone();
            return self.end_late(&device).await;
        }

        let ops = match body {
            LaneBody::Move {
                route,
                move_seq,
                event_seq,
                dx,
                dy,
            } => {
                let totals = MoveTotals { move_seq, dx, dy };
                receiver.on_move(route, Some(event_seq), totals)
            }
            LaneBody::Events { route, events } => receiver.on_events(route, &events, Via::Lane),
            LaneBody::Ping { .. } if !self.receive => return,
            LaneBody::Ping { t_us } => {
                lane.tx_seq += 1;
                if let Some(sock) = &self.lane_socket
                    && let Some(pong) = lane.tx_key.seal_body(lane.tx_seq, &LaneBody::Pong { t_us })
                {
                    let _ = sock.send_to(&pong, from).await;
                }
                self.look_here().await;
                return;
            }
            LaneBody::Pong { .. } => {
                let device = device.clone();
                self.on_lane_pong(&device, now);
                return;
            }
        };
        self.inject(ops, now).await;
    }

    pub fn next_timer_deadline(&self) -> Option<Instant> {
        let peers = self.peers.values();
        let silence = peers.filter_map(|peer| peer.receiver.next_silence_deadline());
        let own = silence.chain(self.sending.deadline());
        #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
        let own = own.chain(self.again.deadline());
        own.min()
    }

    pub async fn on_tick(&mut self) {
        self.tick(Instant::now()).await;
    }

    async fn tick(&mut self, now: Instant) {
        let ops = self
            .peers
            .values_mut()
            .flat_map(|peer| peer.receiver.on_tick(now))
            .collect::<Vec<_>>();
        self.apply_ops(&ops).await;
        #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
        {
            self.knock_tick(now);
            self.hold_tick(now).await;
        }
        self.drive_tick(now).await;
        #[cfg(any(windows, test))]
        self.try_hung_capture(now).await;
    }

    /// Injects what the computer that drives this one sent.
    async fn inject(&mut self, ops: Vec<InjectOp>, now: Instant) {
        // A packet that came twice has nothing new.
        if !ops.is_empty() {
            self.before_injected().await;
        }
        self.apply_ops(&ops).await;
        self.on_injected(&ops, now).await;
        // It may have left, or the backend may have failed.
        self.check_driven().await;
    }

    /// Injects this, or keeps it until it gets home.
    async fn apply_ops(&mut self, ops: &[InjectOp]) {
        if self.sending.capture.is_away() {
            self.sending.waiting.extend(ops);
        } else {
            self.apply_waiting().await;
            self.apply_now(ops).await;
        }
    }

    async fn apply_now(&mut self, ops: &[InjectOp]) {
        let mut is_slow = false;
        for (i, &op) in ops.iter().enumerate() {
            let stays = match op {
                InjectOp::Warp { .. } => true,
                InjectOp::Move { .. } => {
                    matches!(
                        ops.get(i + 1),
                        Some(InjectOp::Button { pressed: false, .. })
                    )
                }
                _ => op.lets_go(),
            };
            if is_slow && !stays {
                continue;
            }
            #[cfg(target_os = "linux")]
            if let Backend::X11(b) = &self.backend {
                b.is_ready_for(op).await;
                // Meanwhile somebody may have taken the right away. Then only what is down is let go.
                let is_driving = |peer: &&PeerState| peer.receiver.active_route().is_some();
                let mut drivers = self.peers.values().filter(is_driving);
                if !op.lets_go() && drivers.any(|peer| peer.may.strong_count() == 0) {
                    continue;
                }
            }
            let since = Instant::now();
            let done = self.backend.apply(op);
            is_slow |= cfg!(any(windows, test)) && since.elapsed() > SLOW_STEP;
            if let Err(e) = done {
                self.backend_ended(&e).await;
                return;
            }
        }
    }

    /// The display server or the portal session is gone, and every held key with it. On a Mac the
    /// permission is gone, and nothing that we post counts any more.
    async fn backend_ended(&mut self, e: &str) {
        #[cfg(target_os = "linux")]
        if matches!(&self.backend, Backend::X11(b) if b.gave_up()) {
            return self.open_again().await;
        }
        let name = self.backend.name();
        let text = format!("{name} input stopped working: {e}");
        #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
        if name == "libei" {
            // Why, and what to do, comes in a moment.
            warn!("kvm: {text}");
            return self.portal_ended(e).await;
        }
        warn!("kvm: {text}; to retry, allow be-controlled again");
        let why = match name {
            "macos" => Some("no_permission"),
            "wlroots" => Some("desktop_ended"),
            _ => None,
        };
        self.backend_gone(Reason { text, why }).await;
    }

    /// The X11 display stands still. The others go on, and this computer can be controlled again when the display is back.
    #[cfg(target_os = "linux")]
    async fn open_again(&mut self) {
        warn!("kvm: the display stands still");
        // It has the same display, and would wait for it as long once more.
        if let Capture::X11(capture) = &self.sending.capture {
            capture.give_up();
        }
        let gone = std::mem::replace(&mut self.backend, Backend::none(hangs()));
        self.backend_gone(hangs()).await;
        let Backend::X11(gone) = gone else { return };
        self.opening = true;
        let ctl_tx = self.ctl_tx.clone();
        crate::task::spawn(async move {
            let opened = match gone.open_again().await {
                Ok(b) => Backend::X11(Box::new(b)),
                Err(e) => Backend::none(e),
            };
            let _ = ctl_tx.send(KvmCtl::BackendOpened(opened));
        });
    }

    async fn backend_gone(&mut self, reason: Reason) {
        self.end_sessions();
        self.close_backend(reason).await;
        self.check_driven().await;
    }

    pub fn status_json(&self) -> Value {
        let sessions: Vec<Value> = self
            .peers
            .iter()
            .filter_map(|(id, peer)| {
                let route = peer.receiver.active_route()?;
                Some(json!({
                    "from": id,
                    "route": route,
                    "pressed": peer.receiver.pressed_count(),
                }))
            })
            .collect();

        let backend = self.backend.name();
        let mut obj = json!({
            "receive": self.receive,
            "backend": backend,
            "lanePort": self.lane_port,
            "sessions": sessions,
        });
        if backend == "none"
            && let Some(reason) = self.backend.reason()
            && let Some(map) = obj.as_object_mut()
        {
            map.insert("reason".to_owned(), json!(reason.text));
            map.insert("why".to_owned(), json!(reason.why));
        }
        self.sending_status(&mut obj);
        obj
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use serde_json::json;

    use super::*;
    use std::cell::Cell;

    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    use crate::devices::KvmEvent;

    use super::receiver::ScreenRect;

    /// The displays and the pointer, of a backend that knows them (macOS).
    type Place = (Vec<ScreenRect>, f64, f64);

    /// Backend that writes down what it is asked to inject, until it is told to fail.
    #[derive(Clone, Default)]
    pub struct Recorder {
        ops: Rc<RefCell<Vec<InjectOp>>>,
        pub broken: Rc<Cell<bool>>,
        hangs: Rc<Cell<bool>>,
        /// How long each step takes.
        slow: Rc<Cell<Duration>>,
        pub place: Rc<RefCell<Option<Place>>>,
        pub hindrance: Rc<RefCell<Option<Reason>>>,
        pub no_mouse: Rc<Cell<bool>>,
        pub listens: Rc<Cell<bool>>,
        pub forgot: Rc<Cell<bool>>,
        pub is_scaled: Rc<Cell<bool>>,
        /// That of its screen, for what counts scaled pixels.
        pub scale: Rc<Cell<f64>>,
    }

    impl Recorder {
        pub fn apply(&mut self, op: InjectOp) -> Result<(), String> {
            if self.broken.get() {
                return Err("connection closed".to_owned());
            }
            std::thread::sleep(self.slow.get());
            self.ops.borrow_mut().push(op);
            Ok(())
        }

        pub fn at_edge(&self, edge: Edge) -> Option<Option<f64>> {
            let place = self.place.borrow();
            let (displays, x, y) = place.as_ref()?;
            Some(crossing::at_outer_edge(displays, edge, *x, *y))
        }

        pub async fn shutdown(self) {
            if self.hangs.get() {
                std::future::pending().await
            }
        }

        pub fn take(&self) -> Vec<InjectOp> {
            self.ops.take()
        }
    }

    pub const PEER: &str = "peer";
    const LOCALHOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
    pub const TX: [u8; 32] = [1; 32];
    pub const RX: [u8; 32] = [2; 32];

    fn keys() -> Option<RawLaneKeys> {
        Some(RawLaneKeys { tx: TX, rx: RX })
    }

    /// A receiving manager with one connected peer, driven like the daemon's loop does.
    pub struct Rig {
        pub mgr: KvmManager,
        pub rec: Recorder,
        pub peer_sock: UdpSocket,
        link_tx: UnboundedSender<LinkMsg>,
        /// The devices may drive as long as this is there.
        pub may: Rc<()>,
        /// The next link is one to a device that counts scaled pixels, too.
        pub is_scaled: bool,
        link_rx: UnboundedReceiver<LinkMsg>,
    }

    impl Rig {
        pub async fn new() -> Self {
            let (link_tx, link_rx) = unbounded_channel();
            let (ctl_tx, _) = unbounded_channel();
            let mut mgr = KvmManager::new(ctl_tx, Changes::default());
            let rec = Recorder::default();
            mgr.receive = true;
            // So that none is opened when it is driven.
            mgr.sending.opening = true;
            mgr.on_backend_opened(Backend::Recording(rec.clone())).await;
            assert!(mgr.is_active());
            let peer_sock = UdpSocket::bind("127.0.0.1:0").await.expect("bind");
            let mut rig = Self {
                mgr,
                rec,
                peer_sock,
                link_tx,
                may: Rc::new(()),
                is_scaled: false,
                link_rx,
            };
            rig.link(PEER, keys()).await;
            rig
        }

        /// The device has a new link.
        pub async fn link(&mut self, device: &str, keys: Option<RawLaneKeys>) {
            self.link_with(device, keys, true).await;
        }

        pub async fn link_with(
            &mut self,
            device: &str,
            keys: Option<RawLaneKeys>,
            takes_enter: bool,
        ) {
            let ways = Ways {
                takes_enter,
                may_control: true,
                is_scaled: self.is_scaled,
            };
            self.link_as(device, keys, ways).await;
        }

        pub async fn link_as(&mut self, device: &str, keys: Option<RawLaneKeys>, ways: Ways) {
            let tx = self.link_tx.downgrade();
            let may = Rc::downgrade(&self.may);
            self.mgr
                .on_peer_ready(device.to_owned(), LOCALHOST, keys, tx, may, ways)
                .await;
        }

        /// The KVM packets sent on TLS since the last call: type and body.
        pub fn sent(&mut self) -> Vec<(String, Value)> {
            let mut sent = Vec::new();
            while let Ok(msg) = self.link_rx.try_recv() {
                sent.push(match msg {
                    LinkMsg::Send(packet) => {
                        let name = packet.packet_type.replace(packet::KVM_PREFIX, "");
                        (name, Value::Object(packet.body))
                    }
                    LinkMsg::Check => ("check".to_owned(), Value::Null),
                    LinkMsg::Close => ("close".to_owned(), Value::Null),
                });
            }
            sent
        }

        pub async fn packet(&mut self, packet_type: &str, body: Value) {
            let Value::Object(body) = body else {
                panic!("object")
            };
            let pkt = Packet::new(packet_type, body);
            self.mgr.handle_packet(PEER, pkt, Instant::now()).await;
        }

        /// The last packet came so much earlier.
        fn was_silent(&mut self, millis: u64) {
            let peer = self.mgr.peers.get_mut(PEER).expect("the peer");
            peer.receiver
                .was_heard_earlier(Duration::from_millis(millis));
        }

        /// Presses or lets go the key 31 over TLS; what is done here then.
        async fn types(&mut self, route: u32, seq: u32, pressed: bool) -> Vec<InjectOp> {
            let event = json!({"seq": seq, "moveSeq": 0, "fence": [0, 0],
                "key": {"code": 31, "pressed": pressed}});
            let events = json!({"route": route, "events": [event]});
            self.packet(packet::TYPE_KVM_EVENTS, events).await;
            self.rec.take()
        }

        pub async fn hold_key(&mut self, route: u32) {
            self.enter_and_press(route).await;
            assert_eq!(self.rec.take().last(), Some(&key(true)));
        }

        pub async fn enter_and_press(&mut self, route: u32) {
            self.packet(
                packet::TYPE_KVM_ENTER,
                json!({"route": route, "edge": "left", "position": 0.5}),
            )
            .await;
            let press = json!({"seq": 1, "moveSeq": 0, "fence": [0, 0],
                "key": {"code": 30, "pressed": true}});
            self.packet(
                packet::TYPE_KVM_EVENTS,
                json!({"route": route, "events": [press]}),
            )
            .await;
        }

        pub async fn lane(&mut self, seq: u64, body: &LaneBody) {
            let dg = LaneKey::new(&RX).seal_body(seq, body).expect("seal");
            let from = self.peer_sock.local_addr().expect("addr");
            self.mgr.handle_datagram(&dg, from).await;
        }

        /// Sends PING with this lane number; the number of the PONG, if one comes back.
        async fn ping(&mut self, seq: u64) -> Option<u64> {
            self.lane(seq, &LaneBody::Ping { t_us: 5 }).await;
            let mut buf = [0u8; 64];
            let wait = Duration::from_millis(200);
            let (n, _) = tokio::time::timeout(wait, self.peer_sock.recv_from(&mut buf))
                .await
                .ok()?
                .expect("recv");
            let (seq, body) = LaneKey::new(&TX).open_body(&buf[..n]).expect("open");
            assert_eq!(body, LaneBody::Pong { t_us: 5 });
            Some(seq)
        }
    }

    pub fn key(pressed: bool) -> InjectOp {
        InjectOp::Key { code: 30, pressed }
    }

    #[tokio::test]
    async fn control_and_command_change_places_if_the_user_wants_it() {
        fn press(code: u16, pressed: bool) -> InjectOp {
            InjectOp::Key { code, pressed }
        }
        let mut rig = Rig::new().await;
        rig.hold_key(1).await;
        let mut seq = 1;
        // What is typed there, what is pressed here.
        macro_rules! types {
            ($code:expr, $pressed:expr) => {{
                seq += 1;
                let event = json!({"seq": seq, "moveSeq": 0, "fence": [0, 0],
                    "key": {"code": $code, "pressed": $pressed}});
                let events = json!({"route": 1, "events": [event]});
                rig.packet(packet::TYPE_KVM_EVENTS, events).await;
                rig.rec.take()
            }};
        }
        let set = |swaps: bool| KvmConfig {
            receive: true,
            swaps: vec![if swaps { PEER } else { "another" }.to_owned()],
            ..KvmConfig::default()
        };
        assert_eq!(types!(29, true), [press(29, true)], "off by default");
        // Held over the change: let go as it was pressed, and once.
        rig.mgr.apply_config(set(true)).await;
        let released = rig.rec.take();
        assert!(released.contains(&press(29, false)) && released.contains(&key(false)));
        assert_eq!((released.len(), types!(29, false)), (2, vec![]));
        for (there, here) in [(29, 125), (125, 29), (97, 126), (126, 97), (30, 30)] {
            for pressed in [true, false] {
                assert_eq!(types!(there, pressed), [press(here, pressed)]);
            }
        }
        assert_eq!(types!(125, true), [press(29, true)]);
        assert_eq!(types!(125, true), [InjectOp::KeyRepeat { code: 29 }]);
        // The same settings again let nothing go.
        rig.mgr.apply_config(set(true)).await;
        assert_eq!(rig.rec.take(), []);
        rig.mgr.apply_config(set(false)).await;
        assert_eq!(rig.rec.take(), [press(29, false)]);
        assert_eq!(types!(125, true), [press(125, true)]);
        // The end of a session lets go of the right one, too.
        rig.mgr.apply_config(set(true)).await;
        rig.rec.take();
        assert_eq!(types!(97, true), [press(126, true)]);
        rig.mgr.on_link_lost(PEER).await;
        assert_eq!(rig.rec.take(), [press(126, false)]);
    }

    // The link may stay open, but its lane is never used again: with the same keys, starting at 1
    // would reuse AES-GCM nonces, and an emptied replay window would accept recorded input.
    #[tokio::test]
    async fn an_unpaired_device_loses_its_lane() {
        let mut rig = Rig::new().await;
        rig.hold_key(1).await;
        assert_eq!(rig.ping(1).await, Some(1));
        rig.sent();

        rig.mgr.on_link_lost(PEER).await;
        assert_eq!(rig.rec.take(), [key(false)], "unpairing releases");
        assert!(rig.mgr.peers.is_empty(), "nothing is kept of it");
        assert_eq!(rig.ping(2).await, None, "an unpaired device is ignored");
        rig.packet(
            packet::TYPE_KVM_ENTER,
            json!({"route": 2, "edge": "left", "position": 0.5}),
        )
        .await;
        assert_eq!((rig.rec.take(), rig.sent()), (vec![], vec![]));

        // A new link has new keys, and starts again.
        rig.link(PEER, keys()).await;
        assert_eq!(rig.ping(1).await, Some(1));
    }

    /// So many moves, in one packet each.
    fn moves(from: u32, count: u32) -> Vec<KvmEvent> {
        let step = |n: u32| {
            let body = json!({"route": 1, "moveSeq": n, "dx": n, "dy": 0});
            let body = body.as_object().expect("an object").clone();
            KvmEvent::IncomingPacket {
                device_id: PEER.to_owned(),
                packet: Packet::new(packet::TYPE_KVM_MOVE, body),
                at: Instant::now(),
                room: None,
            }
        };
        (from..from + count).map(step).collect()
    }

    #[tokio::test]
    async fn after_a_no_nothing_that_waited_drives_and_the_keys_go_up() {
        let mut rig = Rig::new().await;
        rig.hold_key(1).await;
        for event in moves(1, 3) {
            service::on_event(&mut rig.mgr, event).await;
        }
        assert_eq!(rig.rec.take().len(), 3);

        rig.may = Rc::new(());
        let mut queue = moves(4, 200);
        queue.push(KvmEvent::LinkLost {
            device_id: PEER.to_owned(),
            may_control: false,
        });
        let (route, move_seq, event_seq) = (1, 900, 0);
        let (dx, dy) = (900.0, 0.0);
        let lane = LaneBody::Move {
            route,
            move_seq,
            event_seq,
            dx,
            dy,
        };
        rig.lane(1, &lane).await;
        for event in queue {
            service::on_event(&mut rig.mgr, event).await;
        }
        assert_eq!(rig.rec.take(), [key(false)]);
    }

    #[tokio::test]
    async fn a_slow_step_is_the_last_one_but_keys_go_up() {
        let mut rig = Rig::new().await;
        rig.hold_key(1).await;
        rig.rec.slow.set(SLOW_STEP * 5 / 4);
        let event = |seq: u32, name: &str, code: u16, pressed: bool| {
            // The pointer moves by 1 before each one, from the second one on.
            let mut event = json!({"seq": seq, "moveSeq": seq - 2, "fence": [seq - 2, 0]});
            event[name] = json!({"code": code, "pressed": pressed});
            event
        };
        let events = [
            event(2, "key", 31, true),
            event(3, "key", 32, true),
            event(4, "key", 30, false),
            event(5, "button", 272, true),
            event(6, "key", 31, false),
            event(7, "button", 272, false),
        ];
        let body = json!({"route": 1, "events": events});
        rig.packet(packet::TYPE_KVM_EVENTS, body).await;
        let press = |code, pressed| InjectOp::Key { code, pressed };
        // Something may be dragged, so the move before a button goes up counts.
        let step = InjectOp::Move { dx: 1.0, dy: 0.0 };
        let button_up = InjectOp::Button {
            code: 272,
            pressed: false,
        };
        assert_eq!(
            rig.rec.take(),
            [
                press(31, true),
                key(false),
                press(31, false),
                step,
                button_up
            ]
        );

        // The next packet counts again. The next entry lets all go, also what was never pressed, and still puts the
        // pointer at its edge.
        rig.rec.slow.set(Duration::ZERO);
        let body = json!({"route": 1, "events": [event(8, "key", 33, true)]});
        rig.packet(packet::TYPE_KVM_EVENTS, body).await;
        assert_eq!(rig.rec.take(), [step, press(33, true)]);
        rig.rec.slow.set(SLOW_STEP * 5 / 4);
        let enter = json!({"route": 2, "edge": "left", "position": 0.5});
        rig.packet(packet::TYPE_KVM_ENTER, enter).await;
        let ops = rig.rec.take();
        assert!(matches!(ops[..], [_, _, InjectOp::Warp { .. }]), "{ops:?}");
    }

    #[tokio::test]
    async fn caps_lock_is_told_after_the_releases() {
        const CAPS_LOCK: u16 = keys::KEY_CAPS_LOCK;
        let mut rig = Rig::new().await;
        rig.link("other", None).await;
        let warp = InjectOp::Warp {
            edge: Edge::Left,
            position: 0.5,
        };
        // An older version says nothing, and a wrong type counts as nothing.
        let said = [
            (json!(true), Some(true)),
            (json!(false), Some(false)),
            (Value::Null, None),
            (json!(1), None),
            (json!("true"), None),
            (json!([true]), None),
        ];
        let mut route = 0;
        for (caps_lock, want) in said {
            // It holds the key itself, and then the other computer does.
            for holder in [PEER, "other"] {
                route += 1;
                let mut enter = json!({"route": route, "edge": "left", "position": 0.5});
                let events = json!({"route": route, "events": [{"seq": 1, "moveSeq": 0, "fence": [0, 0],
                    "key": {"code": CAPS_LOCK, "pressed": true}}]});
                for (name, body) in [
                    (packet::TYPE_KVM_ENTER, &enter),
                    (packet::TYPE_KVM_EVENTS, &events),
                ] {
                    let packet = Packet::new(name, body.as_object().expect("an object").clone());
                    rig.mgr.handle_packet(holder, packet, Instant::now()).await;
                }
                rig.rec.take();
                route += 1;
                enter["route"] = json!(route);
                enter["capsLock"] = caps_lock.clone();
                rig.packet(packet::TYPE_KVM_ENTER, enter.clone()).await;
                let let_go = InjectOp::Key {
                    code: CAPS_LOCK,
                    pressed: false,
                };
                let mut ops = vec![let_go, warp];
                ops.extend(want.map(|on| InjectOp::CapsLock { on }));
                assert_eq!(rig.rec.take(), ops, "{holder} {caps_lock}");
                // The same one again is not a new one.
                rig.packet(packet::TYPE_KVM_ENTER, enter).await;
                assert_eq!(rig.rec.take(), []);
            }
        }
        // A computer that is not driven now is left as it is.
        *rig.rec.hindrance.borrow_mut() = Some(Reason::new("locked", "it is locked"));
        let enter = json!({"route": 99, "edge": "left", "position": 0.5, "capsLock": true});
        rig.packet(packet::TYPE_KVM_ENTER, enter).await;
        assert_eq!(rig.rec.take(), []);
    }

    #[tokio::test]
    async fn what_waited_too_long_is_not_done_and_nothing_stays_pressed() {
        let mut rig = Rig::new().await;
        rig.hold_key(1).await;
        rig.sent();
        let press = |seq: u32, code: u16| {
            let event = json!({"seq": seq, "moveSeq": 0, "fence": [0, 0], "key": {"code": code, "pressed": true}});
            let body = json!({"route": 1, "events": [event]});
            Packet::new(
                packet::TYPE_KVM_EVENTS,
                body.as_object().expect("an object").clone(),
            )
        };
        let came = |ago| Instant::now().checked_sub(ago).expect("the computer runs");
        rig.mgr
            .handle_packet(PEER, press(2, 31), came(LONGEST / 2))
            .await;
        let pressed = InjectOp::Key {
            code: 31,
            pressed: true,
        };
        assert_eq!(rig.rec.take(), [pressed], "a short wait");

        // Of another computer, which does not control this one.
        rig.link("other", keys()).await;
        rig.mgr
            .handle_packet("other", press(1, 32), came(2 * LONGEST))
            .await;
        assert_eq!((rig.rec.take(), rig.mgr.pointer().0), (vec![], "driven"));

        rig.mgr
            .handle_packet(PEER, press(3, 32), came(2 * LONGEST))
            .await;
        let released = InjectOp::Key {
            code: 31,
            pressed: false,
        };
        assert_eq!(rig.rec.take(), [key(false), released]);
        assert_eq!(
            rig.sent(),
            [("return".to_owned(), json!({"route": 1, "why": "hangs"}))]
        );
        // What came behind it is over, too, whenever it came.
        rig.mgr
            .handle_packet(PEER, press(4, 33), Instant::now())
            .await;
        assert_eq!((rig.rec.take(), rig.mgr.pointer().0), (vec![], "home"));
        // The next way in counts again, if it did not wait itself.
        let enter = Packet::kvm(
            packet::TYPE_KVM_ENTER,
            2,
            json!({"edge": "left", "position": 0.5}),
        );
        rig.mgr
            .handle_packet(PEER, enter.clone(), came(2 * LONGEST))
            .await;
        assert_eq!(rig.mgr.pointer().0, "home");
        rig.mgr.handle_packet(PEER, enter, Instant::now()).await;
        assert_eq!(rig.mgr.pointer().0, "driven");
    }

    /// The wheel is turned in thousands of packets, and each one alone is quick. The link reads them much faster than
    /// one for each turn of the loop: they would take 30 MB.
    #[tokio::test]
    async fn others_get_a_turn_while_the_queue_is_full() {
        let packets = 400;
        for ask in ["status", "off", "stop", "nothing"] {
            let mut rig = Rig::new().await;
            rig.hold_key(1).await;
            // Else "off" is answered only when the capture is open, and there is none in a test.
            rig.mgr.sending.opening = false;
            if ask != "nothing" {
                rig.rec.slow.set(service::QUICK / 20);
            }
            let (event_tx, event_rx) = unbounded_channel();
            let (ctl_tx, ctl_rx) = unbounded_channel();
            let (stop_tx, stop_rx) = oneshot::channel();
            let turn = |seq: u32| {
                json!({"seq": seq, "moveSeq": 0, "fence": [0, 0],
                    "scroll": {"axis": "vertical", "v120": 120}})
            };
            for n in 0..packets {
                let turns: Vec<_> = (2..6).map(|i| turn(n * 4 + i)).collect();
                let body = json!({"route": 1, "events": turns});
                let body = body.as_object().expect("an object").clone();
                let event = KvmEvent::IncomingPacket {
                    device_id: PEER.to_owned(),
                    packet: Packet::new(packet::TYPE_KVM_EVENTS, body),
                    at: Instant::now(),
                    room: None,
                };
                event_tx.send(event).expect("open");
            }
            let done = Rc::clone(&rig.rec.ops);
            let run = service::run(rig.mgr, event_rx, ctl_rx, stop_rx, Rc::default());
            let asks = async {
                // In the middle of it.
                while done.borrow().is_empty() {
                    tokio::task::yield_now().await;
                }
                if ask == "status" {
                    let (reply, status) = oneshot::channel();
                    assert!(ctl_tx.send(KvmCtl::Status(reply)).is_ok());
                    status.await.expect("a status");
                } else if ask == "off" {
                    // As `deny` does it for the last device.
                    let (config, (reply, off)) = (KvmConfig::default(), oneshot::channel());
                    assert!(
                        ctl_tx
                            .send(KvmCtl::Apply {
                                config,
                                again: Allowed::default(),
                                reply
                            })
                            .is_ok()
                    );
                    off.await.expect("it is off");
                } else if ask == "nothing" {
                    let mut turns = 0;
                    while done.borrow().len() < packets as usize * 4 {
                        tokio::task::yield_now().await;
                        turns += 1;
                    }
                    assert!(turns < packets / 2, "{turns} turns");
                    return 0;
                }
                let steps = done.borrow().len();
                drop(stop_tx);
                steps
            };
            let ((), steps) = tokio::join!(run, asks);
            // Chance decides who is next, so not only the first turn counts.
            let most = packets as usize * 4 / 2;
            assert!(steps < most, "{ask}: only after {steps} steps");
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_desktop_that_ends_it_leaves_no_session() {
        let mut rig = Rig::new().await;
        rig.hold_key(1).await;
        rig.sent();
        let ended = Captured::BackendEnded("the desktop ended the session".into());
        rig.mgr.on_captured(ended, Instant::now()).await;
        let sent = rig.sent();
        assert!(sent.iter().any(|(name, _)| name == "return"), "{sent:?}");
        let status = rig.mgr.status_json();
        assert_eq!(
            (&status["backend"], &status["receive"]),
            (&json!("none"), &json!(true))
        );
        assert_eq!(status["sessions"], json!([]));
        assert_ne!(rig.mgr.pointer().0, "driven");
    }

    #[tokio::test]
    async fn a_backend_that_fails_on_enter_leaves_no_session() {
        let mut rig = Rig::new().await;
        rig.rec.broken.set(true);
        let enter = json!({"route": 1, "edge": "left", "position": 0.5});
        rig.packet(packet::TYPE_KVM_ENTER, enter).await;
        assert_eq!(rig.mgr.status_json()["state"], "home");
    }

    #[tokio::test]
    async fn a_new_link_or_a_lost_one_releases_held_keys() {
        let mut rig = Rig::new().await;
        rig.hold_key(1).await;
        rig.link(PEER, keys()).await;
        assert_eq!(rig.rec.take(), [key(false)], "replaced link");
        rig.hold_key(1).await;
        rig.link(PEER, None).await;
        assert_eq!(rig.rec.take(), [key(false)], "replaced by one with no lane");
        assert_eq!(rig.ping(1).await, None);
        rig.hold_key(1).await;
        rig.mgr.on_link_lost(PEER).await;
        assert_eq!(rig.rec.take(), [key(false)], "lost link");
        assert_eq!(rig.ping(9).await, None);
    }

    #[tokio::test]
    async fn pings_keep_a_held_key_down_and_silence_releases_it() {
        let mut rig = Rig::new().await;
        rig.hold_key(1).await;
        let pressed_at = Instant::now();
        tokio::time::sleep(Duration::from_millis(20)).await;
        rig.ping(1).await;
        let silence = Duration::from_secs(3);
        rig.mgr.tick(pressed_at + silence).await;
        assert_eq!(rig.rec.take(), [], "the PING counts as a sign of life");
        let deadline = rig.mgr.next_timer_deadline().expect("the loop is woken");
        assert!(deadline > pressed_at + silence);
        rig.mgr.tick(Instant::now() + silence).await;
        assert_eq!(rig.rec.take(), [key(false)]);
    }

    #[tokio::test]
    async fn what_comes_after_the_sender_went_home_is_not_typed() {
        let returned = ("return".to_owned(), json!({ "route": 1 }));
        let press = InjectOp::Key {
            code: 31,
            pressed: true,
        };
        let event = InputEvent {
            seq: 2,
            fence_move: 0,
            fence_dx: 0.0,
            fence_dy: 0.0,
            kind: EventKind::Key {
                code: 31,
                pressed: true,
            },
        };
        let lane = LaneBody::Events {
            route: 1,
            events: vec![event],
        };
        for by_lane in [false, true] {
            let mut rig = Rig::new().await;
            rig.hold_key(1).await;
            rig.sent();
            rig.was_silent(2000);
            // What waits here for its turn came from there, too.
            rig.mgr.sending.waiting.extend([press]);
            if by_lane {
                rig.lane(1, &lane).await;
                assert_eq!(rig.rec.take(), [key(false)]);
            } else {
                assert_eq!(rig.types(1, 2, true).await, [key(false)]);
            }
            assert!(rig.rec.forgot.take());
            assert_eq!(rig.mgr.pointer().0, "home");
            // The rest of that session, too, and it is told once.
            assert_eq!(rig.types(1, 3, true).await, []);
            assert_eq!(rig.sent(), std::slice::from_ref(&returned));
            // It comes in again right behind that.
            rig.hold_key(2).await;
            assert_eq!(rig.types(2, 2, true).await, [press]);
        }

        // The first word after the silence can be a new session, too. What was held is let go before it.
        let mut rig = Rig::new().await;
        rig.hold_key(1).await;
        rig.sent();
        rig.was_silent(2000);
        rig.enter_and_press(2).await;
        let ops = rig.rec.take();
        assert!(
            matches!(ops[..], [up, InjectOp::Warp { .. }, down] if (up, down) == (key(false), key(true))),
            "{ops:?}"
        );
        assert_eq!(rig.sent()[0], returned);
        assert_eq!(rig.mgr.pointer().0, "driven");
    }

    #[tokio::test]
    async fn nobody_comes_in_when_the_desktop_goes_with_the_late_end() {
        let mut rig = Rig::new().await;
        rig.hold_key(1).await;
        rig.sent();
        rig.was_silent(2000);
        rig.rec.broken.set(true);
        rig.enter_and_press(2).await;
        assert_eq!((rig.mgr.pointer().0, rig.mgr.is_active()), ("home", false));
        assert!(!rig.sent().iter().any(|(name, _)| name == "lane"));
    }

    #[cfg(unix)]
    #[test]
    fn sleep_is_what_one_clock_has_more_than_the_other() {
        #[cfg(target_os = "linux")]
        let clocks = [(libc::CLOCK_BOOTTIME, 100), (libc::CLOCK_MONOTONIC, 90)];
        #[cfg(target_os = "macos")]
        let clocks = [
            (libc::CLOCK_MONOTONIC_RAW, 100),
            (libc::CLOCK_UPTIME_RAW, 90),
        ];
        let slept = slept_by(|asked| {
            let one = clocks.iter().find(|(clock, _)| *clock == asked);
            Duration::from_secs(one.expect("one of the two").1)
        });
        assert_eq!(slept, Duration::from_secs(10));
    }

    #[tokio::test]
    async fn a_short_silence_loses_nothing() {
        let mut rig = Rig::new().await;
        rig.hold_key(1).await;
        rig.sent();
        let press = |pressed| InjectOp::Key { code: 31, pressed };
        for (seq, pressed) in [(2, true), (3, false)] {
            rig.was_silent(1500);
            assert_eq!(rig.types(1, seq, pressed).await, [press(pressed)]);
        }
        // Each way counts for the other one, but not what came a second time.
        rig.was_silent(1200);
        assert_eq!(rig.ping(5).await, Some(1));
        rig.was_silent(1200);
        assert_eq!(rig.types(1, 4, true).await, [press(true)]);
        rig.was_silent(1200);
        assert_eq!(rig.ping(5).await, None);
        rig.was_silent(800);
        let up = rig.types(1, 5, false).await;
        assert!(up.len() == 2 && up.contains(&key(false)) && up.contains(&press(false)));
    }

    #[tokio::test]
    async fn turning_receiving_off_releases_held_keys_and_closes_the_lane() {
        let mut rig = Rig::new().await;
        rig.hold_key(1).await;
        rig.mgr.stop_receiving().await;
        assert_eq!(rig.rec.take(), [key(false)]);
        assert_eq!(rig.ping(1).await, None);
        assert_eq!(rig.mgr.status_json()["lanePort"], 0);
    }

    /// Who asks to see this screen must not click on "Once".
    #[cfg(feature = "screen")]
    #[tokio::test]
    async fn while_somebody_wants_the_screen_nobody_presses_anything() {
        let mut rig = Rig::new().await;
        rig.hold_key(1).await;
        rig.sent();
        let hold = async |rig: &mut Rig, on| {
            let (reply, mut counts) = oneshot::channel();
            rig.mgr.handle_ctl(KvmCtl::Hold(on, reply)).await;
            counts.try_recv().expect("it counts");
        };
        hold(&mut rig, true).await;
        assert_eq!(rig.rec.take(), [key(false)]);
        rig.sent();
        // In the session that was, and in a new one.
        let press =
            json!({"seq": 2, "moveSeq": 0, "fence": [0, 0], "key": {"code": 28, "pressed": true}});
        rig.packet(
            packet::TYPE_KVM_EVENTS,
            json!({"route": 1, "events": [press]}),
        )
        .await;
        rig.enter_and_press(2).await;
        assert_eq!(rig.rec.take(), []);
        let back = json!({ "route": 2, "why": "not_now" });
        assert_eq!(rig.sent(), [("return".to_owned(), back)]);
        hold(&mut rig, false).await;
        rig.hold_key(3).await;
    }

    // TwinDesk tdfast-interop.js: two devices drive this one, each on its own lane.
    #[tokio::test]
    async fn two_senders_do_not_disturb_each_other() {
        let mut rig = Rig::new().await;
        rig.hold_key(1).await;
        let other = RawLaneKeys {
            tx: [3; 32],
            rx: [4; 32],
        };
        rig.link("other", Some(other)).await;
        // Same address, but its lane is found by its key.
        let ping = LaneKey::new(&[4; 32]).seal_body(1, &LaneBody::Ping { t_us: 9 });
        let from = rig.peer_sock.local_addr().expect("addr");
        rig.mgr.handle_datagram(&ping.expect("seal"), from).await;
        let mut buf = [0u8; 64];
        let (n, _) = rig.peer_sock.recv_from(&mut buf).await.expect("pong");
        let pong = LaneKey::new(&[3; 32]).open_body(&buf[..n]).expect("open");
        assert_eq!(pong, (1, LaneBody::Pong { t_us: 9 }));

        rig.mgr.on_link_lost("other").await;
        assert_eq!(rig.rec.take(), [], "the first sender still holds its key");
        assert_eq!(rig.ping(1).await, Some(1));
    }

    #[tokio::test]
    async fn an_oversized_packet_is_refused() {
        let mut rig = Rig::new().await;
        rig.hold_key(1).await;
        let clicks = |n: u32| -> Vec<Value> {
            let click = |seq| {
                json!({"seq": seq, "moveSeq": 0, "fence": [0, 0],
                    "scroll": {"axis": "vertical", "v120": 120}})
            };
            (2..2 + n).map(click).collect()
        };
        let events = |n| json!({"route": 1, "events": clicks(n)});
        rig.packet(packet::TYPE_KVM_EVENTS, events(257)).await;
        assert_eq!(rig.rec.take(), []);
        rig.packet(packet::TYPE_KVM_EVENTS, events(256)).await;
        assert_eq!(rig.rec.take().len(), 256);
    }

    #[tokio::test]
    async fn a_backend_that_never_closes_does_not_hold_up_off() {
        let mut rig = Rig::new().await;
        rig.rec.hangs.set(true);
        let off = tokio::time::timeout(Duration::from_secs(5), rig.mgr.stop_receiving());
        off.await.expect("off returns");
        assert_eq!(rig.mgr.status_json()["receive"], false);
    }

    #[tokio::test]
    async fn a_dead_backend_is_closed_and_reported() {
        let mut rig = Rig::new().await;
        rig.hold_key(1).await;
        rig.rec.broken.set(true);
        let mv = LaneBody::Move {
            route: 1,
            move_seq: 1,
            event_seq: 1,
            dx: 5.0,
            dy: 0.0,
        };
        rig.lane(1, &mv).await;
        let status = rig.mgr.status_json();
        assert_eq!(status["receive"], true, "still wanted: {status}");
        assert_eq!(status["backend"], "none", "{status}");
        assert_eq!(status["lanePort"], 0, "{status}");
        assert_eq!(status["sessions"], json!([]), "{status}");
        let reason = status["reason"].as_str().expect("reason");
        assert!(reason.contains("connection closed"), "{reason}");
        assert!(!rig.mgr.is_active() && !rig.mgr.opening, "on can reopen it");
    }

    // GNOME and KDE show a permission dialog, which may stay open for minutes.
    #[tokio::test]
    async fn status_and_off_are_answered_while_the_backend_opens() {
        let (ctl_tx, _) = unbounded_channel();
        let mut mgr = KvmManager::new(ctl_tx, Changes::default());
        mgr.opening = true;

        let (reply, mut on) = oneshot::channel();
        let mut config = KvmConfig {
            receive: true,
            ..KvmConfig::default()
        };
        let apply = |config: &KvmConfig, reply| KvmCtl::Apply {
            again: Allowed::default(),
            config: config.clone(),
            reply,
        };
        mgr.handle_ctl(apply(&config, reply)).await;
        assert!(on.try_recv().is_err(), "held until the backend is open");
        let (reply, mut status) = oneshot::channel();
        mgr.handle_ctl(KvmCtl::Status(reply)).await;
        let status = status.try_recv().expect("status");
        assert!(
            status["reason"].to_string().contains("starting"),
            "{status}"
        );
        assert_eq!(status["why"], "portal_asks");

        let (reply, mut off) = oneshot::channel();
        config.receive = false;
        mgr.handle_ctl(apply(&config, reply)).await;
        assert_eq!(off.try_recv().expect("off")["receive"], false);
        assert_eq!(on.try_recv().expect("on, overtaken")["receive"], false);

        // On and off again: the same dialog is still open, and the status says so.
        mgr.start_receiving();
        let reason = mgr.status_json()["reason"].to_string();
        assert!(reason.contains("starting"), "{reason}");
        mgr.stop_receiving().await;

        // The dialog is answered after all: nothing may start.
        let late = Backend::Recording(Recorder::default());
        mgr.handle_ctl(KvmCtl::BackendOpened(late)).await;
        assert!(!mgr.is_active() && !mgr.opening);
        assert_eq!(mgr.status_json()["backend"], "none");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn x11_is_not_a_fallback_inside_a_wayland_session() {
        assert_eq!(
            systems_to_try(true, true, Some("wayland")),
            (true, false),
            "Xwayland"
        );
        assert_eq!(systems_to_try(true, true, None), (true, false));
        // GNOME's portal works without WAYLAND_DISPLAY.
        assert_eq!(systems_to_try(false, true, Some("wayland")), (true, false));
        // A nested compositor on an X11 desktop.
        assert_eq!(systems_to_try(true, true, Some("x11")), (true, true));
        assert_eq!(systems_to_try(false, true, None), (false, true));
        assert_eq!(systems_to_try(false, false, None), (false, false));
    }

    #[test]
    fn parse_json_event_variants() {
        let btn = parse_json_event(&json!({
            "seq": 1, "moveSeq": 4, "fence": [1.0, 2.0], "button": {"code": 272, "pressed": true}
        }))
        .expect("button");
        assert_eq!((btn.seq, btn.fence_move), (1, 4));
        assert_eq!(
            btn.kind,
            EventKind::Button {
                code: 272,
                pressed: true
            }
        );

        let key = parse_json_event(&json!({
            "seq": 2, "moveSeq": 0, "fence": [0, 0], "key": {"code": 30, "pressed": false}
        }))
        .expect("key");
        assert_eq!(
            key.kind,
            EventKind::Key {
                code: 30,
                pressed: false
            }
        );

        let scroll = parse_json_event(&json!({
            "seq": 3, "moveSeq": 0, "fence": [0.0, 0.0], "scroll": {"axis": "vertical", "v120": -120}
        }))
        .expect("scroll");
        assert_eq!(
            scroll.kind,
            EventKind::Scroll {
                axis: ScrollAxis::Vertical,
                v120: -120
            }
        );

        let smooth = parse_json_event(&json!({
            "seq": 4, "moveSeq": 0, "fence": [0.0, 0.0], "scrollSmooth": {"axis": "horizontal", "value": 12.5}
        }))
        .expect("smooth");
        assert_eq!(
            smooth.kind,
            EventKind::ScrollSmooth {
                axis: ScrollAxis::Horizontal,
                value: 12.5
            }
        );

        assert!(
            parse_json_event(
                &json!({"seq": 5, "moveSeq": 0, "fence": [0.0], "key": {"code": 30, "pressed": true}})
            )
            .is_none()
        );
        assert!(
            parse_json_event(
                &json!({"seq": 5, "moveSeq": 0, "fence": [0.0, 0.0], "scroll": {"axis": "diag", "v120": 120}})
            )
            .is_none()
        );
    }
}
