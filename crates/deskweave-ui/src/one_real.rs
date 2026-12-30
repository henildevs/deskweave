// SPDX-License-Identifier: GPL-3.0-only
//! One real app with the service that it starts, and a second service on the same computer, which stands for another
//! one: what Windows and a Mac do alike. It needs a desktop, and the programs that were built before:
//! `DESKWEAVED=/path/to/deskweaved`, with the command `deskweave` beside it.
use super::*;
use crate::by_hand::*;
use std::env::consts::EXE_SUFFIX;
use std::fs;
use std::io::{BufRead as _, BufReader};
use std::process::{Command, Stdio};
use std::thread::sleep;

/// Where the app and its service lie in their folder: on a Mac as it knows an app.
const PROGRAMS: &str = match cfg!(target_os = "macos") {
    true => "a window.app/Contents/MacOS",
    false => "",
};

pub struct Both {
    pub folder: PathBuf,
    /// Of the app. The space is there on purpose.
    pub home: PathBuf,
    pub other: PathBuf,
    pub program: PathBuf,
}

impl Both {
    /// With the app and its service in their folder. `None`: there is nothing to try.
    pub fn new(name: &str) -> Option<Self> {
        let Some(program) = std::env::var_os("DESKWEAVED") else {
            assert!(std::env::var_os("CI").is_none(), "DESKWEAVED is not set");
            println!("skipped: DESKWEAVED is not set");
            return None;
        };
        let folder = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
        let (home, other) = (folder.join("a window"), folder.join("other"));
        fs::create_dir_all(home.join(PROGRAMS)).expect("a folder");
        let me = std::env::current_exe().expect("a path");
        let service = home.join(PROGRAMS).join(format!("deskweaved{EXE_SUFFIX}"));
        fs::copy(&program, service).expect("copied");
        let both = Self {
            folder,
            home,
            other,
            program: program.into(),
        };
        fs::copy(me, both.app()).expect("copied");
        Some(both)
    }

    pub fn app(&self) -> PathBuf {
        (self.home.join(PROGRAMS)).join(format!("window{EXE_SUFFIX}"))
    }

    /// With the folders and the port of the app, or of the other computer.
    pub fn of<'a>(&self, home: &Path, command: &'a mut Command) -> &'a mut Command {
        for (name, value) in [
            ("RUNTIME_DIR", "run"),
            ("CONFIG_DIR", "config"),
            ("DATA_DIR", "data"),
        ] {
            command.env(format!("DESKWEAVE_{name}"), home.join(value));
        }
        let (port, theirs) = match home == self.home {
            true => ("17161", "17162"),
            false => ("17162", "17161"),
        };
        on_port(command, port, theirs)
            .env("HOME", home) // there is its Downloads
            .env("OTHER", &self.other)
            .env("DESKWEAVED", &self.program)
    }

    pub fn stop(&self, home: &Path) -> Stop {
        let mut stop = Command::new(cli(&self.program));
        self.of(home, stop.arg("stop"));
        Stop(stop)
    }
}

fn cli(program: &Path) -> PathBuf {
    program.with_file_name(format!("deskweave{EXE_SUFFIX}"))
}

/// The service that the app starts. If it lived on after a test that failed, it would hold the output of
/// the test open, and CI would wait for that.
pub struct Stop(pub Command);
impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.0.output();
    }
}

/// Tries until it is there, but not longer than 30 s.
pub fn at_last<T>(what: &str, look: impl Fn() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        match look() {
            Some(found) => return found,
            None if Instant::now() < end => sleep(Duration::from_millis(50)),
            None => panic!("never seen: {what}"),
        }
    }
}

pub fn runs(d: &Desk) -> bool {
    d.away.is_none() && d.all["status"].is_object()
}

/// The first page. The system may ask when the service starts, so nothing starts before.
pub fn begins() {
    until("the first page", |d| step(d) == Some(Step::First));
    assert!(look(|d| d.away.is_some()));
    go("start");
    until("the daemon runs, and the window started it", runs);
}

/// From the number to the last page. `then` hears what was pressed: "share" and "side", after which the system may ask.
pub fn connects(then: impl Fn(&str)) {
    let other = PathBuf::from(std::env::var_os("OTHER").expect("set"));
    let program = PathBuf::from(std::env::var_os("DESKWEAVED").expect("set"));
    let mut number = Command::new(cli(&program));
    number
        .args(["number", "show"])
        .env("DESKWEAVE_RUNTIME_DIR", other.join("run"))
        .stdout(Stdio::piped());
    let mut number = Program(number.spawn().expect("the command runs"));
    let said = BufReader::new(number.0.stdout.take().expect("piped"));
    let shown = said.lines().map_while(Result::ok);
    let shown = shown.filter_map(|line| line.strip_prefix("number ").map(str::to_owned));
    let shown = shown.into_iter().next().expect("a number");
    until("a number there", |d| {
        step(d) == Some(Step::Code) && shows(d).is_none()
    });
    types(&shown);
    go("all");
    go("share");
    then("share");
    go("side 1");
    go("side");
    then("side");
    until("the mouse can be tried", |d| step(d) == Some(Step::Go));
    go("later");
    go("done");
    until("the map", |d| d.open == Open::Map && d.pending == 0);
}

/// Opens the other computer on the map, and drops a file there.
pub fn a_file_goes() {
    let id = look(|d| d.known().devices.remove(0).id);
    press(Act::Open, &id);
    until("files can be sent", |d| {
        d.known().device(&opened(&d.open)).is_some_and(|d| d.gets())
    });
    let file = std::env::current_exe().expect("a path");
    let size = file.metadata().expect("it is there").len();
    let other = PathBuf::from(std::env::var_os("OTHER").expect("set"));
    let arrived = (other.join("Downloads")).join(file.file_name().expect("a name"));
    let sent = fs::read(&file).expect("read");
    in_window(move |d| d.give(id, vec![(file, Some(size))], 0));
    at_last("the file is there, byte for byte", || {
        fs::read(&arrived).ok().filter(|came| *came == sent)
    });
}
