// SPDX-License-Identifier: GPL-3.0-only

//! The pop-up about files that are dragged over the edge: that they are coming, where they are, or why they
//! are not. On the computer that they come from it says that they were sent. It is made anew from what `kvm`
//! and `files` know whenever the icon looks.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::app::AppState;
use crate::changes;
use crate::devices::Registry;
use crate::features::{self, Reason};
use crate::files::{Dropped, Files, Progress};
use crate::icon::{Note, Stage};
use crate::kvm::news::{About, Carried, Job, News};
use crate::packet::is_harmful;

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
            (Some(dropped), _) => Job::Is(dropped.id),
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
            (Stage::End, _, Some(dropped)) if comes => ended(number, name, dropped),
            (Stage::End, _, Some(dropped)) => sent(number, name, &dropped),
            (Stage::End, _, None) => nothing_came(number, name, carried, comes),
            // Who sent them is on the other computer by now, and there it can be seen.
            _ if !comes => return true,
            (_, Some(folder), dropped) => {
                let part = dropped.as_ref().and_then(percent);
                step = part.map_or(0, |_| said.step);
                let part = part.filter(|_| step < STEPS);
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

fn ended(number: u64, from: &str, dropped: Dropped) -> Note {
    let (files, done) = (dropped.files, dropped.done);
    let all = count(files, dropped.folders);
    if done >= files && dropped.error.is_none() {
        let folder = dropped.paths.last().and_then(|path| path.parent());
        let are = if files == 1 { "is" } else { "are" };
        let title = format!("{all} {are} in {}", name_of(folder));
        return end(number, title, format!("From {from}."), dropped.paths);
    }
    // After a file that fails, the others go on in a transfer of their own: nobody knows yet how many come.
    let title = match files {
        1 => format!("{all} did not arrive"),
        _ => format!("Not all of the {all} arrived"),
    };
    let why = why(dropped.error.as_ref(), files);
    end(number, title, format!("From {from}. {why}"), dropped.paths)
}

/// Ours, on another computer.
fn sent(number: u64, to: &str, dropped: &Dropped) -> Note {
    let all = count(dropped.files, dropped.folders);
    let Some(error) = &dropped.error else {
        let was = if dropped.files == 1 { "was" } else { "were" };
        return end(
            number,
            format!("{all} {was} sent"),
            format!("To {to}."),
            Vec::new(),
        );
    };
    let why = match error.why {
        Some("cannot_read") => "A file here cannot be read.",
        Some("no_answer") if dropped.files == 1 => {
            "It was not fetched. A firewall here may block it."
        }
        Some("no_answer") => "They were not fetched. A firewall here may block it.",
        Some("folder_too_big") => "The folder is too big.",
        Some("too_much_open") => "Too much is open on this computer. Try again in a moment.",
        Some("peer_refused") => "It does not take files from here.",
        Some("broken_off" | "not_taken" | "timeout") => BROKEN_OFF,
        _ => WRONG,
    };
    let title = match dropped.files {
        1 => format!("{all} was not sent"),
        _ => format!("Not all of the {all} were sent"),
    };
    end(number, title, format!("To {to}. {why}"), Vec::new())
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

const BROKEN_OFF: &str = "The connection broke off, or it was stopped there.";
const WRONG: &str = "Something went wrong on the way.";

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

fn count(files: u64, folders: u64) -> String {
    match (files, folders) {
        (1, 0) => "1 file".to_owned(),
        (1, _) => "1 folder".to_owned(),
        (n, 0) => format!("{n} files"),
        (n, folders) if n == folders => format!("{n} folders"),
        (n, _) => format!("{n} files and folders"),
    }
}

/// For people. The window has more words for the same.
fn why(error: Option<&Reason>, files: u64) -> String {
    let Some(error) = error else {
        return "The rest did not come.".to_owned();
    };
    let text = match error.why {
        Some("disk_full") => "The disk here is full.",
        Some("cannot_write") => "Nothing can be saved in the folder for received files.",
        Some("folder_too_big") => "The folder is too big.",
        Some("no_answer") if files == 1 => {
            "It could not be fetched. A firewall there may block it."
        }
        Some("no_answer") => "They could not be fetched. A firewall there may block it.",
        Some("broken_off" | "timeout") => BROKEN_OFF,
        Some("left_out") => "There were too many at once.",
        // Its own text is for the log, and for the window.
        _ => WRONG,
    };
    text.to_owned()
}

fn sentence(text: &str) -> String {
    let mut letters = text.chars();
    let first = letters.next().into_iter().flat_map(char::to_uppercase);
    let text: String = first.chain(letters).collect();
    harmless(&text) + "."
}

/// Some desktops read markup in a pop-up.
fn harmless(text: &str) -> String {
    let good = text
        .chars()
        .filter(|&c| !is_harmful(c) && !['<', '>'].contains(&c));
    good.take(200).collect()
}

/// The last part of the path, as a file manager shows it.
fn name_of(folder: Option<&Path>) -> String {
    let name = folder.and_then(Path::file_name);
    let name = name.map(|name| harmless(&name.to_string_lossy()));
    let name = name.filter(|name| !name.trim().is_empty());
    name.unwrap_or_else(|| "the folder for received files".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dropped(files: u64, done: u64, progress: Progress) -> Dropped {
        let path = |n: u64| PathBuf::from(format!("/home/me/Down loads/{n}"));
        Dropped {
            id: 1,
            progress,
            error: None,
            files,
            done,
            bytes: None,
            bytes_done: 0,
            paths: (0..done).map(path).collect(),
            folders: 0,
        }
    }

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

        let say = |dropped: &Dropped| {
            let note = ended(1, "Studio", dropped.clone());
            (note.title, note.body)
        };
        let done = Progress::Done;
        let mut one = dropped(1, 1, done);
        assert_eq!(say(&one), pair("1 file is in Down loads", "From Studio."));
        one.folders = 1;
        assert_eq!(say(&one), pair("1 folder is in Down loads", "From Studio."));
        let three = pair("3 files are in Down loads", "From Studio.");
        let mut all = dropped(3, 3, done);
        assert_eq!(say(&all), three);
        all.folders = 2;
        let mixed = pair("3 files and folders are in Down loads", "From Studio.");
        assert_eq!(say(&all), mixed);
        all.folders = 3;
        assert_eq!(
            say(&all),
            pair("3 folders are in Down loads", "From Studio.")
        );
        let mut some = dropped(3, 2, done);
        let rest = "From Studio. The rest did not come.";
        assert_eq!(say(&some), pair("Not all of the 3 files arrived", rest));
        some.error = Some(Reason::new("disk_full", "not enough free disk space"));
        let full = "From Studio. The disk here is full.";
        for done in [0, 2, 3] {
            some.done = done;
            assert_eq!(say(&some), pair("Not all of the 3 files arrived", full));
        }
        (some.files, some.done) = (1, 0);
        assert_eq!(say(&some), pair("1 file did not arrive", full));
        for (files, title, it) in [
            (1, "1 file did not arrive", "It"),
            (3, "Not all of the 3 files arrived", "They"),
        ] {
            let body = "could not be fetched. A firewall there may block it.";
            (some.files, some.error) = (files, Some(Reason::new("no_answer", "x")));
            assert_eq!(
                say(&some),
                pair(title, &format!("From Studio. {it} {body}"))
            );
        }
        some.files = 1;
        some.error = Some("os error 5".into());
        let strange = "From Studio. Something went wrong on the way.";
        assert_eq!(say(&some), pair("1 file did not arrive", strange));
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
    fn the_sender_says_it_too() {
        let say = |dropped: &Dropped| {
            let note = sent(1, "Studio", dropped);
            (note.title, note.body)
        };
        let pair = |title: &str, body: &str| (title.to_owned(), body.to_owned());
        let mut ours = dropped(1, 1, Progress::Done);
        assert_eq!(say(&ours), pair("1 file was sent", "To Studio."));
        ours.folders = 1;
        assert_eq!(say(&ours), pair("1 folder was sent", "To Studio."));
        ours.error = Some(Reason::new("broken_off", "x"));
        let gone = "To Studio. The connection broke off, or it was stopped there.";
        assert_eq!(say(&ours), pair("1 folder was not sent", gone));
        (ours.files, ours.folders) = (3, 0);
        assert_eq!(say(&ours), pair("Not all of the 3 files were sent", gone));
        for (files, title, it) in [
            (1, "1 file was not sent", "It was"),
            (3, "Not all of the 3 files were sent", "They were"),
        ] {
            let body = "not fetched. A firewall here may block it.";
            (ours.files, ours.error) = (files, Some(Reason::new("no_answer", "x")));
            assert_eq!(say(&ours), pair(title, &format!("To Studio. {it} {body}")));
        }
        ours.error = None;
        assert_eq!(say(&ours), pair("3 files were sent", "To Studio."));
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

    #[test]
    fn names_do_no_harm() {
        let name = |path: &str| name_of(Some(Path::new(path)));
        assert_eq!(
            name("/home/me/T\u{e9}l\u{e9}chargements"),
            "T\u{e9}l\u{e9}chargements"
        );
        assert_eq!(name("/a/R&D <b>\u{202e}x"), "R&D bx");
        for none in ["/", "/a/\u{202e}", ""] {
            assert_eq!(name(none), "the folder for received files", "{none:?}");
        }
    }
}
