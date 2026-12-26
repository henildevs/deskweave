// SPDX-License-Identifier: GPL-3.0-only

//! Sending files, folders and links to a paired device.

use std::io;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use deskweave_core::ipc::ErrorCode;
use log::{info, warn};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::runtime::Handle;
use tokio::sync::{Mutex, mpsc};
use tokio_rustls::server::TlsStream;

use super::disk::{self, Item, Source, Walk};
use super::folder::is_too_big;
use super::{BUFFER_BYTES, Files, Out, Progress, ReleaseMemory, Task, What, is_link, new_batch};
use crate::devices::LinkMsg;
use crate::features::{self, Reason, Refusal};
use crate::limits::is_out_of_files;
use crate::packet::{self, Packet};
use crate::payload::{self, OfferTarget, PayloadError};

/// The part of the time limit after which an item ends, although the next one is not there yet. Another Weave gives up
/// after the whole limit of silence, an Android phone after 10 s, and it deletes the file then.
const ENDS_FIRST: u32 = 6;
const _: () = assert!(crate::payload::DEFAULT_PAYLOAD_TIMEOUT.as_secs() / (ENDS_FIRST as u64) < 10);

const MAX_FILES: usize = 10_000;
/// For one device, besides the one that runs.
const MAX_WAITING: usize = 16;
/// A device may say this often that it is still busy with a folder, or it could keep a transfer for ever: that is more than a day.
const MAX_BUSY: u32 = 10_000;

/// What is read from the disk while it is sent.
enum Content {
    File(Source),
    Folder(Walk),
}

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
        let files = paths.len() as u64;
        let (items, bytes) = self.checked(device, paths, false).await?;
        if !urls.iter().all(|url| is_link(url)) {
            let msg = "a link is not a web address".to_owned();
            return Err(Refusal(ErrorCode::BadArgs, msg, None));
        }

        // Again: the disk may have taken its time.
        let target = self.target(device, packet::TYPE_SHARE)?;
        let guard = self.guard(Out).ok_or_else(is_off)?;
        let mut state = self.state.borrow_mut();
        let active = state.transfers.iter().filter(|t| t.is_active(device, Out));
        let active: Vec<_> = active.filter_map(|t| t.sending.as_ref()).collect();
        if active.len() > MAX_WAITING {
            let msg = format!("{MAX_WAITING} transfers to this device wait already");
            return Err(Refusal(ErrorCode::BadState, msg, Some("too_many")));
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
        let is_known = items.iter().all(|item| item.folder.is_none());
        let batch = What::Files(new_batch(files, is_known.then_some(bytes)));
        let id = state.add(device, Out, Progress::Waiting, batch);
        let task =
            Rc::clone(self).send_batch(id, device.to_owned(), (items, bytes), turn.clone(), guard);
        if let Some(t) = state.transfers.back_mut() {
            let _task = Task::spawn(task);
            t.sending = Some(Sending { turn, _task });
        }
        Ok(Some(id))
    }

    /// Whether these files can go to the device now. Opens the first one, too: on a Mac only that brings the
    /// question whether this program may read the folder it is in.
    #[cfg(feature = "drag")]
    pub async fn check(&self, device: &str, paths: Vec<String>) -> Result<(), Refusal> {
        self.checked(device, paths, true).await.map(drop)
    }

    /// Files that were dragged over the edge and dropped there. The right may be gone since then.
    #[cfg(feature = "drag")]
    pub async fn send_dragged(
        self: &Rc<Self>,
        device: &str,
        paths: Vec<String>,
    ) -> Result<(), Refusal> {
        if !(self.ctx.registry.borrow()).allows(device, features::FILES_DRAG) {
            let msg = "it may not get dragged files any more".to_owned();
            return Err(Refusal(ErrorCode::BadState, msg, Some("drag_off")));
        }
        self.send(device, paths, Vec::new()).await.map(drop)
    }

    async fn checked(
        &self,
        device: &str,
        paths: Vec<String>,
        opens_first: bool,
    ) -> Result<(Vec<Item>, u64), Refusal> {
        let bad_args = |msg: String, why| Refusal(ErrorCode::BadArgs, msg, why);
        self.target(device, packet::TYPE_SHARE)?;
        let guard = self.guard(Out).ok_or_else(is_off)?;
        if paths.len() > MAX_FILES {
            let msg = format!("more than {MAX_FILES} files at once");
            return Err(bad_args(msg, Some("too_many")));
        }
        if !paths.iter().all(|path| Path::new(path).is_absolute()) {
            return Err(bad_args("every path must be absolute".to_owned(), None));
        }
        let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
        let no_folders = self.target(device, packet::TYPE_FOLDER).is_err();
        let no_folders = no_folders.then(|| self.shown_name(device));
        let check = move || {
            let checked = disk::check_files(paths, no_folders.as_deref())?;
            if let Some(first) = checked.0.first().filter(|_| opens_first) {
                disk::try_open(&first.path)?;
            }
            Ok(checked)
        };
        let checked = disk::run(Some(guard), check).await;
        checked.map_err(|e| {
            let why = match e.kind() {
                io::ErrorKind::IsADirectory => "is_folder",
                _ => "cannot_read",
            };
            bad_args(e.to_string(), Some(why))
        })
    }

    fn shown_name(&self, device: &str) -> String {
        let registry = self.ctx.registry.borrow();
        registry.shown_name(device).unwrap_or(device).to_owned()
    }

    /// Where to send to, if this device may get files, and takes this kind of packet now.
    fn target(&self, device: &str, packet_type: &str) -> Result<OfferTarget, Refusal> {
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
            registry.want(|missing| missing.device_id == *device);
            return Err(not_connected());
        }
        let Some(link) = registry.link_for(device, packet_type) else {
            if packet_type == packet::TYPE_FOLDER {
                let msg = format!("{name} cannot take folders");
                return Err(Refusal(ErrorCode::BadState, msg, Some("is_folder")));
            }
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
        items: (Vec<Item>, u64),
        turn: Rc<Mutex<()>>,
        guard: mpsc::Sender<()>,
    ) {
        let _release = ReleaseMemory;
        let (items, bytes) = items; // an argument would outlive the guard
        let _turn = turn.lock().await;
        for t in &mut self.state.borrow_mut().transfers {
            if t.id == id {
                t.progress = Progress::Running;
            }
        }
        let result = self.send_files(id, &device, items, bytes, &guard).await;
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

    /// `bytes` are those of the files. What the folders have is counted first.
    async fn send_files(
        &self,
        id: u64,
        device: &str,
        mut items: Vec<Item>,
        mut bytes: u64,
        guard: &mpsc::Sender<()>,
    ) -> Result<(), Reason> {
        let files = items.len();
        // All of them before the first packet: it needs the sum, and a long pause between two items
        // ends the batch on the other side.
        for item in &mut items {
            if item.folder.is_some() {
                let counted = self.count(id, item, guard).await?;
                bytes = bytes.saturating_add(counted.1);
                item.folder = Some(counted);
                if let Some(batch) = self.state.borrow_mut().batch(id) {
                    batch.folders.push(counted.1);
                    batch.sent_folders += 1;
                }
            }
        }
        if let Some(batch) = self.state.borrow_mut().batch(id) {
            batch.bytes = Some(bytes);
        }
        let mut buffer = Vec::with_capacity(BUFFER_BYTES);
        if let Some(first) = items.first() {
            self.now_at(id, first.name());
        }
        let mut items = items.into_iter();
        let mut next = open_next(&mut items, guard).await;
        let mut is_first = true;
        let mut empty_link: Option<mpsc::UnboundedSender<LinkMsg>> = None;
        while let Some((item, content)) = next {
            self.now_at(id, item.name());
            let content = content.map_err(cannot_read)?;
            // Nobody says that an empty file has arrived. Only the fetching of the next one shows it, if both were
            // announced on the same link. So the next one fails with that link.
            let may_repeat = empty_link.is_none();
            if !std::mem::take(&mut is_first) && may_repeat {
                self.wait_for_link(device).await;
            }
            let mut packet = match item.folder {
                None => share_packet(json!({ "filename": item.name() })),
                Some((entries, bytes)) => {
                    let body = json!({ "name": item.name(), "entries": entries, "bytes": bytes });
                    let body = body.as_object().cloned().unwrap_or_default();
                    Packet::new(packet::TYPE_FOLDER, body)
                }
            };
            let mut say = |key: &str, value| packet.body.insert(key.to_owned(), value);
            say("numberOfFiles", json!(files));
            say("totalPayloadSize", json!(bytes));
            let (mut is_empty, mut wait) = (false, self.limits.timeout);
            match &content {
                Content::File(file) => {
                    is_empty = file.size == 0;
                    if let Some(ms) = file.modified {
                        say("lastModified", json!(ms));
                    }
                }
                Content::Folder(_) => wait = self.folder_wait,
            }
            // The phone waits only 1 s for the next file, but longer for the end of this one. So
            // the next one is open before this one ends.
            let following = items.as_slice().first().map(Item::name);
            let mut opening = pin!(open_next(&mut items, guard));
            let opened;
            if is_empty {
                opened = Ok(opening.as_mut().await);
                let to = self.target(device, packet::TYPE_SHARE).map_err(gone)?;
                if empty_link.is_some_and(|link| !link.same_channel(&to.tx)) {
                    return Err(gone(not_connected()));
                }
                send_packet(&to, packet).map_err(gone)?;
                empty_link = Some(to.tx);
            } else {
                // Since the empty file nothing was awaited, so it is still the same link.
                empty_link = None;
                let to = (device, may_repeat);
                let content = self.send_content(id, to, packet, content, buffer, wait, guard);
                let mut stream;
                (stream, buffer) = content.await?;
                // But a file from a cloud drive can need minutes. Then this one ends first.
                let soon = self.limits.timeout / ENDS_FIRST;
                opened = tokio::time::timeout(soon, opening.as_mut()).await;
                // Whether a file was saved, nobody says: KDE Connect has no answer for that. How the
                // device closes tells nothing either. A desktop that saved the file may close with
                // a reset, because it has not read our end yet.
                if item.folder.is_none() {
                    in_time(wait, stream.shutdown()).await?;
                } else {
                    // A folder is of our own: the other side closes properly when it is saved under its
                    // name. So nothing behind it has to wait for that disk.
                    // Only the end of TLS, and not that of the connection: with that, Windows would not hear
                    // any more that the folder was stopped after all.
                    stream.get_mut().1.send_close_notify();
                    in_time(wait, stream.flush()).await?;
                    self.set_saving(id, true);
                    is_saved(&mut stream, wait).await?;
                    self.set_saving(id, false);
                }
            }
            if let Some(batch) = self.state.borrow_mut().batch(id) {
                batch.files_done += 1;
            }
            next = match opened {
                Ok(next) => next,
                Err(_) => {
                    self.now_at(id, following.unwrap_or_default());
                    opening.await
                }
            };
        }
        Ok(())
    }

    /// What the window shows, and what an error is about.
    fn now_at(&self, id: u64, name: String) {
        if let Some(batch) = self.state.borrow_mut().batch(id) {
            batch.name = Some(name);
        }
    }

    fn set_saving(&self, id: u64, is_saving: bool) {
        if let Some(batch) = self.state.borrow_mut().batch(id) {
            batch.is_saving = is_saving;
        }
    }

    /// How many files and folders are in this folder, and their bytes.
    async fn count(
        &self,
        id: u64,
        item: &Item,
        guard: &mpsc::Sender<()>,
    ) -> Result<(u64, u64), Reason> {
        self.now_at(id, item.name());
        let mut walk = open_walk(item, guard).await.map_err(cannot_read)?;
        loop {
            let counted;
            let count = move || {
                let counted = walk.count();
                Ok((walk, counted))
            };
            (walk, counted) = disk::run(Some(guard.clone()), count).await?;
            match counted {
                Ok(false) => {}
                Ok(true) => return Ok((walk.entries, walk.bytes)),
                Err(e) => return Err(self.cannot_walk(id, &walk, e)),
            }
        }
    }

    /// The name of what could not be read is only for the user, not for the log.
    fn cannot_walk(&self, id: u64, walk: &Walk, e: io::Error) -> Reason {
        self.now_at(id, walk.at.to_string_lossy().into_owned());
        cannot_read(e)
    }

    /// Sends one file or folder, but not yet the end of the stream. Dropping the stream instead tells the
    /// device that the file is not complete.
    #[allow(clippy::too_many_arguments)] // it is one step of `send_files`
    async fn send_content(
        &self,
        id: u64,
        (device, may_repeat): (&str, bool),
        packet: Packet,
        mut content: Content,
        mut buffer: Vec<u8>,
        wait: Duration,
        guard: &mpsc::Sender<()>,
    ) -> Result<(TlsStream<TcpStream>, Vec<u8>), Reason> {
        let packet_type = packet.packet_type.clone();
        let target = || self.target(device, &packet_type);
        let to = target().map_err(gone)?;
        let server_cfg = Arc::clone(&self.ctx.server_cfg);
        let size = match &content {
            Content::File(file) => Some(file.size),
            Content::Folder(_) => None,
        };
        let link = may_repeat.then_some((&*self.ctx.registry, device));
        let (limits, first) = (&self.limits, &self.first_port);
        let accept = payload::accept_peer(server_cfg, limits, to, packet, size, first, link);
        let mut stream = accept.await.map_err(|e| match (e, target()) {
            (PayloadError::Timeout, Err(refusal)) => gone(refusal),
            (PayloadError::Timeout, Ok(_)) => {
                let what = if size.is_some() { "file" } else { "folder" };
                let text = format!(
                    "the device did not fetch the {what}. A firewall on this computer may block \
                     deskweaved. Or receiving files is off there."
                );
                Reason::new("no_answer", text)
            }
            (PayloadError::Io(e), _) if is_out_of_files(&e) => {
                let text = "this computer has too many files open at once";
                Reason::new("too_much_open", text)
            }
            (PayloadError::Io(e), _) if is_hung_up(&e) => {
                let what = if size.is_some() { "file" } else { "folder" };
                let text = format!(
                    "the device did not take the {what}. It may have been cancelled there."
                );
                Reason::new("not_taken", text)
            }
            (e, _) => Reason::new("broken_off", e.to_string()),
        })?;
        if matches!(content, Content::Folder(_)) {
            let socket = socket2::SockRef::from(stream.get_ref().0);
            #[cfg(target_os = "linux")]
            only_our_limit(&socket);
            // A folder that is stopped here must not be saved there, also when its end is on the way
            // already. So this connection closes with a reset, which throws away what is not read yet.
            if let Err(e) = socket.set_linger(Some(Duration::ZERO)) {
                warn!("files: a stopped folder may still be saved there: {e}");
            }
        }
        loop {
            let result;
            let read = move || {
                let result = match &mut content {
                    Content::File(file) => file.read(&mut buffer),
                    Content::Folder(walk) => walk.read(&mut buffer),
                };
                Ok((buffer, content, result)) // in this order, as in `copy`
            };
            (buffer, content, result) = disk::run(Some(guard.clone()), read).await?;
            let (in_files, is_last) = result.map_err(|e| match &content {
                Content::File(_) => cannot_read(e),
                Content::Folder(walk) => self.cannot_walk(id, walk, e),
            })?;
            let mut rest = &buffer[..];
            while !rest.is_empty() {
                let sent = in_time(wait, stream.write(rest)).await?;
                rest = &rest[sent..];
            }
            // Not the records of a folder.
            if let Some(batch) = self.state.borrow_mut().batch(id) {
                batch.bytes_done += in_files;
            }
            if is_last {
                break;
            }
        }
        if let (Content::Folder(walk), Some(batch)) = (&content, self.state.borrow_mut().batch(id))
        {
            batch.skipped += walk.skipped;
        }
        Ok((stream, buffer))
    }
}

/// Linux has a limit of its own (`link.rs`): it ends a connection that takes nothing for a minute, also if
/// the other side answers.
#[cfg(target_os = "linux")]
fn only_our_limit(socket: &socket2::SockRef<'_>) {
    if let Err(e) = socket.set_tcp_user_timeout(None) {
        warn!("files: the limit of the system stays: {e}");
    }
}

/// Waits until the device closes properly, which means: saved. Each byte before that means that it is
/// still busy, so the time begins again.
async fn is_saved(stream: &mut TlsStream<TcpStream>, wait: Duration) -> Result<(), Reason> {
    let mut busy = [0; 64];
    for _ in 0..MAX_BUSY {
        let read = async {
            let read = stream.read(&mut busy).await;
            read.map_err(|_| io::Error::other("the folder was not saved"))
        };
        if in_time(wait, read).await? == 0 {
            return Ok(());
        }
    }
    Err(Reason::new("timeout", "the device does not answer"))
}

/// Fails if the device takes nothing for too long.
async fn in_time<T>(wait: Duration, io: impl Future<Output = io::Result<T>>) -> Result<T, Reason> {
    match tokio::time::timeout(wait, io).await {
        Ok(result) => result.map_err(|e| {
            let text = format!("the device stopped it ({e}). Look there for the reason.");
            Reason::new("broken_off", text)
        }),
        Err(_) => Err(Reason::new("timeout", "the device does not answer")),
    }
}

/// As a cancel there does it. Silence or a wrong certificate is something else.
fn is_hung_up(e: &io::Error) -> bool {
    use io::ErrorKind::{BrokenPipe, ConnectionAborted, ConnectionReset, UnexpectedEof};
    matches!(
        e.kind(),
        UnexpectedEof | ConnectionReset | ConnectionAborted | BrokenPipe
    )
}

fn is_off() -> Refusal {
    Refusal(ErrorCode::BadState, "sending is off".to_owned(), None)
}

fn not_connected() -> Refusal {
    let msg = "device is not connected".to_owned();
    Refusal(ErrorCode::NotConnected, msg, Some("not_connected"))
}

/// The device went away, or lost the right, while something was sent to it.
fn gone(refusal: Refusal) -> Reason {
    let why = refusal.2.filter(|why| *why != "not_connected");
    let why = why.unwrap_or("broken_off");
    Reason::new(why, refusal.1)
}

fn cannot_read(e: io::Error) -> Reason {
    let why = if is_too_big(&e) {
        "folder_too_big"
    } else {
        "cannot_read"
    };
    Reason::new(why, e.to_string())
}

fn share_packet(body: Value) -> Packet {
    let body = body.as_object().cloned().unwrap_or_default();
    Packet::new(packet::TYPE_SHARE, body)
}

fn send_packet(target: &OfferTarget, packet: Packet) -> Result<(), Refusal> {
    let sent = target.tx.send(LinkMsg::Send(packet));
    sent.map_err(|_| not_connected())
}

/// The next file or folder, open.
async fn open_next(
    items: &mut std::vec::IntoIter<Item>,
    guard: &mpsc::Sender<()>,
) -> Option<(Item, io::Result<Content>)> {
    let item = items.next()?;
    let content = if item.folder.is_some() {
        open_walk(&item, guard).await.map(Content::Folder)
    } else {
        let (path, pool, held) = (item.path.clone(), Handle::current(), guard.clone());
        let open = move || Source::open(&path, pool, held);
        let file = disk::run(Some(guard.clone()), open).await;
        file.map(Content::File)
    };
    Some((item, content))
}

async fn open_walk(item: &Item, guard: &mpsc::Sender<()>) -> io::Result<Walk> {
    let (path, name) = (item.path.clone(), item.name());
    let (pool, held) = (Handle::current(), guard.clone());
    let open = move || Walk::open(&path, &name, pool, held);
    disk::run(Some(guard.clone()), open).await
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn the_limit_of_the_system_is_taken_away() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let to = listener.local_addr().expect("address");
        let stream = std::net::TcpStream::connect(to).expect("connect");
        let socket = socket2::SockRef::from(&stream);
        let minute = Some(Duration::from_secs(60));
        socket.set_tcp_user_timeout(minute).expect("set");
        assert_eq!(socket.tcp_user_timeout().expect("get"), minute);
        only_our_limit(&socket2::SockRef::from(&stream));
        assert_eq!(socket.tcp_user_timeout().expect("get"), None);
    }
}
