// SPDX-License-Identifier: GPL-3.0-only

//! A panel that shows icons, of the test's own.

use std::collections::HashMap;

use tokio::runtime::Runtime;
use zbus::zvariant::{DynamicType, OwnedValue, Value};
use zbus::{Connection, Message, MessageStream};

use super::desktop::{A_MOMENT, Desktop, ask_bus, connect, runtime};
use super::{WAIT_TIMEOUT, wait_until};

pub const ITEM: &str = "org.kde.StatusNotifierItem";
pub const ITEM_PATH: &str = "/StatusNotifierItem";
pub const MENU: &str = "com.canonical.dbusmenu";
pub const MENU_PATH: &str = "/MenuBar";
pub const WATCHER: &str = "org.kde.StatusNotifierWatcher";

/// A panel that shows icons.
pub struct Panel {
    pub runtime: Runtime,
    pub connection: Connection,
    /// The name of the icon that has come last.
    pub icon: String,
}

pub type Items = Vec<(i32, HashMap<String, OwnedValue>, Vec<OwnedValue>)>;

impl Panel {
    /// Waits until the icon has come.
    pub fn start(desktop: &Desktop) -> Self {
        let runtime = runtime();
        let connection = runtime.block_on(connect(&desktop.address()));
        let connection = connection.expect("the bus");
        let mut panel = Self {
            connection,
            runtime,
            icon: String::new(),
        };
        panel.take_name();
        panel
    }

    pub fn take_name(&mut self) {
        let mut messages = self.messages();
        let name = self.connection.request_name(WATCHER);
        self.runtime.block_on(name).expect("the name");
        self.wait_for_icon(&mut messages);
    }

    /// All that come from now on. One that nobody reads would stop the connection.
    pub fn messages(&self) -> MessageStream {
        MessageStream::from(&self.connection)
    }

    pub fn next(&self, messages: &mut MessageStream) -> Message {
        self.runtime.block_on(async {
            let next = tokio::time::timeout(WAIT_TIMEOUT, next(messages)).await;
            next.expect("a message")
        })
    }

    pub fn wait_for_icon(&mut self, messages: &mut MessageStream) {
        loop {
            let message = self.next(messages);
            let header = message.header();
            if header
                .member()
                .is_some_and(|m| m == "RegisterStatusNotifierItem")
            {
                let name: String = message.body().deserialize().expect("a name");
                assert_eq!(header.sender().expect("a sender").as_str(), name);
                self.icon = name;
                return;
            }
        }
    }

    pub fn call<B>(
        &self,
        path: &str,
        interface: &str,
        method: &str,
        body: &B,
    ) -> zbus::Result<Message>
    where
        B: serde::Serialize + DynamicType,
    {
        let (icon, interface) = (self.icon.as_str(), Some(interface));
        let call = (self.connection).call_method(Some(icon), path, interface, method, body);
        self.runtime.block_on(async {
            let answer = tokio::time::timeout(WAIT_TIMEOUT, call).await;
            answer.expect("an answer")
        })
    }

    pub fn properties(&self, path: &str, interface: &str) -> HashMap<String, OwnedValue> {
        let all = self.call(
            path,
            "org.freedesktop.DBus.Properties",
            "GetAll",
            &interface,
        );
        all.expect("all").body().deserialize().expect("properties")
    }

    pub fn property(&self, name: &str) -> OwnedValue {
        let get = (ITEM, name);
        let property = self.call(ITEM_PATH, "org.freedesktop.DBus.Properties", "Get", &get);
        let property = property.expect("it").body().deserialize::<OwnedValue>();
        property.expect("a property")
    }

    pub fn hint(&self) -> String {
        type Tip = (String, Vec<(i32, i32, Vec<u8>)>, String, String);
        let tip = Tip::try_from(self.property("ToolTip")).expect("a hint");
        assert_eq!((tip.0.as_str(), tip.2.as_str()), ("", "Deskweave"));
        tip.3
    }

    pub fn items(&self) -> Items {
        type Layout = (u32, (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>));
        let layout = self.call(MENU_PATH, MENU, "GetLayout", &(0, -1, Vec::<&str>::new()));
        let layout = layout.expect("a layout").body().deserialize::<Layout>();
        let (_, (id, properties, items)) = layout.expect("a layout");
        assert_eq!(id, 0);
        assert_eq!(text(&properties, "children-display"), "submenu");
        let item = |item: OwnedValue| item.try_into().expect("an item");
        items.into_iter().map(item).collect()
    }

    /// The menu without its lines.
    pub fn labels(&self) -> Vec<String> {
        let items = self.items().into_iter();
        let items = items.filter(|item| text(&item.1, "type") != "separator");
        items.map(|item| text(&item.1, "label")).collect()
    }

    pub fn wait_for_item(&self, label: &str) -> i32 {
        let mut id = 0;
        wait_until(label, || {
            let items = self.items();
            let item = items.iter().find(|item| text(&item.1, "label") == label);
            id = item.map_or(0, |item| item.0);
            item.is_some()
        });
        id
    }

    pub fn event(&self, id: i32, event: &str) {
        let event = (id, event, Value::from(0), 0u32);
        let answer = self.call(MENU_PATH, MENU, "Event", &event);
        answer.expect("an answer");
    }

    pub fn click(&self, label: &str) {
        self.event(self.wait_for_item(label), "clicked");
    }
}

/// How often a panel is told to draw the icon again.
pub struct NewIcons(Runtime, MessageStream);

impl NewIcons {
    pub fn start(desktop: &Desktop) -> Self {
        let runtime = runtime();
        let messages = runtime.block_on(async {
            let connection = connect(&desktop.address()).await.expect("the bus");
            let rule = ask_bus(&connection, "AddMatch", &"member='NewIcon'").await;
            rule.expect("an answer");
            MessageStream::from(connection)
        });
        Self(runtime, messages)
    }

    pub fn count(self) -> usize {
        let Self(runtime, mut messages) = self;
        runtime.block_on(async {
            let mut count = 0;
            while let Ok(message) = tokio::time::timeout(A_MOMENT, next(&mut messages)).await {
                let header = message.header();
                count += usize::from(header.member().is_some_and(|m| m == "NewIcon"));
            }
            count
        })
    }
}

async fn next(messages: &mut MessageStream) -> Message {
    let next = std::future::poll_fn(|cx| {
        use zbus::export::futures_core::Stream;
        std::pin::Pin::new(&mut *messages).poll_next(cx)
    });
    next.await.expect("the bus").expect("sound")
}

pub fn text(properties: &HashMap<String, OwnedValue>, name: &str) -> String {
    let text = properties.get(name).and_then(|v| v.downcast_ref().ok());
    text.unwrap_or_default()
}
