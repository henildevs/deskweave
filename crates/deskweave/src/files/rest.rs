// SPDX-License-Identifier: GPL-3.0-only

//! After a break the sender asks whether the rest of its job may still come (`deskweave.files.rest`). We remember the
//! last job of each device, and a stop is never taken for a break.

use std::net::IpAddr;

use log::debug;
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;

use super::{Entry, Files, In, Job, Offer, Progress, Reason, State, Transfer, What};
use super::{new_batch, number_of_files, total_bytes};
use crate::changes;
use crate::packet::{self, Packet};

/// The answers. A proper end without one means: this file is here.
pub(super) const GO_ON: u8 = 1;
const NO: u8 = 2;

/// The last job of a device.
pub(super) struct LastJob {
    pub(super) device: String,
    pub(super) number: i64,
    /// The newest one of it. 0: there is none yet.
    pub(super) transfer: u64,
    /// This very run of Weave has saved each file before this place, and only that makes "it is here" true. Before the
    /// other one the job ends.
    /// `None`: its first file came before this run, or was not seen. So nobody knows about the others either.
    saved: Option<u64>,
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
    /// It begins a job.
    pub(super) fn is_first(&self) -> bool {
        self.place == 0 && !self.is_question()
    }

    pub(super) fn is_question(&self) -> bool {
        self.question.is_some()
    }
}

impl State {
    /// Whether this file may come. A question waits its turn first. `docs/protocol.md` has the table for this and for
    /// [`Self::answer`]. Each file with a place makes its job the one that is remembered, so a stop finds the right one.
    pub(super) fn takes(&mut self, device: &str, place: Place, files: u64) -> bool {
        match self.last_job(device) {
            _ if place.is_question() => true,
            Some(last) if last.number == place.job && last.is_stopped => false,
            Some(last) if last.number == place.job && !place.is_first() => true,
            // The first one always begins a job, also if a clock was set back and the number was there before.
            _ => {
                let job = LastJob {
                    device: device.to_owned(),
                    number: place.job,
                    transfer: 0,
                    saved: place.is_first().then_some(0),
                    end: files,
                    is_stopped: false,
                };
                self.last_jobs.retain(|last| last.device != device);
                self.last_jobs.push(job);
                true
            }
        }
    }

    pub(super) fn last_job(&mut self, device: &str) -> Option<&mut LastJob> {
        self.last_jobs.iter_mut().find(|last| last.device == device)
    }

    /// Its sender says that nothing more comes.
    pub(super) fn is_over(&mut self, device: &str) {
        self.changes.mark(changes::FILES);
        if let Some(last) = self.last_job(device) {
            last.is_stopped = true;
        }
    }

    /// To a question that has its turn. `None`: this file is here.
    fn answer(&mut self, device: &str, place: Place) -> Option<u8> {
        let last = self.open_job(device, place.job);
        match last.and_then(|last| last.saved) {
            None => Some(NO),
            Some(saved) if place.place < saved => None,
            Some(_) => Some(GO_ON),
        }
    }

    fn open_job(&mut self, device: &str, number: i64) -> Option<&mut LastJob> {
        self.last_job(device)
            .filter(|last| last.number == number && !last.is_stopped)
    }

    /// A file of it has ended.
    pub(super) fn place_ended(&mut self, device: &str, place: Place, error: Option<&Reason>) {
        let Some(last) = self.open_job(device, place.job) else {
            return;
        };
        match error {
            // Not one behind a gap: then the one before it would count as saved, too.
            None if last.saved == Some(place.place) => last.saved = Some(place.place + 1),
            None => {}
            Some(e) => last.is_stopped = !matches!(e.why, Some("broken_off" | "no_answer")),
        }
    }

    /// The rest comes, as a transfer of its own. The one before it is over.
    fn go_on(&mut self, device: &str, entry: &Entry, place: Place) -> Option<u64> {
        let (files, bytes) = place.question?;
        let last = self.open_job(device, place.job)?;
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
        // Of a sender that does not wait for the answer. No question has a transfer yet.
        let waiting = if old > 0 {
            self.move_waiting(device, old, id)
        } else {
            0
        };
        if let Some(batch) = self.batch(id) {
            batch.waiting = waiting;
        }
        Some(id)
    }

    /// It broke off, and the rest of its job may still come.
    pub(super) fn waits(&self, t: &Transfer) -> bool {
        let mut jobs = self.last_jobs.iter();
        t.progress == Progress::Failed
            && jobs.any(|last| {
                last.transfer == t.id
                    && !last.is_stopped
                    && last.saved.is_some_and(|saved| saved < last.end)
            })
    }

    /// Somebody stops what waits for its rest.
    pub(super) fn stop_rest(&mut self, id: u64) -> bool {
        let waiting = self.transfers.iter().find(|t| t.id == id && self.waits(t));
        let Some(device) = waiting.map(|t| t.device.clone()) else {
            return false;
        };
        if let Some(last) = self.last_job(&device) {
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
    pub(super) async fn goes_on(
        &self,
        device: &str,
        entry: &mut Entry,
        place: Place,
        stream: &mut TlsStream<TcpStream>,
    ) -> bool {
        let answer = self.state.borrow_mut().answer(device, place);
        debug!("files: {device} asks for the rest of a job, the answer is {answer:?}");
        if let Some(byte) = answer
            && !self.say(stream, byte).await
        {
            return false;
        }
        if answer != Some(GO_ON) {
            self.close(stream).await;
            return false;
        }
        // Not if it was stopped meanwhile.
        let id = self.state.borrow_mut().go_on(device, entry, place);
        entry.transfer = id.unwrap_or(0);
        id.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The table in `docs/protocol.md`, cell by cell. Two of four files are saved, if the first one was seen.
    #[test]
    fn each_packet_gets_what_the_table_says() {
        let place = |job, place, question| Place {
            job,
            place,
            question,
        };
        let packet = |at| place(7, at, None);
        let asks = |at| place(7, at, Some((1, None)));
        let nothing = |_: &mut State| {};
        let other = |state: &mut State| {
            assert!(state.takes("a", place(6, 0, None), 4));
            state.place_ended("a", place(6, 0, None), None);
        };
        let seen = |state: &mut State| {
            for at in 0..2 {
                assert!(state.takes("a", packet(at), 4));
                state.place_ended("a", packet(at), None);
            }
        };
        let unseen = |state: &mut State| {
            assert!(state.takes("a", packet(1), 4));
            state.place_ended("a", packet(1), None);
        };
        let stopped = |state: &mut State| {
            seen(state);
            state.last_job("a").expect("it").is_stopped = true;
        };
        let stopped_unseen = |state: &mut State| {
            unseen(state);
            state.last_job("a").expect("it").is_stopped = true;
        };
        let (no, go_on, is_here) = (Some(NO), Some(GO_ON), None);
        // Whether the first and a later file may come, and the answers about places 0, 1 and 2.
        type Before<'a> = &'a dyn Fn(&mut State);
        let cells: [(Before, [bool; 2], [Option<u8>; 3]); 6] = [
            (&nothing, [true, true], [no; 3]),
            (&other, [true, true], [no; 3]),
            (&seen, [true, true], [is_here, is_here, go_on]),
            (&unseen, [true, true], [no; 3]),
            (&stopped, [false, false], [no; 3]),
            (&stopped_unseen, [false, false], [no; 3]),
        ];
        for (n, (before, comes, answers)) in cells.into_iter().enumerate() {
            let state = || {
                let mut state = State::default();
                before(&mut state);
                state
            };
            for (at, comes) in [0, 2].into_iter().zip(comes) {
                assert_eq!(state().takes("a", packet(at), 4), comes, "{n}: {at}");
            }
            for (at, answer) in (0..).zip(answers) {
                assert!(state().takes("a", asks(at), 4), "a question waits its turn");
                assert_eq!(state().answer("a", asks(at)), answer, "{n}: {at}");
                assert_eq!(state().answer("b", asks(at)), no, "not its own");
            }
        }
        // A first file begins from nothing, and a stop finds a job whose first file was not seen.
        let mut state = State::default();
        seen(&mut state);
        assert!(state.takes("a", packet(0), 4));
        assert_eq!(state.answer("a", asks(0)), go_on);
        assert!(state.takes("a", place(8, 3, None), 4));
        let last = state.last_job("a").expect("it");
        assert_eq!((last.number, last.saved), (8, None));
    }

    #[test]
    fn what_is_stopped_during_the_answer_does_not_go_on() {
        let mut state = State::default();
        let place = |place, question| Place {
            job: 7,
            place,
            question,
        };
        assert!(state.takes("a", place(0, None), 2));
        let question = place(0, Some((2, None)));
        let entry = Entry {
            id: 9,
            transfer: 0,
            place: Some(question),
            name: "x".to_owned(),
            size: Some(1),
            folder: None,
            is_awaited: true,
            port: Some(1),
            peer_ip: IpAddr::from([127, 0, 0, 1]),
            modified: None,
            connection: None,
            has_failed: std::rc::Rc::default(),
        };
        assert!(state.go_on("a", &entry, question).is_some());
        // The first is a break, the second is not.
        state.place_ended("a", place(0, None), Some(&Reason::new("no_answer", "x")));
        assert!(state.open_job("a", 7).is_some());
        state.place_ended("a", place(0, None), Some(&Reason::new("disk_full", "x")));
        let count = state.transfers.len();
        assert!(state.go_on("a", &entry, question).is_none());
        assert_eq!(state.transfers.len(), count);
    }
}
