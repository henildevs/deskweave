// SPDX-License-Identifier: GPL-3.0-only

use std::io::ErrorKind;
use std::path::Path;
#[cfg(all(target_os = "linux", feature = "icon"))]
use std::path::PathBuf;

use deskweave_core::ipc::{self, ErrorCode};
use serde_json::Value;

use super::missing;
use crate::app::{AppState, change_section};
use crate::features::{self, Reason, Refusal};
use crate::files::Files;
use crate::json::json;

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

/// The `send` command: sends files, folders and links to one device. `wait`: who asks says how it ends, or
/// (`false`) hears nothing of it, not even that it cannot be sent.
pub async fn send_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    let sent = send(req, app).await;
    let wait = req.args.get("wait").and_then(Value::as_bool);
    let Ok(files) = &app.files else { return sent };
    match (&sent, wait) {
        (Ok(sent), Some(true)) => {
            if let Some(id) = sent["transfer"].as_u64() {
                files.is_watched(id);
            }
        }
        #[cfg(all(target_os = "linux", feature = "icon"))]
        (Err(why), Some(false)) => {
            let device = req.args.get("id").and_then(Value::as_str);
            let paths = req.args.get("paths").and_then(Value::as_array);
            let paths = paths.into_iter().flatten().filter_map(Value::as_str);
            let paths: Vec<PathBuf> = paths.map(PathBuf::from).collect();
            let count = paths.len() as u64;
            // The disk may sleep.
            let folders = move || paths.iter().filter(|path| path.is_dir()).count() as u64;
            let folders = tokio::task::spawn_blocking(folders).await.unwrap_or(0);
            let is_known = |id: &&str| app.link_ctx.registry.borrow().trust.get(id).is_some();
            if let Some(device) = device.filter(is_known).filter(|_| count > 0) {
                files.refused(device, (count, folders), why.clone());
            }
        }
        _ => {}
    }
    sent
}

async fn send(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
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
