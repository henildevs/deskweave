//! A real drag: Finder, simulated input, and the real daemon.

use std::io::{BufRead, BufReader};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, channel};

use super::*;

const A_KEY: &str = "key 0";
const ESCAPE: &str = "key 53";

/// `hand.m`. It ends when its input does.
struct Helper {
    child: Child,
    input: Option<ChildStdin>,
    lines: Receiver<String>,
}

impl Helper {
    fn start(program: &Path, args: &[&str]) -> Self {
        let mut cmd = Command::new(program);
        cmd.args(args).stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = cmd.spawn().expect("start");
        let output = BufReader::new(child.stdout.take().expect("stdout"));
        let (tx, lines) = channel();
        thread::spawn(move || {
            for line in output.lines().map_while(Result::ok) {
                let _ = tx.send(line);
            }
        });
        Self {
            input: child.stdin.take(),
            child,
            lines,
        }
    }

    fn tell(&mut self, what: &str) {
        writeln!(self.input.as_mut().expect("stdin"), "{what}").expect("write");
    }

    fn ask(&mut self, what: &str) -> String {
        self.tell(what);
        let answer = self.lines.recv_timeout(Duration::from_secs(20));
        answer.unwrap_or_else(|_| panic!("no answer: {what}"))
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        // A button that is held would be held for all that runs after this.
        if let Some(input) = &mut self.input {
            let _ = writeln!(input, "up");
        }
        self.input = None;
        let end = Instant::now() + Duration::from_secs(2);
        while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < end {
            thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Says yes to the pointer, and that it is there. A press or a key would be in `events`.
fn answers(device: &Device<'_>, route: &AtomicU64, is_over: &AtomicBool) {
    let mut seen = 0;
    while !is_over.load(Ordering::Relaxed) {
        let new = device.peer.packets.lock().expect("lock")[seen..].to_vec();
        seen += new.len();
        for packet in new {
            let answer = match &*packet.packet_type {
                packet::TYPE_KVM_PING => packet::TYPE_KVM_PONG,
                packet::TYPE_KVM_ENTER => packet::TYPE_KVM_LANE,
                _ => continue,
            };
            let number = packet.body["route"].as_u64().expect("a route");
            device.send(answer, json!({ "route": number }), None);
            if answer == packet::TYPE_KVM_LANE {
                route.store(number, Ordering::Relaxed);
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// If the Mac stands still at the wrong moment, the file stays here, as it should. So there are some
/// tries, but in none may anything be sent too early or be moved.
#[test]
fn a_file_from_finder_crosses_the_edge() {
    if std::env::var("DESKWEAVE_TEST_KVM").as_deref() != Ok("macos") {
        return println!("skipped (requires DESKWEAVE_TEST_KVM=macos)");
    }
    let begin = Instant::now();
    let tmp = tempfile::tempdir().expect("tempdir");
    let program = tmp.path().join("hand");
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/finder/hand.m");
    let mut cc = Command::new("cc");
    cc.args(["-fobjc-arc", "-framework", "AppKit", source, "-o"]);
    let mut cc = spawn(cc.arg(&program));

    // Finder shows no folder of `/var/folders` by its name.
    let home = PathBuf::from(std::env::var("HOME").expect("HOME"));
    let from = tempfile::Builder::new().prefix("weave-").tempdir_in(home);
    let from = from.expect("a folder");
    let content = some_bytes(300_000);
    let file = from.path().join("one.txt");
    fs::write(&file, &content).expect("write");
    // On a Mac that has just started, this and the compiler take the longest, so they run side by side.
    let open = || {
        let opened = Command::new("open").arg(from.path()).status();
        println!("opened: {}", opened.expect("open"));
    };
    open();
    assert!(cc.wait().expect("cc").success());
    println!("the hand is built after {:?}", begin.elapsed());

    let mut computer = Computer::start(&[]);
    computer.daemon.allow = &["files", "drag", "control"];
    let device = computer.device(0);
    let kvm = |args: Value| {
        let args = args.as_object().cloned().expect("a map");
        let answer = computer.daemon.ipc_call("kvm", args);
        assert!(answer.ok, "{:?}", answer.error);
        answer.result.unwrap_or_default()
    };
    kvm(json!({ "place": { "device": device.peer.id, "edge": "right" } }));

    let mut other = Helper::start(&program, &["other"]);
    let mut hand = Helper::start(&program, &[]);
    let title = from.path().file_name().expect("a name").to_string_lossy();
    let icon = format!("icon {title} one.txt");
    let mut at = String::new();
    let after = Duration::from_secs(15);
    let mut end = Instant::now() + after;
    let mut tries = 0;
    loop {
        let before = std::mem::replace(&mut at, hand.ask(&icon));
        // The window has come to rest.
        if at != "none" && at == before {
            break;
        }
        // Finder may not be there yet, or may have lost it.
        if Instant::now() > end {
            assert!(tries < 3, "Finder does not show the file");
            tries += 1;
            end = Instant::now() + after;
            open();
        }
        thread::sleep(Duration::from_millis(50));
    }
    wait_until("the edge is watched", || {
        let kvm = kvm(json!({}));
        kvm["capture"] == "macos" && kvm["state"] == "home"
    });
    println!("all is there after {:?}", begin.elapsed());

    let (route, is_over) = (AtomicU64::new(0), AtomicBool::new(false));
    thread::scope(|scope| {
        /// Also when an assertion fails, or the scope waits for ever.
        struct Ends<'a>(&'a AtomicBool);
        impl Drop for Ends<'_> {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }
        let _ends = Ends(&is_over);
        scope.spawn(|| answers(&device, &route, &is_over));

        let go_home = || {
            let back = json!({ "route": route.load(Ordering::Relaxed), "position": 0.5 });
            device.send(packet::TYPE_KVM_RETURN, back, None);
            wait_until("home", || kvm(json!({}))["state"] == "home");
        };
        let has_crossed = (1..=6).any(|nr| {
            hand.ask(&format!("press {at}"));
            let mut is_seen = false;
            let end = Instant::now() + Duration::from_secs(5);
            while !is_seen && Instant::now() < end {
                for y in [300, 301] {
                    hand.ask(&format!("drag 500 {y}"));
                }
                is_seen = hand.ask("seen") == "yes";
            }
            let end = Instant::now() + Duration::from_secs(6);
            let mut is_there = false;
            while is_seen && !is_there && Instant::now() < end {
                hand.ask("push");
                is_there = kvm(json!({}))["state"] == "driving";
            }
            // The other computer has said yes. The drag has ended here, or this would drop it.
            while is_there && route.load(Ordering::Relaxed) == 0 && Instant::now() < end {
                thread::sleep(Duration::from_millis(10));
            }
            // Over the desktop here: a drag that goes on would put the file there. If it did not cross,
            // it may go on, and is let go where it began.
            hand.ask(&format!("drag {}", if is_there { "500 500" } else { &at }));
            assert!(device.shares().is_empty(), "sent before it was let go");
            hand.ask("up");
            let end = Instant::now() + Duration::from_secs(5);
            while is_there && device.shares().is_empty() && Instant::now() < end {
                thread::sleep(Duration::from_millis(10));
            }
            let is_sent = !device.shares().is_empty();
            println!("try {nr}: seen {is_seen}, crossed {is_there}, sent {is_sent}");
            if !is_sent {
                let last_end = kvm(json!({}))["lastEnd"].clone();
                println!("{last_end}");
                // Only a Mac that stood still may need another try. Without a reason the button was let go before the yes.
                let is_accepted = is_there && route.load(Ordering::Relaxed) != 0;
                assert!(!is_accepted || last_end.is_null() || last_end["why"] == "lost", "{last_end}");
                if is_there {
                    go_home();
                }
                route.store(0, Ordering::Relaxed);
            }
            assert!(file.exists(), "it was moved here");
            is_sent
        });
        assert!(has_crossed, "{}", computer.daemon.stderr_text());
        let (got, ended) = device.fetch(&device.share_number(0)).rest();
        assert!(ended && got == content, "{} bytes", got.len());
        assert!(file.exists(), "it is a copy");
        let packets = device.peer.packets.lock().expect("lock").clone();
        let is_input = |p: &Packet| p.packet_type == packet::TYPE_KVM_EVENTS;
        assert!(!packets.iter().any(is_input), "it heard of the button");

        // The keys are here again. What the other program got before this one, it has said before it.
        go_home();
        let mut keys = Vec::new();
        wait_until("a key in the other program", || {
            other.tell("front");
            hand.ask("key");
            keys.extend(other.lines.try_iter());
            keys.iter().any(|key| key == A_KEY)
        });
        assert!(!keys.iter().any(|key| key == ESCAPE), "{keys:?}");
        assert!(file.exists(), "Finder has moved it later");
        hand.ask(&format!("close {title}"));
    });
    println!("done after {:?}", begin.elapsed());
}
