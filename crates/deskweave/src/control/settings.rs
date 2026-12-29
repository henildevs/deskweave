// SPDX-License-Identifier: GPL-3.0-only

use std::path::Path;
use std::rc::Rc;

use deskweave_core::ipc::{self, ErrorCode};
use serde_json::Value;

use super::{missing, with_warning};
use crate::app::{
    AppState, change_colour, change_section, current_targets, set_allowed, set_paused,
    switch_global,
};
use crate::changes;
use crate::colour::{self, COLOURS};
use crate::features::{self, Refusal};
#[cfg(feature = "icon")]
use crate::icon_view::Seen;
use crate::identity;
use crate::json::json;
use crate::netif;
use crate::packet;
use crate::saving::{self, Turn};

/// The `status` command: this computer, its addresses, and what runs.
pub fn status(app: &AppState) -> Value {
    let uptime_ms = u64::try_from(app.started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let ranked = netif::rank(
        app.adapters.borrow().clone(),
        netif::default_iface().as_deref(),
    );
    let addresses = ranked.into_iter().map(|a| a.ip.to_string()).collect();
    let announce_targets = current_targets(app).len();
    let status = ipc::Status {
        version: deskweave_core::VERSION.to_owned(),
        pid: std::process::id(),
        uptime_ms,
        ipc: ipc::IPC_VERSION,
        device_id: app.link_ctx.identity.device_id.clone(),
        device_name: app.link_ctx.identity.device_name.clone(),
        tcp_port: app.tcp_port,
        udp_port: app.udp_port,
        udp_blocked: app.udp_blocked,
        addresses,
        #[cfg(feature = "mdns")]
        mdns: app.mdns.borrow().is_some(),
        #[cfg(not(feature = "mdns"))]
        mdns: false,
        paused: app.features.is_paused(),
        announce_targets,
        #[cfg(feature = "clipboard")]
        clipboard: app.clipboard.summary(),
        #[cfg(not(feature = "clipboard"))]
        clipboard: ipc::ClipboardStatus {
            sync: false,
            images: false,
            backend: "none".to_owned(),
        },
        settings_unread: app
            .features
            .stored()
            .unread
            .map(|file| file.display().to_string()),
        login_asked: app.features.stored().login_asked,
    };
    json!(status)
}

/// The `feature` command: takes a feature from all devices, or turns a global one on or off.
pub async fn feature_command(req: &ipc::Request, app: &Rc<AppState>) -> Result<Value, Refusal> {
    let bad_args = |name| Refusal(ErrorCode::BadArgs, missing(name), None);
    let id = req.args.get("id").and_then(Value::as_str);
    let id = id.ok_or_else(|| bad_args("id"))?;
    let on = req.args.get("on").and_then(Value::as_bool);
    let on = on.ok_or_else(|| bad_args("on"))?;

    let registry = &app.link_ctx.registry;
    let global = features::find(id).ok().filter(|f| f.global);
    let warning = if let Some(f) = global {
        switch_global(app, f, on).await?
    } else {
        let ids = app.features.choose(id, on)?;
        if on {
            let msg = format!(
                "each device has its own choice. To allow it for one, type:  \
                 deskweave allow <device> {id}"
            );
            return Err(Refusal(ErrorCode::BadState, msg, None));
        }
        let devices = registry
            .borrow()
            .trust
            .iter()
            .map(|d| d.device_id.clone())
            .collect::<Vec<_>>();
        set_allowed(app, &devices, &ids, false).await?
    };
    let result = app.features.list(&registry.borrow().trust);
    Ok(with_warning(result, warning))
}

/// Nobody has to be asked any more whether it starts at login.
async fn login_asked(app: &AppState) -> Result<(), Refusal> {
    if !app.features.stored().login_asked {
        let asked = |config: &mut identity::Config| {
            config.login_asked = true;
            Ok(())
        };
        change_section(app, "loginAsked", true, &asked).await?;
    }
    Ok(())
}

/// The `settings` command: changes one setting of this computer if asked to, and returns them.
pub async fn settings_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    let bad_args = |msg: String| Refusal(ErrorCode::BadArgs, msg, None);
    if req.args.len() > 1 {
        return Err(bad_args("change one setting per request".to_owned()));
    }
    let mut warning = None;
    let mut switches = [features::ICON, features::ARRIVALS].into_iter();
    if let Some((id, on)) = switches.find_map(|id| Some((id, req.args.get(id)?))) {
        let on = on.as_bool().ok_or_else(|| bad_args(missing(id)))?;
        warning = switch_global(app, features::find(id)?, on).await?;
    } else if let Some(on) = req.args.get("startAtLogin") {
        let on = on.as_bool();
        let on = on.ok_or_else(|| bad_args(missing("startAtLogin")))?;
        let refused =
            |e: std::io::Error| Refusal(ErrorCode::BadState, e.to_string(), Some(app.login.why()));
        let login = app.login.clone();
        let place = Path::new("start at login");
        let set = move || login.set(on).map_err(std::io::Error::other);
        let saving = saving::save(place, Turn::First, set);
        saving.await.map_err(refused)?;
        app.link_ctx
            .registry
            .borrow()
            .changes
            .mark(changes::SETTINGS);
        // The switch counts also if that cannot be kept.
        let _ = login_asked(app).await;
    } else if let Some(asked) = req.args.get("loginAsked") {
        if asked != true {
            return Err(bad_args(missing("loginAsked")));
        }
        login_asked(app).await?;
    } else if let Some(name) = req.args.get("colour") {
        let msg = || format!("'colour' must be one of: {}", COLOURS.join(", "));
        let name = colour::named(name).ok_or_else(|| bad_args(msg()))?;
        change_colour(app, Some(name)).await?;
    } else if let Some((what, value)) = req.args.iter().next() {
        let text = value.as_str().unwrap_or_default().trim();
        let section = match what.as_str() {
            "name" if !text.is_empty() && packet::sanitize_name(text) == text => "deviceName",
            "look" if identity::LOOKS.contains(&text) => "look",
            "name" => {
                let msg = "a name has 1 to 32 characters, and none of \" ' , ; : . ! ? ( ) [ ] < >";
                let why = Some("bad_name");
                return Err(Refusal(ErrorCode::BadArgs, msg.to_owned(), why));
            }
            "look" => {
                let looks = identity::LOOKS.join(", ");
                return Err(bad_args(format!("'look' must be one of: {looks}")));
            }
            #[cfg(feature = "files")]
            "folder" => "files",
            _ => return Err(bad_args(format!("unknown setting '{what}'"))),
        };
        #[cfg(feature = "files")]
        if section == "files" {
            super::files::change_folder(app, value).await?;
        }
        if section != "files" {
            change_section(app, section, true, &|config| {
                let old = if section == "look" {
                    &mut config.look
                } else {
                    &mut config.name
                };
                text.clone_into(old);
                Ok(())
            })
            .await?;
        }
    }
    let config = app.features.stored();
    let name = &app.link_ctx.identity.device_name;
    let mut settings = json!({
        "name": name,
        "colour": config.colour.name,
        "look": config.look,
        "folder": config.files.folder,
        "startAtLogin": app.login.is_on(),
        "paused": config.paused,
    });
    if config.name != *name {
        settings["newName"] = json!(config.name);
    }
    // Without it there is nothing to turn on: another system, a smaller build, or a rule against it.
    if app.features.usable(features::ICON).is_ok() {
        settings["icon"] = json!(config.icon);
        if app.features.usable(features::ARRIVALS).is_ok() {
            settings["arrivals"] = json!(config.arrivals);
        }
    }
    #[cfg(feature = "icon")]
    if let Some(shown) = app.tray.shown.get().filter(|_| app.applied.borrow().icon) {
        settings["iconShown"] = json!(shown == Seen::Yes);
        // Elsewhere it is the desktop that has no place for it.
        if cfg!(target_os = "macos") && shown == Seen::Broken {
            settings["iconBroken"] = json!(true);
        }
    }
    Ok(with_warning(settings, warning))
}

/// The `pause` command.
pub async fn pause_command(req: &ipc::Request, app: &Rc<AppState>) -> Result<Value, Refusal> {
    let on = req.args.get("on").and_then(Value::as_bool);
    let on = on.ok_or_else(|| Refusal(ErrorCode::BadArgs, missing("on"), None))?;
    let warning = set_paused(app, on).await?;
    // Somebody may have changed it again while this waited.
    let paused = app.features.is_paused();
    Ok(with_warning(json!({ "paused": paused }), warning))
}
