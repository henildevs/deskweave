// SPDX-License-Identifier: GPL-3.0-only

use std::io::ErrorKind;
use std::path::Path;

use deskweave_core::ipc::{self, ErrorCode};
use serde_json::{Value, json};

use super::missing;
use crate::app::{AppState, change_section};
use crate::features::{self, Reason, Refusal};
use crate::files::Files;

/// The `files` command: changes the folder or cancels a transfer if asked to, and returns the status.
pub async fn files_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    let files = app.files.as_ref().map_err(Clone::clone)?;
    let bad_args = |msg: &str| Refusal(ErrorCode::BadArgs, msg.to_owned(), None);
    if let Some(id) = req.args.get("cancel") {
        files.cancel(
            id.as_u64()
                .ok_or_else(|| bad_args("'cancel' must be a number"))?,
        )?;
    }
    if let Some(folder) = req.args.get("folder") {
        change_folder(app, folder).await?;
    }
    Ok(files.status().await)
}

/// Received files go there from now on. An empty one stands for Downloads.
pub async fn change_folder(app: &AppState, folder: &Value) -> Result<(), Refusal> {
    let folder = folder
        .as_str()
        .filter(|f| f.is_empty() || Path::new(f).is_absolute());
    let folder = folder.ok_or_else(|| {
        let msg = "'folder' must be an absolute path".to_owned();
        Refusal(ErrorCode::BadArgs, msg, None)
    })?;
    if !folder.is_empty()
        && let Err(e) = Files::check_folder(folder).await
    {
        let is_missing = matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory);
        let Reason { text, why } = e.into();
        let why = is_missing.then_some("folder_missing").or(why);
        let msg = format!("files cannot be saved there: {text}");
        return Err(Refusal(ErrorCode::BadArgs, msg, why));
    }
    change_section(app, "files", true, &|config| {
        folder.clone_into(&mut config.files.folder);
        Ok(())
    })
    .await?;
    Ok(())
}

/// The `send` command: sends files, folders and links to one device.
pub async fn send_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    app.features.check(features::FILES_SEND)?;
    let files = app.files.as_ref().map_err(Clone::clone)?;
    let bad_args = |name| Refusal(ErrorCode::BadArgs, missing(name), None);
    let device = req.args.get("id").and_then(Value::as_str);
    let device = device.ok_or_else(|| bad_args("id"))?;
    let strings = |name| {
        let Some(list) = req.args.get(name) else {
            return Ok(Vec::new());
        };
        let list = list.as_array().ok_or_else(|| bad_args(name))?;
        let strings = list.iter().map(|v| v.as_str().map(str::to_owned));
        let strings: Option<Vec<String>> = strings.collect();
        strings.ok_or_else(|| bad_args(name))
    };
    let transfer = files.send(device, strings("paths")?, strings("urls")?);
    Ok(json!({ "transfer": transfer.await? }))
}
