// SPDX-License-Identifier: GPL-3.0-only

//! Hyprland tells when the screen is unlocked (`hyprland_lock_notify_v1`). By hand, as a generator makes four times as much of it.

use std::ffi::CString;
use std::os::fd::OwnedFd;
use std::sync::Arc;

use wayland_client::backend::protocol::{
    ANONYMOUS_INTERFACE, Argument, ArgumentType, Interface, Message, MessageDesc,
};
use wayland_client::backend::{Backend, ObjectData, ObjectId};
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::{Connection, Proxy};

pub const NAME: &str = "hyprland_lock_notifier_v1";

const fn message(name: &'static str, signature: &'static [ArgumentType]) -> MessageDesc {
    MessageDesc {
        name,
        signature,
        since: 1,
        is_destructor: false,
        child_interface: None,
        arg_interfaces: &[],
    }
}

const DESTROY: MessageDesc = MessageDesc {
    is_destructor: true,
    ..message("destroy", &[])
};

static NOTIFIER: Interface = Interface {
    name: NAME,
    version: 1,
    requests: &[
        DESTROY,
        MessageDesc {
            child_interface: Some(&NOTIFICATION),
            ..message("get_lock_notification", &[ArgumentType::NewId])
        },
    ],
    ..ANONYMOUS_INTERFACE
};

static NOTIFICATION: Interface = Interface {
    name: "hyprland_lock_notification_v1",
    version: 1,
    requests: &[DESTROY],
    events: &[message("locked", &[]), message("unlocked", &[])],
    ..ANONYMOUS_INTERFACE
};

struct Hears<F>(F);

impl<F: Fn(&Connection) + Send + Sync + 'static> ObjectData for Hears<F> {
    fn event(
        self: Arc<Self>,
        backend: &Backend,
        message: Message<ObjectId, OwnedFd>,
    ) -> Option<Arc<dyn ObjectData>> {
        if message.opcode == 1 {
            self.0(&Connection::from_backend(backend.clone()));
        }
        None
    }

    fn destroyed(&self, _id: ObjectId) {}
}

/// Calls `then` after each unlock, while what the desktop has written is read.
pub fn on_unlock(
    registry: &WlRegistry,
    name: u32,
    then: impl Fn(&Connection) + Send + Sync + 'static,
) {
    let Some(backend) = registry.backend().upgrade() else {
        return;
    };
    let hears = Arc::new(Hears(then));
    let ask = |sender_id, opcode, args: Vec<_>, what| {
        let args = args.into();
        let message = Message {
            sender_id,
            opcode,
            args,
        };
        backend.send_request(message, Some(hears.clone()), Some((what, 1)))
    };
    let new = || Argument::NewId(ObjectId::null());
    let kind = Argument::Str(CString::new(NAME).ok().map(Box::new));
    let bind = vec![Argument::Uint(name), kind, Argument::Uint(1), new()];
    // It fails only where the connection is gone, and that is seen anyway.
    let _ = ask(registry.id(), 0, bind, &NOTIFIER)
        .and_then(|id| ask(id, 1, vec![new()], &NOTIFICATION));
}
