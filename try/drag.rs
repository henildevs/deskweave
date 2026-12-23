//! A try with Finder, simulated input and the real daemon. Not a part of the program.
use std::io::{BufRead, BufReader};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::*;

fn hand_program() -> String {
    std::env::var("HAND").expect("HAND")
}

/// The Swift program: one line in, one line out.
struct Hand(Child, ChildStdin, BufReader<ChildStdout>);

impl Hand {
    fn new() -> Self {
        let mut cmd = Command::new(hand_program());
        cmd.arg("hand").stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = cmd.spawn().expect("hand");
        let (i, o) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        Self(child, i, BufReader::new(o))
    }
    fn ask(&mut self, what: &str) -> String {
        writeln!(self.1, "{what}").expect("write");
        let mut line = String::new();
        self.2.read_line(&mut line).expect("read");
        line.trim().to_owned()
    }
    fn two(&mut self, what: &str) -> (i64, i64) {
        let said = self.ask(what);
        let mut n = said.split(' ').map(|n| n.parse().unwrap_or_else(|_| panic!("{what}: {said}")));
        (n.next().unwrap(), n.next().unwrap())
    }
}

impl Drop for Hand {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Try<'a> {
    hand: Hand,
    computer: &'a Computer,
    device: &'a Device<'a>,
    from: PathBuf,
    to: PathBuf,
    width: i64,
    middle: (i64, i64),
}

impl Try<'_> {
    fn kvm(&self) -> Value {
        let answer = self.computer.daemon.ipc_call("kvm", Map::new());
        answer.result.unwrap_or_default()
    }

    /// Everything back where it was, and the other program in front.
    fn reset(&mut self) {
        let desktop = PathBuf::from(std::env::var("HOME").unwrap()).join("Desktop");
        for name in ["one.txt", "things"] {
            for place in [&self.to, &desktop] {
                if place.join(name).exists() {
                    println!("IT WAS MOVED to {}", place.display());
                    fs::rename(place.join(name), self.from.join(name)).expect("back");
                }
            }
        }
        assert_eq!(names_in(&self.from), ["one.txt", "things"], "{:?}", names_in(&self.from));
        let y = 95;
        self.hand.ask(&format!("move {} {y}", self.width - 360));
        self.hand.ask(&format!("down {} {y}", self.width - 360));
        self.hand.ask("up");
        thread::sleep(Duration::from_millis(700));
    }

    /// Takes something in Finder, and waits until macOS shows the drag.
    fn take(&mut self, name: &str) {
        let title = self.from.file_name().unwrap().to_str().unwrap().to_owned();
        let (x, y) = self.hand.two(&format!("icon {title} {name}"));
        self.hand.ask(&format!("move {x} {y}"));
        self.hand.ask(&format!("down {x} {y}"));
        self.hand.ask(&format!("drag {} {}", self.middle.0, self.middle.1 - 200));
        wait_until("a picture of the drag", || {
            let (x, y) = (self.middle.0, self.middle.1 - 200);
            self.hand.ask(&format!("drag {} {y}", x + 1));
            self.hand.ask(&format!("drag {x} {y}"));
            self.hand.ask("pictures") != "0"
        });
        thread::sleep(Duration::from_millis(200));
    }

    fn to_the_edge(&mut self) {
        self.hand.ask(&format!("drag {} {}", self.width - 1, self.middle.1));
    }

    /// Pushes until the pointer is there. Says how long it took.
    fn cross(&mut self) -> Option<u128> {
        self.to_the_edge();
        let begin = Instant::now();
        while begin.elapsed() < Duration::from_secs(6) {
            self.hand.ask("push 5");
            if self.kvm()["state"] == "driving" {
                return Some(begin.elapsed().as_millis());
            }
        }
        println!("NO CROSSING {}", self.kvm()["lastEnd"]);
        None
    }

    fn ends_at_home(&mut self) {
        wait_until("home", || self.kvm()["state"] == "home");
    }

    fn come_home(&mut self) {
        self.hand.ask("held");
        let route = self.kvm()["route"].clone();
        let _ = route;
        self.device.send(
            packet::TYPE_KVM_RETURN,
            json!({ "route": ROUTE.load(Ordering::Relaxed), "position": 0.5 }),
            None,
        );
        self.ends_at_home();
    }
}

static ROUTE: AtomicUsize = AtomicUsize::new(0);

#[test]
fn dragged_from_finder() {
    let root = PathBuf::from(std::env::var("HOME").unwrap()).join("dragtry");
    let (from, to) = (root.join("from-here"), root.join("to-there"));
    let out = std::env::var("OUT").expect("OUT");
    let content = some_bytes(700_000);
    fs::create_dir_all(from.join("things")).unwrap();
    fs::create_dir_all(&to).unwrap();
    fs::write(from.join("one.txt"), &content).unwrap();
    fs::write(from.join("things/inside.bin"), &content[..5000]).unwrap();

    let mut computer = Computer::start(&[]);
    computer.daemon.allow = &["files", "drag", "control"];
    let device = computer.device(0);
    let id = device.peer.id.clone();
    let place = json!({ "place": { "device": id, "edge": "right" } });
    let answer = computer.daemon.ipc_call("kvm", place.as_object().cloned().unwrap());
    assert!(answer.ok, "{:?}", answer.error);

    let mut other = Command::new(hand_program());
    other.arg("other").stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut other = other.spawn().expect("other");
    let keys = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let (said, output) = (Arc::clone(&keys), other.stdout.take().unwrap());
    thread::spawn(move || {
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            said.lock().unwrap().push(line);
        }
    });

    let mut hand = Hand::new();
    println!("FINDER {}", hand.ask("wake"));
    let (width, height) = hand.two("size");
    let middle = (width / 2, height / 2);
    println!("WINDOW {}", hand.ask(&format!("open {} 10 60 480 330", from.display())));
    let (x, y) = (middle.0 - 270, middle.1 - 130);
    println!("WINDOW {}", hand.ask(&format!("open {} {x} {y} 540 330", to.display())));
    let done = AtomicBool::new(false);
    let mut t = Try { hand, computer: &computer, device: &device, from, to, width, middle };
    wait_until("the edge is watched", || t.kvm()["capture"] == "macos" && t.kvm()["state"] == "home");

    let count = |kind: &str| {
        let packets = device.peer.packets.lock().unwrap();
        packets.iter().filter(|p| p.packet_type == kind).count()
    };
    let cpu = || {
        let pid = computer.daemon.pid().unwrap().to_string();
        let out = Command::new("ps").args(["-o", "time=,rss=", "-p", &pid]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    let result = thread::scope(|scope| {
        // The other computer: says yes to the pointer, and that it is there.
        scope.spawn(|| {
            let mut seen = 0;
            while !done.load(Ordering::Relaxed) {
                let new: Vec<Packet> = device.peer.packets.lock().unwrap()[seen..].to_vec();
                seen += new.len();
                for p in new {
                    let answer = match &*p.packet_type {
                        packet::TYPE_KVM_PING => packet::TYPE_KVM_PONG,
                        packet::TYPE_KVM_ENTER => packet::TYPE_KVM_LANE,
                        _ => continue,
                    };
                    ROUTE.store(p.body["route"].as_u64().unwrap() as usize, Ordering::Relaxed);
                    device.send(answer, json!({ "route": p.body["route"] }), None);
                }
                thread::sleep(Duration::from_millis(10));
            }
        });
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            println!("CPU AT REST before {}", cpu());
            thread::sleep(Duration::from_secs(20));
            println!("CPU AT REST 20 s later {}", cpu());
            t.hand.ask(&format!("shot {out}/start.png"));
            for (name, rounds) in [("one.txt", 10), ("things", 5)] {
                let mut crossed = 0;
                for round in 0..rounds {
                    t.reset();
                    let before = device.shares().len();
                    let pressed = count(packet::TYPE_KVM_EVENTS);
                    t.take(name);
                    let took = t.cross();
                    println!("CROSSED {name} {round}: {took:?} ms");
                    if took.is_none() {
                        t.hand.ask(&format!("shot {out}/no-{name}-{round}.png"));
                        t.to_the_edge();
                        t.hand.ask("up");
                        continue;
                    }
                    crossed += 1;
                    // Over the Finder window that would take it, if the drag went on.
                    t.hand.ask(&format!("drag {} {}", middle.0, middle.1 + 60));
                    thread::sleep(Duration::from_millis(400));
                    if round == 0 {
                        t.hand.ask(&format!("shot {out}/carrying-{name}.png"));
                    }
                    assert_eq!(device.shares().len(), before, "nothing before it is let go");
                    t.hand.ask("up");
                    let share = device.share_number(before);
                    let (got, ended) = device.fetch(&share).rest();
                    assert!(ended);
                    if name == "one.txt" {
                        assert!(got == content, "{} bytes", got.len());
                    } else {
                        assert_eq!(share.packet_type, packet::TYPE_FOLDER);
                        let has = |what: &[u8]| got.windows(what.len()).any(|w| w == what);
                        assert!(has(b"inside.bin") && has(&content[..5000]));
                    }
                    assert_eq!(count(packet::TYPE_KVM_EVENTS), pressed, "no button, no key");
                    t.come_home();
                    thread::sleep(Duration::from_millis(500));
                    assert_eq!(names_in(&t.from), ["one.txt", "things"], "{round}");
                    assert!(!t.to.join(name).exists(), "it was dropped here");
                }
                println!("RESULT {name}: {crossed} of {rounds} crossed, arrived whole, and stayed here");
            }
            let sent = device.shares().len();
            let nothing_sent = |case: &str| {
                thread::sleep(Duration::from_millis(500));
                assert_eq!(device.shares().len(), sent, "{case}");
            };

            t.reset();
            t.take("one.txt");
            t.hand.ask(&format!("drag {} {}", middle.0, middle.1 + 60));
            thread::sleep(Duration::from_millis(400));
            t.hand.ask("up");
            wait_until("an ordinary drop", || t.to.join("one.txt").exists());
            nothing_sent("a drop at home");
            println!("RESULT let go at home: an ordinary drop");

            let mut stayed = 0;
            for wait in [100, 200, 300, 400, 500, 600] {
                t.reset();
                t.take("one.txt");
                t.to_the_edge();
                t.hand.ask(&format!("push {}", wait / 10));
                t.hand.ask("up");
                thread::sleep(Duration::from_millis(1200));
                let state = t.kvm()["state"].clone();
                println!("LET GO after {wait} ms: {state}, moved {}", t.to.join("one.txt").exists());
                assert_eq!(state, "home");
                stayed += usize::from(t.from.join("one.txt").exists());
                nothing_sent("let go before it crossed");
            }
            println!("RESULT let go at the edge: {stayed} of 6 in their place, nothing sent");

            for round in 0..5 {
                t.reset();
                t.take("one.txt");
                assert!(t.cross().is_some());
                t.come_home();
                assert_eq!(t.hand.ask("held"), "true");
                t.hand.ask(&format!("drag {} {}", middle.0, middle.1 + 60));
                thread::sleep(Duration::from_millis(400));
                t.hand.ask("up");
                nothing_sent("home with the button held");
                assert!(t.from.join("one.txt").exists(), "{round}");
            }
            println!("RESULT home with the button held: 5 of 5 stayed, nothing sent");

            // A window is no file.
            t.reset();
            let (x, y) = (width - 360, 95);
            t.hand.ask(&format!("down {x} {y}"));
            t.to_the_edge();
            t.hand.ask("push 150");
            assert_eq!(t.kvm()["state"], "home");
            t.hand.ask(&format!("drag {x} {y}"));
            t.hand.ask("up");
            println!("RESULT a window at the edge stays here, {}", t.kvm()["lastEnd"]);

            println!("KEYS of the other program: {:?}", keys.lock().unwrap());
            assert!(!keys.lock().unwrap().iter().any(|k| k == "key 53"));

            t.reset();
            t.take("one.txt");
            assert!(t.cross().is_some());
            let pid = computer.daemon.pid().unwrap().to_string();
            assert!(Command::new("kill").args(["-9", &pid]).status().unwrap().success());
            t.hand.ask(&format!("drag {} {}", middle.0, middle.1 + 60));
            thread::sleep(Duration::from_millis(500));
            t.hand.ask("up");
            nothing_sent("killed");
            assert!(t.from.join("one.txt").exists() && !t.to.join("one.txt").exists());
            println!("RESULT kill -9 while carrying: nothing moved, nothing sent");
        }));
        done.store(true, Ordering::Relaxed);
        result
    });
    let _ = other.kill();
    let _ = other.wait();
    for line in computer.daemon.stderr_text().lines() {
        if line.contains("dragged") || line.contains("a drag") || line.contains("dropped") || line.contains("stays here") {
            println!("LOG {line}");
        }
    }
    if result.is_err() {
        t.hand.ask("up");
        t.hand.ask(&format!("shot {out}/failed.png"));
    }
    result.expect("the try");
}
