// SPDX-License-Identifier: GPL-3.0-only

//! With a made-up desk, a link that ends here, and a made-up program behind the line. The clock runs by itself, so the long
//! limits take no time.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::process::{Child, Command, Stdio};

use deskweave_core::screen_line::{WORDS, Word};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::task::LocalSet;
use tokio::time::{sleep, timeout};

use super::*;
use crate::devices::{LinkMeta, LinkMsg};
use crate::identity;
use crate::trust::{TrustStore, tests::device};

const LAPTOP: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const OTHER: &str = "cccccccccccccccccccccccccccccccc";
const KEY: &str = "QUJD";
const BOTH: [&str; 2] = [features::SCREEN_LOOK, features::SCREEN_SHOW];

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

fn s(s: u64) -> Duration {
    Duration::from_secs(s)
}

#[derive(Default)]
struct Room {
    is_open: Cell<bool>,
    has_icon: Cell<bool>,
    /// How often the app was asked to come.
    calls: Cell<u32>,
    held: Cell<bool>,
}

impl Desk for Rc<Room> {
    fn app_is_open(&self) -> bool {
        self.is_open.get()
    }
    fn icon_is_shown(&self) -> bool {
        self.has_icon.get()
    }
    fn open_app(&self) {
        self.calls.set(self.calls.get() + 1);
    }
    fn hold_mouse(&self, on: bool) -> Boxed<()> {
        let room = Rc::clone(self);
        task::boxed(async move { room.held.set(on) })
    }
}

/// The made-up program, from its own end.
struct Program {
    role: Role,
    line: BufReader<DuplexStream>,
}

impl Program {
    async fn hears(&mut self) -> Value {
        let mut line = String::new();
        let read = timeout(s(3), self.line.read_line(&mut line)).await;
        read.expect("nothing comes").expect("read");
        serde_json::from_str(&line).unwrap_or_default()
    }

    async fn says(&mut self, line: &str) {
        let line = format!("{line}\n");
        self.line.write_all(line.as_bytes()).await.expect("write");
        sleep(ms(1)).await;
    }

    async fn names_its_key(&mut self) {
        self.says(r#"{"say":"key","key":"S0VZ"}"#).await;
    }
}

struct Table {
    screen: Rc<Screen>,
    registry: Rc<RefCell<Registry>>,
    room: Rc<Room>,
    link: UnboundedReceiver<LinkMsg>,
    programs: Rc<RefCell<Vec<Program>>>,
    _folder: tempfile::TempDir,
}

fn meta(registry: &Registry, id: &str, types: &[&str]) -> LinkMeta {
    LinkMeta {
        id: id.to_owned(),
        name: "Laptop".to_owned(),
        device_type: "laptop".to_owned(),
        protocol_version: 8,
        cert_der: Vec::new(),
        addr: "127.0.0.1:1716".parse().expect("address"),
        ours: "127.0.0.1:1717".parse().expect("address"),
        incoming_capabilities: types.iter().map(|t| (*t).to_owned()).collect(),
        outgoing_capabilities: [].into(),
        listed: registry.capabilities_for(&[]),
        lane_keys: None,
    }
}

/// Ends only when it is ended.
fn sleeper() -> Child {
    let mut command = if cfg!(windows) {
        let mut ping = Command::new("ping");
        ping.args(["-n", "100", "127.0.0.1"]);
        ping
    } else {
        let mut sleep = Command::new("sleep");
        sleep.arg("100");
        sleep
    };
    let command = command.stdin(Stdio::null()).stdout(Stdio::null());
    command.spawn().expect("a process")
}

impl Table {
    fn new() -> Self {
        let folder = tempfile::tempdir().expect("tempdir");
        let ours = identity::load_or_create(&folder.path().join("a"), &folder.path().join("b"));
        let mut trust = TrustStore::load(folder.path()).expect("load");
        for id in [LAPTOP, OTHER] {
            trust.keep(device(id, &BOTH)).wait().expect("save");
        }
        let registry = Registry::new(trust, &ours.expect("identity"), Rc::default());
        let registry = Rc::new(RefCell::new(registry));
        // Between the two IDs above.
        registry.borrow_mut().our_id = "bbbbbbbbbbbbbbbbffffffffffffffff".to_owned();
        let programs = Rc::<RefCell<Vec<Program>>>::default();
        let made = Rc::clone(&programs);
        let start = move |role, _socket| {
            let (ours, theirs) = tokio::io::duplex(1 << 20);
            let line = BufReader::new(theirs);
            made.borrow_mut().push(Program { role, line });
            Ok(Started {
                line: Box::new(ours),
                socket: json!("the socket"),
                process: sleeper(),
            })
        };
        let screen = Screen::new(&registry, Box::new(start));
        let room = Rc::<Room>::default();
        room.has_icon.set(true);
        screen.run(Box::new(Rc::clone(&room)));
        let (_, link) = unbounded_channel();
        let mut table = Self {
            screen,
            registry,
            room,
            link,
            programs,
            _folder: folder,
        };
        table.comes(LAPTOP, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW]);
        table
    }

    /// `id` has a new link, and takes these types.
    fn comes(&mut self, id: &str, types: &[&str]) {
        let (tx, link) = unbounded_channel();
        let meta = meta(&self.registry.borrow(), id, types);
        self.registry
            .borrow_mut()
            .add_link(meta, tx)
            .expect("accepted");
        self.link = link;
    }

    fn goes(&self, id: &str) {
        let mut registry = self.registry.borrow_mut();
        let link = registry.devices[id].link.as_ref().expect("a link").id;
        registry.remove_link(id, link);
    }

    async fn gets(&self, id: &str, packet_type: &str, body: Value) {
        let Value::Object(body) = body else {
            panic!("no object")
        };
        let link = self.registry.borrow().devices[id]
            .link
            .as_ref()
            .expect("a link")
            .id;
        let packet = Packet::new(packet_type, body);
        self.registry
            .borrow_mut()
            .handle_packet(id, link, packet, None);
        sleep(ms(1)).await;
    }

    async fn looks(&self, body: Value) {
        self.gets(LAPTOP, TYPE_SCREEN_LOOK, body).await;
    }

    async fn shows(&self, body: Value) {
        self.gets(LAPTOP, TYPE_SCREEN_SHOW, body).await;
    }

    async fn is_asked(&self, number: u64) {
        self.looks(json!({ "do": "ask", "number": number, "version": 1 }))
            .await;
    }

    /// The app comes and shows the question long enough.
    async fn reads(&self, number: u64) {
        self.room.is_open.set(true);
        self.screen.shown(number);
        sleep(ms(600)).await;
    }

    /// What went to the other computer.
    fn sent(&mut self) -> Vec<String> {
        let sent = std::iter::from_fn(|| self.link.try_recv().ok());
        let said = sent.filter_map(|message| match message {
            LinkMsg::Send(packet) => {
                let more = ["why", "key", "again"].map(|name| packet.body.get(name).cloned());
                let more = more.into_iter().flatten().map(|v| format!(" {v}"));
                let what = packet.body_str("do").unwrap_or_default();
                Some(what.to_owned() + &more.collect::<String>())
            }
            _ => None,
        });
        said.collect()
    }

    fn stage(&self) -> String {
        let now = self.screen.status().now;
        now.map_or("none".to_owned(), |now| now.stage)
    }

    fn why(&self) -> String {
        let last = self.screen.status().last;
        last.map_or("nothing".to_owned(), |last| last.why)
    }

    fn program(&self) -> Program {
        self.programs
            .borrow_mut()
            .pop()
            .expect("no program started")
    }

    /// Up to the first picture, seen from here.
    async fn is_seen(&mut self, number: u64) -> Program {
        self.is_asked(number).await;
        self.reads(number).await;
        self.screen
            .answer(number, &Answer::Once)
            .expect("a question");
        let mut program = self.program();
        program.hears().await;
        program.names_its_key().await;
        self.looks(json!({ "do": "key", "number": number, "port": 1740, "key": KEY }))
            .await;
        program.hears().await;
        program.says(r#"{"say":"connected"}"#).await;
        self.sent();
        program
    }
}

fn view() -> View {
    let word = Word {
        width: 1,
        height: 1,
        dots: "8A==".to_owned(),
    };
    let words = WORDS.map(|name| (name.to_owned(), word.clone()));
    View {
        scale: 1.5,
        words: words.into(),
    }
}

fn why(result: Result<Option<Saving>, Refusal>) -> &'static str {
    result.err().and_then(|refusal| refusal.2).unwrap_or("fine")
}

/// Runs a test on a clock that jumps while all wait.
macro_rules! on_the_clock {
    ($(#[$note:meta])* async fn $name:ident($table:ident) $body:block) => {
        $(#[$note])*
        #[tokio::test(start_paused = true)]
        async fn $name() {
            LocalSet::new()
                .run_until(async {
                    #[allow(unused_mut, reason = "not each test looks at the link")]
                    let mut $table = Table::new();
                    sleep(ms(1)).await;
                    $body
                })
                .await;
        }
    };
}

on_the_clock! {
    async fn once_lets_it_see_until_somebody_stops_it(t) {
        t.is_asked(7).await;
        assert_eq!(t.sent(), ["asking"]);
        // It is held before anybody can answer, and the app was called.
        assert!(t.room.held.get() && t.room.calls.get() == 1);
        assert_eq!(t.stage(), "question");
        assert!(t.programs.borrow().is_empty() && t.screen.seen_by().is_none());
        t.reads(7).await;
        t.screen.answer(7, &Answer::Once).expect("a question");

        // The sign stands, and the other side has heard nothing yet.
        assert_eq!(t.screen.seen_by().expect("a sign").0, LAPTOP);
        let mut program = t.program();
        assert_eq!(program.role, Role::Show);
        let first = r#"{"always":false,"do":"show","socket":"the socket"}"#;
        assert_eq!(program.hears().await.to_string(), first);
        assert!(t.sent().is_empty());
        program.names_its_key().await;
        assert_eq!(t.sent(), [r#"yes "S0VZ""#]);
        t.looks(json!({ "do": "key", "number": 7, "port": 1740, "key": KEY })).await;
        let peer = json!({ "do": "peer", "address": "127.0.0.1", "port": 1740, "key": KEY, "version": 1 });
        assert_eq!(program.hears().await, peer);
        program.says(r#"{"say":"connected"}"#).await;
        assert!(t.room.held.get(), "the desktop may ask, too");
        program.says(r#"{"say":"drawing"}"#).await;
        assert!(!t.room.held.get());
        // It may ask once more later.
        program.says(r#"{"say":"desktop","asks":true}"#).await;
        assert!(t.room.held.get());
        program.says(r#"{"say":"desktop","asks":false}"#).await;
        assert!(!t.room.held.get());
        sleep(s(3600)).await;
        assert_eq!(t.stage(), "on");

        t.screen.stop_session(6);
        assert_eq!(t.stage(), "on", "that was another one");
        t.screen.stop_showing();
        assert_eq!(t.sent(), [r#"end "stopped""#]);
        assert_eq!((t.stage().as_str(), t.why().as_str()), ("ends", "stopped"));
        assert!(t.screen.seen_by().is_some(), "it may still take pictures");
        assert_eq!(program.hears().await, json!({ "do": "stop" }));
        // It does not listen, so it is killed.
        sleep(s(2)).await;
        assert_eq!(t.stage(), "none");
    }
}

on_the_clock! {
    async fn a_question_takes_no_answer_that_was_not_meant(t) {
        assert_eq!(why(t.screen.answer(1, &Answer::Once)), "over");
        t.is_asked(1).await;
        assert_eq!(why(t.screen.answer(1, &Answer::Once)), "too_early", "nobody has seen it");
        t.room.is_open.set(true);
        t.screen.shown(1);
        sleep(ms(400)).await;
        t.screen.shown(1);
        for answer in [Answer::Once, Answer::Always, Answer::No] {
            assert_eq!(why(t.screen.answer(1, &answer)), "too_early");
        }
        sleep(ms(200)).await;
        assert_eq!(why(t.screen.answer(2, &Answer::Once)), "over", "another number");
        assert_eq!(t.stage(), "question");
        // Who asked goes away: there is nothing to answer any more.
        t.looks(json!({ "do": "end", "number": 1, "why": "closed" })).await;
        assert_eq!(why(t.screen.answer(1, &Answer::Once)), "over");
        assert_eq!(t.sent(), ["asking"]);
        // The same one again is an old one.
        t.is_asked(1).await;
        assert_eq!((t.sent(), t.stage().as_str()), (vec![], "none"));
        assert!(!t.room.held.get() && t.programs.borrow().is_empty());
    }
}

on_the_clock! {
    async fn after_a_no_it_waits_longer_each_time(t) {
        let mut number = 0;
        for wait in [60, 120, 240] {
            number += 1;
            t.is_asked(number).await;
            t.reads(number).await;
            t.screen.answer(number, &Answer::No).expect("a question");
            assert_eq!(t.sent(), ["asking".to_owned(), format!("no \"no\" {}", wait)]);
            // A flood of questions gets answers, but nobody here sees any.
            let calls = t.room.calls.get();
            for _ in 0..50 {
                number += 1;
                t.is_asked(number).await;
                assert_eq!(t.stage(), "none");
            }
            assert_eq!(t.room.calls.get(), calls);
            assert!(t.sent().iter().all(|no| no.starts_with("no \"no\"")));
            sleep(s(wait)).await;
        }
        // An hour later it is forgotten.
        sleep(s(3700)).await;
        t.is_asked(1000).await;
        t.reads(1000).await;
        t.screen.answer(1000, &Answer::No).expect("a question");
        assert_eq!(t.sent(), ["asking", "no \"no\" 60"]);
    }
}

on_the_clock! {
    async fn who_asks_and_goes_again_and_again_has_to_wait_too(t) {
        let mut asked = 0;
        for number in 1..100 {
            t.is_asked(number).await;
            asked += u32::from(t.stage() == "question");
            t.looks(json!({ "do": "end", "number": number, "why": "closed" })).await;
            sleep(s(1)).await;
        }
        assert_eq!(asked, 5, "5, 10, 20 and 40 seconds between them");
    }
}

on_the_clock! {
    async fn each_step_has_its_limit(t) {
        // Nobody has the app.
        t.is_asked(1).await;
        sleep(s(9)).await;
        assert_eq!(t.stage(), "question");
        sleep(s(2)).await;
        assert_eq!((t.stage().as_str(), t.why().as_str()), ("none", "no_sign"));
        // Nobody answers.
        sleep(s(60)).await;
        t.is_asked(2).await;
        t.reads(2).await;
        sleep(s(29)).await;
        assert_eq!(t.stage(), "question");
        sleep(s(1)).await;
        assert_eq!(t.why(), "no");
        t.sent();
        // The program says nothing.
        sleep(s(4000)).await;
        t.is_asked(3).await;
        t.reads(3).await;
        t.screen.answer(3, &Answer::Once).expect("a question");
        let program = t.program();
        sleep(s(7)).await;
        assert_eq!(t.sent(), ["asking", r#"no "nothing_to_show""#]);
        assert_eq!(t.stage(), "none");
        drop(program);
        // The two do not find each other.
        t.is_asked(4).await;
        t.reads(4).await;
        t.screen.answer(4, &Answer::Once).expect("a question");
        let mut program = t.program();
        program.names_its_key().await;
        sleep(s(12)).await;
        assert_eq!(t.sent(), ["asking", r#"yes "S0VZ""#, r#"end "silent""#]);
        // Nobody answers the desktop. Meanwhile nobody else moves the mouse.
        let mut program = t.is_seen(5).await;
        program.says(r#"{"say":"desktop","asks":true}"#).await;
        sleep(s(59)).await;
        assert!(t.room.held.get());
        sleep(s(3)).await;
        assert_eq!(t.sent(), [r#"end "permission""#]);
        assert!(!t.room.held.get());
    }
}

on_the_clock! {
    async fn always_comes_from_an_answer_and_asks_nobody_again(t) {
        t.is_asked(1).await;
        t.reads(1).await;
        let saving = t.screen.answer(1, &Answer::Always).expect("a question");
        saving.expect("something new").wait().expect("saved");
        let first = t.program().hears().await;
        assert_eq!(first["always"], true);
        t.looks(json!({ "do": "end", "number": 1, "why": "closed" })).await;
        sleep(s(2)).await;

        // With the icon nobody has to do anything. The app stays away.
        t.room.is_open.set(false);
        let calls = t.room.calls.get();
        t.is_asked(2).await;
        assert_eq!((t.stage().as_str(), t.room.calls.get()), ("starts", calls));
        assert!(t.screen.seen_by().is_some());
        t.screen.stop_session(2);
        sleep(s(2)).await;

        // Without one the app has to come first, and stay.
        t.room.has_icon.set(false);
        t.programs.borrow_mut().clear();
        t.is_asked(3).await;
        assert_eq!(t.room.calls.get(), calls + 1);
        assert!(t.programs.borrow().is_empty() && t.screen.seen_by().is_none());
        t.room.is_open.set(true);
        t.screen.sign_changed();
        sleep(ms(1)).await;
        assert!(t.screen.status().now.expect("a session").leave_open);
        let mut program = t.program();
        program.names_its_key().await;
        t.sent();
        t.room.is_open.set(false);
        t.screen.sign_changed();
        sleep(ms(1)).await;
        assert_eq!(t.sent(), [r#"end "no_sign""#]);
        sleep(s(2)).await;

        // It does not come.
        t.is_asked(4).await;
        sleep(s(11)).await;
        assert_eq!(t.why(), "no_sign");
        assert!(t.programs.borrow().is_empty());
    }
}

on_the_clock! {
    async fn closing_the_question_is_a_no(t) {
        t.is_asked(1).await;
        t.reads(1).await;
        t.room.is_open.set(false);
        t.screen.sign_changed();
        sleep(ms(1)).await;
        assert_eq!(t.sent(), ["asking", "no \"no\" 60"]);
    }
}

on_the_clock! {
    async fn it_looks_at_the_other_one(t) {
        t.screen.ask(LAPTOP, view()).expect("asks");
        assert_eq!((t.sent(), t.stage().as_str()), (vec!["ask".to_owned()], "asked"));
        assert_eq!(why(t.screen.ask(LAPTOP, view()).map(|()| None)), "busy");
        t.shows(json!({ "do": "asking", "number": 1, "version": 9 })).await;
        assert_eq!(t.stage(), "waits");
        t.shows(json!({ "do": "yes", "number": 1, "port": 1741, "key": KEY })).await;
        let mut program = t.program();
        assert_eq!(program.role, Role::View);
        let first = program.hears().await;
        assert_eq!((&first["do"], &first["scale"]), (&json!("view"), &json!(1.5)));
        let words: BTreeSet<&String> = first["words"].as_object().expect("words").keys().collect();
        assert_eq!(words.len(), WORDS.len());
        program.names_its_key().await;
        assert_eq!(t.sent(), [r#"key "S0VZ""#]);
        assert_eq!((&program.hears().await["port"], t.room.held.get()), (&json!(1741), false));
        for line in [r#"{"say":"connected"}"#, r#"{"say":"drawing"}"#] {
            program.says(line).await;
        }
        sleep(s(3600)).await;
        assert_eq!(t.stage(), "on");
        assert!(t.screen.seen_by().is_none(), "nobody sees this one");
        program.says(r#"{"say":"ended","why":"closed"}"#).await;
        assert_eq!((t.sent(), t.why().as_str()), (vec![r#"end "closed""#.to_owned()], "closed"));
        sleep(s(2)).await;
        assert_eq!(t.stage(), "none");
    }
}

on_the_clock! {
    async fn it_says_why_it_cannot_look(t) {
        t.screen.ask(LAPTOP, view()).expect("asks");
        sleep(s(6)).await;
        assert_eq!((t.why().as_str(), t.stage().as_str()), ("silent", "none"));
        // Too late, and of the attempt before.
        t.shows(json!({ "do": "yes", "number": 1, "port": 1741, "key": KEY })).await;
        t.screen.ask(LAPTOP, view()).expect("asks");
        t.shows(json!({ "do": "no", "number": 1, "why": "busy" })).await;
        assert_eq!(t.stage(), "asked");
        t.shows(json!({ "do": "no", "number": 2, "why": "no", "again": 60 })).await;
        let last = t.screen.status().last.expect("an end");
        assert_eq!((last.why.as_str(), last.again), ("no", Some(60)));
        // What the other one makes up is not shown to anybody.
        for (number, strange) in [
            (3, json!({ "do": "no", "number": 3, "why": "<b>call this number</b>" })),
            (4, json!({ "do": "yes", "number": 4, "port": 1741, "key": KEY })),
            (5, json!({ "do": "asking", "number": 5 })),
            (6, json!({ "do": "dance", "number": 6 })),
        ] {
            t.screen.ask(LAPTOP, view()).expect("asks");
            t.shows(strange).await;
            let expected = if number == 5 { "version" } else { "broken" };
            assert_eq!((t.why().as_str(), t.stage().as_str()), (expected, "none"), "{number}");
        }
        for (port, key) in [(0, KEY), (70_000, KEY), (1741, ""), (1741, "not base64"), (1741, &"QUJD".repeat(51))] {
            t.screen.ask(LAPTOP, view()).expect("asks");
            let number = t.screen.status().now.expect("a session").number;
            t.shows(json!({ "do": "asking", "number": number, "version": 1 })).await;
            t.shows(json!({ "do": "yes", "number": number, "port": port, "key": key })).await;
            assert_eq!(t.why(), "broken", "{port} {key}");
        }
        assert!(t.programs.borrow().is_empty());
    }
}

on_the_clock! {
    async fn both_ask_at_once_and_the_lower_one_stays(t) {
        // The laptop is lower.
        t.screen.ask(LAPTOP, view()).expect("asks");
        t.is_asked(1).await;
        assert_eq!((t.sent(), t.stage().as_str()), (vec!["ask".to_owned(), "asking".to_owned()], "question"));
        t.looks(json!({ "do": "end", "number": 1, "why": "closed" })).await;
        // The other one is higher.
        t.comes(OTHER, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW]);
        t.screen.ask(OTHER, view()).expect("asks");
        t.gets(OTHER, TYPE_SCREEN_LOOK, json!({ "do": "ask", "number": 1, "version": 1 })).await;
        assert_eq!((t.sent(), t.stage().as_str()), (vec!["ask".to_owned()], "asked"));
        t.gets(OTHER, TYPE_SCREEN_SHOW, json!({ "do": "asking", "number": 2, "version": 1 })).await;
        assert_eq!(t.stage(), "waits");
        // One at a time.
        t.is_asked(2).await;
        assert_eq!(t.stage(), "waits");
    }
}

on_the_clock! {
    async fn one_session_at_a_time(t) {
        t.is_asked(1).await;
        t.comes(OTHER, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW]);
        t.gets(OTHER, TYPE_SCREEN_LOOK, json!({ "do": "ask", "number": 1, "version": 1 })).await;
        assert_eq!(t.sent(), [r#"no "busy""#]);
        // Another computer can neither end nor answer it.
        for what in ["end", "key"] {
            let body = json!({ "do": what, "number": 1, "port": 1740, "key": KEY });
            t.gets(OTHER, TYPE_SCREEN_LOOK, body).await;
        }
        assert_eq!(t.stage(), "question");
    }
}

on_the_clock! {
    async fn it_ends_with_the_right_and_with_the_link(t) {
        type Change = fn(&mut Table);
        let changes: [(&str, Change); 4] = [
            ("lost", |t| t.goes(LAPTOP)),
            ("lost", |t| t.comes(LAPTOP, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW])),
            ("forbidden", |t| {
                let registry = &mut *t.registry.borrow_mut();
                drop(registry.trust.deny(LAPTOP, &[features::SCREEN_LOOK]));
                registry.close_outdated_link(LAPTOP).expect("other lists");
            }),
            ("unpaired", |t| {
                let effect = vec![crate::pairing::PairEffect::RemoveTrust];
                drop(t.registry.borrow_mut().apply_effects(LAPTOP, effect));
            }),
        ];
        let mut number = 0;
        for (expected, change) in changes {
            if !t.registry.borrow().has_link(LAPTOP) {
                t.comes(LAPTOP, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW]);
            }
            if expected == "unpaired" {
                t.registry.borrow_mut().trust.set_allowed(LAPTOP, &BOTH, true).expect("saved");
                t.comes(LAPTOP, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW]);
            }
            number += 1;
            let mut program = t.is_seen(number).await;
            change(&mut t);
            sleep(ms(1)).await;
            assert_eq!(t.why(), expected);
            assert_eq!(program.hears().await, json!({ "do": "stop" }));
            sleep(s(2)).await;
            assert_eq!(t.stage(), "none");
        }
    }
}

on_the_clock! {
    async fn why_the_other_one_went_is_known_when_it_is_back(t) {
        t.screen.ask(LAPTOP, view()).expect("asks");
        t.goes(LAPTOP);
        sleep(ms(1)).await;
        assert_eq!(t.why(), "lost");
        t.comes(LAPTOP, &[TYPE_SCREEN_SHOW]);
        sleep(ms(1)).await;
        assert_eq!(t.why(), "not_there", "somebody there took it away");
        assert_eq!(why(t.screen.ask(LAPTOP, view()).map(|()| None)), "not_there");
        t.goes(LAPTOP);
        assert_eq!(why(t.screen.ask(LAPTOP, view()).map(|()| None)), "not_connected");
        drop(t.registry.borrow_mut().trust.deny(LAPTOP, &[features::SCREEN_SHOW]));
        assert_eq!(why(t.screen.ask(LAPTOP, view()).map(|()| None)), "not_allowed");
    }
}

on_the_clock! {
    async fn a_program_that_says_anything_else_is_ended(t) {
        let long = "x".repeat(deskweave_core::screen_line::MAX_LINE + 2);
        let lines = ["hello", r#"{"say":"dance"}"#, r#"{"say":"drawing"}"#, r#"{"say":"key","key":"?"}"#, &long];
        for (number, line) in (1..).zip(lines) {
            t.is_asked(number).await;
            t.reads(number).await;
            t.screen.answer(number, &Answer::Once).expect("a question");
            let mut program = t.program();
            program.hears().await;
            let _ = timeout(s(1), program.says(line)).await;
            sleep(s(3)).await;
            assert_eq!((t.why().as_str(), t.stage().as_str()), ("broken", "none"), "{number}");
            assert_eq!(t.sent(), ["asking", r#"no "broken""#]);
        }
    }
}

/// On the real clock: neither the program nor the network has to help.
#[tokio::test]
async fn stop_works_within_a_second() {
    let test = async {
        let mut t = Table::new();
        sleep(ms(1)).await;
        let _program = t.is_seen(1).await;
        let since = std::time::Instant::now();
        t.screen.stop_session(1);
        while t.stage() != "none" {
            sleep(ms(5)).await;
        }
        assert!(since.elapsed() < ms(1000), "{:?}", since.elapsed());
        // The service stops in the same way.
        let _program = t.is_seen(2).await;
        t.screen.stop().await;
        t.is_asked(3).await;
        assert_eq!(
            (t.stage(), t.sent().pop()),
            ("none".to_owned(), Some(r#"no "busy""#.to_owned()))
        );
    };
    LocalSet::new().run_until(test).await;
}

#[test]
fn the_clock_has_two_numbers() {
    let now = clock::now();
    let (hour, minute) = now.split_once(':').expect("two numbers");
    assert!(
        hour.parse::<u8>().is_ok_and(|h| h < 24) && now.len() == 5,
        "{now}"
    );
    assert!(minute.parse::<u8>().is_ok_and(|m| m < 60));
}
