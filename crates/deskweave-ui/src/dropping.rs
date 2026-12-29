// SPDX-License-Identifier: GPL-3.0-only
//! Files that another program drags into the app: where they hang, who gets them, and what comes of it.
use super::*;
use deskweave_ui::{Drag, ask_who_is_under};

/// How often we look where a drag is, and how many looks after the hand has let go it is over.
pub(super) const LOOK: Duration = Duration::from_millis(20);
const MAX_LOOKS: u32 = 50;

/// From any thread.
pub(super) fn hear_drag(held: drag::Held) {
    let _ = slint::invoke_from_event_loop(move || held_now(held));
}

fn held_now(held: drag::Held) {
    use drag::Held::{Dropped, File, Gone, LetGo, Over};
    match held {
        Over(at) => {
            // Another drag: of the one before, all files are here.
            if DESK.with_borrow(|desk| desk.as_ref().is_some_and(Desk::has_files)) {
                with(Desk::send_dropped);
            }
            if let Some((x, y)) = at {
                aim(x, y);
            }
            if DESK.with_borrow(|desk| desk.as_ref().is_some_and(|desk| !desk.drags)) {
                with(|desk| (desk.drags, desk.looks) = (true, 0));
                if at.is_none() {
                    // Not where the drag before was, if this one is let go before we look.
                    aim(-1.0, -1.0);
                    look_at_hand();
                    follow_drag();
                }
            }
        }
        Gone => with(|desk| desk.drags = false),
        LetGo => let_go(),
        Dropped(files, others) => with(|desk| {
            if let Some(dropped) = &mut desk.dropped {
                (dropped.files, dropped.others) = (files, others);
            }
            desk.send_dropped();
        }),
        File(file) => {
            if DESK.with_borrow(|desk| desk.as_ref().is_some_and(|desk| desk.dropped.is_none())) {
                let_go();
                let at = with_dropped(|dropped| dropped.at);
                // Soon, when the last one is here.
                later(Duration::from_millis(50), move |desk| {
                    if desk.dropped.as_ref().map(|dropped| dropped.at) == at {
                        desk.send_dropped();
                    }
                });
            }
            with_dropped(|dropped| dropped.files.push(file));
        }
    }
}

fn with_dropped<T>(change: impl FnOnce(&mut Dropped) -> T) -> Option<T> {
    DESK.with_borrow_mut(|desk| Some(change(desk.as_mut()?.dropped.as_mut()?)))
}

fn app() -> Option<App> {
    DESK.with_borrow(|desk| desk.as_ref()?.app.upgrade())
}

/// Where the files are that hang over the window. This comes with each step of the pointer, so it draws
/// only what changes by it.
fn aim(x: f32, y: f32) {
    if let Some(app) = app() {
        app.global::<Drag>().set_x(x);
        app.global::<Drag>().set_y(y);
        #[cfg(target_os = "macos")]
        release_later();
    }
}

/// Who gets them, is asked now and never again: the pointer may go on to somebody else.
fn let_go() {
    let Some(app) = app() else { return };
    ask_who_is_under(&app);
    slint::platform::update_timers_and_animations(); // also lets those on the map answer
    let dropped = Dropped {
        to: app.global::<Drag>().get_to().into(),
        files: Vec::new(),
        others: 0,
        at: Instant::now(),
    };
    with(|desk| (desk.drags, desk.dropped) = (false, Some(dropped)));
}

/// winit does not tell where they are, and not always that they are gone: the other program may have
/// died. So we look ourselves, as long as they hang over the window.
fn follow_drag() {
    let starts = |desk: &mut Option<Desk>| {
        let desk = desk.as_mut().filter(|desk| desk.drags && !desk.follows);
        desk.map(|desk| desk.follows = true).is_some()
    };
    if DESK.with_borrow_mut(starts) {
        slint::Timer::single_shot(LOOK, || {
            DESK.with_borrow_mut(|desk| desk.iter_mut().for_each(|desk| desk.follows = false));
            look_at_hand();
            follow_drag();
        });
    }
}

fn look_at_hand() {
    let hand = app().and_then(|app| app.window().with_winit_window(drag::hand)?);
    if let Some(hand) = hand {
        saw_hand(hand);
    }
}

/// Only while a button is held they go where the pointer is.
fn saw_hand(hand: drag::Hand) {
    let looks = DESK.with_borrow_mut(|desk| {
        let desk = desk.as_mut()?;
        if matches!(hand, drag::Hand::Up) {
            desk.looks += 1;
        }
        Some(desk.looks)
    });
    match (looks, hand) {
        (Some(0), drag::Hand::Holds(x, y)) => aim(x, y),
        (Some(MAX_LOOKS), _) => with(|desk| desk.drags = false),
        _ => {}
    }
}

impl Desk {
    /// There is a window now.
    #[cfg(target_os = "linux")]
    pub(super) fn listen_to_drags(&mut self) {
        if let Some(app) = self.app.upgrade() {
            let start = |window: &_| drag::Listener::start(window, hear_drag);
            self.listener = app.window().with_winit_window(start).flatten();
        }
    }

    /// Who gets files that are let go beside all devices: the open one, or the only one that can.
    pub(super) fn aimed_at(&self, devices: &[Device]) -> String {
        let open = opened(&self.open);
        let mut can = devices.iter().filter(|d| d.gets());
        match (can.next(), can.next()) {
            _ if devices.iter().any(|d| d.id == open) => open,
            (Some(only), None) => only.id.clone(),
            _ => String::new(),
        }
    }

    fn has_files(&self) -> bool {
        let files = self.dropped.as_ref().map(|dropped| dropped.files.len());
        files.is_some_and(|n| n > 0)
    }

    fn send_dropped(&mut self) {
        let Some(Dropped {
            to, files, others, ..
        }) = self.dropped.take()
        else {
            return;
        };
        #[cfg(test)]
        self.gave.push((to.clone(), files.len()));
        std::thread::spawn(move || {
            let files = sized(files);
            in_window(move |desk| desk.give(to, files, others));
        });
    }

    /// Sends what was dropped, or says why not.
    pub(super) fn give(&mut self, to: String, files: Vec<Chosen>, others: usize) {
        let known = self.known();
        // The window says that it is off, and how that ends.
        if known.paused || known.away {
            return;
        }
        let Some(device) = known.device(&to) else {
            let is_alone = known.devices.is_empty();
            return self.say(if is_alone { w::NOBODY } else { w::DROP_ON }.into());
        };
        if files.is_empty() {
            self.say(w::NO_FILES.into());
        } else if !device.here {
            self.say(w::is_not_here(&device.name));
        } else if !device.gets() {
            // There is the switch, and why it waits.
            self.open = Open::Device(to);
            self.say(match device.way("files") {
                deskweave_ui::walk::Way::From => w::walk::files_only_come(&known.name),
                _ => w::gets_none(&device.name),
            });
        } else if !device.folders && files.iter().any(|file| file.1.is_none()) {
            self.explain("is_folder", "");
        } else {
            // The daemon has a queue for each device, only for what goes there.
            let waits = answers::goes_to(&self.all, &to);
            match others {
                0 if waits => self.say(w::IS_NEXT.into()),
                0 => {}
                n => self.say_for(w::not_from_here(n), Some(WARNED)),
            }
            self.send(to, files, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::*;

    #[test]
    fn what_is_dropped_is_sent_or_says_why_not() {
        let file = || vec![("/x/a".into(), Some(1))];
        let folder = || vec![("/x/Photos".into(), None)];
        let new = |change: &dyn Fn(&mut Value)| {
            let mut desk = beside_with_files();
            change(desk.first());
            desk
        };
        let takes = |device: &mut Value| device["takesFolders"] = json!(true);
        let give = |mut desk: Desk, to: &str, files| {
            desk.give(to.into(), files, 0);
            let said = desk.bar.as_ref().map(|bar| bar.text.to_string());
            (desk.tried.len(), said.unwrap_or_default(), desk.open)
        };
        let (map, side) = (Open::Map, Open::Device("b".into()));
        let sent = (1, String::new(), map.clone());
        assert!(give(new(&|_| ()), "b", file()) == sent);
        assert!(give(new(&takes), "b", folder()) == sent);
        let (no, said, _) = give(new(&|_| ()), "b", folder());
        let why = w::why("is_folder").expect("words").0;
        assert_eq!((no, said.contains(why)), (0, true));
        let no = |said: &str, open: &Open| (0, said.to_owned(), open.clone());
        assert!(give(new(&takes), "", file()) == no(w::DROP_ON, &map));
        assert!(give(new(&takes), "b", vec![]) == no(w::NO_FILES, &map));
        let away = |device: &mut Value| device["connected"] = json!(false);
        assert!(give(new(&away), "b", file()) == no(&w::is_not_here("laptop"), &map));
        // The page with the switch opens.
        let off = |device: &mut Value| device["features"]["files-send"] = json!("off");
        assert!(give(new(&off), "b", file()) == no(&w::gets_none("laptop"), &side));
        let mut desk = beside_with_files();
        desk.all["devices"]["devices"] = json!([]);
        assert!(give(desk, "", file()) == no(w::NOBODY, &map));
        // Behind another one to the same device. What goes elsewhere, or comes in, does not hold it up.
        for (direction, device, state, said) in [
            ("out", "b", "running", w::IS_NEXT),
            ("out", "b", "waiting", w::IS_NEXT),
            ("out", "b", "done", ""),
            ("out", "c", "running", ""),
            ("in", "b", "running", ""),
        ] {
            let mut desk = new(&takes);
            desk.all["files"] = json!({ "transfers": [
                { "id": 7, "direction": direction, "device": device, "kind": "file", "state": state }
            ] });
            assert!(
                give(desk, "b", file()) == (1, said.into(), map.clone()),
                "{direction} {device} {state}"
            );
        }
        // The window says already that it is off.
        for off in ["paused", "away"] {
            let mut desk = new(&takes);
            match off {
                "paused" => desk.all["devices"]["paused"] = json!(true),
                _ => desk.away = Some(Away::Silent),
            }
            assert!(give(desk, "b", file()) == no("", &map), "{off}");
        }
        // Some of them are on another computer.
        let mut desk = new(&takes);
        desk.give("b".into(), file(), 2);
        assert_eq!(desk.tried.len(), 1);
        assert_eq!(desk.bar.expect("it says so").text, w::not_from_here(2));
        assert_eq!(desk.said.expect("a time").1, WARNED);
    }

    /// A window with two devices on the map, and the middle of each.
    fn with_two() -> (App, [(f32, f32); 2]) {
        i_slint_backend_testing::init_no_event_loop();
        let app = App::new().expect("a window");
        app.window()
            .set_size(slint::LogicalSize::new(1060.0, 640.0));
        let mut desk = beside_with_files();
        desk.app = app.as_weak();
        let mut other = desk.first().clone();
        other["id"] = json!("c");
        desk.add(other);
        DESK.set(Some(desk));
        with(|desk| desk.drags = true);
        // To look for something lays it out.
        let find = i_slint_backend_testing::ElementHandle::find_by_element_id;
        assert_eq!(find(&app, "Grab::touch").count(), 3);
        let at = |id: &str| {
            let is_there = |&(x, y): &(f32, f32)| {
                aim(x, y);
                slint::platform::update_timers_and_animations();
                app.global::<Drag>().get_on() == id
            };
            let all = (0..64).flat_map(|y| (0..106).map(move |x| (x, y)));
            let mut all = all.map(|(x, y)| (x as f32 * 10.0, y as f32 * 10.0));
            all.find(is_there).expect("it is on the map")
        };
        let places = [at("b"), at("c")];
        with(|desk| desk.drags = false);
        (app, places)
    }

    fn goes_to() -> Option<(String, usize)> {
        with_dropped(|dropped| (dropped.to.clone(), dropped.files.len()))
    }

    fn gave() -> Vec<(String, usize)> {
        ask(|desk| desk.gave.clone())
    }

    /// Wayland: the names may come seconds later, when something else hangs over another device.
    #[test]
    fn a_later_drag_does_not_change_who_gets_the_files() {
        use drag::Held::{Dropped, Gone, LetGo, Over};
        let (app, [b, c]) = with_two();
        let ring = || app.global::<Drag>().get_over();
        held_now(Over(Some(b)));
        assert!(ring());
        held_now(Gone);
        assert!(!ring());
        held_now(Over(Some(b)));
        held_now(LetGo);
        assert!(!ring());
        assert_eq!(goes_to(), Some(("b".into(), 0)));
        held_now(Over(Some(c)));
        slint::platform::update_timers_and_animations();
        assert_eq!(app.global::<Drag>().get_to(), "c");
        assert_eq!(goes_to(), Some(("b".into(), 0)), "it still waits");
        held_now(Dropped(vec!["/a".into()], 0));
        held_now(LetGo);
        held_now(Dropped(vec!["/b".into(), "/c".into()], 0));
        assert_eq!(gave(), [("b".into(), 1), ("c".into(), 2)]);
    }

    /// X11 and a Mac: we ask where the pointer is, and it goes on after the hand has let go.
    #[test]
    fn a_pointer_that_goes_on_does_not_change_who_gets_the_files() {
        use drag::{Hand::Holds, Hand::Up, Held::File, Held::Over};
        let (_app, [b, c]) = with_two();
        held_now(Over(None));
        saw_hand(Holds(b.0, b.1));
        saw_hand(Up);
        // Another press belongs to something else.
        saw_hand(Holds(c.0, c.1));
        held_now(File("/a".into()));
        saw_hand(Holds(c.0, c.1));
        held_now(File("/b".into()));
        assert_eq!(goes_to(), Some(("b".into(), 2)));
        // The next drag, before the time for more files is over.
        held_now(Over(None));
        assert_eq!(gave(), [("b".into(), 2)]);
        saw_hand(Holds(c.0, c.1));
        held_now(File("/c".into()));
        assert_eq!(goes_to(), Some(("c".into(), 1)));
        // One that is let go before we look: nobody knows over whom.
        held_now(Over(None));
        saw_hand(Up);
        held_now(File("/d".into()));
        assert_eq!(goes_to(), Some((String::new(), 1)));
    }

    /// The other program has died: nobody says that the drag is over.
    #[test]
    fn a_drag_without_a_hand_is_over() {
        use drag::{Hand::Holds, Hand::Up, Held::File, Held::Over};
        let (app, [b, _]) = with_two();
        held_now(Over(None));
        let over = || app.global::<Drag>().get_over();
        for _ in 0..2 * MAX_LOOKS {
            saw_hand(Holds(b.0, b.1));
        }
        assert!(over(), "somebody may take his time");
        for _ in 1..MAX_LOOKS {
            saw_hand(Up);
        }
        assert!(over(), "the files may still come");
        saw_hand(Up);
        assert!(!over());
        assert!(!ask(|desk| desk.drags));
        // Too late, and nobody knows any more over whom it was.
        held_now(File("/a".into()));
        assert_eq!(goes_to(), Some((String::new(), 1)));
    }

    #[test]
    fn files_beside_every_device_go_to_the_open_or_the_only_one() {
        let device = |id: &str, gets| Device {
            id: id.into(),
            here: true,
            choices: vec![("files", if gets { Switch::On } else { Switch::Off })],
            ..Device::default()
        };
        let mut desk = beside_with_files();
        let two = [device("a", true), device("b", true)];
        assert_eq!(desk.aimed_at(&two), "");
        assert_eq!(desk.aimed_at(&[device("a", false), device("b", true)]), "b");
        assert_eq!(desk.aimed_at(&[]), "");
        desk.open = Open::Device("a".into());
        assert_eq!(desk.aimed_at(&two), "a");
        // Never another one than the open one, also if that gets nothing.
        assert_eq!(desk.aimed_at(&[device("a", false), device("b", true)]), "a");
        desk.open = Open::Settings;
        assert_eq!(desk.aimed_at(&two), "");
        assert_eq!(desk.known().drag, None);
        desk.drags = true;
        assert_eq!(desk.known().drag.as_deref(), Some("b"));
    }
}
