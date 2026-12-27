// SPDX-License-Identifier: GPL-3.0-only

use std::rc::Rc;

use deskweave_core::ipc::{self, ErrorCode};
use deskweave_core::screen_line::{MAX_LINE, Words, are_whole};
use serde::Deserialize;
use serde_json::Value;

use super::{missing, with_warning};
use crate::app::{AppState, not_saved};
use crate::changes;
use crate::features::Refusal;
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
    let mut saving = None;
    match req.args.get("do").map(Value::as_str) {
        None => {}
        Some(Some("ask")) => screen.ask(id()?, view(field("scale")?, field("words")?)?)?,
        // The question is on the screen.
        Some(Some("shown")) => screen.shown(number()?),
        Some(Some("once")) => _ = screen.answer(number()?, &Answer::Once)?,
        Some(Some("always")) => saving = screen.answer(number()?, &Answer::Always)?,
        Some(Some("no")) => _ = screen.answer(number()?, &Answer::No)?,
        Some(Some("stop")) => screen.stop_session(number()?),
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
    let warning = warning.map(|e| not_saved(false, &e)).transpose()?;
    Ok(with_warning(json!(screen.status()), warning))
}

/// What the app hands over for the view, if that can go to the other program as it is.
fn view(scale: &Value, words: &Value) -> Result<View, Refusal> {
    let scale = scale.as_f64().filter(|scale| (0.5..=8.0).contains(scale));
    let words = Words::deserialize(words).ok().filter(are_whole);
    let size = |words: &Words| {
        words
            .values()
            .map(|word| word.dots.len() + 100)
            .sum::<usize>()
    };
    let words = words.filter(|words| size(words) <= MAX_LINE - REST_OF_LINE);
    let bad = || {
        Refusal(
            ErrorCode::BadArgs,
            "these words cannot be shown".to_owned(),
            None,
        )
    };
    let (scale, words) = scale.zip(words).ok_or_else(bad)?;
    Ok(View { scale, words })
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
}
