// SPDX-License-Identifier: GPL-3.0-only

#[cfg(feature = "clipboard")]
mod clipboard;
mod devices;
#[cfg(feature = "files")]
mod files;
#[cfg(feature = "kvm")]
mod kvm;
#[cfg(feature = "notifications")]
mod notifications;
mod settings;

use std::rc::Rc;
use std::time::Duration;

use deskweave_core::ipc::{self, ErrorCode, Response};
use log::debug;
use serde_json::{Value, json};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::Notify;

use crate::app::{AppState, current_targets};
use crate::changes;
use crate::daemon::ShutdownSignal;
use crate::devices::LinkMsg;
use crate::discovery;
#[cfg(not(all(
    feature = "clipboard",
    feature = "files",
    feature = "kvm",
    feature = "notifications"
)))]
use crate::features;
use crate::features::{Reason, Refusal};
use crate::link::{ReadLine, read_line_limited};
use crate::memory::release_memory;
use crate::netif;
use crate::packet::{self, Packet};
use crate::pairing::PairState;
use crate::tls;
#[cfg(feature = "clipboard")]
use clipboard::clipboard_command;
use devices::{choice_command, connect_command, device_command, handle_device_cmd};
#[cfg(feature = "files")]
use files::{files_command, send_command};
#[cfg(feature = "kvm")]
use kvm::kvm_command;
#[cfg(feature = "notifications")]
use notifications::notifications_command;
use settings::{feature_command, pause_command, settings_command};

const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const UNKNOWN_CMD_LIMIT: usize = 64;
const MAX_WATCHERS: usize = 4;

fn answer(id: u64, result: Result<Value, Refusal>) -> Response {
    match result {
        Ok(value) => ipc::ok(id, value),
        Err(Refusal(code, message, why)) => {
            let mut response = ipc::err(id, code, message);
            if let Some(error) = &mut response.error {
                error.why = why.map(str::to_owned);
            }
            response
        }
    }
}

/// Refuses what a command does not know. Older ones had switches that are gone.
#[cfg(any(feature = "clipboard", feature = "kvm"))]
fn only(req: &ipc::Request, known: &[&str]) -> Result<(), Refusal> {
    match req.args.keys().find(|name| !known.contains(&name.as_str())) {
        Some(name) => {
            let msg =
                format!("unknown argument '{name}'; features are changed with allow and deny");
            Err(Refusal(ErrorCode::BadArgs, msg, None))
        }
        None => Ok(()),
    }
}

fn with_warning(mut result: Value, warning: Option<Reason>) -> Value {
    if let Some(warning) = warning {
        result["warning"] = json!(warning.text);
        result["warningWhy"] = json!(warning.why);
    }
    result
}

fn missing(name: &str) -> String {
    format!("missing or invalid '{name}'")
}

/// The `watch` command. The watcher keeps both: the first one counts it, the second one calls it to
/// the front.
fn start_watching(req: &ipc::Request, app: &AppState) -> Result<(Rc<()>, Rc<Notify>), Refusal> {
    let refuse = |msg: &str, why| Refusal(ErrorCode::BadState, msg.to_owned(), why);
    let is_window = req.args.get("window") == Some(&json!(true));
    if is_window && let Some(other) = app.window.borrow().upgrade() {
        other.notify_one();
        return Err(refuse("a window is open already", Some("window_open")));
    }
    if Rc::strong_count(&app.watchers) > MAX_WATCHERS {
        return Err(refuse("too many programs watch already", None));
    }
    let front = Rc::new(Notify::new());
    if is_window {
        *app.window.borrow_mut() = Rc::downgrade(&front);
    }
    Ok((Rc::clone(&app.watchers), front))
}

async fn handle_command(req: &ipc::Request, app: Rc<AppState>) -> (Response, bool) {
    match req.cmd.as_str() {
        "status" => {
            let uptime_ms = u64::try_from(app.started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let ranked = netif::rank(
                app.adapters.borrow().clone(),
                netif::default_iface().as_deref(),
            );
            let addresses = ranked.into_iter().map(|a| a.ip.to_string()).collect();
            let announce_targets = current_targets(&app).len();
            let status = ipc::Status {
                version: deskweave_core::VERSION.to_owned(),
                pid: std::process::id(),
                uptime_ms,
                ipc: ipc::IPC_VERSION,
                device_id: app.link_ctx.identity.device_id.clone(),
                device_name: app.link_ctx.identity.device_name.clone(),
                tcp_port: app.tcp_port,
                udp_port: app.udp_port,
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
            };
            let result = serde_json::to_value(status).expect("Status serialization cannot fail");
            (ipc::ok(req.id, result), false)
        }
        "shutdown" => (ipc::ok(req.id, json!({ "stopping": true })), true),
        "devices" => {
            let devices = app.link_ctx.registry.borrow().list_devices_json();
            let paused = app.features.is_paused();
            let result = json!({ "devices": devices, "paused": paused });
            (ipc::ok(req.id, result), false)
        }
        "connect" => (answer(req.id, connect_command(req, &app).await), false),
        "device" => (answer(req.id, device_command(req, &app)), false),
        "refresh" => {
            app.link_ctx.registry.borrow_mut().forget_clocks();
            let targets = current_targets(&app);
            let n =
                discovery::announce(&app.udp_socket, &app.link_ctx, app.tcp_port, &targets).await;
            (ipc::ok(req.id, json!({ "announced": n })), false)
        }
        "pair" => {
            let (dev_id, _) = match handle_device_cmd(req, &app, true) {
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
        "accept" => {
            let (dev_id, _) = match handle_device_cmd(req, &app, true) {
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
        "reject" => {
            let (dev_id, _) = match handle_device_cmd(req, &app, true) {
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
        "unpair" => {
            let (dev_id, _) = match handle_device_cmd(req, &app, false) {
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
        "ping" => {
            let (dev_id, _) = match handle_device_cmd(req, &app, true) {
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
        "allow" | "deny" => {
            let changed = choice_command(req, &app, req.cmd == "allow").await;
            (answer(req.id, changed), false)
        }
        "features" => {
            let list = app.features.list(&app.link_ctx.registry.borrow().trust);
            (ipc::ok(req.id, list), false)
        }
        "settings" => (answer(req.id, settings_command(req, &app).await), false),
        "pause" => (answer(req.id, pause_command(req, &app).await), false),
        "feature" => (answer(req.id, feature_command(req, &app).await), false),
        #[cfg(feature = "clipboard")]
        "clipboard" => (answer(req.id, clipboard_command(req, &app).await), false),
        #[cfg(feature = "kvm")]
        "kvm" => (answer(req.id, kvm_command(req, &app).await), false),
        #[cfg(feature = "files")]
        "files" => (answer(req.id, files_command(req, &app).await), false),
        #[cfg(feature = "files")]
        "files-text" => {
            let files = app.files.as_ref().map_err(Clone::clone);
            let text = files.map(|files| json!({ "text": files.text() }));
            (answer(req.id, text), false)
        }
        #[cfg(feature = "files")]
        "send" => (answer(req.id, send_command(req, &app).await), false),
        #[cfg(not(feature = "files"))]
        "send" => {
            let missing = app.features.check(features::FILES_SEND);
            (answer(req.id, missing.map(|_| Value::Null)), false)
        }
        #[cfg(feature = "notifications")]
        "notifications" => (
            answer(req.id, notifications_command(req, &app).await),
            false,
        ),
        #[cfg(not(feature = "notifications"))]
        "notifications" => {
            let missing = app.features.check(features::NOTIFICATIONS_RECEIVE);
            (answer(req.id, missing.map(|_| Value::Null)), false)
        }
        #[cfg(not(feature = "files"))]
        "files" | "files-text" => {
            let missing = app.features.check(features::FILES_RECEIVE);
            (answer(req.id, missing.map(|_| Value::Null)), false)
        }
        #[cfg(not(feature = "clipboard"))]
        "clipboard" => {
            let missing = app.features.check(features::CLIPBOARD);
            (answer(req.id, missing.map(|_| Value::Null)), false)
        }
        #[cfg(not(feature = "kvm"))]
        "kvm" => {
            let missing = app.features.check(features::KVM_RECEIVE);
            (answer(req.id, missing.map(|_| Value::Null)), false)
        }
        other => {
            let truncated: String = other.chars().take(UNKNOWN_CMD_LIMIT).collect();
            (
                ipc::err(
                    req.id,
                    ErrorCode::UnknownCmd,
                    format!("unknown command: {truncated}"),
                ),
                false,
            )
        }
    }
}

pub async fn handle_connection(stream: UnixStream, app: Rc<AppState>, shutdown: ShutdownSignal) {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    loop {
        let line = match tokio::time::timeout(
            IDLE_TIMEOUT,
            read_line_limited(&mut reader, &mut Vec::new(), ipc::MAX_LINE),
        )
        .await
        {
            Ok(Ok(ReadLine::Line(line))) => line,
            Ok(Ok(ReadLine::TooLarge)) => {
                let resp = ipc::err(0, ErrorCode::TooLarge, "request line too large");
                let _ = write_half.write_all(&ipc::encode(&resp)).await;
                let _ = write_half.flush().await;
                break;
            }
            Ok(Ok(ReadLine::Eof)) => break,
            Ok(Err(e)) => {
                debug!("control socket read error: {e}");
                break;
            }
            Err(_elapsed) => break,
        };

        let req = match ipc::decode_request(&line) {
            Ok(r) => r,
            Err(err_resp) => {
                if write_half.write_all(&ipc::encode(&err_resp)).await.is_err()
                    || write_half.flush().await.is_err()
                {
                    break;
                }
                continue;
            }
        };

        if req.cmd == "watch" {
            let watcher = start_watching(&req, &app);
            let topics = watcher
                .as_ref()
                .map(|_| json!({ "topics": changes::TOPICS }));
            let resp = answer(req.id, topics.map_err(Clone::clone));
            if write_half.write_all(&ipc::encode(&resp)).await.is_err() {
                break;
            }
            let Ok((_counted, front)) = watcher else {
                continue;
            };
            let changes = app.link_ctx.registry.borrow().changes.clone();
            return changes.tell(&front, reader, write_half).await;
        }

        let (resp, should_stop) = handle_command(&req, Rc::clone(&app)).await;

        if write_half.write_all(&ipc::encode(&resp)).await.is_err()
            || write_half.flush().await.is_err()
        {
            break;
        }

        if should_stop {
            shutdown.trigger();
            break;
        }
        // A list of thousands of files.
        if line.len() > 64 * 1024 {
            drop((line, req));
            release_memory();
        }
    }
}
