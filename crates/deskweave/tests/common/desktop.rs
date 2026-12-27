// SPDX-License-Identifier: GPL-3.0-only

//! A session bus of the test's own, with a notification service that shows nothing.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tempfile::TempDir;
use tokio::sync::mpsc;
use zbus::connection::Builder;
use zbus::message::{Flags, Type};
use zbus::zvariant::OwnedValue;
use zbus::{Connection, Message, MessageStream};

use super::{DaemonGuard, spawn, wait_until};

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";

/// What the desktops say that they can do.
pub const PLASMA: &[&str] = &["body", "body-markup", "actions", "inline-reply"];
/// Its service has the name of the real one, which shows each `Notify` like something new.
pub const GNOME: &[&str] = &["body", "body-markup", "actions"];
pub const PLAIN: &[&str] = &["body"];

#[derive(Clone, Debug)]
pub struct Shown {
    pub id: u32,
    pub replaces: u32,
    pub app: String,
    pub title: String,
    pub body: String,
    /// Each key, and then its label.
    pub actions: Vec<String>,
    /// The bytes of the icon file at that moment.
    pub icon: Option<Vec<u8>>,
    pub source_device: String,
    pub resident: bool,
    /// It does not stay in the list of the desktop.
    pub transient: bool,
    /// 1: like most. 2: whatever else is on the screen.
    pub urgency: u8,
}

#[derive(Default)]
struct Log {
    shown: Vec<Shown>,
    closed: Vec<u32>,
    last_id: u32,
    /// The program that asked for the last pop-up.
    caller: String,
    during: Option<During>,
    /// How long the service needs to say what it can do.
    thinks: bool,
}

/// What happens once, after a pop-up is shown and before the daemon hears that.
pub enum During {
    Wait(Duration),
    /// The user presses a button.
    Press(u32, &'static str),
    /// The service leaves the bus and comes back.
    Restart,
    /// Another program answers first, says that it is the service, and that its pop-up was pressed.
    Forge,
    /// It is not shown after all.
    Refuse,
    /// From now on no pop-up can be changed. New ones are shown.
    RefuseChanges,
    /// It is shown, but nobody ever hears that.
    Silence,
}

enum Order {
    Signal(Message),
    Stop,
}

struct Service {
    orders: mpsc::UnboundedSender<Order>,
    thread: JoinHandle<()>,
}

pub struct Desktop {
    dir: TempDir,
    bus: Child,
    log: Arc<Mutex<Log>>,
    service: Option<Service>,
}

impl Desktop {
    /// Only the bus.
    pub fn without_service() -> Self {
        let dir = DaemonGuard::new_temp();
        let config = format!(
            r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
             "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
            <busconfig><type>session</type><listen>unix:path={0}/bus</listen><auth>EXTERNAL</auth>
            <servicedir>{0}</servicedir>
            <policy context="default"><allow send_destination="*" eavesdrop="true"/>
            <allow eavesdrop="true"/><allow own="*"/></policy>
            </busconfig>"#,
            dir.path().display()
        );
        let file = dir.path().join("bus.conf");
        fs::write(&file, config).expect("write bus.conf");
        Self {
            bus: bus(dir.path()),
            dir,
            log: Arc::default(),
            service: None,
        }
    }

    /// From now on the bus can start this one, as each real portal. Only who has the name already can be reached.
    pub fn knows(&self, name: &str) {
        let service = format!("[D-BUS Service]\nName={name}\nExec=/bin/false\n");
        let file = self.dir.path().join(format!("{name}.service"));
        fs::write(file, service).expect("write the service");
    }

    /// Nobody keeps a connection.
    pub fn restart_bus(&mut self) {
        self.stop_service();
        self.stop_bus();
        self.start_bus();
    }

    pub fn stop_bus(&mut self) {
        let _ = self.bus.kill();
        let _ = self.bus.wait();
        let _ = fs::remove_file(self.dir.path().join("bus"));
    }

    pub fn start_bus(&mut self) {
        self.bus = bus(self.dir.path());
    }

    /// The lock screen of KDE says this just before it takes the input.
    pub fn is_about_to_lock(&self) {
        runtime().block_on(async {
            let connection = connect(&self.address()).await.expect("the bus");
            let (to, from) = (None::<&str>, "org.kde.screensaver");
            let signal = connection.emit_signal(to, "/ScreenSaver", from, "AboutToLock", &());
            signal.await.expect("signal");
        });
    }

    /// How many programs are on the bus.
    pub fn connections(&self) -> usize {
        runtime().block_on(async {
            let connection = connect(&self.address()).await.expect("the bus");
            let answer = ask_bus(&connection, "ListNames", &()).await;
            let names = answer.expect("an answer").body().deserialize();
            let names: Vec<String> = names.expect("names");
            names.iter().filter(|name| name.starts_with(':')).count() - 1
        })
    }

    pub fn start(can: &'static [&'static str]) -> Self {
        let mut desktop = Self::without_service();
        desktop.start_service(can, true);
        desktop
    }

    pub fn address(&self) -> String {
        format!("unix:path={}/bus", self.dir.path().display())
    }

    pub fn start_service(&mut self, can: &'static [&'static str], answers: bool) {
        let (orders, receiver) = mpsc::unbounded_channel();
        let (address, log) = (self.address(), Arc::clone(&self.log));
        let (ready, is_ready) = std::sync::mpsc::channel();
        let thread = thread::spawn(move || {
            let service = serve(address, log, can, answers, receiver, ready);
            runtime().block_on(service);
        });
        is_ready.recv().expect("the service");
        self.service = Some(Service { orders, thread });
    }

    pub fn stop_service(&mut self) {
        let service = self.service.take().expect("a service");
        service.orders.send(Order::Stop).expect("it runs");
        service.thread.join().expect("the service");
    }

    /// The next service begins with this number.
    pub fn next_id(&self, id: u32) {
        self.log.lock().expect("lock").last_id = id - 1;
    }

    /// For the next pop-up.
    pub fn during(&self, during: During) {
        self.log.lock().expect("lock").during = Some(during);
    }

    /// While it does, it does not say what it can, and nothing pops up.
    pub fn thinks(&self, yes: bool) {
        self.log.lock().expect("lock").thinks = yes;
    }

    pub fn shown(&self) -> Vec<Shown> {
        self.log.lock().expect("lock").shown.clone()
    }

    pub fn closed(&self) -> Vec<u32> {
        self.log.lock().expect("lock").closed.clone()
    }

    /// Waits until so many were shown since the start, and returns the last one.
    pub fn wait_for(&self, count: usize) -> Shown {
        wait_until("the pop-up", || self.shown().len() >= count);
        let mut shown = self.shown();
        assert_eq!(shown.len(), count, "{shown:?}");
        shown.pop().expect("one")
    }

    fn signal(&self, message: Message) {
        let service = self.service.as_ref().expect("a service");
        service.orders.send(Order::Signal(message)).expect("send");
    }

    pub fn press(&self, id: u32, key: &str) {
        self.signal(signal("ActionInvoked", None, &(id, key)));
    }

    /// What lets another program come to the front. It comes before the press.
    pub fn token(&self, id: u32, token: &str) {
        self.signal(signal("ActivationToken", None, &(id, token)));
    }

    pub fn reply(&self, id: u32, text: &str) {
        self.signal(signal("NotificationReplied", None, &(id, text)));
    }

    /// 1: timed out. 2: by the user.
    pub fn close(&self, id: u32, reason: u32) {
        self.signal(signal("NotificationClosed", None, &(id, reason)));
    }

    /// What another program on the bus can try, straight to the daemon.
    pub fn press_from_another_program(&self, id: u32, key: &str) {
        self.send_from_another_program(&signal("ActionInvoked", Some(self.caller()), &(id, key)));
    }

    /// As if the service was gone.
    pub fn another_program_plays_the_bus(&self) {
        let bus = "org.freedesktop.DBus";
        let message = Message::signal("/org/freedesktop/DBus", bus, "NameOwnerChanged");
        let message = message.and_then(|m| m.destination(self.caller())?.build(&(NAME, "x", "")));
        self.send_from_another_program(&message.expect("a signal"));
    }

    fn caller(&self) -> String {
        self.log.lock().expect("lock").caller.clone()
    }

    fn send_from_another_program(&self, message: &Message) {
        runtime().block_on(async {
            let connection = connect(&self.address()).await.expect("the bus");
            connection.send(message).await.expect("send");
            ask_bus(&connection, "GetId", &()).await.expect("an answer"); // it has the one before
        });
    }

    /// Whether the daemon still has the connection that it showed the last pop-up with.
    pub fn is_connected(&self) -> bool {
        runtime().block_on(async {
            let connection = connect(&self.address()).await.expect("the bus");
            let answer = ask_bus(&connection, "NameHasOwner", &self.caller()).await;
            let answer = answer.expect("an answer");
            answer.body().deserialize().expect("yes or no")
        })
    }
}

/// Returns when it takes connections.
fn bus(dir: &Path) -> Child {
    let mut cmd = Command::new("dbus-daemon");
    cmd.arg(format!("--config-file={}", dir.join("bus.conf").display()))
        .args(["--nofork", "--nopidfile"])
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .stdin(Stdio::null());
    let bus = spawn(&mut cmd);
    let address = format!("unix:path={}/bus", dir.display());
    wait_until("the bus", || runtime().block_on(connect(&address)).is_ok());
    bus
}

pub async fn connect(address: &str) -> zbus::Result<Connection> {
    Builder::address(address)?.build().await
}

pub async fn ask_bus<B>(connection: &Connection, method: &str, body: &B) -> zbus::Result<Message>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    let bus = "org.freedesktop.DBus";
    let call = connection.call_method(Some(bus), "/", None::<&str>, method, body);
    call.await
}

impl Drop for Desktop {
    fn drop(&mut self) {
        self.thinks(false); // else the service does not end when a test fails
        if let Some(service) = self.service.take() {
            let _ = service.orders.send(Order::Stop);
            let _ = service.thread.join();
        }
        let _ = self.bus.kill();
        let _ = self.bus.wait();
    }
}

pub fn runtime() -> tokio::runtime::Runtime {
    let mut builder = tokio::runtime::Builder::new_current_thread();
    builder.enable_all().build().expect("runtime")
}

fn signal<B>(member: &str, to: Option<String>, body: &B) -> Message
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    let mut message = Message::signal(PATH, NAME, member).expect("a signal");
    if let Some(to) = to {
        message = message.destination(to).expect("a name");
    }
    message.build(body).expect("a body")
}

async fn serve(
    address: String,
    log: Arc<Mutex<Log>>,
    can: &'static [&'static str],
    answers: bool,
    mut orders: mpsc::UnboundedReceiver<Order>,
    ready: std::sync::mpsc::Sender<()>,
) {
    let builder = Builder::address(address.as_str()).expect("the address");
    let builder = builder.name(NAME).expect("the name");
    let connection = builder.build().await.expect("the bus");
    let mut stream = MessageStream::from(&connection);
    ready.send(()).expect("the test waits");
    loop {
        let next = std::future::poll_fn(|cx| {
            use zbus::export::futures_core::Stream;
            std::pin::Pin::new(&mut stream).poll_next(cx)
        });
        tokio::select! {
            message = next => {
                let Some(Ok(message)) = message else { return };
                if message.message_type() == Type::MethodCall && answers {
                    handle(&connection, &log, can, &address, &message).await;
                }
            }
            order = orders.recv() => match order {
                Some(Order::Signal(message)) => connection.send(&message).await.expect("send"),
                Some(Order::Stop) | None => return,
            },
        }
    }
}

type Arguments = (
    String,
    u32,
    String,
    String,
    String,
    Vec<String>,
    HashMap<String, OwnedValue>,
    i32,
);

async fn handle(
    connection: &Connection,
    log: &Mutex<Log>,
    can: &[&str],
    address: &str,
    message: &Message,
) {
    let (header, body) = (message.header(), message.body());
    let member = header.member().map(|m| m.to_string()).unwrap_or_default();
    match member.as_str() {
        "GetCapabilities" => {
            while log.lock().expect("lock").thinks {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            connection.reply(&header, &can).await.expect("reply");
        }
        "GetServerInformation" => {
            let name = if can == GNOME { "gnome-shell" } else { "test" };
            let about = (name, "", "1", "1.2");
            connection.reply(&header, &about).await.expect("reply");
        }
        "Notify" => {
            let arguments: Arguments = body.deserialize().expect("the arguments of Notify");
            let (app, replaces, icon_name, title, text, actions, hints, expires) = arguments;
            let hint = |name: &str| {
                hints
                    .get(name)
                    .and_then(|v| v.downcast_ref::<String>().ok())
            };
            // Else a desktop shows a grey sign beside our name.
            let entry = hint("desktop-entry").unwrap_or_default();
            let ours = ("deskweave", "deskweave", -1);
            assert_eq!((icon_name.as_str(), entry.as_str(), expires), ours);
            let source = hint("x-kdeconnect-source-device").unwrap_or_default();
            let is_set = |name| {
                hints
                    .get(name)
                    .is_some_and(|h| h.downcast_ref() == Ok(true))
            };
            let urgency = hints.get("urgency").map(|u| u.downcast_ref::<u8>());
            let urgency = urgency.expect("how urgent it is").expect("a byte");
            assert!(
                urgency == 1 || urgency == 2 && source.is_empty(),
                "{urgency}"
            );
            let (id, during) = {
                let mut log = log.lock().expect("lock");
                if replaces == 0 {
                    log.last_id += 1;
                }
                let id = if replaces == 0 { log.last_id } else { replaces };
                log.caller = header.sender().expect("a sender").to_string();
                log.shown.push(Shown {
                    id,
                    replaces,
                    app,
                    title,
                    body: text,
                    actions,
                    icon: hint("image-path").map(|path| fs::read(path).expect("the icon")),
                    source_device: source,
                    urgency,
                    resident: is_set("resident"),
                    transient: is_set("transient"),
                });
                let during = log.during.take();
                if let Some(During::RefuseChanges) = during {
                    log.during = Some(During::RefuseChanges);
                }
                (id, during)
            };
            // To try the tests with a slow desktop.
            if let Ok(ms) = std::env::var("DESKWEAVE_TEST_SLOW_DESKTOP") {
                tokio::time::sleep(Duration::from_millis(ms.parse().expect("ms"))).await;
            }
            match during {
                None => {}
                Some(During::Wait(time)) => tokio::time::sleep(time).await,
                Some(During::Press(id, key)) => {
                    let press = signal("ActionInvoked", None, &(id, key));
                    connection.send(&press).await.expect("send");
                }
                Some(During::Restart) => {
                    connection.release_name(NAME).await.expect("release");
                    connection.request_name(NAME).await.expect("request");
                }
                Some(During::Forge) => {
                    let other = connect(address).await.expect("the bus");
                    other.reply(&header, &(id + 1)).await.expect("send");
                    // And to the next question, that it is the service.
                    let next = header.primary().serial_num().checked_add(1);
                    let name = other.unique_name().expect("a name").as_str();
                    let lie = Message::method_return(&header).expect("a reply");
                    let lie = lie.reply_serial(next).build(&name).expect("a reply");
                    other.send(&lie).await.expect("send");
                    let caller = header.sender().map(ToString::to_string);
                    for key in ["look", "show"] {
                        let press = signal("ActionInvoked", caller.clone(), &(id + 1, key));
                        other.send(&press).await.expect("send");
                    }
                    ask_bus(&other, "GetId", &()).await.expect("an answer");
                }
                Some(During::Silence) => return,
                Some(During::RefuseChanges) if replaces == 0 => {}
                Some(During::Refuse | During::RefuseChanges) => {
                    tokio::time::sleep(A_MOMENT).await;
                    let (name, why) = ("org.example.No", &"no");
                    let refusal = connection.reply_error(&header, name, why);
                    return refusal.await.expect("reply");
                }
            }
            connection.reply(&header, &id).await.expect("reply");
        }
        "CloseNotification" => {
            let flags = message.primary_header().flags();
            assert!(flags.contains(Flags::NoReplyExpected));
            let id: u32 = body.deserialize().expect("a number");
            log.lock().expect("lock").closed.push(id);
            let closed = signal("NotificationClosed", None, &(id, 3u32));
            connection.send(&closed).await.expect("send");
        }
        other => panic!("unexpected call {other}"),
    }
}

/// Longer than the daemon needs to show or to send something that it must not.
pub const A_MOMENT: Duration = Duration::from_millis(300);
