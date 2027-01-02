// SPDX-License-Identifier: GPL-3.0-only
//! Files that do not move: they wait for a device, or it ended before all were there.
use super::*;

/// A transfer that is taken at once does not say before that it waits.
pub(super) const AT_ONCE: Duration = Duration::from_secs(1);
/// Whoever is back sends the rest at once. After this it has forgotten it.
pub(super) const COMES: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 30 });

/// As the daemon says when a transfer began.
fn now() -> u64 {
    UNIX_EPOCH.elapsed().unwrap_or_default().as_millis() as u64
}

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
    /// So many of all are folders.
    pub folders: u64,
    /// What was left out of them, such as links, also in earlier tries.
    pub skipped: u64,
    /// The other one has said that they are there.
    pub is_there: bool,
    /// Nobody knows whether the first of `files` arrived, also from an earlier try.
    pub unsure: bool,
    /// Somebody here has ended it.
    pub is_stopped: bool,
    /// When it ended early. What begins later takes its place.
    pub ended: Option<Instant>,
    /// Since when it is told, with its button. `None`: something that moves has that place.
    pub shown: Option<Instant>,
    /// Why it ended, as the daemon said it.
    pub why: [String; 2],
}

impl Sent {
    pub fn new(to: String, files: Vec<Chosen>) -> Self {
        Self {
            number: None,
            to,
            all: files.len() as u64,
            folders: files.iter().filter(|file| file.1.is_none()).count() as u64,
            files,
            done: 0,
            skipped: 0,
            is_there: true,
            unsure: false,
            is_stopped: false,
            ended: None,
            shown: None,
            why: Default::default(),
        }
    }

    /// All of it is there, or sent if the other one does not say that.
    pub fn is_done(&self) -> bool {
        self.done >= self.all
    }
    /// It is told for a moment only.
    pub fn passes(&self) -> bool {
        self.is_stopped || self.is_done()
    }

    /// What did not arrive, when the transfer has ended.
    pub fn rest(mut self, transfer: &Value) -> Self {
        let [_, mut there] = counts(transfer);
        let mut unsure = transfer["unsure"] == true;
        self.why = reason(transfer);
        self.folders = self
            .folders
            .max(answers::list(&transfer["folders"]).count() as u64);
        self.skipped += transfer["skipped"].as_u64().unwrap_or(0);
        if transfer["state"] == "done" {
            there = self.all - self.done;
        } else if there > 0 && transfer["confirmed"] != true && broke_off(transfer) {
            // A phone does not say that it has a file. It takes one after the other, so the last one can be missing. (And empty ones before it: nobody fetches those.)
            (there, unsure) = (there - 1, true);
        }
        self.files.drain(..(there as usize).min(self.files.len()));
        self.done += there;
        if there > 0 {
            self.is_there &= transfer["confirmed"] == true;
        }
        (self.number, self.ended, self.shown) = (None, Some(Instant::now()), None);
        self.unsure = unsure || self.unsure && there == 0;
        self.is_stopped = transfer["state"] == "cancelled";
        self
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
    let since = now().saturating_sub(t["at"].as_u64().unwrap_or(0));
    t["state"] == "waiting" && t["why"] != "away" && since < AT_ONCE.as_millis() as u64
}

/// How many files there are to be, and how many of them are there.
fn counts(t: &Value) -> [u64; 2] {
    ["files", "filesDone"].map(|key| t[key].as_u64().unwrap_or(0))
}
/// Why it ended: the word of the daemon, and its text.
fn reason(t: &Value) -> [String; 2] {
    ["why", "error"].map(|key| answers::text(&t[key]))
}

/// It ended because of the other one, or the service here did in the middle of it: not because of a file here.
fn broke_off(t: &Value) -> bool {
    // The phone has come for the next one, or there was a mistake here.
    let is_ours = ["cannot_read", "changed", "not_taken", "too_much_open"];
    t["state"] != "cancelled" && !is_ours.iter().any(|why| t["why"] == **why)
}

impl Desk {
    /// Below the devices, and on their pages.
    pub(super) fn early(&self, devices: &[Device]) -> Vec<Early> {
        let mut all = Vec::new();
        for device in devices.iter().filter(|_| self.away.is_none()) {
            let mut it = Early::default();
            // Nothing old is said while files go there. What has arrived stays until they are shown.
            let is_told = self.waits_for(device, &mut it)
                || (self.not_sent(device, &mut it) || self.not_got(device, &mut it))
                    && (!answers::goes_to(&self.all, &device.id)
                        || it.done.is_some() && self.is_new());
            if is_told {
                it.of.clone_from(&device.id);
                all.push(it);
            }
        }
        all
    }

    /// What this app has sent itself, so that it knows the files.
    pub(super) fn sent_as(&self, number: &Value) -> Option<&Sent> {
        let is_it = |s: &&Sent| s.number.as_ref() == Some(number) && !s.files.is_empty();
        self.sent.iter().find(is_it)
    }

    /// So many files of a transfer are not there yet, and so many of these are folders. `None`: nobody knows that.
    pub(super) fn still(&self, transfer: &Value, devices: &[Device]) -> Option<(u64, u64)> {
        let [files, done] = counts(transfer);
        let rest = files.checked_sub(done).filter(|rest| *rest > 0)?;
        if let Some(sent) = self.sent_as(&transfer["id"]) {
            let rest_of_them = sent.files.iter().skip(done as usize);
            let folders = rest_of_them.filter(|file| file.1.is_none()).count();
            return Some((rest, folders as u64));
        }
        if transfer["direction"] == "in" {
            // Only a computer can send a folder, and it does not say so before all of it is here.
            let is_it = |d: &&Device| transfer["device"] == d.id && d.kind == Kind::Phone;
            return devices.iter().find(is_it).map(|_| (rest, 0));
        }
        match answers::list(&transfer["folders"]).count() as u64 {
            0 => Some((rest, 0)),
            folders if folders == files => Some((rest, rest)),
            _ => None,
        }
    }

    /// Only its page lists the files, and there can be thousands.
    fn lists(&self, device: &Device) -> bool {
        self.open.device() == Some(&device.id)
    }

    /// All that waits for this device is one, and one press stops it.
    fn waits_for(&self, device: &Device, it: &mut Early) -> bool {
        let (mut count, mut folders, mut name) = (0, 0, String::new());
        let jobs = files(&self.all, "out", &device.id).filter(|t| waits(t));
        // The oldest goes first.
        for t in jobs.collect::<Vec<_>>().into_iter().rev() {
            let [files, done] = counts(t);
            let left = files.saturating_sub(done);
            count += left;
            // It is stopped last: else the next one would have its turn for a moment.
            it.press.of = format!("{} {}", t["id"], it.press.of).into();
            if let Some(sent) = self.sent_as(&t["id"]) {
                let rest = sent.files.iter().skip(done as usize);
                folders += rest.filter(|file| file.1.is_none()).count();
                // Its name is said only if it is the last one.
                name = sent.files.last().map_or(name, |file| file_name(&file.0));
                if self.lists(device) {
                    let all = named(&sent.files, &t["folders"]);
                    it.files.extend(all.into_iter().skip(done as usize));
                }
            } else {
                // Of one that this app did not begin, only the sums are known. The last of several can be anything.
                if files == 1 || left > 1 {
                    let is_counted = !t["bytes"].is_null();
                    let listed = answers::list(&t["folders"]).count();
                    folders += listed.max(usize::from(!is_counted));
                }
                name = answers::text(&t["name"]);
                let all = w::one_of(&name, done + 1, files);
                it.files.push((all, t["bytes"].as_u64()));
            }
        }
        if it.press.of.is_empty() {
            return false;
        }
        it.is_folder = count == 1 && folders > 0;
        if !device.here {
            (it.lines[0], it.why) = (w::DISCONNECTED.into(), w::GOES_ON.into());
        }
        it.lines[1] = w::waiting(&name, count, folders as u64);
        (it.press.text, it.press.act) = (w::STOP.into(), Act::Stop);
        true
    }

    /// What has ended and is told now: what just did, then what can be sent again, the newest first.
    pub(super) fn ended(&self, to: &str) -> Option<usize> {
        let ended = self.sent.iter().enumerate();
        let ended = ended.filter(|(_, sent)| sent.number.is_none() && sent.to == to);
        let just = |sent: &Sent| sent.ended.filter(|_| sent.passes());
        let last = ended.max_by_key(|(_, sent)| (just(sent), !sent.files.is_empty()));
        last.map(|(at, _)| at)
    }

    fn not_sent(&self, device: &Device, it: &mut Early) -> bool {
        let Some(at) = self.ended(&device.id) else {
            return false;
        };
        let sent = &self.sent[at];
        if sent.is_done() {
            // Several that waited together are one here, too.
            let (mut files, mut folders, mut is_there) = (0, 0, true);
            let ended = |it: &&Sent| it.number.is_none() && it.to == sent.to && it.is_done();
            for it in self.sent.iter().filter(ended) {
                (files, folders) = (files + it.all, folders + it.folders);
                is_there &= it.is_there;
            }
            it.lines[1] = w::arrived(files, folders, is_there);
            (it.done, it.is_folder) = (Some(is_there), files == 1 && folders > 0);
            return true;
        }
        let stopped = sent.is_stopped;
        it.is_over = stopped || device.here;
        it.lines[0] = match it.is_over {
            _ if stopped => w::STOPPED,
            true => w::NOT_FINISHED,
            false => w::DISCONNECTED,
        }
        .into();
        it.lines[1] = match sent.unsure {
            true => w::in_doubt(sent.done, sent.all, stopped).into(),
            false => w::so_far(sent.done, sent.all, sent.is_there),
        };
        it.is_folder = matches!(sent.files[..], [(_, None)]);
        if self.lists(device) {
            it.files = named(&sent.files, &Value::Null);
        }
        if !stopped {
            it.why = why_files(&sent.why[0], &sent.why[1]);
            if !sent.files.is_empty() && device.gets() {
                let is_rest = sent.done > 0 && !sent.unsure;
                it.press.text = if is_rest { w::SEND_REST } else { w::SEND_AGAIN }.into();
                (it.press.act, it.press.of) = (Act::Rest, device.id.as_str().into());
            }
        }
        true
    }

    /// Of files that come from there, as long as nothing newer does.
    fn not_got(&self, device: &Device, it: &mut Early) -> bool {
        let mut jobs = files(&self.all, "in", &device.id).peekable();
        let Some(newest) = jobs.next().filter(|t| !answers::moves(t)) else {
            return false;
        };
        let ([mut files, mut done], mut failed) = (counts(newest), newest);
        // For people it is one job, also if its rest came in a transfer of its own.
        while let Some(before) = jobs.next_if(|t| t["state"] == "failed") {
            let [all, there] = counts(before);
            // Behind a file that failed the others go on, and both began at the same time.
            let is_behind = files + there + 1 == all && newest["at"] == before["at"];
            let is_one = files + there == all || is_behind;
            if !is_one {
                break;
            }
            (files, done) = (all, done + there);
            if failed["state"] == "done" {
                failed = before;
            }
        }
        let id = &failed["id"];
        let may_come = newest["restMayCome"] == true;
        if failed["state"] != "failed" || done >= files || !(may_come || self.broken.contains(id)) {
            return false;
        }
        let may_come = may_come && !self.rests.contains(&(id.clone(), None));
        it.is_over = !may_come;
        it.lines[1] = w::so_far(done, files, true);
        if !may_come {
            let [why, said] = reason(failed);
            let why = match &*why {
                "no_answer" => "not_got",
                "broken_off" => "incomplete",
                why => why,
            };
            (it.lines[0], it.why) = (w::NOT_FINISHED.into(), explained(why, &said));
        } else if device.here {
            it.why = format!("{}.", it.lines[1]);
            it.lines[1] = w::may_come(files - done);
        } else {
            (it.lines[0], it.why) = (w::DISCONNECTED.into(), w::MAY_COME.into());
        }
        true
    }

    /// Of transfers that something else has begun, too, the end is told. Not before the answer to a press is here: it
    /// has the number of the one that this app has begun.
    pub(super) fn sees_all(&mut self) {
        let is_new = self.is_new();
        let all = &self.all;
        let is_old = |sent: &Sent| {
            let ended = sent.ended.map_or(0, |at| at.elapsed().as_millis() as u64);
            let ended = now().saturating_sub(ended);
            files(all, "out", &sent.to).any(|t| t["at"].as_u64() > Some(ended))
        };
        self.sent
            .retain(|sent| sent.number.is_some() || is_new && sent.is_done() || !is_old(sent));
        self.sees_rests();
        let jobs = self.all["files"]["transfers"].as_array();
        for t in jobs.into_iter().flatten() {
            // A small file can be there before this app has seen it move.
            let is_late = self.last.is_some_and(|last| t["id"].as_u64() > Some(last));
            let is_new = self
                .sent
                .iter()
                .all(|sent| sent.number.as_ref() != Some(&t["id"]));
            let is_told = is_late || answers::moves(t);
            if is_new && is_told && t["direction"] == "out" && t["kind"] == "file" {
                self.sent.push(Sent {
                    number: Some(t["id"].clone()),
                    all: t["files"].as_u64().unwrap_or(1),
                    ..Sent::new(answers::text(&t["device"]), Vec::new())
                });
            }
        }
        if let Some(jobs) = jobs {
            // The newest is the first.
            let newest = jobs.first().and_then(|t| t["id"].as_u64());
            self.last = self.last.max(Some(newest.unwrap_or(0)));
        }
        self.sending();
        let all = &self.all;
        let moving = answers::transfer(all);
        let (now, mut any) = (Instant::now(), false);
        for sent in &mut self.sent {
            if answers::goes_to(all, &sent.to) || moving.is_some_and(|t| t["device"] == *sent.to) {
                sent.shown = None;
            } else if sent.shown.is_none() {
                sent.shown = Some(now);
                any |= sent.passes();
            }
        }
        // What is told together goes together, and its moment begins only when it is told.
        if any {
            later(ARRIVED, move |desk| {
                desk.sent
                    .retain(|sent| !sent.passes() || sent.shown != Some(now));
            });
        }
    }

    /// `old`: what had failed before.
    pub(super) fn sees_broken(&mut self, old: &[Value]) {
        let now = answers::failed(&self.all).unwrap_or_default();
        // Another computer can break off for ever, and the service forgets the old ones, too.
        self.broken.retain(|id| now.contains(id));
        let new = now.into_iter().filter(|id| !old.contains(id));
        self.broken.extend(new);
    }

    /// The daemon here does not know whether the other one has forgotten the rest. So once that is back, it has a moment.
    fn sees_rests(&mut self) {
        let is_open = |t: &&Value| {
            let from = answers::text(&t["device"]);
            t["restMayCome"] == true && entry(&self.all, &from)["connected"] == true
        };
        let open = answers::list(&self.all["files"]["transfers"]).filter(is_open);
        let open: Vec<_> = open.map(|t| t["id"].clone()).collect();
        self.rests.retain(|(id, _)| open.contains(id));
        for id in open {
            if self.rests.iter().all(|(old, _)| *old != id) {
                let since = Some(Instant::now());
                self.rests.push((id, since));
                later(COMES, move |desk| {
                    let rests = desk.rests.iter_mut().filter(|rest| rest.1 == since);
                    rests.for_each(|rest| rest.1 = None);
                });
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
    use std::thread::sleep;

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
        desk.loads = desk.loads.map(|since| since - SHOWS);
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
        let moves = ["send", "receive"].contains(&&*it.sign);
        let sign = match (moves, it.ended) {
            (true, _) => "moves",
            (_, true) => "cross",
            _ if it.there => "tick",
            _ if it.sign.is_empty() && it.gone => "no connection",
            _ => &it.sign,
        };
        let button = if moves { "" } else { &it.press.text };
        [&it.line, &it.more, sign, button].map(|text| text.replace(['\u{2068}', '\u{2069}'], ""))
    }
    /// What was told for a moment is over.
    fn moment_over(desk: &mut Desk) {
        desk.sent.retain(|sent| !sent.passes());
    }
    fn ours(desk: &mut Desk, id: u64, to: &str, files: &[&str]) {
        let files = files
            .iter()
            .map(|name| (format!("/x/{name}").into(), Some(5)));
        desk.last = desk.last.max(Some(id));
        desk.sent.push(Sent {
            number: Some(json!(id)),
            ..Sent::new(to.into(), files.collect())
        });
    }

    #[test]
    fn what_has_arrived_stays_until_the_next_files_are_shown() {
        let mut desk = two();
        ours(&mut desk, 6, "b", &["x", "y", "z"]);
        hear(&mut desk, &[&job(6, "out", "b", "running", [0, 3])]);
        let old = job(6, "out", "b", "done", [3, 3]);
        hear(&mut desk, &[&old]);
        let arrived = says(&desk, "b");
        assert_eq!(arrived[0], "3 files arrived");
        sleep(Duration::from_millis(3));
        let at = now();
        let next = |state: &str, done| {
            let mut next = job(7, "out", "b", state, [done, 1]);
            next["at"] = json!(at);
            next
        };
        let transfers = json!({ "transfers": [next("running", 0), old] });
        desk.hears("files", transfers);
        desk.follow();
        assert_eq!(says(&desk, "b"), arrived, "they can be over in a moment");
        desk.loads = desk.loads.map(|since| since - SHOWS);
        assert_eq!(says(&desk, "b")[1..3], ["", "moves"]);
        sleep(Duration::from_millis(3));
        hear(&mut desk, &[&next("done", 1), &old]);
        assert_eq!(says(&desk, "b")[0], "1 file arrived", "only the new one");
    }

    /// A second press on "Send again" would send them twice.
    #[test]
    fn what_did_not_arrive_goes_as_soon_as_it_is_sent_again() {
        let mut desk = two();
        ours(&mut desk, 6, "b", &["x", "y"]);
        hear(&mut desk, &[&job(6, "out", "b", "running", [0, 2])]);
        let old = with_why(job(6, "out", "b", "failed", [1, 2]), "broken_off");
        hear(&mut desk, &[&old]);
        assert_eq!(says(&desk, "b")[3], "Send the rest");
        let next = job(7, "out", "b", "running", [0, 1]);
        desk.hears("files", json!({ "transfers": [next, old] }));
        assert_eq!(says(&desk, "b"), [""; 4]);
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
        hear(&mut desk, &[&job(6, "in", "c", "waiting", [0, 2]), &first]);
        assert_eq!(says(&desk, "c")[2], "moves", "nor what is about to");
        let mut begins = job(8, "out", "c", "waiting", [0, 2]);
        begins["at"] = json!(now());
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
        let one = [stop(9), stop(7)];
        assert_eq!(desk.tried, [one.clone(), one].concat(), "the newest first");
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
        desk.open = Open::Device("b".into());
        assert_eq!(seen(&desk).said.send.act, Act::None, "that comes later");
        // What asks for somebody goes first.
        let mut known = desk.known();
        known.devices[0].emergency = true;
        let it = view(&known, &Open::Map).devices.remove(1);
        assert_eq!((&*it.line, &*it.press.text), (w::short(w::EMERGENCY), ""));
        hear(
            &mut desk,
            &[&second, &job(7, "out", "b", "running", [1, 3])],
        );
        assert_eq!(says(&desk, "b")[2], "moves");
        let stop = seen(&desk).said.stop;
        assert_eq!((stop.act, &*stop.of), (Act::Stop, "7"), "never another one");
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
        let now = now();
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
        assert!(desk.known().early[0].files.is_empty(), "nobody sees them");
        desk.open = Open::Device("b".into());
        let files = desk.known().early.remove(0).files;
        assert_eq!(
            files,
            [("second".into(), Some(2000)), ("c".into(), Some(5))]
        );
        assert_eq!(says(&desk, "b")[0], "2 waiting");
    }

    #[test]
    fn what_is_not_there_yet_is_counted_only_if_it_is_known() {
        let mut desk = two();
        let still = |desk: &Desk, way: &str, kind, counts: [u64; 2], folders: Value| {
            let mut devices = desk.known().devices;
            devices.iter_mut().for_each(|device| device.kind = kind);
            let mut job = job(7, way, "b", "running", counts);
            job["folders"] = folders;
            desk.still(&job, &devices)
        };
        // Something else has sent them: only the sums are known.
        for (counts, folders, said) in [
            ([0, 3], json!([]), Some((3, 0))),
            ([2, 3], json!([]), Some((1, 0))),
            ([1, 2], json!([9, 9]), Some((1, 1))),
            ([1, 3], json!([9]), None),
            ([3, 3], json!([]), None),
        ] {
            let is = still(&desk, "out", Kind::Laptop, counts, folders);
            assert_eq!(is, said, "{counts:?}");
        }
        // What comes may be a folder, but not from a phone.
        assert_eq!(still(&desk, "in", Kind::Laptop, [1, 3], json!([])), None);
        let phone = still(&desk, "in", Kind::Phone, [1, 3], json!([]));
        assert_eq!(phone, Some((2, 0)));
        // Another device is a phone, and this one is not.
        let mut devices = desk.known().devices;
        devices[1].kind = Kind::Phone;
        let job = job(7, "in", "b", "running", [1, 3]);
        assert_eq!((&*devices[1].id, desk.still(&job, &devices)), ("c", None));
        // Of its own the app knows each.
        ours(&mut desk, 7, "b", &["Holiday", "b", "c"]);
        desk.sent[0].files[0].1 = None;
        let ours = |done| still(&desk, "out", Kind::Laptop, [done, 3], json!([9]));
        assert_eq!((ours(0), ours(1)), (Some((3, 1)), Some((2, 0))));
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
        let mut desk = two();
        let mut many = with_why(job(7, "out", "b", "waiting", [0, 3]), "away");
        many["folders"] = json!([9]);
        hear(&mut desk, &[&many]);
        assert_eq!(says(&desk, "b")[2], "files");
    }

    #[test]
    fn what_cannot_go_on_is_offered_until_something_new_goes_there() {
        let mut desk = two();
        ours(&mut desk, 7, "b", &["a", "b", "c"]);
        ours(&mut desk, 8, "c", &["d"]);
        let failed = |id, to, files| with_why(job(id, "out", to, "failed", files), "stayed_away");
        let (mut first, other) = (failed(7, "b", [1, 3]), failed(8, "c", [0, 1]));
        (first["confirmed"], first["why"]) = (json!(false), json!("cannot_read"));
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
        looked_at(&mut desk);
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
        assert_eq!(says(&desk, "b")[1], "One may be missing");
        assert_eq!(says(&desk, "b")[3], "Send again");
        desk.sent.last_mut().expect("one").unsure = false;
        hear(&mut desk, &[&second, &other, &first]);
        assert_eq!(says(&desk, "b")[1], "2 of 3 sent");
        assert_eq!(says(&desk, "c")[2], "cross", "it is about another one");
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

    /// It takes the place of what is said, wherever it comes from, and whether or not this app sees it move.
    #[test]
    fn what_begins_later_takes_the_place_of_the_old_one() {
        for (state, files, is_seen, expected) in [
            ("done", [5, 5], true, ["5 files arrived", "", "tick", ""]),
            ("done", [5, 5], false, ["5 files arrived", "", "tick", ""]),
            (
                "failed",
                [2, 5],
                true,
                ["Not finished", "2 of 5 arrived", "cross", ""],
            ),
        ] {
            let mut desk = two();
            for (id, to) in [(7, "b"), (8, "c")] {
                ours(&mut desk, id, to, &["a", "b", "c"]);
            }
            let failed = [(7, "b"), (8, "c")].map(|(id, to)| job(id, "out", to, "failed", [1, 3]));
            hear(&mut desk, &[&failed[1], &failed[0]]);
            assert_eq!(says(&desk, "b")[3], "Send the rest");
            // What had begun before goes on: nothing old is said beside it, and then it is there again.
            let before = [(5, "b"), (6, "c")].map(|(id, to)| job(id, "out", to, "running", [0, 2]));
            hear(&mut desk, &[&before[1], &before[0], &failed[1], &failed[0]]);
            assert_eq!([&says(&desk, "b")[2], &says(&desk, "c")[2]], ["moves", ""]);
            hear(&mut desk, &[&failed[1], &failed[0]]);
            assert_eq!(says(&desk, "c")[3], "Send the rest");
            // The times count milliseconds.
            sleep(Duration::from_millis(3));
            let at = now();
            sleep(Duration::from_millis(3));
            let begins = |id, to, state, files| {
                let mut job = job(id, "out", to, state, files);
                job["at"] = json!(at);
                job
            };
            if is_seen {
                let both = [(9, "b"), (10, "c")].map(|(id, to)| begins(id, to, "running", [0, 5]));
                hear(&mut desk, &[&both[1], &both[0], &failed[1], &failed[0]]);
                // Only one has the progress. Of the other one nothing old is said.
                assert_eq!([&says(&desk, "b")[2], &says(&desk, "c")[2]], ["moves", ""]);
            }
            let newer = begins(9, "b", state, files);
            hear(&mut desk, &[&newer, &failed[1], &failed[0]]);
            assert_eq!(says(&desk, "b"), expected);
            assert!(desk.bar.is_none());
            // It does not come back when the list has forgotten the newer one.
            hear(&mut desk, &[&failed[1], &failed[0]]);
            assert_eq!(says(&desk, "b"), expected);
            assert_eq!(
                says(&desk, "c")[3],
                if is_seen { "" } else { "Send the rest" }
            );
        }
    }

    #[test]
    fn what_is_shown_is_what_is_sent() {
        let mut desk = two();
        ours(&mut desk, 6, "b", &["x", "y"]);
        ours(&mut desk, 7, "b", &["a", "b", "c"]);
        let failed = |id, files| with_why(job(id, "out", "b", "failed", files), "disk_full");
        hear(&mut desk, &[&failed(7, [1, 3]), &failed(6, [1, 2])]);
        // Nothing was chosen.
        desk.open = Open::Device("b".into());
        desk.act(Act::Send, "");
        desk.chooses.remove(0).1(&mut desk, Vec::new());
        let shown = ["Not finished", "1 of 3 arrived", "cross", "Send the rest"];
        assert_eq!(says(&desk, "b"), shown);
        looked_at(&mut desk);
        desk.act(Act::Rest, "b");
        let rest = ("send", json!({ "id": "b", "paths": ["/x/b", "/x/c"] }));
        assert_eq!(desk.tried, [rest]);
        answer(&mut desk, no("busy"));
        assert_eq!(says(&desk, "b"), shown, "it was refused");
        // Of the next try nothing arrives. What was there before is there.
        desk.act(Act::Rest, "b");
        answer(&mut desk, Ok(json!({ "transfer": 9 })));
        let mut second = failed(9, [0, 2]);
        second["confirmed"] = json!(false);
        hear(&mut desk, &[&second]);
        assert_eq!(says(&desk, "b"), shown);
        // The service ends in the middle, and is there again.
        looked_at(&mut desk);
        desk.act(Act::Rest, "b");
        answer(&mut desk, Ok(json!({ "transfer": 10 })));
        hear(&mut desk, &[&job(10, "out", "b", "running", [0, 2])]);
        desk.lose(Away::Stopped);
        desk.is_there(Answers(Instant::now(), Vec::new()));
        assert_eq!(
            says(&desk, "b")[1..],
            ["Some may be missing", "cross", "Send again"]
        );
        let why = w::why("broken_off").expect("words").0;
        assert!(desk.known().early[0].why.starts_with(why));
    }

    /// The rest of one is not something new that takes the place of the others.
    #[test]
    fn the_other_one_is_offered_after_it() {
        let mut desk = two();
        ours(&mut desk, 6, "b", &["x", "y"]);
        ours(&mut desk, 7, "b", &["a", "b", "c"]);
        let failed = |id, files| with_why(job(id, "out", "b", "failed", files), "disk_full");
        let old = [failed(7, [0, 3]), failed(6, [1, 2])];
        hear(&mut desk, &[&old[0], &old[1]]);
        looked_at(&mut desk);
        for _ in 0..2 {
            desk.act(Act::Rest, "b");
            assert_eq!(desk.tried.len(), 1, "a double press sends one");
        }
        let begins = |id, state, files| {
            let mut job = job(id, "out", "b", state, files);
            job["at"] = json!(now());
            job
        };
        let mut again = begins(8, "running", [0, 3]);
        answer(&mut desk, Ok(json!({ "transfer": 8 })));
        hear(&mut desk, &[&again, &old[0], &old[1]]);
        assert_eq!(says(&desk, "b")[2], "moves");
        (again["state"], again["filesDone"]) = (json!("done"), json!(3));
        hear(&mut desk, &[&again, &old[0], &old[1]]);
        assert_eq!(says(&desk, "b"), ["3 files arrived", "", "tick", ""]);
        moment_over(&mut desk);
        assert_eq!(
            says(&desk, "b"),
            ["Not finished", "1 of 2 arrived", "cross", "Send the rest"]
        );
        desk.act(Act::Rest, "b");
        assert_eq!(desk.tried.len(), 1, "\"Stop\" was there until now");
        looked_at(&mut desk);
        desk.act(Act::Rest, "b");
        let rest = ("send", json!({ "id": "b", "paths": ["/x/y"] }));
        assert_eq!(desk.tried.last(), Some(&rest));
        answer(&mut desk, no("busy"));
        // Something new does.
        sleep(Duration::from_millis(3));
        hear(&mut desk, &[&begins(9, "done", [1, 1]), &again]);
        assert_eq!(says(&desk, "b")[0], "1 file arrived");
        moment_over(&mut desk);
        assert_eq!(says(&desk, "b"), [""; 4]);
    }

    /// Only what ended beside it stays: not what was stopped, nor what is for another one, nor for new files.
    #[test]
    fn only_its_neighbours_stay_beside_the_rest() {
        let mut desk = two();
        let job = |id, to, state| job(id, "out", to, state, [0, 1]);
        for (id, to) in [(4, "c"), (5, "b"), (6, "b"), (7, "b")] {
            ours(&mut desk, id, to, &["x"]);
        }
        let [other, before, last] =
            [(4, "c"), (6, "b"), (7, "b")].map(|(id, to)| job(id, to, "failed"));
        hear(&mut desk, &[&last, &before, &other]);
        looked_at(&mut desk);
        desk.act(Act::Rest, "b");
        desk.hears("files", json!({ "transfers": [job(5, "b", "cancelled")] }));
        let times = |desk: &Desk| -> Vec<_> {
            let them = desk.sent.iter().filter(|it| it.is_stopped || it.to == "c");
            them.map(|it| it.ended).collect()
        };
        let old = times(&desk);
        assert_eq!(old.len(), 2);
        sleep(Duration::from_millis(3));
        answer(&mut desk, Ok(json!({ "transfer": 8 })));
        assert_eq!(
            times(&desk),
            old,
            "the clock looks for the stopped one by it"
        );
        sleep(Duration::from_millis(3));
        let mut new = job(9, "b", "done");
        new["at"] = json!(now());
        desk.send("b".into(), vec![("/x/new".into(), Some(1))]);
        sleep(Duration::from_millis(3));
        answer(&mut desk, Ok(json!({ "transfer": 9 })));
        hear(&mut desk, &[&new]);
        assert_eq!(says(&desk, "b")[0], "1 file arrived");
        moment_over(&mut desk);
        assert_eq!(says(&desk, "b"), [""; 4]);
    }

    /// What did not finish on its way there does not hide it.
    #[test]
    fn what_comes_from_there_is_shown_while_it_waits() {
        let mut desk = two();
        ours(&mut desk, 6, "b", &["x"]);
        let failed = with_why(job(6, "out", "b", "failed", [0, 1]), "disk_full");
        hear(&mut desk, &[&failed]);
        assert_eq!(says(&desk, "b")[3], "Send again");
        hear(&mut desk, &[&job(7, "in", "b", "waiting", [0, 2]), &failed]);
        assert_eq!(says(&desk, "b")[2..], ["moves", ""]);
        desk.open = Open::Device("b".into());
        assert_eq!(seen(&desk).said.stop.act, Act::Stop);
    }

    /// "Stop" was at the same place until just now, and a press on that must send nothing.
    #[test]
    fn a_late_press_on_stop_sends_nothing() {
        for (side, is_open) in ["left", "right", "top", "bottom"]
            .into_iter()
            .flat_map(|side| [(side, false), (side, true)])
        {
            let mut desk = two();
            desk.all["kvm"] = json!({ "neighbours": { side: "b" } });
            ours(&mut desk, 7, "b", &["a", "b"]);
            if is_open {
                desk.open = Open::Device("b".into());
            }
            let button = |desk: &Desk| {
                let view = view(&desk.known(), &desk.open);
                let on_map = view.devices.into_iter().find(|d| d.id == "b");
                let on_map = on_map.expect("it stands there").press;
                if is_open {
                    view.right.said.stop
                } else {
                    on_map
                }
            };
            hear(&mut desk, &[&job(7, "out", "b", "waiting", [0, 2])]);
            assert_eq!(button(&desk).act, Act::Stop);
            let began = Instant::now();
            hear(&mut desk, &[&job(7, "out", "b", "failed", [0, 2])]);
            let press = button(&desk);
            assert_eq!(press.act, Act::Rest);
            sleep(Duration::from_millis(20));
            desk.act(press.act, &press.of);
            if began.elapsed() >= SEEN {
                // The machine stood still: this press was not a late one any more.
                continue;
            }
            assert!(desk.tried.is_empty(), "{side} {is_open}");
            assert_eq!(button(&desk).act, Act::Rest, "it is still there");
            looked_at(&mut desk);
            desk.act(press.act, &press.of);
            assert_eq!(desk.tried.len(), 1);
        }
    }

    /// It had ended long ago, but the page had "Stop" for another one.
    #[test]
    fn what_was_hidden_has_its_moment_when_it_is_back() {
        for (way, state) in [("out", "running"), ("in", "running"), ("out", "waiting")] {
            let mut desk = two();
            desk.open = Open::Device("b".into());
            ours(&mut desk, 6, "b", &["x", "y"]);
            let failed = with_why(job(6, "out", "b", "failed", [1, 2]), "disk_full");
            hear(&mut desk, &[&failed]);
            looked_at(&mut desk);
            let mut other = job(7, way, "b", state, [0, 1]);
            if state == "waiting" {
                other = with_why(other, "away");
            }
            hear(&mut desk, &[&other, &failed]);
            assert_eq!(seen(&desk).said.stop.act, Act::Stop);
            let began = Instant::now();
            hear(&mut desk, &[&job(7, way, "b", "done", [1, 1]), &failed]);
            moment_over(&mut desk);
            for sent in 0..2 {
                let press = seen(&desk).said.stop;
                assert_eq!(press.act, Act::Rest);
                desk.act(press.act, &press.of);
                if sent == 0 && began.elapsed() >= SEEN {
                    break;
                }
                assert_eq!(desk.tried.len(), sent, "{way} {state}");
                looked_at(&mut desk);
            }
        }
    }

    #[test]
    fn who_breaks_off_for_ever_fills_no_memory() {
        let mut desk = two();
        hear(&mut desk, &[]);
        for id in 0..100 {
            let mut broken = with_why(job(id, "in", "b", "failed", [0, 1]), "broken_off");
            broken["restMayCome"] = json!(true);
            hear(&mut desk, &[&broken]);
        }
        assert_eq!((desk.broken.len(), desk.rests.len()), (1, 1));
    }

    #[test]
    fn a_second_stop_has_its_own_moment() {
        let mut desk = two();
        ours(&mut desk, 7, "b", &["a"]);
        ours(&mut desk, 8, "b", &["b", "c"]);
        on_the_clock(desk);
        let stopped = |id, files| job(id, "out", "b", "cancelled", [0, files]);
        with(|desk| hear(desk, &[&stopped(7, 1)]));
        after(6);
        with(|desk| hear(desk, &[&stopped(8, 2)]));
        after(6);
        assert_eq!(ask(|desk| says(desk, "b"))[0], "Stopped");
        after(5);
        assert_eq!(ask(|desk| says(desk, "b")), [""; 4]);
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
        let text = "1 of 3 arrived. Not enough room here. Weave leaves a part of the disk free. Make room, then try again.";
        let part = seen(&desk);
        assert_eq!((&*part.arrived[0].text, part.files.len()), (text, 0));
        assert_eq!(part.said.send.act, Act::Send);
        // Somebody here stops it.
        let mut desk = two();
        hear(&mut desk, &[&running]);
        hear(&mut desk, &[&job(7, "out", "b", "cancelled", [1, 3])]);
        assert_eq!(says(&desk, "b"), ["Stopped", "1 of 3 arrived", "cross", ""]);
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
        assert_eq!(says(&desk, "b"), ["1 file arrived", "", "tick", ""]);
        hear(&mut desk, &[&done]);
        assert!(desk.sent.len() == 1 && desk.bar.is_none());
        // It can be there before the answer.
        let mut desk = two();
        hear(&mut desk, &[]);
        desk.send("b".into(), vec![("/x/a".into(), Some(1))]);
        hear(&mut desk, &[&done]);
        answer(&mut desk, Ok(json!({ "transfer": 8 })));
        hear(&mut desk, &[&done]);
        assert_eq!(says(&desk, "b")[0], "1 file arrived");
        // Something in its folder was left out.
        let mut desk = two();
        hear(&mut desk, &[]);
        for (id, state) in [(8, "failed"), (9, "cancelled"), (10, "done")] {
            let mut folder = job(id, "out", "b", state, [1, 2]);
            (folder["skipped"], folder["confirmed"]) = (json!(1), json!(false));
            hear(&mut desk, &[&folder]);
            assert_eq!(desk.bar.is_some(), state == "done", "{state}");
        }
        let bar = desk.bar.expect("it says so").text;
        assert_eq!(bar, w::sent_to("laptop", false, 1));
        // It ended before the app was opened.
        let mut desk = two();
        hear(&mut desk, &[&failed]);
        assert_eq!(says(&desk, "b")[2], "");
    }

    #[test]
    fn what_has_arrived_is_said_for_a_moment() {
        on_the_clock(two());
        let line = || ask(|desk| says(desk, "b"));
        let done = |id, files: u64, confirmed: bool| {
            let mut job = job(id, "out", "b", "done", [files, files]);
            job["confirmed"] = json!(confirmed);
            job
        };
        with(|desk| hear(desk, &[]));
        // From the menu of the file manager, and so small that nobody saw it move.
        with(|desk| hear(desk, &[&done(6, 1, true)]));
        assert_eq!(line(), ["1 file arrived", "", "tick", ""]);
        after(11);
        assert_eq!(line(), [""; 4]);
        with(|desk| hear(desk, &[&done(6, 1, true)]));
        assert_eq!(line(), [""; 4], "only once");
        // The numbers begin again with the service.
        with(|desk| {
            desk.lose(Away::Stopped);
            desk.is_there(Answers(
                Instant::now(),
                vec![("files", json!({ "transfers": [] }))],
            ));
            hear(desk, &[&done(1, 2, true)]);
        });
        assert_eq!(line()[0], "2 files arrived");
        after(11);
        // Two that waited together, one of them a folder. Without a word from the other side they are only sent.
        for (is_there, expected) in [
            (true, ["3 arrived", "", "tick", ""]),
            (false, ["3 sent", "", "files", ""]),
        ] {
            with(|desk| {
                ours(desk, 7, "b", &["a", "b"]);
                ours(desk, 8, "b", &["Holiday"]);
                desk.sent[1].folders = 1;
                hear(desk, &[&done(8, 1, is_there), &done(7, 2, true)]);
                assert!(desk.bar.is_none());
            });
            assert_eq!(line(), expected);
            after(11);
            assert_eq!(line(), [""; 4]);
        }
        with(|desk| {
            ours(desk, 9, "b", &["Holiday"]);
            desk.sent[0].folders = 1;
            hear(desk, &[&done(9, 1, true)]);
            let known = desk.known();
            let mut all = view(&known, &Open::Map).devices.into_iter();
            let screen = all.find(|d| d.id == "b").expect("shown");
            assert!(screen.there && screen.news && screen.sign == "folder");
            // The app says it on the page, too, and more can be sent.
            desk.open = Open::Device("b".into());
            let part = seen(desk);
            assert_eq!(part.said.running, "1 folder arrived");
            assert_eq!(part.said.send.act, Act::Send);
        });
    }

    /// It is told with the end of all, also if the folder came with an earlier try.
    #[test]
    fn what_was_left_out_is_told_when_all_is_there() {
        let mut desk = two();
        ours(&mut desk, 7, "b", &["Photos", "Holiday"]);
        let mut first = with_why(job(7, "out", "b", "failed", [1, 2]), "disk_full");
        first["skipped"] = json!(4);
        hear(&mut desk, &[&first]);
        assert!(desk.bar.is_none(), "it is not over");
        looked_at(&mut desk);
        desk.act(Act::Rest, "b");
        answer(&mut desk, Ok(json!({ "transfer": 8 })));
        hear(&mut desk, &[&job(8, "out", "b", "done", [1, 1]), &first]);
        assert_eq!(says(&desk, "b")[2], "tick");
        let bar = desk.bar.expect("it says so").text;
        assert_eq!(bar, w::sent_to("laptop", true, 4));
    }

    /// It says nothing of a file. The last one can be lost with the connection, and then it goes again.
    #[test]
    fn the_last_file_to_a_phone_is_in_doubt() {
        for (why, line, paths) in [
            ("broken_off", "Some may be missing", json!(["/x/b", "/x/c"])),
            (
                "peer_refused",
                "Some may be missing",
                json!(["/x/b", "/x/c"]),
            ),
            ("timeout", "Some may be missing", json!(["/x/b", "/x/c"])),
            ("no_answer", "Some may be missing", json!(["/x/b", "/x/c"])),
            ("cannot_read", "2 of 3 sent", json!(["/x/c"])),
            ("changed", "2 of 3 sent", json!(["/x/c"])),
            ("not_taken", "2 of 3 sent", json!(["/x/c"])),
            ("too_much_open", "2 of 3 sent", json!(["/x/c"])),
        ] {
            let mut desk = two();
            ours(&mut desk, 7, "b", &["a", "b", "c"]);
            let mut failed = with_why(job(7, "out", "b", "failed", [2, 3]), why);
            failed["confirmed"] = json!(false);
            hear(&mut desk, &[&failed]);
            assert_eq!(says(&desk, "b")[1], line);
            looked_at(&mut desk);
            desk.act(Act::Rest, "b");
            assert_eq!(desk.tried[0].1["paths"], paths);
        }
        let mut desk = two();
        ours(&mut desk, 7, "b", &["a", "b", "c"]);
        let mut stopped = job(7, "out", "b", "cancelled", [2, 3]);
        stopped["confirmed"] = json!(false);
        hear(&mut desk, &[&stopped]);
        assert_eq!(says(&desk, "b")[1], "2 of 3 sent");
        // The service here dies. What a computer has confirmed is there, and no tick is left without an end.
        for (confirmed, left) in [(true, 0), (false, 1)] {
            let mut desk = two();
            ours(&mut desk, 7, "b", &["a", "b", "c"]);
            let mut last = job(7, "out", "b", "running", [3, 3]);
            last["confirmed"] = json!(confirmed);
            hear(&mut desk, &[&last]);
            desk.lose(Away::Stopped);
            let files = desk.sent.iter().map(|sent| sent.files.len());
            assert_eq!(files.sum::<usize>(), left);
            assert_eq!(desk.sent.len(), left);
        }
    }

    /// The first is there long before the second one ends.
    #[test]
    fn what_waited_together_is_told_together() {
        on_the_clock(two());
        let line = || ask(|desk| says(desk, "b"));
        for (gap, state) in [(5, "done"), (11, "done"), (11, "failed"), (11, "dies")] {
            with(|desk| {
                *desk = two();
                ours(desk, 7, "b", &["a", "b"]);
                ours(desk, 8, "b", &["c"]);
            });
            let first = job(7, "out", "b", "done", [2, 2]);
            let second = |state, done| job(8, "out", "b", state, [done, 1]);
            with(|desk| hear(desk, &[&second("running", 0), &first]));
            after(gap);
            assert_eq!(line()[2], "moves");
            with(|desk| match state {
                "done" => hear(desk, &[&second(state, 1), &first]),
                "failed" => hear(desk, &[&second(state, 0), &first]),
                _ => {
                    desk.lose(Away::Stopped);
                    desk.is_there(Answers(
                        Instant::now(),
                        vec![("files", json!({ "transfers": [] }))],
                    ));
                }
            });
            let is_done = state == "done";
            let told = if is_done {
                "3 files arrived"
            } else {
                "2 files arrived"
            };
            for _ in 0..3 {
                assert_eq!(line(), [told, "", "tick", ""], "{gap} {state}");
                after(3);
            }
            after(2);
            assert_eq!(line()[0], if is_done { "" } else { "Not finished" });
        }
        // One was stopped, and the next one took its time.
        with(|desk| {
            *desk = two();
            ours(desk, 7, "b", &["a", "b"]);
            ours(desk, 8, "b", &["c"]);
        });
        let first = job(7, "out", "b", "cancelled", [1, 2]);
        for (state, done) in [("running", 0), ("done", 1)] {
            let second = job(8, "out", "b", state, [done, 1]);
            with(|desk| hear(desk, &[&second, &first]));
            assert_eq!(line()[2], if done == 0 { "moves" } else { "tick" });
            after(11);
        }
        assert_eq!(line(), [""; 4]);
        // A link goes there while the moment ends.
        with(|desk| {
            *desk = two();
            ours(desk, 7, "b", &["a"]);
            let first = job(7, "out", "b", "done", [1, 1]);
            hear(desk, &[&first]);
        });
        after(6);
        let mut link = job(8, "out", "b", "running", [0, 1]);
        link["kind"] = json!("link");
        with(|desk| hear(desk, &[&link]));
        after(6);
        with(|desk| hear(desk, &[]));
        after(11);
        assert_eq!(line(), [""; 4]);
    }

    #[test]
    fn each_device_has_its_own_number() {
        let mut desk = two();
        hear(&mut desk, &[]);
        let mut folder = job(3, "out", "c", "done", [1, 1]);
        folder["folders"] = json!([9]);
        let mut link = job(1, "out", "b", "done", [1, 1]);
        link["kind"] = json!("link");
        hear(
            &mut desk,
            &[&folder, &job(2, "out", "b", "done", [2, 2]), &link],
        );
        // Also when they are away again.
        for is_here in [true, false] {
            for (at, id, text) in [(0, "b", "2 files arrived"), (1, "c", "1 folder arrived")] {
                connected(&mut desk, at, is_here);
                assert_eq!(says(&desk, id), [text, "", "tick", ""]);
            }
        }
        let known = desk.known();
        let view = view(&known, &Open::Map);
        let all = view.devices.iter().chain(&view.shelf);
        let signs: Vec<_> = all.filter(|d| d.there).map(|d| d.sign.as_str()).collect();
        assert_eq!(signs, ["files", "folder"]);
        // A newer one takes the place of the old one.
        sleep(Duration::from_millis(3));
        let mut new = job(4, "out", "b", "done", [1, 1]);
        new["at"] = json!(now());
        hear(&mut desk, &[&new]);
        assert_eq!(says(&desk, "b")[0], "1 file arrived");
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
        let text = "2 of 3 arrived. Not enough room here. Weave leaves a part of the disk free. Make room, then try again.";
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

    #[test]
    fn what_may_come_has_a_moment_after_the_other_one_is_back() {
        on_the_clock(two());
        let line = || ask(|desk| says(desk, "b"));
        let mut first = with_why(job(7, "in", "b", "failed", [1, 3]), "broken_off");
        first["restMayCome"] = json!(true);
        let here = |on, all: &[&Value]| {
            with(|desk| {
                connected(desk, 0, on);
                hear(desk, all);
            });
        };
        here(false, &[&first]);
        after(60);
        assert_eq!(line()[..2], ["Disconnected", "1 of 3 arrived"]);
        // Back for a short time only: then it has the whole moment again.
        for is_long in [false, true] {
            here(true, &[&first]);
            after(2);
            assert_eq!(line(), ["2 may still come", "", "files", ""]);
            if !is_long {
                here(false, &[&first]);
                after(2);
                assert_eq!(line()[0], "Disconnected");
            }
        }
        after(2);
        let over = ["Not finished", "1 of 3 arrived", "cross", ""];
        assert_eq!(line(), over);
        with(|desk| hear(desk, &[&first]));
        let before = ask(|desk| desk.draws);
        after(600);
        assert_eq!(ask(|desk| desk.draws), before, "nothing looks for it");
        assert_eq!(line(), over);
        // It comes after all.
        first["restMayCome"] = json!(false);
        here(true, &[&job(8, "in", "b", "running", [0, 2]), &first]);
        assert_eq!(line()[2], "moves");
        here(true, &[&job(8, "in", "b", "done", [2, 2]), &first]);
        assert!(ask(|desk| desk.known().early.is_empty()));
    }

    /// One cannot be saved, and those behind it still come.
    #[test]
    fn who_gets_the_others_is_told_that_one_is_missing() {
        // It can hear of all at once: from a quick sender, or if it was put away.
        for (is_same_job, is_seen) in [(true, true), (true, false), (false, true)] {
            let mut desk = two();
            hear(&mut desk, &[]);
            let mut failed = with_why(job(7, "in", "b", "failed", [1, 4]), "cannot_write");
            failed["at"] = json!(5);
            let behind = |state, done| {
                let mut job = job(8, "in", "b", state, [done, 2]);
                job["at"] = json!(if is_same_job { 5 } else { 6 });
                job
            };
            if is_seen {
                hear(&mut desk, &[&failed]);
                assert_eq!(says(&desk, "b")[1], "1 of 4 arrived");
                hear(&mut desk, &[&behind("running", 0), &failed]);
            }
            hear(&mut desk, &[&behind("done", 2), &failed]);
            desk.came.clear();
            let expected = if is_same_job { "3 of 4 arrived" } else { "" };
            assert_eq!(says(&desk, "b")[1], expected);
        }
    }

    /// In both directions, and also if they only wait. A link is no file.
    #[test]
    fn the_settings_say_that_files_would_stop() {
        let mut desk = two();
        desk.open = Open::Settings;
        let mut link = job(7, "out", "b", "running", [0, 1]);
        link["kind"] = json!("link");
        for (jobs, stops) in [
            (vec![], false),
            (vec![job(7, "out", "b", "running", [0, 3])], true),
            (vec![job(7, "in", "b", "running", [0, 3])], true),
            (vec![job(7, "out", "b", "waiting", [0, 3])], true),
            (vec![job(7, "out", "b", "done", [3, 3])], false),
            (vec![job(7, "in", "b", "failed", [1, 3])], false),
            (vec![link], false),
        ] {
            hear(&mut desk, &jobs.iter().collect::<Vec<_>>());
            let lines = seen(&desk).lines;
            let says = |act| {
                let line = lines.iter().find(|line| line.press.act == act);
                line.expect("there").text.replace('\n', " ")
            };
            let [off, quits] = match stops {
                true => [
                    "Files are still on their way. They stop then.",
                    "Files are still on their way. If you quit now, they stop.",
                ],
                false => [
                    "Until you turn it on again. Files on their way stop then.",
                    "No device can reach you then. Files on their way stop.",
                ],
            };
            assert_eq!(
                [says(Act::Pause), says(Act::Quit)],
                [off, quits],
                "{jobs:?}"
            );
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
