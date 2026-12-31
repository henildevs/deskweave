// SPDX-License-Identifier: GPL-3.0-only

use std::rc::Rc;

use deskweave_core::ipc::{self, ErrorCode};
use deskweave_core::screen_line::MAX_LINE;
use serde_json::Value;

use super::{missing, with_warning};
use crate::app::{AppState, not_saved};
use crate::changes;
use crate::features::{Reason, Refusal};
use crate::json::json;
use crate::screen::{Answer, Desk, View};
use crate::task::Boxed;
use crate::{icon_view, tray};

/// The rest of the line to `deskweave-media`, next to the words: the name in 4 bytes for a letter, and the socket.
const REST_OF_LINE: usize = 4096;

/// The `screen` command: does one thing if asked to, and returns how it stands. Only the app uses it. The command
/// `deskweave` has nothing of it: who is not at the screen does not answer.
pub async fn screen_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    let screen = &app.screen;
    let bad = |text: &str| Refusal(ErrorCode::BadArgs, text.to_owned(), None);
    let field = |name| (req.args.get(name)).ok_or_else(|| bad(&missing(name)));
    let number = || (field("number")?.as_u64()).ok_or_else(|| bad(&missing("number")));
    let id = || (field("id")?.as_str()).ok_or_else(|| bad(&missing("id")));
    // The other computer chooses the number, so it alone does not say which question was read.
    let answer = |answer| screen.answer(id()?, number()?, &answer);
    let mut saving = None;
    let mut turns_on = false;
    match req.args.get("do").map(Value::as_str) {
        None => {}
        Some(Some("ask")) => {
            let dark = req.args.get("dark").unwrap_or(&Value::Bool(false));
            let dark = dark.as_bool().ok_or_else(|| bad(&missing("dark")))?;
            let view = view(field("scale")?, dark, field("words")?)?;
            screen.ask(id()?, view)?;
        }
        // The question is on the screen.
        Some(Some("shown")) => screen.shown(id()?, number()?),
        Some(Some("once")) => _ = answer(Answer::Once)?,
        Some(Some("always")) => (saving, turns_on) = (answer(Answer::Always)?, true),
        Some(Some("no")) => _ = answer(Answer::No)?,
        Some(Some("stop")) => saving = screen.stop_device(id()?),
        // Our own look at the other one.
        Some(Some("close")) => screen.close(id()?, number()?),
        // Its last look, after it ended the pair. The number is when that began.
        Some(Some("read")) => {
            let mut registry = app.link_ctx.registry.borrow_mut();
            let at = i64::try_from(number()?).unwrap_or(i64::MAX);
            saving = registry.trust.has_read(id()?, at);
            registry.changes.mark(changes::DEVICES);
        }
        // It asks again the next time.
        Some(Some("forget")) => {
            let mut registry = app.link_ctx.registry.borrow_mut();
            saving = registry.trust.set_always(id()?, false);
            registry.changes.mark(changes::DEVICES);
        }
        Some(_) => return Err(bad(&missing("do"))),
    }
    let warning = match saving {
        Some(saving) => saving.await.err(),
        None => None,
    };
    let warning = warning.map(|e| {
        if !turns_on {
            return not_saved(false, &e);
        }
        // Somebody looks already, so it is no refusal.
        let text = format!("it asks again after a restart: {e}");
        Ok(Reason::new("asks_again", text))
    });
    let warning = warning.transpose()?;
    Ok(with_warning(json!(screen.status()), warning))
}

/// What the app hands over for the view, if it has room on the line.
fn view(scale: &Value, dark: bool, words: &Value) -> Result<View, Refusal> {
    let scale = scale.as_f64().filter(|scale| (0.5..=8.0).contains(scale));
    let size = serde_json::to_vec(words).map_or(usize::MAX, |line| line.len());
    let has_room = size <= MAX_LINE - REST_OF_LINE;
    let bad = || {
        let text = "these words cannot be shown".to_owned();
        Refusal(ErrorCode::BadArgs, text, None)
    };
    let scale = scale.filter(|_| has_room).ok_or_else(bad)?;
    let words = words.clone();
    Ok(View { scale, dark, words })
}

pub struct Here(pub Rc<AppState>);

impl Desk for Here {
    fn app_is_open(&self) -> bool {
        self.0.window.borrow().strong_count() > 0
    }

    fn icon_is_shown(&self) -> bool {
        self.0.tray.shown.get() == Some(icon_view::Seen::Yes)
    }

    fn open_app(&self) {
        tray::open_window(&self.0);
    }

    fn hold_mouse(&self, on: bool) -> Boxed<()> {
        let app = Rc::clone(&self.0);
        crate::task::boxed(async move {
            #[cfg(feature = "kvm")]
            if let Ok(kvm) = &app.kvm {
                kvm.hold(on).await;
            }
            #[cfg(not(feature = "kvm"))]
            let _ = (app, on);
        })
    }

    fn locked(&self) -> Boxed<()> {
        crate::task::boxed(crate::screen::locked())
    }
}
