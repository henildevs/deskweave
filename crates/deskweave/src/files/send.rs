// SPDX-License-Identifier: GPL-3.0-only

//! Sending files, folders and links to a paired device.

use std::io;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use deskweave_core::ipc::ErrorCode;
use log::{info, warn};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::runtime::Handle;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::{Mutex, mpsc};
use tokio_rustls::server::TlsStream;

use super::ask::{Going, IS_HERE};
use super::disk::{self, Item, Source, Walk};
use super::folder::is_too_big;
use super::{BUFFER_BYTES, Files, Out, Progress, ReleaseMemory, Task, What, is_link, new_batch};
use crate::devices::LinkMsg;
use crate::features::{self, Reason, Refusal};
use crate::json::json;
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
/// A device may say this often that it is still busy, or it could keep a transfer for ever: that is more than a day.
const MAX_BUSY: u32 = 10_000;
/// So many bytes that were read stay here until more is. While a file in a cloud drive is fetched, they go out one by one: the
/// other side gives up after 30 s without a byte.
const KEPT: usize = 64;

/// After this computer has stood still, a time can be over before anybody has looked at the network. A timer that begins
/// only then ends after such a look. `yield_now` does not promise that: something else can wake the task.
const A_LOOK: Duration = Duration::from_millis(1);

/// What is read from the disk while it is sent.
pub(super) enum Content {
    File(Source),
    Folder(Walk),
}

impl Content {
    /// Whether it is what the user has chosen. No file is ever put together from two moments. The folders are counted
    /// again instead.
    fn is_still(&self, item: &Item) -> bool {
        match self {
            Self::File(file) => (file.size, file.modified) == item.seen,
            Self::Folder(_) => true,
        }
    }

    /// Nobody knows that of a folder.
    pub(super) fn size(&self) -> Option<u64> {
        match self {
            Self::File(file) => Some(file.size),
            Self::Folder(_) => None,
        }
    }
}

/// A file whose end is sent, but the device has not said yet that it is saved.
struct Unsaved {
    name: String,
    stream: TlsStream<TcpStream>,
    link: Link,
}

/// The link that was there when the device fetched it, if there was still one.
pub(super) type Link = Option<UnboundedSender<LinkMsg>>;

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
        let task = Rc::clone(self).send_batch(id, device.to_owned(), items, turn.clone(), guard);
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
    pub(super) fn target(&self, device: &str, packet_type: &str) -> Result<OfferTarget, Refusal> {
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
        items: Vec<Item>,
        turn: Rc<Mutex<()>>,
        guard: mpsc::Sender<()>,
    ) {
        let _release = ReleaseMemory;
        let mut items = items; // an argument would outlive the guard
        let _turn = turn.lock().await;
        for t in &mut self.state.borrow_mut().transfers {
            if t.id == id {
                t.progress = Progress::Running;
            }
        }
        let result = self.send_all(id, &device, &mut items, &guard).await;
        let mut state = self.state.borrow_mut();
        match result {
            Ok(()) => {
                info!("files: transfer {id} to {device} is done");
                state.end(id, Progress::Done, None);
            }
            Err(e) => {
                warn!("files: transfer {id} to {device} failed: {}", e.text);
                self.say_over(&device);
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

    /// Until all files are there, or it cannot go on.
    async fn send_all(
        &self,
        id: u64,
        device: &str,
        items: &mut [Item],
        guard: &mpsc::Sender<()>,
    ) -> Result<(), Reason> {
        let mut job = Going::default();
        loop {
            let done = self.arrived(id);
            let is_new = job.breaks == 0;
            // All of them before the first packet: it needs the sum, and a long pause between two items
            // ends the batch on the other side.
            let counts = std::mem::take(&mut job.counts);
            for item in items[done..].iter_mut().filter(|i| i.folder.is_some()) {
                if !is_new {
                    if counts {
                        self.is_unchanged(id, item, &job, guard).await?;
                    }
                    continue;
                }
                let counted = self.count(id, item, guard).await?;
                item.folder = Some(counted);
                if let Some(batch) = self.state.borrow_mut().batch(id) {
                    batch.folders.push(counted.1);
                    batch.sent_folders += 1;
                }
            }
            if let Some(batch) = self.state.borrow_mut().batch(id) {
                batch.bytes = Some(disk::bytes_of(items));
            }
            let mut unsaved = None;
            let sending = self.send_files(id, device, items, done, &mut job, &mut unsaved, guard);
            let Err(e) = sending.await else {
                return Ok(());
            };
            // The one before it may still arrive. Then it counts. The error stays that of this one.
            let name = self.state.borrow_mut().batch(id).map(|b| b.name.clone());
            let _ = self.is_answered(id, &mut unsaved).await;
            if let (Some(name), Some(batch)) = (name, self.state.borrow_mut().batch(id)) {
                batch.name = name;
            }
            if e.why != Some(IS_HERE) {
                self.wait_to_ask(id, device, &mut job, e).await?;
            }
        }
    }

    /// Those that have not arrived yet. After a break it asks first whether they may come.
    #[allow(clippy::too_many_arguments)] // it is one step of `send_all`
    async fn send_files(
        &self,
        id: u64,
        device: &str,
        items: &[Item],
        done: usize,
        job: &mut Going,
        unsaved: &mut Option<Unsaved>,
        guard: &mpsc::Sender<()>,
    ) -> Result<(), Reason> {
        let (there, items) = items.split_at(done);
        self.begin_after(id, there);
        let mut buffer = Vec::with_capacity(BUFFER_BYTES);
        if let Some(first) = items.first() {
            self.now_at(id, first.name());
        }
        let (rest, mut place) = (items, done);
        let mut items = items.iter();
        let mut next = open_next(&mut items, guard).await;
        let mut is_first = true;
        let mut empty_link: Option<mpsc::UnboundedSender<LinkMsg>> = None;
        while let Some((item, content)) = next {
            self.now_at(id, item.name());
            let content = content.map_err(cannot_read)?;
            if job.breaks > 0 && !content.is_still(item) {
                return Err(changed());
            }
            // Nobody says that an empty file has arrived. Only the fetching of the next one shows it, if both were
            // announced on the same link. So the next one fails with that link.
            let may_repeat = empty_link.is_none();
            if !std::mem::take(&mut is_first) && may_repeat {
                self.wait_for_link(device, self.link_wait).await;
            }
            let mut packet = offer(item, &content, rest);
            let is_folder = item.folder.is_some();
            let is_awaited = !is_folder && self.target(device, packet::TYPE_SAVED).is_ok();
            self.mark(device, &mut packet, place, job, is_folder || is_awaited)?;
            place += 1;
            let is_empty = !is_awaited && matches!(&content, Content::File(f) if f.size == 0);
            let wait = match is_folder {
                true => self.folder_wait,
                false => self.limits.timeout,
            };
            // The phone waits only 1 s for the next file, but longer for the end of this one. So
            // the next one is open before this one ends.
            let following = items.as_slice().first().map(Item::name);
            let mut opening = pin!(open_next(&mut items, guard));
            let mut skipped = 0;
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
                let content = async {
                    let size = content.size();
                    let fetched = self.fetched(device, packet, size, may_repeat).await;
                    let (mut stream, link) = fetched?;
                    self.may_go_on(id, &mut stream, &link, job).await?;
                    self.is_unchanged(id, item, job, guard).await?;
                    let sent = self.send_content(id, stream, content, buffer, wait, guard);
                    Ok((sent.await?, link))
                };
                // The answer to the one before it comes meanwhile: to wait for it first would cost a way
                // there and back for each file. But never are two of them open.
                let before = self.is_answered(id, unsaved);
                let (mut stream, link);
                ((), ((stream, buffer, skipped), link)) = tokio::try_join!(before, content)?;
                self.set_unanswered(id, !is_folder);
                // But a file from a cloud drive can need minutes. Then this one ends first.
                let soon = self.limits.timeout / ENDS_FIRST;
                opened = tokio::time::timeout(soon, opening.as_mut()).await;
                // KDE Connect has no answer for a file. How such a device closes tells nothing either. A
                // desktop that saved the file may close with a reset, because it has not read our end yet.
                if !is_folder && !is_awaited {
                    in_time(wait, stream.shutdown()).await?;
                } else {
                    // Another Weave closes properly when it is saved under its name.
                    // Only the end of TLS, and not that of the connection: with that, Windows would not hear
                    // any more that it was stopped after all.
                    stream.get_mut().1.send_close_notify();
                    in_time(wait, stream.flush()).await?;
                    if is_awaited {
                        #[cfg(target_os = "linux")]
                        only_our_limit(&socket2::SockRef::from(stream.get_ref().0));
                        let name = item.name();
                        *unsaved = Some(Unsaved { name, stream, link });
                    } else {
                        // Nothing behind a folder has to wait for that disk.
                        self.set_saving(id, true);
                        let saved = self.is_saved(&mut stream, &link).await;
                        self.set_saving(id, false);
                        self.set_unanswered(id, saved.is_err());
                        saved?;
                    }
                }
            }
            if let (false, Some(batch)) = (is_awaited, self.state.borrow_mut().batch(id)) {
                batch.files_done += 1;
                batch.is_confirmed &= is_folder;
                batch.skipped += skipped;
                batch.is_unanswered = false;
            }
            next = match opened {
                Ok(next) => next,
                Err(_) => {
                    self.now_at(id, following.unwrap_or_default());
                    let before = self.is_answered(id, unsaved);
                    tokio::try_join!(before, async { Ok(opening.await) })?.1
                }
            };
        }
        self.set_saving(id, unsaved.is_some());
        let last = self.is_answered(id, unsaved).await;
        self.set_saving(id, false);
        last
    }

    /// Waits until the device has said that this file is saved, if there is one, and counts it. An error is about this
    /// file, and not about the one that moves now.
    async fn is_answered(&self, id: u64, unsaved: &mut Option<Unsaved>) -> Result<(), Reason> {
        let Some(file) = unsaved.as_mut() else {
            return Ok(());
        };
        let answer = self.is_saved(&mut file.stream, &file.link).await;
        if let (Err(_), Some(file)) = (&answer, unsaved.take()) {
            self.now_at(id, file.name);
        }
        // Without an answer nobody knows, also while it waits for the device.
        answer?;
        self.set_unanswered(id, false);
        self.count_one(id);
        Ok(())
    }

    /// After a break a folder is sent only with the sums that it had when it was counted first. Also right before its
    /// content goes out, as the device decides when that is. A file is compared when it is opened.
    async fn is_unchanged(
        &self,
        id: u64,
        item: &Item,
        job: &Going,
        guard: &mpsc::Sender<()>,
    ) -> Result<(), Reason> {
        match item.folder.filter(|_| job.breaks > 0) {
            Some(before) if self.count(id, item, guard).await? != before => Err(changed()),
            _ => Ok(()),
        }
    }

    /// Only these have arrived. What there was of the next one begins again.
    fn begin_after(&self, id: u64, there: &[Item]) {
        if let Some(batch) = self.state.borrow_mut().batch(id) {
            batch.bytes_done = disk::bytes_of(there);
        }
    }

    /// What the window shows, and what an error is about.
    fn now_at(&self, id: u64, name: String) {
        if let Some(batch) = self.state.borrow_mut().batch(id) {
            batch.name = Some(name);
        }
    }

    pub(super) fn set_unanswered(&self, id: u64, is_unanswered: bool) {
        if let Some(batch) = self.state.borrow_mut().batch(id) {
            batch.is_unanswered = is_unanswered;
        }
    }

    fn set_saving(&self, id: u64, is_saving: bool) {
        if let Some(batch) = self.state.borrow_mut().batch(id) {
            batch.is_saving = is_saving;
        }
    }

    /// How many files and folders are in this folder, and their bytes.
    pub(super) async fn count(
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

    /// Announces a file or folder, and waits until the device connects for it. `size`: that of a file.
    pub(super) async fn fetched(
        &self,
        device: &str,
        packet: Packet,
        size: Option<u64>,
        may_repeat: bool,
    ) -> Result<(TlsStream<TcpStream>, Link), Reason> {
        let packet_type = packet.packet_type.clone();
        let target = || self.target(device, &packet_type);
        let to = target().map_err(gone)?;
        let server_cfg = Arc::clone(&self.ctx.server_cfg);
        let link = may_repeat.then_some((&*self.ctx.registry, device));
        let (limits, first) = (&self.limits, &self.first_port);
        let accept = payload::accept_peer(server_cfg, limits, to, packet, size, first, link);
        let stream = accept.await.map_err(|e| match (e, target()) {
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
        Ok((stream, target().ok().map(|to| to.tx)))
    }

    /// Sends one file or folder, but not yet the end of the stream. Dropping the stream instead tells the
    /// device that the file is not complete.
    async fn send_content(
        &self,
        id: u64,
        mut stream: TlsStream<TcpStream>,
        mut content: Content,
        mut buffer: Vec<u8>,
        wait: Duration,
        guard: &mpsc::Sender<()>,
    ) -> Result<(TlsStream<TcpStream>, Vec<u8>, u64), Reason> {
        if matches!(content, Content::Folder(_)) {
            may_take_long(&stream);
        }
        let (mut kept, mut last_sent) = (Vec::with_capacity(KEPT), Instant::now());
        loop {
            let result;
            let read = move || {
                let result = match &mut content {
                    Content::File(file) => file.read(&mut buffer),
                    Content::Folder(walk) => walk.read(&mut buffer),
                };
                Ok((buffer, content, result)) // in this order, as in `copy`
            };
            let mut read = pin!(disk::run(Some(guard.clone()), read));
            (buffer, content, result) = loop {
                // Many short reads in a row are silence, too.
                let since = if kept.is_empty() {
                    Instant::now()
                } else {
                    last_sent
                };
                let sign_at = since + self.limits.timeout / 2;
                let read = tokio::time::timeout_at(sign_at.into(), read.as_mut()).await;
                // The other side does not know why, so it is said here.
                if last_sent.elapsed() >= self.limits.timeout && has_hung_up(&mut stream).await {
                    let text =
                        "it took too long to read this here, so the device gave up. Send it again.";
                    return Err(Reason::new("timeout", text));
                }
                if let Ok(read) = read {
                    break read?;
                }
                if !kept.is_empty() {
                    in_time(wait, stream.write(&kept[..1])).await?;
                    kept.remove(0);
                    last_sent = Instant::now();
                }
            };
            let (in_files, is_last) = result.map_err(|e| match &content {
                Content::File(_) => cannot_read(e),
                Content::Folder(walk) => self.cannot_walk(id, walk, e),
            })?;
            // These bytes and those that stayed before go out, but for the last ones.
            let stays = if is_last { 0 } else { KEPT };
            let out = (kept.len() + buffer.len()).saturating_sub(stays);
            let old = out.min(kept.len());
            let (new, later) = buffer.split_at(out - old);
            for mut rest in [&kept[..old], new] {
                while !rest.is_empty() {
                    let sent = in_time(wait, stream.write(rest)).await?;
                    rest = &rest[sent..];
                    last_sent = Instant::now();
                }
            }
            kept.drain(..old);
            kept.extend(later);
            // Not the records of a folder.
            if let Some(batch) = self.state.borrow_mut().batch(id) {
                batch.bytes_done += in_files;
            }
            if is_last {
                break;
            }
        }
        let skipped = match &content {
            Content::Folder(walk) => walk.skipped,
            Content::File(_) => 0,
        };
        Ok((stream, buffer, skipped))
    }

    async fn is_saved(&self, stream: &mut TlsStream<TcpStream>, link: &Link) -> Result<(), Reason> {
        match self.answer(stream, link).await? {
            None => Ok(()),
            Some(_) => Err(Reason::new(
                "broken_off",
                "the device gave a strange answer",
            )),
        }
    }

    /// Waits until the device closes properly, which means: saved. Or it answers a question. A byte 0 before that
    /// means that it is still busy, so the time begins again.
    pub(super) async fn answer(
        &self,
        stream: &mut TlsStream<TcpStream>,
        link: &Link,
    ) -> Result<Option<u8>, Reason> {
        let mut busy = [0; 64];
        for _ in 0..MAX_BUSY {
            // This connection can outlive a short break of the link. But then a sign of life comes soon.
            let is_gone = async {
                if let Some(link) = link {
                    link.closed().await;
                }
                tokio::time::sleep(self.limits.timeout / 2).await;
            };
            // This computer can stand still itself, for longer than that.
            let is_over = async {
                let _ = tokio::time::timeout(self.folder_wait, is_gone).await;
                tokio::time::sleep(A_LOOK).await;
            };
            let read = tokio::select! {
                biased; // the answer first, if both are there
                read = stream.read(&mut busy) => read,
                () = is_over => break,
            };
            match read {
                Ok(0) => return Ok(None),
                Ok(n) if busy[n - 1] != 0 => return Ok(Some(busy[n - 1])),
                Ok(_) => {}
                Err(_) => {
                    let text =
                        "the device stopped it (it was not saved). Look there for the reason.";
                    return Err(Reason::new("broken_off", text));
                }
            }
        }
        let text = "the device did not say whether it has saved it";
        Err(Reason::new("unanswered", text))
    }
}

/// The device waits for its disk now, and may take nothing for longer than a minute. A folder that is stopped here
/// meanwhile must not be saved there, also when its end is on the way already. So this connection closes with a reset,
/// which throws away what is not read yet. Not so for a file: a reset could take away one that is whole.
fn may_take_long(stream: &TlsStream<TcpStream>) {
    let socket = socket2::SockRef::from(stream.get_ref().0);
    #[cfg(target_os = "linux")]
    only_our_limit(&socket);
    if let Err(e) = socket.set_linger(Some(Duration::ZERO)) {
        warn!("files: what is stopped may still be saved there: {e}");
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

/// Whether the device has closed it. It may have said before that it is busy.
async fn has_hung_up(stream: &mut TlsStream<TcpStream>) -> bool {
    let mut busy = [0; 64];
    let is_over = async { while matches!(stream.read(&mut busy).await, Ok(1..)) {} };
    tokio::time::timeout(A_LOOK, is_over).await.is_ok()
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

fn changed() -> Reason {
    Reason::new("changed", "it has changed since it was chosen")
}

fn is_off() -> Refusal {
    Refusal(ErrorCode::BadState, "sending is off".to_owned(), None)
}

fn not_connected() -> Refusal {
    let msg = "device is not connected".to_owned();
    Refusal(ErrorCode::NotConnected, msg, Some("not_connected"))
}

/// The device went away, or lost the right, while something was sent to it.
pub(super) fn gone(refusal: Refusal) -> Reason {
    let why = refusal.2.filter(|why| *why != "not_connected");
    let why = why.unwrap_or("broken_off");
    Reason::new(why, refusal.1)
}

pub(super) fn cannot_read(e: io::Error) -> Reason {
    let why = if is_too_big(&e) {
        "folder_too_big"
    } else {
        "cannot_read"
    };
    Reason::new(why, e.to_string())
}

/// What announces it, as one of these.
pub(super) fn offer(item: &Item, content: &Content, all: &[Item]) -> Packet {
    let mut packet = match item.folder {
        None => share_packet(json!({ "filename": item.name() })),
        Some((entries, bytes)) => {
            let body = json!({ "name": item.name(), "entries": entries, "bytes": bytes });
            let body = body.as_object().cloned().unwrap_or_default();
            Packet::new(packet::TYPE_FOLDER, body)
        }
    };
    let mut say = |key: &str, value| packet.body.insert(key.to_owned(), value);
    say("numberOfFiles", json!(all.len()));
    say("totalPayloadSize", json!(disk::bytes_of(all)));
    if let Content::File(Source {
        modified: Some(ms), ..
    }) = content
    {
        say("lastModified", json!(ms));
    }
    packet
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
async fn open_next<'a>(
    items: &mut std::slice::Iter<'a, Item>,
    guard: &mpsc::Sender<()>,
) -> Option<(&'a Item, io::Result<Content>)> {
    let item = items.next()?;
    Some((item, open(item, guard).await))
}

pub(super) async fn open(item: &Item, guard: &mpsc::Sender<()>) -> io::Result<Content> {
    if item.folder.is_some() {
        return open_walk(item, guard).await.map(Content::Folder);
    }
    let (path, pool, held) = (item.path.clone(), Handle::current(), guard.clone());
    let open = move || Source::open(&path, pool, held);
    let file = disk::run(Some(guard.clone()), open).await;
    file.map(Content::File)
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
