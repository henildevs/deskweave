// SPDX-License-Identifier: GPL-3.0-only

use std::io;

use deskweave_core::ipc::{self, ErrorCode};
use serde_json::Value;
use tokio::io::{AsyncWrite, AsyncWriteExt};

use super::{IDLE_TIMEOUT, only, with_warning};
use crate::app::{AppState, change_section};
use crate::features::Refusal;
use crate::identity::Config;
use crate::json::json;
use crate::memory::release_memory;

/// The `clipboard` command: changes the setting if asked to, and returns the status.
pub async fn clipboard_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    only(req, &["sendConcealed", "show"])?;
    let mut warning = None;
    if let Some(on) = req.args.get("sendConcealed") {
        let msg = || {
            let msg = "'sendConcealed' must be a boolean".to_owned();
            Refusal(ErrorCode::BadArgs, msg, None)
        };
        let on = on.as_bool().ok_or_else(msg)?;
        let switch = |config: &mut Config| {
            config.clipboard.send_concealed = on;
            Ok(())
        };
        warning = change_section(app, "clipboard", on, &switch).await?;
    }
    let registry = app.link_ctx.registry.borrow();
    let mut status = app.clipboard.status_json(&registry);
    if req.args.get("show") == Some(&json!(true)) {
        status["text"] = json!(app.clipboard.text_from_device(&registry));
    }
    Ok(with_warning(status, warning))
}

/// The `clipboard-picture` command. Its answer says in `bytes` how long the picture is that follows the line, as it is
/// in the clipboard. In the line itself, it would be here three times. Without one that may be shown it is 0.
pub async fn send_picture(
    id: u64,
    app: &AppState,
    to: &mut (impl AsyncWrite + Unpin),
) -> io::Result<()> {
    let (last, png) = app
        .clipboard
        .picture_from_device(&app.link_ctx.registry)
        .await;
    let bytes = png.as_deref().map_or(&[][..], Vec::as_slice);
    let line = ipc::encode(&ipc::ok(id, json!({ "last": last, "bytes": bytes.len() })));
    let send = async {
        to.write_all(&line).await?;
        to.write_all(bytes).await?;
        to.flush().await
    };
    // Who does not read it must not keep it here for ever.
    let sent = tokio::time::timeout(IDLE_TIMEOUT, send).await;
    if let Some(png) = png {
        drop(png);
        release_memory();
    }
    sent.unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
}
