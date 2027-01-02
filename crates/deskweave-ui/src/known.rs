// SPDX-License-Identifier: GPL-3.0-only
//! What the daemon said, and over it what only the app knows.
use super::*;

pub(super) fn bar(text: String, button: &str, of: &str) -> Problem {
    Problem {
        text: text.into(),
        press: answers::press(button, Act::Resume, of),
        ..Problem::default()
    }
}

impl Desk {
    /// What is not finished comes first. The question about the start comes once.
    fn note(&self, known: &Known) -> Note {
        if self.away.is_some() || known.paused {
            return Note::Nobody;
        }
        let computers = || {
            known
                .devices
                .iter()
                .filter(|d| d.here && d.kind != Kind::Phone)
        };
        let has_nothing = |d: &&Device| d.choices.iter().all(|c| c.1 == Switch::Off);
        if let Some(device) = computers().find(has_nothing) {
            return Note::Nothing(device.id.clone());
        }
        let is_on = |d: &&Device| {
            d.choices
                .iter()
                .any(|c| c.0 == "control" && c.1 != Switch::Off)
        };
        if self.all["kvm"]["why"] == "no_permission"
            && let Some(device) = computers().find(is_on)
        {
            return Note::Waits(device.id.clone());
        }
        let is_new = self.all["status"]["login_asked"] == false && known.at_login == Some(false);
        match is_new && !known.devices.is_empty() {
            true => Note::Login,
            false => Note::Nobody,
        }
    }

    /// What the daemon said, and over it what only this window knows.
    #[expect(
        clippy::too_many_lines,
        reason = "one thing after the other that only the window knows, then the choice of the bar"
    )]
    pub(super) fn known(&self) -> Known {
        let mut all = self.all.clone();
        let devices = all["devices"]["devices"].as_array_mut();
        for device in devices.into_iter().flatten().filter(|d| d.is_object()) {
            let busy = self.busy.iter().find(|b| device["id"] == b.id);
            if self.away.is_some() {
                device["connected"] = json!(false);
            } else if let Some(busy) = busy.filter(|b| b.they.is_array())
                && device["connected"] == false
            {
                device["connected"] = json!(true);
                device["theyAllow"] = busy.they.clone();
            }
        }
        if self.away.is_some() {
            all["kvm"]["state"] = Value::Null;
            all["kvm"]["lastEnd"] = Value::Null;
        }
        if all["kvm"]["lastEnd"] == self.lost {
            all["kvm"]["lastEnd"] = Value::Null;
        }
        let now = UNIX_EPOCH.elapsed().map_or(0, |t| t.as_secs());
        let mut known = answers::known(&all, now);
        known.devices.retain(|d| !self.hidden.contains(&d.id));
        for came in &self.came {
            for device in known.devices.iter_mut().filter(|d| d.id == came.from) {
                // Not always the first one: of the next files some can be here already.
                let is_it = |line: &mut Line| line.press.of == came.path.as_str();
                device.arrived = device.received.extract_if(.., is_it).collect();
                device.came = w::arrived(came.files, came.folders, true);
                // This computer has one line, and the newest is the last one.
                device.landed = (self.came.last() == Some(came)).then(|| {
                    let folder = came.lies_in.file_name().unwrap_or_default();
                    Landed {
                        line: w::landed(came.files, came.folders, &folder.to_string_lossy()),
                        is_folder: came.files == came.folders,
                        press: Press {
                            text: w::SHOW.into(),
                            act: Act::Reveal,
                            of: came.path.as_str().into(),
                            ..Press::default()
                        },
                    }
                });
            }
        }
        for busy in self.busy.iter().filter(|b| b.until.is_none()) {
            let device = known.devices.iter_mut().find(|d| d.id == busy.id);
            let choices = device.into_iter().flat_map(|d| &mut d.choices);
            for choice in choices.filter(|c| c.0 == busy.word) {
                choice.1 = if busy.off {
                    Switch::Stopping
                } else {
                    Switch::Working
                };
            }
        }
        if let Some(sending) = &mut known.sending {
            sending.is_new = self.is_new();
        }
        if let (Some(sending), Some((_, since, before))) = (&mut known.sending, self.speed) {
            let transfer = answers::transfer(&self.all).unwrap_or(&Value::Null);
            let number = |v: &Value| v.as_f64().unwrap_or(0.0);
            let done = number(&transfer["bytesDone"]);
            let rest = (number(&transfer["bytes"]) - done).max(0.0);
            let time = since.elapsed().as_secs_f64();
            // Not while it counts, or while it is saved there.
            let is_moving = sending.how == w::IS_MOVING && transfer["bytes"].is_u64();
            if is_moving && done > before && time >= 1.0 {
                let seconds = (rest / (done - before) * time).round() as u64;
                sending.how = w::left(self.still(transfer, &known.devices), seconds);
            }
            // Of a transfer that this window did not start, only the sums are known.
            if let Some(Sent { files, .. }) = self.sent_as(&transfer["id"]) {
                sending.files = named(files, &transfer["folders"]);
            }
        }
        if self.away.is_some() {
            known.devices.iter_mut().for_each(|d| d.copied.clear());
        }
        known.early = self.early(&known.devices);
        // Not both.
        let waits = |s: &mut Sending| {
            s.how == w::IS_WAITING && !s.incoming && known.early.iter().any(|it| it.of == s.to)
        };
        known.sending.take_if(waits);
        if let Some((text, _)) = &self.copied {
            for line in known.devices.iter_mut().flat_map(|d| &mut d.copied) {
                (line.text, line.press.text) = (text.into(), w::HIDE.into());
                line.press.of = "hide".into();
            }
        }
        if let Some((of, _, image)) = &self.picture
            && self.copied_picture() == Some(of)
        {
            known.picture = image.clone();
        }
        let ended = self.ended.as_ref();
        known.ended = ended.and_then(|last| answers::ended(last, &known.devices));
        known.leaves = self.leaves;
        known.files_move = answers::files_move(&self.all);
        known.login_line = self.login_line();
        known.drag = self.drags.then(|| self.aimed_at(&known.devices));
        known.undo.clone_from(&self.undo);
        known.away = !matches!(self.away, None | Some(Away::Starting));
        let version = &self.all["status"]["version"];
        let is_pairing = matches!(self.open, Open::Pair(_));
        let is_alone =
            known.paused || known.no_network || matches!(known.undo, Some(Undo::Forgot(_)));
        known.bar = match &self.away {
            Some(Away::Starting) => (!self.opens).then(|| bar(w::STARTING.into(), "", "")),
            Some(Away::Ending) => Some(bar(w::ENDING.into(), "", "")),
            Some(Away::NotStarted(why)) if why == w::MOVE_FIRST => Some(bar(why.clone(), "", "")),
            #[cfg(windows)]
            Some(Away::NotStarted(why)) if [w::NOT_RAISED, w::NOT_BESIDE].contains(&&**why) => {
                Some(bar(why.clone(), "", ""))
            }
            Some(Away::Stopped) => Some(bar(w::NOT_RUNNING.into(), w::START, "start")),
            Some(Away::NotStarted(why)) => {
                let why = why.split(" (os error").next().unwrap_or_default();
                let text = format!("{} {why}", w::NOT_STARTED);
                Some(bar(text.trim_end().into(), w::TRY_AGAIN, "start"))
            }
            Some(Away::Silent) => Some(bar(format!("{}.", w::SILENT), w::TRY_AGAIN, "start")),
            Some(Away::Old) => Some(bar(w::OTHER_VERSION.into(), w::START_AGAIN, "restart")),
            None if self.bar.is_some() => self.bar.clone(),
            // To start again would break it off, and its page has other buttons. It is said after that.
            None if self.connects() => None,
            // First of all these: the daemon may be the new one.
            None if self.updated => Some(bar(w::UPDATED.into(), "", "")),
            None if version.is_string() && version != env!("CARGO_PKG_VERSION") => {
                Some(bar(w::OTHER_VERSION.into(), w::START_AGAIN, "restart"))
            }
            None if self.all["status"]["settings_unread"].is_string() => {
                let file = answers::text(&self.all["status"]["settings_unread"]);
                let text = format!("{} {file}", w::SETTINGS_UNREAD);
                Some(bar(text, w::START_AGAIN, "restart"))
            }
            None if is_alone || is_pairing || known.new_name.is_none() => None,
            None => Some(bar(w::NEW_NAME.into(), w::START_AGAIN, "restart")),
        };
        // It would break them off.
        if let Some(bar) = known.bar.as_mut().filter(|bar| bar.press.of == "restart")
            && answers::is_moving(&self.all)
        {
            bar.text = format!("{} {}", bar.text, w::FILES_FIRST).into();
            bar.press = answers::press("", Act::None, "");
        }
        known.walk = self.walk(&known);
        known.looking = self
            .ready()
            .map(|id| answers::other(&self.all, &id).name)
            .collect();
        known.note = self.note(&known);
        known
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::*;

    /// After an update the daemon of before goes on running.
    #[test]
    fn a_daemon_of_another_version_can_be_started_again() {
        let mut desk = beside();
        for (version, is_other) in [("0.0.9", true), (env!("CARGO_PKG_VERSION"), false)] {
            desk.all["status"] = json!({ "version": version });
            let bar = desk.known().bar.map(|bar| (bar.text, bar.press.of));
            let other = (w::OTHER_VERSION.into(), "restart".into());
            assert_eq!(bar, is_other.then_some(other), "{version}");
        }
        // Then this window is the old one, whatever version the daemon has.
        desk.updated = true;
        for version in ["99.0.0", env!("CARGO_PKG_VERSION")] {
            desk.all["status"] = json!({ "version": version });
            let bar = desk.known().bar.expect("a line");
            assert_eq!((&*bar.text, &*bar.press.text), (w::UPDATED, ""));
        }
    }

    #[test]
    fn in_a_disk_image_it_says_only_what_to_do() {
        let mut desk = Desk::new(slint::Weak::default(), channel().0);
        desk.lose(Away::NotStarted(w::MOVE_FIRST.into()));
        assert_eq!(desk.known().name, w::THIS_COMPUTER);
        let bar = desk.known().bar.expect("a bar");
        assert_eq!((&*bar.text, &*bar.press.text), (w::MOVE_FIRST, ""));
    }

    /// The whole sentence has room only without a button: the last words are what helps.
    #[cfg(windows)]
    #[test]
    fn without_its_service_it_says_only_what_to_do() {
        let mut desk = Desk::new(slint::Weak::default(), channel().0);
        desk.lose(Away::NotStarted(w::NOT_BESIDE.into()));
        let bar = desk.known().bar.expect("a bar");
        assert_eq!((&*bar.text, &*bar.press.text), (w::NOT_BESIDE, ""));
    }

    #[test]
    fn a_second_switch_while_the_link_starts_again() {
        let mut desk = beside();
        desk.first()["offers"] = json!(["clipboard", "files"]);
        desk.first()["theyAllow"] = json!(["clipboard"]);
        desk.act(Act::Choice, "files off");
        let choices = &desk.known().devices[0].choices;
        assert!(choices.contains(&("files", Switch::Stopping)));
        let there = desk.first();
        (there["connected"], there["theyAllow"]) = (json!(false), Value::Null);
        desk.act(Act::Choice, "clipboard off");
        desk.busy.remove(0);
        assert!(desk.known().devices[0].here, "nothing flickers");
    }

    #[test]
    fn damaged_settings_name_their_file() {
        let mut desk = desk(Step::Open, json!({}));
        desk.open = Open::Settings;
        assert!(desk.known().bar.is_none());
        desk.all["status"]["settings_unread"] = json!("/home/ann/config.json");
        let bar = desk.known().bar.expect("a line");
        assert!(bar.text.ends_with(": /home/ann/config.json") && bar.press.of == "restart");
    }

    /// All pages where nothing goes on say it, so also the first one, which comes by itself while nobody is connected. Only
    /// the way back stays beside it. From the number on it waits, but what has gone wrong is said.
    #[test]
    fn to_start_again_breaks_no_connecting_off() {
        for (status, says) in [
            (
                json!({ "version": "0.0.9" }),
                ("Start Weave again", "Another version still runs."),
            ),
            (
                json!({ "settings_unread": "/a" }),
                (
                    "The settings cannot be read",
                    "No change is saved. Repair or delete this file, then start again:\n/a",
                ),
            ),
        ] {
            // Another one is connected.
            let mut desk = desk(Step::Open, json!({ "id": "c", "paired": true }));
            desk.all["status"] = status;
            let mut check = |step, is_said| {
                desk.open = Open::Pair(step);
                let show = |desk: &Desk| view(&desk.known(), &desk.open).scene;
                let scene = show(&desk);
                assert_eq!((&*scene.title, &*scene.text) == says, is_said, "{step:?}");
                assert!(!is_said || scene.field.is_none(), "{step:?}");
                let page = deskweave_ui::walk::scene(&desk.known(), step);
                let own = page.presses;
                if is_said {
                    let back = own.iter().filter(|press| press.text == w::walk::BACK);
                    let back = back.map(|press| press.of.to_string());
                    let all: Vec<_> = std::iter::once("restart".to_owned()).chain(back).collect();
                    let there = scene.presses.iter().map(|press| press.of.to_string());
                    assert_eq!(there.collect::<Vec<_>>(), all, "{step:?}");
                    assert_eq!(
                        all.len(),
                        1 + usize::from(step != Step::Unfinished),
                        "{step:?}"
                    );
                } else {
                    assert!(scene.presses == own, "{step:?}");
                }
                // The app itself was replaced. That waits just as long, and the page keeps its own buttons.
                desk.updated = true;
                let scene = show(&desk);
                let updated = ("Weave was updated", "Close it and open it again.");
                assert_eq!(
                    (&*scene.title, &*scene.text) == updated,
                    is_said,
                    "{step:?}"
                );
                assert!(
                    scene.presses == own && scene.field == page.field,
                    "{step:?}"
                );
                desk.bar = Some(bar(w::NOT_COPIED.into(), "", ""));
                let scene = show(&desk);
                assert_eq!((scene.title, &*scene.text), (page.title, w::NOT_COPIED));
                (desk.updated, desk.bar) = (false, None);
            };
            for step in [
                Step::Open,
                Step::Nothing,
                Step::Address,
                Step::Offline,
                Step::Gone,
                Step::Unfinished,
            ] {
                check(step, true);
            }
            for step in [
                Step::Seen,
                Step::Many,
                Step::Code,
                Step::Share,
                Step::Allow,
                Step::Stands,
                Step::Desktop,
                Step::Go,
                Step::Over,
                Step::Back,
                Step::Unheard,
            ] {
                check(step, false);
            }
        }
    }

    /// Without its button the line would have a title that nobody can follow: so the page keeps its own.
    #[test]
    fn while_files_arrive_the_page_keeps_its_title() {
        for status in [
            json!({ "version": "0.0.9" }),
            json!({ "settings_unread": "/a" }),
        ] {
            let mut desk = desk(Step::Open, json!({ "id": "c", "paired": true }));
            desk.all["status"] = status;
            desk.all["files"] = json!({ "transfers": [{ "direction": "in", "state": "running" }] });
            let scene = view(&desk.known(), &desk.open).scene;
            assert_eq!(scene.title, w::walk::OPEN_THERE);
            assert!(scene.text.ends_with(w::FILES_FIRST), "{}", scene.text);
        }
    }

    #[test]
    fn a_new_name_waits_for_the_files() {
        let mut desk = desk(Step::Open, json!({}));
        desk.open = Open::Settings;
        desk.all["settings"] = json!({ "name": "desk", "newName": "Studio" });
        let bar = desk.known().bar.expect("a line");
        assert_eq!((&*bar.text, &*bar.press.of), (w::NEW_NAME, "restart"));
        // That is no reason to start again before the first one is connected.
        desk.open = Open::Pair(Step::Open);
        assert!(desk.known().bar.is_none());
        desk.open = Open::Settings;
        desk.all["files"] = json!({ "transfers": [{ "direction": "in", "state": "running" }] });
        let bar = desk.known().bar.expect("a line");
        assert!(
            bar.text.ends_with(w::FILES_FIRST) && bar.press == answers::press("", Act::None, "")
        );
        assert_eq!(desk.known().name, "desk", "others still see this one");
        // Everything else is more important.
        let press = |desk: &Desk| view(&desk.known(), &desk.open).bar.press.act;
        let mut device = asks("");
        device["paired"] = json!(true);
        let gone = answers::known(&json!({ "devices": { "devices": [device] } }), 0);
        desk.all["status"]["addresses"] = json!([]);
        desk.all["devices"]["devices"] = json!([{ "id": "b", "name": "b", "paired": true }]);
        let text = view(&desk.known(), &desk.open).bar.text;
        assert_eq!(text, w::NO_NETWORK, "nobody is there");
        desk.undo = Some(Undo::Forgot(gone.devices[0].clone().into()));
        assert_eq!(press(&desk), Act::Undo);
        desk.undo = None;
        desk.all["devices"]["paused"] = json!(true);
        assert_eq!(press(&desk), Act::Resume);
    }

    #[test]
    fn a_lost_connection_can_be_put_away_until_the_next_one() {
        let mut desk = beside_with(json!({ "kvm-send": "on" }));
        desk.first()["offers"] = json!(["control"]);
        let end = |at: u64| json!({ "lastEnd": { "why": "lost", "device": "b", "at": at } });
        let now = UNIX_EPOCH.elapsed().expect("a clock").as_secs();
        desk.all["kvm"] = end(now - 1);
        let problem = |desk: &Desk| desk.known().devices[0].problem.clone();
        let press = problem(&desk).expect("it was lost").press;
        desk.act(press.act, &press.of);
        assert!(problem(&desk).is_none());
        desk.all["kvm"] = end(now);
        assert!(problem(&desk).is_some());
        desk.away = Some(Away::Stopped);
        assert!(problem(&desk).is_none(), "the reason is not over there");
        let view = view(&desk.known(), &desk.open);
        assert!(view.devices.iter().chain(&view.shelf).all(|d| !d.gone));
    }

    /// The button for what lies with this computer works on its own page, as on the page of a device.
    #[test]
    fn the_desktop_is_asked_again_from_the_page_of_this_computer() {
        for page in [Open::Settings, Open::Device("b".into())] {
            let mut desk = beside_with(json!({ "kvm-send": "on" }));
            desk.first()["offers"] = json!(["control"]);
            desk.all["kvm"] = json!({ "captureWhy": "portal_refused" });
            desk.open = page;
            let press = view(&desk.known(), &desk.open).right.said.problem.press;
            desk.act(press.act, &press.of);
            let args = json!({ "id": "b", "features": ["control"] });
            assert_eq!(desk.tried[0], ("deny", args));
        }
    }

    /// The link starts again after a change; until then nothing flickers.
    #[test]
    fn a_switch_keeps_the_device_here() {
        let device = json!({ "id": "b", "name": "laptop", "type": "laptop", "paired": true,
            "connected": false, "offers": ["files"], "features": { "files-send": "on" } });
        let mut desk = desk(Step::Open, device);
        let busy = |until| Busy {
            off: false,
            id: "b".into(),
            word: "files".into(),
            they: json!(["files-send"]),
            until,
        };
        assert!(!desk.known().devices[0].here);
        desk.busy = vec![busy(None)];
        assert!(desk.known().devices[0].here);
        assert_eq!(desk.known().devices[0].choices[0].1, Switch::Working);
        desk.busy = vec![busy(Some(Instant::now()))];
        assert!(desk.known().devices[0].here);
        assert_eq!(desk.known().devices[0].choices[0].1, Switch::On);
        desk.away = Some(Away::Stopped);
        assert!(!desk.known().devices[0].here);
    }
}
