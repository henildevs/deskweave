// SPDX-License-Identifier: GPL-3.0-only
//! Two windows and two daemons, each pair with a folder and a display of its own. The windows are
//! the ones of `main`; the test presses what a hand would press and waits for what an eye would see.
//!
//! It needs `Xvfb`, and the daemon that was built before, with the screens and in a debug build, because only that
//! one takes the made-up program for the picture:
//! `cargo build -p deskweave --features screen --profile drawn`, then `DESKWEAVED=target/drawn/deskweaved`.
use super::*;
use crate::by_hand::*;
use crate::dropping::LOOK;
use deskweave_ui::Drag;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::Ordering::Relaxed;
use std::thread::sleep;
use std::time::UNIX_EPOCH;

impl Desk {
    /// The only other computer, as the window shows it.
    fn it(&self) -> Option<Device> {
        self.known().devices.into_iter().next()
    }
    fn choice(&self, word: &str) -> Option<Switch> {
        let it = self.it()?;
        it.choices.iter().find(|c| c.0 == word).map(|c| c.1)
    }
}

/// Tells the other process that something was reached, or waits for that.
fn meet(what: &str) -> std::path::PathBuf {
    Path::new(&std::env::var("MEET").expect("set")).join(what)
}

fn tell(what: &str, text: &str) {
    let file = meet(what);
    fs::write(file.with_extension("new"), text).expect("written");
    fs::rename(file.with_extension("new"), file).expect("renamed");
}
fn wait_for(what: &str) -> String {
    let file = meet(what);
    let end = Instant::now() + Duration::from_secs(90);
    loop {
        match fs::read_to_string(&file) {
            Ok(text) => return text,
            Err(_) if Instant::now() < end => sleep(Duration::from_millis(50)),
            Err(_) => panic!("the other window never came to: {what}"),
        }
    }
}

fn cli(args: &[&str]) -> bool {
    let program = std::env::var_os("DESKWEAVED").expect("set");
    let program = Path::new(&program).with_file_name("deskweave");
    let run = Command::new(program)
        .args(args)
        .output()
        .expect("the CLI runs");
    run.status.success()
}

/// It names a key, and has a picture as soon as it knows the other end. What it is told lies beside it.
const MEDIA: &str = r#"#!/bin/sh
say() { echo "{\"say\":\"$1\"$2}" >&0; }
say key ',"key":"S0VZ"'
while read -r line; do
  echo "$line" >> "$0.log"
  case "$line" in
    *'"do":"peer"'*) say connected; say drawing ;;
    *'"do":"stop"'*) say ended ',"why":"stopped"'; exit ;;
  esac
done
"#;

fn sign(d: &Desk) -> String {
    view(&d.known(), &d.shown()).sight.title.to_string()
}

fn asked(d: &Desk) -> deskweave_ui::state::Question {
    view(&d.known(), &d.shown()).question
}

/// The other one says yes, and its daemon ends while this one looks. This window is dark.
fn looks(home: &Path) {
    press(Act::Choice, "screen-show on");
    tell("may look", "");
    until("its screen can be asked for", |d| {
        view(&d.known(), &d.shown()).right.said.see.of == "ask"
    });
    press(Act::Sight, "ask");
    until("its picture is here", |d| {
        d.all["screen"]["now"]["stage"] == "on" && !sign(d).contains("sees")
    });
    let told = fs::read_to_string(home.join("media.log")).expect("it was started");
    assert!(told.contains(r#""dark":true"#), "{told}");
    assert!(told.contains(r#""scale":1.5"#), "{told}");
    tell("looks", "");
    until("it is over, and it says so", |d| {
        d.all["screen"]["now"].is_null() && d.known().ended.is_some()
    });
    tell("looked", "");
    until("it is back", |d| d.it().is_some_and(|it| it.here));
}

/// Somebody looks at this screen, and no icon says it here: the window does.
fn is_seen(id: &str) {
    wait_for("may look");
    press(Act::Open, id);
    press(Act::Choice, "screen-look on");
    until("the question, and its half second counts", |d| {
        !asked(d).title.is_empty() && matches!(d.question, Some((.., Some(_))))
    });
    sleep(READ);
    let once = look(|d| asked(d).presses.remove(0).of);
    assert!(once.starts_with("once "), "{once}");
    press(Act::Sight, &once);
    until("the sign", |d| {
        sign(d).ends_with("sees this screen") && asked(d).title.is_empty()
    });
    wait_for("looks");
    // Neither the button nor the desktop closes it without a word.
    for how in ["the button", "Alt+F4"] {
        if how == "the button" {
            press(Act::Close, "");
        } else {
            let _ = slint::invoke_from_event_loop(|| {
                let app = DESK.with_borrow(|desk| desk.as_ref()?.app.upgrade());
                let close = slint::platform::WindowEvent::CloseRequested;
                app.expect("a window").window().dispatch_event(close);
            });
        }
        until(how, |d| {
            let app = d.app.upgrade().expect("a window");
            d.leaves && app.window().is_visible()
        });
        press(Act::Sight, "stay");
        until("it stays", |d| !d.leaves);
    }
    assert!(cli(&["stop"]));
    until("no sign without the daemon", |d| {
        d.away.is_some() && sign(d).is_empty()
    });
    wait_for("looked");
    press(Act::Resume, "start");
    until("it is back", |d| d.it().is_some_and(|it| it.here));
    press(Act::Map, "");
}

/// The one who asks.
#[test]
#[ignore = "started by two_computers"]
fn one() {
    window_that(|| {
        until("the daemon runs, and the window started it", |d| {
            d.away.is_none() && d.all["status"].is_object()
        });
        let pid = daemon_pid();
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).expect("it runs");
        let session = stat.rsplit(") ").next().expect("fields").split(' ').nth(3);
        assert_eq!(
            session,
            Some(pid.to_string().as_str()),
            "a session of its own"
        );
        for fd in 0..3 {
            let to = fs::read_link(format!("/proc/{pid}/fd/{fd}")).expect("open");
            assert_eq!(to, Path::new("/dev/null"));
        }

        // An address where nobody is, then the other computer by itself.
        press(Act::Look, "");
        press(Act::Name, "127.0.0.9:9");
        until(
            "no answer there",
            |d| matches!(step(&d.open), Step::Stopped(_, what, _, Some(a)) if what == "No answer there" && a == "127.0.0.9:9"),
        );
        wait_for("other is there");
        press(Act::Add, "");
        press(Act::Look, "");
        until("found", |d| matches!(step(&d.open), Step::Found(_)));

        // It is the only one, so looking for another one takes its time, and then says so.
        press(Act::Look, "");
        until("it looks", |d| matches!(step(&d.open), Step::Looking));
        until("no other one", |d| {
            matches!(step(&d.open), Step::Found(_))
                && d.known().bar.is_some_and(|bar| bar.text == w::NO_OTHER)
        });

        // The other one says yes first, but here the codes differ.
        press(Act::Connect, "");
        tell("code 1", &code());
        wait_for("yes 1");
        until("the other yes is there, but not ours", |d| {
            let yes = |e: &Value| e["pair_state"] == "accepted_by_peer" && e["paired"] == false;
            entries(&d.all).any(yes) && matches!(step(&d.open), Step::Code(..))
        });
        press(Act::Differ, "");
        until("nothing is paired", |d| {
            d.pending == 0 && !entries(&d.all).any(|e| e["paired"] == true)
        });
        until("it is certain", |d| {
            matches!(step(&d.open), Step::Differs(_, true))
        });

        // Escape is a no as well.
        wait_for("gone 1");
        press(Act::Look, "");
        until("found again", |d| matches!(step(&d.open), Step::Found(_)));
        press(Act::Connect, "");
        tell("code 2", &code());
        wait_for("seen 2");
        press(Act::Cancel, "");
        wait_for("gone 2");

        // And now for real.
        press(Act::Look, "");
        until("found a third time", |d| {
            matches!(step(&d.open), Step::Found(_))
        });
        press(Act::Connect, "");
        tell("code 3", &code());
        press(Act::Same, "");
        until(
            "waiting for the other yes",
            |d| matches!(step(&d.shown()), Step::Waiting(_, left) if *left > 0.5),
        );
        tell("waits 3", "");
        until("what should work", |d| {
            matches!(step(&d.open), Step::What(_))
        });
        press(Act::All, "");
        until("where it stands", |d| {
            matches!(step(&d.open), Step::Where(_)) && d.pending == 0
        });
        press(Act::Place, "1");
        until("the other one has to allow it too", |d| {
            matches!(step(&d.open), Step::There(_)) && d.pending == 0
        });
        tell("all 3", "");
        until("try it", |d| matches!(step(&d.open), Step::Try(_)));
        assert_eq!(look(|d| d.it().map(|it| it.place)), Some(Place::Right));
        press(Act::Done, "");

        // A switch.
        let id = look(|d| d.it().map(|it| it.id)).expect("it is there");
        press(Act::Open, &id);
        until("the clipboard is shared", |d| {
            d.choice("clipboard") == Some(Switch::On)
        });
        press(Act::Choice, "clipboard off");
        assert_eq!(look(|d| d.choice("clipboard")), Some(Switch::Stopping));
        until("off", |d| d.choice("clipboard") == Some(Switch::Off));
        assert!(
            look(|d| d.it().is_some_and(|it| it.here)),
            "nothing flickers"
        );
        wait_for("half");
        press(Act::Choice, "clipboard on");
        until("on", |d| d.choice("clipboard") == Some(Switch::On));
        until("connected", |d| {
            d.busy.is_empty() && d.it().is_some_and(|it| it.here)
        });

        // Files: two that are stopped on their way, one that arrives, and a folder.
        let home = std::path::PathBuf::from(std::env::var_os("HOME").expect("set"));
        fs::write(home.join("a b.txt"), "hello").expect("written");
        let big = fs::File::create(home.join("big.bin")).expect("created");
        big.set_len(1 << 30).expect("it is only a number");
        let choose = |names: &[&str]| {
            let paths: Vec<_> = names
                .iter()
                .map(|n| home.join(n).display().to_string())
                .collect();
            tell("choose", &paths.join("\n"));
        };
        let files = |d: &Desk| view(&d.known(), &d.shown()).right.files;
        choose(&["a b.txt", "big.bin"]);
        press(Act::Send, "");
        until("the second file moves", move |d| {
            let files = files(d);
            files.len() == 2
                && files[0].part == 1.0
                && files[1].part > 0.0
                && files[1].size == "1.1 GB"
        });
        press(Act::Stop, "");
        let rest = move |d: &Desk| {
            let part = view(&d.known(), &d.shown()).right;
            part.said.running == w::not_sent(1) && part.files.len() == 1
        };
        until("the second one can be sent again", rest);
        press(Act::Rest, "");
        until("it moves again", move |d| {
            !rest(d) && files(d).first().is_some_and(|file| file.part > 0.0)
        });
        press(Act::Stop, "");
        until("it was stopped again", rest);
        choose(&["a b.txt"]);
        press(Act::Send, "");
        until("it arrived", move |d| {
            let bar = |bar: &Problem| bar.text.starts_with("Arrived on ");
            let is_done = d.all["files"]["transfers"][0]["state"] == "done";
            d.bar.as_ref().is_some_and(bar) && is_done && files(d).is_empty()
        });
        let arrived = home.with_file_name("b").join("Downloads/a b.txt");
        assert_eq!(fs::read_to_string(arrived).expect("it is there"), "hello");
        until("where files from it are saved", |d| {
            d.it().is_some_and(|it| it.saves.ends_with("/Downloads"))
        });
        tell("send me", "");
        let received = |d: &Desk| d.it().map_or(Vec::new(), |it| it.received);
        until("a file came in", move |d| received(d).len() == 1);
        let came = look(move |d| received(d).remove(0));
        assert_eq!(came.name, "from b.txt");
        // A wrong unit of the time would say "just now" as well, for ever.
        let at = look(|d| d.all["files"]["transfers"][0]["at"].as_u64()).expect("a time");
        let now = UNIX_EPOCH.elapsed().expect("after 1970").as_millis() as u64;
        assert!((now - 60_000..=now).contains(&at), "{at}");
        press(came.press.act, &came.press.of);
        assert_eq!(
            wait_for("shown"),
            home.join("Downloads/from b.txt").display().to_string()
        );
        fs::create_dir_all(home.join("Photos/sub")).expect("created");
        fs::write(home.join("Photos/sub/x"), "hello").expect("written");
        fs::create_dir_all(home.join("Photos/empty")).expect("created");
        std::os::unix::fs::symlink("x", home.join("Photos/link")).expect("a link");
        until("it takes folders", |d| {
            let part = view(&d.known(), &d.shown()).right;
            part.said.send_folder.act == Act::SendFolder
        });
        choose(&["Photos"]);
        press(Act::SendFolder, "");
        let arrived = home.with_file_name("b").join("Downloads/Photos/sub/x");
        let arrived: &std::path::Path = Box::leak(arrived.into_boxed_path());
        until("a folder arrived", |d| {
            // The link in it was left out, and it says so.
            let said = |bar: &Problem| bar.text.contains(". 1 item in it was not sent");
            arrived.exists() && d.bar.as_ref().is_some_and(said)
        });
        press(Act::Map, "");
        until("the map", |d| d.open == Open::Map);
        drag_files(&home, &id);
        press(Act::Open, &id);
        tell("send me a folder", "");
        until("a folder came in", move |d| received(d).len() == 2);
        let came = look(move |d| received(d).remove(0));
        assert_eq!(came.name, "from b");
        assert!(came.icon == "folder" && came.text.starts_with("Folder, "));
        // This desktop cannot show it. Then the window says where it is, or that it is gone.
        tell("shows nothing", "");
        press(came.press.act, &came.press.of);
        let downloads = home.join("Downloads").display().to_string();
        let lies: &str = Box::leak(w::lies_in(&downloads).into_boxed_str());
        until("it says where it is", move |d| {
            d.bar.as_ref().is_some_and(|bar| bar.text == lies)
        });
        fs::remove_dir_all(home.join("Downloads/from b")).expect("deleted");
        press(came.press.act, &came.press.of);
        until("it says that it is gone", |d| {
            d.bar.as_ref().is_some_and(|bar| bar.text == w::GONE)
        });
        // The daemon has no such picture. That is an answer, too, and the next one can be asked for.
        in_window(|desk| {
            let Open::Device(id) = &desk.open else {
                panic!("its page is open");
            };
            desk.all["clipboard"]["last"] = json!({ "kind": "image", "device": id });
        });
        until("it asked for the picture", |d| {
            d.picture.as_ref().is_some_and(|(_, fit, _)| fit.0 > 0) && !d.fetches
        });
        press(Act::Settings, "");
        let stick = home.join("Stick");
        fs::create_dir(&stick).expect("created");
        choose(&["Stick"]);
        press(Act::Folder, "");
        until("another folder", |d| d.known().folder.ends_with("/a/Stick"));
        choose(&[]);
        press(Act::Folder, "");

        // This computer. The first part of the daemon's plan does not have it yet.
        if look(|d| d.all["settings"].is_object()) {
            press(Act::Theme, "2");
            until("dark", |d| d.all["settings"]["look"] == "dark");
            press(Act::Name, "New desk");
            until("the name counts later", |d| {
                let known = d.known();
                known.bar.is_some_and(|bar| bar.press.of == "restart")
                    && known.new_name.as_deref() == Some("New desk")
            });
            press(Act::Resume, "restart");
            until("the name counts", |d| {
                d.all["settings"]["name"] == "New desk"
            });
            until("connected with it", |d| d.it().is_some_and(|it| it.here));
            press(Act::Settings, "");
            press(Act::Pause, "");
            until("turned off", |d| {
                view(&d.known(), &Open::Map).bar.text == w::IS_OFF && !d.away.is_some()
            });
            press(Act::Resume, "");
            until("turned on again", |d| {
                !d.known().paused && d.it().is_some_and(|it| it.here)
            });
            // Its colour counts at once, and the link stays.
            press(Act::Settings, "");
            let is_free = |known: &Known, c: &Tone| *c != known.tone && !known.taken.contains(c);
            let free = look(move |d| {
                let known = d.known();
                COLOURS.iter().position(|c| is_free(&known, c))
            });
            let free = free.expect("two of six are taken");
            press(Act::Colour, &free.to_string());
            until("another colour", move |d| {
                d.known().tone == COLOURS[free] && d.it().is_some_and(|it| it.here)
            });
        }
        let pid = daemon_pid();
        press(Act::Open, &id);
        looks(&home);

        // Moving, and back.
        press(Act::Place, "2");
        until("above", |d| {
            answers::place(&d.all, &opened(&d.open)) == Place::Above && d.undo.is_some()
        });
        press(Act::Undo, "");
        until("on the right again", |d| {
            answers::place(&d.all, &opened(&d.open)) == Place::Right
        });

        // Its name. Its colour is its own.
        press(Act::Edit, "");
        press(Act::Name, "Studio 1");
        until("a new name", |d| {
            let ours = d.known().tone;
            d.it()
                .is_some_and(|it| it.name == "Studio 1" && it.own_tone && it.tone != ours)
        });

        // The daemon stops, and comes back.
        press(Act::Map, "");
        assert!(cli(&["stop"]));
        until("it does not run", |d| {
            d.known().bar.is_some_and(|bar| bar.press.of == "start")
                && d.it().is_some_and(|it| !it.here)
        });
        press(Act::Resume, "start");
        until("it runs again", |d| d.it().is_some_and(|it| it.here));
        assert_ne!(pid, daemon_pid());
        until("its list is empty, and the folder is still known", |d| {
            d.it()
                .is_some_and(|it| it.received.is_empty() && it.saves.ends_with("/a/Stick"))
        });
        // This desktop still shows nothing. Then it does, and then the folder is gone.
        let saves = look(|d| d.it().expect("it is here").saves);
        let lie: &str = Box::leak(w::they_lie_in(&saves).into_boxed_str());
        press(Act::Inside, &saves);
        until("it says where they are", move |d| {
            d.bar.as_ref().is_some_and(|bar| bar.text == lie)
        });
        fs::remove_file(meet("shows nothing")).expect("removed");
        press(Act::Inside, &saves);
        assert_eq!(wait_for("inside"), saves);
        fs::remove_dir(&stick).expect("deleted");
        press(Act::Inside, &saves);
        until("it is gone, and files go to another one", |d| {
            d.bar.as_ref().is_some_and(|bar| bar.text == w::GONE)
                && d.it().is_some_and(|it| it.saves.ends_with("/a/Downloads"))
        });

        // Forget, and take it back; then forget.
        press(Act::Open, &id);
        press(Act::Forget, "");
        press(Act::ForgetNow, "");
        until("forgotten", |d| d.it().is_none() && d.open == Open::Map);
        press(Act::Undo, "");
        until("taken back", |d| d.it().is_some());
        press(Act::Open, &id);
        press(Act::Place, "2");
        until("moved once more", |d| d.undo.is_some());
        sleep(TAKE_BACK + Duration::from_millis(500));
        assert!(look(|d| d.it().is_some()), "it is still there");
        assert!(look(|d| d.undo.is_none()), "the word about the move went");
        press(Act::Open, &id);
        press(Act::Forget, "");
        press(Act::ForgetNow, "");
        until("forgotten again", |d| d.undo.is_some() && d.it().is_none());
        tell("forgot 3", "");
        // Closing the window now ends the time for "Undo".
    });
}

/// Another program, as X11 has it: it holds the pointer, tells the window, and is asked for the names.
struct Source {
    x: x11rb::rust_connection::RustConnection,
    me: u32,
    window: u32,
}

impl Source {
    /// Holds `files` over this place of the window.
    fn holds(files: &[PathBuf], at: (f32, f32)) -> Self {
        use x11rb::protocol::{Event, xproto::*};
        use x11rb::{connection::Connection, wrapper::ConnectionExt as _};
        let (x, screen) = x11rb::connect(None).expect("the display");
        let root = x.setup().roots[screen].root;
        let me = x.generate_id().expect("an id");
        let (kind, all) = (WindowClass::INPUT_OUTPUT, CreateWindowAux::new());
        x.create_window(0, me, root, 0, 0, 1, 1, 0, kind, 0, &all)
            .expect("asked");
        let window = my_window().parse().expect("a number");
        let it = Self { x, me, window };
        let (now, mode) = (x11rb::CURRENT_TIME, GrabMode::ASYNC);
        it.point_at(at);
        let mask = EventMask::BUTTON_RELEASE;
        let grab =
            it.x.grab_pointer(false, root, mask, mode, mode, root, 0u32, now);
        let grab = grab.expect("asked").reply().expect("an answer");
        assert_eq!(grab.status, GrabStatus::SUCCESS);
        xdotool(&["mousedown", "1"]);
        let selection = it.atom("XdndSelection");
        it.x.set_selection_owner(me, selection, now).expect("asked");
        let list = it.atom("text/uri-list");
        it.say("XdndEnter", [me, 5 << 24, list, 0, 0]);
        let copy = it.atom("XdndActionCopy");
        it.say("XdndPosition", [me, 0, 0, now, copy]);
        let names: String = files
            .iter()
            .map(|f| format!("file://{}\r\n", f.display()))
            .collect();
        let end = Instant::now() + Duration::from_secs(30);
        let ask = loop {
            assert!(Instant::now() < end, "it never asked for the names");
            match it.x.poll_for_event().expect("connected") {
                Some(Event::SelectionRequest(ask)) => break ask,
                Some(_) => {}
                None => sleep(Duration::from_millis(5)),
            }
        };
        let replace = PropMode::REPLACE;
        it.x.change_property8(replace, ask.requestor, ask.property, list, names.as_bytes())
            .expect("asked");
        let answer = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: ask.time,
            requestor: ask.requestor,
            selection,
            target: ask.target,
            property: ask.property,
        };
        let none = EventMask::NO_EVENT;
        it.x.send_event(false, ask.requestor, none, answer)
            .expect("asked");
        it.x.sync().expect("done");
        it
    }
    fn atom(&self, name: &str) -> u32 {
        use x11rb::protocol::xproto::ConnectionExt;
        let atom = self.x.intern_atom(false, name.as_bytes()).expect("asked");
        atom.reply().expect("an answer").atom
    }
    fn say(&self, what: &str, with: [u32; 5]) {
        use x11rb::protocol::xproto::{ClientMessageEvent, ConnectionExt, EventMask};
        use x11rb::wrapper::ConnectionExt as _;
        let event = ClientMessageEvent::new(32, self.window, self.atom(what), with);
        let none = EventMask::NO_EVENT;
        self.x
            .send_event(false, self.window, none, event)
            .expect("asked");
        self.x.sync().expect("done");
    }
    fn point_at(&self, (x, y): (f32, f32)) {
        let [window, x, y] = [self.window, x as u32, y as u32].map(|n| n.to_string());
        xdotool(&["mousemove", "--window", &window, &x, &y]);
    }
}

fn xdotool(args: &[&str]) -> String {
    let run = Command::new("xdotool")
        .args(args)
        .output()
        .expect("xdotool");
    assert!(run.status.success(), "{args:?}: {run:?}");
    String::from_utf8(run.stdout)
        .expect("text")
        .trim()
        .to_owned()
}

fn my_window() -> String {
    let me = std::process::id().to_string();
    xdotool(&["search", "--onlyvisible", "--pid", &me])
}

/// The real way of X11, to the device `id` on the map.
fn drag_files(home: &Path, id: &str) {
    let id: &str = Box::leak(id.to_owned().into_boxed_str());
    let files = ["one", "two", "three"].map(|name| home.join(name));
    files
        .iter()
        .for_each(|f| fs::write(f, "hello").expect("written"));
    let on = move |d: &Desk| d.app.upgrade().expect("a window").global::<Drag>().get_on() == id;
    let hangs = |d: &Desk| d.known().drag.is_some();
    // In pixels of the screen: the window is larger here than its numbers say.
    let (at, scale) = look(|d| {
        let app = d.app.upgrade().expect("a window");
        let find = i_slint_backend_testing::ElementHandle::find_by_element_id;
        let mut all = find(&app, "Grab::touch").map(|e| (e.absolute_position(), e.size()));
        // The first one is this computer.
        let (at, size) = all.nth(1).expect("it is on the map");
        let middle = (at.x + size.width / 2.0, at.y + size.height / 2.0);
        (middle, app.window().scale_factor())
    });
    assert_eq!(scale, 1.5);
    let at = (at.0 * scale, at.1 * scale);
    let corner = (4.0, 4.0);
    let sent = |d: &Desk, files: u64| {
        let of =
            |t: &&Value| t["files"] == files && t["state"] == "done" && t["direction"] == "out";
        let all = d.all["files"]["transfers"].as_array().cloned();
        all.unwrap_or_default().iter().filter(of).count()
    };

    // It comes, goes on, and comes back.
    let source = Source::holds(&files[..2], corner);
    until("they hang over it", move |d| hangs(d) && !on(d));
    source.point_at(at);
    until("they hang over a device", on);
    source.say("XdndLeave", [source.me, 0, 0, 0, 0]);
    until("they are gone", move |d| !hangs(d));
    xdotool(&["mouseup", "1"]);
    drop(source);

    // Let go over the device, and then the pointer goes on at once.
    let source = Source::holds(&files[..2], at);
    until("they hang over a device again", on);
    xdotool(&["mouseup", "1"]);
    sleep(4 * LOOK);
    source.point_at(corner);
    sleep(4 * LOOK);
    assert!(look(on), "where they were let go");
    source.say("XdndDrop", [source.me, 0, 0, 0, 0]);
    until("both are sent, together", move |d| {
        !hangs(d) && sent(d, 2) == 1
    });
    drop(source);

    // The next one takes only its own.
    let before = look(move |d| sent(d, 1));
    let source = Source::holds(&files[2..], at);
    until("one more hangs over it", on);
    source.say("XdndDrop", [source.me, 0, 0, 0, 0]);
    xdotool(&["mouseup", "1"]);
    until("one more is sent", move |d| sent(d, 1) == before + 1);
    drop(source);

    // The other program dies, so nobody says that it is over.
    let source = Source::holds(&files[..1], at);
    until("the last one hangs over it", on);
    drop(source);
    sleep(4 * LOOK);
    assert!(look(hangs), "a button is still held");
    xdotool(&["mouseup", "1"]);
    until("nothing hangs over it any more", move |d| !hangs(d));
    assert_eq!(look(move |d| sent(d, 1)), before + 1);
}

/// The one who asks, opened again.
#[test]
#[ignore = "started by two_computers"]
fn one_again() {
    window_that(|| {
        until("nothing is connected any more", |d| {
            d.away.is_none() && matches!(step(&d.open), Step::Looking | Step::Found(_))
        });
        wait_for("gone 3");

        // Whoever looks at another window does not look at the text.
        let window = my_window();
        let screen = xdotool(&["search", "--maxdepth", "0", ".*"]);
        xdotool(&["windowfocus", &window]);
        until("it has the keyboard", |d| {
            let app = d.app.upgrade().expect("a window");
            app.window().with_winit_window(|w| w.has_focus()) == Some(true)
        });
        in_window(|desk| desk.copied = Some(("text".into(), Instant::now())));
        xdotool(&["windowfocus", &screen]);
        until("the text is hidden", |d| d.copied.is_none());

        // A second start ends by itself.
        let again = |role| {
            let me = std::env::current_exe().expect("a path");
            window_for(&me, role).spawn().expect("it starts")
        };
        let mut second = again("by_hand::second");
        let end = Instant::now() + Duration::from_secs(30);
        while second.try_wait().expect("a child").is_none() {
            assert!(Instant::now() < end, "the second window stays");
            sleep(Duration::from_millis(50));
        }

        // A daemon that hangs: a window that starts then says so, and does not start another one.
        let pid = daemon_pid().to_string();
        let kill = |signal: &str| Command::new("kill").args([signal, &*pid]).status();
        assert!(kill("-STOP").expect("kill").success());
        let mut silent = again("real::silent");
        wait_for("it does not answer");
        assert!(kill("-CONT").expect("kill").success());
        assert!(silent.wait().expect("a child").success());

        // While the question is open, first the daemon ends, and then the window.
        let ask = || {
            press(Act::Add, "");
            press(Act::Look, "");
            until("found once more", |d| {
                matches!(step(&d.open), Step::Found(_))
            });
            press(Act::Connect, "");
            code()
        };
        tell("code 4", &ask());
        wait_for("seen 4");
        assert!(cli(&["stop"]));
        until("nothing goes on without it", |d| {
            d.open == Open::Map && d.known().bar.is_some_and(|bar| bar.press.of == "start")
        });
        // An update puts another file where this program was started from. No daemon tells anything now: the
        // window sees it when somebody turns to it.
        let me = std::env::current_exe().expect("a path");
        fs::remove_file(&me).expect("removed");
        fs::write(&me, "the new one").expect("written");
        xdotool(&["windowfocus", &window]);
        until("it has looked", |d| d.updated);
        in_window(|desk| desk.updated = false);
        press(Act::Resume, "start");
        until("it runs once more", |d| d.away.is_none());
        // And when it hears from the daemon.
        until("it says that it is the old one", |d| {
            d.known().bar.is_some_and(|bar| bar.text == w::UPDATED)
        });
        wait_for("gone 4");
        tell("code 5", &ask());
        wait_for("seen 5");
    });
}

/// The one who is asked. Its window shows the map.
#[test]
#[ignore = "started by two_computers"]
fn other() {
    window_that(|| {
        until("the daemon runs", |d| {
            d.away.is_none() && d.all["status"].is_object()
        });
        tell("other is there", "");

        assert_eq!(code(), wait_for("code 1"));
        press(Act::Same, "");
        until("what should work", |d| {
            matches!(step(&d.open), Step::What(_))
        });
        tell("yes 1", "");
        until("they said no there", |d| {
            matches!(step(&d.open), Step::Stopped(.., None))
        });
        tell("gone 1", "");

        assert_eq!(code(), wait_for("code 2"));
        tell("seen 2", "");
        until("the question is taken back", |d| {
            matches!(step(&d.open), Step::Stopped(.., None))
        });
        tell("gone 2", "");

        assert_eq!(code(), wait_for("code 3"));
        wait_for("waits 3");
        press(Act::Same, "");
        until("what should work", |d| {
            matches!(step(&d.open), Step::What(_))
        });
        wait_for("all 3");
        press(Act::All, "");
        until("try it", |d| matches!(step(&d.open), Step::Try(_)));
        assert_eq!(look(|d| d.it().map(|it| it.place)), Some(Place::Left));
        press(Act::Done, "");
        until("only this side shares the clipboard", |d| {
            d.choice("clipboard") == Some(Switch::Half)
        });
        let id = look(|d| d.it().map(|it| it.id)).expect("it is there");
        press(Act::Open, &id);
        press(Act::Send, "");
        until("no dialog for files here", |d| {
            d.bar.as_ref().is_some_and(|bar| bar.text == w::NO_CHOOSER)
        });
        press(Act::Map, "");
        tell("half", "");

        wait_for("send me");
        let home = std::env::home_dir().expect("the test sets it");
        let file = home.join("from b.txt");
        fs::write(&file, "hello").expect("written");
        assert!(cli(&["send", &id, &file.display().to_string()]));
        wait_for("send me a folder");
        let folder = home.join("from b");
        fs::create_dir(&folder).expect("created");
        fs::write(folder.join("x"), "hello").expect("written");
        assert!(cli(&["send", &id, &folder.display().to_string()]));

        is_seen(&id);
        wait_for("forgot 3");
        until("forgotten over there", |d| {
            d.all["devices"].is_object() && d.it().is_none()
        });
        tell("gone 3", "");
        assert_eq!(code(), wait_for("code 4"));
        tell("seen 4", "");
        until("the daemon there has ended", |d| {
            matches!(step(&d.open), Step::Stopped(.., None))
        });
        tell("gone 4", "");
        assert_eq!(code(), wait_for("code 5"));
        tell("seen 5", "");
        until("closing the window was a no", |d| {
            matches!(step(&d.open), Step::Stopped(.., None))
        });

        press(Act::Settings, "");
        press(Act::Quit, "");
        let end = Instant::now() + Duration::from_secs(30);
        while !CLOSED.load(Relaxed) {
            assert!(Instant::now() < end, "\"Quit\" does not close the window");
            sleep(Duration::from_millis(20));
        }
    });
}

#[test]
#[ignore = "started by one"]
fn silent() {
    window_that(|| {
        until("a window without an answer", |d| {
            let shown = d.app.upgrade().is_some_and(|app| app.window().is_visible());
            let bar = view(&d.known(), &d.shown()).bar.text;
            shown && bar.starts_with(w::SILENT)
        });
        tell("it does not answer", "");
    });
}

/// The desktop: its dialog chooses what stands in the file `choose`.
struct Portal(std::path::PathBuf);

#[zbus::interface(name = "org.freedesktop.portal.FileChooser")]
impl Portal {
    async fn open_file(
        &self,
        _parent: String,
        title: String,
        options: HashMap<String, zbus::zvariant::OwnedValue>,
        #[zbus(header)] call: zbus::message::Header<'_>,
        #[zbus(connection)] bus: &zbus::Connection,
    ) -> zbus::zvariant::OwnedObjectPath {
        let folder = bool::try_from(&options["directory"]).expect("a bool");
        assert_eq!(bool::try_from(&options["multiple"]), Ok(!folder));
        let chosen = fs::read_to_string(&self.0).expect("it was written before");
        // The folder that is sent, or the one for what comes in.
        let title_of = |folder| match folder {
            true if chosen.contains("Photos") => w::SEND_FOLDER,
            true => w::RECEIVED,
            false => w::SEND,
        };
        assert_eq!(title, title_of(folder));
        let uri = |path: &str| format!("file://{}", path.replace(' ', "%20"));
        let uris: Vec<_> = chosen.lines().map(uri).collect();
        let how = u32::from(uris.is_empty());
        answer(&call, bus, HashMap::from([("uris", uris.into())]), how).await
    }
}

/// The same desktop: it writes down what it was to show.
struct Folders(std::path::PathBuf);

#[zbus::interface(name = "org.freedesktop.portal.OpenURI")]
impl Folders {
    async fn open_directory(
        &self,
        _parent: String,
        file: zbus::zvariant::OwnedFd,
        _options: HashMap<String, zbus::zvariant::OwnedValue>,
        #[zbus(header)] call: zbus::message::Header<'_>,
        #[zbus(connection)] bus: &zbus::Connection,
    ) -> zbus::zvariant::OwnedObjectPath {
        self.show("shown", file, &call, bus).await
    }

    async fn open_file(
        &self,
        _parent: String,
        file: zbus::zvariant::OwnedFd,
        _options: HashMap<String, zbus::zvariant::OwnedValue>,
        #[zbus(header)] call: zbus::message::Header<'_>,
        #[zbus(connection)] bus: &zbus::Connection,
    ) -> zbus::zvariant::OwnedObjectPath {
        self.show("inside", file, &call, bus).await
    }
}

impl Folders {
    async fn show(
        &self,
        what: &str,
        file: zbus::zvariant::OwnedFd,
        call: &zbus::message::Header<'_>,
        bus: &zbus::Connection,
    ) -> zbus::zvariant::OwnedObjectPath {
        use std::os::fd::AsRawFd;
        let file = fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).expect("a file");
        let shows = !self.0.join("shows nothing").exists();
        if shows {
            fs::write(self.0.join(what), file.to_string_lossy().as_bytes()).expect("written");
        }
        let nothing = HashMap::<&str, zbus::zvariant::Value>::new();
        answer(call, bus, nothing, if shows { 0 } else { 2 }).await
    }
}

static STRANGER: std::sync::OnceLock<zbus::Connection> = std::sync::OnceLock::new();

/// What the user did, as a signal.
async fn answer(
    call: &zbus::message::Header<'_>,
    bus: &zbus::Connection,
    what: HashMap<&str, zbus::zvariant::Value<'_>>,
    how: u32,
) -> zbus::zvariant::OwnedObjectPath {
    let sender = call.sender().expect("a name");
    let sender = sender.trim_start_matches(':').replace('.', "_");
    let request = format!("/org/freedesktop/portal/desktop/request/{sender}/deskweave");
    let (interface, none) = ("org.freedesktop.portal.Request", None::<&str>);
    // First another program answers. It counts for nothing.
    let stranger = STRANGER.get().expect("connected before");
    let uris = zbus::zvariant::Value::from(vec!["file:///etc/passwd"]);
    let wrong = (0u32, HashMap::from([("uris", uris)]));
    let told = stranger.emit_signal(
        call.sender().cloned(),
        &*request,
        interface,
        "Response",
        &wrong,
    );
    told.await.expect("told");
    // When the bus answers this, it has passed on the signal.
    let dbus = "org.freedesktop.DBus";
    let after = stranger.call_method(
        Some(dbus),
        "/org/freedesktop/DBus",
        Some(dbus),
        "GetId",
        &(),
    );
    after.await.expect("an answer");
    let answer = (how, what);
    let told = bus.emit_signal(none, &*request, interface, "Response", &answer);
    told.await.expect("told");
    request.try_into().expect("a path")
}

/// Ends with the test, however it ends.
#[test]
fn two_computers() {
    let Some(daemon) = std::env::var_os("DESKWEAVED") else {
        assert!(std::env::var_os("CI").is_none(), "DESKWEAVED is not set");
        return println!("skipped: DESKWEAVED is not set");
    };
    let folder = std::env::temp_dir().join(format!("deskweave-ui-{}", std::process::id()));
    fs::create_dir_all(folder.join("meet")).expect("a folder");
    let mut bus = Command::new("dbus-daemon");
    bus.args(["--session", "--print-address", "--nofork"])
        .stdout(std::process::Stdio::piped());
    let mut bus = Program(bus.spawn().expect("dbus-daemon"));
    let mut address = String::new();
    let said = bus.0.stdout.take().expect("piped");
    std::io::BufRead::read_line(&mut std::io::BufReader::new(said), &mut address).expect("read");
    let stranger = zbus::connection::Builder::address(address.trim()).expect("an address");
    let stranger = zbus::block_on(stranger.build()).expect("connected");
    STRANGER.set(stranger).expect("only once");
    let portal = Portal(folder.join("meet/choose"));
    let folders = Folders(folder.join("meet"));
    let portal = zbus::connection::Builder::address(address.trim())
        .and_then(|b| b.name("org.freedesktop.portal.Desktop"))
        .and_then(|b| b.serve_at("/org/freedesktop/portal/desktop", portal))
        .and_then(|b| b.serve_at("/org/freedesktop/portal/desktop", folders));
    let _portal = zbus::block_on(portal.expect("right names").build()).expect("a portal");
    let mut screens = Vec::new();
    for (me, display) in [("a", ":91"), ("b", ":92")] {
        let mut screen = Command::new("Xvfb");
        screen.args([display, "-screen", "0", "1700x1000x24"]);
        screens.push(Program(screen.spawn().expect("Xvfb")));
        let home = folder.join(me);
        fs::create_dir_all(home.join("run")).expect("a folder");
        // The window starts the daemon that lies beside it.
        fs::copy(&daemon, home.join("deskweaved")).expect("copied");
        fs::write(home.join("media"), MEDIA).expect("written");
        let runs = std::os::unix::fs::PermissionsExt::from_mode(0o700);
        fs::set_permissions(home.join("media"), runs).expect("a program");
        fs::copy(
            std::env::current_exe().expect("a path"),
            home.join("window"),
        )
        .expect("copied");
        let socket = Path::new("/tmp/.X11-unix").join(display.replace(':', "X"));
        let end = Instant::now() + Duration::from_secs(30);
        while std::os::unix::net::UnixStream::connect(&socket).is_err() {
            assert!(Instant::now() < end, "no display");
            sleep(Duration::from_millis(50));
        }
    }
    let start = |me: &str, role: &str| {
        let home = folder.join(me);
        let (display, scale, port, theirs, bus) = match me {
            "a" => (":91", "1.5", "17161", "17162", address.trim()),
            _ => (":92", "1", "17162", "17161", "unix:path=/none"),
        };
        let mut window = window_for(&home.join("window"), role);
        on_port(&mut window, port, theirs)
            .env_remove("WAYLAND_DISPLAY")
            // Each its own files, and never those of whoever runs the test.
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_DATA_HOME")
            .env_remove("DESKWEAVE_CONFIG_DIR")
            .env_remove("DESKWEAVE_DATA_DIR")
            .env_remove("DESKWEAVE_RUNTIME_DIR")
            .env("DISPLAY", display)
            .env("WINIT_X11_SCALE_FACTOR", scale)
            .env("HOME", &home)
            .env("XDG_RUNTIME_DIR", home.join("run"))
            .env("DESKWEAVE_MEDIA_PROGRAM", home.join("media"))
            .env("MEET", folder.join("meet"))
            .env("DBUS_SESSION_BUS_ADDRESS", bus);
        window.spawn().expect("a window")
    };
    let (mut one, mut other) = (start("a", "real::one"), start("b", "real::other"));
    let one = one.wait();
    let ended = [one, start("a", "real::one_again").wait(), other.wait()];

    // The windows are gone. The daemon of the one that was closed lives on, the other one was quit.
    for (me, daemon) in [("a", &["deskweaved"][..]), ("b", &[])] {
        let home = folder.join(me);
        let exe = |entry: fs::DirEntry| fs::read_link(entry.path().join("exe")).ok();
        let left = || -> Vec<_> {
            let processes = fs::read_dir("/proc").expect("proc").flatten();
            let ours = processes.filter_map(exe);
            ours.filter(|exe| exe.starts_with(&home)).collect()
        };
        let daemon: Vec<_> = daemon.iter().map(|name| home.join(name)).collect();
        // The window closes when its daemon lets go of it. That one needs a moment more until it is gone.
        let end = Instant::now() + Duration::from_secs(10);
        while left() != daemon && Instant::now() < end {
            sleep(Duration::from_millis(20));
        }
        let left = left();
        let socket = home.join("run/deskweave/ctl.sock");
        let stopped = std::os::unix::net::UnixStream::connect(socket).map(|mut socket| {
            std::io::Write::write_all(&mut socket, b"{\"id\":1,\"cmd\":\"shutdown\"}\n")
        });
        assert_eq!(
            stopped.is_ok(),
            !daemon.is_empty(),
            "{me}: its daemon answers"
        );
        assert_eq!(left, daemon);
    }
    let is_fine =
        |end: &std::io::Result<std::process::ExitStatus>| matches!(end, Ok(end) if end.success());
    assert!(ended.iter().all(is_fine), "{ended:?}");
    fs::remove_dir_all(folder).expect("removed");
}
