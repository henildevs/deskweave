// SPDX-License-Identifier: GPL-3.0-only

//! After a break we ask the device whether the rest of a job may still come (`deskweave.files.rest`), as somebody may
//! have stopped it there meanwhile. `rest.rs` is the other side.

use std::time::Duration;

use log::info;
use serde_json::json;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_rustls::server::TlsStream;

use super::disk::Item;
use super::rest::GO_ON;
use super::send::{Content, Link, gone, offer, open};
use super::{Files, Progress, Reason};
use crate::devices::LinkMsg;
use crate::packet::{self, Packet};

const PAUSE: Duration = Duration::from_secs(2);
/// In a row, without one more file that arrived.
const MAX_BREAKS: u32 = 10;

/// What we know of a job that can go on.
#[derive(Default)]
pub(super) struct Going {
    /// That of its first packet, if the device lets us ask.
    number: Option<i64>,
    pub(super) breaks: u32,
    /// So many files had arrived at the last one.
    done: usize,
    asked: Option<Instant>,
}

impl Going {
    /// Says in the packet which file of the job it is.
    pub(super) fn mark(&mut self, packet: &mut Packet, place: usize) {
        let job = *self.number.get_or_insert(packet.id);
        packet.body.insert("job".to_owned(), json!(job));
        packet.body.insert("place".to_owned(), json!(place));
    }
}

/// Anything else would be the same a moment later.
fn is_break(e: &Reason) -> bool {
    let breaks = [
        "broken_off",
        "not_taken",
        "timeout",
        "unanswered",
        "no_answer",
    ];
    e.why.is_some_and(|why| breaks.contains(&why))
}

impl Files {
    /// The connection of a file broke off. Waits for the device, and asks. Returns the connection for the next file,
    /// or `None` if that one is there already.
    pub(super) async fn ask(
        &self,
        id: u64,
        device: &str,
        items: &[Item],
        job: &mut Going,
        e: Reason,
        guard: &mpsc::Sender<()>,
    ) -> Result<Option<(TlsStream<TcpStream>, Link)>, Reason> {
        let done = self.arrived(id);
        let has_begun = done > 0 || e.why != Some("no_answer");
        if job.number.is_none() || !is_break(&e) || !has_begun {
            return Err(e);
        }
        if done > job.done {
            (job.done, job.breaks) = (done, 0);
        }
        job.breaks += 1;
        if job.breaks > MAX_BREAKS {
            let text = "the connection breaks off again and again";
            return Err(Reason::new("breaks_off", text));
        }
        info!("files: transfer {id} to {device} broke off: {}", e.text);
        self.set_away(id, true);
        let until = Instant::now() + self.rest_wait;
        loop {
            if let Some(asked) = job.asked {
                tokio::time::sleep_until(asked + PAUSE).await;
            }
            let link = tokio::time::timeout_at(until, self.link_of(device)).await;
            if link.is_err() || Instant::now() >= until {
                let text = "the device did not come back";
                return Err(Reason::new("stayed_away", text));
            }
            job.asked = Some(Instant::now());
            match self.question(id, device, &items[done..], job, guard).await {
                Err(e) if is_break(&e) => {}
                answer => {
                    self.set_away(id, false);
                    return answer;
                }
            }
        }
    }

    async fn question(
        &self,
        id: u64,
        device: &str,
        rest: &[Item],
        job: &mut Going,
        guard: &mpsc::Sender<()>,
    ) -> Result<Option<(TlsStream<TcpStream>, Link)>, Reason> {
        // Not if it is only away again.
        if let Err(refusal) = self.target(device, packet::TYPE_REST) {
            let is_away = refusal.2 == Some("not_connected");
            let mut e = gone(refusal);
            e.why = e.why.filter(|why| is_away || *why != "broken_off");
            return Err(e);
        }
        let item = &rest[0];
        let content = open(item, guard).await.map_err(super::send::cannot_read)?;
        self.is_same(id, item, &content, guard).await?;
        let mut packet = offer(item, &content, rest);
        job.mark(&mut packet, job.done);
        packet.body.insert("rest".to_owned(), json!(true));
        let (mut stream, link) = self.fetched(device, packet, content.size(), true).await?;
        match self.answer(&mut stream, &link).await? {
            None => {
                self.count_one(id);
                Ok(None)
            }
            Some(GO_ON) => Ok(Some((stream, link))),
            Some(_) => {
                let text = "the rest was stopped there or could not be saved, or deskweaved was \
                            restarted there";
                Err(Reason::new("stopped_there", text))
            }
        }
    }

    /// Whether it is still what the user has chosen. No file is ever put together from two moments.
    pub(super) async fn is_same(
        &self,
        id: u64,
        item: &Item,
        content: &Content,
        guard: &mpsc::Sender<()>,
    ) -> Result<(), Reason> {
        let is_same = match (content, item.folder) {
            (Content::Folder(_), Some(before)) => self.count(id, item, guard).await? == before,
            (Content::File(file), _) => (file.size, file.modified) == item.seen,
            (Content::Folder(_), None) => false,
        };
        let changed = || Reason::new("changed", "it has changed since it was chosen");
        is_same.then_some(()).ok_or_else(changed)
    }

    /// Tells the device that nothing more of the job comes. If it does not hear that, it hears no question either.
    pub(super) fn say_over(&self, device: &str) {
        if let Ok(to) = self.target(device, packet::TYPE_REST) {
            let packet = Packet::new(packet::TYPE_REST, serde_json::Map::new());
            let _ = to.tx.send(LinkMsg::Send(packet));
        }
    }

    async fn link_of(&self, device: &str) {
        let mut changes = self.ctx.registry.borrow().changes.subscribe();
        while !self.ctx.registry.borrow().has_link(device) && changes.changed().await.is_ok() {}
    }

    fn set_away(&self, id: u64, is_away: bool) {
        let mut state = self.state.borrow_mut();
        state.changes.mark(crate::changes::FILES);
        if let Some(t) = state.transfers.iter_mut().find(|t| t.id == id) {
            (t.progress, t.error) = match is_away {
                true => (
                    Progress::Waiting,
                    Some(Reason::new("away", "it waits for the device")),
                ),
                false => (Progress::Running, None),
            };
        }
    }

    /// How many files of the job have arrived.
    pub(super) fn arrived(&self, id: u64) -> usize {
        let done = self.state.borrow_mut().batch(id).map(|b| b.files_done);
        usize::try_from(done.unwrap_or(0)).unwrap_or(0)
    }

    pub(super) fn count_one(&self, id: u64) {
        if let Some(batch) = self.state.borrow_mut().batch(id) {
            batch.files_done += 1;
        }
    }
}
