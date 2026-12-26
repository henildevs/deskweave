// SPDX-License-Identifier: GPL-3.0-only

//! After a break the sender asks whether the rest of its job may still come (`deskweave.files.rest`). We remember the
//! last job of each device, and a stop is never taken for a break.

use std::net::IpAddr;

use log::debug;
use tokio::io::AsyncWriteExt;

use super::{Entry, Files, In, Job, Offer, Progress, Reason, State, Task, Transfer, What};
use super::{new_batch, number_of_files, total_bytes};
use crate::packet::{self, Packet};

/// The answers. A proper end without one means: this file is here.
const GO_ON: u8 = 1;
const NO: u8 = 2;

/// The last job of a device.
pub(super) struct LastJob {
    number: i64,
    /// The newest one of it. 0: there is none yet.
    pub(super) transfer: u64,
    /// Its files before this place are saved, and before the other one it ends.
    saved: u64,
    end: u64,
    /// It was stopped here, or a file of it could not be saved.
    pub(super) is_stopped: bool,
}

/// Which file of which job a packet announces.
#[derive(Clone, Copy)]
pub(super) struct Place {
    /// The number of the first packet of the job.
    pub(super) job: i64,
    place: u64,
    /// How many files are left, and their bytes, if this asks whether they may come.
    question: Option<(u64, Option<u64>)>,
}

impl Place {
    pub(super) fn is_question(&self) -> bool {
        self.question.is_some()
    }
}

impl State {
    /// Whether this file may come. A question waits its turn first.
    pub(super) fn takes(&mut self, device: &str, place: Place, files: u64) -> bool {
        match self.last_jobs.get(device) {
            _ if place.is_question() => true,
            Some(last) if last.number == place.job => !last.is_stopped,
            _ => {
                let job = LastJob {
                    number: place.job,
                    transfer: 0,
                    saved: place.place,
                    end: place.place.saturating_add(files),
                    is_stopped: false,
                };
                self.last_jobs.insert(device.to_owned(), job);
                true
            }
        }
    }

    fn open_job(&mut self, device: &str, number: i64) -> Option<&mut LastJob> {
        let last = self.last_jobs.get_mut(device);
        last.filter(|last| last.number == number && !last.is_stopped)
    }

    /// A file of it has ended.
    pub(super) fn place_ended(&mut self, device: &str, place: Place, error: Option<&Reason>) {
        let Some(last) = self.open_job(device, place.job) else {
            return;
        };
        match error {
            // Not one behind a gap: then the one before it would count as saved, too.
            None => last.saved += u64::from(last.saved == place.place),
            Some(e) => last.is_stopped = !matches!(e.why, Some("broken_off" | "no_answer")),
        }
    }

    /// The rest comes, as a transfer of its own. The one before it is over.
    fn go_on(&mut self, device: &str, entry: &Entry, place: Place) -> Option<u64> {
        let (files, bytes) = place.question?;
        let last = self.open_job(device, place.job)?;
        last.end = place.place.saturating_add(files);
        let old = last.transfer;
        // The link was lost between two files.
        if self
            .transfers
            .iter()
            .any(|t| t.id == old && t.progress.is_active())
        {
            let error = Reason::new("broken_off", "the connection broke off");
            self.end(old, Progress::Failed, Some(error));
        }
        let mut batch = new_batch(files, bytes);
        batch.job = Some(Job {
            files,
            bytes,
            first: entry.name.clone(),
        });
        batch.name = Some(entry.name.clone());
        batch.rest = entry.size.unwrap_or(u64::MAX);
        let id = self.add(device, In, Progress::Running, What::Files(batch));
        self.open_job(device, place.job)?.transfer = id;
        Some(id)
    }

    /// It broke off, and the rest of its job may still come.
    pub(super) fn waits(&self, t: &Transfer) -> bool {
        let last = self.last_jobs.get(&t.device);
        t.progress == Progress::Failed
            && last.is_some_and(|last| {
                last.transfer == t.id && !last.is_stopped && last.saved < last.end
            })
    }

    /// Somebody stops what waits for its rest.
    pub(super) fn stop_rest(&mut self, id: u64) -> bool {
        let waiting = self.transfers.iter().find(|t| t.id == id && self.waits(t));
        let Some(device) = waiting.map(|t| t.device.clone()) else {
            return false;
        };
        if let Some(last) = self.last_jobs.get_mut(&device) {
            last.is_stopped = true;
        }
        self.end(id, Progress::Cancelled, None);
        true
    }
}

impl Files {
    /// What the packet says about its job. An error: it is a question that makes no sense.
    pub(super) fn place(
        &self,
        device: &str,
        packet: &Packet,
        has_answer: bool,
    ) -> Result<Option<Place>, ()> {
        let is_question = packet.body_bool("rest") == Some(true);
        let place = packet
            .body_i64("place")
            .and_then(|place| u64::try_from(place).ok());
        let place = packet.body_i64("job").zip(place);
        match place.filter(|_| has_answer && self.lists(device, packet::TYPE_REST)) {
            Some((job, place)) => Ok(Some(Place {
                job,
                place,
                question: is_question.then(|| (number_of_files(packet), total_bytes(packet))),
            })),
            None if is_question => Err(()),
            None => Ok(None),
        }
    }

    /// Tells the sender that this one is not wanted, and forgets the one before it.
    pub(super) fn refuse(state: &mut State, mut offer: Offer, ip: IpAddr) {
        offer.refuse(ip);
        state.last_offers.retain(|last| last.device != offer.device);
        state.last_offers.push(offer);
    }

    /// Answers a question that has its turn. `true`: its file comes now, on the same connection.
    pub(super) async fn goes_on(&self, device: &str, entry: &mut Entry, place: Place) -> bool {
        let Ok(Some(mut stream)) = self.connect(device, entry).await else {
            return false;
        };
        let saved = {
            let mut state = self.state.borrow_mut();
            state.open_job(device, place.job).map(|last| last.saved)
        };
        let answer = match saved {
            Some(saved) if place.place < saved => None,
            Some(_) => Some(GO_ON),
            None => Some(NO),
        };
        debug!("files: {device} asks for the rest of a job, the answer is {answer:?}");
        let say = async {
            if let Some(answer) = answer {
                stream.write_all(&[answer]).await?;
            }
            match answer {
                Some(GO_ON) => stream.flush().await,
                _ => stream.shutdown().await,
            }
        };
        let said = tokio::time::timeout(self.limits.timeout, say).await;
        if answer != Some(GO_ON) || !matches!(said, Ok(Ok(()))) {
            return false;
        }
        // Not if it was stopped meanwhile.
        let Some(id) = self.state.borrow_mut().go_on(device, entry, place) else {
            return false;
        };
        entry.transfer = id;
        entry.connection = Some(Task::spawn(async { Ok(stream) }));
        true
    }
}
