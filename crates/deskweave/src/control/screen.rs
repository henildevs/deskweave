// SPDX-License-Identifier: GPL-3.0-only

use std::rc::Rc;

use deskweave_core::ipc::{self, ErrorCode};
use deskweave_core::screen_line::{MAX_LINE, Words, are_whole};
use serde::Deserialize;
use serde_json::Value;

use super::with_warning;
use crate::app::{AppState, not_saved};
use crate::changes;
use crate::features::Refusal;
use crate::json::json;
use crate::screen::{Answer, Desk, View};
use crate::task::Boxed;
use crate::{icon_view, tray};

/// The rest of the line to `deskweave-media`, next to the words: the name in 4 bytes for a letter, and the socket.
const REST_OF_LINE: usize = 4096;

/// What the app can ask for. The command `deskweave` has nothing of it: who is not at the screen does not answer.
#[derive(Deserialize)]
#[serde(tag = "do", rename_all = "lowercase", deny_unknown_fields)]
enum Do {
    Ask {
        id: String,
        scale: f64,
        words: Words,
    },
    /// The question is on the screen.
    Shown {
        number: u64,
    },
    Once {
        number: u64,
    },
    Always {
        number: u64,
    },
    No {
        number: u64,
    },
    Stop {
        number: u64,
    },
    /// It asks again the next time.
    Forget {
        id: String,
    },
}

/// The `screen` command: does one thing if asked to, and returns how it stands.
pub async fn screen_command(req: &ipc::Request, app: &AppState) -> Result<Value, Refusal> {
    let screen = &app.screen;
    let mut saving = None;
    if !req.args.is_empty() {
        let wants = Do::deserialize(Value::Object(req.args.clone()));
        let bad = |text: String| Refusal(ErrorCode::BadArgs, text, None);
        match wants.map_err(|e| bad(e.to_string()))? {
            Do::Ask { id, scale, words } => {
                let size: usize = words.values().map(|word| word.dots.len() + 100).sum();
                let is_good = (0.5..=8.0).contains(&scale) && are_whole(&words);
                if !is_good || size > MAX_LINE - REST_OF_LINE {
                    return Err(bad("these words cannot be shown".to_owned()));
                }
                screen.ask(&id, View { scale, words })?;
            }
            Do::Shown { number } => screen.shown(number),
            Do::Once { number } => _ = screen.answer(number, &Answer::Once)?,
            Do::Always { number } => saving = screen.answer(number, &Answer::Always)?,
            Do::No { number } => _ = screen.answer(number, &Answer::No)?,
            Do::Stop { number } => screen.stop_session(number),
            Do::Forget { id } => {
                let mut registry = app.link_ctx.registry.borrow_mut();
                saving = registry.trust.set_always(&id, false);
                registry.changes.mark(changes::DEVICES);
            }
        }
    }
    let warning = match saving {
        Some(saving) => saving.await.err(),
        None => None,
    };
    let warning = warning.map(|e| not_saved(false, &e)).transpose()?;
    Ok(with_warning(json!(screen.status()), warning))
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
