// SPDX-License-Identifier: GPL-3.0-only
//! For the tests with a real window: presses what a hand would press, and waits for what an eye would see.
use super::*;
use deskweave_ui::walk::{Scene, scene};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc;
use std::thread::{sleep, spawn};

pub static CLOSED: AtomicBool = AtomicBool::new(false);

/// Runs in a process of its own: a program has one event loop.
pub fn window_that(script: impl FnOnce() + Send + 'static) {
    let app = open().expect("a window");
    let hand = spawn(move || {
        // However it ends, the window closes.
        struct Close;
        impl Drop for Close {
            fn drop(&mut self) {
                // It would ask first while somebody sees this screen, and wait for ever.
                in_window(|desk| desk.leaves = true);
                press(Act::Close, "");
            }
        }
        let _close = Close;
        script();
    });
    slint::run_event_loop_until_quit().expect("the loop runs");
    CLOSED.store(true, Relaxed);
    app.hide().expect("it closes");
    close();
    hand.join().expect("the script went through");
}

pub fn look<T: Send + 'static>(at: impl FnOnce(&Desk) -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    in_window(move |desk| tx.send(at(desk)).expect("somebody waits"));
    rx.recv_timeout(Duration::from_secs(30))
        .expect("the window answers")
}

pub fn press(act: Act, of: &str) {
    let mut of = of.to_owned();
    let _ = slint::invoke_from_event_loop(move || {
        // As a click does it: with what the button is for.
        DESK.with_borrow(|desk| {
            let desk = desk.as_ref().expect("a window");
            let shown = view(&desk.known(), &desk.open).right.presses;
            if let Some(press) = shown.iter().find(|press| press.act == act && of.is_empty()) {
                of = press.of.to_string();
            }
        });
        let app = DESK.with_borrow(|desk| desk.as_ref()?.app.upgrade());
        app.expect("a window")
            .global::<Do>()
            .invoke_act(act, of.into());
    });
}

/// Waits, but not longer than 30 s.
pub fn until(what: &str, is_so: impl Fn(&Desk) -> bool + Send + Sync + Copy + 'static) {
    println!("{what}");
    let end = Instant::now() + Duration::from_secs(30);
    while !look(is_so) {
        if Instant::now() > end {
            let how = look(|desk| {
                let step = desk.view_text();
                let [devices, kvm, screen] = ["devices", "kvm", "screen"].map(|of| &desk.all[of]);
                format!("{step}\n{devices:#}\n{kvm:#}\n{screen:#}")
            });
            panic!("never seen: {what}. Instead: {how}");
        }
        sleep(Duration::from_millis(50));
    }
}

impl Desk {
    pub fn view_text(&self) -> String {
        let view = view(&self.known(), &self.open);
        let (bar, side, walk) = (view.bar, view.right.said.title, view.scene.title);
        format!("{walk} | {side} | {}{}", bar.text, bar.title)
    }
}

/// The page of connecting that is open.
pub fn step(d: &Desk) -> Option<Step> {
    match d.open {
        Open::Pair(step) => Some(step),
        _ => None,
    }
}

pub fn page(d: &Desk) -> Scene {
    step(d).map_or_else(Scene::default, |step| scene(&d.known(), step))
}

/// Presses this on a page of connecting, as soon as it stands there and could be read.
pub fn go(of: &'static str) {
    until(of, can_go(of));
    press(Act::Walk, of);
}
pub fn can_go(of: &'static str) -> impl Fn(&Desk) -> bool + Send + Sync + Copy + 'static {
    move |d| {
        let page = page(d);
        let mut words =
            (page.presses.iter().map(|it| &*it.of)).chain(page.tiles.iter().map(|it| &*it.word));
        // What is typed comes after it.
        let mut is_there =
            words.any(|word| word == of || of.starts_with("call ") && word == "call");
        is_there |= of
            .strip_prefix("thing ")
            .is_some_and(|it| page.ties.iter().any(|tie| tie.word == it));
        is_there && !page.waits && d.turned.elapsed() >= SEEN
    }
}

/// The number that this window shows.
pub fn shows(d: &Desk) -> Option<String> {
    d.all["devices"]["number"]["shows"]
        .as_str()
        .map(str::to_owned)
}

pub fn types(number: &str) {
    for digit in number.chars() {
        press(Act::Walk, &format!("key {digit}"));
    }
}

/// It ends with the test.
pub struct Program(pub Child);

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// This program once more, for one test with a window.
pub fn window_for(program: &Path, role: &str) -> Command {
    let mut window = Command::new(program);
    window.args(["--exact", role, "--ignored", "--nocapture"]);
    window
}

/// Its daemon is at this port, and looks for the other computer only at `theirs`.
pub fn on_port<'a>(program: &'a mut Command, port: &str, theirs: &str) -> &'a mut Command {
    program
        .env("DESKWEAVE_TEST_MODE", "1")
        .env("DESKWEAVE_TCP_PORT", "0")
        .env("DESKWEAVE_MDNS_PORT", "0")
        .env("DESKWEAVE_UDP_PORT", port)
        .env("DESKWEAVE_DISCOVERY_TARGETS", format!("127.0.0.1:{theirs}"))
}

#[test]
#[ignore = "started by another test, while a window is there"]
fn second() {
    let app = open().expect("a window");
    slint::run_event_loop_until_quit().expect("the loop runs");
    assert!(!app.window().is_visible(), "it was never shown");
}

#[cfg(not(target_os = "macos"))]
pub fn daemon_pid() -> u64 {
    look(|d| d.all["status"]["pid"].as_u64()).expect("a daemon")
}
