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
use crate::message::{FromView, part_head};
use crate::pace::Pace;
use crate::tiles::{Coder, Frame, Offer, Part, Rect};
use crate::way::{Way, call, read_from_view};

/// If nobody sees the view for so long, the session is over.
const HIDDEN: Duration = Duration::from_secs(30);

/// What takes the pictures. Its calls block, in a thread of their own.
pub trait Source {
    /// Waits until something may have changed since the last picture, and at the first call not at all.
    fn wait(&mut self) -> Result<(), End>;
    /// The screen as it is now, and where it may be different from the picture before.
    fn grab(&mut self) -> Result<(Frame<'_>, &[Rect]), End>;
}

/// Opened only when both ends know each other.
pub type Open = fn() -> Result<Box<dyn Source>, End>;

/// What both threads need to know.
struct Shared {
    pace: Mutex<(Pace, bool)>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, (Pace, bool)> {
        self.pace.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits until a part may go out, and says how large it may be. `new`: it would be the first one of a new picture.
    fn room(&self, new: bool) -> usize {
        let mut now = self.lock();
        loop {
            let (pace, seen) = &*now;
            if let Some(room) = pace.room(Instant::now())
                && *seen
                && (!new || pace.may_begin())
            {
                return room;
            }
            now = (self.changed.wait(now)).unwrap_or_else(PoisonError::into_inner);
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
    // Both streams have to stay until the goodbye has arrived. What ends too early is a mistake, and might be read first.
    let mut half = None;
    let end = pictures(&way, &mut view, seen, orders, mouth, open, &mut half).await;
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
    half: &mut Option<SendStream>,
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
        let end = open().and_then(|source| take_pictures(source, shared, &parts));
        let _ = failed.blocking_send(end.map_or_else(|end| end, |never| match never {}));
    });
    tokio::select! {
        end = last_order(&mut orders) => end,
        end = hear(connection, view, seen, shared) => end,
        end = write(connection, out, mouth, half) => end,
        Some(end) = failure.recv() => end,
        _ = connection.closed() => End::Silent,
    }
}

pub(crate) enum Never {}

fn take_pictures(
    mut source: Box<dyn Source>,
    shared: &Shared,
    out: &Sender<Part>,
) -> Result<Never, End> {
    let mut coder = Coder::new();
    // Something changed that could not be taken yet.
    let mut owed = false;
    loop {
        if coder.is_free() {
            shared.room(true);
            if !owed {
                source.wait()?;
            }
            // Meanwhile somebody may have hidden the view.
            shared.room(true);
            let (frame, changed) = source.grab()?;
            match coder.offer(Instant::now(), frame, changed) {
                Offer::Nothing => {
                    owed = false;
                    continue;
                }
                Offer::Begun => owed = false,
                Offer::Later(at) => {
                    owed = true;
                    thread::sleep(at.saturating_duration_since(Instant::now()));
                    continue;
                }
            }
        }
        let room = shared.room(false);
        // There is one, as the picture is not out whole.
        let Some(part) = coder.part(room) else {
            continue;
        };
        let size = part.bytes.len();
        (shared.lock().0).sent(Instant::now(), part.number, part.picture, size, part.last);
        out.blocking_send(part).map_err(|_| End::Stopped)?;
    }
}

/// One stream for each part. All goes out in the order of the numbers.
async fn write(
    connection: &Connection,
    mut parts: Receiver<Part>,
    mouth: &Mouth,
    half: &mut Option<SendStream>,
) -> End {
    let mut is_first = true;
    while let Some(part) = parts.recv().await {
        let Ok(stream) = connection.open_uni().await else {
            return End::Broken;
        };
        let stream = half.insert(stream);
        let _ = stream.set_priority(i32::MAX.wrapping_sub_unsigned(part.number));
        if std::mem::take(&mut is_first) {
            mouth.say(&FromMedia::Drawing);
        }
        let head = part_head(part.bytes.len());
        if stream.write_all(&head).await.is_err()
            || stream.write_chunk(part.bytes.into()).await.is_err()
        {
            return End::Broken;
        }
        let _ = stream.finish();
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
                Err(_) => return End::Closed,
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
