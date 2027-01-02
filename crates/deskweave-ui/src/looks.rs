// SPDX-License-Identifier: GPL-3.0-only
//! How the desktop looks: light or dark, its colour, its font, how fast things blink and click, and which buttons an app has
//! on GNOME. The portal says it, and says at once when it changes. Slint hears it from here, as it would bring the connection
//! of `zbus` along.
use std::convert::Infallible;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use deskweave_core::bus::{
    Address, BUS_NAME, PATH, PORTAL, bus_address, call, is_from, new_owner, reply_to, serial,
};
use deskweave_core::dbus_thread::Connection;
use i_slint_backend_winit::{DesktopSetting, set_desktop_settings_source};
use zbus::Message;
use zbus::message::Type;
use zbus::zvariant::Value;

use deskweave_ui::{Frame, Shape, state::Act};
use slint::ComponentHandle;

use crate::{Desk, frame, in_window, later};

const INTERFACE: &str = "org.freedesktop.portal.Settings";
const SETTINGS: [(&str, &str); 9] = [
    ("org.freedesktop.appearance", "color-scheme"),
    ("org.freedesktop.appearance", "accent-color"),
    ("org.gnome.desktop.interface", "font-name"),
    ("org.gnome.desktop.interface", "cursor-blink"),
    ("org.gnome.desktop.interface", "cursor-blink-time"),
    ("org.gnome.desktop.peripherals.mouse", "double-click"),
    ("org.kde.kdeglobals.KDE", "DoubleClickInterval"),
    ("org.gnome.desktop.wm.preferences", "button-layout"),
    (
        "org.gnome.desktop.wm.preferences",
        "action-double-click-titlebar",
    ),
];

/// Before the first window. The thread sleeps until the desktop says something.
pub fn follow() {
    set_desktop_settings_source(|desktop| {
        let hears = desktop.clone();
        let follow = move || {
            // Other desktops have these settings, too, where they mean nothing.
            let is_gnome = frame::of_this_desktop() == Some(frame::GNOME);
            let hear = |heard| match heard {
                Heard::Setting(setting) => hears.tell(setting),
                Heard::Buttons(_) | Heard::Twice(_) if !is_gnome => {}
                Heard::Buttons(layout) => {
                    tell_line(|line| line.shape = Some(frame::gnome(&layout)))
                }
                Heard::Twice(action) => tell_line(|line| line.twice = Some(frame::twice(&action))),
                Heard::All => hears.is_known(),
            };
            if let Ok(path) = bus_address() {
                let _ = listen(&path, hear);
            }
            // Without a bus nobody can say it.
            hears.is_known();
        };
        let thread = std::thread::Builder::new().name("looks".to_owned());
        if thread.spawn(follow).is_err() {
            desktop.is_known();
        }
    });
}

/// What was told of the line on top, and is not there yet.
pub(super) struct Line {
    pub shape: Option<Shape>,
    twice: Option<Act>,
    /// The app is going to look here.
    comes: bool,
}
static LINE: Mutex<Line> = Mutex::new(Line {
    shape: None,
    twice: None,
    comes: false,
});

/// A desktop can change them without a pause. If each change drew the page, the app would hear nothing else, and end.
pub(super) fn tell_line(tell: impl FnOnce(&mut Line)) {
    let mut line = LINE.lock().unwrap_or_else(PoisonError::into_inner);
    tell(&mut line);
    if !std::mem::replace(&mut line.comes, true) {
        in_window(see_line);
    }
}

fn see_line(desk: &mut Desk) {
    let mut line = LINE.lock().unwrap_or_else(PoisonError::into_inner);
    let (shape, twice) = (line.shape.take(), line.twice.take());
    line.comes = shape.is_some() || twice.is_some();
    if line.comes {
        later(Duration::from_millis(200), see_line);
    }
    desk.twice = twice.unwrap_or(desk.twice);
    if let Some((app, shape)) = desk.app.upgrade().zip(shape)
        && app.global::<Frame>().get_shape() != shape
    {
        frame::put(&app, shape);
        // Another button may lie under the pointer now.
        app.invoke_shifted();
    }
}

#[derive(Debug, PartialEq)]
enum Heard {
    Setting(DesktopSetting),
    /// Which buttons GNOME wants, and what a double click on the line does there.
    Buttons(String),
    Twice(String),
    /// The portal has answered all questions, or there is none.
    All,
}

/// A question to the portal that has no answer yet.
#[derive(Clone, Copy)]
struct Asked {
    serial: u32,
    method: &'static str,
    /// Which setting.
    at: usize,
}

const ONE: &str = "ReadOne";
const UNKNOWN: &str = "org.freedesktop.DBus.Error.UnknownMethod";

fn ask(bus: &mut Connection, method: &'static str, at: usize) -> Result<Asked, String> {
    let question = call(PORTAL, PATH, INTERFACE, method, &SETTINGS[at]);
    bus.send(&question)?;
    let serial = serial(&question);
    Ok(Asked { serial, method, at })
}

fn ask_all(bus: &mut Connection) -> Result<Vec<Asked>, String> {
    (0..SETTINGS.len()).map(|at| ask(bus, ONE, at)).collect()
}

/// Until the bus is gone.
fn listen(path: &Address, mut hear: impl FnMut(Heard)) -> Result<Infallible, String> {
    let mut bus = Connection::open(path)?;
    bus.watch_name(PORTAL)?;
    // Before the questions, so that no change is missed.
    bus.watch(&format!(
        "type='signal',sender='{PORTAL}',path='{PATH}',interface='{INTERFACE}',member='SettingChanged'"
    ))?;
    let mut portal = bus.owner(PORTAL).ok();
    // They start the portal if it does not run.
    let mut asked = ask_all(&mut bus)?;
    loop {
        let message = bus.next(None)?;
        if let Some(new) = new_owner(&message, PORTAL) {
            portal = new;
            // It came late, or again. If the questions have started it, it has them already.
            if portal.is_some() && asked.is_empty() {
                asked = ask_all(&mut bus)?;
            }
            continue;
        }
        // Any program can send us anything.
        let is_portal = portal.as_deref().is_some_and(|it| is_from(&message, it));
        if !is_portal && !is_from(&message, BUS_NAME) {
            continue;
        }
        let reply = |asked: &Asked| Some((*asked, reply_to(asked.serial, None, &message)?));
        if let Some((question, said)) = asked.iter().find_map(reply) {
            asked.retain(|it| it.serial != question.serial);
            match said {
                Ok(()) => tell(question.at, message.body().deserialize(), &mut hear),
                // A portal before 1.15, as in Ubuntu 22.04.
                Err(e) if e == UNKNOWN && question.method == ONE => {
                    asked.push(ask(&mut bus, "Read", question.at)?);
                }
                Err(_) => {}
            }
            if asked.is_empty() {
                hear(Heard::All);
            }
        } else if is_portal && is_change(&message) {
            let body = message.body();
            let Ok((group, key, value)) = body.deserialize::<(&str, &str, Value<'_>)>() else {
                continue;
            };
            if let Some(at) = SETTINGS.iter().position(|it| *it == (group, key)) {
                tell(at, Ok(value), &mut hear);
            }
        }
    }
}

fn is_change(message: &Message) -> bool {
    message.message_type() == Type::Signal
        && (message.header().member()).is_some_and(|it| it == "SettingChanged")
}

fn tell(at: usize, value: zbus::Result<Value<'_>>, hear: &mut impl FnMut(Heard)) {
    if let Some(heard) = value.ok().and_then(|value| heard(at, value)) {
        hear(heard);
    }
}

fn heard(at: usize, mut value: Value<'_>) -> Option<Heard> {
    // `Read` wraps it once more.
    while let Value::Value(inner) = value {
        value = *inner;
    }
    Some(Heard::Setting(match (at, value) {
        (0, Value::U32(scheme)) => DesktopSetting::ColorScheme(scheme),
        (1, value) => {
            let (red, green, blue) = value.downcast_ref().ok()?;
            DesktopSetting::AccentColor(red, green, blue)
        }
        (2, Value::Str(name)) => DesktopSetting::FontName(name.to_string()),
        (3, Value::Bool(blinks)) => DesktopSetting::CursorBlink(blinks),
        (4, value) => DesktopSetting::CursorBlinkTime(number(&value)?),
        (5 | 6, value) => DesktopSetting::DoubleClick(number(&value)?),
        (7, Value::Str(layout)) => return Some(Heard::Buttons(layout.to_string())),
        (8, Value::Str(action)) => return Some(Heard::Twice(action.to_string())),
        _ => return None,
    }))
}

/// KDE says each one as a text.
fn number(value: &Value<'_>) -> Option<i32> {
    match value {
        Value::I32(number) => Some(*number),
        Value::Str(text) => text.trim().parse().ok(),
        _ => None,
    }
}

#[cfg(test)]
pub mod tests {
    use std::path::PathBuf;
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
    use std::time::Duration;

    use zbus::zvariant::OwnedValue;

    use super::*;

    pub struct Bus(Child, String, PathBuf);

    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
            let _ = std::fs::remove_dir_all(&self.2);
        }
    }

    /// A bus that no other program knows. It has no folder with services: `--session` always has the one of the system, and
    /// would start the real portal of this computer.
    pub fn bus() -> Bus {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let folder = format!("deskweave-looks-{}-{count}", std::process::id());
        let folder = std::env::temp_dir().join(folder);
        std::fs::create_dir_all(&folder).expect("a folder");
        let rules = format!(
            r#"<busconfig><type>session</type><listen>unix:path={}/bus</listen><auth>EXTERNAL</auth>
            <policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/>
            <allow own="*"/></policy></busconfig>"#,
            folder.display()
        );
        let file = folder.join("bus.conf");
        std::fs::write(&file, rules).expect("written");
        let mut bus = Command::new("dbus-daemon");
        bus.arg(format!("--config-file={}", file.display()));
        bus.args(["--print-address", "--nofork"])
            .stdout(Stdio::piped());
        let mut bus = bus.spawn().expect("dbus-daemon");
        let mut address = String::new();
        let said = bus.stdout.take().expect("piped");
        std::io::BufRead::read_line(&mut std::io::BufReader::new(said), &mut address)
            .expect("read");
        Bus(bus, address.trim().to_owned(), folder)
    }

    impl Bus {
        pub fn path(&self) -> Address {
            self.2.join("bus").into()
        }

        pub fn address(&self) -> &str {
            &self.1
        }

        fn follows(&self) -> Receiver<Heard> {
            let (path, (tell, hear)) = (self.path(), channel());
            std::thread::spawn(move || {
                let _ = listen(&path, |heard| drop(tell.send(heard)));
            });
            hear
        }

        fn program(&self) -> zbus::Connection {
            let program = zbus::connection::Builder::address(&*self.1).expect("an address");
            zbus::block_on(program.build()).expect("connected")
        }

        /// A desktop that is dark, or whatever this number means.
        fn portal(&self, scheme: u32, is_old: bool) -> zbus::Connection {
            let portal = zbus::connection::Builder::address(&*self.1).expect("an address");
            let portal = portal.name(PORTAL).expect("a name");
            let portal = match is_old {
                true => portal.serve_at(PATH, Old(scheme)),
                false => portal.serve_at(PATH, New(scheme)),
            };
            zbus::block_on(portal.expect("a path").build()).expect("a portal")
        }
    }

    fn answer(scheme: u32, group: &str, key: &str) -> zbus::fdo::Result<OwnedValue> {
        let value = match (group, key) {
            ("org.freedesktop.appearance", "color-scheme") => Value::U32(scheme),
            ("org.freedesktop.appearance", "accent-color") => Value::from((0.5, 0.25, 1.0)),
            ("org.gnome.desktop.interface", "font-name") => "Sans 11".into(),
            ("org.gnome.desktop.interface", "cursor-blink") => false.into(),
            ("org.gnome.desktop.interface", "cursor-blink-time") => 1000.into(),
            ("org.kde.kdeglobals.KDE", "DoubleClickInterval") => "300".into(),
            ("org.gnome.desktop.wm.preferences", "button-layout") => "close:".into(),
            ("org.gnome.desktop.wm.preferences", "action-double-click-titlebar") => "none".into(),
            _ => return Err(zbus::fdo::Error::Failed("no such setting".into())),
        };
        Ok(value.try_into().expect("no handle"))
    }

    struct New(u32);

    #[zbus::interface(name = "org.freedesktop.portal.Settings")]
    impl New {
        fn read_one(&self, group: &str, key: &str) -> zbus::fdo::Result<OwnedValue> {
            answer(self.0, group, key)
        }
    }

    struct Old(u32);

    #[zbus::interface(name = "org.freedesktop.portal.Settings")]
    impl Old {
        fn read(&self, group: &str, key: &str) -> zbus::fdo::Result<OwnedValue> {
            let value = Value::from(answer(self.0, group, key)?);
            Ok(Value::Value(Box::new(value)).try_into().expect("no handle"))
        }
    }

    fn change(from: &zbus::Connection, to: Option<&str>, scheme: u32) {
        let body = (
            "org.freedesktop.appearance",
            "color-scheme",
            Value::U32(scheme),
        );
        let told = from.emit_signal(to, PATH, INTERFACE, "SettingChanged", &body);
        zbus::block_on(told).expect("told");
    }

    const SOON: Duration = Duration::from_secs(10);

    fn scheme(number: u32) -> Heard {
        Heard::Setting(DesktopSetting::ColorScheme(number))
    }

    /// What it hears until the portal has said all, in the order of [`of`]: the portal of the test answers as it likes.
    fn all(hear: &Receiver<Heard>) -> Vec<Heard> {
        let heard = std::iter::from_fn(|| match hear.recv_timeout(SOON) {
            Ok(Heard::All) => None,
            Ok(heard) => Some(heard),
            Err(e) => panic!("the portal did not answer: {e}"),
        });
        let mut heard: Vec<_> = heard.collect();
        let kind = |it: &Heard| {
            let setting = match it {
                Heard::Setting(setting) => Some(std::mem::discriminant(setting)),
                _ => None,
            };
            (std::mem::discriminant(it), setting)
        };
        heard.sort_by_key(|it| of(0).iter().position(|other| kind(other) == kind(it)));
        heard
    }

    fn of(number: u32) -> Vec<Heard> {
        let settings = [
            DesktopSetting::ColorScheme(number),
            DesktopSetting::AccentColor(0.5, 0.25, 1.0),
            DesktopSetting::FontName("Sans 11".into()),
            DesktopSetting::CursorBlink(false),
            DesktopSetting::CursorBlinkTime(1000),
            DesktopSetting::DoubleClick(300),
        ];
        let line = [Heard::Buttons("close:".into()), Heard::Twice("none".into())];
        settings
            .map(Heard::Setting)
            .into_iter()
            .chain(line)
            .collect()
    }

    #[test]
    fn it_says_all_and_then_each_change_also_of_an_old_portal() {
        for is_old in [false, true] {
            let bus = bus();
            let portal = bus.portal(1, is_old);
            let hear = bus.follows();
            assert_eq!(all(&hear), of(1), "{is_old}");
            change(&portal, None, 2);
            assert_eq!(hear.recv_timeout(SOON), Ok(scheme(2)));
            let (group, key) = ("org.gnome.desktop.wm.preferences", "button-layout");
            let body = (group, key, Value::from(":close"));
            let told = portal.emit_signal(None::<&str>, PATH, INTERFACE, "SettingChanged", &body);
            zbus::block_on(told).expect("told");
            let heard = Heard::Buttons(":close".into());
            assert_eq!(hear.recv_timeout(SOON), Ok(heard));
        }
    }

    #[test]
    fn a_portal_that_comes_late_or_again_is_asked_then() {
        let bus = bus();
        let hear = bus.follows();
        // The windows need not wait for one that is missing.
        assert!(all(&hear).is_empty());
        for number in [1, 2] {
            let portal = bus.portal(number, false);
            assert_eq!(all(&hear), of(number));
            change(&portal, None, 0);
            assert_eq!(hear.recv_timeout(SOON), Ok(scheme(0)));
            zbus::block_on(portal.close()).expect("closed");
        }
    }

    #[test]
    fn one_that_talks_without_a_pause_is_heard_to_the_end_and_a_stranger_never() {
        let bus = bus();
        let portal = bus.portal(0, false);
        let hear = bus.follows();
        assert_eq!(all(&hear), of(0));
        let stranger = bus.program();
        // Everybody can see who is on the bus.
        let names = zbus::block_on(zbus::fdo::DBusProxy::new(&stranger)).expect("the bus");
        let names = zbus::block_on(names.list_names()).expect("names");
        let me = stranger.unique_name().expect("a name").as_str();
        for name in names.iter().filter(|name| name.starts_with(':')) {
            // It says that it is the portal now.
            let (path, member) = ("/org/freedesktop/DBus", "NameOwnerChanged");
            let (to, says) = (Some(name.as_str()), (PORTAL, "", me));
            let told = stranger.emit_signal(to, path, BUS_NAME, member, &says);
            zbus::block_on(told).expect("told");
            change(&stranger, Some(name.as_str()), 99);
        }
        for number in 0..5000 {
            change(&portal, None, number % 3);
        }
        // Something that is no setting, and one of the wrong kind.
        let odd = (
            "org.freedesktop.appearance",
            "color-scheme",
            Value::from("dark"),
        );
        for body in [odd, ("a", "b", 1u32.into())] {
            let told = portal.emit_signal(None::<&str>, PATH, INTERFACE, "SettingChanged", &body);
            zbus::block_on(told).expect("told");
        }
        change(&portal, None, 7);
        for number in (0..5000).map(|number| number % 3).chain([7]) {
            assert_eq!(hear.recv_timeout(SOON), Ok(scheme(number)));
        }
        let end = hear.recv_timeout(Duration::from_millis(200));
        assert_eq!(end, Err(RecvTimeoutError::Timeout));
        drop(bus);
        // Without the bus the thread ends.
        let end = hear.recv_timeout(SOON);
        assert_eq!(end, Err(RecvTimeoutError::Disconnected));
    }
}
