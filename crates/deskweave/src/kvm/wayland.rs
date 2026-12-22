// SPDX-License-Identifier: GPL-3.0-only

use input_emulation::{Backend as EmBackend, EmulationHandle, InputEmulation};
use log::{debug, warn};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_keyboard::{self, WlKeyboard};
use wayland_client::protocol::wl_registry;
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};

use super::receiver::InjectOp;

const EMULATION_HANDLE: EmulationHandle = 1;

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

/// Checks that the Wayland compositor exposes the wlroots virtual-input globals and a
/// keyboard keymap before calling `input_emulation`, which otherwise blocks forever in
/// `WlrootsEmulation::new()` waiting for `wl_keyboard::Event::Keymap` on seats with no
/// keyboard (for example headless sway with `WLR_LIBINPUT_NO_DEVICES=1`).
fn probe_wlroots_ready() -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|e| format!("Wayland connect failed: {e}"))?;
    let (globals, mut queue) = registry_queue_init::<ProbeState>(&conn)
        .map_err(|e| format!("Wayland registry init failed: {e}"))?;
    let qh = queue.handle();

    let has_vpm = globals.contents().with_list(|list| {
        list.iter()
            .any(|g| g.interface == "zwlr_virtual_pointer_manager_v1" && g.version >= 1)
    });
    if !has_vpm {
        return Err("zwlr_virtual_pointer_manager_v1 not advertised".to_owned());
    }
    let has_vkm = globals.contents().with_list(|list| {
        list.iter()
            .any(|g| g.interface == "zwp_virtual_keyboard_manager_v1" && g.version >= 1)
    });
    if !has_vkm {
        return Err("zwp_virtual_keyboard_manager_v1 not advertised".to_owned());
    }

    let _seat: WlSeat = globals
        .bind(&qh, 7..=8, ())
        .map_err(|e| format!("wl_seat 7..=8 bind failed: {e}"))?;

    let mut state = ProbeState {
        has_keyboard_cap: false,
        got_keymap: false,
        keyboard: None,
    };
    queue
        .roundtrip(&mut state)
        .map_err(|e| format!("Wayland seat roundtrip failed: {e}"))?;
    if !state.has_keyboard_cap {
        return Err("wl_seat has no keyboard capability".to_owned());
    }
    queue
        .roundtrip(&mut state)
        .map_err(|e| format!("Wayland keymap roundtrip failed: {e}"))?;
    if !state.got_keymap {
        return Err("wl_seat did not deliver a keymap".to_owned());
    }
    Ok(())
}

pub struct WaylandBackend {
    emulation: InputEmulation,
    name: &'static str,
}

impl WaylandBackend {
    pub async fn open() -> Result<Self, String> {
        // PLAN-QUESTION: input-emulation @ e2b0f9b4 blocks forever in WlrootsEmulation::new()
        // when wl_seat has no keyboard (e.g. headless sway with WLR_LIBINPUT_NO_DEVICES=1).
        let wlr_res = match probe_wlroots_ready() {
            Ok(()) => InputEmulation::new(Some(EmBackend::Wlroots))
                .await
                .map_err(|e| e.to_string()),
            Err(e) => Err(e),
        };
        match wlr_res {
            Ok(mut emulation) => {
                emulation.create(EMULATION_HANDLE).await;
                Ok(Self {
                    emulation,
                    name: "wlroots",
                })
            }
            Err(wlr_err) => {
                debug!("kvm: wlroots backend unavailable ({wlr_err}); trying libei");
                // PLAN-QUESTION: input-emulation's libei backend hardcodes its restore token path
                // to $XDG_CACHE_HOME/lan-mouse/remote-desktop.token (not data_dir()/kvm-restore-token
                // with mode 0600), and ashpd/zbus v5.19.0 uses tokio::task::spawn_blocking when
                // connecting to D-Bus (only triggered here on non-wlroots Wayland).
                match InputEmulation::new(Some(EmBackend::Libei)).await {
                    Ok(mut emulation) => {
                        emulation.create(EMULATION_HANDLE).await;
                        Ok(Self {
                            emulation,
                            name: "libei",
                        })
                    }
                    Err(ei_err) => Err(format!("wlroots: {wlr_err}; libei: {ei_err}")),
                }
            }
        }
    }

    pub fn backend_name(&self) -> &'static str {
        self.name
    }

    pub async fn apply(&mut self, op: InjectOp) {
        let Some(event) = super::op_to_event(op) else {
            return;
        };
        if let Err(e) = self.emulation.consume(event, EMULATION_HANDLE).await {
            warn!("kvm: {} inject failed: {e}", self.name);
        }
    }

    pub async fn shutdown(mut self) {
        self.emulation.destroy(EMULATION_HANDLE).await;
        self.emulation.terminate().await;
    }
}
