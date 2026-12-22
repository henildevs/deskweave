// SPDX-License-Identifier: GPL-3.0-only

//! The task that owns the [`KvmManager`], and the daemon's handle to it.

use std::cell::RefCell;
use std::net::SocketAddr;
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use super::{KvmCtl, KvmManager, lane};
use crate::devices::{KvmEvent, Registry};

/// How long turning receiving on waits for the backend. After it the status says "starting".
const START_WAIT: Duration = Duration::from_secs(2);
/// Longer than a backend may take to close, so that all is closed when "off" is answered.
const STOP_WAIT: Duration = Duration::from_secs(3);

/// The task runs from start to end, also while receiving is off: it holds each link's lane keys
/// and counters, which exist once per link.
pub struct KvmService {
    ctl_tx: mpsc::UnboundedSender<KvmCtl>,
    /// Dropping the sender stops the task.
    task: RefCell<Option<(oneshot::Sender<()>, JoinHandle<()>)>>,
}

impl KvmService {
    pub fn start(registry: &Rc<RefCell<Registry>>, receive: bool) -> Self {
        let (ctl_tx, ctl_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let (stop_tx, stop_rx) = oneshot::channel();
        registry.borrow_mut().set_kvm_tx(event_tx);
        let mut mgr = KvmManager::new(ctl_tx.clone());
        if receive {
            mgr.start_receiving();
        }
        let registry = Rc::clone(registry);
        let task = tokio::task::spawn_local(run(mgr, registry, event_rx, ctl_rx, stop_rx));
        Self {
            ctl_tx,
            task: RefCell::new(Some((stop_tx, task))),
        }
    }

    /// Releases everything held down, closes the backend, and waits until that is done.
    pub async fn stop(&self) {
        let task = self.task.borrow_mut().take();
        if let Some((stop_tx, task)) = task {
            drop(stop_tx);
            let _ = task.await;
        }
    }

    /// `None`: the daemon is stopping.
    pub async fn status(&self) -> Option<Value> {
        let (tx, rx) = oneshot::channel();
        self.ctl_tx.send(KvmCtl::Status(tx)).ok()?;
        rx.await.ok()
    }

    /// Turns receiving on or off. Off waits until everything is closed.
    pub async fn set_receive(&self, enable: bool) {
        let (reply, rx) = oneshot::channel();
        if self
            .ctl_tx
            .send(KvmCtl::SetReceive { enable, reply })
            .is_ok()
        {
            let wait = if enable { START_WAIT } else { STOP_WAIT };
            let _ = tokio::time::timeout(wait, rx).await;
        }
    }
}

async fn run(
    mut mgr: KvmManager,
    registry: Rc<RefCell<Registry>>,
    mut event_rx: mpsc::UnboundedReceiver<KvmEvent>,
    mut ctl_rx: mpsc::UnboundedReceiver<KvmCtl>,
    mut stop_rx: oneshot::Receiver<()>,
) {
    let mut buf = vec![0u8; lane::MAX_DATAGRAM_LEN + 1];
    loop {
        let sock = mgr.lane_socket.clone();
        let deadline = mgr.next_timer_deadline();
        tokio::select! {
            _ = &mut stop_rx => break,
            Some(ev) = event_rx.recv() => on_event(&mut mgr, &registry, ev).await,
            Some(ctl) = ctl_rx.recv() => mgr.handle_ctl(ctl).await,
            Some((n, from)) = recv_lane(&sock, &mut buf) => {
                mgr.handle_datagram(&buf[..n], from).await;
            }
            () = wait_deadline(deadline) => mgr.on_tick().await,
        }
    }
    mgr.stop_receiving().await;
}

async fn on_event(mgr: &mut KvmManager, registry: &RefCell<Registry>, ev: KvmEvent) {
    match ev {
        KvmEvent::PeerReady {
            device_id,
            link_id,
            peer_ip,
            lane_keys,
        } => {
            mgr.on_peer_ready(device_id, link_id, peer_ip, lane_keys)
                .await;
        }
        KvmEvent::Unpaired { device_id } => mgr.on_unpaired(&device_id).await,
        KvmEvent::LinkLost { device_id } => mgr.on_link_lost(&device_id).await,
        KvmEvent::IncomingPacket { device_id, packet } => {
            let reply_tx = registry
                .borrow()
                .devices
                .get(&device_id)
                .and_then(|d| d.link.as_ref())
                .map(|l| l.tx.clone());
            mgr.handle_packet(&device_id, packet, reply_tx).await;
        }
    }
}

async fn recv_lane(sock: &Option<Rc<UdpSocket>>, buf: &mut [u8]) -> Option<(usize, SocketAddr)> {
    match sock {
        Some(s) => s.recv_from(buf).await.ok(),
        None => std::future::pending().await,
    }
}

async fn wait_deadline(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at.into()).await,
        None => std::future::pending().await,
    }
}
