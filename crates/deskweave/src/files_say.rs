// SPDX-License-Identifier: GPL-3.0-only

//! The pop-up that says how files ended: those that came, and those that did not get there. It says so while the app
//! is not in front, as that says it itself. Files that are dragged over the edge have a pop-up of their own
//! (`dropped.rs`), with the same words.

use std::path::Path;
use std::time::{Duration, Instant};

use crate::app::AppState;
use crate::arrivals::News;
use crate::devices::Registry;
use crate::features::Reason;
use crate::files::Dropped;
use crate::packet::is_harmful;

/// What nobody has said yet, or when that can be said: not before `from`, and when a device was quiet for a moment.
/// `away`: so long nobody hears that a computer went.
pub fn news(
    app: &AppState,
    registry: &Registry,
    away: Duration,
    from: Option<Instant>,
) -> Result<Option<News>, Instant> {
    let Ok(files) = &app.files else {
        return Ok(None);
    };
    if app.tray.is_in_front.get() && app.window.borrow().strong_count() > 0 {
        files.told(None);
        return Ok(None);
    }
    let waits = |_device: &str, _comes: bool| {
        // Its own pop-up may still find out that these are the ones.
        #[cfg(feature = "drag")]
        if let Ok(kvm) = &app.kvm {
            return kvm.news.borrow().waits(_device, _comes);
        }
        false
    };
    let Some((device, comes, files)) = files.untold(&waits, (away * 2 / 15, away), from)? else {
        return Ok(None);
    };
    let name = registry.shown_name(&device).unwrap_or("?");
    let (title, body) = match comes {
        true => ended(name, &files),
        false => sent(name, &files),
    };
    #[cfg(target_os = "linux")]
    let waits = files.error.as_ref().is_some_and(|e| e.why == Some("away")) && !comes;
    #[cfg(target_os = "linux")]
    let stays = files.error.is_some() || files.done < files.files;
    Ok(Some(News {
        number: 0,
        title,
        body,
        #[cfg(target_os = "linux")]
        files: Some(files.paths),
        #[cfg(target_os = "linux")]
        stays,
        #[cfg(target_os = "linux")]
        waits,
        #[cfg(target_os = "linux")]
        job: files.id,
        #[cfg(target_os = "linux")]
        opens: false,
        #[cfg(target_os = "linux")]
        device,
    }))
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
    let why = why(dropped.error.as_ref(), files);
    if done > 0 && done < files {
        let title = format!("{done} of {files} files arrived");
        // They may still come, if it is only slow there.
        let is_late = dropped
            .error
            .as_ref()
            .is_some_and(|e| matches!(e.why, Some("incomplete" | "away")));
        let not = match (is_late, files - done) {
            (false, _) => "did not",
            (true, 1) => "has not come",
            (true, _) => "have not come",
        };
        let body = format!("From {from}. {} {not}. {why}", files - done);
        return (title, body);
    }
    let title = match (files, done) {
        (1, _) | (_, 0) => none(files, &all, true),
        // More came than the sender had said.
        _ => format!("Not all of the {all} arrived"),
    };
    (title, format!("From {from}. {why}"))
}

/// Ours, on another device. Only what it has confirmed has arrived.
pub fn sent(to: &str, dropped: &Dropped) -> (String, String) {
    let all = count(dropped.files, dropped.folders);
    if dropped
        .error
        .as_ref()
        .is_some_and(|e| e.why == Some("away"))
    {
        let rest = dropped.files.saturating_sub(dropped.done);
        // Which of them are folders is known only of all or none.
        let folders = match dropped.folders {
            folders if folders == dropped.files => rest,
            0 => 0,
            _ => u64::from(rest > 1),
        };
        let wait = if rest == 1 { "waits" } else { "wait" };
        let title = format!("{} {wait} for {to}", count(rest, folders));
        return (title, format!("It goes on when {to} is back."));
    }
    let Some(error) = &dropped.error else {
        if dropped.is_confirmed {
            return (format!("{all} arrived"), format!("On {to}."));
        }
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
        Some("too_much_open") => "Too much is open on this computer. Try again in a moment.",
        Some("peer_refused") => "It does not take files from here.",
        Some("broken_off" | "not_taken") => BROKEN_OFF,
        Some("timeout") => "It took too long. Try again.",
        Some("unanswered") => "The connection broke off before the last answer.",
        Some("stopped_there") => "It was stopped there, or could not be saved.",
        Some("changed") => "A file has changed meanwhile.",
        Some("breaks_off") => "The connection breaks off again and again.",
        Some("stayed_away") => "It did not come back.",
        Some("is_folder") => "It does not take folders.",
        Some("too_many") => "There were too many at once.",
        Some("not_connected") => "It is not connected.",
        _ => WRONG,
    };
    let title = match dropped.files {
        // Nothing else is missing.
        files if dropped.unsure > 0 && files == dropped.done + dropped.unsure => {
            let of = if files == 1 { "" } else { "all " };
            return (
                format!("Not sure if {of}{all} arrived"),
                format!("To {to}. {why}"),
            );
        }
        files if files == 1 || dropped.done == 0 && dropped.unsure == 0 => none(files, &all, false),
        _ if dropped.is_confirmed && dropped.done > 0 => {
            format!("{} of {all} arrived", dropped.done)
        }
        _ => format!("Not all of the {all} were sent"),
    };
    let more = match (dropped.unsure, dropped.done) {
        (0, _) => "",
        (1, 0) => " One may be there.",
        (1, _) => " One more may be there.",
        _ => " Some may be there.",
    };
    (title, format!("To {to}. {why}{more}"))
}

/// The title when `all` of it did not get there.
pub fn none(files: u64, all: &str, comes: bool) -> String {
    match (files, comes) {
        (1, true) => format!("{all} did not arrive"),
        (_, true) => format!("The {all} did not arrive"),
        (1, false) => format!("{all} was not sent"),
        (_, false) => format!("The {all} were not sent"),
    }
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
        return WRONG.to_owned();
    };
    let text = match error.why {
        Some("disk_full") => "The disk here is full.",
        Some("cannot_write") => "Nothing can be saved in the folder for received files.",
        Some("folder_too_big") => "The folder is too big.",
        Some("no_answer") if files == 1 => {
            "It could not be fetched. A firewall there may block it."
        }
        Some("no_answer") => "They could not be fetched. A firewall there may block it.",
        Some("broken_off" | "timeout" | "incomplete") => BROKEN_OFF,
        Some("left_out") => "There were too many at once.",
        Some("away") if files == 1 => "It may still come.",
        Some("away") => "The rest may still come.",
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
            is_confirmed: false,
            unsure: 0,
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
        some.error = Some(Reason::new("incomplete", "x"));
        let rest =
            "From Studio. 1 has not come. The connection broke off, or it was stopped there.";
        assert_eq!(say(&some), pair("2 of 3 files arrived", rest));
        some.error = Some(Reason::new("disk_full", "not enough free disk space"));
        let full = "From Studio. The disk here is full.";
        for (done, title) in [
            (0, "The 3 files did not arrive"),
            (3, "Not all of the 3 files arrived"),
        ] {
            some.done = done;
            assert_eq!(say(&some), pair(title, full));
        }
        (some.files, some.done) = (1, 0);
        assert_eq!(say(&some), pair("1 file did not arrive", full));
        for (files, title, it) in [
            (1, "1 file did not arrive", "It"),
            (3, "The 3 files did not arrive", "They"),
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
    fn what_may_still_come_is_not_called_lost() {
        let mut some = dropped(5, 2, Progress::Failed);
        some.error = Some(Reason::new("away", "x"));
        let (title, body) = ended("Studio", &some);
        assert_eq!(title, "2 of 5 files arrived");
        assert_eq!(
            body,
            "From Studio. 3 have not come. The rest may still come."
        );
        let mut one = dropped(1, 0, Progress::Failed);
        one.error = Some(Reason::new("away", "x"));
        assert_eq!(ended("Studio", &one).1, "From Studio. It may still come.");
    }

    #[test]
    fn what_waits_for_its_computer_says_so() {
        let mut some = dropped(1, 0, Progress::Waiting);
        some.error = Some(Reason::new("away", "x"));
        let back = "It goes on when Desk is back.".to_owned();
        for (files, done, folders, title) in [
            (1, 0, 0, "1 file waits for Desk"),
            (1, 0, 1, "1 folder waits for Desk"),
            (5, 2, 0, "3 files wait for Desk"),
            (5, 4, 0, "1 file waits for Desk"),
            (5, 2, 5, "3 folders wait for Desk"),
            (5, 2, 1, "3 files and folders wait for Desk"),
        ] {
            (some.files, some.done, some.folders) = (files, done, folders);
            assert_eq!(sent("Desk", &some), (title.to_owned(), back.clone()));
        }
    }

    #[test]
    fn the_sender_says_it_too() {
        let say = |dropped: &Dropped| sent("Studio", dropped);
        let pair = |title: &str, body: &str| (title.to_owned(), body.to_owned());
        let mut ours = dropped(1, 1, Progress::Done);
        assert_eq!(say(&ours), pair("1 file was sent", "To Studio."));
        ours.folders = 1;
        assert_eq!(say(&ours), pair("1 folder was sent", "To Studio."));
        ours.is_confirmed = true;
        assert_eq!(say(&ours), pair("1 folder arrived", "On Studio."));
        let mut some = dropped(3, 2, Progress::Failed);
        (some.is_confirmed, some.error) = (true, Some("os error 5".into()));
        let strange = "To Studio. Something went wrong on the way.";
        assert_eq!(say(&some), pair("2 of 3 files arrived", strange));
        some.folders = 1;
        let title = "2 of 3 files and folders arrived";
        assert_eq!(say(&some), pair(title, strange));
        ours.is_confirmed = false;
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
        ours.is_confirmed = true;
        ours.error = Some(Reason::new("stayed_away", "x"));
        let some = "Not all of the 3 files were sent";
        // The last ones are of jobs that are told together.
        for (files, done, unsure, title, more) in [
            (1, 0, 1, "Not sure if 1 file arrived", ""),
            (3, 2, 1, "Not sure if all 3 files arrived", ""),
            (3, 1, 1, "1 of 3 files arrived", " One more may be there."),
            (3, 0, 1, some, " One may be there."),
            (3, 1, 2, "Not sure if all 3 files arrived", ""),
            (3, 0, 2, some, " Some may be there."),
        ] {
            (ours.files, ours.done, ours.unsure) = (files, done, unsure);
            let body = format!("To Studio. It did not come back.{more}");
            assert_eq!(say(&ours), pair(title, &body));
        }
        (ours.files, ours.is_confirmed, ours.unsure) = (3, false, 0);
        // Nothing of it went: it was refused.
        ours.done = 0;
        for (why, body) in [
            ("is_folder", "It does not take folders."),
            ("too_many", "There were too many at once."),
            ("not_connected", "It is not connected."),
            ("timeout", "It took too long. Try again."),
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
