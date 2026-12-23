// SPDX-License-Identifier: GPL-3.0-only

//! Sending files and links to a paired device.

use std::io;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use deskweave_core::ipc::ErrorCode;
use log::{info, warn};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::runtime::Handle;
use tokio::sync::{Mutex, mpsc};
use tokio_rustls::server::TlsStream;

use super::disk::{self, Source};
use super::{BUFFER_BYTES, Files, Out, Progress, ReleaseMemory, Task, What, is_link, new_batch};
use crate::devices::LinkMsg;
use crate::features::{self, Reason, Refusal};
use crate::packet::{self, Packet};
use crate::payload::{self, OfferTarget, PayloadError};

const MAX_FILES: usize = 10_000;
/// For one device, besides the one that runs.
const MAX_WAITING: usize = 16;

/// A batch that is being sent, or waits.
pub(super) struct Sending {
    /// Held by the one that runs. Each device has its own.
    turn: Rc<Mutex<()>>,
    _task: Task<()>,
}

impl Files {
    /// Sends links at once and files as one batch, whose number is returned. If something is wrong
    /// with one of them, nothing is sent.
    pub async fn send(
        self: &Rc<Self>,
        device: &str,
        paths: Vec<String>,
        urls: Vec<String>,
    ) -> Result<Option<u64>, Refusal> {
        let bad_args = |msg: String| Refusal(ErrorCode::BadArgs, msg, None);
        let is_off = || Refusal(ErrorCode::BadState, "sending is off".to_owned(), None);
        self.target(device)?;
        let guard = self.guard(Out).ok_or_else(is_off)?;
        if paths.len() > MAX_FILES {
            return Err(bad_args(format!("more than {MAX_FILES} files at once")));
        }
        if !paths.iter().all(|path| path.starts_with('/')) {
            return Err(bad_args("every path must be absolute".to_owned()));
        }
        if !urls.iter().all(|url| is_link(url)) {
            return Err(bad_args("a link is not a web address".to_owned()));
        }
        let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
        let files = paths.len() as u64;
        let check = move || disk::check_files(&paths).map(|bytes| (paths, bytes));
        let checked = disk::run(Some(guard), check).await;
        let (paths, bytes) = checked.map_err(|e| {
            let why = match e.kind() {
                io::ErrorKind::IsADirectory => "is_folder",
                _ => "cannot_read",
            };
            Refusal(ErrorCode::BadArgs, e.to_string(), Some(why))
        })?;

        // Again: the disk may have taken its time.
        let target = self.target(device)?;
        let guard = self.guard(Out).ok_or_else(is_off)?;
        let mut state = self.state.borrow_mut();
        let active = state.transfers.iter().filter(|t| t.is_active(device, Out));
        let active: Vec<_> = active.filter_map(|t| t.sending.as_ref()).collect();
        if active.len() > MAX_WAITING {
            let msg = format!("{MAX_WAITING} transfers to this device wait already");
            return Err(Refusal(ErrorCode::BadState, msg, None));
        }
        let turn = active.first().map(|s| Rc::clone(&s.turn));
        let turn = turn.unwrap_or_default();
        for url in &urls {
            send_packet(&target, share_packet(json!({ "url": url })))?;
        }
        if !urls.is_empty() {
            info!("files: sent {} links to {device}", urls.len());
        }
        if files == 0 {
            return Ok(None);
        }
        let batch = What::Files(new_batch(files, Some(bytes)));
        let id = state.add(device, Out, Progress::Waiting, batch);
        let task = Rc::clone(self).send_batch(id, device.to_owned(), paths, turn.clone(), guard);
        if let Some(t) = state.transfers.back_mut() {
            let _task = Task::spawn(task);
            t.sending = Some(Sending { turn, _task });
        }
        Ok(Some(id))
    }

    /// Where to send to, if this device may get files and takes them now.
    fn target(&self, device: &str) -> Result<OfferTarget, Refusal> {
        let refusal = |code, msg: &str| Refusal(code, msg.to_owned(), None);
        let registry = self.ctx.registry.borrow();
        let entry = registry.devices.get(device);
        let entry = entry.ok_or_else(|| refusal(ErrorCode::NotFound, "device not found"))?;
        if !entry.paired {
            return Err(refusal(ErrorCode::BadState, "not paired"));
        }
        let name = registry.shown_name(device).unwrap_or(&entry.name);
        if !registry.allows(device, features::FILES_SEND) {
            let msg = format!(
                "{name} may not get files. To allow it, type:  deskweave allow {device} files"
            );
            return Err(refusal(ErrorCode::BadState, &msg));
        }
        if entry.link.is_none() {
            return Err(not_connected());
        }
        let Some(link) = registry.link_for(device, packet::TYPE_SHARE) else {
            let msg = format!("{name} does not take files from here. Allow it there too.");
            return Err(Refusal(ErrorCode::BadState, msg, Some("peer_refused")));
        };
        Ok(OfferTarget {
            peer_ip: link.addr.ip().to_canonical(),
            cert_der: entry.cert_der.clone(),
            tx: link.tx.clone(),
        })
    }

    async fn send_batch(
        self: Rc<Self>,
        id: u64,
        device: String,
        paths: Vec<PathBuf>,
        turn: Rc<Mutex<()>>,
        guard: mpsc::Sender<()>,
    ) {
        let _release = ReleaseMemory;
        let batch = paths; // an argument would outlive the guard
        let _turn = turn.lock().await;
        for t in &mut self.state.borrow_mut().transfers {
            if t.id == id {
                t.progress = Progress::Running;
            }
        }
        let result = self.send_files(id, &device, batch, &guard).await;
        let mut state = self.state.borrow_mut();
        match result {
            Ok(()) => {
                info!("files: transfer {id} to {device} is done");
                state.end(id, Progress::Done, None);
            }
            Err(e) => {
                warn!("files: transfer {id} to {device} failed: {}", e.text);
                let name = state.batch(id).and_then(|batch| batch.name.take());
                let Reason { text, why } = e;
                let text = match name {
                    Some(name) => format!("'{name}': {text}"),
                    None => text,
                };
                state.end(id, Progress::Failed, Some(Reason { text, why }));
            }
        }
    }

    async fn send_files(
        &self,
        id: u64,
        device: &str,
        paths: Vec<PathBuf>,
        guard: &mpsc::Sender<()>,
    ) -> Result<(), Reason> {
        let files = paths.len();
        let bytes = self.state.borrow_mut().batch(id).and_then(|b| b.bytes);
        let bytes = bytes.unwrap_or_default();
        let mut buffer = Vec::with_capacity(BUFFER_BYTES);
        let mut paths = paths.into_iter();
        let mut next = open_next(&mut paths, guard).await;
        while let Some((name, file)) = next {
            if let Some(batch) = self.state.borrow_mut().batch(id) {
                batch.name = Some(name.clone());
            }
            let file = file.map_err(cannot_read)?;
            let mut packet = share_packet(json!({
                "filename": name,
                "numberOfFiles": files,
                "totalPayloadSize": bytes,
            }));
            if let Some(ms) = file.modified {
                packet.body.insert("lastModified".to_owned(), json!(ms));
            }
            // The phone waits only 1 s for the next file, but longer for the end of this one. So
            // the next one is open before this one ends.
            if file.size == 0 {
                next = open_next(&mut paths, guard).await;
                let sent = self.target(device).and_then(|to| send_packet(&to, packet));
                sent.map_err(gone)?;
            } else {
                let content = self.send_content(id, device, packet, file, buffer, guard);
                let mut stream;
                (stream, buffer) = content.await?;
                next = open_next(&mut paths, guard).await;
                // Whether it was saved, nobody says: KDE Connect has no answer for that. How the
                // device closes tells nothing either. A desktop that saved the file may close with
                // a reset, because it has not read our end yet.
                self.in_time(stream.shutdown()).await?;
            }
            if let Some(batch) = self.state.borrow_mut().batch(id) {
                batch.files_done += 1;
            }
        }
        Ok(())
    }

    /// Sends one file, but not yet the end of the stream. Dropping the stream instead tells the
    /// device that the file is not complete.
    async fn send_content(
        &self,
        id: u64,
        device: &str,
        packet: Packet,
        mut file: Source,
        mut buffer: Vec<u8>,
        guard: &mpsc::Sender<()>,
    ) -> Result<(TlsStream<TcpStream>, Vec<u8>), Reason> {
        let target = self.target(device).map_err(gone)?;
        let server_cfg = Arc::clone(&self.ctx.server_cfg);
        let accept = payload::accept_peer(server_cfg, &self.limits, target, packet, file.size);
        let mut stream = accept.await.map_err(|e| match (e, self.target(device)) {
            (PayloadError::Timeout, Err(refusal)) => gone(refusal),
            (PayloadError::Timeout, Ok(_)) => {
                let text = "the device did not fetch the file. A firewall on this computer may \
                            block deskweaved. Or receiving files is off there.";
                Reason::new("no_answer", text)
            }
            (e, _) => Reason::new("broken_off", e.to_string()),
        })?;
        let mut left = file.size;
        while left > 0 {
            let read = move || {
                file.read(&mut buffer, left)?;
                Ok((file, buffer))
            };
            let read = disk::run(Some(guard.clone()), read).await;
            (file, buffer) = read.map_err(cannot_read)?;
            if buffer.is_empty() {
                let text = "it became shorter while it was sent";
                return Err(Reason::new("cannot_read", text));
            }
            left -= buffer.len() as u64;
            let mut rest = &buffer[..];
            while !rest.is_empty() {
                let sent = self.in_time(stream.write(rest)).await?;
                rest = &rest[sent..];
                if let Some(batch) = self.state.borrow_mut().batch(id) {
                    batch.bytes_done += sent as u64;
                }
            }
        }
        Ok((stream, buffer))
    }

    /// Fails if the device takes nothing for too long.
    async fn in_time<T>(&self, io: impl Future<Output = io::Result<T>>) -> Result<T, Reason> {
        match tokio::time::timeout(self.limits.timeout, io).await {
            Ok(result) => result.map_err(|e| {
                let text = format!("the device stopped it ({e}). Look there for the reason.");
                Reason::new("broken_off", text)
            }),
            Err(_) => Err(Reason::new("timeout", "the device does not answer")),
        }
    }
}

fn not_connected() -> Refusal {
    let msg = "device is not connected".to_owned();
    Refusal(ErrorCode::NotConnected, msg, None)
}

/// The device went away, or lost the right, while something was sent to it.
fn gone(refusal: Refusal) -> Reason {
    let why = refusal.2.unwrap_or("broken_off");
    Reason::new(why, refusal.1)
}

fn cannot_read(e: io::Error) -> Reason {
    Reason::new("cannot_read", e.to_string())
}

fn share_packet(body: Value) -> Packet {
    let body = body.as_object().cloned().unwrap_or_default();
    Packet::new(packet::TYPE_SHARE, body)
}

fn send_packet(target: &OfferTarget, packet: Packet) -> Result<(), Refusal> {
    let sent = target.tx.send(LinkMsg::Send(packet));
    sent.map_err(|_| not_connected())
}

/// The next file and its name.
async fn open_next(
    paths: &mut std::vec::IntoIter<PathBuf>,
    guard: &mpsc::Sender<()>,
) -> Option<(String, io::Result<Source>)> {
    let path = paths.next()?;
    let name = path.file_name().unwrap_or_default();
    let name = name.to_string_lossy().into_owned();
    let (pool, held) = (Handle::current(), guard.clone());
    let open = move || Source::open(&path, pool, held);
    Some((name, disk::run(Some(guard.clone()), open).await))
}
