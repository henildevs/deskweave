// SPDX-License-Identifier: GPL-3.0-only

//! Both ends on this computer, started by the code of the service, with a made-up service and a made-up screen
//! (`src/made_up.rs`). Between them there can be a network with a mind of its own.

use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use deskweave::screen::start::{Line, Process, Role, start};
use deskweave_core::screen_line::{FromMedia, ToMedia, VERSION, WORDS, Word, Words, base64};
#[cfg(target_os = "macos")]
use deskweave_media::show;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, ReadHalf, WriteHalf, split};
use tokio::time::timeout;

#[cfg(target_os = "linux")]
#[path = "session/on_x11.rs"]
mod on_x11;
#[cfg(target_os = "linux")]
#[path = "session/real.rs"]
mod real;

#[cfg(target_os = "macos")]
mod desktop;
#[cfg(target_os = "macos")]
#[path = "../src/made_up/inside.rs"]
mod inside;

const SECOND: Duration = Duration::from_secs(1);

/// One end, and what a service does with it.
struct End {
    says: tokio::io::Lines<BufReader<ReadHalf<Box<dyn Line>>>>,
    hears: WriteHalf<Box<dyn Line>>,
    process: Process,
    key: String,
    port: u16,
    /// What the view has drawn.
    seen: Option<PathBuf>,
}

/// On Windows it lies in a folder where somebody has put a wrong library for each one that Windows has. If it loads one of
/// them, it does not start, or it shows nothing. On macOS it lies in a bundle, as in the package: there macOS does more in it. The end that
/// films is started through a link outside of that.
fn program(role: Role) -> PathBuf {
    static PROGRAM: OnceLock<PathBuf> = OnceLock::new();
    let program = PROGRAM.get_or_init(|| {
        let program = PathBuf::from(env!("CARGO_BIN_EXE_deskweave-media"));
        if cfg!(target_os = "macos") {
            let outer = Path::new(env!("CARGO_TARGET_TMPDIR")).join("Outer.app");
            let app = outer.join("Contents/Helpers/Screen.app");
            // Written over in its place, macOS would stop it.
            let _ = std::fs::remove_dir_all(&outer);
            let there = app.join("Contents/MacOS/deskweave-media");
            std::fs::create_dir_all(there.parent().expect("a folder")).expect("a folder");
            let says = |id: &str, program: &str| {
                format!(
                    "<plist version=\"1.0\"><dict>\
                    <key>CFBundleIdentifier</key><string>test.deskweave{id}</string>\
                    <key>CFBundleExecutable</key><string>{program}</string>\
                    <key>CFBundlePackageType</key><string>APPL</string></dict></plist>"
                )
            };
            let inner = says(".screen", "deskweave-media");
            std::fs::write(app.join("Contents/Info.plist"), inner).expect("written");
            std::fs::write(outer.join("Contents/Info.plist"), says("", "none")).expect("written");
            std::fs::copy(program, &there).expect("copied");
            #[cfg(unix)]
            {
                let link = app.with_file_name("deskweave-media");
                let to = "Screen.app/Contents/MacOS/deskweave-media";
                std::os::unix::fs::symlink(to, link).expect("a link");
            }
            return there;
        }
        if !cfg!(windows) {
            return program;
        }
        let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("beside");
        std::fs::create_dir_all(&folder).expect("a folder");
        let windows = std::env::var_os("SystemRoot").expect("the folder of Windows");
        for file in std::fs::read_dir(Path::new(&windows).join("System32")).expect("its files") {
            let name = PathBuf::from(file.expect("a file").file_name());
            if name
                .extension()
                .is_some_and(|end| end.eq_ignore_ascii_case("dll"))
            {
                std::fs::write(folder.join(name), "no library").expect("written");
            }
        }
        let there = folder.join("deskweave-media.exe");
        std::fs::copy(program, &there).expect("copied");
        there
    });
    match role {
        Role::Show if cfg!(target_os = "macos") => Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join("Outer.app/Contents/Helpers/deskweave-media"),
        _ => program.clone(),
    }
}

/// What a program started by `start` gets from us goes through our own environment.
static ENVIRONMENT: Mutex<()> = Mutex::new(());

impl End {
    async fn new(role: Role, moves: &str, folder: &tempfile::TempDir) -> Self {
        let seen = folder.path().join(format!("seen-{role:?}"));
        #[cfg(windows)]
        {
            // The view runs in a container, which writes into no file but this one.
            std::fs::write(&seen, "").expect("a file");
            let mut open = std::process::Command::new("icacls");
            let open = open.arg(&seen).args(["/grant", "*S-1-15-2-1:F"]).output();
            assert!(open.expect("it runs").status.success());
        }
        Self::begin(role, moves, Some(seen), None, 1.0, json!({})).await
    }

    /// `moves` may say how large the made-up screen is: `typing@856x535`. With `seen` nothing is shown, but written there. `display`: another one than ours, on Linux. Without `moves` its real
    /// screen is seen.
    async fn begin(
        role: Role,
        moves: &str,
        seen: Option<PathBuf>,
        display: Option<&str>,
        scale: f64,
        words: Value,
    ) -> Self {
        let (moves, size) = moves
            .split_once('@')
            .map_or((moves, None), |(moves, size)| (moves, Some(size)));
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("a socket");
        let port = socket.local_addr().expect("a port").port();
        let started = {
            let _alone = ENVIRONMENT.lock().unwrap_or_else(|e| e.into_inner());
            const OURS: [&str; 3] = ["DISPLAY", "WAYLAND_DISPLAY", "MADE_UP_SIZE"];
            let ours = OURS.map(std::env::var_os);
            // SAFETY: Nobody else in this program changes or reads the environment meanwhile, but through `std`.
            unsafe {
                std::env::set_var("DESKWEAVE_TEST_MODE", "1");
                std::env::set_var("DESKWEAVE_MEDIA_PROGRAM", program(role));
                if let Some(size) = size {
                    std::env::set_var("MADE_UP_SIZE", size);
                }
                match moves {
                    "" => std::env::remove_var("MADE_UP"),
                    _ => std::env::set_var("MADE_UP", moves),
                }
                match &seen {
                    Some(file) => std::env::set_var("MADE_UP_VIEW", file),
                    None => std::env::remove_var("MADE_UP_VIEW"),
                }
                if let Some(display) = display {
                    let is_x11 = display.starts_with(':');
                    let (new, old) = if is_x11 { (0, 1) } else { (1, 0) };
                    std::env::set_var(OURS[new], display);
                    std::env::remove_var(OURS[old]);
                }
            }
            let started = start(role, socket).expect("it starts");
            for (name, value) in OURS.into_iter().zip(ours) {
                // SAFETY: As above.
                unsafe {
                    match value {
                        Some(value) => std::env::set_var(name, value),
                        None => std::env::remove_var(name),
                    }
                }
            }
            started
        };
        let (says, mut hears) = split(started.line);
        let first = match role {
            Role::Show => ToMedia::Show {
                always: ["asks", "renews"].contains(&moves),
                token: ["asks", "renews"]
                    .contains(&moves)
                    .then(|| "old".to_owned()),
                socket: started.socket,
            },
            Role::View => ToMedia::View {
                name: "Desk".to_owned(),
                colour: "coral".to_owned(),
                scale,
                dark: moves == "dark" || std::env::var_os("DARK").is_some(),
                words,
                socket: started.socket,
            },
        };
        write(&mut hears, &first).await.expect("it listens");
        let mut end = Self {
            says: BufReader::new(says).lines(),
            hears,
            process: started.process,
            key: String::new(),
            port,
            seen,
        };
        let FromMedia::Key { key } = end.hear().await else {
            panic!("the key is the first word");
        };
        end.key = key;
        end
    }

    async fn hear(&mut self) -> FromMedia {
        let line = timeout(20 * SECOND, self.says.next_line()).await;
        let line = line
            .expect("in time")
            .expect("a line")
            .expect("not the end");
        serde_json::from_str(&line).expect("a word that we know")
    }

    async fn tell(&mut self, what: &ToMedia) {
        if let Err(e) = write(&mut self.hears, what).await {
            panic!("it ended: {} ({e})", self.ends().await);
        }
    }

    /// As when the service crashes.
    fn loses_its_line(&mut self) {
        let (_, nobody) = tokio::io::duplex(1);
        let nobody: Box<dyn Line> = Box::new(nobody);
        let (says, hears) = split(nobody);
        self.says = BufReader::new(says).lines();
        self.hears = hears;
    }

    async fn meet(&mut self, port: u16, key: &str) {
        let peer = ToMedia::Peer {
            address: Ipv4Addr::LOCALHOST.into(),
            port,
            key: key.to_owned(),
            version: VERSION,
        };
        self.tell(&peer).await;
    }

    async fn ends(&mut self) -> String {
        loop {
            if let FromMedia::Ended { why } = self.hear().await {
                return why;
            }
        }
    }

    async fn is_gone_within(&mut self, limit: Duration) {
        let gone = async {
            while matches!(self.process.try_wait(), Ok(None)) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        timeout(limit, gone).await.expect("it ends by itself");
    }

    /// The made-up screen looks how long this file is.
    fn ends_the_film(&self) {
        let file = std::fs::File::options()
            .write(true)
            .open(self.seen.as_ref().expect("a file"));
        file.and_then(|file| file.set_len(1024 * 1024))
            .expect("it is longer");
    }

    /// What the view has written, one word or two for each line.
    fn seen(&self) -> Vec<String> {
        let file = std::fs::read_to_string(self.seen.as_ref().expect("a view"));
        let text = file.expect("a file");
        text.lines().map(str::to_owned).collect()
    }

    async fn sees(&self, what: &str, limit: Duration, is: impl Fn(&[String]) -> bool) {
        let end = Instant::now() + limit;
        while !is(&self.seen()) {
            assert!(Instant::now() < end, "{what}: {:?}", self.seen().last());
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// No test leaves a program behind.
impl Drop for End {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.try_wait();
    }
}

async fn write(line: &mut WriteHalf<Box<dyn Line>>, what: &ToMedia) -> std::io::Result<()> {
    let mut text = serde_json::to_vec(what).expect("JSON");
    text.push(b'\n');
    line.write_all(&text).await?;
    line.flush().await
}

fn number(line: &str) -> Option<u32> {
    line.split(' ').next()?.parse().ok()
}

async fn both(moves: &str, folder: &tempfile::TempDir) -> (End, End) {
    (
        End::new(Role::Show, moves, folder).await,
        End::new(Role::View, moves, folder).await,
    )
}

/// Tells both of each other, with `port_of_view` in between for the one that calls.
async fn introduce(show: &mut End, view: &mut End, port_of_view: u16) {
    // As the plan has it: first the view knows.
    view.meet(show.port, &show.key.clone()).await;
    show.meet(port_of_view, &view.key.clone()).await;
}

async fn are_connected(show: &mut End, view: &mut End) {
    for end in [show, view] {
        for word in [FromMedia::Connected, FromMedia::Drawing] {
            let heard = end.hear().await;
            if let FromMedia::Ended { why } = &heard {
                panic!("it ended: {why}");
            }
            assert_eq!(heard, word);
        }
    }
}

#[tokio::test]
async fn pictures_arrive_until_somebody_stops_them() {
    for stopped in [Role::Show, Role::View] {
        let folder = tempfile::tempdir().expect("a folder");
        let (mut show, mut view) = both("typing", &folder).await;
        let port = view.port;
        introduce(&mut show, &mut view, port).await;
        are_connected(&mut show, &mut view).await;
        let is_there = |seen: &[String]| {
            let has = |start| seen.iter().any(|line| line.starts_with(start));
            has("Shape(Shape { width: 2, height: 1, hot_x: 1, ") && has("Place(Some((3, 4)))")
        };
        view.sees("the pointer", 10 * SECOND, is_there).await;
        view.sees("ten letters", 10 * SECOND, |seen| seen.len() >= 12)
            .await;
        // Whoever is seen should not take that for a Stop of their own.
        let (one, other, why) = match stopped {
            Role::Show => (&mut show, &mut view, "stopped"),
            Role::View => (&mut view, &mut show, "closed"),
        };
        one.tell(&ToMedia::Stop).await;
        one.is_gone_within(SECOND).await;
        assert_eq!(one.ends().await, "stopped");
        assert_eq!(other.ends().await, why);
        other.is_gone_within(SECOND).await;
    }
}

#[tokio::test]
async fn everything_that_scrolls_arrives_exactly() {
    let folder = tempfile::tempdir().expect("a folder");
    let (mut show, mut view) = both("scrolling", &folder).await;
    let port = view.port;
    introduce(&mut show, &mut view, port).await;
    are_connected(&mut show, &mut view).await;
    // The view compares each picture, and ends at a wrong one.
    view.sees("many pictures", 60 * SECOND, |seen| seen.len() >= 8)
        .await;
    let numbers: Vec<_> = view.seen().iter().filter_map(|line| number(line)).collect();
    assert!(numbers.is_sorted_by(|a, b| a < b), "{numbers:?}");
}

/// S7: without the other end, and before there is one.
#[tokio::test]
async fn stop_needs_nobody_else() {
    let folder = tempfile::tempdir().expect("a folder");
    for (role, is_known) in [
        (Role::Show, false),
        (Role::Show, true),
        (Role::View, false),
        (Role::View, true),
    ] {
        let mut end = End::new(role, "typing", &folder).await;
        if is_known {
            // Nobody is there.
            end.meet(9, &end.key.clone()).await;
        }
        end.tell(&ToMedia::Stop).await;
        end.is_gone_within(SECOND).await;
        assert_eq!(end.ends().await, "stopped");
    }
}

/// S7: the thread that should say goodbye never gets round to it.
#[tokio::test]
async fn a_view_that_hangs_ends_too() {
    let folder = tempfile::tempdir().expect("a folder");
    let (mut show, mut view) = both("hanging", &folder).await;
    let port = view.port;
    introduce(&mut show, &mut view, port).await;
    for word in [FromMedia::Connected, FromMedia::Drawing] {
        assert_eq!(show.hear().await, word);
    }
    tokio::time::sleep(SECOND).await;
    view.tell(&ToMedia::Stop).await;
    view.is_gone_within(SECOND).await;
}

/// The picture was thrown away, say, as nobody came for it, and the desktop draws no other one.
#[tokio::test]
async fn it_ends_also_while_it_waits_for_a_picture() {
    let folder = tempfile::tempdir().expect("a folder");
    for how in ["stop", "no service", "closed", "no view"] {
        let (mut show, mut view) = both("stuck", &folder).await;
        let port = view.port;
        introduce(&mut show, &mut view, port).await;
        are_connected(&mut show, &mut view).await;
        tokio::time::sleep(SECOND).await;
        // It waits for the second one now.
        assert!(
            view.seen()
                .iter()
                .filter_map(|line| number(line))
                .all(|n| n == 1)
        );
        let mut limit = SECOND;
        match how {
            "stop" => show.tell(&ToMedia::Stop).await,
            "no service" => show.loses_its_line(),
            "closed" => view.tell(&ToMedia::Stop).await,
            _ => {
                view.process.kill().expect("it ends");
                limit = 12 * SECOND;
            }
        }
        show.is_gone_within(limit).await;
    }
}

/// The desktop has a question of its own, and with "Always" a token for the next time.
#[tokio::test]
async fn the_desktop_asks_before_the_first_picture() {
    let folder = tempfile::tempdir().expect("a folder");
    let (mut show, mut view) = both("asks", &folder).await;
    let port = view.port;
    introduce(&mut show, &mut view, port).await;
    let token = "old+".to_owned();
    for word in [
        FromMedia::Connected,
        FromMedia::Desktop { asks: true },
        FromMedia::Desktop { asks: false },
        FromMedia::Token { token },
        FromMedia::Drawing,
    ] {
        let heard = show.hear().await;
        assert!(heard == word, "{heard:?} and not {word:?}");
    }
    view.sees(
        "that the desktop asks, and the picture",
        10 * SECOND,
        |seen| {
            seen.first().is_some_and(|line| line == "DesktopAsks")
                && seen.iter().any(|line| number(line).is_some())
        },
    )
    .await;
}

/// What the desktop gives for the next time arrives also when the look ends before, whoever ends it, and with nothing after it
/// but the end.
#[tokio::test]
async fn a_token_arrives_after_the_end() {
    let folder = tempfile::tempdir().expect("a folder");
    for role in [Role::Show, Role::View] {
        let (mut show, mut view) = both("renews", &folder).await;
        let port = view.port;
        introduce(&mut show, &mut view, port).await;
        assert!(show.hear().await == FromMedia::Connected);
        // Whoever leaves before that has nobody to say it to. Then only the services tell each other.
        assert!(view.hear().await == FromMedia::Connected);
        assert!(show.hear().await == FromMedia::Desktop { asks: true });
        let (one, why) = match role {
            Role::Show => (&mut show, "stopped"),
            Role::View => (&mut view, "closed"),
        };
        one.tell(&ToMedia::Stop).await;
        for word in [
            FromMedia::Desktop { asks: false },
            FromMedia::Token {
                token: "old+".to_owned(),
            },
            FromMedia::Ended {
                why: why.to_owned(),
            },
        ] {
            let heard = show.hear().await;
            assert!(heard == word, "{why}: {heard:?} and not {word:?}");
        }
        show.is_gone_within(SECOND).await;
        view.is_gone_within(SECOND).await;
    }
}

#[tokio::test]
async fn without_the_service_both_end() {
    let folder = tempfile::tempdir().expect("a folder");
    let (mut show, mut view) = both("typing", &folder).await;
    let port = view.port;
    introduce(&mut show, &mut view, port).await;
    are_connected(&mut show, &mut view).await;
    show.loses_its_line();
    show.is_gone_within(SECOND).await;
    // Windows ends it at once, so nobody says goodbye.
    let why = if cfg!(windows) { "silent" } else { "stopped" };
    assert_eq!(view.ends().await, why);
}

#[tokio::test]
async fn a_strange_word_ends_the_session() {
    let folder = tempfile::tempdir().expect("a folder");
    // Also while it still begins.
    for moves in ["typing", "late"] {
        let mut show = End::new(Role::Show, moves, &folder).await;
        show.hears
            .write_all(b"{\"do\":\"dance\"}\n")
            .await
            .expect("it listens");
        show.hears.flush().await.expect("it listens");
        assert_eq!(show.ends().await, "broken", "{moves}");
        show.is_gone_within(SECOND).await;
        let more = show.says.next_line().await;
        assert!(!matches!(more, Ok(Some(_))), "{moves}: {more:?}");
    }
    // The service hands on what the app gave it.
    for words in [json!("close"), json!({ "close": 5 })] {
        let seen = Some(folder.path().join("seen"));
        let mut view = End::begin(Role::View, "typing", seen, None, 1.0, words).await;
        assert_eq!(view.ends().await, "no_view");
        view.is_gone_within(SECOND).await;
    }
}

/// A stranger, or somebody who heard only half: refused, and the session is still there for the right one.
#[tokio::test]
async fn another_key_is_refused_and_uses_nothing_up() {
    let folder = tempfile::tempdir().expect("a folder");
    let (mut show, mut view) = both("typing", &folder).await;
    let mut stranger = End::new(Role::Show, "typing", &folder).await;
    view.meet(show.port, &show.key.clone()).await;
    // It knows the key of the view, but the view does not know its own.
    stranger.meet(view.port, &view.key.clone()).await;
    tokio::time::sleep(2 * SECOND).await;
    show.meet(view.port, &view.key.clone()).await;
    are_connected(&mut show, &mut view).await;
    assert_eq!(stranger.ends().await, "refused");
    view.sees("some letters", 10 * SECOND, |seen| seen.len() >= 5)
        .await;

    // The other way round: whoever answers is not the one whom the service named. Nothing of the screen leaves.
    let folder = tempfile::tempdir().expect("a folder");
    let (mut show, mut view) = both("typing", &folder).await;
    view.meet(show.port, &show.key.clone()).await;
    show.meet(view.port, &show.key.clone()).await;
    assert_eq!(
        show.hear().await,
        FromMedia::Ended {
            why: "refused".to_owned()
        }
    );
    assert_eq!(
        view.hear().await,
        FromMedia::Ended {
            why: "silent".to_owned()
        }
    );
    assert!(view.seen().is_empty());
}

/// Then there is no picture, but it goes on, and the service hears at once that somebody looks.
#[tokio::test]
async fn a_screen_that_is_off_is_no_end() {
    let folder = tempfile::tempdir().expect("a folder");
    let (mut show, mut view) = both("dark", &folder).await;
    let port = view.port;
    introduce(&mut show, &mut view, port).await;
    assert_eq!(show.hear().await, FromMedia::Connected);
    assert_eq!(show.hear().await, FromMedia::Drawing);
    view.sees("that it is off", 10 * SECOND, |seen| seen == ["ScreenOff"])
        .await;
    view.sees("the picture", 10 * SECOND, |seen| {
        seen.get(1).is_some_and(|line| line == "ScreenOn")
            && seen.iter().any(|line| number(line).is_some())
    })
    .await;
}

/// S10.
#[tokio::test]
async fn when_the_cable_is_pulled_the_picture_is_old_and_then_it_ends() {
    let folder = tempfile::tempdir().expect("a folder");
    let (mut show, mut view) = both("still", &folder).await;
    let net = Net::between(show.port, view.port, None);
    introduce(&mut show, &mut view, net.port).await;
    are_connected(&mut show, &mut view).await;
    view.sees("the picture", 10 * SECOND, |seen| seen.len() >= 3)
        .await;
    // At rest nothing is missing. The cable is pulled between two PINGs.
    tokio::time::sleep(12 * SECOND + SECOND / 2).await;
    // The picture, and the shape and the place of the pointer.
    assert_eq!(view.seen().len(), 3, "{:?}", view.seen());
    net.is_cut.store(true, Ordering::Relaxed);
    let cut = Instant::now();
    view.sees("it is old", 9 * SECOND, |seen| {
        seen.last().is_some_and(|s| s == "quiet true")
    })
    .await;
    // The last byte came half a second before. It looks every 2 s.
    let old = cut.elapsed();
    assert!((4 * SECOND..7 * SECOND).contains(&old), "{old:?}");
    assert_eq!(view.ends().await, "silent");
    assert_eq!(show.ends().await, "silent");
    let took = cut.elapsed();
    assert!(
        (7 * SECOND..10 * SECOND + SECOND / 2).contains(&took),
        "{took:?}"
    );
}

/// While more waits than may go out, and also if the first packets with it get lost, as on a weak Wi-Fi.
#[tokio::test]
async fn a_goodbye_always_arrives() {
    let cases = [Role::Show, Role::View].map(|stopped| [(stopped, 0), (stopped, 60)]);
    for (stopped, lost) in cases.into_iter().flatten() {
        let folder = tempfile::tempdir().expect("a folder");
        let (mut show, mut view) = both("film", &folder).await;
        let net = Net::between(show.port, view.port, Some(300_000_000 / 8));
        introduce(&mut show, &mut view, net.port).await;
        are_connected(&mut show, &mut view).await;
        view.sees("some pictures", 20 * SECOND, |seen| seen.len() >= 5)
            .await;
        let (one, other, why) = match stopped {
            Role::Show => (&mut show, &mut view, "stopped"),
            Role::View => (&mut view, &mut show, "closed"),
        };
        net.is_cut.store(lost > 0, Ordering::Relaxed);
        one.tell(&ToMedia::Stop).await;
        tokio::time::sleep(Duration::from_millis(lost)).await;
        net.is_cut.store(false, Ordering::Relaxed);
        let begin = Instant::now();
        assert_eq!(other.ends().await, why);
        assert!(begin.elapsed() < SECOND, "{:?}", begin.elapsed());
        one.is_gone_within(SECOND).await;
    }
}

/// How many places of the film were not exact in this picture.
fn soft(line: &str) -> Option<u32> {
    line.split(' ').nth(2)?.parse().ok()
}

/// 5 Mbit/s. What stands still in the end is exact, though nothing new comes, and the view says so.
#[tokio::test]
async fn a_film_on_a_slow_way_is_soft_until_it_stops() {
    let folder = tempfile::tempdir().expect("a folder");
    let (mut show, mut view) = both("stops", &folder).await;
    let net = Net::between(show.port, view.port, Some(5_000_000 / 8));
    introduce(&mut show, &mut view, net.port).await;
    are_connected(&mut show, &mut view).await;
    // It ends only now, so a slow test machine has the time that it needs.
    view.sees("a soft film", 60 * SECOND, |seen| {
        let is_soft = |line: &String| soft(line).is_some_and(|soft| soft > 100);
        seen.iter().any(is_soft) && seen.iter().any(|line| line == "Slow")
    })
    .await;
    show.ends_the_film();
    // The word can come a moment before the last tile.
    view.sees("a sharp end", 60 * SECOND, |seen| {
        let last = seen.iter().rev().find_map(|line| soft(line));
        last == Some(0) && seen.iter().any(|line| line == "Sharp")
    })
    .await;
    let seen = view.seen();
    assert_eq!(seen.iter().filter(|line| *line == "Slow").count(), 1);
    show.tell(&ToMedia::Stop).await;
    show.is_gone_within(SECOND).await;
}

/// 300 Mbit/s. A busy test machine can be too slow for whole pictures itself. So a second counts only if many pictures come in
/// it: they do if this line is taken for a slow one, as they are at half size then. After 120 s it is red in any case.
#[tokio::test]
async fn a_film_on_a_good_way_is_exact() {
    let folder = tempfile::tempdir().expect("a folder");
    let (mut show, mut view) = both("film", &folder).await;
    let net = Net::between(show.port, view.port, Some(300_000_000 / 8));
    introduce(&mut show, &mut view, net.port).await;
    are_connected(&mut show, &mut view).await;
    let (begin, mut before, mut kept_up) = (Instant::now(), 0, 0);
    loop {
        tokio::time::sleep(SECOND).await;
        let seen = view.seen();
        let pictures: Vec<_> = seen.iter().filter_map(|line| soft(line)).collect();
        let last = pictures.rchunks_exact(10).next();
        if last.is_some_and(|last| last.iter().all(|soft| *soft == 0)) {
            break;
        }
        kept_up += u32::from(pictures.len() >= before + 8);
        before = pictures.len();
        let last = seen.last();
        assert!(
            kept_up < 10,
            "no ten exact pictures in a row, but at least 8 in each of 10 seconds: {last:?}"
        );
        assert!(
            begin.elapsed() < 120 * SECOND,
            "no ten exact pictures in a row in 120 s, and at least 8 in only {kept_up} of them. Does this computer never keep up? \
             {last:?}"
        );
    }
    show.tell(&ToMedia::Stop).await;
    show.is_gone_within(SECOND).await;
}

/// The view gets everything, but what it says is lost. So nothing makes room behind the last picture, and QUIC itself only
/// asks now and then. After 2 s, more than a second is between two of these packets.
#[tokio::test]
async fn a_goodbye_waits_for_no_answer() {
    let folder = tempfile::tempdir().expect("a folder");
    let (mut show, mut view) = both("film", &folder).await;
    let net = Net::between(show.port, view.port, Some(300_000_000 / 8));
    introduce(&mut show, &mut view, net.port).await;
    are_connected(&mut show, &mut view).await;
    view.sees("some pictures", 20 * SECOND, |seen| seen.len() >= 5)
        .await;
    net.is_deaf.store(true, Ordering::Relaxed);
    tokio::time::sleep(2 * SECOND).await;
    let before = net.to_view.load(Ordering::Relaxed);
    let asks = timeout(5 * SECOND, async {
        while net.to_view.load(Ordering::Relaxed) == before {
            tokio::time::sleep(SECOND / 100).await;
        }
    });
    asks.await.expect("it still asks");
    // It asks with two packets.
    tokio::time::sleep(SECOND / 20).await;
    show.tell(&ToMedia::Stop).await;
    let begin = Instant::now();
    assert_eq!(view.ends().await, "stopped");
    assert!(begin.elapsed() < SECOND, "{:?}", begin.elapsed());
}

/// S10: bytes come all the time, though no picture is complete for long.
#[tokio::test]
async fn a_large_picture_on_a_slow_way_is_no_silence() {
    let folder = tempfile::tempdir().expect("a folder");
    let (mut show, mut view) = both("still", &folder).await;
    let net = Net::between(show.port, view.port, Some(100_000));
    introduce(&mut show, &mut view, net.port).await;
    let begin = Instant::now();
    assert_eq!(view.hear().await, FromMedia::Connected);
    let drawn = timeout(60 * SECOND, async {
        while view.seen().iter().all(|line| number(line).is_none()) {
            tokio::time::sleep(SECOND / 10).await;
        }
    });
    drawn.await.expect("it arrives");
    assert!(begin.elapsed() > 11 * SECOND, "{:?}", begin.elapsed());
    assert!(!view.seen().iter().any(|line| line.starts_with("quiet")));
}

/// Two sentences for what really happens in a network: what is lost, and what waits.
struct Net {
    /// Whoever calls the view calls this.
    port: u16,
    is_cut: Arc<AtomicBool>,
    /// Nothing comes back from the view.
    is_deaf: Arc<AtomicBool>,
    /// So many packets have gone to the view.
    to_view: Arc<AtomicUsize>,
}

impl Net {
    /// `rate`: bytes in a second to the view.
    fn between(show: u16, view: u16, rate: Option<u64>) -> Self {
        let bind = || Arc::new(UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("a socket"));
        let (front, back) = (bind(), bind());
        let to = |port| SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let port = front.local_addr().expect("a port").port();
        let is_cut = Arc::new(AtomicBool::new(false));
        let is_deaf = Arc::new(AtomicBool::new(false));
        let to_view = Arc::new(AtomicUsize::new(0));
        for (from, out, target, rate, is_lost, count) in [
            (
                front.clone(),
                back.clone(),
                to(view),
                rate,
                is_cut.clone(),
                to_view.clone(),
            ),
            (back, front, to(show), None, is_deaf.clone(), Arc::default()),
        ] {
            let is_cut = is_cut.clone();
            thread::spawn(move || {
                let mut packet = [0; 2000];
                let mut free = Instant::now();
                while let Ok((length, _)) = from.recv_from(&mut packet) {
                    if is_cut.load(Ordering::Relaxed) || is_lost.load(Ordering::Relaxed) {
                        continue;
                    }
                    if let Some(rate) = rate {
                        // Some systems wake it up late. It catches up on that.
                        free = free.max(Instant::now() - SECOND / 10)
                            + Duration::from_secs_f64(length as f64 / rate as f64);
                        // On Windows a sleep of 0 gives the processor away, too. On a busy machine it comes back after 10 ms, and
                        // with one for each packet 300 Mbit/s would be 1.
                        let early = free.saturating_duration_since(Instant::now());
                        if !early.is_zero() {
                            thread::sleep(early);
                        }
                    }
                    let _ = out.send_to(&packet[..length], target);
                    count.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
        Self {
            port,
            is_cut,
            is_deaf,
            to_view,
        }
    }
}

/// S13: neither a file with our memory, nor anything in the log.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn no_crash_leaves_a_picture_behind() {
    let folder = tempfile::tempdir().expect("a folder");
    for role in [Role::Show, Role::View] {
        let end = End::new(role, "typing", &folder).await;
        let limits = std::fs::read_to_string(format!("/proc/{}/limits", end.process.id()));
        let limits = limits.expect("the limits");
        let core = limits
            .lines()
            .find(|line| line.starts_with("Max core file size"));
        let core: Vec<_> = core.expect("a line").split_whitespace().skip(4).collect();
        assert_eq!(core[..2], ["0", "0"], "{role:?}");
    }
}

/// The real view, on whatever desktop this is: it only confirms what the desktop has taken, and without that no more than
/// two pictures leave.
#[tokio::test]
async fn the_view_draws_all_that_comes() {
    if std::env::var_os("DESKWEAVE_TEST_SCREEN").is_none_or(|on| on != std::env::consts::OS) {
        println!(
            "the_view_draws_all_that_comes: skipped (requires DESKWEAVE_TEST_SCREEN=<system>)"
        );
        return;
    }
    let folder = tempfile::tempdir().expect("a folder");
    let mut show = End::new(Role::Show, "typing", &folder).await;
    let mut view = End::begin(Role::View, "typing", None, None, 1.0, json!(blocks())).await;
    let port = view.port;
    introduce(&mut show, &mut view, port).await;
    are_connected(&mut show, &mut view).await;
    show.sees("many letters", 20 * SECOND, |sent| sent.len() >= 20)
        .await;
    view.tell(&ToMedia::Stop).await;
    view.is_gone_within(SECOND).await;
}

/// This Mac itself. macOS says nothing any more some 10 to 20 s after the last change, and that is no end. That its own
/// program for this died it says only to the main thread of ours.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_still_screen_stays_until_the_program_of_macos_dies() {
    if std::env::var("DESKWEAVE_TEST_SCREEN").as_deref() != Ok("macos") {
        println!("a still screen: skipped (requires DESKWEAVE_TEST_SCREEN=macos)");
        return;
    }
    let folder = tempfile::tempdir().expect("a folder");
    let mut show = End::new(Role::Show, "", &folder).await;
    let mut view = End::new(Role::View, "any", &folder).await;
    let port = view.port;
    introduce(&mut show, &mut view, port).await;
    are_connected(&mut show, &mut view).await;
    view.sees("a picture", 20 * SECOND, |seen| {
        seen.iter().any(|line| number(line).is_some())
    })
    .await;
    tokio::time::sleep(40 * SECOND).await;
    if !matches!(show.process.try_wait(), Ok(None)) {
        panic!("it ended by itself: {}", show.ends().await);
    }
    let killed = std::process::Command::new("killall")
        .args(["-9", "replayd"])
        .status();
    assert!(killed.expect("killall").success());
    let ended = timeout(5 * SECOND, show.ends()).await;
    assert_eq!(ended.as_deref(), Ok("broken"));
}

/// The real programs, each behind its fence, and two displays more than this Mac has.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn who_looks_goes_round_the_displays_of_a_mac() {
    use std::process::{Command, Stdio};
    if std::env::var("DESKWEAVE_TEST_SCREEN").as_deref() != Ok("macos") {
        println!("the displays: skipped (requires DESKWEAVE_TEST_SCREEN=macos)");
        return;
    }
    let _alone = DESKTOP.lock().await;
    let folder = tempfile::tempdir().expect("a folder");
    let canvas = folder.path().join("canvas");
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/src/capture/macos/canvas.m");
    let built = Command::new("clang")
        .args(["-fobjc-arc", "-framework", "AppKit", "-framework"])
        .args(["QuartzCore", source, "-o"])
        .arg(&canvas)
        .status();
    assert!(built.expect("clang").success());
    let made = ["display 1024 768 1 8 0", "display 1440 900 1 9 0"].map(|order| {
        let mut made = Command::new(&canvas)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("it starts");
        let orders = made.stdin.as_mut().expect("a line");
        std::io::Write::write_all(orders, format!("{order}\n").as_bytes()).expect("an order");
        let mut answer = [0];
        let answers = made.stdout.as_mut().expect("a line");
        std::io::Read::read_exact(answers, &mut answer).expect("an answer");
        made
    });
    let mut show = End::new(Role::Show, "", &folder).await;
    let mut view = End::new(Role::View, "round", &folder).await;
    let port = view.port;
    introduce(&mut show, &mut view, port).await;
    for word in [
        FromMedia::Connected,
        FromMedia::Screens { of: 3 },
        FromMedia::Drawing,
    ] {
        assert_eq!(show.hear().await, word);
    }
    // Twice round. Nothing moves on the two, so only the wish can bring them.
    view.sees("all three", 30 * SECOND, |seen| {
        let times = |what: &str| seen.iter().filter(|line| *line == what).count();
        (1..=3).all(|n| times(&format!("screen {n} of 3")) > 1)
            && times("size (1024, 768)") > 1
            && times("size (1440, 900)") > 1
    })
    .await;
    show.tell(&ToMedia::Stop).await;
    assert_eq!(view.ends().await, "stopped");
    for mut made in made {
        // It ends with its line.
        drop(made.stdin.take());
        made.wait().expect("it ends");
    }
}

/// With the permission. On macOS there is nothing to say of the question yet.
#[cfg(target_os = "macos")]
fn capture(ends: show::Ends) -> Result<Box<dyn show::Source>, deskweave_media::End> {
    (deskweave_media::prepare(true, None).open)(show::Begin {
        always: true,
        token: None,
        ends,
        says: Box::new(|_| {}),
        gone: Box::pin(std::future::pending()),
    })
}

/// In another fence macOS does not let it put up its own. Then it ends before it has said its key, so nobody can connect.
#[cfg(target_os = "macos")]
#[test]
fn without_its_fence_it_does_not_begin() {
    use std::io::{Read as _, Write as _};
    use std::os::fd::OwnedFd;
    for role in [Role::Show, Role::View] {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("a socket");
        let (mut ours, theirs) = std::os::unix::net::UnixStream::pair().expect("a line");
        let mut process = std::process::Command::new("/usr/bin/sandbox-exec")
            .args(["-p", "(version 1)(allow default)"])
            .arg(program(role))
            // Another test may have put them there.
            .env_remove("MADE_UP")
            .env_remove("MADE_UP_VIEW")
            .stdin(OwnedFd::from(theirs))
            .stdout(OwnedFd::from(socket))
            .spawn()
            .expect("it starts");
        let first = match role {
            Role::Show => ToMedia::Show {
                always: false,
                token: None,
                socket: 1.into(),
            },
            Role::View => ToMedia::View {
                name: "Desk".to_owned(),
                colour: "coral".to_owned(),
                scale: 1.0,
                dark: false,
                words: json!({}),
                socket: 1.into(),
            },
        };
        let mut first = serde_json::to_vec(&first).expect("JSON");
        first.push(b'\n');
        ours.write_all(&first).expect("it listens");
        // With a fence missing it would go on for ever.
        let limit = Some(20 * SECOND);
        ours.set_read_timeout(limit).expect("a limit");
        let mut said = String::new();
        let ends = ours.read_to_string(&mut said);
        let _ = process.kill();
        ends.expect("it ends by itself");
        process.wait().expect("it ended");
        let said: Vec<FromMedia> = (said.lines())
            .map(|line| serde_json::from_str(line).expect("a word"))
            .collect();
        let why = "broken".to_owned();
        assert_eq!(said, [FromMedia::Ended { why }], "{role:?}");
    }
}

/// Whoever uses the desktop has it alone.
#[cfg(target_os = "macos")]
static DESKTOP: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Each end tries from inside what the pictures do not need. We do the same without a fence, where all of it has to work: else
/// a "no" would say nothing. What macOS remembers is looked at from here, too.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn from_inside_nothing_else_can_be_reached() {
    use std::os::fd::AsRawFd as _;
    use std::os::unix::fs::MetadataExt as _;
    if std::env::var("DESKWEAVE_TEST_SCREEN").as_deref() != Ok("macos") {
        println!("from inside: skipped (requires DESKWEAVE_TEST_SCREEN=macos)");
        return;
    }
    // Not in the folder of macOS for such: an app in there is never known.
    let folder = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("a folder");
    let listens = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a port");
    let _control =
        std::os::unix::net::UnixListener::bind(folder.path().join("control")).expect("a socket");
    let secret = folder.path().join("secret");
    std::fs::write(&secret, "secret").expect("written");
    let left = std::fs::File::open(&secret).expect("a file");
    // SAFETY: a plain call with a number. From now on each program that we start has it, too.
    unsafe { libc::fcntl(left.as_raw_fd(), libc::F_SETFD, 0) };
    let port = listens.local_addr().expect("a port").port();
    let number = left.metadata().expect("a number").ino();
    let numbers = format!("{port} {number} {}", folder.path().display());
    // SAFETY: Nobody else in this program changes or reads the environment meanwhile, but through `std`.
    unsafe { std::env::set_var("DESKWEAVE_SECRET", "secret") };
    let old = folder.path().join("old");
    std::fs::write(&old, "").expect("written");
    // Each time another app that macOS has not seen.
    let makes_app = |id: &str| {
        let app = folder.path().join("Made up.app/Contents");
        std::fs::create_dir_all(app.join("MacOS")).expect("a folder");
        std::fs::copy("/usr/bin/true", app.join("MacOS/made-up")).expect("copied");
        let says = format!(
            "<plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>{id}</string>\
            <key>CFBundleExecutable</key><string>made-up</string>\
            <key>CFBundlePackageType</key><string>APPL</string></dict></plist>"
        );
        std::fs::write(app.join("Info.plist"), says).expect("written");
    };
    let id = |of: &str| format!("test.deskweave.{of}-{}", std::process::id());
    let address = |process: u32| format!("deskweave-test-{process}:");
    let ours = address(std::process::id());
    makes_app(&id("ours"));
    let _alone = DESKTOP.lock().await;
    inside::tries(&numbers, |what, worked| {
        assert!(worked, "without a fence: {what}")
    });
    // macOS needs a moment for each. Now and then it says yes to a choice and does not keep it.
    let begin = Instant::now();
    while !(desktop::opens(&ours) && desktop::knows(&id("ours"))) {
        let is = (desktop::opens(&ours), desktop::knows(&id("ours")));
        assert!(begin.elapsed() < 20 * SECOND, "from outside: {is:?}");
        if !is.0 {
            assert!(inside::chooses("com.apple.TextEdit"));
        }
        tokio::time::sleep(SECOND / 4).await;
    }
    println!("from outside: seen after {:?}", begin.elapsed());
    // Now and then macOS says yes and keeps it.
    let begin = Instant::now();
    loop {
        assert!(inside::chooses(""));
        tokio::time::sleep(SECOND / 4).await;
        if !desktop::opens(&ours) {
            break;
        }
        assert!(begin.elapsed() < 20 * SECOND, "it is not taken back");
    }
    println!("from outside: taken back after {:?}", begin.elapsed());
    std::fs::write(&old, "").expect("written");
    makes_app(&id("theirs"));

    let moves = format!("inside {numbers}");
    let mut show = End::new(Role::Show, &moves, &folder).await;
    let seen = Some(folder.path().join("seen-View"));
    let mut view = End::begin(Role::View, &moves, seen, None, 1.0, json!(blocks())).await;
    let port = view.port;
    introduce(&mut show, &mut view, port).await;
    are_connected(&mut show, &mut view).await;
    let begin = Instant::now();
    while desktop::first() != Some(view.process.id()) {
        assert!(begin.elapsed() < 10 * SECOND, "the view is not in front");
        tokio::time::sleep(SECOND / 10).await;
    }
    // It hears of a file that somebody opens with it, and still may not read it.
    assert!(opens_the_view(&[&secret]));
    tokio::time::sleep(SECOND).await;
    std::fs::write(view.seen.as_ref().expect("a file"), "now\n").expect("written");
    let tried = |seen: &[String]| seen.iter().any(|line| line == "tried");
    for end in [&show, &view] {
        end.sees("what it tried", 20 * SECOND, tried).await;
    }
    tokio::time::sleep(2 * SECOND).await;
    assert!(!desktop::opens(&ours), "an app for {ours}");
    assert!(!desktop::knows(&id("theirs")), "an app was made known");
    for end in [&show, &view] {
        assert!(!desktop::opens(&address(end.process.id())));
    }
    // It films. What rests on a permission is looked at only for the view, which has none.
    let of_show = ["finds com.apple.replayd", "finds com.apple.tccd.system"];
    // The last two are what every app may.
    let of_view = [
        "Hide Weave Screen, Quit Weave Screen",
        "the Dock has heard of it",
        "it has left the Dock",
        "finds com.apple.coreservices.appleevents",
        "finds com.apple.coreservices.launchservicesd",
        "finds com.apple.CARenderServer",
        "lists apps",
        "puts an app in front",
    ];
    for (name, end, needs, not_here) in [
        (
            "show",
            &show,
            &of_show[..],
            &["moves the mouse", "films"][..],
        ),
        ("view", &view, &of_view[..], &[]),
    ] {
        let seen = end.seen();
        let works = seen.iter().filter_map(|line| line.strip_suffix(": true"));
        let works = works.filter(|what| !not_here.contains(what));
        assert_eq!(works.collect::<Vec<_>>(), needs, "{name}: {seen:?}");
    }
    assert!(desktop::quit_from_outside(view.process.id()));
    assert_eq!(view.ends().await, "closed");
    assert_eq!(show.ends().await, "closed");
}

/// This Mac itself, alone and as the last one, with `DESKWEAVE_TEST_LOCK=macos`: nothing unlocks it again.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn when_macos_locks_everybody_hears_it() {
    use deskweave_media::End as Why;
    if std::env::var("DESKWEAVE_TEST_LOCK").as_deref() != Ok("macos") {
        println!("the lock: skipped (requires DESKWEAVE_TEST_LOCK=macos)");
        return;
    }
    let folder = tempfile::tempdir().expect("a folder");
    let mut show = End::new(Role::Show, "", &folder).await;
    let mut view = End::new(Role::View, "any", &folder).await;
    let port = view.port;
    introduce(&mut show, &mut view, port).await;
    are_connected(&mut show, &mut view).await;
    view.sees("a picture", 20 * SECOND, |seen| {
        seen.iter().any(|line| number(line).is_some())
    })
    .await;
    // One in this program, too, which shows when macOS says so.
    let (tell, told) = std::sync::mpsc::channel();
    let ends = Box::new(move |end| {
        let _ = tell.send(end);
    });
    let mut screen = capture(ends).expect("a capture");
    assert_eq!(screen.is_hidden(), Ok(false));

    let login = "/System/Library/PrivateFrameworks/login.framework/Versions/Current/login";
    let lock = format!("import ctypes; ctypes.CDLL('{login}').SACLockScreenImmediate()");
    let asked = std::process::Command::new("python3")
        .args(["-c", &lock])
        .status();
    assert!(asked.expect("python3").success());
    let asked = Instant::now();
    // Nothing may leave from the first "locked" on, some 0.3 s before that is an end. Only a machine that was too slow to
    // look in between finds the end.
    let mut looked = Instant::now();
    loop {
        match screen.is_hidden() {
            Ok(true) => break,
            Err(Why::Locked) if looked.elapsed() > SECOND / 4 => break,
            is => assert_eq!(is, Ok(false)),
        }
        assert!(asked.elapsed() < 5 * SECOND, "macOS does not lock");
        looked = Instant::now();
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // The program waits like this, and a picture would be no error. No time is measured: while macOS puts up its lock the whole
    // Mac is held up. How long "locked" may last before it is an end is tried in `nothing_leaves_until_it_is_certain`.
    let ended = screen.wait(Some(20 * SECOND));
    assert_eq!(ended.err(), Some(Why::Locked));
    assert_eq!(told.recv_timeout(5 * SECOND), Ok(Why::Locked));
    assert_eq!(screen.grab().err(), Some(Why::Locked));
    for end in [&mut show, &mut view] {
        let why = timeout(5 * SECOND, end.ends()).await;
        assert_eq!(why.as_deref(), Ok("locked"));
    }

    // It is still locked, so nobody begins.
    let again = capture(Box::new(|_| ()));
    assert_eq!(again.err(), Some(Why::Locked));
    let folder = tempfile::tempdir().expect("a folder");
    let mut show = End::new(Role::Show, "", &folder).await;
    let mut view = End::new(Role::View, "any", &folder).await;
    let port = view.port;
    introduce(&mut show, &mut view, port).await;
    for end in [&mut show, &mut view] {
        let why = timeout(20 * SECOND, end.ends()).await;
        assert_eq!(why.as_deref(), Ok("locked"));
    }
}

/// As the Dock does it, and with these files.
#[cfg(target_os = "macos")]
fn opens_the_view(files: &[&Path]) -> bool {
    let app = program(Role::View);
    let app = app.ancestors().nth(3).expect("an app");
    let mut opens = std::process::Command::new("open");
    let opens = opens.arg("-a").arg(app).args(files).status();
    opens.expect("it runs").success()
}

/// The real view behind its fence, as a person meets it: in front, with a picture, full by its green button, and back by Escape.
/// At rest it does nothing.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_person_can_use_the_view() {
    use std::time::Duration;
    if std::env::var("DESKWEAVE_TEST_SCREEN").as_deref() != Ok("macos") {
        println!("a person: skipped (requires DESKWEAVE_TEST_SCREEN=macos)");
        return;
    }
    let _alone = DESKTOP.lock().await;
    let mut show = End::begin(Role::Show, "still", None, None, 1.0, json!({})).await;
    let mut view = End::begin(Role::View, "still", None, None, 1.0, json!(blocks())).await;
    let port = view.port;
    introduce(&mut show, &mut view, port).await;
    are_connected(&mut show, &mut view).await;
    let its = view.process.id();
    let becomes = async |what: &str, is: &dyn Fn(desktop::Area) -> bool| {
        let begin = Instant::now();
        loop {
            match desktop::in_front() {
                Some((owner, area)) if owner == its && is(area) => return area,
                other => assert!(
                    begin.elapsed() < 10 * SECOND,
                    "{what}: {other:?}, not {its}"
                ),
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let screen = desktop::screen();
    becomes("in front", &|_| true).await;
    // It is drawn a moment later, and takes the size that fits the picture.
    tokio::time::sleep(2 * SECOND).await;
    let was = becomes("still in front", &|_| true).await;
    let folder = tempfile::tempdir().expect("a folder");
    let colours = desktop::colours(was, folder.path()).len();
    println!("a person: {was:?} with {colours} colours");
    assert!(colours > 20);
    // Between the words and the buttons the bar has only the colour of the other computer, here coral.
    // On a screen with 1024 points it is 921 wide, and the buttons begin at 690.
    let bar = desktop::Area(was.0 + 300.0, was.1 + 40.0, 300.0, 16.0);
    let bar = desktop::colours(bar, folder.path());
    assert!(
        matches!(bar[..], [[blue, green, red]] if red > green && green > blue && red - blue > 60),
        "the bar: {bar:?}"
    );

    let used = || {
        let mut ps = std::process::Command::new("ps");
        let said = ps.args(["-o", "time=", "-p", &its.to_string()]).output();
        let said = String::from_utf8(said.expect("it runs").stdout).expect("a time");
        let mut parts = said
            .trim()
            .split(':')
            .map(|n| n.parse::<f64>().expect("a number"));
        parts.next().expect("minutes") * 60.0 + parts.next().expect("seconds")
    };
    let before = used();
    tokio::time::sleep(10 * SECOND).await;
    let took = used() - before;
    println!("a person: {took:.2} s of the processor in 10 s of rest");
    assert!(took < 1.0);

    // On the button in macOS 15 and in 26, where it is larger and further to the right.
    desktop::click(was.0 + 58.0, was.1 + 15.0);
    becomes("full by the green button", &|is| is == screen).await;
    desktop::escape();
    becomes("back by Escape", &|is| is == was).await;
    // And once more: macOS may have made a new button.
    desktop::click(was.0 + 58.0, was.1 + 15.0);
    becomes("full again", &|is| is == screen).await;
    desktop::escape();
    becomes("back again", &|is| is == was).await;

    desktop::hide();
    let begin = Instant::now();
    while desktop::in_front().is_some_and(|(owner, _)| owner == its) {
        assert!(begin.elapsed() < 10 * SECOND, "it does not hide");
        tokio::time::sleep(SECOND / 10).await;
    }
    assert!(opens_the_view(&[]));
    becomes("there again", &|_| true).await;

    desktop::quit();
    assert_eq!(view.ends().await, "closed");
    assert_eq!(show.ends().await, "closed");
    view.is_gone_within(SECOND).await;
}

/// macOS makes a small picture as large as the screen, below the bar, which stays as sharp as it is.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_small_picture_fills_the_screen_of_a_mac() {
    if std::env::var("DESKWEAVE_TEST_SCREEN").as_deref() != Ok("macos") {
        println!("a small picture: skipped (requires DESKWEAVE_TEST_SCREEN=macos)");
        return;
    }
    let _alone = DESKTOP.lock().await;
    // With half the scale, so that it opens with twice the size, below its bar. On a small screen it is less.
    let small = "typing@640x400x60";
    let mut show = End::begin(Role::Show, small, None, None, 1.0, json!({})).await;
    let mut view = End::begin(Role::View, small, None, None, 1.0, json!(blocks())).await;
    let port = view.port;
    introduce(&mut show, &mut view, port).await;
    are_connected(&mut show, &mut view).await;
    tokio::time::sleep(3 * SECOND).await;
    let its = view.process.id();
    let was = desktop::in_front().filter(|(owner, _)| *owner == its);
    let was = was.expect("it is in front").1;
    let screen = desktop::screen();
    // As `first_size` counts: at most 90 % of the screen, and our bar has 48 points.
    let wide = 1280_f64
        .min(screen.2 * 0.9)
        .min((screen.3 * 0.9 - 48.0) * 640.0 / 400.0);
    assert!((was.2 - wide).abs() < 2.0, "{was:?} on {screen:?}");
    let folder = tempfile::tempdir().expect("a folder");
    let colours =
        |x, y, width, height| desktop::colours(desktop::Area(x, y, width, height), folder.path());
    // How large each dot is, where the picture begins, and below what.
    let is_right = |all: desktop::Area, bar: f64| {
        let share = (all.2 / 640.0).min((all.3 - bar) / 400.0);
        let left = all.0 + (all.2 - 640.0 * share) / 2.0;
        let top = all.1 + bar + (all.3 - bar - 400.0 * share) / 2.0;
        let tile = 64.0 * share;
        // Without the edges, and without the pointer at the fourth dot.
        let (inner, side) = (10.0 * share, 50.0 * share);
        let inside = |n: f64| colours(left + tile * n + inner, top + inner, side, side);
        let (first, second) = (inside(0.0), inside(1.0));
        println!("a small picture: {all:?} {share} {first:?} {second:?}");
        assert!(first.len() == 1 && second.len() == 1 && first != second);
        // Letters up to the last corner, but none beside it.
        let (right, bottom) = (left + 640.0 * share, top + 400.0 * share);
        assert!(colours(right - tile, bottom - tile, tile, tile).len() > 2);
        for (x, y, width, height) in [
            (all.0, top, left - all.0, 64.0),
            (left, all.1 + bar, 64.0, top - all.1 - bar),
        ] {
            // Without the fine line that macOS draws around each view.
            let (x, y, width, height) = (x + 4.0, y + 4.0, width - 8.0, height - 8.0);
            if width > 2.0 && height > 2.0 {
                let beside = colours(x, y, width, height);
                let is_ground = |one: &[u8; 3]| {
                    let both = one.iter().zip([0xdf, 0xe3, 0xe4]);
                    both.into_iter().all(|(is, should)| is.abs_diff(should) < 4)
                };
                assert!(beside.len() == 1 && is_ground(&beside[0]), "{beside:?}");
            }
        }
        (first, second)
    };
    let coral = |bar: &[[u8; 3]]| matches!(bar, [[blue, green, red]] if red > green && green > blue && red - blue > 60);
    // The title of macOS and our bar.
    let above = was.3 - was.2 * 400.0 / 640.0;
    assert!((70.0..90.0).contains(&above), "{was:?}");
    is_right(was, above);
    desktop::click(was.0 + 58.0, was.1 + 15.0);
    let begin = Instant::now();
    while desktop::in_front() != Some((its, screen)) {
        assert!(begin.elapsed() < 10 * SECOND, "it is not full");
        tokio::time::sleep(SECOND / 10).await;
    }
    tokio::time::sleep(SECOND).await;
    // At the top macOS draws a fine line over each view.
    let bar = colours(screen.0 + screen.2 / 2.0, screen.1 + 4.0, 60.0, 42.0);
    assert!(coral(&bar), "the bar: {bar:?}");
    tokio::time::sleep(4 * SECOND).await;
    let seen = is_right(screen, 0.0);
    tokio::time::sleep(SECOND).await;
    assert_ne!(is_right(screen, 0.0), seen, "it goes on");
    desktop::escape();
    tokio::time::sleep(SECOND).await;
    let bar = colours(was.0 + 3.0, was.1 + 40.0, 12.0, 16.0);
    assert!(coral(&bar), "the bar again: {bar:?}");
    is_right(was, above);
    show.tell(&ToMedia::Stop).await;
    view.ends().await;
}

/// While much moves, a Mac takes turns with up to three memories for the view. At rest only the one that is seen stays.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_mac_gives_memory_back_at_rest() {
    if std::env::var("DESKWEAVE_TEST_SCREEN").as_deref() != Ok("macos") {
        println!("memory at rest: skipped (requires DESKWEAVE_TEST_SCREEN=macos)");
        return;
    }
    let _alone = DESKTOP.lock().await;
    let folder = tempfile::tempdir().expect("a folder");
    let mut show = End::new(Role::Show, "stops", &folder).await;
    let mut view = End::begin(Role::View, "stops", None, None, 1.0, json!(blocks())).await;
    let port = view.port;
    introduce(&mut show, &mut view, port).await;
    are_connected(&mut show, &mut view).await;
    let its = view.process.id().to_string();
    let memories = || {
        let all = std::process::Command::new("footprint")
            .args(["-p", &its])
            .output();
        let all = String::from_utf8(all.expect("it runs").stdout).expect("text");
        let line = all
            .lines()
            .find(|line| line.trim_end().ends_with("IOSurface"));
        println!("memory at rest: {line:?}");
        let number =
            line.and_then(|line| line.split_whitespace().rev().nth(1)?.parse::<u32>().ok());
        number.unwrap_or_else(|| panic!("no memory of the view: {all}"))
    };
    tokio::time::sleep(5 * SECOND).await;
    let moves = memories();
    show.ends_the_film();
    tokio::time::sleep(2 * SECOND).await;
    let begin = Instant::now();
    // macOS always has some small ones of its own.
    while memories() >= moves {
        assert!(begin.elapsed() < 20 * SECOND, "{moves} while it moves");
        tokio::time::sleep(SECOND).await;
    }
    show.tell(&ToMedia::Stop).await;
    view.ends().await;
}

/// The Dock asks an app for "Quit", and offers only "Force Quit" for one that has never told it that it is there.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn the_dock_offers_to_quit_the_view() {
    if std::env::var("DESKWEAVE_TEST_SCREEN").as_deref() != Ok("macos") {
        println!("the Dock: skipped (requires DESKWEAVE_TEST_SCREEN=macos)");
        return;
    }
    let _alone = DESKTOP.lock().await;
    let mut show = End::begin(Role::Show, "still", None, None, 1.0, json!({})).await;
    let mut view = End::begin(Role::View, "still", None, None, 1.0, json!(blocks())).await;
    let port = view.port;
    introduce(&mut show, &mut view, port).await;
    are_connected(&mut show, &mut view).await;
    // macOS 26 shows the name of the bundle, macOS 15 that of the program.
    let its = r#"(first UI element of list 1 whose name is "Screen" or name is "deskweave-media")"#;
    let begin = Instant::now();
    while desktop::dock(&format!("exists {its}")) != "true" {
        // On a rented Intel Mac with macOS 26 it shows nothing once a new app is there. `LINE` is looked at there, too.
        let names = desktop::dock("name of UI elements of list 1");
        // With Apple silicon it has to answer: no other job asks it.
        if names.contains("list 1") && cfg!(not(target_arch = "aarch64")) {
            println!("the Dock: skipped (it shows nothing on this Mac: {names})");
            return;
        }
        assert!(begin.elapsed() < 20 * SECOND, "{names}");
        tokio::time::sleep(SECOND / 4).await;
    }
    // All at once: the menu closes as soon as something else happens. Now and then it does not open.
    let quits = format!(
        r#"tell {its}
        perform action "AXShowMenu"
        delay 2
        set entries to name of menu items of menu 1
        if entries contains "Quit" then click menu item "Quit" of menu 1
        entries
        end tell"#
    );
    let begin = Instant::now();
    let menu = loop {
        let menu = desktop::dock(&quits);
        if menu.contains("Force Quit") || begin.elapsed() > 30 * SECOND {
            break menu;
        }
    };
    println!("the Dock: {menu}");
    assert!(menu.split(", ").any(|entry| entry == "Quit"), "{menu}");
    assert_eq!(view.ends().await, "closed");
    assert_eq!(show.ends().await, "closed");
}

/// Both real programs, as people have them.
#[cfg(windows)]
#[tokio::test]
async fn the_real_screen_is_drawn() {
    if std::env::var_os("DESKWEAVE_TEST_SCREEN").is_none_or(|on| on != "windows") {
        println!("the_real_screen_is_drawn: skipped (requires DESKWEAVE_TEST_SCREEN=windows)");
        return;
    }
    let mut show = End::begin(Role::Show, "", None, None, 1.0, json!({})).await;
    let mut view = End::begin(Role::View, "", None, None, 1.0, json!(blocks())).await;
    let port = view.port;
    introduce(&mut show, &mut view, port).await;
    are_connected(&mut show, &mut view).await;
    view.tell(&ToMedia::Stop).await;
    view.is_gone_within(SECOND).await;
}

/// The real view, for a desktop in a container: `WORDS` is a file with the words, `LASTS` a time in seconds. Without them
/// it shows itself only for a moment. With an empty `MADE_UP` it shows the display `SHOWN`.
#[tokio::test]
#[ignore = "opens a view on this desktop"]
async fn the_view_shows_itself() {
    let from = |name| std::env::var(name).ok();
    let moves = from("MADE_UP").unwrap_or_else(|| "scrolling".to_owned());
    let words = from("WORDS").map(|file| std::fs::read_to_string(file).expect("a file"));
    let words = words.map(|text| serde_json::from_str(&text).expect("words"));
    let scale = from("SCALE").map_or(1.0, |scale| scale.parse().expect("a number"));
    let lasts = from("LASTS").map_or(1, |lasts| lasts.parse().expect("a number"));
    let shown = from("SHOWN");
    let show = End::begin(Role::Show, &moves, None, shown.as_deref(), 1.0, json!({}));
    let mut show = show.await;
    let mut view = End::begin(
        Role::View,
        &moves,
        None,
        None,
        scale,
        words.unwrap_or_else(|| json!(blocks())),
    )
    .await;
    let net = Net::between(show.port, view.port, None);
    introduce(&mut show, &mut view, net.port).await;
    are_connected(&mut show, &mut view).await;
    let mut end = Instant::now() + lasts * SECOND;
    let cut = from("CUT").map(|cut| cut.parse::<u64>().expect("a number"));
    let cut = cut.map(|after| Instant::now() + Duration::from_secs(after));
    while Instant::now() < end {
        if cut.is_some_and(|at| at < Instant::now()) {
            net.is_cut.store(true, Ordering::Relaxed);
        }
        if !matches!(view.process.try_wait(), Ok(None)) {
            end = Instant::now();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    if matches!(view.process.try_wait(), Ok(None)) {
        view.tell(&ToMedia::Stop).await;
    }
    view.is_gone_within(SECOND).await;
    eprintln!("view: {}, show: {}", view.ends().await, show.ends().await);
}

/// For an hour on a machine of CI: `LASTS=3600 MADE_UP=scrolling GAP=2`. New pictures come all the time, each of them
/// right, and neither end grows.
#[tokio::test]
#[ignore = "takes as long as LASTS says"]
async fn nothing_stands_still() {
    let number = |name, other| {
        std::env::var(name).map_or(other, |text| text.parse::<u64>().expect("a number"))
    };
    let (lasts, gap) = (number("LASTS", 20), Duration::from_secs(number("GAP", 5)));
    let moves = std::env::var("MADE_UP").unwrap_or_else(|_| "scrolling".to_owned());
    let folder = tempfile::tempdir().expect("a folder");
    let (mut show, mut view) = both(&moves, &folder).await;
    let port = view.port;
    introduce(&mut show, &mut view, port).await;
    are_connected(&mut show, &mut view).await;
    let begin = Instant::now();
    let (mut last, mut size, mut early) = (begin, 0, None);
    while begin.elapsed() < Duration::from_secs(lasts) {
        tokio::time::sleep(SECOND / 10).await;
        let file = view.seen.as_ref().expect("a view");
        let now = std::fs::metadata(file).expect("a file").len();
        if now > size {
            (last, size) = (Instant::now(), now);
        }
        assert!(
            last.elapsed() < gap,
            "after {:?} no new picture",
            begin.elapsed()
        );
        if early.is_none() && begin.elapsed() > Duration::from_secs(lasts / 10) {
            early = Some((own_memory(&show), own_memory(&view)));
        }
    }
    let late = (own_memory(&show), own_memory(&view));
    let (early, seen) = (early.expect("it was measured"), view.seen());
    let ages = seen
        .iter()
        .filter_map(|line| line.split(' ').nth(1)?.parse::<u64>().ok());
    let mut ages: Vec<_> = ages.collect();
    ages.sort_unstable();
    println!(
        "{} pictures, age in ms: half {}, 99 of 100 {}, all {}; memory in KiB: {early:?} {late:?}",
        ages.len(),
        ages[ages.len() / 2],
        ages[ages.len() * 99 / 100],
        ages[ages.len() - 1],
    );
    assert!(seen.iter().all(|line| !line.starts_with("quiet")));
    for (early, late) in [(early.0, late.0), (early.1, late.1)] {
        assert!(late < early + 8 * 1024, "{early} {late}");
    }
    show.tell(&ToMedia::Stop).await;
    show.is_gone_within(SECOND).await;
}

/// In KiB. Only Linux tells it easily.
#[cfg(target_os = "linux")]
fn own_memory(end: &End) -> u64 {
    let status = std::fs::read_to_string(format!("/proc/{}/status", end.process.id()));
    let status = status.expect("it runs");
    let line = status
        .lines()
        .find_map(|line| line.strip_prefix("RssAnon:"));
    let number = line.expect("a line").trim().trim_end_matches(" kB");
    number.parse().expect("a number")
}

#[cfg(not(target_os = "linux"))]
fn own_memory(_: &End) -> u64 {
    0
}

/// Words that nobody can read.
fn blocks() -> Words {
    let one = |name: &&str| {
        let width = wide(name);
        let dots = base64(&vec![0xff; width / 2 * 14]);
        let (width, height) = (width as u32, 14);
        let word = Word {
            width,
            height,
            dots,
        };
        ((*name).to_owned(), word)
    };
    WORDS.iter().map(one).collect()
}

/// Each of the blocks has a width of its own.
fn wide(name: &str) -> usize {
    let place = WORDS.iter().position(|word| *word == name);
    60 + 4 * place.expect("a word")
}
