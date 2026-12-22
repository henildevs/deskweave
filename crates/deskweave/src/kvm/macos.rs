// SPDX-License-Identifier: GPL-3.0-only

use input_emulation::{Backend as EmBackend, EmulationHandle, InputEmulation};
use log::warn;

use super::receiver::InjectOp;

const EMULATION_HANDLE: EmulationHandle = 1;

pub struct MacosBackend {
    emulation: InputEmulation,
}

impl MacosBackend {
    pub async fn open() -> Result<Self, String> {
        let mut emulation = InputEmulation::new(Some(EmBackend::MacOs))
            .await
            .map_err(|e| e.to_string())?;
        emulation.create(EMULATION_HANDLE).await;
        Ok(Self { emulation })
    }

    pub async fn apply(&mut self, op: InjectOp) {
        let Some(event) = super::op_to_event(op) else {
            return;
        };
        if let Err(e) = self.emulation.consume(event, EMULATION_HANDLE).await {
            warn!("kvm: macos inject failed: {e}");
        }
    }

    pub async fn shutdown(mut self) {
        self.emulation.destroy(EMULATION_HANDLE).await;
        self.emulation.terminate().await;
    }
}
