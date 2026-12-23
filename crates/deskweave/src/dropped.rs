// SPDX-License-Identifier: GPL-3.0-only

//! The pop-up about files that are dragged over the edge: that they are coming, where they are, or why they
//! are not. It is made anew from what `kvm` and `files` know whenever the icon looks.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::app::AppState;
use crate::changes;
use crate::features::{self, Reason};
use crate::files::{Dropped, Progress};
use crate::icon::{Note, Stage};
use crate::kvm::news::{About, Coming};
use crate::packet::is_harmful;

/// After the button was let go: what is here in this time needs no word in between. GNOME shows each
/// change like something new.
const AT_ONCE: Duration = Duration::from_secs(1);

/// What there is to say now, and when to look again if nothing else happens.
pub fn note(app: &AppState) -> (Option<Note>, Option<Instant>) {
    let (Ok(kvm), Ok(files)) = (&app.kvm, &app.files) else {
        return (None, None);
    };
    let mut news = kvm.news.borrow_mut();
    let news = &mut *news;
    let number = news.number;
    let coming = match &mut news.about {
        None => return (None, None),
        Some(About::Stays(why)) => {
            let title = "The files were not sent".to_owned();
            return (Some(end(number, title, sentence(why), Vec::new())), None);
        }
        Some(About::Comes(coming)) => coming,
    };
    let registry = app.link_ctx.registry.borrow();
    let device = &coming.device;
    if !registry.allows(device, features::FILES_RECEIVE) {
        return (None, None);
    }
    let dropped = coming.let_go.map(|at| (at, files.dropped(device, at)));
    let progress = dropped.as_ref().map(|(at, dropped)| {
        let dropped = dropped.as_ref();
        (*at, dropped.map(|d| d.progress).map_err(|until| *until))
    });
    let (stage, again) = stage(progress, Instant::now());
    let dropped = dropped.and_then(|(_, dropped)| dropped.ok());
    let from = registry.shown_name(device).unwrap_or("?");
    let note = match (stage, &coming.folder, dropped) {
        (Some(Stage::End), _, Some(dropped)) => Some(ended(number, from, dropped)),
        (Some(stage), Some(folder), _) => Some(under_way(number, stage, from, coming, folder)),
        (Some(_), None, _) => {
            if !std::mem::replace(&mut news.asks, true) {
                let (files, news) = (Rc::clone(files), Rc::clone(&kvm.news));
                let changes = registry.changes.clone();
                tokio::task::spawn_local(async move {
                    let folder = files.receive_folder().await;
                    let mut news = news.borrow_mut();
                    news.asks = false;
                    // Maybe others by now, but they go to the same folder.
                    if let Some(About::Comes(coming)) = &mut news.about {
                        coming.folder = Some(name_of(folder.as_deref()));
                        changes.mark(changes::KVM);
                    }
                });
            }
            None
        }
        (None, ..) => None,
    };
    (note, again)
}

/// `None`: nothing comes any more, or it was stopped here.
///
/// `let_go`: when they were let go, and what `Files::dropped` says to that.
fn stage(
    let_go: Option<(Instant, Result<Progress, Option<Instant>>)>,
    now: Instant,
) -> (Option<Stage>, Option<Instant>) {
    let Some((let_go, progress)) = let_go else {
        return (Some(Stage::Held), None);
    };
    let until = match progress {
        Ok(Progress::Done | Progress::Failed) => return (Some(Stage::End), None),
        Ok(Progress::Cancelled) => return (None, None),
        Ok(Progress::Waiting | Progress::Running) => None,
        Err(until) => until,
    };
    if now < let_go + AT_ONCE {
        (Some(Stage::Held), Some(let_go + AT_ONCE))
    } else if until.is_none_or(|until| now < until) {
        (Some(Stage::OnTheWay), until)
    } else {
        (None, None)
    }
}

fn under_way(number: u64, stage: Stage, from: &str, coming: &Coming, folder: &str) -> Note {
    let them = if coming.files == 1 { "it" } else { "them" };
    Note {
        number,
        stage,
        title: format!("{} from {from}", count(coming.files, 0)),
        body: match stage {
            Stage::Held => format!("Let go to put {them} into {folder}."),
            _ => format!("On the way to {folder}."),
        },
        files: Vec::new(),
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
    let why = why(dropped.error.as_ref());
    end(number, title, format!("From {from}. {why}"), dropped.paths)
}

fn end(number: u64, title: String, body: String, files: Vec<PathBuf>) -> Note {
    Note {
        number,
        stage: Stage::End,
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
fn why(error: Option<&Reason>) -> String {
    let Some(error) = error else {
        return "The rest did not come.".to_owned();
    };
    let text = match error.why {
        Some("disk_full") => "The disk here is full.",
        Some("cannot_write") => "Nothing can be saved in the folder for received files.",
        Some("folder_too_big") => "The folder is too big.",
        Some("no_answer") => "They could not be fetched. A firewall there may block it.",
        Some("broken_off" | "timeout") => "The connection broke off, or it was stopped there.",
        Some("left_out") => "They were too many at once.",
        // Its own text is for the log, and for the window.
        _ => "Something went wrong on the way.",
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
            progress,
            error: None,
            files,
            done,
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
            let (stage, again) = stage(let_go, at(ms));
            // Each time to look again is still to come, or the icon would never rest.
            assert!(again.is_none_or(|again| again > at(ms)), "{ms}");
            (stage, again.map(|at| (at - begin).as_millis()))
        };
        // Somebody can hold the button for long.
        assert_eq!(state(None, 100_000), (Some(Held), None));
        let nothing = Some(Err(Some(10_000)));
        assert_eq!(state(nothing, 0), (Some(Held), Some(1000)));
        assert_eq!(state(nothing, 1000), (Some(OnTheWay), Some(10_000)));
        assert_eq!(state(nothing, 9999), (Some(OnTheWay), Some(10_000)));
        assert_eq!(state(nothing, 10_000), (None, None));
        // They are here, or behind something else.
        for waits in [Ok(Progress::Waiting), Ok(Progress::Running), Err(None)] {
            assert_eq!(state(Some(waits), 999), (Some(Held), Some(1000)));
            assert_eq!(state(Some(waits), 100_000), (Some(OnTheWay), None));
        }
        for progress in [Progress::Done, Progress::Failed] {
            assert_eq!(state(Some(Ok(progress)), 5), (Some(End), None));
        }
        assert_eq!(state(Some(Ok(Progress::Cancelled)), 5), (None, None));
    }

    #[test]
    fn the_words_are_right_for_one_and_for_many() {
        let coming = |files| Coming {
            device: String::new(),
            files,
            let_go: None,
            folder: None,
        };
        let say = |files, stage| {
            let note = under_way(1, stage, "Studio", &coming(files), "Bilder");
            (note.title, note.body)
        };
        let pair = |title: &str, body: &str| (title.to_owned(), body.to_owned());
        let one = pair("1 file from Studio", "Let go to put it into Bilder.");
        assert_eq!(say(1, Stage::Held), one);
        let many = pair("3 files from Studio", "Let go to put them into Bilder.");
        assert_eq!(say(3, Stage::Held), many);
        let way = pair("3 files from Studio", "On the way to Bilder.");
        assert_eq!(say(3, Stage::OnTheWay), way);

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
        some.error = Some("os error 5".into());
        let strange = "From Studio. Something went wrong on the way.";
        assert_eq!(say(&some), pair("1 file did not arrive", strange));
        let stays = sentence("with a <b>key\n\u{202e}</b> held, no file crosses");
        assert_eq!(stays, "With a bkey/b held, no file crosses.");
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
