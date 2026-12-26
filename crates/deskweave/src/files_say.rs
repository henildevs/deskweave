// SPDX-License-Identifier: GPL-3.0-only

//! The pop-up that says how files ended: those that came, and those that did not get there. It says so while the app
//! is not in front, as that says it itself. Files that are dragged over the edge have a pop-up of their own
//! (`dropped.rs`), with the same words.

use std::path::Path;

use crate::app::AppState;
use crate::arrivals::News;
use crate::devices::Registry;
use crate::features::Reason;
use crate::files::Dropped;
use crate::packet::is_harmful;

/// What nobody has said yet. `None`: nothing. `takes`: it is shown now.
pub fn news(app: &AppState, registry: &Registry, takes: bool) -> Option<News> {
    let files = app.files.as_ref().ok()?;
    if app.tray.is_in_front.get() && app.window.borrow().strong_count() > 0 {
        files.told(None);
        return None;
    }
    let waits = |_device: &str, _comes: bool| {
        // Its own pop-up may still find out that these are the ones.
        #[cfg(feature = "drag")]
        if let Ok(kvm) = &app.kvm {
            return kvm.news.borrow().waits(_device, _comes);
        }
        false
    };
    let (device, comes, files) = files.untold(&waits, takes)?;
    let name = registry.shown_name(&device).unwrap_or("?");
    let (title, body) = match comes {
        true => ended(name, &files),
        false => sent(name, &files),
    };
    Some(News {
        number: 0,
        title,
        body,
        files: Some(files.paths),
    })
}

/// How it ended: the title and the text.
pub fn ended(from: &str, dropped: &Dropped) -> (String, String) {
    let (files, done) = (dropped.files, dropped.done);
    let all = count(files, dropped.folders);
    if done >= files && dropped.error.is_none() {
        let folder = dropped.paths.last().and_then(|path| path.parent());
        let are = if files == 1 { "is" } else { "are" };
        let title = format!("{all} {are} in {}", name_of(folder));
        return (title, format!("From {from}."));
    }
    // After a file that fails, the others go on in a transfer of their own: nobody knows yet how many come.
    let title = match files {
        1 => format!("{all} did not arrive"),
        _ => format!("Not all of the {all} arrived"),
    };
    let why = why(dropped.error.as_ref(), files);
    (title, format!("From {from}. {why}"))
}

/// Ours, on another computer.
pub fn sent(to: &str, dropped: &Dropped) -> (String, String) {
    let all = count(dropped.files, dropped.folders);
    let Some(error) = &dropped.error else {
        let was = if dropped.files == 1 { "was" } else { "were" };
        return (format!("{all} {was} sent"), format!("To {to}."));
    };
    let why = match error.why {
        Some("cannot_read") => "A file here cannot be read.",
        Some("no_answer") if dropped.files == 1 => {
            "It was not fetched. A firewall here may block it."
        }
        Some("no_answer") => "They were not fetched. A firewall here may block it.",
        Some("folder_too_big") => "The folder is too big.",
        Some("peer_refused") => "It does not take files from here.",
        Some("broken_off" | "not_taken" | "timeout") => BROKEN_OFF,
        Some("is_folder") => "It does not take folders.",
        Some("too_many") => "There were too many at once.",
        Some("not_connected") => "It is not connected.",
        _ => WRONG,
    };
    let title = match dropped.files {
        1 => format!("{all} was not sent"),
        _ if dropped.done == 0 => format!("The {all} were not sent"),
        _ => format!("Not all of the {all} were sent"),
    };
    (title, format!("To {to}. {why}"))
}

pub const BROKEN_OFF: &str = "The connection broke off, or it was stopped there.";
pub const WRONG: &str = "Something went wrong on the way.";

pub fn count(files: u64, folders: u64) -> String {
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

/// Some desktops read markup in a pop-up.
pub fn harmless(text: &str) -> String {
    let good = text
        .chars()
        .filter(|&c| !is_harmful(c) && !['<', '>'].contains(&c));
    good.take(200).collect()
}

/// The last part of the path, as a file manager shows it.
pub fn name_of(folder: Option<&Path>) -> String {
    let name = folder.and_then(Path::file_name);
    let name = name.map(|name| harmless(&name.to_string_lossy()));
    let name = name.filter(|name| !name.trim().is_empty());
    name.unwrap_or_else(|| "the folder for received files".to_owned())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::files::Progress;
    use std::path::PathBuf;

    pub fn dropped(files: u64, done: u64, progress: Progress) -> Dropped {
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
    fn who_gets_them_hears_how_it_ended() {
        let say = |dropped: &Dropped| ended("Studio", dropped);
        let pair = |title: &str, body: &str| (title.to_owned(), body.to_owned());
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
    }

    #[test]
    fn the_sender_says_it_too() {
        let say = |dropped: &Dropped| sent("Studio", dropped);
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
        // Nothing of it went: it was refused.
        ours.done = 0;
        for (why, body) in [
            ("is_folder", "It does not take folders."),
            ("too_many", "There were too many at once."),
            ("not_connected", "It is not connected."),
        ] {
            ours.error = Some(Reason::new(why, "x"));
            let body = format!("To Studio. {body}");
            assert_eq!(say(&ours), pair("The 3 files were not sent", &body));
        }
        ours.error = None;
        assert_eq!(say(&ours), pair("3 files were sent", "To Studio."));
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
