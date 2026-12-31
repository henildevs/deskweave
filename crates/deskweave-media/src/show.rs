// SPDX-License-Identifier: GPL-3.0-only

//! The end whose screen is seen. The network has a thread of its own, this one, and the pictures another one.

use std::net::UdpSocket;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use deskweave_core::screen_line::{ANSWERS, FromMedia};
use quinn::{Connection, RecvStream, SendStream};
use tokio::sync::mpsc::{Receiver, Sender, channel};
use tokio::sync::oneshot;
use tokio::time::timeout;

use crate::end::End;
use crate::keys::Mine;
use crate::line::{Mouth, Orders};
use crate::message::{FromView, Note, Pointer, Screens, part_head};
use crate::pace::{GOOD_TIME, Network, Pace};
use crate::tiles::{Coder, Frame, Offer, Part, Rect};
use crate::way::{Way, call, read_from_view};

/// If nobody sees the view for so long, the session is over.
const HIDDEN: Duration = Duration::from_secs(30);
/// The view says that it is less sharp only after so long,
const SOFT_FOR: Duration = Duration::from_secs(1);
/// and then for at least so long.
const SAID_FOR: Duration = Duration::from_secs(2);
/// For so long after anything new, as somebody may be typing, only one part that makes something sharp is under way. So the
/// next letter waits for that one at most.
const LATELY: Duration = Duration::from_secs(1);
/// How often it is looked whether that part has arrived.
const LOOK: Duration = Duration::from_millis(5);

/// Another screen is shown at most this often. Pictures of another size do not come more often either.
const CHANGE: Duration = Duration::from_millis(500);

/// A desktop that knows the token has its answer before that, and the view does not flicker.
const REALLY_ASKS: Duration = Duration::from_secs(1);

/// What takes the pictures. Its calls block, in a thread of their own.
pub trait Source {
    /// Waits until something may have changed since the last picture, and at the first call not at all. `None` if nothing
    /// has within the limit.
    fn wait(&mut self, limit: Option<Duration>) -> Result<Option<New>, End>;
    /// The screen as it is now, and where it may be different from the picture before.
    fn grab(&mut self) -> Result<(Frame<'_>, &[Rect]), End>;
    /// Whether nothing may leave now, also not the rest of a picture. `wait` ends when that changes.
    fn is_hidden(&mut self) -> Result<bool, End> {
        Ok(false)
    }
    /// Reads what the desktop tells, and leaves it for the next `wait`. Does not wait.
    fn heed(&mut self) -> Result<(), End> {
        self.is_hidden().map(drop)
    }
    /// What is new about the pointer, if it is not in the picture. Does not wait.
    fn pointer(&mut self) -> Result<Vec<Pointer>, End> {
        Ok(Vec::new())
    }
    /// Which screen is shown, and how many there are to choose from, both from 1. How many stays as it is.
    fn screens(&self) -> (u8, u8) {
        (1, 1)
    }
    /// Shows this one from now on, or the next one that is still there. `false`: the old one stays.
    fn choose(&mut self, _number: u8) -> Result<bool, End> {
        Ok(false)
    }
    /// Ends a `wait` with [`New::Wish`].
    fn bell(&self) -> Option<Bell> {
        None
    }
}

/// For any thread.
pub type Bell = Box<dyn Fn() + Send>;

pub enum New {
    /// Somebody has rung.
    Wish,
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
    Screens(Screens),
}

#[derive(Default)]
struct Streams {
    part: Option<SendStream>,
    lasting: Option<SendStream>,
}

/// Ends the session at once, from any thread and without waiting, also while nobody asks the source for anything. The first
/// reason counts.
pub type Ends = Box<dyn Fn(End) + Send + Sync>;

/// Tells the service what the desktop does: only `Desktop`, `Token` and `Steady`. It does not wait.
pub type Says = Box<dyn Fn(FromMedia) + Send>;

/// Over as soon as the session is: whoever still waits for the desktop then only takes what it gives for the next time.
pub type Gone = Pin<Box<dyn Future<Output = ()> + Send>>;

/// What a source needs to begin.
pub struct Begin {
    /// The person here has allowed it once and for all.
    pub always: bool,
    /// What the desktop gave for that the last time. A secret.
    pub token: Option<String>,
    pub ends: Ends,
    pub says: Says,
    pub gone: Gone,
}

/// Opened only when both ends know each other.
pub type Open = fn(Begin) -> Result<Box<dyn Source>, End>;

/// While there is no room for a part, the news of the desktop are read this often. Otherwise they pile up in its memory: the X
/// server keeps each move of the mouse until we have read it.
const HEED: Duration = Duration::from_secs(1);

/// [`Open`] with something in it.
type Opens = dyn FnOnce(Begin) -> Result<Box<dyn Source>, End> + Send;

/// What there is before the call.
pub struct Ready {
    /// Nothing has to be opened after it, so the whole fence can be there before anything of the other computer is read.
    pub is_all_open: bool,
    pub open: Box<Opens>,
}

impl Ready {
    /// Opens all of it only when both ends know each other.
    pub fn later(open: Open) -> Self {
        Self {
            is_all_open: false,
            open: Box::new(open),
        }
    }
}

/// Before the call, with `always` and the token of [`Begin`].
pub type Prepare = fn(bool, Option<&str>) -> Ready;

/// What both threads need to know.
struct Shared {
    now: Mutex<Now>,
    changed: Condvar,
}

struct Now {
    pace: Pace,
    /// Somebody can see the view.
    seen: bool,
    /// Since then the first picture is out whole. That one goes out also if nobody can see the view: whoever asked works on
    /// elsewhere until the other person has answered.
    first: Option<Instant>,
    /// The screen that the view wants to see now. Only the newest one counts.
    wish: Option<u8>,
    /// Of the source, once there is one.
    bell: Option<Bell>,
}

impl Now {
    /// Ends the wait for the desktop, as a wish may have its turn now.
    fn ring(&self) {
        if let (Some(_), Some(bell)) = (self.wish, &self.bell) {
            bell();
        }
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits until a part may go out, and says how large it may be, and how long the way held it up. `new`: it would be the
    /// first one of a new picture. Meanwhile the desktop goes on telling its news, for as long as nobody can see the view.
    fn room(&self, new: bool, source: &mut dyn Source) -> Result<(usize, Duration), End> {
        let mut held = Duration::ZERO;
        let mut next = Instant::now() + HEED;
        let mut now = self.lock();
        loop {
            if let Some(room) = now.pace.room(Instant::now())
                && (now.seen || now.first.is_none())
                && (!new || now.pace.may_begin())
            {
                return Ok((room, held));
            }
            let (goes, begun) = (now.seen || now.first.is_none(), Instant::now());
            let left = next.saturating_duration_since(begun);
            if left.is_zero() {
                drop(now);
                source.heed()?;
                next = Instant::now() + HEED;
                now = self.lock();
                // How long that took does not count: it was not the way either.
                continue;
            }
            let waited = self.changed.wait_timeout(now, left);
            now = waited.unwrap_or_else(PoisonError::into_inner).0;
            // While nobody can see the view, it is not the way.
            if goes {
                held += begun.elapsed();
            }
        }
    }

    fn hear(&self, said: FromView, network: Network) -> Result<(), End> {
        let mut now = self.lock();
        now.pace.network = network;
        match said {
            FromView::Got(number) => now.pace.got(Instant::now(), number),
            FromView::Drawn(picture) => {
                let is_true = now.pace.drawn(picture);
                now.ring();
                is_true
            }
            FromView::Seen(is) => {
                now.seen = is;
                Ok(())
            }
            FromView::Choose(number) => {
                now.wish = Some(number);
                now.ring();
                Ok(())
            }
        }
        .map_err(|_| End::Broken)?;
        self.changed.notify_all();
        Ok(())
    }
}

/// Says itself how it ended. `renews`: the desktop has a saved token, and what it gives for it goes to the service also when
/// the session is over.
pub async fn session(
    socket: UdpSocket,
    mine: Mine,
    mut orders: Orders,
    mouth: &'static Mouth,
    renews: bool,
    open: impl FnOnce(Ends, Says, Gone) -> Result<Box<dyn Source>, End> + Send + 'static,
) -> End {
    let peer = match orders.recv().await {
        Some(Ok(peer)) => peer,
        Some(Err(end)) => return ended(mouth, end),
        None => return ended(mouth, End::Stopped),
    };
    let called = call(socket, &mine, peer, last_order(&mut orders)).await;
    let (way, mut view, seen) = match called {
        Ok(all) => all,
        Err(end) => return ended(mouth, end),
    };
    mouth.say(&FromMedia::Connected);
    // All streams have to stay until the goodbye has arrived. What ends too early is a mistake, and might be read first.
    let mut streams = Streams::default();
    let (opening, opened) = oneshot::channel();
    let open = |ends, says, gone| {
        let _opening: oneshot::Sender<Never> = opening;
        open(ends, says, gone)
    };
    let end = pictures(&way, &mut view, seen, orders, mouth, open, &mut streams).await;
    let limit = if renews { ANSWERS } else { Duration::ZERO };
    let opened = timeout(limit, opened);
    if way.connection.close_reason().is_some() {
        let end = way.close(end, None).await;
        let _ = opened.await;
        return ended(mouth, end);
    }
    // First the service here: a "Stop" in the desktop is more to it than the end that it hears from the other computer. That one
    // does not wait for our desktop.
    let says = async {
        let _ = opened.await;
        ended(mouth, end);
    };
    tokio::join!(biased; says, way.close(end, None)).1
}

fn ended(mouth: &Mouth, end: End) -> End {
    mouth.say_end(end);
    end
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
    open: impl FnOnce(Ends, Says, Gone) -> Result<Box<dyn Source>, End> + Send + 'static,
    streams: &mut Streams,
) -> End {
    let connection = &way.connection;
    let pace = Pace::new(Instant::now(), network(connection));
    // It lives as long as the program.
    let shared: &'static Shared = Box::leak(Box::new(Shared {
        now: Mutex::new(Now {
            pace,
            seen,
            first: None,
            wish: None,
            bell: None,
        }),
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
        let says = says(mouth, parts.clone());
        let over = failed.clone();
        let gone = Box::pin(async move { over.closed().await });
        let end = open(ends, says, gone).and_then(|source| {
            let (_, of) = source.screens();
            if of > 1 {
                mouth.say(&FromMedia::Screens { of });
            }
            take_pictures(source, shared, &parts)
        });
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

/// To the service, and to the view that the desktop asks.
fn says(mouth: &'static Mouth, view: Sender<Out>) -> Says {
    let asks_now = Arc::new(AtomicBool::new(false));
    Box::new(move |what| {
        mouth.say(&what);
        let FromMedia::Desktop { asks } = what else {
            return;
        };
        asks_now.store(asks, Ordering::Relaxed);
        if asks {
            let (asks_now, view) = (Arc::clone(&asks_now), view.clone());
            thread::spawn(move || {
                thread::sleep(REALLY_ASKS);
                if asks_now.load(Ordering::Relaxed) {
                    let _ = view.blocking_send(Out::Note(Note::DesktopAsks));
                }
            });
        }
    })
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
        self.is &= takes > GOOD_TIME;
    }

    fn held(&mut self, longer: Duration) -> bool {
        self.held += longer;
        self.is |= self.held > GOOD_TIME;
        self.is
    }
}

fn off(is: bool) -> Out {
    Out::Note(if is { Note::ScreenOff } else { Note::ScreenOn })
}

fn take_pictures(
    mut source: Box<dyn Source>,
    shared: &Shared,
    out: &Sender<Out>,
) -> Result<Never, End> {
    let send = |new| out.blocking_send(new).map_err(|_| End::Stopped);
    let send_part = |part: Part| {
        let (size, at) = (part.bytes.len(), Instant::now());
        {
            let mut now = shared.lock();
            now.pace
                .sent(at, part.number, part.picture, size, part.last);
            if part.last {
                now.first.get_or_insert(at);
            }
        }
        send(Out::Part(part))
    };
    let mut coder = Coder::new();
    let mut sentence = Sentence::default();
    // Something changed that could not be taken yet.
    let mut owed = false;
    let mut slow = Slow::default();
    let mut newest = Instant::now();
    // The last picture that only made something sharp.
    let mut sharpened = 0;
    // The last picture of which something is out.
    let mut out_last = 0;
    let has_many = source.screens().1 > 1;
    let screens = |source: &dyn Source, picture| {
        let (shown, of) = source.screens();
        send(Out::Screens(Screens { picture, shown, of }))
    };
    // The view hears which screen it is together with the next picture of it, or at once if none will come.
    let (mut with_next, mut at_once) = (has_many, false);
    let mut next_change = Instant::now();
    // The picture that the last answer names.
    let mut answered = 0;
    shared.lock().bell = source.bell();
    loop {
        if coder.is_free() {
            if std::mem::take(&mut at_once) {
                with_next = false;
                answered = out_last;
                screens(&*source, out_last)?;
            }
            shared.room(true, &mut *source)?;
            let now = Instant::now();
            // Not before the last change has its picture, or the reason why there is none. And not before the view has drawn it:
            // the view keeps only one answer that waits for its picture.
            let mut changes_at = None;
            if has_many && !with_next {
                let mut all = shared.lock();
                if now < next_change {
                    changes_at = all.wish.map(|_| next_change);
                } else if !all.pace.waits_for(answered)
                    && let Some(number) = all.wish.take()
                {
                    drop(all);
                    next_change = now + CHANGE;
                    with_next = source.choose(number)?;
                    at_once = !with_next;
                    // It was of the screen before.
                    owed &= at_once;
                    continue;
                }
            }
            let sharpens_at = coder.sharpens_at();
            if let Some(note) = sentence.next(now, sharpens_at.is_some()) {
                send(Out::Note(note))?;
            }
            // What is sharp again may not leave either while the desktop is hidden. `wait` ends when that is over.
            let hidden = source.is_hidden()?;
            let until = sharpens_at.or(sentence.ends_at()).filter(|_| !hidden);
            let until = until.into_iter().chain(changes_at).min();
            let limit = until.map(|at| at.saturating_duration_since(now));
            // Before anything new, so nothing stays less sharp because something else never stops. While that part is under
            // way, it is the turn of the new.
            let its_turn = !hidden
                && sharpens_at.is_some_and(|at| at <= now)
                && !shared.lock().pace.waits_for(sharpened);
            let new = if owed {
                Some(New::Picture)
            } else if its_turn {
                None
            } else {
                source.wait(limit)?
            };
            // Meanwhile somebody may have hidden the view.
            let (room, _) = shared.room(true, &mut *source)?;
            if new.is_some() {
                newest = Instant::now();
            }
            match new {
                None => {
                    if source.is_hidden()? {
                        continue;
                    }
                    if newest.elapsed() < LATELY && shared.lock().pace.waits_for(sharpened) {
                        thread::sleep(LOOK);
                    } else if let Some(part) = coder.sharpen(Instant::now(), room) {
                        (sharpened, out_last) = (part.picture, part.picture);
                        send_part(part)?;
                    }
                    continue;
                }
                Some(New::Wish) => continue,
                Some(New::Picture) => {}
                Some(New::Pointer) => {
                    for new in source.pointer()? {
                        send(Out::Pointer(new))?;
                    }
                    continue;
                }
                Some(New::ScreenOff(is)) => {
                    send(off(is))?;
                    at_once = is && with_next;
                    continue;
                }
            }
            let (frame, changed) = source.grab()?;
            match coder.offer(Instant::now(), frame, changed) {
                Offer::Nothing => {
                    owed = false;
                    // It looks like the one before.
                    at_once = with_next;
                    continue;
                }
                Offer::Begun => {
                    owed = false;
                    slow.begins(shared.lock().pace.takes(coder.expects()));
                }
                Offer::Later(at) => {
                    owed = true;
                    thread::sleep(at.saturating_duration_since(Instant::now()));
                    continue;
                }
            }
        }
        let (room, longer) = shared.room(false, &mut *source)?;
        coder.soften(slow.held(longer));
        if source.is_hidden()? {
            // The view shows only whole pictures, so the rest can wait. What is new comes after it.
            if let Some(New::ScreenOff(is)) = source.wait(None)? {
                send(off(is))?;
            }
            continue;
        }
        // There is one, as the picture is not out whole.
        let Some(part) = coder.part(room) else {
            continue;
        };
        out_last = part.picture;
        if std::mem::take(&mut with_next) {
            answered = out_last;
            screens(&*source, out_last)?;
        }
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
        // Also when there is only to say why no picture comes: from now on somebody looks. But not while the desktop asks.
        if !matches!(new, Out::Note(Note::DesktopAsks)) && std::mem::take(&mut is_first) {
            mouth.say(&FromMedia::Drawing);
        }
        let small = match new {
            Out::Pointer(pointer) => pointer.write(),
            Out::Note(note) => note.write(),
            Out::Screens(screens) => screens.write(),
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

fn network(connection: &Connection) -> Network {
    let path = connection.stats().path;
    Network {
        takes: path.cwnd as usize,
        way: path.min_rtt,
    }
}

async fn hear(
    connection: &Connection,
    view: &mut RecvStream,
    mut seen: bool,
    shared: &Shared,
) -> End {
    let mut until = tokio::time::Instant::now() + HIDDEN;
    loop {
        // Goes on where it was after the time has run out: half of a word may be there.
        let mut said = pin!(read_from_view(connection, view));
        let said = loop {
            if seen {
                break said.await;
            }
            match tokio::time::timeout_at(until, said.as_mut()).await {
                Ok(said) => break said,
                // The time counts from the first picture, if that came later.
                Err(_) => match shared.lock().first {
                    Some(first) if first.elapsed() >= HIDDEN => return End::Hidden,
                    first => {
                        until = (first.unwrap_or_else(Instant::now) + HIDDEN).into();
                    }
                },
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
        if let Err(end) = shared.hear(said, network(connection)) {
            return end;
        }
    }
}

#[cfg(test)]
mod tests;
