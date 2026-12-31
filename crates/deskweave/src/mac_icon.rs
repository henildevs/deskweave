// SPDX-License-Identifier: GPL-3.0-only

//! The icon in the menu bar of a Mac: the side of the daemon. It decides, and a program of its own shows
//! (`deskweave-icon`, in `mac_panel.rs`), because the part of macOS for menus needs more memory than all the
//! rest here. Nothing here calls macOS, and nothing waits for that program without a limit.
//!
//! The two are connected by a pair of sockets, with one line of JSON for each message. If one side ends, the
//! other one hears that at once.

use std::io::ErrorKind;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use deskweave_core::{VERSION, name};
use log::{debug, info};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::time::{sleep, sleep_until, timeout};

use crate::changes::Changes;
use crate::icon_view::{self, Item, PAUSE, Press, State, TIME_TO_LEAVE, View};

/// The longest line that the program may say. All it has to say is much shorter.
pub const MAX_WORD: usize = 64;

/// To the program: always all there is to see.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Look {
    pub state: State,
    pub items: Vec<Item>,
}

/// From the program.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Word {
    /// Whether macOS shows the icon. The first one says also that the program works.
    Shown(bool),
    /// The number of an entry.
    Chosen(i32),
}

/// Until it is turned off.
pub async fn show(
    changes: &Changes,
    view: &impl Fn() -> Option<View>,
    press: &impl Fn(Press),
    shown: &impl Fn(bool),
    _wait: Option<Duration>,
    // A desktop can lose its panel often. This program breaks because something is wrong with it, and one that
    // breaks each time is not started for ever.
    _is_first: &mut bool,
) -> Result<(), &'static str> {
    let program = program().ok_or("its program is not there")?;
    show_with(Command::new(program), changes, view, press, shown).await
}

/// In `Weave.app` it has a bundle of its own. Beside the daemon macOS would take it for the whole app: a
/// double click would go to it, and Finder would not replace the app (plan 18b).
fn program() -> Option<PathBuf> {
    // No test puts an icon into the real menu bar unless it says so.
    if deskweave_core::test_env::is_on() {
        // A release does not even have this name in it (`try-mac-image.sh`): macOS counts what we start as
        // Weave, with its permissions.
        return deskweave_core::test_env::var("DESKWEAVE_ICON_PROGRAM").map(PathBuf::from);
    }
    let here = std::env::current_exe().ok()?;
    let inner = concat!(
        "Helpers/",
        name!(),
        " Icon.app/Contents/MacOS/deskweave-icon"
    );
    let contents = here.parent()?.parent()?;
    // The second one is for whoever builds it and starts it from there.
    let both = [contents.join(inner), here.with_file_name("deskweave-icon")];
    both.into_iter().find(|program| program.is_file())
}

async fn show_with(
    command: Command,
    changes: &Changes,
    view: &impl Fn() -> Option<View>,
    press: &impl Fn(Press),
    shown: &impl Fn(bool),
) -> Result<(), &'static str> {
    let (program, line) = Program::start(command)?;
    let (mut read, write) = line.into_split();
    let end = talk(&mut read, write, changes, view, press, shown).await;
    debug!("the icon goes");
    // One that has done something wrong gets no time.
    let time = if end.is_ok() {
        TIME_TO_LEAVE
    } else {
        Duration::ZERO
    };
    program.end(read, time).await;
    end
}

struct Program(Child);

impl Program {
    fn start(mut command: Command) -> Result<(Self, UnixStream), &'static str> {
        let failed = |e: std::io::Error| {
            info!("the program of the icon: {e}");
            "its program does not start"
        };
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().map_err(failed)?;
        ours.set_nonblocking(true).map_err(failed)?;
        let ours = UnixStream::from_std(ours).map_err(failed)?;
        let theirs = OwnedFd::from(theirs);
        let stdin = theirs.try_clone().map_err(failed)?;
        command
            .arg(VERSION)
            // macOS then keeps fewer pages that are almost empty: on macOS 26 with Apple silicon 3 MB less, on Intel 1.
            .env("MallocNanoZone", "0")
            .env("MallocSpaceEfficient", "1")
            .stdin(Stdio::from(stdin))
            .stdout(Stdio::from(theirs));
        let child = command.spawn().map_err(failed)?;
        Ok((Self(child), ours))
    }

    /// Our half for writing is closed, so the program knows. After `time` it is ended.
    async fn end(mut self, mut read: OwnedReadHalf, time: Duration) {
        let closed = async {
            let mut rest = [0; MAX_WORD];
            while matches!(read.read(&mut rest).await, Ok(1..)) {}
        };
        let _ = timeout(time, closed).await;
        let _ = self.0.kill();
        // Then it is gone at once, and macOS keeps only its number until somebody asks.
        let asked = async {
            while matches!(self.0.try_wait(), Ok(None)) {
                sleep(Duration::from_millis(10)).await;
            }
        };
        let _ = timeout(TIME_TO_LEAVE, asked).await;
    }
}

/// Also if nobody waits for its end.
impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.try_wait();
    }
}

/// Returns when the icon is turned off, also while the program takes nothing.
async fn talk(
    read: &mut OwnedReadHalf,
    mut write: OwnedWriteHalf,
    changes: &Changes,
    view: &impl Fn() -> Option<View>,
    press: &impl Fn(Press),
    shown: &impl Fn(bool),
) -> Result<(), &'static str> {
    const ENDED: &str = "its program has ended";
    let look = || {
        view().map(|view| Look {
            state: view.state(),
            items: view.menu(),
        })
    };
    let mut changed = changes.subscribe();
    let Some(mut now) = look() else { return Ok(()) };
    let mut next_look = Instant::now() + PAUSE;
    // The last look that went out, the rest of it that the program has not taken, and when that is too long.
    let (mut told, mut unsent, mut late) = (None::<Look>, Vec::new(), Instant::now());
    let mut heard = Vec::new();
    loop {
        if unsent.is_empty() && told.as_ref() != Some(&now) {
            unsent = serde_json::to_vec(&now).expect("only text and numbers");
            unsent.push(b'\n');
            late = Instant::now() + TIME_TO_LEAVE;
            told = Some(now.clone());
        }
        let news = async {
            sleep_until(next_look.into()).await;
            _ = changed.changed().await;
        };
        let mut part = [0; MAX_WORD];
        tokio::select! {
            count = read.read(&mut part) => {
                let count = count.unwrap_or(0);
                if count == 0 {
                    return Err(ENDED);
                }
                heard.extend(&part[..count]);
                for word in words(&mut heard)? {
                    match word {
                        Word::Shown(is) => shown(is),
                        Word::Chosen(id) => {
                            let items = told.as_ref().map_or(&[][..], |look| &look.items);
                            icon_view::press(items, id).into_iter().for_each(press);
                        }
                    }
                }
            }
            count = write.write(&unsent), if !unsent.is_empty() => match count {
                Ok(0) => return Err(ENDED),
                Ok(count) => drop(unsent.drain(..count)),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => return Err(ENDED),
            },
            () = sleep_until(late.into()), if !unsent.is_empty() => {
                return Err("its program hangs");
            }
            () = news => {
                let Some(new) = look() else { return Ok(()) };
                (now, next_look) = (new, Instant::now() + PAUSE);
            }
        }
    }
}

/// Takes the whole lines out.
fn words(heard: &mut Vec<u8>) -> Result<Vec<Word>, &'static str> {
    const STRANGE: &str = "its program says what nobody understands";
    let mut words = Vec::new();
    loop {
        let end = heard.iter().position(|&byte| byte == b'\n');
        if end.unwrap_or(heard.len()) >= MAX_WORD {
            return Err(STRANGE);
        }
        let Some(end) = end else { return Ok(words) };
        let line: Vec<u8> = heard.drain(..=end).collect();
        words.push(serde_json::from_slice(&line).map_err(|_| STRANGE)?);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::fs;

    use super::*;
    use crate::changes::SETTINGS;

    /// Runs `script` as the program, and beside it `test`, which can change the view and sees what the program has said.
    fn with(
        script: &str,
        test: impl AsyncFn(&RefCell<Option<View>>, &Changes, &RefCell<Vec<bool>>),
    ) -> (Result<(), &'static str>, Vec<bool>, Vec<Press>) {
        let view = RefCell::new(Some(view("Desk")));
        let (said, pressed) = (RefCell::new(Vec::new()), RefCell::new(Vec::new()));
        let changes = Changes::default();
        let copy = || {
            let view = view.borrow();
            let view = view.as_ref()?;
            Some(View {
                window: view.window,
                connected: view.connected.clone(),
                ..View::default()
            })
        };
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        let press = |press| pressed.borrow_mut().push(press);
        let shown = |is| said.borrow_mut().push(is);
        let show = show_with(command, &changes, &copy, &press, &shown);
        let runtime = tokio::runtime::Builder::new_current_thread();
        let runtime = { runtime }.enable_all().build().expect("a runtime");
        let both = async { tokio::join!(show, test(&view, &changes, &said)).0 };
        let end = runtime.block_on(async { timeout(Duration::from_secs(20), both).await });
        (end.expect("it ends"), said.take(), pressed.take())
    }

    fn view(name: &str) -> View {
        View {
            window: true,
            connected: vec![name.to_owned()],
            ..View::default()
        }
    }

    async fn until(what: &str, is: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !is() {
            assert!(Instant::now() < end, "{what}");
            sleep(Duration::from_millis(10)).await;
        }
    }

    #[test]
    fn the_program_hears_only_what_is_new() {
        let tmp = tempfile::tempdir().expect("a folder");
        let file = tmp.path().join("heard");
        let heard = || fs::read_to_string(&file).unwrap_or_default();
        let script = format!(
            "while read -r line; do printf '%s\\n' \"$line\" >> '{}'; echo '{{\"shown\":true}}'; done",
            file.display()
        );
        let (end, said, _) = with(&script, async |view, changes, said| {
            until("the first look", || heard().lines().count() == 1).await;
            changes.mark(SETTINGS);
            sleep(2 * PAUSE).await;
            assert_eq!(heard().lines().count(), 1, "nothing is new");
            *view.borrow_mut() = Some(self::view("Attic"));
            changes.mark(SETTINGS);
            // Its answer comes after the line in the file. Without the icon nobody would read it.
            until("the second answer", || said.borrow().len() == 2).await;
            *view.borrow_mut() = None;
            changes.mark(SETTINGS);
        });
        assert_eq!((end, said), (Ok(()), vec![true, true]));
        let last = heard().lines().last().expect("a line").to_owned();
        let last: Look = serde_json::from_str(&last).expect("a look");
        let meant = view("Attic");
        assert_eq!((last.state, last.items), (meant.state(), meant.menu()));
    }

    #[test]
    fn only_what_the_menu_offers_can_be_chosen() {
        let open = view("Desk").menu();
        let open = open.iter().find(|item| item.label.starts_with("Open"));
        let open = open.expect("the entry").id;
        let script = format!(
            "read -r look; echo '{{\"chosen\":99}}'; echo '{{\"chosen\":1}}'; echo '{{\"chosen\":{open}}}'"
        );
        let (end, _, pressed) = with(&script, async |_, _, _| {});
        assert_eq!(end, Err("its program has ended"));
        assert_eq!(pressed, [Press::Open]);
    }

    #[test]
    fn a_program_that_says_strange_things_is_ended() {
        let long = format!("printf '%0{MAX_WORD}d' 0; exec sleep 60");
        let long_line = format!(
            "echo '{{\"shown\":true{}}}'; exec sleep 60",
            " ".repeat(MAX_WORD)
        );
        for script in [&*long, &long_line, "echo yes; exec sleep 60"] {
            let begin = Instant::now();
            let (end, said, _) = with(script, async |_, _, _| {});
            assert_eq!(
                end,
                Err("its program says what nobody understands"),
                "{script}"
            );
            assert!(said.is_empty(), "{script}");
            assert!(begin.elapsed() < TIME_TO_LEAVE, "{script}");
        }
    }

    /// Its line is full, so nothing more can be written.
    #[test]
    fn a_program_that_hears_nothing_holds_nothing_up() {
        let tmp = tempfile::tempdir().expect("a folder");
        let file = tmp.path().join("number");
        let script = format!("echo $$ > '{}'; exec sleep 60", file.display());
        let number = || fs::read_to_string(&file).unwrap_or_default();
        // Signal 0 only asks whether there is such a program.
        let runs = |number: &str| {
            let number = number.trim().parse().expect("a number");
            // SAFETY: a plain call.
            unsafe { libc::kill(number, 0) == 0 }
        };
        let much = "x".repeat(4 << 20);
        // Turned off while it is written.
        let (end, _, _) = with(&script, async |view, changes, _| {
            until("it runs", || number().ends_with('\n')).await;
            *view.borrow_mut() = Some(self::view(&much));
            changes.mark(SETTINGS);
            sleep(2 * PAUSE).await;
            *view.borrow_mut() = None;
            let begin = Instant::now();
            changes.mark(SETTINGS);
            until("it is gone", || !runs(&number())).await;
            assert!(begin.elapsed() < Duration::from_secs(2), "{begin:?}");
        });
        assert_eq!(end, Ok(()));
        // Not turned off: that it takes nothing is noticed.
        let (end, _, _) = with(&script, async |view, changes, _| {
            *view.borrow_mut() = Some(self::view(&much));
            changes.mark(SETTINGS);
        });
        assert_eq!(end, Err("its program hangs"));
        assert!(!runs(&number()));
    }
}
