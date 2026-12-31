// SPDX-License-Identifier: GPL-3.0-only
//! Files that do not move: they wait for a device, or it ended before all were there.
use super::*;

/// A transfer that is taken at once does not say before that it waits.
pub(super) const AT_ONCE: Duration = Duration::from_secs(1);

/// What this app sends, or has seen on its way.
pub(super) struct Sent {
    /// Of the transfer. `None`: it ended early.
    pub number: Option<Value>,
    pub to: String,
    /// Those that are not there yet. Empty: something else has sent them, so nobody here knows where they lie.
    pub files: Vec<Chosen>,
    /// So many are there, also from earlier tries, of so many.
    pub done: u64,
    pub all: u64,
    /// The other one has said that they are there.
    pub is_there: bool,
    /// Nobody knows whether the first of `files` arrived, also from an earlier try.
    pub unsure: bool,
    /// Somebody here has ended it, and when.
    pub stopped: Option<Instant>,
    /// Why it ended, as the daemon said it.
    pub why: [String; 2],
}

impl Sent {
    pub fn new(to: String, files: Vec<Chosen>) -> Self {
        Self {
            number: None,
            to,
            all: files.len() as u64,
            files,
            done: 0,
            is_there: true,
            unsure: false,
            stopped: None,
            why: Default::default(),
        }
    }

    /// What did not arrive, when the transfer has ended early.
    pub fn rest(mut self, transfer: &Value) -> Option<Self> {
        let there = transfer["filesDone"].as_u64().unwrap_or(0);
        self.files.drain(..(there as usize).min(self.files.len()));
        self.done += there;
        if there > 0 {
            self.is_there &= transfer["confirmed"] == true;
        }
        self.number = None;
        self.unsure = transfer["unsure"] == true || self.unsure && there == 0;
        self.stopped = (transfer["state"] == "cancelled").then(Instant::now);
        self.why = ["why", "error"].map(|key| answers::text(&transfer[key]));
        (self.done < self.all).then_some(self)
    }
}

/// The transfers of files with one device, the newest first.
fn files<'a>(all: &'a Value, way: &'a str, id: &'a str) -> impl Iterator<Item = &'a Value> {
    let is_it = move |t: &&Value| t["direction"] == way && t["device"] == id && t["kind"] == "file";
    answers::list(&all["files"]["transfers"]).filter(is_it)
}

/// It waits, and is not just about to begin.
fn waits(t: &Value) -> bool {
    t["state"] == "waiting" && !may_begin(t)
}
/// It has been there for less than a moment, and its device is here.
pub(super) fn may_begin(t: &Value) -> bool {
    let now = UNIX_EPOCH.elapsed().unwrap_or_default().as_millis() as u64;
    let since = now.saturating_sub(t["at"].as_u64().unwrap_or(0));
    t["state"] == "waiting" && t["why"] != "away" && since < AT_ONCE.as_millis() as u64
}

impl Desk {
    /// Below the devices, and on their pages.
    pub(super) fn early(&self, devices: &[Device]) -> Vec<Early> {
        if self.away.is_some() {
            return Vec::new();
        }
        let early = devices.iter().filter_map(|device| {
            self.waits_for(device)
                .or_else(|| self.not_sent(device))
                .or_else(|| self.not_got(device))
        });
        early.collect()
    }

    /// All that waits for this device is one, and one press stops it.
    fn waits_for(&self, device: &Device) -> Option<Early> {
        let mut early = Early::default();
        let (mut count, mut folders, mut name, mut numbers) = (0, 0, String::new(), Vec::new());
        // The oldest goes first.
        let jobs: Vec<_> = files(&self.all, "out", &device.id)
            .filter(|t| waits(t))
            .collect();
        for t in jobs.into_iter().rev() {
            let [files, done] = ["files", "filesDone"].map(|key| t[key].as_u64().unwrap_or(0));
            let left = files.saturating_sub(done);
            count += left;
            numbers.push(t["id"].to_string());
            let number = Some(&t["id"]);
            if let Some(sent) = self
                .sent
                .iter()
                .find(|s| s.number.as_ref() == number && !s.files.is_empty())
            {
                let rest = &sent.files[(done as usize).min(sent.files.len())..];
                folders += rest.iter().filter(|file| file.1.is_none()).count() as u64;
                name = rest
                    .first()
                    .map(|file| file_name(&file.0))
                    .unwrap_or_default();
                let all = named(&sent.files, &t["folders"]);
                early.files.extend(all.into_iter().skip(done as usize));
            } else {
                // Of one that this app did not begin, only the sums are known.
                // The last of several can be anything.
                if files == 1 || left > 1 {
                    let is_counted = !t["bytes"].is_null();
                    folders += answers::list(&t["folders"])
                        .count()
                        .max(usize::from(!is_counted)) as u64;
                }
                name = answers::text(&t["name"]);
                early
                    .files
                    .push((w::one_of(&name, done + 1, files), t["bytes"].as_u64()));
            }
        }
        if numbers.is_empty() {
            return None;
        }
        early.is_folder = count == 1 && folders > 0;
        if !device.here {
            (early.lines[0], early.why) = (w::DISCONNECTED.into(), w::GOES_ON.into());
        }
        early.lines[1] = w::waiting(&name, count, folders);
        early.press = Press {
            main: false,
            ..answers::press(w::STOP, Act::Stop, &numbers.join(" "))
        };
        early.of.clone_from(&device.id);
        Some(early)
    }

    /// What has ended early and is told now: what was just stopped, then what can be sent again, the newest first.
    pub(super) fn ended(&self, to: &str) -> Option<usize> {
        let ended = self.sent.iter().enumerate();
        let ended = ended.filter(|(_, sent)| sent.number.is_none() && sent.to == to);
        let last = ended.max_by_key(|(_, sent)| (sent.stopped, !sent.files.is_empty()));
        last.map(|(at, _)| at)
    }

    fn not_sent(&self, device: &Device) -> Option<Early> {
        let sent = &self.sent[self.ended(&device.id)?];
        let again = match sent.done {
            _ if sent.unsure => w::SEND_AGAIN,
            0 => w::SEND_AGAIN,
            _ => w::SEND_REST,
        };
        let stopped = sent.stopped.is_some();
        let can_be_sent = !stopped && !sent.files.is_empty() && device.gets();
        let press = answers::press(again, Act::Rest, &device.id);
        let first = match device.here {
            _ if stopped => w::STOPPED,
            true => w::NOT_FINISHED,
            false => w::DISCONNECTED,
        };
        let how = match sent.unsure {
            true => w::in_doubt(sent.done, sent.all, stopped).into(),
            false => w::so_far(sent.done, sent.all, sent.is_there),
        };
        Some(Early {
            of: device.id.clone(),
            lines: [first.into(), how],
            is_over: first != w::DISCONNECTED,
            is_folder: matches!(sent.files[..], [(_, None)]),
            why: match stopped {
                true => String::new(),
                false => why_files(&sent.why[0], &sent.why[1]),
            },
            files: named(&sent.files, &Value::Null),
            press: match can_be_sent {
                true => Press {
                    main: false,
                    ..press
                },
                false => Press::default(),
            },
        })
    }

    /// Of files that come from there, as long as nothing newer does.
    fn not_got(&self, device: &Device) -> Option<Early> {
        let mut jobs = files(&self.all, "in", &device.id).peekable();
        let ended = |t: &Value| t["state"] == "failed" || t["state"] == "done";
        let count = |t: &Value| ["files", "filesDone"].map(|key| t[key].as_u64().unwrap_or(0));
        let newest = jobs.next().filter(|t| ended(t))?;
        let ([mut files, mut done], mut failed) = (count(newest), newest);
        // For people it is one job, also if its rest came in a transfer of its own.
        while let Some(before) = jobs.next_if(|t| t["state"] == "failed") {
            let [all, there] = count(before);
            let is_one = files + there == all
                || files + there + 1 == all && self.broken.contains(&(before["id"].clone(), true));
            if !is_one {
                break;
            }
            (files, done) = (all, done + there);
            if failed["state"] == "done" {
                failed = before;
            }
        }
        let may_come = newest["restMayCome"] == true;
        let is_seen = self.broken.iter().any(|(id, _)| *id == failed["id"]);
        if failed["state"] == "done" || done >= files || !(may_come || is_seen) {
            return None;
        }
        let so_far = w::so_far(done, files, true);
        let (lines, why) = match (may_come, device.here) {
            (true, true) => (
                [String::new(), w::may_come(files - done)],
                format!("{so_far}."),
            ),
            (true, false) => ([w::DISCONNECTED.into(), so_far], w::MAY_COME.into()),
            (false, _) => {
                let [why, said] = ["why", "error"].map(|key| answers::text(&failed[key]));
                let why = match &*why {
                    "no_answer" => "not_got",
                    "broken_off" => "incomplete",
                    why => why,
                };
                ([w::NOT_FINISHED.into(), so_far], explained(why, &said))
            }
        };
        Some(Early {
            of: device.id.clone(),
            lines,
            is_over: !may_come,
            why,
            ..Early::default()
        })
    }

    /// Of transfers that something else has begun, too, the end is told. Not before the answer to a press is here: it
    /// has the number of the one that this app has begun.
    pub(super) fn sees_all(&mut self) {
        for t in answers::list(&self.all["files"]["transfers"]) {
            let is_new = self
                .sent
                .iter()
                .all(|sent| sent.number.as_ref() != Some(&t["id"]));
            if is_new && t["direction"] == "out" && t["kind"] == "file" && answers::moves(t) {
                self.sent.push(Sent {
                    number: Some(t["id"].clone()),
                    all: t["files"].as_u64().unwrap_or(1),
                    ..Sent::new(answers::text(&t["device"]), Vec::new())
                });
            }
        }
    }

    /// `old`: what had failed before. The numbers of what has failed since, and whether others go on behind it.
    pub(super) fn sees_broken(&mut self, old: &[Value]) {
        for t in answers::list(&self.all["files"]["transfers"]) {
            if t["direction"] == "in" && t["state"] == "failed" && !old.contains(&t["id"]) {
                let id = answers::text(&t["device"]);
                let goes_on = files(&self.all, "in", &id)
                    .next()
                    .is_some_and(answers::moves);
                self.broken.push((t["id"].clone(), goes_on));
            }
        }
    }
}

/// Why it went wrong, as one text.
pub(super) fn explained(why: &str, said: &str) -> String {
    let problem = answers::explain(why, said);
    let text = format!("{}. {}", problem.title, problem.text);
    text.trim_end().into()
}

/// The same for files that were sent.
pub(super) fn why_files(why: &str, said: &str) -> String {
    // `'photos/secret': Permission denied`. In a folder it can be anything.
    let name = said
        .strip_prefix('\'')
        .and_then(|said| said.rsplit_once("': ")); // Windows' own words can have a `'`, too
    match (why, name) {
        ("cannot_read", Some((name, _))) => {
            let text = w::why(why).map_or("", |why| why.1);
            format!("{}. {text}", w::cannot_read(name))
        }
        ("no_answer", _) => explained("not_fetched", said),
        _ => explained(why, said),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::*;

    /// Two computers, "b" on the right and "c" without a place. Both take files.
    fn two() -> Desk {
        let mut desk = beside_with_files();
        let mut other = desk.first().clone();
        other["id"] = json!("c");
        desk.add(other);
        desk.all["kvm"] = json!({ "neighbours": { "right": "b" } });
        desk
    }
    fn job(id: u64, way: &str, device: &str, state: &str, [done, files]: [u64; 2]) -> Value {
        json!({ "id": id, "direction": way, "device": device, "kind": "file", "state": state,
            "name": "a", "files": files, "filesDone": done, "bytes": 9, "bytesDone": 1,
            "confirmed": true, "folders": [] })
    }
    fn with_why(mut job: Value, why: &str) -> Value {
        job["why"] = json!(why);
        job
    }
    fn hear(desk: &mut Desk, jobs: &[&Value]) {
        desk.hears("files", json!({ "transfers": jobs }));
        desk.follow();
    }
    fn connected(desk: &mut Desk, device: usize, on: bool) {
        desk.all["devices"]["devices"][device]["connected"] = json!(on);
    }
    /// What the map says of a device: the two lines, its sign and its button.
    fn says(desk: &Desk, id: &str) -> [String; 4] {
        let view = view(&desk.known(), &Open::Map);
        let it = view.devices.iter().chain(&view.shelf).find(|d| d.id == id);
        let it = it.expect("shown");
        let sign = match (it.moving, it.ended) {
            (true, _) => "moves",
            (_, true) => "cross",
            _ if it.sign.is_empty() && it.gone => "no connection",
            _ => &it.sign,
        };
        [&it.line, &it.more, sign, &it.press.text]
            .map(|text| text.replace(['\u{2068}', '\u{2069}'], ""))
    }
    fn ours(desk: &mut Desk, id: u64, to: &str, files: &[&str]) {
        let files = files
            .iter()
            .map(|name| (format!("/x/{name}").into(), Some(5)));
        desk.sent.push(Sent {
            number: Some(json!(id)),
            ..Sent::new(to.into(), files.collect())
        });
    }

    #[test]
    fn all_that_waits_for_one_is_said_and_stopped_together() {
        let mut desk = two();
        let away = |id, to, files| with_why(job(id, "out", to, "waiting", files), "away");
        let (first, second) = (away(7, "b", [1, 3]), away(9, "b", [0, 1]));
        let other = job(8, "out", "c", "running", [0, 2]);
        connected(&mut desk, 0, false);
        hear(&mut desk, &[&second, &other, &first]);
        assert_eq!(
            says(&desk, "b"),
            ["Disconnected", "3 files waiting", "no connection", "Stop"]
        );
        assert_eq!(says(&desk, "c")[2], "moves", "one does not hide the other");
        hear(&mut desk, &[&job(6, "in", "c", "running", [0, 2]), &first]);
        assert_eq!(says(&desk, "c")[2], "moves", "nor what comes in");
        let mut begins = job(8, "out", "c", "waiting", [0, 2]);
        begins["at"] = json!(UNIX_EPOCH.elapsed().expect("after 1970").as_millis() as u64);
        hear(&mut desk, &[&begins, &first]);
        assert_eq!(says(&desk, "c")[2], "moves", "nor what begins");
        hear(&mut desk, &[&second, &other, &first]);
        desk.open = Open::Device("b".into());
        let part = seen(&desk);
        assert_eq!(
            (&*part.said.running, part.files.len()),
            ("3 files waiting", 2)
        );
        assert_eq!(part.arrived[0].text, w::GOES_ON);
        for _ in 0..2 {
            desk.act(part.said.stop.act, &part.said.stop.of);
        }
        let stop = |id: u64| ("files", json!({ "cancel": id }));
        assert_eq!(desk.tried, [stop(7), stop(9), stop(7), stop(9)]);
        for _ in 0..2 {
            let then = desk.waits.remove(0);
            desk.answered(vec![no("not_found"), Ok(json!({}))], None, then);
        }
        assert!(desk.bar.is_none(), "it is over, and that was wanted");
        // It is back, but does not answer yet.
        desk.open = Open::Map;
        connected(&mut desk, 0, true);
        hear(&mut desk, &[&second, &first]);
        assert_eq!(says(&desk, "b"), ["3 files waiting", "", "files", "Stop"]);
        hear(
            &mut desk,
            &[&second, &job(7, "out", "b", "running", [1, 3])],
        );
        assert_eq!(says(&desk, "b")[2], "moves");
        // Everything is off, or nothing is known.
        connected(&mut desk, 0, false);
        hear(&mut desk, &[&second]);
        desk.all["devices"]["paused"] = json!(true);
        assert_eq!(says(&desk, "b"), [""; 4]);
        desk.all["devices"]["paused"] = Value::Null;
        desk.lose(Away::Stopped);
        assert_eq!(says(&desk, "b"), [""; 4]);
    }

    /// A button that comes and goes at once would only flicker.
    #[test]
    fn what_begins_at_once_does_not_say_that_it_waits() {
        let mut desk = two();
        let mut job = job(7, "out", "b", "waiting", [0, 1]);
        let now = UNIX_EPOCH.elapsed().expect("after 1970").as_millis() as u64;
        job["at"] = json!(now);
        hear(&mut desk, &[&job]);
        assert_eq!(says(&desk, "b")[2..], ["moves", ""]);
        job["at"] = json!(now - 2000);
        hear(&mut desk, &[&job]);
        assert_eq!(says(&desk, "b"), ["1 file waiting", "", "files", "Stop"]);
        // Nobody else would say that the moment is over.
        job["at"] = json!(now);
        on_the_clock(desk);
        let draws = || ask(|desk| desk.draws);
        with(|desk| hear(desk, &[&job]));
        let before = draws();
        after(2);
        assert!(draws() > before);
        job["state"] = json!("running");
        with(|desk| hear(desk, &[&job]));
        let before = draws();
        after(2);
        assert_eq!(draws(), before, "what moves needs no clock");
    }

    /// The sizes of folders are told in their order, also of those that are there already.
    #[test]
    fn what_waits_is_listed_with_its_size() {
        let mut desk = two();
        ours(&mut desk, 7, "b", &["first", "second", "c"]);
        (desk.sent[0].files[0].1, desk.sent[0].files[1].1) = (None, None);
        let mut job = with_why(job(7, "out", "b", "waiting", [1, 3]), "away");
        job["folders"] = json!([1000, 2000]);
        hear(&mut desk, &[&job]);
        let files = desk.known().early.remove(0).files;
        assert_eq!(
            files,
            [("second".into(), Some(2000)), ("c".into(), Some(5))]
        );
        assert_eq!(says(&desk, "b")[0], "2 waiting");
    }

    #[test]
    fn one_folder_is_called_by_its_name() {
        for (name, files, folders, text) in [
            ("Holiday", 1, 1, "Holiday waiting"),
            ("Holiday photos from the lake", 1, 1, "Holiday…lake waiting"),
            ("a.txt", 1, 0, "1 file waiting"),
            ("Holiday", 3, 1, "3 waiting"),
        ] {
            let said = w::waiting(name, files, folders);
            assert_eq!(said.replace(['\u{2068}', '\u{2069}'], ""), text);
        }
        // Also before it is counted, and if the app has chosen it itself.
        for (chosen, bytes, folders) in [
            (false, Value::Null, json!([])),
            (false, json!(9), json!([9])),
            (true, Value::Null, json!([])),
            (true, json!(9), json!([9])),
        ] {
            let mut desk = two();
            let mut job = with_why(job(7, "out", "b", "waiting", [0, 1]), "away");
            (job["name"], job["bytes"], job["folders"]) = (json!("Holiday"), bytes, folders);
            if chosen {
                ours(&mut desk, 7, "b", &["Holiday"]);
                desk.sent[0].files[0].1 = None;
            }
            hear(&mut desk, &[&job]);
            assert_eq!(
                says(&desk, "b")[..3],
                ["Holiday waiting", "", "folder"],
                "{chosen}"
            );
        }
    }

    #[test]
    fn what_cannot_go_on_is_offered_until_something_new_goes_there() {
        let mut desk = two();
        ours(&mut desk, 7, "b", &["a", "b", "c"]);
        ours(&mut desk, 8, "c", &["d"]);
        let failed = |id, to, files| with_why(job(id, "out", to, "failed", files), "stayed_away");
        let (mut first, other) = (failed(7, "b", [1, 3]), failed(8, "c", [0, 1]));
        first["confirmed"] = json!(false);
        connected(&mut desk, 0, false);
        hear(&mut desk, &[&other, &first]);
        assert!(desk.bar.is_none(), "it stands where it belongs");
        assert_eq!(
            says(&desk, "b"),
            ["Disconnected", "1 of 3 sent", "no connection", ""]
        );
        // In the row below there is room for one line. Its page has the button.
        assert_eq!(
            says(&desk, "c"),
            ["Not finished", "", "cross", "Send again"]
        );
        connected(&mut desk, 0, true);
        assert_eq!(
            says(&desk, "b"),
            ["Not finished", "1 of 3 sent", "cross", "Send the rest"]
        );
        // The second try gets one further. All of it is still one.
        desk.act(Act::Rest, "b");
        desk.act(Act::Rest, "b");
        assert_eq!(
            desk.tried,
            [("send", json!({ "id": "b", "paths": ["/x/b", "/x/c"] }))]
        );
        answer(&mut desk, Ok(json!({ "transfer": 9 })));
        // Nobody has said of the first that it is there. One is in doubt now, so it is not only "the rest".
        let mut second = failed(9, "b", [1, 2]);
        second["unsure"] = json!(true);
        hear(&mut desk, &[&second, &other, &first]);
        assert_eq!(says(&desk, "b")[3], "Send again");
        desk.sent.last_mut().expect("one").unsure = false;
        hear(&mut desk, &[&second, &other, &first]);
        assert_eq!(says(&desk, "b")[1], "2 of 3 sent");
        assert_eq!(says(&desk, "c")[2], "cross", "it is about another one");
        desk.send("b".into(), vec![("/x/e".into(), Some(1))]);
        assert_eq!(says(&desk, "b")[2..], ["", ""]);
        // It takes none any more.
        desk.all["devices"]["devices"][1]["features"]["files-send"] = json!("off");
        assert_eq!(says(&desk, "c"), ["Not finished", "", "cross", ""]);
    }

    #[test]
    fn what_was_stopped_is_said_for_a_moment() {
        on_the_clock(two());
        for (files, unsure, how) in [
            ([1, 3], false, "1 of 3 arrived"),
            ([0, 3], false, "Nothing arrived"),
            ([1, 3], true, "One more may be there"),
            ([0, 3], true, "One may be there"),
            ([0, 1], true, "It may be there"),
        ] {
            let mut desk = two();
            ours(&mut desk, 7, "b", &["a", "b", "c"][..files[1] as usize]);
            ours(&mut desk, 6, "b", &["x", "y"]);
            DESK.set(Some(desk));
            let mut stopped = job(7, "out", "b", "cancelled", files);
            stopped["unsure"] = json!(unsure);
            let failed = job(6, "out", "b", "failed", [1, 2]);
            // The other one ends behind it, and does not take its place.
            with(|desk| hear(desk, &[&stopped, &job(6, "out", "b", "waiting", [0, 2])]));
            with(|desk| hear(desk, &[&failed, &stopped]));
            assert_eq!(ask(|desk| says(desk, "b")), ["Stopped", how, "cross", ""]);
            with(|desk| desk.act(Act::Rest, "x"));
            assert!(ask(|desk| desk.tried.is_empty()));
            after(11);
            // The one before was only behind it.
            assert_eq!(
                ask(|desk| says(desk, "b"))[..2],
                ["Not finished", "1 of 2 arrived"]
            );
        }
    }

    /// From the menu of the file manager, or the command.
    #[test]
    fn what_something_else_sends_has_an_end_too() {
        let mut desk = two();
        let running = job(7, "out", "b", "running", [0, 3]);
        hear(&mut desk, &[&running]);
        let failed = with_why(job(7, "out", "b", "failed", [1, 3]), "disk_full");
        hear(&mut desk, &[&failed]);
        assert_eq!(
            says(&desk, "b"),
            ["Not finished", "1 of 3 arrived", "cross", ""]
        );
        desk.open = Open::Device("b".into());
        let text = "1 of 3 arrived. The disk is full. Make room, then try again.";
        let part = seen(&desk);
        assert_eq!((&*part.arrived[0].text, part.files.len()), (text, 0));
        assert_eq!(part.said.send.act, Act::Send);
        // What this app sends gets its number only with the answer, and is not there twice.
        let mut desk = two();
        desk.send("b".into(), vec![("/x/a".into(), Some(1))]);
        let running = job(8, "out", "b", "running", [0, 1]);
        hear(&mut desk, &[&running]);
        assert!(desk.sent.is_empty());
        answer(&mut desk, Ok(json!({ "transfer": 8 })));
        assert_eq!(desk.sent.len(), 1);
        let done = job(8, "out", "b", "done", [1, 1]);
        hear(&mut desk, &[&done]);
        assert!(desk.sent.is_empty() && desk.bar.is_some());
        // It ended before the app was opened.
        let mut desk = two();
        hear(&mut desk, &[&failed]);
        assert_eq!(says(&desk, "b")[2], "");
    }

    #[test]
    fn who_gets_files_sees_how_many_are_here() {
        let mut desk = two();
        hear(&mut desk, &[]);
        let failed = |id, files, why| with_why(job(id, "in", "b", "failed", files), why);
        let mut first = failed(7, [1, 3], "broken_off");
        first["restMayCome"] = json!(true);
        connected(&mut desk, 0, false);
        hear(&mut desk, &[&first]);
        assert!(desk.bar.is_none());
        assert_eq!(
            says(&desk, "b"),
            ["Disconnected", "1 of 3 arrived", "no connection", ""]
        );
        connected(&mut desk, 0, true);
        assert_eq!(says(&desk, "b"), ["2 may still come", "", "files", ""]);
        desk.open = Open::Device("b".into());
        let rows = seen(&desk).arrived;
        assert_eq!(
            (&*rows[0].name, &*rows[0].text),
            ("2 may still come", "1 of 3 arrived.")
        );
        // The rest comes as a transfer of its own, and breaks off, too.
        first["restMayCome"] = json!(false);
        let rest = |state, done| with_why(job(8, "in", "b", state, [done, 2]), "disk_full");
        hear(&mut desk, &[&rest("running", 0), &first]);
        assert_eq!(says(&desk, "b")[2], "moves");
        hear(&mut desk, &[&rest("failed", 1), &first]);
        assert_eq!(
            says(&desk, "b"),
            ["Not finished", "2 of 3 arrived", "cross", ""]
        );
        let text = "2 of 3 arrived. The disk is full. Make room, then try again.";
        assert_eq!(seen(&desk).arrived[0].text, text);
        hear(&mut desk, &[&rest("done", 2), &first]);
        assert!(desk.known().early.is_empty(), "all are here");
        // Something new, and nothing of it is missing.
        hear(
            &mut desk,
            &[
                &job(9, "in", "b", "done", [1, 1]),
                &rest("failed", 1),
                &first,
            ],
        );
        assert!(desk.known().early.is_empty());
        // The numbers begin again with the service.
        desk.lose(Away::Stopped);
        desk.is_there(Answers(
            Instant::now(),
            vec![("files", json!({ "transfers": [first] }))],
        ));
        assert!(desk.known().early.is_empty());
    }

    /// One cannot be saved, and those behind it still come.
    #[test]
    fn who_gets_the_others_is_told_that_one_is_missing() {
        for is_same_job in [true, false] {
            let mut desk = two();
            hear(&mut desk, &[]);
            let failed = with_why(job(7, "in", "b", "failed", [1, 4]), "cannot_write");
            let behind = |state, done| job(8, "in", "b", state, [done, 2]);
            if !is_same_job {
                hear(&mut desk, &[&failed]);
                assert_eq!(says(&desk, "b")[1], "1 of 4 arrived");
            }
            hear(&mut desk, &[&behind("running", 0), &failed]);
            hear(&mut desk, &[&behind("done", 2), &failed]);
            let expected = if is_same_job { "3 of 4 arrived" } else { "" };
            desk.came.clear();
            assert_eq!(says(&desk, "b")[1], expected);
        }
    }

    #[test]
    fn a_failed_one_from_before_is_not_new() {
        for why in ["broken_off", "no_answer"] {
            let failed = with_why(job(7, "in", "b", "failed", [0, 1]), why);
            let mut desk = two();
            desk.all["files"] = Value::Null;
            hear(&mut desk, &[&failed]);
            assert!(desk.known().early.is_empty(), "the app was opened later");
            let mut desk = two();
            hear(&mut desk, &[]);
            hear(&mut desk, &[&failed]);
            let early = desk.known().early.remove(0);
            assert_eq!(early.lines, ["Not finished", "Nothing arrived"]);
            let (title, _) = w::why(if why == "no_answer" {
                "not_got"
            } else {
                "incomplete"
            })
            .expect("words");
            assert!(early.why.starts_with(title), "{}", early.why);
        }
    }
}
