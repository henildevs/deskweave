// SPDX-License-Identifier: GPL-3.0-only

//! The end that looks, as far as the network goes. It has a thread of its own, because on Windows moving a view can hold
//! up everything else in that one's thread.

use std::cell::Cell;
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use deskweave_core::screen_line::FromMedia;
use quinn::{Connection, RecvStream, SendStream};
use tokio::sync::mpsc::{Receiver, Sender, channel};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;
use tokio::time::sleep;

use crate::capture::Shape;
use crate::end::End;
use crate::keys::Mine;
use crate::line::{Mouth, Orders};
use crate::message::{FromShow, FromView, HEAD, Note, Pointer, Screens};
use crate::pace::WAITING_PICTURES;
use crate::show::{Never, last_order};
use crate::tiles::part_numbers;
use crate::way::{Over, PARTS, answer};

/// After so long without a byte the picture says that it is old.
const QUIET: Duration = Duration::from_secs(5);
/// How often that is looked at. At rest something comes more often.
const LOOK: Duration = Duration::from_secs(2);
/// While it is old, so that it is not for longer than it has to be.
const LOOK_AGAIN: Duration = Duration::from_millis(250);
/// So many notes in this time, and so many changes of the screen: after some seconds without a network they come at once.
const NOTES: u32 = 40;
const NOTES_WITHIN: Duration = Duration::from_secs(10);
/// Answers that wait to go out. Far more than there can be parts under way.
const ANSWERS: usize = 1024;

/// For the view.
pub enum News {
    Connected,
    /// The content of a part. While it is held, no other one can take its room.
    Part(Vec<u8>, OwnedSemaphorePermit),
    Note(Note),
    Screens(Screens),
    /// There is something new about it, to be taken.
    Pointer(Arc<Newest>),
    /// Nothing comes any more, or it does again.
    Quiet(bool),
}

/// The place of the other pointer and its shape. What the view has not taken yet gives way to what is newer, so nothing
/// piles up, and nothing waits behind it.
#[derive(Default)]
pub struct Newest(Mutex<(Option<Place>, Option<Shape>)>);

type Place = Option<(u16, u16)>;

impl Newest {
    /// Whether the view has to hear of it: it took all that was there before.
    pub fn put(&self, new: Pointer) -> bool {
        let mut now = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let is_first = now.0.is_none() && now.1.is_none();
        match new {
            Pointer::Place(place) => now.0 = Some(place),
            Pointer::Shape(shape) => now.1 = Some(shape),
        }
        is_first
    }

    pub fn take(&self) -> (Option<Place>, Option<Shape>) {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// From the view.
pub enum Say {
    Tell(FromView),
    End(End),
}

pub type Tell = Arc<dyn Fn(News) + Send + Sync>;

/// What the view says goes through this.
pub fn mailbox() -> (Sender<Say>, Receiver<Say>) {
    channel(ANSWERS)
}

pub async fn session(
    socket: UdpSocket,
    mine: Mine,
    mut orders: Orders,
    mouth: &'static Mouth,
    tell: Tell,
    (answers, mut says): (Sender<Say>, Receiver<Say>),
) -> End {
    let mut seen = true;
    let answered = {
        let closed = async {
            loop {
                match says.recv().await {
                    Some(Say::Tell(FromView::Seen(is))) => seen = is,
                    Some(Say::Tell(_)) => {}
                    Some(Say::End(end)) => return end,
                    None => return End::Closed,
                }
            }
        };
        let answered = async {
            let peer = orders.recv().await.unwrap_or(Err(End::Stopped))?;
            tokio::select! {
                answered = answer(socket, &mine, peer, true) => answered,
                end = last_order(&mut orders) => Err(end),
            }
        };
        tokio::select! {
            answered = answered => answered,
            end = closed => Err(end),
        }
    };
    let (way, mut stream) = match answered {
        Ok(all) => all,
        Err(end) => return end,
    };
    mouth.say(&FromMedia::Connected);
    tell(News::Connected);
    if !seen {
        let _ = answers.try_send(Say::Tell(FromView::Seen(false)));
    }
    // They have to stay until the goodbye has arrived: that somebody stops to read is a mistake, and might be heard first.
    let mut streams = JoinSet::new();
    // The number of the last picture that the other end may know to be drawn.
    let drawn = Cell::new(0);
    let end = tokio::select! {
        end = last_order(&mut orders) => end,
        end = read(&way.connection, &mut streams, &tell, &answers, &drawn) => end,
        end = write(&mut stream, says, &drawn) => end,
        never = listen_for_silence(&way.connection, &tell) => match never {},
        _ = way.connection.closed() => End::Silent,
    };
    way.close(end, Some(stream)).await
}

/// A part, and its room.
type Read = Result<(Vec<u8>, OwnedSemaphorePermit), Over>;

async fn read(
    connection: &Connection,
    streams: &mut JoinSet<Read>,
    tell: &Tell,
    answers: &Sender<Say>,
    drawn: &Cell<u32>,
) -> End {
    let room = Arc::new(Semaphore::new(PARTS));
    let lasting = Arc::new(AtomicBool::new(false));
    loop {
        // First the room, then the stream: the network holds back what we cannot take.
        let next = async {
            let permit = room.clone().acquire_owned().await.ok()?;
            Some((connection.accept_uni().await.ok()?, permit))
        };
        tokio::select! {
            next = next => {
                let Some((stream, permit)) = next else {
                    return End::Broken;
                };
                let (lasting, tell) = (lasting.clone(), tell.clone());
                streams.spawn(async move {
                    Ok((read_stream(stream, &lasting, &tell).await?, permit))
                });
            }
            Some(done) = streams.join_next() => {
                let (bytes, permit) = match done {
                    Ok(Ok(part)) => part,
                    Ok(Err(over)) => return over.answer(connection),
                    Err(_) => return End::Broken,
                };
                let Some((number, picture)) = part_numbers(&bytes) else {
                    return End::Broken;
                };
                // The view would have no time for anything else.
                if picture.wrapping_sub(drawn.get()) > WAITING_PICTURES as u32 {
                    return End::Broken;
                }
                // If they pile up, the other end sends more and more, but does not hear our answers.
                if answers.try_send(Say::Tell(FromView::Got(number))).is_err() {
                    return End::Broken;
                }
                tell(News::Part(bytes, permit));
            }
        }
    }
}

/// A part, whole. Or the one stream that lasts: then it only returns when something is wrong.
async fn read_stream(
    mut stream: RecvStream,
    lasting: &AtomicBool,
    tell: &Tell,
) -> Result<Vec<u8>, Over> {
    let over = |e| Over::new(&e, End::from_show);
    let mut head = [0; HEAD];
    stream.read_exact(&mut head).await.map_err(over)?;
    if let FromShow::Part(length) = FromShow::read(head).map_err(|_| End::Broken)? {
        let mut bytes = vec![0; length];
        stream.read_exact(&mut bytes).await.map_err(over)?;
        // And nothing after it.
        return match stream.read(&mut head).await {
            Ok(None) => Ok(bytes),
            _ => Err(End::Broken.into()),
        };
    }
    if lasting.swap(true, Ordering::Relaxed) {
        return Err(End::Broken.into());
    }
    let pointer = Arc::new(Newest::default());
    let [mut notes, mut changes] = [(); 2].map(|()| Notes::new(Instant::now()));
    loop {
        let what = FromShow::read(head).map_err(|_| End::Broken)?;
        let length = match what {
            FromShow::Part(_) => break,
            FromShow::Note => {
                if notes.are_too_many(Instant::now()) {
                    break;
                }
                1
            }
            FromShow::Screens => {
                if changes.are_too_many(Instant::now()) {
                    break;
                }
                Screens::LENGTH
            }
            FromShow::Place(length) | FromShow::Shape(length) => length,
        };
        let mut content = vec![0; length];
        stream.read_exact(&mut content).await.map_err(over)?;
        match what {
            FromShow::Note => tell(News::Note(Note::read(content[0]).map_err(|_| End::Broken)?)),
            FromShow::Screens => {
                let screens = Screens::read(&content).map_err(|_| End::Broken)?;
                tell(News::Screens(screens));
            }
            _ => {
                if pointer.put(what.pointer(&content).map_err(|_| End::Broken)?) {
                    tell(News::Pointer(pointer.clone()));
                }
            }
        }
        stream.read_exact(&mut head).await.map_err(over)?;
    }
    Err(End::Broken.into())
}

struct Notes {
    since: Instant,
    count: u32,
}

impl Notes {
    fn new(since: Instant) -> Self {
        Self { since, count: 0 }
    }

    /// With one more now.
    fn are_too_many(&mut self, now: Instant) -> bool {
        if now >= self.since + NOTES_WITHIN {
            *self = Self::new(now);
        }
        self.count += 1;
        self.count > NOTES
    }
}

/// Hears an end also while the other computer makes no room for the answers.
async fn write(stream: &mut SendStream, mut says: Receiver<Say>, drawn: &Cell<u32>) -> End {
    let mut waiting = Vec::new();
    loop {
        tokio::select! {
            said = says.recv() => match said {
                Some(Say::Tell(what)) => {
                    if let FromView::Drawn(picture) = what {
                        drawn.set(picture);
                    }
                    waiting.extend(what.write());
                    if waiting.len() > ANSWERS * (HEAD + FromView::LONGEST) {
                        return End::Broken;
                    }
                }
                Some(Say::End(end)) => return end,
                None => return End::Closed,
            },
            done = stream.write(&waiting), if !waiting.is_empty() => match done {
                Ok(length) => drop(waiting.drain(..length)),
                Err(_) => return End::Broken,
            },
        }
    }
}

/// After twice that time the connection itself ends.
async fn listen_for_silence(connection: &Connection, tell: &Tell) -> Never {
    let (mut heard, mut since, mut is_quiet) = (0, Instant::now(), false);
    loop {
        let until_old = QUIET.saturating_sub(since.elapsed());
        sleep(until_old.clamp(LOOK_AGAIN, LOOK)).await;
        // Only what the other end has really sent: it counts after it was decrypted.
        let frames = connection.stats().frame_rx;
        let now = frames.stream + frames.acks + frames.ping;
        if now != heard {
            (heard, since) = (now, Instant::now());
        }
        let quiet = since.elapsed() >= QUIET;
        if quiet != is_quiet {
            is_quiet = quiet;
            tell(News::Quiet(quiet));
        }
    }
}

#[cfg(test)]
mod tests;
