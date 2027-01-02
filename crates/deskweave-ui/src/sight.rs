// SPDX-License-Identifier: GPL-3.0-only
//! Looking at a screen: what the app asks and answers. The service decides, and says how it stands.
use super::*;

impl Desk {
    /// `of`: what to do, and mostly the session that it was shown for, see `Sight::press`.
    pub(super) fn sight(&mut self, id: &str, of: &str) {
        let (what, session) = of.split_once(' ').unwrap_or((of, ""));
        let session = session
            .split_once(' ')
            .and_then(|(number, id)| Some((number.parse::<u64>().ok()?, id)));
        let args = match (what, session) {
            ("stay", _) => return self.leaves = false,
            ("ask", _) => match self.words(id) {
                Ok((scale, words)) => {
                    let app = self.app.upgrade();
                    let dark = app.is_some_and(|app| app.global::<Look>().get_dark());
                    json!({ "do": what, "id": id, "scale": scale, "dark": dark, "words": words })
                }
                Err(e) => return self.explain("", &e.to_string()),
            },
            (_, None) => json!({ "do": what, "id": id }),
            ("once" | "always" | "no", Some(session)) if !self.has_read(session) => return,
            (_, Some((number, id))) => json!({ "do": what, "id": id, "number": number }),
        };
        self.ended = None;
        self.press(vec![("screen", args)], |desk, mut said| {
            // It ended by itself just before, and that is to be seen.
            said.retain(
                |said| !matches!(said, Err(no) if ["over", "too_early"].contains(&&*no.why)),
            );
            desk.complain(said);
        });
    }

    /// The sentences of the view as pictures, for the screen where the app is.
    fn words(&self, id: &str) -> Result<(f32, Value), slint::PlatformError> {
        let Some(app) = self.app.upgrade() else {
            return Ok((1.0, json!({})));
        };
        let scale = (app.window().scale_factor()).min(deskweave_ui::letters::LARGEST);
        let name = answers::other(&self.all, id).name;
        let words = deskweave_ui::letters::drawn(&name, scale)?;
        Ok((scale, json!(words)))
    }

    /// Who presses just when the question comes has not read it.
    fn has_read(&self, (number, id): (u64, &str)) -> bool {
        matches!(&self.question, Some((of, device, Some(at)))
            if *of == number && device == id && at.elapsed() >= SEEN)
    }

    /// The service counts from the moment when the question can be read. Called whenever something was drawn.
    pub(super) fn show_question(&mut self) {
        let sight = answers::sight(&self.all["screen"]);
        let asks = sight.filter(|it| it.shows && it.stage == Stage::Asks);
        let Some((number, id)) = asks.map(|it| (it.number, it.device)) else {
            self.question = None;
            return;
        };
        // Each computer counts its own questions.
        if matches!(&self.question, Some((of, device, _)) if *of == number && *device == id) {
            return;
        }
        // `minimized`: Wayland does not say it.
        let is_away = |app: App| !app.window().is_visible() || app.window().is_minimized();
        if self.minimized || self.app.upgrade().is_some_and(is_away) {
            // It is on its way to the front, and not every desktop says when it is there.
            return draw_after(SEEN);
        }
        self.question = Some((number, id.clone(), None));
        let shown = json!({ "do": "shown", "id": id, "number": number });
        self.press(vec![("screen", shown)], move |desk, _| {
            if let Some((of, device, at)) = &mut desk.question
                && *of == number
                && *device == id
            {
                *at = Some(Instant::now());
            }
        });
    }

    /// Something new was said of the screens. `was`: what was said before.
    pub(super) fn see_end(&mut self, was: &Value) {
        let screen = &self.all["screen"];
        // As long as the sign stands, this waits.
        let is_said = |it: &Value| it["now"].is_object() || it["sign"].is_object();
        if is_said(screen) {
            self.ended = None;
        } else if screen["last"].is_object()
            // The reason comes first, while the programs still end. A short one is not seen before.
            && (is_said(was) || was.is_object() && screen["last"] != was["last"])
        {
            let last = screen["last"].clone();
            // Until somebody can ask again, or has read it.
            let time = Duration::from_secs(last["again"].as_u64().unwrap_or(0)).max(WARNED);
            self.ended = Some(last.clone());
            later(time, move |desk| {
                desk.ended.take_if(|ended| *ended == last);
            });
        }
        let is_sign = answers::sight(&self.all["screen"]).is_some_and(|it| it.leave_open);
        self.leaves &= is_sign;
    }

    /// Whether closing has to ask first, as only the app says who sees this screen. It asks once.
    pub(super) fn asks_to_stay(&mut self) -> bool {
        let sight = answers::sight(&self.all["screen"]);
        let is_sign = sight.is_some_and(|it| it.shows && it.stage == Stage::On && it.leave_open);
        is_sign && !std::mem::replace(&mut self.leaves, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::*;
    use deskweave_core::screen_line::{ENDS, LOST, NOES};

    /// A session with "b", of which the service says this.
    fn with(stage: &str, more: Value) -> Desk {
        let mut desk = beside_with(json!({ "screen-show": "on", "screen-look": "on" }));
        desk.first()["offers"] = json!(["screen-show", "screen-look"]);
        desk.first()["theyAllow"] = json!(["screen-show", "screen-look"]);
        let mut now = json!({ "number": 7, "device": "b", "stage": stage, "leaveOpen": false });
        for (key, value) in more.as_object().expect("an object") {
            now[key] = value.clone();
        }
        desk.hears("screen", json!({ "now": now, "last": null }));
        desk
    }
    fn shown(desk: &Desk) -> View {
        view(&desk.known(), &desk.open)
    }
    /// An eye only on the screen that was asked, and never while that computer looks here.
    #[test]
    fn the_eye_is_on_the_screen_that_was_asked() {
        let stages = [
            "question", "asked", "waits", "no_sign", "starts", "connects", "on", "ends",
        ];
        let map = |desk: &mut Desk| {
            desk.open = Open::Map;
            let mut other = desk.first().clone();
            other["id"] = json!("c");
            desk.add(other);
            desk.all["kvm"] = json!({ "neighbours": { "right": "b", "left": "c" } });
            let view = shown(desk);
            let all = view.devices.iter().chain(&view.shelf);
            let eyes = all
                .filter(|d| d.sign == "screen")
                .map(|d| (&*d.id, &*d.line));
            let eyes: Vec<_> = eyes.map(|(id, line)| format!("{id} {line}")).collect();
            (eyes, view.sight.press.text.to_string())
        };
        let asked = || vec![format!("b {}", w::WAITS_FOR_ANSWER)];
        for stage in stages {
            for (shows, seen) in [(false, false), (true, false), (true, true)] {
                let desk = &mut with(stage, json!({ "shows": shows, "seen": seen }));
                let (eyes, button) = map(desk);
                if !shows && ["asked", "waits"].contains(&stage) {
                    assert_eq!((eyes, &*button), (asked(), w::CANCEL), "{stage}");
                } else {
                    assert!(eyes.is_empty(), "{stage} {shows} {seen}: {eyes:?}");
                }
            }
        }
        // Files and what somebody has to do there come first, and without a place there is only the bar.
        let desk = &mut with("waits", json!({ "shows": false }));
        assert_eq!(map(desk).0, asked());
        let mut known = desk.known();
        let eyes = |known: &Known| {
            let view = view(known, &Open::Map);
            assert_eq!(view.sight.press.text, w::CANCEL);
            let all = view.devices.iter().chain(&view.shelf);
            all.filter(|d| d.sign == "screen").count()
        };
        assert_eq!(eyes(&known), 1);
        let takes: [fn(&mut Known); 4] = [
            |k| k.devices[0].emergency = true,
            |k| k.devices[0].came = w::arrived(1, 0, true),
            |k| {
                k.sending = Some(Sending {
                    to: "b".into(),
                    ..Sending::default()
                });
            },
            |k| k.devices[0].place = Place::Nowhere,
        ];
        for (at, take) in takes.into_iter().enumerate() {
            let before = known.clone();
            take(&mut known);
            assert_eq!(eyes(&known), 0, "{at}");
            known = before;
        }
    }

    fn last(desk: &mut Desk, why: &str, shows: bool, again: Option<u64>) {
        let mut last = json!({ "number": 7, "device": "b", "shows": shows, "why": why });
        if let Some(again) = again {
            last["again"] = json!(again);
        }
        desk.hears("screen", json!({ "now": null, "last": last }));
    }

    #[test]
    fn the_question_counts_from_when_it_can_be_read() {
        let mut desk = with("question", json!({ "shows": true }));
        let question = shown(&desk).question;
        let presses = question.presses.iter().map(|p| (&*p.text, &*p.of, p.main));
        let three = [
            ("Once", "once 7 b", false),
            ("Always", "always 7 b", false),
            ("No", "no 7 b", false),
        ];
        assert!(presses.eq(three), "none stands out");
        desk.act(Act::Sight, "once 7 b");
        assert!(desk.tried.is_empty(), "nobody has seen it yet");
        desk.show_question();
        desk.show_question();
        let once = ("screen", json!({ "do": "shown", "id": "b", "number": 7 }));
        assert_eq!(desk.tried, [once], "it is said one time");
        desk.act(Act::Sight, "always 7 b");
        assert_eq!(desk.tried.len(), 1, "the service has not heard of it");
        answer(&mut desk, Ok(json!({})));
        desk.act(Act::Sight, "always 7 b");
        assert_eq!(desk.tried.len(), 1, "nobody reads so fast");
        desk.question = Some((7, "b".into(), Instant::now().checked_sub(SEEN)));
        desk.act(Act::Sight, "always 6 b");
        assert_eq!(desk.tried.len(), 1, "that was another one");
        desk.act(Act::Sight, "always 7 c");
        assert_eq!(desk.tried.len(), 1, "that one has the same number");
        desk.act(Act::Sight, "always 7 b");
        assert_eq!(
            desk.tried[1],
            ("screen", json!({ "do": "always", "id": "b", "number": 7 }))
        );
    }

    /// As long as the app is not on the screen, nobody has read the question.
    #[test]
    fn the_question_waits_while_the_app_is_away() {
        i_slint_backend_testing::init_no_event_loop();
        let app = App::new().expect("a window");
        let mut desk = with("question", json!({ "shows": true }));
        desk.minimized = true;
        desk.show_question();
        assert!(desk.tried.is_empty());
        desk.minimized = false;
        desk.app = app.as_weak();
        desk.show_question();
        assert!(desk.question.is_none(), "it is not on the screen yet");
        desk.app = slint::Weak::default();
        desk.show_question();
        assert_eq!(desk.tried.len(), 1);

        desk.app = app.as_weak();
        app.show().expect("a window");
        // It comes to the front, maybe with the pointer over an answer.
        let after = |ms| {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
            app.global::<deskweave_ui::Do>().invoke_waits(false)
        };
        after(20); // it has got its size
        assert!(!after(1000));
        desk.hear(News::Front);
        assert!(after(20));
        assert!(!after(1000));
        desk.minimized = true;
        desk.is_back();
        assert!(after(20) && !desk.minimized);
    }

    /// On its own page, on every other one, and on the map.
    #[test]
    fn who_looks_is_always_said_and_one_press_ends_it() {
        for stage in ["starts", "on", "ends"] {
            let mut desk = with(
                stage,
                json!({ "shows": true, "seen": true, "since": "10:38" }),
            );
            let id = "b".to_owned();
            for open in [
                Open::Map,
                Open::Settings,
                Open::Device(id.clone()),
                Open::Edit(id),
                Open::Pair(Step::Open),
            ] {
                desk.open = open.clone();
                let view = shown(&desk);
                let signs = [&view.sight, &view.right.said.sight].map(|it| it.title.to_string());
                let sign = w::sees("laptop", 1);
                assert!(
                    signs.iter().filter(|it| **it == sign).count() == 1,
                    "{signs:?} {stage}"
                );
                desk.tried.clear();
                let press = if view.sight.title.is_empty() {
                    view.right.said.sight.press
                } else {
                    view.sight.press
                };
                desk.act(press.act, &press.of);
                assert_eq!(
                    desk.tried,
                    [("screen", json!({ "do": "stop", "id": "b", "number": 7 }))]
                );
            }
            desk.open = Open::Map;
            let view = shown(&desk);
            let seen: Vec<_> = view
                .devices
                .iter()
                .chain(&view.shelf)
                .filter(|d| d.has_inside)
                .collect();
            assert!(seen.len() == 1 && seen[0].id == "b");
        }
        // Neither who is away nor who is forgotten looks without a sign.
        let mut desk = with(
            "on",
            json!({ "shows": true, "seen": true, "since": "10:38" }),
        );
        desk.open = Open::Device("b".into());
        desk.first()["connected"] = json!(false);
        assert_eq!(shown(&desk).sight.title, w::sees("laptop", 1));
        desk.all["devices"] = json!({ "devices": [] });
        assert_eq!(shown(&desk).sight.title, w::sees("", 1));
        // Without a time zone there is no time, and the sign stands all the same.
        let mut desk = with(
            "on",
            json!({ "shows": true, "seen": true, "leaveOpen": true }),
        );
        desk.open = Open::Map;
        let sign = shown(&desk).sight;
        assert_eq!(
            (sign.title, sign.text),
            (w::sees("laptop", 1).into(), w::leave_open("laptop").into())
        );
        for (screens, says) in [(2, " sees both screens"), (3, " sees all 3 screens")] {
            let mut desk = with(
                "on",
                json!({ "shows": true, "seen": true, "screens": screens }),
            );
            desk.open = Open::Map;
            let title = shown(&desk).sight.title;
            assert!(title.contains("laptop") && title.ends_with(says), "{title}");
        }
        // Just over: the same sign, until the service says no more of it. Older ones never do.
        let sign = json!({ "number": 7, "device": "b", "shows": true, "stage": "ends", "seen": true, "since": "10:38", "leaveOpen": false });
        let ended = json!({ "number": 7, "device": "b", "shows": true, "why": "closed" });
        let asks = |stage| json!({ "number": 8, "device": "b", "shows": true, "stage": stage, "seen": false, "leaveOpen": false });
        desk.hears(
            "screen",
            json!({ "now": null, "last": ended, "sign": sign }),
        );
        let said = shown(&desk).sight;
        assert_eq!(
            (&*said.title, &*said.text, &*said.press.of),
            (&*w::sees("laptop", 1), &*w::since("10:38"), "stop 7 b")
        );
        assert!(!desk.asks_to_stay(), "nobody looks any more");
        // Its name stays, also if it is not in the list any more, or has another name there.
        let named = |device: &str| {
            let mut sign = sign.clone();
            (sign["name"], sign["device"]) = (json!("Desk"), json!(device));
            json!({ "now": null, "last": null, "sign": sign })
        };
        for device in ["b", "gone"] {
            desk.hears("screen", named(device));
            assert_eq!(shown(&desk).sight.title, w::sees("Desk", 1), "{device}");
        }
        // It looks again: no gap before that begins. A question comes first.
        desk.hears(
            "screen",
            json!({ "now": asks("starts"), "last": null, "sign": sign }),
        );
        assert_eq!(shown(&desk).sight.title, w::sees("laptop", 1));
        desk.hears(
            "screen",
            json!({ "now": asks("question"), "last": null, "sign": sign }),
        );
        let view = shown(&desk);
        assert_eq!(
            (&*view.sight.title, &*view.question.title),
            ("", &*w::wants_to_see("laptop"))
        );
        // That it failed is said when the sign is over.
        let broken = json!({ "number": 7, "device": "b", "shows": true, "why": "broken" });
        desk.hears(
            "screen",
            json!({ "now": null, "last": broken, "sign": sign }),
        );
        assert!(desk.known().ended.is_none());
        desk.hears("screen", json!({ "now": null, "last": broken }));
        assert!(desk.known().ended.is_some() && shown(&desk).sight.title.is_empty());
        // It has not begun, so nothing says that it has.
        let desk = with("starts", json!({ "shows": true }));
        assert_eq!(shown(&desk).sight.title, "");
    }

    #[test]
    fn it_asks_there_and_can_be_cancelled() {
        let mut desk = with("asked", json!({}));
        desk.hears("screen", json!({ "now": null, "last": null }));
        desk.open = Open::Device("b".into());
        let see = shown(&desk).right.said.see;
        desk.act(see.act, &see.of);
        assert_eq!(desk.tried[0].1["do"], "ask");
        assert_eq!(desk.tried[0].1["id"], "b");
        assert_eq!(desk.tried[0].1["dark"], false);
        let waits = w::waits_for("laptop");
        for (stage, title, line, button) in [
            ("waits", &waits, w::MAY_HAVE_TO, w::CANCEL),
            ("starts", &waits, w::A_MOMENT, w::CANCEL),
            ("on", &w::looks_at("laptop"), "", w::CLOSE),
        ] {
            desk.all["screen"] =
                json!({ "now": { "number": 7, "device": "b", "shows": false, "stage": stage } });
            let said = shown(&desk).right.said;
            assert_eq!(said.sight.title, title, "{stage}");
            assert_eq!((&*said.sight.text, &*said.sight.press.text), (line, button));
            assert_eq!(
                said.sight.press.of, "close 7 b",
                "Stop is for who sees this screen"
            );
            assert_eq!(said.see.text, "", "one at a time");
        }
        // Without the right, or while the other one does not allow it, there is nothing to press.
        desk.all["screen"] = Value::Null;
        desk.first()["theyAllow"] = json!(["screen-look"]);
        assert_eq!(shown(&desk).right.said.see.text, "");
    }

    #[test]
    fn a_no_is_said_until_somebody_can_ask_again() {
        let mut desk = with("waits", json!({}));
        desk.open = Open::Device("b".into());
        last(&mut desk, "no", false, Some(100));
        on_the_clock(desk);
        let said = || ask(|desk| shown(desk).right.said.problem);
        let no = w::ended("no", "laptop", false, false, None).expect("it is told");
        assert_eq!(said().title, no.0);
        assert_eq!(said().text, "You can ask again in 2 minutes.");
        after(99);
        assert_eq!(said().title, no.0);
        after(2);
        assert_eq!(said().title, "");
    }

    #[test]
    fn an_old_end_is_not_told_and_who_ended_it_knows_it() {
        let mut desk = beside();
        last(&mut desk, "no", false, None);
        assert!(
            desk.known().ended.is_none(),
            "it was over before the app was opened"
        );
        // Who said what, and nobody is blamed for a no that nobody said.
        for (why, again, title, text) in [
            (
                "no",
                Some(60),
                "laptop did not say yes",
                "You can ask again in a minute.",
            ),
            (
                "stopped",
                Some(240),
                "laptop stopped it",
                "You can ask again in 4 minutes.",
            ),
            ("stopped", None, "laptop does not show it any more", ""),
            // Who has closed its own question can only ask again a moment later.
            (
                "closed",
                Some(4),
                "laptop was asked just now",
                "You can ask again in a minute.",
            ),
            (
                "no_answer",
                Some(3600),
                "Nobody at laptop answered",
                "You can ask again in an hour.",
            ),
        ] {
            let said = w::ended(why, "laptop", false, false, again).expect("it is told");
            let plain = said.0.replace(['\u{2068}', '\u{2069}'], "");
            assert_eq!((&*plain, &*said.1), (title, text));
        }
        for (why, shows, is_told) in [
            ("closed", false, false),
            ("stopped", false, true),
            ("no_answer", false, true),
            ("no_answer", true, false),
            ("no_view", false, true),
            ("locked_home", false, true),
            ("locked_home", true, false),
            ("stopped", true, false),
            ("no", true, false),
            ("nothing_to_show", true, true),
            ("something_new", false, true),
        ] {
            let mut desk = with("on", json!({ "shows": shows }));
            let mut ends = desk.all["screen"].clone();
            ends["now"]["stage"] = json!("ends");
            ends["last"] = json!({ "number": 7, "device": "b", "shows": shows, "why": why });
            desk.hears("screen", ends);
            assert!(desk.known().ended.is_none(), "it has not ended yet");
            last(&mut desk, why, shows, None);
            assert_eq!(desk.known().ended.is_some(), is_told, "{why}");
        }
    }

    /// The service writes no other word: it looks each of them up in these lists.
    #[test]
    fn every_end_has_its_own_sentence() {
        let all = NOES.iter().chain(&ENDS).chain(&LOST);
        let unknown = w::ended("something_new", "laptop", false, false, None);
        for why in all {
            let told = w::ended(why, "laptop", false, false, None);
            match *why {
                "closed" | "unpaired" => assert_eq!(told, None, "whoever is here did it"),
                "broken" => assert_eq!(told, unknown, "nobody knows more"),
                _ => assert!(told.is_some() && told != unknown, "{why} has no sentence"),
            }
        }
        let title = |why: &str, asked: bool| {
            let mut desk = beside();
            let last =
                json!({ "number": 7, "device": "b", "shows": false, "why": why, "asked": asked });
            desk.hears("screen", json!({ "now": { "number": 7 }, "last": null }));
            desk.hears("screen", json!({ "now": null, "last": last }));
            desk.known().ended.expect("it is told").1.title.to_string()
        };
        for why in ["lost", "broken"] {
            assert_eq!(title(why, true), "The connection ended before an answer");
        }
        assert_eq!(title("lost", false), "The connection ended");
        // What is off here is not blamed on the other one, and the other way round.
        let line = |why| w::why(why).expect("a sentence").1;
        assert!(line("not_allowed").contains("“Its screen”"));
        assert!(line("not_there").contains("“Your screen” there"));
        let title = |why| w::ended(why, "laptop", false, false, None).expect("told").0;
        assert_eq!(title("forbidden"), "It was turned off here");
        assert!(title("not_there").ends_with(" does not allow it any more"));
        // Its question may be on either of the two.
        let line = |is_mac| {
            w::ended("silent", "laptop", false, is_mac, None)
                .expect("told")
                .1
        };
        assert!(line(true).contains("If macOS asked"));
        assert_eq!(
            line(false).contains("If macOS asked"),
            cfg!(target_os = "macos")
        );
    }

    /// Without an icon the app is the sign: closing it asks once, and then ends the picture.
    #[test]
    fn closing_the_sign_asks_once() {
        let sign = json!({ "shows": true, "seen": true, "since": "10:38", "leaveOpen": true });
        let mut desk = with("on", sign);
        desk.open = Open::Map;
        assert!(shown(&desk).sight.text.contains(&w::leave_open("laptop")));
        assert!(desk.asks_to_stay());
        let question = shown(&desk).question;
        assert_eq!(question.title, w::leave_open("laptop"));
        let stay = &question.presses[1];
        desk.act(stay.act, &stay.of);
        assert_eq!(shown(&desk).question.title, "");
        assert!(
            desk.asks_to_stay() && !desk.asks_to_stay(),
            "the second time it closes"
        );
        last(&mut desk, "stopped", true, None);
        assert!(
            !desk.leaves && !desk.asks_to_stay(),
            "nobody looks any more"
        );
        let mut desk = with(
            "on",
            json!({ "shows": true, "seen": true, "since": "10:38" }),
        );
        assert!(!desk.asks_to_stay(), "the icon says it");
    }

    #[test]
    fn always_is_shown_and_can_only_be_taken_away() {
        let mut desk = with("on", json!({}));
        desk.all["screen"] = Value::Null;
        let row = |desk: &Desk| {
            let rows = shown(desk).right.lines;
            rows.into_iter().find(|line| line.name == w::NEVER_ASKED)
        };
        desk.open = Open::Device("b".into());
        assert!(row(&desk).is_none());
        desk.first()["screenAlways"] = json!(true);
        let press = row(&desk).expect("a row").press;
        desk.act(press.act, &press.of);
        assert_eq!(
            desk.tried,
            [("screen", json!({ "do": "forget", "id": "b" }))]
        );
    }

    /// The one row without a name, and the row above it.
    fn last_look(desk: &Desk) -> Option<(String, String, Press)> {
        let rows = shown(desk).right.lines;
        let nameless = rows.iter().filter(|row| row.name.is_empty()).count();
        assert!(nameless < 2);
        let at = rows.iter().position(|row| row.name.is_empty())?;
        let above = at.checked_sub(1).map_or("", |above| &rows[above].name);
        let row = &rows[at];
        assert_eq!(row.icon, "");
        Some((above.to_owned(), row.text.to_string(), row.press.clone()))
    }

    #[test]
    fn when_it_last_looked_stands_below_what_it_may() {
        let mut desk = with("on", json!({}));
        desk.all["screen"] = Value::Null;
        desk.open = Open::Device("b".into());
        for nothing in [Value::Null, json!("today")] {
            desk.first()["lastLook"] = nothing;
            assert_eq!(last_look(&desk), None, "it never did");
        }
        // Of 1970, so it says the same on every day.
        desk.first()["lastLook"] = json!(212_400);
        let said = "Last looked on 3\u{a0}January 1970";
        let (this_screen, _) = w::choice("screen-look", true, false, None).expect("a row");
        for (always, offers, above) in [
            (false, json!(["screen-show", "screen-look"]), this_screen),
            (false, json!(["screen-look", "screen-show"]), this_screen),
            (true, json!(["screen-look", "screen-show"]), w::NEVER_ASKED),
            (true, json!(["screen-show"]), w::NEVER_ASKED),
        ] {
            desk.first()["screenAlways"] = json!(always);
            desk.first()["offers"] = offers;
            let (row, text, press) = last_look(&desk).expect("a line");
            assert_eq!((&*row, &*text, &*press.text), (above, said, ""));
        }
        // The administrator has locked it since then: the line is the last one.
        desk.first()["screenAlways"] = json!(false);
        desk.first()["offers"] = json!(["screen-show"]);
        let last = shown(&desk).right.lines.pop().expect("rows");
        let said = "Last looked at your screen on 3\u{a0}January 1970";
        assert_eq!((&*last.name, &*last.text), ("", said));
        desk.open = Open::Edit("b".into());
        assert_eq!(last_look(&desk), None);
    }

    #[test]
    fn who_looks_now_is_said_there_with_its_stop() {
        let sign = json!({ "shows": true, "seen": true, "since": "10:38" });
        for stage in ["starts", "on", "ends", "sign"] {
            let mut desk = with(stage, sign.clone());
            if stage == "sign" {
                let sign = desk.all["screen"]["now"].clone();
                desk.all["screen"] = json!({ "now": null, "last": null, "sign": sign });
                desk.all["screen"]["sign"]["stage"] = json!("ends");
            }
            desk.first()["lastLook"] = json!(212_400);
            desk.open = Open::Device("b".into());
            let (_, text, press) = last_look(&desk).expect("a line");
            let said = (&*text, &*press.text);
            assert_eq!(said, ("Looks at it now", "Stop"), "{stage}");
            desk.act(press.act, &press.of);
            let stop = json!({ "do": "stop", "id": "b", "number": 7 });
            assert_eq!(desk.tried, [("screen", stop)]);
            // It has just gone, and the sign stands above its page.
            desk.first()["connected"] = json!(false);
            let page = shown(&desk);
            assert!(
                page.right.said.text.ends_with("\nLooks at this screen now"),
                "{stage}"
            );
            assert_eq!(page.sight.press.text, "Stop");
            // It can go from one to the next, so the line names all that it can see.
            desk.all["screen"][if stage == "sign" { "sign" } else { "now" }]["screens"] = json!(3);
            let text = shown(&desk).right.said.text;
            assert!(text.ends_with("\nLooks at all 3 screens now"), "{text}");
        }
        // It asks, it shows its own, or another one looks: then the line is about the last time.
        for (stage, more) in [
            ("question", json!({ "shows": true })),
            ("on", json!({ "shows": false })),
            ("on", json!({ "shows": true, "seen": true, "device": "c" })),
        ] {
            let mut desk = with(stage, more);
            desk.open = Open::Device("b".into());
            assert_eq!(last_look(&desk), None);
            desk.first()["lastLook"] = json!(212_400);
            let line = last_look(&desk).expect("a line");
            assert_eq!(line.1, "Last looked on 3\u{a0}January 1970");
        }
    }

    /// Whoever comes home and finds the other one off wants to know it.
    #[test]
    fn when_it_last_looked_is_said_of_one_that_is_away() {
        let mut desk = with("on", json!({}));
        desk.all["screen"] = Value::Null;
        desk.open = Open::Device("b".into());
        desk.first()["connected"] = json!(false);
        desk.first()["screenAlways"] = json!(true);
        let text = |desk: &Desk| {
            let page = shown(desk).right;
            assert!(page.lines.is_empty(), "no row comes back for it");
            page.said.text.to_string()
        };
        let without = text(&desk);
        assert!(without.starts_with("Disconnected.") && !without.contains("looked"));
        desk.first()["lastLook"] = json!(212_400);
        let line = "\nLast looked at your screen on 3\u{a0}January 1970";
        assert_eq!(text(&desk), without + line);
    }
}
