// SPDX-License-Identifier: GPL-3.0-only

use input_emulation::{Backend as EmBackend, EmulationHandle, InputEmulation};
use log::{debug, warn};

use super::receiver::InjectOp;

const EMULATION_HANDLE: EmulationHandle = 1;

pub struct WaylandBackend {
    emulation: InputEmulation,
    name: &'static str,
}

impl WaylandBackend {
    pub async fn open() -> Result<Self, String> {
        match InputEmulation::new(Some(EmBackend::Wlroots)).await {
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
