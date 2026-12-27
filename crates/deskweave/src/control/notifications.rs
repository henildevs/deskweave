// SPDX-License-Identifier: GPL-3.0-only

use deskweave_core::ipc::{self, ErrorCode};
use serde_json::Value;

use crate::app::AppState;
use crate::features::{self, Refusal};
use crate::json::json;

/// The `notifications` command: changes one thing if asked to, and returns the list.
pub async fn notifications_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    app.features.check(features::NOTIFICATIONS_RECEIVE)?;
    if req.args.len() > 1 {
        let msg = "change one thing per request".to_owned();
        return Err(Refusal(ErrorCode::BadArgs, msg, None));
    }
    let mut registry = app.link_ctx.registry.borrow_mut();
    let mut peek = req.args.get("peek") == Some(&json!(true));
    if !peek && let Some((what, value)) = req.args.iter().next() {
        registry.change_notification(what, value)?;
        // The user of the command line has not seen the list that a window gets here.
        peek = value.get("version").is_some();
    }
    Ok(registry.notifications.status(peek))
}
