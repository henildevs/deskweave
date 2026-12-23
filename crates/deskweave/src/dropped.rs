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
/// So long after the button was let go, and after the pointer has left, the files can still begin to come.
const LATE: Duration = Duration::from_secs(10);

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
            return (Some(end(number, title, sentence(why), &[])), None);
        }
        Some(About::Comes(coming)) => coming,
    };
    let registry = app.link_ctx.registry.borrow();
    let device = &coming.device;
    if !registry.allows(device, features::FILES_RECEIVE) {
        return (None, None);
    }
    let dropped = coming.let_go.and_then(|begin| {
        let last = coming.left.map(|left| left + LATE);
        files.dropped(device, begin, last, coming.transfer)
    });
    if let Some(dropped) = &dropped {
        coming.transfer = Some(dropped.transfer);
    }
    let (stage, again) = stage(coming.let_go, dropped.as_ref(), Instant::now());
    let from = registry.shown_name(device).unwrap_or("?");
    let note = match (stage, &coming.folder, dropped) {
        (Some(Stage::End), _, Some(dropped)) => Some(ended(number, from, &dropped)),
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
fn stage(
    let_go: Option<Instant>,
    dropped: Option<&Dropped>,
    now: Instant,
) -> (Option<Stage>, Option<Instant>) {
    let Some(let_go) = let_go else {
        return (Some(Stage::Held), None);
    };
    match dropped.map(|d| d.progress) {
        Some(Progress::Done | Progress::Failed) => return (Some(Stage::End), None),
        Some(Progress::Cancelled) => return (None, None),
        Some(Progress::Waiting | Progress::Running) | None => {}
    }
    if now < let_go + AT_ONCE {
        (Some(Stage::Held), Some(let_go + AT_ONCE))
    } else if dropped.is_some() {
        (Some(Stage::OnTheWay), None)
    } else if now < let_go + LATE {
        (Some(Stage::OnTheWay), Some(let_go + LATE))
    } else {
        (None, None)
    }
}

fn under_way(number: u64, stage: Stage, from: &str, coming: &Coming, folder: &str) -> Note {
    let them = if coming.files == 1 { "it" } else { "them" };
    Note {
        number,
        stage,
        title: format!("{} from {from}", count(coming.files, false)),
        body: match stage {
            Stage::Held => format!("Let go to put {them} into {folder}."),
            _ => format!("On the way to {folder}."),
        },
        files: Vec::new(),
    }
}

fn ended(number: u64, from: &str, dropped: &Dropped) -> Note {
    let (files, done) = (dropped.files, dropped.done);
    let all = count(files, dropped.has_folder);
    if done >= files && dropped.error.is_none() {
        let folder = dropped.paths.last().and_then(|path| path.parent());
        let are = if files == 1 { "is" } else { "are" };
        let title = format!("{all} {are} in {}", name_of(folder));
        return end(number, title, format!("From {from}."), &dropped.paths);
    }
    let title = match done {
        0 => format!("{all} did not arrive"),
        _ => format!("Only {done} of {all} arrived"),
    };
    let why = why(dropped.error.as_ref());
    end(number, title, format!("From {from}. {why}"), &dropped.paths)
}

fn end(number: u64, title: String, body: String, paths: &[PathBuf]) -> Note {
    Note {
        number,
        stage: Stage::End,
        title,
        body,
        files: paths.iter().map(|path| uri(path)).collect(),
    }
}

fn count(files: u64, has_folder: bool) -> String {
    match (files, has_folder) {
        (1, false) => "1 file".to_owned(),
        (1, true) => "1 folder".to_owned(),
        (n, false) => format!("{n} files"),
        (n, true) => format!("{n} files and folders"),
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

fn uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut uri = "file://".to_owned();
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            uri.push(char::from(b));
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dropped(files: u64, done: u64, progress: Progress) -> Dropped {
        let path = |n: u64| PathBuf::from(format!("/home/me/Down loads/{n}"));
        Dropped {
            transfer: 1,
            progress,
            error: None,
            files,
            done,
            paths: (0..done).map(path).collect(),
            has_folder: false,
        }
    }

    #[test]
    fn no_word_stays_when_nothing_comes() {
        use Stage::{End, Held, OnTheWay};
        let begin = Instant::now();
        let at = |ms| begin + Duration::from_millis(ms);
        let state = |let_go: bool, progress: Option<Progress>, ms| {
            let dropped = progress.map(|progress| dropped(1, 0, progress));
            let (stage, again) = stage(let_go.then_some(begin), dropped.as_ref(), at(ms));
            // Each time to look again is still to come, or the icon would never rest.
            assert!(again.is_none_or(|again| again > at(ms)), "{ms}");
            (stage, again.map(|at| (at - begin).as_millis()))
        };
        // Somebody can hold the button for long.
        assert_eq!(state(false, None, 100_000), (Some(Held), None));
        assert_eq!(state(true, None, 0), (Some(Held), Some(1000)));
        assert_eq!(state(true, None, 1000), (Some(OnTheWay), Some(10_000)));
        assert_eq!(state(true, None, 9999), (Some(OnTheWay), Some(10_000)));
        assert_eq!(state(true, None, 10_000), (None, None));
        for progress in [Progress::Waiting, Progress::Running] {
            let progress = Some(progress);
            assert_eq!(state(true, progress, 999), (Some(Held), Some(1000)));
            assert_eq!(state(true, progress, 100_000), (Some(OnTheWay), None));
        }
        for progress in [Progress::Done, Progress::Failed] {
            assert_eq!(state(true, Some(progress), 5), (Some(End), None));
        }
        assert_eq!(state(true, Some(Progress::Cancelled), 5), (None, None));
    }

    #[test]
    fn the_words_are_right_for_one_and_for_many() {
        let coming = |files| Coming {
            device: String::new(),
            files,
            let_go: None,
            left: None,
            folder: None,
            transfer: None,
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
            let note = ended(1, "Studio", dropped);
            (note.title, note.body)
        };
        let done = Progress::Done;
        let mut one = dropped(1, 1, done);
        assert_eq!(say(&one), pair("1 file is in Down loads", "From Studio."));
        one.has_folder = true;
        assert_eq!(say(&one), pair("1 folder is in Down loads", "From Studio."));
        let three = pair("3 files are in Down loads", "From Studio.");
        assert_eq!(say(&dropped(3, 3, done)), three);
        let mut some = dropped(3, 2, done);
        let rest = "From Studio. The rest did not come.";
        assert_eq!(say(&some), pair("Only 2 of 3 files arrived", rest));
        some.error = Some(Reason::new("disk_full", "not enough free disk space"));
        let full = "From Studio. The disk here is full.";
        assert_eq!(say(&some), pair("Only 2 of 3 files arrived", full));
        (some.files, some.done) = (1, 0);
        assert_eq!(say(&some), pair("1 file did not arrive", full));
        some.error = Some("os error 5".into());
        let strange = "From Studio. Something went wrong on the way.";
        assert_eq!(say(&some), pair("1 file did not arrive", strange));
        let stays = sentence("with a <b>key\n\u{202e}</b> held, no file crosses");
        assert_eq!(stays, "With a bkey/b held, no file crosses.");
    }

    #[test]
    fn names_and_addresses_do_no_harm() {
        let name = |path: &str| name_of(Some(Path::new(path)));
        assert_eq!(
            name("/home/me/T\u{e9}l\u{e9}chargements"),
            "T\u{e9}l\u{e9}chargements"
        );
        assert_eq!(name("/a/R&D <b>\u{202e}x"), "R&D bx");
        for none in ["/", "/a/\u{202e}", ""] {
            assert_eq!(name(none), "the folder for received files", "{none:?}");
        }
        let ended = ended(1, "Studio", &dropped(1, 1, Progress::Done));
        assert_eq!(ended.files, ["file:///home/me/Down%20loads/0"]);
        let strange = uri(Path::new("/a/\u{e4}#?%.txt"));
        assert_eq!(strange, "file:///a/%C3%A4%23%3F%25.txt");
    }
}
