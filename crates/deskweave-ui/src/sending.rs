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
            Err(why) if why == chooser::SILENT => desk.say(w::SILENT_DESKTOP.into()),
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

pub(super) fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

impl Desk {
    /// Says how the transfers of this window ended.
    pub(super) fn sending(&mut self) {
        for sent in std::mem::take(&mut self.sent) {
            let number = sent.number.as_ref();
            let transfer = number.and_then(|number| answers::transfer_of(&self.all, number));
            let Some(transfer) = transfer.filter(|t| !answers::moves(t)).cloned() else {
                self.sent.push(sent);
                continue;
            };
            let rest = sent.rest(&transfer);
            // Not over something that went wrong. All else is said on the map and on its page.
            if rest.skipped > 0 && rest.is_done() && self.bar.is_none() {
                let it = answers::other(&self.all, &rest.to).name;
                self.say_for(w::sent_to(&it, rest.is_there, rest.skipped), Some(WARNED));
            }
            self.sent.push(rest);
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
        self.say_for(why_files(why, said), Some(WARNED));
    }

    pub(super) fn send(&mut self, to: String, files: Vec<Chosen>) {
        self.send_these(Sent::new(to, files), false);
    }

    /// `again`: it is the rest of an earlier transfer. It stays if it cannot be sent this time either.
    pub(super) fn send_these(&mut self, mut sent: Sent, again: bool) {
        if sent.files.is_empty() {
            return;
        }
        // JSON has only text, so a name that is none cannot be sent.
        let paths: Option<Vec<_>> = sent.files.iter().map(|f| f.0.to_str()).collect();
        let Some(paths) = paths else {
            return self.explain("cannot_read", "");
        };
        let steps = vec![("send", json!({ "id": sent.to, "paths": paths }))];
        self.press(steps, move |desk, said| {
            match said.into_iter().next() {
                Some(Ok(answer)) => {
                    if again {
                        // It is not new. What else ended early is offered after it.
                        let others = desk.sent.iter_mut();
                        let others = others.filter(|it| it.to == sent.to && !it.passes());
                        others.for_each(|it| it.ended = it.ended.map(|_| Instant::now()));
                    }
                    sent.number = Some(answer["transfer"].clone());
                    // It is ours, also if it is over already.
                    desk.last = desk.last.max(answer["transfer"].as_u64());
                    desk.sent.push(sent);
                }
                Some(Err(no)) => {
                    desk.explain_files(&no.why, &no.text);
                    if again {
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
        let sent = |number: u64| Sent {
            number: Some(json!(number)),
            ..Sent::new("b".into(), vec![("/x/a".into(), Some(1 << 30))])
        };
        desk.sent = vec![sent(7)];
        assert_eq!(go(&mut desk, "waiting", 0), None, "nothing moves");
        assert!(desk.speed.is_none(), "it stood in the queue");
        assert_eq!(go(&mut desk, "running", 0).as_deref(), Some(w::IS_MOVING));
        desk.speed.as_mut().expect("seen").1 -= Duration::from_secs(2);
        assert_eq!(go(&mut desk, "running", 0).as_deref(), Some(w::IS_MOVING));
        assert_eq!(
            go(&mut desk, "running", 1 << 29).as_deref(),
            Some("1 file, 2 sec left")
        );
        // A phone sends files only.
        let coming = json!({ "transfers": [{ "id": 7, "direction": "in", "device": "b",
            "kind": "file", "state": "running", "name": "a", "files": 1, "filesDone": 0,
            "bytes": 1 << 30, "bytesDone": 1 << 29 }] });
        desk.sent.clear();
        for (kind, line) in [("laptop", "2 sec left"), ("phone", "1 file, 2 sec left")] {
            desk.first()["type"] = json!(kind);
            desk.hears("files", coming.clone());
            assert_eq!(desk.known().sending.expect("it runs").how, line);
        }
        let unknown = json!({ "transfers": [{ "id": 7, "direction": "in", "device": "b",
            "kind": "file", "state": "running", "name": "a", "bytes": null, "bytesDone": 1 << 30 }] });
        desk.hears("files", unknown);
        let how = desk.known().sending.expect("it runs").how;
        assert_eq!(how, w::IS_MOVING, "nobody knows how much comes");
        desk.sent = vec![sent(7)];
        go(&mut desk, "done", 1 << 30);
        assert_eq!(desk.known().early[0].lines[1], "1 file sent");
        assert!(desk.bar.is_none());
        // The end of one hides what went wrong with another only for its moment.
        desk.sent = vec![sent(6), sent(7)];
        let failed = json!({ "id": 6, "state": "failed", "why": "peer_refused" });
        let done = json!({ "id": 7, "state": "done" });
        let files = json!({ "transfers": [done, failed] });
        desk.hears("files", files);
        desk.sent.retain(|sent| !sent.passes());
        let early = &desk.known().early[0];
        assert!(early.why.starts_with("It was refused there"));
        assert_eq!(early.lines[0], w::NOT_FINISHED);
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
                let files = lines.iter().filter(|line| line.press.act != Act::None);
                let names = files.map(|line| line.name.to_string());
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
    fn files_that_take_a_moment_are_shown() {
        on_the_clock(beside());
        let hear = |id: u64, state: &str| {
            let it = json!({ "id": id, "direction": "out", "device": "b", "kind": "file",
                "files": 1, "filesDone": 0, "state": state, "name": "a" });
            with(|desk| desk.hears("files", json!({ "transfers": [it] })));
        };
        let is_shown = || {
            let view = view(&ask(Desk::known), &Open::Map);
            !view.devices[0].sign.is_empty()
        };
        hear(1, "running");
        assert!(!is_shown(), "it can be over in a moment");
        // Nothing more is heard of it, and still it is drawn.
        let before = ask(|desk| desk.draws);
        assert_eq!(ask(|desk| desk.calm_asked), 0, "not yet");
        i_slint_backend_testing::mock_elapsed_time(SHOWS * 2);
        assert_eq!(ask(|desk| desk.draws), before + 1);
        assert_eq!(ask(|desk| desk.calm_asked), 1, "whether it may move");
        with(|desk| desk.loads = desk.loads.map(|since| since - SHOWS));
        assert!(is_shown());
        hear(2, "running");
        assert!(is_shown(), "the next one follows at once");
        hear(2, "done");
        hear(3, "running");
        assert!(!is_shown(), "a new one");
        hear(3, "done");
        i_slint_backend_testing::mock_elapsed_time(SHOWS * 2);
        assert_eq!(ask(|desk| desk.calm_asked), 1, "nothing was shown");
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
            with(|desk| {
                desk.hears("files", files);
                desk.loads = desk.loads.map(|since| since - SHOWS);
            });
            let view = view(&ask(Desk::known), &Open::Map);
            let mut all = view.devices.iter().chain(&view.shelf);
            let it = all.find(|d| d.id == "b").expect("shown");
            let here = view.devices[0].line.replace(['\u{2068}', '\u{2069}'], "");
            assert!(it.sign == "send" || it.line == w::CONNECTED);
            (it.sign == "send", here)
        };
        let says = |text: &str| (false, text.to_owned());
        let old = file(1, "done", 9, false);
        assert_eq!(hear(&[&old]), says(""), "not new");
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
        assert_eq!(hear(&[&five, &four, &three]), says(""));
        assert_eq!(hear(&[&file(6, "done", 1, true)]), says("1 folder in x"));
        assert_eq!(hear(&[&file(7, "done", 1, false)]), says("2 in x"));
        // One that failed is no success.
        after(11);
        assert_eq!(hear(&[&file(8, "failed", 2, false)]), says(""));
        assert_eq!(w::arrived(2, 2, true), "2 folders arrived");
    }

    /// The folder is the one of the files, not that of the settings.
    #[test]
    fn what_has_come_is_said_on_this_computer() {
        let mut desk = beside();
        let mut other = desk.first().clone();
        other["id"] = json!("c");
        desk.add(other);
        desk.open = Open::Map;
        let file = |id: u64, from: &str, paths: &[&str]| {
            let all: Vec<_> = (paths.iter())
                .map(|path| json!({ "path": path, "isFolder": false }))
                .collect();
            json!({ "id": id, "direction": "in", "device": from, "kind": "file", "state": "done",
                "files": all.len(), "filesDone": all.len(), "name": "a", "received": all })
        };
        let hear = |desk: &mut Desk, all: &[&Value]| {
            desk.hears("files", json!({ "transfers": all }));
            let view = view(&desk.known(), &Open::Map);
            let line = |id: &str| {
                let mut all = view.devices.iter().chain(&view.shelf);
                let it = all.find(|d| d.id == id).expect("shown");
                it.line.replace(['\u{2068}', '\u{2069}'], "")
            };
            let here = &view.devices[0];
            let show = (&*here.press.text, here.press.of.to_string());
            assert_eq!(show.0 == w::SHOW, here.there && here.news && !here.pointer);
            (line(""), show.1, line("b"), line("c"))
        };
        hear(&mut desk, &[]);
        let is = |here: &str, path: &str, b: &str, c: &str| {
            (here.to_owned(), path.to_owned(), b.to_owned(), c.to_owned())
        };
        let quiet = w::CONNECTED;
        let one = file(1, "b", &["/x/In/1", "/x/In/2"]);
        let said = hear(&mut desk, &[&one]);
        assert_eq!(said, is("2 files in In", "/x/In/1", quiet, quiet));
        // Two senders: the newest here, the other one below itself.
        let two = file(2, "c", &["/x/In/3"]);
        let said = hear(&mut desk, &[&two, &one]);
        assert_eq!(
            said,
            is("1 file in In", "/x/In/3", "2 files arrived", quiet)
        );
        // More from the same, and not all lie in one folder.
        let three = file(3, "c", &["/x/Out/4"]);
        let said = hear(&mut desk, &[&three, &two, &one]);
        let all = "2 files arrived";
        assert_eq!(said, is(all, "/x/Out/4", all, quiet));
        desk.came.clear();
        let apart = file(4, "b", &["/x/In/5", "/x/Out/6"]);
        let said = hear(&mut desk, &[&apart, &three, &two, &one]);
        assert_eq!(said, is(all, "/x/In/5", quiet, quiet));
        // Only folders have the sign of one.
        for (id, folders, line, sign) in [
            (5, [true, false], "2 in In", "files"),
            (6, [true, true], "2 folders in In", "folder"),
        ] {
            desk.came.clear();
            let mut lot = file(id, "b", &["/x/In/7", "/x/In/8"]);
            for (at, is_folder) in folders.into_iter().enumerate() {
                lot["received"][at]["isFolder"] = json!(is_folder);
            }
            assert_eq!(hear(&mut desk, &[&lot]).0, line);
            let here = view(&desk.known(), &Open::Map).devices.remove(0);
            assert_eq!(here.sign, sign, "{line}");
        }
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
        assert!(desk.bar.is_none(), "its page says it");
        let part = page(&desk);
        let why = &part.arrived[0].text;
        assert!(
            why.starts_with("Photos/2026/secret could not be read"),
            "{why}"
        );
        assert_eq!(part.said.stop.act, Act::Rest);
        assert_eq!((&*part.files[0].name, &*part.files[0].size), ("Photos", ""));
        desk.tried.clear();
        looked_at(&mut desk);
        desk.act(Act::Rest, &part.said.stop.of);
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
    fn a_stop_that_comes_too_late_is_no_mistake() {
        for (why, says) in [("not_found", false), ("silent", true)] {
            let mut desk = beside();
            desk.all["files"] = json!({ "transfers": [
                { "id": 7, "direction": "out", "state": "running", "kind": "file" }
            ] });
            desk.act(Act::Stop, "7");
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
                "b c.txt could not be read. Is it ",
            ),
            (
                "cannot_read",
                "'Asha's photos/secret': Permission denied",
                "Asha's photos/secret could not be read. Is it ",
            ),
            (
                "is_folder",
                "'photos' is a folder, and Phone cannot take folders",
                "This device cannot take folders. Choose the files in it.",
            ),
            (
                "cannot_read",
                "'a.txt': Le chemin d'accès est introuvable.",
                "a.txt could not be read. Is it ",
            ),
            (
                "cannot_read",
                "something",
                "A file could not be read. Is it ",
            ),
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
            ("failed", false),
            ("failed", true),
            ("the daemon is gone", true),
        ] {
            let mut desk = beside_with_files();
            desk.open = Open::Device("b".into());
            let files = ["/x/a", "/x/b", "/x/c"].map(|path| (path.into(), Some(5)));
            desk.sent = vec![Sent {
                number: Some(json!(7)),
                ..Sent::new("b".into(), files.into())
            }];
            let line = match unsure {
                true => w::in_doubt(1, 3, false).into(),
                false => w::so_far(1, 3, true),
            };
            let is_gone = ending == "the daemon is gone";
            let state = if is_gone { "running" } else { ending };
            let files = json!({ "transfers": [
                { "id": 7, "state": state, "why": "x", "filesDone": 1, "unsure": unsure && !is_gone,
                    "confirmed": true }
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
            looked_at(&mut desk);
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
                "unsure": unsure, "confirmed": true })
        };
        for (said, line) in [
            (Err("not_connected"), w::in_doubt(0, 2, false).into()),
            (Ok(failed(8, 0, false)), w::in_doubt(0, 2, false).into()),
            (Ok(failed(8, 1, false)), w::so_far(1, 2, true)),
            (Ok(failed(8, 1, true)), w::in_doubt(1, 2, false).into()),
        ] {
            let mut desk = beside_with_files();
            desk.open = Open::Device("b".into());
            let files = ["/x/a", "/x/b"].map(|path| (path.into(), Some(5)));
            desk.sent = vec![Sent {
                number: Some(json!(7)),
                ..Sent::new("b".into(), files.into())
            }];
            let first = failed(7, 0, true);
            desk.hears("files", json!({ "transfers": [first] }));
            assert_eq!(seen(&desk).said.running, w::in_doubt(0, 2, false));
            looked_at(&mut desk);
            desk.act(Act::Rest, "b");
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
            assert!(desk.known().early.is_empty(), "nobody knows who is there");
            desk.away = None;
            assert_eq!(seen(&desk).said.running, line);
        }
    }
}
