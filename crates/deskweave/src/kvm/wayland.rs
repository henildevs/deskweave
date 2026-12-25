// SPDX-License-Identifier: GPL-3.0-only

use std::io::ErrorKind;

use input_emulation::{Backend as EmBackend, EmulationError, EmulationHandle, InputEmulation};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_keyboard::{self, WlKeyboard};
use wayland_client::protocol::wl_registry;
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};

use super::capture::Captured;
use super::receiver::InjectOp;
#[cfg(feature = "kvm-portal")]
use super::remote_desktop::{RemoteDesktop, Token};
use crate::features::Reason;

const EMULATION_HANDLE: EmulationHandle = 1;

/// The compositor is only slow to read.
fn is_stall(e: &EmulationError) -> bool {
    matches!(e, EmulationError::Io(e) if e.kind() == ErrorKind::WouldBlock)
}

struct ProbeState {
    has_keyboard_cap: bool,
    got_keymap: bool,
    keyboard: Option<WlKeyboard>,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for ProbeState {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSeat, ()> for ProbeState {
    fn event(
        state: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
            && caps.contains(wl_seat::Capability::Keyboard)
        {
            state.has_keyboard_cap = true;
            if state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            }
        }
    }
}

impl Dispatch<WlKeyboard, ()> for ProbeState {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, wl_keyboard::Event::Keymap { .. }) {
            state.got_keymap = true;
        }
    }
}

enum WlrootsProbe {
    Ready,
    Keyboardless(String),
    Unavailable(String),
}

/// Checks that the Wayland compositor exposes the wlroots virtual-input globals and a
/// keyboard keymap before calling `input_emulation`, which otherwise blocks forever in
/// `WlrootsEmulation::new()` waiting for `wl_keyboard::Event::Keymap` on seats with no
/// keyboard (for example headless sway with `WLR_LIBINPUT_NO_DEVICES=1`).
fn probe_wlroots_ready() -> WlrootsProbe {
    let conn = match Connection::connect_to_env() {
        Ok(c) => c,
        Err(e) => return WlrootsProbe::Unavailable(format!("Wayland connect failed: {e}")),
    };
    let (globals, mut queue) = match registry_queue_init::<ProbeState>(&conn) {
        Ok(v) => v,
        Err(e) => return WlrootsProbe::Unavailable(format!("Wayland registry init failed: {e}")),
    };
    let qh = queue.handle();

    let has_vpm = globals.contents().with_list(|list| {
        list.iter()
            .any(|g| g.interface == "zwlr_virtual_pointer_manager_v1" && g.version >= 1)
    });
    if !has_vpm {
        return WlrootsProbe::Unavailable(
            "zwlr_virtual_pointer_manager_v1 not advertised".to_owned(),
        );
    }
    let has_vkm = globals.contents().with_list(|list| {
        list.iter()
            .any(|g| g.interface == "zwp_virtual_keyboard_manager_v1" && g.version >= 1)
    });
    if !has_vkm {
        return WlrootsProbe::Unavailable(
            "zwp_virtual_keyboard_manager_v1 not advertised".to_owned(),
        );
    }

    let _seat: WlSeat = match globals.bind(&qh, 7..=8, ()) {
        Ok(s) => s,
        Err(e) => return WlrootsProbe::Unavailable(format!("wl_seat 7..=8 bind failed: {e}")),
    };

    let mut state = ProbeState {
        has_keyboard_cap: false,
        got_keymap: false,
        keyboard: None,
    };
    if let Err(e) = queue.roundtrip(&mut state) {
        return WlrootsProbe::Unavailable(format!("Wayland seat roundtrip failed: {e}"));
    }
    if !state.has_keyboard_cap {
        return WlrootsProbe::Keyboardless("wl_seat has no keyboard capability".to_owned());
    }
    if let Err(e) = queue.roundtrip(&mut state) {
        return WlrootsProbe::Unavailable(format!("Wayland keymap roundtrip failed: {e}"));
    }
    if !state.got_keymap {
        return WlrootsProbe::Keyboardless("wl_seat did not deliver a keymap".to_owned());
    }
    WlrootsProbe::Ready
}

pub enum WaylandBackend {
    Wlroots(Box<InputEmulation>),
    #[cfg(feature = "kvm-portal")]
    Portal(Box<RemoteDesktop>),
}

/// By `XDG_CURRENT_DESKTOP`, for example "ubuntu:GNOME".
#[cfg(feature = "kvm-portal")]
fn is_gnome(desktop: &str) -> bool {
    desktop.contains("GNOME")
}

impl WaylandBackend {
    pub async fn open() -> Result<Self, Reason> {
        // Guard against input-emulation @ e2b0f9b4 blocking forever in
        // WlrootsEmulation::new() when wl_seat has no keyboard capability.
        let wlr_err = match probe_wlroots_ready() {
            WlrootsProbe::Ready => match InputEmulation::new(Some(EmBackend::Wlroots)).await {
                Ok(mut emulation) => {
                    emulation.create(EMULATION_HANDLE).await;
                    return Ok(Self::Wlroots(Box::new(emulation)));
                }
                Err(e) => e.to_string(),
            },
            // The compositor is wlroots but has no keyboard on wl_seat; do not
            // fall through to the RemoteDesktop portal.
            WlrootsProbe::Keyboardless(reason) => {
                return Err(Reason::new("not_possible", format!("wlroots: {reason}")));
            }
            WlrootsProbe::Unavailable(reason) => reason,
        };

        #[cfg(not(feature = "kvm-portal"))]
        {
            let text = format!("this program was built without portal support; wlroots: {wlr_err}");
            Err(Reason::new("not_possible", text))
        }

        #[cfg(feature = "kvm-portal")]
        {
            log::debug!("kvm: wlroots backend unavailable ({wlr_err}); trying the portal");
            let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
            let opened = async {
                let (bus, token) = (crate::dbus::bus_path()?, Token::here()?);
                RemoteDesktop::open(&bus, &token, is_gnome(&desktop)).await
            };
            match opened.await {
                Ok(portal) => Ok(Self::Portal(Box::new(portal))),
                Err(Reason { text, why }) => {
                    let text = format!("wlroots: {wlr_err}; portal: {text}");
                    let why = why.or(Some("not_possible"));
                    Err(Reason { text, why })
                }
            }
        }
    }

    pub fn backend_name(&self) -> &'static str {
        match self {
            Self::Wlroots(_) => "wlroots",
            #[cfg(feature = "kvm-portal")]
            Self::Portal(_) => "libei",
        }
    }

    pub async fn apply(&mut self, op: InjectOp) -> Result<(), String> {
        let emulation = match self {
            Self::Wlroots(emulation) => emulation,
            #[cfg(feature = "kvm-portal")]
            Self::Portal(portal) => return portal.apply(op),
        };
        let Some(event) = super::op_to_event(op) else {
            return Ok(());
        };
        match emulation.consume(event, EMULATION_HANDLE).await {
            Err(e) if !is_stall(&e) => Err(e.to_string()),
            _ => Ok(()),
        }
    }

    pub fn hindrance(&self) -> Option<Reason> {
        match self {
            Self::Wlroots(_) => None,
            #[cfg(feature = "kvm-portal")]
            Self::Portal(portal) => portal.hindrance(),
        }
    }

    /// What the desktop says without being asked. Can be dropped at any time.
    pub async fn next(&mut self) -> Captured {
        match self {
            Self::Wlroots(_) => std::future::pending().await,
            #[cfg(feature = "kvm-portal")]
            Self::Portal(portal) => match portal.next().await {
                Ok(reason) => Captured::Hindered(reason),
                Err(e) => Captured::BackendEnded(e),
            },
        }
    }

    pub async fn shutdown(self) {
        match self {
            Self::Wlroots(mut emulation) => {
                emulation.destroy(EMULATION_HANDLE).await;
                emulation.terminate().await;
            }
            #[cfg(feature = "kvm-portal")]
            Self::Portal(portal) => portal.close().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "kvm-portal")]
    #[test]
    fn gnome_is_known_also_with_the_name_of_the_system() {
        assert!(is_gnome("GNOME") && is_gnome("ubuntu:GNOME"));
        assert!(!is_gnome("KDE") && !is_gnome(""));
    }

    #[test]
    fn a_slow_compositor_is_not_a_dead_one() {
        assert!(is_stall(&EmulationError::Io(ErrorKind::WouldBlock.into())));
        assert!(!is_stall(&EmulationError::Io(ErrorKind::BrokenPipe.into())));
        assert!(!is_stall(&EmulationError::EndOfStream));
    }
}
