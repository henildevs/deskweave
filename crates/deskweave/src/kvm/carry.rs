// SPDX-License-Identifier: GPL-3.0-only

//! Files that are dragged over the edge: whether they may cross, and what becomes of them. The drag
//! ends at home before the pointer crosses, or it would drop its files there with the next click. In
//! doubt nothing crosses and nothing is sent. No call into the system, so that it is tested
//! everywhere: `mac_drag.rs` has those of a Mac.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use log::info;
use tokio::sync::oneshot;

use super::lane::EventKind;
use super::receiver::Edge;
use crate::features::Reason;

/// For all questions about a drag together, until Escape. A pasteboard was seen that did not answer for
/// 12 s. This and the next three come from simulated input on one Mac.
pub const ASK_WAIT: Duration = Duration::from_millis(300);
/// From Escape until the drag is seen to have ended. It took 0.6 s: the picture slides back first.
const END_WAIT: Duration = Duration::from_secs(1);
/// So many looks in a row must find no picture of a drag, 50 ms from the first to the last: right after
/// Escape it can be gone for 10 ms and come back.
const LOOKS: u32 = 6;
const LOOK_EVERY: Duration = Duration::from_millis(10);

/// The same as for files that are sent in another way, where more are refused.
pub const MAX_FILES: usize = 10_000;
const MAX_BYTES: usize = 4 * 1024 * 1024;

const LEFT_BUTTON: u16 = 272;
/// Shift, Control, Option and Command in [`System::flags`].
const MODIFIERS: u64 = 0x1E_0000;

/// The picture that follows the pointer during a drag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picture {
    None,
    /// The program that it belongs to.
    Of(i32),
    /// There may be one: more than one program has a window where only that picture should be.
    Unclear,
}

/// What a drag asks of the system. All but [`Self::button`] may hang, so it is not asked on the thread
/// of the daemon.
pub trait System: Send + Sync {
    /// Whether the left button is held, and a number that grows with each press and each release.
    fn button(&self) -> (bool, u64);
    fn picture(&self) -> Picture;
    /// How often the pasteboard of drags had changed when the button was pressed, and now. `None`: the
    /// press was not seen.
    fn counts(&self) -> Option<(i64, i64)>;
    /// The paths of the dragged files, one more than allowed at most. Empty if anything else is among them.
    fn files(&self) -> Vec<String>;
    /// What is held on the keyboard, as `CGEventFlags`.
    fn flags(&self) -> u64;
    /// Why the input cannot be taken.
    fn why_not(&self) -> Option<Reason>;
    /// Presses Escape, only for this program.
    fn escape(&self, program: i32);

    fn now(&self) -> Instant {
        Instant::now()
    }
    fn rest(&self, time: Duration) {
        std::thread::sleep(time);
    }
}

/// What the daemon does with files for a device: it says whether they may go there, or it sends them
/// (`true`). One function for both, because each costs 1 KB.
pub type Files =
    Rc<dyn Fn(String, Vec<String>, bool) -> Pin<Box<dyn Future<Output = Result<(), Reason>>>>>;

/// A drag that has ended here, while the button was held all the time: its files, and the number of
/// [`System::button`] since the first question.
pub type Taken = (Vec<String>, u64);

/// Who goes on pushing asks again within this time, and has heard it already.
const AGAIN: Duration = Duration::from_secs(2);

pub fn too_slow() -> Reason {
    Reason::new("drag_slow", "their disk takes too long to answer")
}

/// The folders whose disk has not answered yet, and when somebody asked about them last. A disk may sleep, or
/// never answer. Until it does, one job waits for it and not one for each push. Files of other folders
/// are not held up.
#[derive(Clone, Default)]
pub struct Slow(Rc<RefCell<Vec<(PathBuf, tokio::time::Instant)>>>);

impl Slow {
    /// The answer of `check` about `paths`, if it comes in time.
    // ponytail: goes by the folder of the first path, and a dead disk gets a job for each of its folders.
    pub async fn ask(
        &self,
        paths: &[String],
        check: Pin<Box<dyn Future<Output = Result<(), Reason>>>>,
    ) -> Result<(), Reason> {
        let folder = paths.first().and_then(|path| Path::new(path).parent());
        let folder = folder.unwrap_or(Path::new("/")).to_owned();
        let now = tokio::time::Instant::now();
        if let Some((_, last)) = self.0.borrow_mut().iter_mut().find(|(f, _)| *f == folder) {
            return Err(match now - std::mem::replace(last, now) < AGAIN {
                true => "their disk still does not answer".into(),
                false => too_slow(),
            });
        }
        self.0.borrow_mut().push((folder.clone(), now));
        let (tx, rx) = oneshot::channel();
        let waiting = Rc::clone(&self.0);
        spawn(Box::pin(async move {
            let answer = check.await;
            waiting.borrow_mut().retain(|(f, _)| *f != folder);
            let _ = tx.send(answer);
        }));
        match tokio::time::timeout(ASK_WAIT, rx).await {
            Ok(Ok(answer)) => answer,
            _ => Err(too_slow()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Drag {
    clicks: u64,
    program: i32,
    count: i64,
}

fn look(system: &dyn System) -> Result<Drag, Reason> {
    let (is_held, clicks) = system.button();
    if !is_held {
        return Err("the button is not held".into());
    }
    let Picture::Of(program) = system.picture() else {
        return Err("no drag is seen".into());
    };
    // Else the pasteboard may still have the files of an older drag.
    match system.counts() {
        Some((at_press, count)) if at_press != count => Ok(Drag {
            clicks,
            program,
            count,
        }),
        _ => Err("it is not clear what is dragged".into()),
    }
}

fn no_modifier(system: &dyn System) -> Result<(), Reason> {
    let text = "with a modifier held, no file crosses";
    match system.flags() & MODIFIERS {
        0 => Ok(()),
        _ => Err(Reason::new("drag_keys", text)),
    }
}

fn ask(system: &dyn System) -> Found {
    let drag = look(system)?;
    let paths = system.files();
    if paths.is_empty() {
        return Err(Reason::new("drag_no_file", "what is dragged is no file"));
    }
    if paths.iter().map(String::len).sum::<usize>() > MAX_BYTES {
        return Err(Reason::new("too_many", "too many files are dragged"));
    }
    system.why_not().map_or(Ok((drag, paths)), Err)
}

/// Ends the drag here. `by`: no Escape after that. `is_over`: nobody waits for it any more.
fn end(system: &dyn System, drag: Drag, by: Instant, is_over: &AtomicBool) -> Result<(), Reason> {
    no_modifier(system)?;
    if look(system)? != drag {
        return Err("it is another drag now".into());
    }
    if is_over.load(Ordering::Relaxed) {
        return Err("the push has ended".into());
    }
    if system.now() > by {
        return Err(too_slow());
    }
    system.escape(drag.program);
    // From here on they hear why, unless they let go themselves.
    let no_end = |text| Err(Reason::new("drag_no_end", text));
    let (by, mut gone) = (system.now() + END_WAIT, 0);
    loop {
        let is_gone = system.picture() == Picture::None;
        gone = if is_gone { gone + 1 } else { 0 };
        // Before the button and the time are looked at: these may take long.
        let sign = (gone == LOOKS).then(|| (no_modifier(system), system.counts()));
        // First: letting go ends the push, too.
        if system.button() != (true, drag.clicks) {
            return Err("the button was let go".into());
        }
        if is_over.load(Ordering::Relaxed) {
            return no_end("the push has ended");
        }
        if system.now() > by {
            return no_end("the drag did not end here");
        }
        if let Some((keys, counts)) = sign {
            return match counts {
                Some((_, count)) if count == drag.count => keys,
                _ => no_end("something else is dragged now"),
            };
        }
        system.rest(LOOK_EVERY);
    }
}

type Found = Result<(Drag, Vec<String>), Reason>;
type Job = Box<dyn FnOnce(&dyn System) -> Found + Send>;

/// Outside the loop of the daemon.
async fn run(system: &Arc<dyn System>, job: Job) -> Found {
    let (tx, rx) = oneshot::channel();
    let system = Arc::clone(system);
    // Boxed as in `files/disk.rs`, so that tokio's code for it is in the program once.
    let job: Box<dyn FnOnce() + Send> = Box::new(move || {
        let _ = tx.send(job(&*system));
    });
    tokio::task::spawn_blocking(job);
    rx.await.unwrap_or_else(|_| Err("no answer".into()))
}

/// Boxed as in `files`, for the same reason.
pub fn spawn(future: Pin<Box<dyn Future<Output = ()>>>) {
    tokio::task::spawn_local(future);
}

/// Asks everything that can say no, and then ends the drag here. `files`: or why none may cross at all.
pub async fn take(
    system: Arc<dyn System>,
    files: Result<Files, Reason>,
    device: String,
    is_over: Arc<AtomicBool>,
) -> Result<Taken, Reason> {
    let begin = system.now();
    let by = begin + ASK_WAIT;
    let after = || system.now().saturating_duration_since(begin).as_millis();
    let (drag, paths) = run(&system, Box::new(ask)).await?;
    let asked = after();
    // Else macOS may ask about the folder, long after the drag.
    if system.now() > by {
        return Err(too_slow());
    }
    files?(device, paths.clone(), false).await?;
    let checked = after();
    let count = paths.len();
    let job = move |system: &dyn System| {
        end(system, drag, by, &is_over)?;
        Ok((drag, paths))
    };
    let ended = run(&system, Box::new(job)).await;
    info!(
        "kvm: {count} dragged: known after {asked} ms, checked after {checked}, {} after {}",
        if ended.is_ok() { "ended" } else { "given up" },
        after()
    );
    let (Drag { clicks, .. }, paths) = ended?;
    Ok((paths, clicks))
}

/// Boxed as in `files`, for the same reason.
pub type Taking = Pin<Box<dyn Future<Output = Result<Taken, Reason>>>>;

/// A drag that pushes at an edge, and is asked about or ends now.
#[derive(Debug)]
pub struct Asked {
    pub edge: Edge,
    pub position: Option<f64>,
    /// Also set by the capture, as soon as the push that asked has ended there. Each question has its own,
    /// so an answer never counts for a later push.
    is_over: Arc<AtomicBool>,
}

impl Drop for Asked {
    fn drop(&mut self) {
        self.is_over.store(true, Ordering::Relaxed);
    }
}

#[derive(Debug, Default)]
enum State {
    #[default]
    Nothing,
    Asked(Asked),
    /// The pointer is on the other computer, which knows nothing of the held button. Without paths they
    /// are forgotten, and the button is still held.
    Carrying(Vec<String>),
}

/// What an input means while files are carried.
#[derive(Debug, PartialEq)]
pub enum Input {
    /// It is for the other computer, as always.
    Send,
    Keep,
    Drop(Vec<String>),
}

#[derive(Debug, Default)]
pub struct Carry {
    state: State,
    /// An answer is still to come, maybe one that nobody wants any more. Until then nothing is asked, so
    /// each answer belongs to the last question.
    is_busy: bool,
}

impl Carry {
    /// The push of a drag is complete. `None`: another question hangs.
    pub fn ask(&mut self, edge: Edge, position: Option<f64>) -> Option<Arc<AtomicBool>> {
        if std::mem::replace(&mut self.is_busy, true) {
            return None;
        }
        let is_over = Arc::<AtomicBool>::default();
        self.state = State::Asked(Asked {
            edge,
            position,
            is_over: Arc::clone(&is_over),
        });
        Some(is_over)
    }

    pub fn is_asked(&self) -> bool {
        matches!(self.state, State::Asked(_))
    }

    /// The pointer moved at `edge`, or away from it without a `position`.
    pub fn moved(&mut self, edge: Edge, position: Option<f64>, is_held: bool) {
        if let State::Asked(asked) = &mut self.state {
            let is_over = asked.is_over.load(Ordering::Relaxed);
            if is_over || !is_held || asked.edge == edge && position.is_none() {
                self.forget();
            } else if asked.edge == edge {
                asked.position = position;
            }
        }
    }

    /// The edges or their neighbours are others now. The capture forgets where the pointer was, so nobody
    /// would tell that it goes away from the edge.
    pub fn looks_anew(&mut self) {
        if matches!(self.state, State::Asked(_)) {
            self.forget();
        }
    }

    /// The answer is there. `None`: it is not wanted any more.
    pub fn answered(&mut self) -> Option<Asked> {
        self.is_busy = false;
        match std::mem::take(&mut self.state) {
            State::Asked(asked) => (!asked.is_over.load(Ordering::Relaxed)).then_some(asked),
            other => {
                self.state = other;
                None
            }
        }
    }

    /// The pointer has crossed.
    pub fn begin(&mut self, paths: Vec<String>) {
        self.state = State::Carrying(paths);
    }

    /// The pointer is home.
    pub fn forget(&mut self) {
        self.state = State::Nothing;
    }

    /// Whether Escape would end it: then it is not for the other computer.
    pub fn has_files(&self) -> bool {
        matches!(&self.state, State::Carrying(paths) if !paths.is_empty())
    }

    pub fn cancel(&mut self) {
        if let State::Carrying(paths) = &mut self.state {
            *paths = Vec::new();
        }
    }

    pub fn input(&mut self, kind: EventKind) -> Input {
        let (State::Carrying(paths), EventKind::Button { code, pressed }) = (&mut self.state, kind)
        else {
            return Input::Send;
        };
        if code != LEFT_BUTTON {
            return Input::Send;
        }
        let paths = std::mem::take(paths);
        self.state = State::Nothing;
        match pressed {
            // It was let go somewhere between, and nobody saw that.
            true => Input::Send,
            false if paths.is_empty() => Input::Keep,
            false => Input::Drop(paths),
        }
    }
}

#[cfg(test)]
pub mod tests {
    use std::sync::{Mutex, MutexGuard};

    use super::*;

    const FINDER: i32 = 7;

    type Change = fn(&mut World);

    /// A drag of two files that pushes at the edge. Escape ends it after 600 ms.
    pub struct World {
        pub now: Instant,
        pub is_held: bool,
        pub clicks: u64,
        pub picture: Picture,
        pub at_press: Option<i64>,
        pub count: i64,
        pub files: Vec<String>,
        /// How long it takes to list them.
        pub listing: Duration,
        pub flags: u64,
        pub why_not: Option<Reason>,
        /// The programs that got Escape.
        pub escapes: Vec<i32>,
        /// What happens so many ms after Escape.
        pub then: Vec<(u64, Change)>,
        /// What happens between the questions and Escape.
        pub when_asked: Change,
        /// It does not answer before this ends.
        pub hangs: Option<std::sync::mpsc::Receiver<()>>,
        escaped: Option<Instant>,
    }

    impl World {
        pub fn let_go(&mut self) {
            (self.is_held, self.clicks) = (false, self.clicks + 1);
        }

        pub fn press_again(&mut self) {
            self.let_go();
            (self.is_held, self.clicks) = (true, self.clicks + 1);
        }

        pub fn drag_ends(&mut self) {
            self.picture = Picture::None;
        }

        fn passes(&mut self, time: Duration) {
            self.now += time;
            let is_due = |world: &Self| {
                let after = Duration::from_millis(world.then.first()?.0);
                Some(world.now >= world.escaped? + after)
            };
            while is_due(self) == Some(true) {
                self.then.remove(0).1(self);
            }
        }
    }

    /// A Mac, with a clock that goes on only while it is asked or waited for.
    pub struct Fake(Mutex<World>);

    impl Fake {
        pub fn new() -> Arc<Self> {
            Arc::new(Self(Mutex::new(World {
                now: Instant::now(),
                is_held: true,
                clicks: 5,
                picture: Picture::Of(FINDER),
                at_press: Some(1),
                count: 4,
                files: vec!["/a/one.txt".to_owned(), "/a/two".to_owned()],
                listing: Duration::ZERO,
                flags: 0,
                why_not: None,
                escapes: Vec::new(),
                then: vec![(600, World::drag_ends)],
                when_asked: |_| {},
                hangs: None,
                escaped: None,
            })))
        }

        pub fn world(&self) -> MutexGuard<'_, World> {
            self.0.lock().expect("lock")
        }
    }

    impl System for Fake {
        fn button(&self) -> (bool, u64) {
            let world = self.world();
            (world.is_held, world.clicks)
        }
        fn picture(&self) -> Picture {
            let mut world = self.world();
            world.passes(Duration::from_millis(1));
            world.picture
        }
        fn counts(&self) -> Option<(i64, i64)> {
            let world = self.world();
            Some((world.at_press?, world.count))
        }
        fn files(&self) -> Vec<String> {
            let hangs = self.world().hangs.take();
            if let Some(hangs) = hangs {
                let _ = hangs.recv();
            }
            let mut world = self.world();
            let listing = world.listing;
            world.passes(listing);
            world.files.clone()
        }
        fn flags(&self) -> u64 {
            self.world().flags
        }
        fn why_not(&self) -> Option<Reason> {
            self.world().why_not.clone()
        }
        fn escape(&self, program: i32) {
            let mut world = self.world();
            world.escapes.push(program);
            world.escaped = Some(world.now);
            world.passes(Duration::ZERO);
        }
        fn now(&self) -> Instant {
            self.world().now
        }
        fn rest(&self, time: Duration) {
            self.world().passes(time);
        }
    }

    /// What comes of a drag, and who got Escape. An error is told by its word, or else by its text.
    async fn taken(change: Change) -> (Result<Vec<String>, String>, Vec<i32>) {
        let fake = Fake::new();
        change(&mut fake.world());
        let mac = Arc::clone(&fake);
        let files: Files = Rc::new(move |_, _, _| {
            let mut world = mac.world();
            (world.when_asked)(&mut world);
            Box::pin(std::future::ready(Ok(())))
        });
        let device = "peer".to_owned();
        let result = take(Arc::clone(&fake) as _, Ok(files), device, Arc::default()).await;
        let result = result
            .map(|(paths, _)| paths)
            .map_err(|e| e.why.map_or(e.text, str::to_owned));
        let escapes = fake.world().escapes.clone();
        (result, escapes)
    }

    #[tokio::test]
    async fn files_cross_when_their_drag_has_ended_here() {
        let both = vec!["/a/one.txt".to_owned(), "/a/two".to_owned()];
        assert_eq!(taken(|_| {}).await, (Ok(both.clone()), vec![FINDER]));
        // Caps Lock and Fn are no modifiers here.
        let caps_lock: Change = |w| w.flags = 0x81_0000;
        assert_eq!(taken(caps_lock).await.0, Ok(both.clone()));
        // Right after Escape the picture is gone for a moment.
        let blinks: Change = |w| {
            w.then.insert(0, (5, World::drag_ends));
            w.then.insert(1, (15, |w| w.picture = Picture::Of(FINDER)));
        };
        assert_eq!(taken(blinks).await, (Ok(both), vec![FINDER]));
        // And if it then does not end: that moment was no sign.
        let blinks: Change = |w| {
            w.then = vec![
                (5, World::drag_ends),
                (15, |w| w.picture = Picture::Of(FINDER)),
            ];
        };
        let no_end = Err("drag_no_end".to_owned());
        assert_eq!(taken(blinks).await, (no_end, vec![FINDER]));
    }

    #[tokio::test]
    async fn in_doubt_no_escape_is_sent() {
        let cases: [(&str, Change); 20] = [
            ("the button is not held", World::let_go),
            ("no drag is seen", |w| w.picture = Picture::None),
            // A window or marked text: the picture is missing, and nothing has changed.
            ("no drag is seen", |w| {
                (w.picture, w.count) = (Picture::None, 1);
            }),
            // Two programs, or it is ours.
            ("no drag is seen", |w| w.picture = Picture::Unclear),
            // A tool for screenshots, and the files of an older drag.
            ("it is not clear what is dragged", |w| w.count = 1),
            // It began before the link: nobody has seen the press.
            ("it is not clear what is dragged", |w| w.at_press = None),
            ("drag_no_file", |w| w.files.clear()),
            ("too_many", |w| w.files = vec!["/a".repeat(1 << 20); 3]),
            ("drag_keys", |w| w.flags = 0x2_0000),
            ("drag_keys", |w| w.flags = 0x4_0000),
            ("drag_keys", |w| w.flags = 0x8_0000),
            ("drag_keys", |w| w.flags = 0x10_0000),
            ("password_field", |w| {
                w.why_not = Some(Reason::new("password_field", ""));
            }),
            // Nothing is asked about the files any more. That would let go, which is told first.
            ("drag_slow", |w| {
                w.listing = Duration::from_millis(301);
                w.when_asked = World::let_go;
            }),
            // Between the questions and Escape.
            ("the button is not held", |w| w.when_asked = World::let_go),
            ("it is another drag now", |w| {
                w.when_asked = World::press_again;
            }),
            ("it is another drag now", |w| {
                w.when_asked = |w| w.picture = Picture::Of(8);
            }),
            ("it is another drag now", |w| {
                w.when_asked = |w| w.count += 1;
            }),
            ("drag_keys", |w| w.when_asked = |w| w.flags = 0x2_0000),
            ("drag_slow", |w| {
                w.when_asked = |w| w.now += Duration::from_millis(301);
            }),
        ];
        for (nr, (why, change)) in cases.into_iter().enumerate() {
            let expected = (Err(why.to_owned()), vec![]);
            assert_eq!(taken(change).await, expected, "{nr}: {why}");
        }
    }

    #[tokio::test]
    async fn after_escape_it_must_end_while_the_button_is_held() {
        let let_go = "the button was let go";
        let cases: [(&str, Change); 9] = [
            (let_go, |w| w.then.insert(0, (0, World::let_go))),
            (let_go, |w| w.then.insert(0, (5, World::let_go))),
            (let_go, |w| w.then.insert(0, (300, World::press_again))),
            // With the end of the drag, and before that is sure.
            (let_go, |w| w.then.push((600, World::let_go))),
            (let_go, |w| w.then.push((640, World::press_again))),
            // It would arrive over there, where nobody knows of it.
            ("drag_keys", |w| {
                w.then.insert(0, (100, |w| w.flags = 0x10_0000))
            }),
            ("drag_no_end", |w| {
                w.then.insert(0, (300, |w| w.count += 1));
            }),
            ("drag_no_end", |w| w.then.clear()),
            ("drag_no_end", |w| w.then = vec![(990, World::drag_ends)]),
        ];
        for (nr, (why, change)) in cases.into_iter().enumerate() {
            let expected = (Err(why.to_owned()), vec![FINDER]);
            assert_eq!(taken(change).await, expected, "{nr}: {why}");
        }
    }

    #[test]
    fn who_does_not_wait_any_more_sends_no_escape() {
        let fake = Fake::new();
        let drag = look(&*fake).expect("a drag");
        let by = fake.now() + ASK_WAIT;
        let is_over = AtomicBool::new(true);
        assert!(end(&*fake, drag, by, &is_over).is_err());
        assert!(fake.world().escapes.is_empty());

        // It comes after Escape, so the drag is lost.
        static IS_OVER: AtomicBool = AtomicBool::new(false);
        let ends: Change = |_| IS_OVER.store(true, Ordering::Relaxed);
        fake.world().then.insert(0, (100, ends));
        let lost = end(&*fake, drag, by, &IS_OVER).expect_err("over");
        assert_eq!(lost.why, Some("drag_no_end"));

        // They let go, which ends the push, too. That is no news for them.
        static LET_GO: AtomicBool = AtomicBool::new(false);
        let fake = Fake::new();
        let lets_go: Change = |w| {
            w.let_go();
            LET_GO.store(true, Ordering::Relaxed);
        };
        fake.world().then.insert(0, (100, lets_go));
        let done = end(&*fake, drag, by, &LET_GO).expect_err("let go");
        assert_eq!(done.why, None, "{}", done.text);
    }

    #[tokio::test(start_paused = true)]
    async fn a_disk_that_does_not_answer_holds_up_only_its_folder() {
        let test = async {
            let slow = Slow::default();
            let ask = async |path: &str, job: oneshot::Receiver<()>| {
                let check = Box::pin(async move { job.await.map_err(|_| "a refusal".into()) });
                let begin = tokio::time::Instant::now();
                let answer = slow.ask(&[path.to_owned()], check).await;
                assert!(begin.elapsed() <= ASK_WAIT + Duration::from_millis(1));
                answer.map_err(|e| (e.why, e.text))
            };
            let says = |answer: Result<(), (Option<&'static str>, String)>| answer.unwrap_err().0;
            let job = || oneshot::channel::<()>();
            let good = || {
                let (done, job) = job();
                done.send(()).expect("open");
                job
            };
            let (answers, sleeps) = job();
            assert_eq!(says(ask("/nas/a", sleeps).await), Some("drag_slow"));
            // Somebody goes on pushing: one job, and it was told.
            for _ in 0..5 {
                let (unused, asked) = job();
                assert_eq!(says(ask("/nas/b", asked).await), None);
                assert!(unused.is_closed(), "one more job waits");
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            assert_eq!(ask("/home/a", good()).await, Ok(()), "another folder");
            // A new try hears of it again.
            tokio::time::sleep(AGAIN).await;
            assert_eq!(says(ask("/nas/a", good()).await), Some("drag_slow"));
            answers.send(()).expect("it still waits");
            tokio::time::sleep(Duration::from_millis(1)).await;
            assert_eq!(ask("/nas/a", good()).await, Ok(()), "it is awake");
            let (gone, refuses) = job();
            drop(gone);
            let refused = ask("/nas/a", refuses).await;
            assert_eq!(refused, Err((None, "a refusal".to_owned())));
            assert!(slow.0.borrow().is_empty());
        };
        tokio::task::LocalSet::new().run_until(test).await;
    }

    #[test]
    fn only_a_release_without_a_press_is_a_drop() {
        let click = |code, pressed| EventKind::Button { code, pressed };
        let paths = || vec!["/a".to_owned()];
        let carrying = || {
            let mut carry = Carry::default();
            carry.begin(paths());
            carry
        };
        let mut carry = carrying();
        for other in [click(273, true), click(273, false), click(274, false)] {
            assert_eq!(carry.input(other), Input::Send);
        }
        assert_eq!(carry.input(click(272, false)), Input::Drop(paths()));
        assert_eq!(carry.input(click(272, false)), Input::Send, "once");

        let mut carry = carrying();
        assert_eq!(carry.input(click(272, true)), Input::Send);
        assert_eq!(carry.input(click(272, false)), Input::Send, "a click");

        // The other computer never heard of the press.
        // Who comes and goes meanwhile changes nothing.
        let mut carry = carrying();
        carry.looks_anew();
        assert!(carry.has_files());
        carry.cancel();
        assert!(!carry.has_files());
        assert_eq!(carry.input(click(272, false)), Input::Keep);
    }

    impl Carry {
        fn flag(&mut self) {
            if let State::Asked(asked) = &self.state {
                asked.is_over.store(true, Ordering::Relaxed);
            }
        }
    }

    #[test]
    fn one_question_at_a_time_and_an_old_answer_counts_for_nothing() {
        let mut carry = Carry::default();
        let ask = |carry: &mut Carry| carry.ask(Edge::Right, Some(0.5));
        let is_over = ask(&mut carry).expect("asked");
        assert!(ask(&mut carry).is_none(), "it hangs");
        carry.moved(Edge::Top, None, true);
        carry.moved(Edge::Right, Some(0.6), true);
        assert!(!is_over.load(Ordering::Relaxed));
        let asked = carry.answered().expect("wanted");
        assert_eq!((asked.edge, asked.position), (Edge::Right, Some(0.6)));

        for (nr, ends) in [
            (|c| c.moved(Edge::Right, None, true)) as fn(&mut Carry),
            |c| c.moved(Edge::Right, Some(0.5), false),
            Carry::looks_anew,
            Carry::forget,
            // The capture says that the push has ended, and the next one is at the same edge or at another.
            |c| {
                c.flag();
                assert!(c.is_asked());
                c.moved(Edge::Right, Some(0.5), true);
                assert!(!c.is_asked(), "this push did not ask");
            },
            |c| {
                c.flag();
                c.moved(Edge::Top, Some(0.5), true);
            },
            Carry::flag,
        ]
        .into_iter()
        .enumerate()
        {
            let is_over = ask(&mut carry).expect("asked");
            ends(&mut carry);
            assert!(is_over.load(Ordering::Relaxed), "{nr}");
            assert!(ask(&mut carry).is_none(), "{nr}: it still hangs");
            assert!(carry.answered().is_none(), "{nr}");
        }
    }
}
