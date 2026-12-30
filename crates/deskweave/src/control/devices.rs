// SPDX-License-Identifier: GPL-3.0-only

use std::net::SocketAddr;
use std::rc::Rc;
use std::time::Duration;

use deskweave_core::ipc::{self, ErrorCode};
use serde_json::Value;
use tokio::sync::Mutex;

use super::{missing, with_warning};
use crate::app::{AppState, set_allowed};
use crate::changes;
use crate::colour::{self, COLOURS};
use crate::devices::{DeviceEntry, LinkMsg, Registry};
#[cfg(all(feature = "kvm", target_os = "macos"))]
use crate::features;
use crate::features::{Reason, Refusal, WORDS};
use crate::json::json;
use crate::link;
use crate::packet::{self, Packet};
use crate::pairing::PairState;
use crate::saving::Saving;
use crate::tls;

/// The command `connect` waits this long for the device, and then ends the attempt.
const CONNECT_ANSWER: Duration = Duration::from_secs(5);

fn refuse(code: ErrorCode, msg: &str) -> Refusal {
    Refusal(code, msg.to_owned(), None)
}

/// The device that a command names. With `answering` it must be there, or its yes to pair.
fn device_of<'a>(
    req: &ipc::Request,
    registry: &'a mut Registry,
    answering: bool,
) -> Result<&'a mut DeviceEntry, Refusal> {
    let id = req.args.get("id").and_then(Value::as_str);
    let id = id.filter(|id| !id.is_empty());
    let id = id.ok_or_else(|| refuse(ErrorCode::BadArgs, &missing("id")))?;
    let entry = registry.devices.get_mut(id);
    let entry = entry.ok_or_else(|| refuse(ErrorCode::NotFound, "device not found"))?;
    // Its yes is there already, so ours or our no can come without a link.
    let accepted = entry.pairing.state() == PairState::AcceptedByPeer;
    if answering && entry.link.is_none() && !accepted {
        return Err(refuse(ErrorCode::NotConnected, "device is not connected"));
    }
    // Between the user's look at the code and this command, another request may have come.
    if let Some(seen) = req.args.get("code")
        && seen.as_str() != entry.pairing.pending_code()
    {
        let message = "the pairing request has changed; look at: deskweave devices";
        return Err(refuse(ErrorCode::BadState, message));
    }
    Ok(entry)
}

/// The `pair` command: asks a device to pair.
pub fn pair_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    let mut registry = app.link_ctx.registry.borrow_mut();
    let our_spki = registry.our_spki().to_vec();
    let entry = device_of(req, &mut registry, true)?;
    if entry.names_number() {
        return Err(refuse(
            ErrorCode::BadState,
            "it pairs only by the number: deskweave number",
        ));
    }
    let confirm = req.args.get("confirm").unwrap_or(&Value::Bool(false));
    let confirm = confirm.as_bool();
    let confirm = confirm.ok_or_else(|| refuse(ErrorCode::BadArgs, &missing("confirm")))?;
    let peer_spki = tls::cert_spki_der(&entry.cert_der);
    let (now, name, id) = (packet::now_secs(), &entry.name, entry.id.clone());
    let effects = entry
        .pairing
        .cmd_pair(now, &our_spki, &peer_spki, name, &id, confirm)
        .map_err(|e| refuse(ErrorCode::BadState, e.0))?;
    let state = entry.pairing.state().as_str();
    let code = entry.pairing.pending_code().map(str::to_owned);
    registry.apply_effects(&id, effects);
    Ok(json!({ "pair_state": state, "verification": code }))
}

/// The commands `accept` and `reject`, which answer the pairing request of a device, and `unpair`.
pub async fn pairing_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    let (state, saving) = change_pairing(req, &mut app.link_ctx.registry.borrow_mut())?;
    #[cfg(feature = "screen")]
    if req.cmd == "unpair"
        && let Some(id) = req.args.get("id").and_then(Value::as_str)
    {
        app.screen.forget_sign(id);
    }
    let mut warning = None;
    if let Some(saving) = saving
        && let Err(e) = saving.await
    {
        if req.cmd == "accept" {
            let text = format!("the pairing could not be saved, so it ended: {e}");
            return Err(Refusal(ErrorCode::BadState, text, Some("not_saved")));
        }
        let text = format!("the pairing may be back after a restart: {e}");
        warning = Some(Reason::new("not_saved", text));
    }
    Ok(with_warning(json!({ "pair_state": state }), warning))
}

fn change_pairing(
    req: &ipc::Request,
    registry: &mut Registry,
) -> Result<(&'static str, Option<Saving>), Refusal> {
    let entry = device_of(req, registry, req.cmd != "unpair")?;
    let (name, id) = (&entry.name, entry.id.clone());
    let effects = match req.cmd.as_str() {
        "accept" => entry.pairing.cmd_accept(name, &id),
        "reject" => entry.pairing.cmd_reject(),
        _ => entry.pairing.cmd_unpair(name, &id),
    };
    let effects = effects.map_err(|e| refuse(ErrorCode::BadState, e.0))?;
    let state = entry.pairing.state().as_str();
    Ok((state, registry.apply_effects(&id, effects)))
}

/// The `ping` command.
pub fn ping_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    let mut registry = app.link_ctx.registry.borrow_mut();
    let entry = device_of(req, &mut registry, true)?;
    if entry.pairing.state() != PairState::Paired {
        return Err(refuse(ErrorCode::BadState, "not paired"));
    }
    let link = entry.link.as_ref();
    let link = link.ok_or_else(|| refuse(ErrorCode::NotConnected, "device is not connected"))?;
    let _ = link.tx.send(LinkMsg::Send(Packet::ping(None)));
    Ok(json!({ "sent": true }))
}

/// The commands `allow` and `deny`: change what one paired device may use, and return its entry.
pub async fn choice_command(
    req: &ipc::Request,
    app: &Rc<AppState>,
    on: bool,
) -> Result<Value, Refusal> {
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
        for id in app.features.choose(word, on)? {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    // Known only until the link closes.
    let not_there = registry.borrow().not_there(device, &ids);
    let warning = set_allowed(app, &[device.to_owned()], &ids, on).await?;
    let reg = registry.borrow();
    // Unpaired while we waited.
    let entry = reg.devices.get(device);
    let entry = entry.ok_or_else(|| refuse(ErrorCode::NotFound, "device not found"))?;
    #[cfg(all(feature = "kvm", target_os = "macos"))]
    if on
        && (ids.contains(&features::KVM_RECEIVE) || ids.contains(&features::KVM_SEND))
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

/// The `device` command: how the user calls a paired device, and its colour here, which counts only if
/// it tells none itself. Returns its entry.
pub async fn device_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    let bad_args = |msg: String| Refusal(ErrorCode::BadArgs, msg, None);
    let id = req.args.get("id").and_then(Value::as_str);
    let id = id.ok_or_else(|| bad_args(missing("id")))?;
    let not_paired = || Refusal(ErrorCode::NotFound, "device is not paired".to_owned(), None);
    // What cannot be saved goes back to what was before it, and that may not be another one that still waits.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::const_new(());
    let _one_at_a_time = ONE_AT_A_TIME.lock().await;
    let registry = &app.link_ctx.registry;
    let before = registry.borrow().trust.get(id).cloned();
    let mut device = before.clone().ok_or_else(not_paired)?;
    if let Some(label) = req.args.get("label") {
        let label = label.as_str().ok_or_else(|| bad_args(missing("label")))?;
        let clean = packet::sanitize_name(label);
        if clean.is_empty() && !label.trim().is_empty() {
            let msg = "'label' has no letter that can be shown".to_owned();
            return Err(Refusal(ErrorCode::BadArgs, msg, Some("bad_name")));
        }
        device.label = Some(clean).filter(|label| !label.is_empty());
    }
    if let Some(colour) = req.args.get("colour") {
        let msg = || format!("'colour' must be one of: {}", COLOURS.join(", "));
        device.colour = Some(colour::named(colour).ok_or_else(|| bad_args(msg()))?);
    }
    let saving = registry.borrow_mut().trust.keep(device);
    if let Err(e) = saving.await {
        let trust = &mut registry.borrow_mut().trust;
        if let (Some(before), Some(mut now)) = (before, trust.get(id).cloned()) {
            (now.label, now.colour) = (before.label, before.colour);
            drop(trust.keep(now));
        }
        let msg = format!("cannot save it: {e}");
        return Err(Refusal(ErrorCode::BadState, msg, Some("not_saved")));
    }
    let registry = registry.borrow();
    registry.changes.mark(changes::DEVICES);
    registry.renamed();
    // It may be the colour of this computer.
    registry.coloured.notify_one();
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
    let mut attempt = crate::task::spawn(link::connect_outgoing(ctx, address, None, None));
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
