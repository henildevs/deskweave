// SPDX-License-Identifier: GPL-3.0-only
//! Files that are chosen and sent, and what the app says of files that did not arrive.
use super::*;

/// Not in the window: the disk may sleep.
pub(super) fn sized(paths: Vec<PathBuf>) -> Vec<Chosen> {
    let sized = |path: PathBuf| {
        let size = match path.metadata() {
            Ok(meta) if meta.is_dir() => None,
            meta => Some(meta.map_or(0, |meta| meta.len())),
        };
        (path, size)
    };
    paths.into_iter().map(sized).collect()
}

/// Asks for files, or for one folder.
fn ask_for(
    title: &'static str,
    folder: bool,
    then: impl FnOnce(&mut Desk, Vec<Chosen>) + Send + 'static,
) {
    chooser::choose(title, folder, move |chosen| {
        let chosen = chosen.map(sized);
        in_window(move |desk| match chosen {
            Ok(chosen) => then(desk, chosen),
            Err(_) => desk.say(w::NO_CHOOSER.into()),
        });
    });
}

/// Files as they are shown: name and size. `folders`: the bytes of those that are counted, in their order.
pub(super) fn named(files: &[Chosen], folders: &Value) -> Vec<(String, Option<u64>)> {
    let mut folders = folders.as_array().into_iter().flatten();
    let file = |(path, size): &Chosen| {
        let size = size.or_else(|| folders.next()?.as_u64());
        (w::file(&file_name(path)), size)
    };
    files.iter().map(file).collect()
}

fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

impl Desk {
    /// Says how the transfers of this window ended.
    pub(super) fn sending(&mut self) {
        for sent in std::mem::take(&mut self.sent) {
            let number = sent.number.as_ref();
            let transfer = number.and_then(|number| answers::transfer_of(&self.all, number));
            let transfer = transfer.cloned().unwrap_or_default();
            let it = answers::other(&self.all, &sent.to).name;
            match transfer["state"].as_str() {
                // Not over something that went wrong.
                Some("done") if self.bar.is_none() => {
                    let skipped = transfer["skipped"].as_u64().unwrap_or(0);
                    let time = if skipped > 0 { WARNED } else { SAID };
                    let arrived = transfer["confirmed"] == true;
                    self.say_for(w::sent_to(&it, arrived, skipped), Some(time));
                }
                Some("done") => {}
                // Also for who has stopped it here: it may have gone to the wrong computer.
                Some("cancelled") if transfer["why"] == "unanswered" => {
                    self.say_for(w::STOPPED_LATE.into(), Some(WARNED));
                }
                Some("cancelled") if sent.stopped => {}
                Some("cancelled") => self.say(w::STOPPED.into()),
                Some("failed") => {
                    let [why, said] = ["why", "error"].map(|key| answers::text(&transfer[key]));
                    self.explain_files(&why, &said);
                }
                _ => {
                    self.sent.push(sent);
                    continue;
                }
            }
            if transfer["state"] != "done" {
                self.sent.extend(sent.rest(&transfer));
            }
        }
    }

    pub(super) fn choose(
        &mut self,
        title: &'static str,
        folder: bool,
        then: impl FnOnce(&mut Desk, Vec<Chosen>) + Send + 'static,
    ) {
        #[cfg(test)]
        if self.app.upgrade().is_none() {
            return self.chooses.push((title, Box::new(then)));
        }
        ask_for(title, folder, then);
    }

    /// Like `explain`, for files that were sent.
    fn explain_files(&mut self, why: &str, said: &str) {
        // `'photos/secret': Permission denied`. In a folder it can be anything.
        let name = said
            .strip_prefix('\'')
            .and_then(|said| said.rsplit_once("': ")); // Windows' own words can have a `'`, too
        match (why, name) {
            ("cannot_read", Some((name, _))) => {
                let text = w::why(why).map_or("", |why| why.1);
                self.say_for(format!("{}. {text}", w::cannot_read(name)), Some(WARNED));
            }
            ("no_answer", _) => self.explain("not_fetched", said),
            _ => self.explain(why, said),
        }
    }

    /// Another device can cause this at any time. So it takes no place away from something that went
    /// wrong, and is not said again while it would still stand there.
    // ponytail: then it is lost; a queue if somebody misses it.
    pub(super) fn not_got(&mut self, failed: Value) {
        let [from, why, said] = ["device", "why", "error"].map(|key| answers::text(&failed[key]));
        let last = self.failed.get(&from);
        let is_wrong = self.bar.is_some() && self.said.is_none_or(|said| said.1 != SAID);
        // A device that was just forgotten has "Undo" there.
        let is_forgotten = self.hidden.contains(&from);
        if is_wrong || is_forgotten || last.is_some_and(|at| at.elapsed() < WARNED) {
            return;
        }
        // After one that failed, the others go on in a transfer of their own.
        let is_active = |t: &Value| {
            ["waiting", "running"]
                .iter()
                .any(|state| t["state"] == *state)
        };
        let more = answers::list(&self.all["files"]["transfers"])
            .any(|t| t["direction"] == "in" && t["device"] == failed["device"] && is_active(t));
        let [done, files] = ["filesDone", "files"].map(|key| failed[key].as_u64());
        let is_over = why == "incomplete"
            || super::entry(&self.all, &from)["connected"] != true
            || done
                .zip(files)
                .is_some_and(|(done, files)| done + 1 >= files);
        let may_come = failed["restMayCome"] == true;
        let known = done.zip(files).filter(|_| is_over && !more && !may_come);
        let mut text = w::not_all_from(&answers::other(&self.all, &from).name, known);
        if may_come {
            text = format!("{text} {}", w::MAY_COME);
        } else if !["broken_off", "incomplete"].contains(&&*why) {
            let why = if why == "no_answer" { "not_got" } else { &why };
            let problem = answers::explain(why, &said);
            text = format!("{text} {}. {}", problem.title, problem.text);
        }
        self.failed.insert(from, Instant::now());
        self.say_for(text.trim_end().into(), Some(WARNED));
        if let Some(bar) = self.bar.as_mut().filter(|_| may_come) {
            bar.press = answers::press(w::STOP, Act::Stop, &failed["id"].to_string());
        }
    }

    /// `again`: the rest of an earlier transfer, and whether it is `unsure`. It stays if it cannot be sent this time
    /// either, and the doubt with it.
    pub(super) fn send(&mut self, id: String, files: Vec<Chosen>, again: Option<bool>) {
        if files.is_empty() {
            return;
        }
        // JSON has only text, so a name that is none cannot be sent.
        let paths: Option<Vec<_>> = files.iter().map(|f| f.0.to_str()).collect();
        let Some(paths) = paths else {
            return self.explain("cannot_read", "");
        };
        let steps = vec![("send", json!({ "id": id, "paths": paths }))];
        // Something new for it: the old rest is no longer offered.
        self.sent
            .retain(|sent| sent.number.is_some() || sent.to != id);
        let mut sent = Sent {
            number: None,
            to: id,
            files,
            stopped: false,
            unsure: again == Some(true),
        };
        self.press(steps, move |desk, said| {
            match said.into_iter().next() {
                Some(Ok(answer)) => {
                    sent.number = Some(answer["transfer"].clone());
                    desk.sent.push(sent);
                }
                Some(Err(no)) => {
                    desk.explain_files(&no.why, &no.text);
                    if again.is_some() {
                        desk.sent.push(sent);
                    }
                }
                None => {}
            }
            // A small file may have arrived already.
            desk.sending();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::*;

    #[test]
    fn files_go_to_whom_they_were_chosen_for() {
        let mut desk = beside();
        desk.act(Act::Send, "");
        desk.open = Open::Device("c".into());
        desk.chooses.remove(0).1(&mut desk, vec![("/a".into(), Some(1))]);
        let to_b = json!({ "id": "b", "paths": ["/a"] });
        assert_eq!(desk.tried, [("send", to_b)]);
    }

    #[test]
    fn a_transfer_says_how_it_goes_and_how_it_ended() {
        let mut desk = beside();
        let go = |desk: &mut Desk, state: &str, done: u64| {
            let transfer = json!({ "id": 7, "direction": "out", "device": "b", "kind": "file",
                "state": state, "name": "a", "files": 1, "filesDone": 0, "bytes": 1 << 30,
                "bytesDone": done, "why": "peer_refused", "error": "" });
            let files = json!({ "transfers": [transfer] });
            desk.hears("files", files);
            desk.known().sending.map(|sending| sending.how)
        };
        let sent = |number: u64, stopped| Sent {
            number: Some(json!(number)),
            to: "b".into(),
            files: vec![("/x/a".into(), Some(1 << 30))],
            stopped,
            unsure: false,
        };
        desk.sent = vec![sent(7, false)];
        assert_eq!(go(&mut desk, "waiting", 0).as_deref(), Some(w::IS_WAITING));
        assert!(desk.speed.is_none(), "it stood in the queue");
        assert_eq!(go(&mut desk, "running", 0).as_deref(), Some(w::IS_MOVING));
        desk.speed.as_mut().expect("seen").1 -= Duration::from_secs(2);
        assert_eq!(go(&mut desk, "running", 0).as_deref(), Some(w::IS_MOVING));
        assert_eq!(
            go(&mut desk, "running", 1 << 29).as_deref(),
            Some("2 seconds left")
        );
        let unknown = json!({ "transfers": [{ "id": 7, "direction": "in", "device": "b",
            "kind": "file", "state": "running", "name": "a", "bytes": null, "bytesDone": 1 << 30 }] });
        desk.hears("files", unknown);
        let how = desk.known().sending.expect("it runs").how;
        assert_eq!(how, w::IS_MOVING, "nobody knows how much comes");
        for (state, text) in [
            ("done", w::sent_to("laptop", false, 0)),
            ("cancelled", w::STOPPED.into()),
        ] {
            desk.sent = vec![sent(7, false)];
            go(&mut desk, state, 1 << 30);
            assert_eq!(desk.bar.take().expect("it says so").text, text);
            go(&mut desk, state, 1 << 30);
            assert!(desk.bar.is_none(), "only once");
        }
        desk.sent = vec![sent(7, true)];
        go(&mut desk, "cancelled", 0);
        assert!(desk.bar.is_none(), "whoever stops it knows that");
        // But not that it was too late: it may have gone to the wrong computer.
        for stopped_here in [true, false] {
            desk.sent = vec![sent(7, stopped_here)];
            let late = json!({ "id": 7, "state": "cancelled", "why": "unanswered", "filesDone": 0,
                    "unsure": true });
            desk.hears("files", json!({ "transfers": [late] }));
            assert_eq!(desk.bar.take().expect("it says so").text, w::STOPPED_LATE);
            assert_eq!(desk.known().rest[0].how, w::may_be_missing(1));
        }
        // The end of one does not hide what went wrong with another.
        desk.sent = vec![sent(6, false), sent(7, false)];
        let failed = json!({ "id": 6, "state": "failed", "why": "peer_refused" });
        let done = json!({ "id": 7, "state": "done" });
        let files = json!({ "transfers": [done, failed] });
        desk.hears("files", files);
        let bar = desk.bar.expect("it says so").text;
        assert!(bar.starts_with("It was refused there"));
        assert_eq!(desk.sent.len(), 1, "it can be sent again");
    }

    #[test]
    fn what_has_just_come_stands_where_its_progress_was() {
        let mut desk = beside();
        let mut other = desk.first().clone();
        other["id"] = json!("c");
        desk.add(other);
        on_the_clock(desk);
        let transfer = |id: u64, from: &str, way: &str, kind: &str, state: &str| {
            json!({ "id": id, "direction": way, "device": from, "kind": kind, "files": 2,
                "state": state, "name": "a", "received": [{ "path": format!("/x/{id}") }] })
        };
        let file = |id, from, state| transfer(id, from, "in", "file", state);
        let hear = |all: &[&Value]| {
            let files = json!({ "transfers": all });
            with(|desk| desk.hears("files", files));
        };
        // What has just come, and the list below.
        let page = |of: &str| {
            let known = ask(Desk::known);
            let part = view(&known, &Open::Device(of.into())).right;
            [part.arrived, part.received].map(|lines| {
                let names = lines.iter().map(|line| line.name.to_string());
                names.collect::<Vec<_>>().join(" ")
            })
        };
        let first = file(1, "b", "done");
        // From another one, with a name that comes again, and moved away since.
        let mut same = file(7, "c", "done");
        same["received"] = file(2, "b", "done")["received"].clone();
        hear(&[&same, &first]);
        assert_eq!(page("b"), ["", "1"], "not new");
        hear(&[&file(2, "b", "running"), &same, &first]);
        assert_eq!(page("b"), ["", "2 1"], "it is on its way");
        // Of the next ones the first is here already, and that one stays below.
        let second = file(2, "b", "done");
        for state in ["running", "failed"] {
            hear(&[&file(3, "b", state), &second, &same, &first]);
            assert_eq!(page("b"), ["2", "3 1"], "{state}");
            assert_eq!(page("c"), ["", "2"], "it is from another one");
        }
        let sent = transfer(4, "b", "out", "file", "done");
        let mut text = transfer(5, "b", "in", "text", "done");
        text["received"] = json!([]);
        for no_file in [&sent, &text] {
            hear(&[no_file, &second, &first]);
            assert_eq!(page("b"), ["2", "1"], "{no_file}");
        }
        after(6);
        let next = file(6, "c", "done");
        hear(&[&next, &second, &first]);
        assert_eq!(
            [page("b"), page("c")],
            [["2", "1"], ["6", ""]],
            "each its own"
        );
        after(6);
        assert_eq!(page("b"), ["", "2 1"]);
        assert_eq!(
            page("c"),
            ["6", ""],
            "only the time of the one before is over"
        );
        after(5);
        assert_eq!(page("c"), ["", "6"]);
        with(|desk| desk.all["files"] = Value::Null);
        hear(&[&first]);
        assert_eq!(page("b"), ["", "1"], "after a new start");
    }

    #[test]
    fn the_map_says_what_has_just_come() {
        let mut desk = beside();
        desk.open = Open::Map;
        on_the_clock(desk);
        let file = |id: u64, state: &str, files: u64, folder: bool| {
            json!({ "id": id, "direction": "in", "device": "b", "kind": "file", "files": files,
                "filesDone": files, "state": state, "name": "a",
                "received": [{ "path": format!("/x/{id}"), "isFolder": folder }] })
        };
        let hear = |all: &[&Value]| {
            let files = json!({ "transfers": all });
            with(|desk| desk.hears("files", files));
            let view = view(&ask(Desk::known), &Open::Map);
            let mut all = view.devices.iter().chain(&view.shelf);
            let it = all.find(|d| d.id == "b").expect("shown");
            (it.moving, it.line.to_string())
        };
        let says = |text: &str| (false, text.to_owned());
        let old = file(1, "done", 9, false);
        assert_eq!(hear(&[&old]), says(w::CONNECTED), "not new");
        assert!(hear(&[&file(2, "running", 3, false), &old]).0);
        let three = file(2, "done", 3, false);
        assert_eq!(hear(&[&three, &old]), says("3 files arrived"));
        // Two more jobs in one answer, and only then the time begins again.
        after(6);
        let [four, five] = [4, 5].map(|id| file(id, "done", 1, false));
        assert_eq!(hear(&[&five, &four, &three, &old]), says("5 files arrived"));
        after(6);
        assert_eq!(hear(&[&five, &four, &three]), says("5 files arrived"));
        after(5);
        assert_eq!(hear(&[&five, &four, &three]), says(w::CONNECTED));
        assert_eq!(hear(&[&file(6, "done", 1, true)]), says("1 folder arrived"));
        assert_eq!(hear(&[&file(7, "done", 1, false)]), says("2 arrived"));
        // One that failed is no success.
        after(11);
        assert_eq!(hear(&[&file(8, "failed", 2, false)]), says(w::CONNECTED));
        assert_eq!(w::arrived(2, 2), "2 folders arrived");
    }

    /// From the button to its end, with what is in it.
    #[test]
    fn a_folder_is_sent_and_a_broken_one_is_offered_again() {
        let mut desk = beside_with_files();
        let page = |desk: &Desk| view(&desk.known(), &Open::Device("b".into())).right;
        let press = |part: &deskweave_ui::state::Part| part.said.send_folder.act;
        assert_eq!(press(&page(&desk)), Act::None, "it cannot take one");
        desk.first()["takesFolders"] = json!(true);
        assert_eq!(press(&page(&desk)), Act::SendFolder);
        desk.open = Open::Device("b".into());
        desk.act(Act::SendFolder, "");
        let (title, then) = desk.chooses.remove(0);
        assert_eq!(title, w::SEND_FOLDER);
        then(&mut desk, vec![("/x/Photos".into(), None)]);
        assert_eq!(
            desk.tried,
            [("send", json!({ "id": "b", "paths": ["/x/Photos"] }))]
        );
        answer(&mut desk, Ok(json!({ "transfer": 7 })));

        let mut transfer = json!({ "id": 7, "direction": "out", "device": "b", "kind": "file",
            "state": "running", "name": "Photos", "files": 1, "filesDone": 0, "bytes": null,
            "bytesDone": 0, "folders": [], "saving": false, "skipped": 0 });
        let hear = |desk: &mut Desk, transfer: &Value| {
            let files = json!({ "transfers": [transfer] });
            desk.hears("files", files);
            let sending = desk.known().sending?;
            Some((sending.how, sending.files[0].1, sending.part))
        };
        let is = |how: &str, size, part| Some((how.to_owned(), size, part));
        let mut two = transfer.clone();
        (two["files"], two["filesDone"]) = (json!(2), json!(1));
        hear(&mut desk, &two);
        assert_eq!(desk.known().sending.expect("it runs").done, 1);
        assert_eq!(hear(&mut desk, &transfer), is(w::IS_COUNTING, None, 0.0));
        transfer["bytes"] = json!(4000);
        transfer["folders"] = json!([4000]);
        assert_eq!(
            hear(&mut desk, &transfer),
            is(w::IS_MOVING, Some(4000), 0.0)
        );
        // All of it is on the way. No time is left, and still it is not there.
        desk.speed.as_mut().expect("seen").1 -= Duration::from_secs(2);
        transfer["bytesDone"] = json!(4000);
        transfer["saving"] = json!(true);
        assert_eq!(
            hear(&mut desk, &transfer),
            is(w::IS_SAVING, Some(4000), 1.0)
        );

        // Without a byte the files count.
        let mut empty = transfer.clone();
        (empty["bytes"], empty["bytesDone"], empty["folders"]) = (json!(0), json!(0), json!([0]));
        (empty["files"], empty["filesDone"]) = (json!(4), json!(3));
        assert_eq!(hear(&mut desk, &empty).expect("sending").2, 0.75);

        // It breaks: all of it is offered again, and nobody knows its size by then.
        transfer["state"] = json!("failed");
        transfer["why"] = json!("cannot_read");
        transfer["error"] = json!("'Photos/2026/secret': Permission denied");
        transfer["folders"] = json!([]);
        hear(&mut desk, &transfer);
        let bar = desk.bar.take().expect("it says so").text;
        assert!(bar.starts_with("Photos/2026/secret cannot"), "{bar}");
        let part = page(&desk);
        assert_eq!(part.said.stop.act, Act::Rest);
        assert_eq!((&*part.files[0].name, &*part.files[0].size), ("Photos", ""));
        desk.tried.clear();
        desk.act(Act::Rest, "");
        assert_eq!(desk.tried[0].1["paths"], json!(["/x/Photos"]));
        answer(&mut desk, Ok(json!({ "transfer": 8 })));
        let done = json!({ "id": 8, "state": "done", "skipped": 3, "confirmed": true });
        hear(&mut desk, &done);
        let (bar, time) = (
            desk.bar.expect("it says so").text,
            desk.said.expect("time").1,
        );
        assert_eq!(bar, w::sent_to("laptop", true, 3));
        assert_eq!(time, WARNED, "there is more to read");
    }

    #[test]
    fn a_folder_has_no_size_until_it_is_counted() {
        let tmp = std::env::temp_dir().join(format!("deskweave-sized-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).expect("created");
        std::fs::write(tmp.join("a"), "hello").expect("written");
        let all = sized(vec![tmp.join("a"), tmp.clone(), tmp.join("b")]);
        std::fs::remove_file(tmp.join("a")).expect("removed");
        std::fs::remove_dir(&tmp).expect("removed");
        let sizes: Vec<_> = all.iter().map(|file| file.1).collect();
        assert_eq!(sizes, [Some(5), None, Some(0)]);
        // Each folder gets its own, also behind a file.
        let files = ["/a", "/x", "/b", "/y"].map(PathBuf::from);
        let files: Vec<_> = files
            .into_iter()
            .zip([Some(5), None, Some(6), None])
            .collect();
        let sizes = |folders| {
            named(&files, &folders)
                .into_iter()
                .map(|f| f.1)
                .collect::<Vec<_>>()
        };
        assert_eq!(sizes(json!([4000])), [Some(5), Some(4000), Some(6), None]);
        assert_eq!(sizes(json!([1, 2])), [Some(5), Some(1), Some(6), Some(2)]);
    }

    #[test]
    fn files_that_come_in_do_not_fail_without_a_word() {
        for (first, words) in [
            ("disk_full", "The disk is full"),
            // Of the daemon it is the same word as for an address.
            ("no_answer", "The files could not be fetched"),
        ] {
            let mut desk = beside();
            let mut go = |state: &str, why: &str| {
                let transfer = json!({ "id": 7, "direction": "in", "device": "b", "kind": "file",
                "state": state, "why": why, "error": "" });
                let files = json!({ "transfers": [transfer] });
                desk.hears("files", files);
                desk.bar.take().map(|bar| bar.text.to_string())
            };
            assert!(go("running", "").is_none() && go("cancelled", "").is_none());
            assert!(go("running", "").is_none());
            let says = go("failed", first).expect("it says so");
            assert!(says.contains("laptop") && says.contains(words), "{says}");
            // It may be a device that wants to be a nuisance.
            for _ in 0..2 {
                assert!(go("failed", "disk_full").is_none() && go("running", "").is_none());
            }
        }
    }

    #[test]
    fn what_may_still_come_can_be_stopped() {
        let mut desk = beside();
        desk.hears("files", json!({ "transfers": [] }));
        let transfer = json!({ "id": 7, "direction": "in", "device": "b", "kind": "file", "state": "failed",
            "why": "broken_off", "error": "", "files": 5, "filesDone": 4, "restMayCome": true });
        desk.hears("files", json!({ "transfers": [transfer] }));
        let bar = desk.bar.clone().expect("it says so");
        let says = bar.text.replace(['\u{2068}', '\u{2069}'], "");
        let all = "Not everything from the laptop has arrived. The rest may still come.";
        assert_eq!((&*says, &*bar.press.text), (all, w::STOP));
        desk.act(bar.press.act, &bar.press.of);
        assert_eq!(desk.tried, [("files", json!({ "cancel": 7 }))]);
        assert!(desk.bar.is_none());
    }

    /// A number is said only when no more can come.
    #[test]
    fn it_says_how_many_are_here_when_the_sender_stopped() {
        for (why, connected, done, more, begins) in [
            (
                "incomplete",
                true,
                2,
                None,
                "2 of 5 files from the laptop arrived, 3 did not.",
            ),
            (
                "incomplete",
                true,
                0,
                None,
                "5 files from the laptop did not arrive.",
            ),
            (
                "broken_off",
                false,
                2,
                None,
                "2 of 5 files from the laptop arrived, 3 did not.",
            ),
            (
                "disk_full",
                true,
                4,
                None,
                "4 of 5 files from the laptop arrived, 1 did not.",
            ),
            (
                "disk_full",
                true,
                2,
                None,
                "Not everything from the laptop has arrived.",
            ),
            (
                "disk_full",
                true,
                4,
                Some("running"),
                "Not everything from the laptop has arrived.",
            ),
        ] {
            let mut desk = beside();
            desk.first()["connected"] = json!(connected);
            desk.hears("files", json!({ "transfers": [] }));
            let transfer = |id, state: &str| {
                json!({ "id": id, "direction": "in", "device": "b", "kind": "file", "state": state,
                    "why": why, "error": "", "files": 5, "filesDone": done })
            };
            let rest = more.map(|state| transfer(8, state));
            let all: Vec<_> = rest.into_iter().chain([transfer(7, "failed")]).collect();
            desk.hears("files", json!({ "transfers": all }));
            let says = desk.bar.take().expect("it says so").text;
            let says = says.replace(['\u{2068}', '\u{2069}'], "");
            assert!(says.starts_with(begins), "{why} {connected}: {says}");
        }
    }

    #[test]
    fn files_that_fail_at_once_do_not_fail_without_a_word() {
        let failed = |id: u64| {
            json!({ "id": id, "direction": "in", "device": "b", "kind": "file",
                "state": "failed", "why": "disk_full" })
        };
        let hear = |desk: &mut Desk, ids: &[u64]| {
            let transfers: Vec<_> = ids.iter().map(|id| failed(*id)).collect();
            let files = json!({ "transfers": transfers });
            desk.hears("files", files);
            desk.bar.take().is_some()
        };
        let mut desk = beside();
        assert!(!hear(&mut desk, &[7]), "it was so before the window opened");
        assert!(hear(&mut desk, &[8, 7]), "it never was seen on its way");
        desk.failed.clear();
        assert!(!hear(&mut desk, &[8, 7]), "only once");
        // What went well gives way, what went wrong does not.
        desk.say(w::DONE_BUT.into());
        assert!(hear(&mut desk, &[9]));
        for (wrong, number) in [("disk_full", 10), ("not_saved", 11)] {
            desk.failed.clear();
            desk.explain(wrong, "");
            hear(&mut desk, &[number]);
            assert!(desk.failed.is_empty(), "{wrong}");
        }
        desk.hidden.push("b".into());
        assert!(!hear(&mut desk, &[12]), "\"Undo\" stands there");
        let mut desk = beside();
        assert!(!hear(&mut desk, &[]) && hear(&mut desk, &[1]), "the first");
    }

    #[test]
    fn a_stop_that_comes_too_late_is_no_mistake() {
        for (why, says) in [("not_found", false), ("silent", true)] {
            let mut desk = beside();
            desk.all["files"] = json!({ "transfers": [
                { "id": 7, "direction": "out", "state": "running", "kind": "file" }
            ] });
            desk.act(Act::Stop, "");
            answer(&mut desk, no(why));
            assert_eq!(desk.bar.is_some(), says);
        }
    }

    #[test]
    fn what_went_wrong_with_files() {
        for (why, said, text) in [
            (
                "cannot_read",
                "'b c.txt': No such file",
                "b c.txt cannot be read. Is it ",
            ),
            (
                "cannot_read",
                "'Asha's photos/secret': Permission denied",
                "Asha's photos/secret cannot be read. Is it ",
            ),
            (
                "is_folder",
                "'photos' is a folder, and Phone cannot take folders",
                "This device cannot take folders. Choose the files in it.",
            ),
            (
                "cannot_read",
                "'a.txt': Le chemin d'accès est introuvable.",
                "a.txt cannot be read. Is it ",
            ),
            ("cannot_read", "something", "A file cannot be read. Is it "),
            (
                "no_answer",
                "",
                "The files were not fetched. A firewall on this computer ",
            ),
            (
                "peer_refused",
                "",
                "It was refused there. Allow it there too.",
            ),
            (
                "left_out",
                "3 left out",
                "Some files were left out. 3 left out",
            ),
            ("policy_locked", "", "Your administrator turned this off."),
        ] {
            let mut desk = desk(Step::Open, asks(""));
            desk.explain_files(why, said);
            let bar = desk.bar.expect("it says so").text;
            assert!(bar.starts_with(text), "{bar}");
        }
    }

    #[test]
    fn the_rest_can_be_sent_once() {
        for (ending, unsure) in [
            ("cancelled", false),
            ("cancelled", true),
            ("failed", false),
            ("failed", true),
            ("the daemon is gone", true),
        ] {
            let mut desk = beside_with_files();
            desk.open = Open::Device("b".into());
            desk.sent = vec![Sent {
                number: Some(json!(7)),
                to: "b".into(),
                files: ["/x/a", "/x/b", "/x/c"]
                    .map(|path| (path.into(), Some(5)))
                    .into(),
                stopped: false,
                unsure: false,
            }];
            let line = match unsure {
                true => w::may_be_missing(2),
                false => w::not_sent(2),
            };
            let is_gone = ending == "the daemon is gone";
            let state = if is_gone { "running" } else { ending };
            let files = json!({ "transfers": [
                { "id": 7, "state": state, "why": "x", "filesDone": 1, "unsure": unsure && !is_gone }
            ] });
            desk.hears("files", files);
            if is_gone {
                // What was known last can be old. To lose the service once more leaves the doubt as it is.
                desk.lose(Away::Stopped);
                desk.lose(Away::Starting);
                desk.away = None;
            }
            let part = seen(&desk);
            assert_eq!(part.files.len(), 2);
            assert_eq!(part.said.running, line);
            for _ in 0..2 {
                desk.act(part.said.stop.act, &part.said.stop.of);
            }
            let rest = json!({ "id": "b", "paths": ["/x/b", "/x/c"] });
            assert_eq!(desk.tried, [("send", rest)]);
        }
    }

    /// The file in doubt goes again, and only when it is there the doubt is over.
    #[test]
    fn a_doubt_outlives_the_next_try() {
        let failed = |id: u64, done: u64, unsure: bool| {
            json!({ "id": id, "state": "failed", "why": "no_answer", "filesDone": done,
                "unsure": unsure })
        };
        for (said, line) in [
            (Err("not_connected"), w::may_be_missing(2)),
            (Ok(failed(8, 0, false)), w::may_be_missing(2)),
            (Ok(failed(8, 1, false)), w::not_sent(1)),
            (Ok(failed(8, 1, true)), w::may_be_missing(1)),
        ] {
            let mut desk = beside_with_files();
            desk.open = Open::Device("b".into());
            let files = ["/x/a", "/x/b"].map(|path| (path.into(), Some(5)));
            desk.sent = vec![Sent {
                number: Some(json!(7)),
                to: "b".into(),
                files: files.into(),
                stopped: false,
                unsure: false,
            }];
            let first = failed(7, 0, true);
            desk.hears("files", json!({ "transfers": [first] }));
            assert_eq!(seen(&desk).said.running, w::may_be_missing(2));
            desk.act(Act::Rest, "");
            match said {
                Err(why) => answer(&mut desk, no(why)),
                Ok(second) => {
                    answer(&mut desk, Ok(json!({ "transfer": 8 })));
                    desk.hears("files", json!({ "transfers": [second, first] }));
                }
            }
            assert_eq!(seen(&desk).said.running, line);
            // It has ended, so that the service goes says nothing new of it.
            desk.lose(Away::Stopped);
            assert_eq!(desk.known().rest[0].how, line);
        }
    }
}
