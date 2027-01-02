// SPDX-License-Identifier: GPL-3.0-only
//! Two windows and two daemons, each pair with a folder and a display of its own. The windows are
//! the ones of `main`; the test presses what a hand would press and waits for what an eye would see.
//!
//! It needs `Xvfb`, and the daemon and the program for the picture that were built before, with the screens and in a debug
//! build, because only that daemon takes the program that it is told:
//! `cargo build -p deskweave -p deskweave-media --features deskweave/screen --profile drawn`, then
//! `DESKWEAVED=target/drawn/deskweaved`.
use super::*;
use crate::by_hand::*;
use crate::dropping::LOOK;
use deskweave_ui::{Drag, Frame};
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
    view(&d.known(), &d.open).sight.title.to_string()
}

/// The same at the end that looks: there it stands on the page of the other one.
fn says(d: &Desk) -> deskweave_ui::state::Problem {
    view(&d.known(), &d.open).right.said.sight
}

fn asked(d: &Desk) -> deskweave_ui::state::Question {
    view(&d.known(), &d.open).question
}

/// The other one says yes, and its daemon ends while this one looks. This window is dark.
fn looks(home: &Path) {
    press(Act::Choice, "screen-show on");
    tell("may look", "");
    until("its screen can be asked for", |d| {
        view(&d.known(), &d.open).right.said.see.of == "ask"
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

fn answers_once() {
    until("the question, and its half second counts", |d| {
        !asked(d).title.is_empty() && matches!(d.question, Some((.., Some(_))))
    });
    sleep(SEEN);
    let once = look(|d| asked(d).presses.remove(0).of);
    assert!(once.starts_with("once "), "{once}");
    press(Act::Sight, &once);
    until("the sign", |d| {
        sign(d).ends_with("sees this screen") && asked(d).title.is_empty()
    });
}

/// Somebody looks at this screen, and no icon says it here: the window does.
fn is_seen(id: &str) {
    wait_for("may look");
    press(Act::Open, id);
    press(Act::Choice, "screen-look on");
    answers_once();
    wait_for("looks");
    // Neither the button nor the desktop closes it without a word.
    for how in ["the button", "Alt+F4"] {
        if how == "the button" {
            press(Act::Close, "");
        } else {
            let _ = slint::invoke_from_event_loop(|| {
                let app = DESK.with_borrow(|desk| desk.as_ref()?.app.upgrade());
                let close = slint::platform::WindowEvent::CloseRequested;
                let app = app.expect("a window");
                // Twice at once: the second one comes before anybody has read the question.
                app.window().dispatch_event(close.clone());
                app.window().dispatch_event(close);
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

fn stop_it() {
    let stop = look(|d| view(&d.known(), &d.open).right.said.stop.of.to_string());
    assert!(!stop.is_empty());
    press(Act::Stop, &stop);
}

/// Its page is open. The service of the other one ends in the middle, once while files go there, and once while they come.
fn breaks(home: &Path) {
    let lines = |d: &Desk| {
        d.known()
            .early
            .pop()
            .map_or_else(Default::default, |it| it.lines)
    };
    let send = |names: &[&str]| {
        let all = names.iter().map(|n| home.join(n).display().to_string());
        tell("choose", &all.collect::<Vec<_>>().join("\n"));
        press(Act::Send, "");
    };
    let moving = |d: &Desk| {
        let all = answers::list(&d.all["files"]["transfers"]);
        all.filter(|t| answers::moves(t)).count()
    };
    send(&["a b.txt", "big.bin"]);
    until("one of two is there", second_moves);
    send(&["a b.txt"]);
    until("the next one stands behind it", move |d| moving(d) == 2);
    tell("die", "");
    until("both wait", move |d| {
        lines(d) == [w::DISCONNECTED.into(), w::waiting("", 2, 0)]
    });
    stop_it();
    until("both are stopped", move |d| {
        moving(d) == 0 && lines(d)[0] == w::STOPPED
    });
    tell("live", "");
    until("it is back", |d| d.it().is_some_and(|it| it.here));
    until("nothing more is said", |d| d.known().early.is_empty());
    let states = |d: &Desk| {
        let all = answers::list(&d.all["files"]["transfers"]);
        all.take(2)
            .map(|t| answers::text(&t["state"]))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        look(states),
        ["cancelled", "cancelled"],
        "none had its turn"
    );
    // That service has forgotten what it was sending.
    tell("send and die", "");
    let one_of_two = || w::so_far(1, 2, true);
    until("one of two came", move |d| {
        lines(d) == [w::DISCONNECTED.into(), one_of_two()]
    });
    tell("live again", "");
    until("the other one may come", move |d| {
        lines(d) == [String::new(), w::may_come(1)]
    });
    until("it does not come", move |d| {
        lines(d) == [w::NOT_FINISHED.into(), one_of_two()]
    });
}
fn second_moves(d: &Desk) -> bool {
    let newest = &d.all["files"]["transfers"][0];
    newest["state"] == "running" && newest["filesDone"] == 1
}

/// The other side of that.
fn dies(home: &Path, id: &str) {
    let die = || {
        let pid = daemon_pid().to_string();
        let end = Command::new("kill").args(["-KILL", &*pid]).status();
        assert!(end.expect("kill").success());
        until("its service has died", |d| d.away.is_some());
    };
    let live = || {
        press(Act::Resume, "start");
        until("it is there again", |d| d.it().is_some_and(|it| it.here));
    };
    wait_for("die");
    die();
    wait_for("live");
    live();
    wait_for("send and die");
    let big = fs::File::create(home.join("big.bin")).expect("created");
    big.set_len(1 << 30).expect("it is only a number");
    let files = ["from b.txt", "big.bin"].map(|name| home.join(name).display().to_string());
    let id = id.to_owned();
    // It waits for the end, and there is none.
    std::thread::spawn(move || cli(&["send", &id, &files[0], &files[1]]));
    until("the second one goes", second_moves);
    die();
    wait_for("live again");
    live();
}

/// The computer with the greater ID shows a number, whichever of the two it is. The first try is a wrong one.
fn number(which: &str) {
    until("a number", |d| step(d) == Some(Step::Code));
    let [first, second] = ["wrong", "right"].map(|it| format!("{which} {it}"));
    if let Some(number) = look(shows) {
        tell(&first, &number);
        until("a wrong one, and another number", |d| {
            d.all["devices"]["number"]["wrong"] == 1 && shows(d).is_some()
        });
        tell(&second, &look(shows).expect("a number"));
    } else {
        let number: u16 = wait_for(&first).parse().expect("a number");
        types(&format!("{:04}", (number + 1) % 10_000));
        until("it was wrong", |d| page(d).title == w::walk::ANOTHER_NUMBER);
        assert!(look(|d| d.it().is_none()), "nothing is paired");
        types(&wait_for(&second));
    }
}

/// Three wrong ones, then a new number, and that is the right one.
fn three_wrong(me: &str) {
    let has_page = |d: &Desk| step(d) == Some(Step::Code) && (shows(d).is_some() || page(d).places);
    until("a number", has_page);
    if look(shows).is_some() {
        println!("{me} shows it, so it has the greater ID");
        for i in 1..=3 {
            tell(&format!("wrong {i}"), &look(shows).expect("a number"));
            until("a wrong one", move |d| {
                d.all["devices"]["number"]["wrong"] == i
            });
        }
        assert!(look(
            |d| page(d).title == w::walk::THREE_WRONG && page(d).number.is_empty()
        ));
        go("new");
        until("a new number", |d| shows(d).is_some());
        tell("a new one", &look(shows).expect("a number"));
    } else {
        for i in 1..=3 {
            let number: u16 = wait_for(&format!("wrong {i}")).parse().expect("a number");
            types(&format!("{:04}", (number + 1) % 10_000));
            until("it was wrong", move |d| {
                page(d).title
                    == if i < 3 {
                        w::walk::ANOTHER_NUMBER
                    } else {
                        w::walk::TOO_MANY
                    }
            });
        }
        let number = wait_for("a new one");
        until("it can be typed", |d| page(d).places);
        types(&number);
    }
}

fn asks_here(d: &Desk) -> bool {
    d.known().walk.asks_here
}

fn ended(d: &Desk) -> String {
    let mut all = entries(&d.all);
    let ended = all.find_map(|it| it["setup"]["ended"].as_str());
    ended.unwrap_or_default().to_owned()
}

/// Whoever is asked goes on, and "Done" is pressed as soon as it is there.
fn finish() {
    let end = Instant::now() + Duration::from_secs(30);
    while look(|d| step(d).is_some()) {
        assert!(
            Instant::now() < end,
            "it stays at: {}",
            look(Desk::view_text)
        );
        let next = look(|d| {
            let page = page(d);
            let has = |of: &str| page.presses.iter().any(|press| press.of == of);
            let can = !page.waits && d.turned.elapsed() >= SEEN && d.pending == 0;
            let next = ["done", "share", "later", "change"]
                .into_iter()
                .find(|of| has(of));
            next.filter(|_| can)
        });
        if let Some(next) = next {
            println!("{next}");
            press(Act::Walk, next);
        }
        sleep(Duration::from_millis(50));
    }
}

/// Files are on at both, or at none.
fn the_same(time: &str, [me, other]: [&str; 2]) {
    until("both know it", |d| {
        let is_known = matches!(d.choice("files"), Some(Switch::On | Switch::Off));
        d.pending == 0 && is_known && d.it().is_some_and(|it| it.here)
    });
    let mine = look(|d| format!("{:?}", d.choice("files")));
    tell(&format!("files {time} {me}"), &mine);
    let theirs = wait_for(&format!("files {time} {other}"));
    println!("files: {mine} {theirs}");
    assert_eq!(mine, theirs, "{time}");
}

/// Off and on again: the files still go only to the other one.
fn one_way() {
    let right = |d: &Desk, half: &str| {
        let it = entries(&d.all).next().expect("it is there");
        it["features"][half].as_str().map(str::to_owned)
    };
    let is_one_way = move |d: &Desk| {
        let rights = ["files-send", "files-receive"].map(|half| right(d, half));
        rights == ["on", "off"].map(|state| Some(state.to_owned()))
            && d.it()
                .is_some_and(|it| it.here && it.way("files") == deskweave_ui::walk::Way::To)
    };
    until("one way", is_one_way);
    press(Act::Choice, "files off");
    until("off", |d| d.choice("files") == Some(Switch::Off));
    until("connected again", |d| {
        d.busy.is_empty() && entries(&d.all).any(|it| it["theyAllow"].is_array())
    });
    press(Act::Choice, "files on");
    until("one way as before", is_one_way);
}

/// The one who asks.
#[test]
#[ignore = "started by two_computers"]
fn one() {
    window_that(|| {
        until("the daemon runs, and the window started it", |d| {
            d.away.is_none() && d.all["status"].is_object()
        });
        until("dark as its desktop", is_dark);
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
        go("nothing");
        go("address");
        go("call 127.0.0.9:9");
        until("no answer there", |d| {
            page(d).field.as_deref() == Some("127.0.0.9:9") && step(d) == Some(Step::Address)
        });
        tell("alone", "");

        number("first");
        until("what to share", |d| step(d) == Some(Step::Share));
        let is_mine = |d: &Desk| d.known().walk.asks_here;
        // Whoever typed it is asked first.
        if !look(is_mine) {
            go("take");
        }
        until("it is asked here", is_mine);
        assert!(
            look(|d| d.known().walk.on.is_empty()),
            "nothing is on before"
        );
        tell("asked here", "");
        wait_for("nothing is on");
        go("all");
        go("share");
        go("side 1");
        go("side");
        until("the mouse can be tried", |d| step(d) == Some(Step::Go));
        assert_eq!(look(|d| d.it().map(|it| it.place)), Some(Place::Right));
        tell("the mouse", "");
        wait_for("the other place");
        go("later");
        go("done");
        until("the map", |d| d.open == Open::Map && d.pending == 0);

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
        let files = |d: &Desk| view(&d.known(), &d.open).right.files;
        choose(&["a b.txt", "big.bin"]);
        press(Act::Send, "");
        until("the second file moves", move |d| {
            let files = files(d);
            files.len() == 2
                && files[0].part == 1.0
                && files[1].part > 0.0
                && files[1].size == "1.1 GB"
        });
        until("light since the desktop is", |d| !is_dark(d));
        stop_it();
        let rest = move |d: &Desk| {
            let part = view(&d.known(), &d.open).right;
            part.said.running == w::so_far(1, 2, true) && part.files.len() == 1
        };
        // Whoever stops it gets no button, and after a moment nothing more is said.
        until("it was stopped", move |d| {
            rest(d) && view(&d.known(), &d.open).right.said.stop.text.is_empty()
        });
        until("that goes by itself", move |d| files(d).is_empty());
        choose(&["a b.txt"]);
        press(Act::Send, "");
        until("it arrived", move |d| {
            let part = view(&d.known(), &d.open).right;
            part.said.running == w::arrived(1, 0, true) && files(d).is_empty()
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
            let part = view(&d.known(), &d.open).right;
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
        breaks(&home);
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
        looks_in_earnest(&home);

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

/// The real program for the picture takes the place of the made-up one.
fn real_media(home: &Path) {
    let program = std::env::var_os("DESKWEAVED").expect("set");
    let real = Path::new(&program).with_file_name("deskweave-media");
    fs::remove_file(home.join("media")).expect("it was there");
    fs::copy(real, home.join("media")).expect("it is built, too");
}

const VIOLET: u32 = 0x80_00_ff;

/// So many dots of this display are violet.
fn violet() -> usize {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ConnectionExt, ImageFormat};
    let (x, screen) = x11rb::connect(None).expect("the display");
    let screen = &x.setup().roots[screen];
    let (wide, high) = (screen.width_in_pixels, screen.height_in_pixels);
    let all = x.get_image(ImageFormat::Z_PIXMAP, screen.root, 0, 0, wide, high, !0);
    let all = all.expect("asked").reply().expect("the dots").data;
    let dots = all.as_chunks::<4>().0.iter();
    dots.filter(|dot| u32::from_le_bytes(**dot) & 0xff_ff_ff == VIOLET)
        .count()
}

fn shows_violet(is: bool) {
    let end = Instant::now() + Duration::from_secs(30);
    // Smaller than there, as the view makes all of it fit.
    while (violet() > 3000) != is {
        assert!(
            Instant::now() < end,
            "{} violet dots, wanted: {is}",
            violet()
        );
        sleep(Duration::from_millis(50));
    }
}

/// Everything is real now, and what the other screen shows is on this one. First this one closes it, then the other one stops it.
fn looks_in_earnest(home: &Path) {
    real_media(home);
    // Its daemon was away, and this one here may not have noticed that yet.
    wait_for("it can be seen");
    shows_violet(false);
    for round in ["close", "stop"] {
        until("it can be asked for again", |d| {
            view(&d.known(), &d.open).right.said.see.of == "ask"
        });
        press(Act::Sight, "ask");
        until("it is asked", |d| d.all["screen"]["now"].is_object());
        assert!(look(|d| asked(d).title.is_empty()), "only the other one");
        until("its picture is here", |d| {
            let whom = d.it().map(|it| w::looks_at(&it.name));
            d.all["screen"]["now"]["stage"] == "on"
                && whom.is_some_and(|whom| says(d).title == whom)
        });
        shows_violet(true);
        if round == "close" {
            let close = look(|d| says(d).press.of);
            assert!(close.starts_with("close "), "{close}");
            press(Act::Sight, &close);
        } else {
            tell("sees it", "");
            until("it says who has stopped it", |d| {
                let title = view(&d.known(), &d.open).right.said.problem.title;
                d.it()
                    .is_some_and(|it| title.ends_with("stopped it") && title.contains(&*it.name))
            });
        }
        until("it is over", |d| d.all["screen"]["now"].is_null());
        shows_violet(false);
    }
    tell("saw it", "");
}

fn is_seen_in_earnest(home: &Path) {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ConnectionExt, CreateWindowAux, WindowClass};
    real_media(home);
    let (x, screen) = x11rb::connect(None).expect("the display");
    let (me, root) = (
        x.generate_id().expect("an id"),
        x.setup().roots[screen].root,
    );
    let look = CreateWindowAux::new()
        .background_pixel(VIOLET)
        .override_redirect(1);
    let kind = WindowClass::INPUT_OUTPUT;
    x.create_window(0, me, root, 1400, 700, 300, 300, 0, kind, 0, &look)
        .expect("asked");
    x.map_window(me).expect("asked");
    x.flush().expect("sent");
    shows_violet(true);
    tell("it can be seen", "");
    for round in ["close", "stop"] {
        answers_once();
        if round == "stop" {
            wait_for("sees it");
            let stop = crate::by_hand::look(|d| view(&d.known(), &d.open).sight.press.of);
            assert!(stop.starts_with("stop "), "{stop}");
            press(Act::Sight, &stop);
        }
        // The next question may be there already.
        until("nobody sees it any more", |d| {
            d.all["screen"]["now"]["stage"] != "on" && sign(d).is_empty()
        });
    }
    wait_for("saw it");
    // Whoever may not look into this program still sees whose child it is.
    let films = |entry: fs::DirEntry| {
        let stat = fs::read_to_string(entry.path().join("stat")).unwrap_or_default();
        let rest = stat.split_once(" (media) ").map(|(_, rest)| rest);
        rest.is_some_and(|rest| rest.split(' ').nth(1) == Some(&daemon_pid().to_string()))
    };
    let end = Instant::now() + Duration::from_secs(10);
    while fs::read_dir("/proc").expect("proc").flatten().any(films) {
        assert!(Instant::now() < end, "the program for the picture stays");
        sleep(Duration::from_millis(50));
    }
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
    let run = Command::new("timeout")
        .args(["30", "xdotool"])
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
    // The display may show it a moment later than the app.
    xdotool(&["search", "--sync", "--onlyvisible", "--pid", &me])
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

/// The three buttons of the app itself. No program here moves windows, so this test answers as one would.
fn puts_it_away(window: &str, screen: &str) {
    use x11rb::protocol::{Event, xproto::*};
    use x11rb::{connection::Connection, wrapper::ConnectionExt as _};
    let (x, nr) = x11rb::connect(None).expect("the display");
    let root = x.setup().roots[nr].root;
    let hears = ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_NOTIFY);
    x.change_window_attributes(root, &hears).expect("asked");
    x.sync().expect("done");
    let atom = |name: &str| {
        let atom = x.intern_atom(false, name.as_bytes()).expect("asked");
        atom.reply().expect("an answer").atom
    };
    let me: u32 = window.parse().expect("a number");
    let can_be_pressed = || {
        until("the page can be pressed", |d| {
            let app = d.app.upgrade().expect("a window");
            !app.global::<deskweave_ui::Do>().invoke_waits(true)
        });
    };
    can_be_pressed();
    // Presses it with the mouse, and gives back what the app asks for then.
    let press = |which: usize, asks: &str| {
        let at = look(move |d| {
            let app = d.app.upgrade().expect("a window");
            let find = i_slint_backend_testing::ElementHandle::find_by_element_id;
            let own = find(&app, "Captions::own").nth(which).expect("a button");
            let (at, size) = (own.absolute_position(), own.size());
            let middle = [at.x + size.width / 2.0, at.y + size.height / 2.0];
            middle.map(|n| ((n * app.window().scale_factor()) as u32).to_string())
        });
        xdotool(&[
            "mousemove",
            "--window",
            window,
            &at[0],
            &at[1],
            "click",
            "1",
        ]);
        let asks = atom(asks);
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            assert!(Instant::now() < end, "the app does not ask for it");
            match x.poll_for_event().expect("connected") {
                Some(Event::ClientMessage(it)) if it.window == me && it.type_ == asks => {
                    return it.data.as_data32();
                }
                Some(_) => {}
                None => sleep(Duration::from_millis(5)),
            }
        }
    };
    let (state, all) = (atom("_NET_WM_STATE"), AtomEnum::ATOM);
    let both = ["VERT", "HORZ"].map(|way| atom(&format!("_NET_WM_STATE_MAXIMIZED_{way}")));
    let size = x.get_geometry(me).expect("asked").reply().expect("a size");
    let small = (u32::from(size.width), u32::from(size.height));
    for (is, now, (width, height)) in [(true, &both[..], (1700, 1000)), (false, &[], small)] {
        let asked = press(1, "_NET_WM_STATE");
        assert_eq!(asked[0], u32::from(is), "1 is to add, 0 to take away");
        assert!(both.iter().all(|way| asked[1..3].contains(way)));
        x.change_property32(PropMode::REPLACE, me, state, all, now)
            .expect("asked");
        let size = ConfigureWindowAux::new().width(width).height(height);
        x.configure_window(me, &size).expect("asked");
        x.sync().expect("done");
        until("the button knows it", move |d| {
            let app = d.app.upgrade().expect("a window");
            app.global::<deskweave_ui::Frame>().get_maximized() == is
        });
    }
    // The portal has said what GNOME wants. This is another desktop.
    until("all three buttons, and a double click as ever", |d| {
        assert_eq!(d.twice, Act::Maximize);
        shape(d) == frame::THREE
    });
    assert_eq!(press(0, "WM_CHANGE_STATE")[0], 3, "3 is an icon");
    until("it is remembered", |d| d.minimized);
    xdotool(&["windowfocus", window]);
    until("somebody looks at it again", |d| !d.minimized);
    // Nothing here puts it away, and it keeps the keyboard. A question must be able to have its answer.
    can_be_pressed();
    press(0, "WM_CHANGE_STATE");
    until("it is remembered again", |d| d.minimized);
    in_window(|desk| desk.hear(News::Front));
    until("it is there", |d| !d.minimized);
    xdotool(&["windowfocus", screen]);
}

/// The one who asks, opened again.
#[test]
#[ignore = "started by two_computers"]
fn one_again() {
    window_that(|| {
        until("nothing is connected any more", |d| {
            d.away.is_none() && matches!(step(d), Some(Step::Open | Step::Code))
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
        puts_it_away(&window, &screen);

        // The desktop changes the buttons of the app again and again. The last one counts, and they rest then.
        let (before, draws) = look(|d| (shape(d), d.draws));
        for layout in [":close", "close:"].repeat(500) {
            looks::tell_line(|line| line.shape = Some(frame::gnome(layout)));
        }
        until("the last one counts, and it rests", |d| {
            let app = d.app.upgrade().expect("a window");
            shape(d) == frame::gnome("close:") && app.global::<Do>().invoke_waits(true)
        });
        let more = look(|d| d.draws) - draws;
        assert!(more < 100, "it drew {more} times");
        looks::tell_line(|line| line.shape = Some(before));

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
        // On GNOME.
        let mut silent = window_for(&std::env::current_exe().expect("a path"), "real::silent")
            .env("XDG_CURRENT_DESKTOP", "ubuntu:GNOME")
            .spawn()
            .expect("it starts");
        wait_for("it does not answer");
        assert!(kill("-CONT").expect("kill").success());
        assert!(silent.wait().expect("a child").success());

        // With the number on both screens, first the daemon ends, and then the window.
        until("the number once more", |d| step(d) == Some(Step::Code));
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
        press(Act::Add, "");
        // Connected, disconnected and connected once more, and no app or service starts anew.
        for time in ["second", "third", "fourth"] {
            if time == "fourth" {
                until("it is there", |d| step(d) == Some(Step::Code));
                go("aside");
                wait_for("put aside");
                until("it is open", |d| step(d) == Some(Step::Open));
                sleep(Duration::from_secs(2));
                assert!(look(|d| step(d) == Some(Step::Open)));
                // It was a mistake: one press brings it back, and so does its address.
                for how in ["button", "address"] {
                    if how == "button" {
                        until("it is left out", |d| page(d).text == w::walk::LEFT_ONE);
                        go(look(|d| page(d).presses[0].of.to_string()).leak());
                    } else {
                        go("nothing");
                        go("address");
                        go(look(|d| {
                            let it = entries(&d.all).find(|it| it["connected"] == true);
                            let at = answers::text(&it.expect("it is linked")["address"]);
                            let (ip, _) = at.rsplit_once(':').expect("an address");
                            format!("call {ip}")
                        })
                        .leak());
                    }
                    until("it is back", |d| step(d) == Some(Step::Code));
                    tell(&format!("back by {how}"), "");
                    wait_for(&format!("seen by {how}"));
                    go("aside");
                    until("it is open again", |d| step(d) == Some(Step::Open));
                }
                // The page opens anew: only then it begins again.
                press(Act::Map, "");
                tell("a while", "");
                wait_for("still aside");
                press(Act::Add, "");
                three_wrong("a");
            } else {
                number(time);
            }
            until("what to share", |d| step(d) == Some(Step::Share));
            if !look(asks_here) {
                go("take");
            }
            until("it is asked here", asks_here);
            go("thing files");
            if time == "third" {
                press(Act::Walk, "way 2");
            }
            tell(&format!("asked {time}"), "");
            wait_for(&format!("ready {time}"));
            match time {
                // "Go on" here and "Choose here" there at the same moment.
                "second" => {
                    tell("now second", "");
                    press(Act::Walk, "share");
                    finish();
                }
                // The other one is done, and here nothing was pressed yet.
                _ if time == "third" => {
                    press(Act::Walk, "share");
                    tell("now third", "");
                    wait_for("files third b");
                    until("it is done", |d| {
                        step(d) == Some(Step::Back) && ended(d) == "done"
                    });
                    go("done");
                }
                // The connection is lost in the middle.
                _ => {
                    tell("now fourth", "");
                    until("it does not answer", |d| step(d) == Some(Step::Unheard));
                    tell("unheard", "");
                    // It may ask for a moment, until the other one says that it knows nothing of this any more.
                    until("it goes on by itself", |d| {
                        step(d) != Some(Step::Unheard)
                            && (step(d) != Some(Step::Share) || can_go("share")(d))
                    });
                    if look(|d| step(d) == Some(Step::Share)) {
                        go("share");
                    }
                    finish();
                }
            }
            the_same(time, ["a", "b"]);
            let id = look(|d| d.it().map(|it| it.id)).expect("it is there");
            press(Act::Open, &id);
            if time == "third" {
                one_way();
            }
            press(Act::Forget, "");
            press(Act::ForgetNow, "");
            wait_for(&format!("gone {time}"));
            press(Act::Map, "");
            press(Act::Add, "");
        }
        until("the number again", |d| step(d) == Some(Step::Code));
        wait_for("seen 5");
    });
}

/// The one who is asked. Its window shows the map.
#[test]
#[ignore = "started by two_computers"]
fn other() {
    wait_for("alone");
    window_that(|| {
        until("the daemon runs", |d| {
            d.away.is_none() && d.all["status"].is_object()
        });
        number("first");
        wait_for("asked here");
        until("it is asked there", |d| {
            let walk = d.known().walk;
            step(d) == Some(Step::Share) && !walk.asks_here && walk.on.is_empty()
        });
        tell("nothing is on", "");
        wait_for("the mouse");
        until("everything is on here, too", |d| {
            let it = d.it().expect("it is there");
            step(d) == Some(Step::Go) && it.place == Place::Left && d.known().walk.on.len() == 4
        });
        tell("the other place", "");
        // It is finished over there.
        until("the end", |d| {
            step(d) == Some(Step::Back) && entries(&d.all).any(|it| it["setup"]["ended"] == "done")
        });
        go("done");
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
        dies(&home, &id);

        is_seen(&id);
        is_seen_in_earnest(&home);
        wait_for("forgot 3");
        until("forgotten over there", |d| {
            d.all["devices"].is_object() && d.it().is_none()
        });
        tell("gone 3", "");
        press(Act::Add, "");
        for time in ["4", "5"] {
            until("the number once more", |d| step(d) == Some(Step::Code));
            tell(&format!("seen {time}"), "");
            until("nobody is there any more", |d| step(d) == Some(Step::Gone));
            go("back");
            if time == "5" {
                break;
            }
            tell("gone 4", "");
            for time in ["second", "third", "fourth"] {
                if time == "fourth" {
                    until("put aside there", |d| step(d) == Some(Step::Gone));
                    tell("put aside", "");
                    for how in ["button", "address"] {
                        wait_for(&format!("back by {how}"));
                        until("wanted again there", |d| step(d) == Some(Step::Code));
                        tell(&format!("seen by {how}"), "");
                        until("put aside once more", |d| step(d) == Some(Step::Gone));
                    }
                    wait_for("a while");
                    assert!(look(|d| step(d) == Some(Step::Gone)), "not by itself");
                    tell("still aside", "");
                    three_wrong("b");
                } else {
                    number(time);
                }
                wait_for(&format!("asked {time}"));
                until("it is asked there", |d| {
                    step(d) == Some(Step::Share) && !asks_here(d)
                });
                until("it could be read", |d| d.turned.elapsed() >= SEEN);
                tell(&format!("ready {time}"), "");
                wait_for(&format!("now {time}"));
                match time {
                    "second" => {
                        press(Act::Walk, "take");
                        finish();
                    }
                    _ if time == "third" => finish(),
                    _ => {
                        assert!(cli(&["stop"]));
                        until("its service is gone", |d| d.away.is_some());
                        wait_for("unheard");
                        press(Act::Resume, "start");
                        until("it is there again", |d| d.it().is_some_and(|it| it.here));
                    }
                }
                the_same(time, ["b", "a"]);
                until("disconnected over there", |d| d.it().is_none());
                tell(&format!("gone {time}"), "");
                press(Act::Map, "");
                press(Act::Add, "");
            }
        }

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
            shown && view(&d.known(), &d.open).bar.text.starts_with(w::SILENT)
        });
        until("the buttons that GNOME has", |d| {
            shape(d) == frame::gnome("close:maximize")
        });
        in_window(|d| d.act(Act::Maximize, "line"));
        until("a double click puts it away there", |d| d.minimized);
        is_drawn_when_it_is_back();
        tell("it does not answer", "");
    });
}

/// GNOME on X11 keeps an app that is put away where it is, and only says so. What changes meanwhile is to be seen when it
/// is back.
fn is_drawn_when_it_is_back() {
    use x11rb::protocol::xproto::*;
    use x11rb::wrapper::ConnectionExt as _;
    let (x, _) = x11rb::connect(None).expect("the display");
    let atom = |name: &str| {
        let atom = x.intern_atom(false, name.as_bytes()).expect("asked");
        atom.reply().expect("an answer").atom
    };
    let (window, screen) = (my_window(), xdotool(&["search", "--maxdepth", "0", ".*"]));
    let me: u32 = window.parse().expect("a number");
    let size = x.get_geometry(me).expect("asked").reply().expect("a size");
    let (right, middle) = (size.width as i16 - 9, size.height as i16 / 2);
    let dot = || {
        let it = x.get_image(ImageFormat::Z_PIXMAP, me, right, middle, 1, 1, !0);
        it.expect("asked").reply().expect("a picture").data
    };
    let says = |now: &[u32]| {
        let state = atom("_NET_WM_STATE");
        x.change_property32(PropMode::REPLACE, me, state, AtomEnum::ATOM, now)
            .expect("asked");
        x.sync().expect("done");
    };
    let map = dot();
    xdotool(&["windowfocus", &screen]);
    says(&[atom("_NET_WM_STATE_HIDDEN")]);
    // The first one is still drawn: the page of the settings. The last one is the map.
    for at in 0..100 {
        let open = if at % 2 == 0 {
            Open::Settings
        } else {
            Open::Map
        };
        in_window(|d| d.open = open);
        sleep(Duration::from_millis(5));
    }
    sleep(Duration::from_millis(300));
    says(&[]);
    xdotool(&["windowfocus", &window]);
    let end = Instant::now() + Duration::from_secs(10);
    while dot() != map {
        assert!(Instant::now() < end, "it is not drawn when it is back");
        sleep(Duration::from_millis(50));
    }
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
        let light = (
            "org.freedesktop.appearance",
            "color-scheme",
            zbus::zvariant::Value::U32(2),
        );
        let (path, interface) = (
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.portal.Settings",
        );
        let told = bus.emit_signal(None::<&str>, path, interface, "SettingChanged", &light);
        told.await.expect("told");
        let uri = |path: &str| format!("file://{}", path.replace(' ', "%20"));
        let uris: Vec<_> = chosen.lines().map(uri).collect();
        let how = u32::from(uris.is_empty());
        answer(&call, bus, HashMap::from([("uris", uris.into())]), how).await
    }
}

/// The same desktop: it is dark, until somebody chooses files.
struct Dark;

#[zbus::interface(name = "org.freedesktop.portal.Settings")]
impl Dark {
    fn read_one(&self, _group: &str, key: &str) -> zbus::fdo::Result<zbus::zvariant::OwnedValue> {
        let text = |it: &'static str| Ok(zbus::zvariant::Str::from_static(it).into());
        match key {
            "color-scheme" => Ok(1u32.into()),
            "button-layout" => text("close:maximize"),
            "action-double-click-titlebar" => text("minimize"),
            _ => Err(zbus::fdo::Error::Failed("no such setting".into())),
        }
    }
}

fn shape(d: &Desk) -> deskweave_ui::Shape {
    let app = d.app.upgrade().expect("a window");
    app.global::<Frame>().get_shape()
}

fn is_dark(d: &Desk) -> bool {
    d.app
        .upgrade()
        .is_some_and(|app| app.global::<Look>().get_dark())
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

/// One of three: "a" and "b" are connected, and then "c" comes, twice. The side of
/// "a" where "b" stands is taken for "c", too.
#[test]
#[ignore = "started by three_computers"]
fn of_three() {
    let me = std::env::var("ME").expect("set");
    if me == "c" {
        wait_for("open 1");
    }
    window_that(move || {
        until("the daemon runs", |d| {
            d.away.is_none() && d.all["status"].is_object()
        });
        match &*me {
            "a" => has_others(),
            "b" => stays(),
            _ => comes(),
        }
    });
}

/// `asks`: what to share is asked here.
fn connects(which: &str, asks: bool) {
    until("a number", |d| shows(d).is_some() || page(d).places);
    match look(shows) {
        Some(number) => tell(which, &number),
        None => types(&wait_for(which)),
    }
    until("what to share", |d| step(d) == Some(Step::Share));
    if asks {
        if !look(asks_here) {
            go("take");
        }
        go("all");
        go("share");
    }
}

/// Without a mouse that goes over.
fn ends() {
    go("later");
    go("done");
    until("the map", |d| d.open == Open::Map && d.pending == 0);
}
fn is_over() {
    until("the end", |d| {
        step(d) == Some(Step::Back) && ended(d) == "done"
    });
    go("done");
    until("the map", |d| d.open == Open::Map);
}

fn differs(desk: &Desk) -> bool {
    step(desk) == Some(Step::Go) && !desk.known().walk.clash.is_empty()
}
fn has_others() {
    connects("a and b", true);
    go("side 1");
    go("side");
    until("the mouse can be tried", |d| step(d) == Some(Step::Go));
    ends();
    let stands = |place| look(move |d| d.known().devices.into_iter().find(|it| it.place == place));
    let b = stands(Place::Right).expect("it is there").id;
    for (round, side, place) in [
        ("1", "side 0", Place::Left),
        ("2", "", Place::Above),
        ("3", "side 3", Place::Below),
    ] {
        if round != "1" {
            wait_for(&format!("open {round} there"));
        }
        press(Act::Add, "");
        tell(&format!("open {round}"), "");
        connects(&format!("a and c {round}"), round != "2");
        if round == "2" {
            until("the side is asked there", |d| {
                step(d) == Some(Step::Stands) && !asks_here(d)
            });
        } else {
            until("the side is asked here", |d| {
                step(d) == Some(Step::Stands) && asks_here(d)
            });
            // In the third round "c" has chosen the side where "b" stands. What is chosen here now counts there, too.
            wait_for(&format!("c waits {round}"));
            is_free(["side 2", "side 0", "side 3"]);
            go(side);
            go("side");
        }
        until("the mouse can be tried", |d| {
            step(d) == Some(Step::Go) && !differs(d)
        });
        wait_for(&format!("c stands {round}"));
        // Whoever is asked ends it.
        match round {
            "2" => is_over(),
            _ => ends(),
        }
        assert_eq!(stands(Place::Right).expect("it stays").id, b);
        // A place is kept for whoever comes back, and then nobody is asked for it.
        let c = stands(place).expect("it is there").id;
        assert!(cli(&["kvm", "unplace", &c]));
        wait_for(&format!("c stands nowhere {round}"));
        press(Act::Open, &c);
        press(Act::Forget, "");
        press(Act::ForgetNow, "");
        wait_for(&format!("c is gone {round}"));
        press(Act::Map, "");
    }
    tell("all is done", "");
}

/// All sides that can be pressed on this page.
fn is_free(sides: [&'static str; 3]) {
    until("which sides are free", move |d| {
        let tiles = page(d).tiles.into_iter().map(|it| it.word);
        tiles.filter(|word| !word.is_empty()).eq(sides)
    });
}

fn stays() {
    connects("a and b", false);
    is_over();
    wait_for("all is done");
    let it = look(Desk::it).expect("it is there");
    assert!(it.here && it.place == Place::Left);
}

fn comes() {
    for (round, place) in [
        ("1", Place::Right),
        ("2", Place::Below),
        ("3", Place::Above),
    ] {
        if round != "1" {
            press(Act::Map, "");
            press(Act::Add, "");
            tell(&format!("open {round} there"), "");
        }
        connects(&format!("a and c {round}"), round == "2");
        if round == "2" {
            until("the side is asked here", |d| {
                step(d) == Some(Step::Stands) && asks_here(d)
            });
            // On the right of "a" stands "b".
            is_free(["side 2", "side 1", "side 3"]);
            go("side 3");
            go("side");
        } else {
            until("the side is asked there", |d| {
                step(d) == Some(Step::Stands) && !asks_here(d)
            });
            press(Act::Walk, "side 1");
            sleep(Duration::from_secs(1));
            assert!(look(|d| {
                step(d) == Some(Step::Stands)
                    && !asks_here(d)
                    && d.it().is_some_and(|it| it.place == Place::Nowhere)
            }));
            if round == "3" {
                let a = look(|d| d.it().expect("it is there").id);
                assert!(cli(&["kvm", "place", &a, "left"]));
            }
            tell(&format!("c waits {round}"), "");
        }
        until("it stands", move |d| {
            step(d) == Some(Step::Go) && d.it().is_some_and(|it| it.place == place)
        });
        tell(&format!("c stands {round}"), "");
        match round {
            "2" => ends(),
            _ => is_over(),
        }
        until("it stands nowhere", |d| {
            d.it().is_some_and(|it| it.place == Place::Nowhere)
        });
        tell(&format!("c stands nowhere {round}"), "");
        until("disconnected over there", |d| d.it().is_none());
        tell(&format!("c is gone {round}"), "");
    }
}

/// The folder of a test. However the test ends, no program that lies in there runs any more after it: a service that stayed
/// would hold its port, and the next test could not have it.
struct Homes(std::path::PathBuf);

impl Homes {
    fn running(&self) -> Vec<String> {
        let all = fs::read_dir("/proc").into_iter().flatten().flatten();
        let ours = all.filter(|entry| {
            fs::read_link(entry.path().join("exe")).is_ok_and(|exe| exe.starts_with(&self.0))
        });
        ours.filter_map(|entry| entry.file_name().into_string().ok())
            .collect()
    }
}

impl Drop for Homes {
    fn drop(&mut self) {
        let end = Instant::now() + Duration::from_secs(10);
        while let running @ [_, ..] = &self.running()[..]
            && Instant::now() < end
        {
            let _ = Command::new("kill").arg("-KILL").args(running).status();
            sleep(Duration::from_millis(20));
        }
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Its own files, and never those of whoever runs the test.
fn at_home(window: &mut Command, home: &Path, display: &str) {
    for name in ["CONFIG_DIR", "DATA_DIR", "RUNTIME_DIR"] {
        window.env_remove(format!("DESKWEAVE_{name}"));
    }
    (window.env_remove("WAYLAND_DISPLAY"))
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_DATA_HOME")
        // With all buttons of the app itself, wherever the test runs.
        .env("XDG_CURRENT_DESKTOP", "another")
        .env("DISPLAY", display)
        .env("HOME", home)
        .env("XDG_RUNTIME_DIR", home.join("run"))
        .env("MEET", home.with_file_name("meet"));
}

/// A display and a home with the daemon and the window in it.
fn computer(home: &Path, daemon: &Path, display: &str) -> Program {
    let mut screen = Command::new("Xvfb");
    screen.args([display, "-screen", "0", "1700x1000x24"]);
    let screen = Program(screen.spawn().expect("Xvfb"));
    fs::create_dir_all(home.join("run")).expect("a folder");
    // The window starts the daemon that lies beside it.
    // By another program: a file that this one writes would also be open in all that the tests beside start, and as long as
    // one of them has it, nobody can run it.
    let copy = |from: &Path, to: &str| {
        let done = Command::new("cp").arg(from).arg(home.join(to)).status();
        assert!(done.expect("cp").success(), "{to} is not copied");
    };
    copy(daemon, "deskweaved");
    copy(&std::env::current_exe().expect("a path"), "window");
    let socket = Path::new("/tmp/.X11-unix").join(display.replace(':', "X"));
    let end = Instant::now() + Duration::from_secs(30);
    while std::os::unix::net::UnixStream::connect(&socket).is_err() {
        assert!(Instant::now() < end, "no display");
        sleep(Duration::from_millis(50));
    }
    screen
}

#[test]
fn three_computers() {
    let Some(daemon) = std::env::var_os("DESKWEAVED") else {
        assert!(std::env::var_os("CI").is_none(), "DESKWEAVED is not set");
        return println!("skipped: DESKWEAVED is not set");
    };
    let folder = std::env::temp_dir().join(format!("deskweave-ui-3-{}", std::process::id()));
    let _homes = Homes(folder.clone());
    fs::create_dir_all(folder.join("meet")).expect("a folder");
    let start = |(me, display, port, theirs): (&str, &str, &str, &str)| {
        let home = folder.join(me);
        let screen = computer(&home, daemon.as_ref(), display);
        let mut window = window_for(&home.join("window"), "real::of_three");
        at_home(&mut window, &home, display);
        on_port(&mut window, port, theirs)
            .env("ME", me)
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/none");
        (Program(window.spawn().expect("a window")), screen)
    };
    let all = [
        ("a", ":93", "17171", "17172,127.0.0.1:17173"),
        ("b", ":94", "17172", "17171"),
        ("c", ":95", "17173", "17171"),
    ];
    let mut all = all.map(start);
    let ended = all.each_mut().map(|it| it.0.0.wait());
    let is_fine =
        |end: &std::io::Result<_>| matches!(end, Ok(end) if std::process::ExitStatus::success(end));
    assert!(ended.iter().all(is_fine), "{ended:?}");
}

#[test]
fn two_computers() {
    let Some(daemon) = std::env::var_os("DESKWEAVED") else {
        assert!(std::env::var_os("CI").is_none(), "DESKWEAVED is not set");
        return println!("skipped: DESKWEAVED is not set");
    };
    let folder = std::env::temp_dir().join(format!("deskweave-ui-{}", std::process::id()));
    let _homes = Homes(folder.clone());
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
        .and_then(|b| b.serve_at("/org/freedesktop/portal/desktop", folders))
        .and_then(|b| b.serve_at("/org/freedesktop/portal/desktop", Dark));
    let _portal = zbus::block_on(portal.expect("right names").build()).expect("a portal");
    let mut screens = Vec::new();
    for (me, display) in [("a", ":91"), ("b", ":92")] {
        let home = folder.join(me);
        screens.push(computer(&home, daemon.as_ref(), display));
        fs::write(home.join("media"), MEDIA).expect("written");
        let runs = std::os::unix::fs::PermissionsExt::from_mode(0o700);
        fs::set_permissions(home.join("media"), runs).expect("a program");
    }
    let start = |me: &str, role: &str| {
        let home = folder.join(me);
        let (display, scale, port, theirs, bus) = match me {
            "a" => (":91", "1.5", "17161", "17162", address.trim()),
            _ => (":92", "1", "17162", "17161", "unix:path=/none"),
        };
        let mut window = window_for(&home.join("window"), role);
        at_home(&mut window, &home, display);
        on_port(&mut window, port, theirs)
            .env("WINIT_X11_SCALE_FACTOR", scale)
            .env("DESKWEAVE_MEDIA_PROGRAM", home.join("media"))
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
}

/// Plays the desktop: it lets the app be as large as it asks, until `HOLDS` is set.
static HOLDS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn plays_desktop() {
    use x11rb::connection::Connection;
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::*;
    let (x, _) = x11rb::connect(None).expect("the display");
    let root = x.setup().roots[0].root;
    let all = ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_REDIRECT);
    (x.change_window_attributes(root, &all)
        .expect("sent")
        .check())
    .expect("no other desktop");
    std::thread::spawn(move || {
        while let Ok(event) = x.wait_for_event() {
            match event {
                Event::MapRequest(e) => drop(x.map_window(e.window)),
                Event::ConfigureRequest(e) if !HOLDS.load(Relaxed) => {
                    drop(x.configure_window(
                        e.window,
                        &ConfigureWindowAux::from_configure_request(&e),
                    ));
                }
                _ => {}
            }
            let _ = x.flush();
        }
    });
}

/// As the settings of a desktop say it: XSETTINGS, which is the only thing that winit listens to.
fn set_dpi(dpi: u32) {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::*;
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;
    static X: std::sync::OnceLock<(RustConnection, u32)> = std::sync::OnceLock::new();
    let atom = |x: &RustConnection, name: &str| {
        x.intern_atom(false, name.as_bytes())
            .expect("sent")
            .reply()
            .expect("an atom")
            .atom
    };
    let (x, window) = X.get_or_init(|| {
        let (x, _) = x11rb::connect(None).expect("the display");
        let (root, window) = (x.setup().roots[0].root, x.generate_id().expect("an id"));
        let aux = CreateWindowAux::new();
        x.create_window(
            0,
            window,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            0,
            &aux,
        )
        .expect("sent")
        .check()
        .expect("made");
        x.set_selection_owner(window, atom(&x, "_XSETTINGS_S0"), x11rb::CURRENT_TIME)
            .expect("sent")
            .check()
            .expect("ours");
        (x, window)
    });
    let one = |n: u32| n.to_ne_bytes();
    let order = u8::from(cfg!(target_endian = "big"));
    let mut text = vec![order, 0, 0, 0];
    text.extend([one(0), one(1)].concat());
    text.extend([0, 0]);
    text.extend(7u16.to_ne_bytes());
    text.extend(b"Xft/DPI\0");
    text.extend([one(0), one(dpi * 1024)].concat());
    let all = atom(x, "_XSETTINGS_SETTINGS");
    x.change_property8(PropMode::REPLACE, *window, all, all, &text)
        .expect("sent")
        .check()
        .expect("set");
}

#[test]
#[ignore = "started by another_scale"]
fn scaled() {
    plays_desktop();
    set_dpi(96);
    window_that(|| {
        let comes = |what: &str, scale: f32, size: [u32; 2]| {
            let now = |d: &Desk| {
                let app = d.app.upgrade().expect("a window");
                let picture = app.window().take_snapshot().expect("a picture");
                let filled = picture.as_slice().last().is_some_and(|dot| dot.a == 255);
                let size = app.window().size();
                (
                    app.window().scale_factor(),
                    [size.width, size.height],
                    filled,
                )
            };
            let end = Instant::now() + Duration::from_secs(5);
            while look(now) != (scale, size, true) {
                assert!(Instant::now() < end, "{what}: {:?}", look(now));
                sleep(Duration::from_millis(50));
            }
            sleep(Duration::from_millis(300));
            assert_eq!(look(now), (scale, size, true), "{what}");
            println!("{what}: {:?}", look(now));
        };
        until("it is there", |d| {
            d.app.upgrade().is_some_and(|app| app.window().is_visible())
        });
        comes("begin", 1.0, [1060, 672]);
        for (dpi, scale, size) in [
            (120, 1.25, [1325, 840]),
            (144, 1.5, [1590, 1008]),
            (96, 1.0, [1060, 672]),
        ] {
            set_dpi(dpi);
            comes("free", scale, size);
        }
        // As one that is as large as the screen.
        HOLDS.store(true, Relaxed);
        for (dpi, scale) in [(120, 1.25), (192, 2.0), (96, 1.0)] {
            set_dpi(dpi);
            comes("held", scale, [1060, 672]);
        }
    });
}

#[test]
fn another_scale() {
    let folder = std::env::temp_dir().join(format!("deskweave-ui-s-{}", std::process::id()));
    let _homes = Homes(folder.clone());
    fs::create_dir_all(folder.join("meet")).expect("a folder");
    let home = folder.join("a");
    let daemon = std::env::var_os("DESKWEAVED").unwrap_or("/bin/false".into());
    let _screen = computer(&home, daemon.as_ref(), ":96");
    let mut window = window_for(&home.join("window"), "real::scaled");
    at_home(&mut window, &home, ":96");
    on_port(&mut window, "17174", "17175").env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/none");
    assert!(window.status().expect("a window").success());
}
