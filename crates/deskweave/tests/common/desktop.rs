// SPDX-License-Identifier: GPL-3.0-only

//! A session bus of the test's own, with a notification service that shows nothing.

use std::collections::HashMap;
use std::fs;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tempfile::TempDir;
use tokio::sync::mpsc;
use zbus::connection::Builder;
use zbus::message::Type;
use zbus::zvariant::OwnedValue;
use zbus::{Connection, Message, MessageStream};

use super::{DaemonGuard, wait_until};

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";

/// What the desktops say that they can do.
pub const PLASMA: &[&str] = &["body", "body-markup", "actions", "inline-reply"];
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
}

#[derive(Default)]
struct Log {
    shown: Vec<Shown>,
    closed: Vec<u32>,
    last_id: u32,
    /// The program that asked for the last pop-up.
    caller: String,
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
            <policy context="default"><allow send_destination="*" eavesdrop="true"/>
            <allow eavesdrop="true"/><allow own="*"/></policy>
            </busconfig>"#,
            dir.path().display()
        );
        let file = dir.path().join("bus.conf");
        fs::write(&file, config).expect("write bus.conf");
        let bus = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", file.display()))
            .args(["--nofork", "--nopidfile"])
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .stdin(Stdio::null())
            .spawn()
            .expect("this test needs dbus-daemon");
        let desktop = Self {
            dir,
            bus,
            log: Arc::default(),
            service: None,
        };
        let socket = desktop.dir.path().join("bus");
        wait_until("the bus", || socket.exists());
        desktop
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

    pub fn reply(&self, id: u32, text: &str) {
        self.signal(signal("NotificationReplied", None, &(id, text)));
    }

    /// 1: timed out. 2: by the user.
    pub fn close(&self, id: u32, reason: u32) {
        self.signal(signal("NotificationClosed", None, &(id, reason)));
    }

    /// What another program on the bus can try, straight to the daemon.
    pub fn press_from_another_program(&self, id: u32, key: &str) {
        let caller = self.log.lock().expect("lock").caller.clone();
        let message = signal("ActionInvoked", Some(caller), &(id, key));
        let address = self.address();
        runtime().block_on(async {
            let builder = Builder::address(address.as_str()).expect("the address");
            let connection = builder.build().await.expect("the bus");
            connection.send(&message).await.expect("send");
            // An answer, so the bus has the one before.
            let bus = "org.freedesktop.DBus";
            let ping = connection.call_method(Some(bus), "/", None::<&str>, "GetId", &());
            let _ = ping.await;
        });
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        if let Some(service) = self.service.take() {
            let _ = service.orders.send(Order::Stop);
            let _ = service.thread.join();
        }
        let _ = self.bus.kill();
        let _ = self.bus.wait();
    }
}

fn runtime() -> tokio::runtime::Runtime {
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
                    handle(&connection, &log, can, &message).await;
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

async fn handle(connection: &Connection, log: &Mutex<Log>, can: &[&str], message: &Message) {
    let (header, body) = (message.header(), message.body());
    let member = header.member().map(|m| m.to_string()).unwrap_or_default();
    match member.as_str() {
        "GetCapabilities" => connection.reply(&header, &can).await.expect("reply"),
        "Notify" => {
            let arguments: Arguments = body.deserialize().expect("the arguments of Notify");
            let (app, replaces, icon_name, title, text, actions, hints, expires) = arguments;
            assert_eq!((icon_name.as_str(), expires), ("", -1));
            let hint = |name: &str| {
                hints
                    .get(name)
                    .and_then(|v| v.downcast_ref::<String>().ok())
            };
            assert!(
                hints
                    .get("urgency")
                    .is_some_and(|u| u.downcast_ref::<u8>() == Ok(1))
            );
            let id = {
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
                    source_device: hint("x-kdeconnect-source-device").unwrap_or_default(),
                    resident: hints
                        .get("resident")
                        .is_some_and(|r| r.downcast_ref() == Ok(true)),
                });
                id
            };
            connection.reply(&header, &id).await.expect("reply");
        }
        "CloseNotification" => {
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
