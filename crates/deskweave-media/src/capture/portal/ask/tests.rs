// SPDX-License-Identifier: GPL-3.0-only

//! With a made-up desktop on a bus of its own.

use std::fs::File;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use deskweave_core::dbus::BUS_NAME;
use zbus::export::futures_core::Stream as _;
use zbus::export::serde::Serialize;
use zbus::zvariant::DynamicType;

use super::super::broken;
use super::*;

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
    /// Its answer to the question comes a moment later (`Some(true)`), or never.
    is_late: Option<bool>,
    /// The look is over when this is called.
    over_at: Option<&'static str>,
    gone: Arc<tokio::sync::Notify>,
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
        if self.over_at == Some(name.as_str()) {
            self.gone.notify_one();
        }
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
                if self.locks_at_start && self.is_late.is_none() {
                    return (nothing, None);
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
            if let Some(message) = reply {
                let _ = bus.send(&message).await;
            }
            let is_start = call.header().member().is_some_and(|name| name == "Start");
            if is_start && desk.locks_at_start {
                let lock = signal(":1.3", "/a", SHIELD, "ActiveChanged", &true);
                let _ = bus.send(&lock).await;
            }
            let is_late = desk.is_late.filter(|_| is_start);
            let after = after.filter(|_| is_late != Some(false));
            let bus = bus.clone();
            tokio::spawn(async move {
                if is_late.is_some() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                if let Some(message) = after {
                    let _ = bus.send(&message).await;
                }
            });
        }
    };
    tokio::spawn(there);
    let connection = dbus::connect(&path.into()).await.expect("the bus");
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
    let begun = begin(bus, &mut wish, pin!(desk.gone.notified()))
        .await
        .map(|(session, _)| {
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

/// Until the desktop has answered, the old token is worth nothing. So the session is closed only after that, also when the look
/// is over, or a lock comes.
#[tokio::test]
async fn no_yes_is_lost_when_the_look_ends_early() {
    let select = "select, stays 2, token Some(\"old\")";
    let close = &*format!("close {SESSION}");
    let over = format!("NotThere({OVER:?})");
    for (over_at, why) in [
        (Some("SelectSources"), &*over),
        (Some("Start"), &over),
        (None, "Locked"),
    ] {
        let desk = Desk {
            token: Some("new"),
            is_late: Some(true),
            over_at,
            locks_at_start: over_at.is_none(),
            ..Desk::default()
        };
        let (begun, log) = begins(desk, true, Some("old")).await;
        assert_eq!(begun, Err(why.to_owned()));
        let told = [select, "Asks(true)", "start", "Asks(false)"];
        assert_eq!(log[..4], told, "{over_at:?}");
        // No way to the pictures.
        assert_eq!(log[4..], ["Token(\"new\")", close], "{over_at:?}");
    }
    // The desktop has not seen the old one yet.
    let desk = Desk {
        over_at: Some("CreateSession"),
        ..Desk::default()
    };
    let (begun, log) = begins(desk, true, Some("old")).await;
    assert_eq!((begun, log), (Err(over), Vec::new()));
}

/// It does not want the old token any more, and asks the person: that does not stay either. Without a token it goes at once.
#[tokio::test]
async fn no_question_stays_when_the_look_is_over() {
    for (token, knows_no_token, waits) in [
        (Some("old"), false, true),
        (Some("old"), true, false),
        (None, false, false),
    ] {
        for over_at in [Some("Start"), None] {
            let desk = Desk {
                is_late: Some(false),
                knows_no_token,
                over_at,
                locks_at_start: over_at.is_none(),
                ..Desk::default()
            };
            let begin = Instant::now();
            let (begun, log) = begins(desk, true, token).await;
            let took = begin.elapsed();
            assert!(begun.is_err());
            assert_eq!(took >= ANSWERS, waits, "{took:?} {over_at:?} {token:?}");
            let last = ["start", &format!("close {SESSION}"), "Asks(false)"];
            assert_eq!(log[log.len() - 3..], last);
        }
    }
    // It is not even asked.
    let desk = Desk {
        over_at: Some("SelectSources"),
        ..Desk::default()
    };
    let (begun, log) = begins(desk, true, None).await;
    assert!(
        begun.is_err() && !log.iter().any(|one| one == "start"),
        "{log:?}"
    );
    // By then it asks a person, whose yes is not wanted any more.
    let desk = Desk {
        is_late: Some(false),
        ..Desk::default()
    };
    let (gone, begins) = (Arc::clone(&desk.gone), begins(desk, true, Some("old")));
    let over = async {
        tokio::time::sleep(ANSWERS * 2).await;
        gone.notify_one();
        Instant::now()
    };
    let ((begun, _), over) = tokio::join!(begins, over);
    assert!(begun.is_err() && over.elapsed() < ANSWERS / 2, "{over:?}");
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
