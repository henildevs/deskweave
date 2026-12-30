// SPDX-License-Identifier: GPL-3.0-only

//! With a made-up desktop on a bus of its own.

use std::pin::Pin;

use deskweave_core::dbus::BUS_NAME;
use zbus::export::futures_core::Stream as _;
use zbus::export::serde::Serialize;
use zbus::zvariant::DynamicType;

use super::super::pipewire::PointerNow;
use super::*;
use crate::capture::Screen;

const THEM: &str = ":1.7";
const SESSION: &str = "/session/ours";

/// What the desktop does. All that happens stands in `log`, in its order.
#[derive(Clone, Default)]
struct Desk {
    /// The answer to the question: 0 is yes.
    code: u32,
    token: Option<&'static str>,
    knows_no_token: bool,
    /// After so many looks at the lock it is there.
    locks_after: Option<usize>,
    /// It gets locked while it asks. Nobody has answered then.
    locks_at_start: bool,
    has_kwin: bool,
    /// The version of GNOME.
    shell: Option<&'static str>,
    /// How the pointer was wanted.
    pointer: Arc<Mutex<Option<u32>>>,
    log: Arc<Mutex<Vec<String>>>,
}

impl Desk {
    fn say(&self, what: impl Into<String>) {
        self.log.lock().expect("a log").push(what.into());
    }

    fn times(&self, what: &str) -> usize {
        let log = self.log.lock().expect("a log");
        log.iter().filter(|one| *one == what).count()
    }

    fn answer(&self, call: &Message) -> (Option<Message>, Option<Message>) {
        let (header, body) = (call.header(), call.body());
        let name = header.member().expect("a name").to_string();
        let reply = |body: &dyn Fn(zbus::message::Builder<'_>) -> zbus::Result<Message>| {
            let to = header.destination().map(ToString::to_string);
            let from = to.filter(|to| to == BUS_NAME).unwrap_or(THEM.into());
            let reply = Message::method_return(&header).expect("a reply");
            Some(body(reply.sender(from).expect("a sender")).expect("a reply"))
        };
        let refuse = || {
            let error = Message::error(&header, "org.freedesktop.portal.Error.InvalidArgument");
            let error = error.expect("an error").sender(THEM).expect("a sender");
            (Some(error.build(&()).expect("an error")), None)
        };
        let request = |name: &str, code: u32, results: Options<'_>| {
            let interface = "org.freedesktop.portal.Request";
            let path = format!("/request/{name}");
            Some(signal(THEM, &path, interface, "Response", &(code, results)))
        };
        let nothing = reply(&|reply| reply.build(&()));
        match name.as_str() {
            "Hello" => (reply(&|reply| reply.build(&":1.1")), None),
            "GetNameOwner" => (reply(&|reply| reply.build(&THEM)), None),
            "NameHasOwner" => (reply(&|reply| reply.build(&self.has_kwin)), None),
            "Get" => {
                let (_, what) = body.deserialize::<(&str, &str)>().expect("a property");
                if what == "ShellVersion" {
                    let Some(version) = self.shell else {
                        return refuse();
                    };
                    return (reply(&|reply| reply.build(&Value::from(version))), None);
                }
                let number = if what == "version" { 5_u32 } else { 7 };
                (reply(&|reply| reply.build(&Value::from(number))), None)
            }
            "GetActive" => {
                let is_locked = self
                    .locks_after
                    .is_some_and(|n| self.times("GetActive") >= n);
                self.say(name);
                (reply(&|reply| reply.build(&is_locked)), None)
            }
            "CreateSession" => {
                let session = Options::from([("session_handle", SESSION.into())]);
                (nothing, request("screen", 0, session))
            }
            "SelectSources" => {
                let (_, wish) = body
                    .deserialize::<(OwnedObjectPath, Results)>()
                    .expect("it");
                let token = wish.get("restore_token").map(|t| t.downcast_ref::<&str>());
                let token = token.map(|token| token.expect("a text").to_owned());
                let pointer = wish.get("cursor_mode").map(|mode| mode.downcast_ref());
                *self.pointer.lock().expect("a mode") = pointer.and_then(Result::ok);
                let stays = wish.get("persist_mode");
                let stays = stays.map_or(0, |how| how.downcast_ref::<u32>().expect("a number"));
                let types = wish.get("types").map(|types| types.downcast_ref());
                assert_eq!(types, Some(Ok(1_u32)), "only displays, no apps");
                let many = wish.get("multiple").map(|many| many.downcast_ref());
                assert_eq!(many, Some(Ok(false)));
                self.say(format!("select, stays {stays}, token {token:?}"));
                if self.knows_no_token && token.is_some() {
                    self.say("select");
                    return refuse();
                }
                let name = wish.get("handle_token").map(|t| t.downcast_ref::<&str>());
                let name = name.expect("a name").expect("a text");
                // The real one gives a name that is in use another ending.
                let is_new = self.times(name) == 0;
                (
                    nothing,
                    is_new.then(|| request(name, 0, Options::new())).flatten(),
                )
            }
            "Start" => {
                self.say("start");
                if self.locks_at_start {
                    let lock = signal(":1.3", "/a", SHIELD, "ActiveChanged", &true);
                    return (nothing, Some(lock));
                }
                let size = Value::from((1280, 720));
                let shown = Options::from([("size", size), ("mapping_id", "DP-1".into())]);
                let mut results = Options::from([("streams", vec![(42_u32, shown)].into())]);
                results.extend(self.token.map(|token| ("restore_token", token.into())));
                (nothing, request("start", self.code, results))
            }
            "OpenPipeWireRemote" => {
                self.say("open");
                let file = File::open("/dev/null").expect("a file");
                let file = zvariant::Fd::from(OwnedFd::from(file));
                (reply(&|reply| reply.build(&file)), None)
            }
            "Close" => {
                self.say(format!("close {}", header.path().expect("a path")));
                (nothing, None)
            }
            _ => (nothing, None),
        }
    }
}

fn signal(
    from: &str,
    path: &str,
    interface: &str,
    name: &str,
    body: &(impl Serialize + DynamicType),
) -> Message {
    let signal = Message::signal(path, interface, name).expect("a signal");
    let signal = signal.sender(from).expect("a sender").build(body);
    signal.expect("a signal")
}

/// A connection to the desktop, and the other end of it.
async fn desktop(desk: Desk) -> (dbus::Connection, zbus::Connection) {
    let folder = tempfile::tempdir().expect("a folder");
    let path = folder.path().join("bus");
    let socket = tokio::net::UnixListener::bind(&path).expect("a socket");
    let there = async move {
        let (stream, _) = socket.accept().await.expect("somebody");
        let bus = zbus::connection::Builder::unix_stream(stream).server(zbus::Guid::generate());
        let calls = bus.expect("a bus").p2p().build_message_stream();
        calls.await.expect("a bus")
    };
    // The first words of the connection are answered there, too.
    let (sent, bus) = tokio::sync::oneshot::channel();
    let there = async move {
        let mut calls = there.await;
        let bus = zbus::Connection::from(&calls);
        let _ = sent.send(bus.clone());
        loop {
            let next = std::future::poll_fn(|cx| Pin::new(&mut calls).poll_next(cx));
            let Some(Ok(call)) = next.await else { break };
            let (reply, after) = desk.answer(&call);
            for message in reply.into_iter().chain(after) {
                let _ = bus.send(&message).await;
            }
        }
    };
    tokio::spawn(there);
    let connection = dbus::connect(&path).await.expect("the bus");
    (connection, bus.await.expect("the bus"))
}

/// What came of it, and all that happened.
async fn begins(
    desk: Desk,
    always: bool,
    token: Option<&str>,
) -> (Result<(), String>, Vec<String>) {
    let told = desk.clone();
    let mut wish = Ask {
        always,
        token: token.map(ToOwned::to_owned),
        tell: Box::new(move |what| {
            let shown = format!("{what:?}");
            match what {
                Told::Token(token) => {
                    assert_eq!(shown, "Token", "it is a secret");
                    told.say(format!("Token({token:?})"));
                }
                _ => told.say(shown),
            }
        }),
    };
    let (bus, _there) = desktop(desk.clone()).await;
    let begun = begin(bus, &mut wish).await.map(|(session, _)| {
        let shown = session.shown;
        assert_eq!((session.path.as_str(), shown.node), (SESSION, 42));
        assert_eq!(shown.logical, Some((1280, 720)));
        assert_eq!(shown.name.as_deref(), Some("DP-1"));
    });
    let mut log = desk.log.lock().expect("a log").clone();
    log.retain(|one| one != "GetActive");
    (begun.map_err(|e| format!("{e:?}")), log)
}

#[tokio::test]
async fn once_asks_and_leaves_nothing_behind() {
    let desk = Desk {
        token: Some("new"),
        ..Desk::default()
    };
    let (begun, log) = begins(desk, false, Some("old")).await;
    assert_eq!(begun, Ok(()));
    let select = "select, stays 0, token None";
    assert_eq!(log, [select, "Asks(true)", "start", "Asks(false)", "open"]);
}

#[tokio::test]
async fn always_gives_the_old_token_and_tells_the_new_one() {
    for (gives, told) in [
        (Some("new"), "Token(\"new\")"),
        // Not remembered, or nothing that could be sent on.
        (None, "Token(\"\")"),
        (Some("two\nlines"), "Token(\"\")"),
    ] {
        let desk = Desk {
            token: gives,
            ..Desk::default()
        };
        let (begun, log) = begins(desk, true, Some("old")).await;
        assert_eq!(begun, Ok(()));
        let select = "select, stays 2, token Some(\"old\")";
        assert_eq!(
            log,
            [select, "Asks(true)", "start", "Asks(false)", told, "open"]
        );
    }
}

#[tokio::test]
async fn a_token_that_the_portal_cannot_read_is_left_out() {
    let desk = Desk {
        knows_no_token: true,
        ..Desk::default()
    };
    let (begun, log) = begins(desk.clone(), true, Some("old")).await;
    assert_eq!(begun, Ok(()));
    assert_eq!(log[2], "select, stays 2, token None");
    assert_eq!(desk.times("start"), 1);
}

#[tokio::test]
async fn an_older_gnome_draws_the_pointer_into_the_picture() {
    for (has_kwin, shell, wanted) in [
        (true, None, BESIDE),
        (false, Some("51.2"), BESIDE),
        (false, Some("52.beta"), BESIDE),
        (false, Some("50.9"), EMBEDDED),
        (false, Some("46.0"), EMBEDDED),
        (false, Some(""), EMBEDDED),
        (false, Some("x.51"), EMBEDDED),
        (false, None, EMBEDDED),
    ] {
        let desk = Desk {
            has_kwin,
            shell,
            ..Desk::default()
        };
        let (begun, _) = begins(desk.clone(), false, None).await;
        assert_eq!(begun, Ok(()));
        let pointer = *desk.pointer.lock().expect("a mode");
        assert_eq!(pointer, Some(wanted), "{shell:?}");
    }
}

#[tokio::test]
async fn a_no_is_a_no() {
    let desk = Desk {
        code: 1,
        ..Desk::default()
    };
    let (begun, log) = begins(desk, true, None).await;
    assert_eq!(begun, Err("SaidNo".into()));
    assert_eq!(log[1..], ["Asks(true)", "start", "Asks(false)"]);
}

#[tokio::test]
async fn nobody_is_asked_and_nothing_is_shown_while_it_is_locked() {
    let locks = |after| Desk {
        locks_after: Some(after),
        ..Desk::default()
    };
    let (begun, log) = begins(locks(0), true, None).await;
    assert_eq!((begun, log), (Err("Locked".into()), Vec::new()));
    // While the desktop asked. GNOME and KDE were both looked for before.
    let (begun, log) = begins(locks(2), true, None).await;
    assert_eq!(begun, Err("Locked".into()));
    assert!(log.contains(&"start".into()), "{log:?}");
}

#[tokio::test]
async fn a_lock_while_the_desktop_asks_takes_the_question_away() {
    let desk = Desk {
        locks_at_start: true,
        ..Desk::default()
    };
    let begins = begins(desk, true, None);
    let begun = tokio::time::timeout(std::time::Duration::from_secs(5), begins).await;
    let (begun, log) = begun.expect("it does not wait for an answer");
    assert_eq!(begun, Err("Locked".into()));
    let close = format!("close {SESSION}");
    assert_eq!(log[1..], ["Asks(true)", "start", &close, "Asks(false)"]);
}

#[tokio::test]
async fn the_true_reason_comes_a_moment_after_the_end() {
    let closed = |from, path| signal(from, path, "org.freedesktop.portal.Session", "Closed", &());
    let ours = || closed(THEM, SESSION);
    let lock = |is_locked: bool| signal(":1.3", "/a", SHIELD, "ActiveChanged", &is_locked);
    let layout = || signal(":1.3", "/a", LAYOUT, "MonitorsChanged", &());
    for (said, wanted) in [
        (vec![], "Broken(\"it\")"),
        (vec![ours()], "Stopped"),
        (vec![ours(), lock(true)], "Locked"),
        (vec![lock(true), ours()], "Locked"),
        (vec![ours(), lock(false)], "Stopped"),
        (vec![ours(), layout()], "Gone"),
        (vec![layout()], "Gone"),
        (vec![closed(":1.9", SESSION)], "Broken(\"it\")"),
        (vec![closed(THEM, "/session/other")], "Broken(\"it\")"),
    ] {
        let (mut bus, there) = desktop(Desk::default()).await;
        for message in &said {
            there.send(message).await.expect("it is sent");
        }
        let end = reason(&mut bus, THEM, SESSION, broken("it")).await;
        assert_eq!(format!("{end:?}"), wanted, "{said:?}");
    }
}

#[test]
fn a_stop_and_the_end_of_pipewire_are_two_things() {
    let (ours, theirs) = std::os::unix::net::UnixStream::pair().expect("a connection");
    let ours = OwnedFd::from(ours);
    assert!(!has_hung_up(&ours));
    drop(theirs);
    assert!(has_hung_up(&ours));
}

#[test]
fn the_scale_is_in_120ths() {
    for (width, logical, wanted) in [
        (1280, Some((1280, 720)), 120),
        (1280, Some((1024, 576)), 150),
        (1280, Some((848, 477)), 181),
        (3840, Some((1920, 1080)), 240),
        (1280, None, 120),
        (1280, Some((0, 0)), 120),
        (1280, Some((-5, 7)), 120),
        (u16::MAX, Some((1, 1)), 1200),
        (1, Some((i32::MAX, 1)), 1),
    ] {
        assert_eq!(scale(width, logical), wanted, "{width} {logical:?}");
    }
}

#[test]
fn a_turned_display_is_known_by_its_sides() {
    for (width, height, logical, wanted) in [
        (1920, 1080, Some((1920, 1080)), false),
        (1280, 720, Some((848, 477)), false),
        (720, 1280, Some((720, 1280)), false),
        (1920, 1080, Some((1080, 1920)), true),
        (1920, 1080, None, false),
        (u16::MAX, u16::MAX, Some((i32::MIN, i32::MAX)), true),
    ] {
        assert_eq!(is_squeezed(width, height, logical), wanted, "{logical:?}");
    }
}

const SMALL: Size = Size {
    width: 9,
    height: 5,
};

fn looks(shared: &Arc<Shared>) -> Portal {
    Portal {
        shared: Arc::clone(shared),
        here: None,
        copy: Vec::new(),
        changes: Vec::new(),
        logical: None,
        scale: None,
        thread: None,
    }
}

#[test]
fn all_that_changed_since_the_last_fetch_counts() {
    let shared = Arc::new(Shared::new().expect("a bell"));
    let mut portal = looks(&shared);
    let mut fetch = |all: Vec<New>| {
        portal.want_picture();
        for new in all {
            shared.lock().take(new);
        }
        portal.grab().expect("a picture").1.to_vec()
    };
    let rect = |x, width| Rect {
        x,
        y: 0,
        width,
        height: 5,
    };
    let new = |x| New::black(0, SMALL, Some(vec![rect(x, 1)]));
    assert_eq!(fetch(vec![new(1)]), [rect(0, 9)], "the first is all new");
    assert_eq!(fetch(vec![new(1), new(2)]), [rect(1, 1), rect(2, 1)]);
    assert_eq!(fetch(vec![new(3)]), [rect(3, 1)]);
    let unknown = New::black(0, SMALL, None);
    assert_eq!(fetch(vec![new(1), unknown, new(2)]), [rect(0, 9)]);
    let small = Size { width: 8, ..SMALL };
    let small = New::black(0, small, Some(vec![rect(1, 1)]));
    assert_eq!(fetch(vec![new(1), small]), [rect(0, 8)]);
}

fn unfetched(at: Instant) -> Now {
    Now {
        at,
        is_paused: false,
        has_news: true,
    }
}

#[test]
fn a_picture_that_is_fetched_too_late_comes_again() {
    let shared = Arc::new(Shared::new().expect("a bell"));
    let mut portal = looks(&shared);
    shared.lock().take(New::black(0, SMALL, None));
    assert!(portal.news().expect("news").picture);
    // As `run` does it when nobody comes.
    let pause = || {
        let mut state = shared.lock();
        state.waits = None;
        state.switch.turn(&unfetched(Instant::now() + NOBODY));
        assert!(!state.switch.is_wanted());
    };
    pause();
    let desktop = thread::spawn({
        let shared = Arc::clone(&shared);
        move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build();
            let woken = async {
                tokio::time::timeout(Duration::from_secs(5), shared.wake.notified()).await
            };
            if runtime.expect("it").block_on(woken).is_ok() {
                let mut new = New::black(1, SMALL, None);
                new.pointer = Some(PointerNow {
                    place: Some((3, 2)),
                    shape: None,
                });
                shared.lock().take(new);
            } else {
                // So that the test fails and does not wait for ever.
                shared.lock().end = Some(broken("nobody has woken the desktop"));
            }
            shared.ring();
        }
    });
    let fetched = portal.grab().map(|_| ());
    assert_eq!(fetched, Ok(()));
    assert!(shared.lock().switch.is_wanted());
    desktop.join().expect("no panic");
    let rings = (&shared.bell).read(&mut [0; 8]).is_ok();
    assert!(rings, "who sleeps now has to hear of the pointer");
    assert!(portal.news().expect("news").pointer);
    // Whoever asks for anything looks. Otherwise who comes too late and then sleeps would sleep for ever.
    pause();
    assert!(portal.news().is_ok());
    assert!(shared.lock().switch.is_wanted());
    pause();
    assert!(portal.pointer().is_ok());
    assert!(shared.lock().switch.is_wanted());
}

#[test]
fn after_one_that_was_lost_or_will_be_all_is_new() {
    let all = [Rect {
        x: 0,
        y: 0,
        width: 9,
        height: 5,
    }];
    for (is_one_lost, is_next_lost) in [(false, false), (true, false), (false, true)] {
        let shared = Arc::new(Shared::new().expect("a bell"));
        let mut portal = looks(&shared);
        let mut now = Instant::now();
        let mut comes = |is_one_lost, is_next_lost, now| {
            let part = Rect { width: 1, ..all[0] };
            let new = New {
                is_one_lost,
                is_next_lost,
                ..New::black(0, SMALL, Some(vec![part]))
            };
            shared.lock().came(new, now);
            portal.want_picture();
            portal.grab().expect("a picture").1 == all
        };
        assert!(comes(false, false, now), "the first one");
        assert_eq!(comes(is_one_lost, is_next_lost, now), is_one_lost);
        // The desktop draws anew where the next one will be lost.
        now += Duration::from_millis(300);
        let tell = shared.lock().turn(false, now).tell;
        assert_eq!(tell, is_next_lost.then_some(false));
    }
}

#[test]
fn after_a_pause_the_picture_is_old_and_the_place_of_the_pointer_is_not() {
    let shared = Arc::new(Shared::new().expect("a bell"));
    let mut portal = looks(&shared);
    let mut new = New::black(0, SMALL, None);
    new.pointer = Some(PointerNow {
        place: Some((3, 2)),
        shape: None,
    });
    let now = Instant::now();
    shared.lock().came(new, now);
    assert_eq!(
        shared.lock().turn(false, now + NOBODY * 2).tell,
        Some(false)
    );
    assert_eq!(shared.lock().done.len(), 1);
    let news = portal.news().expect("news");
    assert_eq!((news.picture, news.pointer), (false, true));
    assert_eq!(portal.pointer().expect("it").place, Some((3, 2)));
}

#[test]
fn who_is_slow_gets_a_copy_and_keeps_no_buffer() {
    let shared = Arc::new(Shared::new().expect("a bell"));
    let mut portal = looks(&shared);
    let is_back = || std::mem::take(&mut shared.lock().done).len();
    let begun = Instant::now();
    let comes = |is_next_lost| {
        let new = New::black(0, SMALL, None);
        let came = Came {
            is_picture: true,
            is_one_lost: false,
            is_next_lost,
        };
        let mut state = shared.lock();
        state.switch.came(&came, begun);
        state.take(new);
    };
    comes(false);
    assert!(portal.grab().is_ok());
    assert_eq!(is_back(), 0);
    comes(true);
    assert!(portal.grab().is_ok());
    assert_eq!(is_back(), 1, "only the one before it");
    // The desktop is told to stop for a moment, as the next one may be lost.
    let now = Now {
        at: begun + NOBODY,
        is_paused: false,
        has_news: false,
    };
    assert_eq!(shared.lock().switch.turn(&now).tell, Some(false));
    for back in [2, 1] {
        comes(false);
        portal.copy.clear();
        assert!(portal.grab().is_ok());
        assert_eq!(portal.copy, [0; 180]);
        assert_eq!(
            is_back(),
            back,
            "that one, too, and at first the one before it"
        );
        assert!(portal.grab().is_ok(), "the same one again");
        portal.want_picture();
        assert_eq!(is_back(), 0);
    }
    shared.lock().switch = Switch::new(begun);
    comes(false);
    assert!(portal.grab().is_ok());
    assert_eq!((is_back(), portal.copy.capacity()), (0, 0), "slow no more");
}

#[test]
fn nothing_comes_after_the_end() {
    let shared = Arc::new(Shared::new().expect("a bell"));
    let mut portal = looks(&shared);
    shared.lock().take(New::black(0, SMALL, None));
    assert!(portal.grab().is_ok());
    shared.lock().take(New::black(1, SMALL, None));
    shared.lock().end = Some(End::Locked);
    for _ in 0..2 {
        assert!(matches!(portal.news(), Err(End::Locked)));
        assert!(matches!(portal.grab(), Err(End::Locked)));
        assert!(matches!(portal.pointer(), Err(End::Locked)));
        portal.want_picture();
    }
}

#[test]
fn who_sleeps_until_the_bell_rings_is_not_nobody() {
    let shared = Shared::new().expect("a bell");
    let mut state = shared.lock();
    let long_ago = Instant::now().checked_sub(NOBODY * 9).expect("a time");
    state.switch = Switch::new(long_ago);
    state.take(New::black(0, SMALL, None));
    state.switch.turn(&unfetched(Instant::now()));
    assert!(state.switch.is_wanted(), "it counts from the first one");
    state.switch = Switch::new(long_ago);
    state.take(New::black(1, SMALL, None));
    state.switch.turn(&unfetched(Instant::now()));
    assert!(!state.switch.is_wanted(), "and not from the others");
}

/// Otherwise a hidden view would have the desktop draw for nobody.
#[test]
fn to_heed_is_not_to_look() {
    let shared = Arc::new(Shared::new().expect("a bell"));
    let mut screen = Screen::Portal(looks(&shared));
    shared.lock().take(New::black(0, SMALL, None));
    let later = Instant::now() + NOBODY;
    shared.lock().switch.turn(&unfetched(later));
    assert!(screen.heed().is_ok());
    assert!(!shared.lock().switch.is_wanted());
    shared.lock().end = Some(End::Locked);
    assert_eq!(screen.heed(), Err(End::Locked));
}
