// SPDX-License-Identifier: GPL-3.0-only

use deskweave_core::ipc::{self, ErrorCode};
use serde_json::{Value, json};

use super::{only, with_warning};
use crate::app::{AppState, change_section};
use crate::features::Refusal;
use crate::identity::Config;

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
