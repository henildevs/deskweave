// SPDX-License-Identifier: GPL-3.0-only
//! The window with made-up devices. Everything can be pressed; nothing leaves this program.
//!
//! F2 and F3 lead through all situations; the name of the shown one stands on top.
//!
//!     look                               the map, with two computers and a phone
//!     look device dark                   one situation
//!     look device light 1060x640 a.png   a picture of it, without a display
#[path = "../tests/made_up/mod.rs"]
mod made_up;

use deskweave_ui::{App, Do, Look, Say, show, state::*, window, words};
use slint::{ComponentHandle, platform::Key};
use std::{cell::RefCell, rc::Rc, time::Duration};

struct World {
    known: Known,
    open: Open,
    app: slint::Weak<App>,
    /// Counts what was opened and undone, so that a timer that comes too late does nothing.
    turn: u32,
}
type Shared = Rc<RefCell<World>>;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let name = args.first().map_or("map-2", |a| a.as_str());
    let Some((known, open)) = made_up::situation(name) else {
        return Err(format!("There are: {}", made_up::NAMES.join(", ")).into());
    };
    let picture = args.get(3);
    if picture.is_some() {
        made_up::without_a_display();
    }
    let app = window()?;
    let world = Rc::new(RefCell::new(World {
        known,
        open,
        app: app.as_weak(),
        turn: 0,
    }));
    world.borrow_mut().known.theme = match args.get(1).map(String::as_str) {
        Some("light") => Theme::Light,
        Some("dark") => Theme::Dark,
        _ => Theme::System,
    };
    let (w, h) = args
        .get(2)
        .and_then(|s| s.split_once('x'))
        .unwrap_or(("1060", "640"));
    app.window()
        .set_size(slint::LogicalSize::new(w.parse()?, h.parse()?));
    draw(&world.borrow());
    if let Some(file) = picture {
        app.show()?;
        return made_up::picture(&app, file);
    }
    let of = world.clone();
    app.global::<Do>()
        .on_act(move |act, on| act_on(&of, act, &on));
    let of = world.clone();
    app.global::<Do>().on_placed(move |id, place| {
        of.borrow_mut().put(&id, place);
        draw(&of.borrow());
    });
    let (of, mut at) = (
        world.clone(),
        made_up::NAMES.iter().position(|n| *n == name).unwrap_or(0),
    );
    app.global::<Do>().on_key(move |key| {
        let step = match key.chars().next() {
            Some(k) if k == char::from(Key::F2) => made_up::NAMES.len() - 1,
            Some(k) if k == char::from(Key::F3) => 1,
            _ => return,
        };
        at = (at + step) % made_up::NAMES.len();
        turn_to(&of, made_up::NAMES[at]);
    });
    begin(&world);
    app.run()?;
    Ok(())
}

fn draw(world: &World) {
    if let Some(app) = world.app.upgrade() {
        app.global::<Look>().set_theme(world.known.theme);
        show(&app, view(&world.known, &world.open));
    }
}

fn turn_to(world: &Shared, name: &str) {
    let mut w = world.borrow_mut();
    let (known, open) = made_up::situation(name).expect("it is in the list");
    w.known = Known {
        theme: w.known.theme,
        ..known
    };
    w.open = open;
    w.turn += 1;
    if let Some(app) = w.app.upgrade() {
        app.global::<Say>().set_desk(name.into());
        app.global::<Say>().set_program(name.into());
    }
    drop(w);
    draw(&world.borrow());
}

/// What goes on by itself in a situation, as if another computer answered.
fn begin(world: &Shared) {
    let open = world.borrow().open.clone();
    match open {
        Open::Pair(Step::Looking) => later(world, 2500, |w| {
            w.open = Open::Pair(Step::Found(made_up::other()))
        }),
        Open::Pair(Step::Waiting(it, time)) => later(world, 250, move |w| {
            let next = if time < 0.9 {
                Step::What(it)
            } else {
                Step::Waiting(it, time - 0.008)
            };
            w.open = Open::Pair(next);
        }),
        Open::Pair(Step::There(it)) => later(world, 2500, |w| w.open = Open::Pair(Step::Try(it))),
        Open::Pair(Step::Try(it)) => later(world, 4000, |w| {
            w.known.pointer = it.id.clone();
            w.open = Open::Pair(Step::Worked(it));
        }),
        _ => {}
    }
}

/// Does something after a time, if nothing else was opened or undone until then.
fn later(world: &Shared, ms: u64, what: impl FnOnce(&mut World) + 'static) {
    let turn = world.borrow().turn;
    let world = world.clone();
    slint::Timer::single_shot(Duration::from_millis(ms), move || {
        if world.borrow().turn == turn {
            what(&mut world.borrow_mut());
            draw(&world.borrow());
            begin(&world);
        }
    });
}

fn act_on(world: &Shared, act: Act, on: &str) {
    let mut w = world.borrow_mut();
    if !still_asked(&w.open, act, on) {
        return;
    }
    let was = w.open.clone();
    let id = match &w.open {
        Open::Device(id)
        | Open::Edit(id)
        | Open::Forget(id)
        | Open::Message(Message { device: id, .. }) => id.clone(),
        _ => String::new(),
    };
    let of = on.to_string();
    let index = of.parse::<usize>().unwrap_or(0);
    let mut switched = false;
    match act {
        Act::None | Act::Rest | Act::Reveal | Act::Copied | Act::Message | Act::Answer => {}
        Act::Close | Act::Quit => slint::quit_event_loop().expect("the loop runs"),
        Act::Map | Act::Cancel | Act::Done => {
            w.known.pointer.clear();
            w.open = Open::Map;
        }
        Act::Open => w.open = Open::Device(of),
        Act::Settings => w.open = Open::Settings,
        Act::Keys => w.open = Open::Keys,
        Act::Edit => w.open = Open::Edit(id),
        Act::Forget => w.open = Open::Forget(id),
        Act::Add => w.open = Open::Pair(Step::Add),
        Act::Look => w.open = Open::Pair(Step::Looking),
        Act::Phone => w.open = Open::Pair(Step::PhoneSteps),
        Act::Connect => {
            w.open = Open::Pair(Step::Code(
                made_up::other(),
                "9B4F".into(),
                "21C7".into(),
                1.0,
            ))
        }
        Act::Same => w.open = Open::Pair(Step::Waiting(made_up::other(), 1.0)),
        Act::Guide => w.open = Open::Pair(Step::What(made_up::other())),
        Act::Differ => w.open = Open::Pair(Step::Differs(made_up::other(), true)),
        Act::All | Act::Choose => {
            // The one that was just connected, in case it was forgotten before.
            let new = made_up::known().devices.swap_remove(0);
            if w.known.device("mac").is_none() {
                let taken = w.known.devices.iter().any(|d| d.place == new.place);
                let place = if taken { Place::Nowhere } else { new.place };
                w.known.devices.insert(0, Device { place, ..new });
            }
            if act == Act::All {
                w.open = Open::Pair(Step::There(made_up::other()));
            } else {
                w.device("mac", |d| {
                    d.choices.iter_mut().for_each(|c| c.1 = Switch::Off)
                });
                w.open = Open::Device("mac".into());
            }
        }
        Act::Choice => {
            w.device(&id, |d| {
                d.emergency = false;
                let word = of.split(' ').next().unwrap_or_default();
                for choice in d.choices.iter_mut().filter(|c| c.0 == word) {
                    switched = true;
                    choice.1 = if choice.1 == Switch::On {
                        Switch::Stopping
                    } else {
                        Switch::Working
                    };
                }
            });
        }
        Act::Send | Act::SendFolder => {
            w.known.sending = Some(Sending {
                to: id,
                ..made_up::sending(0.0)
            });
            drop(w);
            draw(&world.borrow());
            return send_on(world);
        }
        Act::Stop => w.known.sending = None,
        Act::Name if w.open == Open::Settings => w.known.name = named(&of, "Home PC"),
        Act::Name => w.device(&id, |d| d.name = named(&of, "MacBook")),
        Act::Colour if w.open == Open::Settings => w.known.tone = COLOURS[index],
        Act::Colour => w.device(&id, |d| d.tone = COLOURS[index]),
        Act::Place if id.is_empty() => w.put("mac", PLACES[index]),
        Act::Place => w.put(&id, PLACES[index]),
        Act::ForgetNow => {
            let at = w
                .known
                .devices
                .iter()
                .position(|d| d.id == id)
                .expect("it is open");
            let gone = w.known.devices.remove(at);
            w.known.undo = Some(Undo::Forgot(Box::new(gone)));
            w.open = Open::Map;
        }
        Act::Undo => match w.known.undo.take() {
            Some(Undo::Moved(_, was)) => w.known.devices = was,
            Some(Undo::Forgot(device)) => w.known.devices.insert(0, *device),
            None => {}
        },
        Act::Resume => w.known.paused = false,
        Act::Pause => w.known.paused = true,
        // The system's own dialog comes with 06c.
        Act::Folder => {
            w.known.folder = if w.known.folder == "Downloads" {
                "Desktop"
            } else {
                "Downloads"
            }
            .into()
        }
        Act::Theme => w.known.theme = THEMES[index],
        Act::AtLogin => w.known.at_login = w.known.at_login.map(|on| !on),
        Act::Icon => w.known.icon = w.known.icon.map(|on| !on),
        Act::Arrivals => w.known.arrivals = w.known.arrivals.map(|on| !on),
        Act::SwapControl => w.known.swap_control = w.known.swap_control.map(|on| !on),
    }
    let moved_on = w.open != was;
    if moved_on || act == Act::Undo || act == Act::ForgetNow {
        w.turn += 1;
        if act != Act::ForgetNow {
            w.known.undo = None;
        }
    }
    drop(w);
    draw(&world.borrow());
    if switched {
        let id = id_of(&was);
        // Even if something else is opened meanwhile, the switch gets its answer.
        let world = world.clone();
        slint::Timer::single_shot(Duration::from_millis(1600), move || {
            let mut w = world.borrow_mut();
            w.device(&id, |d| {
                for choice in &mut d.choices {
                    choice.1 = match choice.1 {
                        Switch::Working => Switch::On,
                        Switch::Stopping => Switch::Off,
                        settled => settled,
                    };
                }
            });
            drop(w);
            draw(&world.borrow());
        });
    } else if act == Act::ForgetNow {
        later(world, 6000, |w| w.known.undo = None);
    } else if moved_on {
        begin(world);
    }
}

fn id_of(open: &Open) -> String {
    match open {
        Open::Device(id) => id.clone(),
        _ => String::new(),
    }
}

fn named(typed: &str, else_this: &str) -> String {
    let name: String = typed.trim().chars().take(32).collect();
    if name.is_empty() {
        else_this.into()
    } else {
        name
    }
}

/// Four steps a second, as the daemon will say it.
fn send_on(world: &Shared) {
    let world = world.clone();
    slint::Timer::single_shot(Duration::from_millis(250), move || {
        let mut w = world.borrow_mut();
        let Some(sending) = &w.known.sending else {
            return;
        };
        let (part, to) = (sending.part + 0.0225, sending.to.clone());
        w.known.sending = (part < 1.0).then(|| Sending {
            to,
            ..made_up::sending(part)
        });
        drop(w);
        draw(&world.borrow());
        send_on(&world);
    });
}

impl World {
    fn device(&mut self, id: &str, change: impl FnOnce(&mut Device)) {
        if let Some(device) = self.known.devices.iter_mut().find(|d| d.id == id) {
            change(device);
        }
    }

    /// Two computers change places if somebody stands there already.
    fn put(&mut self, id: &str, place: Place) {
        let was = self.known.devices.clone();
        let Some(device) = self.known.device(id).cloned() else {
            return;
        };
        let there = was
            .iter()
            .find(|d| d.place == place && place != Place::Nowhere && d.id != id);
        let what = match there {
            Some(there) => {
                self.device(&there.id, |d| d.place = device.place);
                words::swapped(&device.name, &there.name)
            }
            None => words::stands_now(
                &device.name,
                words::PLACES[PLACES.iter().position(|p| *p == place).unwrap_or(4)],
            ),
        };
        self.device(id, |d| d.place = place);
        self.known.undo = Some(Undo::Moved(what, was));
    }
}
