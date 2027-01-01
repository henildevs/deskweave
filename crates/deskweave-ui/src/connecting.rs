// SPDX-License-Identifier: GPL-3.0-only
//! Connecting with another computer. Which page it is follows from what the service says, so it is right also after a
//! start of the app. Kept here is only what was pressed or typed, and not sent yet.
use super::*;
use deskweave_ui::walk::{Asks, Number, Other, Stopped, System, THINGS, Walk, Way, scene};
use std::net::Ipv4Addr;

/// So long it is usual to find nothing, and to try the mouse.
const FINDS: Duration = Duration::from_secs(10);
const GOES_OVER: Duration = Duration::from_secs(15);
/// A changed right ends the link for a moment. After this time the other one does not answer.
const LINK_BACK: Duration = Duration::from_secs(5);
/// So often the service looks again after the settings of the system were opened: for five minutes.
const LOOKS: u8 = 30;
/// So many that show a number have room in the smallest app.
const MOST: usize = 5;
/// So many that were left out can be brought back at once: below them there are other buttons.
const MOST_LEFT: usize = 4;
/// Somebody else tries a number there. So long until this one is sent once more.
const BUSY: Duration = Duration::from_secs(1);

/// What the walk knows beyond the service.
#[derive(Default)]
pub(super) struct Going {
    /// What the service was told last: the page for the number is open.
    is_held: bool,
    /// This computer shows the number at once.
    shows: bool,
    /// The one whose page this is.
    other: Other,
    /// The settings of the system were opened, and the service looks for others again and again.
    looks: u8,
    /// Those that show a number. Who comes later stands behind the others, so that nobody moves away under the hand.
    many: Vec<String>,
    /// All that were there since that page came, or since one was left out: who, its name as it is seen, and what stands behind it, "(2)" at the second
    /// one with this name. So nobody is called otherwise when another one goes.
    called: Vec<[String; 3]>,
    /// Several show a number, and this one was chosen.
    chosen: Option<String>,
    typed: String,
    was_wrong: bool,
    was_busy: bool,
    /// It was busy there, and in a moment the same number is sent once more.
    repeats: bool,
    /// The last number that this one has shown. So the two do not change parts once more.
    shown: Option<String>,
    /// The number was right, and the pairing is not on the disk yet.
    is_saved_now: bool,
    /// Nobody answered at this address.
    silent: Option<String>,
    /// Somebody sees this screen, and it stays so.
    stays_seen: bool,
    /// What is to be shared, and was not sent yet.
    wish: Option<(Vec<&'static str>, Way)>,
    /// "Go on" was pressed below what to share.
    has_chosen: bool,
    side: Place,
    /// The side is asked, also if it is known.
    asks_side: bool,
    /// The page that the other one was told. Empty: nothing is set up.
    told: &'static str,
    /// The mouse has gone over, and to this computer.
    is_over: bool,
    came: bool,
    /// Nothing is left to do.
    is_done: bool,
    /// Since when it does not answer.
    silence: Option<Instant>,
    /// Since when the last page waits for its answer to the choice.
    unanswered: Option<Instant>,
}

impl Going {
    /// Tells those with the same name apart. `left`: they were left out.
    fn tell_apart(&mut self, all: &Value, left: &[String]) {
        let Going { many, called, .. } = self;
        // Somebody could come under one name after the other.
        if called.len() > 99 {
            called.retain(|it| many.contains(&it[0]) || left.contains(&it[0]));
        }
        for id in many.iter().chain(left) {
            let name = answers::seen(&answers::other(all, id).name);
            if called.iter().any(|it| it[0] == *id && it[1] == name) {
                continue;
            }
            called.retain(|it| it[0] != *id);
            let marks = (2..).map(|n| format!("({n})"));
            // One could also be called "MacBook (2)" by its owner.
            let is_free = |mark: &String| {
                let whole = answers::seen(&format!("{name}{mark}"));
                called
                    .iter()
                    .all(|[_, name, mark]| format!("{name}{mark}") != whole)
            };
            let mark = std::iter::once(String::new()).chain(marks).find(is_free);
            called.push([id.clone(), name, mark.unwrap_or_default()]);
        }
    }
}

/// Only those of the four that this app knows, too.
fn things(of: &Value) -> Vec<&'static str> {
    let is_in = |thing: &&&str| answers::list(of).any(|it| *it == **thing);
    THINGS.iter().filter(is_in).copied().collect()
}

fn way(of: &Value) -> Way {
    match of.as_str() {
        Some("to") => Way::To,
        Some("from") => Way::From,
        _ => Way::Both,
    }
}

fn asks(side: &Value) -> Option<Asks> {
    match side["asks"].as_str()? {
        "accessibility" => Some(Asks::Accessibility),
        "controlled" => Some(Asks::Controlled),
        "controls" => Some(Asks::Controls),
        _ => None,
    }
}

/// After three wrong ones: "here", or the device that has the button for a new number. That one counts only while
/// nobody else shows a number.
fn stopped(number: &Value) -> Option<&str> {
    let stopped = number["stopped"].as_str();
    let nobody_shows = number["shows"].is_null()
        && answers::list(&number["from"]).all(|it| it.as_str() == stopped);
    stopped.filter(|it| *it == "here" || nobody_shows)
}

/// What the other one is told of a page.
fn page(step: Step) -> Option<&'static str> {
    Some(match step {
        Step::Share => "share",
        Step::Allow | Step::Desktop => "system",
        Step::Stands => "place",
        Step::Go => "go",
        Step::Over => "over",
        Step::Back => "back",
        _ => return None,
    })
}

const fn opposite(place: Place) -> Place {
    match place {
        Place::Left => Place::Right,
        Place::Right => Place::Left,
        Place::Above => Place::Below,
        Place::Below => Place::Above,
        other => other,
    }
}

/// A problem as one or two sentences.
fn sentence(problem: &Problem) -> String {
    let (title, text) = (&problem.title, &problem.text);
    match (title.is_empty(), text.is_empty()) {
        (true, _) => text.to_string(),
        (_, true) => format!("{title}."),
        _ => format!("{title}. {text}"),
    }
}

impl Desk {
    /// The computer with which something is still to be chosen.
    fn set_up(&self) -> Option<&Value> {
        let mut all = entries(&self.all);
        all.find(|d| d["setup"].is_object() && self.left.as_deref() != d["id"].as_str())
    }

    /// The number is on the page, or what comes after it: also while the other one does not answer for a moment, for what is
    /// chosen so far lives only in the service. And whoever is seen can always stop that.
    pub(super) fn connects(&self) -> bool {
        let is_calm = |step: &Step| {
            use Step::{Address, First, Gone, Nothing, Offline, Open, Unfinished};
            [First, Open, Nothing, Address, Offline, Gone, Unfinished].contains(step)
        };
        matches!(&self.open, Open::Pair(step) if !is_calm(step))
    }

    /// The page goes on by itself when something changed here or there.
    pub(super) fn follow(&mut self) {
        if self.pending > 0 || self.away.is_some() {
            return;
        }
        self.sees_all();
        let is_over = |id: &String| entry(&self.all, id)["setup"].is_null();
        if self.left.as_ref().is_some_and(is_over) {
            self.left = None;
        }
        let device = self.set_up().cloned();
        match (&self.open, device) {
            (Open::Pair(_) | Open::Map, Some(device)) => self.sets_up(&device),
            // The rest of it is chosen already.
            (Open::Pair(Step::Allow), None) => {
                if self.all["kvm"]["why"] != "no_permission" {
                    self.open = Open::Map;
                }
            }
            (Open::Pair(step), None) => self.open = Open::Pair(self.looks(*step)),
            _ => {}
        }
        self.hold();
    }

    /// The service is told whether the number may be shown and typed.
    pub(super) fn hold(&mut self) {
        let is_open = matches!(
            self.open,
            Open::Pair(
                Step::Open
                    | Step::Code
                    | Step::Many
                    | Step::Nothing
                    | Step::Address
                    | Step::Gone
                    | Step::Offline
            )
        );
        let wants = is_open && self.away.is_none() && self.set_up().is_none() && !self.is_seen();
        if wants == self.going.is_held {
            return;
        }
        self.going.is_held = wants;
        let shows = std::mem::take(&mut self.going.shows);
        #[cfg(test)]
        self.held.push((wants, shows));
        if self.app.upgrade().is_some() {
            daemon::hold(wants, shows);
        }
    }

    /// Somebody sees this screen.
    fn is_seen(&self) -> bool {
        let sight = answers::sight(&self.all["screen"]);
        sight.is_some_and(|it| it.shows && it.stage == Stage::On)
    }

    /// Those that wait for a number, or show one.
    pub(super) fn ready(&self) -> impl Iterator<Item = String> {
        let ready = entries(&self.all).filter(|d| d["paired"] == false && d["ready"] == true);
        ready.map(|d| answers::text(&d["id"]))
    }

    /// Those that were left out here with "Not this one", the last one first.
    fn left_out(&self) -> Vec<String> {
        let aside = answers::list(&self.all["devices"]["number"]["aside"]).map(answers::text);
        let mut left: Vec<_> = aside
            .filter(|id| entry(&self.all, id)["paired"] == false)
            .collect();
        left.reverse();
        left
    }

    /// Before anything is connected.
    fn looks(&mut self, step: Step) -> Step {
        if step == Step::First {
            return step;
        }
        if answers::is_offline(&self.all) && step != Step::Address {
            return Step::Offline;
        }
        if self.is_seen() {
            let waits = self.ready().next().is_some() && !self.going.stays_seen;
            return if waits { Step::Seen } else { Step::Open };
        }
        self.going.stays_seen = false;
        let number = &self.all["devices"]["number"];
        let from: Vec<_> = answers::list(&number["from"]).map(answers::text).collect();
        let many = &mut self.going.many;
        many.retain(|id| from.contains(id));
        let new: Vec<_> = from
            .iter()
            .filter(|id| !many.contains(id))
            .cloned()
            .collect();
        many.extend(new);
        let left = self.left_out();
        self.going.tell_apart(&self.all, &left);
        // After "Show it here" the service goes on showing it, also when nobody is there any more to type it.
        let shows = number["shows"].is_string() && self.ready().next().is_some();
        // Nor does it matter what has stopped here while nobody is there.
        let stopped = stopped(number).filter(|_| self.ready().next().is_some());
        let chosen = from
            .iter()
            .find(|id| self.going.chosen.as_ref() == Some(id));
        let it = match (stopped, chosen, &from[..]) {
            (Some("here"), ..) => self.ready().next(),
            (Some(id), ..) => Some(id.to_owned()),
            _ if shows => self.ready().next(),
            (_, Some(id), _) | (_, None, [id]) => Some(id.clone()),
            (_, None, [_, ..]) => return Step::Many,
            _ => None,
        };
        if left.is_empty() {
            self.going.called.clear();
        }
        let has_number = shows || stopped.is_some() || it.is_some();
        if shows {
            self.going.shown = number["shows"].as_str().map(str::to_owned);
        }
        let last = entry(&self.all, &self.going.other.id);
        // It may be linked still: its service lives on when the app closes.
        let (is_there, is_paired) = (last["ready"] == true, last["paired"] == true);
        let is_lost = last["why"] == "not_saved";
        // What it is allowed is asked only when the pairing is saved: then there is `setup`.
        if step == Step::Code && is_paired {
            self.going.is_saved_now = true;
            return step;
        }
        if std::mem::take(&mut self.going.is_saved_now) && is_lost {
            self.explain("not_saved", "");
        }
        if !has_number {
            return match step {
                Step::Code | Step::Many if !is_there && !self.going.other.id.is_empty() => {
                    Step::Gone
                }
                Step::Nothing | Step::Address | Step::Gone => step,
                _ => Step::Open,
            };
        }
        let it = it.unwrap_or_default();
        if it != self.going.other.id || shows {
            self.going.typed.clear();
            (self.going.was_wrong, self.going.was_busy) = (false, false);
        }
        self.going.other = answers::other(&self.all, &it);
        Step::Code
    }

    /// After the number: what is next, here or there.
    fn sets_up(&mut self, device: &Value) {
        let id = answers::text(&device["id"]);
        if self.going.other.id != id || self.going.told.is_empty() {
            self.going = Going {
                is_held: self.going.is_held,
                other: answers::other(&self.all, &id),
                side: answers::place(&self.all, &id),
                told: "share",
                ..Going::default()
            };
        }
        let setup = &device["setup"];
        if device["connected"] == true || setup["ended"].is_string() {
            self.going.silence = None;
        } else {
            let is_new = self.going.silence.is_none();
            let since = *self.going.silence.get_or_insert_with(Instant::now);
            if is_new {
                later(LINK_BACK, Desk::follow);
            }
            if since.elapsed() >= LINK_BACK || matches!(self.open, Open::Map) {
                self.open = Open::Pair(Step::Unheard);
            }
            return;
        }
        let Some(mut step) = self.next(&id, setup) else {
            return;
        };
        if setup["waits"] != true || setup["ended"].is_string() {
            self.going.unanswered = None;
        } else if step == Step::Back {
            // It may take as long as it likes, but nobody has to wait for that here.
            if self.going.unanswered.is_none() {
                later(FINDS, Desk::follow);
            }
            let since = *self.going.unanswered.get_or_insert_with(Instant::now);
            if since.elapsed() >= FINDS {
                step = Step::Unheard;
            }
        }
        self.open = Open::Pair(step);
        let page = page(step).filter(|_| setup["asks_here"] == true && setup["ended"].is_null());
        if let Some(page) = page.filter(|page| *page != self.going.told) {
            self.going.told = page;
            self.setup(json!({ "do": "page", "page": page }));
        }
    }

    /// The page of the walk. `None`: the other one has not answered yet.
    fn next(&mut self, id: &str, setup: &Value) -> Option<Step> {
        let is_page = |page: &str| setup["page"] == page;
        let has = |list: &str, thing: &str| answers::list(&setup[list]).any(|it| *it == thing);
        match setup["ended"].as_str() {
            Some("over") if self.shared(id).0.is_empty() && !is_page("back") => {
                return Some(Step::Unfinished);
            }
            Some(_) => return Some(Step::Back),
            None => {}
        }
        let system = |asks| match asks {
            Asks::Accessibility => Step::Allow,
            _ => Step::Desktop,
        };
        let (here, there) = (asks(&setup["here"]), asks(&setup["there"]));
        if setup["asks_here"] != true {
            // What was chosen here counts no more: the page shows what the other one chooses.
            (self.going.wish, self.going.has_chosen) = (None, false);
            (self.going.asks_side, self.going.told) = (false, "taken");
            if is_page("share") || is_page("place") {
                (self.going.is_over, self.going.is_done) = (false, false);
            }
            return Some(match setup["page"].as_str() {
                Some("system") => here.or(there).map_or(Step::Desktop, system),
                Some("place") => Step::Stands,
                Some("go" | "over") => self.tries_it(id),
                Some("back") => Step::Back,
                _ => Step::Share,
            });
        }
        if is_page("share") && !self.going.has_chosen {
            return Some(Step::Share);
        }
        if is_page("back") || self.going.is_done {
            return Some(Step::Back);
        }
        let wish = self.going.wish.as_ref();
        let wants = wish.map(|(things, _)| things.contains(&"control"));
        // `on` is still the choice before, until the other one has answered.
        if wants == Some(false) || !has("on", "control") && here.or(there).is_none() {
            let waits = wants == Some(true);
            let is_no = has("locked", "control") || has("cannot", "control");
            return (!waits || is_no).then_some(Step::Back);
        }
        if here == Some(Asks::Accessibility) {
            return Some(Step::Allow);
        }
        // A side that is taken over there is none, also if it was chosen before that was heard.
        let taken = answers::taken_there(&self.all, id);
        let is_free = |place| place != Place::Nowhere && !taken.contains(&place);
        if !is_free(self.going.side) {
            self.going.side = Place::Nowhere;
        }
        let is_known = is_free(answers::place(&self.all, id));
        if self.going.asks_side || !is_known && !has("locked", "place") {
            return Some(Step::Stands);
        }
        if let Some(asks) = here.or(there) {
            return Some(system(asks));
        }
        // Without a side it goes nowhere.
        Some(if is_known {
            self.tries_it(id)
        } else {
            Step::Back
        })
    }

    /// The mouse goes over, and back.
    fn tries_it(&mut self, id: &str) -> Step {
        let kvm = &self.all["kvm"];
        let state = kvm["state"].as_str().filter(|_| kvm["device"] == id);
        if let Some(state @ ("driving" | "driven")) = state {
            (self.going.is_over, self.going.came) = (true, state == "driven");
            return Step::Over;
        }
        self.going.is_done |= self.going.is_over;
        if self.going.is_done {
            Step::Back
        } else {
            Step::Go
        }
    }

    /// Whether the system wants that nothing moves.
    pub(super) fn ask_calm(&mut self) {
        #[cfg(test)]
        {
            self.calm_asked += 1;
        }
        if self.app.upgrade().is_none() {
            return;
        }
        chooser::is_calm(|calm| {
            in_window(move |desk| {
                if let Some(app) = desk.app.upgrade() {
                    app.global::<deskweave_ui::Loom>().set_calm(calm);
                }
            });
        });
    }

    /// Something else was opened.
    pub(super) fn entered(&mut self, was: &Open) {
        self.hide();
        self.turned = Instant::now();
        // It was read there.
        self.ended
            .take_if(|last| matches!(was, Open::Device(id) if last["device"] == *id));
        if matches!(self.undo, Some(Undo::Moved(..))) {
            self.undo = None;
        }
        let is_new = matches!(self.open, Open::Pair(_)) && !matches!(was, Open::Pair(_));
        if is_new {
            self.ask_calm();
        }
        match self.open {
            Open::Pair(Step::Open) => {
                if self.away.is_none() {
                    self.press(vec![("refresh", json!({}))], |_, _| {});
                }
                draw_after(FINDS);
            }
            Open::Pair(Step::Go) => draw_after(GOES_OVER),
            Open::Pair(Step::Allow | Step::Desktop | Step::Stands) => draw_after(FINDS),
            Open::Pair(_) => {}
            _ => {
                self.going = Going {
                    is_held: self.going.is_held,
                    ..Going::default()
                };
            }
        }
        if self.open == Open::Settings {
            self.look_for_line();
        }
        self.hold();
    }

    /// A press on a computer on the map. If something is still to be chosen, it goes on there.
    pub(super) fn open_device(&mut self, id: String) {
        if self.left.as_ref() == Some(&id) {
            self.left = None;
            self.open = Open::Map;
            return self.follow();
        }
        self.open = Open::Device(id);
    }

    /// The page about the permission of the system, once more.
    pub(super) fn allow(&mut self, id: &str) {
        self.open_device(id.into());
        if self.open.device().is_some() {
            self.going.other = answers::other(&self.all, id);
            self.open = Open::Pair(Step::Allow);
        }
    }

    /// Looks for a new one. `shows`: the number comes at once.
    pub(super) fn look_for_one(&mut self, shows: bool) {
        self.open = Open::Pair(Step::Open);
        self.going = Going {
            shows,
            ..Going::default()
        };
    }

    fn setup(&mut self, mut args: Value) {
        args["id"] = json!(self.going.other.id);
        self.press(vec![("setup", args)], |desk, mut said| {
            // The other one was faster, or the time has run out. The page says so.
            said.retain(|it| !matches!(it, Err(no) if ["over", "not_here"].contains(&&*no.why)));
            desk.complain(said);
        });
    }

    fn number(&mut self, args: Value) {
        self.press(vec![("number", args)], Desk::complain);
    }

    /// Everything that a page shows.
    pub(super) fn walk(&self, known: &Known) -> Walk {
        let Open::Pair(step) = self.open else {
            return Walk::default();
        };
        let going = &self.going;
        let id = &going.other.id;
        let setup = &entry(&self.all, id)["setup"];
        let number = &self.all["devices"]["number"];
        let sees = answers::sight(&self.all["screen"]).filter(|_| step == Step::Seen);
        let other = |id: &str| answers::other(&self.all, id);
        let marked = |id: &String| {
            let is_it = |it: &&[String; 3]| it[0] == *id;
            let mark = going.called.iter().find(is_it).map(|it| it[2].clone());
            Other {
                mark: mark.unwrap_or_default(),
                ..other(id)
            }
        };
        let (mut on, way) = match step {
            Step::Back => self.shared(id),
            _ => self.wish(setup, step == Step::Share),
        };
        // What one of the two cannot do is neither offered nor called locked. But what is on here is always said.
        let cannot = things(&setup["cannot"]);
        let mut locked = things(&setup["locked"]);
        locked.retain(|thing| !cannot.contains(thing));
        if step == Step::Share {
            on.retain(|thing| !cannot.contains(thing));
        }
        let on_here = self.on_here(step, &on, way);
        // The eye says more than that it may ask.
        if step == Step::Back && way != Way::To && on_here.iter().any(|on| on.0 == "screen") {
            on.retain(|thing| *thing != "screen");
        }
        let place = answers::place(&self.all, id);
        let problem = known.device(id).and_then(|d| d.problem.as_ref());
        let problem = problem.filter(|_| step == Step::Go);
        let time = match step {
            Step::Go => GOES_OVER,
            _ => FINDS,
        };
        Walk {
            system: System::here(),
            screens: sees.as_ref().map_or(1, |sight| sight.screens),
            other: sees.map_or_else(
                || going.other.clone(),
                |sight| {
                    let known = other(&sight.device);
                    let name = Some(sight.name).filter(|name| !name.is_empty());
                    Other {
                        name: name.unwrap_or(known.name),
                        ..known
                    }
                },
            ),
            more: known.devices.iter().any(|d| d.id != *id),
            taken: answers::taken_there(&self.all, id),
            late: self.turned.elapsed() >= time,
            many: going.many.iter().take(MOST).map(marked).collect(),
            left: (self.left_out().iter().take(MOST_LEFT))
                .map(marked)
                .collect(),
            number: Number {
                shows: match going.is_saved_now && going.typed.is_empty() {
                    true => going.shown.clone(),
                    false => number["shows"].as_str().map(str::to_owned),
                },
                typed: going.typed.clone(),
                wrong: going.was_wrong,
                was_busy: going.was_busy,
                stopped: stopped(number).map(|it| match it {
                    "here" => Stopped::Here,
                    _ => Stopped::There,
                }),
                was_moved: going.shown.is_some(),
            },
            silent: going.silent.clone(),
            asks_here: setup["asks_here"] == true,
            waits: setup["waits"] == true && setup["ended"].is_null(),
            on_here,
            on,
            way,
            locked,
            cannot,
            asks: match (step, setup) {
                (Step::Allow, Value::Null) => Some(Asks::Accessibility),
                _ => asks(&setup["here"]),
            },
            kde: setup["here"]["desktop"] == "kde",
            refused: setup["here"]["refused"] == true,
            side: match step {
                Step::Stands => going.side,
                _ => place,
            },
            told: opposite(place),
            why: problem.map(sentence).unwrap_or_default(),
            clash: answers::clash(&self.all, id, &known.name).unwrap_or_default(),
            came: going.came,
            // It is the keyboard of the other one.
            mac_keys: known.device(id).is_some_and(|d| d.other_system) != cfg!(target_os = "macos"),
            port_taken: self.all["status"]["udp_blocked"] == true,
        }
    }

    /// What the other one may use here, and this page does not name: it says that `on` is shared this `way`.
    fn on_here(&self, step: Step, on: &[&str], way: Way) -> Vec<(&'static str, Way)> {
        let id = &self.going.other.id;
        let device = entry(&self.all, id);
        let is_set_up = matches!(
            step,
            Step::Share
                | Step::Allow
                | Step::Desktop
                | Step::Stands
                | Step::Go
                | Step::Over
                | Step::Back
                | Step::Unheard
                | Step::Unfinished
        );
        // What was chosen here needs no other word, whatever the other one makes of it.
        let mine = self.going.wish.as_ref();
        let setup = &device["setup"];
        let mine = mine.filter(|_| setup["asks_here"] == true);
        let has = |list: &str, thing: &str| answers::list(&setup[list]).any(|it| *it == *thing);
        let on_here = |thing: &&'static str| {
            // Only what lets the other one do something here: "from" is that it acts on this one.
            let ways = match *thing {
                // Without "Always" it asks each time.
                "screen" if device["screenAlways"] != true => return None,
                "control" | "screen" => &[Way::From][..],
                _ => &[Way::To, Way::From],
            };
            let is_in = |things: &[&str], way: Way, by| {
                things.contains(thing) && [Way::Both, by].contains(&way)
            };
            let is_named = |by| match (step, mine) {
                // Every other word for it means that it asks first.
                _ if *thing == "screen" => false,
                (Step::Allow, _) if *thing == "control" => true,
                (Step::Back, _) => is_in(on, way, by),
                // Its name is there, and can be pressed.
                (Step::Share, Some(_)) => !has("cannot", thing) && !has("locked", thing),
                (Step::Share, None) => setup["asks_here"] == true && is_in(on, way, by),
                (_, Some((things, way))) => is_in(things, *way, by),
                _ => false,
            };
            let is_on = |by: &&Way| answers::is_shared(device, thing, **by);
            let mut on = ways.iter().filter(is_on);
            on.clone().any(|by| !is_named(*by)).then_some(())?;
            // One of two ways is said, too.
            let way = match (on.next(), on.next(), ways) {
                (Some(way), None, [_, _]) => *way,
                _ => Way::Both,
            };
            Some((*thing, way))
        };
        let things = ["control", "clipboard", "files", "screen"];
        let things = things.iter().filter(|_| is_set_up);
        things.filter_map(on_here).collect()
    }

    /// What is shared in the end: `on` is what both agreed, and since then somebody may have changed it here.
    fn shared(&self, id: &str) -> (Vec<&'static str>, Way) {
        let device = entry(&self.all, id);
        let (mut on, way) = self.wish(&device["setup"], false);
        // What was just turned off here counts at once.
        let wish = self.going.wish.as_ref();
        on.retain(|thing| wish.is_none_or(|wish| wish.0.contains(thing)));
        on.retain(|thing| answers::is_shared(device, thing, way));
        (on, way)
    }

    /// What is chosen, sent or not. `with_asked`: also what waits for a question of a system.
    fn wish(&self, setup: &Value, with_asked: bool) -> (Vec<&'static str>, Way) {
        if let Some(wish) = self.going.wish.clone().filter(|_| with_asked) {
            return wish;
        }
        let mut on = things(&setup["on"]);
        let is_asked = asks(&setup["here"]).or(asks(&setup["there"])).is_some();
        if with_asked && is_asked && !on.contains(&"control") {
            on.insert(0, "control");
        }
        (on, way(&setup["way"]))
    }

    /// A digit of the number, or the last one goes.
    pub(super) fn type_digit(&mut self, text: &str) {
        let number = &self.all["devices"]["number"];
        let types = number["shows"].is_null() && stopped(number).is_none();
        // With all four the try runs.
        let is_tried = self.going.typed.len() >= 4 && !self.going.repeats;
        if self.open != Open::Pair(Step::Code) || !types || is_tried {
            return;
        }
        match text.as_bytes() {
            [8] => drop(self.going.typed.pop()),
            [digit @ b'0'..=b'9'] => {
                if self.going.repeats {
                    self.going.typed.clear();
                }
                self.going.typed.push(char::from(*digit));
            }
            _ => return,
        }
        // Who types now does not want the old one sent.
        self.going.repeats = false;
        (self.going.was_wrong, self.going.was_busy) = (false, false);
        if self.going.typed.len() == 4 {
            self.try_number(false);
        }
    }

    /// `again`: the app does it by itself. Only once, and only after `busy`: then nothing was tried there.
    fn try_number(&mut self, again: bool) {
        let (id, typed) = (self.going.other.id.clone(), self.going.typed.clone());
        let args = json!({ "do": "type", "id": id, "number": typed });
        self.press(vec![("number", args)], move |desk, said| {
            let is_it = move |desk: &Desk| desk.going.typed == typed && desk.going.other.id == id;
            let Some(Err(no)) = said.into_iter().next() else {
                return;
            };
            // Another page by now.
            if !is_it(desk) {
                return;
            }
            // Not at once: a late `busy` of the other one would end this try, too, and count it as a wrong one.
            if no.why == "busy" && !again {
                desk.going.repeats = true;
                return later(BUSY, move |desk| {
                    let is_open = desk.open == Open::Pair(Step::Code) && is_it(desk);
                    if is_open && std::mem::take(&mut desk.going.repeats) {
                        desk.try_number(true);
                    }
                });
            }
            desk.going.typed.clear();
            desk.going.was_wrong = no.why == "wrong";
            desk.going.was_busy = no.why == "busy";
            if no.why == "not_saved" {
                desk.explain(&no.why, &no.text);
            }
        });
    }

    /// A press on a page. Only what stands there counts: the page may have changed under the finger.
    pub(super) fn go_on(&mut self, of: &str) {
        let Open::Pair(step) = self.open else { return };
        let (what, rest) = of.split_once(' ').unwrap_or((of, ""));
        if what == "key" {
            return self.type_digit(rest);
        }
        let known = self.known();
        let scene = scene(&known, step);
        let is_it = |word: &str| word == of || what == "call" && word == what;
        let is_there = match what {
            "thing" => (scene.ties.iter()).any(|tie| tie.word == rest && !tie.locked),
            "way" => scene.arrow >= 0,
            _ => {
                let mut words = scene.presses.iter().map(|press| &press.of);
                words.any(|word| is_it(word)) || scene.tiles.iter().any(|tile| is_it(&tile.word))
            }
        };
        if !is_there || scene.waits || self.turned.elapsed() < SEEN {
            return;
        }
        self.walk_on(step, &known.walk, what, rest);
        self.follow();
    }

    fn walk_on(&mut self, step: Step, walk: &Walk, what: &str, rest: &str) {
        let index = rest.parse::<usize>().unwrap_or(usize::MAX);
        match what {
            "start" => {
                self.starts();
                let _ = self.start.send(());
                self.open = Open::Pair(Step::Open);
            }
            "nothing" => self.open = Open::Pair(Step::Nothing),
            "address" => self.open = Open::Pair(Step::Address),
            "back" => self.back(step),
            "system" => self.ask_system(step),
            "unseen" => self.sight(&walk.other.id, "stop"),
            "call" => self.call(rest),
            "aside" => self.aside(),
            "again" => self.number(json!({ "do": "back", "id": rest })),
            "one" => self.going.chosen = Some(rest.into()),
            "new" => self.number(json!({ "do": "new" })),
            "show" => self.number(json!({ "do": "show" })),
            "take" => self.setup(json!({ "do": "take" })),
            "thing" | "way" | "all" => self.wish_for(walk, what, rest),
            "share" => self.share(),
            "without" => {
                let (mut things, way) = self.wish(&self.its_setup(), true);
                things.retain(|thing| *thing != "control");
                self.going.wish = Some((things, way));
                self.share();
                self.going.is_done = true;
            }
            "later" if step == Step::Share => {
                self.going.wish = Some((vec![], Way::Both));
                self.share();
            }
            "later" => self.going.is_done = true,
            "side" if rest.is_empty() => {
                self.going.asks_side = false;
                let places = moved(&self.all, &self.going.other.id, self.going.side);
                self.set("kvm", places);
            }
            "side" => self.going.side = PLACES.get(index).copied().unwrap_or(Place::Nowhere),
            "stands" => self.asks_side(),
            "done" => self.done(step),
            "change" => self.change(),
            _ => {}
        }
    }

    fn its_setup(&self) -> Value {
        entry(&self.all, &self.going.other.id)["setup"].clone()
    }

    fn back(&mut self, step: Step) {
        match step {
            Step::Open | Step::Offline => self.open = Open::Map,
            Step::Allow if self.its_setup().is_null() => self.open = Open::Map,
            Step::Allow => self.change(),
            Step::Desktop => self.asks_side(),
            _ => {
                self.going.stays_seen = step == Step::Seen;
                self.going.shown = None;
                self.going.other = Other::default();
                self.open = Open::Pair(Step::Open);
            }
        }
    }

    /// The question of the system comes, or its settings.
    fn ask_system(&mut self, step: Step) {
        if step == Step::Nothing {
            chooser::settings(true);
            if std::mem::replace(&mut self.going.looks, LOOKS) == 0 {
                later(FINDS, Desk::search_again);
            }
            return;
        }
        if self.its_setup().is_object() {
            self.setup(json!({ "do": "ask" }));
        }
        if step == Step::Allow {
            chooser::settings(false);
        }
    }

    /// The service does not hear that the system lets it into the network now.
    fn search_again(&mut self) {
        if self.open != Open::Pair(Step::Nothing) || self.going.looks == 0 {
            self.going.looks = 0;
            return;
        }
        self.going.looks -= 1;
        if self.away.is_none() {
            self.press(vec![("refresh", json!({}))], |_, _| {});
        }
        later(FINDS, Desk::search_again);
    }

    /// Not this one: it does not come back by itself. "Show it again" and its address bring it back.
    fn aside(&mut self) {
        let it = Some(self.going.other.id.clone()).filter(|id| !id.is_empty());
        let these: Vec<_> = it.map_or_else(|| self.ready().collect(), |id| vec![id]);
        let steps = these.iter();
        let steps = steps.map(|id| ("number", json!({ "do": "aside", "id": id })));
        (self.going.other, self.going.chosen) = (Other::default(), None);
        self.going.shown = None;
        self.open = Open::Pair(Step::Open);
        self.press(steps.collect(), Desk::complain);
    }

    /// Nothing is sent before "Go on".
    fn wish_for(&mut self, walk: &Walk, what: &str, rest: &str) {
        let (mut on, mut way) = (walk.on.clone(), walk.way);
        let can = |thing: &&&str| !walk.locked.contains(*thing) && !walk.cannot.contains(*thing);
        match (what, rest) {
            ("all", _) => on = THINGS.iter().filter(can).copied().collect(),
            ("way", "0") => way = Way::From,
            ("way", "1") => way = Way::Both,
            ("way", _) => way = Way::To,
            _ if on.contains(&rest) => on.retain(|thing| *thing != rest),
            _ => on.extend(THINGS.iter().filter(|thing| **thing == rest)),
        }
        self.going.wish = Some((on, way));
    }

    /// Now the rights are given.
    fn share(&mut self) {
        let (things, way) = self.wish(&self.its_setup(), true);
        (self.going.has_chosen, self.going.unanswered) = (true, None);
        self.going.wish = Some((things.clone(), way));
        let way = match way {
            Way::Both => "both",
            Way::To => "to",
            Way::From => "from",
        };
        self.setup(json!({ "do": "choose", "things": things, "way": way }));
    }

    /// The computer where somebody presses is the one that asks.
    fn takes(&mut self) {
        if self.its_setup()["asks_here"] != true {
            self.setup(json!({ "do": "take" }));
        }
    }

    fn asks_side(&mut self) {
        // Also if this one chooses already: if the two differ, the place here is told once more, and counts there.
        self.setup(json!({ "do": "take" }));
        self.going.side = answers::place(&self.all, &self.going.other.id);
        (self.going.asks_side, self.going.has_chosen) = (true, true);
        self.open = Open::Pair(Step::Stands);
    }

    /// What to share once more. When the time for both is over, each computer has its own page for that.
    fn change(&mut self) {
        if self.its_setup()["ended"].is_string() {
            self.setup(json!({ "do": "done" }));
            self.open = Open::Device(self.going.other.id.clone());
            return;
        }
        self.takes();
        self.going = Going {
            other: std::mem::take(&mut self.going.other),
            is_held: self.going.is_held,
            side: self.going.side,
            told: "share",
            ..Going::default()
        };
        self.setup(json!({ "do": "page", "page": "share" }));
        self.open = Open::Pair(Step::Share);
    }

    fn done(&mut self, step: Step) {
        if step == Step::Back {
            self.setup(json!({ "do": "done" }));
        } else {
            // It may still be finished from the map.
            self.left = Some(self.going.other.id.clone());
        }
        self.open = Open::Map;
    }

    /// Escape does what "Back" or "Done" does. Where neither stands, "Your desk" is there with all others: what is
    /// still to be chosen goes on from there.
    pub(super) fn escape(&mut self) {
        let Open::Pair(step) = self.open else {
            self.open = Open::Map;
            return;
        };
        let scene = scene(&self.known(), step);
        let is_out = |press: &&Press| press.text == w::walk::BACK || press.of == "done";
        let mut presses = scene.presses.iter().filter(|_| !scene.waits);
        if let Some(press) = presses.find(is_out) {
            return self.go_on(&press.of);
        }
        if step != Step::First && entries(&self.all).any(|d| d["paired"] == true) {
            self.left = self.set_up().map(|d| answers::text(&d["id"]));
            self.open = Open::Map;
        }
    }

    /// Calls an address.
    fn call(&mut self, typed: &str) {
        let typed = typed.trim().to_owned();
        if typed.is_empty() {
            return;
        }
        let address = match typed.parse::<Ipv4Addr>() {
            Ok(ip) => format!("{ip}:1716"),
            Err(_) => typed.clone(),
        };
        self.going.silent = None;
        self.open = Open::Pair(Step::Open);
        let steps = vec![("connect", json!({ "address": address }))];
        self.press(steps, move |desk, said| {
            // It is refused as well when that computer is there already.
            let (id, was_there) = match said.into_iter().next() {
                Some(Ok(answer)) => (Some(answers::text(&answer["id"])), false),
                _ => (answers::at(&desk.all, &address), true),
            };
            // Whoever types its address means it.
            let aside = &desk.all["devices"]["number"]["aside"];
            let is_aside = answers::list(aside).any(|it| it.as_str() == id.as_deref());
            if is_aside {
                desk.number(json!({ "do": "back", "id": id }));
            }
            if desk.open != Open::Pair(Step::Open) {
                return;
            }
            match id {
                Some(id) if entry(&desk.all, &id)["paired"] == true => {
                    desk.open = Open::Device(id);
                }
                // Its page is closed, or this computer was left out there. The page says what to do.
                Some(id) if was_there && !is_aside && entry(&desk.all, &id)["ready"] == false => {
                    desk.going.other = answers::other(&desk.all, &id);
                    desk.open = Open::Pair(Step::Gone);
                }
                Some(_) => {}
                None => {
                    desk.going.silent = Some(typed);
                    desk.open = Open::Pair(Step::Address);
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::*;
    use deskweave_ui::{App, Do};
    use slint::{ComponentHandle, platform::Key};
    use std::{cell::Cell, cell::RefCell, rc::Rc};

    /// "b" has its first page open. `more`: what else the service says of it.
    fn one(more: Value) -> Value {
        let mut device = json!({ "id": "b", "name": "Laptop", "type": "laptop", "paired": false,
            "connected": true, "ready": true, "setup": null });
        for (key, value) in more.as_object().expect("an object") {
            device[key] = value.clone();
        }
        device
    }
    fn number(shows: Value, stopped: Value, from: Value) -> Value {
        json!({ "shows": shows, "wrong": 0, "stopped": stopped, "from": from })
    }
    /// The page for the number, and what the service says then.
    fn at(number: Value, devices: Value) -> Desk {
        let mut desk = desk(Step::Open, json!({}));
        says(&mut desk, number, devices);
        desk
    }
    fn says(desk: &mut Desk, number: Value, devices: Value) {
        desk.hears("devices", json!({ "number": number, "devices": devices }));
        desk.follow();
    }
    fn types() -> Desk {
        at(
            number(json!(null), json!(null), json!(["b"])),
            json!([one(json!({}))]),
        )
    }
    /// After the number. `more`: of `setup`.
    fn set_up(more: Value) -> Value {
        let mut setup = json!({ "asks_here": true, "page": "share", "on": [], "way": "both",
            "locked": [], "cannot": [], "seconds": 600, "ended": null,
            "here": { "asks": null, "desktop": "gnome", "refused": false },
            "there": { "asks": null, "desktop": "other", "refused": false } });
        for (key, value) in more.as_object().expect("an object") {
            setup[key] = value.clone();
        }
        let ids = ["kvm", "files", "clipboard", "screen"];
        let ids = ids.map(|it| match it {
            "screen" => ["screen-show".into(), "screen-look".into()],
            _ => [format!("{it}-send"), format!("{it}-receive")],
        });
        let mut features = json!({});
        for id in ids.concat() {
            features[id] = json!("on");
        }
        one(json!({ "paired": true, "ready": false, "setup": setup, "features": features }))
    }
    fn after_the_number(more: Value) -> Desk {
        at(json!(null), json!([set_up(more)]))
    }
    /// The service says something new of the one that is set up.
    fn then(desk: &mut Desk, more: Value) {
        says(desk, json!(null), json!([set_up(more)]));
    }
    fn stands_right(desk: &mut Desk) {
        desk.all["kvm"]["neighbours"] = json!({ "right": "b" });
    }
    fn page_of(desk: &Desk) -> Step {
        match desk.open {
            Open::Pair(step) => step,
            _ => panic!("another page"),
        }
    }
    fn shown(desk: &Desk) -> deskweave_ui::walk::Scene {
        scene(&desk.known(), page_of(desk))
    }
    /// The line of what the other one may use here, with the words of its signs.
    fn line(scene: &deskweave_ui::walk::Scene) -> String {
        let signs: Vec<_> = scene.signs.iter().map(|it| it.text.as_str()).collect();
        let line = format!("{} {}", scene.shared, signs.join(" + "));
        line.replace(['\u{2068}', '\u{2069}'], "")
    }
    /// A press after the page could be read. The service takes it.
    fn press(desk: &mut Desk, of: &str) {
        desk.turned -= SEEN;
        desk.act(Act::Walk, of);
    }
    /// What was sent, and all of it went well.
    fn sent(desk: &mut Desk) -> Vec<Value> {
        while !desk.waits.is_empty() {
            answer(desk, Ok(json!({})));
        }
        let tried = std::mem::take(&mut desk.tried).into_iter();
        tried
            .map(|(command, args)| json!([command, args]))
            .collect()
    }
    fn typed(desk: &mut Desk, digits: &str) {
        for digit in digits.chars() {
            desk.type_digit(&digit.to_string());
        }
    }

    #[test]
    fn the_page_follows_from_the_answer_alone() {
        let null = || json!(null);
        let two = json!([one(json!({})), one(json!({ "id": "c", "name": "Desk" }))]);
        for (number, devices, page) in [
            (number(null(), null(), json!([])), json!([]), Step::Open),
            (number(null(), null(), json!([])), two.clone(), Step::Open),
            (
                number(json!("0042"), null(), json!([])),
                two.clone(),
                Step::Code,
            ),
            (
                number(null(), null(), json!(["b"])),
                two.clone(),
                Step::Code,
            ),
            (
                number(null(), null(), json!(["b", "c"])),
                two.clone(),
                Step::Many,
            ),
            (
                number(null(), json!("here"), json!([])),
                two.clone(),
                Step::Code,
            ),
            (number(null(), json!("c"), json!([])), two, Step::Code),
            (null(), json!([set_up(json!({}))]), Step::Share),
        ] {
            let desk = at(number.clone(), devices);
            assert!(page_of(&desk) == page, "{number}");
            if number["shows"].is_string() {
                assert_eq!(shown(&desk).number, "0042");
            }
            if number["stopped"] == "c" {
                assert_eq!(desk.going.other.name, "Desk");
            }
        }
    }

    /// Three wrong ones with one of them do not keep the number of another one away.
    #[test]
    fn who_shows_a_number_comes_before_who_has_stopped() {
        let two = json!([one(json!({})), one(json!({ "id": "c", "name": "Desk" }))]);
        let desk = at(number(json!(null), json!("c"), json!(["b"])), two.clone());
        assert_eq!(desk.going.other.id, "b");
        assert!(shown(&desk).places);
        let mut desk = at(number(json!("4827"), json!("c"), json!([])), two.clone());
        assert_eq!(shown(&desk).number, "4827");
        says(&mut desk, number(json!(null), json!("c"), json!([])), two);
        assert_eq!(desk.going.other.id, "c");
        assert!(!shown(&desk).places);
    }

    /// A phone, or an older program, asks to be paired. Only the command answers that: here it is as if nobody asked.
    #[test]
    fn who_asks_to_pair_is_not_seen_anywhere() {
        let mut phone = crate::tests::asks("9B4F21C7");
        phone["id"] = json!("p");
        let null = || json!(null);
        let nobody = || number(null(), null(), json!([]));
        let setup = |page: &str, on: Value| set_up(json!({ "page": page, "on": on }));
        for (number, devices, open) in [
            (null(), json!([]), Open::Map),
            (null(), json!([one(json!({ "paired": true }))]), Open::Map),
            (
                null(),
                json!([one(json!({ "paired": true }))]),
                Open::Settings,
            ),
            (nobody(), json!([]), Open::Pair(Step::Open)),
            (nobody(), json!([]), Open::Pair(Step::Nothing)),
            (nobody(), json!([]), Open::Pair(Step::Address)),
            (nobody(), json!([]), Open::Pair(Step::Gone)),
            (
                number(null(), null(), json!(["b"])),
                json!([one(json!({}))]),
                Open::Map,
            ),
            (
                number(json!("4827"), null(), json!([])),
                json!([one(json!({}))]),
                Open::Map,
            ),
            (null(), json!([setup("share", json!([]))]), Open::Map),
            (
                null(),
                json!([setup("place", json!(["control"]))]),
                Open::Map,
            ),
            (null(), json!([setup("go", json!(["control"]))]), Open::Map),
            (null(), json!([setup("back", json!(["files"]))]), Open::Map),
        ] {
            let seen = |also: Option<&Value>| {
                let mut desk = desk(Step::Open, json!({}));
                desk.open = match (&open, &number) {
                    (Open::Map, Value::Object(_)) => Open::Pair(Step::Open),
                    _ => open.clone(),
                };
                let mut devices = devices.clone();
                let list = devices.as_array_mut().expect("a list");
                list.extend(also.cloned());
                says(&mut desk, number.clone(), devices);
                let view = view(&desk.known(), &desk.open);
                let presses = [&view.scene.presses, &view.notes, &view.right.presses];
                let presses: Vec<_> = presses.into_iter().flatten().cloned().collect();
                let says = [view.scene.title, view.scene.text, view.offer, view.note];
                let bar = view.bar.text.to_string() + &view.question.title;
                let there = view.devices.len() + view.shelf.len();
                (view.page, says, presses, bar, there, desk.tried)
            };
            assert!(seen(Some(&phone)) == seen(None), "{number} {devices}");
        }
    }

    #[test]
    fn four_digits_are_one_try() {
        let mut desk = types();
        typed(&mut desk, "4x8\n2");
        desk.type_digit("\u{8}");
        assert_eq!(shown(&desk).number, "48");
        assert!(desk.tried.is_empty());
        typed(&mut desk, "00123");
        let args = json!({ "do": "type", "id": "b", "number": "4800" });
        assert_eq!(
            desk.tried,
            [("number", args.clone())],
            "more digits do nothing"
        );
        answer(&mut desk, no("wrong"));
        assert_eq!(shown(&desk).number, "");
        assert_eq!(shown(&desk).title, w::walk::ANOTHER_NUMBER);
        typed(&mut desk, "1");
        assert_ne!(shown(&desk).title, w::walk::ANOTHER_NUMBER);
        // Where the number stands nothing can be typed.
        let mut shows = at(
            number(json!("4827"), json!(null), json!([])),
            json!([one(json!({}))]),
        );
        typed(&mut shows, "4827");
        assert!(shows.tried.is_empty() && shown(&shows).number == "4827");
    }

    /// Another computer tries just now. That is nobody's mistake, so it is tried again, and never called wrong.
    /// A device is told as paired before that is on the disk. The page goes on only after that, and if it fails, it
    /// stays and says so: on the side that types, and on the one that shows.
    #[test]
    fn what_cannot_be_saved_is_said_on_both_sides() {
        let paired = || json!([one(json!({ "paired": true, "ready": false }))]);
        let lost = || json!([one(json!({ "why": "not_saved" }))]);
        let nobody = || number(json!(null), json!(null), json!([]));
        let says_so = |desk: &Desk| {
            let bar = desk.bar.as_ref().map(|bar| bar.text.to_string());
            bar.is_some_and(|text| text.starts_with("This could not be saved. "))
        };

        let mut desk = types();
        typed(&mut desk, "4827");
        says(&mut desk, nobody(), paired());
        assert!(page_of(&desk) == Step::Code && shown(&desk).number == "4827");
        says(
            &mut desk,
            number(json!(null), json!(null), json!(["b"])),
            lost(),
        );
        answer(&mut desk, no("not_saved"));
        assert!(page_of(&desk) == Step::Code && says_so(&desk));
        assert_eq!(shown(&desk).number, "", "it can be typed again");

        let shows = |number_: &str| number(json!(number_), json!(null), json!([]));
        let mut desk = at(shows("4827"), json!([one(json!({}))]));
        says(&mut desk, nobody(), paired());
        assert!(page_of(&desk) == Step::Code && shown(&desk).number == "4827");
        assert!(!says_so(&desk));
        says(&mut desk, shows("1306"), lost());
        assert!(page_of(&desk) == Step::Code && says_so(&desk));
        assert_eq!(shown(&desk).number, "1306");

        // It is saved, on either side.
        for mut desk in [at(shows("4827"), json!([one(json!({}))])), types()] {
            says(&mut desk, nobody(), paired());
            says(&mut desk, nobody(), json!([set_up(json!({}))]));
            assert!(page_of(&desk) == Step::Share && !says_so(&desk));
        }
    }

    #[test]
    fn a_busy_one_is_tried_once_more() {
        on_the_clock(types());
        let calls = || ask(|desk| desk.tried.len());
        with(|desk| typed(desk, "4827"));
        with(|desk| answer(desk, no("busy")));
        assert_eq!(calls(), 1, "not at once");
        after(1);
        assert_eq!(calls(), 2);
        with(|desk| answer(desk, no("busy")));
        after(5);
        ask(|desk| {
            assert_eq!(desk.tried.len(), 2, "now a person has to type");
            assert_eq!(shown(desk).number, "");
            assert_eq!(shown(desk).title, w::walk::what_shows("Laptop"));
            assert_eq!(shown(desk).text, w::walk::WAS_BUSY);
        });
        with(|desk| typed(desk, "1"));
        assert_eq!(ask(|desk| shown(desk).text), "");
        with(|desk| typed(desk, "306"));
        assert_eq!(calls(), 3);
        // After any other answer it is never sent again.
        for (i, why) in ["wrong", "gone", "closed", "stopped", "not_saved", "timeout"]
            .iter()
            .enumerate()
        {
            with(|desk| answer(desk, no(why)));
            after(5);
            assert_eq!(calls(), 3 + i, "{why}");
            with(|desk| typed(desk, "1306"));
        }
    }

    /// Nobody has to press anything when the system lets this program into the network.
    #[test]
    fn after_the_settings_of_the_system_it_looks_again() {
        let nobody = || number(json!(null), json!(null), json!([]));
        let mut desk = at(nobody(), json!([]));
        desk.open = Open::Pair(Step::Nothing);
        on_the_clock(desk);
        let looks = || ask(|desk| desk.tried.iter().filter(|it| it.0 == "refresh").count());
        after(30);
        assert_eq!(looks(), 0, "not without a reason");
        for _ in 0..2 {
            with(|desk| desk.ask_system(Step::Nothing));
        }
        after(10);
        assert_eq!(looks(), 1);
        after(10);
        assert_eq!(looks(), 2);
        (0..60).for_each(|_| after(10));
        assert_eq!(looks(), 30, "for five minutes");
        with(|desk| desk.ask_system(Step::Nothing));
        after(10);
        assert_eq!(looks(), 31);
        with(|desk| {
            sent(desk);
            let number = number(json!(null), json!(null), json!(["b"]));
            says(desk, number, json!([one(json!({}))]));
            assert_eq!(page_of(desk), Step::Code);
        });
        after(30);
        assert_eq!(looks(), 0, "somebody is there");
    }

    #[test]
    fn who_types_or_leaves_ends_the_repeat() {
        on_the_clock(types());
        let calls = || ask(|desk| desk.tried.len());
        let busy = || {
            with(|desk| typed(desk, "4827"));
            with(|desk| answer(desk, no("busy")));
        };
        busy();
        with(|desk| typed(desk, "1"));
        assert_eq!(ask(|desk| shown(desk).number), "1");
        after(5);
        assert_eq!(calls(), 1);
        with(|desk| desk.type_digit("\u{8}"));
        busy();
        with(|desk| desk.type_digit("\u{8}"));
        assert_eq!(ask(|desk| shown(desk).number), "482");
        after(5);
        assert_eq!(calls(), 2);
        // The same number, typed by hand in that second: it is sent once.
        with(|desk| desk.type_digit("7"));
        with(|desk| answer(desk, no("busy")));
        with(|desk| typed(desk, "4827"));
        after(5);
        assert_eq!(calls(), 4);
        with(|desk| answer(desk, no("wrong")));
        busy();
        with(|desk| {
            desk.open = Open::Map;
            desk.entered(&Open::Pair(Step::Code));
        });
        after(5);
        assert_eq!(calls(), 5);
    }

    /// "Show it here" was pressed, so the service shows a number until the page closes.
    #[test]
    fn a_number_for_nobody_is_not_shown() {
        let shows = || number(json!("4827"), json!(null), json!([]));
        let is = |connected, ready| json!([one(json!({ "connected": connected, "ready": ready }))]);
        let mut desk = at(shows(), is(true, true));
        assert_eq!(shown(&desk).number, "4827");
        says(&mut desk, shows(), is(false, false));
        assert!(page_of(&desk) == Step::Gone && shown(&desk).number.is_empty());
        says(&mut desk, shows(), is(true, false));
        assert!(page_of(&desk) == Step::Gone, "its page is not open yet");
        says(&mut desk, shows(), is(true, true));
        assert_eq!(shown(&desk).number, "4827");
        // Only the app was closed there. "Back" goes on looking.
        says(&mut desk, shows(), is(true, false));
        assert!(page_of(&desk) == Step::Gone);
        press(&mut desk, "back");
        assert!(page_of(&desk) == Step::Open);
    }

    /// "Not this one" was pressed there. As long as that page is the same one, this one does not begin again.
    #[test]
    fn who_was_put_aside_stays_there() {
        let nobody = || number(json!(null), json!(null), json!([]));
        let mut desk = types();
        for devices in [
            json!([one(json!({ "ready": false }))]),
            // The link breaks, and comes back.
            json!([one(json!({ "ready": false, "connected": false }))]),
            json!([]),
            json!([one(json!({ "ready": false }))]),
        ] {
            says(&mut desk, nobody(), devices);
            assert!(page_of(&desk) == Step::Gone);
            assert_eq!(desk.held.last(), Some(&(true, false)), "the page is open");
        }
        // The page there was closed, and opened anew.
        let from = number(json!(null), json!(null), json!(["b"]));
        says(&mut desk, from, json!([one(json!({}))]));
        assert!(page_of(&desk) == Step::Code);
    }

    /// What the service says while these are left out here.
    fn left(desk: &mut Desk, ids: &[(&str, &str)]) {
        let all = ids
            .iter()
            .map(|(id, name)| one(json!({ "id": id, "name": name, "ready": false })));
        let all = json!(all.collect::<Vec<_>>());
        let aside: Vec<_> = ids.iter().map(|it| it.0).collect();
        let mut nobody = number(json!(null), json!(null), json!([]));
        nobody["aside"] = json!(aside);
        says(desk, nobody, all);
    }
    fn buttons(desk: &Desk) -> Vec<String> {
        let scene = shown(desk);
        let marks = scene.marks.iter().map(|it| &**it).chain([""; 9]);
        let presses = scene.presses.iter().zip(marks);
        presses
            .map(|(it, mark)| format!("{}: {}{mark}", it.of, it.text))
            .collect()
    }

    /// "Not this one" by mistake, and nothing else is connected: the page says it, and one press brings it back.
    #[test]
    fn who_was_left_out_by_mistake_can_be_brought_back() {
        let mut desk = types();
        press(&mut desk, "aside");
        // The answer brings what is new with it.
        desk.all["devices"] = json!(null);
        sent(&mut desk);
        left(&mut desk, &[("b", "Laptop")]);
        assert_eq!(page_of(&desk), Step::Open);
        assert_eq!(shown(&desk).text, w::walk::LEFT_ONE);
        assert_eq!(buttons(&desk), ["again b: Show Laptop again"]);
        press(&mut desk, "again b");
        let back = json!(["number", { "do": "back", "id": "b" }]);
        assert_eq!(sent(&mut desk), [back]);
        assert_eq!(desk.held, [(true, false)], "the page was never closed");
        let from = number(json!(null), json!(null), json!(["b"]));
        says(&mut desk, from, json!([one(json!({}))]));
        assert_eq!(page_of(&desk), Step::Code);

        // Paired in another way, or gone: there is nobody to bring back.
        left(&mut desk, &[("b", "Laptop")]);
        press(&mut desk, "back");
        assert!(!buttons(&desk).is_empty());
        let mut nobody = number(json!(null), json!(null), json!([]));
        nobody["aside"] = json!(["b", "x"]);
        says(&mut desk, nobody, json!([one(json!({ "paired": true }))]));
        assert!(buttons(&desk).iter().all(|it| !it.starts_with("again")));
        assert_eq!(shown(&desk).text, w::walk::LOOKING);
    }

    #[test]
    fn several_that_were_left_out_are_told_apart() {
        let mut desk = desk(Step::Open, json!({}));
        let mac = |id| (id, "MacBook");
        let long = ("d", "The computer below the stairs");
        left(&mut desk, &[mac("b")]);
        left(&mut desk, &[mac("b"), mac("c")]);
        assert_eq!(shown(&desk).text, w::walk::LEFT_SOME);
        let two = [
            "again c: Show MacBook again(2)",
            "again b: Show MacBook again",
        ];
        assert_eq!(buttons(&desk), two);
        // One comes back, and the other one is called as before.
        left(&mut desk, &[mac("c"), long]);
        let name = "again d: Show The computer below the stairs";
        assert_eq!(buttons(&desk), [name, two[0]]);
        // The last one can always be brought back, and there is an end.
        left(&mut desk, &[mac("b"), mac("c"), long, mac("e"), mac("f")]);
        let of: Vec<_> = buttons(&desk).iter().map(|it| it[..7].to_owned()).collect();
        assert_eq!(of, ["again f", "again e", "again d", "again c"]);
        press(&mut desk, "again b");
        assert!(sent(&mut desk).is_empty(), "it does not stand there");
    }

    #[test]
    fn the_address_of_one_that_was_left_out_brings_it_back() {
        let connect = json!(["connect", { "address": "192.0.2.7:1716" }]);
        let back = json!(["number", { "do": "back", "id": "b" }]);
        let there = json!({ "address": "192.0.2.7:40000", "ready": false });
        for (answers, aside, sends, page) in [
            // Its link was gone, or it is there still.
            (
                Ok(json!({ "connected": true, "id": "b" })),
                true,
                true,
                Step::Open,
            ),
            (no("bad_state"), true, true, Step::Open),
            // Left out by the other one: that is said.
            (no("bad_state"), false, false, Step::Gone),
            // It has just come, and says in a moment whether its page is open.
            (
                Ok(json!({ "connected": true, "id": "b" })),
                false,
                false,
                Step::Open,
            ),
        ] {
            let mut nobody = number(json!(null), json!(null), json!([]));
            nobody["aside"] = json!(if aside { vec!["b"] } else { vec![] });
            let mut desk = at(nobody, json!([one(there.clone())]));
            desk.open = Open::Pair(Step::Address);
            press(&mut desk, "call 192.0.2.7");
            answer(&mut desk, answers);
            let mut wanted = vec![connect.clone()];
            wanted.extend(sends.then(|| back.clone()));
            assert_eq!(sent(&mut desk), wanted, "{page:?} {aside}");
            assert_eq!(page_of(&desk), page, "{aside}");
        }
    }

    #[test]
    fn who_is_not_meant_is_put_aside() {
        let mut desk = types();
        press(&mut desk, "aside");
        assert_eq!(
            sent(&mut desk)[0],
            json!(["number", { "do": "aside", "id": "b" }])
        );
        let two = json!([one(json!({})), one(json!({ "id": "c", "name": "Desk" }))]);
        let both = number(json!(null), json!(null), json!(["b", "c"]));
        let mut desk = at(both.clone(), two.clone());
        press(&mut desk, "one c");
        assert!(page_of(&desk) == Step::Code && desk.going.other.id == "c");
        typed(&mut desk, "12");
        says(&mut desk, both, two.clone());
        assert_eq!(
            shown(&desk).number,
            "12",
            "an answer in between takes nothing away"
        );
        // It closes its app: what was typed for it does not go to another one.
        let gone = json!([
            one(json!({})),
            one(json!({ "id": "c", "connected": false, "ready": false }))
        ]);
        says(&mut desk, number(json!(null), json!(null), json!([])), gone);
        assert!(page_of(&desk) == Step::Gone);
        press(&mut desk, "back");
        assert!(page_of(&desk) == Step::Open);
        says(
            &mut desk,
            number(json!(null), json!(null), json!(["b"])),
            two,
        );
        assert_eq!(
            (page_of(&desk) == Step::Code, shown(&desk).number),
            (true, String::new())
        );
    }

    /// The other computer may show its number only as long as somebody looks at this page.
    #[test]
    fn the_page_for_the_number_is_held_only_while_it_is_open() {
        let mut desk = types();
        assert_eq!(desk.held, [(true, false)]);
        desk.follow();
        desk.open = Open::Map;
        desk.entered(&Open::Pair(Step::Code));
        assert_eq!(desk.held, [(true, false), (false, false)]);
        desk.held.clear();
        // From the offer on Your desk with one computer the number stands here at once.
        desk.act(Act::Add, "");
        desk.entered(&Open::Map);
        assert_eq!(desk.held, [(true, true)]);
        desk.waits.clear();
        desk.pending = 0;
        desk.held.clear();
        then(&mut desk, json!({}));
        assert_eq!(desk.held, [(false, false)], "connected");
        // Who sees this screen would see the number, too.
        let mut desk = types();
        desk.all["screen"] = json!({ "now": { "number": 7, "device": "c", "stage": "on",
            "shows": true, "seen": true, "leaveOpen": false }, "last": null });
        desk.held.clear();
        desk.follow();
        if desk.is_seen() {
            assert_eq!(desk.held, [(false, false)]);
            assert!(page_of(&desk) == Step::Seen);
            press(&mut desk, "back");
            assert!(page_of(&desk) == Step::Open && desk.held.len() == 1);
        } else {
            panic!("the screen is seen");
        }
        for id in ["c", "gone"] {
            let mut desk = types();
            desk.all["screen"] = json!({ "now": null, "last": null, "sign": { "number": 7, "device": id, "stage": "ends",
                "name": "Desk", "shows": true, "seen": true, "screens": 3, "leaveOpen": false } });
            desk.follow();
            assert!(page_of(&desk) == Step::Seen);
            assert_eq!(desk.walk(&desk.known()).other.name, "Desk", "{id}");
            assert_eq!(
                shown(&desk).title.replace(['\u{2068}', '\u{2069}'], ""),
                "Desk sees all 3 screens"
            );
        }
        let mut desk = types();
        desk.lose(Away::Stopped);
        desk.hold();
        assert_eq!(desk.held.last(), Some(&(false, false)));
    }

    /// The rights are given with "Go on", and not with a press on a thing.
    #[test]
    fn what_is_shared_is_sent_once() {
        let mut desk = after_the_number(json!({ "cannot": ["screen"] }));
        assert_eq!(shown(&desk).ties.len(), 3);
        for of in [
            "thing control",
            "thing clipboard",
            "way 2",
            "thing clipboard",
        ] {
            press(&mut desk, of);
        }
        press(&mut desk, "thing screen");
        assert!(desk.tried.is_empty());
        press(&mut desk, "share");
        let args = json!({ "do": "choose", "id": "b", "things": ["control"], "way": "to" });
        assert_eq!(sent(&mut desk), [json!(["setup", args])]);
        assert!(page_of(&desk) == Step::Share, "until the answer is there");
        then(&mut desk, json!({ "on": ["control"], "way": "to" }));
        assert!(page_of(&desk) == Step::Stands);
        let place = json!(["setup", { "do": "page", "page": "place", "id": "b" }]);
        assert_eq!(sent(&mut desk), [place]);
        // The side is chosen, and only then told.
        press(&mut desk, "side 1");
        assert!(sent(&mut desk).is_empty());
        press(&mut desk, "side");
        assert_eq!(
            sent(&mut desk)[0],
            json!(["kvm", { "places": { "right": "b" } }])
        );
        stands_right(&mut desk);
        then(
            &mut desk,
            json!({ "on": ["control"], "way": "to", "page": "place" }),
        );
        assert!(page_of(&desk) == Step::Go);
        let told = desk.known().walk;
        assert_eq!((told.side, told.told), (Place::Right, Place::Left));
        // Over, and back.
        desk.all["kvm"]["state"] = json!("driving");
        desk.all["kvm"]["device"] = json!("b");
        sent(&mut desk);
        assert!(page_of(&desk) == Step::Over);
        desk.all["kvm"]["state"] = json!("local");
        sent(&mut desk);
        desk.follow();
        assert!(page_of(&desk) == Step::Back);
        press(&mut desk, "done");
        assert!(desk.open == Open::Map);
        let done = json!(["setup", { "do": "done", "id": "b" }]);
        assert_eq!(sent(&mut desk).last(), Some(&done));
    }

    #[test]
    fn not_now_and_without_a_mouse_end_at_the_last_page() {
        let mut desk = after_the_number(json!({}));
        press(&mut desk, "later");
        let none = json!(["setup", { "do": "choose", "id": "b", "things": [], "way": "both" }]);
        assert_eq!(sent(&mut desk)[0], none);
        desk.follow();
        assert!(page_of(&desk) == Step::Back);
        // Everything stands around this computer already.
        let mut desk = after_the_number(json!({}));
        let around = json!({ "left": "c", "right": "d", "top": "e", "bottom": "f" });
        desk.all["kvm"]["neighbours"] = around;
        for id in ["c", "d", "e", "f"] {
            desk.add(json!({ "id": id, "name": id, "type": "desktop", "paired": true }));
        }
        press(&mut desk, "all");
        press(&mut desk, "share");
        let on = json!(["control", "screen", "clipboard", "files"]);
        sent(&mut desk);
        desk.first()["setup"]["on"] = on;
        desk.follow();
        assert!(page_of(&desk) == Step::Stands);
        sent(&mut desk);
        press(&mut desk, "without");
        let things = json!(["screen", "clipboard", "files"]);
        assert_eq!(sent(&mut desk)[0][1]["things"], things);
        desk.follow();
        assert!(page_of(&desk) == Step::Back);
    }

    /// "Done" at once after "Go on" would be faster than the choice.
    #[test]
    fn done_is_there_when_the_other_one_has_answered() {
        let has_done = |desk: &Desk| !shown(desk).waits;
        let mut desk = after_the_number(json!({}));
        press(&mut desk, "thing files");
        press(&mut desk, "share");
        sent(&mut desk);
        then(&mut desk, json!({ "on": ["files"], "waits": true }));
        assert!(page_of(&desk) == Step::Back && !has_done(&desk));
        press(&mut desk, "done");
        press(&mut desk, "change");
        assert!(page_of(&desk) == Step::Back);
        assert!(sent(&mut desk).iter().all(|sent| sent[1]["do"] != "done"));
        then(&mut desk, json!({ "on": ["files"], "waits": false }));
        assert!(page_of(&desk) == Step::Back && has_done(&desk));
        // The time ran out before the answer.
        let ended = json!({ "on": ["files"], "waits": true, "ended": "over" });
        then(&mut desk, ended);
        assert!(has_done(&desk));
        // Escape loses nothing: it goes on from the map.
        let mut desk = after_the_number(json!({ "on": ["files"], "waits": true }));
        desk.going.has_chosen = true;
        desk.follow();
        assert!(page_of(&desk) == Step::Back);
        sent(&mut desk);
        desk.turned -= SEEN;
        desk.escape();
        assert!(desk.open == Open::Map && desk.left.is_some() && desk.tried.is_empty());
    }

    /// The other one can leave the answer open for as long as it likes. A person always gets on.
    #[test]
    fn nobody_has_to_wait_for_the_other_one() {
        let has_done = || {
            ask(|desk| {
                let scene = shown(desk);
                !scene.waits && scene.presses.iter().any(|press| press.of == "done")
            })
        };
        let says = |more: Value| with(move |desk| then(desk, more.clone()));
        let pass = |seconds: u64| {
            with(|desk| {
                let time = Duration::from_secs(seconds);
                desk.turned -= time;
                desk.going.unanswered = desk.going.unanswered.map(|since| since - time);
            });
            after(seconds);
        };
        let leaves = || {
            with(|desk| {
                sent(desk);
                press(desk, "done");
                assert!(desk.open == Open::Map && desk.left.is_some());
                assert!(desk.tried.is_empty(), "it can still be finished");
            });
        };
        let mut desk = after_the_number(json!({}));
        press(&mut desk, "thing files");
        press(&mut desk, "share");
        sent(&mut desk);
        on_the_clock(desk);
        let open = || json!({ "on": ["files"], "waits": true });
        says(open());
        pass(9);
        says(open());
        assert!(ask(|desk| page_of(desk) == Step::Back) && !has_done());
        pass(1);
        assert!(ask(|desk| page_of(desk) == Step::Unheard) && has_done());
        says(open());
        assert!(ask(|desk| page_of(desk) == Step::Unheard));
        // It goes on by itself.
        says(json!({ "on": ["files"], "waits": false }));
        assert!(ask(|desk| page_of(desk) == Step::Back) && has_done());
        says(open());
        pass(10);
        leaves();
        // A question of the system is open there.
        let question = json!({ "asks": "controlled", "desktop": "gnome", "refused": false });
        for asks_here in [true, false] {
            let more = json!({ "asks_here": asks_here, "page": "system", "there": question, "waits": true });
            let mut desk = after_the_number(more);
            sent(&mut desk);
            stands_right(&mut desk);
            desk.follow();
            desk.entered(&Open::Map);
            DESK.set(Some(desk));
            assert!(ask(|desk| page_of(desk) == Step::Desktop) && !has_done());
            pass(10);
            assert!(ask(|desk| page_of(desk) == Step::Desktop) && has_done());
            leaves();
        }
    }

    /// "Choose here" on both at the same moment.
    #[test]
    fn who_loses_it_shows_what_the_other_one_chose() {
        let mut desk = after_the_number(json!({}));
        press(&mut desk, "thing files");
        press(&mut desk, "thing screen");
        assert_eq!(desk.known().walk.on, ["files", "screen"]);
        for on in [json!([]), json!(["clipboard"])] {
            then(&mut desk, json!({ "asks_here": false, "on": on }));
            let shows = desk.known().walk.on;
            assert_eq!(json!(shows), on);
        }
        // Taken back: it goes on from there, and the other one is told the page.
        then(&mut desk, json!({ "on": ["control"], "page": "place" }));
        assert!(page_of(&desk) == Step::Stands);
        let place = json!(["setup", { "do": "page", "page": "place", "id": "b" }]);
        assert_eq!(sent(&mut desk), [place]);
    }

    #[test]
    fn a_system_is_asked_only_from_its_page() {
        let system = |here: &str, there: &str| {
            let side = |what: &str| {
                let what = Some(what).filter(|what| !what.is_empty());
                json!({ "asks": what, "desktop": "kde", "refused": false })
            };
            json!({ "page": "system", "here": side(here), "there": side(there) })
        };
        for (here, there, side, page) in [
            ("accessibility", "", false, Step::Allow),
            ("", "accessibility", false, Step::Stands),
            ("", "accessibility", true, Step::Allow),
            ("controlled", "", false, Step::Stands),
            ("controlled", "", true, Step::Desktop),
            ("controls", "controlled", true, Step::Desktop),
        ] {
            let mut desk = after_the_number(json!({}));
            if side {
                stands_right(&mut desk);
            }
            then(&mut desk, system(here, there));
            assert!(page_of(&desk) == page, "{here} {there} {side}");
            let has = |desk: &Desk| shown(desk).presses.iter().any(|press| press.of == "system");
            let is_here = !here.is_empty() && page != Step::Stands;
            assert_eq!(has(&desk), is_here, "{here} {there}");
            let before = sent(&mut desk);
            assert!(
                before.iter().all(|sent| sent[1]["do"] == "page"),
                "{before:?}"
            );
            if is_here {
                press(&mut desk, "system");
                assert_eq!(
                    sent(&mut desk),
                    [json!(["setup", { "do": "ask", "id": "b" }])]
                );
            }
        }
    }

    #[test]
    fn the_other_one_chooses() {
        for (page, on, step) in [
            ("share", json!([]), Step::Share),
            ("system", json!([]), Step::Desktop),
            ("place", json!(["control"]), Step::Stands),
            ("go", json!(["control"]), Step::Go),
            ("back", json!(["control"]), Step::Back),
        ] {
            let mut desk = after_the_number(json!({ "asks_here": false, "page": page, "on": on }));
            assert!(page_of(&desk) == step, "{page}");
            assert!(
                desk.tried.is_empty(),
                "{page}: only one of the two tells the page"
            );
            let can_take = shown(&desk).presses.iter().any(|press| press.of == "take");
            assert_eq!(can_take, ["share", "place"].contains(&page), "{page}");
            if can_take {
                press(&mut desk, "take");
                assert_eq!(
                    sent(&mut desk),
                    [json!(["setup", { "do": "take", "id": "b" }])]
                );
            }
        }
        // Its mouse comes here.
        let mut desk =
            after_the_number(json!({ "asks_here": false, "page": "go", "on": ["control"] }));
        desk.all["kvm"] = json!({ "state": "driven", "device": "b" });
        desk.follow();
        assert!(page_of(&desk) == Step::Over && desk.known().walk.came);
    }

    #[test]
    fn it_ends_in_every_way() {
        let end = |why: &str, on: Value, page: &str| {
            after_the_number(json!({ "ended": why, "on": on, "page": page }))
        };
        assert!(page_of(&end("over", json!([]), "share")) == Step::Unfinished);
        assert!(page_of(&end("over", json!([]), "back")) == Step::Back);
        assert!(page_of(&end("over", json!(["files"]), "share")) == Step::Back);
        assert!(page_of(&end("done", json!([]), "back")) == Step::Back);
        // After that each computer has its own page.
        let mut desk = end("over", json!([]), "share");
        press(&mut desk, "change");
        assert!(desk.open == Open::Device("b".into()));
        assert_eq!(sent(&mut desk)[0][1]["do"], "done");
        // Before it both choose once more, here.
        let mut desk = after_the_number(json!({ "asks_here": false, "page": "back" }));
        press(&mut desk, "change");
        let said: Vec<_> = desk.tried.iter().map(|sent| sent.1["do"].clone()).collect();
        assert_eq!(said, ["take", "page"]);
        assert!(page_of(&desk) == Step::Share);
    }

    /// What the desktop of the other one refused is not in `on`, and what somebody turned off here is not in `features`.
    #[test]
    fn the_end_says_what_is_really_shared() {
        let all = json!(["control", "clipboard", "files"]);
        let end = |on: &Value, way: &str, off: &[&str]| {
            let setup = json!({ "ended": "changed", "page": "back", "on": on, "way": way });
            let mut device = set_up(setup);
            for id in off.iter().chain(&["screen-look"]) {
                device["features"][*id] = json!("off");
            }
            let desk = at(json!(null), json!([device]));
            assert!(page_of(&desk) == Step::Back);
            let scene = shown(&desk);
            format!("{} {}", scene.text, line(&scene)).trim().to_owned()
        };
        let says = |text: &str| format!("Both share {text}.");
        assert_eq!(
            end(&all, "both", &[]),
            says("mouse, keyboard, clipboard and files")
        );
        let mouse = "Shared with Laptop: Mouse and keyboard";
        assert_eq!(
            end(&all, "both", &["kvm-receive"]),
            says("clipboard and files")
        );
        let text = format!("{} {mouse}", says("clipboard and files"));
        assert_eq!(end(&all, "both", &["kvm-send"]), text);
        assert_eq!(end(&json!(["clipboard", "files"]), "both", &[]), text);
        let rest = [
            "clipboard-send",
            "clipboard-receive",
            "files-send",
            "files-receive",
        ];
        let to = |off| end(&json!(["control"]), "to", &[&[off][..], &rest].concat());
        assert!(!to("kvm-receive").contains("Shared with"));
        assert!(to("").ends_with(mouse));
        assert_eq!(to("kvm-send"), mouse);

        // "Turn everything off" ends it, too.
        let mut device = set_up(
            json!({ "ended": "changed", "page": "share", "on": ["control", "clipboard", "files"] }),
        );
        for state in device["features"]
            .as_object_mut()
            .expect("a map")
            .values_mut()
        {
            *state = json!("paused");
        }
        let desk = at(json!(null), json!([device]));
        assert!(page_of(&desk) == Step::Back);
        assert_eq!(shown(&desk).text, w::walk::NOTHING_YET);
        assert!(shown(&desk).ropes.iter().all(|rope| rope.reach < 100.0));
    }

    /// A changed right ends the link for a moment, and that is not to be seen.
    #[test]
    fn one_that_does_not_answer_can_be_left() {
        let away = || {
            let mut device = set_up(json!({}));
            device["connected"] = json!(false);
            json!([device])
        };
        on_the_clock(after_the_number(json!({})));
        with(|desk| says(desk, json!(null), away()));
        after(1);
        assert!(ask(|desk| page_of(desk) == Step::Share));
        with(|desk| then(desk, json!({})));
        after(10);
        assert!(ask(|desk| page_of(desk) == Step::Share), "it is back");
        with(|desk| {
            says(desk, json!(null), away());
            desk.going.silence = Instant::now().checked_sub(LINK_BACK);
            desk.follow();
        });
        assert!(ask(|desk| page_of(desk) == Step::Unheard));
        with(|desk| press(desk, "done"));
        assert!(ask(|desk| desk.open == Open::Map && desk.tried.is_empty()));
        with(|desk| then(desk, json!({})));
        assert!(
            ask(|desk| desk.open == Open::Map),
            "it does not come back by itself"
        );
        with(|desk| desk.act(Act::Open, "b"));
        assert!(ask(|desk| page_of(desk) == Step::Share));
    }

    /// The page may have turned under the finger, or the press is meant for another one.
    #[test]
    fn a_press_counts_only_where_it_stands() {
        let mut desk = after_the_number(json!({}));
        desk.act(Act::Walk, "all");
        assert!(desk.going.wish.is_none(), "nobody has read it");
        for of in [
            "share", "take", "done", "aside", "start", "side 0", "unseen", "",
        ] {
            press(&mut desk, of);
            assert!(
                desk.tried.is_empty() && page_of(&desk) == Step::Share,
                "{of}"
            );
        }
        typed(&mut desk, "4827");
        assert!(desk.tried.is_empty());
    }

    /// Each button of each page does something, and Escape is the same as "Back".
    #[test]
    fn every_page_has_a_way_on() {
        let everything = || {
            let mut all: Vec<(&str, Desk)> = vec![
                ("types", types()),
                (
                    "shows",
                    at(
                        number(json!("4827"), json!(null), json!([])),
                        json!([one(json!({}))]),
                    ),
                ),
                (
                    "stopped here",
                    at(
                        number(json!(null), json!("here"), json!([])),
                        json!([one(json!({}))]),
                    ),
                ),
                (
                    "stopped there",
                    at(
                        number(json!(null), json!("b"), json!([])),
                        json!([one(json!({}))]),
                    ),
                ),
                ("share", after_the_number(json!({}))),
                ("waits", after_the_number(json!({ "asks_here": false }))),
                ("back", after_the_number(json!({ "page": "back" }))),
                ("unfinished", after_the_number(json!({ "ended": "over" }))),
                (
                    "place",
                    after_the_number(json!({ "page": "place", "on": ["control"] })),
                ),
                (
                    "system",
                    after_the_number(
                        json!({ "page": "system", "here": { "asks": "accessibility" } }),
                    ),
                ),
            ];
            for step in [Step::Open, Step::Nothing, Step::Address] {
                let mut desk = at(
                    number(json!(null), json!(null), json!([])),
                    json!([one(json!({ "id": "c", "paired": true }))]),
                );
                desk.open = Open::Pair(step);
                desk.turned -= FINDS;
                all.push(("looks", desk));
            }
            let mut desk = after_the_number(json!({ "page": "place", "on": ["control"] }));
            stands_right(&mut desk);
            desk.follow();
            desk.turned -= GOES_OVER;
            all.push(("go", desk));
            all
        };
        for i in 0..everything().len() {
            let (name, desk) = everything().swap_remove(i);
            let presses = shown(&desk).presses;
            assert!(
                !presses.is_empty() || !shown(&desk).tiles.is_empty(),
                "{name}"
            );
            for it in presses {
                let (_, mut desk) = everything().swap_remove(i);
                let was = (desk.open.clone(), desk.tried.len());
                let of = if it.of == "call" {
                    "call 192.0.2.7"
                } else {
                    &it.of
                };
                press(&mut desk, of);
                let is_other =
                    desk.open != was.0 || desk.tried.len() > was.1 || desk.going.wish.is_some();
                // It opens the settings of a Mac or of Windows over the page, which goes on by itself.
                let is_system = it.of == "system";
                assert!(is_other || is_system, "{name}: {}", it.text);
                if is_system && !is_other {
                    let ready = json!([one(json!({}))]);
                    says(
                        &mut desk,
                        number(json!(null), json!(null), json!(["b"])),
                        ready,
                    );
                    assert_eq!(page_of(&desk), Step::Code, "{name}");
                }
                if it.text == w::walk::BACK {
                    let (_, mut other) = everything().swap_remove(i);
                    other.turned -= SEEN;
                    other.act(Act::Cancel, "");
                    assert!(other.open == desk.open, "{name}: Escape");
                }
            }
        }
    }

    /// "b" is new here, and the MacBook stands on the right already.
    fn one_more(devices: &mut Desk, more: Value) {
        devices.all["kvm"]["neighbours"] = json!({ "right": "m" });
        let mac = json!({ "id": "m", "name": "MacBook", "type": "laptop", "paired": true, "connected": true });
        says(devices, json!(null), json!([mac, set_up(more)]));
    }

    /// Whoever is asked for the side sees which ones are taken on both. So the question stays where it is.
    #[test]
    fn a_side_that_is_taken_on_the_other_one_is_grey() {
        let place = |mine| json!({ "asks_here": mine, "page": "place", "on": ["control"] });
        let mut desk = desk(Step::Open, json!({}));
        one_more(&mut desk, place(false));
        assert!(sent(&mut desk).is_empty());
        assert_eq!(shown(&desk).title, w::walk::CONNECTED);
        press(&mut desk, "take");
        assert_eq!(
            sent(&mut desk),
            [json!(["setup", { "do": "take", "id": "b" }])]
        );

        // The MacBook stands on the right here.
        let mut desk = self::desk(Step::Open, json!({}));
        let hears = |desk: &mut Desk, taken: &[&str]| {
            let mut kvm = desk.all["kvm"].clone();
            kvm["neighbours"] = json!({ "right": "m" });
            kvm["takenThere"] = json!({ "b": taken, "m": ["left"] });
            desk.all["kvm"] = kvm;
            let mac = json!({ "id": "m", "name": "MacBook", "type": "laptop", "paired": true, "connected": true });
            says(desk, json!(null), json!([mac, set_up(place(true))]));
        };
        let can_press = |desk: &Desk| {
            let mut tiles = shown(desk).tiles;
            tiles.retain(|tile| !tile.word.is_empty());
            tiles.into_iter().map(|tile| tile.name).collect::<Vec<_>>()
        };
        for (edge, left) in [
            ("left", ["Above", "Below"].as_slice()),
            ("top", &["Left", "Below"]),
            ("bottom", &["Above", "Left"]),
            // There stands the MacBook, so its name is shown.
            ("right", &["Above", "Left", "Below"]),
        ] {
            hears(&mut desk, &[edge]);
            assert_eq!(can_press(&desk), left, "{edge}");
            let text = match edge {
                "right" => String::new(),
                _ => w::walk::taken_there(1, "Laptop"),
            };
            assert_eq!(shown(&desk).text, text, "{edge}");
            assert_eq!(shown(&desk).title, w::walk::where_stands("Laptop"));
        }
        hears(&mut desk, &["bottom"]);
        press(&mut desk, "side 0");
        assert!(shown(&desk).tiles.iter().any(|tile| tile.chosen));
        assert_eq!(
            shown(&desk).text,
            w::walk::taken_there(1, "Laptop"),
            "all the time"
        );

        // It is taken in the moment in which somebody chooses it.
        hears(&mut desk, &[]);
        sent(&mut desk);
        press(&mut desk, "side 0");
        assert!(shown(&desk).tiles.iter().any(|tile| tile.chosen));
        hears(&mut desk, &["left"]);
        assert!(!shown(&desk).tiles.iter().any(|tile| tile.chosen));
        assert!(shown(&desk).presses.is_empty());
        press(&mut desk, "side");
        assert!(sent(&mut desk).is_empty(), "nothing is chosen");
        hears(&mut desk, &[]);
        assert!(!shown(&desk).tiles.iter().any(|tile| tile.chosen));

        // Nor does one count that was told already.
        desk.all["kvm"]["neighbours"]["left"] = json!("b");
        desk.all["kvm"]["takenThere"]["b"] = json!(["left"]);
        let all = desk.all["devices"]["devices"].clone();
        says(&mut desk, json!(null), all);
        assert_eq!(page_of(&desk), Step::Stands);

        hears(&mut desk, &["left", "top", "bottom"]);
        let scene = shown(&desk);
        assert_eq!(scene.title, w::walk::NONE_FREE);
        assert_eq!(scene.presses[0].of, "without");
    }

    #[test]
    fn nobody_is_sent_past_an_edge_without_a_name() {
        for way in ["both", "to", "from"] {
            for mine in [true, false] {
                let mut desk = desk(Step::Open, json!({}));
                let go = json!({ "asks_here": mine, "page": "go", "on": ["control"], "way": way });
                one_more(&mut desk, go.clone());
                desk.open = Open::Pair(Step::Go);
                let scene = shown(&desk);
                // What is on here is said, but nothing of an edge.
                assert!(!scene.text.contains("Push"), "{way} {mine}");
                assert!(!scene.title.is_empty() && !scene.presses.is_empty());
                for (edge, there) in [
                    ("left", "right"),
                    ("right", "left"),
                    ("top", "bottom"),
                    ("bottom", "top"),
                ] {
                    desk.all["kvm"]["neighbours"] = json!({ edge: "b" });
                    let edge = if way == "from" { there } else { edge };
                    let text = shown(&desk).text;
                    assert!(
                        text.contains(&format!("{edge} edge")),
                        "{way} {mine} {edge}: {text}"
                    );
                }
            }
        }
    }

    /// The side was chosen over there, where nobody knows who stands here.
    #[test]
    fn a_side_that_is_taken_here_is_said() {
        let go = |mine| json!({ "asks_here": mine, "page": "go", "on": ["control"] });
        let mut desk = desk(Step::Open, json!({}));
        one_more(&mut desk, go(false));
        for (told, title) in [
            (json!(null), w::walk::go_over("Laptop")),
            (json!("none"), w::walk::go_over("Laptop")),
            // Free: it only has not followed yet.
            (json!("left"), w::walk::go_over("Laptop")),
            (json!("right"), w::walk::which_side("Laptop")),
        ] {
            desk.all["kvm"]["told"] = json!({ "b": told });
            assert_eq!(shown(&desk).title, title, "{told}");
        }
        let text = |desk: &Desk| shown(desk).text.replace(['\u{2068}', '\u{2069}'], "");
        assert_eq!(text(&desk), "Laptop says right.");
        desk.all["kvm"]["neighbours"]["left"] = json!("b");
        for (edge, there) in [("right", "right"), ("top", "above")] {
            desk.all["kvm"]["told"] = json!({ "b": edge });
            let both = format!("This computer says left. Laptop says {there}.");
            assert_eq!(text(&desk), both);
        }

        // Whoever chooses for both now: only that ends it if the side stays the same.
        for mine in [false, true] {
            desk.all["devices"]["devices"][1]["setup"]["asks_here"] = json!(mine);
            desk.open = Open::Pair(Step::Go);
            press(&mut desk, "stands");
            assert_eq!(page_of(&desk), Step::Stands);
            let take = json!(["setup", { "do": "take", "id": "b" }]);
            assert_eq!(sent(&mut desk)[0], take, "{mine}");
        }
        desk.open = Open::Pair(Step::Go);
        press(&mut desk, "later");
        assert_eq!(page_of(&desk), Step::Back);
    }

    /// The other one has not answered yet, and says what was shared before.
    #[test]
    fn what_was_turned_off_counts_at_once() {
        let was = |page| json!({ "on": ["control", "files"], "page": page });
        let mut desk = after_the_number(json!({}));
        stands_right(&mut desk);
        then(&mut desk, was("back"));
        press(&mut desk, "change");
        sent(&mut desk);
        then(&mut desk, was("share"));
        press(&mut desk, "thing control");
        press(&mut desk, "share");
        sent(&mut desk);
        then(&mut desk, was("share"));
        assert_eq!(page_of(&desk), Step::Back);
        assert!(
            !shown(&desk).text.contains("share mouse"),
            "{}",
            shown(&desk).text
        );
    }

    #[test]
    fn not_this_one_leaves_the_three_wrong_ones() {
        let stopped = || number(json!(null), json!("here"), json!([]));
        let gone = || json!([one(json!({ "ready": false }))]);
        let mut desk = at(stopped(), json!([one(json!({}))]));
        assert_eq!(shown(&desk).title, w::walk::THREE_WRONG);
        press(&mut desk, "aside");
        desk.all["devices"] = json!({ "number": stopped(), "devices": gone() });
        sent(&mut desk);
        says(&mut desk, stopped(), gone());
        assert_eq!(page_of(&desk), Step::Open);
        // The next one still cannot try before somebody makes a new number.
        says(&mut desk, stopped(), json!([one(json!({}))]));
        assert_eq!(shown(&desk).title, w::walk::THREE_WRONG);
    }

    #[test]
    fn show_it_here_is_there_for_the_next_one() {
        let has_it = |desk: &Desk| shown(desk).presses.iter().any(|it| it.of == "show");
        let mut desk = at(
            number(json!("4827"), json!(null), json!([])),
            json!([one(json!({}))]),
        );
        let next = |desk: &mut Desk| {
            let two = json!([
                one(json!({ "ready": false })),
                one(json!({ "id": "c", "name": "Desk" }))
            ]);
            says(desk, number(json!(null), json!(null), json!(["c"])), two);
        };
        for leaves in ["aside", "back"] {
            match leaves {
                "aside" => press(&mut desk, leaves),
                _ => desk.back(Step::Code),
            }
            desk.all["devices"] =
                json!({ "number": null, "devices": [one(json!({ "ready": false }))] });
            sent(&mut desk);
            next(&mut desk);
            assert!(has_it(&desk), "{leaves}");
            desk.going.shown = Some("4827".into());
            assert!(!has_it(&desk));
        }
    }

    /// The other one says that nothing is on. What it may use here is said by this one alone.
    #[test]
    fn what_is_on_here_is_said_here() {
        let page = |mine: bool, page, on: &[&str], ended: Value| {
            let more = json!({ "asks_here": mine, "page": page, "on": on, "ended": ended });
            let scene = shown(&after_the_number(more));
            (scene.text.clone(), line(&scene))
        };
        let here = "Shared with Laptop: Mouse and keyboard + Clipboard + Files";
        let there = w::walk::choose_there("Laptop");
        assert_eq!(
            page(false, "share", &[], json!(null)),
            (there.clone(), here.into())
        );
        assert_eq!(page(false, "place", &[], json!(null)).1, here);
        for ended in ["done", "changed"] {
            // Not "Nothing is shared yet."
            let back = page(false, "back", &[], json!(ended));
            assert_eq!(back, (String::new(), here.into()));
        }
        // Where it is chosen here, or named already, it is not said twice.
        assert_eq!(page(true, "share", &THINGS, json!(null)).1, " ");
        assert_eq!(page(false, "back", &THINGS, json!("done")).1, " ");
        let rest = here.replace("Mouse and keyboard + ", "");
        assert_eq!(page(true, "share", &["control"], json!(null)).1, rest);

        // As soon as the switch is on, also while the other one says nothing new.
        let mut device = set_up(json!({ "asks_here": false, "page": "share" }));
        let features = device["features"].as_object_mut().expect("a map");
        features.values_mut().for_each(|it| *it = json!("off"));
        let mut desk = at(json!(null), json!([device]));
        let mut is_said = String::new();
        for (id, more) in [
            // This one may control the other: nothing that it could do here.
            ("kvm-send", ""),
            ("screen-show", ""),
            // It asks each time.
            ("screen-look", ""),
            ("clipboard-receive", "Clipboard, only to this computer"),
            ("files-send", " + Files, only to Laptop"),
            ("files-receive", " + Files"),
        ] {
            is_said = is_said.replace(" + Files, only to Laptop", "") + more;
            desk.all["devices"]["devices"][0]["features"][id] = json!("on");
            desk.follow();
            let all = if is_said.is_empty() {
                " "
            } else {
                "Shared with Laptop: "
            };
            assert_eq!(line(&shown(&desk)), format!("{all}{is_said}"), "{id}");
            assert_eq!(shown(&desk).text, there);
        }
        desk.all["devices"]["devices"][0]["screenAlways"] = json!(true);
        let all = format!("Shared with Laptop: {is_said} + Screen");
        assert_eq!(line(&shown(&desk)), all);
        desk.all["devices"]["devices"][0]["features"]["screen-look"] = json!("off");
        assert!(!line(&shown(&desk)).contains("Screen"));
    }

    /// Every set of rights, on every page: the line has just these. The other one tells of none, or only of
    /// the mouse while that is over there.
    #[test]
    fn the_line_says_what_is_on_and_nothing_else() {
        let ids = [
            "kvm-receive",
            "clipboard-send",
            "clipboard-receive",
            "files-send",
            "files-receive",
            "screen-look",
            "kvm-send",
            "screen-show",
        ];
        let mut pages = Vec::new();
        for page in ["share", "system", "place", "go", "over", "back"] {
            for (mine, silent) in [(false, false), (true, false), (false, true)] {
                let over: &[_] = if page == "over" { &["control"] } else { &[] };
                let more = json!({ "asks_here": mine, "page": page, "on": over });
                let mut desk = after_the_number(more);
                if silent {
                    desk.all["devices"]["devices"][0]["connected"] = json!(false);
                    desk.going.silence = Instant::now().checked_sub(LINK_BACK * 2);
                    desk.follow();
                } else if page == "over" {
                    desk.all["kvm"]["state"] = json!("driving");
                    desk.all["kvm"]["device"] = json!("b");
                    desk.follow();
                }
                pages.push(page_of(&desk));
                for set in 0..512 {
                    let is_on = |at: usize| set >> at & 1 == 1;
                    let device = &mut desk.all["devices"]["devices"][0];
                    for (at, id) in ids.iter().enumerate() {
                        device["features"][*id] = json!(if is_on(at) { "on" } else { "off" });
                    }
                    device["screenAlways"] = json!(is_on(8));
                    let two = |name: &str, there, here| match (is_on(there), is_on(here)) {
                        (true, true) => name.to_owned(),
                        (true, false) => format!("{name}, only to Laptop"),
                        (false, true) => format!("{name}, only to this computer"),
                        (false, false) => String::new(),
                    };
                    let one = |name: &str, is_on| if is_on { name.into() } else { String::new() };
                    let mut signs = vec![
                        one("Mouse and keyboard", is_on(0)),
                        two("Clipboard", 1, 2),
                        two("Files", 3, 4),
                        one("Screen", is_on(5) && is_on(8)),
                    ];
                    signs.retain(|sign| !sign.is_empty());
                    let who = if signs.is_empty() {
                        ""
                    } else {
                        "Shared with Laptop:"
                    };
                    let line_is = format!("{who} {}", signs.join(" + "));
                    assert_eq!(line(&shown(&desk)), line_is, "{page} {mine} {silent}");
                }
            }
        }
        for step in [
            Step::Share,
            Step::Stands,
            Step::Go,
            Step::Over,
            Step::Back,
            Step::Unheard,
        ] {
            assert!(pages.contains(&step), "{step:?}");
        }
    }

    /// Who may look without asking is said on every page, whatever was chosen, here or there. Nothing else says so, and the
    /// last page does not say less beside it.
    #[test]
    fn the_eye_says_that_nobody_asks() {
        let ways = [None, Some(Way::Both), Some(Way::To), Some(Way::From)];
        let words = |way| match way {
            Way::Both => "both",
            Way::To => "to",
            Way::From => "from",
        };
        for page in ["share", "system", "place", "go", "over", "back"] {
            for (told, wish) in ways.iter().flat_map(|told| ways.map(|wish| (*told, wish))) {
                for (mine, is_on, always) in (0..8).map(|n| (n & 1 > 0, n & 2 > 0, n & 4 > 0)) {
                    let on: &[_] = if told.is_some() { &THINGS } else { &[] };
                    let way = told.unwrap_or(Way::Both);
                    let more =
                        json!({ "asks_here": mine, "page": page, "on": on, "way": words(way) });
                    let mut desk = after_the_number(more);
                    desk.going.wish = wish.map(|way| (THINGS.to_vec(), way));
                    let device = &mut desk.all["devices"]["devices"][0];
                    device["features"]["screen-look"] = json!(if is_on { "on" } else { "off" });
                    device["screenAlways"] = json!(always);
                    let scene = shown(&desk);
                    let what = format!("{page} {told:?} {wish:?} {mine} {is_on} {always}");
                    let is_there = scene.signs.iter().any(|sign| sign.text == "Screen");
                    assert_eq!(is_there, is_on && always, "{what}");
                    let is_less = page == "back" && way != Way::To && scene.text.contains("ask");
                    assert!(!is_there || !is_less, "{what}: {}", scene.text);
                    let is_apart = scene.ropes.iter().any(|rope| rope.reach < 100.0);
                    assert!(page != "back" || !is_there || !is_apart, "{what}");
                }
            }
        }
    }

    /// Whether this page says that `it` may do everything here. `more`: what the setup tells.
    fn says_all_that_is_on(third: bool, more: &Value) -> Step {
        let mut desk = desk(Step::Open, json!({}));
        match third {
            true => one_more(&mut desk, more.clone()),
            false => says(&mut desk, json!(null), json!([set_up(more.clone())])),
        }
        for device in desk.all["devices"]["devices"]
            .as_array_mut()
            .expect("a list")
        {
            device["screenAlways"] = json!(true);
        }
        let (step, scene) = (page_of(&desk), shown(&desk));
        if step == Step::Open {
            // It has just asked to be the one that asks for the side.
            assert!(third && more["page"] == "place");
            return step;
        }
        let text = format!("{} {} {}", scene.title, scene.text, line(&scene)).to_lowercase();
        // "Only Laptop controls this one and may ask to see it."
        let is_rule = more["way"] == "from" && text.contains("controls");
        for (thing, words) in [
            ("control", &["mouse", "keyboard"][..]),
            ("screen", &["screen"]),
            ("clipboard", &["clipboard"]),
            ("files", &["files"]),
        ] {
            let is_lit = scene.ties.iter().any(|tie| tie.word == thing && tie.on);
            // A question of the system is about the mouse.
            let is_asked = thing == "control" && !more["here"]["asks"].is_null();
            let is_rule = is_rule && ["control", "screen"].contains(&thing);
            let is_said = words.iter().all(|word| text.contains(word));
            assert!(
                is_lit || is_asked || is_rule || is_said,
                "{step:?}, {thing}: {text} {more}"
            );
        }
        step
    }

    /// Everything is on here, and the other one tells this or that.
    #[test]
    fn no_page_leaves_out_what_is_on_here() {
        let told = [
            (&[][..], "both"),
            (&THINGS, "both"),
            (&THINGS, "to"),
            (&THINGS, "from"),
        ];
        let mut pages = Vec::new();
        for page in ["share", "system", "place", "go", "over", "back"] {
            for asks_here in [false, true] {
                for (on, way) in told {
                    for (ended, question) in [
                        (json!(null), json!(null)),
                        (json!(null), json!("controlled")),
                        (json!(null), json!("accessibility")),
                        (json!("done"), json!(null)),
                        (json!("changed"), json!(null)),
                    ] {
                        let here =
                            json!({ "asks": question, "desktop": "gnome", "refused": false });
                        let more = json!({ "asks_here": asks_here, "page": page, "on": on, "way": way,
                            "ended": ended, "here": here });
                        pages.push(says_all_that_is_on(false, &more));
                        pages.push(says_all_that_is_on(true, &more));
                    }
                }
            }
        }
        for step in [
            Step::Share,
            Step::Allow,
            Step::Desktop,
            Step::Stands,
            Step::Go,
            Step::Back,
        ] {
            assert!(pages.contains(&step), "{step:?}");
        }
    }

    /// Neither where this service has no screens, nor where only the other one has none, or has locked them. Only that the
    /// other one may always see this screen is said, as long as it is on.
    #[test]
    fn a_screen_that_one_of_the_two_cannot_show_is_named_only_while_it_is_on() {
        let mut pages = Vec::new();
        let ends = [json!(null), json!("done"), json!("changed")];
        for page in ["share", "system", "place", "go", "over", "back"] {
            for (asks_here, has_it, answers) in [
                (true, true, true),
                (true, false, true),
                (false, true, true),
                (false, false, true),
                (true, true, false),
                (true, false, false),
            ] {
                for (way, ended) in ["both", "to", "from"]
                    .iter()
                    .flat_map(|way| ends.iter().map(move |end| (way, end)))
                {
                    for (on, question) in [
                        (&[][..], json!(null)),
                        (&THINGS, json!(null)),
                        (&["screen"], json!(null)),
                        (&THINGS, json!("controlled")),
                        (&THINGS, json!("controls")),
                        (&THINGS, json!("accessibility")),
                    ] {
                        let locked: &[_] = if has_it { &["screen"] } else { &[] };
                        // The service never calls something on that one of the two cannot do. A wish may be older.
                        let is_wish = page == "share" && ended.is_null();
                        let on = on.iter().filter(|it| is_wish || **it != "screen");
                        let on: Vec<_> = on.collect();
                        let here =
                            json!({ "asks": question, "desktop": "gnome", "refused": false });
                        let more = json!({ "asks_here": asks_here, "page": page, "on": on, "way": way,
                            "ended": ended, "here": here, "cannot": ["screen"], "locked": locked });
                        let mut desk = after_the_number(more.clone());
                        let device = &mut desk.all["devices"]["devices"][0];
                        device["screenAlways"] = json!(has_it);
                        device["connected"] = json!(answers);
                        if !has_it {
                            let features = device["features"].as_object_mut().expect("rights");
                            features.retain(|id, _| !id.starts_with("screen"));
                        }
                        let mut hears = |desk: &mut Desk| {
                            let scene = shown(desk);
                            let ties = scene
                                .ties
                                .iter()
                                .map(|it| format!("{} {}", it.word, it.text));
                            let (screen, signs): (Vec<_>, Vec<_>) =
                                scene.signs.iter().partition(|it| it.word == "screen");
                            assert_eq!(screen.len(), usize::from(has_it), "{more}");
                            let signs = signs.iter().map(|it| format!("{} {}", it.word, it.text));
                            let presses = scene.presses.iter().map(|it| it.text.to_string());
                            let all: Vec<_> = ties.chain(signs).chain(presses).collect();
                            let all = format!(
                                "{} {} {} {}",
                                scene.title,
                                scene.text,
                                scene.shared,
                                all.join(" ")
                            );
                            let is_about = ["screen", "ask to see"].iter().any(|it| {
                                let all = all.to_lowercase();
                                all.contains(it)
                            });
                            assert!(!is_about, "{:?}: {all} {more}", page_of(desk));
                            if page_of(desk) == Step::Share && asks_here {
                                assert_eq!(scene.ties.len(), 3);
                            }
                            pages.push(page_of(desk));
                        };
                        hears(&mut desk);
                        // All at once does not bring it either.
                        if page_of(&desk) == Step::Share && asks_here {
                            press(&mut desk, "all");
                            hears(&mut desk);
                        }
                        for step in [Step::Over, Step::Unheard] {
                            desk.open = Open::Pair(step);
                            hears(&mut desk);
                        }
                    }
                }
            }
        }
        for step in [
            Step::Share,
            Step::Allow,
            Step::Desktop,
            Step::Stands,
            Step::Go,
            Step::Over,
            Step::Back,
            Step::Unheard,
        ] {
            assert!(pages.contains(&step), "{step:?}");
        }
    }

    /// The clipboard is on here, but the other computer has none, or an administrator there has locked it. So nothing on the
    /// page can be pressed for it, and the line says it, also when something else is pressed.
    #[test]
    fn what_is_on_and_cannot_be_chosen_is_still_said() {
        for list in ["cannot", "locked"] {
            let mut desk = after_the_number(json!({ list: ["clipboard"] }));
            let is_said = |desk: &Desk| shown(desk).signs.iter().any(|it| it.word == "clipboard");
            assert!(is_said(&desk), "{list}");
            for of in ["thing files", "all", "thing files"] {
                press(&mut desk, of);
                assert!(is_said(&desk), "{list}: {of}");
            }
        }
    }

    /// Chosen here for both, and then the walk goes on: nobody hears of their own choice.
    #[test]
    fn what_was_chosen_here_needs_no_other_word() {
        let here = |page, on: &[&str]| json!({ "asks_here": true, "page": page, "on": on });
        let mut desk = after_the_number(here("share", &[]));
        press(&mut desk, "all");
        press(&mut desk, "share");
        sent(&mut desk);
        for page in ["place", "go"] {
            then(&mut desk, here(page, &THINGS));
            assert_eq!(shown(&desk).shared, "", "{page}");
        }
        let mut desk = after_the_number(here("share", &[]));
        press(&mut desk, "thing files");
        press(&mut desk, "share");
        sent(&mut desk);
        then(&mut desk, here("place", &["files"]));
        let here = "Shared with Laptop: Mouse and keyboard + Clipboard";
        assert_eq!(line(&shown(&desk)), here);
    }

    #[test]
    fn many_that_show_a_number_leave_a_way_on() {
        let says = |desk: &mut Desk, ids: &[&str]| {
            let all = ids.iter().map(|id| one(json!({ "id": id, "name": id })));
            let all = json!(all.collect::<Vec<_>>());
            says(desk, number(json!(null), json!(null), json!(ids)), all);
            let presses = shown(desk).presses;
            presses
                .iter()
                .map(|it| it.of.to_string())
                .collect::<Vec<_>>()
        };
        let mut desk = desk(Step::Open, json!({}));
        assert_eq!(says(&mut desk, &["n", "z"]), ["one n", "one z", "show"]);
        // The service has them in another order. Who came first stays where it is.
        let all = says(&mut desk, &["a", "b", "c", "d", "n", "z"]);
        assert_eq!(all, ["one n", "one z", "one a", "one b", "one c", "show"]);
        let all = says(&mut desk, &["a", "b", "c", "d", "z"]);
        assert_eq!(all, ["one z", "one a", "one b", "one c", "one d", "show"]);
        press(&mut desk, "show");
        assert_eq!(sent(&mut desk), [json!(["number", { "do": "show" }])]);
    }

    /// The second one with a name says so, as long as this page is open, also when the first one is gone.
    #[test]
    fn those_with_one_name_are_told_apart() {
        let says = |desk: &mut Desk, all: &[(&str, &str)]| {
            let ids: Vec<_> = all.iter().map(|it| it.0).collect();
            let all = all
                .iter()
                .map(|(id, name)| one(json!({ "id": id, "name": name })));
            let all = json!(all.collect::<Vec<_>>());
            says(desk, number(json!(null), json!(null), json!(ids)), all);
            let scene = shown(desk);
            let marks = scene.marks.iter().map(|it| &**it).chain([""]);
            let presses = scene.presses.iter().zip(marks);
            let of = presses.map(|(it, mark)| format!("{} {}{mark}", it.of, it.text));
            of.collect::<Vec<_>>()
        };
        let mac = |id| (id, "MacBook");
        let mut desk = desk(Step::Open, json!({}));
        says(&mut desk, &[mac("a")]);
        assert_eq!(page_of(&desk), Step::Code);
        let five = says(&mut desk, &["a", "b", "c", "d", "e"].map(mac));
        let marked = [
            "one a MacBook",
            "one b MacBook(2)",
            "one c MacBook(3)",
            "one d MacBook(4)",
            "one e MacBook(5)",
            "show Show it here",
        ];
        assert_eq!(five, marked);
        assert_eq!(says(&mut desk, &["b", "c", "d", "e"].map(mac)), marked[1..]);
        // Nobody gets the place of one that has gone, but that one itself. The same with a sign that nobody sees.
        let again = says(
            &mut desk,
            &[mac("b"), mac("c"), ("f", "Mac\u{200B}Book"), mac("a")],
        );
        assert_eq!(
            again,
            [
                "one b MacBook(2)",
                "one c MacBook(3)",
                "one f Mac\u{200B}Book(6)",
                "one a MacBook",
                "show Show it here"
            ]
        );
        // Its owner may have called it so, or calls it otherwise now.
        let all = says(
            &mut desk,
            &[mac("b"), ("c", "Studio"), ("g", "MacBook (2)")],
        );
        assert_eq!(
            all[..3],
            ["one b MacBook(2)", "one c Studio", "one g MacBook (2)(2)"]
        );
        // The mark is all that is new: each has the colour that it has everywhere.
        let many = desk.known().walk.many;
        let has_its_own = |it: &Other| it.tone == answers::other(&desk.all, &it.id).tone;
        assert!(many.len() == 3 && many.iter().all(has_its_own));
        // The page went away. When it comes back, it begins anew.
        says(&mut desk, &[mac("c")]);
        assert_eq!(page_of(&desk), Step::Code);
        let all = says(&mut desk, &[mac("c"), mac("b")]);
        assert_eq!(all[..2], ["one c MacBook", "one b MacBook(2)"]);
        press(&mut desk, "one b");
        assert_eq!(shown(&desk).title, w::walk::what_shows("MacBook"));
    }

    /// Each page that says something else after a while is drawn again then, and changes nothing else.
    #[test]
    fn a_page_that_takes_long_says_it_in_time() {
        on_the_clock(types());
        for (step, seconds) in [
            (Step::Open, 10),
            (Step::Go, 15),
            (Step::Allow, 10),
            (Step::Desktop, 10),
            (Step::Stands, 10),
        ] {
            DESK.set(Some(after_the_number(json!({}))));
            with(|desk| desk.open = Open::Pair(step));
            let draws = || ask(|desk| desk.draws);
            let was = draws();
            after(seconds - 1);
            assert_eq!(draws(), was, "{step:?}");
            for (gone, late) in [(1, false), (seconds, true)] {
                with(|desk| desk.turned = Instant::now() - Duration::from_secs(gone));
                assert_eq!(ask(|desk| desk.known().walk.late), late, "{step:?}");
            }
            let was = draws();
            after(1);
            assert_eq!(draws(), was + 1, "{step:?}");
            // And after the page was left.
            with(|desk| desk.open = Open::Pair(step));
            with(|desk| desk.open = Open::Settings);
            let sent = ask(|desk| desk.tried.len());
            after(60);
            assert!(ask(
                |desk| desk.open == Open::Settings && desk.tried.len() == sent
            ));
        }
    }

    #[test]
    fn a_lost_link_is_said_after_a_moment() {
        let place = || json!({ "page": "place", "on": ["control"] });
        let lost = |desk: &mut Desk| {
            sent(desk);
            let mut it = set_up(place());
            it["connected"] = json!(false);
            says(desk, json!(null), json!([it]));
        };
        let is_long_ago = |desk: &mut Desk| {
            desk.going.silence = desk.going.silence.map(|it| it - LINK_BACK);
        };
        on_the_clock(types());
        for (open, page) in [
            (Open::Pair(Step::Stands), Open::Pair(Step::Unheard)),
            (Open::Settings, Open::Settings),
        ] {
            DESK.set(Some(after_the_number(place())));
            with(lost);
            assert!(
                ask(|desk| desk.open == Open::Pair(Step::Stands)),
                "not at once"
            );
            with(|desk| desk.open = open);
            with(is_long_ago);
            after(4);
            assert!(ask(|desk| desk.open != Open::Pair(Step::Unheard)));
            after(1);
            assert!(ask(|desk| desk.open == page));
        }
        // It was back in time.
        DESK.set(Some(after_the_number(place())));
        with(lost);
        with(|desk| then(desk, place()));
        after(5);
        assert!(ask(|desk| page_of(desk) == Step::Stands));
    }

    #[test]
    fn a_late_answer_changes_no_other_page() {
        for why in ["wrong", "busy", "not_saved"] {
            let mut desk = types();
            typed(&mut desk, "4827");
            let was = std::mem::replace(&mut desk.open, Open::Settings);
            desk.entered(&was);
            answer(&mut desk, no(why));
            let going = &desk.going;
            assert!(
                !going.was_wrong && !going.was_busy && !going.repeats,
                "{why}"
            );
            assert!(desk.open == Open::Settings, "{why}");
        }
    }

    #[test]
    fn the_number_is_held_while_somebody_looks_for_the_other_one() {
        on_the_clock(types());
        for step in [
            Step::Code,
            Step::Nothing,
            Step::Address,
            Step::Gone,
            Step::Many,
            Step::Offline,
        ] {
            with(|desk| desk.open = Open::Pair(step));
            assert!(
                ask(|desk| desk.held.last() == Some(&(true, false))),
                "{step:?}"
            );
        }
        for open in [Open::Map, Open::Settings, Open::Pair(Step::First)] {
            with(|desk| desk.open = Open::Pair(Step::Code));
            with(|desk| desk.open = open);
            assert!(ask(|desk| desk.held.last().is_some_and(|it| !it.0)));
        }
    }

    /// The mouse on a third computer, or the end of the setup, is not mistaken for the try.
    #[test]
    fn only_the_mouse_on_this_one_counts() {
        let mut desk = after_the_number(json!({ "page": "go", "on": ["control"] }));
        stands_right(&mut desk);
        for (device, page) in [("m", Step::Go), ("b", Step::Over)] {
            sent(&mut desk);
            desk.all["kvm"]["state"] = json!("driving");
            desk.all["kvm"]["device"] = json!(device);
            desk.follow();
            assert_eq!(page_of(&desk), page);
        }
        let mut desk = after_the_number(json!({ "page": "place", "on": ["control"] }));
        assert_eq!(page_of(&desk), Step::Stands);
        sent(&mut desk);
        then(
            &mut desk,
            json!({ "page": "place", "on": ["control"], "ended": "done" }),
        );
        assert_eq!(page_of(&desk), Step::Back);
    }

    /// Where no button leads out, Escape does, as soon as there is anything else to see.
    #[test]
    fn escape_leaves_every_page() {
        let mut desk = after_the_number(json!({ "page": "system", "asks_here": false }));
        desk.act(Act::Cancel, "");
        assert!(desk.open == Open::Map);
        assert_eq!(desk.held.last(), None);
        then(&mut desk, json!({ "page": "back" }));
        assert!(desk.open == Open::Map, "it does not come back by itself");
        assert!(desk.tried.is_empty(), "and is not over");
        desk.act(Act::Open, "b");
        assert!(page_of(&desk) == Step::Back);
        for (step, more) in [
            (Step::Offline, true),
            (Step::Many, true),
            (Step::Code, true),
            (Step::Code, false),
            (Step::First, true),
        ] {
            let mut desk = types();
            if more {
                desk.add(json!({ "id": "c", "name": "c", "type": "desktop", "paired": true }));
            }
            desk.open = Open::Pair(step);
            desk.turned -= SEEN;
            desk.act(Act::Cancel, "");
            assert_eq!(desk.open == Open::Map, more && step != Step::First);
        }
    }

    /// What was agreed stays, and the way goes on from where it was, however often Escape is pressed.
    #[test]
    fn escape_ends_no_setup() {
        let question = json!({ "asks": "controlled", "desktop": "gnome", "refused": false });
        for (more, page) in [
            (json!({}), Step::Share),
            (
                json!({ "on": ["control", "files"], "page": "place" }),
                Step::Stands,
            ),
            (
                json!({ "on": ["control"], "page": "system", "here": question }),
                Step::Desktop,
            ),
            (json!({ "on": ["control"], "page": "go" }), Step::Go),
        ] {
            let mut desk = after_the_number(json!({}));
            if page != Step::Share {
                press(&mut desk, "thing control");
                press(&mut desk, "share");
                sent(&mut desk);
            }
            if [Step::Desktop, Step::Go].contains(&page) {
                stands_right(&mut desk);
            }
            then(&mut desk, more);
            assert_eq!(page_of(&desk), page);
            sent(&mut desk);
            for _ in 0..3 {
                desk.act(Act::Cancel, "");
                let sent = sent(&mut desk);
                // Only where it stands now, and who asks.
                let is_kept = |it: &Value| {
                    it[0] == "setup" && ["page", "take"].iter().any(|what| it[1]["do"] == *what)
                };
                assert!(sent.iter().all(is_kept), "{page:?}: {sent:?}");
            }
            assert!(desk.open == Open::Map, "{page:?}");
            desk.act(Act::Open, "b");
            let goes_on = [Step::Share, Step::Stands, Step::Desktop, Step::Go];
            assert!(goes_on.contains(&page_of(&desk)), "{page:?}");
        }
    }

    /// The app without a mouse: what a key does goes to the desk of this test, and its page is shown after that.
    struct Keys {
        app: App,
        heard: Rc<RefCell<String>>,
        /// Only listens what a press would do.
        tries: Rc<Cell<bool>>,
    }
    impl Keys {
        fn new(desk: Desk) -> Self {
            on_the_clock(desk);
            let app = deskweave_ui::window().expect("a window");
            let (heard, tries) = (
                Rc::<RefCell<String>>::default(),
                Rc::<Cell<bool>>::default(),
            );
            let (hears, only) = (heard.clone(), tries.clone());
            app.global::<Do>().on_act(move |act, of| {
                *hears.borrow_mut() = of.to_string();
                if !only.get() {
                    with(|desk| {
                        desk.turned -= SEEN;
                        desk.act(act, &of);
                    });
                }
            });
            app.global::<Do>()
                .on_key(|text| with(|desk| desk.type_digit(&text)));
            let keys = Self { app, heard, tries };
            keys.look();
            keys
        }
        /// The page is shown, and has been read.
        fn look(&self) {
            deskweave_ui::show(&self.app, ask(|desk| view(&desk.known(), &desk.open)));
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(1100));
        }
        fn key(&self, key: impl Into<slint::SharedString>) {
            use slint::platform::WindowEvent::{KeyPressed, KeyReleased};
            let text = key.into();
            let window = self.app.window();
            window.dispatch_event(KeyPressed { text: text.clone() });
            window.dispatch_event(KeyReleased { text });
            self.look();
        }
        /// The service says something new.
        fn hears(&self, change: impl FnOnce(&mut Desk)) {
            with(change);
            self.look();
        }
        /// Tab until this one has the keyboard, and then the key.
        fn press(&self, of: &str, key: Key) {
            for _ in 0..30 {
                self.key(Key::Tab);
                self.heard.take();
                self.tries.set(true);
                self.key(key);
                self.tries.set(false);
                if self.heard.take() == of {
                    return self.key(key);
                }
            }
            panic!("no key reaches {of}: {:?}", ask(|desk| shown(desk).title));
        }
        fn is_at(&self, step: Step) {
            assert_eq!(ask(page_of), step);
        }
    }

    /// From the number to the last page, and never a mouse.
    #[test]
    fn the_whole_way_goes_with_keys_alone() {
        use Key::{Return, Space};
        let took = || {
            let mut all = Vec::new();
            with(|desk| all = sent(desk));
            all
        };
        let on = |page| json!({ "on": ["control"], "way": "to", "page": page });
        let keys = Keys::new(types());
        // The number at once, without going anywhere first.
        for key in ["4", "9", "x"] {
            keys.key(key);
        }
        assert_eq!(ask(|desk| shown(desk).number), "49");
        keys.key(Key::Backspace);
        // Also when a button has the keyboard.
        keys.key(Key::Tab);
        for key in ["8", "2", "7"] {
            keys.key(key);
        }
        let typed = json!(["number", { "do": "type", "id": "b", "number": "4827" }]);
        assert_eq!(took(), [typed]);

        keys.hears(|desk| then(desk, json!({})));
        keys.is_at(Step::Share);
        keys.press("thing clipboard", Space);
        keys.press("thing control", Return);
        assert_eq!(ask(|desk| shown(desk).arrow), 1);
        keys.press("way 2", Space);
        keys.press("thing clipboard", Return);
        keys.press("share", Return);
        let args = json!({ "do": "choose", "id": "b", "things": ["control"], "way": "to" });
        assert_eq!(took(), [json!(["setup", args])]);

        keys.hears(|desk| then(desk, on("share")));
        keys.is_at(Step::Stands);
        keys.press("side 2", Return);
        keys.press("side 1", Space);
        keys.press("side", Return);
        let places = json!(["kvm", { "places": { "right": "b" } }]);
        assert!(took().contains(&places));

        let question = json!({ "asks": "controls", "desktop": "gnome", "refused": false });
        keys.hears(|desk| {
            stands_right(desk);
            let mut more = on("place");
            more["here"] = question;
            then(desk, more);
        });
        keys.is_at(Step::Desktop);
        took();
        keys.press("system", Space);
        assert_eq!(took(), [json!(["setup", { "do": "ask", "id": "b" }])]);

        keys.hears(|desk| then(desk, on("system")));
        keys.is_at(Step::Go);
        // Back once more, and here again.
        keys.key(Key::Escape);
        keys.is_at(Step::Stands);
        keys.press("side", Return);
        took();
        keys.hears(|desk| then(desk, on("place")));
        keys.is_at(Step::Go);
        for (state, page) in [("driving", Step::Over), ("local", Step::Back)] {
            keys.hears(|desk| {
                desk.all["kvm"]["state"] = json!(state);
                desk.all["kvm"]["device"] = json!("b");
                desk.follow();
            });
            keys.is_at(page);
            took();
        }
        keys.press("done", Return);
        assert!(ask(|desk| desk.open == Open::Map));
        let done = json!(["setup", { "do": "done", "id": "b" }]);
        assert_eq!(took().first(), Some(&done));
    }

    /// The buttons of the page are not to be seen yet, but the one of the line is.
    #[test]
    fn a_page_that_waits_can_be_turned_on_again() {
        let mut desk = after_the_number(json!({ "page": "back", "waits": true }));
        let scene = |desk: &Desk| view(&desk.known(), &desk.open).scene;
        assert!(page_of(&desk) == Step::Back && scene(&desk).waits);
        // A line without a button changes nothing of that.
        desk.bar = Some(bar(w::NOT_COPIED.into(), "", ""));
        assert!(scene(&desk).waits && scene(&desk).text == w::NOT_COPIED);
        desk.bar = None;
        desk.all["devices"]["paused"] = json!(true);
        let scene = scene(&desk);
        assert!(!scene.waits && scene.presses.len() == 1);
        assert_eq!(scene.presses[0].text, w::ON_AGAIN);
        // Its words go with this button, and nothing beside them says the opposite.
        assert_eq!(
            (&*scene.title, &*scene.text),
            ("Weave is off", "Nothing is shared.")
        );
        assert!(scene.shared.is_empty() && scene.signs.is_empty());
    }

    /// "Sent" and the like have an "OK", and come while somebody types or chooses.
    #[test]
    fn a_short_message_takes_nothing_of_the_page_away() {
        let mut types = at(json!(null), json!([]));
        types.open = Open::Pair(Step::Address);
        let chooses = after_the_number(json!({ "on": ["clipboard"] }));
        for (mut desk, step) in [(types, Step::Address), (chooses, Step::Share)] {
            assert_eq!(page_of(&desk), step);
            let show = |desk: &Desk| {
                let scene = view(&desk.known(), &desk.open).scene;
                let signs: Vec<_> = scene.signs.iter().map(|it| it.text.clone()).collect();
                let stay = (scene.title, scene.field, scene.arrow, scene.shared, signs);
                (stay, scene.text)
            };
            let (before, _) = show(&desk);
            let (_, field, arrow, shared, signs) = &before;
            match step {
                Step::Address => assert!(field.is_some()),
                _ => assert!(*arrow >= 0 && !shared.is_empty() && !signs.is_empty()),
            }
            desk.say(w::CHANGED.into());
            assert!(!desk.known().bar.expect("a line").press.text.is_empty());
            assert_eq!(show(&desk), (before, w::CHANGED.into()));
        }
    }

    /// After an update the service of before still runs. Nobody is connected, so the app opens the page that looks for others,
    /// and with one connected "Your desk". On both the first button is the one that starts it again.
    #[test]
    fn a_service_of_another_version_is_started_again_with_keys() {
        let mut app: Option<Keys> = None;
        for (is_paired, addresses) in [
            (false, json!(["192.0.2.1"])),
            (false, json!([])),
            (true, json!(["192.0.2.1"])),
        ] {
            let (start, wanted) = channel();
            let mut desk = Desk::new(slint::Weak::default(), start);
            let device = one(json!({ "paired": is_paired }));
            desk.is_there(Answers(
                Instant::now(),
                vec![
                    (
                        "status",
                        json!({ "version": "0.0.9", "addresses": addresses }),
                    ),
                    ("devices", json!({ "devices": [device] })),
                ],
            ));
            assert_eq!(desk.open == Open::Map, is_paired);
            let keys = match app.take() {
                None => Keys::new(desk),
                Some(keys) => {
                    DESK.set(Some(desk));
                    keys
                }
            };
            keys.look();
            keys.key(Key::Tab);
            keys.key(Key::Return);
            assert!(wanted.try_recv().is_ok(), "{is_paired} {addresses}");
            let mut all = Vec::new();
            with(|desk| all = std::mem::take(&mut desk.tried));
            assert_eq!(all, [("shutdown", json!({}))]);
            app = Some(keys);
        }
    }

    #[test]
    fn an_address_that_nobody_has_can_be_typed_again() {
        let mut desk = at(number(json!(null), json!(null), json!([])), json!([]));
        desk.open = Open::Pair(Step::Address);
        press(&mut desk, "call 192.0.2.7");
        assert_eq!(
            desk.tried,
            [("connect", json!({ "address": "192.0.2.7:1716" }))]
        );
        answer(&mut desk, no("no_answer"));
        assert!(page_of(&desk) == Step::Address);
        assert_eq!(shown(&desk).field.as_deref(), Some("192.0.2.7"));
        desk.all["status"]["addresses"] = json!([]);
        desk.follow();
        assert!(
            page_of(&desk) == Step::Address,
            "an address works in other ways, too"
        );
        press(&mut desk, "nothing");
        assert!(page_of(&desk) == Step::Offline);
        desk.all["status"]["addresses"] = json!(["192.0.2.1"]);
        desk.follow();
        assert!(page_of(&desk) == Step::Open);
    }

    /// The system asks when the service starts, so nothing starts before "Go on".
    #[test]
    fn the_first_page_starts_it() {
        let (start, wanted) = channel();
        let mut desk = desk(Step::First, json!({}));
        (desk.start, desk.away) = (start, Some(Away::Stopped));
        desk.follow();
        assert!(page_of(&desk) == Step::First);
        assert!(wanted.try_recv().is_err());
        if let Some(go_on) = shown(&desk).presses.first() {
            press(&mut desk, &go_on.of);
        }
        assert!(wanted.try_recv().is_ok());
        assert!(page_of(&desk) == Step::Open && desk.away == Some(Away::Starting));
    }

    #[test]
    fn your_desk_asks_one_thing_at_a_time() {
        let mut desk = beside_with(json!({ "kvm-send": "on" }));
        desk.open = Open::Map;
        desk.first()["offers"] = json!(["control"]);
        desk.all["status"]["login_asked"] = json!(false);
        desk.all["settings"]["startAtLogin"] = json!(false);
        assert_eq!(desk.known().note, Note::Login);
        for (of, args) in [
            ("yes", json!({ "startAtLogin": true })),
            ("no", json!({ "loginAsked": true })),
        ] {
            desk.act(Act::Login, of);
            assert_eq!(desk.tried.pop(), Some(("settings", args)));
        }
        desk.all["kvm"]["why"] = json!("no_permission");
        assert_eq!(desk.known().note, Note::Waits("b".into()));
        desk.act(Act::Allow, "b");
        assert!(page_of(&desk) == Step::Allow);
        assert!(
            shown(&desk)
                .presses
                .iter()
                .any(|press| press.of == "system")
        );
        desk.pending = 0;
        desk.follow();
        assert!(page_of(&desk) == Step::Allow);
        desk.all["kvm"]["why"] = json!(null);
        desk.follow();
        assert!(desk.open == Open::Map);
        desk.first()["features"] = json!({});
        assert_eq!(desk.known().note, Note::Nothing("b".into()));
        desk.all["devices"]["paused"] = json!(true);
        assert_eq!(desk.known().note, Note::Nobody);
        desk.all["devices"]["paused"] = json!(false);
        desk.all["status"]["login_asked"] = json!(true);
        desk.first()["features"] = json!({ "kvm-send": "on" });
        assert_eq!(desk.known().note, Note::Nobody);
    }

    #[test]
    fn your_desk_offers_who_looks_for_this_computer() {
        let mut desk = beside();
        desk.open = Open::Map;
        desk.add(one(json!({ "id": "c" })));
        assert_eq!(view(&desk.known(), &Open::Map).offer, "Connect Laptop");
        desk.act(Act::Add, "");
        assert!(desk.going.shows);
        desk.open = Open::Map;
        desk.add(one(json!({ "id": "d" })));
        assert_eq!(view(&desk.known(), &Open::Map).offer, w::ADD);
        desk.act(Act::Add, "");
        assert!(!desk.going.shows, "which of them is not known yet");
    }
}
