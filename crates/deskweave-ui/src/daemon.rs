// SPDX-License-Identifier: GPL-3.0-only
//! Talking to `deskweaved`: one connection that listens, and a short one for each press.
use deskweave_core::paths;
#[cfg(windows)]
use deskweave_core::pipe::Pipe as UnixStream;
use deskweave_ui::{picture, words as w};
use serde_json::{Value, json};
use slint::{Rgb8Pixel, SharedPixelBuffer};
#[cfg(unix)]
use std::ffi::CString;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::Shutdown;
#[cfg(unix)]
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt, net::UnixStream, process::CommandExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
#[cfg(not(target_os = "macos"))]
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// What the listening thread has to tell.
pub enum News {
    Answers(Answers),
    Away(Away),
    /// It was started, and still does not answer.
    Slow,
    /// The window was started once more: this one comes to the front.
    Front,
    /// Another window is open, and it has come to the front.
    Elsewhere,
}

/// Commands with their answers, and when they were asked.
pub struct Answers(pub Instant, pub Vec<(&'static str, Value)>);

/// Why there is nothing to show.
#[derive(Clone, PartialEq, Debug)]
pub enum Away {
    Starting,
    Stopped,
    /// "Quit" was pressed. Only the window itself says it.
    Ending,
    NotStarted(String),
    /// It runs, but it does not answer.
    Silent,
    /// It runs, but it is of a version that cannot tell a window what changes.
    Old,
}

/// A refusal: a word for the window, and the sentence of the daemon.
#[derive(Debug)]
pub struct No {
    pub why: String,
    pub text: String,
}

pub type Steps = Vec<(&'static str, Value)>;

/// The connection that listens.
static WATCH: Mutex<Option<UnixStream>> = Mutex::new(None);

struct Line(BufReader<UnixStream>);

impl Line {
    fn open() -> io::Result<Self> {
        let path = paths::socket_path().map_err(io::Error::other)?;
        Ok(Self(BufReader::new(UnixStream::connect(path)?)))
    }

    fn read(&mut self) -> io::Result<Value> {
        let mut line = String::new();
        if self.0.read_line(&mut line)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(serde_json::from_str(&line)?)
    }

    fn ask(&mut self, cmd: &str, args: &Value) -> Result<Value, No> {
        let request = json!({ "id": 1, "cmd": cmd, "args": args });
        let sent = self
            .0
            .get_mut()
            .write_all(format!("{request}\n").as_bytes());
        let mut answer = sent.and_then(|()| self.read())?;
        if answer["ok"] == true {
            return Ok(answer["result"].take());
        }
        let error = &answer["error"];
        let text = |v: &Value| v.as_str().map(str::to_owned);
        Err(No {
            why: text(&error["why"])
                .or(text(&error["code"]))
                .filter(|why| why != "silent") // that is only for no answer at all
                .unwrap_or_default(),
            text: text(&error["message"]).unwrap_or_default(),
        })
    }
}

/// A small picture. `None`: it cannot be shown, something else was copied since, or the daemon is older and knows no pictures.
pub type Small = Option<SharedPixelBuffer<Rgb8Pixel>>;

/// The daemon did not answer in time. Later it may.
#[derive(Debug)]
pub struct Silent;

fn copied_picture(mut line: Line, last: &Value, fit: (u32, u32)) -> Result<Small, Silent> {
    let answer = match line.ask("clipboard-picture", &json!({})) {
        Err(no) if no.why == "silent" => return Err(Silent),
        answer => answer.unwrap_or_default(),
    };
    let bytes = answer["bytes"].as_u64();
    let bytes = bytes.filter(|_| answer["last"] == *last);
    Ok(bytes.and_then(|bytes| picture::small(line.0.take(bytes), fit)))
}

impl From<io::Error> for No {
    fn from(e: io::Error) -> Self {
        let why = match e.kind() {
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => "silent",
            _ => "gone",
        };
        No {
            why: why.into(),
            text: e.to_string(),
        }
    }
}

/// `allow` waits for features that end, `connect` up to 5 s for the other computer.
const PATIENCE: Duration = Duration::from_secs(30);

fn short() -> io::Result<Line> {
    let line = Line::open()?;
    line.0.get_ref().set_read_timeout(Some(PATIENCE))?;
    line.0.get_ref().set_write_timeout(Some(PATIENCE))?;
    Ok(line)
}

/// From 4 on, nothing is paired without `accept`. An older daemon takes `pair` for a yes to the
/// request of the other side, whatever code that has: it gets no command from here.
fn new_enough(mut line: Line) -> Result<Line, No> {
    if line.ask("status", &json!({}))?["ipc"].as_u64() < Some(4) {
        let (why, text) = ("unknown_cmd".into(), String::new());
        return Err(No { why, text });
    }
    Ok(line)
}

/// What a daemon does not know or refuses is left out.
fn fetch(mut line: Line, commands: &[&'static str]) -> Answers {
    let asked = Instant::now();
    // `peek`: that this window looks does not count as "the user has seen them" for the CLI.
    let args = |cmd| match cmd {
        "notifications" => json!({ "peek": true }),
        _ => json!({}),
    };
    let answer = |cmd: &&'static str| Some((*cmd, line.ask(cmd, &args(*cmd)).ok()?));
    Answers(asked, commands.iter().filter_map(answer).collect())
}

fn send(line: Line, cmd: &str, args: &Value) -> Result<Value, No> {
    // An old one must still be able to end.
    let mut line = if cmd == "shutdown" {
        line
    } else {
        new_enough(line)?
    };
    line.ask(cmd, args)
}

/// Sends the commands one after the other, also if one is refused. `then` hears what each of them
/// said, and how things are after them.
pub fn press(
    steps: Steps,
    then: impl FnOnce(Vec<Result<Value, No>>, Option<Answers>) + Send + 'static,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let said = steps.iter().map(|(cmd, args)| send(short()?, cmd, args));
        let said = said.collect();
        let now = short().map(|line| fetch(line, &["devices", "kvm", "notifications"]));
        then(said, now.ok());
    })
}

/// Whether the app is in front. Then it says itself what is new, and the daemon needs no pop-up for it.
#[cfg(not(target_os = "macos"))]
static FRONT: AtomicBool = AtomicBool::new(false);

#[cfg(not(target_os = "macos"))]
pub fn front(on: bool) {
    FRONT.store(on, Relaxed);
    say_front();
}

#[cfg(not(target_os = "macos"))]
fn say_front() {
    // One after the other, and each says how it is by then: so the last word is true.
    static TURN: Mutex<()> = Mutex::new(());
    thread::spawn(|| {
        let _turn = TURN.lock();
        let on = json!({ "on": FRONT.load(Relaxed) });
        // If there is no daemon, the next one asks.
        if let Ok(line) = short() {
            let _ = send(line, "front", &on);
        }
    });
}

/// Holds the page for the number open, or lets it go. It is open for as long as its connection lives. `shows`: this
/// computer shows the number at once.
pub fn hold(on: bool, shows: bool) {
    static WANTED: Mutex<(bool, bool)> = Mutex::new((false, false));
    static HELD: Mutex<Option<Line>> = Mutex::new(None);
    *WANTED.lock().expect("nobody panics here") = (on, shows);
    // One after the other, and each does what is wanted by then.
    thread::spawn(|| {
        let mut held = HELD.lock().expect("nobody panics here");
        let (on, shows) = *WANTED.lock().expect("nobody panics here");
        if !on {
            *held = None;
        } else if held.is_none() || shows {
            let line = held.take().map_or_else(|| new_enough(short()?), Ok);
            *held = line.ok().and_then(|mut line| {
                let open = json!({ "do": "open", "show": shows });
                line.ask("number", &open).is_ok().then_some(line)
            });
        }
    });
}

/// Asks one thing again of which nobody tells that it has changed.
pub fn look(command: &'static str, then: impl FnOnce(Answers) + Send + 'static) {
    thread::spawn(move || {
        if let Ok(line) = short() {
            then(fetch(line, &[command]));
        }
    });
}

/// Fetches the picture of which the daemon said `last`, and makes it as small as `fit`.
pub fn see(
    last: Value,
    fit: (u32, u32),
    then: impl FnOnce(Result<Small, Silent>) + Send + 'static,
) {
    thread::spawn(move || {
        then(match short() {
            Ok(line) => copied_picture(line, &last, fit),
            Err(_) => Ok(None),
        });
    });
}

/// Whether Weave has never run here, and the system will ask something when it does. Linux asks nothing.
pub fn is_first() -> bool {
    let folders = (paths::config_dir(), paths::data_dir());
    !cfg!(target_os = "linux") && has_never_run(folders.0.ok(), folders.1.ok())
}

/// Every version has made the certificate at its first start.
fn has_never_run(config: Option<PathBuf>, data: Option<PathBuf>) -> bool {
    let is_there = |folder: Option<PathBuf>, file| folder.is_some_and(|it| it.join(file).exists());
    !is_there(config, "config.json") && !is_there(data, "identity/cert.pem")
}

/// Tells how things are, for as long as the window is open. `wanted`: it starts the daemon if none runs. Later only
/// `start` does.
pub fn listen(start: Receiver<()>, wanted: bool, tell: impl Fn(News) + Send + 'static) {
    thread::spawn(move || {
        // Also if one runs already: what an administrator opens gets more rights than it needs.
        #[cfg(windows)]
        if is_raised() {
            return tell(News::Away(Away::NotStarted(w::NOT_RAISED.into())));
        }
        let (mut wanted, mut child, mut why) = (wanted, None, Away::Stopped);
        let mut told = None;
        loop {
            match watch(&tell) {
                Ok(()) => {
                    (wanted, why, told) = (start.try_recv().is_ok(), Away::Stopped, None);
                    // Somebody has already pressed "Start again".
                    if wanted {
                        continue;
                    }
                }
                Err(no) if no.why == "window_open" => return tell(News::Elsewhere),
                Err(no) if no.why == "unknown_cmd" => why = Away::Old,
                Err(no) if no.why == "silent" => why = Away::Silent,
                Err(no) if no.why != "gone" => why = Away::NotStarted(no.text),
                Err(_) if wanted => {
                    wanted = false;
                    tell(News::Away(Away::Starting));
                    told = None;
                    match begin(&mut child, &tell) {
                        Ok(()) => continue,
                        Err(away) => why = away,
                    }
                }
                Err(_) if why == Away::Old || why == Away::Silent && !lives(&mut child) => {
                    why = Away::Stopped;
                }
                Err(_) => {}
            }
            if told.as_ref() != Some(&why) {
                tell(News::Away(why.clone()));
                told = Some(why.clone());
            }
            // The only clock of the window: while Deskweave is away, it looks once a second.
            match start.recv_timeout(Duration::from_secs(1)) {
                // Whoever pressed hears how it went, also if it is as before.
                Ok(()) => (wanted, told) = (true, None),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            lives(&mut child); // the system forgets one that has ended only after somebody has asked
        }
    });
}

/// Listens until the daemon ends. An error: there is none, or it refuses.
fn watch(tell: &impl Fn(News)) -> Result<(), No> {
    let line = Line::open()?;
    // One that hangs would keep the window from being shown at all.
    line.0
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut line = new_enough(line)?;
    line.ask("watch", &json!({ "window": true }))?;
    line.0.get_ref().set_read_timeout(None)?;
    #[cfg(not(target_os = "macos"))]
    say_front();
    *WATCH.lock().expect("nobody panics here") = Some(line.0.get_ref().try_clone()?);
    while let Ok(said) = line.read() {
        if said["front"] == true {
            tell(News::Front);
        }
        let topics = said["changed"].as_array().into_iter().flatten();
        let mut wanted = Vec::new();
        for command in topics.flat_map(commands) {
            if !wanted.contains(command) {
                wanted.push(*command);
            }
        }
        if !wanted.is_empty()
            && let Ok(line) = short()
        {
            tell(News::Answers(fetch(line, &wanted)));
        }
    }
    Ok(())
}

/// What to ask when a topic has changed.
fn commands(topic: &Value) -> &'static [&'static str] {
    match topic.as_str() {
        Some("devices") => &["devices"],
        Some("files") => &["files"],
        Some("clipboard") => &["clipboard"],
        Some("kvm") => &["kvm"],
        Some("notifications") => &["notifications"],
        Some("screen") => &["screen"],
        Some("settings") => &["devices", "features", "settings", "status"],
        _ => &[],
    }
}

/// The daemon that lies beside this program. After an update Linux calls the file of this program
/// "deskweave-ui (deleted)", which cannot be looked up, but its folder is still the right one.
fn beside() -> io::Result<PathBuf> {
    let me = std::env::current_exe()?;
    // Windows would answer with another way to write it, and a program there cannot be deleted while it runs.
    let me = match cfg!(windows) {
        true => me,
        false => me.canonicalize().unwrap_or(me),
    };
    Ok(me.with_file_name(format!("deskweaved{}", std::env::consts::EXE_SUFFIX)))
}

/// Whether an update has put another file where this program was started from. The first call remembers
/// which file it is. Without a file there it was moved or deleted, or the update is not done yet.
pub fn was_replaced() -> bool {
    static FIRST: OnceLock<(PathBuf, Option<(u64, u64)>)> = OnceLock::new();
    #[cfg(unix)]
    let which = |path: &Path| path.metadata().ok().map(|file| (file.dev(), file.ino()));
    // Another name for a running program is allowed there, and then its place is free.
    #[cfg(windows)]
    let which = |path: &Path| {
        use std::os::windows::fs::MetadataExt;
        let file = path.metadata().ok()?;
        Some((file.last_write_time(), file.file_size()))
    };
    let (me, first) = FIRST.get_or_init(|| {
        let me = std::env::current_exe().unwrap_or_default();
        let first = which(&me);
        (me, first)
    });
    first.is_some() && which(me).is_some_and(|now| Some(now) != *first)
}

/// Whether this place on a Mac is a disk image, or the one where macOS runs a program that was only
/// downloaded. An external disk is neither: it can be written.
#[cfg(unix)]
fn must_move(program: &Path, is_read_only: impl Fn(&Path) -> bool) -> bool {
    paths::mac_place_will_be_gone(&program.to_string_lossy())
        && (!program.starts_with("/Volumes") || is_read_only(program))
}

/// Also if nobody can tell.
#[cfg(unix)]
fn is_read_only(path: &Path) -> bool {
    let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
        return true;
    };
    let mut disk = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` ends with a zero byte, and `disk` has room for the result.
    if unsafe { libc::statvfs(path.as_ptr(), disk.as_mut_ptr()) } != 0 {
        return true;
    }
    // SAFETY: `statvfs` returned 0, so it filled `disk`.
    unsafe { disk.assume_init() }.f_flag & libc::ST_RDONLY != 0
}

#[cfg(windows)]
fn is_raised() -> bool {
    let is_played = cfg!(test) && std::env::var_os("DESKWEAVE_TEST_RAISED").is_some();
    is_played || deskweave_core::pipe::is_raised().is_ok_and(|raised| raised)
}

fn lives(child: &mut Option<Child>) -> bool {
    matches!(child.as_mut().map(Child::try_wait), Some(Ok(None)))
}

/// Starts that daemon, and waits until it answers. If the one from before still lives, it is still
/// starting, or just ending.
fn begin(child: &mut Option<Child>, tell: &impl Fn(News)) -> Result<(), Away> {
    /// A virus scanner may look at the whole program first.
    const LONGEST: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 30 });
    let program = beside().map_err(|_| Away::NotStarted(w::NOT_BESIDE.into()))?;
    #[cfg(unix)]
    if cfg!(target_os = "macos") && must_move(&program, is_read_only) {
        return Err(Away::NotStarted(w::MOVE_FIRST.into()));
    }
    let begun = Instant::now();
    let (mut is_new, mut is_slow) = (false, false);
    // The computer may have stood still meanwhile. Nobody hears "no answer" before "it takes long".
    while !is_slow || begun.elapsed() < LONGEST {
        // First how it is, then whether it answers: another one may have been faster.
        let lives = lives(child);
        if Line::open().is_ok() {
            return Ok(());
        }
        if !lives && is_new {
            return Err(Away::NotStarted(last_words(&program).unwrap_or_default()));
        }
        if !lives {
            *child = Some(spawn(&program)?);
            is_new = true;
        }
        if !is_slow && begun.elapsed() > Duration::from_secs(1) {
            is_slow = true;
            tell(News::Slow);
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err(Away::Silent)
}

fn spawn(program: &Path) -> Result<Child, Away> {
    let mut command = Command::new(program);
    // No folder is held that somebody may want to remove. On Windows a program holds its own anyway.
    #[cfg(unix)]
    command.current_dir("/");
    #[cfg(windows)]
    command.current_dir(program.parent().unwrap_or(program));
    command.stdin(Stdio::null());
    command.stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(unix)]
    // SAFETY: `setsid` may be called between fork and exec, and touches no memory of ours.
    unsafe {
        command.pre_exec(|| match libc::setsid() {
            -1 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        });
    }
    command.spawn().map_err(|e| {
        Away::NotStarted(match e.kind() {
            io::ErrorKind::NotFound => w::NOT_BESIDE.into(),
            _ => e.to_string(),
        })
    })
}

/// How it has ended. `None`: not in this time, and now it is killed.
pub fn end_of(child: &mut Child, limit: Duration) -> Option<ExitStatus> {
    let end = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait().ok()? {
            return Some(status);
        }
        if Instant::now() > end {
            child.kill().ok()?;
            child.wait().ok()?;
            return None;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// Why it ends at once. It gets nobody who listens when it starts for real: it lives longer than
/// this window, and must be able to write its log. So it is started once more, only to hear it.
fn last_words(program: &Path) -> Option<String> {
    let mut command = Command::new(program);
    command.stdin(Stdio::null()).stdout(Stdio::null());
    let mut child = command.stderr(Stdio::piped()).spawn().ok()?;
    end_of(&mut child, Duration::from_secs(10))?;
    let mut said = String::new();
    child.stderr?.read_to_string(&mut said).ok()?;
    let last = said.lines().last()?;
    // `[ERROR deskweave::daemon] a sentence`
    Some(last.split_once("] ").map_or(last, |line| line.1).into())
}

/// Ends the listening, so that a window which starts now is not sent away for this one.
pub fn leave() {
    if let Some(line) = WATCH.lock().expect("nobody panics here").take() {
        let _ = line.shutdown(Shutdown::Both);
    }
}

// On Windows `windows_real.rs` tries the whole way, with the daemon itself.
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::put_program::put_program;

    #[test]
    fn an_older_daemon_gets_no_command() {
        for (ipc, cmd, heard) in [
            (json!(3), "connect", &["status"][..]),
            (Value::Null, "connect", &["status"]),
            (json!(4), "connect", &["status", "connect"]),
            (json!(3), "shutdown", &["shutdown"]),
        ] {
            let (ours, theirs) = UnixStream::pair().expect("a pair");
            let answer = json!({ "id": 1, "ok": true, "result": { "ipc": ipc } });
            (&theirs)
                .write_all(format!("{answer}\n{answer}\n").as_bytes())
                .expect("sent");
            let said = send(Line(BufReader::new(ours)), cmd, &json!({}));
            assert_eq!(said.is_ok(), heard.last() == Some(&cmd));
            let asked = BufReader::new(theirs).lines().map_while(Result::ok);
            let asked: Vec<Value> = asked
                .map(|line| serde_json::from_str(&line).expect("JSON"))
                .collect();
            assert!(asked.iter().map(|asked| &asked["cmd"]).eq(heard));
        }
    }

    #[test]
    fn a_picture_is_the_one_that_was_asked_for() {
        // 1 by 1, white.
        let mut png = Vec::new();
        let mut writer = png::Encoder::new(&mut png, 1, 1)
            .write_header()
            .expect("a header");
        writer.write_image_data(&[255]).expect("written");
        writer.finish().expect("written");
        let last = json!({ "kind": "image", "device": "a", "number": 2 });
        let other = json!({ "kind": "image", "device": "a", "number": 1 });
        let answer = |last: &Value, bytes: usize| json!({ "id": 1, "ok": true, "result": { "last": last, "bytes": bytes } });
        let unknown = json!({ "id": 1, "ok": false, "error": { "code": "unknown_cmd" } });
        let refused = json!({ "id": 1, "ok": false, "error": { "why": "silent" } });
        for (answer, rest, is_seen) in [
            (answer(&last, png.len()), &png[..], true),
            (answer(&other, png.len()), &png[..], false),
            (answer(&last, 0), &[][..], false),
            // The daemon ended while it sent, or this belongs to something else.
            (answer(&last, png.len()), &png[..40], false),
            (answer(&last, 40), &png[..], false),
            (unknown, &[][..], false),
            (refused, &[][..], false),
        ] {
            let (here, mut there) = UnixStream::pair().expect("a pair");
            here.set_read_timeout(Some(PATIENCE)).expect("set");
            there
                .write_all(format!("{answer}\n").as_bytes())
                .expect("sent");
            there.write_all(rest).expect("sent");
            there.shutdown(std::net::Shutdown::Write).expect("ended");
            let small = copied_picture(Line(BufReader::new(here)), &last, (9, 9));
            let small = small.expect("an answer");
            assert_eq!(small.is_some(), is_seen, "{answer}");
            let mut asked = String::new();
            BufReader::new(there).read_line(&mut asked).expect("asked");
            assert!(asked.contains("clipboard-picture"), "{asked}");
        }
        let (here, _silent) = UnixStream::pair().expect("a pair");
        let moment = Some(Duration::from_millis(50));
        here.set_read_timeout(moment).expect("set");
        let small = copied_picture(Line(BufReader::new(here)), &last, (9, 9));
        assert!(small.is_err(), "it may come later");
    }

    #[test]
    fn a_look_at_the_messages_leaves_them_new_for_the_terminal() {
        let (ours, theirs) = UnixStream::pair().expect("a pair");
        (&theirs)
            .write_all(b"{\"ok\":true,\"result\":{\"items\":[]}}\n")
            .expect("sent");
        let wanted = commands(&json!("notifications"));
        let Answers(_, answers) = fetch(Line(BufReader::new(ours)), wanted);
        assert_eq!(answers, [("notifications", json!({ "items": [] }))]);
        let mut asked = String::new();
        BufReader::new(theirs).read_line(&mut asked).expect("asked");
        let asked: Value = serde_json::from_str(&asked).expect("JSON");
        assert_eq!(asked["args"], json!({ "peek": true }));
    }

    /// Runs itself once more under another name, and that one replaces its own file, as an update does.
    #[test]
    fn a_window_that_was_updated_still_finds_the_daemon() {
        const AGAIN: &str = "DESKWEAVE_TEST_REPLACED";
        let me = std::env::current_exe().expect("a path");
        if std::env::var_os(AGAIN).is_some() {
            assert!(!was_replaced() && !was_replaced());
            std::fs::remove_file(&me).expect("removed");
            assert!(!was_replaced(), "it is only gone");
            std::fs::write(&me, "the new one").expect("written");
            assert!(was_replaced(), "it is another one");
            assert_eq!(beside().expect("a path"), me.with_file_name("deskweaved"));
            return;
        }
        let copy = me.with_file_name(format!("replaced-{}", std::process::id()));
        std::fs::hard_link(&me, &copy).expect("a second name");
        let mut again = Command::new(&copy);
        again.args([
            "--exact",
            "daemon::tests::a_window_that_was_updated_still_finds_the_daemon",
        ]);
        let said = again.env(AGAIN, "1").output();
        std::fs::remove_file(&copy).expect("removed");
        let said = said.expect("started");
        let text = String::from_utf8_lossy(&said.stdout);
        assert!(said.status.success() && text.contains("1 passed"), "{text}");
    }

    /// Runs itself once more, beside a daemon that lives and never answers.
    #[test]
    fn one_that_starts_slowly_is_waited_for_and_not_started_twice() {
        const AGAIN: &str = "DESKWEAVE_TEST_SLOW";
        let me = std::env::current_exe().expect("a path");
        let log = me.with_file_name("deskweaved.log");
        // The numbers of the processes, one for each start.
        let started = |expected: usize| {
            let end = Instant::now() + Duration::from_secs(20);
            loop {
                let text = std::fs::read_to_string(&log).unwrap_or_default();
                if text.lines().count() >= expected || Instant::now() > end {
                    assert_eq!(text.lines().count(), expected);
                    return text.lines().map(str::to_owned).collect::<Vec<_>>();
                }
                thread::sleep(Duration::from_millis(20));
            }
        };
        let end = |number: &str| {
            let ended = Command::new("kill").arg(number).status();
            assert!(ended.expect("kill").success());
        };
        if std::env::var_os(AGAIN).is_some() {
            let (press, start) = std::sync::mpsc::channel();
            let (tell, hear) = std::sync::mpsc::channel();
            listen(start, true, move |news| {
                let _ = tell.send(match news {
                    News::Slow => None,
                    News::Away(away) => Some(away),
                    _ => panic!("nobody answers"),
                });
            });
            let next = || hear.recv_timeout(Duration::from_secs(20)).expect("news");
            for _ in 0..2 {
                assert_eq!(next(), Some(Away::Starting));
                assert_eq!(next(), None, "it takes long");
                assert_eq!(next(), Some(Away::Silent));
                // It looks once a second.
                let more = hear.recv_timeout(Duration::from_millis(2500));
                assert_eq!(more, Err(RecvTimeoutError::Timeout), "it still lives");
                press.send(()).expect("it listens");
            }
            end(&started(1)[0]);
            // The press comes to one that has ended: a new one is started.
            while next() != Some(Away::Silent) {}
            end(&started(2)[1]);
            assert_eq!(next(), Some(Away::Stopped));
            return;
        }
        let folder = me.with_file_name(format!("slow-{}", std::process::id()));
        std::fs::create_dir(&folder).expect("a folder");
        std::fs::hard_link(&me, folder.join("window")).expect("a second name");
        let script = "#!/bin/sh\necho $$ >> \"$0.log\"\nexec sleep 60\n";
        put_program(&folder.join("deskweaved"), script);
        let mut again = Command::new(folder.join("window"));
        again.args([
            "--exact",
            "daemon::tests::one_that_starts_slowly_is_waited_for_and_not_started_twice",
        ]);
        again.env("DESKWEAVE_RUNTIME_DIR", &folder).env(AGAIN, "1");
        let said = again.output();
        std::fs::remove_dir_all(&folder).expect("removed");
        let said = said.expect("started");
        let text = String::from_utf8_lossy(&said.stdout);
        assert!(said.status.success() && text.contains("1 passed"), "{text}");
    }

    /// Who updates sees no first page, and the service comes by itself as before.
    #[test]
    fn an_older_version_has_run_here() {
        let folder =
            std::env::temp_dir().join(format!("deskweave-ui-first-{}", std::process::id()));
        let is_first = || has_never_run(Some(folder.join("config")), Some(folder.join("data")));
        assert!(is_first() && has_never_run(None, None));
        for file in ["data/identity/cert.pem", "config/config.json"] {
            let file = folder.join(file);
            std::fs::create_dir_all(file.parent().expect("a folder")).expect("made");
            std::fs::write(file, "").expect("written");
            assert!(!is_first());
            std::fs::remove_dir_all(&folder).expect("removed");
        }
    }

    #[test]
    fn a_program_that_the_system_refuses_says_why() {
        let program = std::env::temp_dir().join(format!("deskweave-ui-no-{}", std::process::id()));
        let why = || match spawn(&program) {
            Err(Away::NotStarted(why)) => why,
            _ => panic!("it cannot start"),
        };
        assert_eq!(why(), w::NOT_BESIDE);
        std::fs::write(&program, "").expect("written"); // nobody may run it
        let said = why();
        std::fs::remove_file(&program).expect("removed");
        assert!(said.starts_with("Permission denied"), "{said}");
    }

    /// The image itself is tried by `scripts/try-mac-image.sh`.
    #[test]
    fn only_a_disk_that_cannot_be_written_is_a_disk_image() {
        let here = std::env::temp_dir();
        assert!(!is_read_only(&here) && is_read_only(Path::new("/not there")));
        let on_a_disk = Path::new("/Volumes/x/deskweaved");
        assert!(must_move(on_a_disk, |_| true) && !must_move(on_a_disk, |_| false));
        assert!(!must_move(Path::new("/Applications/x/deskweaved"), |_| {
            true
        }));
        assert!(must_move(
            Path::new("/x/AppTranslocation/1/d/deskweaved"),
            |_| false
        ));
        // The system of a Mac is on a disk of its own that nobody can write.
        #[cfg(target_os = "macos")]
        assert!(is_read_only(Path::new("/System/Library")));
    }

    #[test]
    fn a_program_that_ends_at_once_says_why() {
        let program =
            std::env::temp_dir().join(format!("deskweave-ui-ends-{}", std::process::id()));
        let says = "#!/bin/sh\necho '[INFO  a] first' >&2\necho '[ERROR a::b] no [x] folder' >&2\nexit 1\n";
        put_program(&program, says);
        let said = last_words(&program);
        std::fs::remove_file(&program).expect("removed");
        assert_eq!(said.as_deref(), Some("no [x] folder"));
    }
}
