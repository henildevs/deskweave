// SPDX-License-Identifier: GPL-3.0-only
//! Talking to `deskweaved`: one connection that listens, and a short one for each press.
use deskweave_core::paths;
use serde_json::{Value, json};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::{net::UnixStream, process::CommandExt};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// What the listening thread has to tell.
pub enum News {
    Answers(Answers),
    Away(Away),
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
                .unwrap_or_default(),
            text: text(&error["message"]).unwrap_or_default(),
        })
    }
}

impl From<io::Error> for No {
    fn from(e: io::Error) -> Self {
        let why = match e.kind() {
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => "silent",
            _ => "",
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

/// What a daemon does not know or refuses is left out.
fn fetch(commands: &[&'static str]) -> io::Result<Answers> {
    let mut line = short()?;
    let asked = Instant::now();
    let answer = |cmd: &&'static str| Some((*cmd, line.ask(cmd, &json!({})).ok()?));
    Ok(Answers(asked, commands.iter().filter_map(answer).collect()))
}

/// Sends the commands one after the other, also if one is refused. `then` hears what each of them
/// said, and how things are after them.
pub fn press(
    steps: Steps,
    then: impl FnOnce(Vec<Result<Value, No>>, Option<Answers>) + Send + 'static,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let said = steps.iter().map(|(cmd, args)| short()?.ask(cmd, args));
        let said = said.collect();
        then(said, fetch(&["devices", "kvm"]).ok());
    })
}

/// Tells how things are, for as long as the window is open. Opening the window starts the daemon if
/// none runs; later only `start` does.
pub fn listen(start: Receiver<()>, tell: impl Fn(News) + Send + 'static) {
    thread::spawn(move || {
        let (mut wanted, mut child, mut why) = (true, None, Away::Stopped);
        loop {
            match watch(&tell) {
                Ok(()) => (wanted, why) = (false, Away::Stopped),
                Err(no) if no.why == "window_open" => return tell(News::Elsewhere),
                Err(no) if no.why == "unknown_cmd" => why = Away::Old,
                Err(no) if no.why == "silent" => why = Away::Silent,
                Err(no) if !no.why.is_empty() => why = Away::NotStarted(no.text),
                Err(_) if wanted => {
                    wanted = false;
                    tell(News::Away(Away::Starting));
                    match begin(&mut child) {
                        Ok(()) => continue,
                        Err(e) => why = Away::NotStarted(e.to_string()),
                    }
                }
                Err(_) if matches!(why, Away::Old | Away::Silent) => why = Away::Stopped,
                Err(_) => {}
            }
            tell(News::Away(why.clone()));
            // The only clock of the window: while Deskweave is away, it looks once a second.
            match start.recv_timeout(Duration::from_secs(1)) {
                Ok(()) => wanted = true,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            if let Some(child) = &mut child {
                let _: io::Result<_> = child.try_wait();
            }
        }
    });
}

/// Listens until the daemon ends. An error: there is none, or it refuses.
fn watch(tell: &impl Fn(News)) -> Result<(), No> {
    let mut line = Line::open()?;
    // One that hangs would keep the window from being shown at all.
    line.0
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(5)))?;
    line.ask("watch", &json!({ "window": true }))?;
    line.0.get_ref().set_read_timeout(None)?;
    while let Ok(said) = line.read() {
        if said["front"] == true {
            tell(News::Front);
        }
        let topics = said["changed"].as_array().into_iter().flatten();
        let mut commands: Vec<_> = topics.flat_map(commands).copied().collect();
        commands.sort_unstable();
        commands.dedup();
        if !commands.is_empty()
            && let Ok(answers) = fetch(&commands)
        {
            tell(News::Answers(answers));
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
        Some("settings") => &["devices", "features", "settings", "status"],
        _ => &[],
    }
}

/// Starts the daemon that lies beside this program, and waits until it answers.
fn begin(child: &mut Option<Child>) -> io::Result<()> {
    let program = std::env::current_exe()?
        .canonicalize()?
        .with_file_name("deskweaved");
    let mut command = Command::new(&program);
    command.current_dir("/").stdin(Stdio::null());
    command.stdout(Stdio::null()).stderr(Stdio::null());
    // SAFETY: `setsid` may be called between fork and exec, and touches no memory of ours.
    unsafe {
        command.pre_exec(|| match libc::setsid() {
            -1 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        });
    }
    let started = command.spawn();
    let started =
        started.map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", program.display())))?;
    let child = child.insert(started);
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        // First how it is, then whether it answers: another one may have been faster.
        let ended = child.try_wait()?;
        if Line::open().is_ok() {
            return Ok(());
        }
        if let Some(status) = ended {
            return Err(io::Error::other(format!("it ended: {status}")));
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err(io::Error::other("it does not answer"))
}
