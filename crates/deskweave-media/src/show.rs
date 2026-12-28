// SPDX-License-Identifier: GPL-3.0-only

//! The end whose screen is seen. The network has a thread of its own, this one, and the pictures another one.

use std::net::UdpSocket;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use deskweave_core::screen_line::FromMedia;
use quinn::{Connection, RecvStream, SendStream};
use tokio::sync::mpsc::{Receiver, Sender, channel};

use crate::end::End;
use crate::keys::Mine;
use crate::line::{Mouth, Orders};
use crate::message::{FromView, Note, Pointer, part_head};
use crate::pace::Pace;
use crate::tiles::{Coder, Frame, Offer, Part, Rect};
use crate::way::{Way, call, read_from_view};

/// If nobody sees the view for so long, the session is over.
const HIDDEN: Duration = Duration::from_secs(30);
/// If the way holds up a picture for longer, dear tiles go at half size, until the next one would need less than half of this.
const GOOD_TIME: Duration = Duration::from_millis(250);
/// The view says that it is less sharp only after so long,
const SOFT_FOR: Duration = Duration::from_secs(1);
/// and then for at least so long.
const SAID_FOR: Duration = Duration::from_secs(2);
/// For so long after anything new, as somebody may be typing, only one part that makes something sharp is under way. So the
/// next letter waits for that one at most.
const LATELY: Duration = Duration::from_secs(1);
/// How often it is looked whether that part has arrived.
const LOOK: Duration = Duration::from_millis(5);

/// What takes the pictures. Its calls block, in a thread of their own.
pub trait Source {
    /// Waits until something may have changed since the last picture, and at the first call not at all. `None` if nothing
    /// has within the limit.
    fn wait(&mut self, limit: Option<Duration>) -> Result<Option<New>, End>;
    /// The screen as it is now, and where it may be different from the picture before.
    fn grab(&mut self) -> Result<(Frame<'_>, &[Rect]), End>;
    /// What is new about the pointer, if it is not in the picture. Does not wait.
    fn pointer(&mut self) -> Result<Vec<Pointer>, End> {
        Ok(Vec::new())
    }
}

pub enum New {
    Picture,
    /// Only the pointer.
    Pointer,
    /// The display went off to save power, or it is on again.
    ScreenOff(bool),
}

/// What goes to the view, in this order.
enum Out {
    Part(Part),
    Pointer(Pointer),
    Note(Note),
}

#[derive(Default)]
struct Streams {
    part: Option<SendStream>,
    lasting: Option<SendStream>,
}

/// Ends the session at once, from any thread and without waiting, also while nobody asks the source for anything. The first
/// reason counts.
pub type Ends = Box<dyn Fn(End) + Send + Sync>;

/// Opened only when both ends know each other.
pub type Open = fn(Ends) -> Result<Box<dyn Source>, End>;

/// What both threads need to know.
struct Shared {
    pace: Mutex<(Pace, bool)>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, (Pace, bool)> {
        self.pace.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits until a part may go out, and says how large it may be, and how long the way held it up. `new`: it would be the
    /// first one of a new picture.
    fn room(&self, new: bool) -> (usize, Duration) {
        let mut held = Duration::ZERO;
        let mut now = self.lock();
        loop {
            let (pace, seen) = &*now;
            if let Some(room) = pace.room(Instant::now())
                && *seen
                && (!new || pace.may_begin())
            {
                return (room, held);
            }
            let (seen, begun) = (*seen, Instant::now());
            now = (self.changed.wait(now)).unwrap_or_else(PoisonError::into_inner);
            // While nobody can see the view, it is not the way.
            if seen {
                held += begun.elapsed();
            }
        }
    }

    fn hear(&self, said: FromView) -> Result<(), End> {
        let mut now = self.lock();
        match said {
            FromView::Got(number) => now.0.got(Instant::now(), number),
            FromView::Drawn(picture) => now.0.drawn(picture),
            FromView::Seen(is) => {
                now.1 = is;
                Ok(())
            }
        }
        .map_err(|_| End::Broken)?;
        self.changed.notify_all();
        Ok(())
    }
}

pub async fn session(
    socket: UdpSocket,
    mine: Mine,
    mut orders: Orders,
    mouth: &'static Mouth,
    open: Open,
) -> End {
    let peer = match orders.recv().await {
        Some(Ok(peer)) => peer,
        Some(Err(end)) => return end,
        None => return End::Stopped,
    };
    let called = tokio::select! {
        called = call(socket, &mine, peer) => called,
        end = last_order(&mut orders) => Err(end),
    };
    let (way, mut view, seen) = match called {
        Ok(all) => all,
        Err(end) => return end,
    };
    mouth.say(&FromMedia::Connected);
    // All streams have to stay until the goodbye has arrived. What ends too early is a mistake, and might be read first.
    let mut streams = Streams::default();
    let end = pictures(&way, &mut view, seen, orders, mouth, open, &mut streams).await;
    way.close(end, None).await
}

/// Nothing may come after the other end is known, but the last word.
pub async fn last_order(orders: &mut Orders) -> End {
    match orders.recv().await {
        Some(Ok(_)) => End::Broken,
        Some(Err(end)) => end,
        None => End::Stopped,
    }
}

async fn pictures(
    way: &Way,
    view: &mut RecvStream,
    seen: bool,
    mut orders: Orders,
    mouth: &'static Mouth,
    open: Open,
    streams: &mut Streams,
) -> End {
    let connection = &way.connection;
    let pace = Pace::new(Instant::now(), connection.rtt());
    // It lives as long as the program.
    let shared: &'static Shared = Box::leak(Box::new(Shared {
        pace: Mutex::new((pace, seen)),
        changed: Condvar::new(),
    }));
    // One beside the one that is written.
    let (parts, out) = channel(1);
    let (failed, mut failure) = channel(1);
    thread::spawn(move || {
        let ends = failed.clone();
        let ends = Box::new(move |end| {
            let _ = ends.try_send(end);
        });
        let end = open(ends).and_then(|source| take_pictures(source, shared, &parts));
        let _ = failed.blocking_send(end.map_or_else(|end| end, |never| match never {}));
    });
    tokio::select! {
        end = last_order(&mut orders) => end,
        end = hear(connection, view, seen, shared) => end,
        end = write(connection, out, mouth, streams) => end,
        Some(end) = failure.recv() => end,
        _ = connection.closed() => End::Silent,
    }
}

pub(crate) enum Never {}

/// When the view says that it is less sharp because the network is slow. Not for a moment only, so it does not flicker.
#[derive(Default)]
struct Sentence {
    /// Since when something is less sharp.
    soft: Option<Instant>,
    /// Since when it stands there.
    said: Option<Instant>,
}

impl Sentence {
    fn next(&mut self, now: Instant, is_soft: bool) -> Option<Note> {
        self.soft = is_soft.then(|| self.soft.unwrap_or(now));
        match (self.soft, self.said) {
            (Some(since), None) if now >= since + SOFT_FOR => {
                self.said = Some(now);
                Some(Note::Slow)
            }
            (None, Some(since)) if now >= since + SAID_FOR => {
                self.said = None;
                Some(Note::Sharp)
            }
            _ => None,
        }
    }

    fn ends_at(&self) -> Option<Instant> {
        self.said.map(|since| since + SAID_FOR)
    }
}

/// Whether the way is slow: by how long it holds up a picture, not by a number of Mbit/s.
#[derive(Default)]
struct Slow {
    /// How long it held up this picture.
    held: Duration,
    /// Whether that was too long, for this one or for one before it.
    is: bool,
}

impl Slow {
    /// A new picture, that would need so long without any tile at half size.
    fn begins(&mut self, takes: Duration) {
        self.held = Duration::ZERO;
        self.is &= takes > GOOD_TIME / 2;
    }

    fn held(&mut self, longer: Duration) -> bool {
        self.held += longer;
        self.is |= self.held > GOOD_TIME;
        self.is
    }
}

fn take_pictures(
    mut source: Box<dyn Source>,
    shared: &Shared,
    out: &Sender<Out>,
) -> Result<Never, End> {
    let send = |new| out.blocking_send(new).map_err(|_| End::Stopped);
    let send_part = |part: Part| {
        let size = part.bytes.len();
        (shared.lock().0).sent(Instant::now(), part.number, part.picture, size, part.last);
        send(Out::Part(part))
    };
    let mut coder = Coder::new();
    let mut sentence = Sentence::default();
    // Something changed that could not be taken yet.
    let mut owed = false;
    let mut slow = Slow::default();
    let mut newest = Instant::now();
    loop {
        if coder.is_free() {
            shared.room(true);
            let now = Instant::now();
            let sharpens_at = coder.sharpens_at();
            if let Some(note) = sentence.next(now, sharpens_at.is_some()) {
                send(Out::Note(note))?;
            }
            let until = sharpens_at.or(sentence.ends_at());
            let limit = until.map(|at| at.saturating_duration_since(now));
            let new = if owed {
                Some(New::Picture)
            } else {
                source.wait(limit)?
            };
            // Meanwhile somebody may have hidden the view.
            let (room, _) = shared.room(true);
            if new.is_some() {
                newest = Instant::now();
            }
            match new {
                None => {
                    if newest.elapsed() < LATELY && !shared.lock().0.is_idle() {
                        thread::sleep(LOOK);
                    } else if let Some(part) = coder.sharpen(Instant::now(), room) {
                        send_part(part)?;
                    }
                    continue;
                }
                Some(New::Picture) => {}
                Some(New::Pointer) => {
                    for new in source.pointer()? {
                        send(Out::Pointer(new))?;
                    }
                    continue;
                }
                Some(New::ScreenOff(is)) => {
                    let note = if is { Note::ScreenOff } else { Note::ScreenOn };
                    send(Out::Note(note))?;
                    continue;
                }
            }
            let (frame, changed) = source.grab()?;
            match coder.offer(Instant::now(), frame, changed) {
                Offer::Nothing => {
                    owed = false;
                    continue;
                }
                Offer::Begun => {
                    owed = false;
                    slow.begins(shared.lock().0.takes(coder.expects()));
                }
                Offer::Later(at) => {
                    owed = true;
                    thread::sleep(at.saturating_duration_since(Instant::now()));
                    continue;
                }
            }
        }
        let (room, longer) = shared.room(false);
        coder.soften(slow.held(longer));
        // There is one, as the picture is not out whole.
        let Some(part) = coder.part(room) else {
            continue;
        };
        send_part(part)?;
        // While much is under way, the pointer still moves.
        for new in source.pointer()? {
            send(Out::Pointer(new))?;
        }
    }
}

/// One stream for each part, and a lasting one for all that is small. All parts go out in the order of the numbers.
async fn write(
    connection: &Connection,
    mut news: Receiver<Out>,
    mouth: &Mouth,
    streams: &mut Streams,
) -> End {
    let mut is_first = true;
    while let Some(new) = news.recv().await {
        // Also when there is only to say why no picture comes: from now on somebody looks.
        if std::mem::take(&mut is_first) {
            mouth.say(&FromMedia::Drawing);
        }
        let small = match new {
            Out::Pointer(pointer) => pointer.write(),
            Out::Note(note) => note.write(),
            Out::Part(part) => {
                let Ok(stream) = connection.open_uni().await else {
                    return End::Broken;
                };
                let stream = streams.part.insert(stream);
                let _ = stream.set_priority((i32::MAX - 1).wrapping_sub_unsigned(part.number));
                let head = part_head(part.bytes.len());
                if stream.write_all(&head).await.is_err()
                    || stream.write_chunk(part.bytes.into()).await.is_err()
                {
                    return End::Broken;
                }
                let _ = stream.finish();
                continue;
            }
        };
        if streams.lasting.is_none() {
            streams.lasting = connection.open_uni().await.ok();
        }
        let Some(stream) = &mut streams.lasting else {
            return End::Broken;
        };
        // Before all parts.
        let _ = stream.set_priority(i32::MAX);
        if stream.write_all(&small).await.is_err() {
            return End::Broken;
        }
    }
    // The thread that takes the pictures says why.
    std::future::pending().await
}

async fn hear(
    connection: &Connection,
    view: &mut RecvStream,
    mut seen: bool,
    shared: &Shared,
) -> End {
    let mut until = tokio::time::Instant::now() + HIDDEN;
    loop {
        let said = if seen {
            read_from_view(connection, view).await
        } else {
            match tokio::time::timeout_at(until, read_from_view(connection, view)).await {
                Ok(said) => said,
                Err(_) => return End::Hidden,
            }
        };
        let said = match said {
            Ok(said) => said,
            Err(end) => return end,
        };
        if let FromView::Seen(is) = said {
            if seen && !is {
                until = tokio::time::Instant::now() + HIDDEN;
            }
            seen = is;
        }
        if let Err(end) = shared.hear(said) {
            return end;
        }
    }
}

#[cfg(test)]
mod tests;
