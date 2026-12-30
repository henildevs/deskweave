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
/// them, it does not start, or it shows nothing.
fn program() -> &'static Path {
    static PROGRAM: OnceLock<PathBuf> = OnceLock::new();
    PROGRAM.get_or_init(|| {
        let program = PathBuf::from(env!("CARGO_BIN_EXE_deskweave-media"));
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
    })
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

    /// With `seen` nothing is shown, but written there. `display`: another one than ours, on Linux. Without `moves` its real
    /// screen is seen.
    async fn begin(
        role: Role,
        moves: &str,
        seen: Option<PathBuf>,
        display: Option<&str>,
        scale: f64,
        words: Value,
    ) -> Self {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("a socket");
        let port = socket.local_addr().expect("a port").port();
        let started = {
            let _alone = ENVIRONMENT.lock().unwrap_or_else(|e| e.into_inner());
            const OURS: [&str; 2] = ["DISPLAY", "WAYLAND_DISPLAY"];
            let ours = OURS.map(std::env::var_os);
            // SAFETY: Nobody else in this program changes or reads the environment meanwhile, but through `std`.
            unsafe {
                std::env::set_var("DESKWEAVE_TEST_MODE", "1");
                std::env::set_var("DESKWEAVE_MEDIA_PROGRAM", program());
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
                always: moves == "asks",
                token: (moves == "asks").then(|| "old".to_owned()),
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
        write(&mut hears, &first).await;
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
        write(&mut self.hears, what).await;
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

async fn write(line: &mut WriteHalf<Box<dyn Line>>, what: &ToMedia) {
    let mut text = serde_json::to_vec(what).expect("JSON");
    text.push(b'\n');
    line.write_all(&text).await.expect("it listens");
    line.flush().await.expect("it listens");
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
    let mut show = End::new(Role::Show, "typing", &folder).await;
    show.hears
        .write_all(b"{\"do\":\"dance\"}\n")
        .await
        .expect("it listens");
    show.hears.flush().await.expect("it listens");
    assert_eq!(show.ends().await, "broken");
    show.is_gone_within(SECOND).await;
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

/// With the permission. On macOS there is nothing to say of the question yet.
#[cfg(target_os = "macos")]
fn capture(ends: show::Ends) -> Result<Box<dyn show::Source>, deskweave_media::End> {
    (deskweave_media::prepare(true, None).open)(show::Begin {
        always: true,
        token: None,
        ends,
        says: Box::new(|_| {}),
    })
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
