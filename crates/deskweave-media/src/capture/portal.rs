// SPDX-License-Identifier: GPL-3.0-only

//! The screen on GNOME and KDE, which give it only through their portal (`org.freedesktop.portal.ScreenCast`): the desktop
//! asks the person, and then PipeWire brings the pictures. With the token of an earlier yes it asks nobody.
//!
//! Another process asks and has the session ([`ask`]). PipeWire has a thread of its own here. Always the newest picture
//! waits for who packs them, and the desktop gets the others back at once. While nobody fetches anything, it draws nothing for
//! us. Its sign goes with the session, and that ends with [`Portal`] or with this program.

use std::fs::File;
use std::io::{Read as _, Write as _};
use std::os::fd::{AsFd, AsRawFd as _, BorrowedFd, FromRawFd as _, OwnedFd};
use std::os::unix::net::UnixStream;
use std::pin::pin;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use deskweave_core::portal::text;
use tokio::io::unix::AsyncFd;
use tokio::io::{AsyncWriteExt as _, Interest};
use tokio::sync::{Notify, oneshot};

use self::ask::{NAME, SAYS_WHY};
use self::switch::{Came, NOBODY, Now, Switch, Turn};
use self::words::{Asks, Word};
use super::pipewire::{New, Number, Picture, PipeWire, Size, Stream};
use super::{Ask, End, News, NotOpen, Pointer, Shape, Told};
use crate::process;
use crate::show::Gone;
use crate::tiles::{Frame, Rect};

pub mod ask;
mod displays;
mod switch;
mod words;

/// So many places, and it is taken for all of the screen.
const MOST_CHANGES: usize = 256;
/// The other process tells why it is over up to so long after the pictures have ended. It waits itself for a better reason.
const HEARS_WHY: Duration = Duration::from_millis(500).saturating_add(SAYS_WHY);
/// So long it has to close the session. The desktop's sign goes with that.
const LEAVES: Duration = Duration::from_millis(1500);

/// What both threads know.
struct State {
    /// The newest picture that nobody has fetched.
    waits: Option<(Number, Picture)>,
    /// Where it is different from the last one that was fetched. `None`: anywhere.
    changes: Option<Vec<Rect>>,
    /// Pictures that were fetched, and are not needed any more.
    done: Vec<Number>,
    size: Option<Size>,
    place: Option<(i32, i32)>,
    moved: bool,
    shape: Option<Shape>,
    switch: Switch,
    end: Option<End>,
    /// Nobody needs it any more.
    is_over: bool,
}

struct Shared {
    state: Mutex<State>,
    /// Readable: there is something new.
    bell: File,
    /// The other way round.
    wake: Notify,
}

impl Shared {
    fn new() -> std::io::Result<Self> {
        // SAFETY: it takes no pointer.
        let bell = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if bell < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let state = State {
            waits: None,
            changes: None,
            done: Vec::new(),
            size: None,
            place: None,
            moved: false,
            shape: None,
            switch: Switch::new(Instant::now()),
            end: None,
            is_over: false,
        };
        Ok(Self {
            state: Mutex::new(state),
            // SAFETY: it is new, and nobody else has it.
            bell: File::from(unsafe { OwnedFd::from_raw_fd(bell) }),
            wake: Notify::new(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// For who fetches: nothing comes any more after the end.
    fn lock_open(&self) -> Result<MutexGuard<'_, State>, End> {
        let state = self.lock();
        match &state.end {
            Some(end) => Err(end.clone()),
            None => Ok(state),
        }
    }

    /// Whoever asks for anything looks, so the desktop shall draw.
    fn somebody_asks(&self, state: &mut State) {
        if state.switch.asked(Instant::now()) {
            self.wake.notify_one();
        }
    }

    fn ring(&self) {
        // It cannot be full: nobody rings so often.
        let _ = (&self.bell).write(&1_u64.to_ne_bytes());
    }

    /// Until it rings, but only for so long.
    fn wait(&self, limit: Duration) {
        super::wait(self.bell.as_fd(), Some(limit));
        self.silence();
    }

    fn silence(&self) {
        let _ = (&self.bell).read(&mut [0; 8]);
    }
}

impl State {
    /// The desktop gave something.
    fn came(&mut self, mut new: New, now: Instant) {
        let came = Came {
            is_picture: new.picture.is_some(),
            is_one_lost: new.is_one_lost,
            is_next_lost: new.is_next_lost,
        };
        if self.switch.came(&came, now) {
            new.changes = None;
        }
        let old = self.take(new);
        self.done.extend(old);
    }

    fn turn(&mut self, is_paused: bool, at: Instant) -> Turn {
        let turn = self.switch.turn(&Now {
            at,
            is_paused,
            has_news: self.has_news(),
        });
        if !self.switch.is_wanted() {
            // It will be old when somebody asks again. Where the pointer is stays right.
            let old = self.waits.take().map(|(number, _)| number);
            self.done.extend(old);
        }
        turn
    }

    /// Takes over what is in it. Gives back the buffer that is not needed any more.
    fn take(&mut self, new: New) -> Option<Number> {
        if !self.has_news() {
            self.switch.has_news(Instant::now());
        }
        if let Some(pointer) = new.pointer {
            self.moved |= pointer.place != self.place;
            self.place = pointer.place;
            if pointer.shape.is_some() {
                (self.shape, self.moved) = (pointer.shape, true);
            }
        }
        let Some(picture) = new.picture else {
            return Some(new.number);
        };
        let is_as_large = self.size == Some(picture.size);
        match (&mut self.changes, new.changes) {
            (Some(all), Some(new)) if is_as_large && all.len() + new.len() <= MOST_CHANGES => {
                all.extend(new);
            }
            (all, _) => *all = None,
        }
        self.size = Some(picture.size);
        let old = self.waits.replace((new.number, picture));
        old.map(|(number, _)| number)
    }

    fn has_news(&self) -> bool {
        self.waits.is_some() || self.moved
    }
}

/// The side of who packs the pictures.
pub struct Portal {
    shared: Arc<Shared>,
    /// The picture that was fetched last, until the next one is wanted.
    here: Option<Here>,
    /// Our own copy of it.
    copy: Vec<u8>,
    changes: Vec<Rect>,
    /// The size of the display as programs see it.
    logical: Logical,
    /// Of the first picture. The desktop does not say when it changes.
    scale: Option<u16>,
    thread: Option<JoinHandle<()>>,
}

/// Whoever looks and is slow gets a copy, and the buffer goes back at once. Otherwise the desktop would find it in its way again
/// and again, and each time a picture would be lost.
enum Here {
    Theirs(Number, Picture),
    /// `Portal::copy`, with the size and the stride of the picture.
    Copy(Size, usize),
}

/// The size of a display as programs see it, if the desktop says it.
type Logical = Option<(i32, i32)>;

/// In 120ths.
fn scale(width: u16, logical: Logical) -> u16 {
    let logical = logical.and_then(|(width, _)| u32::try_from(width).ok());
    logical
        .filter(|logical| *logical > 0)
        .map_or(120, |logical| {
            ((u32::from(width) * 120 + logical / 2) / logical).clamp(1, 1200) as u16
        })
}

/// KDE draws a display that is turned into a picture that is not (6.8).
fn is_squeezed(width: u16, height: u16, logical: Logical) -> bool {
    logical.is_some_and(|(w, h)| {
        let (one, other) = (
            i64::from(width) * i64::from(h),
            i64::from(height) * i64::from(w),
        );
        (one - other).abs() * 20 > one.max(other)
    })
}

fn broken(e: impl std::fmt::Display) -> End {
    End::Broken(e.to_string())
}

/// Whoever has it hears what the desktop does.
type Tell = Box<dyn FnMut(Told) + Send>;

/// All that needs files, programs or new connections is done, and nobody was asked yet. After that the whole fence may close.
pub struct Prepared {
    shared: Arc<Shared>,
    begins: oneshot::Sender<(Tell, Gone)>,
    told: mpsc::Receiver<Result<Logical, NotOpen>>,
    thread: JoinHandle<()>,
}

impl Prepared {
    pub fn new(always: bool, token: Option<&str>) -> Result<Self, NotOpen> {
        let shared = Arc::new(Shared::new().map_err(text)?);
        let (ours, its) = UnixStream::pair().map_err(text)?;
        // In this thread: the other process ends with the thread that has started it.
        process::start_again(NAME, &its.into()).map_err(text)?;
        (&ours)
            .write_all(&words::wish(always, token))
            .map_err(text)?;
        ours.set_nonblocking(true).map_err(text)?;
        let (begins, begin) = oneshot::channel();
        let (tell, told) = mpsc::channel();
        let theirs = Arc::clone(&shared);
        let thread = thread::spawn(move || {
            if let Err(e) = process::block_on(pin!(work(ours, begin, &theirs, &tell))) {
                let _ = tell.send(Err(text(e).into()));
            }
        });
        // The first word only says that it is ready. What went wrong is told when somebody wants the picture.
        let _ = told.recv();
        Ok(Self {
            shared,
            begins,
            told,
            thread,
        })
    }

    /// Waits as long as the person takes to answer. After `gone` only for the token that it may give, and then nothing is opened.
    pub fn open(self, tell: Tell, gone: Gone) -> Result<Portal, NotOpen> {
        let _ = self.begins.send((tell, gone));
        let gone = || Err("its thread has ended".into());
        let logical = self.told.recv().unwrap_or_else(|_| gone())?;
        Ok(Portal {
            shared: self.shared,
            here: None,
            copy: Vec::new(),
            changes: Vec::new(),
            logical,
            scale: None,
            thread: Some(self.thread),
        })
    }
}

impl Portal {
    pub fn open(ask: Ask) -> Result<Self, NotOpen> {
        Prepared::new(ask.always, ask.token.as_deref())?
            .open(ask.tell, Box::pin(std::future::pending()))
    }

    /// Somebody looks, so the desktop shall go on.
    pub fn want_picture(&mut self) {
        let mut state = self.shared.lock();
        self.shared.somebody_asks(&mut state);
        if let Some(Here::Theirs(old, _)) = self.here.take() {
            state.done.push(old);
            self.shared.wake.notify_one();
        }
    }

    /// Waits for nothing. The last call before each wait for the descriptor.
    pub fn news(&mut self) -> Result<News, End> {
        self.shared.silence();
        let mut state = self.shared.lock_open()?;
        self.shared.somebody_asks(&mut state);
        Ok(News {
            picture: state.waits.is_some(),
            pointer: state.moved,
            ..News::default()
        })
    }

    /// Whether it is over. A thread of its own reads what the desktop tells, and to ask for news would count as looking.
    pub fn heed(&self) -> Result<(), End> {
        self.shared.lock_open().map(drop)
    }

    /// The newest picture, and where it is different from the one before. Without news it is the same one again, until the next
    /// one is wanted.
    pub fn grab(&mut self) -> Result<(Frame<'_>, &[Rect]), End> {
        let mut state = self.shared.lock_open()?;
        // What `news` promised was thrown away if nobody came for it in time. Then the desktop has to draw again.
        let mut has_waited = false;
        while self.here.is_none() && state.waits.is_none() {
            has_waited = true;
            self.shared.somebody_asks(&mut state);
            drop(state);
            self.shared.wait(NOBODY / 2);
            state = self.shared.lock_open()?;
        }
        if has_waited {
            // To wait has silenced the bell, and the pointer may have news, too.
            self.shared.ring();
        }
        self.changes.clear();
        if let Some((number, picture)) = state.waits.take() {
            let everywhere = Rect {
                x: 0,
                y: 0,
                width: picture.size.width,
                height: picture.size.height,
            };
            let changes = state.changes.replace(Vec::new());
            self.changes = changes.unwrap_or_else(|| vec![everywhere]);
            if let Some(Here::Theirs(old, _)) = self.here.take() {
                state.done.push(old);
            }
            if state.switch.is_slow(Instant::now()) {
                drop(state);
                self.copy.clear();
                self.copy.extend_from_slice(picture.bytes());
                self.here = Some(Here::Copy(picture.size, picture.stride));
                state = self.shared.lock();
                state.done.push(number);
            } else {
                self.copy = Vec::new();
                self.here = Some(Here::Theirs(number, picture));
            }
            if !state.done.is_empty() {
                self.shared.wake.notify_one();
            }
        }
        drop(state);
        let (size, stride, bytes) = match &self.here {
            Some(Here::Theirs(_, picture)) => (picture.size, picture.stride, picture.bytes()),
            Some(Here::Copy(size, stride)) => (*size, *stride, &self.copy[..]),
            None => return Err(broken("no picture yet")),
        };
        let Size { width, height } = size;
        let scale = match self.scale {
            Some(scale) => scale,
            None if is_squeezed(width, height, self.logical) => {
                return Err(broken("a display that is turned"));
            }
            None => *self.scale.insert(scale(width, self.logical)),
        };
        let frame = Frame::new(width, height, scale, stride, bytes);
        Ok((
            frame.ok_or_else(|| broken("a picture that does not fit"))?,
            &self.changes,
        ))
    }

    pub fn pointer(&mut self) -> Result<Pointer, End> {
        let mut state = self.shared.lock_open()?;
        self.shared.somebody_asks(&mut state);
        state.moved = false;
        let place = state.place.zip(state.size).and_then(|((x, y), size)| {
            let on = |at: i32, all: u16| u16::try_from(at).ok().filter(|at| *at < all);
            Some((on(x, size.width)?, on(y, size.height)?))
        });
        Ok(Pointer {
            place,
            shape: state.shape.take(),
        })
    }
}

impl AsFd for Portal {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.shared.bell.as_fd()
    }
}

impl Drop for Portal {
    fn drop(&mut self) {
        self.shared.lock().is_over = true;
        self.shared.wake.notify_one();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

async fn work(
    socket: UnixStream,
    begin: oneshot::Receiver<(Tell, Gone)>,
    shared: &Shared,
    told: &mpsc::Sender<Result<Logical, NotOpen>>,
) {
    let ready = tokio::net::UnixStream::from_std(socket).map_err(text);
    let ready = ready.and_then(|socket| Ok((Asks::over(socket), PipeWire::find()?)));
    let _ = told.send(Ok(None));
    let Ok((mut tell, gone)) = begin.await else {
        return;
    };
    let begun = async {
        let (mut asks, pipewire) = ready?;
        let (node, logical) = begun(&mut asks, &mut tell, gone).await?;
        let file = asks.file()?;
        // Another handle, only to see whether it is still there.
        let connection = file.try_clone().map_err(text)?;
        let stream = pipewire.stream(file, node)?;
        Ok::<_, NotOpen>((asks, connection, stream, logical))
    };
    let (mut asks, connection, stream, logical) = match begun.await {
        Ok(all) => all,
        Err(e) => return drop(told.send(Err(e))),
    };
    shared.lock().switch = Switch::new(Instant::now());
    if told.send(Ok(logical)).is_err() {
        return;
    }
    let end = match run(&mut asks, stream, shared).await {
        Ok(end) => end,
        // The other process may know it better.
        Err(end) => {
            let why = tokio::time::timeout(HEARS_WHY, ended(&mut asks)).await;
            Some(why.ok().and_then(Result::ok).unwrap_or(end))
        }
    };
    if let Some(mut end) = end {
        // The desktop closes the session then, too.
        if matches!(end, End::Stopped) && has_hung_up(&connection) {
            end = broken("PipeWire has ended");
        }
        shared.lock().end = Some(end.clone());
        shared.ring();
        tell(Told::Ended(end));
    }
    // It closes the session when it hears nothing more of us, and then it goes.
    let _ = asks.to.shutdown().await;
    let _ = tokio::time::timeout(LEAVES, async { while asks.hear().await.is_ok() {} }).await;
}

/// Lets the desktop ask, and waits for the answer. After `gone` it still passes on what is told, until the other process has
/// closed the session.
async fn begun(
    asks: &mut Asks,
    tell: &mut Tell,
    mut gone: Gone,
) -> Result<(u32, Logical), NotOpen> {
    let mut is_over = false;
    // If it has gone, its last word or the end of the socket says so.
    let _ = asks.to.write_all(b"\n").await;
    loop {
        let word = tokio::select! {
            biased;
            () = &mut gone, if !is_over => {
                is_over = true;
                let _ = asks.to.shutdown().await;
                continue;
            }
            word = asks.hear() => word?,
        };
        match word {
            Word::Told(told) => tell(told),
            Word::Begun(..) if is_over => {}
            Word::Begun(node, logical) => return Ok((node, logical)),
            Word::Refused(why) => return Err(why),
        }
    }
}

/// Until the desktop has ended it.
async fn ended(asks: &mut Asks) -> Result<End, String> {
    loop {
        if let Word::Told(Told::Ended(end)) = asks.hear().await? {
            return Ok(end);
        }
    }
}

/// Whether the other end of the connection is gone.
fn has_hung_up(connection: &OwnedFd) -> bool {
    let mut poll = libc::pollfd {
        fd: connection.as_raw_fd(),
        events: 0,
        revents: 0,
    };
    // SAFETY: it is one, and it waits for nothing.
    unsafe { libc::poll(&raw mut poll, 1, 0) == 1 && poll.revents & libc::POLLHUP != 0 }
}

/// Until nobody needs it any more, or the desktop ends it. `Err`: something was wrong with the pictures.
async fn run(asks: &mut Asks, mut stream: Stream, shared: &Shared) -> Result<Option<End>, End> {
    let file = stream.file().map_err(broken)?;
    // SAFETY: it owns the file, and nobody takes it out.
    let file = unsafe { AsyncFd::register_with_interest(file, Interest::READABLE) };
    let file = file.map_err(broken)?;
    loop {
        let is_done = stream.turn().map_err(End::Broken)?;
        pass_on(&mut stream, shared).map_err(End::Broken)?;
        let limit = {
            let mut state = shared.lock();
            if state.is_over {
                return Ok(None);
            }
            let turn = state.turn(stream.is_paused(), Instant::now());
            if let Some(is_on) = turn.tell {
                stream.set_active(is_on);
            }
            if turn.call {
                shared.ring();
            }
            turn.wake
        };
        if !is_done {
            tokio::task::yield_now().await;
            continue;
        }
        let limit = async {
            match limit {
                Some(limit) => tokio::time::sleep_until(limit.into()).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            // It counts as empty before it is read, so nothing is missed.
            ready = file.readable() => ready.map_err(broken)?.clear_ready(),
            end = ended(asks) => return Ok(Some(end.unwrap_or_else(|_| broken("the part that asks has gone")))),
            () = shared.wake.notified() => {}
            () = limit => {}
        }
    }
}

/// What came goes to the other thread, and what that has done with goes back.
fn pass_on(stream: &mut Stream, shared: &Shared) -> Result<(), String> {
    let mut is_new = false;
    while let Some(new) = stream.next()? {
        let mut state = shared.lock();
        state.came(new, Instant::now());
        is_new = true;
        give_back(stream, &mut state);
    }
    if is_new {
        shared.ring();
    }
    give_back(stream, &mut shared.lock());
    Ok(())
}

fn give_back(stream: &mut Stream, state: &mut State) {
    for number in state.done.drain(..) {
        stream.give_back(number);
    }
}

#[cfg(test)]
mod tests;
