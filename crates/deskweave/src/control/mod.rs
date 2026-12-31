// SPDX-License-Identifier: GPL-3.0-only

#[cfg(feature = "clipboard")]
mod clipboard;
mod devices;
#[cfg(feature = "files")]
mod files;
#[cfg(feature = "kvm")]
pub mod kvm;
#[cfg(feature = "notifications")]
mod notifications;
mod number;
#[cfg(feature = "screen")]
pub mod screen;
mod settings;

use std::rc::Rc;
use std::time::Duration;

use deskweave_core::ipc::{self, ErrorCode, Response};
use log::debug;
use serde_json::Value;
use tokio::io::{AsyncWriteExt, BufReader};
#[cfg(unix)]
use tokio::net::UnixStream;
#[cfg(windows)]
use tokio::net::windows::named_pipe::NamedPipeServer as UnixStream;
use tokio::sync::Notify;

use crate::app::{AppState, current_targets};
use crate::changes;
use crate::discovery;
use crate::features::{self, Reason, Refusal};
use crate::json::json;
use crate::link::{ReadLine, read_line_limited};
use crate::memory::release_memory;
use crate::setup::setup_command;
#[cfg(feature = "clipboard")]
use clipboard::{clipboard_command, send_picture};
use devices::{
    choice_command, connect_command, device_command, pair_command, pairing_command, ping_command,
};
#[cfg(feature = "files")]
use files::{files_command, send_command};
#[cfg(feature = "kvm")]
use kvm::kvm_command;
#[cfg(feature = "notifications")]
use notifications::notifications_command;
use settings::{feature_command, pause_command, settings_command, status};

const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const UNKNOWN_CMD_LIMIT: usize = 64;
const MAX_WATCHERS: usize = 4;
/// The commands of the features that can be left out of a build, each with the feature that the answer
/// names then. In a build with the feature its own arm in `handle_command` comes first.
const LEFT_OUT: [(&str, &str); 7] = [
    ("send", features::FILES_SEND),
    ("files", features::FILES_RECEIVE),
    ("files-text", features::FILES_RECEIVE),
    ("clipboard", features::CLIPBOARD_RECEIVE),
    ("clipboard-picture", features::IMAGES_RECEIVE),
    ("kvm", features::KVM_RECEIVE),
    ("notifications", features::NOTIFICATIONS_RECEIVE),
];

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

/// The `front` command: the app says whether it is in front, and then it says itself what is new.
#[cfg(feature = "icon")]
fn front_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    let on = req.args.get("on").and_then(Value::as_bool);
    let on = on.ok_or_else(|| Refusal(ErrorCode::BadArgs, missing("on"), None))?;
    app.tray.is_in_front.set(on);
    Ok(json!({}))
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
        // Its page may be the one where a Mac looks by itself.
        app.link_ctx.registry.borrow().setup_news.notify_one();
        #[cfg(feature = "screen")]
        app.screen.sign_changed();
        #[cfg(feature = "icon")]
        app.tray.is_in_front.set(false);
    }
    Ok((Rc::clone(&app.watchers), front))
}

async fn handle_command(req: &ipc::Request, app: Rc<AppState>) -> Response {
    let result = match req.cmd.as_str() {
        "status" => Ok(status(&app)),
        "shutdown" => Ok(json!({ "stopping": true })),
        "devices" => {
            let registry = app.link_ctx.registry.borrow();
            let devices = registry.list_devices_json();
            let paused = app.features.is_paused();
            let number = registry.number.view();
            #[cfg_attr(not(feature = "screen"), expect(unused_mut, reason = "nobody looked"))]
            let mut all = json!({ "devices": devices, "paused": paused, "number": number });
            #[cfg(feature = "screen")]
            {
                all["gone"] = json!(registry.trust.gone_json());
            }
            Ok(all)
        }
        "connect" => connect_command(req, &app).await,
        "device" => device_command(req, &app).await,
        "refresh" => {
            app.link_ctx.registry.borrow_mut().forget_clocks();
            let targets = current_targets(&app);
            let n =
                discovery::announce(&app.udp_socket, &app.link_ctx, app.tcp_port, &targets).await;
            Ok(json!({ "announced": n }))
        }
        "pair" => pair_command(req, &app),
        "accept" | "reject" | "unpair" => pairing_command(req, &app).await,
        #[cfg(feature = "icon")]
        "front" => front_command(req, &app),
        "ping" => ping_command(req, &app),
        "number" => number::number_command(req, &app).await,
        "allow" | "deny" => choice_command(req, &app, req.cmd == "allow").await,
        "setup" => setup_command(req, &app).await,
        "features" => Ok(app.features.list(&app.link_ctx.registry.borrow().trust)),
        "settings" => settings_command(req, &app).await,
        "pause" => pause_command(req, &app).await,
        "feature" => feature_command(req, &app).await,
        #[cfg(feature = "clipboard")]
        "clipboard" => clipboard_command(req, &app).await,
        #[cfg(feature = "kvm")]
        "kvm" => kvm_command(req, &app).await,
        #[cfg(feature = "files")]
        "files" => files_command(req, &app).await,
        #[cfg(feature = "files")]
        "files-text" => {
            let files = app.files.as_ref().map_err(Clone::clone);
            files.map(|files| json!({ "text": files.text() }))
        }
        #[cfg(feature = "files")]
        "send" => send_command(req, &app).await,
        #[cfg(feature = "notifications")]
        "notifications" => notifications_command(req, &app).await,
        #[cfg(feature = "screen")]
        "screen" => screen::screen_command(req, &app).await,
        other => {
            if let Some((_, id)) = LEFT_OUT.iter().find(|(cmd, _)| *cmd == other) {
                app.features.check(id).map(|_| Value::Null)
            } else {
                let truncated: String = other.chars().take(UNKNOWN_CMD_LIMIT).collect();
                let message = format!("unknown command: {truncated}");
                Err(Refusal(ErrorCode::UnknownCmd, message, None))
            }
        }
    };
    answer(req.id, result)
}

pub async fn handle_connection(stream: UnixStream, app: Rc<AppState>, shutdown: Rc<Notify>) {
    #[cfg(unix)]
    let (read_half, mut write_half) = stream.into_split();
    #[cfg(windows)]
    let (read_half, mut write_half) = tokio::io::split(stream);
    let mut reader = BufReader::new(read_half);
    // The page for the number, while this connection holds it open. Then it may be silent.
    let mut held = None;

    loop {
        let mut line = Vec::new();
        let read = read_line_limited(&mut reader, &mut line, ipc::MAX_LINE);
        let read = match held {
            Some(_) => Ok(read.await),
            None => tokio::time::timeout(IDLE_TIMEOUT, read).await,
        };
        let line = match read {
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
            app.link_ctx.registry.borrow().want(|_| true);
            changes.tell(&front, reader, write_half).await;
            #[cfg(feature = "screen")]
            {
                drop(front);
                app.screen.sign_changed();
            }
            return;
        }

        #[cfg(feature = "clipboard")]
        if req.cmd == "clipboard-picture" {
            if let Err(e) = send_picture(req.id, &app, &mut write_half).await {
                debug!("control socket write error: {e}");
                break;
            }
            continue;
        }

        let is_held = req.cmd == "number"
            && matches!(
                req.args.get("do").and_then(Value::as_str),
                Some("open" | "close")
            );
        let resp = if is_held {
            ipc::ok(req.id, number::hold(&req, &app, &mut held))
        } else {
            handle_command(&req, Rc::clone(&app)).await
        };

        if write_half.write_all(&ipc::encode(&resp)).await.is_err()
            || write_half.flush().await.is_err()
        {
            break;
        }

        if req.cmd == "shutdown" {
            shutdown.notify_one();
            break;
        }
        // A list of thousands of files.
        if line.len() > 64 * 1024 {
            drop((line, req));
            release_memory();
        }
    }
}
