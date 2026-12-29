// SPDX-License-Identifier: GPL-3.0-only

//! The icon beside the clock of Windows, its menu, and the pop-up when a computer went or is back.
//! This side decides, on the thread of the daemon. The calls of Windows are in
//! `windows_thread.rs`: they can take long, and nothing here ever waits for them without a limit.

use std::future::pending;
use std::time::{Duration, Instant};

use log::{debug, info};

use crate::changes::Changes;
use crate::icon_view::{self, AGAIN, PAUSE, Press, TIME_TO_LEAVE, View};
use crate::windows_thread::{Look, News, PopUp, Window};

/// Windows itself gives up on a panel that hangs after a few seconds.
const ANSWER: Duration = Duration::from_secs(20);

/// So that nobody in the network can fill the screen.
const BETWEEN_POP_UPS: Duration = Duration::from_secs(10);

/// Until it is turned off.
pub async fn show(
    changes: &Changes,
    view: &impl Fn() -> Option<View>,
    press: &impl Fn(Press),
    shown: &impl Fn(bool),
    wait: Option<Duration>,
    is_first: &mut bool,
) -> Result<(), &'static str> {
    let limit = wait.unwrap_or(ANSWER);
    let (window, mut news) = Window::open(limit).await?;
    // The next loss is a new one.
    *is_first = true;
    let mut changed = changes.subscribe();
    let Some(first) = view() else { return Ok(()) };
    let mut icon = Icon {
        is_new: true,
        pause: wait.unwrap_or(BETWEEN_POP_UPS),
        ..Icon::default()
    };
    icon.told_arrivals = first.arrivals.number;
    icon.update(first);
    let mut next_look = Instant::now() + PAUSE;
    // The thread has not answered yet, and when that is too long.
    let (mut is_asked, mut late) = (false, None);
    // Once more if the panel refuses the icon: after a login it can be too busy. Else a new panel says so.
    let (mut again, mut is_refused) = (None, false);
    loop {
        // One question at a time, so that nothing piles up if the thread hangs.
        if icon.is_new && !is_asked {
            icon.is_new = false;
            window.show(icon.look.clone());
            (is_asked, late) = (true, Some(Instant::now() + limit));
        }
        let look = async {
            tokio::time::sleep_until(next_look.into()).await;
            _ = changed.changed().await;
        };
        let turn = [late, again, icon.next_pop_up(), icon.look_again];
        let turn = turn.into_iter().flatten().min();
        let turn = async {
            match turn {
                Some(at) => tokio::time::sleep_until(at.into()).await,
                None => pending().await,
            }
        };
        tokio::select! {
            word = news.recv() => match word.ok_or("its thread has ended")? {
                News::Shown(is_there) => {
                    (is_asked, late) = (false, None);
                    shown(is_there);
                    let is_new = !is_there && !is_refused;
                    again = is_new.then(|| Instant::now() + wait.unwrap_or(AGAIN));
                    is_refused = !is_there;
                }
                News::Chosen(id) => {
                    icon_view::press(&icon.look.items, id).into_iter().for_each(press);
                }
                News::Icon | News::PopUp if icon.has_window => press(Press::Open),
                News::Icon | News::PopUp | News::Ready(_) => {}
                News::Close => press(Press::Quit),
                News::End => {
                    info!("the session ends");
                    press(Press::Quit);
                    // Else the next window would come while the daemon ends.
                    while view().is_some() {
                        _ = changed.changed().await;
                    }
                    return Ok(());
                }
            },
            () = look => {
                let Some(view) = view() else { break };
                icon.update(view);
                next_look = Instant::now() + PAUSE;
            }
            () = turn => {
                let is_due = |at: Option<Instant>| at.is_some_and(|at| at <= Instant::now());
                if is_due(late) {
                    info!("the icon does not answer; all the rest goes on");
                    shown(false);
                    late = None;
                }
                if is_due(again) {
                    (icon.is_new, again) = (true, None);
                }
                if is_due(icon.look_again) {
                    icon.look_again = None;
                    changed.mark_changed();
                }
                if is_due(icon.next_pop_up()) {
                    icon.show_pop_up();
                }
            }
        }
    }
    debug!("the icon goes");
    drop(window);
    let leave = async { while news.recv().await.is_some() {} };
    let _ = tokio::time::timeout(TIME_TO_LEAVE, leave).await;
    Ok(())
}

#[derive(Default)]
struct Icon {
    look: Look,
    /// The thread has not heard of this look.
    is_new: bool,
    has_window: bool,
    /// Which computer went or is back, and the number of the last news that was shown.
    arrivals: crate::arrivals::News,
    told_arrivals: u64,
    /// When there can be more of that, if nothing changes before.
    look_again: Option<Instant>,
    /// Until when the last pop-up has the screen: there is room for one.
    busy: Option<Instant>,
    /// How long that is.
    pause: Duration,
    /// How many there were.
    pop_ups: u64,
}

impl Icon {
    fn update(&mut self, view: View) {
        let (state, items) = (view.state(), view.menu());
        self.is_new |= state != self.look.state || items != self.look.items;
        (self.look.state, self.look.items) = (state, items);
        self.has_window = view.window;
        (self.arrivals, self.look_again) = (view.arrivals, view.again);
    }

    fn next_pop_up(&self) -> Option<Instant> {
        let is_new = self.arrivals.is_new(self.told_arrivals);
        is_new.then(Instant::now).max(self.busy.filter(|_| is_new))
    }

    /// On Linux a name is in the title, but here a title has only 63 characters.
    fn show_pop_up(&mut self) {
        self.told_arrivals = self.arrivals.number;
        debug!("a pop-up: who came or went, or how it went with files");
        let mut body = self.arrivals.title.clone();
        // In one line: `fit` lets no line break through.
        if !self.arrivals.body.is_empty() {
            body.extend([". ", &*self.arrivals.body]);
        }
        self.busy = Some(Instant::now() + self.pause);
        self.pop_ups += 1;
        let number = self.pop_ups;
        self.look.pop_up = Some(PopUp { number, body });
        self.is_new = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_went_is_told_once_and_one_after_the_other() {
        let mut icon = Icon {
            pause: BETWEEN_POP_UPS,
            ..Icon::default()
        };
        let news = |number, body: &str| {
            let mut view = View::default();
            view.arrivals.number = number;
            view.arrivals.body = body.to_owned();
            view.arrivals.title = "\u{201c}Mac\u{201d} is not here any more".to_owned();
            view
        };
        let gone = "\u{201c}Mac\u{201d} is not here any more";
        icon.update(news(1, "Some files did not arrive."));
        assert!(icon.next_pop_up().expect("news") <= Instant::now());
        icon.show_pop_up();
        let first = icon.look.pop_up.clone().expect("a pop-up");
        assert_eq!(first.body, format!("{gone}. Some files did not arrive."));
        assert_eq!(icon.next_pop_up(), None, "once");
        // It has the screen for a moment.
        icon.update(news(2, ""));
        assert!(icon.next_pop_up().expect("news") > Instant::now() + icon.pause / 2);
        // What is not true any more goes.
        let mut nothing = news(2, "");
        nothing.arrivals.title = String::new();
        icon.update(nothing);
        assert_eq!(icon.next_pop_up(), None);
        icon.update(news(3, ""));
        icon.show_pop_up();
        let second = icon.look.pop_up.clone().expect("a pop-up");
        assert_eq!((second.number, &*second.body), (2, gone));
        icon.update(news(2, ""));
        assert!(icon.look.pop_up.is_some(), "it does not go by itself");
    }
}
