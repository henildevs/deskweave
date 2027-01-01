// SPDX-License-Identifier: GPL-3.0-only
//! Answers to the messages of a phone.
use super::*;

impl Desk {
    /// `of`: the version of the message, and what to do with it.
    pub(super) fn answer(&mut self, of: &str) {
        let Open::Message(message) = &mut self.open else {
            return;
        };
        let Some((version, what)) = of.split_once(' ') else {
            return;
        };
        let (typed, n) = (message.typed.trim(), message.n);
        if message.busy || version != message.version || what == "reply" && typed.is_empty() {
            return;
        }
        message.busy = true;
        let mut args = json!({ "n": n, "version": version });
        let command = match what {
            "reply" => {
                args["text"] = json!(typed);
                "reply"
            }
            "dismiss" => "dismiss",
            button => {
                args["button"] = json!(button.parse::<u8>().unwrap_or(0));
                "action"
            }
        };
        let sent = (command == "reply").then(|| typed.to_owned());
        self.press(
            vec![("notifications", json!({ command: args }))],
            move |desk, said| {
                let mut message = match &desk.open {
                    Open::Message(message) if message.n == n => message.clone(),
                    _ => return desk.complain(said),
                };
                message.busy = false;
                let why = said.iter().find_map(|said| said.as_ref().err());
                let why = why.map(|no| no.why.as_str());
                if why.is_none() && sent.is_some() {
                    desk.say(w::ANSWERED.into());
                }
                let typed = message.typed.trim();
                if why.is_none() && (typed.is_empty() || sent.as_deref() == Some(typed)) {
                    desk.open = Open::Device(message.device);
                    return;
                }
                // After a restart of the daemon the number can be another chat. The app stands for a title
                // that is missing, so such a one says nothing about the chat.
                let now = answers::message(&desk.all, |m| m["n"] == n).filter(|now| {
                    now.version == message.version
                        || !now.app.is_empty()
                            && now.title != now.app
                            && (&now.device, &now.app, &now.title)
                                == (&message.device, &message.app, &message.title)
                });
                let is_here = entry(&desk.all, &message.device)["connected"] == true;
                match (why, now) {
                    (Some(no), _) if no != "bad_state" && no != "not_found" => desk.complain(said),
                    (_, None) => {
                        message = Message {
                            device: message.device,
                            n,
                            app: message.app,
                            title: w::IS_GONE.into(),
                            typed: message.typed,
                            ..Message::default()
                        };
                    }
                    (None, _) if sent.is_some() => {}
                    (None, _) => desk.say(w::DONE_BUT.into()),
                    _ if !is_here => desk.explain("not_connected", ""),
                    (_, Some(now)) if now.version != message.version => {
                        message = Message {
                            can_reply: now.can_reply || !message.typed.is_empty(),
                            typed: message.typed,
                            ..now
                        };
                        desk.say(w::CHANGED.into());
                    }
                    _ => desk.say(w::NOT_NOW.into()),
                }
                desk.open = Open::Message(message);
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::*;

    #[test]
    fn an_answer_from_before_the_press_does_not_count() {
        let mut desk = beside();
        let before = Instant::now();
        desk.since = before + Duration::from_millis(1);
        for (asked, left) in [(before, 1), (desk.since, 0)] {
            let none = vec![("devices", json!({ "devices": [] }))];
            desk.take(Answers(asked, none));
            assert_eq!(entries(&desk.all).count(), left);
        }
        // The press has asked for the messages too.
        let mut desk = with_a_message("");
        desk.since = Instant::now();
        let none = vec![("notifications", json!({ "items": [] }))];
        desk.take(Answers(before, none));
        assert!(desk.known().devices[1].message.is_some());
    }

    /// The page of a message, opened as the user opens it, with something typed.
    fn with_a_message(typed: &str) -> Desk {
        let mut desk = beside();
        let mut b = desk.first().take();
        b["features"] = json!({ "notifications-receive": "on" });
        let mut c = b.clone();
        (c["id"], c["name"]) = (json!("c"), json!("phone"));
        desk.all["devices"]["devices"] = json!([c, b]);
        news(&mut desk, vec![of_c(), item("v2", "At eight?")]);
        open_the_message(&mut desk);
        desk.act(Act::Name, typed);
        desk
    }

    #[test]
    fn a_message_can_be_answered_when_its_phone_is_back() {
        let mut desk = with_a_message("");
        let phone = |desk: &mut Desk, here: bool| {
            desk.all["devices"]["devices"][1]["connected"] = json!(here);
            let mut same = item("v2", "At eight?");
            same["canReply"] = json!(here);
            news(desk, vec![same]);
        };
        phone(&mut desk, false);
        let message = desk.known().devices[1].message.clone();
        desk.open = Open::Message(message.expect("it is still there"));
        let page = seen(&desk);
        assert!(page.lines.is_empty() && page.said.problem.title == w::DISCONNECTED);
        desk.away = Some(Away::Silent);
        assert_eq!(seen(&desk).said.problem.title, "", "nobody knows it");
        desk.away = None;
        phone(&mut desk, true);
        let page = seen(&desk);
        assert_eq!(page.lines[0].name, w::YOUR_ANSWER);
        assert!(page.presses[0].text == w::SEND_IT && page.said.problem.title.is_empty());
        // Away again, maybe while somebody types: everything stays as it is.
        phone(&mut desk, false);
        let page = seen(&desk);
        assert_eq!(page.lines[0].name, w::YOUR_ANSWER);
        assert!(page.theirs.len() == 1 && page.said.problem.title.is_empty());
        // One that only tells something waits for nothing.
        let Open::Message(open) = &mut desk.open else {
            panic!("no message");
        };
        (open.can_reply, open.buttons) = (false, Vec::new());
        assert!(seen(&desk).said.problem.title.is_empty());
        // Another text is another message: it says so when something is pressed.
        let mut desk = with_a_message("");
        let Open::Message(open) = &mut desk.open else {
            panic!("no message");
        };
        open.can_reply = false;
        news(&mut desk, vec![item("v3", "At nine?")]);
        assert!(seen(&desk).lines.is_empty());
    }

    fn open_the_message(desk: &mut Desk) {
        let press = &seen(desk).messages[0].press;
        desk.act(press.act, &press.of);
    }

    fn item(version: &str, text: &str) -> Value {
        json!({ "n": 2, "version": version, "device": "b", "app": "Chat", "title": "Anna",
            "text": text, "buttons": ["Mark as read"], "canReply": true })
    }

    fn of_c() -> Value {
        json!({ "n": 3, "version": "c1", "device": "c", "app": "Chat", "title": "Bob" })
    }

    fn news(desk: &mut Desk, items: Vec<Value>) {
        desk.hears("notifications", json!({ "items": items }));
    }

    #[test]
    fn an_answer_goes_to_the_message_that_was_read() {
        let mut desk = with_a_message("");
        desk.act(Act::Answer, "v2 reply");
        desk.act(Act::Name, " ");
        desk.act(Act::Answer, "v2 reply");
        assert_eq!(desk.tried, [], "nothing was typed");
        // It changes while somebody types.
        desk.act(Act::Name, "yes");
        let mut late = item("v3", "At nine?");
        late["canReply"] = json!(false);
        news(&mut desk, vec![of_c(), late]);
        let page = seen(&desk);
        assert_eq!(page.said.text, "At eight?");
        assert_eq!(page.lines[0].value, "yes");
        assert_eq!(page.lines[0].press.of, page.presses[0].of);
        for press in page.theirs.iter().chain(&page.presses[..2]) {
            desk.act(press.act, &press.of);
            // The second one of a double press.
            desk.act(press.act, &press.of);
            answer(&mut desk, no("silent"));
            assert!(says(&desk).starts_with(answers::explain("silent", "").title.as_str()));
        }
        desk.act(Act::Answer, "v3 reply");
        let command = |args| ("notifications", args);
        let expected = [
            command(json!({ "action": { "n": 2, "version": "v2", "button": 1 } })),
            command(json!({ "reply": { "n": 2, "version": "v2", "text": "yes" } })),
            command(json!({ "dismiss": { "n": 2, "version": "v2" } })),
        ];
        assert_eq!(desk.tried, expected);
        // Too late: the new one is there, with what was typed.
        desk.act(Act::Answer, "v2 reply");
        answer(&mut desk, no("bad_state"));
        let page = seen(&desk);
        assert_eq!((&*page.said.text, says(&desk)), ("At nine?", w::CHANGED));
        assert_eq!(page.lines[0].value, "yes");
        // Even if it takes no answer yet: else nothing could send what was typed.
        assert_eq!(page.presses[0].of, "v3 reply");
        desk.act(Act::Answer, "v3 reply");
        answer(&mut desk, Ok(json!({})));
        assert!(desk.open == Open::Device("b".into()));
        assert_eq!(says(&desk), w::ANSWERED);
    }

    #[test]
    fn an_answer_waits_until_the_phone_is_back() {
        let mut desk = with_a_message("yes");
        let mut late = item("v2", "At eight?");
        late["canReply"] = json!(false);
        news(&mut desk, vec![late]);
        for (is_here, word) in [
            (false, answers::explain("not_connected", "").title),
            (true, w::NOT_NOW.into()),
        ] {
            desk.all["devices"]["devices"][1]["connected"] = json!(is_here);
            desk.act(Act::Answer, "v2 reply");
            answer(&mut desk, no("bad_state"));
            assert!(says(&desk).starts_with(word.as_str()), "{}", says(&desk));
            let page = seen(&desk);
            assert_eq!(
                (&*page.said.text, &*page.lines[0].value),
                ("At eight?", "yes")
            );
            assert_eq!(page.presses[0].of, "v2 reply");
        }
        assert_eq!(desk.tried.len(), 2, "each press is tried");
    }

    #[test]
    fn an_answer_never_stands_under_another_chat() {
        let another = |key: &str, value: &str| {
            let mut another = item("v9", "Another text");
            another[key] = json!(value);
            vec![another]
        };
        for items in [
            another("title", "Bob"),
            another("app", "Mail"),
            another("device", "c"),
            another("n", "none"),
            vec![],
        ] {
            for why in ["bad_state", "not_found"] {
                let mut desk = with_a_message("yes");
                news(&mut desk, items.clone());
                desk.act(Act::Answer, "v2 reply");
                answer(&mut desk, no(why));
                let page = seen(&desk);
                assert_eq!((&*page.said.title, &*page.said.text), (w::IS_GONE, ""));
                assert_eq!(page.lines[0].value, "yes");
                assert!(page.lines[0].press.act != Act::Answer && page.theirs.is_empty());
                assert_eq!(page.presses.len(), 1, "only the way back");
            }
        }
        // Without a title of its own only the version says which chat it is.
        for app in ["Chat", ""] {
            let untitled = |version: &str| {
                let mut it = item(version, "Another text");
                (it["title"], it["app"]) = (json!(""), json!(app));
                vec![it]
            };
            for (version, is_gone) in [("v2", false), ("v9", true)] {
                let mut desk = with_a_message("");
                news(&mut desk, untitled("v2"));
                desk.act(Act::Open, "b");
                open_the_message(&mut desk);
                desk.act(Act::Name, "yes");
                news(&mut desk, untitled(version));
                desk.act(Act::Answer, "v2 reply");
                answer(&mut desk, no("bad_state"));
                assert_eq!(seen(&desk).said.title == w::IS_GONE, is_gone, "{app}");
            }
        }
    }

    #[test]
    fn what_is_typed_outlives_a_press() {
        let left = |typed: &str, press: &str, later: &str, items: Vec<Value>| {
            let mut desk = with_a_message(typed);
            desk.act(Act::Answer, press);
            desk.act(Act::Name, later);
            news(&mut desk, items);
            answer(&mut desk, Ok(json!({})));
            let line = seen(&desk).lines.first().map(|line| line.value.to_string());
            let title = seen(&desk).said.title.to_string();
            (title, line, says(&desk).to_owned())
        };
        let there = || vec![item("v2", "At eight?")];
        let page = |title: &str, line: &str, says: &str| {
            (title.to_owned(), Some(line.to_owned()), says.to_owned())
        };
        assert_eq!(
            left("ye", "v2 1", "ye", there()),
            page("Anna", "ye", w::DONE_BUT)
        );
        assert_eq!(
            left("ye", "v2 dismiss", "ye", vec![]),
            page(w::IS_GONE, "ye", "")
        );
        let more = left("yes", "v2 reply", "yes, at", there());
        assert_eq!(more, page("Anna", "yes, at", w::ANSWERED));
        assert_eq!(
            left("", "v2 dismiss", "", vec![]),
            ("laptop".into(), None, String::new())
        );
    }

    #[test]
    fn a_late_answer_changes_no_other_message() {
        let mut desk = with_a_message("yes");
        desk.act(Act::Answer, "v2 reply");
        desk.act(Act::Open, "c");
        open_the_message(&mut desk);
        assert_eq!(seen(&desk).said.title, "Bob");
        answer(&mut desk, Ok(json!({})));
        assert_eq!(seen(&desk).said.title, "Bob");
    }

    #[test]
    fn no_message_without_the_switch() {
        let off = |desk: &mut Desk, change: fn(&mut Value)| {
            let mut devices = desk.all["devices"].clone();
            change(&mut devices);
            desk.hears("devices", devices);
        };
        for change in [
            (|all| all["devices"][1]["features"]["notifications-receive"] = json!("off"))
                as fn(&mut Value),
            |all| all["devices"][1]["features"]["notifications-receive"] = json!("locked"),
            |all| all["devices"][1]["features"]["notifications-receive"] = json!("not-built"),
            |all| all["paused"] = json!(true),
        ] {
            let mut desk = with_a_message("ye");
            off(&mut desk, change);
            assert!(!desk.all["notifications"].to_string().contains("Anna"));
            assert!(desk.open == Open::Device("b".into()));
            assert_eq!(says(&desk), w::CHANGED);
        }
        let mut desk = with_a_message("ye");
        off(&mut desk, |_| {});
        assert!(matches!(desk.open, Open::Message(_)));
        desk.lose(Away::Stopped);
        assert!(!desk.all.to_string().contains("Anna"));
        assert_eq!(seen(&desk).lines[0].value, "ye");
    }

    #[test]
    fn a_message_is_safe_to_show() {
        let mut desk = with_a_message("");
        let mut bad = item("v2", "one\n\u{202e}two\u{2028}\u{7}\n\nthree");
        bad["title"] = json!("\u{202e}Anna");
        bad["app"] = json!("\u{202e}Chat");
        bad["buttons"] = json!(["\u{202e}Back", "“\u{202e}”", "“Send”"]);
        bad["canReply"] = json!(false);
        news(&mut desk, vec![bad]);
        desk.act(Act::Open, "b");
        open_the_message(&mut desk);
        let page = seen(&desk);
        assert_eq!(page.said.title, "Anna");
        assert_eq!(page.said.text, "one\ntwo  \n\nthree");
        assert_eq!(page.said.from, w::from("Chat", "laptop"));
        let theirs: Vec<_> = page.theirs.iter().map(|b| (&*b.text, &*b.of)).collect();
        let (back, send) = (w::stranger("Back"), w::stranger("Send"));
        assert_eq!(theirs, [(&*back, "v2 1"), (&*send, "v2 3")]);
        assert!(
            page.lines.is_empty() && page.presses.len() == 2,
            "it takes no answer"
        );
        let empty = json!({ "n": 2, "device": "b", "app": "\u{202e}Chat", "title": "\u{3164}" });
        let all = json!({ "notifications": { "items": [empty] } });
        let message = answers::message(&all, |_| true).unwrap();
        assert_eq!((&*message.title, &*message.text), ("Chat", ""));
    }
}
