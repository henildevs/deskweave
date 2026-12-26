// SPDX-License-Identifier: GPL-3.0-only

//! The icon beside the clock of Windows, its menu, and two pop-ups: when somebody wants to connect, and when a
//! computer went or is back. This side decides, on the thread of the daemon. The calls of Windows are in
//! `windows_thread.rs`: they can take long, and nothing here ever waits for them without a limit.

use std::future::pending;
use std::time::{Duration, Instant};

use log::{debug, info};

use crate::changes::Changes;
use crate::icon_view::{self, AGAIN, PAUSE, Press, TIME_TO_LEAVE, Told, View, advice};
use crate::windows_thread::{Look, News, PopUp, Window};

/// Windows itself gives up on a panel that hangs after a few seconds.
const ANSWER: Duration = Duration::from_secs(20);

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
        told: Told::new(wait),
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
    /// Who wants to connect: the key, the name, and the kind of device.
    requests: Vec<icon_view::Request>,
    told: Told,
    /// Which computer went or is back, and the number of the last news that was shown.
    arrivals: crate::arrivals::News,
    told_arrivals: u64,
    /// When there can be more of that, if nothing changes before.
    look_again: Option<Instant>,
    /// Until when the last pop-up has the screen: there is room for one.
    busy: Option<Instant>,
    /// How many there were.
    pop_ups: u64,
}

impl Icon {
    fn update(&mut self, view: View) {
        let (state, items) = (view.state(), view.menu());
        self.is_new |= state != self.look.state || items != self.look.items;
        (self.look.state, self.look.items) = (state, items);
        (self.has_window, self.requests) = (view.window, view.requests);
        (self.arrivals, self.look_again) = (view.arrivals, view.again);
        let is_request = (self.look.pop_up.as_ref()).is_some_and(|p| !p.title.is_empty());
        if self.told.is_over(&self.requests) && is_request {
            (self.look.pop_up, self.is_new) = (None, true);
        }
    }

    fn next_pop_up(&self) -> Option<Instant> {
        let news = self.arrivals.is_new(self.told_arrivals);
        let news = news.then(Instant::now);
        let next = news.or_else(|| self.told.next_at(&self.requests))?;
        Some(next).max(self.busy)
    }

    /// First who went or is back: whoever asks again and again to connect does not keep that away.
    /// On Linux a name is in the title, but here a title has only 63 characters.
    fn show_pop_up(&mut self) {
        if self.arrivals.is_new(self.told_arrivals) {
            self.told_arrivals = self.arrivals.number;
            debug!("a pop-up: who came or went, or how it went with files");
            let mut body = self.arrivals.title.clone();
            // In one line: `fit` lets no line break through.
            if !self.arrivals.body.is_empty() {
                body.extend([". ", &*self.arrivals.body]);
            }
            return self.pop_up("", body);
        }
        let Some(request) = self.told.next(&self.requests) else {
            return;
        };
        let title = match request.is_phone {
            true => "A phone wants to connect",
            false => "A computer wants to connect",
        };
        let what = advice(self.has_window);
        let body = format!("It calls itself \u{201c}{}\u{201d}. {what}", request.name);
        debug!("a pop-up: somebody wants to connect");
        self.pop_up(title, body);
    }

    fn pop_up(&mut self, title: &'static str, body: String) {
        self.busy = Some(Instant::now() + self.told.pause);
        self.pop_ups += 1;
        let number = self.pop_ups;
        self.look.pop_up = Some(PopUp {
            number,
            title,
            body,
        });
        self.is_new = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use icon_view::Request;

    fn view(ids: &[&str]) -> View {
        let request = |id: &&str| Request {
            key: ((*id).to_owned(), "code".to_owned()),
            name: format!("Name of {id}"),
            is_phone: *id == "phone",
        };
        View {
            requests: ids.iter().map(request).collect(),
            ..View::default()
        }
    }

    #[test]
    fn each_request_has_one_pop_up_and_they_cannot_fill_the_screen() {
        let mut icon = Icon {
            told: Told::new(None),
            ..Icon::default()
        };
        icon.update(view(&["a", "phone"]));
        assert!(icon.is_new);
        assert!(icon.next_pop_up().expect("a request") <= Instant::now());
        icon.show_pop_up();
        let first = icon.look.pop_up.clone().expect("a pop-up");
        assert_eq!(first.title, "A computer wants to connect");
        let body =
            "It calls itself \u{201c}Name of a\u{201d}. To see the code, type:  deskweave devices";
        assert_eq!(first.body, body);
        // The second one waits.
        let next = icon.next_pop_up().expect("the other one");
        assert!(next > Instant::now() + icon.told.pause / 2);
        let mut with_window = view(&["a", "phone"]);
        with_window.window = true;
        icon.update(with_window);
        icon.show_pop_up();
        let second = icon.look.pop_up.clone().expect("a pop-up");
        assert_eq!(second.title, "A phone wants to connect");
        assert!(
            second
                .body
                .ends_with("Compare the code in Weave before you accept.")
        );
        assert_ne!(first.number, second.number);
        assert_eq!(icon.next_pop_up(), None);
        // It goes with its own request, not with another one.
        icon.is_new = false;
        icon.update(view(&["phone"]));
        assert!(icon.look.pop_up.is_some());
        icon.is_new = false;
        icon.update(view(&[]));
        assert!(icon.look.pop_up.is_none() && icon.is_new);
    }

    #[test]
    fn who_went_is_told_also_while_somebody_asks_to_connect() {
        let mut icon = Icon {
            told: Told::new(None),
            ..Icon::default()
        };
        let news = |ids: &[&str], number, title: &str| {
            let mut view = view(ids);
            view.arrivals.number = number;
            view.arrivals.body = "Some files did not arrive.".to_owned();
            view.arrivals.title = title.to_owned();
            view
        };
        let gone = "\u{201c}Mac\u{201d} is not here any more";
        icon.update(news(&[], 1, gone));
        assert!(icon.next_pop_up().expect("news") <= Instant::now());
        icon.show_pop_up();
        let first = icon.look.pop_up.clone().expect("a pop-up");
        assert_eq!(first.title, "", "quiet");
        assert_eq!(first.body, format!("{gone}. Some files did not arrive."));
        assert_eq!(icon.next_pop_up(), None, "once");
        // It has the screen for a moment, and then comes who asks.
        icon.update(news(&["a", "b"], 1, gone));
        assert!(icon.next_pop_up().expect("a request") > Instant::now());
        assert_eq!(icon.look.pop_up.as_ref().map(|p| p.number), Some(1));
        icon.busy = None;
        icon.show_pop_up();
        let title = |icon: &Icon| icon.look.pop_up.as_ref().expect("a pop-up").title;
        assert_eq!(title(&icon), "A computer wants to connect");
        // The news waits, but not until nobody asks any more. What is not true any more goes.
        icon.update(news(&["a", "b"], 2, gone));
        assert!(icon.next_pop_up().expect("news") > Instant::now());
        assert_eq!(title(&icon), "A computer wants to connect");
        icon.update(news(&["a"], 2, ""));
        assert_eq!(icon.next_pop_up(), None);
        icon.update(news(&["a", "b"], 3, gone));
        icon.busy = None;
        icon.show_pop_up();
        assert_eq!(title(&icon), "", "before the next one who asks");
        let mut only_gone = news(&[], 4, gone);
        only_gone.arrivals.body = String::new();
        icon.update(only_gone);
        icon.show_pop_up();
        assert_eq!(icon.look.pop_up.as_ref().expect("a pop-up").body, gone);
        icon.update(news(&[], 3, gone));
        assert!(icon.look.pop_up.is_some(), "only a request goes by itself");
    }
}
