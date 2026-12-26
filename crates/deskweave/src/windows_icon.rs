// SPDX-License-Identifier: GPL-3.0-only

//! The icon beside the clock of Windows, its menu, and two pop-ups: when somebody wants to connect, and when a
//! computer goes or is back. This side decides, on the thread of the daemon. The calls of Windows are in `windows_thread.rs`: they can
//! take long, and nothing here ever waits for them without a limit.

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
        let until = icon.until;
        let look = async {
            tokio::time::sleep_until(next_look.into()).await;
            let change = changed.changed();
            match until {
                Some(at) => _ = tokio::time::timeout_at(at.into(), change).await,
                None => _ = change.await,
            }
        };
        let turn = [late, again, icon.next_request()];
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
                if is_due(icon.next_request()) {
                    icon.show_request();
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
    /// How many there were.
    pop_ups: u64,
    /// The number of the last news about who went or is back.
    told_arrivals: u64,
    /// When to look again, if nothing changes before.
    until: Option<Instant>,
}

impl Icon {
    fn update(&mut self, view: View) {
        let (state, items) = (view.state(), view.menu());
        self.is_new |= state != self.look.state || items != self.look.items;
        (self.look.state, self.look.items) = (state, items);
        (self.has_window, self.requests) = (view.window, view.requests);
        self.until = view.again;
        let is_over = self.told.is_over(&self.requests);
        if is_over && self.look.pop_up.as_ref().is_some_and(|p| !p.is_quiet) {
            (self.look.pop_up, self.is_new) = (None, true);
        }
        // There is room for one. Who wants to connect waits for an answer, so that one stays.
        let news = view.arrivals;
        if news.number > self.told_arrivals && is_over {
            self.told_arrivals = news.number;
            debug!("a pop-up: a computer went or is back");
            self.pop_up(news.title, news.body, true);
        }
    }

    fn next_request(&self) -> Option<Instant> {
        self.told.next_at(&self.requests)
    }

    /// On Linux the name is in the title, but here a title has only 63 characters.
    fn show_request(&mut self) {
        let Some(request) = self.told.next(&self.requests) else {
            return;
        };
        let title = match request.is_phone {
            true => "A phone wants to connect",
            false => "A computer wants to connect",
        }
        .to_owned();
        let what = advice(self.has_window);
        let body = format!("It calls itself \u{201c}{}\u{201d}. {what}", request.name);
        debug!("a pop-up: somebody wants to connect");
        self.pop_up(title, body, false);
    }

    fn pop_up(&mut self, title: String, body: String, is_quiet: bool) {
        self.pop_ups += 1;
        let number = self.pop_ups;
        self.look.pop_up = Some(PopUp {
            number,
            title,
            body,
            is_quiet,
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
        assert!(icon.next_request().expect("a request") <= Instant::now());
        icon.show_request();
        let first = icon.look.pop_up.clone().expect("a pop-up");
        assert_eq!(first.title, "A computer wants to connect");
        let body =
            "It calls itself \u{201c}Name of a\u{201d}. To see the code, type:  deskweave devices";
        assert_eq!(first.body, body);
        // The second one waits.
        let next = icon.next_request().expect("the other one");
        assert!(next > Instant::now() + icon.told.pause / 2);
        let mut with_window = view(&["a", "phone"]);
        with_window.window = true;
        icon.update(with_window);
        icon.show_request();
        let second = icon.look.pop_up.clone().expect("a pop-up");
        assert_eq!(second.title, "A phone wants to connect");
        assert!(
            second
                .body
                .ends_with("Compare the code in Weave before you accept.")
        );
        assert_ne!(first.number, second.number);
        assert_eq!(icon.next_request(), None);
        // It goes with its own request, not with another one.
        icon.is_new = false;
        icon.update(view(&["phone"]));
        assert!(icon.look.pop_up.is_some());
        icon.is_new = false;
        icon.update(view(&[]));
        assert!(icon.look.pop_up.is_none() && icon.is_new);
    }
}
