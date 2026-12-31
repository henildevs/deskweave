// SPDX-License-Identifier: GPL-3.0-only

//! After a break we ask the device whether the rest of a job may still come (`deskweave.files.rest`), as somebody may
//! have stopped it there meanwhile. `rest.rs` is the other side.

use std::time::{Duration, Instant};

use log::info;
use tokio::net::TcpStream;
use tokio_rustls::server::TlsStream;

use super::rest::GO_ON;
use super::send::{Link, gone};
use super::{Files, Progress, Reason, What};
use crate::devices::LinkMsg;
use crate::json::json;
use crate::packet::{self, Packet};

/// So many times as long the pause gets while the device is there and does not answer: up to a minute.
const LONGER: u32 = 30;
/// In a row, without one more file that arrived.
const MAX_BREAKS: u32 = 10;
pub(super) const IS_HERE: &str = "is_here";

/// What we know of a job that can go on.
#[derive(Default)]
pub(super) struct Going {
    /// That of its first packet, if the device lets us ask.
    number: Option<i64>,
    pub(super) breaks: u32,
    /// So many files had arrived at the last one.
    done: usize,
    /// When it broke off. Until the device has said that it may go on, the next packet is a question.
    pub(super) since: Option<Instant>,
    /// Before the next question.
    pause: Duration,
    /// The folders have to be counted again: after a break, and with each new link. Not before each question, as that can
    /// be a million files.
    pub(super) counts: bool,
    /// On which the last file was offered.
    link: Link,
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
    /// Says in the packet which file of the job it is, and whether that is a question. Not to a device that knows
    /// nothing of this.
    pub(super) fn mark(
        &self,
        device: &str,
        packet: &mut Packet,
        place: usize,
        job: &mut Going,
        has_answer: bool,
    ) -> Result<(), Reason> {
        let asks = job.since.is_some();
        match self.target(device, packet::TYPE_REST) {
            Err(refusal) if asks => return Err(gone(refusal)),
            Ok(to) if has_answer => job.link = Some(to.tx),
            _ => return Ok(()),
        }
        let number = *job.number.get_or_insert(packet.id);
        let mut say = |key: &str, value| packet.body.insert(key.to_owned(), value);
        say("job", json!(number));
        say("place", json!(place));
        if asks {
            say("rest", json!(true));
        }
        Ok(())
    }

    /// It broke off, or nobody answered the question. Waits until it can be asked, or an error: it is over.
    pub(super) async fn wait_to_ask(
        &self,
        id: u64,
        device: &str,
        job: &mut Going,
        e: Reason,
    ) -> Result<(), Reason> {
        let done = self.arrived(id);
        let has_begun = done > 0 || job.breaks > 0 || e.why != Some("no_answer");
        if job.number.is_none() || !is_break(&e) || !has_begun {
            return Err(e);
        }
        // A question that nobody has answered costs nothing, and is no break.
        if job.since.is_none() {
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
            // At once after the first one, as somebody may have stopped it there.
            (job.pause, job.counts) = (self.pause * (job.breaks - 1).min(1), true);
        }
        let since = *job.since.get_or_insert_with(Instant::now);
        let link = job.link.take();
        let longer = job.pause.saturating_sub(self.pause);
        tokio::time::sleep(job.pause - longer).await;
        let link_ends = async {
            if let Some(link) = link {
                link.closed().await;
            }
        };
        // With a new link it begins again.
        match tokio::time::timeout(longer, link_ends).await {
            Ok(()) => (job.pause, job.counts) = (self.pause, true),
            Err(_) => job.pause = (job.pause * 2).clamp(self.pause, self.pause * LONGER),
        }
        let left = self.rest_wait.saturating_sub(since.elapsed());
        self.wait_for_link(device, left).await;
        if since.elapsed() < self.rest_wait {
            return Ok(());
        }
        let text = "the device did not come back";
        Err(Reason::new("stayed_away", text))
    }

    /// The answer, if this was a question. An error with `is_here`: it has this file already, and the next one can come.
    pub(super) async fn may_go_on(
        &self,
        id: u64,
        stream: &mut TlsStream<TcpStream>,
        link: &Link,
        job: &mut Going,
    ) -> Result<(), Reason> {
        if job.since.is_none() {
            return Ok(());
        }
        let answer = self.answer(stream, link).await?;
        job.since = None;
        self.set_away(id, false);
        // Only these two say whether it had arrived. A "no" can also mean that nobody there remembers.
        if answer.is_none_or(|answer| answer == GO_ON) {
            self.set_unanswered(id, false);
        }
        match answer {
            Some(GO_ON) => Ok(()),
            None => {
                self.count_one(id);
                Err(Reason::new(IS_HERE, ""))
            }
            Some(_) => {
                let text = "the rest was stopped there or could not be saved, or deskweaved was \
                            restarted there";
                Err(Reason::new("stopped_there", text))
            }
        }
    }

    /// Tells the device that nothing more of the job comes. If it does not hear that, it hears no question either.
    pub(super) fn say_over(&self, device: &str) {
        if let Ok(to) = self.target(device, packet::TYPE_REST) {
            let packet = Packet::new(packet::TYPE_REST, serde_json::Map::new());
            let _ = to.tx.send(LinkMsg::Send(packet));
        }
    }

    fn set_away(&self, id: u64, is_away: bool) {
        let mut state = self.state.borrow_mut();
        state.changes.mark(crate::changes::FILES);
        if let Some(t) = state.transfers.iter_mut().find(|t| t.id == id) {
            if let (true, What::Files(batch)) = (is_away, &mut t.what) {
                batch.last_end = std::time::Instant::now();
            }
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
