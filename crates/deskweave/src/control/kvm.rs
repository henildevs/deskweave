// SPDX-License-Identifier: GPL-3.0-only

use std::collections::BTreeMap;

use deskweave_core::ipc::{self, ErrorCode};
use serde_json::{Value, json};

use super::{only, with_warning};
use crate::app::{AppState, change_section};
use crate::devices::Registry;
use crate::features::{self, Refusal};
use crate::kvm::parse_edge;

/// The `kvm` command: changes one setting if asked to, and returns the status.
pub async fn kvm_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    let bad_args = |msg: &str| Refusal(ErrorCode::BadArgs, msg.to_owned(), None);
    only(req, &["place", "unplace", "places", "swapControl"])?;
    let (place, unplace) = (req.args.get("place"), req.args.get("unplace"));
    if req.args.len() > 1 {
        return Err(bad_args("change one setting per request"));
    }
    let kvm = app.kvm.as_ref().map_err(Clone::clone)?;
    let mut warning = None;
    if let Some(place) = place {
        let text = |name| place.get(name).and_then(Value::as_str);
        let device = text("device").ok_or_else(|| bad_args("missing or invalid 'device'"))?;
        let edge = text("edge").filter(|edge| parse_edge(edge).is_some());
        let edge = edge.ok_or_else(|| bad_args("'edge' must be left, right, top or bottom"))?;
        app.features.check(features::KVM_SEND)?;
        let registry = &app.link_ctx.registry;
        if !registry
            .borrow()
            .devices
            .get(device)
            .is_some_and(|d| d.paired)
        {
            let msg = "device is not paired".to_owned();
            return Err(Refusal(ErrorCode::NotFound, msg, None));
        }
        change_section(app, "kvm", true, &|config| {
            let neighbours = &mut config.kvm.neighbours;
            neighbours.retain(|_, placed| placed != device);
            neighbours.insert(edge.to_owned(), device.to_owned());
            Ok(())
        })
        .await?;
        let registry = registry.borrow();
        if !registry.allows(device, features::KVM_SEND) {
            let name = registry.shown_name(device).unwrap_or("it");
            let text = format!(
                "this computer may not control {name} yet. To allow it, type:  \
                 deskweave allow {device} control"
            );
            warning = Some(text.into());
        }
    }
    if let Some(device) = unplace {
        let device = device.as_str();
        let device = device.ok_or_else(|| bad_args("'unplace' must be a device ID"))?;
        warning = change_section(app, "kvm", false, &|config| {
            let neighbours = &mut config.kvm.neighbours;
            let before = neighbours.len();
            neighbours.retain(|_, placed| placed != device);
            if neighbours.len() == before {
                let msg = "this device is at no edge".to_owned();
                return Err(Refusal(ErrorCode::NotFound, msg, None));
            }
            Ok(())
        })
        .await?;
    }
    if let Some(places) = req.args.get("places") {
        // Taking away is always possible.
        let stored = app.features.stored().kvm.neighbours;
        let adds = places.as_object().is_none_or(|places| {
            let is_new =
                |(edge, id): (&String, &Value)| stored.get(edge).map(String::as_str) != id.as_str();
            places.iter().any(is_new)
        });
        if adds {
            app.features.check(features::KVM_SEND)?;
        }
        warning = change_section(app, "kvm", adds, &|config| {
            let registry = app.link_ctx.registry.borrow();
            config.kvm.neighbours = checked_places(places, &registry)?;
            Ok(())
        })
        .await?;
    }
    if let Some(on) = req.args.get("swapControl") {
        let on = on.as_bool();
        let on = on.ok_or_else(|| bad_args("'swapControl' must be true or false"))?;
        if on {
            app.features.check(features::KVM_RECEIVE)?;
        }
        warning = change_section(app, "kvm", on, &|config| {
            config.kvm.swap_control = on;
            Ok(())
        })
        .await?;
    }
    let stopping = || Refusal(ErrorCode::BadState, "daemon is stopping".to_owned(), None);
    let mut status = kvm.status().await.ok_or_else(stopping)?;
    // Also the places of computers that we may not control now.
    let stored = app.features.stored().kvm;
    let mut places = stored.neighbours;
    // One that is not paired any more keeps its edge only for being paired again, and only until another one is moved.
    places.retain(|_, id| app.link_ctx.registry.borrow().paired(id).is_some());
    status["neighbours"] = json!(places);
    status["ready"] = json!(ready(app));
    // Null: nobody can control this computer, so there is nothing to choose.
    let may_receive = app.features.check(features::KVM_RECEIVE).is_ok();
    status["swapControl"] = json!(may_receive.then_some(stored.swap_control));
    Ok(with_warning(status, warning))
}

/// While a permission of the desktop is in use, and nobody uses it: the computers that may, and are here.
pub fn ready(app: &AppState) -> Option<Vec<String>> {
    let kvm = app.kvm.as_ref().ok()?;
    if !kvm.holds.get() || kvm.pointer.borrow().0 != "home" {
        return None;
    }
    let registry = app.link_ctx.registry.borrow();
    let config = app.applied.borrow();
    let ids = registry.trust.iter().map(|device| &device.device_id);
    let ready = ids.filter(|id| {
        let is_here = registry.devices.get(*id).is_some_and(|d| d.is_connected());
        let is_placed = config.kvm.neighbours.values().any(|placed| placed == *id);
        is_here && (is_placed || registry.allows(id, features::KVM_RECEIVE))
    });
    Some(ready.cloned().collect())
}

/// The whole map of edges and computers, or what is wrong with it.
fn checked_places(
    places: &Value,
    registry: &Registry,
) -> Result<BTreeMap<String, String>, Refusal> {
    let refuse = |code, msg: &str| Err(Refusal(code, msg.to_owned(), None));
    let Ok(places) = serde_json::from_value::<BTreeMap<String, String>>(places.clone()) else {
        return refuse(ErrorCode::BadArgs, "'places' must be edges with device IDs");
    };
    for (edge, device) in &places {
        if parse_edge(edge).is_none() {
            let msg = "an edge must be left, right, top or bottom";
            return refuse(ErrorCode::BadArgs, msg);
        }
        if places.values().filter(|other| *other == device).count() > 1 {
            return refuse(ErrorCode::BadArgs, "a device can be at one edge only");
        }
        let Some(entry) = registry.devices.get(device).filter(|d| d.paired) else {
            return refuse(ErrorCode::NotFound, "device is not paired");
        };
        if features::PHONES.contains(&entry.device_type.as_str()) {
            return refuse(ErrorCode::BadArgs, "a phone cannot be at an edge");
        }
    }
    Ok(places)
}
