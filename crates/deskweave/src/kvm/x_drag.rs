// SPDX-License-Identifier: GPL-3.0-only

//! Files that are dragged on GNOME: which ones, and how their drag ends here before the pointer crosses.
//! GNOME lets the program know, and drops nothing, when Escape is pressed. While the input is ours, that
//! would come to us. So it is given back first, far inside the edge, because the hand still pushes.
//! Then GNOME refuses the list, and we put the pointer back to where the hand is. With the next touch of
//! the edge it may cross. The numbers were measured, see `docs/plan/07c-drag.md`.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use log::info;
use tokio::sync::{mpsc, oneshot};
use tokio::time;

use super::carry::{ASK_WAIT, Files, MAX_FILES, Taken};
use super::receiver::Edge;
use super::wayland_held::{Home, MAX_LIST};
use crate::features::Reason;

/// To read the list. It takes about 1 ms, and a program that has to write 10 000 files longer.
pub const READ_WAIT: Duration = Duration::from_millis(100);
/// How far inside the pointer is given back.
pub const INSIDE: f64 = 200.0;
/// And how far it is put back when the drag has ended. The last pixels are for the hand: if it does not
/// push any more, nothing crosses.
pub const BACK: f64 = INSIDE - 4.0;
const _: () = assert!(BACK < INSIDE);
/// Until the desktop says that it has the input again.
const HOME_WAIT: Duration = Duration::from_secs(1);
/// From Escape until the drag has ended. It took 3 ms.
const END_WAIT: Duration = Duration::from_millis(100);
/// From then until the pointer is at the edge again. After an ordinary drop GNOME refuses the list, too,
/// so later something else may be dragged.
const REACH_WAIT: Duration = Duration::from_millis(500);
/// Between two questions whether it has ended.
pub const PAUSE: Duration = Duration::from_millis(5);

/// To the capture: end what is dragged, and say so when the pointer may cross. Not if the first is set.
pub type End = (Arc<AtomicBool>, oneshot::Sender<Result<(), Reason>>);

/// The paths of a `text/uri-list`. `None` if anything in it is no file of this computer.
fn paths(list: &[u8]) -> Option<Vec<String>> {
    let lines = str::from_utf8(list).ok()?.lines();
    let lines = lines.filter(|line| !line.is_empty() && !line.starts_with('#'));
    // One more than may be sent, so that it is refused.
    let paths: Option<Vec<_>> = lines.take(MAX_FILES + 1).map(path).collect();
    paths.filter(|paths| !paths.is_empty())
}

fn path(address: &str) -> Option<String> {
    let path = address.strip_prefix("file://")?;
    let path = path.strip_prefix("localhost").unwrap_or(path);
    let mut bytes = path.starts_with('/').then(|| path.bytes())?;
    let mut path = Vec::with_capacity(path.len());
    while let Some(byte) = bytes.next() {
        path.push(match byte {
            b'%' => {
                let mut digit = || char::from(bytes.next()?).to_digit(16);
                u8::try_from(digit()? * 16 + digit()?).ok()?
            }
            byte => byte,
        });
    }
    String::from_utf8(path).ok()
}

/// Asks everything that can say no, and then ends the drag here. `list` reads what is dragged, and `home`
/// looks once more. `files`: or why none may cross at all.
pub async fn take(
    list: impl Future<Output = Result<Vec<u8>, String>>,
    home: impl Future<Output = Result<Home, String>>,
    ends: mpsc::UnboundedSender<End>,
    files: Result<Files, Reason>,
    device: String,
    is_over: Arc<AtomicBool>,
) -> Result<Taken, Reason> {
    let begin = time::Instant::now();
    let after = || begin.elapsed().as_millis();
    let list = list.await?;
    if list.len() >= MAX_LIST as usize {
        return Err(Reason::new("too_many", "too many files are dragged"));
    }
    let no_file = || Reason::new("drag_no_file", "what is dragged is no file");
    let paths = paths(&list).ok_or_else(no_file)?;
    drop(list);
    let asked = after();
    files?(device, paths.clone(), false).await?;
    let checked = after();
    // The list of a program that has ended in the middle of it may be cut.
    if !matches!(home.await?, Home::Files) {
        return Err("it is not dragged any more".into());
    }
    // The disk may have slept. That is not looked at earlier: until it answers, nobody is asked again, so it never
    // gets more than one job, however often somebody pushes.
    if begin.elapsed() > ASK_WAIT {
        return Err("the answers came too late".into());
    }
    let (done, ended) = oneshot::channel();
    let _ = ends.send((is_over, done));
    let ended = ended
        .await
        .unwrap_or_else(|_| Err(no_end("the capture has ended")));
    info!(
        "kvm: {} dragged: known after {asked} ms, checked after {checked}, {} after {}",
        paths.len(),
        if ended.is_ok() { "ended" } else { "given up" },
        after()
    );
    // The capture itself knows whether the button was let go, so nobody has to compare clicks.
    ended.map(|()| (paths, 0))
}

/// Nothing was dropped either, so they hear of it.
fn no_end(text: &str) -> Reason {
    Reason::new("drag_no_end", text)
}

/// The end of a drag, step by step.
#[derive(Debug)]
pub struct Ending {
    edge: Edge,
    step: Step,
    /// The pointer is at the edge again.
    is_back: bool,
    /// It is only ended, and nothing crosses.
    is_let_go: bool,
    pub until: Instant,
}

#[derive(Debug, PartialEq)]
enum Step {
    GivingBack,
    Escaped,
    /// It was refused, so the drag has ended.
    Ended,
}

#[derive(Debug, Clone, Copy)]
pub enum Seen {
    /// The desktop has the input again.
    Home,
    /// The pointer touched this edge.
    Edge(Edge),
    /// The answer to [`Todo::Ask`]: whether nothing is dragged. No answer is a no.
    Nothing(bool),
    /// The Escape came to us.
    Escape,
    /// The button was let go while the input went back, and home does not know it.
    LetGo,
    /// `until` is over.
    Time,
}

#[derive(Debug, PartialEq)]
pub enum Todo {
    /// Press it, and then ask.
    Escape,
    /// Ask whether something is dragged. An older question does not count any more.
    Ask,
    Wait,
    /// Move the pointer outward by [`BACK`], and wait.
    Back,
    Cross,
    GiveUp(Reason),
}

impl Ending {
    pub fn new(edge: Edge, now: Instant) -> Self {
        Self {
            edge,
            step: Step::GivingBack,
            is_back: false,
            is_let_go: false,
            until: now + HOME_WAIT,
        }
    }

    pub fn on(&mut self, seen: Seen, now: Instant) -> Todo {
        match (&self.step, seen) {
            (Step::GivingBack, Seen::Home) => {
                (self.step, self.until) = (Step::Escaped, now + END_WAIT);
                Todo::Escape
            }
            (_, Seen::LetGo) => {
                self.is_let_go = true;
                Todo::Wait
            }
            (Step::Escaped | Step::Ended, Seen::Nothing(true)) if self.is_let_go => {
                Todo::GiveUp("the button was let go".into())
            }
            (Step::Escaped | Step::Ended, Seen::Edge(edge)) if edge == self.edge => {
                self.is_back = true;
                Todo::Ask
            }
            (Step::Escaped, Seen::Nothing(false)) => Todo::Ask,
            (Step::Escaped | Step::Ended, Seen::Nothing(true)) => {
                if self.is_back {
                    return Todo::Cross;
                }
                (self.step, self.until) = (Step::Ended, now + REACH_WAIT);
                Todo::Back
            }
            (Step::Ended, Seen::Nothing(false)) => {
                Todo::GiveUp(no_end("something else is dragged now"))
            }
            (Step::Ended, Seen::Time) => {
                Todo::GiveUp(no_end("the pointer did not go on over the edge"))
            }
            (_, Seen::Home) => Todo::Wait,
            _ => Todo::GiveUp(no_end("the program did not let go of them")),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;

    #[test]
    fn a_list_counts_only_if_all_of_it_are_files_of_this_computer() {
        let list = |text: &str| paths(text.as_bytes());
        let two = ["/a b/ä#1".to_owned(), "/c%".to_owned()];
        let good = "# from a program\r\nfile:///a%20b/%c3%A4%231\r\nfile://localhost/c%25\r\n";
        assert_eq!(list(good), Some(two.to_vec()));
        for bad in [
            "",
            "\r\n",
            "# nothing\r\n",
            "file:///a\r\nhttps://example.com/b\r\n",
            "file:///a\r\nfile://other/b\r\n",
            "file:///a\r\nfile://localhosts/b\r\n",
            "file:///a\r\n/b\r\n",
            "file:///a%2",
            "file:///a%zz",
            "file:///a%+1",
            "file:///%ff",
        ] {
            assert_eq!(list(bad), None, "{bad:?}");
        }
        assert_eq!(paths(b"file:///\xff"), None);
        let long = "file:///a\r\n".repeat(MAX_FILES + 5);
        let count = list(&long).expect("files").len();
        assert_eq!(count, MAX_FILES + 1, "enough to be refused");
    }

    /// What comes of a drag, and whether it was to be ended.
    async fn taken(
        list: &[u8],
        files: Result<(Result<(), Reason>, Duration), Reason>,
        home: (Result<Home, String>, Duration),
        ended: Option<Result<(), Reason>>,
    ) -> (Result<Taken, String>, bool) {
        let list = std::future::ready(Ok(list.to_vec()));
        let files = files.map(|(answer, time)| -> Files {
            Rc::new(move |device, _, sends| {
                assert!(device == "peer" && !sends, "it only asks");
                let answer = answer.clone();
                Box::pin(async move {
                    time::sleep(time).await;
                    answer
                })
            })
        });
        let home = async {
            time::sleep(home.1).await;
            home.0
        };
        let (ends, mut asked) = mpsc::unbounded_channel::<End>();
        let device = "peer".to_owned();
        let result = take(list, home, ends, files, device, Arc::default());
        let end = async {
            let Some((_, done)) = asked.recv().await else {
                return false;
            };
            ended.map(|ended| done.send(ended));
            true
        };
        let (result, end) = tokio::join!(result, end);
        let word = |e: Reason| e.why.map_or(e.text, str::to_owned);
        (result.map_err(word), end)
    }

    #[tokio::test(start_paused = true)]
    async fn each_no_keeps_the_files_here() {
        const LIST: &[u8] = b"file:///a\r\nfile:///b\r\n";
        const NOW: Duration = Duration::ZERO;
        let word = |why| Reason::new(why, "a test");
        let yes = || Ok((Ok(()), NOW));
        let still = || (Ok(Home::Files), NOW);
        let both = vec!["/a".to_owned(), "/b".to_owned()];
        let good = taken(LIST, yes(), still(), Some(Ok(()))).await;
        assert_eq!(good, (Ok((both, 0)), true));
        // The program had not written all of it.
        let cut = LIST.repeat(MAX_LIST as usize / LIST.len() + 1);
        let cut = cut[..MAX_LIST as usize].to_vec();

        let late = "the answers came too late";
        let gone = "it is not dragged any more";
        for (list, files, home, why) in [
            (&cut[..], yes(), still(), "too_many"),
            (b"https://example.com\r\n", yes(), still(), "drag_no_file"),
            // A key is set for crossing, or nobody may press Escape here.
            (LIST, Err(word("drag_cross_key")), still(), "drag_cross_key"),
            (
                LIST,
                Ok((Err(word("is_folder")), NOW)),
                still(),
                "is_folder",
            ),
            (LIST, Ok((Ok(()), ASK_WAIT * 9)), still(), late),
            (LIST, yes(), (Ok(Home::Files), ASK_WAIT * 2), late),
            (LIST, yes(), (Ok(Home::Free), NOW), gone),
            (LIST, yes(), (Ok(Home::Held), NOW), gone),
            (LIST, yes(), (Err("no answer".to_owned()), NOW), "no answer"),
        ] {
            let refused = taken(list, files, home, Some(Ok(()))).await;
            assert_eq!(refused, (Err(why.to_owned()), false));
        }
        // The Escape did not help, or the capture closed after it.
        for ended in [Some(Err(no_end("a test"))), None] {
            let refused = taken(LIST, yes(), still(), ended).await;
            assert_eq!(refused, (Err("drag_no_end".to_owned()), true));
        }
    }

    const EDGE: Edge = Edge::Right;

    /// What comes of it, one by one, all at the same moment.
    fn run(seen: &[Seen]) -> Vec<Todo> {
        let now = Instant::now();
        let mut ending = Ending::new(EDGE, now);
        seen.iter().map(|seen| ending.on(*seen, now)).collect()
    }

    fn why(todo: &Todo) -> Option<Option<&'static str>> {
        match todo {
            Todo::GiveUp(reason) => Some(reason.why),
            _ => None,
        }
    }

    #[test]
    fn it_crosses_only_when_nothing_is_dragged_at_the_edge() {
        use Seen::{Edge as At, Home, Nothing};
        // The hand comes back after the end of the drag, or before.
        let after = [Home, Nothing(false), Nothing(true), At(EDGE), Nothing(true)];
        assert_eq!(
            run(&after),
            [Todo::Escape, Todo::Ask, Todo::Back, Todo::Ask, Todo::Cross]
        );
        let before = [Home, At(EDGE), Nothing(false), Nothing(true)];
        assert_eq!(
            run(&before),
            [Todo::Escape, Todo::Ask, Todo::Ask, Todo::Cross]
        );
    }

    #[test]
    fn in_doubt_nothing_crosses() {
        use Seen::{Edge as At, Escape, Home, LetGo, Nothing, Time};
        let no_end = Some("drag_no_end");
        for (seen, reason) in [
            // The desktop does not give the input back, or takes it again at once.
            (&[Time][..], no_end),
            (&[At(EDGE)], no_end),
            // The Escape came to us, or did not help.
            (&[Home, At(EDGE), Escape], no_end),
            (&[Home, Nothing(false), Time], no_end),
            (&[Home, At(EDGE), Nothing(false), Time], no_end),
            (&[Home, At(Edge::Left)], no_end),
            // Something else is dragged now, or GNOME has not answered.
            (&[Home, Nothing(true), At(EDGE), Nothing(false)], no_end),
            // The hand stopped.
            (&[Home, Nothing(true), Time], no_end),
            (&[Home, Nothing(true), At(EDGE), Time], no_end),
            (&[LetGo, Home, Nothing(true)], None),
            (&[Home, LetGo, At(EDGE), Nothing(true)], None),
        ] {
            let todo = run(seen);
            let (last, first) = todo.split_last().expect("something");
            assert_eq!(why(last), Some(reason), "{seen:?}");
            assert!(first.iter().all(|t| why(t).is_none()), "{seen:?}");
            assert!(!first.contains(&Todo::Cross), "{seen:?}");
        }
    }

    #[test]
    fn each_step_has_a_limit() {
        let now = Instant::now();
        let mut ending = Ending::new(EDGE, now);
        assert_eq!(ending.until, now + HOME_WAIT);
        ending.on(Seen::Home, now);
        assert_eq!(ending.until, now + END_WAIT);
        ending.on(Seen::Nothing(false), now + PAUSE);
        ending.on(Seen::Edge(EDGE), now + PAUSE);
        assert_eq!(ending.until, now + END_WAIT, "another touch gives no time");
        ending = Ending::new(EDGE, now);
        ending.on(Seen::Home, now);
        ending.on(Seen::Nothing(true), now);
        assert_eq!(ending.until, now + REACH_WAIT);
        ending.on(Seen::Edge(EDGE), now + PAUSE);
        assert_eq!(ending.until, now + REACH_WAIT);
    }
}
