// SPDX-License-Identifier: GPL-3.0-only

//! The pop-up about files that are dragged over the edge: that they are coming, where they are, or why they
//! are not. On the computer that they come from it says that they were sent. It is made anew from what `kvm`
//! and `files` know whenever the icon looks.

use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::app::AppState;
use crate::changes;
use crate::devices::Registry;
use crate::features;
use crate::files::{Dropped, Files, Progress};
use crate::files_say::{BROKEN_OFF, WRONG, count, ended, harmless, name_of, sent};
use crate::icon::{Note, Stage};
use crate::kvm::news::{About, Carried, Job, News};

/// After the button was let go: what is here in this time needs no word in between.
const AT_ONCE: Duration = Duration::from_millis(300);
/// How far it is, is told so often, once each [`STEP`]. GNOME keeps a pop-up that changes on the screen, and
/// shows it anew when it had gone. So a long transfer is left alone after that: the app shows it.
const STEPS: u8 = 10;
const STEP: Duration = Duration::from_secs(1);

/// What there is to say now about the last drags, the oldest first, and when to look again if nothing else
/// happens.
pub fn notes(app: &AppState) -> (Vec<Note>, Option<Instant>) {
    let (Ok(kvm), Ok(files)) = (&app.kvm, &app.files) else {
        return (Vec::new(), None);
    };
    let mut news = kvm.news.borrow_mut();
    let news = &mut *news;
    let registry = app.link_ctx.registry.borrow();
    let (notes, again, needs_folder) = look(news, &registry, files);
    if needs_folder && !std::mem::replace(&mut news.asks, true) {
        let (files, news) = (Rc::clone(files), Rc::clone(&kvm.news));
        let changes = registry.changes.clone();
        tokio::task::spawn_local(async move {
            let folder = files.receive_folder().await;
            let mut news = news.borrow_mut();
            news.asks = false;
            // Maybe others by now, but they go to the same folder.
            for drag in &mut news.drags {
                if let About::Comes(coming) = &mut drag.about {
                    coming.folder = Some(name_of(folder.as_deref()));
                }
            }
            changes.mark(changes::KVM);
        });
    }
    (notes, again)
}

/// As [`notes`], and whether the name of the receive folder is missing.
pub fn look(
    news: &mut News,
    registry: &Registry,
    files: &Files,
) -> (Vec<Note>, Option<Instant>, bool) {
    let now = Instant::now();
    let (mut notes, mut again, mut needs_folder) = (Vec::new(), None, false);
    // The transfers of the drags so far.
    let mut jobs: Vec<(bool, String, Job)> = Vec::new();
    news.drags.retain_mut(|drag| {
        let number = drag.number;
        let (comes, carried) = match &mut drag.about {
            About::Stays(why) => {
                let title = "Nothing was sent".to_owned();
                notes.push(end(number, title, sentence(why), Vec::new()));
                return true;
            }
            About::Comes(carried) => (true, carried),
            About::Goes(carried) => (false, carried),
        };
        let device = &carried.device;
        let needs = if comes {
            features::FILES_RECEIVE
        } else {
            features::FILES_SEND
        };
        if !registry.allows(device, needs) {
            return false;
        }
        // The other computer sends one after the other, in the order of the drags.
        let mut before = jobs.iter().rev();
        let before = before.find(|j| (j.0, &j.1) == (comes, device) && j.2 != Job::Never);
        let after = match before.map(|j| j.2) {
            Some(Job::Open) => None,
            Some(Job::Is(id)) => Some(id),
            _ => Some(0),
        };
        let dropped = match (carried.job, carried.let_go) {
            (_, None) => None,
            (Job::Is(id), _) => match files.found(id) {
                // It has ended, and the next one is not it.
                None => return false,
                found => found.map(Ok),
            },
            (Job::Never, Some(at)) => Some(Err(Some(at))),
            (Job::Open, Some(at)) => Some(match after {
                None => Err(None),
                Some(after) => files.dropped(device, comes, at, after),
            }),
        };
        let progress = carried.let_go.zip(dropped.as_ref()).map(|(at, dropped)| {
            let dropped = dropped.as_ref();
            (at, dropped.map(|d| d.progress).map_err(|until| *until))
        });
        let said = stage(progress, now);
        let dropped = dropped.and_then(Result::ok);
        carried.job = match (&dropped, said.stage) {
            (Some(dropped), _) => {
                files.told(Some(dropped.id));
                Job::Is(dropped.id)
            }
            (None, Some(Stage::End)) => Job::Never,
            _ => carried.job,
        };
        jobs.push((comes, device.clone(), carried.job));
        again = [again, said.again].into_iter().flatten().min();
        // It was stopped here.
        let Some(stage) = said.stage else {
            return true;
        };
        let name = registry.shown_name(device).unwrap_or("?");
        let mut step = 0;
        let mut note = match (stage, &carried.folder, dropped) {
            (Stage::End, _, Some(dropped)) if comes => {
                step = dropped.done;
                let (title, body) = ended(name, &dropped);
                end(number, title, body, dropped.paths)
            }
            (Stage::End, _, Some(dropped)) => {
                let (title, body) = sent(name, &dropped);
                end(number, title, body, Vec::new())
            }
            (Stage::End, _, None) => nothing_came(number, name, carried, comes),
            // Who sent them is on the other computer by now, and there it can be seen.
            _ if !comes => return true,
            (_, Some(folder), dropped) => {
                let part = dropped.as_ref().and_then(percent);
                step = part.map_or(0, |_| said.step.into());
                let part = part.filter(|_| said.step < STEPS);
                under_way(number, stage, name, carried, folder, part)
            }
            (_, None, _) => {
                needs_folder = true;
                return true;
            }
        };
        note.step = step;
        note.waits = said.waits;
        note.by_hand = comes;
        notes.push(note);
        true
    });
    (notes, again, needs_folder)
}

/// How far a drag is.
#[derive(Debug, PartialEq)]
struct Said {
    /// `None`: it was stopped here, and there is nothing to say.
    stage: Option<Stage>,
    step: u8,
    /// Nothing new is said yet.
    waits: bool,
    again: Option<Instant>,
}

/// `let_go`: when they were let go, and what `Files::dropped` says to that.
fn stage(let_go: Option<(Instant, Result<Progress, Option<Instant>>)>, now: Instant) -> Said {
    let say = |stage, again| Said {
        stage,
        step: 0,
        waits: false,
        again,
    };
    let Some((let_go, progress)) = let_go else {
        return say(Some(Stage::Held), None);
    };
    let until = match progress {
        Ok(Progress::Done | Progress::Failed) => return say(Some(Stage::End), None),
        Ok(Progress::Cancelled) => return say(None, None),
        Ok(Progress::Waiting | Progress::Running) => None,
        Err(until) => until,
    };
    if until.is_some_and(|until| now >= until) {
        return say(Some(Stage::End), None);
    }
    let told = let_go + AT_ONCE;
    if now < told {
        return Said {
            waits: true,
            ..say(Some(Stage::Held), Some(told))
        };
    }
    if progress != Ok(Progress::Running) {
        return say(Some(Stage::OnTheWay), until);
    }
    let step = ((now - told).as_secs() / STEP.as_secs()).min(STEPS.into()) as u8;
    let next = (step < STEPS).then(|| told + STEP * (u32::from(step) + 1));
    Said {
        step,
        ..say(Some(Stage::OnTheWay), next)
    }
}

/// `None`: the sender has not said how much it is.
fn percent(dropped: &Dropped) -> Option<u64> {
    let all = dropped.bytes.filter(|all| *all > 0)?;
    Some((u128::from(dropped.bytes_done) * 100 / u128::from(all)).min(99) as u64)
}

fn under_way(
    number: u64,
    stage: Stage,
    from: &str,
    coming: &Carried,
    folder: &str,
    percent: Option<u64>,
) -> Note {
    let them = if coming.files == 1 { "it" } else { "them" };
    let body = match (stage, percent) {
        (Stage::Held, _) => format!("Let go to put {them} into {folder}."),
        (_, Some(percent)) => format!("On the way to {folder}: {percent} %"),
        (_, None) => format!("On the way to {folder}."),
    };
    Note {
        stage,
        ..end(
            number,
            format!("{} from {from}", count(coming.files, 0)),
            body,
            Vec::new(),
        )
    }
}

fn nothing_came(number: u64, name: &str, carried: &Carried, comes: bool) -> Note {
    let all = count(carried.files, 0);
    let (title, body) = match (carried.files, comes) {
        (1, true) => (
            format!("{all} did not arrive"),
            format!("From {name}. {BROKEN_OFF}"),
        ),
        (_, true) => (
            format!("The {all} did not arrive"),
            format!("From {name}. {BROKEN_OFF}"),
        ),
        (1, false) => (format!("{all} was not sent"), format!("To {name}. {WRONG}")),
        (_, false) => (
            format!("The {all} were not sent"),
            format!("To {name}. {WRONG}"),
        ),
    };
    end(number, title, body, Vec::new())
}

fn end(number: u64, title: String, body: String, files: Vec<PathBuf>) -> Note {
    Note {
        number,
        stage: Stage::End,
        step: 0,
        waits: false,
        by_hand: true,
        title,
        body,
        files,
    }
}

fn sentence(text: &str) -> String {
    let mut letters = text.chars();
    let first = letters.next().into_iter().flat_map(char::to_uppercase);
    let text: String = first.chain(letters).collect();
    harmless(&text) + "."
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files_say::tests::dropped;

    #[test]
    fn no_word_stays_when_nothing_comes() {
        use Stage::{End, Held, OnTheWay};
        let begin = Instant::now();
        let at = |ms| begin + Duration::from_millis(ms);
        let state = |let_go: Option<Result<Progress, Option<u64>>>, ms| {
            let let_go = let_go.map(|progress| (begin, progress.map_err(|until| until.map(at))));
            let said = stage(let_go, at(ms));
            // Each time to look again is still to come, or the icon would never rest.
            assert!(said.again.is_none_or(|again| again > at(ms)), "{ms}");
            let again = said.again.map(|at| (at - begin).as_millis());
            (said.stage, said.step, said.waits, again)
        };
        // Somebody can hold the button for long.
        assert_eq!(state(None, 100_000), (Some(Held), 0, false, None));
        let nothing = Some(Err(Some(10_000)));
        assert_eq!(state(nothing, 0), (Some(Held), 0, true, Some(300)));
        let way = (Some(OnTheWay), 0, false, Some(10_000));
        assert_eq!(state(nothing, 300), way);
        assert_eq!(state(nothing, 9999), way);
        let end = (Some(End), 0, false, None);
        assert_eq!(state(nothing, 10_000), end);
        // They are here, or behind something else.
        for waits in [Ok(Progress::Waiting), Ok(Progress::Running), Err(None)] {
            assert_eq!(state(Some(waits), 299), (Some(Held), 0, true, Some(300)));
        }
        for waits in [Ok(Progress::Waiting), Err(None)] {
            assert_eq!(
                state(Some(waits), 100_000),
                (Some(OnTheWay), 0, false, None)
            );
        }
        // How far it is, once a second, and not for ever.
        let runs = Some(Ok(Progress::Running));
        for (ms, step, again) in [
            (300, 0, Some(1300)),
            (1299, 0, Some(1300)),
            (1300, 1, Some(2300)),
            (10_299, 9, Some(10_300)),
            (10_300, 10, None),
            (100_000, 10, None),
        ] {
            assert_eq!(state(runs, ms), (Some(OnTheWay), step, false, again));
        }
        for progress in [Progress::Done, Progress::Failed] {
            assert_eq!(state(Some(Ok(progress)), 5), end);
        }
        let stopped = state(Some(Ok(Progress::Cancelled)), 5);
        assert_eq!(stopped, (None, 0, false, None));
    }

    #[test]
    fn the_words_are_right_for_one_and_for_many() {
        let coming = |files| Carried {
            device: String::new(),
            files,
            let_go: None,
            folder: None,
            job: Job::Open,
        };
        let far = |files, stage, percent| {
            let note = under_way(1, stage, "Studio", &coming(files), "Bilder", percent);
            (note.title, note.body)
        };
        let say = |files, stage| far(files, stage, None);
        let pair = |title: &str, body: &str| (title.to_owned(), body.to_owned());
        let one = pair("1 file from Studio", "Let go to put it into Bilder.");
        assert_eq!(say(1, Stage::Held), one);
        let many = pair("3 files from Studio", "Let go to put them into Bilder.");
        assert_eq!(say(3, Stage::Held), many);
        let way = pair("3 files from Studio", "On the way to Bilder.");
        assert_eq!(say(3, Stage::OnTheWay), way);
        let way = pair("3 files from Studio", "On the way to Bilder: 40 %");
        assert_eq!(far(3, Stage::OnTheWay, Some(40)), way);

        let nothing = |files, comes| {
            let note = nothing_came(1, "Studio", &coming(files), comes);
            (note.title, note.body)
        };
        let gone = "From Studio. The connection broke off, or it was stopped there.";
        assert_eq!(nothing(1, true), pair("1 file did not arrive", gone));
        assert_eq!(nothing(3, true), pair("The 3 files did not arrive", gone));
        let wrong = "To Studio. Something went wrong on the way.";
        assert_eq!(nothing(1, false), pair("1 file was not sent", wrong));
        assert_eq!(nothing(3, false), pair("The 3 files were not sent", wrong));
        let stays = sentence("with a <b>key\n\u{202e}</b> held, no file crosses");
        assert_eq!(stays, "With a bkey/b held, no file crosses.");
    }

    #[test]
    fn how_far_it_is() {
        let far = |bytes, bytes_done| {
            let runs = dropped(1, 0, Progress::Running);
            percent(&Dropped {
                bytes,
                bytes_done,
                ..runs
            })
        };
        assert_eq!(far(None, 5), None);
        assert_eq!(far(Some(0), 0), None);
        assert_eq!(far(Some(u64::MAX), u64::MAX / 2), Some(49));
        // It is not over before the end, whatever the sender has said.
        assert_eq!(far(Some(3), 9), Some(99));
    }
}
