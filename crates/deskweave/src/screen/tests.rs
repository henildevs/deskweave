// SPDX-License-Identifier: GPL-3.0-only

//! With a made-up desk, a link that ends here, and a made-up program behind the line. The clock runs by itself, so the long
//! limits take no time.

use std::cell::Cell;
use std::process::{Child, Command, Stdio};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::sync::watch;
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
    /// The program for the picture does not start.
    has_no_program: Cell<bool>,
    /// Its process is gone before what it said is read.
    is_quick: Cell<bool>,
    /// So long it takes until no other computer uses this one.
    holds_after: Cell<Duration>,
    /// Wakes who waits for it: a test that lets an hour pass has no time to look.
    is_locked: watch::Sender<bool>,
    /// How often somebody wanted to know of the lock.
    minds: Cell<u32>,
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
        task::boxed(async move {
            if !room.holds_after.get().is_zero() {
                sleep(room.holds_after.get()).await;
            }
            room.held.set(on);
        })
    }
    fn locked(&self) -> Boxed<()> {
        self.minds.set(self.minds.get() + 1);
        let room = Rc::clone(self);
        task::boxed(async move {
            let mut lock = room.is_locked.subscribe();
            lock.wait_for(|is| *is).await.expect("the room is here");
        })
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

fn meta(registry: &Registry, id: &str, types: &[&'static str]) -> LinkMeta {
    LinkMeta {
        id: id.to_owned(),
        name: "Laptop".to_owned(),
        device_type: "laptop".to_owned(),
        protocol_version: 8,
        cert_der: Vec::new(),
        addr: "127.0.0.1:1716".parse().expect("address"),
        ours: "127.0.0.1:1717".parse().expect("address"),
        incoming_capabilities: types.to_vec(),
        outgoing_capabilities: Vec::new(),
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
        let room = Rc::<Room>::default();
        let here = Rc::clone(&room);
        let start = move |role, _socket| {
            if here.has_no_program.get() {
                return Err(NotThere);
            }
            let mut process = sleeper();
            if here.is_quick.get() {
                process
                    .kill()
                    .and_then(|()| process.wait())
                    .expect("it ends");
            }
            let (ours, theirs) = tokio::io::duplex(1 << 20);
            let line = BufReader::new(theirs);
            made.borrow_mut().push(Program { role, line });
            Ok(Started {
                line: Box::new(ours),
                socket: json!("the socket"),
                process: super::start::from_std(process),
            })
        };
        let screen = Screen::new(&registry, Box::new(start));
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
    fn comes(&mut self, id: &str, types: &[&'static str]) {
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

    fn may_always(&self, id: &str) {
        drop(self.registry.borrow_mut().trust.set_always(id, true));
    }

    async fn is_asked(&self, number: u64) {
        self.looks(json!({ "do": "ask", "number": number, "version": 1 }))
            .await;
    }

    /// The app comes and shows the question long enough.
    async fn reads(&self, number: u64) {
        self.room.is_open.set(true);
        self.screen.shown(LAPTOP, number);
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
        self.is_seen_after(number, 0).await
    }

    /// Somebody thinks about the question for so many seconds.
    async fn is_seen_after(&mut self, number: u64, seconds: u64) -> Program {
        self.is_asked(number).await;
        self.reads(number).await;
        sleep(s(seconds)).await;
        self.screen
            .answer(LAPTOP, number, &Answer::Once)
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
    View {
        scale: 1.5,
        dark: true,
        words: json!({ "name": "a picture" }),
    }
}

fn pause(registry: &Registry, paused: bool) {
    let mut config = registry.features.stored();
    config.paused = paused;
    registry.features.store(config);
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
        t.screen.answer(LAPTOP, 7, &Answer::Once).expect("a question");

        // The sign stands, and the other side has heard nothing yet.
        let sign = t.screen.seen_by().expect("a sign");
        assert_eq!((&*sign.device, sign.since.is_some()), (LAPTOP, Clock::at(packet::now_secs()).is_some()));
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
        // It goes on after that.
        program.says(r#"{"say":"steady"}"#).await;
        // It may ask once more later.
        program.says(r#"{"say":"desktop","asks":true}"#).await;
        assert!(t.room.held.get());
        program.says(r#"{"say":"desktop","asks":false}"#).await;
        assert!(!t.room.held.get());
        sleep(s(3600)).await;
        assert_eq!(t.stage(), "on");

        t.screen.close(LAPTOP, 7);
        drop(t.screen.stop_device(OTHER));
        assert_eq!(t.stage(), "on", "that was another one");
        drop(t.screen.stop_device(LAPTOP));
        assert_eq!(t.sent(), [r#"end "stopped" 60"#]);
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
        assert_eq!(why(t.screen.answer(LAPTOP, 1, &Answer::Once)), "over");
        t.is_asked(1).await;
        assert_eq!(why(t.screen.answer(LAPTOP, 1, &Answer::Once)), "too_early", "nobody has seen it");
        t.room.is_open.set(true);
        t.screen.shown(LAPTOP, 1);
        sleep(ms(400)).await;
        t.screen.shown(LAPTOP, 1);
        for answer in [Answer::Once, Answer::Always, Answer::No] {
            assert_eq!(why(t.screen.answer(LAPTOP, 1, &answer)), "too_early");
        }
        sleep(ms(200)).await;
        assert_eq!(why(t.screen.answer(LAPTOP, 2, &Answer::Once)), "over", "another number");
        assert_eq!(t.stage(), "question");
        // Who asked goes away: there is nothing to answer any more.
        t.looks(json!({ "do": "end", "number": 1, "why": "closed" })).await;
        assert_eq!(why(t.screen.answer(LAPTOP, 1, &Answer::Once)), "over");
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
            t.screen.answer(LAPTOP, number, &Answer::No).expect("a question");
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
        t.screen.answer(LAPTOP, 1000, &Answer::No).expect("a question");
        assert_eq!(t.sent(), ["asking", "no \"no\" 60"]);
    }
}

on_the_clock! {
    async fn who_asks_and_goes_again_and_again_has_to_wait_too(t) {
        let mut asked = 0;
        for number in 1..100 {
            t.is_asked(number).await;
            asked += u32::from(t.stage() == "question");
            if number == 2 {
                assert_eq!(t.sent(), ["asking", r#"no "closed" 4"#], "nobody here has said no");
            }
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
        t.sent();
        sleep(s(1)).await;
        assert_eq!((t.why().as_str(), t.sent()), ("no_answer", vec![r#"no "no_answer" 60"#.to_owned()]));
        // The program says nothing.
        sleep(s(4000)).await;
        t.is_asked(3).await;
        t.reads(3).await;
        t.screen.answer(LAPTOP, 3, &Answer::Once).expect("a question");
        let program = t.program();
        sleep(s(7)).await;
        assert_eq!(t.sent(), ["asking", r#"no "nothing_to_show""#]);
        assert_eq!(t.stage(), "none");
        drop(program);
        sleep(s(400)).await;
        // The two do not find each other.
        t.is_asked(4).await;
        t.reads(4).await;
        t.screen.answer(LAPTOP, 4, &Answer::Once).expect("a question");
        let mut program = t.program();
        program.names_its_key().await;
        sleep(s(12)).await;
        assert_eq!(t.sent(), ["asking", r#"yes "S0VZ""#, r#"end "silent""#]);
        // They do, and there is no picture.
        let program = t.is_seen(5).await;
        sleep(s(17)).await;
        assert_eq!(t.sent(), [r#"end "nothing_to_show""#]);
        drop(program);
        // Nobody answers the desktop. Meanwhile nobody else moves the mouse.
        let mut program = t.is_seen(6).await;
        sleep(s(14)).await;
        program.says(r#"{"say":"desktop","asks":true}"#).await;
        sleep(s(59)).await;
        assert!(t.room.held.get());
        sleep(s(3)).await;
        assert_eq!(t.sent(), [r#"end "no_answer" 60"#]);
        assert!(!t.room.held.get());
        sleep(s(60)).await;
        // It says yes, and there is no picture. The time in which it asked does not count.
        let mut program = t.is_seen(7).await;
        for asks in [true, false] {
            program.says(&json!({ "say": "desktop", "asks": asks }).to_string()).await;
            sleep(s(14)).await;
            assert_eq!((t.stage().as_str(), t.screen.seen_by().is_some()), ("starts", true));
        }
        sleep(s(3)).await;
        assert_eq!(t.sent(), [r#"end "nothing_to_show""#]);
    }
}

on_the_clock! {
    async fn the_desktop_is_asked_once_for_always(t) {
        let saved = |t: &Table| {
            let registry = t.registry.borrow();
            registry.trust.get(LAPTOP).expect("paired").always_sees.clone()
        };
        // With "Once" nothing is saved, and a token there is a mistake.
        let mut program = t.is_seen(1).await;
        program.says(r#"{"say":"token","token":"abc"}"#).await;
        assert_eq!((t.sent(), saved(&t)), (vec![r#"end "broken""#.to_owned()], None));
        sleep(s(2)).await;

        t.is_asked(2).await;
        t.reads(2).await;
        drop(t.screen.answer(LAPTOP, 2, &Answer::Always).expect("a question"));
        let mut hears = json!({ "do": "show", "always": true, "socket": "the socket" });
        for (number, token) in [(2, "abc"), (3, "def"), (4, ""), (5, "ghi")] {
            if number > 2 {
                t.is_asked(number).await;
            }
            let mut program = t.program();
            assert_eq!(program.hears().await, hears);
            program.names_its_key().await;
            t.looks(json!({ "do": "key", "number": number, "port": 1740, "key": KEY })).await;
            program.says(r#"{"say":"connected"}"#).await;
            program.says(&json!({ "say": "token", "token": token }).to_string()).await;
            assert_eq!(saved(&t).expect("always").0, token);
            hears["token"] = json!(token);
            if token.is_empty() {
                hears.as_object_mut().expect("an object").remove("token");
            }
            if number < 5 {
                t.looks(json!({ "do": "end", "number": number, "why": "closed" })).await;
            } else {
                // Stopped in the desktop is stopped here: "Always" is over, and the token with it.
                t.sent();
                program.says(r#"{"say":"ended","why":"stopped"}"#).await;
                assert_eq!((t.sent(), saved(&t)), (vec![r#"end "stopped" 60"#.to_owned()], None));
            }
            // One start with "Always" every 20 s is always possible.
            sleep(s(20)).await;
        }
    }
}

on_the_clock! {
    /// What the desktop gives for the next time is saved also when it comes after the end, but never brings back
    /// what somebody has just taken away.
    async fn a_token_that_comes_after_the_end_is_saved(t) {
        let saved = |t: &Table| {
            let registry = t.registry.borrow();
            registry.trust.get(LAPTOP).expect("paired").always_sees.clone().map(|token| token.0)
        };
        let ways = [("closed", true), ("locked", true), ("stopped", false), ("permission", false), ("off", false)];
        for (number, (why, stays)) in (1..).zip(ways) {
            t.is_asked(number).await;
            if saved(&t).is_none() {
                t.reads(number).await;
                drop(t.screen.answer(LAPTOP, number, &Answer::Always).expect("a question"));
            }
            let mut program = t.program();
            program.hears().await;
            program.names_its_key().await;
            t.looks(json!({ "do": "key", "number": number, "port": 1740, "key": KEY })).await;
            program.hears().await;
            program.says(r#"{"say":"connected"}"#).await;
            match why {
                "stopped" | "permission" => drop(t.screen.not_now(LAPTOP, why)),
                "off" => {
                    drop(t.registry.borrow_mut().trust.forget_always());
                    t.screen.end(why, true);
                }
                _ => t.screen.end(why, true),
            }
            sleep(ms(1)).await;
            assert_eq!(program.hears().await["do"], "stop");
            assert_eq!(t.stage(), "ends");
            let new = format!("new{number}");
            program.says(&json!({ "say": "token", "token": new }).to_string()).await;
            program.says(r#"{"say":"ended","why":"stopped"}"#).await;
            sleep(s(2)).await;
            assert_eq!(saved(&t), stays.then_some(new), "{why}");
            sleep(s(61)).await;
        }
    }
}

on_the_clock! {
    /// The question of the desktop may still stand when the look is over, and whoever asked must not answer it.
    async fn the_mouse_is_held_until_the_program_is_gone(t) {
        t.may_always(LAPTOP);
        for (number, (asks, leaves)) in (1..).zip([("before", true), ("after", true), ("before", false)]) {
            t.is_asked(number).await;
            let mut program = t.program();
            program.hears().await;
            program.names_its_key().await;
            t.looks(json!({ "do": "key", "number": number, "port": 1740, "key": KEY })).await;
            program.hears().await;
            program.says(r#"{"say":"connected"}"#).await;
            let question = r#"{"say":"desktop","asks":true}"#;
            if asks == "before" {
                program.says(question).await;
            }
            t.looks(json!({ "do": "end", "number": number, "why": "closed" })).await;
            if asks == "after" {
                program.says(question).await;
            }
            sleep(ms(400)).await;
            assert_eq!((t.stage().as_str(), t.room.held.get()), ("ends", true), "{asks}");
            if leaves {
                program.says(r#"{"say":"ended","why":"closed"}"#).await;
            }
            sleep(s(2)).await;
            assert_eq!((t.stage().as_str(), t.room.held.get()), ("none", false), "{asks} {leaves}");
            sleep(s(61)).await;
        }
    }
}

on_the_clock! {
    async fn a_no_to_the_desktop_is_a_no(t) {
        let sees = |t: &Table| {
            let registry = t.registry.borrow();
            registry.trust.get(LAPTOP).expect("paired").always_sees.is_some()
        };
        // `says`: what the program says after its key. Then who asks again hears `again`.
        let asks = [r#"{"say":"desktop","asks":true}"#, r#"{"say":"desktop","asks":false}"#];
        let ends = |why: &str| json!({ "say": "ended", "why": why }).to_string();
        let mut number = 0;
        for (says, waits, stays, again) in [
            // Only macOS says no, and nobody was asked.
            (vec![ends("permission")], 0, true, "asking"),
            // It is locked, before or after the question.
            (vec![ends("locked")], 0, true, "asking"),
            (vec![asks[0].to_owned(), ends("locked")], 0, true, "asking"),
            // Nobody answers, as with our own question.
            (vec![asks[0].to_owned()], 61, true, r#"no "no_answer" 58"#),
            // Somebody says no. It is the second time, so it waits twice as long.
            (vec![asks[0].to_owned(), asks[1].to_owned(), ends("permission")], 0, false, r#"no "permission" 118"#),
        ] {
            drop(t.registry.borrow_mut().trust.set_always(LAPTOP, true));
            number += 1;
            t.is_asked(number).await;
            let mut program = t.program();
            program.names_its_key().await;
            t.looks(json!({ "do": "key", "number": number, "port": 1740, "key": KEY })).await;
            program.says(r#"{"say":"connected"}"#).await;
            t.sent();
            for line in &says {
                program.says(line).await;
            }
            sleep(s(waits)).await;
            assert_eq!(sees(&t), stays, "{says:?}");
            let end = t.sent();
            assert!(end.len() == 1 && end[0].starts_with("end "), "{end:?}");
            drop(program);
            sleep(if waits == 0 { s(2) } else { s(1) }).await;
            number += 1;
            t.is_asked(number).await;
            assert_eq!(t.sent()[0], again, "{says:?}");
            t.looks(json!({ "do": "end", "number": number, "why": "closed" })).await;
            sleep(s(100)).await;
            t.programs.borrow_mut().clear();
            t.sent();
        }
    }
}

on_the_clock! {
    async fn always_comes_from_an_answer_and_asks_nobody_again(t) {
        t.is_asked(1).await;
        t.reads(1).await;
        let saving = t.screen.answer(LAPTOP, 1, &Answer::Always).expect("a question");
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
        t.looks(json!({ "do": "end", "number": 2, "why": "closed" })).await;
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
        // Three starts at once are enough.
        sleep(s(20)).await;

        // It does not come.
        t.is_asked(4).await;
        sleep(s(11)).await;
        assert_eq!(t.why(), "no_sign");
        assert!(t.programs.borrow().is_empty());
    }
}

on_the_clock! {
    async fn a_locked_screen_starts_nothing_for_a_while(t) {
        t.is_asked(1).await;
        t.reads(1).await;
        let answer = t.screen.answer(LAPTOP, 1, &Answer::Always);
        answer.expect("a question").expect("something new").wait().expect("saved");
        t.program().says(r#"{"say":"ended","why":"locked"}"#).await;
        assert_eq!(t.why(), "locked");
        for number in 2..6 {
            sleep(ms(400)).await;
            t.sent();
            t.is_asked(number).await;
            assert_eq!(t.sent(), [r#"no "locked""#]);
            assert!(t.programs.borrow().is_empty());
        }
        sleep(ms(400)).await;
        t.is_asked(6).await;
        assert_eq!(t.stage(), "starts");
    }
}

on_the_clock! {
    /// The word of our own program counts, whoever was first. That of the other computer holds nobody up.
    async fn a_lock_counts_whoever_says_it_first(t) {
        let locked = r#"{"say":"ended","why":"locked"}"#;
        let ends = |why| json!({ "do": "end", "number": 1, "why": why });
        t.may_always(LAPTOP);
        t.may_always(OTHER);
        // What the other computer says before our program does, and how that goes on.
        for (first, then, nobody_begins) in [
            (None, None, true),
            (Some("locked"), None, true),
            (Some("closed"), None, true),
            (Some("closed"), Some("last word"), true),
            (Some("locked"), Some("nothing"), false),
        ] {
            t.comes(LAPTOP, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW]);
            t.room.is_quick.set(then == Some("last word"));
            t.is_asked(1).await;
            let mut program = t.program();
            match (first, then) {
                (Some(why), Some("last word")) => {
                    let line = format!("{locked}\n");
                    tokio::join!(t.looks(ends(why)), program.line.write_all(line.as_bytes())).1.expect("write");
                }
                (Some(why), then) => {
                    t.looks(ends(why)).await;
                    assert_eq!(t.stage(), "ends");
                    if then.is_none() {
                        program.says(locked).await;
                    }
                }
                (None, _) => {
                    program.says(locked).await;
                    t.looks(ends("locked")).await;
                }
            }
            // Within the 2 s, and after the program is gone: here time does not wait for its process.
            sleep(ms(1800)).await;
            assert_eq!(t.stage(), "none");
            t.comes(OTHER, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW]);
            t.gets(OTHER, TYPE_SCREEN_LOOK, json!({ "do": "ask", "number": 1, "version": 1 })).await;
            let sent = if nobody_begins { r#"no "locked""# } else { "asking" };
            assert_eq!((t.sent(), t.stage() == "none"), (vec![sent.to_owned()], nobody_begins), "{first:?} {then:?}");
            t.goes(OTHER);
            sleep(s(100)).await;
            t.programs.borrow_mut().clear();
        }
        // Our own view tells of the lock of the other computer, and not of this one.
        t.comes(LAPTOP, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW]);
        t.screen.ask(LAPTOP, view()).expect("asks");
        let number = t.screen.status().now.expect("a session").number;
        t.shows(json!({ "do": "asking", "number": number, "version": 1 })).await;
        t.shows(json!({ "do": "yes", "number": number, "port": 1741, "key": KEY })).await;
        t.program().says(locked).await;
        assert_eq!(t.why(), "locked");
        sleep(ms(1800)).await;
        t.is_asked(1).await;
        assert_eq!(t.stage(), "starts");
    }
}

on_the_clock! {
    /// However a look ends, and whoever ends it: three at once, then one every 20 s.
    async fn always_does_not_begin_again_and_again(t) {
        t.may_always(LAPTOP);
        t.may_always(OTHER);
        let mut begun = Vec::new();
        let mut number = 0;
        for time in (0..=100).step_by(2) {
            number += 1;
            t.is_asked(number).await;
            let Some(mut program) = t.programs.borrow_mut().pop() else {
                let wait = 20 - time % 20;
                assert_eq!((t.sent(), t.stage().as_str()), (vec![format!("no \"closed\" {wait}")], "none"));
                sleep(s(2) - ms(1)).await;
                continue;
            };
            begun.push(time);
            let end = |why| json!({ "do": "end", "number": number, "why": why });
            match begun.len() {
                1 => t.looks(end("closed")).await,
                2 => t.looks(end("locked")).await,
                3 => program.says(r#"{"say":"ended","why":"hidden"}"#).await,
                4 => t.looks(end("dance")).await,
                5 => {
                    // On a new link the numbers begin anew, and this does not.
                    t.comes(LAPTOP, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW]);
                    number = 0;
                    sleep(ms(1)).await;
                }
                6 => {
                    drop(program);
                    sleep(ms(1)).await;
                }
                _ => t.looks(json!({ "do": "what", "number": number })).await,
            }
            t.sent();
            sleep(s(2) - ms(2)).await;
        }
        assert_eq!(begun, [0, 2, 4, 20, 40, 60, 80, 100]);

        // A flood of questions gets one answer each, and nothing else happens here.
        let calls = t.room.calls.get();
        for _ in 0..500 {
            number += 1;
            let body = json!({ "do": "ask", "number": number, "version": 1 });
            t.gets(LAPTOP, TYPE_SCREEN_LOOK, body).await;
        }
        let sent = t.sent();
        assert!(sent.len() == 500 && sent.iter().all(|no| no.starts_with("no \"closed\" ")));
        assert_eq!((t.programs.borrow().len(), t.room.calls.get(), t.stage().as_str()), (0, calls, "none"));

        // Another computer does not wait for that.
        t.comes(OTHER, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW]);
        t.gets(OTHER, TYPE_SCREEN_LOOK, json!({ "do": "ask", "number": 1, "version": 1 })).await;
        assert_eq!(t.stage(), "starts");
        t.goes(OTHER);
        assert_eq!(t.screen.state.borrow().starts.len(), 2);

        // Who has looked for a minute can begin three times at once again. What is long ago is not kept.
        sleep(s(20)).await;
        for (time, stage) in [(60, "starts"), (2, "starts"), (2, "starts"), (2, "starts"), (2, "none")] {
            number += 1;
            t.comes(LAPTOP, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW]);
            sleep(s(2)).await;
            t.is_asked(number).await;
            assert_eq!(t.stage(), stage, "{number}");
            sleep(s(time)).await;
        }
        assert_eq!(t.screen.state.borrow().starts.len(), 1);
        let effect = vec![crate::pairing::PairEffect::RemoveTrust];
        drop(t.registry.borrow_mut().apply_effects(LAPTOP, effect));
        sleep(ms(1)).await;
        assert_eq!(t.screen.state.borrow().starts.len(), 0);
    }
}

on_the_clock! {
    async fn a_short_look_keeps_its_sign_for_five_seconds(t) {
        let drawing = r#"{"say":"drawing"}"#;
        let ends = |number| json!({ "do": "end", "number": number, "why": "closed" });
        let signs = |t: &Table| t.screen.seen_by().map(|it| it.device);
        let mut number = 0;
        for (looks, stands) in [(500, true), (4500, true), (10_000, false)] {
            number += 1;
            let mut program = t.is_seen(number).await;
            program.says(drawing).await;
            sleep(ms(looks)).await;
            assert_eq!(signs(&t).as_deref(), Some(LAPTOP));
            let status = t.screen.status();
            let now = status.now.expect("a session");
            let sign = status.sign.map(|sign| ScreenNow { stage: now.stage.clone(), ..sign });
            assert!(sign.is_none_or(|sign| sign == now), "the app reads it in the same way");
            t.looks(ends(number)).await;
            assert_eq!(t.screen.status().sign.is_some(), stands, "{looks}");
            // Until the program is gone it stands in any case.
            assert_eq!(signs(&t).as_deref(), Some(LAPTOP));
            if looks == 500 {
                sleep(ms(4400)).await;
                assert_eq!((signs(&t).as_deref(), t.stage().as_str()), (Some(LAPTOP), "none"));
            }
            let marks = t.screen.changes.subscribe();
            sleep(s(2)).await;
            assert_eq!((signs(&t), t.screen.status().sign), (None, None), "{looks}");
            assert!(marks.has_changed().expect("it runs"), "the icon and the app hear of it");
        }
        // The end is read before our program has said that there was a picture.
        number += 1;
        let mut program = t.is_seen(number).await;
        t.looks(ends(number)).await;
        program.says(drawing).await;
        sleep(ms(4900)).await;
        assert_eq!((signs(&t).as_deref(), t.stage().as_str()), (Some(LAPTOP), "none"));
        sleep(s(2)).await;
        assert_eq!(signs(&t), None);
        // The same if the other computer says another word for it.
        number += 1;
        let mut program = t.is_seen(number).await;
        t.looks(json!({ "do": "end", "number": number, "why": "stopped" })).await;
        program.says(drawing).await;
        sleep(s(2)).await;
        assert_eq!((signs(&t).as_deref(), t.stage().as_str()), (Some(LAPTOP), "none"));
        // Stopped here before that word is read, also if the look was over by then: the sign does not come back.
        for is_over in [false, true] {
            sleep(s(4000)).await;
            number += 1;
            let mut program = t.is_seen(number).await;
            if is_over {
                t.looks(ends(number)).await;
            }
            drop(t.screen.stop_device(LAPTOP));
            program.says(drawing).await;
            // It is read when the program is gone.
            sleep(s(2)).await;
            assert_eq!((signs(&t), t.stage().as_str()), (None, "none"), "{is_over}");
        }
        sleep(s(4000)).await;
        // Nobody has seen a picture: it only asked, or the program ended before.
        number += 1;
        t.is_asked(number).await;
        t.reads(number).await;
        assert_eq!(signs(&t), None);
        t.screen.answer(LAPTOP, number, &Answer::No).expect("a question");
        assert_eq!(signs(&t), None);
        sleep(s(61)).await;
        for says in [r#"{"say":"ended","why":"locked"}"#, r#"{"say":"ended","why":"nothing_to_show"}"#] {
            number += 1;
            let mut program = t.is_seen(number).await;
            program.says(r#"{"say":"desktop","asks":true}"#).await;
            program.says(says).await;
            assert_eq!(t.screen.status().sign, None);
            sleep(s(2)).await;
            assert_eq!(signs(&t), None);
        }
    }
}

on_the_clock! {
    /// The page of the other computer says it, and nobody else hears it.
    async fn the_last_look_is_the_start_of_one_with_a_picture(t) {
        let drawing = r#"{"say":"drawing"}"#;
        let ends = |number| json!({ "do": "end", "number": number, "why": "closed" });
        let last = |t: &Table| t.registry.borrow().trust.get(LAPTOP).and_then(|d| d.last_look);
        let began = |t: &Table, at: i64| {
            let mut state = t.screen.state.borrow_mut();
            std::mem::replace(&mut state.now.as_mut().expect("a session").began, at)
        };
        // The other one shows its screen here.
        t.screen.ask(LAPTOP, view()).expect("asks");
        let own = t.screen.status().now.expect("a session").number;
        t.shows(json!({ "do": "asking", "number": own, "version": 1 })).await;
        t.shows(json!({ "do": "yes", "number": own, "port": 1740, "key": KEY })).await;
        let mut program = t.program();
        assert_eq!(program.role, Role::View);
        program.names_its_key().await;
        for line in [r#"{"say":"connected"}"#, drawing] {
            program.says(line).await;
        }
        assert_eq!((t.stage().as_str(), last(&t)), ("on", None));
        t.screen.close(LAPTOP, own);
        sleep(s(2)).await;

        // No picture has left.
        let mut program = t.is_seen(1).await;
        program.says(r#"{"say":"desktop","asks":true}"#).await;
        t.looks(ends(1)).await;
        sleep(s(4)).await;
        assert_eq!(last(&t), None);

        let before = packet::now_secs();
        let mut program = t.is_seen(2).await;
        assert!((before..=packet::now_secs()).contains(&began(&t, 1_234_567_890)));
        assert_eq!(last(&t), None, "not at the yes");
        let marks = t.screen.changes.subscribe();
        let news = marks.borrow()[changes::DEVICES];
        program.says(drawing).await;
        assert_eq!(last(&t), Some(1_234_567_890));
        assert!(marks.borrow()[changes::DEVICES] > news, "the page hears of it");
        let list = t.registry.borrow().list_devices_json();
        let looks = |id| list.iter().find(|d| d["id"] == id).expect("listed").get("lastLook").cloned();
        assert_eq!((looks(LAPTOP), looks(OTHER)), (Some(json!(1_234_567_890)), None));
        // It counts while it runs, and the one without a picture does not.
        let many = |id| list.iter().find(|d| d["id"] == id).expect("listed").get("looks").cloned();
        assert_eq!((many(LAPTOP), many(OTHER)), (Some(json!([[1_234_567_890, 1]])), None));
        t.looks(ends(2)).await;
        sleep(s(2)).await;
        let sent: Vec<_> = std::iter::from_fn(|| t.link.try_recv().ok()).collect();
        let told = |message: &LinkMsg| matches!(message, LinkMsg::Send(it) if json!(it.body).to_string().contains("1234567890"));
        assert!(!sent.iter().any(told));

        // It is read when all is over: ended there, or stopped here. The picture has left all the same.
        for (number, is_here) in [(3, false), (4, true)] {
            let mut program = t.is_seen(number).await;
            began(&t, number as i64);
            if is_here {
                drop(t.screen.stop_device(LAPTOP));
            } else {
                t.looks(ends(number)).await;
            }
            program.says(drawing).await;
            sleep(s(6)).await;
            assert_eq!(last(&t), Some(number as i64), "{is_here}");
        }

        let many = |t: &Table| t.registry.borrow().trust.get(LAPTOP).map(|d| d.looks.clone());
        let all = Some(vec![(1_234_567_890, 1), (3, 2)]);
        assert_eq!(many(&t), all);
        // What takes "Always" away leaves it.
        drop(t.registry.borrow_mut().trust.deny(LAPTOP, &BOTH));
        drop(t.registry.borrow_mut().trust.forget_always());
        assert_eq!((last(&t), many(&t)), (Some(4), all));
        // It goes with the pair, and does not come back with a new one.
        drop(t.registry.borrow_mut().trust.remove(LAPTOP));
        drop(t.registry.borrow_mut().trust.keep(device(LAPTOP, &BOTH)));
        assert_eq!(last(&t), None);
    }
}

on_the_clock! {
    async fn the_last_look_has_an_end(t) {
        let drawing = r#"{"say":"drawing"}"#;
        let ends = |number| json!({ "do": "end", "number": number, "why": "closed" });
        let last = |t: &Table| {
            let registry = t.registry.borrow();
            let laptop = registry.trust.get(LAPTOP).expect("paired");
            (laptop.last_look, laptop.last_look_for)
        };
        let list = |t: &Table| {
            let list = t.registry.borrow().list_devices_json();
            list.iter().find(|d| d["id"] == LAPTOP).expect("listed")["lastLookFor"].clone()
        };
        // How it ends, after how many seconds.
        for (number, how, after) in [(1, "there", 90), (3, "here", 10), (5, "lost", 5), (7, "service", 20)] {
            let mut program = t.is_seen_after(number, 15).await;
            // The clock was wrong, and somebody sets it meanwhile.
            let began = 1000 - number as i64;
            t.screen.state.borrow_mut().now.as_mut().expect("a session").began = began;
            program.says(drawing).await;
            assert_eq!((last(&t), list(&t)), ((Some(began), None), Value::Null), "{how}");
            sleep(s(after)).await;
            let marks = t.screen.changes.subscribe();
            let news = marks.borrow()[changes::DEVICES];
            match how {
                "there" => t.looks(ends(number)).await,
                "here" => drop(t.screen.stop_device(LAPTOP)),
                "lost" => t.goes(LAPTOP),
                _ => t.screen.stop().await,
            }
            if how == "there" {
                assert_eq!(last(&t).1, None, "the program is still there");
            }
            sleep(s(6)).await;
            let (at, seconds) = last(&t);
            let seconds = seconds.expect(how);
            assert_eq!(at, Some(began));
            assert!((after..after + 7).contains(&u64::from(seconds)), "{how}: {seconds}");
            assert_eq!(list(&t), json!(seconds));
            assert!(marks.borrow()[changes::DEVICES] > news, "{how}: the page hears of it");
            if how == "service" {
                break;
            }
            // One that shows nothing changes nothing.
            if how != "lost" {
                t.goes(LAPTOP);
            }
            t.comes(LAPTOP, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW]);
            t.screen.state.borrow_mut().rests.remove(LAPTOP);
            sleep(ms(1)).await;
            let _program = t.is_seen(number + 1).await;
            t.looks(ends(number + 1)).await;
            sleep(s(6)).await;
            assert_eq!(last(&t), (Some(began), Some(seconds)));
            t.sent();
        }
    }
}

on_the_clock! {
    async fn of_two_looks_in_one_second_the_longest_counts(t) {
        let last = |t: &Table| {
            let registry = t.registry.borrow();
            let laptop = registry.trust.get(LAPTOP).expect("paired");
            (laptop.last_look, laptop.last_look_for)
        };
        let mut longest = 0;
        for (number, shows, after) in [(1, true, 0), (2, false, 60), (3, true, 90), (4, true, 1)] {
            let mut program = t.is_seen(number).await;
            t.screen.state.borrow_mut().now.as_mut().expect("a session").began = 1000;
            if shows {
                program.says(r#"{"say":"drawing"}"#).await;
                longest = after.max(longest);
            }
            sleep(s(after)).await;
            t.looks(json!({ "do": "end", "number": number, "why": "closed" })).await;
            sleep(s(6)).await;
            let (at, seconds) = last(&t);
            let seconds = u64::from(seconds.expect("an end"));
            assert!((longest..longest + 7).contains(&seconds), "{number}: {seconds}");
            assert_eq!(at, Some(1000));
        }
    }
}

on_the_clock! {
    async fn a_picture_that_is_only_heard_of_after_the_end_has_an_end(t) {
        let mut program = t.is_seen(1).await;
        t.looks(json!({ "do": "end", "number": 1, "why": "closed" })).await;
        program.says(r#"{"say":"drawing"}"#).await;
        sleep(s(6)).await;
        let registry = t.registry.borrow();
        let laptop = registry.trust.get(LAPTOP).expect("paired");
        assert!(laptop.last_look.is_some() && laptop.last_look_for.is_some());
    }
}

on_the_clock! {
    async fn who_looked_and_ends_the_pair_leaves_a_note(t) {
        let notes = |t: &Table| t.registry.borrow().trust.gone_json();
        let no = json!({ "pair": false });
        // It ends the pair while it looks, and the note gets the end, too.
        let mut program = t.is_seen(1).await;
        program.says(r#"{"say":"drawing"}"#).await;
        sleep(s(10)).await;
        t.gets(LAPTOP, crate::packet::TYPE_PAIR, no.clone()).await;
        assert!(t.registry.borrow().trust.get(LAPTOP).is_none());
        let first = notes(&t);
        assert_eq!((first.len(), &first[0]["id"]), (1, &json!(LAPTOP)));
        assert_eq!(first[0]["lastLookFor"], Value::Null);
        sleep(s(6)).await;
        let seconds = notes(&t)[0]["lastLookFor"].as_u64().expect("its end");
        assert!((10..17).contains(&seconds), "{seconds}");
        t.gets(LAPTOP, crate::packet::TYPE_PAIR, no).await;
        assert_eq!(notes(&t).len(), 1);
    }
}

on_the_clock! {
    async fn the_note_tells_of_the_look_that_was_running(t) {
        let notes = |t: &Table| t.registry.borrow().trust.gone_json();
        {
            let trust = &mut t.registry.borrow_mut().trust;
            trust.looked(LAPTOP, 1000, None, None);
            trust.looked(LAPTOP, 1000, None, Some(60));
        }
        let mut program = t.is_seen(1).await;
        // To ask for a new pair ends this one, too.
        let again = json!({ "pair": true, "timestamp": crate::packet::now_secs() });
        t.gets(LAPTOP, crate::packet::TYPE_PAIR, again).await;
        assert!(t.registry.borrow().trust.get(LAPTOP).is_none());
        assert_eq!(notes(&t)[0]["lastLook"], 1000);
        // The picture had left before that. The last word is read when the program is gone.
        program.says(r#"{"say":"drawing"}"#).await;
        sleep(s(6)).await;
        let notes = notes(&t);
        let note = &notes[0];
        assert!(note["lastLook"].as_u64() > Some(1000), "{note}");
        assert!(note["lastLookFor"].is_u64() && note["lastLookFor"] != 60);
        assert_eq!(notes.len(), 1);
    }
}

on_the_clock! {
    async fn who_is_forgotten_here_leaves_no_note(t) {
        let mut program = t.is_seen(1).await;
        program.says(r#"{"say":"drawing"}"#).await;
        let effects = {
            let mut registry = t.registry.borrow_mut();
            let entry = registry.devices.get_mut(LAPTOP).expect("a device");
            entry.pairing.cmd_unpair("Laptop", LAPTOP).expect("paired")
        };
        drop(t.registry.borrow_mut().apply_effects(LAPTOP, effects));
        t.gets(LAPTOP, crate::packet::TYPE_PAIR, json!({ "pair": false })).await;
        sleep(s(6)).await;
        let registry = t.registry.borrow();
        assert!(registry.trust.get(LAPTOP).is_none() && registry.trust.gone_json().is_empty());
    }
}

on_the_clock! {
    async fn in_the_five_seconds_all_else_goes_on(t) {
        let signs = |t: &Table| t.screen.seen_by().map(|it| it.device);
        let sees = |t: &Table| {
            let registry = t.registry.borrow();
            registry.trust.get(LAPTOP).is_some_and(|d| d.always_sees.is_some())
        };
        /// One picture for `LAPTOP`, and it is over. The program is gone.
        async fn a_picture(t: &mut Table, number: u64) {
            let mut program = t.is_seen(number).await;
            program.says(r#"{"say":"drawing"}"#).await;
            t.looks(json!({ "do": "end", "number": number, "why": "closed" })).await;
            sleep(s(2)).await;
            assert_eq!(t.stage(), "none");
        }
        async fn a_picture_with_always(t: &mut Table, number: u64) {
            t.is_asked(number).await;
            let mut program = t.program();
            program.names_its_key().await;
            t.looks(json!({ "do": "key", "number": number, "port": 1740, "key": KEY })).await;
            program.says(r#"{"say":"connected"}"#).await;
            program.says(r#"{"say":"drawing"}"#).await;
            t.looks(json!({ "do": "end", "number": number, "why": "closed" })).await;
            sleep(s(2)).await;
        }

        // The same computer looks again: its name stands there all the time, also before that begins.
        a_picture(&mut t, 1).await;
        t.may_always(LAPTOP);
        t.room.holds_after.set(s(1));
        t.is_asked(2).await;
        for _ in 0..200 {
            assert_eq!(signs(&t).as_deref(), Some(LAPTOP));
            sleep(ms(10)).await;
        }
        let mut program = t.program();
        assert_eq!(t.screen.status().now.expect("a session").number, 2);
        t.room.holds_after.set(ms(0));
        // Without a picture this one leaves the older sign as it is.
        t.looks(json!({ "do": "end", "number": 2, "why": "closed" })).await;
        program.names_its_key().await;
        sleep(s(2)).await;
        assert_eq!((signs(&t), t.stage().as_str()), (None, "none"));

        // Stopped then: "Always" is over, and the sign goes at once. Pressed twice it is no mistake.
        a_picture_with_always(&mut t, 3).await;
        assert!(sees(&t) && signs(&t).is_some());
        let marks = t.screen.changes.subscribe();
        let before = marks.borrow()[changes::SCREEN];
        drop(t.screen.stop_device(OTHER));
        assert!(signs(&t).is_some(), "that was another one");
        drop(t.screen.stop_device(LAPTOP));
        assert!(!sees(&t) && signs(&t).is_none() && marks.borrow()[changes::SCREEN] > before);
        assert!(t.screen.stop_device(LAPTOP).is_none());
        t.sent();
        t.is_asked(4).await;
        assert_eq!(t.sent(), [r#"no "stopped" 60"#]);
        sleep(s(4000)).await;

        // This computer looks itself: the sign does not go for that.
        a_picture(&mut t, 5).await;
        t.screen.ask(LAPTOP, view()).expect("asks");
        assert_eq!(signs(&t).as_deref(), Some(LAPTOP));
        let own = t.screen.status().now.expect("a session").number;
        t.screen.close(LAPTOP, own);
    }
}

on_the_clock! {
    async fn another_computer_waits_until_the_sign_is_over(t) {
        let drawing = r#"{"say":"drawing"}"#;
        let asks = |number| json!({ "do": "ask", "number": number, "version": 1 });
        let mut program = t.is_seen(1).await;
        program.says(drawing).await;
        t.looks(json!({ "do": "end", "number": 1, "why": "closed" })).await;
        sleep(s(2)).await;
        assert_eq!(t.stage(), "none");
        t.comes(OTHER, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW]);
        let calls = t.room.calls.get();
        // Whether it would be a question or not.
        for (number, always) in [(1, false), (2, true)] {
            drop(t.registry.borrow_mut().trust.set_always(OTHER, always));
            t.gets(OTHER, TYPE_SCREEN_LOOK, asks(number)).await;
            assert_eq!((t.sent(), t.stage().as_str()), (vec![r#"no "busy""#.to_owned()], "none"));
        }
        assert_eq!(t.room.calls.get(), calls, "nobody is asked");
        let sign = t.screen.seen_by().expect("a sign");
        assert_eq!(sign.device, LAPTOP);
        sleep(ms(3100)).await;
        assert!(t.screen.seen_by().is_none());
        t.gets(OTHER, TYPE_SCREEN_LOOK, asks(3)).await;
        assert_eq!(t.sent(), ["asking"]);
        assert_eq!(t.screen.seen_by().expect("a sign").device, OTHER);
    }
}

on_the_clock! {
    async fn only_somebody_here_ends_the_sign_early(t) {
        let drawing = r#"{"say":"drawing"}"#;
        let signs = |t: &Table| t.screen.seen_by().and_then(|it| it.name);
        // Each case has a table of its own.
        drop(t);
        // `is_late`: that there was a picture is read only when all is over.
        for (is_here, is_late) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut t = Table::new();
            let desk = crate::trust::TrustedDevice {
                device_name: "Desk".to_owned(),
                ..device(LAPTOP, &BOTH)
            };
            drop(t.registry.borrow_mut().trust.keep(desk));
            sleep(ms(1)).await;
            let mut program = t.is_seen(1).await;
            if !is_late {
                program.says(drawing).await;
            }
            if is_here {
                // As the command `unpair` does.
                let effect = vec![crate::pairing::PairEffect::RemoveTrust];
                drop(t.registry.borrow_mut().apply_effects(LAPTOP, effect));
                t.screen.forget_sign(LAPTOP);
            } else {
                t.gets(LAPTOP, "kdeconnect.pair", json!({ "pair": false })).await;
            }
            sleep(ms(1)).await;
            assert!(t.registry.borrow().trust.get(LAPTOP).is_none(), "not paired any more");
            if is_late {
                program.says(drawing).await;
            }
            assert_eq!(t.why(), "unpaired");
            // It comes back under another name.
            t.comes(LAPTOP, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW]);
            assert_eq!(t.registry.borrow().shown_name(LAPTOP), Some("Laptop"));
            assert_eq!(signs(&t).as_deref(), Some("Desk"), "until the program is gone");
            sleep(s(2)).await;
            let name = (!is_here).then_some("Desk");
            assert_eq!((signs(&t).as_deref(), t.stage().as_str()), (name, "none"), "{is_late}");
            if !is_late {
                // "Stop" goes by the device, also now.
                assert!(t.screen.stop_device(LAPTOP).is_none());
                assert_eq!(signs(&t), None);
            }
            sleep(s(4000)).await;
            assert_eq!(signs(&t), None);
        }
        // The desktop asked anew, and somebody said no to that: this look is over, and the one before keeps its time.
        let mut t = Table::new();
        sleep(ms(1)).await;
        let mut program = t.is_seen(2).await;
        program.says(drawing).await;
        t.looks(json!({ "do": "end", "number": 2, "why": "closed" })).await;
        sleep(s(2)).await;
        let mut program = t.is_seen(3).await;
        program.says(r#"{"say":"desktop","asks":true}"#).await;
        program.says(r#"{"say":"ended","why":"permission"}"#).await;
        assert_eq!(t.why(), "permission");
        assert!(t.screen.status().sign.is_some());
    }
}

on_the_clock! {
    async fn turned_off_only_the_sign_ends_its_time(t) {
        t.may_always(LAPTOP);
        t.is_asked(1).await;
        let mut program = t.program();
        program.hears().await;
        program.names_its_key().await;
        t.looks(json!({ "do": "key", "number": 1, "port": 1740, "key": KEY })).await;
        program.hears().await;
        program.says(r#"{"say":"connected"}"#).await;
        program.says(r#"{"say":"drawing"}"#).await;
        {
            let registry = &mut *t.registry.borrow_mut();
            pause(registry, true);
            registry.close_outdated_link(LAPTOP).expect("other lists");
        }
        sleep(ms(1)).await;
        assert_eq!((t.why().as_str(), program.hears().await), ("paused", json!({ "do": "stop" })));
        sleep(s(2)).await;
        // No program runs that could take a picture, and none starts. The other one comes, and may ask nothing.
        assert_eq!((t.stage().as_str(), t.screen.seen_by().is_some()), ("none", true));
        t.comes(LAPTOP, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW]);
        t.is_asked(2).await;
        assert_eq!((t.stage().as_str(), t.programs.borrow().len()), ("none", 0));
        sleep(s(3)).await;
        assert!(t.screen.seen_by().is_none());
    }
}

on_the_clock! {
    async fn once_is_no_start_with_always(t) {
        for number in 1..=5 {
            let program = t.is_seen(number).await;
            t.looks(json!({ "do": "end", "number": number, "why": "closed" })).await;
            drop(program);
            sleep(s(2)).await;
        }
        assert_eq!(t.screen.state.borrow().starts.len(), 0);
        // The answer "Always" is the first one.
        t.is_asked(6).await;
        t.reads(6).await;
        drop(t.screen.answer(LAPTOP, 6, &Answer::Always).expect("a question"));
        for (number, sent) in [(7, "asking"), (8, "asking"), (9, r#"no "closed" 14"#)] {
            t.looks(json!({ "do": "end", "number": number - 1, "why": "closed" })).await;
            sleep(s(2)).await;
            t.sent();
            t.is_asked(number).await;
            assert_eq!(t.sent(), [sent]);
        }
        // Without "Always" it is a question again.
        drop(t.registry.borrow_mut().trust.set_always(LAPTOP, false));
        t.is_asked(10).await;
        assert_eq!(t.stage(), "question");
    }
}

on_the_clock! {
    async fn a_new_always_makes_nobody_wait_longer(t) {
        t.may_always(LAPTOP);
        for number in 1..=3 {
            t.is_asked(number).await;
            t.looks(json!({ "do": "end", "number": number, "why": "closed" })).await;
            sleep(s(2)).await;
        }
        // "Ask first" in the app, and then "Always" as the answer.
        drop(t.registry.borrow_mut().trust.set_always(LAPTOP, false));
        t.is_asked(4).await;
        t.reads(4).await;
        drop(t.screen.answer(LAPTOP, 4, &Answer::Always).expect("a question"));
        t.looks(json!({ "do": "end", "number": 4, "why": "closed" })).await;
        sleep(s(2)).await;
        t.sent();
        t.is_asked(5).await;
        assert_eq!(t.sent(), [r#"no "closed" 18"#]);
    }
}

on_the_clock! {
    async fn a_start_without_a_program_counts_too(t) {
        t.may_always(LAPTOP);
        t.room.has_no_program.set(true);
        for number in 1..=3 {
            t.is_asked(number).await;
            sleep(s(2)).await;
        }
        t.sent();
        t.is_asked(4).await;
        assert_eq!(t.sent(), [r#"no "closed" 14"#]);
    }
}

on_the_clock! {
    async fn a_lock_counts_for_all_also_after_once(t) {
        t.may_always(OTHER);
        let mut program = t.is_seen(1).await;
        program.says(r#"{"say":"ended","why":"locked"}"#).await;
        sleep(ms(1750)).await;
        t.comes(OTHER, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW]);
        t.gets(OTHER, TYPE_SCREEN_LOOK, json!({ "do": "ask", "number": 1, "version": 1 })).await;
        assert_eq!(t.sent(), [r#"no "locked""#]);
    }
}

on_the_clock! {
    async fn who_only_asks_cannot_say_that_it_is_locked(t) {
        t.is_asked(1).await;
        t.reads(1).await;
        t.looks(json!({ "do": "end", "number": 1, "why": "locked" })).await;
        t.sent();
        t.is_asked(2).await;
        // Who takes a question back waits, as always.
        assert_eq!(t.sent(), [r#"no "closed" 5"#]);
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
        assert_eq!(first["dark"], true);
        assert_eq!(first["words"], view().words, "as they are");
        program.names_its_key().await;
        assert_eq!(t.sent(), [r#"key "S0VZ""#]);
        assert_eq!((&program.hears().await["port"], t.room.held.get()), (&json!(1741), false));
        // The other one can still say that it has nothing to show, or its desktop asks.
        for (line, stage) in [("connected", "starts"), ("drawing", "on")] {
            program.says(&json!({ "say": line }).to_string()).await;
            assert_eq!(t.stage(), stage);
        }
        assert!(t.screen.seen_by().is_none() && t.screen.status().sign.is_none());
        sleep(s(3600)).await;
        assert_eq!(t.stage(), "on");
        assert!(t.screen.seen_by().is_none(), "nobody sees this one");
        program.says(r#"{"say":"ended","why":"closed"}"#).await;
        assert_eq!((t.sent(), t.why().as_str()), (vec![r#"end "closed""#.to_owned()], "closed"));
        assert!(!t.screen.status().last.expect("an end").asked);
        sleep(s(2)).await;
        assert_eq!(t.stage(), "none");
    }
}

on_the_clock! {
    async fn who_looks_can_close_it_before_there_is_a_picture(t) {
        t.screen.ask(LAPTOP, view()).expect("asks");
        t.shows(json!({ "do": "asking", "number": 1, "version": 1 })).await;
        t.shows(json!({ "do": "yes", "number": 1, "port": 1741, "key": KEY })).await;
        let mut program = t.program();
        program.hears().await;
        program.names_its_key().await;
        program.says(r#"{"say":"connected"}"#).await;
        t.sent();
        // The desktop over there may ask for a long time.
        sleep(s(50)).await;
        assert_eq!(t.stage(), "starts");
        t.screen.close(LAPTOP, 1);
        sleep(s(5)).await;
        assert_eq!((t.sent(), t.stage().as_str()), (vec![r#"end "closed""#.to_owned()], "none"));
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
        assert_eq!((last.why.as_str(), last.again, last.asked), ("no", Some(60), true));
        t.screen.ask(LAPTOP, view()).expect("asks");
        t.shows(json!({ "do": "no", "number": 3, "why": "no", "again": u64::MAX })).await;
        assert_eq!(t.screen.status().last.expect("an end").again, Some(3600));
        // What the other one makes up is not shown to anybody.
        for (number, strange) in [
            (4, json!({ "do": "no", "number": 4, "why": "<b>call this number</b>" })),
            (5, json!({ "do": "yes", "number": 5, "port": 1741, "key": KEY })),
            (6, json!({ "do": "asking", "number": 6 })),
            (7, json!({ "do": "dance", "number": 7 })),
        ] {
            t.screen.ask(LAPTOP, view()).expect("asks");
            t.shows(strange).await;
            let expected = if number == 6 { "version" } else { "broken" };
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
    async fn a_look_ends_with_the_lock_of_this_computer(t) {
        // Locked while it asks, while it connects, and while it looks. After it, somebody can look again at once.
        for (number, says) in [(1, None), (2, Some(vec![])), (3, Some(vec!["connected", "drawing"]))] {
            t.screen.ask(LAPTOP, view()).expect("asks");
            t.shows(json!({ "do": "asking", "number": number, "version": 1 })).await;
            let mut program = None;
            if let Some(says) = says {
                t.shows(json!({ "do": "yes", "number": number, "port": 1741, "key": KEY })).await;
                let mut view = t.program();
                view.names_its_key().await;
                for say in says {
                    view.says(&format!(r#"{{"say":"{say}"}}"#)).await;
                }
                program = Some(view);
            }
            sleep(s(9)).await;
            assert_ne!(t.stage(), "none");
            t.sent();
            t.room.is_locked.send_replace(true);
            sleep(ms(20)).await;
            assert_eq!((t.sent(), t.why().as_str()), (vec![r#"end "locked_home""#.to_owned()], "locked_home"));
            if let Some(mut view) = program {
                while view.hears().await != json!({ "do": "stop" }) {}
            }
            t.room.is_locked.send_replace(false);
            sleep(s(2)).await;
            assert_eq!((t.stage().as_str(), t.sent()), ("none", vec![]));
        }
        assert_eq!(t.room.minds.get(), 3, "once for each look");
    }
}

on_the_clock! {
    async fn who_is_seen_does_not_ask_for_the_lock_here(t) {
        let _program = t.is_seen(1).await;
        t.room.is_locked.send_replace(true);
        sleep(s(9)).await;
        assert_eq!((t.stage().as_str(), t.room.minds.get()), ("starts", 0));
        t.sent();
        t.looks(json!({ "do": "end", "number": 1, "why": "locked_home" })).await;
        assert_eq!((t.sent(), t.why().as_str()), (vec![], "locked_home"));
    }
}

on_the_clock! {
    /// The other computer can show its screen, so it is not blamed.
    async fn it_says_that_this_computer_has_no_view(t) {
        for (number, has_no_program) in [(1, true), (2, false)] {
            t.room.has_no_program.set(has_no_program);
            t.screen.ask(LAPTOP, view()).expect("asks");
            t.shows(json!({ "do": "asking", "number": number, "version": 1 })).await;
            t.shows(json!({ "do": "yes", "number": number, "port": 1741, "key": KEY })).await;
            // It starts, and names no key.
            sleep(s(6)).await;
            assert_eq!((t.sent(), t.why().as_str()), (vec!["ask".to_owned(), r#"end "no_view""#.to_owned()], "no_view"));
        }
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
        // Nor what we ask.
        t.looks(json!({ "do": "end", "number": 1, "why": "closed" })).await;
        t.comes(LAPTOP, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW]);
        sleep(ms(1)).await;
        t.screen.ask(LAPTOP, view()).expect("asks");
        t.gets(OTHER, TYPE_SCREEN_LOOK, json!({ "do": "ask", "number": 2, "version": 1 })).await;
        assert_eq!((t.stage(), t.sent()), ("asked".to_owned(), vec!["ask".to_owned()]));

        // Nor does a third one with a lower ID take its place, as the asked one itself would.
        t.shows(json!({ "do": "no", "number": 1, "why": "no" })).await;
        t.comes(OTHER, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW]);
        t.screen.ask(OTHER, view()).expect("asks");
        t.is_asked(9).await;
        let now = t.screen.status().now.expect("our own question");
        assert_eq!((&*now.device, &*now.stage), (OTHER, "asked"));
    }
}

on_the_clock! {
    /// Between what somebody saw and the press the session may have ended, and the next one begun.
    async fn stop_counts_also_when_it_comes_late(t) {
        let sees = |t: &Table| t.registry.borrow().trust.get(LAPTOP).expect("paired").always_sees.is_some();
        for (number, late, sent) in [
            (10, "ends", vec![]),
            (20, "none", vec![]),
            (30, "starts", vec![r#"asking"#, r#"no "stopped" 60"#]),
        ] {
            drop(t.registry.borrow_mut().trust.set_always(LAPTOP, true));
            t.is_asked(number).await;
            let program = t.program();
            assert_eq!(t.stage(), "starts");
            t.looks(json!({ "do": "end", "number": number, "why": "closed" })).await;
            if late != "ends" {
                sleep(s(2)).await;
            }
            t.sent();
            if late == "starts" {
                t.is_asked(number + 1).await;
            }
            assert_eq!(t.stage(), late);
            // Pressed twice it is still one stop.
            drop(t.screen.stop_device(LAPTOP));
            drop(t.screen.stop_device(LAPTOP));
            assert!(!sees(&t), "{late}");
            assert_eq!(t.sent(), sent);
            drop(program);
            sleep(s(2)).await;
            t.is_asked(number + 2).await;
            assert_eq!((t.stage().as_str(), t.sent()), ("none", vec![r#"no "stopped" 58"#.to_owned()]));
            sleep(s(4000)).await;
        }
        // Our own look at it goes on.
        t.screen.ask(LAPTOP, view()).expect("asks");
        drop(t.screen.stop_device(LAPTOP));
        assert_eq!(t.stage(), "asked");
        t.screen.close(LAPTOP, 1);
        assert_eq!(t.stage(), "none");
    }
}

#[tokio::test(start_paused = true)]
async fn no_other_end_shortens_the_wait_after_a_no() {
    let mut state = State::default();
    for wait in [60, 120, 240, 480, 960, 1920, 3600] {
        state.rest(LAPTOP, "no");
        assert_eq!(state.rests(LAPTOP), Some(wait));
        sleep(s(wait)).await;
    }
    state.rest(LAPTOP, "closed");
    assert_eq!(
        (state.rests(LAPTOP), state.rests[LAPTOP].why),
        (Some(3600), "no")
    );
    // A stop counts more than an end that nobody here has chosen.
    state.rest(OTHER, "closed");
    state.rest(OTHER, "stopped");
    assert_eq!(
        (state.rests(OTHER), state.rests[OTHER].why),
        (Some(60), "stopped")
    );
}

on_the_clock! {
    /// Asked without end it got a new session every second.
    async fn stop_is_not_now_also_after_always(t) {
        for (number, wait) in [(1, 60), (2, 120)] {
            t.is_asked(number).await;
            t.reads(number).await;
            drop(t.screen.answer(LAPTOP, number, &Answer::Always).expect("a question"));
            assert_eq!(t.stage(), "starts");
            // A yes ended the waiting of before.
            let wait = if number == 2 { 60 } else { wait };
            let saving = t.screen.stop_device(LAPTOP);
            saving.expect("no always").wait().expect("saved");
            assert!(!t.registry.borrow().trust.get(LAPTOP).expect("paired").always_sees.is_some());
            assert_eq!(t.sent(), ["asking".to_owned(), format!("no \"stopped\" {wait}")]);
            sleep(s(2)).await;
            t.is_asked(number + 10).await;
            assert_eq!((t.stage().as_str(), t.sent()), ("none", vec![format!("no \"stopped\" {}", wait - 2)]));
            sleep(s(wait)).await;
            t.goes(LAPTOP);
            t.comes(LAPTOP, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW]);
            sleep(ms(1)).await;
        }
        // Who looks may close it as often as it likes, and "Always" stays.
        t.is_asked(20).await;
        assert_eq!(t.stage(), "question");
        t.reads(20).await;
        drop(t.screen.answer(LAPTOP, 20, &Answer::Always).expect("a question"));
        t.looks(json!({ "do": "end", "number": 20, "why": "stopped" })).await;
        sleep(s(2)).await;
        t.is_asked(21).await;
        assert_eq!(t.stage(), "starts");
    }
}

on_the_clock! {
    async fn an_answer_counts_only_with_the_right_and_its_link(t) {
        type Change = fn(&mut Table);
        let changes: [Change; 3] = [
            |t| drop(t.registry.borrow_mut().trust.deny(LAPTOP, &[features::SCREEN_LOOK])),
            |t| pause(&t.registry.borrow(), true),
            |t| t.goes(LAPTOP),
        ];
        for change in changes {
            t.is_asked(1).await;
            t.reads(1).await;
            change(&mut t);
            // The task has not heard of it.
            assert_eq!(why(t.screen.answer(LAPTOP, 1, &Answer::Always)), "over");
            assert!(!t.registry.borrow().trust.get(LAPTOP).expect("paired").always_sees.is_some());
            pause(&t.registry.borrow(), false);
            drop(t.registry.borrow_mut().trust.set_allowed(LAPTOP, &BOTH, true));
            if t.registry.borrow().has_link(LAPTOP) {
                t.goes(LAPTOP);
            }
            t.comes(LAPTOP, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW]);
            // The numbers of the new link begin anew.
            sleep(s(400)).await;
            assert_eq!(t.stage(), "none");
        }
        assert!(t.programs.borrow().is_empty());
    }
}

on_the_clock! {
    async fn who_asks_and_is_gone_has_no_question(t) {
        let link = t.registry.borrow().devices[LAPTOP].link.as_ref().expect("a link").id;
        let ask = json!({ "do": "ask", "number": 1, "version": 1 });
        let packet = Packet::new(TYPE_SCREEN_LOOK, ask.as_object().cloned().expect("a map"));
        t.registry.borrow_mut().handle_packet(LAPTOP, link, packet.clone(), None);
        t.goes(LAPTOP);
        sleep(ms(1)).await;
        assert_eq!((t.stage().as_str(), t.room.calls.get(), t.room.held.get()), ("none", 0, false));
        // It may even be back.
        t.comes(LAPTOP, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW]);
        sleep(ms(1)).await;
        let link = t.registry.borrow().devices[LAPTOP].link.as_ref().expect("a link").id;
        t.registry.borrow_mut().handle_packet(LAPTOP, link, packet, None);
        t.goes(LAPTOP);
        t.comes(LAPTOP, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW]);
        sleep(ms(1)).await;
        assert_eq!((t.stage().as_str(), t.room.calls.get()), ("none", 0));
        // It does not take an answer.
        t.comes(LAPTOP, &[TYPE_SCREEN_LOOK]);
        t.is_asked(1).await;
        assert_eq!((t.stage().as_str(), t.room.calls.get()), ("none", 0));
    }
}

on_the_clock! {
    /// Two computers can give the same number.
    async fn an_answer_is_for_the_computer_that_was_read(t) {
        t.is_asked(1).await;
        t.reads(1).await;
        t.looks(json!({ "do": "end", "number": 1, "why": "closed" })).await;
        t.comes(OTHER, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW]);
        t.gets(OTHER, TYPE_SCREEN_LOOK, json!({ "do": "ask", "number": 1, "version": 1 })).await;
        t.reads(1).await;
        assert_eq!(why(t.screen.answer(LAPTOP, 1, &Answer::Always)), "over");
        assert_eq!(why(t.screen.answer(OTHER, 1, &Answer::Always)), "too_early", "nobody has seen it");
        // Nor does the mouse that was to be held for the one count for the other.
        t.gets(OTHER, TYPE_SCREEN_LOOK, json!({ "do": "end", "number": 1, "why": "closed" })).await;
        t.comes(LAPTOP, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW]);
        t.comes(OTHER, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW]);
        sleep(s(400)).await;
        t.room.holds_after.set(s(2));
        t.is_asked(1).await;
        sleep(s(1)).await;
        t.looks(json!({ "do": "end", "number": 1, "why": "closed" })).await;
        t.gets(OTHER, TYPE_SCREEN_LOOK, json!({ "do": "ask", "number": 1, "version": 1 })).await;
        sleep(ms(1500)).await;
        assert_eq!(t.stage(), "starts");
        sleep(s(1)).await;
        assert_eq!(t.stage(), "question");
    }
}

on_the_clock! {
    async fn nobody_sees_the_question_before_the_mouse_is_held(t) {
        t.room.holds_after.set(s(2));
        t.is_asked(1).await;
        assert_eq!(t.stage(), "starts");
        t.reads(1).await;
        assert_eq!(why(t.screen.answer(LAPTOP, 1, &Answer::Once)), "too_early");
        sleep(s(2)).await;
        assert_eq!((t.stage().as_str(), t.room.held.get()), ("question", true));
        t.reads(1).await;
        drop(t.screen.answer(LAPTOP, 1, &Answer::Always).expect("a question"));
        t.looks(json!({ "do": "end", "number": 1, "why": "closed" })).await;
        sleep(s(3)).await;
        // Nor does "Always" begin before.
        t.programs.borrow_mut().clear();
        t.is_asked(2).await;
        assert!(t.programs.borrow().is_empty() && t.screen.seen_by().is_none());
        sleep(s(3)).await;
        assert_eq!(t.programs.borrow().len(), 1);
    }
}

on_the_clock! {
    /// Asked for at the same moment, by one that has to wait.
    async fn an_own_question_does_not_vanish(t) {
        t.is_asked(1).await;
        t.reads(1).await;
        drop(t.screen.answer(LAPTOP, 1, &Answer::No).expect("a question"));
        for ask in [json!({ "do": "ask", "number": 2, "version": 1 }), json!({ "do": "ask", "number": 3 })] {
            t.screen.ask(LAPTOP, view()).expect("asks");
            let marks = t.screen.changes.subscribe();
            t.looks(ask).await;
            assert_eq!((t.stage().as_str(), t.why().as_str()), ("none", "busy"));
            assert!(marks.has_changed().expect("it runs"), "the app hears of it");
            sleep(s(61)).await;
        }
    }
}

on_the_clock! {
    async fn who_does_not_answer_is_asked_again_soon(t) {
        let mut waits = Vec::new();
        for number in 1..=5 {
            t.is_asked(number).await;
            t.reads(number).await;
            sleep(s(30)).await;
            waits.push(t.sent().pop().unwrap_or_default());
            sleep(s(300)).await;
        }
        let expected = [60, 120, 240, 300, 300].map(|wait| format!("no \"no_answer\" {wait}"));
        assert_eq!(waits, expected);
        // Unpaired in between, it begins anew.
        t.is_asked(6).await;
        let effect = vec![crate::pairing::PairEffect::RemoveTrust];
        drop(t.registry.borrow_mut().apply_effects(LAPTOP, effect));
        sleep(ms(1)).await;
        assert!(t.screen.state.borrow().rests(LAPTOP).is_none());
    }
}

on_the_clock! {
    async fn it_ends_with_the_right_and_with_the_link(t) {
        type Change = fn(&mut Table);
        let changes: [(&str, Change); 5] = [
            ("lost", |t| t.goes(LAPTOP)),
            ("lost", |t| t.comes(LAPTOP, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW])),
            ("forbidden", |t| {
                let registry = &mut *t.registry.borrow_mut();
                drop(registry.trust.deny(LAPTOP, &[features::SCREEN_LOOK]));
                registry.close_outdated_link(LAPTOP).expect("other lists");
            }),
            ("paused", |t| {
                let registry = &mut *t.registry.borrow_mut();
                pause(registry, true);
                registry.close_outdated_link(LAPTOP).expect("other lists");
            }),
            ("unpaired", |t| {
                let effect = vec![crate::pairing::PairEffect::RemoveTrust];
                drop(t.registry.borrow_mut().apply_effects(LAPTOP, effect));
            }),
        ];
        let mut number = 0;
        for (expected, change) in changes {
            pause(&t.registry.borrow(), false);
            if !t.registry.borrow().has_link(LAPTOP) {
                t.comes(LAPTOP, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW]);
            }
            if ["paused", "unpaired"].contains(&expected) {
                drop(t.registry.borrow_mut().trust.set_allowed(LAPTOP, &BOTH, true));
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
        pause(&t.registry.borrow(), true);
        assert_eq!(why(t.screen.ask(LAPTOP, view()).map(|()| None)), "paused");
        pause(&t.registry.borrow(), false);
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
            t.screen.answer(LAPTOP, number, &Answer::Once).expect("a question");
            let mut program = t.program();
            program.hears().await;
            let _ = timeout(s(1), program.says(line)).await;
            sleep(s(3)).await;
            assert_eq!((t.why().as_str(), t.stage().as_str()), ("broken", "none"), "{number}");
            assert!(t.screen.seen_by().is_none(), "there was no picture");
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
        drop(t.screen.stop_device(LAPTOP));
        while t.stage() != "none" {
            sleep(ms(5)).await;
        }
        assert!(since.elapsed() < ms(1000), "{:?}", since.elapsed());
        // The service stops in the same way, and the next one asks nobody to wait.
        t.goes(LAPTOP);
        t.comes(LAPTOP, &[TYPE_SCREEN_LOOK, TYPE_SCREEN_SHOW]);
        t.screen.state.borrow_mut().rests.remove(LAPTOP);
        sleep(ms(1)).await;
        let _program = t.is_seen(2).await;
        drop(t.registry.borrow_mut().trust.set_always(LAPTOP, true));
        t.screen.stop().await;
        t.is_asked(3).await;
        assert_eq!(t.sent(), [r#"end "stopped""#, r#"no "busy""#]);
        assert!(
            t.registry
                .borrow()
                .trust
                .get(LAPTOP)
                .expect("paired")
                .always_sees
                .is_some()
        );
    };
    LocalSet::new().run_until(test).await;
}

/// On the real clock, as this never rests.
#[tokio::test]
async fn a_program_that_talks_without_end_is_ended_too() {
    let test = async {
        let mut t = Table::new();
        sleep(ms(1)).await;
        let mut program = t.is_seen(1).await;
        let talks = task::spawn(async move {
            let lines = "{\"say\":\"drawing\"}\n".repeat(1000);
            while program.line.write_all(lines.as_bytes()).await.is_ok() {}
        });
        sleep(ms(50)).await;
        t.looks(json!({ "do": "end", "number": 1, "why": "closed" }))
            .await;
        while t.stage() != "none" {
            sleep(ms(5)).await;
        }
        talks.await.expect("its line is closed");
    };
    let here = LocalSet::new();
    let ended = timeout(s(60), here.run_until(test)).await;
    ended.expect("it never ends");
}

on_the_clock! {
    async fn the_sign_says_how_many_screens_are_seen(t) {
        let ends = |number| json!({ "do": "end", "number": number, "why": "closed" });
        let seen = |t: &Table| t.screen.seen_by().map(|it| it.screens);
        let three = r#"{"say":"screens","of":3}"#;
        let mut program = t.is_seen(1).await;
        assert_eq!(seen(&t), Some(None), "one, or it is not known yet");
        let marks = t.screen.changes.subscribe();
        program.says(three).await;
        assert!(marks.has_changed().expect("it runs"), "the icon and the app hear of it");
        assert_eq!(seen(&t), Some(Some(3)));
        program.says(r#"{"say":"drawing"}"#).await;
        program.says(r#"{"say":"screens","of":2}"#).await;
        assert_eq!(seen(&t), Some(Some(3)), "never fewer");
        t.looks(ends(1)).await;
        sleep(s(4)).await;
        assert_eq!((seen(&t), t.stage().as_str()), (Some(Some(3)), "none"), "also when it is over");
        sleep(s(4)).await;
        // The end is read before the words of our program.
        let mut program = t.is_seen(2).await;
        t.looks(ends(2)).await;
        program.says(three).await;
        program.says(r#"{"say":"drawing"}"#).await;
        sleep(s(4)).await;
        assert_eq!((seen(&t), t.stage().as_str()), (Some(Some(3)), "none"));
        sleep(s(4)).await;
        // The next one has one screen.
        drop(t.is_seen(3).await);
        assert_eq!(t.screen.status().now.and_then(|now| now.screens), None);
    }
}

on_the_clock! {
    async fn only_the_program_of_this_look_says_how_many_screens(t) {
        let screens = |t: &Table| t.screen.status().now.and_then(|now| now.screens);
        let says = |t: &Table, before| {
            let own = t.screen.state.borrow().own;
            t.screen.on_media(own - before, FromMedia::Screens { of: 3 });
        };
        let program = t.is_seen(1).await;
        says(&t, 1);
        assert_eq!((screens(&t), t.stage().as_str()), (None, "starts"), "the program of another one");
        says(&t, 0);
        assert_eq!(screens(&t), Some(3));
        drop(program);
        t.looks(json!({ "do": "end", "number": 1, "why": "closed" })).await;
        sleep(s(8)).await;
        t.is_asked(2).await;
        t.reads(2).await;
        assert_eq!(t.stage(), "question");
        says(&t, 0);
        assert_eq!(screens(&t), None, "nobody has said yes");
    }
}

on_the_clock! {
    async fn who_looks_does_not_say_how_many_screens(t) {
        t.screen.ask(LAPTOP, view()).expect("asks");
        t.shows(json!({ "do": "asking", "number": 1, "version": 9 })).await;
        t.shows(json!({ "do": "yes", "number": 1, "port": 1741, "key": KEY })).await;
        let mut program = t.program();
        program.hears().await;
        program.names_its_key().await;
        program.hears().await;
        program.says(r#"{"say":"connected"}"#).await;
        program.says(r#"{"say":"screens","of":3}"#).await;
        assert_eq!(t.screen.status().now.and_then(|now| now.screens), None);
    }
}
