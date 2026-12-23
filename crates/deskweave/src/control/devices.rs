// SPDX-License-Identifier: GPL-3.0-only

use std::net::SocketAddr;
use std::rc::Rc;
use std::time::Duration;

use deskweave_core::ipc::{self, ErrorCode, Response};
use serde_json::{Value, json};

use super::{missing, with_warning};
use crate::app::{AppState, set_allowed};
use crate::changes;
use crate::devices::{DeviceEntry, LinkMsg};
#[cfg(all(feature = "kvm", target_os = "macos"))]
use crate::features;
use crate::features::{Refusal, WORDS};
use crate::link;
use crate::packet::{self, Packet};
use crate::pairing::PairState;
use crate::tls;
use crate::trust::COLOURS;

/// The command `connect` waits this long for the device, and then ends the attempt.
const CONNECT_ANSWER: Duration = Duration::from_secs(5);

fn require_id_arg(id: u64, args: &serde_json::Map<String, Value>) -> Result<String, Response> {
    match args.get("id").and_then(Value::as_str) {
        Some(s) if !s.is_empty() => Ok(s.to_owned()),
        _ => Err(ipc::err(id, ErrorCode::BadArgs, "missing or invalid 'id'")),
    }
}

fn handle_device_cmd(
    req: &ipc::Request,
    app: &AppState,
    require_connected: bool,
) -> Result<(String, bool), Response> {
    let dev_id = require_id_arg(req.id, &req.args)?;
    let reg = app.link_ctx.registry.borrow();
    let Some(entry) = reg.devices.get(&dev_id) else {
        return Err(ipc::err(req.id, ErrorCode::NotFound, "device not found"));
    };
    let connected = entry.link.is_some();
    // Its yes is there already, so ours or our no can come without a link.
    let accepted = entry.pairing.state() == PairState::AcceptedByPeer;
    if require_connected && !connected && !accepted {
        return Err(ipc::err(
            req.id,
            ErrorCode::NotConnected,
            "device is not connected",
        ));
    }
    // Between the user's look at the code and this command, another request may have come.
    if let Some(seen) = req.args.get("code")
        && seen.as_str() != entry.pairing.pending_code()
    {
        let message = "the pairing request has changed; look at: deskweave devices";
        return Err(ipc::err(req.id, ErrorCode::BadState, message));
    }
    Ok((dev_id, connected))
}

/// The `pair` command: asks a device to pair.
pub fn pair_command(req: &ipc::Request, app: &AppState) -> (Response, bool) {
    let (dev_id, _) = match handle_device_cmd(req, app, true) {
        Ok(v) => v,
        Err(r) => return (r, false),
    };
    let confirm = req.args.get("confirm").unwrap_or(&Value::Bool(false));
    let Some(confirm) = confirm.as_bool() else {
        let message = missing("confirm");
        return (ipc::err(req.id, ErrorCode::BadArgs, message), false);
    };
    let mut reg = app.link_ctx.registry.borrow_mut();
    let our_spki = reg.our_spki().to_vec();
    let Some(entry) = reg.devices.get_mut(&dev_id) else {
        return (
            ipc::err(req.id, ErrorCode::NotFound, "device not found"),
            false,
        );
    };
    let peer_spki = tls::cert_spki_der(&entry.cert_der);
    let name = entry.name.clone();
    match entry.pairing.cmd_pair(
        packet::now_secs(),
        &our_spki,
        &peer_spki,
        &name,
        &dev_id,
        confirm,
    ) {
        Ok(effects) => {
            let state = entry.pairing.state().as_str();
            let code = entry.pairing.pending_code().map(str::to_owned);
            reg.apply_effects(&dev_id, effects);
            let result = json!({ "pair_state": state, "verification": code });
            (ipc::ok(req.id, result), false)
        }
        Err(e) => (ipc::err(req.id, ErrorCode::BadState, e.0), false),
    }
}

/// The `accept` command: says yes to the pairing request of a device.
pub fn accept_command(req: &ipc::Request, app: &AppState) -> (Response, bool) {
    let (dev_id, _) = match handle_device_cmd(req, app, true) {
        Ok(v) => v,
        Err(r) => return (r, false),
    };
    let mut reg = app.link_ctx.registry.borrow_mut();
    let Some(entry) = reg.devices.get_mut(&dev_id) else {
        return (
            ipc::err(req.id, ErrorCode::NotFound, "device not found"),
            false,
        );
    };
    let name = entry.name.clone();
    match entry.pairing.cmd_accept(&name, &dev_id) {
        Ok(effects) => {
            let state = entry.pairing.state().as_str();
            reg.apply_effects(&dev_id, effects);
            (ipc::ok(req.id, json!({ "pair_state": state })), false)
        }
        Err(e) => (ipc::err(req.id, ErrorCode::BadState, e.0), false),
    }
}

/// The `reject` command: says no to the pairing request of a device.
pub fn reject_command(req: &ipc::Request, app: &AppState) -> (Response, bool) {
    let (dev_id, _) = match handle_device_cmd(req, app, true) {
        Ok(v) => v,
        Err(r) => return (r, false),
    };
    let mut reg = app.link_ctx.registry.borrow_mut();
    let Some(entry) = reg.devices.get_mut(&dev_id) else {
        return (
            ipc::err(req.id, ErrorCode::NotFound, "device not found"),
            false,
        );
    };
    match entry.pairing.cmd_reject() {
        Ok(effects) => {
            let state = entry.pairing.state().as_str();
            reg.apply_effects(&dev_id, effects);
            (ipc::ok(req.id, json!({ "pair_state": state })), false)
        }
        Err(e) => (ipc::err(req.id, ErrorCode::BadState, e.0), false),
    }
}

/// The `unpair` command.
pub fn unpair_command(req: &ipc::Request, app: &AppState) -> (Response, bool) {
    let (dev_id, _) = match handle_device_cmd(req, app, false) {
        Ok(v) => v,
        Err(r) => return (r, false),
    };
    let mut reg = app.link_ctx.registry.borrow_mut();
    let Some(entry) = reg.devices.get_mut(&dev_id) else {
        return (
            ipc::err(req.id, ErrorCode::NotFound, "device not found"),
            false,
        );
    };
    let name = entry.name.clone();
    match entry.pairing.cmd_unpair(&name, &dev_id) {
        Ok(effects) => {
            let state = entry.pairing.state().as_str();
            reg.apply_effects(&dev_id, effects);
            (ipc::ok(req.id, json!({ "pair_state": state })), false)
        }
        Err(e) => (ipc::err(req.id, ErrorCode::BadState, e.0), false),
    }
}

/// The `ping` command.
pub fn ping_command(req: &ipc::Request, app: &AppState) -> (Response, bool) {
    let (dev_id, _) = match handle_device_cmd(req, app, true) {
        Ok(v) => v,
        Err(r) => return (r, false),
    };
    let reg = app.link_ctx.registry.borrow();
    let Some(entry) = reg.devices.get(&dev_id) else {
        return (
            ipc::err(req.id, ErrorCode::NotFound, "device not found"),
            false,
        );
    };
    if entry.pairing.state() != PairState::Paired {
        return (ipc::err(req.id, ErrorCode::BadState, "not paired"), false);
    }
    if let Some(ref link) = entry.link {
        let pkt = Packet::ping(None);
        let _ = link.tx.send(LinkMsg::Send(pkt));
    } else {
        return (
            ipc::err(req.id, ErrorCode::NotConnected, "device is not connected"),
            false,
        );
    }
    (ipc::ok(req.id, json!({ "sent": true })), false)
}

/// The commands `allow` and `deny`: change what one paired device may use, and return its entry.
pub async fn choice_command(
    req: &ipc::Request,
    app: &Rc<AppState>,
    on: bool,
) -> Result<Value, Refusal> {
    let refuse = |code, msg: &str| Refusal(code, msg.to_owned(), None);
    let device = req.args.get("id").and_then(Value::as_str);
    let device = device.ok_or_else(|| refuse(ErrorCode::BadArgs, "missing or invalid 'id'"))?;
    let registry = &app.link_ctx.registry;
    {
        let reg = registry.borrow();
        let entry = reg.devices.get(device);
        let entry = entry.ok_or_else(|| refuse(ErrorCode::NotFound, "device not found"))?;
        if !entry.paired {
            return Err(refuse(ErrorCode::BadState, "not paired"));
        }
        if reg.trust.get(device).is_none() {
            let msg = "the pairing with this device could not be saved, so it may do nothing. \
                       Look at the log, then unpair it and pair again";
            return Err(refuse(ErrorCode::BadState, msg));
        }
    }
    let words = req.args.get("features").and_then(Value::as_array);
    let words = words.into_iter().flatten().map(Value::as_str);
    let words: Option<Vec<&str>> = words.collect();
    let words = words.filter(|words| !words.is_empty()).ok_or_else(|| {
        let words: Vec<&str> = WORDS.iter().map(|w| w.word).collect();
        let msg = format!("say what, one or more of: {}", words.join(", "));
        Refusal(ErrorCode::BadArgs, msg, None)
    })?;
    let mut ids = Vec::new();
    for word in words {
        ids.extend(app.features.choose(word, on)?);
    }
    ids.sort_unstable();
    ids.dedup();
    // Known only until the link closes.
    let not_there = registry.borrow().not_there(device, &ids);
    let warning = set_allowed(app, &[device.to_owned()], &ids, on).await?;
    let reg = registry.borrow();
    // Unpaired while we waited.
    let entry = reg.devices.get(device);
    let entry = entry.ok_or_else(|| refuse(ErrorCode::NotFound, "device not found"))?;
    #[cfg(all(feature = "kvm", target_os = "macos"))]
    if on
        && ids.contains(&features::KVM_RECEIVE)
        && !features::PHONES.contains(&entry.device_type.as_str())
    {
        crate::kvm::macos::ask_for_permission();
    }
    let mut result = reg.device_json(entry);
    if on {
        result["notThere"] = json!(not_there);
    }
    Ok(with_warning(result, warning))
}

/// The `device` command: how the user calls a paired device, and its colour. Returns its entry.
pub fn device_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    let bad_args = |msg: String| Refusal(ErrorCode::BadArgs, msg, None);
    let id = req.args.get("id").and_then(Value::as_str);
    let id = id.ok_or_else(|| bad_args(missing("id")))?;
    let not_paired = || Refusal(ErrorCode::NotFound, "device is not paired".to_owned(), None);
    let mut registry = app.link_ctx.registry.borrow_mut();
    let mut device = registry.trust.get(id).cloned().ok_or_else(not_paired)?;
    if let Some(label) = req.args.get("label") {
        let label = label.as_str().ok_or_else(|| bad_args(missing("label")))?;
        let clean = packet::sanitize_name(label);
        if clean.is_empty() && !label.trim().is_empty() {
            return Err(bad_args(
                "'label' has no letter that can be shown".to_owned(),
            ));
        }
        device.label = Some(clean).filter(|label| !label.is_empty());
    }
    if let Some(colour) = req.args.get("colour") {
        let colour = colour.as_str().filter(|c| COLOURS.contains(c));
        let colour = colour.ok_or_else(|| {
            let msg = format!("'colour' must be one of: {}", COLOURS.join(", "));
            bad_args(msg)
        })?;
        device.colour = Some(colour.to_owned());
    }
    registry.trust.save(device).map_err(|e| {
        let msg = format!("cannot save it: {e}");
        Refusal(ErrorCode::BadState, msg, Some("not_saved"))
    })?;
    registry.changes.mark(changes::DEVICES);
    registry.renamed();
    let entry = registry.devices.get(id).ok_or_else(not_paired)?;
    Ok(registry.device_json(entry))
}

/// The `connect` command: calls an address, and answers when the device is there or cannot be
/// reached.
pub async fn connect_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    let bad_args = |msg| Refusal(ErrorCode::BadArgs, msg, Some("bad_address"));
    let address = req.args.get("address").and_then(Value::as_str);
    let address = address.ok_or_else(|| bad_args(missing("address")))?;
    let address: SocketAddr = address
        .parse()
        .map_err(|_| bad_args(format!("invalid address: {address}")))?;
    let ip = address.ip().to_canonical();
    let registry = &app.link_ctx.registry;
    let linked = || {
        let registry = registry.borrow();
        let is_it = |d: &&DeviceEntry| {
            let link = d.link.as_ref();
            link.is_some_and(|l| l.addr.ip().to_canonical() == ip)
        };
        let device = registry.devices.values().find(is_it);
        device.map(|d| {
            (
                d.id.clone(),
                registry.shown_name(&d.id).unwrap_or(&d.name).to_owned(),
            )
        })
    };
    // Never open a second link to a device we are already linked with: once the handshake
    // completes, the peer replaces its working link with the new one, and real KDE Connect then
    // tears the whole device down. Discovery already skips linked device IDs; `connect` only knows
    // an address, so it checks the address. Review fix, PR #6.
    if let Some((_, name)) = linked() {
        let msg = format!("already connected to \"{name}\" at {}", address.ip());
        return Err(Refusal(ErrorCode::BadState, msg, None));
    }
    let mut changes = registry.borrow().changes.subscribe();
    let ctx = Rc::clone(&app.link_ctx);
    let mut attempt = tokio::task::spawn_local(link::connect_outgoing(ctx, address, None));
    // Also if the device calls us while we try.
    let appears = async { while linked().is_none() && changes.changed().await.is_ok() {} };
    let fails = async {
        if matches!((&mut attempt).await, Ok(true)) {
            // The device still has to say who it is.
            std::future::pending::<()>().await;
        }
        // It refuses our call while its own is on the way.
        tokio::time::sleep(crate::limits::RATE_LIMIT_WINDOW).await;
    };
    let result = async {
        tokio::select! {
            () = appears => {}
            () = fails => {}
        }
    };
    let _ = tokio::time::timeout(CONNECT_ANSWER, result).await;
    // An attempt that goes on after the answer would open a second link beside the next one.
    attempt.abort();
    if let Some((id, _)) = linked() {
        return Ok(json!({ "connected": true, "id": id }));
    }
    let (why, msg) = if app.adapters.borrow().is_empty() && !ip.is_loopback() {
        ("no_network", "this computer is in no network".to_owned())
    } else {
        ("no_answer", format!("no answer from {address}"))
    };
    Err(Refusal(ErrorCode::NotConnected, msg, Some(why)))
}
