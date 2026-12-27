// SPDX-License-Identifier: GPL-3.0-only
//! Connecting with another device, from looking for it to the first try.
use super::*;
use std::net::Ipv4Addr;

/// How long the daemon waits for a yes.
const ANSWER_TIME: f32 = 30.0;
/// How long it looks for another computer than the one that it shows. All that are there answer in
/// this time.
const LOOKS: Duration = Duration::from_secs(4);

/// Somebody was asked whether both show the same code, and which.
fn question<'a>(open: &'a Open, yes: &str) -> Option<(&'a Other, String)> {
    match open {
        Open::Pair(Step::Code(it, one, two, _)) => Some((it, format!("{one}{two}"))),
        Open::Pair(Step::Waiting(it, _)) => Some((it, yes.into())),
        _ => None,
    }
}

/// Draws the time that is left once a second, while that is what the window shows.
fn tick(turn: Instant) {
    later(Duration::from_secs(1), move |desk| {
        if desk.turned == turn {
            tick(turn);
        }
    });
}

/// The pointer is at this computer now, or its pointer is here.
fn has_crossed(all: &Value, id: &str) -> bool {
    let is = |state: &str| all["kvm"]["state"] == state;
    all["kvm"]["device"] == id && (is("driving") || is("driven"))
}

impl Desk {
    pub(super) fn can_be_connected(&self) -> Option<Other> {
        self.found(|d| {
            let is_free = d["why"] != "clock" && d["pair_state"] != "requested_by_peer";
            d["connected"] == true && is_free && !answers::is_phone(d)
        })
    }

    pub(super) fn has_another_time(&self) -> Option<Other> {
        self.found(|d| d["why"] == "clock")
    }

    /// Another device wants to connect with this one.
    pub(super) fn asking(&self) -> Option<Value> {
        let asks =
            |d: &&Value| d["pair_state"] == "requested_by_peer" && d["verification"].is_string();
        entries(&self.all).find(asks).cloned()
    }

    /// Connecting goes on by itself when something was answered here or there.
    pub(super) fn follow(&mut self) {
        use Step::*;
        if self.pending > 0 || self.away.is_some() {
            return;
        }
        let all = &self.all;
        let is_waiting = |d: &&Value| d["verification"].is_string();
        // Elsewhere somebody may be typing. There a line on top says it.
        let is_free = match &self.open {
            Open::Map => true,
            Open::Pair(step) => {
                !matches!(
                    step,
                    Code(..) | Waiting(..) | What(_) | Where(_) | There(_) | Try(_)
                ) && !matches!(step, Stopped(.., Some(_)))
            }
            _ => false,
        };
        if is_free && let Some(device) = self.asking() {
            self.asked = false;
            return self.code(device);
        }
        let Open::Pair(step) = self.open.clone() else {
            return;
        };
        let id = opened(&self.open);
        let device = entry(all, &id).clone();
        let is_paired = device["paired"] == true;
        let is_code = matches!(step, Code(..));
        let was_asked = is_code || matches!(step, Waiting(..));
        match step {
            // Not by a yes of this window: it still asks.
            Code(..) if is_paired => {}
            Waiting(it, _) if is_paired => self.agreed(it),
            Code(..) | Waiting(..) if is_waiting(&&device) => {
                let asked = device["pair_state"] != "requested_by_peer";
                let shown = match step {
                    Code(_, one, two, _) => one + &two,
                    _ => self.yes.clone(),
                };
                if device["verification"] != shown || asked != self.asked {
                    // Another request, or now it asks us. A yes to the old one does not count.
                    self.asked = asked;
                    return self.code(device);
                }
                self.until(&device);
                if device["pair_state"] == "accepted_by_peer"
                    && let Open::Pair(Waiting(it, _)) = &self.open
                {
                    self.accept(it.clone());
                }
            }
            Code(it, ..) | Waiting(it, _) | What(it) | Where(it) | There(it) | Try(it)
                if device["why"] == "not_saved" =>
            {
                self.stopped(it, "not_saved", "", None);
            }
            Code(it, ..) | Waiting(it, _) | What(it) | Where(it) | There(it) | Try(it)
                if !is_paired =>
            {
                let soon = Instant::now() + Duration::from_secs(2);
                let is_late = self.ends.is_some_and(|ends| ends <= soon);
                let (what, why) = if was_asked && device["connected"] != true {
                    (w::LOST.into(), w::NOTHING_CONNECTED)
                } else if is_code && is_late {
                    // The yes was missing here.
                    (w::TOO_LONG.into(), w::TOO_LONG_WHY)
                } else {
                    (w::no_yes(&it.name), w::NO_YES_WHY)
                };
                self.open = Open::Pair(Stopped(it, what, why.into(), None));
            }
            Found(_) if device["connected"] != true => self.open = Open::Pair(Looking),
            Looking => {
                if let Some(it) = self.can_be_connected() {
                    self.open = Open::Pair(Found(it));
                } else if let Some(it) = self.has_another_time() {
                    self.stopped(it, "clock", "", Some(String::new()));
                }
            }
            // It was answered on the other side, or here a moment ago.
            Where(it) if answers::place(all, &id) != Place::Nowhere => {
                self.open = Open::Pair(There(it));
                // The yes of the other side may be here already, and then nothing else comes that would look for it.
                self.follow();
            }
            There(it) => {
                let theirs = |word| answers::they_allow(&device, word) == Some(true);
                let mouse = theirs("control") || theirs("be-controlled");
                if self.wants_place(&id) {
                    // It may be about to tell what somebody chose there.
                    if !mouse || answers::has_told(all, &device) {
                        self.open = Open::Pair(Where(it));
                    }
                } else if theirs("control") && answers::is_on(&device, "control") {
                    self.open = Open::Pair(Try(it));
                    // It may have come over already.
                    self.follow();
                } else if mouse || theirs("clipboard") || theirs("files") {
                    self.open = Open::Device(id);
                }
            }
            // The other one may come over first. Then it works as well, and here stands how to take this computer back.
            Try(it) if has_crossed(all, &id) => {
                self.open = Open::Pair(Worked(it));
            }
            _ => {}
        }
    }

    /// A press on a computer on the map. Only if connecting was left in the middle, it goes on there.
    pub(super) fn open_device(&mut self, id: String) {
        if self.unfinished.as_ref() == Some(&id) && matches!(self.open, Open::Map | Open::Device(_))
        {
            return self.guide(id);
        }
        self.open = Open::Device(id);
    }

    /// The next step of connecting with it, or its page if there is none.
    pub(super) fn guide(&mut self, id: String) {
        let known = self.known();
        let step = known.device(&id).and_then(|d| step_left(&known, d));
        self.open = match step {
            Some(step) => Open::Pair(step(answers::other(&self.all, &id))),
            None => Open::Device(id),
        };
    }

    /// This computer may control it, but nobody has said where it stands.
    fn wants_place(&self, id: &str) -> bool {
        answers::is_on(entry(&self.all, id), "control") && self.has_room_for(id)
    }

    fn has_room_for(&self, id: &str) -> bool {
        let known = self.known();
        known.device(id).is_some_and(|d| has_room(&known, d))
    }

    /// The first device that is not connected with us and that nobody said no to.
    fn found(&self, is_it: impl Fn(&Value) -> bool) -> Option<Other> {
        let is_new = |d: &&Value| !self.skip.iter().any(|id| d["id"] == *id);
        let mut new = entries(&self.all).filter(is_new);
        let device = new.find(|d| d["paired"] == false && is_it(d))?;
        Some(answers::other(&self.all, &answers::text(&device["id"])))
    }

    fn code(&mut self, device: Value) {
        self.until(&device);
        let code = answers::text(&device["verification"]);
        let (one, two) = code.split_at_checked(4).unwrap_or((&code, ""));
        let it = answers::other(&self.all, &answers::text(&device["id"]));
        self.open = Open::Pair(Step::Code(it, one.into(), two.into(), 1.0));
    }

    fn until(&mut self, device: &Value) {
        let left = device["expiresIn"].as_u64().map(Duration::from_secs);
        self.ends = left.map(|left| Instant::now() + left);
    }

    fn stopped(&mut self, it: Other, why: &str, said: &str, address: Option<String>) {
        let problem = answers::explain(why, said);
        let (title, text) = (problem.title.into(), problem.text.into());
        self.open = Open::Pair(Step::Stopped(it, title, text, address));
    }

    /// Both said yes.
    fn agreed(&mut self, it: Other) {
        let device = entry(&self.all, &it.id);
        let nothing = together(&self.known(), &it.id).is_empty();
        let is_phone = answers::is_phone(device);
        self.open = if nothing || is_phone {
            Open::Device(it.id)
        } else {
            Open::Pair(Step::What(it))
        };
    }

    /// Something else was opened. Leaving the question means that the codes differ.
    pub(super) fn entered(&mut self, was: &Open) {
        use Step::*;
        self.hide();
        self.turned = Instant::now();
        // It was read there.
        self.ended
            .take_if(|last| matches!(was, Open::Device(id) if last["device"] == *id));
        let turn = self.turned;
        match &self.open {
            Open::Pair(What(it) | Where(it) | There(it)) => self.unfinished = Some(it.id.clone()),
            // "Let me choose" and "Later" lead to its page.
            Open::Pair(Try(_) | Worked(_)) => self.unfinished = None,
            Open::Device(id) if self.unfinished.as_ref() == Some(id) => self.unfinished = None,
            _ => {}
        }
        if let Some((it, code)) = question(was, &self.yes)
            && !matches!(
                self.open,
                Open::Device(_) | Open::Pair(Code(..) | Waiting(..) | What(_) | Stopped(..))
            )
        {
            // Our yes may be on its way; then it is paired.
            let it = it.clone();
            let id = json!({ "id": it.id });
            let no = vec![
                ("reject", json!({ "id": it.id, "code": code })),
                ("unpair", id),
            ];
            let before = self.since;
            self.press(no, move |desk, _| {
                if desk.open != Open::Pair(Differs(it.clone(), false)) {
                    return;
                }
                if desk.since > before && entry(&desk.all, &it.id)["paired"] != true {
                    desk.open = Open::Pair(Differs(it, true));
                } else {
                    desk.say_for(w::DIFFER_UNKNOWN.into(), None);
                    desk.open = Open::Map;
                }
            });
        }
        if matches!(self.undo, Some(Undo::Moved(..))) {
            self.undo = None;
        }
        match &self.open {
            Open::Pair(Looking) => {
                self.press(vec![("refresh", json!({}))], |_, _| {});
                if let Some(id) = self.other_than.take() {
                    later(LOOKS, move |desk| {
                        if desk.turned == turn {
                            desk.no_other(&id);
                        }
                    });
                }
                later(Duration::from_secs(20), move |desk| {
                    if desk.turned == turn {
                        let (it, what) = (Other::default(), w::NOTHING);
                        let why = w::nothing_why(desk.all["status"]["udp_blocked"] == true);
                        let nothing = Stopped(it, what.into(), why, Some(String::new()));
                        desk.open = Open::Pair(nothing);
                    }
                });
            }
            Open::Pair(PhoneSteps) => self.press(vec![("refresh", json!({}))], |_, _| {}),
            Open::Pair(Code(..) | Waiting(..)) => tick(turn),
            _ => {}
        }
    }

    /// Looks again. The one that was found was not the right one, or the address gets another try.
    pub(super) fn look(&mut self, found: String, of: &str) {
        if of == "asks" {
            // It may have been taken back just now.
            if let Some(device) = self.asking() {
                self.asked = false;
                self.code(device);
            }
            return;
        }
        if of.is_empty()
            && let Open::Pair(Step::Stopped(.., Some(typed))) = &self.open
            && !typed.is_empty()
        {
            return self.call(&typed.clone());
        }
        // After a no, or without an answer, it is the same one again.
        if let Open::Pair(Step::Stopped(it, .., None) | Step::Waiting(it, _)) = &self.open
            && let device = entry(&self.all, &it.id)
            && device["connected"] == true
            && device["paired"] == false
        {
            self.open = Open::Pair(Step::Found(it.clone()));
            return;
        }
        let shown = matches!(self.open, Open::Pair(Step::Found(_)));
        if shown || matches!(self.open, Open::Pair(Step::Differs(..))) {
            self.skip.push(found.clone());
        }
        let is_none = |desk: &Desk| desk.found(|d| !answers::is_phone(d)).is_none();
        if is_none(self) {
            self.skip.retain(|id| shown && *id == found);
        }
        if shown && is_none(self) {
            // It would be back at once, as if the press had done nothing.
            self.other_than = Some(found);
        }
        self.open = Open::Pair(Step::Looking);
    }

    /// Nobody else is there: back to the one that was shown.
    fn no_other(&mut self, id: &str) {
        self.skip.clear();
        let device = entry(&self.all, id);
        if device["connected"] == true && device["paired"] == false {
            self.open = Open::Pair(Step::Found(answers::other(&self.all, id)));
            self.say(w::NO_OTHER.into());
        }
    }

    /// Calls an address.
    pub(super) fn call(&mut self, typed: &str) {
        let typed = typed.trim().to_owned();
        if typed.is_empty() {
            // Without an address it looks around again.
            if matches!(self.open, Open::Pair(Step::Stopped(.., Some(_)))) {
                self.open = Open::Pair(Step::Looking);
            }
            return;
        }
        let address = match typed.parse::<Ipv4Addr>() {
            Ok(ip) => format!("{ip}:1716"),
            Err(_) => typed.clone(),
        };
        self.open = Open::Pair(Step::Looking);
        self.press(
            vec![("connect", json!({ "address": address }))],
            move |desk, said| {
                if desk.open != Open::Pair(Step::Looking) {
                    return;
                }
                let id = match said.into_iter().next() {
                    Some(Ok(answer)) => Ok(answers::text(&answer["id"])),
                    // It is refused as well when that computer is there already.
                    Some(Err(no)) => answers::at(&desk.all, &address).ok_or(no),
                    None => return,
                };
                desk.open = match id {
                    Ok(id) if entry(&desk.all, &id)["paired"] == true => Open::Device(id),
                    Ok(id) => Open::Pair(Step::Found(answers::other(&desk.all, &id))),
                    Err(no) => {
                        return desk.stopped(Other::default(), &no.why, &no.text, Some(typed));
                    }
                };
            },
        );
    }

    /// Asks the other computer. `confirm`: its yes is not enough, ours comes with `accept`.
    pub(super) fn connect(&mut self, id: String) {
        if self.pending > 0 {
            return;
        }
        let device = entry(&self.all, &id).clone();
        if ["requested", "accepted_by_peer"]
            .map(Value::from)
            .contains(&device["pair_state"])
        {
            // A window before this one asked.
            self.asked = true;
            return self.code(device);
        }
        let args = json!({ "id": id, "confirm": true });
        self.press(vec![("pair", args)], move |desk, said| {
            let device = entry(&desk.all, &id).clone();
            match said.into_iter().next() {
                Some(Ok(answer)) => {
                    desk.asked = answer["pair_state"] != "requested_by_peer";
                    desk.code(json!({ "id": id, "verification": answer["verification"] }));
                }
                Some(Err(no)) if device["pair_state"] != "requested_by_peer" => {
                    desk.stopped(answers::other(&desk.all, &id), &no.why, &no.text, None);
                }
                _ => {}
            }
        });
    }

    /// Yes, the codes are the same.
    pub(super) fn same(&mut self) {
        let Open::Pair(Step::Code(it, one, two, _)) = self.open.clone() else {
            return;
        };
        let device = entry(&self.all, &it.id);
        if device["paired"] == true {
            return self.agreed(it);
        }
        let can = device["pair_state"] != "requested";
        self.yes = one + &two;
        self.open = Open::Pair(Step::Waiting(it.clone(), 1.0));
        if can {
            self.accept(it);
        }
    }

    /// Tells the daemon our yes. If we asked, it takes that only after the yes of the other side.
    fn accept(&mut self, it: Other) {
        let args = json!({ "id": it.id, "code": self.yes });
        self.press(vec![("accept", args)], |desk, said| {
            if let Some(Err(no)) = said.into_iter().next() {
                desk.stopped(it, &no.why, &no.text, None);
            }
        });
    }

    /// Everything that the page names.
    pub(super) fn all_three(&mut self, id: String) {
        let words = together(&self.known(), &id);
        let it = answers::other(&self.all, &id);
        // Who is the first to say yes says also where it stands. After that the other side knows it.
        let mouse = ["control", "be-controlled"];
        let device = entry(&self.all, &id);
        let is_first = !mouse
            .iter()
            .any(|word| answers::they_allow(device, word) == Some(true));
        self.open = Open::Pair(
            match words.contains(&"control") && is_first && self.has_room_for(&id) {
                true => Step::Where(it),
                false => Step::There(it),
            },
        );
        let steps = vec![("allow", json!({ "id": id, "features": words }))];
        self.press(steps, move |desk, said| {
            desk.complain(said);
            if desk.bar.is_some() {
                desk.open = Open::Device(id);
            }
        });
    }

    /// What is open. Only while somebody has to say yes the time runs.
    pub(super) fn shown(&self) -> Open {
        #[cfg(test)]
        self.drawn.set(self.drawn.get() + 1);
        let left = |ends: Instant| ends.saturating_duration_since(Instant::now());
        let left = self
            .ends
            .map_or(ANSWER_TIME, |ends| left(ends).as_secs_f32());
        let mut open = self.open.clone();
        if let Open::Pair(Step::Code(.., time) | Step::Waiting(_, time)) = &mut open {
            *time = (left / ANSWER_TIME).min(1.0);
        }
        open
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::*;

    #[test]
    fn who_asks_is_shown_with_the_code() {
        let mut desk = desk(Step::Looking, asks("9B4F21C7"));
        desk.follow();
        let Open::Pair(Step::Code(it, one, two, _)) = &desk.open else {
            panic!("no code");
        };
        assert_eq!((&*it.name, &**one, &**two), ("laptop", "9B4F", "21C7"));
        // Another request came in its place: this one was not seen yet.
        *desk.first() = asks("00000000");
        desk.follow();
        assert!(matches!(&desk.open, Open::Pair(Step::Code(_, one, ..)) if one == "0000"));
        assert!(!desk.asked);
        desk.first()["verification"] = json!(null);
        desk.follow();
        assert!(matches!(&desk.open, Open::Pair(Step::Stopped(.., None))));
    }

    #[test]
    fn a_request_never_hides_another_question() {
        let mut desk = desk(Step::What(Other::default()), asks("9B4F21C7"));
        let mine = json!({ "id": "", "paired": true, "connected": true });
        desk.add(mine);
        desk.follow();
        assert!(matches!(desk.open, Open::Pair(Step::What(_))));
    }

    #[test]
    fn who_finds_nothing_learns_that_the_port_is_taken() {
        on_the_clock(desk(Step::Add, json!({})));
        for (status, says) in [
            (json!({ "udp_blocked": true }), true),
            (json!({ "udp_blocked": false }), false),
            (json!({}), false), // an older daemon
        ] {
            with(|desk| {
                desk.all["status"] = status;
                desk.open = Open::Pair(Step::Add);
                desk.act(Act::Look, "");
            });
            let why = || {
                ask(|desk| match &desk.open {
                    Open::Pair(Step::Stopped(_, _, why, Some(_))) => why.clone(),
                    _ => String::new(),
                })
            };
            after(19);
            assert_eq!(why(), "", "it still looks");
            after(2);
            assert_eq!(why().contains("port 1716"), says);
            assert!(why().starts_with("Both have to be in the same network"));
        }
    }

    #[test]
    fn the_clocks_differ() {
        let device = json!({ "id": "b", "name": "laptop", "type": "laptop", "paired": false,
            "connected": true, "pair_state": "not_paired", "why": "clock" });
        let mut desk = desk(Step::Looking, device);
        desk.follow();
        let title = w::why("clock").expect("a known word").0;
        assert!(matches!(&desk.open, Open::Pair(Step::Stopped(_, what, ..)) if what == title));
        // One with a wrong clock is not in the way of another.
        let good = json!({ "id": "c", "name": "studio", "type": "laptop", "paired": false,
            "connected": true, "pair_state": "not_paired" });
        desk.add(good);
        for _ in 0..2 {
            desk.open = Open::Pair(Step::Looking);
            desk.follow();
            desk.follow();
            assert!(matches!(&desk.open, Open::Pair(Step::Found(it)) if it.id == "c"));
        }
    }

    #[test]
    fn a_pairing_that_was_not_saved_says_so() {
        let device = json!({ "id": "b", "name": "laptop", "type": "laptop", "paired": false,
            "connected": true, "pair_state": "not_paired", "why": "not_saved" });
        let it = || Other {
            id: "b".into(),
            ..Other::default()
        };
        // The answer to "All" may still be on its way, so also the steps after it.
        let steps = [
            Step::Code(it(), "9B4F".into(), "21C7".into(), 1.0),
            Step::Waiting(it(), 1.0),
            Step::What(it()),
            Step::Where(it()),
            Step::There(it()),
            Step::Try(it()),
        ];
        for step in steps {
            let mut desk = desk(step, device.clone());
            desk.follow();
            let title = w::why("not_saved").expect("a known word").0;
            assert!(matches!(&desk.open, Open::Pair(Step::Stopped(_, what, ..)) if what == title));
        }
    }

    #[test]
    fn a_request_does_not_take_the_address_away() {
        let typed = Step::Stopped(Other::default(), "".into(), "".into(), Some("".into()));
        let mut desk = desk(typed.clone(), asks("9B4F21C7"));
        desk.follow();
        assert!(desk.open == Open::Pair(typed));
        let press = |desk: &mut Desk| {
            let press = view(&desk.known(), &desk.shown()).bar.press;
            assert_eq!(press.text, w::SEE_IT);
            desk.act(press.act, &press.of);
            desk.follow();
        };
        press(&mut desk);
        assert!(matches!(&desk.open, Open::Pair(Step::Code(..))));

        // "Try again" under an address calls that one, whoever asks.
        let typed = |it: Other, typed: &str| {
            Open::Pair(Step::Stopped(it, "".into(), "".into(), Some(typed.into())))
        };
        desk.open = typed(Other::default(), "10.0.0.9");
        desk.act(Act::Look, "");
        assert_eq!(desk.tried[0].0, "connect");
        desk.pending = 0;

        // A click takes the text out of the field first, and then it is pressed.
        for (field, open) in [("10.0.0.7", ""), ("10.0.0.7", "10.0.0.9"), ("", "10.0.0.9")] {
            desk.open = typed(Other::default(), open);
            desk.tried.clear();
            desk.act(Act::Name, field);
            desk.act(Act::Look, "");
            assert!(desk.open == Open::Pair(Step::Looking));
            let call = ("connect", json!({ "address": format!("{field}:1716") }));
            assert!(desk.tried == if field.is_empty() { vec![] } else { vec![call] });
        }
        // Typed and deleted again: the first press looks around already.
        desk.open = typed(Other::default(), "");
        desk.act(Act::Name, "");
        assert!(desk.open == Open::Pair(Step::Looking));
        desk.pending = 0;

        // Whoever connects or has another time does not take it away either.
        let b = |desk: &mut Desk, state: &str, why: Value| {
            let b = desk.first();
            (b["pair_state"], b["why"]) = (json!(state), why);
        };
        b(&mut desk, "not_paired", Value::Null);
        for text in ["", "10.0.0.9"] {
            desk.open = typed(Other::default(), text);
            desk.follow();
            assert!(desk.open == typed(Other::default(), text));
            press(&mut desk);
            assert!(matches!(&desk.open, Open::Pair(Step::Found(_))));
        }
        b(&mut desk, "not_paired", json!("clock"));
        desk.open = typed(Other::default(), "");
        desk.follow();
        assert!(desk.open == typed(Other::default(), ""));
        press(&mut desk);
        assert!(matches!(&desk.open, Open::Pair(Step::Stopped(it, .., Some(_))) if it.id == "b"));
        assert!(desk.known().bar.is_none(), "the page says it already");
    }

    #[test]
    fn nothing_connects_while_another_version_runs() {
        let mut desk = desk(Step::Looking, asks("9B4F21C7"));
        (desk.away, desk.open) = (Some(Away::Old), Open::Map);
        desk.follow();
        assert!(desk.open == Open::Map);
        assert_eq!(desk.known().bar.expect("a line").press.of, "restart");
        assert!(desk.tried.is_empty());
    }

    fn yes(desk: &Desk) -> String {
        let presses = seen(desk).presses;
        let yes = presses.into_iter().find(|press| press.act == Act::Same);
        yes.expect("the question is open").of.to_string()
    }

    #[test]
    fn a_yes_before_the_code_was_read_does_not_count() {
        let mut desk = desk(Step::Looking, asks("9B4F21C7"));
        desk.follow();
        desk.act(Act::Same, &yes(&desk));
        assert!(matches!(&desk.open, Open::Pair(Step::Code(..))));
    }

    /// "Turn on all three" comes where "Cancel" was, when the other side says yes.
    #[test]
    fn a_page_that_turned_by_itself_takes_no_press_yet() {
        let mut device = asks("9B4F21C7");
        (device["paired"], device["offers"]) = (json!(true), json!(["clipboard"]));
        let waiting = Step::Waiting(other_one(), 1.0);
        let mut desk = desk(waiting.clone(), device);
        desk.turned -= READ;
        desk.follow();
        desk.entered(&Open::Pair(waiting));
        desk.tried.clear();
        desk.act(Act::All, "b");
        assert!(matches!(&desk.open, Open::Pair(Step::What(_))) && desk.tried.is_empty());
        desk.turned -= SEEN;
        desk.act(Act::All, "b");
        assert_eq!(desk.tried[0].1["features"], json!(["clipboard"]));
    }

    #[test]
    fn a_yes_waits_for_the_other_side_and_goes_out_once_with_its_code() {
        let mut device = asks("9B4F21C7");
        device["pair_state"] = json!("requested");
        let code = Step::Code(other_one(), "9B4F".into(), "21C7".into(), 1.0);
        let mut desk = desk(code, device);
        (desk.asked, desk.turned) = (true, Instant::now() - READ);
        desk.act(Act::Same, "b 9B4F 21C7");
        desk.follow();
        assert!(matches!(&desk.open, Open::Pair(Step::Waiting(..))) && desk.tried.is_empty());
        // The link may start again meanwhile.
        let there = desk.first();
        (there["pair_state"], there["connected"]) = (json!("accepted_by_peer"), json!(false));
        desk.follow();
        desk.follow();
        let yes = ("accept", json!({ "id": "b", "code": "9B4F21C7" }));
        assert_eq!(desk.tried, [yes]);
    }

    #[test]
    fn the_time_is_seen_before_and_after_the_yes() {
        let code = Step::Code(other_one(), "9B4F".into(), "21C7".into(), 1.0);
        for step in [code, Step::Waiting(other_one(), 1.0)] {
            let mut desk = desk(step, asks("9B4F21C7"));
            for (left, from, to) in [(None, 1.0, 1.0), (Some(15), 0.4, 0.5), (Some(0), 0.0, 0.0)] {
                desk.ends = left.map(|left| Instant::now() + Duration::from_secs(left));
                let time = view(&desk.known(), &desk.shown()).right.said.time;
                assert!((from..=to).contains(&time), "{left:?}: {time}");
            }
        }
    }

    /// The bar is drawn again each second, and nothing is once that page is gone.
    #[test]
    fn the_time_runs_only_while_it_is_seen() {
        let code = Step::Code(other_one(), "9B4F".into(), "21C7".into(), 1.0);
        on_the_clock(desk(Step::Looking, asks("9B4F21C7")));
        let drawn = || ask(|desk| desk.drawn.replace(0));
        for step in [code, Step::Waiting(other_one(), 1.0)] {
            with(|desk| desk.open = Open::Pair(step));
            drawn();
            for _ in 0..3 {
                after(1);
                assert_eq!(drawn(), 1);
            }
            with(|desk| {
                desk.open = Open::Map;
                desk.turned = Instant::now();
            });
            after(1);
            drawn();
            after(5);
            assert_eq!(drawn(), 0);
        }
    }

    #[test]
    fn a_yes_of_the_other_side_alone_changes_nothing_here() {
        let mut device = asks("9B4F21C7");
        device["pair_state"] = json!("accepted_by_peer");
        let code = Step::Code(other_one(), "9B4F".into(), "21C7".into(), 1.0);
        let mut desk = desk(code.clone(), device);
        desk.asked = true;
        desk.follow();
        assert!(desk.open == Open::Pair(code.clone()) && desk.tried.is_empty());
        // "They differ" is sure of itself only when the daemon has said so.
        let was = desk.open.clone();
        desk.act(Act::Differ, "");
        desk.entered(&was);
        assert!(matches!(&desk.open, Open::Pair(Step::Differs(_, false))));
        let no = ("reject", json!({ "id": "b", "code": "9B4F21C7" }));
        assert_eq!(desk.tried, [no, ("unpair", json!({ "id": "b" }))]);
    }

    #[test]
    fn it_says_whose_yes_was_missing() {
        let code = Step::Code(other_one(), "9B4F".into(), "21C7".into(), 1.0);
        let waiting = Step::Waiting(other_one(), 0.0);
        let mut there = asks("");
        there["pair_state"] = json!("not_paired");
        there["verification"] = Value::Null;
        let mut away = there.clone();
        away["connected"] = json!(false);
        let no_yes = w::no_yes("laptop");
        for (step, device, left, what) in [
            (&code, &there, 0, w::TOO_LONG),
            (&code, &there, 50, &no_yes),
            (&waiting, &there, 0, &no_yes),
            (&code, &away, 0, w::LOST),
            (&waiting, &away, 50, w::LOST),
        ] {
            let mut desk = desk(step.clone(), device.clone());
            if let Open::Pair(Step::Code(it, ..) | Step::Waiting(it, _)) = &mut desk.open {
                it.name = "laptop".into();
            }
            desk.ends = Some(Instant::now() + Duration::from_secs(left));
            desk.follow();
            assert!(matches!(&desk.open, Open::Pair(Step::Stopped(_, is, ..)) if is == what));
        }
    }

    #[test]
    fn a_request_of_an_earlier_window_goes_on() {
        for state in ["requested", "accepted_by_peer"] {
            let mut device = asks("9B4F21C7");
            device["pair_state"] = json!(state);
            let mut desk = desk(Step::Found(other_one()), device);
            desk.turned -= SEEN;
            desk.act(Act::Connect, "b");
            assert!(matches!(&desk.open, Open::Pair(Step::Code(_, one, ..)) if one == "9B4F"));
            assert!(desk.asked && desk.tried.is_empty());
        }
    }

    #[test]
    fn without_a_daemon_nothing_can_be_connected() {
        for (away, stays) in [(Away::Starting, true), (Away::Stopped, false)] {
            let mut desk = beside();
            desk.away = Some(away);
            DESK.set(Some(desk));
            with(|desk| desk.act(Act::Add, ""));
            assert_eq!(ask(|desk| matches!(desk.open, Open::Pair(_))), stays);
        }
    }

    /// We asked and said yes. The other side dropped that and asks us now.
    #[test]
    fn a_yes_does_not_count_for_the_request_of_the_other_side() {
        for code in ["9B4F21C7", "00000000"] {
            let mut desk = desk(Step::Waiting(other_one(), 1.0), asks(code));
            (desk.asked, desk.yes) = (true, "9B4F21C7".into());
            desk.follow();
            assert!(matches!(&desk.open, Open::Pair(Step::Code(..))) && !desk.asked);
            assert!(desk.tried.is_empty());
        }
    }

    /// Who has answered before that is not waited for: no other news comes.
    #[test]
    fn it_goes_on_when_the_place_is_the_last_news() {
        let mut device = asks("");
        (device["paired"], device["pair_state"]) = (json!(true), json!("paired"));
        device["features"] = json!({ "kvm-send": "on" });
        device["theyAllow"] = json!(["kvm-send"]);
        let mut desk = desk(Step::Where(other_one()), device);
        desk.all["kvm"] = json!({ "state": "home", "neighbours": { "left": "b" } });
        desk.follow();
        assert!(matches!(&desk.open, Open::Pair(Step::Try(_))));
    }

    #[test]
    fn a_request_does_not_replace_a_page_where_somebody_types() {
        let mut desk = desk(Step::Looking, asks("9B4F21C7"));
        let pages = [
            Open::Settings,
            Open::Edit("a".into()),
            Open::Device("a".into()),
        ];
        for page in pages {
            desk.open = page.clone();
            // What was said before does not hide it.
            desk.say(w::DONE_BUT.into());
            desk.follow();
            assert!(desk.open == page);
            let bar = desk.known().bar.expect("a line on top");
            assert_eq!(bar.text, w::wants("laptop"));
            desk.act(bar.press.act, &bar.press.of);
            assert!(matches!(&desk.open, Open::Pair(Step::Code(..))));
        }
        desk.open = Open::Map;
        desk.follow();
        assert!(matches!(&desk.open, Open::Pair(Step::Code(..))));
    }

    #[test]
    fn a_missing_permission_is_said_in_the_step_and_then_it_goes_on() {
        let mut device = asks("");
        (device["paired"], device["offers"]) = (json!(true), json!(["be-controlled"]));
        device["features"] = json!({ "kvm-receive": "on" });
        for step in [Step::There(other_one()), Step::Try(other_one())] {
            let mut desk = desk(step.clone(), device.clone());
            let seen = |desk: &Desk| {
                let left = view(&desk.known(), &desk.shown()).left;
                let presses: Vec<_> = left.presses.iter().map(|p| p.text.to_string()).collect();
                (left.said.title.to_string(), presses)
            };
            let before = seen(&desk);
            for (kvm, why, button) in [
                (json!({ "why": "portal_asks" }), "portal_asks", None),
                (
                    json!({ "why": "portal_refused" }),
                    "portal_refused",
                    Some(w::ASK_AGAIN),
                ),
                (
                    json!({ "why": "no_permission" }),
                    "no_permission",
                    Some(w::TRY_AGAIN),
                ),
            ] {
                desk.all["kvm"] = kvm;
                desk.follow();
                assert!(desk.open == Open::Pair(step.clone()), "{why}");
                let (title, presses) = seen(&desk);
                assert_eq!(title, w::why(why).expect("known").0);
                let should: Vec<_> = button.into_iter().chain([w::LATER]).collect();
                assert_eq!(presses, should);
            }
            desk.act(Act::Choice, "be-controlled again");
            assert_eq!(
                desk.tried[0],
                ("deny", json!({ "id": "b", "features": ["be-controlled"] }))
            );
            // Files that cannot be saved do not keep the mouse from being tried.
            desk.all["kvm"] = json!({});
            desk.all["files"] = json!({ "why": "folder_missing" });
            desk.follow();
            assert!(desk.open == Open::Pair(step) && seen(&desk) == before);
        }
    }

    /// Who is asked for the place: the first to say yes, once, and the other one only if it is not told.
    #[test]
    fn where_it_stands_is_asked_once() {
        let words = json!(["control", "clipboard", "files", "be-controlled"]);
        let features =
            json!({ "clipboard": "on", "files-send": "on", "kvm-send": "on", "kvm-receive": "on" });
        let start = |they: Value| {
            let mut device = asks("");
            (device["paired"], device["pair_state"]) = (json!(true), json!("paired"));
            (device["offers"], device["theyAllow"]) = (words.clone(), they);
            let mut desk = desk(Step::What(other_one()), device);
            desk.all["features"] = json!({ "features": [{ "id": "kvm-send", "state": "off" }] });
            desk.all["kvm"] = json!({ "state": "home", "neighbours": {}, "told": { "b": null } });
            desk.turned -= SEEN;
            desk.act(Act::All, "b");
            assert_eq!(
                desk.tried,
                [("allow", json!({ "id": "b", "features": words }))],
                "no place is guessed"
            );
            desk.first()["features"] = features.clone();
            answer(&mut desk, Ok(json!({})));
            desk
        };
        let is = |desk: &Desk, step: fn(Other) -> Step| {
            let Open::Pair(now) = &desk.open else {
                return false;
            };
            let is_it = std::mem::discriminant(now) == std::mem::discriminant(&step(other_one()));
            is_it && opened(&desk.open) == "b"
        };

        // Nobody has said anything there.
        let mut desk = start(json!([]));
        assert!(is(&desk, Step::Where));
        desk.follow();
        assert!(is(&desk, Step::Where), "it waits for an answer");
        desk.act(Act::Place, "2");
        assert_eq!(desk.tried[1], ("kvm", json!({ "places": { "top": "b" } })));
        answer(&mut desk, Ok(json!({})));
        desk.follow();
        assert!(is(&desk, Step::There));
        desk.first()["theyAllow"] = json!(["kvm-send", "kvm-receive"]);
        desk.follow();
        assert!(is(&desk, Step::Try));

        // It has said yes before us, so it also knows where we stand. The link starts again before we hear it.
        let mut desk = start(json!(["kvm-send", "kvm-receive"]));
        assert!(is(&desk, Step::There));
        desk.first()["connected"] = json!(false);
        desk.follow();
        assert!(is(&desk, Step::There));
        desk.first()["connected"] = json!(true);
        desk.all["kvm"]["told"] = json!({ "b": null });
        desk.follow();
        assert!(is(&desk, Step::There), "it is about to tell");
        desk.all["kvm"]["told"] = json!({ "b": "left" });
        desk.all["kvm"]["neighbours"] = json!({ "left": "b" });
        desk.follow();
        assert!(is(&desk, Step::Try));

        // Nobody has chosen there, or it cannot say it.
        for told in [json!({ "b": "none" }), json!({})] {
            let mut desk = start(json!(["kvm-send", "kvm-receive"]));
            desk.all["kvm"]["told"] = told;
            desk.follow();
            assert!(is(&desk, Step::Where));
            // Somebody there was faster than we here.
            desk.all["kvm"]["neighbours"] = json!({ "left": "b" });
            desk.follow();
            assert!(is(&desk, Step::Try));
        }
    }

    /// From the choices to the first crossing, with what the service says on each system meanwhile.
    #[test]
    fn every_system_leads_to_the_first_crossing() {
        for (backend, asks_first, whys) in [
            ("x11", false, &[][..]),
            (
                "portal",
                true,
                // After a no, "Ask again". After a lock it is off, and some desktops ask once more.
                &[
                    "portal_asks",
                    "portal_refused",
                    "portal_asks",
                    "control_stopped",
                    "portal_asks",
                ][..],
            ),
            ("macos", false, &["no_permission"][..]),
        ] {
            let mut device = asks("");
            (device["paired"], device["pair_state"]) = (json!(true), json!("paired"));
            device["offers"] = json!(["control", "clipboard", "files"]);
            let mut desk = desk(Step::What(other_one()), device);
            desk.all["features"] = json!({ "features": [{ "id": "kvm-send", "state": "on" }] });
            let mut kvm = json!({ "state": "home", "backend": backend, "neighbours": {}, "told": { "b": null } });
            kvm["asks"] = json!(asks_first);
            desk.all["kvm"] = kvm;
            let page = |desk: &Desk| view(&desk.known(), &desk.shown());
            let said = page(&desk).left.said.text.to_string();
            let warns = said.contains("Your desktop asks") || said.contains("macOS may then");
            // What macOS says before is in the program for macOS only.
            let should = asks_first || cfg!(target_os = "macos");
            assert_eq!(warns, should, "{backend}: {said}");

            desk.turned -= SEEN;
            desk.act(Act::All, "b");
            desk.first()["features"] =
                json!({ "clipboard": "on", "files-send": "on", "kvm-send": "on" });
            answer(&mut desk, Ok(json!({})));
            assert_eq!(page(&desk).left.said.title, w::WHERE, "{backend}");
            desk.act(Act::Place, "1");
            answer(&mut desk, Ok(json!({})));
            desk.all["kvm"]["neighbours"] = json!({ "right": "b" });
            if asks_first {
                // The desktop does not ask before the other side has said yes, and the page does not wait for it.
                desk.all["kvm"]["captureWhy"] = json!("nobody_here");
                desk.follow();
                assert!(matches!(&desk.open, Open::Pair(Step::There(_))));
                let left = page(&desk).left.said.title;
                assert!(w::why("portal_asks").is_some_and(|why| left != why.0));
            }
            desk.first()["theyAllow"] = json!(["kvm-send"]);
            for why in whys {
                desk.all["kvm"]["captureWhy"] = json!(why);
                // The link starts again meanwhile. What the desktop asks is said all the same.
                desk.first()["connected"] = json!(*why != "portal_asks");
                desk.follow();
                assert_eq!(
                    page(&desk).left.said.title,
                    w::why(why).expect("known").0,
                    "{backend}"
                );
            }
            desk.all["kvm"]["captureWhy"] = json!(null);
            desk.first()["connected"] = json!(true);
            desk.follow();
            assert_eq!(page(&desk).left.said.title, w::TRY, "{backend}");
            (desk.all["kvm"]["state"], desk.all["kvm"]["device"]) = (json!("driving"), json!("b"));
            desk.follow();
            assert!(
                matches!(&desk.open, Open::Pair(Step::Worked(it)) if it.id == "b"),
                "{backend}"
            );
        }
    }

    #[test]
    fn two_answers_at_once_are_said_and_one_press_ends_it() {
        let mut desk = beside_with(json!({ "kvm-send": "on" }));
        desk.first()["offers"] = json!(["control"]);
        desk.first()["theyAllow"] = json!(["kvm-send"]);
        desk.open = Open::Pair(Step::Try(other_one()));
        desk.all["kvm"] = json!({ "neighbours": { "right": "b" }, "told": { "b": "left" } });
        desk.follow();
        let left = view(&desk.known(), &desk.shown()).left;
        assert_eq!(left.said.title, w::BOTH_DIFFER);
        let press = left.presses[0].clone();
        assert_eq!(press.text, "Put it on the left");
        desk.act(press.act, &press.of);
        assert_eq!(desk.tried, [("kvm", json!({ "places": { "left": "b" } }))]);
        assert_ne!(
            view(&desk.known(), &desk.shown()).left.said.title,
            w::BOTH_DIFFER
        );
        // The map says it, too. Not while a pointer is away: then the place there only waits.
        desk.all["kvm"]["neighbours"] = json!({ "right": "b" });
        let line = |desk: &Desk| view(&desk.known(), &Open::Map).devices[1].line.to_string();
        assert_eq!(line(&desk), w::short(w::BOTH_DIFFER));
        (desk.all["kvm"]["state"], desk.all["kvm"]["device"]) = (json!("driving"), json!("b"));
        assert_eq!(line(&desk), "");
    }

    /// Only its own page says it, quietly, and the button puts it there.
    #[test]
    fn a_place_that_only_the_other_side_knows_is_offered() {
        let mut desk = beside_with(json!({ "kvm-send": "on" }));
        desk.first()["offers"] = json!(["control"]);
        desk.first()["theyAllow"] = json!(["kvm-send"]);
        desk.all["features"] = json!({ "features": [{ "id": "kvm-send", "state": "on" }] });
        let page = |desk: &Desk| {
            view(&desk.known(), &Open::Device("b".into()))
                .right
                .said
                .problem
        };
        let map = |desk: &Desk| {
            let screen = view(&desk.known(), &Open::Map).devices;
            let shelf = view(&desk.known(), &Open::Map).shelf;
            let all = screen.into_iter().chain(shelf);
            let it = all.into_iter().find(|s| s.id == "b").expect("on the map");
            (it.line.to_string(), it.needs_you)
        };
        desk.all["kvm"] = json!({ "neighbours": {}, "told": { "b": "none" } });
        let before = map(&desk);
        assert_eq!(page(&desk).title, "");

        desk.all["kvm"]["told"] = json!({ "b": "left" });
        assert_eq!(map(&desk), before);
        let offer = page(&desk);
        assert!(!offer.press.main && offer.title == w::NO_PLACE);
        assert!(
            offer.text.ends_with(" says it is on the left."),
            "{}",
            offer.text
        );
        // Not while a pointer is away, not if this mouse may not go there, and not if nobody can place anything here.
        for (path, value) in [
            ("/kvm/state", json!("driving")),
            ("/features/features/0/state", json!("locked")),
            ("/devices/devices/0/features/kvm-send", json!("off")),
        ] {
            let all = desk.all.clone();
            desk.all["kvm"]["state"] = json!("home");
            *desk.all.pointer_mut(path).expect(path) = value;
            assert_eq!(page(&desk).title, "", "{path}");
            desk.all = all;
        }
        desk.open = Open::Device("b".into());
        desk.act(offer.press.act, &offer.press.of);
        assert_eq!(desk.tried, [("kvm", json!({ "places": { "left": "b" } }))]);
        assert_eq!(page(&desk).title, "");
    }

    /// Whoever reads it knows at once who says what, and the button says what it does.
    #[test]
    fn who_says_what_is_clear_in_all_directions() {
        let turned = ["right", "left", "bottom", "top"];
        for (i, (there, here)) in ["left", "right", "top", "bottom"]
            .into_iter()
            .zip(turned)
            .enumerate()
        {
            let mut desk = beside_with(json!({ "kvm-send": "on" }));
            desk.first()["name"] = json!("MacBook");
            desk.first()["offers"] = json!(["control"]);
            desk.first()["theyAllow"] = json!(["kvm-send"]);
            let mut kvm = json!({ "neighbours": {}, "told": { "b": there } });
            kvm["neighbours"][here] = json!("b");
            desk.all["kvm"] = kvm;
            let known = desk.known();
            let problem = known
                .device("b")
                .and_then(|d| d.problem.clone())
                .expect("they differ");
            let words = [
                ("on the left", "on the right"),
                ("on the right", "on the left"),
                ("above", "below"),
                ("below", "above"),
            ][i];
            let says = format!(
                "\u{2068}MacBook\u{2069} says it is {}. Here it is {}.",
                words.0, words.1
            );
            assert_eq!(problem.text, says);
            assert_eq!(problem.press.text, format!("Put it {}", words.0));
        }
    }

    /// Whoever goes over first, from here or from there: it works, and each side says how to get back.
    #[test]
    fn the_first_crossing_is_the_end_on_both_sides() {
        for (state, backend, title, way, button) in [
            ("driving", "x11", w::you_are_on("MacBook"), w::COME_BACK, ""),
            ("driven", "x11", w::is_here("MacBook"), w::DRIVEN_WHY, ""),
            (
                "driven",
                "libei",
                w::is_here("MacBook"),
                w::DRIVEN_WAYLAND,
                w::TURN_OFF,
            ),
        ] {
            let mut desk = beside_with(json!({ "kvm-send": "on", "kvm-receive": "on" }));
            desk.first()["offers"] = json!(["control", "be-controlled", "swap-control"]);
            desk.first()["mac"] = json!(!cfg!(target_os = "macos"));
            desk.first()["name"] = json!("MacBook");
            desk.all["features"] = json!({ "features": [{ "id": "kvm-send", "state": "on" }] });
            desk.open = Open::Pair(Step::Try(answers::other(&desk.all, "b")));
            let kvm = |state: &str| json!({ "state": state, "device": "b", "neighbours": { "right": "b" }, "backend": backend });
            desk.all["kvm"] = kvm("home");
            desk.follow();
            assert!(matches!(&desk.open, Open::Pair(Step::Try(_))));
            // Another one is not it.
            desk.all["kvm"] = kvm(state);
            desk.all["kvm"]["device"] = json!("c");
            desk.follow();
            assert!(matches!(&desk.open, Open::Pair(Step::Try(_))));
            // Also when it had come over before that page was there: then no other news comes.
            desk.first()["theyAllow"] = json!(["kvm-send", "kvm-receive"]);
            desk.open = Open::Pair(Step::There(answers::other(&desk.all, "b")));
            desk.all["kvm"] = kvm(state);
            desk.follow();
            let page = view(&desk.known(), &desk.shown());
            assert_eq!(
                (&*page.right.said.title, &*page.right.said.text),
                (&*title, way)
            );
            assert_eq!(page.left.said.title, w::TWO);
            let buttons: Vec<_> = page.right.presses.iter().map(|p| p.text.as_str()).collect();
            assert_eq!(
                buttons,
                [w::DONE, button]
                    .into_iter()
                    .filter(|b| !b.is_empty())
                    .collect::<Vec<_>>()
            );
            let mut rows = page.left.lines.iter();
            assert!(rows.any(|row| row.press.of == "swap-control on"), "{state}");
        }
    }

    /// A computer that may do this, and where it stands. The app knows of no connecting that was left.
    fn paired(features: Value, places: Value) -> Desk {
        let mut desk = beside_with(features);
        desk.first()["offers"] = json!(["control", "clipboard"]);
        desk.all["features"] = json!({ "features": [{ "id": "kvm-send", "state": "on" }] });
        desk.all["kvm"] = json!({ "neighbours": places });
        desk.open = Open::Map;
        desk
    }

    /// Presses, and what is open then.
    fn opens(desk: &mut Desk, act: Act) -> &'static str {
        let was = desk.open.clone();
        desk.act(act, "b");
        if desk.open != was {
            desk.entered(&was);
        }
        match &desk.open {
            Open::Map => "map",
            Open::Pair(Step::What(it)) if it.id == "b" => "what",
            Open::Pair(Step::Where(it)) if it.id == "b" => "where",
            Open::Device(id) if id == "b" => "device",
            _ => "another",
        }
    }

    fn has_a_way_back(desk: &Desk) -> bool {
        let right = view(&desk.known(), &desk.shown()).right;
        right.presses.iter().any(|p| p.act == Act::Guide)
    }

    #[test]
    fn who_left_in_the_middle_goes_on_from_the_map_until_it_is_answered() {
        for (features, step, later) in [
            (json!({}), "what", Act::Choose),
            (json!({ "kvm-send": "on" }), "where", Act::Choose),
            (json!({ "kvm-send": "on" }), "where", Act::Done),
        ] {
            let mut desk = paired(features, json!({}));
            assert_eq!(opens(&mut desk, Act::Guide), step);
            for _ in 0..2 {
                assert_eq!(opens(&mut desk, Act::Map), "map");
                assert_eq!(opens(&mut desk, Act::Open), step, "it goes on");
            }
            // "Later", or "Let me choose".
            opens(&mut desk, later);
            for _ in 0..2 {
                opens(&mut desk, Act::Map);
                assert_eq!(opens(&mut desk, Act::Open), "device", "{step}: answered");
            }
            assert!(has_a_way_back(&desk));
            assert_eq!(opens(&mut desk, Act::Guide), step);
        }
    }

    /// Everything is off, or it has no place, on purpose: no press on the map leads into the guide.
    #[test]
    fn what_is_so_on_purpose_opens_its_page() {
        let (on, off) = (json!({ "kvm-send": "on" }), json!({}));
        for (features, places, step) in [
            (off, json!({}), Some("what")),
            (on.clone(), json!({}), Some("where")),
            (on, json!({ "left": "b" }), None),
            (json!({ "clipboard": "on" }), json!({}), None),
        ] {
            let mut desk = paired(features, places);
            for _ in 0..3 {
                assert_eq!(opens(&mut desk, Act::Open), "device");
                assert_eq!(has_a_way_back(&desk), step.is_some());
                opens(&mut desk, Act::Map);
            }
            assert_eq!(opens(&mut desk, Act::Guide), step.unwrap_or("device"));
        }
    }

    /// A phone has no such steps, and with one that is away nothing can go on.
    #[test]
    fn a_phone_and_who_is_away_get_no_guide() {
        for (key, value) in [("type", json!("phone")), ("connected", json!(false))] {
            for features in [json!({}), json!({ "kvm-send": "on" })] {
                let mut desk = paired(features, json!({}));
                desk.first()[key] = value.clone();
                desk.unfinished = Some("b".into());
                assert_eq!(opens(&mut desk, Act::Open), "device", "{key}");
                assert!(!has_a_way_back(&desk), "{key}");
            }
        }
    }

    #[test]
    fn where_it_stands_is_not_taken_away_by_another_request_but_by_a_no() {
        let mut desk = paired(json!({ "kvm-send": "on" }), json!({}));
        let where_it_is = Open::Pair(Step::Where(other_one()));
        desk.open = where_it_is.clone();
        let mut another = asks("9B4F21C7");
        another["id"] = json!("c");
        desk.add(another);
        desk.follow();
        assert!(desk.open == where_it_is, "somebody is answering");

        desk.first()["paired"] = json!(false);
        desk.follow();
        let Open::Pair(Step::Stopped(it, title, ..)) = &desk.open else {
            panic!("it is not connected any more");
        };
        assert_eq!((&*it.id, &**title), ("b", &*w::no_yes(&it.name)));
    }

    #[test]
    fn a_yes_counts_only_for_the_one_that_was_shown() {
        let mut desk = desk(Step::Looking, asks("9B4F21C7"));
        desk.follow();
        let first = yes(&desk);
        let other = desk.first();
        (other["id"], other["verification"]) = (json!("c"), json!("00000000"));
        desk.follow();
        desk.follow();
        desk.turned -= READ;
        desk.act(Act::Same, &first);
        assert!(matches!(&desk.open, Open::Pair(Step::Code(it, ..)) if it.id == "c"));
    }

    #[test]
    fn after_no_answer_the_same_computer_is_offered_again() {
        let device = |id: &str| {
            json!({ "id": id, "name": id, "type": "laptop", "paired": false, "connected": true,
                "pair_state": "not_paired" })
        };
        let no = Step::Stopped(other_one(), "".into(), "".into(), None);
        let sure = Step::Differs(other_one(), true);
        let waiting = Step::Waiting(other_one(), 1.0);
        for (step, next) in [(no, "b"), (waiting, "b"), (sure, "a")] {
            let mut desk = desk(step, device("a"));
            desk.add(device("b"));
            desk.look("b".into(), "");
            desk.follow();
            assert!(matches!(&desk.open, Open::Pair(Step::Found(it)) if it.id == next));
        }
    }

    #[test]
    fn looking_again_goes_through_all_computers() {
        let device = |id: &str, kind: &str| {
            json!({ "id": id, "name": id, "type": kind, "paired": false, "connected": true,
                "pair_state": "not_paired" })
        };
        let mut desk = desk(Step::Looking, device("phone", "phone"));
        desk.follow();
        assert!(desk.open == Open::Pair(Step::Looking));
        for id in ["a", "b"] {
            desk.add(device(id, "laptop"));
        }
        for id in ["a", "b", "a", "b"] {
            desk.look(opened(&desk.open), "");
            desk.follow();
            assert!(matches!(&desk.open, Open::Pair(Step::Found(it)) if it.id == id));
        }
        // One goes. The other one does not come back at once: it was not the right one.
        let devices = desk.all["devices"]["devices"].as_array_mut();
        devices.expect("a list").retain(|d| d["id"] != "a");
        desk.look("b".into(), "");
        desk.follow();
        assert!(desk.open == Open::Pair(Step::Looking));
        assert_eq!(desk.other_than.as_deref(), Some("b"));
        desk.no_other("b");
        assert!(matches!(&desk.open, Open::Pair(Step::Found(it)) if it.id == "b"));
        assert_eq!(desk.known().bar.expect("a word").text, w::NO_OTHER);
        // It went meanwhile: nothing is shown that is not there.
        desk.open = Open::Pair(Step::Looking);
        desk.no_other("a");
        assert!(desk.open == Open::Pair(Step::Looking));
    }
}
