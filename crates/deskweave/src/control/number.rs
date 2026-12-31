// SPDX-License-Identifier: GPL-3.0-only

//! The command `number`: the page for the number, held open by a control connection.

use std::rc::Rc;
use std::time::Instant;

use deskweave_core::ipc::{self, ErrorCode};
use serde_json::Value;
use tokio::sync::oneshot;

use super::missing;
use crate::app::AppState;
use crate::features::Refusal;
use crate::json::json;
use crate::number::Number;
use crate::tls;

/// The page is open while this lives: it ends with its connection.
pub struct Held(Rc<AppState>);

impl Drop for Held {
    fn drop(&mut self) {
        let mut registry = self.0.link_ctx.registry.borrow_mut();
        registry.number_do(|n| n.close(Instant::now()));
    }
}

fn answer(app: &AppState) -> Value {
    json!({ "number": app.link_ctx.registry.borrow().number.view() })
}

fn refuse(why: &'static str) -> Refusal {
    let text = match why {
        "wrong" => "the number was wrong; there is a new one",
        "busy" => "another try runs",
        "closed" => "the page is closed there or here",
        "stopped" => "three wrong ones; the other computer needs a new number",
        "not_saved" => "the pairing could not be saved, so it ended",
        _ => "it shows no number any more",
    };
    Refusal(ErrorCode::BadState, text.to_owned(), Some(why))
}

/// `open` and `close`, which belong to the connection.
pub fn hold(req: &ipc::Request, app: &Rc<AppState>, held: &mut Option<Held>) -> Value {
    let show = req.args.get("show") == Some(&Value::Bool(true));
    if req.args.get("do").and_then(Value::as_str) == Some("close") {
        *held = None;
    } else if held.is_none() {
        app.link_ctx
            .registry
            .borrow_mut()
            .number_do(|n| n.open(show));
        *held = Some(Held(Rc::clone(app)));
    } else if show {
        app.link_ctx.registry.borrow_mut().number_do(Number::show);
    }
    answer(app)
}

/// The other things to do: `show`, `new`, `aside`, `back` and `type`.
pub async fn number_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    let id = || {
        let id = req.args.get("id").and_then(Value::as_str);
        id.ok_or_else(|| Refusal(ErrorCode::BadArgs, missing("id"), None))
    };
    let now = Instant::now();
    let registry = &app.link_ctx.registry;
    match req.args.get("do").and_then(Value::as_str) {
        Some("show") => registry.borrow_mut().number_do(|n| n.show()),
        Some("new") => registry.borrow_mut().number_do(|n| n.new_number(now)),
        Some("aside") => {
            let id = id()?;
            registry.borrow_mut().number_do(|n| n.aside(id, now));
        }
        Some("back") => {
            let id = id()?;
            registry.borrow_mut().number_do(|n| n.back(id));
        }
        Some("type") => return type_number(req, app, id()?).await,
        _ => {
            let text = "say what: open, close, show, new, type, aside or back";
            return Err(Refusal(ErrorCode::BadArgs, text.to_owned(), None));
        }
    }
    Ok(answer(app))
}

/// Exactly one try, and the answer when it is over.
async fn type_number(req: &ipc::Request, app: &AppState, id: &str) -> Result<Value, Refusal> {
    let digits = req.args.get("number").and_then(Value::as_str);
    let digits = digits.filter(|d| d.len() == 4 && d.bytes().all(|b| b.is_ascii_digit()));
    let number = digits.and_then(|d| d.parse().ok());
    let number = number.ok_or_else(|| Refusal(ErrorCode::BadArgs, missing("number"), None))?;
    let answered = {
        let mut registry = app.link_ctx.registry.borrow_mut();
        let entry = registry.devices.get(id);
        let key = entry
            .map(|d| tls::cert_spki_der(&d.cert_der))
            .ok_or_else(|| refuse("gone"))?;
        let mut refused = None;
        registry.number_do(|n| {
            let tried = n.type_number(id, number, &key, Instant::now());
            tried.unwrap_or_else(|why| {
                refused = Some(why);
                Vec::new()
            })
        });
        if let Some(why) = refused {
            return Err(refuse(why));
        }
        // Only now: a `type` during another try must not take away the answer of that one.
        let (tx, answered) = oneshot::channel();
        registry.number_answer = Some(tx);
        answered
    };
    match answered.await {
        Ok(Ok(saving)) => {
            if let Some(saving) = saving
                && saving.await.is_err()
            {
                return Err(refuse("not_saved"));
            }
            Ok(json!({ "paired": true }))
        }
        Ok(Err(why)) => Err(refuse(why)),
        Err(_) => Err(refuse("gone")),
    }
}
