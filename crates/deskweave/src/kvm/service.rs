// SPDX-License-Identifier: GPL-3.0-only

//! The task that owns the [`KvmManager`], and the daemon's handle to it.

use std::cell::{Cell, RefCell};
use std::io::ErrorKind;
use std::net::SocketAddr;
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::net::UdpSocket;
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::JoinHandle;

use super::{Allowed, KvmCtl, KvmManager, lane};
use crate::devices::{KvmEvent, Registry};
use crate::identity::KvmConfig;
use crate::task::wait_deadline;

/// How long turning something on waits for the backends. After it the status says "starting". Not longer: the dialog of
/// the desktop is there by then, and the app says only after this what it is about.
const START_WAIT: Duration = Duration::from_secs(1);
/// Longer than a backend may take to close, so that all is closed when "off" is answered.
const STOP_WAIT: Duration = Duration::from_secs(3);
/// So that an error of the lane that lasts does not keep the processor busy. Meanwhile all goes over TLS.
const LANE_REST: Duration = Duration::from_millis(100);
/// A link reads thousands of packets in one turn. For so long one after the other is done in the same turn, too:
/// else they pile up faster than they are done, and 30 000 moves took 30 MB.
pub(super) const QUICK: Duration = Duration::from_millis(5);
/// `WSAEMSGSIZE`: Windows calls it an error if a datagram does not fit. Other systems cut it off.
const TOO_LARGE: i32 = 10040;

/// The task runs from start to end, also while receiving is off: it holds each link's lane keys
/// and counters, which exist once per link.
pub struct KvmService {
    ctl_tx: mpsc::UnboundedSender<KvmCtl>,
    /// Dropping the sender stops the task.
    task: RefCell<Option<(oneshot::Sender<()>, JoinHandle<()>)>>,
    emergency: Rc<Notify>,
    pub pointer: Pointer,
    /// See [`KvmManager::ready`].
    pub ready: Rc<RefCell<Option<Vec<String>>>>,
    /// See [`KvmManager::stays`].
    pub stays: Rc<Cell<bool>>,
    /// See [`KvmManager::lost`].
    pub lost: Rc<RefCell<(String, u64)>>,
    #[cfg(feature = "drag")]
    pub news: Rc<RefCell<super::news::News>>,
}

/// Where the pointer is, as in the status: "home", or with the other device "driving" or "driven".
pub(super) type Pointer = Rc<RefCell<(&'static str, Option<String>)>>;

impl KvmService {
    pub fn start(
        registry: &Rc<RefCell<Registry>>,
        config: KvmConfig,
        #[cfg(feature = "drag")] files: Option<super::carry::Files>,
    ) -> Self {
        let (ctl_tx, ctl_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let (stop_tx, stop_rx) = oneshot::channel();
        registry.borrow_mut().set_kvm_tx(event_tx);
        let changes = registry.borrow().changes.clone();
        let mut mgr = KvmManager::new(ctl_tx.clone(), changes);
        mgr.driven = registry.borrow().driven.clone();
        mgr.placed = Rc::clone(&registry.borrow().placed);
        #[cfg(feature = "drag")]
        (mgr.files = files);
        let emergency = Rc::clone(&mgr.emergency);
        #[cfg(all(feature = "notifications", target_os = "linux"))]
        {
            let registry = Rc::clone(registry);
            mgr.on_first_crossing = Some(Box::new(move |device| {
                let registry = registry.borrow();
                let name = registry.shown_name(device).unwrap_or("?");
                crate::task::spawn(crate::notify::linux::say_where(name.to_owned()));
            }));
        }
        #[cfg(feature = "drag")]
        let news = Rc::clone(&mgr.news);
        let lost = Rc::clone(&mgr.lost);
        let pointer = Rc::new(RefCell::new(("home", None)));
        let show = Rc::clone(&pointer);
        let ready = Rc::clone(&mgr.ready);
        let stays = Rc::clone(&mgr.stays);
        let task = crate::task::spawn(async move {
            mgr.apply_config(config).await;
            run(mgr, event_rx, ctl_rx, stop_rx, show).await;
        });
        Self {
            ctl_tx,
            task: RefCell::new(Some((stop_tx, task))),
            emergency,
            pointer,
            ready,
            stays,
            lost,
            #[cfg(feature = "drag")]
            news,
        }
    }

    /// Brings the pointer back from another computer.
    pub fn go_home(&self) {
        let _ = self.ctl_tx.send(KvmCtl::GoHome);
    }

    /// Waits until the emergency keys have turned sending off here, but not in the settings.
    pub async fn emergency(&self) {
        self.emergency.notified().await;
    }

    /// Releases everything held down, closes the backend, and waits until that is done.
    pub async fn stop(&self) {
        let task = self.task.borrow_mut().take();
        if let Some((stop_tx, task)) = task {
            drop(stop_tx);
            let _ = task.await;
        }
    }

    /// While it holds, no other computer uses this one, but may do so again after it. Returns as soon as that counts.
    #[cfg(feature = "screen")]
    pub async fn hold(&self, on: bool) {
        let (reply, counts) = oneshot::channel();
        if self.ctl_tx.send(KvmCtl::Hold(on, reply)).is_ok() {
            let _ = counts.await;
        }
    }

    /// `None`: the daemon is stopping.
    pub async fn status(&self) -> Option<Value> {
        let (tx, rx) = oneshot::channel();
        self.ctl_tx.send(KvmCtl::Status(tx)).ok()?;
        rx.await.ok()
    }

    /// Takes over the settings. Turning off waits until everything is closed.
    pub async fn apply(&self, config: KvmConfig, turns_on: bool, again: Allowed) {
        let (reply, rx) = oneshot::channel();
        let apply = KvmCtl::Apply {
            config,
            again,
            reply,
        };
        if self.ctl_tx.send(apply).is_ok() {
            let wait = if turns_on { START_WAIT } else { STOP_WAIT };
            let _ = tokio::time::timeout(wait, rx).await;
        }
    }
}

pub(super) async fn run(
    mut mgr: KvmManager,
    mut event_rx: mpsc::UnboundedReceiver<KvmEvent>,
    mut ctl_rx: mpsc::UnboundedReceiver<KvmCtl>,
    mut stop_rx: oneshot::Receiver<()>,
    pointer: Pointer,
) {
    let mut buf = vec![0u8; lane::MAX_DATAGRAM_LEN + 1];
    loop {
        // There may be thousands in the queue: who asks for something gets a turn again and again.
        tokio::task::yield_now().await;
        let sock = mgr.lane_socket.clone();
        let deadline = mgr.next_timer_deadline();
        tokio::select! {
            _ = &mut stop_rx => break,
            Some(ev) = event_rx.recv() => {
                let since = Instant::now();
                let mut next = Some(ev);
                while let Some(ev) = next.take() {
                    on_event(&mut mgr, ev).await;
                    if since.elapsed() < QUICK {
                        next = event_rx.try_recv().ok();
                    }
                }
            }
            captured = mgr.next_captured() => mgr.on_captured(captured, Instant::now()).await,
            Some(ctl) = ctl_rx.recv() => mgr.handle_ctl(ctl).await,
            Some((n, from)) = recv_lane(&sock, &mut buf) => {
                mgr.handle_datagram(&buf[..n], from).await;
            }
            () = wait_deadline(deadline) => mgr.on_tick().await,
        }
        #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
        mgr.say_who_is_ready();
        let (state, device) = mgr.pointer();
        // The icon looks here when it is told.
        let mut shown = pointer.borrow_mut();
        if (shown.0, shown.1.as_deref()) != (state, device) {
            *shown = (state, device.map(str::to_owned));
            let driven = state == "driven";
            let set = |was: &mut bool| std::mem::replace(was, driven) != driven;
            mgr.driven.send_if_modified(set);
            if state == "home" {
                mgr.placed.notify_one();
            }
            mgr.mark();
        }
    }
    mgr.shutdown().await;
    #[cfg(all(target_os = "linux", feature = "kvm-portal"))]
    {
        super::remote_desktop::last_answers().await;
        // Nobody hears of an answer any more, also of one that came right before the end.
        mgr.forget_permissions();
    }
}

pub(super) async fn on_event(mgr: &mut KvmManager, ev: KvmEvent) {
    match ev {
        KvmEvent::PeerReady {
            device_id,
            peer_ip,
            lane_keys,
            ways,
            tx,
            may,
        } => {
            mgr.on_peer_ready(device_id, peer_ip, lane_keys, tx, may, ways)
                .await;
        }
        KvmEvent::LinkLost {
            device_id,
            may_control,
        } => {
            if may_control && mgr.is_driving_device(&device_id) {
                mgr.remember_lost();
            }
            mgr.on_link_lost(&device_id).await;
        }
        KvmEvent::IncomingPacket {
            device_id,
            packet,
            at,
            room,
        } => {
            mgr.handle_packet(&device_id, packet, at).await;
            drop(room);
        }
    }
}

async fn recv_lane(sock: &Option<Rc<UdpSocket>>, buf: &mut [u8]) -> Option<(usize, SocketAddr)> {
    match sock {
        Some(s) => loop {
            match s.recv_from(buf).await {
                Ok(got) => return Some(got),
                // On Windows each costs one datagram: one that is too large, or a computer that did not take an answer.
                Err(e) if e.raw_os_error() == Some(TOO_LARGE) => {}
                Err(e) if e.kind() == ErrorKind::ConnectionReset => {}
                Err(_) => tokio::time::sleep(LANE_REST).await,
            }
        },
        None => std::future::pending().await,
    }
}
